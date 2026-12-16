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
    require(result.is_finite() and 0 <= result < Decimal("1.7976931348623157e308"), "INVALID_NUMERIC_FIELD")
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
            and all("data" in e and type(e.get("is_last")) is bool for e in group)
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
            and sends[0].get("data") == {"return_code": 0}
            and events.index(filters[0]) < events.index(sends[0])
            and all(i > events.index(sends[0]) for i,e in enumerate(events)
                    if e.get("kind") == kind and e.get("request_id") == req), "QUERY_SELECTOR_OR_SUBMISSION")


def interpret(events, summary, exchange, symbol, kind, base=None):
    require(all(isinstance(e,dict) for e in events),"INVALID_EVENT")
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
    require(summary.get("status") == "PASS", "CAPTURE_FAILED")
    require(not any(e.get("error_id") not in (None, 0) or e.get("kind") == "error"
                    for e in events), "CAPTURE_ERROR")
    if kind=="depth":
        require(base==1000 and symbol=="","DEPTH_SCOPE")
        submission(events,"survey_depth",base,{"ExchangeID":exchange,"ProductClass":"1"})
        ticks=completed(events,"survey_depth",base)
        volumes={}
        limits={}
        for r in ticks:
            if r.get("ExchangeID")!=exchange or r.get("TradingDay")!=days[0]:
                continue
            name=r.get("InstrumentID")
            if not isinstance(name,str) or not re.fullmatch(r"[A-Za-z0-9]{1,30}",name):
                continue
            require(name not in volumes,"AMBIGUOUS_DEPTH")
            v=r.get("Volume")
            if type(v) is int and 0<=v<2147483647:
                volumes[name]=v
            # Only a dated price scenario. Never use a missing band as zero.
            try:
                low,high=number(r.get("LowerLimitPrice")),number(r.get("UpperLimitPrice"))
                if 0<low<high:
                    limits[name]=str(high)
            except (ValueError,InvalidOperation):
                continue
        return dict(trading_day=days[0],status="DEPTH_OBSERVED" if volumes else "NO_SAMPLE",
                    volume=volumes,upper_limits=limits,query_rows=len(ticks),quote_freshness="UNPROVEN")
    if base is not None:
        require(type(base) is int and base in range(1000,1024,3), "INVALID_BATCH_ID")
        submission(events, "instrument", base, {"InstrumentID":symbol,"ExchangeID":exchange})
    rows = completed(events, "instrument", base or 14)
    if kind == "directory":
        require(base == 1000 and symbol == "" and all(d.get("ExchangeID")==exchange for d in rows),
                "DIRECTORY_SCOPE")
        futures = [d for d in rows if d.get("ProductClass")=="1"]
        require(all("ProductClass" in d for d in rows),"INCOMPLETE_DIRECTORY")
        require(len({d["InstrumentID"] for d in futures})==len(futures), "DUPLICATE_FUTURE")
        listing = []
        for d in futures:
            require(all(re.fullmatch(r"[A-Za-z0-9]{1,30}",d[k]) for k in ("InstrumentID","ProductID")),
                    "INVALID_FUTURE")
            listing.append({k:d.get(k) for k in ("InstrumentID","ProductID","OpenDate","ExpireDate",
                "MinLimitOrderVolume","MaxLimitOrderVolume","VolumeMultiple","PriceTick",
                "IsTrading","InstLifePhase","PositionDateType")})
        return dict(trading_day=days[0],status="DIRECTORY_OBSERVED" if listing else "NO_SAMPLE",
                    futures=listing,query_rows=len(rows))
    # InstrumentID queries also return options with the same prefix.
    definitions = [d for d in rows if d.get("InstrumentID")==symbol and d.get("ExchangeID")==exchange]
    require(len(definitions) == 1, "NO_EXACT_DEFINITION")
    d = definitions[0]
    require(d.get("InstrumentID") == symbol and d.get("ExchangeID") == exchange
            and d.get("ProductClass") == "1" and isinstance(d.get("ProductID"), str)
            and re.fullmatch(r"[A-Za-z0-9]+", d["ProductID"])
            and type(d.get("VolumeMultiple")) is int and d["VolumeMultiple"] > 0
            and number(d["PriceTick"]) > 0, "INVALID_FUTURES_DEFINITION")
    result = {"trading_day": days[0], "product": d["ProductID"], "multiplier": d["VolumeMultiple"],
              "min_limit_volume": d.get("MinLimitOrderVolume"), "max_limit_volume": d.get("MaxLimitOrderVolume")}
    result.update(is_trading=d.get("IsTrading"), expiry=d.get("ExpireDate"))
    if kind == "margins":
        require(base is not None,"MISSING_MARGIN_SELECTOR")
        rid=base+1
        submission(events,"margin_rate",rid,{"InstrumentID":symbol,"ExchangeID":exchange,"HedgeFlag":"1"})
        margins=completed(events,"margin_rate",rid)
        if not margins:
            return dict(result,status="EMPTY_MARGIN_RESPONSE")
        require(len(margins)==1 and scope(margins[0],symbol,exchange) and margins[0].get("HedgeFlag")=="1",
                "AMBIGUOUS_MARGIN_SCOPE")
        row=margins[0]
        relative=row.get("IsRelative")
        require(type(relative) is int and relative in (0,1),"INVALID_MARGIN_BASIS")
        fields={side+"MarginRatioBy"+unit for side in ("Long","Short") for unit in ("Money","Volume")}
        terms={key:row[key] for key in sorted(fields)}
        require(all(number(v)>=0 for v in terms.values()),"INVALID_MARGIN")
        return dict(result,status="RELATIVE_MARGIN_OBSERVED" if relative else "ABSOLUTE_MARGIN_OBSERVED",
                    terms=terms,margin_price_basis="UNPROVEN")
    if kind == "rates":
        rid = base+1 if base else 16
        submission(events, "commission_rate", rid, {"InstrumentID": symbol, "ExchangeID": exchange})
        rates = completed(events, "commission_rate", rid)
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
    rid = base+2 if base else 26
    submission(events, "order_commission_rate", rid, {"InstrumentID": symbol})
    orders = completed(events, "order_commission_rate", rid)
    if not orders:
        return dict(result, status="EMPTY_ORDER_RATE_RESPONSE")
    product_scope = all(r.get("InvestorRange") == "1" and r.get("InstrumentID") == d["ProductID"]
        and r.get("ExchangeID") in ("", exchange) and r.get("InvestUnitID") == ""
        and r.get("identity_evidence",{}).get("broker") == "MATCH"
        and r.get("identity_subject") == "InvestorID" and r.get("account_alias") == "A" for r in orders)
    require(product_scope or all(scope(r, symbol, exchange) for r in orders), "AMBIGUOUS_ORDER_RATE_SCOPE")
    speculative = [r for r in orders if r.get("HedgeFlag") == "1"]
    if len(speculative) != 1:
        return dict(result, status="UNRESOLVED_SPECULATIVE_ORDER_RATE", row_count=len(orders))
    values = {k: speculative[0][k] for k in ORDER_FIELDS}
    positive = any(number(v) > 0 for v in values.values())
    # Validate every term even if a preceding term was positive.
    require(all(number(v) >= 0 for v in values.values()), "INVALID_ORDER_RATE")
    return dict(result, status="PRODUCT_ORDER_RATE_OBSERVED" if product_scope else "ORDER_RATE_OBSERVED",
                investor_range=speculative[0]["InvestorRange"],application="UNPROVEN",order_rates=values,
                any_positive=positive, row_count=len(orders))


