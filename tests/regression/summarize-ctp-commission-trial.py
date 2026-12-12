#!/usr/bin/env python3
"""Sanitized account-commission observations from the bounded SimNow trial.
Never interpret account delta as an authoritative per-fill settled commission.
"""
import argparse
from decimal import Decimal, ROUND_HALF_UP, ROUND_HALF_EVEN, ROUND_DOWN, localcontext
import hashlib
import json
from pathlib import Path

CENT = Decimal("0.01")
# Diagnostic only: preserve the wire-derived Decimal delta verbatim. This
# absolute tolerance distinguishes sub-cent model differences from the
# tiny f64 representation residuals in the observed account snapshots.
# It is not a settlement comparison or a production monetary rounding rule.
OBSERVATION_TOLERANCE = Decimal("0.000000001")
RATE_FIELDS = tuple(p + s for p in ("Open", "Close", "CloseToday")
                    for s in ("RatioByMoney", "RatioByVolume"))


def require(ok, label):
    if not ok:
        raise ValueError(label)


def amount(v):
    require(isinstance(v, str), "AMOUNT_TYPE")
    d = Decimal(v)
    require(d.is_finite() and 0 <= d < Decimal("1e20"), "AMOUNT_RANGE")
    return d


def query(events, kind, req):
    group = [e for e in events if e.get("kind") == kind and e.get("request_id") == req]
    require(bool(group) and all(e.get("domain") == "Trader"
            and e.get("connection") == "primary" and e.get("error_id") in (None, 0)
            for e in group) and group[-1].get("is_last") is True
            and sum(e.get("is_last") is True for e in group) == 1, "QUERY_INCOMPLETE")
    require(all(isinstance(e.get("data"), dict) or
            (e.get("data") is None and e.get("is_last") is True) for e in group), "QUERY_ROW")
    return [e["data"] for e in group if isinstance(e["data"], dict)]


def only(rows, label):
    require(len(rows) == 1, label)
    return rows[0]


def trade_map(rows):
    result = {}
    for t in rows:
        key = tuple(t[k].strip() for k in ("TradingDay", "ExchangeID", "InstrumentID", "TradeID"))
        require(all(key) and key not in result, "TRADE_ID_SCOPE")
        result[key] = t
    return result


def inventory(rows, day):
    preserved = {}
    seen = set()
    today = 0
    for row in rows:
        qty = row["Position"]
        require(type(qty) is int and qty >= 0 and row["LongFrozen"] == row["ShortFrozen"] == 0,
                "POSITION_QUANTITY_OR_FREEZE")
        if qty == 0:
            require(row["TodayPosition"] == 0, "ZERO_POSITION_SCOPE")
            continue
        require(row["TradingDay"] == day and row["ExchangeID"] == "SHFE"
                and row["PosiDirection"] in ("2","3") and row["InstrumentID"]
                and row["HedgeFlag"] and isinstance(row["InvestUnitID"], str)
                and type(row["YdPosition"]) is int and row["YdPosition"] >= 0
                and ((row["PositionDate"] == "1" and row["TodayPosition"] == qty)
                     or (row["PositionDate"] == "2" and row["TodayPosition"] == 0)),
                "POSITION_SCOPE")
        key = tuple(row[k] for k in ("InstrumentID","PosiDirection","HedgeFlag","PositionDate","InvestUnitID"))
        require(key not in seen, "DUPLICATE_POSITION")
        seen.add(key)
        if key == ("rb2701","2","1","1",""):
            today = qty
        else:
            preserved[key] = (qty,row["TodayPosition"],row["YdPosition"])
    return preserved,today


