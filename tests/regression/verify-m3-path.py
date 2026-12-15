#!/usr/bin/env python3
"""M3 path diagnostics, never an admission or an order ledger."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
from decimal import Decimal

spec=importlib.util.spec_from_file_location("m3",Path(__file__).with_name("verify-m3-simnow-trial.py"))
m3=importlib.util.module_from_spec(spec)
spec.loader.exec_module(m3)
require=m3.require
dec=m3.dec

PATH_TARGETS = {symbol: m3.TARGETS[symbol] for symbol in ("m2701","MA701","IF2701","ps2701")}
PATH_TARGETS.update({"m2705":("DCE","1"), "MA705":("CZCE","1"),
                     "IF2703":("CFFEX","1"), "ps2705":("GFEX","1")})

SAMPLE_TARGETS = {s:x for s,(x,_) in PATH_TARGETS.items() if s!="m2701"}
SAMPLE_TARGETS.update(rb2701="SHFE",rb2705="SHFE",sc2701="INE",sc2702="INE")

PHASES={
    "seed":(["before","seed1","seed2"],[0,1,2],["0","0"]),
    "resume":(["before","open1","close1","close2","open2"],[2,3,2,1,2],["0","1","1","0"]),
    "finish":(["before","close3","close4"],[2,1,0],["1","1"]),
}

def observe(cuts,marker):
    phase=marker["phase"]
    labels,totals,offsets=PHASES[phase]
    require([c["label"] for c in cuts]==labels,"PATH_SEQUENCE")
    buckets=[(c["today"],c["yesterday"]) for c in cuts]
    require(all(type(v) is int and v>=0 for b in buckets for v in b)
            and [sum(b) for b in buckets]==totals,"PATH_BUCKETS")
    require(cuts[0]["fill"]==[] and (phase!="seed" or buckets[0]==(0,0))
            and (phase!="resume" or buckets[0]==(0,2)),"PATH_INITIAL")
    # At finish both conditional models are predictions from the complete
    # specified previous sequence, not from the physical remaining position.
    opened,closed,recursive=(2,2,1) if phase=="finish" else (0,0,0)
    result=[]
    for i,offset in enumerate(offsets,1):
        prev,cur=cuts[i-1],cuts[i]
        require(len(cur["fill"])==1,"PATH_FILL")
        f=cur["fill"][0]
        require(f["quantity"]==1 and dec(f["price"])>0
                and (f["offset"]=="0" if offset=="0" else f["offset"] in ("1","3","4")),"PATH_OFFSET")
        a,b=buckets[i-1],buckets[i]
        require(b==(a[0]+1,a[1]) if offset=="0" else b[0]<=a[0] and b[1]<=a[1],"PATH_PHYSICAL")
        account=dec(cur["account_commission"])-dec(prev["account_commission"])
        item={"leg":cur["label"],"fill":f,"physical_before":a,"physical_after":b,
              "account_commission_delta":str(account),"cumulative_quota_before":max(0,opened-closed),
              "recursive_quota_before":recursive}
        old,new=prev["positions"],cur["positions"]
        if len(old)==len(new)==1:
            try:
                delta=dec(new[0]["commission"])-dec(old[0]["commission"])
                item["position_commission_delta"]=str(delta)
                item["account_minus_position_delta"]=str(account-delta)
            except (ValueError,TypeError,KeyError,ArithmeticError):
                pass
        candidates={}
        for tier in (["Open"] if offset=="0" else ["Close","CloseToday"]):
            raw=dec(f["price"])*dec(marker["multiplier"])*dec(marker["rates"][tier+"RatioByMoney"])+dec(marker["rates"][tier+"RatioByVolume"])
            candidates[tier]={"raw":str(raw),"account_residual":str(account-raw)}
            if "position_commission_delta" in item:
                candidates[tier]["position_residual"]=str(Decimal(item["position_commission_delta"])-raw)
        item["candidates"]=candidates
        if offset=="0": opened+=1; recursive+=1
        else: closed+=1; recursive=max(0,recursive-1)
        result.append(item)
    return result

def summarize(run,source=None):
    raw,events,s=m3.read_capture(run)
    phase=s["mode"].removeprefix("--m3-path-")
    require(phase in PHASES and s["mode"]=="--m3-path-"+phase,"PATH_MODE")
    result={"capture_status":s["status"],"events_sha256":hashlib.sha256(raw).hexdigest(),
            "status":"INCOMPLETE_OBSERVATION","phase":phase,"production_admission":"NONE",
            **m3.confirm_evidence(events,s),**m3.cut_diagnostics(events)}
    result["insert_attempts"]=sum(e["kind"]=="test_insert" for e in events)
    result["cancel_attempts"]=sum(e["kind"]=="test_cancel" for e in events)
    result["error_ids"]=sorted({e["error_id"] for e in events if type(e.get("error_id")) is int and e["error_id"]!=0})
    cuts=[e["data"] for e in events if e["kind"]=="m3_mixed_cut"]
    result["cuts"]=cuts
    if s["status"]!="PASS": return result
    markers=[e["data"] for e in events if e["kind"]=="m3_path_result"]
    require(len(markers)==1 and not result["error_ids"] and not result["cancel_attempts"]
            and s["orders_submitted"]==result["insert_attempts"]==len(PHASES[phase][2])
            and result["settlement_confirmed"],"PATH_INCOMPLETE")
    marker=markers[0]
    require(marker["phase"]==phase and PATH_TARGETS.get(marker["instrument"])==(marker["exchange"],"1")
            and marker["remaining"]==PHASES[phase][1][-1] and marker["non_target_preserved"] is True
            and marker["settlement_verified"] is False,"PATH_MARKER")
    if phase=="seed":
        require(source is None and marker["source_sha256"] is None,"UNEXPECTED_SOURCE")
    else:
        require(source is not None,"MISSING_SOURCE")
        prev_raw,prev_events,prev_summary=m3.read_capture(source)
        prior=[e["data"] for e in prev_events if e["kind"]=="m3_path_result"]
        require(prev_summary["status"]=="PASS" and len(prior)==1
                and hashlib.sha256(prev_raw).hexdigest()==marker["source_sha256"]
                and prior[0]["instrument"]==marker["instrument"] and prior[0]["exchange"]==marker["exchange"]
                and prior[0]["phase"]==("seed" if phase=="resume" else "resume")
                and (prior[0]["trading_day"]<marker["trading_day"] if phase=="resume" else prior[0]["trading_day"]==marker["trading_day"]),
                "PATH_SOURCE")
        if phase=="finish":
            pc=[e["data"] for e in prev_events if e["kind"]=="m3_mixed_cut"]
            require((pc[-1]["today"],pc[-1]["yesterday"])==(cuts[0]["today"],cuts[0]["yesterday"])
                    and pc[-1]["account_commission"]==cuts[0]["account_commission"]
                    and prior[0]["rates"]==marker["rates"],"PATH_RECONNECT")
    result.update(marker)
    result.update({"status":"PATH_OBSERVATION_ONLY","legs":observe(cuts,marker),
                   "remote_snapshot_atomicity":"UNPROVEN","private_stream_coverage":"UNPROVEN"})
    return result

def screen_candidate(run, symbol, sample=False):
    """Pre-screen one independent candidate; no quote or admission claim."""
    raw, events, summary = m3.read_capture(run)
    require(summary["mode"] == "--read-only" and summary["status"] == "PASS"
            and summary["query_only"] is True and summary["orders_submitted"] == 0
            and summary["settlement_confirmed"] is False
            and not any(e.get("kind") in ("test_insert","test_cancel","settlement_confirmation",
                        "commission_settlement_confirmation_authorized","front_disconnected",
                        "order_update","trade_update")
                        or e.get("error_id") not in (None,0) for e in events), "SCREEN_READ_ONLY")
    days = [e["data"]["TradingDay"] for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"),dict)]
    require(len(days) == 1, "SCREEN_DAY")
    from datetime import datetime
    day = days[0]
    require(isinstance(day,str) and len(day) == 8 and day.isdigit(), "SCREEN_DAY")
    datetime.strptime(day,"%Y%m%d")
    exchange = SAMPLE_TARGETS[symbol] if sample else PATH_TARGETS[symbol][0]
    def rows(kind, rid):
        group = [e for e in events if e.get("kind") == kind and e.get("request_id") == rid]
        require(group and all(e.get("domain") == "Trader" and e.get("connection") == "primary"
                and e.get("error_id") in (None,0) for e in group)
                and group[-1].get("is_last") is True
                and sum(e.get("is_last") is True for e in group) == 1
                and all(isinstance(e.get("data"),dict) or
                        (e.get("data") is None and e.get("is_last") is True) for e in group),
                "SCREEN_QUERY_INCOMPLETE")
        return [e["data"] for e in group if isinstance(e.get("data"),dict)]
    def identity(row, subject="InvestorID"):
        return (row.get("account_alias") == "A" and row.get("identity_subject") == subject
                and row.get("identity_evidence") == {"broker":"MATCH","subject_vs_login_user":"MATCH"})
    def target(row):
        return row.get("InstrumentID") == symbol and row.get("ExchangeID") == exchange
    positions, orders, trades = rows("position",11), rows("order",12), rows("trade",13)
    accounts = [a for a in rows("account",10) if a.get("CurrencyID") == "CNY"]
    require(len(accounts) == 1 and identity(accounts[0],"AccountID")
            and accounts[0].get("TradingDay") == day, "SCREEN_ACCOUNT")
    require(all(identity(r) and r.get("TradingDay") == day for r in positions+orders+trades),
            "SCREEN_SCOPE")
    for row in positions:
        require(all(type(row.get(k)) is int and row[k] >= 0 for k in
                    ("Position","TodayPosition","LongFrozen","ShortFrozen","CombPosition","TasPosition"))
                and row["TodayPosition"] <= row["Position"] and row.get("InvestUnitID") == "",
                "SCREEN_POSITION_SCOPE")
    definitions = [r for r in rows("instrument",14) if target(r)]
    rates = rows("commission_rate",16)
    require(len(definitions) == 1 and len(rates) == 1, "SCREEN_DEFINITION_OR_RATE")
    d, rate = definitions[0], rates[0]
    selectors = [(i,e.get("data")) for i,e in enumerate(events)
                 if e.get("kind")=="commission_rate_filter" and e.get("request_id")==16]
    submissions = [(i,e.get("data")) for i,e in enumerate(events)
                   if e.get("kind")=="commission_rate_submission" and e.get("request_id")==16]
    require(len(selectors)==len(submissions)==1 and selectors[0][0]<submissions[0][0]
            and selectors[0][1]=={"InstrumentID":symbol,"ExchangeID":exchange}
            and submissions[0][1]=={"return_code":0}
            and all(i>submissions[0][0] for i,e in enumerate(events)
                    if e.get("kind")=="commission_rate" and e.get("request_id")==16),"SCREEN_RATE_SELECTOR")
    require(identity(rate) and rate.get("InstrumentID") == symbol
            and rate.get("ExchangeID") in ("",exchange) and rate.get("InvestorRange") == "3"
            and rate.get("BizType") in ("","1") and rate.get("InvestUnitID") == "", "SCREEN_RATE_SCOPE")
    fields = [tier+"RatioBy"+unit for tier in ("Open","Close","CloseToday") for unit in ("Money","Volume")]
    terms = {k:dec(rate[k]) for k in fields}
    require(all(0 <= v < Decimal("1.7976931348623157e308") for v in terms.values()), "SCREEN_RATE")
    different = (terms["CloseRatioByMoney"],terms["CloseRatioByVolume"]) != (
                 terms["CloseTodayRatioByMoney"],terms["CloseTodayRatioByVolume"])
    one_lot = (d.get("ProductClass") == "1" and d.get("MinLimitOrderVolume") == 1
               and type(d.get("MaxLimitOrderVolume")) is int and d["MaxLimitOrderVolume"] >= 1
               and type(d.get("VolumeMultiple")) is int and d["VolumeMultiple"] > 0
               and dec(d["PriceTick"]) > 0)
    active = sum(r.get("OrderStatus") not in ("0","2","4","5")
                 and r.get("OrderSubmitStatus") != "4" for r in orders)
    frozen = sum(r["LongFrozen"]+r["ShortFrozen"] for r in positions)
    special = sum(r["CombPosition"]+r["TasPosition"] for r in positions)
    target_qty = sum(r["Position"] for r in positions if target(r))
    target_orders, target_trades = sum(target(r) for r in orders),sum(target(r) for r in trades)
    available = dec(accounts[0]["Available"])
    margin = "NO_SAMPLE"
    if any(e.get("kind")=="margin_rate" for e in events):
        margins = rows("margin_rate",18)
        if margins:
            margin = "UNPROVEN"
        if len(margins)==1:
            r=margins[0]
            if (identity(r) and r.get("InstrumentID")==symbol and r.get("ExchangeID") in ("",exchange)
                    and r.get("InvestorRange")=="3" and r.get("HedgeFlag")=="1"
                    and r.get("InvestUnitID")=="" and r.get("IsRelative")==0):
                fields=[side+"MarginRatioBy"+unit for side in ("Long","Short") for unit in ("Money","Volume")]
                if all(0 <= dec(r[k]) < Decimal("1.7976931348623157e308") for k in fields):
                    margin = {k:r[k] for k in fields}
    eligible = (d.get("IsTrading")==1 and one_lot and different and available > 0 and active == frozen == special == 0
                and target_qty == target_orders == target_trades == 0)
    if sample:
        details=rows("position_detail",15)
        require(all(identity(r) and r.get("TradingDay")==day for r in details),"SCREEN_DETAILS")
    return {"status":"SAMPLE_BASELINE_ONLY" if sample else "SCREEN_ELIGIBLE" if eligible else "SCREEN_BLOCKED",
            "min_limit_volume":d.get("MinLimitOrderVolume"),"max_limit_volume":d.get("MaxLimitOrderVolume"),
            "is_trading":d.get("IsTrading"),
            "instrument":symbol,"exchange":exchange,"trading_day":day,
            "events_sha256":hashlib.sha256(raw).hexdigest(),
            "margin_observation":margin,"one_lot_metadata_supported":one_lot,"distinct_close_terms":different,
            "multiplier":d.get("VolumeMultiple"),"price_tick":str(dec(d["PriceTick"])),
            "rates":{k:str(v) for k,v in terms.items()},
            "target_quantity":target_qty,"target_order_rows":target_orders,"target_trade_rows":target_trades,
            "active_orders":active,"frozen_quantity":frozen,"special_quantity":special,
            "available_cny_positive":available>0,"quote_and_margin_sufficiency":"UNPROVEN",
            "remote_snapshot_atomicity":"UNPROVEN","production_admission":"NONE"}


def carry_observation(run, source, source_sha256, symbol, sample=False):
    """Read-only observation of the exact seed; never command admission."""
    if sample:
        report = sample_observation(source,symbol)
        require(report["status"]=="SAMPLE_OBSERVATION_ONLY" and report["events_sha256"]==source_sha256
                and report["sample"]["offset"]=="0" and report["sample"]["filled"]>0,
                "CARRY_SAMPLE_SOURCE")
        seed = report["sample"]
        logical = 207 if seed["cancel_requested"] else 202
        quantity, side, orders_expected = seed["filled"],seed["side"],1
    else:
        seed = summarize(source)
        require(seed["status"] == "PATH_OBSERVATION_ONLY" and seed["phase"] == "seed"
                and seed["instrument"] == symbol and seed["remaining"] == 2
                and seed["events_sha256"] == source_sha256, "CARRY_SOURCE")
        logical, quantity, side, orders_expected = 242,2,"long",2
    direction = "0" if side=="long" else "1"
    _, prior, seed_summary = m3.read_capture(source)
    raw, events, summary = m3.read_capture(run)
    require(summary["mode"] == "--read-only" and summary["status"] == "PASS"
            and summary["query_only"] is True and summary["orders_submitted"] == 0
            and summary["settlement_confirmed"] is False
            and all(summary[k] == seed_summary[k] for k in ("md_library_sha256", "trader_library_sha256"))
            and not any(e.get("kind") in ("test_insert", "test_cancel", "settlement_confirmation",
                        "commission_settlement_confirmation_authorized", "front_disconnected", "error")
                        or e.get("error_id") not in (None, 0) for e in events), "CARRY_READ_ONLY")
    require([e["data"]["private_mode"] for e in events if e["kind"] == "test_private_flow_configuration"]
            == ["QUICK"], "CARRY_PRIVATE_MODE")
    days = [e["data"]["TradingDay"] for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"), dict)]
    require(len(days) == 1 and len(days[0]) == 8 and days[0].isdigit(), "CARRY_LOGIN_DAY")
    day, old = days[0], seed["trading_day"]
    from datetime import datetime
    datetime.strptime(day, "%Y%m%d")
    datetime.strptime(old, "%Y%m%d")
    require(day >= old, "CARRY_DAY_REGRESSION")

    def rows(es, kind, req):
        group = [e for e in es if e.get("kind") == kind and e.get("request_id") == req]
        require(group and all(e.get("domain") == "Trader" and e.get("connection") == "primary"
                and e.get("error_id") in (None, 0) for e in group)
                and group[-1].get("is_last") is True
                and sum(e.get("is_last") is True for e in group) == 1
                and all(isinstance(e.get("data"), dict)
                        or (e.get("data") is None and e.get("is_last") is True) for e in group),
                "CARRY_QUERY_INCOMPLETE")
        return [e["data"] for e in group if isinstance(e["data"], dict)]

    exchange = seed["exchange"]
    def target(row):
        return row.get("InstrumentID") == symbol and row.get("ExchangeID") == exchange

    def scope(row, trading_day, subject="InvestorID"):
        return (row.get("account_alias") == "A" and row.get("TradingDay") == trading_day
                and row.get("identity_subject") == subject
                and row.get("identity_evidence") == {"broker": "MATCH", "subject_vs_login_user": "MATCH"})

    stable = [e["request_id"] for e in prior if e["kind"] == "m3_stable_cut"
              and e["data"]["logical_base"] == logical]
    require(len(stable) == 1, "CARRY_SOURCE_CUT")
    base = stable[0]
    ends = [e["data"] for e in prior if e["kind"] == "test_query_cut_end" and e["request_id"] == base]
    require(len(ends) == 1 and all(ends[0].get(k) is True for k in
            ("same_session", "epoch_unchanged", "queue_and_epoch_valid")), "CARRY_SOURCE_STABILITY")
    fills = [r for r in rows(prior, "trade", base + 3) if target(r)]
    require((sample or len(fills)==2) and sum(r["Volume"] for r in fills)==quantity
            and all(scope(r, old) and r["Direction"] == direction
            and r["OffsetFlag"] == "0" and r["HedgeFlag"] == "1" and type(r["Volume"]) is int and r["Volume"]>0
            and r.get("InvestUnitID") == "" and isinstance(r["TradeID"], str)
            and r["TradeID"].strip() for r in fills), "CARRY_SOURCE_TRADES")
    ids = {r["TradeID"] for r in fills}
    require(len(ids) == len(fills), "CARRY_SOURCE_TRADE_IDS")
    lots = {r["TradeID"]:r["Volume"] for r in fills}
    positions, details = rows(events, "position", 11), rows(events, "position_detail", 15)
    orders, trades, accounts = rows(events, "order", 12), rows(events, "trade", 13), rows(events, "account", 10)
    require(accounts and all(scope(r, day, "AccountID") for r in accounts)
            and all(scope(r, day) for r in positions + details + orders + trades), "CARRY_ACCOUNT_SCOPE")
    for row in positions:
        require(all(type(row.get(k)) is int and row[k] >= 0 for k in
                    ("Position", "TodayPosition", "LongFrozen", "ShortFrozen", "CombPosition", "TasPosition"))
                and row["TodayPosition"] <= row["Position"] and row.get("InvestUnitID") == "",
                "CARRY_POSITION_SCOPE")
    active = sum(r.get("OrderStatus") not in ("0", "2", "4", "5")
                 and r.get("OrderSubmitStatus") != "4" for r in orders)
    frozen = sum(r["LongFrozen"] + r["ShortFrozen"] for r in positions)
    special = sum(r["CombPosition"] + r["TasPosition"] for r in positions)
    target_positions = [r for r in positions if target(r) and r["Position"] != 0]
    require(all(r["PosiDirection"] == ("2" if side=="long" else "3") and r["HedgeFlag"] == "1" for r in target_positions),
            "CARRY_TARGET_SIDE")
    today = sum(r["TodayPosition"] for r in target_positions)
    yesterday = sum(r["Position"] - r["TodayPosition"] for r in target_positions)
    target_details = [r for r in details if target(r) and r["Volume"] != 0]
    matched = (len(target_details) == len(lots) and all(r["Volume"] == lots.get(r["TradeID"]) and r["OpenDate"] == old
               and r["Direction"] == direction and r["HedgeFlag"] == "1" and r["InvestUnitID"] == ""
               for r in target_details) and {r["TradeID"] for r in target_details} == ids)
    target_order_count = sum(target(r) for r in orders)
    target_trade_count = sum(target(r) for r in trades)
    quiet = not any(e["kind"] in ("order_update", "trade_update") for e in events)
    clean = matched and active == frozen == special == 0 and quiet
    ready = (day > old and (today, yesterday) == (0, quantity) and clean
             and target_order_count == target_trade_count == 0)
    same_day = (day == old and (today, yesterday) == (quantity, 0) and clean
                and target_order_count == orders_expected and target_trade_count == len(lots)
                and {r["TradeID"]:r["Volume"] for r in trades if target(r)} == lots
                and all(r["OffsetFlag"]=="0" and r["Direction"]==direction and r["HedgeFlag"]=="1"
                        and r["InvestUnitID"]=="" for r in trades if target(r)))
    return {"status": "CARRY_OBSERVED" if ready else "WAITING_FOR_NEW_TRADER_DAY" if same_day
            else "CARRY_BLOCKED", "seed_day": old, "trading_day": day, "instrument": symbol,
            "exchange": exchange, "today": today, "yesterday": yesterday,
            "seed_detail_identity_matches": matched, "active_orders": active, "frozen_quantity": frozen,
            "special_quantity": special, "target_order_rows": target_order_count,
            "target_trade_rows": target_trade_count, "no_private_activity_observed": quiet,
            "source_sha256": source_sha256, "events_sha256": hashlib.sha256(raw).hexdigest(),
            "cross_session_account_linkage": "UNPROVEN", "remote_snapshot_atomicity": "UNPROVEN",
            "settlement_verified": False, "production_admission": "NONE"}


def replay_observation(run,source,mode):
    raw,events,s=m3.read_capture(run)
    src_raw,src_events,src_summary=m3.read_capture(source)
    require(s["mode"]=="--read-only" and s["status"]=="PASS" and s["query_only"] is True
            and s["quota_evidence"] is True and s["orders_submitted"]==0 and s["settlement_confirmed"] is False
            and src_summary["mode"]=="--m3-path-resume" and src_summary["status"]=="PASS","REPLAY_MODE")
    require([e["data"]["private_mode"] for e in events if e["kind"]=="test_private_flow_configuration"]==[mode]
            and not any(e["kind"] in ("test_insert","test_cancel","front_disconnected") for e in events),"REPLAY_SCOPE")
    marks=[e["data"] for e in src_events if e["kind"]=="m3_path_result"]
    require(len(marks)==1 and marks[0]["phase"]=="resume","REPLAY_SOURCE")
    mark=marks[0]
    symbol,exchange,day=mark["instrument"],mark["exchange"],mark["trading_day"]
    require([e["data"]["TradingDay"] for e in events if e["kind"]=="login" and e.get("domain")=="Trader"
             and isinstance(e.get("data"),dict)]==[day],"REPLAY_DAY")
    stable=[e["request_id"] for e in src_events if e["kind"]=="m3_stable_cut" and e["data"]["logical_base"]==322]
    require(len(stable)==1,"REPLAY_SOURCE_CUT")
    def rows(es,kind,rid):
        g=[e for e in es if e["kind"]==kind and e.get("request_id")==rid]
        require(g and all(e.get("domain")=="Trader" and e.get("connection")=="primary"
                and e.get("error_id") in (None,0) for e in g)
                and g[-1]["is_last"] is True and sum(e["is_last"] is True for e in g)==1,"REPLAY_INCOMPLETE")
        return [e["data"] for e in g if isinstance(e.get("data"),dict)]
    def target(r): return r.get("InstrumentID")==symbol and r.get("ExchangeID")==exchange
    poskeys=("PosiDirection","HedgeFlag","PositionDate","InvestUnitID","TradingDay","Position","TodayPosition","YdPosition",
             "LongFrozen","ShortFrozen","OpenVolume","CloseVolume","Commission")
    orderkeys=("TradingDay","ExchangeID","InstrumentID","OrderSysID","OrderRef","FrontID","SessionID","Direction",
               "CombOffsetFlag","CombHedgeFlag","OrderStatus","OrderSubmitStatus","VolumeTotalOriginal","VolumeTraded","VolumeTotal")
    tradekeys=("TradingDay","ExchangeID","InstrumentID","TradeID","OrderSysID","OrderRef","Direction","OffsetFlag",
               "HedgeFlag","Volume","Price","TradeDate","TradeTime")
    def proj(rs,keys):
        return sorted(tuple(str(r[k]) for k in keys) for r in rs if target(r))
    base=stable[0]
    positions=proj(rows(src_events,"position",base),poskeys)
    orders=proj(rows(src_events,"order",base+2),orderkeys)
    trades=proj(rows(src_events,"trade",base+3),tradekeys)
    require(len(trades)==4 and len(set(trades))==4,"REPLAY_SOURCE_TRADES")
    comparisons=[]
    for round,b in enumerate((11,111)):
        start=[e["data"]["execution_ingress"] for e in events if e["kind"]=="quota_query_round_begin" and e["data"]["round"]==round]
        end=[e["data"]["execution_ingress"] for e in events if e["kind"]=="quota_query_round_end" and e["data"]["round"]==round]
        require(len(start)==len(end)==1,"REPLAY_ROUND")
        comparisons.append({"round":round,"locally_quiet":start==end,
             "position_matches":proj(rows(events,"position",b),poskeys)==positions,
             "orders_match":proj(rows(events,"order",b+1),orderkeys)==orders,
             "trades_match":proj(rows(events,"trade",b+2),tradekeys)==trades})
    private=proj([e["data"] for e in events if e["kind"]=="trade_update" and isinstance(e.get("data"),dict)],tradekeys)
    matched=len(set(private)&set(trades))
    consistent=all(all(r[k] for k in ("locally_quiet","position_matches","orders_match","trades_match")) for r in comparisons)
    return {"status":"REPLAY_OBSERVATION_ONLY","mode":mode,"instrument":symbol,"trading_day":day,
            "events_sha256":hashlib.sha256(raw).hexdigest(),"source_sha256":hashlib.sha256(src_raw).hexdigest(),
            "rounds":comparisons,"query_checkpoint_consistent":consistent,"source_trades":len(trades),
            "private_trade_callbacks":len(private),"private_unique_trades":len(set(private)),
            "private_matches":matched,"private_unmatched_unique":len(set(private)-set(trades)),
            "private_stream_coverage":"UNPROVEN","production_admission":"NONE"}


def sample_observation(run,symbol):
    raw,events,s=m3.read_capture(run)
    require(s["mode"]=="--m3-sample" and s["settlement_confirmed"] is False
            and not any(e["kind"] in ("settlement_confirmation","commission_settlement_confirmation_authorized")
                        for e in events),"SAMPLE_MODE")
    result=dict(events_sha256=hashlib.sha256(raw).hexdigest(),capture_status=s["status"],
                status="INCOMPLETE_OBSERVATION",production_admission="NONE",settlement_verified=False,
                insert_attempts=sum(e["kind"]=="test_insert" for e in events),
                cancel_attempts=sum(e["kind"]=="test_cancel" for e in events))
    if s["status"]!="PASS":
        return result
    def records(kind):
        return [e["data"] for e in events if e["kind"]==kind and e.get("data") is not None]
    marker,=records("m3_sample_result")
    before,after=records("m3_mixed_cut")
    first,last=records("commission_rate")
    intent,=records("m3_sample_intent")
    insert,=records("test_insert")
    require(marker["instrument"]==symbol and marker["exchange"]==SAMPLE_TARGETS[symbol]
            and s["orders_submitted"]==result["insert_attempts"]==1
            and result["cancel_attempts"]==int(marker["cancel_requested"])
            and marker["side"] in ("long","short") and intent["side"]==marker["side"]
            and marker["offset"] in (("0","3","4") if marker["exchange"] in ("SHFE","INE") else ("0","1"))
            and insert["Direction"]==("0" if (marker["side"]=="long")==(marker["offset"]=="0") else "1")
            and insert["ExchangeID"]==marker["exchange"] and insert["TradingDay"]==marker["trading_day"]
            and intent["before"]==[before["today"],before["yesterday"]]
            and intent["source_sha256"]==marker["source_sha256"]
            and marker["quantity"]==insert["VolumeTotalOriginal"] and marker["quantity"] in (1,2)
            and insert["CombOffsetFlag"]==marker["offset"] and insert["InstrumentID"]==symbol
            and marker["rate_unchanged"]==(first==last) and before["label"]=="before" and after["label"]=="after"
            and all(e.get("error_id") in (None,0) for e in events),"SAMPLE_SCOPE")
    return dict(result,**sample_deltas(marker,before,after,first))


def sample_deltas(marker,before,after,rate):
    fills=after["fill"]
    offset=marker["offset"]
    filled=marker["filled"]
    require(sum(f["quantity"] for f in fills)==filled and 0<=filled<=marker["quantity"]
            and all(f["quantity"]>0 and dec(f["price"])>0 and f["offset"]==offset for f in fills),
            "SAMPLE_FILL")
    changes=[after[k]-before[k] for k in ("today","yesterday")]
    require((changes==[filled,0] if offset=="0" else changes==[-filled,0] if offset=="3"
             else changes==[0,-filled] if offset=="4"
             else offset=="1" and sum(changes)==-filled and max(changes)<=0),"SAMPLE_PHYSICAL")
    delta=dec(after["account_commission"])-dec(before["account_commission"])
    result=dict(status="SAMPLE_OBSERVATION_ONLY",sample=marker,physical_change=changes,
                account_commission_delta=str(delta),fee_allocation="UNPROVEN",fill_count=len(fills),
                partial=0<filled<marker["quantity"],rate_effective_time="UNPROVEN")
    if not fills or not marker["rate_unchanged"]:
        return result
    candidates=[]
    # Enumerate allocations per execution without inferring a time order from TradeID.
    from itertools import product
    for today in product(*(range(f["quantity"]+1) if offset=="1" else [f["quantity"] if offset=="3" else 0]
                           for f in fills)):
        amount=Decimal(0)
        for f,n in zip(fills,today):
            for tier,q in (("Open" if offset=="0" else "Close",f["quantity"]-n),("CloseToday",n)):
                a,b=dec(rate[tier+"RatioByMoney"]),dec(rate[tier+"RatioByVolume"])
                require(min(a,b)>=0,"INVALID_RATE")
                amount+=q*(dec(f["price"])*marker["multiplier"]*a+b)
        candidates.append(dict(today_per_fill=today,raw=str(amount),account_residual=str(delta-amount)))
    return dict(result,fills=fills,candidates=candidates)


def carry_self_test():
    # Exercise the actual observer with bounded in-memory wire captures.
    # This is a parser/decision test, not an SDK or venue observation.
    from unittest.mock import patch
    old, day = "20261215", "20261216"
    digest = "a" * 64
    seed = dict(status="PATH_OBSERVATION_ONLY", phase="seed", instrument="m2701",
                exchange="DCE", remaining=2, trading_day=old, events_sha256=digest)
    sdk = dict(md_library_sha256="b"*64, trader_library_sha256="c"*64)
    identity = dict(account_alias="A", identity_subject="InvestorID",
                    identity_evidence={"broker":"MATCH", "subject_vs_login_user":"MATCH"})
    def scoped(d, **fields):
        return dict(identity, TradingDay=d, **fields)
    def query(kind, rid, records):
        return [dict(kind=kind, request_id=rid, domain="Trader", connection="primary",
                     error_id=0, is_last=i==len(records)-1, data=row)
                for i,row in enumerate(records or [None])] if records else [
                    dict(kind=kind, request_id=rid, domain="Trader", connection="primary",
                         error_id=0, is_last=True, data=None)]
    common = dict(InstrumentID="m2701", ExchangeID="DCE", HedgeFlag="1", InvestUnitID="")
    fills = [scoped(old, **common, Direction="0", OffsetFlag="0", Volume=1, TradeID=str(i)) for i in (1,2)]
    prior = [dict(kind="m3_stable_cut", request_id=242, data={"logical_base":242}),
             dict(kind="test_query_cut_end", request_id=242,
                  data=dict(same_session=True, epoch_unchanged=True, queue_and_epoch_valid=True)),
             *query("trade",245,fills)]
    position = scoped(day, **common, Position=2, TodayPosition=0, LongFrozen=0, ShortFrozen=0,
                      CombPosition=0, TasPosition=0, PosiDirection="2")
    details = [scoped(day, **common, Direction="0", Volume=1, TradeID=str(i), OpenDate=old) for i in (1,2)]
    account = dict(scoped(day), identity_subject="AccountID")
    summary = dict(sdk, mode="--read-only", status="PASS", query_only=True, orders_submitted=0,
                   settlement_confirmed=False)
    def check(ds, pos=position, orders=(), extra=(), expected="CARRY_OBSERVED", src_hash=digest):
        events = [dict(kind="login",domain="Trader",data={"TradingDay":day}),
                  dict(kind="test_private_flow_configuration",data={"private_mode":"QUICK"}),
                  *query("position",11,[pos]), *query("position_detail",15,ds),
                  *query("order",12,list(orders)), *query("trade",13,[]),
                  *query("account",10,[account]), *extra]
        with patch(__name__+".summarize", return_value=seed), patch.object(m3,"read_capture",
                side_effect=[(b"seed",prior,sdk),(b"observation",events,summary)]):
            if expected == "REJECT":
                try:
                    carry_observation("observation","seed",src_hash,"m2701")
                except ValueError:
                    return
                raise AssertionError("Invalid carry evidence accepted")
            r=carry_observation("observation","seed",src_hash,"m2701")
            assert r["status"] == expected, r["status"]
            assert "TradeID" not in json.dumps(r)
    check(details)
    # One short two-lot execution must stay one two-lot detail on rollover.
    common_short = dict(common,InstrumentID="sc2701",ExchangeID="INE")
    sell = scoped(old,**common_short,Direction="1",OffsetFlag="0",Volume=2,TradeID="S")
    rollover = [dict(prior[0],request_id=202,data={"logical_base":202}),dict(prior[1],request_id=202),
                *query("trade",205,[sell])]
    short = dict(position,**common_short,PosiDirection="3")
    detail = scoped(day,**common_short,OpenDate=old,TradeID="S",Volume=2,Direction="1")
    marker = dict(trading_day=old,exchange="INE",offset="0",filled=2,side="short",cancel_requested=False)
    for qty in (1,2):
        es = [dict(kind="login",domain="Trader",data={"TradingDay":day}),
              dict(kind="test_private_flow_configuration",data={"private_mode":"QUICK"}),
              *query("position",11,[short]), *query("position_detail",15,[dict(detail,Volume=qty)]),
              *query("order",12,[]), *query("trade",13,[]), *query("account",10,[account])]
        with patch(__name__+".sample_observation",return_value=dict(status="SAMPLE_OBSERVATION_ONLY",
                sample=marker,events_sha256=digest)), patch.object(m3,"read_capture",
                side_effect=[(b"source",rollover,sdk),(b"obs",es,summary)]):
            status=carry_observation("obs","source",digest,"sc2701",True)["status"]
            assert status==("CARRY_OBSERVED" if qty==2 else "CARRY_BLOCKED")
    check([details[0],dict(details[1],TradeID="unrelated")], expected="CARRY_BLOCKED")
    check([details[0],dict(details[1],InvestUnitID="X")], expected="CARRY_BLOCKED")
    check(details, pos=dict(position,TodayPosition=1), expected="CARRY_BLOCKED")
    check(details, pos=dict(position,LongFrozen=1), expected="CARRY_BLOCKED")
    check(details, extra=[dict(kind="trade_update")], expected="CARRY_BLOCKED")
    check(details, src_hash="d"*64, expected="REJECT")
    check(details, extra=[dict(kind="test_insert")], expected="REJECT")


def screen_self_test():
    from unittest.mock import patch
    day="20261215"
    ident={"account_alias":"A","identity_subject":"InvestorID",
           "identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"}}
    terms={"OpenRatioByMoney":"0","OpenRatioByVolume":"0.2",
           "CloseRatioByMoney":"0","CloseRatioByVolume":"0.2",
           "CloseTodayRatioByMoney":"0","CloseTodayRatioByVolume":"0.1"}
    rate=dict(ident,InstrumentID="m2705",ExchangeID="",InvestorRange="3",
              BizType="",InvestUnitID="",**terms)
    definition=dict(InstrumentID="m2705",ExchangeID="DCE",ProductClass="1",IsTrading=1,
                    MinLimitOrderVolume=1,MaxLimitOrderVolume=100,VolumeMultiple=10,PriceTick="1")
    account=dict(ident,identity_subject="AccountID",CurrencyID="CNY",TradingDay=day,Available="100000")
    def row(kind,rid,data):
        return dict(kind=kind,request_id=rid,domain="Trader",connection="primary",
                    is_last=True,error_id=0,data=data)
    events=[dict(kind="login",domain="Trader",data={"TradingDay":day}),
            row("account",10,account),row("position",11,None),row("order",12,None),
            row("trade",13,None),row("instrument",14,definition),
            row("commission_rate_filter",16,{"InstrumentID":"m2705","ExchangeID":"DCE"}),
            row("commission_rate_submission",16,{"return_code":0}),row("commission_rate",16,rate)]
    summary=dict(mode="--read-only",status="PASS",query_only=True,orders_submitted=0,
                 settlement_confirmed=False)
    def check(es,expected):
        with patch.object(m3,"read_capture",return_value=(b"test",es,summary)):
            result=screen_candidate(None,"m2705")
            assert result["status"] == expected
    check(events,"SCREEN_ELIGIBLE")
    check(events[:-1]+[row("commission_rate",16,dict(rate,CloseTodayRatioByVolume="0.2"))],
          "SCREEN_BLOCKED")
    check(events[:5]+[row("instrument",14,dict(definition,MinLimitOrderVolume=2))]+events[6:],
          "SCREEN_BLOCKED")
    bad=events[:-1]+[row("commission_rate",16,dict(rate,InstrumentID="m2701"))]
    with patch.object(m3,"read_capture",return_value=(b"test",bad,summary)):
        try:
            screen_candidate(None,"m2705")
        except ValueError:
            pass
        else:
            raise AssertionError("Cross-contract rate was accepted")


def self_test():
    data=[("before",0,2,"0"),("open1",1,2,"0.2"),("close1",1,1,"0.3"),
          ("close2",1,0,"0.5"),("open2",2,0,"0.7")]
    rates={"OpenRatioByMoney":"0","OpenRatioByVolume":"0.2","CloseRatioByMoney":"0",
           "CloseRatioByVolume":"0.2","CloseTodayRatioByMoney":"0","CloseTodayRatioByVolume":"0.1"}
    def cuts(data,offsets):
        return [{"label":l,"today":t,"yesterday":y,"account_commission":v,"positions":[],
                 "fill":[] if i==0 else [{"price":"100","quantity":1,"offset":offsets[i-1]}]}
                for i,(l,t,y,v) in enumerate(data)]
    r=observe(cuts(data,PHASES["resume"][2]),{"phase":"resume","rates":rates,"multiplier":10})
    assert r[1]["candidates"]["CloseToday"]["account_residual"]=="0.0"
    r=observe(cuts([("before",2,0,"0.7"),("close3",1,0,"0.8"),("close4",0,0,"1.0")],["1","1"]),
              {"phase":"finish","rates":rates,"multiplier":10})
    assert r[0]["cumulative_quota_before"]==0 and r[0]["recursive_quota_before"]==1
    assert r[1]["recursive_quota_before"]==0
    for offset,change in (("0",[1,0]),("1",[0,-1]),("3",[-1,0]),("4",[0,-1])):
        marker=dict(offset=offset,filled=1,quantity=2,multiplier=10,rate_unchanged=True)
        before=dict(today=1,yesterday=1,account_commission="1")
        after=dict(today=1+change[0],yesterday=1+change[1],account_commission="1.1",
                   fill=[dict(offset=offset,quantity=1,price="100")])
        report=sample_deltas(marker,before,after,rates)
        assert report["partial"] and len(report["candidates"])==(2 if offset=="1" else 1)
    # The physical debit is two yesterday lots, regardless of the price
    # chosen for a one-lot CloseToday fee hypothesis.
    first=dict(today=1,yesterday=2,account_commission="0")
    split=dict(today=1,yesterday=0,account_commission="1.31",fill=[
        dict(offset="1",quantity=1,price="100"),dict(offset="1",quantity=1,price="101")])
    marker=dict(offset="1",filled=2,quantity=2,multiplier=10,rate_unchanged=True)
    differential=dict(rates,CloseTodayRatioByMoney="0.001")
    result=sample_deltas(marker,first,split,differential)
    assert result["physical_change"]==[0,-2] and result["fill_count"]==2
    assert [c["today_per_fill"] for c in result["candidates"] if dec(c["account_residual"])==0]==[(0,1)]
    marker["rate_unchanged"]=False
    assert "candidates" not in sample_deltas(marker,first,split,differential)
    carry_self_test()
    screen_self_test()
    assert len(PATH_TARGETS) == 8
    assert all(sum(v == (exchange,"1") for v in PATH_TARGETS.values()) == 2
               for exchange in ("DCE","CZCE","CFFEX","GFEX"))
    return {"self_test":"PASS", "carry_observation_self_test":"PASS","screen_self_test":"PASS"}

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test",action="store_true")
    p.add_argument("run",type=Path,nargs="?")
    p.add_argument("--source",type=Path)
    p.add_argument("--replay",choices=("QUICK","RESTART"))
    p.add_argument("--sample",choices=tuple(SAMPLE_TARGETS))
    p.add_argument("--sample-carry",choices=tuple(SAMPLE_TARGETS))
    p.add_argument("--sample-observe",choices=tuple(SAMPLE_TARGETS))
    p.add_argument("--screen", choices=tuple(PATH_TARGETS))
    p.add_argument("--carry-observation", choices=tuple(PATH_TARGETS))
    p.add_argument("--source-sha256")
    a=p.parse_args()
    try:
        r = (self_test() if a.self_test else sample_observation(a.run,a.sample) if a.sample
             else carry_observation(a.run,a.source,a.source_sha256,a.sample_carry,True) if a.sample_carry
             else screen_candidate(a.run,a.sample_observe,True) if a.sample_observe else screen_candidate(a.run,a.screen) if a.screen
             else carry_observation(a.run,a.source,a.source_sha256,a.carry_observation)
             if a.carry_observation else replay_observation(a.run,a.source,a.replay) if a.replay else summarize(a.run,a.source))
    except (OSError,ValueError,TypeError,KeyError,IndexError,ArithmeticError) as error:
        r={"status":"BLOCKED_INVALID_OR_MISSING_CAPTURE","production_admission":"NONE"}
        if a.carry_observation or a.sample_carry or a.screen or a.sample_observe or a.sample:
            # Only fixed internal diagnostic labels, not raw exception messages.
            label = str(error)
            r["reason"] = label if label.startswith(("CARRY_","SCREEN_","SAMPLE_")) and label.isascii() and label.replace("_","").isalpha() and label.isupper() else "EVIDENCE_READ_OR_SCHEMA_ERROR"
    print(json.dumps(r,indent=2))
    raise SystemExit(0 if r.get("self_test")=="PASS" or r.get("status") in ("PATH_OBSERVATION_ONLY","REPLAY_OBSERVATION_ONLY","CARRY_OBSERVED","WAITING_FOR_NEW_TRADER_DAY","SCREEN_ELIGIBLE","SAMPLE_BASELINE_ONLY","SAMPLE_OBSERVATION_ONLY") else 2)
