#!/usr/bin/env python3
"""Bounded six-market read-only fee survey. No settlement confirmation or orders."""
import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
from datetime import datetime
from decimal import Decimal, InvalidOperation

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("m3", Path(__file__).with_name("verify-m3-simnow-trial.py"))
m3 = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(m3)
# Candidates only: exact listing, product class, rate scope and date are verified
# from native facts; no claim of listing, liquidity or current public fee.
CANDIDATES = {
    "SHFE": ("rb2701", "rb2705", "hc2701", "au2702", "au2706", "ag2702", "al2701", "sp2701"),
    "INE": ("sc2701", "sc2702", "nr2701", "nr2705", "lu2701", "bc2701", "ec2702"),
    "DCE": ("m2701", "m2705", "c2701", "a2701", "y2701", "i2701", "jm2701", "j2701", "p2701", "jd2701"),
    "CZCE": ("MA701", "MA705", "SA701", "SA705", "FG701", "RM701", "SR701", "PR701", "AP701"),
    "CFFEX": ("IF2701", "IF2703", "IC2701", "IM2701", "T2703", "TF2703", "TS2703", "TL2703"),
    "GFEX": ("ps2701", "ps2705", "si2701", "lc2701", "lc2705", "pt2706", "pd2706", "li2706"),
}
ORDER_CANDIDATES = {
    "SHFE": ("rb2701", "au2702"), "INE": ("sc2701", "nr2701"),
    "DCE": ("m2701", "jm2701"), "CZCE": ("MA701", "SA701"),
    "CFFEX": ("IF2701", "T2703"), "GFEX": ("ps2701", "lc2701"),
}
TIERS = ("Open", "Close", "CloseToday")
MODES = ("MONEY", "VOLUME", "MIXED", "ZERO")
ORDER_FIELDS = ("OrderCommByVolume", "OrderActionCommByVolume", "OrderCommByTrade", "OrderActionCommByTrade")
PIN = "f5d1e3244bb1e8831742e0efbe7a707780e39261"


def require(ok, label):
    if not ok:
        raise ValueError(label)


def number(value):
    require(isinstance(value, str), "INVALID_NUMERIC_FIELD")
    result = Decimal(value)
    require(result.is_finite() and result >= 0, "INVALID_NUMERIC_FIELD")
    return result


def classify(a, b):
    a, b = number(a), number(b)
    return "MIXED" if a and b else "MONEY" if a else "VOLUME" if b else "ZERO"


def scope(row, symbol, exchange):
    return (row.get("account_alias") == "A" and row.get("identity_subject") == "InvestorID"
            and row.get("identity_evidence") == {"broker": "MATCH", "subject_vs_login_user": "MATCH"}
            and row.get("InstrumentID") == symbol and row.get("ExchangeID") in ("", exchange)
            and row.get("InvestorRange") == "3" and row.get("InvestUnitID") == "")


def completed(events, kind, req):
    group = [e for e in events if e.get("kind") == kind and e.get("request_id") == req]
    require(group and all(e.get("domain") == "Trader" and e.get("connection") == "primary"
            and e.get("error_id") in (None, 0) for e in group)
            and group[-1].get("is_last") is True
            and sum(e.get("is_last") is True for e in group) == 1
            and all(isinstance(e.get("data"), dict) or
                    (e.get("data") is None and e.get("is_last") is True) for e in group),
            "QUERY_INCOMPLETE_OR_ERROR")
    return [e["data"] for e in group if isinstance(e.get("data"), dict)]


def submission(events, kind, req, selector):
    filters = [e for e in events if e.get("kind") == kind+"_filter" and e.get("request_id") == req]
    sends = [e for e in events if e.get("kind") == kind+"_submission" and e.get("request_id") == req]
    require(len(filters) == len(sends) == 1 and filters[0].get("data") == selector
            and sends[0].get("data") == {"return_code": 0}, "QUERY_SELECTOR_OR_SUBMISSION")


