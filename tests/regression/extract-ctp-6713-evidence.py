#!/usr/bin/env python3
"""Extract minimal domain evidence from already inventoried local captures.
No network, SDK, credentials, settlement body, or raw native identifiers.
All identity aliases are random-key HMACs local to this invocation.
"""
import argparse
from collections import Counter
from decimal import Decimal, InvalidOperation
import hashlib
import hmac
import json
from pathlib import Path
import re
import secrets

RUN = re.compile(r"simnow(?:-first)?/run-[0-9]+-[0-9]+")
SELECTED = {
    "simnow-first/run-1796016613241141993-113",
    "simnow-first/run-1796016631944448946-137",
    "simnow-first/run-1796043633145751686-918",
    "simnow-first/run-1796043683718570121-940",
    "simnow-first/run-1796050040480675826-8",
    "simnow-first/run-1796050281212023716-8",
    "simnow/run-1796050281247158760-6",
    "simnow-first/run-1796050517411510530-11",
    "simnow-first/run-1796050543882592444-192",
    "simnow-first/run-1796050571254687386-227",
    "simnow/run-1795859528498101440-310",
    "simnow/run-1795876543100280362-3",
    "simnow/run-1795876578845917616-25",
    "simnow-first/run-1796268486418368210-6",
    "simnow-first/run-1796268509783755326-6",
}
ORDER = ("OrderStatus", "OrderSubmitStatus", "Direction", "CombOffsetFlag", "CombHedgeFlag",
         "VolumeTotalOriginal", "VolumeTraded", "VolumeTotal", "InsertDate", "InsertTime", "CancelTime",
         "OrderPriceType", "TimeCondition", "VolumeCondition", "ContingentCondition", "ForceCloseReason",
         "IsAutoSuspend", "UserForceClose")
POSITION = ("PosiDirection", "HedgeFlag", "PositionDate", "Position", "YdPosition", "TodayPosition",
            "LongFrozen", "ShortFrozen")
TRADE = ("Direction", "OffsetFlag", "HedgeFlag", "Volume", "TradeDate", "TradeTime", "SequenceNo", "TradeSource")
DETAIL = ("Direction", "HedgeFlag", "OpenDate", "Volume", "CloseVolume", "TimeFirstVolume",
          "TradeType", "SpecPosiType")
SCOPE = ("InstrumentID", "ExchangeID", "TradingDay")
KINDS = {"order": ORDER, "order_update": ORDER, "position": POSITION,
         "trade": TRADE, "trade_update": TRADE, "position_detail": DETAIL}

def alias(key, field, value):
    if not isinstance(value, (str, int)) or isinstance(value, bool):
        return None
    if isinstance(value, str) and not value.strip():
        return "EMPTY"
    # Exact native spelling; preserve spaces rather than normalizing.
    return hmac.new(key, json.dumps([field, value], ensure_ascii=True).encode(), hashlib.sha256).hexdigest()[:32]

def safe_scalar(v):
    return v if type(v) is int or (isinstance(v, str) and re.fullmatch(r"[A-Za-z0-9_.:+ -]{0,48}", v)) else None

def fields(row, names):
    return {name: safe_scalar(row.get(name)) for name in names}

def residual(row):
    try:
        def amount(name):
            value = Decimal(str(row[name]))
            if not value.is_finite() or abs(value) > Decimal("1e20"):
                raise ValueError(name)
            return value
        lock = sum(amount(k) for k in ("CurrMargin", "FrozenMargin", "FrozenCash", "FrozenCommission"))
        return {"balance_minus_available_minus_actual_locks": str(amount("Balance") - amount("Available") - lock),
                "balance_minus_pnl_minus_available_minus_actual_locks": str(amount("Balance") - amount("PositionProfit") - amount("Available") - lock),
                "position_profit_nonzero": amount("PositionProfit") != 0,
                "current_margin_nonzero": amount("CurrMargin") != 0,
                "frozen_commission_nonzero": amount("FrozenCommission") != 0}
    except (KeyError, ValueError, InvalidOperation):
        return {"status": "INCOMPLETE_NUMERIC_FIELDS"}