def read_case(run, exchange, symbol, kind, base=None):
    raw, events, summary = m3.read_capture(run)
    return dict(interpret(events, summary, exchange, symbol, kind, base),
                events_sha256=hashlib.sha256(raw).hexdigest())


def day_volumes(cases,exchange,day):
    sources=[c["volume"] for c in cases if c.get("status")=="DEPTH_OBSERVED"
             and c["exchange"]==exchange and c["trading_day"]==day]
    # Do not choose arbitrarily between conflicting observations.
    return sources[0] if len(sources)==1 else {}


def margin_scenarios(rows):
    """Per-lot sensitivity at the observed upper limit, not a broker requirement."""
    books=[row for row in rows if row["status"]=="DEPTH_OBSERVED"]
    if len(books)!=1:
        return {}
    scenarios={}
    for symbol,upper in books[0].get("upper_limits",{}).items():
        matches=[row for row in rows if row.get("symbol")==symbol and row.get("kind")=="margins"]
        if len(matches)!=1 or matches[0]["status"]!="ABSOLUTE_MARGIN_OBSERVED":
            continue
        row=matches[0]
        terms=row["terms"]
        notional=number(upper)*row["multiplier"]
        scenarios[symbol]=dict(upper=upper,per_lot_cny={
            side:str(notional*number(terms[side+"MarginRatioByMoney"])+number(terms[side+"MarginRatioByVolume"]))
            for side in ("Long","Short")})
    return scenarios


