#!/usr/bin/env python3
"""Offline six-market statement matching and bounded SHFE rate comparison.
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


def load_run(run, *, allow_failed_scope_capture=False):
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
    status_ok = summary.get("status") == "PASS" or (
        allow_failed_scope_capture and summary.get("status") == "FAIL")
    require(status_ok and len(events) == summary.get("event_count")
            and bool(events), "INCOMPLETE_RUN")
    if allow_failed_scope_capture:
        require(summary.get("query_only") is True, "NOT_QUERY_ONLY_CAPTURE")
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
            settlement_queries = rows(events, "settlement_query")
            if not any((rates, trades, updates, statements, settlement_queries)):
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
                               for r in settlement_queries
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


def settlement_readiness(root):
    """Discover eligible local inputs, never infer same-account linkage.

    Match only public scope labels (day, instrument), not native IDs. Actual
    fee comparison still requires the explicit operator-attested verify path.
    """
    discovered = inventory(root)
    groups = defaultdict(lambda: {"trade_candidates": [], "same_day_rate_candidates": []})
    statements = defaultdict(list)
    rejected = Counter()
    for candidate in discovered["runs"]:
        run = root / candidate["run"]
        try:
            events, day, digest = load_run(run)
            require(digest == candidate["events_sha256"], "CAPTURE_CHANGED_DURING_SCAN")
            summary = json.loads((run / "summary.json").read_bytes())
            witness = {"run": candidate["run"], "events_sha256": digest,
                       "environment": summary["environment"]}
            if candidate["trade_symbols"]:
                try:
                    trades = complete_query(events, "trade")
                    for symbol in candidate["trade_symbols"]:
                        selected = [r for r in trades if r.get("InstrumentID") == symbol
                                    and r.get("ExchangeID") == "SHFE"]
                        if not selected:
                            continue
                        require(all(r.get("TradingDay") == day for r in selected),
                                "TRADE_DAY_SCOPE")
                        groups[(day, symbol)]["trade_candidates"].append(
                            {**witness, "rows": len(selected)})
                except EvidenceError as e:
                    rejected[str(e)] += 1
            for symbol in candidate["rate_symbols"]:
                try:
                    rate_observation(events, symbol)
                    groups[(day, symbol)]["same_day_rate_candidates"].append(witness)
                except EvidenceError as e:
                    rejected[str(e)] += 1
            for requested in candidate["settlement_query_days"]:
                result = dict(witness, requested_day=requested, status="BODY_MISSING")
                body_path = run / "settlement.body"
                if body_path.is_file():
                    try:
                        if summary.get("query_only") is True:
                            verified = settlement_availability(run, requested)
                            require(verified["events_sha256"] == digest, "CAPTURE_CHANGED_DURING_SCAN")
                            result.update({k: verified[k] for k in
                                           ("status", "body_bytes", "body_sha256")
                                           if k in verified})
                        else:
                            # Older read-only captures may lack query_only.
                            # Never promote an empty body on this path.
                            body = body_path.read_bytes()
                            if body:
                                settlement_text(events, body, requested,
                                                (run / "events.jsonl").read_bytes(), digest)
                                result.update(status="BODY_BYTES_MATCH",
                                              body_bytes=len(body),
                                              body_sha256=hashlib.sha256(body).hexdigest())
                            else:
                                result.update(status="EMPTY_BODY_UNVERIFIED", body_bytes=0)
                    except EvidenceError as e:
                        result.update(status="BLOCKED", reason=str(e))
                    except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
                        result.update(status="BLOCKED", reason="INVALID_OR_UNAVAILABLE_LOCAL_EVIDENCE")
                statements[requested].append(result)
        except EvidenceError as e:
            rejected[str(e)] += 1
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
            rejected["INVALID_OR_UNAVAILABLE_LOCAL_EVIDENCE"] += 1
    cases = []
    for (day, symbol), inputs in sorted(groups.items()):
        if not inputs["trade_candidates"]:
            continue
        bodies = statements.get(day, [])
        ready = bool(inputs["same_day_rate_candidates"] and
                     any(b["status"] == "BODY_BYTES_MATCH" for b in bodies))
        cases.append({"day": day, "instrument": symbol, **inputs,
                      "settlement_candidates": bodies,
                      "status": "SCOPE_CANDIDATES_ONLY" if ready else "MISSING_ELIGIBLE_INPUT"})
    return {"status": "LOCAL_READINESS_REVIEW_REQUIRED",
            "candidate_runs": discovered["candidate_runs"],
            "skipped_counts": discovered["skipped_counts"],
            "rejected_input_counts": dict(rejected),
            "settlement_observations": [b for day in sorted(statements) for b in statements[day]],
            "cases": cases, "scope_candidate_cases": sum(c["status"] == "SCOPE_CANDIDATES_ONLY" for c in cases),
            "account_linkage": "UNPROVEN", "rate_effective_time": "UNPROVEN",
            "settlement_verified": False, "production_acceptance": False}


def settlement_identity(records):
    expected = {"broker":"MATCH","subject_vs_login_user":"MATCH"}
    if not records:
        return "NO_SAMPLE"
    if any(r.get("account_vs_login_user")=="DIFFERENT"
           or "DIFFERENT" in (r.get("identity_evidence") or {}).values() for r in records):
        return "CONFLICT"
    if all(r.get("identity_evidence")==expected and r.get("account_vs_login_user")=="MATCH"
           for r in records):
        return "MATCH"
    return "UNPROVEN"


def confirmation_status(events):
    queries = [i for i,e in enumerate(events) if e.get("kind")=="settlement_confirmation_status_query"]
    replies = [i for i,e in enumerate(events) if e.get("kind")=="settlement_confirmation_status"]
    require(len(queries)==1 and replies and queries[0]<replies[0]
            and all(events[i].get("domain")=="Trader" and events[i].get("connection")=="primary"
                    and events[i].get("request_id")==27 for i in queries+replies)
            and events[queries[0]].get("data")=={"CurrencyID":"CNY","scope":"SIMNOW_LOGIN_USER_AS_INVESTOR_AND_ACCOUNT"}
            and all("data" in events[i] and (isinstance(events[i]["data"],dict)
                or (events[i]["data"] is None and i==replies[-1])) for i in replies),
            "INVALID_CONFIRMATION_STATUS_SCOPE")
    records = complete_query(events,"settlement_confirmation_status")
    require(len(records)<=1,"AMBIGUOUS_CONFIRMATION_STATUS")
    result = dict(status="COMPLETE_EMPTY" if not records else "UNPROVEN",
                  identity=settlement_identity(records),settlement_verified=False)
    if records:
        r=records[0]
        result.update(account_field=r.get("account_vs_login_user"),currency_present=bool(r.get("CurrencyID")),
                      broker_and_investor_match=r.get("identity_evidence")=={
                          "broker":"MATCH","subject_vs_login_user":"MATCH"})
        if DAY.fullmatch(r.get("ConfirmDate","")):
            from datetime import datetime
            datetime.strptime(r["ConfirmDate"],"%Y%m%d")
            result["reported_confirm_date"]=r["ConfirmDate"]
        if result["identity"]=="MATCH" and r.get("CurrencyID")=="CNY" and DAY.fullmatch(r.get("ConfirmDate","")):
            from datetime import datetime
            datetime.strptime(r["ConfirmDate"]+r["ConfirmTime"],"%Y%m%d%H:%M:%S")
            result.update(status="CONFIRMATION_STATUS_OBSERVED",date=r["ConfirmDate"],time=r["ConfirmTime"])
    return result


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
    require(settlement_identity(fragments)!="CONFLICT","SETTLEMENT_IDENTITY_CONFLICT")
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


EXCHANGE_LABELS = {"SHFE":"上期所","INE":"能源中心","DCE":"大商所",
                   "CZCE":"郑商所","CFFEX":"中金所","GFEX":"广期所"}


def statement_rows(text, symbol, id_column, exchange="SHFE"):
    """Only the observed bilingual pipe-table family; unknown layouts fail closed."""
    require(text.count("Transaction Record") == 1, "AMBIGUOUS_STATEMENT_SECTION")
    offsets = dict(SETTLEMENT_OFFSETS)
    if exchange in ("DCE","CZCE","CFFEX","GFEX"):
        offsets.update({"平":"1","Close":"1"})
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
        require(r["Exchange"] in (EXCHANGE_LABELS[exchange],exchange) and r["S/H"] in ("投机", "Speculation")
                and r["B/S"] in DIRECTIONS and r["O/C"] in offsets
                and bool(r[id_column]), "UNSUPPORTED_STATEMENT_SCOPE")
        result.append((r[id_column], r["Date"], DIRECTIONS[r["B/S"]],
                       offsets[r["O/C"]], decimal(r["Price"]),
                       decimal(r["Lots"]), decimal(r["Fee"])))
    require(active and header is not None and ended and result, "INCOMPLETE_STATEMENT_SECTION")
    return result


def match_actual_fees(trades, statement):
    """No allocation hypothesis and no current rates in a historical comparison."""
    by_id = {}
    for trade in trades:
        key = trade["TradeID"].strip()
        require(key and key not in by_id and trade["OrderSysID"].strip()
                and trade.get("InvestUnitID")=="" and trade["HedgeFlag"]=="1"
                and trade.get("identity_subject")=="InvestorID" and trade.get("account_alias")=="A"
                and trade.get("identity_evidence")=={"broker":"MATCH","subject_vs_login_user":"MATCH"},
                "AMBIGUOUS_TRADE_SCOPE")
        by_id[key]=trade
    totals=defaultdict(Decimal)
    for key,date,direction,offset,price,qty,fee in statement:
        require(key in by_id, "UNMATCHED_OR_DUPLICATE_STATEMENT_TRADE")
        trade=by_id.pop(key)
        require(qty>0 and qty==qty.to_integral_value() and price>0 and
                (date,direction,offset,price,qty)==(trade["TradeDate"],trade["Direction"],
                 trade["OffsetFlag"],decimal(trade["Price"]),decimal(trade["Volume"])),
                "TRADE_STATEMENT_TERMS_MISMATCH")
        totals[offset]+=fee
    require(statement and not by_id,"TRADE_STATEMENT_COUNT_MISMATCH")
    return {"status":"STATEMENT_ROWS_MATCHED","matched_identities":len(statement),
            "fees_by_native_offset":{k:str(v) for k,v in totals.items()},
            "fee_tier_allocation":"UNPROVEN","independent_order_fees":"UNPROVEN",
            "production_acceptance":False}


def day_snapshot(events,day):
    """Check one quiet query round, without requiring a flat position or a statement."""
    require(not any(e.get("kind") in ("order_update","trade_update","test_insert","test_cancel",
                "settlement_confirmation","front_disconnected","error") or e.get("error_id") not in (None,0)
                for e in events),"DAY_SNAPSHOT_ACTIVITY")
    result={}
    for kind,rid in (("account",10),("position",11),("order",12),("trade",13),("position_detail",15)):
        records=complete_query(events,kind)
        group=[e for e in events if e.get("kind")==kind]
        require(all(e.get("connection")=="primary" and e.get("request_id")==rid
                    and type(e.get("is_last")) is bool and "data" in e and
                    (isinstance(e["data"],dict) or (e["data"] is None and e["is_last"])) for e in group)
                and all(r.get("TradingDay")==day and r.get("account_alias")=="A"
                    and r.get("identity_subject")==("AccountID" if kind=="account" else "InvestorID")
                    and r.get("identity_evidence")=={"broker":"MATCH","subject_vs_login_user":"MATCH"}
                    for r in records), "DAY_SNAPSHOT_SCOPE")
        if kind=="account":
            require(sum(r.get("CurrencyID")=="CNY" for r in records)==1,"DAY_SNAPSHOT_CNY")
        result[kind]=len(records)
    return dict(status="DAY_SNAPSHOT_OBSERVED",trading_day=day,rows=result,
                remote_atomicity="UNPROVEN",settlement_verified=False)


def match_statement(args):
    require(args.same_account and args.trade_run and args.settlement_run and not args.rate_run
            and not args.body and DAY.fullmatch(args.day or "") and SYMBOL.fullmatch(args.instrument or "")
            and args.trade_id_column in ("TradeID","Trade ID","成交编号"),
            "EXPLICIT_STATEMENT_SCOPE_REQUIRED")
    events,day,trade_hash=load_run(args.trade_run)
    settlement,login_day,statement_hash=load_run(args.settlement_run)
    require(day==args.day and login_day>day and not any(
        e.get("kind") in ("front_disconnected","test_insert","test_cancel","settlement_confirmation")
        or e.get("error_id") not in (None,0) for e in events+settlement),"STATEMENT_CAPTURE_SCOPE")
    require(not any(e.get("kind") in ("order_update","trade_update") for e in events)
            and all(e.get("connection")=="primary" and e.get("request_id")==13 and
                    "data" in e and (isinstance(e["data"],dict) or
                    (e["data"] is None and e.get("is_last") is True))
                    for e in events if e.get("kind")=="trade"),"TRADE_SNAPSHOT_SCOPE")
    trades=[r for r in complete_query(events,"trade") if r.get("InstrumentID")==args.instrument]
    require(trades and all(t.get("TradingDay")==day and t.get("ExchangeID")==args.match_exchange
                           for t in trades),"TRADE_DAY_SCOPE")
    fragments=complete_query(settlement,"settlement_statement")
    require(settlement_identity(fragments)=="MATCH" and all(
        r.get("TradingDay")==day and r.get("CurrencyID")=="CNY" for r in fragments),
        "STATEMENT_IDENTITY_DAY_CURRENCY")
    body=(args.settlement_run/"settlement.body").read_bytes()
    text=settlement_text(settlement,body,day,(args.settlement_run/"events.jsonl").read_bytes(),statement_hash)
    statement=statement_rows(text,args.instrument,args.trade_id_column,args.match_exchange)
    with localcontext() as ctx:
        ctx.prec=100
        result=match_actual_fees(trades,statement)
    return dict(result,exchange=args.match_exchange,instrument=args.instrument,trading_day=day,
                account_linkage="OPERATOR_ATTESTED_NOT_RAW_PROVEN",
                events_sha256=[trade_hash,statement_hash],statement_sha256=hashlib.sha256(body).hexdigest())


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
    require(rd == td, "CROSS_DAY_RATE_UNSUPPORTED")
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



def rate_scope_capture(events):
    """Summarize native query observations, not the effective fee schedule."""
    filters = [(i, e) for i, e in enumerate(events)
               if e.get("kind") == "commission_rate_filter"]
    require(bool(filters), "MISSING_RATE_FILTER")
    require(all(type(e.get("request_id")) is int for _, e in filters)
            and len({e["request_id"] for _, e in filters}) == len(filters),
            "DUPLICATE_OR_INVALID_RATE_REQUEST")
    result = []
    allowed = {"broker", "subject_vs_login_user"}
    relations = {"MATCH", "DIFFERENT", "EMPTY", "UNVERIFIED"}
    for i, req in filters:
        rid = req["request_id"]
        selector = req["data"]
        symbol, exchange = selector["InstrumentID"], selector["ExchangeID"]
        require(isinstance(symbol, str) and re.fullmatch(r"[A-Za-z0-9]*", symbol)
                and exchange in ("", "SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX"),
                "INVALID_RATE_SELECTOR")
        submissions = [(j, e) for j, e in enumerate(events)
                       if e.get("kind") == "commission_rate_submission" and e.get("request_id") == rid]
        responses = [(j, e) for j, e in enumerate(events)
                     if e.get("domain") == "Trader" and e.get("request_id") == rid
                     and e.get("kind") in ("commission_rate", "error")]
        require(len(submissions) <= 1 and all(j > i for j, _ in submissions + responses),
                "INVALID_RATE_EVENT_ORDER")
        code = submissions[0][1]["data"]["return_code"] if submissions else None
        require(code is None or type(code) is int, "INVALID_SUBMISSION_CODE")
        require(not submissions or all(j > submissions[0][0] for j, _ in responses),
                "RESPONSE_BEFORE_SUBMISSION_RECORD")
        require(len({e.get("connection") for _, e in responses}) <= 1, "MIXED_RATE_CONNECTION")
        terminal = [j for j, e in responses if e.get("is_last") is True]
        errors = [e["error_id"] for _, e in responses if e.get("error_id") not in (None, 0)]
        require(all(type(x) is int for x in errors), "INVALID_RESPONSE_ERROR")
        complete = bool(responses) and terminal == [responses[-1][0]]
        records = []
        for _, response in responses:
            row = response.get("data")
            if response["kind"] != "commission_rate" or row is None:
                continue
            require(isinstance(row, dict), "INVALID_RATE_ROW")
            rid_symbol = row.get("InstrumentID")
            require(isinstance(rid_symbol, str) and re.fullmatch(r"[A-Za-z0-9]*", rid_symbol),
                    "INVALID_RESPONSE_SYMBOL")
            # Do not export raw account, investment-unit IDs or error text.
            relation = row.get("identity_evidence", {})
            identity = {k: v for k, v in relation.items() if k in allowed and v in relations} if isinstance(relation, dict) else {}
            rates = {}
            for field in RATE_FIELDS:
                try:
                    rates[field] = str(decimal(row[field]))
                except (EvidenceError, ValueError, KeyError, ArithmeticError):
                    rates[field] = None
            records.append({"instrument": rid_symbol,
                            "exchange": row.get("ExchangeID") if row.get("ExchangeID") in
                                ("", "SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX") else None,
                            "investor_range": row.get("InvestorRange") if row.get("InvestorRange") in
                                ("", "1", "2", "3") else None,
                            "business_type": row.get("BizType") if row.get("BizType") in ("", "1", "2") else None,
                            "investment_unit_present": bool(row.get("InvestUnitID")),
                            "identity": identity, "rates": rates})
        if code not in (None, 0):
            status = "SUBMISSION_ERROR" if not responses else "CONFLICTING_SUBMISSION_RESPONSE"
        elif errors or any(e["kind"] == "error" for _, e in responses):
            status = "TERMINAL_RESPONSE_ERROR" if complete else "INCOMPLETE_RESPONSE_ERROR"
        elif not complete:
            status = "INCOMPLETE"
        else:
            status = "COMPLETE_ROWS" if records else "COMPLETE_EMPTY"
        result.append({"request_id": rid, "instrument": symbol, "exchange": exchange,
                       "submission_code": code, "status": status,
                       "terminal_observed": complete, "error_ids": errors, "rows": records})
    first = next((x for x in result if x["request_id"] == 16), None)
    repeat = next((x for x in result if x["request_id"] == 216), None)
    same = None
    if (first and repeat and first["status"] == repeat["status"] == "COMPLETE_ROWS"
            and all(v is not None for q in (first, repeat) for row in q["rows"]
                    for v in row["rates"].values())):
        same = (first["instrument"], first["exchange"], first["rows"]) == (
            repeat["instrument"], repeat["exchange"], repeat["rows"])
    definitions = [{"instrument": r.get("InstrumentID"), "product": r.get("ProductID"),
                    "exchange": r.get("ExchangeID")} for r in rows(events, "instrument")
                   if isinstance(r.get("InstrumentID"), str)
                   and SYMBOL.fullmatch(r["InstrumentID"])
                   and isinstance(r.get("ProductID"), str)
                   and re.fullmatch(r"[A-Za-z0-9]*", r["ProductID"])
                   and r.get("ExchangeID") in ("SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX")]
    result = {"status": "OBSERVATIONS_ONLY", "queries": result, "instrument_definitions": definitions,
              "exact_repeat_same_rows": same, "rate_effective_time": "UNPROVEN",
              "production_acceptance": False}
    order = order_fee_observation(events)
    if order is not None:
        result["order_fee_observation"] = order
    quantities = instrument_quantity_observations(events)
    if quantities:
        result["instrument_quantity_observations"] = quantities
    return result


ORDER_RATE_FIELDS = ("OrderCommByVolume", "OrderActionCommByVolume",
                     "OrderCommByTrade", "OrderActionCommByTrade")


def order_fee_observation(events):
    filters = [(i,e) for i,e in enumerate(events) if e.get("kind") == "order_commission_rate_filter"]
    if not filters:
        return None
    symbol_filter = filters[0][1].get("data",{}).get("InstrumentID")
    require(len(filters) == 1 and filters[0][1].get("request_id") == 26
            and isinstance(symbol_filter,str) and re.fullmatch(r"[A-Za-z0-9]{1,30}",symbol_filter)
            and filters[0][1].get("data") == {"InstrumentID":symbol_filter}, "INVALID_ORDER_RATE_FILTER")
    start = filters[0][0]
    submissions = [(i,e) for i,e in enumerate(events)
                   if e.get("kind") == "order_commission_rate_submission" and e.get("request_id") == 26]
    require(len(submissions) <= 1 and all(i > start for i,_ in submissions), "INVALID_ORDER_RATE_SUBMISSION")
    code = submissions[0][1]["data"]["return_code"] if submissions else None
    require(code is None or type(code) is int, "INVALID_ORDER_RATE_RETURN_CODE")
    responses = [(i,e) for i,e in enumerate(events) if e.get("domain") == "Trader"
                 and e.get("request_id") == 26 and e.get("kind") in ("order_commission_rate","error")]
    require(all(i > (submissions[0][0] if submissions else start)
                and e.get("connection") == "primary" for i,e in responses), "INVALID_ORDER_RATE_RESPONSE")
    terminal = [i for i,e in responses if e.get("is_last") is True]
    complete = bool(responses) and terminal == [responses[-1][0]]
    errors = [e["error_id"] for _,e in responses if e.get("error_id") not in (None,0)]
    records = []
    for _,e in responses:
        row = e.get("data")
        if e["kind"] != "order_commission_rate" or row is None:
            continue
        require(isinstance(row,dict), "INVALID_ORDER_RATE_ROW")
        values = {}
        for key in ORDER_RATE_FIELDS:
            try:
                values[key] = str(decimal(row[key]))
            except (EvidenceError, ValueError, KeyError, ArithmeticError, TypeError):
                values[key] = None
        relation = row.get("identity_evidence", {})
        identity = {k:v for k,v in relation.items() if k in ("broker","subject_vs_login_user")
                    and v in ("MATCH","DIFFERENT","EMPTY","UNVERIFIED")} if isinstance(relation,dict) else {}
        symbol = row.get("InstrumentID")
        records.append({"instrument":symbol if isinstance(symbol,str) and re.fullmatch(r"[A-Za-z0-9]*",symbol) else None,
                        "exchange":row.get("ExchangeID") if row.get("ExchangeID") in ("","CFFEX","GFEX","DCE","CZCE","SHFE","INE") else None,
                        "hedge_flag":row.get("HedgeFlag") if row.get("HedgeFlag") in ("","1","2","3","5","6","7") else None,
                        "investor_range":row.get("InvestorRange") if row.get("InvestorRange") in ("","1","2","3") else None,
                        "investment_unit_present":bool(row.get("InvestUnitID")),
                        "identity":identity,"rates":values})
    status = ("SUBMISSION_ERROR" if code not in (None,0) else
              "RESPONSE_ERROR" if errors or any(e["kind"]=="error" for _,e in responses) else
              "INCOMPLETE" if not complete or code != 0 else
              "COMPLETE_ROWS" if records else "COMPLETE_EMPTY")
    return {"instrument":symbol_filter,"request_id":26,"submission_code":code,
            "terminal_observed":complete,"error_ids":errors,"status":status,"rows":records,
            "fee_application":"UNPROVEN","production_acceptance":False}


def instrument_quantity_observations(events):
    # Reuse native definition rows, not a derived order minimum by offset.
    return [{"instrument":r["InstrumentID"],"exchange":r["ExchangeID"],
             **{k:r.get(k) for k in ("MinLimitOrderVolume","MaxLimitOrderVolume",
                                     "MinMarketOrderVolume","MaxMarketOrderVolume","VolumeMultiple")}}
            for r in rows(events,"instrument") if r.get("InstrumentID") in ("IF2701","ps2701","lc2701","PS2701","LC2701")
            and r.get("ExchangeID") in ("CFFEX","GFEX")]


def self_test():
    day="20261215"
    account=dict(TradingDay=day,account_alias="A",CurrencyID="CNY",identity_subject="AccountID",
                 identity_evidence={"broker":"MATCH","subject_vs_login_user":"MATCH"})
    snapshot=[dict(domain="Trader",connection="primary",kind=k,request_id=i,is_last=True,error_id=0,
                   data=account if i==10 else None)
              for i,k in ((10,"account"),(11,"position"),(12,"order"),(13,"trade"),(15,"position_detail"))]
    assert day_snapshot(snapshot,day)["rows"]["trade"]==0
    for bad in (snapshot[:-1],snapshot+[dict(kind="trade_update")],
                [dict(snapshot[0],data=dict(account,TradingDay="20261214"))]+snapshot[1:]):
        try:
            day_snapshot(bad,day)
        except EvidenceError:
            pass
        else:
            raise AssertionError("Invalid day snapshot accepted")
    request = {"kind":"order_commission_rate_filter","request_id":26,"data":{"InstrumentID":"IF2701"}}
    sent = {"kind":"order_commission_rate_submission","request_id":26,"data":{"return_code":0}}
    response = {"kind":"order_commission_rate","domain":"Trader","connection":"primary","request_id":26,
                "is_last":True,"error_id":0,"data":{"InstrumentID":"IF2701","ExchangeID":"CFFEX",
                "HedgeFlag":"1","InvestorRange":"3","InvestUnitID":"",
                "identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"},
                **{k:"1" for k in ORDER_RATE_FIELDS}}}
    assert order_fee_observation([]) is None
    assert order_fee_observation([request,sent,response])["status"] == "COMPLETE_ROWS"
    assert order_fee_observation([request,sent,{**response,"data":None}])["status"] == "COMPLETE_EMPTY"
    assert order_fee_observation([request,sent,{**response,"error_id":42}])["status"] == "RESPONSE_ERROR"
    assert order_fee_observation([request,sent])["status"] == "INCOMPLETE"
    q=dict(kind="settlement_confirmation_status_query",domain="Trader",connection="primary",
           request_id=27,data={"CurrencyID":"CNY","scope":"SIMNOW_LOGIN_USER_AS_INVESTOR_AND_ACCOUNT"})
    r=dict(q,kind="settlement_confirmation_status",is_last=True,data=None)
    assert confirmation_status([q,r])["status"]=="COMPLETE_EMPTY"
    r["data"]=dict(CurrencyID="CNY",ConfirmDate="20261215",ConfirmTime="20:00:00",
                   identity_evidence={"broker":"MATCH","subject_vs_login_user":"MATCH"},
                   account_vs_login_user="MATCH")
    assert confirmation_status([q,r])["status"]=="CONFIRMATION_STATUS_OBSERVED"
    r["data"]["account_vs_login_user"]="DIFFERENT"
    assert confirmation_status([q,r])["identity"]=="CONFLICT"
    from tempfile import TemporaryDirectory
    with TemporaryDirectory() as temp:
        try:
            inventory(Path(temp) / "missing")
        except EvidenceError as e:
            assert str(e) == "CAPTURE_ROOT_MISSING"
        else:
            raise AssertionError("missing capture root accepted")
        assert inventory(Path(temp))["candidate_runs"] == 0
        assert settlement_readiness(Path(temp))["scope_candidate_cases"] == 0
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
    submission = {"kind": "commission_rate_submission", "request_id": 16,
                  "data": {"return_code": 0}}
    observed_scope = rate_scope_capture([instrument, request, submission, response])
    assert observed_scope["queries"][0]["status"] == "COMPLETE_ROWS"
    assert rate_scope_capture([request, submission, dict(response, data=None)])["queries"][0]["status"] == "COMPLETE_EMPTY"
    assert rate_scope_capture([request, submission, dict(response, error_id=7, data=None)])["queries"][0]["status"] == "TERMINAL_RESPONSE_ERROR"
    assert rate_scope_capture([request, submission, dict(response, is_last=False)])["queries"][0]["status"] == "INCOMPLETE"
    assert rate_scope_capture([request, dict(submission, data={"return_code": -3})])["queries"][0]["status"] == "SUBMISSION_ERROR"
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
    try:
        statement_rows(s+s,"rb2701","TradeID")
    except EvidenceError:
        pass
    else:
        raise AssertionError("Repeated statement section accepted")
    trades = [{"TradeID": i, "OrderSysID": "O1", "HedgeFlag": "1", "OffsetFlag": "0",
               "Direction": "0", "Price": p, "Volume": 1, "TradeDate": "20261201"}
              for i, p in (("T1", "3105"), ("T2", "3104"))]
    rate = {k: Decimal("0.0001") if k.endswith("Money") else Decimal(0) for k in RATE_FIELDS}
    for exchange,symbol in zip(EXCHANGE_LABELS,("rb2701","sc2701","m2701","MA701","IF2701","ps2701")):
        scoped=[dict(t,InvestUnitID="",account_alias="A",identity_subject="InvestorID",
                     identity_evidence={"broker":"MATCH","subject_vs_login_user":"MATCH"}) for t in trades]
        text=s.replace("上期所",exchange).replace("rb2701",symbol)
        name,offset=("平昨","4") if exchange in ("INE","SHFE") else ("平","1")
        text=text.replace("|开|3.10","|"+name+"|3.10")
        scoped[1]["OffsetFlag"]=offset
        statement=statement_rows(text,symbol,"TradeID",exchange)
        assert match_actual_fees(scoped,statement)["fees_by_native_offset"]=={"0":"3.11",offset:"3.10"}
        for invalid in (scoped[:1],scoped+[scoped[0]], [scoped[0],dict(scoped[1],OffsetFlag="3")],
                        [dict(scoped[0],InvestUnitID="X"),scoped[1]]):
            try:
                match_actual_fees(invalid,statement)
            except EvidenceError:
                pass
            else:
                raise AssertionError("unproven statement scope accepted")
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
    with TemporaryDirectory() as temp:
        root=Path(temp)
        empty=[{"kind":"login","domain":"Trader","data":{"TradingDay":"20261211"}},
               {"kind":"settlement_query","request_id":17,"data":{"TradingDay":"20261211","CurrencyID":""}},
               {"kind":"settlement_statement","domain":"Trader","connection":"primary","request_id":17,
                "is_last":True,"error_id":None,"data":None}]
        summary={"sdk_version":"6.7.13","environment":"simnow",
                 "binding_revision":"f5d1e3244bb1e8831742e0efbe7a707780e39261",
                 "md_api_version":"v6.7.13","trader_api_version":"v6.7.13",
                 "md_library_sha256":"0"*64,"trader_library_sha256":"1"*64,
                 "mode":"--read-only","query_only":True,"orders_submitted":0,
                 "settlement_confirmed":False,"status":"PASS","event_count":len(empty)}
        def store(records,body):
            (root/"events.jsonl").write_text("".join(json.dumps(e)+"\n" for e in records))
            (root/"summary.json").write_text(json.dumps({**summary,"event_count":len(records)}))
            (root/"settlement.body").write_bytes(body)
        store(empty,b"")
        assert settlement_availability(root,"20261211")["status"]=="COMPLETE_EMPTY"
        body=b"synthetic"
        response={**empty[-1],"data":{"TradingDay":"20261211","CurrencyID":"",
                  "SettlementID":1,"SequenceNo":1,"account_alias":"A","content_bytes":len(body),
                  "content_sha256":hashlib.sha256(body).hexdigest()}}
        store([*empty[:-1],response],body)
        assert settlement_availability(root,"20261211")["status"]=="BODY_BYTES_MATCH"
        store([*empty[:-1],response],body+b"x")
        try:
            settlement_availability(root,"20261211")
        except EvidenceError:
            pass
        else:
            raise AssertionError("invalid settlement body accepted")
        store([*empty[:-1],{**empty[-1],"is_last":False}],b"")
        assert settlement_availability(root,"20261211")["status"]=="INCOMPLETE_OBSERVATION"
        # Build a separate synthetic candidate tree. A valid body hash and
        # compatible day/symbol still cannot attest account linkage.
        captures = root / "captures"
        run = captures / "simnow" / "run-synthetic"
        run.mkdir(parents=True)
        trade = {"kind":"trade","domain":"Trader","connection":"primary","request_id":12,
                 "is_last":True,"error_id":None,
                 "data":{"InstrumentID":"rb2701","ExchangeID":"SHFE","TradingDay":"20261211"}}
        instrument = {"kind":"instrument","domain":"Trader","connection":"primary",
                      "request_id":14,"is_last":True,"error_id":None,
                      "data":{"InstrumentID":"rb2701","ExchangeID":"SHFE",
                              "ProductClass":"1","VolumeMultiple":10}}
        rate_filter = {"kind":"commission_rate_filter","request_id":16,
                       "data":{"InstrumentID":"rb2701","ExchangeID":"SHFE"}}
        rate_row = {"kind":"commission_rate","domain":"Trader","connection":"primary",
                    "request_id":16,"is_last":True,"error_id":None,"data":observed}
        records = [empty[0], trade, instrument, rate_filter, rate_row, empty[1], response]
        (run/"events.jsonl").write_text("".join(json.dumps(e)+"\n" for e in records))
        (run/"summary.json").write_text(json.dumps({**summary,"event_count":len(records)}))
        (run/"settlement.body").write_bytes(body)
        ready = settlement_readiness(captures)
        assert ready["scope_candidate_cases"] == 1
        assert ready["account_linkage"] == "UNPROVEN" and not ready["settlement_verified"]
        assert ready["cases"][0]["status"] == "SCOPE_CANDIDATES_ONLY"
        (run/"settlement.body").write_bytes(body+b"x")
        bad = settlement_readiness(captures)
        assert bad["scope_candidate_cases"] == 0
        assert bad["settlement_observations"][0]["status"] == "BLOCKED"
        (run/"settlement.body").unlink()
        assert settlement_readiness(captures)["settlement_observations"][0]["status"] == "BODY_MISSING"

        # A standalone read-only settlement query with a null terminal row
        # is an observation even when there are no trades or rates.
        empty_run = captures / "simnow" / "run-empty"
        empty_run.mkdir()
        (empty_run / "events.jsonl").write_text("".join(json.dumps(e)+"\n" for e in empty))
        (empty_run / "summary.json").write_text(json.dumps({**summary,"event_count":len(empty)}))
        (empty_run / "settlement.body").write_bytes(b"")
        empty_ready = settlement_readiness(captures)
        assert empty_ready["candidate_runs"] == 2
        assert empty_ready["scope_candidate_cases"] == 0
        assert {b["status"] for b in empty_ready["settlement_observations"]} == {"BODY_MISSING", "COMPLETE_EMPTY"}
        assert not empty_ready["settlement_verified"] and not empty_ready["production_acceptance"]
    return {"self_test": "PASS"}


def settlement_availability(run, requested_day):
    """Prove only query completion and body integrity, not fee allocation."""
    require(isinstance(requested_day,str) and DAY.fullmatch(requested_day),"INVALID_SETTLEMENT_DAY")
    events, login_day, digest=load_run(run,allow_failed_scope_capture=True)
    summary=json.loads((run/"summary.json").read_bytes())
    query=[(i,e) for i,e in enumerate(events) if e.get("kind")=="settlement_query"]
    responses=[(i,e) for i,e in enumerate(events) if e.get("kind")=="settlement_statement"]
    errors=sorted({e["error_id"] for e in events if type(e.get("error_id")) is int and e["error_id"]!=0})
    result={"status":"INCOMPLETE_OBSERVATION","capture_status":summary["status"],
            "requested_day":requested_day,"login_day":login_day,"events_sha256":digest,
            "error_ids":errors,"settlement_verified":False,"production_acceptance":False}
    if not query:
        return result
    require(len(query)==1 and query[0][1].get("request_id")==17
            and query[0][1].get("data",{}).get("TradingDay")==requested_day
            and query[0][1]["data"].get("CurrencyID") in ("","CNY"),"INVALID_SETTLEMENT_QUERY")
    result["explicit_login_account_requested"]=query[0][1]["data"].get("account_selector")=="LOGIN_USER"
    result["explicit_cny_requested"]=query[0][1]["data"]["CurrencyID"]=="CNY"
    require(all(i>query[0][0] and e.get("domain")=="Trader"
                and e.get("connection")=="primary" and e.get("request_id")==17
                for i,e in responses),"INVALID_SETTLEMENT_RESPONSE_SCOPE")
    terminal=[i for i,e in responses if e.get("is_last") is True]
    result["terminal_observed"]=bool(responses) and terminal==[responses[-1][0]]
    if errors or summary["status"]!="PASS" or not result["terminal_observed"]:
        return result
    fragments=complete_query(events,"settlement_statement")
    require(all(r.get("TradingDay") in ("",requested_day) and r.get("CurrencyID") in ("","CNY")
                and type(r.get("content_bytes")) is int and r["content_bytes"]>=0
                for r in fragments),"INVALID_SETTLEMENT_FRAGMENT")
    result["fragment_identity"]=settlement_identity(fragments)
    body=(run/"settlement.body").read_bytes()
    result.update({"fragments":len(fragments),"body_bytes":len(body),
                   "body_sha256":hashlib.sha256(body).hexdigest()})
    if not body:
        require(not any(r["content_bytes"] for r in fragments)
                and all(r.get("content_sha256")==hashlib.sha256(b"").hexdigest()
                        for r in fragments),"EMPTY_BODY_CONFLICT")
        result["status"]="COMPLETE_EMPTY"
    else:
        spec=importlib.util.spec_from_file_location("settlement_integrity",Path(__file__).with_name("check-ctp-settlement.py"))
        checker=importlib.util.module_from_spec(spec)
        spec.loader.exec_module(checker)
        with (run/"events.jsonl").open("rb") as stream:
            try:
                result["integrity"]=checker.inspect_delivery(stream,BytesIO(body),digest)
            except (ValueError,KeyError,TypeError):
                raise EvidenceError("SETTLEMENT_INTEGRITY_FAILED") from None
        result.update(currency_present=all(r.get("CurrencyID")=="CNY" for r in fragments),
                      broker_and_investor_match=all(r.get("identity_evidence")=={
                          "broker":"MATCH","subject_vs_login_user":"MATCH"} for r in fragments))
        if result["integrity"]["status"]!="BYTES_MATCH":
            result.update(status="BLOCKED",reason="NATIVE_SEQUENCE_UNPROVEN")
            return result
        result["status"]="BODY_BYTES_MATCH"
        # No text/body/account/row IDs in the export. Actual trade matching
        # must be a separate, scope-aware verification with the local body.
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--day-snapshot-run",type=Path)
    parser.add_argument("--confirmation-status-run",type=Path)
    parser.add_argument("--root", type=Path, default=Path("test_data/local/evidence/captures"))
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--settlement-readiness", action="store_true",
                        help="offline candidate input and statement integrity review; never joins accounts")
    parser.add_argument("--rate-scope-run", type=Path, help="summarize one read-only query-only rate comparison, including failed captures")
    parser.add_argument("--settlement-availability-run",type=Path,
                        help="check an explicit-day private settlement capture without exporting body or rows")
    parser.add_argument("--match-exchange",choices=tuple(EXCHANGE_LABELS))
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
        elif args.day_snapshot_run:
            events,day,digest=load_run(args.day_snapshot_run)
            require(json.loads((args.day_snapshot_run/"summary.json").read_bytes()).get("query_only") is True,
                    "DAY_SNAPSHOT_MODE")
            result=dict(day_snapshot(events,day),events_sha256=digest)
        elif args.match_exchange:
            result=match_statement(args)
        elif args.settlement_readiness:
            require(not any((args.rate_scope_run, args.settlement_availability_run,
                             args.trade_run, args.rate_run, args.settlement_run, args.body,
                             args.day, args.instrument, args.same_account)),
                    "READINESS_MODE_CONFLICT")
            result = settlement_readiness(args.root)
        elif args.rate_scope_run:
            events, day, digest = load_run(args.rate_scope_run, allow_failed_scope_capture=True)
            result = {**rate_scope_capture(events), "login_day": day, "events_sha256": digest,
                      "capture_status": json.loads((args.rate_scope_run / "summary.json").read_bytes())["status"]}
        elif args.confirmation_status_run:
            run=args.confirmation_status_run
            events,day,digest=load_run(run)
            summary=json.loads((run/"summary.json").read_bytes())
            require(summary.get("query_only") is True and summary.get("settlement_status_query") is True
                    and not any(e.get("kind") in ("settlement_confirmation","test_insert","test_cancel","front_disconnected")
                                or e.get("error_id") not in (None,0) for e in events),"INVALID_STATUS_CAPTURE")
            result=dict(confirmation_status(events),login_day=day,events_sha256=digest)
        elif args.settlement_availability_run:
            result=settlement_availability(args.settlement_availability_run,args.day)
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
        return int(result.get("status") in ("CANDIDATE_MISMATCH","INCOMPLETE_OBSERVATION","BLOCKED"))
    except EvidenceError as e:
        print(json.dumps({"status": "BLOCKED", "reason": str(e)}))
        return 2
    except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
        print(json.dumps({"status": "BLOCKED", "reason": "INVALID_OR_UNAVAILABLE_LOCAL_EVIDENCE"}))
        return 2


if __name__ == "__main__":
    sys.exit(main())