def observation(event, key, index):
    row = event.get("data")
    kind = event.get("kind")
    out = {"line": index, "kind": kind, "domain": safe_scalar(event.get("domain")),
           "connection": safe_scalar(event.get("connection")), "request_id": safe_scalar(event.get("request_id")),
           "is_last": event.get("is_last") if type(event.get("is_last")) is bool else None,
           "error_id": safe_scalar(event.get("error_id")), "received_ns": safe_scalar(event.get("received_ns")),
           "payload": "OBJECT" if isinstance(row, dict) else "NULL_OR_OTHER"}
    if not isinstance(row, dict):
        return out
    if kind in KINDS:
        out["data"] = fields(row, SCOPE + KINDS[kind])
        for field in ("OrderRef", "OrderSysID", "TradeID", "FrontID", "SessionID", "InvestUnitID"):
            if field in row:
                out["data"][field + "_alias"] = alias(key, field, row[field])
        if kind in ("trade", "trade_update"):
            out["data"]["Price_alias"] = alias(key, "Price", row.get("Price"))
            if "BrokerOrderSeq" in row:
                out["data"]["BrokerOrderSeq_alias"] = alias(key, "BrokerOrderSeq", row["BrokerOrderSeq"])
    elif kind == "account":
        out["data"] = {**fields(row, ("TradingDay", "CurrencyID", "SettlementID")), **residual(row)}
    elif kind == "login":
        out["data"] = fields(row, ("TradingDay",))
        for field in ("FrontID", "SessionID", "MaxOrderRef"):
            out["data"][field + "_alias"] = alias(key, field, row.get(field))
    elif kind == "settlement_statement":
        out["data"] = fields(row, ("TradingDay", "SettlementID", "SequenceNo", "content_bytes"))
        out["data"]["body_hash_present"] = isinstance(row.get("content_sha256"), str)
    elif kind in ("commission_rate", "margin_rate", "broker_trading_params"):
        out["data"] = fields(row, SCOPE + ("InvestorRange", "HedgeFlag", "BizType", "IsRelative", "MarginPriceType", "AvailIncludeCloseProfit"))
    elif kind in ("private_sequence", "front_info"):
        out["data"] = fields(row, ("SequenceNo", "QryFreq", "FTDPkgFreq"))
    if "data" in out:
        evidence = row.get("identity_evidence")
        if isinstance(evidence, dict):
            out["data"]["identity_evidence"] = {k: v if v in ("MATCH", "DIFFERENT", "EMPTY", "UNVERIFIED") else "UNKNOWN" for k in ("broker", "subject_vs_login_user") for v in (evidence.get(k),)}
    return out

def trade_sequence_counts(events):
    """Count candidate sequence observations, never certify ordering/coverage.

    Group by connection, raw contract, trading/civil date, second, hedge,
    affected physical side. Separate query from private observations. No
    identifiers or individual sequence numbers are returned by this summary.
    Repeated callbacks can contribute to a group; counts are observations.
    """
    counts = Counter()
    groups = {}
    for event in events:
        kind, row = event.get("kind"), event.get("data")
        if event.get("domain") != "Trader" or kind not in ("trade", "trade_update") or not isinstance(row, dict):
            continue
        counts[(kind, "rows")] += 1
        seq = row.get("SequenceNo")
        if type(seq) is int:
            counts[(kind, "integer_sequence")] += 1
        if type(seq) is int and seq > 0:
            counts[(kind, "positive_sequence")] += 1
        offset, direction = row.get("OffsetFlag"), row.get("Direction")
        if offset not in ("0", "1") or direction not in ("0", "1"):
            continue
        scope = tuple(row.get(k) for k in ("ExchangeID", "InstrumentID", "TradingDay", "TradeDate", "TradeTime", "HedgeFlag"))
        if not all(isinstance(v, str) and v for v in scope):
            continue
        held_side = direction if offset == "0" else ("1" if direction == "0" else "0")
        connection = event.get("connection")
        if not isinstance(connection, str) or not connection:
            continue
        group = groups.setdefault((kind, connection, *scope, held_side), {"0": [], "1": []})
        group[offset].append(seq)
    for (kind, *_), group in groups.items():
        if not group["0"] or not group["1"]:
            continue
        counts[(kind, "same_second_mixed_groups")] += 1
        a, b = group["0"], group["1"]
        if all(type(v) is int and v > 0 for v in a + b) and set(a).isdisjoint(b):
            counts[(kind, "mixed_groups_with_distinct_positive_cross_offset_sequence")] += 1
    return {kind: {name: counts[(kind, name)] for name in (
        "rows", "integer_sequence", "positive_sequence", "same_second_mixed_groups",
        "mixed_groups_with_distinct_positive_cross_offset_sequence"
    )} for kind in ("trade", "trade_update")}

