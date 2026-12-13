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
    require(marker["phase"]==phase and m3.TARGETS.get(marker["instrument"])==(marker["exchange"],"1")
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
    return {"self_test":"PASS"}

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test",action="store_true")
    p.add_argument("run",type=Path,nargs="?")
    p.add_argument("--source",type=Path)
    p.add_argument("--replay",choices=("QUICK","RESTART"))
    a=p.parse_args()
    try: r=self_test() if a.self_test else replay_observation(a.run,a.source,a.replay) if a.replay else summarize(a.run,a.source)
    except (OSError,ValueError,TypeError,KeyError,IndexError,ArithmeticError):
        r={"status":"BLOCKED_INVALID_OR_MISSING_CAPTURE","production_admission":"NONE"}
    print(json.dumps(r,indent=2))
    raise SystemExit(0 if r.get("self_test")=="PASS" or r.get("status") in ("PATH_OBSERVATION_ONLY","REPLAY_OBSERVATION_ONLY") else 2)
