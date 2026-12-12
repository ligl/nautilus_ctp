#!/usr/bin/env python3
"""Offline SHFE commission evidence discovery and bounded settlement comparison.
No SDK, network, credentials, order submission, or raw native IDs in output.
The comparison is a diagnostic, not a production fee/identity authorization.
"""
import argparse
from collections import Counter, defaultdict
from decimal import Decimal, ROUND_HALF_UP, ROUND_HALF_EVEN, ROUND_DOWN, localcontext
import hashlib
import importlib.util
from io import BytesIO
import json
from pathlib import Path
import re
import sys

CENT = Decimal("0.01")
RATE_FIELDS = tuple(p + s for p in ("Open", "Close", "CloseToday")
                    for s in ("RatioByMoney", "RatioByVolume"))
OFFSETS = {"0": "Open", "3": "CloseToday", "4": "Close"}
DIRECTIONS = {"买": "0", "卖": "1", "Buy": "0", "Sell": "1"}
SETTLEMENT_OFFSETS = {"开": "0", "平今": "3", "平昨": "4",
                      "Open": "0", "CloseToday": "3", "CloseYesterday": "4"}
DAY = re.compile(r"[0-9]{8}")
SYMBOL = re.compile(r"[a-zA-Z]+[0-9]+")
HEX = re.compile(r"[0-9a-f]{64}")


class EvidenceError(Exception):
    pass


def require(ok, label):
    if not ok:
        raise EvidenceError(label)


def decimal(value):
    require(isinstance(value, (str, int, Decimal)) and not isinstance(value, bool),
            "INVALID_DECIMAL_TYPE")
    v = Decimal(value)
    require(v.is_finite() and 0 <= v < Decimal("1e20"), "INVALID_DECIMAL_VALUE")
    return v


def round_cent(value, mode=ROUND_HALF_UP):
    return value.quantize(CENT, rounding=mode)