def interpret(events, summary, exchange, symbol, kind):
    require(summary.get("environment") == "simnow" and summary.get("sdk_version") == "6.7.13"
            and summary.get("binding_revision") == PIN and summary.get("mode") == "--read-only"
            and summary.get("query_only") is True and summary.get("orders_submitted") == 0
            and summary.get("settlement_confirmed") is False and summary.get("event_count") == len(events),
            "INVALID_CAPTURE_SCOPE")
    require(not any(e.get("kind") in ("test_insert", "test_cancel", "settlement_confirmation",
                "commission_settlement_confirmation_authorized", "front_disconnected") for e in events),
            "NOT_QUIET_READ_ONLY")
    days = [e["data"]["TradingDay"] for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"), dict)]
    require(len(days) == 1 and re.fullmatch(r"[0-9]{8}", days[0]), "TRADER_DAY")
    datetime.strptime(days[0], "%Y%m%d")
    definitions = completed(events, "instrument", 14)
    require(len(definitions) == 1, "NO_EXACT_DEFINITION")
    d = definitions[0]
    require(d.get("InstrumentID") == symbol and d.get("ExchangeID") == exchange
            and d.get("ProductClass") == "1" and isinstance(d.get("ProductID"), str)
            and re.fullmatch(r"[A-Za-z0-9]+", d["ProductID"])
            and type(d.get("VolumeMultiple")) is int and d["VolumeMultiple"] > 0
            and number(d["PriceTick"]) > 0, "INVALID_FUTURES_DEFINITION")
    result = {"trading_day": days[0], "product": d["ProductID"], "multiplier": d["VolumeMultiple"],
              "min_limit_volume": d.get("MinLimitOrderVolume"), "max_limit_volume": d.get("MaxLimitOrderVolume")}
    require(summary.get("status") == "PASS", "CAPTURE_FAILED")
    require(not any(e.get("error_id") not in (None, 0) for e in events), "CAPTURE_ERROR")
    submission(events, "commission_rate", 16, {"InstrumentID": symbol, "ExchangeID": exchange})
    rates = completed(events, "commission_rate", 16)
    if kind == "rates":
        if not rates:
            return dict(result, status="EMPTY_RATE_RESPONSE")
        require(len(rates) == 1 and scope(rates[0], symbol, exchange)
                and rates[0].get("BizType") in ("", "1"), "AMBIGUOUS_RATE_SCOPE")
        r = rates[0]
        tiers = {}
        for tier in TIERS:
            a, b = r[tier+"RatioByMoney"], r[tier+"RatioByVolume"]
            tiers[tier] = {"mode": classify(a,b), "money": a, "volume": b}
        return dict(result, status="RATE_OBSERVED", tiers=tiers,
                    distinct_close_terms=(number(tiers["Close"]["money"]), number(tiers["Close"]["volume"]))
                    != (number(tiers["CloseToday"]["money"]), number(tiers["CloseToday"]["volume"])))
    submission(events, "order_commission_rate", 26, {"InstrumentID": symbol})
    orders = completed(events, "order_commission_rate", 26)
    if not orders:
        return dict(result, status="EMPTY_ORDER_RATE_RESPONSE")
    require(all(scope(r, symbol, exchange) for r in orders), "AMBIGUOUS_ORDER_RATE_SCOPE")
    speculative = [r for r in orders if r.get("HedgeFlag") == "1"]
    if len(speculative) != 1:
        return dict(result, status="UNRESOLVED_SPECULATIVE_ORDER_RATE", row_count=len(orders))
    values = {k: speculative[0][k] for k in ORDER_FIELDS}
    positive = any(number(v) > 0 for v in values.values())
    # Validate every term even if a preceding term was positive.
    require(all(number(v) >= 0 for v in values.values()), "INVALID_ORDER_RATE")
    return dict(result, status="ORDER_RATE_OBSERVED", order_rates=values,
                any_positive=positive, row_count=len(orders))


def read_case(run, exchange, symbol, kind):
    raw, events, summary = m3.read_capture(run)
    return dict(interpret(events, summary, exchange, symbol, kind),
                events_sha256=hashlib.sha256(raw).hexdigest())


def aggregate(cases):
    coverage = {}
    for exchange in CANDIDATES:
        # Group by actual Trader day. Never combine conflicting days silently.
        days = sorted({c["trading_day"] for c in cases if c["exchange"] == exchange
                       and c.get("status") in ("RATE_OBSERVED", "ORDER_RATE_OBSERVED")})
        per_day = {}
        for day in days:
            rows = [c for c in cases if c["exchange"] == exchange and c.get("trading_day") == day]
            tiers = {}
            for tier in TIERS:
                modes = {}
                for mode in MODES:
                    hits = [c for c in rows if c.get("status") == "RATE_OBSERVED"
                            and c["tiers"][tier]["mode"] == mode]
                    modes[mode] = {"contracts": sorted({c["symbol"] for c in hits}),
                                   "products": sorted({c["product"] for c in hits}),
                                   "status": "RATE_OBSERVED" if hits else "NO_SAMPLE"}
                tiers[tier] = modes
            per_day[day] = {"tiers": tiers,
                "positive_order_rate_contracts": sorted({c["symbol"] for c in rows
                    if c.get("status") == "ORDER_RATE_OBSERVED" and c["any_positive"]}),
                "zero_order_rate_contracts": sorted({c["symbol"] for c in rows
                    if c.get("status") == "ORDER_RATE_OBSERVED" and not c["any_positive"]})}
        coverage[exchange] = per_day
    return {"status": "SURVEY_OBSERVATIONS_ONLY", "cases": cases, "coverage": coverage,
            "case_count": len(cases), "not_a_complete_listing": True,
            "rate_effective_time": "UNPROVEN", "settlement_verified": False,
            "production_admission": "NONE"}


def review_reports(directories):
    """Revalidate completed local captures and merge reports without connecting."""
    cases = []
    seen = set()
    root = (ROOT/"test_data/local/evidence/captures/simnow").resolve()
    for directory in directories:
        data = json.loads((directory/"survey.json").read_text())
        for item in data["cases"]:
            exchange, symbol, kind = (item[k] for k in ("exchange","symbol","kind"))
            require(kind in ("rates","orders") and exchange in CANDIDATES
                    and symbol in (CANDIDATES if kind == "rates" else ORDER_CANDIDATES)[exchange],
                    "INVALID_REVIEW_CANDIDATE")
            capture = item.get("capture")
            if not capture:
                # No raw capture to revalidate; retain the negative observation.
                cases.append({"exchange":exchange,"symbol":symbol,"kind":kind,
                              "status":"NO_COMPLETE_CAPTURE"})
                continue
            run = (ROOT/capture).resolve()
            require(run.parent == root and run.name.startswith("run-"), "INVALID_CAPTURE_PATH")
            key = (str(run), exchange, symbol, kind)
            if key in seen:
                continue
            seen.add(key)
            row = {"exchange":exchange,"symbol":symbol,"kind":kind,
                   "capture":str(run.relative_to(ROOT))}
            try:
                observed = read_case(run,exchange,symbol,kind)
                if item.get("events_sha256"):
                    require(observed["events_sha256"] == item["events_sha256"],
                            "CAPTURE_HASH_CHANGED")
                row.update(observed)
                if item.get("exit_code") != 0:
                    row["status"] = "CAPTURE_PROCESS_FAILED"
            except (ValueError,KeyError,TypeError,OSError,InvalidOperation):
                row["status"] = "UNPROVEN"
            cases.append(row)
    return aggregate(cases)


def save(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2)+"\n")
    tmp.replace(path)