def aggregate(cases):
    coverage = {}
    for exchange in CANDIDATES:
        # Group by actual Trader day. Never combine conflicting days silently.
        days = sorted({c["trading_day"] for c in cases if c["exchange"] == exchange
                       and c.get("status") in ("RATE_OBSERVED", "ORDER_RATE_OBSERVED", "PRODUCT_ORDER_RATE_OBSERVED", "DIRECTORY_OBSERVED",
                           "ABSOLUTE_MARGIN_OBSERVED","RELATIVE_MARGIN_OBSERVED")})
        per_day = {}
        for day in days:
            rows = [c for c in cases if c["exchange"] == exchange and c.get("trading_day") == day]
            volumes=day_volumes(rows,exchange,day)
            facts = {}
            for c in rows:
                if c.get("status")=="RATE_OBSERVED":
                    facts.setdefault(c["symbol"],set()).add((c["product"],c["multiplier"],
                        tuple(number(t[k]) for t in c["tiers"].values() for k in ("money","volume"))))
            conflicts = sorted(symbol for symbol,v in facts.items() if len(v)>1)
            tiers = {}
            for tier in TIERS:
                modes = {}
                for mode in MODES:
                    hits = [c for c in rows if c.get("status") == "RATE_OBSERVED"
                            and c["tiers"][tier]["mode"] == mode]
                    eligible = {c["symbol"]:c for c in hits if c["symbol"] not in conflicts
                        and not (exchange=="DCE" and c["symbol"]=="m2701")
                        and c.get("is_trading")==1 and c.get("min_limit_volume")==1
                        and (c.get("max_limit_volume") or 0)>=1 and (c.get("expiry") or "")>day}
                    ranked = sorted(eligible.values(),key=lambda c:(not c["distinct_close_terms"],-volumes.get(c["symbol"],-1),c["expiry"],c["symbol"]))
                    if ranked:
                        ranked[1:] = sorted(ranked[1:],key=lambda c:(not c["distinct_close_terms"],c["product"]==ranked[0]["product"]))
                    modes[mode] = {"contracts": sorted({c["symbol"] for c in hits}),
                                   "products": sorted({c["product"] for c in hits}),
                                   "screen_candidates":[c["symbol"] for c in ranked[:2]],
                                   "status": "RATE_OBSERVED" if hits else "NO_SAMPLE"}
                tiers[tier] = modes
            per_day[day] = {"tiers": tiers,"conflicting_rate_contracts":conflicts,
                "margin_at_upper_limit_only":margin_scenarios(rows),
                "broker_margin_sufficiency":"UNPROVEN",
                "product_order_rate_only":sorted({c["product"] for c in rows
                    if c.get("status")=="PRODUCT_ORDER_RATE_OBSERVED"}),
                "positive_order_rate_contracts": sorted({c["symbol"] for c in rows
                    if c.get("status") == "ORDER_RATE_OBSERVED" and c["any_positive"]}),
                "zero_order_rate_contracts": sorted({c["symbol"] for c in rows
                    if c.get("status") == "ORDER_RATE_OBSERVED" and not c["any_positive"]})}
        coverage[exchange] = per_day
    # Count each venue/tier/mode once per Trader day. Empty, failed and
    # unrequested scopes stay separate in cases, never contributing a zero.
    counts={}
    for venue,days in coverage.items():
        for day,data in days.items():
            total=counts.setdefault(day,{"observed":0,"by_exchange":dict.fromkeys(CANDIDATES,0)})
            n=sum(cell["status"]=="RATE_OBSERVED" for tier in data["tiers"].values() for cell in tier.values())
            total["by_exchange"][venue]=n
            total["observed"]+=n
            total["no_sample"]=len(CANDIDATES)*len(TIERS)*len(MODES)-total["observed"]
    return {"status": "SURVEY_OBSERVATIONS_ONLY", "account_linkage":"UNPROVEN", "cases": cases, "coverage": coverage,
            "native_rate_cells_by_day":counts,
            "case_count": len(cases), "not_a_complete_listing": True,
            "rate_effective_time": "UNPROVEN", "settlement_verified": False,
            "production_admission": "NONE"}


