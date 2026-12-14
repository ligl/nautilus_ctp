#!/usr/bin/env python3
"""TTS-only native rollover evidence; no raw identities in exported diagnostics."""
import argparse
from collections import Counter
from datetime import datetime
import hashlib
import json
from pathlib import Path

REV = "f5d1e3244bb1e8831742e0efbe7a707780e39261"
LIBS = {
    "md_library_sha256": "c81a6fdb0c70110190fa6a64d138c0fcb13c33cca076a3dde9f479af6c45a887",
    "trader_library_sha256": "6f4b31f178be5433d12deb8533f9cb3876f5429e8bbd76ed0d4e64fadb1486ad",
}
TARGETS = {"rb2701": ("2", "0"), "hc2701": ("3", "1")}


def require(condition, label):
    if not condition:
        raise ValueError(label)


def read_json(path):
    return json.loads(path.read_bytes())


def read_capture(run, mode):
    raw = (run / "events.jsonl").read_bytes()
    events = [json.loads(line) for line in raw.splitlines()]
    s = read_json(run / "summary.json")
    require(s["environment"] == "tts-7x24" and s["sdk_version"] == "6.7.11"
            and s["binding_revision"] == REV and s["mode"] == mode
            and all(s[k] == v for k, v in LIBS.items())
            and all(s[k].startswith("openctp-tts v6.7.11") for k in ("md_api_version", "trader_api_version"))
            and s["status"] == "PASS" and s["event_count"] == len(events)
            and s["settlement_confirmed"] is False, "CAPTURE_PROVENANCE")
    require(not any(e.get("kind") in ("front_disconnected", "error")
                    or e.get("error_id") not in (None, 0) for e in events), "CAPTURE_ERROR")
    days = [e["data"]["TradingDay"] for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"), dict)]
    require(len(days) == 1 and len(days[0]) == 8, "TRADER_DAY")
    datetime.strptime(days[0], "%Y%m%d")
    return events, s, days[0], hashlib.sha256(raw).hexdigest()


def rows(events, kind, rid):
    group = [e for e in events if e.get("kind") == kind and e.get("request_id") == rid]
    require(group and all(e.get("domain") == "Trader" and e.get("connection") == "primary"
                          and e.get("error_id") in (None, 0) for e in group)
            and group[-1].get("is_last") is True
            and sum(e.get("is_last") is True for e in group) == 1, "QUERY_INCOMPLETE")
    require(all(isinstance(e.get("data"), dict) or (e.get("data") is None and e.get("is_last") is True)
                for e in group), "QUERY_ROW")
    return [e["data"] for e in group if isinstance(e.get("data"), dict)]


def inventory(positions, day):
    stock = {k: [0, 0] for k in TARGETS}
    frozen = 0
    for p in positions:
        q, td, lf, sf = (p[k] for k in ("Position", "TodayPosition", "LongFrozen", "ShortFrozen"))
        require(all(type(v) is int and v >= 0 for v in (q, td, lf, sf)) and td <= q, "POSITION_QUANTITY")
        require(p.get("CombPosition") == p.get("TasPosition") == 0, "SPECIAL_POSITION")
        frozen += lf + sf
        if q == lf == sf == 0:
            continue
        symbol = p["InstrumentID"]
        require(symbol in TARGETS and p["ExchangeID"] == "SHFE" and p["TradingDay"] == day
                and p["PosiDirection"] == TARGETS[symbol][0] and p["HedgeFlag"] == "1"
                and p["InvestUnitID"] == "", "POSITION_SCOPE")
        require((p["PositionDate"] == "1" and q == td)
                or (p["PositionDate"] == "2" and td == 0), "POSITION_DATE")
        stock[symbol][0] += td
        stock[symbol][1] += q - td
    return stock, frozen


def working(orders):
    return sum(r["OrderStatus"] not in ("0", "2", "4", "5")
               and r.get("OrderSubmitStatus") != "4" for r in orders)


def old_details(details, carry, day):
    wanted = Counter((f["InstrumentID"], f["TradeID"], f["Direction"])
                     for f in carry["opening_fills"])
    got = Counter()
    for r in details:
        if r["Volume"] == 0:
            continue
        require(r["Volume"] == 1 and r["OpenDate"] == carry["day"] and r["TradingDay"] == day
                and r["ExchangeID"] == "SHFE" and r["HedgeFlag"] == "1"
                and r["InvestUnitID"] == "", "CARRY_DETAIL")
        got[(r["InstrumentID"], r["TradeID"], r["Direction"])] += 1
    require(len(wanted) == 2 and sum(wanted.values()) == 2 and got == wanted, "CARRY_IDENTITY")


def carry_state(directory):
    c = read_json(directory / "carry.json")
    require(c["environment"] == "tts-7x24" and len(c["day"]) == 8
            and len(c["opening_fills"]) == len(c["pending_orders"]) == 2
            and {f["InstrumentID"] for f in c["opening_fills"]} == set(TARGETS), "CARRY_SOURCE")
    return c


def verify_seed(directory, run):
    e, s, day, digest = read_capture(run, "--multi-rollover-open")
    c = carry_state(directory)
    require(c["day"] == day and s["orders_submitted"] == 4
            and sum(x["kind"] == "test_insert" for x in e) == 4
            and not any(x["kind"] == "test_cancel" for x in e), "SEED_COMMANDS")
    pos, frozen = inventory(rows(e, "position", 60), day)
    orders = rows(e, "order", 62)
    require(pos == {k: [1, 0] for k in TARGETS} and frozen == 2
            and len(orders) == 4 and working(orders) == 2
            and all(sum(all(o[k] == r[k] for k in ("ExchangeID", "InstrumentID", "TradingDay",
                        "OrderSysID", "OrderRef", "OrderStatus", "VolumeTotalOriginal",
                        "VolumeTraded", "Direction", "CombOffsetFlag")) for r in orders) == 1
                    for o in c["pending_orders"] + c["opening_orders"]), "SEED_STATE")
    trades = rows(e, "trade", 63)
    require(len(trades) == 2 and all(f in trades for f in c["opening_fills"]), "SEED_TRADES")
    return {"status": "SEEDED", "trading_day": day, "positions": pos, "frozen": frozen,
            "events_sha256": digest, "carry_sha256": hashlib.sha256((directory / "carry.json").read_bytes()).hexdigest()}


def observe(run, directory=None, replay="QUICK"):
    e, s, day, digest = read_capture(run, "--read-only")
    require(s["query_only"] is True and s["orders_submitted"] == 0
            and not any(x["kind"] in ("test_insert", "test_cancel", "settlement_confirmation") for x in e),
            "READ_ONLY")
    require([x["data"]["private_mode"] for x in e if x["kind"] == "test_private_flow_configuration"] == [replay],
            "REPLAY_MODE")
    rows(e, "account", 10)
    pos, frozen = inventory(rows(e, "position", 11), day)
    orders, trades, details = rows(e, "order", 12), rows(e, "trade", 13), rows(e, "position_detail", 15)
    active = working(orders)
    status = "PREFLIGHT_BLOCKED"
    if directory is None:
        if (all(v == [0, 0] for v in pos.values()) and frozen == active == 0 and not trades and not orders
                and all(r["Volume"] == 0 for r in details)):
            status = "PREFLIGHT_CLEAR"
    else:
        c = carry_state(directory)
        seed_run = Path((directory / "seed-run").read_text().strip())
        seed = verify_seed(directory, seed_run)
        proof = read_json(directory / "seed-proof.json")
        require(all(proof.get(k) == v for k, v in seed.items()), "SEED_PROOF_CHANGED")
        require(day >= c["day"], "DAY_REGRESSION")
        if day == c["day"]:
            status = "WAITING_FOR_NEW_TRADER_DAY"
        elif pos == {k: [0, 1] for k in TARGETS} and frozen == active == 0 and not trades and not orders:
            old_details(details, c, day)
            status = "CARRY_READY"
    return {"status": status, "trading_day": day, "positions": pos, "frozen": frozen,
            "active_orders": active, "query_trade_rows": len(trades), "query_order_rows": len(orders),
            "private_mode": replay, "private_trade_callbacks": sum(x["kind"] == "trade_update" for x in e),
            "events_sha256": digest, "private_stream_coverage": "UNPROVEN"}


def verify_resume(directory, run):
    e, s, day, digest = read_capture(run, "--multi-rollover-resume")
    c, r = carry_state(directory), read_json(directory / "result.json")
    require(day > c["day"] and r["environment"] == "tts-7x24"
            and r["old_day"] == c["day"] and r["day"] == day
            and s["orders_submitted"] == 6 and sum(x["kind"] == "test_insert" for x in e) == 6
            and not any(x["kind"] == "test_cancel" for x in e), "RESUME_SCOPE")
    trials = r["trials"]
    require(len(trials) == 4 and Counter(t["product"] for t in trials) == Counter({k: 2 for k in TARGETS})
            and all(t["requested"] in ("3", "4") and t["reported"] in ("1", "3", "4")
                    and t["removed_bucket"] in ("TODAY", "YESTERDAY")
                    and t["bucket_matches_intent"] is ((t["requested"] == "3") == (t["removed_bucket"] == "TODAY"))
                    for t in trials), "CLOSE_TRIALS")
    pos, frozen = inventory(rows(e, "position", 190), day)
    orders, trades, details = rows(e, "order", 192), rows(e, "trade", 193), rows(e, "position_detail", 191)
    require(all(v == [0, 0] for v in pos.values()) and frozen == 0
            and working(orders) == 0 and len(orders) == len(trades) == 6
            and all(r["Volume"] == 0 for r in details), "FINAL_INVENTORY")
    require(all(t["fill"] in trades for t in trials), "FINAL_TRADE_EVIDENCE")
    ok = r["status"] == "COMPLETED" and all(t["bucket_matches_intent"] for t in trials)
    return {"status": "TTS_ROLLOVER_OBSERVED" if ok else "CLOSE_BUCKET_MISMATCH",
            "old_day": c["day"], "trading_day": day, "positions": pos, "frozen": frozen,
            "close_trials": [{k: t[k] for k in ("product", "requested", "reported", "removed_bucket",
                                                "bucket_matches_intent")} for t in trials],
            "events_sha256": digest}


def self_test():
    assert inventory([], "20261214") == ({"rb2701": [0, 0], "hc2701": [0, 0]}, 0)
    p = dict(InstrumentID="rb2701", ExchangeID="SHFE", TradingDay="20261214", PosiDirection="2",
             HedgeFlag="1", InvestUnitID="", PositionDate="2", Position=1, TodayPosition=0,
             LongFrozen=0, ShortFrozen=0, CombPosition=0, TasPosition=0)
    assert inventory([p], "20261214")[0]["rb2701"] == [0, 1]
    for bad in (dict(p, TodayPosition=1), dict(p, ExchangeID="DCE"), dict(p, TradingDay="20261213")):
        try:
            inventory([bad], "20261214")
        except ValueError:
            pass
        else:
            raise AssertionError("invalid inventory accepted")
    end = dict(kind="trade", request_id=13, domain="Trader", connection="primary",
               error_id=None, is_last=True, data=None)
    assert rows([end], "trade", 13) == []
    for bad in ([dict(end, is_last=False)], [end, end]):
        try:
            rows(bad, "trade", 13)
        except ValueError:
            pass
        else:
            raise AssertionError("invalid terminal accepted")
    carry = {"day": "20261213", "opening_fills": [
        {"InstrumentID": k, "TradeID": str(i), "Direction": v[1]} for i, (k, v) in enumerate(TARGETS.items())]}
    details = [dict(f, OpenDate="20261213", TradingDay="20261214", Volume=1,
                    ExchangeID="SHFE", HedgeFlag="1", InvestUnitID="") for f in carry["opening_fills"]]
    old_details(details, carry, "20261214")
    for bad in (details[:1], [details[0], dict(details[1], TradeID="different")]):
        try:
            old_details(bad, carry, "20261214")
        except ValueError:
            pass
        else:
            raise AssertionError("unproven carry accepted")
    return {"status": "SELF_TEST_PASS"}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("self-test", "preflight", "observe", "seed", "resume"))
    p.add_argument("run", type=Path, nargs="?")
    p.add_argument("--directory", type=Path)
    p.add_argument("--replay", choices=("QUICK", "RESTART"), default="QUICK")
    a = p.parse_args()
    try:
        r = (self_test() if a.mode == "self-test" else verify_seed(a.directory, a.run) if a.mode == "seed"
             else verify_resume(a.directory, a.run) if a.mode == "resume"
             else observe(a.run, a.directory, a.replay))
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        r = {"status": "BLOCKED_INVALID_OR_INCOMPLETE_EVIDENCE"}
    r.update(environment="tts-7x24", production_admission="NONE", settlement_verified=False,
             nautilus_engine_involved=False, remote_snapshot_atomicity="UNPROVEN")
    print(json.dumps(r, indent=2))
    raise SystemExit(0 if r["status"] in ("SELF_TEST_PASS", "PREFLIGHT_CLEAR", "SEEDED",
                                         "CARRY_READY", "WAITING_FOR_NEW_TRADER_DAY", "TTS_ROLLOVER_OBSERVED") else 2)