def survey(profile, exchanges, kind, only):
    config = tomllib.loads(profile.read_text())
    c = config["connection"]
    require((c["trader_front"], c["md_front"]) ==
            ("tcp://182.254.243.31:30001", "tcp://182.254.243.31:30011"), "FIRST_SIMNOW_ONLY")
    sdk = ROOT/"config/test-environments/simnow.example.toml"
    probe = ROOT/"target/simnow-probe/debug/nautilus-ctp-simnow-probe"
    require(probe.is_file() and os.access(probe, os.X_OK)
            and tomllib.loads(sdk.read_text())["execution"]["orders_enabled"] is False, "MISSING_READ_ONLY_PROBE")
    selected = [(exchange, symbol, phase) for phase in ("rates","orders")
                if kind in ("both", phase) for exchange in exchanges
                for symbol in (CANDIDATES if phase == "rates" else ORDER_CANDIDATES)[exchange]
                if not only or symbol in only]
    require(selected and (not only or set(only) <= {s for _,s,_ in selected}), "UNKNOWN_CANDIDATE")
    parent = ROOT/"test_data/local/evidence/validation"
    parent.mkdir(parents=True, exist_ok=True)
    with (parent/"m3-fee-survey.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        out = Path(tempfile.mkdtemp(prefix="m3-fee-survey.", dir=parent))
        print("Results:", out.relative_to(ROOT), flush=True)
        cases = []
        no_login = 0
        for exchange, symbol, phase in selected:
            row = {"exchange": exchange, "symbol": symbol, "kind": phase}
            env = {k:v for k,v in os.environ.items() if not k.startswith("CTP_")}
            env.update(CTP_CAPTURE_QUERY_ONLY="1", CTP_CAPTURE_NATIVE_DIAGNOSTICS="1",
                       CTP_CAPTURE_FEE_RATE="1", CTP_CAPTURE_FEE_EXCHANGE=exchange,
                       CTP_SIMNOW_INSTRUMENT=symbol)
            if phase == "orders":
                env["CTP_CAPTURE_ORDER_FEE_RATE"] = "1"
            log = out/f"{exchange}-{symbol}-{phase}.log"
            with log.open("wb") as stream:
                try:
                    proc = subprocess.run([str(probe), str(sdk), str(profile), "--read-only"],
                                          cwd=ROOT, env=env, stdout=stream, stderr=subprocess.STDOUT,
                                          timeout=210, check=False)
                    row["exit_code"] = proc.returncode
                except subprocess.TimeoutExpired:
                    row["exit_code"] = 124
            matches = re.findall(r"^Evidence directory: (.+)$", log.read_text(errors="replace"), re.M)
            run = (ROOT/matches[-1]).resolve() if len(matches) == 1 else None
            capture_root = (ROOT/"test_data/local/evidence/captures/simnow").resolve()
            valid_run = run is not None and run.parent == capture_root and run.name.startswith("run-")
            if valid_run and (run/"summary.json").is_file():
                row["capture"] = str(run.relative_to(ROOT))
                try:
                    row.update(read_case(run, exchange, symbol, phase))
                    if row["exit_code"] != 0:
                        row["status"] = "CAPTURE_PROCESS_FAILED"
                except (ValueError, KeyError, TypeError, OSError, InvalidOperation) as error:
                    row["status"] = "UNPROVEN"
                    label = str(error)
                    row["reason"] = label if re.fullmatch(r"[A-Z_]+", label) else "EVIDENCE_READ_OR_SCHEMA_ERROR"
                # A completed summary may still be a failed connection.
                try:
                    _, events, _ = m3.read_capture(run)
                    logged_in = any(e.get("kind") == "login" and e.get("domain") == "Trader"
                                    and isinstance(e.get("data"),dict)
                                    and e.get("error_id") in (None,0) for e in events)
                except (ValueError, KeyError, TypeError, OSError):
                    logged_in = False
            else:
                row["status"] = "NO_COMPLETE_CAPTURE"
                logged_in = False
            cases.append(row)
            save(out/"survey.json", aggregate(cases))
            print(exchange, symbol, phase, row["status"], flush=True)
            no_login = 0 if logged_in else no_login + 1
            if no_login >= 2:
                print("STOP: two consecutive sessions without proven Trader login; preserve partial survey.", flush=True)
                break
        report = aggregate(cases)
        report["planned_cases"] = len(selected)
        report["not_attempted"] = len(selected)-len(cases)
        save(out/"survey.json", report)
        print("Share survey.json only:", out.relative_to(ROOT)/"survey.json", flush=True)
        return 0 if all(c["status"] in ("RATE_OBSERVED","ORDER_RATE_OBSERVED",
                        "EMPTY_RATE_RESPONSE","EMPTY_ORDER_RATE_RESPONSE") for c in cases) and len(cases)==len(selected) else 2


def self_test():
    assert [classify(a,b) for a,b in (("0.1","0"),("0","1"),("0.1","1"),("0","0"))] == list(MODES)
    for bad in ("NaN","Infinity","-1"):
        try:
            classify(bad,"0")
        except ValueError:
            pass
        else:
            raise AssertionError("Invalid rate accepted")
    def response(kind, rid, data):
        return dict(kind=kind,request_id=rid,domain="Trader",connection="primary",error_id=0,is_last=True,data=data)
    day = "20261215"
    identity = dict(account_alias="A",identity_subject="InvestorID",
                    identity_evidence={"broker":"MATCH","subject_vs_login_user":"MATCH"},
                    InvestorRange="3",InvestUnitID="")
    for exchange, candidates in CANDIDATES.items():
        symbol=candidates[0]
        d=dict(InstrumentID=symbol,ExchangeID=exchange,ProductClass="1",ProductID="test",
               VolumeMultiple=10,PriceTick="1",MinLimitOrderVolume=1,MaxLimitOrderVolume=20)
        rate=dict(identity,InstrumentID=symbol,ExchangeID="",BizType="",
                  OpenRatioByMoney="0.1",OpenRatioByVolume="1",
                  CloseRatioByMoney="0",CloseRatioByVolume="1",
                  CloseTodayRatioByMoney="0",CloseTodayRatioByVolume="0")
        events=[dict(kind="login",domain="Trader",data={"TradingDay":day}),
                response("instrument",14,d),
                dict(kind="commission_rate_filter",request_id=16,data={"InstrumentID":symbol,"ExchangeID":exchange}),
                dict(kind="commission_rate_submission",request_id=16,data={"return_code":0}),
                response("commission_rate",16,rate)]
        summary=dict(environment="simnow",sdk_version="6.7.13",binding_revision=PIN,mode="--read-only",
                     query_only=True,orders_submitted=0,settlement_confirmed=False,status="PASS",event_count=len(events))
        result=interpret(events,summary,exchange,symbol,"rates")
        assert result["tiers"]["Open"]["mode"]=="MIXED"
        assert result["tiers"]["Close"]["mode"]=="VOLUME"
        assert result["tiers"]["CloseToday"]["mode"]=="ZERO"
        empty=interpret(events[:-1]+[response("commission_rate",16,None)],summary,exchange,symbol,"rates")
        assert empty["status"]=="EMPTY_RATE_RESPONSE"
        invalid=events[:-1]+[response("commission_rate",16,dict(rate,InstrumentID="wrong"))]
        try:
            interpret(invalid,summary,exchange,symbol,"rates")
        except ValueError:
            pass
        else:
            raise AssertionError("Wrong contract accepted")
        order=dict(identity,InstrumentID=symbol,ExchangeID=exchange,HedgeFlag="1",
                   **{k: "0" for k in ORDER_FIELDS})
        order["OrderCommByVolume"]="1"
        extended=events+[dict(kind="order_commission_rate_filter",request_id=26,data={"InstrumentID":symbol}),
                         dict(kind="order_commission_rate_submission",request_id=26,data={"return_code":0}),
                         response("order_commission_rate",26,order)]
        assert interpret(extended,dict(summary,event_count=len(extended)),exchange,symbol,"orders")["any_positive"]
        assert interpret(extended[:-1]+[response("order_commission_rate",26,None)],
                         dict(summary,event_count=len(extended)),exchange,symbol,"orders")["status"]=="EMPTY_ORDER_RATE_RESPONSE"
    assert all(not v for v in aggregate([])["coverage"].values())
    print(json.dumps({"self_test":"PASS","exchanges":6,"production_admission":"NONE"}))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    group=parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--self-test",action="store_true")
    group.add_argument("--run",type=Path,metavar="FIRST_LOCAL_TOML")
    group.add_argument("--review",type=Path,nargs="+",metavar="SURVEY_DIRECTORY")
    parser.add_argument("--exchange",choices=tuple(CANDIDATES),action="append")
    parser.add_argument("--kind",choices=("rates","orders","both"),default="both")
    parser.add_argument("--only",nargs="+")
    args=parser.parse_args()
    os.umask(0o077)
    if args.self_test:
        self_test()
        return 0
    try:
        if args.review:
            print(json.dumps(review_reports(args.review),indent=2))
            return 0
        return survey(args.run.resolve(),list(dict.fromkeys(args.exchange or CANDIDATES)),args.kind,args.only)
    except (ValueError,KeyError,TypeError,OSError,InvalidOperation) as error:
        label=str(error)
        print("STOP:",label if re.fullmatch(r"[A-Z_]+",label) else "PROFILE_OR_LOCAL_IO_ERROR")
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
