#!/usr/bin/env python3
"""Export only aggregate observations from the bounded SimNow M3 trial."""
import argparse
import hashlib
import json
from decimal import Decimal
from pathlib import Path

TARGETS = {"sc2701": ("INE", "3"), "m2701": ("DCE", "1"),
           "MA701": ("CZCE", "1"), "IF2701": ("CFFEX", "1")}
EPS = Decimal("1e-9")  # wire-f64 diagnostic, not a settlement tolerance


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def dec(v):
    d = Decimal(v)
    require(d.is_finite(), "INVALID_NUMERIC_OBSERVATION")
    return d


def observation(data):
    require(data["baseline_restored"] is True and data["settlement_verified"] is False
            and TARGETS[data["instrument"]] == (data["exchange"], data["requested_close_offset"]),
            "INVALID_TRIAL_MARKER")
    terms = data["rates"]
    multiplier = dec(data["multiplier"])
    require(multiplier > 0, "INVALID_MULTIPLIER")
    open_fills, close_fills = data["open_fills"], data["close_fills"]
    require(len(open_fills) == len(close_fills) == 1
            and open_fills[0]["offset"] == "0"
            and close_fills[0]["offset"] in ("1", "3", "4")
            and all(f["quantity"] == 1 and dec(f["price"]) > 0 for f in open_fills + close_fills),
            "INVALID_FILL_MARKER")

    def calc(fills, tier):
        money, volume = dec(terms[tier + "RatioByMoney"]), dec(terms[tier + "RatioByVolume"])
        require(money >= 0 and volume >= 0, "INVALID_RATE")
        return sum((dec(f["price"]) * multiplier * money + volume) * f["quantity"] for f in fills)

    before, opened, finished = (dec(data[key]) for key in
        ("account_commission_before", "account_commission_open", "account_commission_close"))
    open_delta, close_delta = opened - before, finished - opened
    open_raw = calc(open_fills, "Open")
    old_raw, today_raw = calc(close_fills, "Close"), calc(close_fills, "CloseToday")
    # Show the raw candidates AND residuals. A known previous SHFE observation
    # fit +0.005/lot; that remains a diagnostic, never a production formula.
    candidates = {}
    for label, raw in (("ordinary", old_raw), ("today", today_raw)):
        candidates[label] = {"raw": str(raw), "delta_minus_raw": str(close_delta - raw),
                             "near_raw": abs(close_delta - raw) <= EPS,
                             "near_raw_plus_half_cent": abs(close_delta - raw - Decimal("0.005")) <= EPS}
    return {"instrument": data["instrument"], "exchange": data["exchange"],
            "trading_day": data["trading_day"], "multiplier": data["multiplier"],
            "requested_close_offset": data["requested_close_offset"], "open_fills": open_fills,
            "close_fills": close_fills, "rates": terms, "open_delta": str(open_delta),
            "open_raw": str(open_raw), "open_delta_minus_raw": str(open_delta - open_raw),
            "close_delta": str(close_delta), "close_candidates": candidates,
            "baseline_restored": True, "rate_effective_time": "UNPROVEN",
            "settlement_verified": False, "production_admission": "NONE"}


def summarize(run):
    raw = (run / "events.jsonl").read_bytes()
    events = [json.loads(line) for line in raw.splitlines()]
    s = json.loads((run / "summary.json").read_bytes())
    require(s["environment"] == "simnow" and s["sdk_version"] == "6.7.13"
            and s["binding_revision"] == "f5d1e3244bb1e8831742e0efbe7a707780e39261"
            and s["mode"] == "--m3-commission-test" and s["settlement_confirmed"] is False
            and s["event_count"] == len(events)
            and all(s[k].startswith("v6.7.13") for k in ("md_api_version", "trader_api_version"))
            and all(len(s[k]) == 64 and all(c in "0123456789abcdef" for c in s[k])
                    for k in ("md_library_sha256", "trader_library_sha256")), "INVALID_CAPTURE")
    markers = [e["data"] for e in events if e["kind"] == "m3_fee_observation"]
    errors = sorted({e["error_id"] for e in events if isinstance(e.get("error_id"), int) and e["error_id"] != 0})
    result = {"capture_status": s["status"], "orders_submitted": s["orders_submitted"],
              "insert_attempts": sum(e["kind"] == "test_insert" for e in events),
              "cancel_attempts": sum(e["kind"] == "test_cancel" for e in events),
              "working_cuts": sum(e["kind"] == "m3_working_cut" for e in events),
              "error_ids": errors, "events_sha256": hashlib.sha256(raw).hexdigest(),
              "status": "INCOMPLETE_OBSERVATION", "production_admission": "NONE"}
    if s["status"] == "PASS":
        require(len(markers) == 1 and s["orders_submitted"] == 2 and result["insert_attempts"] == 2
                and not errors, "PASS_WITHOUT_COMPLETE_TRIAL")
        result.update(observation(markers[0]))
        result["status"] = "INTRADAY_OBSERVATION_ONLY"
    return result


def self_test():
    d = {"instrument": "m2701", "exchange": "DCE", "requested_close_offset": "1",
         "trading_day": "20261211", "multiplier": 10, "baseline_restored": True,
         "settlement_verified": False, "open_fills": [{"price":"3000","quantity":1,"offset":"0"}],
         "close_fills": [{"price":"3001","quantity":1,"offset":"1"}],
         "rates": {"OpenRatioByMoney":"0","OpenRatioByVolume":"0.2","CloseRatioByMoney":"0",
                   "CloseRatioByVolume":"0.2","CloseTodayRatioByMoney":"0","CloseTodayRatioByVolume":"0.1"},
         "account_commission_before":"0","account_commission_open":"0.205","account_commission_close":"0.31"}
    r = observation(d)
    assert r["close_candidates"]["today"]["near_raw_plus_half_cent"]
    assert not r["close_candidates"]["ordinary"]["near_raw"]
    d["baseline_restored"] = False
    try:
        observation(d)
    except ValueError:
        pass
    else:
        raise AssertionError("baseline guard failed")
    return {"self_test": "PASS"}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test", action="store_true")
    p.add_argument("run", type=Path, nargs="?")
    a = p.parse_args()
    try:
        result = self_test() if a.self_test else summarize(a.run)
    except (OSError, ValueError, TypeError, KeyError, ArithmeticError):
        # Never echo private raw data or account identifiers.
        result = {"status": "BLOCKED_INVALID_OR_MISSING_CAPTURE", "production_admission": "NONE"}
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result.get("self_test") == "PASS" or
                     result.get("status") == "INTRADAY_OBSERVATION_ONLY" else 2)