def historical_rates(root):
    """Legacy exact selectors, not product, repeat or empty-filter responses."""
    cases=[]
    for run in sorted(root.glob("run-*")):
        try:
            raw,events,summary=m3.read_capture(run)
        except (ValueError,KeyError,TypeError,OSError,AttributeError):
            continue
        for e in events:
            if e.get("kind")!="commission_rate_filter" or e.get("request_id")!=16:
                continue
            selector=e.get("data") or {}
            exchange,symbol=selector.get("ExchangeID"),selector.get("InstrumentID")
            if exchange not in CANDIDATES or not re.fullmatch(r"[A-Za-z0-9]{1,30}",symbol or ""):
                continue
            for kind in ["rates"]+(["orders"] if any(x.get("kind")=="order_commission_rate_filter"
                                               for x in events) else []):
                row=dict(exchange=exchange,symbol=symbol,kind=kind,run=run.name,
                         events_sha256=hashlib.sha256(raw).hexdigest(),status="UNPROVEN")
                try:
                    row.update(interpret(events,summary,exchange,symbol,kind))
                except (ValueError,KeyError,TypeError,InvalidOperation,AttributeError):
                    pass
                cases.append(row)
    report=aggregate(cases)
    report["account_linkage"]="UNPROVEN"
    report["scope"]="LEGACY_READ_ONLY_EXACT_REQUEST_16"
    return report


def review_reports(directories):
    """Revalidate completed local captures and merge reports without connecting."""
    cases = []
    seen = set()
    root = (ROOT/"test_data/local/evidence/captures/simnow").resolve()
    for directory in directories:
        data = json.loads((directory/"survey.json").read_text())
        for item in data["cases"]:
            exchange, symbol, kind = (item[k] for k in ("exchange","symbol","kind"))
            base = item.get("base")
            require(exchange in CANDIDATES and ((kind in ("directory","depth") and symbol=="" and base==1000)
                    or (kind in ("rates","orders","margins") and re.fullmatch(r"[A-Za-z0-9]{1,30}",symbol))),
                    "INVALID_REVIEW_CANDIDATE")
            capture = item.get("capture")
            if not capture:
                # No raw capture to revalidate; retain the negative observation.
                cases.append({"exchange":exchange,"symbol":symbol,"kind":kind,
                              "status":"NO_COMPLETE_CAPTURE"})
                continue
            run = (ROOT/capture).resolve()
            require(run.parent == root and run.name.startswith("run-"), "INVALID_CAPTURE_PATH")
            key = (str(run), exchange, symbol, kind, base, item.get("events_sha256"),item.get("exit_code"))
            if key in seen:
                continue
            seen.add(key)
            row = {"exchange":exchange,"symbol":symbol,"kind":kind,"base":base,"exit_code":item.get("exit_code"),
                   "capture":str(run.relative_to(ROOT))}
            try:
                observed = read_case(run,exchange,symbol,kind,base)
                if item.get("exit_code")==0:
                    require(item.get("events_sha256"), "MISSING_HASH")
                    require(observed["events_sha256"] == item["events_sha256"],
                            "CAPTURE_HASH_CHANGED")
                row.update(observed)
                if item.get("exit_code") != 0:
                    row["status"] = "CAPTURE_PROCESS_FAILED"
            except (ValueError,KeyError,TypeError,OSError,InvalidOperation,AttributeError):
                row["status"] = "UNPROVEN"
            cases.append(row)
    return aggregate(cases)