def analyze(root, manifest):
    if manifest.get("schema") != 1 or not isinstance(manifest.get("runs"), list):
        raise ValueError("expected inventory schema 1")
    key = secrets.token_bytes(32)
    state_pairs = Counter()
    seen = set()
    verified = []
    rejected = []
    detailed = {}
    sequence_counts = {}
    for run in manifest["runs"]:
        if run.get("status") != "INVENTORIED" or run.get("provenance") not in ("HISTORICAL_LABEL_ONLY", "RUNTIME_VERSION_AND_HASH_REPORTED"):
            continue
        name = run.get("run")
        if not isinstance(name, str) or RUN.fullmatch(name) is None or name in seen:
            raise ValueError("invalid or duplicate capture path")
        seen.add(name)
        try:
            path = (root / name / "events.jsonl").resolve()
            if not path.is_relative_to(root):
                raise ValueError("path outside capture root")
            raw = path.read_bytes()
            if hashlib.sha256(raw).hexdigest() != run.get("events_sha256"):
                raise ValueError("capture hash changed")
            events = [json.loads(line) for line in raw.splitlines()]
            if len(events) != run.get("rows") or not all(isinstance(e, dict) for e in events):
                raise ValueError("capture row count or shape changed")
        except (OSError, ValueError):
            rejected.append(name)
            continue
        verified.append(name)
        sequence_counts[name] = trade_sequence_counts(events)
        for event in events:
            data = event.get("data")
            if event.get("kind") not in ("order", "order_update") or event.get("domain") != "Trader" or not isinstance(data, dict):
                continue
            exchange = safe_scalar(data.get("ExchangeID")) or "UNKNOWN"
            status = safe_scalar(data.get("OrderStatus")) or "UNKNOWN"
            submit = safe_scalar(data.get("OrderSubmitStatus")) or "UNKNOWN"
            state_pairs[(exchange, event["kind"], status, submit)] += 1
        if name in SELECTED:
            kinds = set(KINDS) | {"login", "account", "settlement_statement", "commission_rate", "margin_rate", "broker_trading_params", "private_sequence", "front_info", "front_connected", "front_disconnected"}
            detailed[name] = {"events_sha256": run["events_sha256"], "published_hash": run.get("published_hash"),
                              "rows": [observation(event, key, index) for index, event in enumerate(events, 1)
                                       if event.get("kind") in kinds and event.get("domain") == "Trader"]}
    return {"schema": 1, "scope": "historical capture excerpts, not production acceptance",
            "verified_inventory_hashes": len(verified), "rejected_runs": rejected,
            "missing_selected": sorted(SELECTED - detailed.keys()),
            "order_state_counts": [{"exchange": k[0], "kind": k[1], "order_status": k[2], "submit_status": k[3], "rows": v} for k, v in sorted(state_pairs.items())],
            "selected_runs": detailed, "alias_scope": "one output only, not evidence of uniqueness",
            "trade_sequence_counts_by_run": sequence_counts,
            "trade_sequence_semantics": "UNPROVEN; counts are observations, not causal order or coverage",
            "private_stream_coverage": "UNPROVEN", "global_identity_uniqueness": "UNPROVEN"}

def self_test():
    key = b"synthetic"
    event = {"kind": "order", "domain": "Trader", "data": {"OrderSysID": "secret-id", "BrokerID": "private-broker", "OrderStatus": "3", "OrderSubmitStatus": "3", "VolumeTotal": 1}}
    result = observation(event, key, 1)
    assert result["data"]["OrderSysID_alias"] == alias(key, "OrderSysID", "secret-id")
    assert alias(key, "OrderSysID", " 1") != alias(key, "OrderSysID", "1")
    assert "secret-id" not in json.dumps(result) and "private-broker" not in json.dumps(result)
    assert residual({"Balance": "100", "Available": "90", "CurrMargin": "10", "FrozenMargin": "0",
                     "FrozenCash": "0", "FrozenCommission": "0", "PositionProfit": "2"})["balance_minus_available_minus_actual_locks"] == "0"
    base = {"ExchangeID": "DCE", "InstrumentID": "m2701", "TradingDay": "20261201",
            "TradeDate": "20261201", "TradeTime": "09:00:01", "HedgeFlag": "1",
            "TradeID": "secret-trade", "BrokerOrderSeq": 999, "Direction": "0", "OffsetFlag": "0", "SequenceNo": 7}
    opened = {"kind": "trade", "domain": "Trader", "connection": "primary", "data": base}
    closed = {**opened, "data": {**base, "Direction": "1", "OffsetFlag": "1", "SequenceNo": 8}}
    result = trade_sequence_counts([opened, closed])
    assert result["trade"]["same_second_mixed_groups"] == 1
    assert result["trade"]["mixed_groups_with_distinct_positive_cross_offset_sequence"] == 1
    assert result["trade_update"]["rows"] == 0
    assert trade_sequence_counts([opened, {**closed, "data": {**closed["data"], "SequenceNo": 7}}])["trade"]["mixed_groups_with_distinct_positive_cross_offset_sequence"] == 0
    assert trade_sequence_counts([opened, {**closed, "connection": "secondary"}])["trade"]["same_second_mixed_groups"] == 0
    excerpt = observation(opened, key, 2)["data"]
    assert excerpt["SequenceNo"] == 7 and "BrokerOrderSeq" not in excerpt
    assert excerpt["BrokerOrderSeq_alias"] == alias(key, "BrokerOrderSeq", 999)
    assert "secret-trade" not in json.dumps(excerpt)
    print("evidence excerpt self-test: PASS")

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", nargs="?", type=Path, default=Path("test_data/local/evidence/validation/ctp-6713-inventory.json"))
    parser.add_argument("--root", type=Path, default=Path("test_data/local/evidence/captures"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        print(json.dumps(analyze(args.root.resolve(), json.loads(args.inventory.read_bytes())), ensure_ascii=False, indent=2))
