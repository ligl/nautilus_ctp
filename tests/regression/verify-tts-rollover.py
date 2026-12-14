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


class EvidenceError(ValueError):
    """Fixed diagnostic label, safe to export without private row data."""

    def __init__(self, label, diagnostics=None):
        super().__init__(label)
        self.diagnostics = diagnostics


def require(condition, label):
    if not condition:
        raise EvidenceError(label)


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


def carry_detail_diagnostics(details, seed_details, carry, day):
    # Only export validated dates, known symbols, quantities and match flags.
    # TradeID and all account/identity strings stay local.
    def date(value):
        if value == "":
            return "EMPTY"
        if isinstance(value, str) and len(value) == 8 and value.isascii() and value.isdigit():
            try:
                datetime.strptime(value, "%Y%m%d")
                return value
            except ValueError:
                pass
        return "INVALID"

    def key(row):
        return (row["InstrumentID"], row["TradeID"], row["Direction"])

    def unit_shape(value):
        if not isinstance(value, str):
            return {"kind": "NON_STRING"}
        kind = ("EMPTY" if not value else "SPACE_ONLY" if not value.strip(" ")
                else "ESCAPED_OR_BACKSLASH" if "\\" in value
                else "ASCII_PRINTABLE" if value.isascii() and value.isprintable()
                else "OTHER")
        return {"kind": kind, "captured_length": len(value)}

    result = []
    for row in details:
        if row["Volume"] == 0:
            continue
        prior = [r for r in seed_details if r["Volume"] != 0 and key(r) == key(row)]
        fills = [f for f in carry["opening_fills"] if key(f) == key(row)]
        result.append({
            "instrument": row["InstrumentID"] if row["InstrumentID"] in TARGETS else "OTHER",
            "volume": row["Volume"] if type(row["Volume"]) is int else None,
            "open_date": date(row["OpenDate"]),
            "detail_trading_day": date(row["TradingDay"]),
            "exchange_matches": row["ExchangeID"] == "SHFE",
            "hedge_matches": row["HedgeFlag"] == "1",
            "invest_unit_empty": row["InvestUnitID"] == "",
            "detail_unit_shape": unit_shape(row["InvestUnitID"]),
            "seed_detail_unit_shapes": [unit_shape(r["InvestUnitID"]) for r in prior],
            "unit_matches_seed_detail": len(prior) == 1 and row["InvestUnitID"] == prior[0]["InvestUnitID"],
            "unit_matches_other_nonzero_detail": any(
                other is not row and other["Volume"] != 0
                and other["InvestUnitID"] == row["InvestUnitID"] for other in details),
            "detail_identity_matches_login": row.get("identity_evidence") == {
                "broker": "MATCH", "subject_vs_login_user": "MATCH"},
            "seed_detail_identity_matches_login": len(prior) == 1 and prior[0].get("identity_evidence") == {
                "broker": "MATCH", "subject_vs_login_user": "MATCH"},
            "matches_seed_fill_count": len(fills),
            "matches_seed_detail_count": len(prior),
            "seed_detail_open_dates": [date(r["OpenDate"]) for r in prior],
            "seed_detail_trading_days": [date(r["TradingDay"]) for r in prior],
            "seed_trade_dates": [date(f.get("TradeDate")) for f in fills],
        })
    return {"seed_day": carry["day"], "trading_day": day, "nonzero_details": result}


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
            try:
                old_details(details, c, day)
            except EvidenceError as error:
                seed_events, _, _, _ = read_capture(seed_run, "--multi-rollover-open")
                diagnostic = carry_detail_diagnostics(details, rows(seed_events, "position_detail", 61), c, day)
                diagnostic.update(positions=pos, frozen=frozen, active_orders=active,
                                  query_order_rows=len(orders), query_trade_rows=len(trades),
                                  events_sha256=digest)
                raise EvidenceError(str(error), diagnostic) from None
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



# Only fields actually present in the TTS capture are compared. Mutable
# order states are separate from immutable identity/terms; a private replay
# can contain intermediate states before the final queried state.
ORDER_TERMS = ("OrderRef", "FrontID", "SessionID", "Direction", "CombOffsetFlag",
               "CombHedgeFlag", "InvestUnitID", "InsertDate", "InsertTime",
               "OrderPriceType", "TimeCondition", "VolumeCondition",
               "ContingentCondition", "ForceCloseReason", "VolumeTotalOriginal", "LimitPrice")