def load_run(run):
    raw = (run / "events.jsonl").read_bytes()
    summary = json.loads((run / "summary.json").read_bytes())
    events = [json.loads(line, parse_float=Decimal) for line in raw.splitlines()]
    require(summary.get("sdk_version") == "6.7.13" and
            summary.get("environment") in ("simnow", "simnow-first"), "OTHER_SDK_OR_ENV")
    require(summary.get("binding_revision") == "f5d1e3244bb1e8831742e0efbe7a707780e39261"
            and all(isinstance(summary.get(k), str) and re.match(r"^v6\.7\.13(?:$|[_ ])", summary[k])
                    for k in ("md_api_version", "trader_api_version"))
            and all(isinstance(summary.get(k), str) and HEX.fullmatch(summary[k])
                    for k in ("md_library_sha256", "trader_library_sha256")),
            "RUNTIME_PROVENANCE_MISSING")
    require(summary.get("mode") == "--read-only" and summary.get("orders_submitted") == 0
            and summary.get("settlement_confirmed") is False, "NOT_READ_ONLY_CAPTURE")
    require(summary.get("status") == "PASS" and len(events) == summary.get("event_count")
            and bool(events), "INCOMPLETE_RUN")
    require(all(isinstance(e, dict) for e in events), "INVALID_EVENT")
    days = {e["data"].get("TradingDay") for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"), dict)}
    require(len(days) == 1 and all(isinstance(d, str) and DAY.fullmatch(d) for d in days),
            "AMBIGUOUS_TRADER_LOGIN_DAY")
    return events, days.pop(), hashlib.sha256(raw).hexdigest()


def rows(events, kind):
    return [e["data"] for e in events if e.get("kind") == kind
            and isinstance(e.get("data"), dict)]


def complete_query(events, kind):
    group = [e for e in events if e.get("kind") == kind]
    require(bool(group), "MISSING_" + kind.upper())
    require(all(e.get("domain") == "Trader" for e in group)
            and len({(e.get("domain"), e.get("connection"), e.get("request_id"))
                 for e in group}) == 1 and group[0].get("request_id") is not None
            and all(e.get("error_id") in (None, 0) for e in group)
            and group[-1].get("is_last") is True
            and sum(e.get("is_last") is True for e in group) == 1,
            "INCOMPLETE_OR_AMBIGUOUS_" + kind.upper())
    return [e["data"] for e in group if isinstance(e.get("data"), dict)]


def inventory(root):
    require(root.is_dir(), "CAPTURE_ROOT_MISSING")
    report = []
    skipped = Counter()
    for p in sorted(root.glob("simnow*/run-*/events.jsonl")):
        try:
            events, day, digest = load_run(p.parent)
            rates = rows(events, "commission_rate")
            trades = rows(events, "trade")
            updates = rows(events, "trade_update")
            statements = rows(events, "settlement_statement")
            if not any((rates, trades, updates, statements)):
                continue
            instruments = rows(events, "instrument")
            def symbols(records):
                return sorted({r["InstrumentID"] for r in records
                               if isinstance(r.get("InstrumentID"), str)
                               and SYMBOL.fullmatch(r["InstrumentID"])})
            report.append({"run": p.parent.relative_to(root).as_posix(),
                           "login_day": day, "events_sha256": digest,
                           "rate_symbols": symbols(rates),
                           "trade_symbols": symbols(trades),
                           "trade_query_rows": len(trades),
                           "private_trade_rows": len(updates),
                           "multiplier_symbols": symbols([r for r in instruments
                                                          if r.get("VolumeMultiple")]),
                           "settlement_query_days": sorted({r["TradingDay"]
                               for r in rows(events, "settlement_query")
                               if isinstance(r.get("TradingDay"), str)
                               and DAY.fullmatch(r["TradingDay"])}),
                           "settlement_fragments": len(statements),
                           "local_settlement_body_present": (p.parent / "settlement.body").is_file(),
                           "settlement_bytes": sum(int(r.get("content_bytes", 0))
                                                   for r in statements)})
        except EvidenceError as e:
            skipped[str(e)] += 1  # Fixed diagnostic labels only.
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
            skipped["INVALID_OR_UNAVAILABLE_CAPTURE"] += 1
    return {"scope": "candidate inventory only; account linkage and rate effective time unproven",
            "root_present": root.is_dir(), "candidate_runs": len(report), "skipped_counts": dict(skipped), "runs": report}


def settlement_text(events, body, day, raw=None, digest=None):
    requests = rows(events, "settlement_query")
    require(len(requests) == 1 and requests[0].get("TradingDay") == day
            and requests[0].get("CurrencyID") in ("", "CNY"), "SETTLEMENT_REQUEST_SCOPE")
    query_events = [e for e in events if e.get("kind") == "settlement_query"]
    response_ids = {e.get("request_id") for e in events
                    if e.get("kind") == "settlement_statement"}
    require(response_ids == {query_events[0].get("request_id")}, "SETTLEMENT_REQUEST_ID")
    if raw is not None:
        spec = importlib.util.spec_from_file_location("settlement_integrity", Path(__file__).with_name("check-ctp-settlement.py"))
        checker = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(checker)
        try:
            checker.check(BytesIO(raw), BytesIO(body), digest)
        except (ValueError, KeyError, TypeError):
            raise EvidenceError("SETTLEMENT_INTEGRITY_FAILED") from None
    fragments = complete_query(events, "settlement_statement")
    require(bool(fragments), "EMPTY_SETTLEMENT")
    pos = 0
    for r in fragments:
        n = r.get("content_bytes")
        digest = r.get("content_sha256")
        require(isinstance(n, int) and n >= 0 and isinstance(digest, str)
                and HEX.fullmatch(digest) and r.get("TradingDay") in ("", day)
                and r.get("CurrencyID") in ("", "CNY"), "SETTLEMENT_FRAGMENT_SCOPE")
        require(pos + n <= len(body) and
                hashlib.sha256(body[pos:pos+n]).hexdigest() == digest,
                "SETTLEMENT_FRAGMENT_HASH_MISMATCH")
        pos += n
    require(pos == len(body) and pos > 0, "SETTLEMENT_BODY_LENGTH")
    return body.decode("gb18030", errors="strict")


def statement_rows(text, symbol, id_column):
    """Only the observed bilingual pipe-table family; unknown layouts fail closed."""
    required = {"Date", "Exchange", "Instrument", "B/S", "S/H", "Price",
                "Lots", "O/C", "Fee", id_column}
    header, result, active, ended = None, [], False, False
    for line in text.splitlines():
        line = line.strip()
        if not active:
            if "Transaction Record" in line:
                active = True
            continue
        if "Position Closed" in line or re.match(r"^---[A-Za-z]", line):
            ended = True
            break
        if not line.startswith("|"):
            continue
        require(line.endswith("|"), "MALFORMED_STATEMENT_ROW")
        cells = [x.strip() for x in line[1:-1].split("|")]
        if header is None:
            if cells and cells[0] == "Date":
                require(len(set(cells)) == len(cells) and required <= set(cells),
                        "UNSUPPORTED_STATEMENT_HEADER")
                header = cells
            continue
        if not DAY.fullmatch(cells[0]):
            # Only a known total/separator row may be ignored.
            require(cells[0] in ("", "Total", "合计", "总计"), "UNRECOGNIZED_STATEMENT_ROW")
            continue
        require(len(cells) == len(header), "MALFORMED_STATEMENT_ROW")
        r = dict(zip(header, cells))
        if r["Instrument"] != symbol:
            continue
        require(r["Exchange"] in ("上期所", "SHFE") and r["S/H"] in ("投机", "Speculation")
                and r["B/S"] in DIRECTIONS and r["O/C"] in SETTLEMENT_OFFSETS
                and bool(r[id_column]), "UNSUPPORTED_STATEMENT_SCOPE")
        result.append((r[id_column], r["Date"], DIRECTIONS[r["B/S"]],
                       SETTLEMENT_OFFSETS[r["O/C"]], decimal(r["Price"]),
                       decimal(r["Lots"]), decimal(r["Fee"])))
    require(active and header is not None and ended and result, "INCOMPLETE_STATEMENT_SECTION")
    return result


def compare(trades, statement, rates, multiplier):
    lookup = {}
    for t in trades:
        identity = t["TradeID"].strip()
        require(identity and identity not in lookup and t["OrderSysID"].strip()
                and t["HedgeFlag"] == "1" and t["OffsetFlag"] in OFFSETS
                and t["Direction"] in ("0", "1"), "UNSUPPORTED_OR_DUPLICATE_TRADE")
        p, q = decimal(t["Price"]), decimal(t["Volume"])
        require(p > 0 and q > 0 and q == q.to_integral_value(), "INVALID_TRADE_TERMS")
        lookup[identity] = (t, p, q)
    require(len(statement) == len(lookup), "TRADE_STATEMENT_COUNT_MISMATCH")
    actual_total, raw_total = Decimal(0), Decimal(0)
    fixed_total = Decimal(0)
    matches = Counter()
    group = defaultdict(lambda: [Decimal(0), Decimal(0)])
    order_actual = defaultdict(Decimal)
    order_fill_candidate = defaultdict(Decimal)
    fills_per_order = Counter()
    multi = 0
    discriminating_fills = Counter()
    discriminating_matches = Counter()
    for identity, date, direction, offset, p, q, fee in statement:
        require(identity in lookup, "UNMATCHED_OR_DUPLICATE_STATEMENT_TRADE")
        t, price, qty = lookup.pop(identity)
        require((date, direction, offset, p, q) ==
                (t["TradeDate"], t["Direction"], t["OffsetFlag"], price, qty),
                "TRADE_STATEMENT_TERMS_MISMATCH")
        prefix = OFFSETS[offset]
        rm = rates[prefix + "RatioByMoney"]
        rv = rates[prefix + "RatioByVolume"]
        m, v = p * multiplier * q * rm, q * rv
        actual_total += fee
        raw_total += m
        fixed_total += v
        group[t["OrderSysID"].strip()][0] += m
        group[t["OrderSysID"].strip()][1] += v
        order = t["OrderSysID"].strip()
        order_actual[order] += fee
        order_fill_candidate[order] += round_cent(m) + v
        fills_per_order[order] += 1
        multi += q > 1
        candidates = {
            "per_fill_half_up": round_cent(m) + v,
            "per_fill_half_even": round_cent(m, ROUND_HALF_EVEN) + v,
            "per_fill_truncate": round_cent(m, ROUND_DOWN) + v,
            "per_lot_half_up": round_cent(m / q) * q + v,
            "round_combined": round_cent(m + v),
        }
        for name, calc in candidates.items():
            matches[name] += calc == fee
            if calc != candidates["per_fill_half_up"]:
                discriminating_fills[name] += 1
                discriminating_matches[name + "_match_candidate"] += fee == calc
                discriminating_matches[name + "_match_per_fill_half_up"] += fee == candidates["per_fill_half_up"]
    require(not lookup, "UNMATCHED_TRADES")
    discriminating = [o for o, (m, v) in group.items()
                      if order_fill_candidate[o] != round_cent(m) + v]
    return {"matched_identities": len(statement),
            "discriminating_orders": len(discriminating),
            "discriminating_orders_match_per_fill": sum(order_actual[o] == order_fill_candidate[o] for o in discriminating),
            "discriminating_orders_match_per_order": sum(order_actual[o] == round_cent(group[o][0]) + group[o][1] for o in discriminating), "multi_lot_fills": multi,
            "orders": len(group), "multi_fill_orders": sum(n > 1 for n in fills_per_order.values()),
            "algorithm_matches": dict(matches),
            "discriminating_fills": dict(discriminating_fills),
            "discriminating_matches": dict(discriminating_matches),
            "settlement_total": str(actual_total),
            "per_order_round_total": str(sum(round_cent(m) + v for m, v in group.values())),
            "aggregate_round_total": str(round_cent(raw_total) + fixed_total),
            "rate_effective_time": "UNPROVEN", "production_acceptance": False}


def rate_observation(events, instrument):
    """Bound research candidate; missing response scope is never promoted to reported."""
    definitions = [r for r in complete_query(events, "instrument")
                   if r.get("InstrumentID") == instrument and r.get("ExchangeID") == "SHFE"]
    require(len(definitions) == 1 and definitions[0].get("ProductClass") == "1",
            "INSTRUMENT_FUTURE_SCOPE")
    multiplier = decimal(definitions[0]["VolumeMultiple"])
    require(multiplier > 0 and multiplier == multiplier.to_integral_value(), "INVALID_MULTIPLIER")
    rate_rows = complete_query(events, "commission_rate")
    require(len(rate_rows) == 1, "RATE_ROW_COUNT")
    r = rate_rows[0]
    filters = [(i, e) for i, e in enumerate(events)
               if e.get("kind") == "commission_rate_filter"]
    responses = [(i, e) for i, e in enumerate(events)
                 if e.get("kind") == "commission_rate"]
    filter_bound = (len(filters) == 1 and
                    filters[0][0] < responses[0][0] and
                    type(filters[0][1].get("request_id")) is int and
                    filters[0][1]["request_id"] == responses[0][1].get("request_id") and
                    filters[0][1].get("data") == {"InstrumentID": instrument, "ExchangeID": "SHFE"})
    require(r.get("InstrumentID") == instrument and
            r.get("ExchangeID") in ("SHFE", "") and
            r.get("InvestorRange") == "3" and r.get("BizType") in ("1", "") and
            r.get("InvestUnitID") == "", "RATE_SCOPE_UNVERIFIED")
    if r["ExchangeID"] == "" or r["BizType"] == "":
        require(filter_bound, "RATE_REQUEST_SCOPE_UNVERIFIED")
    rates = {k: decimal(r[k]) for k in RATE_FIELDS}
    return rates, multiplier, {
        "exchange": "REPORTED_SHFE" if r["ExchangeID"] else "BLANK_BOUND_REQUEST_CANDIDATE",
        "business_type": "REPORTED_FUTURE" if r["BizType"] else "BLANK_EXACT_FUTURE_CANDIDATE",
        "investor_range": "SINGLE",
        "investor_identity": "NOT_RECORDED_IN_RATE_ROW",
        "request_filter_bound": filter_bound,
    }


def verify(args):
    require(args.same_account, "EXPLICIT_SAME_ACCOUNT_ATTESTATION_REQUIRED")
    require(DAY.fullmatch(args.day) and SYMBOL.fullmatch(args.instrument), "INVALID_SCOPE")
    te, td, th = load_run(args.trade_run)
    revents, rd, rh = load_run(args.rate_run)
    se, sd, sh = load_run(args.settlement_run)
    require(td == args.day, "TRADE_LOGIN_DAY_MISMATCH")
    trades = [r for r in complete_query(te, "trade") if
              r.get("InstrumentID") == args.instrument and r.get("ExchangeID") == "SHFE"]
    require(trades and all(t.get("TradingDay") == args.day for t in trades), "TRADE_DAY_SCOPE")
    rates, multiplier, rate_scope = rate_observation(revents, args.instrument)
    body = args.body.read_bytes()
    statement = statement_rows(settlement_text(se, body, args.day,
                               (args.settlement_run / "events.jsonl").read_bytes(), sh), args.instrument,
                               args.trade_id_column)
    with localcontext() as ctx:
        ctx.prec = 100
        result = compare(trades, statement, rates, multiplier)
    return {**result, "instrument": args.instrument, "trading_day": args.day,
            "rate_observation_day": rd, "same_day_rate": rd == args.day,
            "rate_scope": rate_scope,
            "account_linkage": "OPERATOR_ATTESTED_NOT_RAW_PROVEN",
            "settlement_login_day": sd, "events_sha256": [th, rh, sh],
            "statement_sha256": hashlib.sha256(body).hexdigest(),
            "status": "CANDIDATE_MATCH" if result["algorithm_matches"]["per_fill_half_up"]
            == result["matched_identities"] else "CANDIDATE_MISMATCH"}


def self_test():
    from tempfile import TemporaryDirectory
    with TemporaryDirectory() as temp:
        try:
            inventory(Path(temp) / "missing")
        except EvidenceError as e:
            assert str(e) == "CAPTURE_ROOT_MISSING"
        else:
            raise AssertionError("missing capture root accepted")
        assert inventory(Path(temp))["candidate_runs"] == 0
    # Mirror the observed 20261211 SHFE rate shape without raw account data.
    observed = {"InstrumentID": "rb2701", "ExchangeID": "", "InvestorRange": "3",
                "BizType": "", "InvestUnitID": "",
                **{k: "0.0001" if k.endswith("Money") else "0" for k in RATE_FIELDS}}
    instrument = {"kind": "instrument", "domain": "Trader", "connection": "primary",
                  "request_id": 14, "error_id": None, "is_last": True,
                  "data": {"InstrumentID": "rb2701", "ExchangeID": "SHFE",
                           "ProductClass": "1", "VolumeMultiple": 10}}
    request = {"kind": "commission_rate_filter", "request_id": 16,
               "data": {"InstrumentID": "rb2701", "ExchangeID": "SHFE"}}
    response = {"kind": "commission_rate", "domain": "Trader", "connection": "primary",
                "request_id": 16, "error_id": None, "is_last": True, "data": observed}
    _, multiplier, scope = rate_observation([instrument, request, response], "rb2701")
    assert multiplier == 10 and scope["business_type"] == "BLANK_EXACT_FUTURE_CANDIDATE"
    assert scope["exchange"] == "BLANK_BOUND_REQUEST_CANDIDATE"
    for bad in ([instrument, response], [instrument, dict(request, request_id=99), response],
                [instrument, response, request],
                [dict(instrument, data={**instrument["data"], "ProductClass": "2"}), request, response],
                [instrument, request, dict(response, data={**observed, "BizType": "2"})],
                [instrument, request, dict(response, data={**observed, "ExchangeID": "DCE"})]):
        try:
            rate_observation(bad, "rb2701")
        except EvidenceError:
            pass
        else:
            raise AssertionError("invalid research rate scope accepted")
    s = ("Transaction Record\n|Date|Exchange|Instrument|B/S|S/H|Price|Lots|O/C|Fee|TradeID|\n"
         "|20261201|上期所|rb2701|买|投机|3105|1|开|3.11|T1|\n"
         "|20261201|上期所|rb2701|买|投机|3104|1|开|3.10|T2|\n---SHFE\n")
    trades = [{"TradeID": i, "OrderSysID": "O1", "HedgeFlag": "1", "OffsetFlag": "0",
               "Direction": "0", "Price": p, "Volume": 1, "TradeDate": "20261201"}
              for i, p in (("T1", "3105"), ("T2", "3104"))]
    rate = {k: Decimal("0.0001") if k.endswith("Money") else Decimal(0) for k in RATE_FIELDS}
    result = compare(trades, statement_rows(s, "rb2701", "TradeID"), rate, Decimal(10))
    assert result["algorithm_matches"]["per_fill_half_up"] == 2
    assert result["algorithm_matches"]["per_fill_half_even"] == 1
    assert result["multi_fill_orders"] == 1
    assert result["discriminating_fills"]["per_fill_half_even"] == 1
    assert result["discriminating_matches"]["per_fill_half_even_match_per_fill_half_up"] == 1
    for bad in (s.replace("3.11|T1", "3.11|T2"), s.replace("3105|1", "3106|1")):
        try:
            compare(trades, statement_rows(bad, "rb2701", "TradeID"), rate, Decimal(10))
        except EvidenceError:
            pass
        else:
            raise AssertionError("invalid identity or terms accepted")
    raw = s.encode("gb18030")
    events = [{"kind": "settlement_query", "request_id": 17,
               "data": {"TradingDay": "20261201", "CurrencyID": "CNY"}},
              {"kind": "settlement_statement", "domain": "Trader", "request_id": 17, "is_last": True,
               "data": {"TradingDay": "", "CurrencyID": "CNY", "content_bytes": len(raw),
                        "content_sha256": hashlib.sha256(raw).hexdigest()}}]
    assert settlement_text(events, raw, "20261201") == s
    try:
        settlement_text(events, raw + b"x", "20261201")
    except EvidenceError:
        pass
    else:
        raise AssertionError("invalid statement body accepted")
    return {"self_test": "PASS"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("test_data/local/evidence/captures"))
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--trade-run", type=Path)
    parser.add_argument("--rate-run", type=Path)
    parser.add_argument("--settlement-run", type=Path)
    parser.add_argument("--body", type=Path, help="defaults to settlement.body in --settlement-run")
    parser.add_argument("--day")
    parser.add_argument("--instrument")
    parser.add_argument("--trade-id-column", default="TradeID")
    parser.add_argument("--same-account", action="store_true",
                        help="Operator confirms all selected runs belong to the same account/environment")
    args = parser.parse_args()
    try:
        if args.self_test:
            result = self_test()
        elif any((args.trade_run, args.rate_run, args.settlement_run, args.body,
                  args.day, args.instrument, args.same_account)):
            if args.settlement_run and not args.body:
                args.body = args.settlement_run / "settlement.body"
            require(all((args.trade_run, args.rate_run, args.settlement_run, args.body,
                         args.day, args.instrument)), "INCOMPLETE_EXPLICIT_CASE")
            result = verify(args)
        else:
            result = inventory(args.root)
        print(json.dumps(result, indent=2, ensure_ascii=False))
        if result.get("candidate_runs") == 0:
            return 2
        return int(result.get("status") == "CANDIDATE_MISMATCH")
    except EvidenceError as e:
        print(json.dumps({"status": "BLOCKED", "reason": str(e)}))
        return 2
    except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
        print(json.dumps({"status": "BLOCKED", "reason": "INVALID_OR_UNAVAILABLE_LOCAL_EVIDENCE"}))
        return 2


if __name__ == "__main__":
    sys.exit(main())