def summarize(run):
    raw = (run / "events.jsonl").read_bytes()
    events = [json.loads(line) for line in raw.splitlines()]
    summary = json.loads((run / "summary.json").read_bytes())
    require(summary.get("environment") == "simnow" and summary.get("mode") == "--commission-test"
            and summary.get("status") == "PASS" and summary.get("orders_submitted") == 4
            and type(summary.get("settlement_confirmed")) is bool
            and summary.get("event_count") == len(events)
            and summary.get("binding_revision") == "f5d1e3244bb1e8831742e0efbe7a707780e39261"
            and summary.get("md_library_sha256") == "204ad48dd082b2282422c5826b3d006d7e865833ae91556d6cf7c6aea8c56a18"
            and summary.get("trader_library_sha256") == "8f919d0f75f407b0d7960358acee5f55864744be589f16cb545a91ab8cb80403"
            and all(summary.get(k) == "v6.7.13_20260225 14:16:30.12079"
                    for k in ("md_api_version", "trader_api_version")), "TRIAL_NOT_COMPLETE")
    require(not any(e.get("kind") == "front_disconnected" for e in events), "DISCONNECTED")
    confirmations = [e for e in events if e.get("kind") == "settlement_confirmation"]
    approvals = [e for e in events if e.get("kind") == "commission_settlement_confirmation_authorized"]
    if summary["settlement_confirmed"]:
        approval = only(approvals, "SETTLEMENT_OPT_IN")
        require(approval.get("request_id") == 19 and approval.get("data") ==
                {"environment":"simnow","mode":"--commission-test",
                 "authorization":"EXPLICIT_OPERATOR_OPT_IN"}, "SETTLEMENT_OPT_IN")
        only(query(events, "settlement_confirmation", 19), "SETTLEMENT_CONFIRMATION")
        require(len(confirmations) == 1 and events.index(approval) < events.index(confirmations[0])
                and all(events.index(confirmations[0]) < i for i,e in enumerate(events)
                        if e.get("kind") == "test_insert"), "SETTLEMENT_CONFIRMATION_ORDER")
    else:
        require(not approvals and not confirmations, "UNEXPECTED_SETTLEMENT_CONFIRMATION")
    login = only(query(events, "login", 1), "TRADER_LOGIN")
    day = login["TradingDay"]
    require(len(day) == 8 and day.isdigit(), "LOGIN_DAY")
    definition = only([r for r in query(events, "instrument", 45)
                       if r.get("InstrumentID") == "rb2701"], "INSTRUMENT_SCOPE")
    require(definition.get("ExchangeID") == "SHFE" and definition.get("ProductClass") == "1"
            and type(definition.get("VolumeMultiple")) is int
            and definition["VolumeMultiple"] > 0, "FUTURE_SCOPE")
    multiplier = Decimal(definition["VolumeMultiple"])
    rate_before = only(query(events, "commission_rate", 46), "RATE_BEFORE")
    rate_after = only(query(events, "commission_rate", 48), "RATE_AFTER")
    for req, row in ((46, rate_before), (48, rate_after)):
        filters = [e for e in events if e.get("kind") == "commission_rate_filter"
                   and e.get("request_id") == req]
        require(only(filters, "RATE_FILTER").get("data") ==
                {"InstrumentID":"rb2701","ExchangeID":"SHFE"}
                and row.get("InstrumentID") == "rb2701"
                and row.get("ExchangeID") in ("", "SHFE")
                and row.get("BizType") in ("", "1")
                and row.get("InvestorRange") == "3" and row.get("InvestUnitID") == "",
                "RATE_SCOPE")
    rates = {k: amount(rate_before[k]) for k in RATE_FIELDS}
    stable = rate_before == rate_after

    def account(req):
        row = only([r for r in query(events, "account", req)
                    if r.get("CurrencyID") == "CNY"], "ACCOUNT_SCOPE")
        require(row.get("TradingDay") == day and row.get("account_alias") == "A",
                "ACCOUNT_DAY")
        return amount(row["Commission"])

    def quiet(req):
        end = only([e["data"] for e in events if e.get("kind") == "test_query_cut_end"
                    and e.get("request_id") == req-4], "QUERY_CUT")
        return end.get("same_session") is True and end.get("queue_and_epoch_valid") is True

    baseline,today = inventory(query(events,"position",40), day)
    require(today == 0, "INITIAL_TARGET_TODAY_NONZERO")
    previous_account = account(44)
    previous_quiet = quiet(44)
    previous = trade_map(query(events, "trade", 43))
    legs = []
    for req, quantity, offset in ((200,1,"0"),(220,1,"3"),(240,2,"0"),(260,2,"3")):
        marker = only([e["data"] for e in events if e.get("kind") == "commission_leg_observation"
                       and e.get("request_id") == req], "LEG_MARKER")
        account_id, trade_id = marker["final_account_request_id"], marker["final_trade_request_id"]
        require((account_id,trade_id) in ((req+6,req+5),(req+11,req+10)), "LEG_QUERY_SCOPE")
        preserved,today = inventory(query(events,"position",account_id-4), day)
        require(preserved == baseline and today == (quantity if offset == "0" else 0),
                "BASELINE_INVENTORY_CHANGED")
        current = trade_map(query(events,"trade",trade_id))
        require(all(k in current and current[k] == v for k,v in previous.items()), "TRADE_HISTORY_CHANGED")
        new = [v for k,v in current.items() if k not in previous]
        require(new and all(t["TradingDay"] == day and t["InstrumentID"] == "rb2701"
                and t["ExchangeID"] == "SHFE" and t["OffsetFlag"] == offset
                and t["HedgeFlag"] == "1" and t["Direction"] == ("0" if offset=="0" else "1")
                and t["OrderRef"].strip() == marker["OrderRef"].strip()
                and bool(t["OrderSysID"].strip()) and type(t["Volume"]) is int and t["Volume"] > 0
                for t in new) and len({t["OrderSysID"].strip() for t in new}) == 1
                and sum(t["Volume"] for t in new) == quantity, "UNRELATED_OR_INCOMPLETE_FILLS")
        prefix = "Open" if offset == "0" else "CloseToday"
        parts = [(amount(t["Price"]), Decimal(t["Volume"])) for t in new]
        rm, rv = rates[prefix+"RatioByMoney"], rates[prefix+"RatioByVolume"]
        raw_fees = [q*(p*multiplier*rm+rv) for p,q in parts]
        total = account(account_id)
        current_quiet = quiet(account_id)
        delta = total-previous_account
        candidates = {"raw":sum(raw_fees),
            "per_fill_half_up":sum(f.quantize(CENT,rounding=ROUND_HALF_UP) for f in raw_fees),
            "per_fill_half_even":sum(f.quantize(CENT,rounding=ROUND_HALF_EVEN) for f in raw_fees),
            "per_fill_truncate":sum(f.quantize(CENT,rounding=ROUND_DOWN) for f in raw_fees),
            "per_lot_half_up":sum((f/q).quantize(CENT,rounding=ROUND_HALF_UP)*q
                                  for f,(_,q) in zip(raw_fees,parts)),
            "per_order_half_up":sum(raw_fees).quantize(CENT,rounding=ROUND_HALF_UP)}
        # A prior external SimNow observation, independently reproduced in
        # the owner's 20261211 trial. Not a declared fee or settlement rate.
        candidates["raw_plus_half_cent_per_lot_observation"] = (
            candidates["raw"] + Decimal("0.005") * quantity)
        comparable = stable and previous_quiet and current_quiet
        legs.append({"offset":offset,"quantity":quantity,
                     "fills":[{"price":str(p),"quantity":int(q)} for p,q in parts],
                     "account_commission_delta":str(delta),
                     "query_cuts_quiet":previous_quiet and current_quiet,
                     "candidate_totals":{k:str(v) for k,v in candidates.items()} if stable else None,
                     "equal_candidates": [k for k,v in candidates.items() if delta==v]
                         if comparable else None,
                     "near_candidates_diagnostic": [k for k,v in candidates.items()
                         if abs(delta-v) <= OBSERVATION_TOLERANCE] if comparable else None,
                     "delta_minus_raw_per_lot": str((delta-candidates["raw"])/quantity)
                         if comparable else None})
        previous,previous_account,previous_quiet = current,total,current_quiet
    return {"status":"INTRADAY_OBSERVATION_ONLY","trading_day":day,"instrument":"rb2701",
            "events_sha256":hashlib.sha256(raw).hexdigest(),"rate_before_after_equal":stable,
            "rates_before":{k:str(v) for k,v in rates.items()},"legs":legs,
            "near_candidate_absolute_tolerance_cny":str(OBSERVATION_TOLERANCE),
            "baseline_inventory_restored":True,"preserved_position_buckets":len(baseline),
            "settlement_confirmation_observed":summary["settlement_confirmed"],
            "settlement_verified":False,"rate_effective_time_verified":False,
            "production_acceptance":False}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    args = parser.parse_args()
    try:
        with localcontext() as ctx:
            ctx.prec = 100
            result = summarize(args.run)
    except (OSError, ValueError, KeyError, TypeError, ArithmeticError) as e:
        # Only our fixed diagnostic labels are safe to print; never raw exception data.
        label = str(e) if type(e) is ValueError and str(e).isupper() and str(e).replace("_","").isalnum() else "INVALID_CAPTURE"
        print(json.dumps({"status":"BLOCKED","reason":label}))
        return 2
    print(json.dumps(result,indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