ORDER_STATE = ("OrderStatus", "OrderSubmitStatus", "VolumeTraded", "VolumeTotal", "CancelTime")
TRADE_FACTS = ("OrderSysID", "OrderRef", "Direction", "OffsetFlag", "HedgeFlag",
               "Volume", "Price", "TradeDate", "TradeTime", "commission_source")


def native_key(row, field):
    day = row["TradingDay"]
    datetime.strptime(day, "%Y%m%d")
    value = row[field].strip()
    require(len(day) == 8 and row["ExchangeID"] == "SHFE"
            and row["InstrumentID"] in TARGETS and value
            and value.isascii() and value.isprintable() and ":" not in value
            and "\\" not in value, "NATIVE_IDENTITY")
    require(row.get("account_alias") == "A"
            and row.get("identity_subject") == "InvestorID"
            and row.get("identity_evidence") == {
                "broker": "MATCH", "subject_vs_login_user": "MATCH"}, "ROW_IDENTITY")
    return (row["ExchangeID"], row["InstrumentID"], day, value)


def indexed(raw, field, facts, *, repeat=False):
    result = {}
    for row in raw:
        key = native_key(row, field)
        values = tuple(row[name].strip() if name in ("OrderRef", "OrderSysID")
                       else row[name] for name in facts)
        if key in result:
            require(repeat and result[key] == values, "DUPLICATE_OR_CONFLICTING_IDENTITY")
        result[key] = values
    return result


def query_facts(orders, trades, day):
    order_index = indexed(orders, "OrderSysID", ORDER_TERMS + ORDER_STATE)
    trade_index = indexed(trades, "TradeID", TRADE_FACTS)
    order_by_key = {native_key(row, "OrderSysID"): row for row in orders}
    totals = Counter()
    for row in trades:
        require(row["TradingDay"] == day and type(row["Volume"]) is int
                and row["Volume"] > 0, "TRADE_SCOPE")
        key = native_key(row, "OrderSysID")
        require(key in order_index, "TRADE_WITHOUT_ORDER")
        original = order_by_key[key]
        require(row["OrderRef"].strip() == original["OrderRef"].strip()
                and row["Direction"] == original["Direction"]
                and row["OffsetFlag"] == original["CombOffsetFlag"]
                and row["HedgeFlag"] == original["CombHedgeFlag"], "ORDER_TRADE_TERMS")
        totals[key] += row["Volume"]
    for row in orders:
        require(row["TradingDay"] == day and type(row["VolumeTraded"]) is int
                and type(row["VolumeTotalOriginal"]) is int
                and 0 <= row["VolumeTraded"] <= row["VolumeTotalOriginal"]
                and totals[native_key(row, "OrderSysID")] == row["VolumeTraded"],
                "ORDER_TRADE_QUANTITY")
    return order_index, trade_index


def callback_rows(events, kind):
    selected = [e for e in events if e["kind"] == kind]
    require(all(e.get("domain") == "Trader" and e.get("connection") == "primary"
                and isinstance(e.get("data"), dict) for e in selected), "PRIVATE_CALLBACK")
    return [e["data"] for e in selected]