def save(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2)+"\n")
    tmp.replace(path)


def directory_candidates(case, only, volumes=None):
    volumes=volumes or {}
    products = {}
    day = case["trading_day"]
    for row in case["futures"]:
        symbol = row["InstrumentID"]
        if only and symbol not in only:
            continue
        if (row["IsTrading"]==1 and (row["OpenDate"] or "99999999")<=day<(row["ExpireDate"] or "")
                and (row["MinLimitOrderVolume"] or 0)>0
                and (row["MaxLimitOrderVolume"] or 0)>=row["MinLimitOrderVolume"]):
            products.setdefault(row["ProductID"],[]).append((-volumes.get(symbol,-1),row["ExpireDate"],symbol))
    # Take two months per product. Explicit --only
    # permits deeper coverage, including other listed months.
    return [symbol for group in sorted(products.values(),key=min)
            for _,_,symbol in sorted(group)[:None if only else 2]]


def survey(profile, exchanges, kind, only, directories):
    config = tomllib.loads(profile.read_text())
    c = config["connection"]
    require((c["trader_front"], c["md_front"]) ==
            ("tcp://182.254.243.31:30001", "tcp://182.254.243.31:30011"), "FIRST_SIMNOW_ONLY")
    sdk = ROOT/"config/test-environments/simnow.example.toml"
    probe = ROOT/"target/simnow-probe/debug/nautilus-ctp-simnow-probe"
    require(probe.is_file() and os.access(probe, os.X_OK)
            and tomllib.loads(sdk.read_text())["execution"]["orders_enabled"] is False, "MISSING_READ_ONLY_PROBE")
    require(kind!="margins" or (directories and only),"MARGIN_REQUIRES_EXPLICIT_LISTED_TARGETS")
    batches = []
    unavailable=[]
    if directories:
        require(kind not in ("directory","depth"),"INVALID_DIRECTORY_OPTIONS")
        listings = review_reports(directories)["cases"]
    for exchange in exchanges:
        if kind in ("directory","depth"):
            require(not only and not directories,"INVALID_DIRECTORY_OPTIONS")
            batches.append((exchange, [], [kind]))
            continue
        if directories:
            matches = [r for r in listings if r["exchange"]==exchange and r["status"]=="DIRECTORY_OBSERVED"]
            if len(matches)!=1:
                unavailable.append(exchange)
                continue
            volumes=day_volumes(listings,exchange,matches[0]["trading_day"])
            symbols = directory_candidates(matches[0], only, volumes)
            if not symbols and not only:
                unavailable.append(exchange)
            groups = [(symbols, ["rates","orders"] if kind=="both" else [kind])]
        else:
            groups = [(pool[exchange],[phase]) for phase,pool in (("rates",CANDIDATES),("orders",ORDER_CANDIDATES))
                      if kind in ("both",phase)]
        for symbols, phases in groups:
            selected = [s for s in symbols if not only or s in only]
            for i in range(0,len(selected),8):
                batches.append((exchange,selected[i:i+8],phases))
    require(batches and (not only or set(only)<={s for _,symbols,_ in batches for s in symbols}),"UNKNOWN_CANDIDATE")
    planned = sum(max(len(symbols),1)*len(phases) for _,symbols,phases in batches)
    parent = ROOT/"test_data/local/evidence/validation"
    parent.mkdir(parents=True, exist_ok=True)
    with (parent/"m3-fee-survey.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        out = Path(tempfile.mkdtemp(prefix="m3-fee-survey.", dir=parent))
        print("Results:", out.relative_to(ROOT), flush=True)
        cases = []
        no_login = 0
        for index,(exchange,symbols,phases) in enumerate(batches):
            env = {k:v for k,v in os.environ.items() if not k.startswith("CTP_")}
            env.update(CTP_CAPTURE_QUERY_ONLY="1", CTP_CAPTURE_NATIVE_DIAGNOSTICS="1",
                       CTP_CAPTURE_FEE_SURVEY=json.dumps(dict(exchange=exchange,symbols=symbols,
                           rates="rates" in phases,orders="orders" in phases,depth="depth" in phases,margins="margins" in phases)))
            log = out/f"{exchange}-{index}.log"
            with log.open("wb") as stream:
                try:
                    proc = subprocess.run([str(probe), str(sdk), str(profile), "--read-only"],
                                          cwd=ROOT, env=env, stdout=stream, stderr=subprocess.STDOUT,
                                          timeout=210, check=False)
                    code = proc.returncode
                except subprocess.TimeoutExpired:
                    code = 124
            matches = sorted(set(re.findall(r"^(?:Survey|Evidence) directory: (.+)$", log.read_text(errors="replace"), re.M)))
            run = (ROOT/matches[-1]).resolve() if len(matches) == 1 else None
            capture_root = (ROOT/"test_data/local/evidence/captures/simnow").resolve()
            valid_run = run is not None and run.parent == capture_root and run.name.startswith("run-")
            logged_in = False
            raw = None
            if valid_run and (run/"summary.json").is_file():
                try:
                    raw,events,summary = m3.read_capture(run)
                    logged_in = any(e.get("kind")=="login" and e.get("domain")=="Trader"
                        and isinstance(e.get("data"),dict) and e.get("error_id") in (None,0) for e in events)
                except (ValueError,KeyError,TypeError,OSError):
                    pass
            for i,symbol in enumerate(symbols or [""]):
                for phase in phases:
                    row = dict(exchange=exchange,symbol=symbol,kind=phase,base=1000+i*3,
                               exit_code=code,status="NO_COMPLETE_CAPTURE")
                    if valid_run:
                        row["capture"]=str(run.relative_to(ROOT))
                    if raw is not None:
                        row["events_sha256"]=hashlib.sha256(raw).hexdigest()
                        try:
                            row.update(interpret(events,summary,exchange,symbol,phase,row["base"]))
                        except (ValueError,KeyError,TypeError,InvalidOperation) as error:
                            label=str(error)
                            row.update(status="UNPROVEN",reason=label if re.fullmatch(r"[A-Z_]+",label)
                                       else "EVIDENCE_READ_OR_SCHEMA_ERROR")
                        if code:
                            row["status"]="CAPTURE_PROCESS_FAILED"
                    cases.append(row)
                    print(exchange,symbol,phase,row["status"],flush=True)
            save(out/"survey.json", aggregate(cases))
            no_login = 0 if logged_in else no_login + 1
            if no_login >= 2:
                print("STOP: two consecutive sessions without proven Trader login; preserve partial survey.", flush=True)
                break
        report = aggregate(cases)
        report["planned_cases"] = planned
        report["not_scheduled_after_stop"] = planned-len(cases)
        report["batch_count"] = index+1
        report["unavailable_directories"]=unavailable
        save(out/"survey.json", report)
        print("Share survey.json only:", out.relative_to(ROOT)/"survey.json", flush=True)
        return 0 if not unavailable and all(c["status"] in ("ABSOLUTE_MARGIN_OBSERVED","RELATIVE_MARGIN_OBSERVED",
                        "EMPTY_MARGIN_RESPONSE","RATE_OBSERVED","ORDER_RATE_OBSERVED",
                        "PRODUCT_ORDER_RATE_OBSERVED","DIRECTORY_OBSERVED","DEPTH_OBSERVED","EMPTY_RATE_RESPONSE","EMPTY_ORDER_RATE_RESPONSE") for c in cases) and len(cases)==planned else 2


def self_test():
    assert [classify(a,b) for a,b in (("0.1","0"),("0","1"),("0.1","1"),("0","0"))] == list(MODES)
    for bad in ("NaN","Infinity","-1","1.7976931348623157e308"):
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
        product = dict(order, InstrumentID="test",InvestorRange="1",
                       identity_evidence={"broker":"MATCH","subject_vs_login_user":"DIFFERENT"})
        broad = extended[:-1]+[response("order_commission_rate",26,product)]
        observed = interpret(broad,dict(summary,event_count=len(broad)),exchange,symbol,"orders")
        assert observed["status"]=="PRODUCT_ORDER_RATE_OBSERVED" and observed["application"]=="UNPROVEN"
        def query(name,rid,selector,payload):
            return [dict(kind=name+"_filter",request_id=rid,data=selector),
                    dict(kind=name+"_submission",request_id=rid,data={"return_code":0}),
                    response(name,rid,payload)]
        target=dict(InstrumentID=symbol,ExchangeID=exchange)
        future=dict(d,IsTrading=1,OpenDate="20260101",ExpireDate="20270115")
        directory=events[:1]+query("instrument",1000,dict(target,InstrumentID=""),future)
        result=interpret(directory,dict(summary,event_count=len(directory)),exchange,"","directory",1000)
        assert directory_candidates(result,None)==[symbol]
        depth=events[:1]+query("survey_depth",1000,dict(ExchangeID=exchange,ProductClass="1"),
                                dict(target,Volume=42,TradingDay=day,LowerLimitPrice="80",UpperLimitPrice="100"))
        book=interpret(depth,dict(summary,event_count=len(depth)),exchange,"","depth",1000)
        assert book["volume"]=={symbol:42}
        result["futures"].append(dict(future,InstrumentID="later",ExpireDate="20270319"))
        assert directory_candidates(result,None,{"later":100,symbol:42})==["later",symbol]
        batch=events[:1]+query("instrument",1003,target,future)
        batch.insert(-1,dict(response("instrument",1003,dict(d,InstrumentID=symbol+"C1",ProductClass="2")),is_last=False))
        batch+=query("commission_rate",1004,target,rate)+query("order_commission_rate",1005,{"InstrumentID":symbol},order)
        def decode(group,kind="rates"):
            return interpret(group,dict(summary,event_count=len(group)),exchange,symbol,kind,1003)
        margin=dict(identity,**target,HedgeFlag="1",IsRelative=0,LongMarginRatioByMoney="0.1",
                    LongMarginRatioByVolume="0",ShortMarginRatioByMoney="0.2",ShortMarginRatioByVolume="1")
        for relative,status in ((0,"ABSOLUTE_MARGIN_OBSERVED"),(1,"RELATIVE_MARGIN_OBSERVED")):
            group=events[:1]+query("instrument",1003,target,future)
            group+=query("margin_rate",1004,dict(target,HedgeFlag="1"),dict(margin,IsRelative=relative))
            decoded=dict(decode(group,"margins"),kind="margins",symbol=symbol)
            assert decoded["status"]==status
            scenario=margin_scenarios([book,decoded])
            if relative:
                assert not scenario
            else:
                assert scenario[symbol]["per_lot_cny"]=={"Long":"100.0","Short":"201.0"}
                assert not margin_scenarios([book,decoded,decoded])
        hit=dict(decode(batch),exchange=exchange,symbol=symbol)
        assert decode(batch,"orders")["any_positive"]
        counts=aggregate([hit,hit,dict(hit,trading_day="20261216")])["native_rate_cells_by_day"]
        assert len(counts)==2 and all(c["observed"]==3 and c["no_sample"]==69 for c in counts.values())
        assert aggregate([hit])["coverage"][exchange][day]["tiers"]["Open"]["MIXED"]["screen_candidates"]==([] if symbol=="m2701" else [symbol])
        duplicate=batch.copy()
        duplicate[3]=dict(duplicate[3],data=future)
        for bad_group in (duplicate,batch[:5]+batch[6:],batch[:7]+[dict(batch[7],is_last=False)]+batch[8:]):
            try:
                decode(bad_group)
            except ValueError:
                pass
            else:
                raise AssertionError("Invalid batch accepted")
    assert all(not v for v in aggregate([])["coverage"].values())
    # Exercise the runner and hash-based review in an isolated synthetic tree.
    from contextlib import redirect_stdout
    from io import StringIO
    from unittest.mock import patch
    with tempfile.TemporaryDirectory() as temp, redirect_stdout(StringIO()), patch.dict(globals(), ROOT=Path(temp)):
        sdk=ROOT/"config/test-environments/simnow.example.toml"
        sdk.parent.mkdir(parents=True)
        sdk.write_text("[execution]\norders_enabled=false\n")
        profile=ROOT/"first.toml"
        profile.write_text('[connection]\ntrader_front="tcp://182.254.243.31:30001"\nmd_front="tcp://182.254.243.31:30011"\n')
        probe=ROOT/"target/simnow-probe/debug/nautilus-ctp-simnow-probe"
        probe.parent.mkdir(parents=True)
        probe.touch(mode=0o700)
        run=ROOT/"test_data/local/evidence/captures/simnow/run-fake"
        run.mkdir(parents=True)
        def capture(argv,*,env,stdout,**kwargs):
            assert argv[-1]=="--read-only" and env["CTP_CAPTURE_QUERY_ONLY"]=="1"
            plan=json.loads(env["CTP_CAPTURE_FEE_SURVEY"])
            assert plan["symbols"]==[symbol] and plan["rates"] and plan["orders"]
            group=events[:1]+query("instrument",1000,target,future)
            group+=query("commission_rate",1001,target,rate)+query("order_commission_rate",1002,{"InstrumentID":symbol},order)
            (run/"events.jsonl").write_text("".join(json.dumps(e)+"\n" for e in group))
            (run/"summary.json").write_text(json.dumps(dict(summary,event_count=len(group),
                trader_library_sha256="a"*64,md_library_sha256="b"*64,
                md_api_version="v6.7.13",trader_api_version="v6.7.13")))
            stdout.write(f"Survey directory: {run}\nEvidence directory: {run}\n".encode())
            return subprocess.CompletedProcess(argv,0)
        validation=ROOT/"test_data/local/evidence/validation"
        with patch.object(subprocess,"run",side_effect=capture) as mock:
            listing=validation/"listing"
            listing.mkdir(parents=True)
            with patch.dict(globals(),review_reports=lambda _:{"cases":[dict(result,exchange=exchange)]}):
                assert survey(profile,[exchange],"both",[symbol],[listing])==0
            assert mock.call_count==1
        reports=[p.parent for p in validation.glob("m3-fee-survey.*/survey.json")]
        assert [r["status"] for r in review_reports(reports)["cases"]]==["RATE_OBSERVED","ORDER_RATE_OBSERVED"]
        with (run/"events.jsonl").open("a") as stream:
            stream.write(" ")
        assert {r["status"] for r in review_reports(reports)["cases"]}=={"UNPROVEN"}
        with patch.object(subprocess,"run",side_effect=subprocess.TimeoutExpired("probe",210)) as mock:
            assert survey(profile,list(CANDIDATES),"directory",None,None)==2 and mock.call_count==2
    print(json.dumps({"self_test":"PASS","exchanges":6,"production_admission":"NONE"}))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    group=parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--self-test",action="store_true")
    group.add_argument("--historical",action="store_true")
    group.add_argument("--run",type=Path,metavar="SIMULATION_LOCAL_TOML")
    group.add_argument("--review",type=Path,nargs="+",metavar="SURVEY_DIRECTORY")
    parser.add_argument("--exchange",choices=tuple(CANDIDATES),action="append")
    parser.add_argument("--kind",choices=("rates","orders","both","directory","depth","margins"),default="both")
    parser.add_argument("--from-directory",type=Path,nargs="+")
    parser.add_argument("--only",nargs="+")
    args=parser.parse_args()
    os.umask(0o077)
    if args.self_test:
        self_test()
        return 0
    try:
        if args.historical:
            report=historical_rates(ROOT/"test_data/local/evidence/captures/simnow")
            print(json.dumps(report,indent=2))
            return 0 if report["case_count"] else 2
        if args.review:
            print(json.dumps(review_reports(args.review),indent=2))
            return 0
        return survey(args.run.resolve(),list(dict.fromkeys(args.exchange or CANDIDATES)),args.kind,args.only,args.from_directory)
    except (ValueError,KeyError,TypeError,OSError,InvalidOperation,AttributeError) as error:
        label=str(error)
        print("STOP:",label if re.fullmatch(r"[A-Z_]+",label) else "PROFILE_OR_LOCAL_IO_ERROR")
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