def audit_observation(directory, observation, seed_day, seed_orders, seed_trades, pending):
    modes = {}
    queries = {}
    for mode in ("QUICK", "RESTART"):
        run = Path((directory / (observation.name + "-" + mode + "-run")).read_text().strip())
        proof = observe(run, directory, mode)
        stored = read_json(observation / (mode + ".json"))
        require(all(stored.get(k) == v for k, v in proof.items()), "OBSERVATION_PROOF_CHANGED")
        e, _, day, digest = read_capture(run, "--read-only")
        require(day == proof["trading_day"] and digest == proof["events_sha256"], "OBSERVATION_CHANGED")
        orders, trades = query_facts(rows(e, "order", 12), rows(e, "trade", 13), day)
        private_rows = callback_rows(e, "trade_update")
        private = indexed(private_rows, "TradeID", TRADE_FACTS, repeat=True)
        # Compare the actual immutable fields, not just callback counts.
        common = private.keys() & trades.keys()
        require(all(private[k] == trades[k] for k in common), "PRIVATE_QUERY_TRADE_CONFLICT")
        historical = private.keys() & seed_trades.keys()
        require(all(private[k] == seed_trades[k] for k in historical), "PRIVATE_SEED_TRADE_CONFLICT")
        unknown = private.keys() - trades.keys() - seed_trades.keys()
        prior_orders = {}
        for row in callback_rows(e, "order_update"):
            # Some intermediate callbacks have no confirmed system ID.
            if not row.get("OrderSysID", "").strip():
                continue
            key = native_key(row, "OrderSysID")
            if key in pending:
                terms = indexed([row], "OrderSysID", ORDER_TERMS)[key]
                require(terms == seed_orders[key][:len(ORDER_TERMS)], "PRIOR_ORDER_TERMS_CONFLICT")
                if row["OrderStatus"] in ("0", "2", "4", "5") or row["OrderSubmitStatus"] == "4":
                    # Report observed terminal-like native status only, not
                    # a synthesized Nautilus cancellation or expiry event.
                    prior_orders.setdefault(key, set()).add((row["OrderStatus"], row["OrderSubmitStatus"]))
        require(all(len(states) == 1 for states in prior_orders.values()), "PRIOR_ORDER_STATUS_CONFLICT")
        queries[mode] = (orders, trades, day)
        modes[mode] = {
            "status": proof["status"], "trading_day": day, "events_sha256": digest,
            "query_orders": len(orders), "query_trades": len(trades),
            "positions": proof["positions"], "frozen": proof["frozen"],
            "active_orders": proof["active_orders"],
            "private_trade_callbacks": len(private_rows), "private_unique_trades": len(private),
            "private_matching_query": len(common), "private_matching_seed": len(historical),
            "private_unmatched_trades": len(unknown),
            "seed_pending_terminal_callback_count": len(prior_orders),
            "same_day_seed_orders_equal": orders == seed_orders if day == seed_day else None,
            "same_day_seed_trades_equal": trades == seed_trades if day == seed_day else None,
            "same_day_seed_inventory_equal": (
                proof["positions"] == {k: [1, 0] for k in TARGETS}
                and proof["frozen"] == proof["active_orders"] == 2) if day == seed_day else None,
        }
    return {"modes": modes,
            "query_identity_and_state_equal": queries["QUICK"] == queries["RESTART"],
            "inventory_equal": all(modes["QUICK"][k] == modes["RESTART"][k]
                                   for k in ("positions", "frozen", "active_orders")),
            "private_stream_coverage": "UNPROVEN"}


def audit(directory):
    run = Path((directory / "seed-run").read_text().strip())
    seed = verify_seed(directory, run)
    proof = read_json(directory / "seed-proof.json")
    require(all(proof.get(k) == v for k, v in seed.items()), "SEED_PROOF_CHANGED")
    e, _, day, digest = read_capture(run, "--multi-rollover-open")
    require(day == seed["trading_day"] and digest == seed["events_sha256"], "SEED_CHANGED")
    seed_orders, seed_trades = query_facts(rows(e, "order", 62), rows(e, "trade", 63), day)
    pending = {native_key(o, "OrderSysID") for o in carry_state(directory)["pending_orders"]}
    require(len(pending) == 2 and pending <= seed_orders.keys(), "PENDING_ORDER_IDENTITY")
    # Each pair is independent. An interrupted pair is not silently accepted
    # and no new capture or online request is issued by this offline audit.
    results = []
    incomplete = 0
    for observation in sorted(directory.glob("observe.*")):
        if not observation.is_dir():
            continue
        if not all((observation / (mode + ".json")).is_file()
                   and (directory / (observation.name + "-" + mode + "-run")).is_file()
                   for mode in ("QUICK", "RESTART")):
            incomplete += 1
            continue
        results.append(audit_observation(directory, observation, day, seed_orders, seed_trades, pending))
    require(bool(results), "NO_COMPLETE_OBSERVATION_PAIR")
    return {
        "status": "OFFLINE_EVIDENCE_AUDITED", "seed_day": day, "seed_events_sha256": digest,
        "seed_orders": len(seed_orders), "seed_trades": len(seed_trades),
        "complete_observation_pairs": len(results), "incomplete_observation_pairs": incomplete,
        "observations": results, "cross_session_account_linkage": "UNPROVEN",
        "historical_fee_evidence": "ABSENT_FROM_TTS_TRADE",
        "historical_core_cache": "NOT_CAPTURED_BY_NATIVE_PROBE",
        "full_core_economic_replay": "BLOCKED_MISSING_ECONOMIC_AND_CACHE_EVIDENCE",
    }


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
    diagnostic = carry_detail_diagnostics(
        [dict(details[0], TradingDay="20261213"), details[1]], details, carry, "20261214")
    assert diagnostic["nonzero_details"][0]["detail_trading_day"] == "20261213"
    assert diagnostic["nonzero_details"][0]["matches_seed_fill_count"] == 1
    assert diagnostic["nonzero_details"][0]["matches_seed_detail_count"] == 1
    assert "TradeID" not in json.dumps(diagnostic)
    for value, kind in (("", "EMPTY"), ("   ", "SPACE_ONLY"),
                        ("\\x81", "ESCAPED_OR_BACKSLASH"), ("PRIVATE-UNIT", "ASCII_PRINTABLE")):
        changed = dict(details[0], InvestUnitID=value)
        row = carry_detail_diagnostics([changed], details, carry, "20261214")["nonzero_details"][0]
        assert row["detail_unit_shape"]["kind"] == kind
        assert row["unit_matches_seed_detail"] == (value == "")
        assert "PRIVATE-UNIT" not in json.dumps(row)
    for bad in (details[:1], [details[0], dict(details[1], TradeID="different")]):
        try:
            old_details(bad, carry, "20261214")
        except ValueError:
            pass
        else:
            raise AssertionError("unproven carry accepted")
    # Identity, immutable trade facts, raw ID reuse and no inferred fills.
    scope = dict(account_alias="A", identity_subject="InvestorID",
                 identity_evidence={"broker": "MATCH", "subject_vs_login_user": "MATCH"},
                 ExchangeID="SHFE", InstrumentID="rb2701", TradingDay="20261214",
                 OrderSysID=" 42", OrderRef="101", Direction="0")
    order = dict.fromkeys(ORDER_TERMS + ORDER_STATE, "")
    order.update(scope, CombOffsetFlag="0", CombHedgeFlag="1", VolumeTotalOriginal=1,
                 VolumeTraded=1, VolumeTotal=0, OrderStatus="0", OrderSubmitStatus="3",
                 LimitPrice="3100")
    trade = dict(scope, TradeID="75", OffsetFlag="0", HedgeFlag="1", Volume=1,
                 Price="3100", TradeDate="20261214", TradeTime="09:00:01",
                 commission_source="ABSENT_FROM_CTP_TRADE")
    oi, ti = query_facts([order], [trade], "20261214")
    assert len(oi) == len(ti) == 1
    assert indexed([trade, trade], "TradeID", TRADE_FACTS, repeat=True) == ti
    next_trade = dict(trade, TradingDay="20261215")
    assert len(indexed([trade, next_trade], "TradeID", TRADE_FACTS)) == 2
    cases = (
        lambda: query_facts([], [trade], "20261214"),
        lambda: query_facts([order], [], "20261214"),
        lambda: query_facts([order], [trade, trade], "20261214"),
        lambda: query_facts([order], [dict(trade, Direction="1")], "20261214"),
        lambda: indexed([trade, dict(trade, Price="3101")], "TradeID", TRADE_FACTS, repeat=True),
        lambda: native_key(dict(trade, identity_evidence={}), "TradeID"),
    )
    for case in cases:
        try:
            case()
        except EvidenceError:
            pass
        else:
            raise AssertionError("invalid native identity or trade evidence accepted")
    return {"status": "SELF_TEST_PASS"}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("mode", choices=("self-test", "preflight", "observe", "seed", "resume", "audit"))
    p.add_argument("run", type=Path, nargs="?")
    p.add_argument("--directory", type=Path)
    p.add_argument("--replay", choices=("QUICK", "RESTART"), default="QUICK")
    a = p.parse_args()
    try:
        r = (self_test() if a.mode == "self-test" else audit(a.directory) if a.mode == "audit"
             else verify_seed(a.directory, a.run) if a.mode == "seed"
             else verify_resume(a.directory, a.run) if a.mode == "resume"
             else observe(a.run, a.directory, a.replay))
    except EvidenceError as error:
        # EvidenceError contains only fixed internal labels, never raw rows.
        r = {"status": "BLOCKED_INVALID_OR_INCOMPLETE_EVIDENCE", "reason": str(error)}
        if error.diagnostics is not None:
            r["diagnostics"] = error.diagnostics
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as error:
        # Do not print exception messages: they can contain private paths or data.
        r = {"status": "BLOCKED_INVALID_OR_INCOMPLETE_EVIDENCE",
             "reason": "EVIDENCE_READ_OR_SCHEMA_ERROR", "error_type": type(error).__name__}
    r.update(environment="tts-7x24", production_admission="NONE", settlement_verified=False,
             nautilus_engine_involved=False, remote_snapshot_atomicity="UNPROVEN")
    print(json.dumps(r, indent=2))
    raise SystemExit(0 if r["status"] in ("SELF_TEST_PASS", "PREFLIGHT_CLEAR", "SEEDED",
                                         "CARRY_READY", "WAITING_FOR_NEW_TRADER_DAY", "TTS_ROLLOVER_OBSERVED",
                                         "OFFLINE_EVIDENCE_AUDITED") else 2)
