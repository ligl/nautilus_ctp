#!/usr/bin/env python3
"""Export only aggregate observations from the bounded SimNow M3 trial."""
import argparse
import hashlib
import json
from decimal import Decimal
from pathlib import Path

TARGETS = {"sc2701": ("INE", "3"), "m2701": ("DCE", "1"),
           "MA701": ("CZCE", "1"), "IF2701": ("CFFEX", "1"), "ps2701": ("GFEX", "1")}
EPS = Decimal("1e-9")  # wire-f64 diagnostic, not a settlement tolerance


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def dec(v):
    d = Decimal(v)
    require(d.is_finite(), "INVALID_NUMERIC_OBSERVATION")
    return d


def observation(data):
    require(data["baseline_restored"] is True and data["settlement_verified"] is False
            and TARGETS[data["instrument"]] == (data["exchange"], data["requested_close_offset"]),
            "INVALID_TRIAL_MARKER")
    terms = data["rates"]
    multiplier = dec(data["multiplier"])
    require(multiplier > 0, "INVALID_MULTIPLIER")
    open_fills, close_fills = data["open_fills"], data["close_fills"]
    require(len(open_fills) == len(close_fills) == 1
            and open_fills[0]["offset"] == "0"
            and close_fills[0]["offset"] in ("1", "3", "4")
            and all(f["quantity"] == 1 and dec(f["price"]) > 0 for f in open_fills + close_fills),
            "INVALID_FILL_MARKER")

    def calc(fills, tier):
        money, volume = dec(terms[tier + "RatioByMoney"]), dec(terms[tier + "RatioByVolume"])
        require(money >= 0 and volume >= 0, "INVALID_RATE")
        return sum((dec(f["price"]) * multiplier * money + volume) * f["quantity"] for f in fills)

    before, opened, finished = (dec(data[key]) for key in
        ("account_commission_before", "account_commission_open", "account_commission_close"))
    open_delta, close_delta = opened - before, finished - opened
    open_raw = calc(open_fills, "Open")
    old_raw, today_raw = calc(close_fills, "Close"), calc(close_fills, "CloseToday")
    # Show the raw candidates AND residuals. A known previous SHFE observation
    # fit +0.005/lot; that remains a diagnostic, never a production formula.
    candidates = {}
    for label, raw in (("ordinary", old_raw), ("today", today_raw)):
        candidates[label] = {"raw": str(raw), "delta_minus_raw": str(close_delta - raw),
                             "near_raw": abs(close_delta - raw) <= EPS,
                             "near_raw_plus_half_cent": abs(close_delta - raw - Decimal("0.005")) <= EPS}
    return {"instrument": data["instrument"], "exchange": data["exchange"],
            "trading_day": data["trading_day"], "multiplier": data["multiplier"],
            "requested_close_offset": data["requested_close_offset"], "open_fills": open_fills,
            "close_fills": close_fills, "rates": terms, "open_delta": str(open_delta),
            "open_raw": str(open_raw), "open_delta_minus_raw": str(open_delta - open_raw),
            "close_delta": str(close_delta), "close_candidates": candidates,
            "baseline_restored": True, "rate_effective_time": "UNPROVEN",
            "settlement_verified": False, "production_admission": "NONE"}


def confirm_evidence(events, summary):
    """Authorization and terminal callback are separate from settlement verification."""
    auth = [(i, e) for i, e in enumerate(events)
            if e.get("kind") == "commission_settlement_confirmation_authorized"]
    replies = [(i, e) for i, e in enumerate(events)
               if e.get("kind") == "settlement_confirmation"]
    inserts = [i for i, e in enumerate(events) if e.get("kind") == "test_insert"]
    confirmed = summary.get("settlement_confirmed")
    require(isinstance(confirmed, bool), "INVALID_CONFIRM_FLAG")
    if not auth:
        require(not replies and not confirmed, "UNAUTHORIZED_SETTLEMENT_CONFIRMATION")
        return {"settlement_confirmation_authorized": False, "settlement_confirmed": False}
    require(len(auth) == 1 and auth[0][1].get("request_id") == 19
            and auth[0][1].get("data") == {"environment": "simnow", "mode": summary.get("mode", "--m3-commission-test"),
                                          "authorization": "EXPLICIT_OPERATOR_OPT_IN"},
            "INVALID_CONFIRM_AUTHORIZATION")
    successes = [(i, e) for i, e in replies
                 if e.get("domain") == "Trader" and e.get("connection") == "primary"
                 and e.get("request_id") == 19 and e.get("is_last") is True
                 and e.get("error_id") in (None, 0) and isinstance(e.get("data"), dict)]
    require(all(i > auth[0][0] and e.get("domain") == "Trader"
                and e.get("connection") == "primary" and e.get("request_id") == 19
                for i, e in replies), "INVALID_CONFIRM_RESPONSE_ORDER")
    require(confirmed == (len(successes) == 1)
            and (not confirmed or len(replies) == 1)
            and (not inserts or confirmed and min(inserts) > successes[0][0]),
            "CONFIRM_NOT_ESTABLISHED_BEFORE_INSERT")
    return {"settlement_confirmation_authorized": True, "settlement_confirmed": confirmed}


def read_capture(run):
    raw = (run / "events.jsonl").read_bytes()
    events = [json.loads(line) for line in raw.splitlines()]
    s = json.loads((run / "summary.json").read_bytes())
    require(s["environment"] == "simnow" and s["sdk_version"] == "6.7.13"
            and s["binding_revision"] == "f5d1e3244bb1e8831742e0efbe7a707780e39261"
            and s["event_count"] == len(events)
            and all(s[k].startswith("v6.7.13") for k in ("md_api_version", "trader_api_version"))
            and all(len(s[k]) == 64 and all(c in "0123456789abcdef" for c in s[k])
                    for k in ("md_library_sha256", "trader_library_sha256")), "INVALID_CAPTURE")
    return raw, events, s


def preflight(run, allow_dce_residual=False):
    raw, events, s = read_capture(run)
    require(s["mode"] == "--read-only" and s["query_only"] is True
            and s["status"] == "PASS" and s["settlement_confirmed"] is False
            and s["orders_submitted"] == 0
            and not any(e.get("kind") in ("test_insert", "test_cancel", "settlement_confirmation",
                        "order_update", "trade_update", "commission_settlement_confirmation_authorized")
                        for e in events), "NOT_QUIET_READ_ONLY_CAPTURE")
    days = {e["data"].get("TradingDay") for e in events if e.get("kind") == "login"
            and e.get("domain") == "Trader" and isinstance(e.get("data"), dict)}
    require(len(days) == 1 and all(isinstance(d, str) and len(d) == 8 and d.isdigit() for d in days),
            "AMBIGUOUS_LOGIN_DAY")
    day = next(iter(days))

    def rows(kind, req):
        group = [e for e in events if e.get("kind") == kind]
        require(group and all(e.get("domain") == "Trader" and e.get("connection") == "primary"
                and e.get("request_id") == req and e.get("error_id") in (None, 0) for e in group)
                and group[-1].get("is_last") is True
                and sum(e.get("is_last") is True for e in group) == 1, "INCOMPLETE_" + kind.upper())
        result = [e["data"] for e in group if e.get("data") is not None]
        require(all(isinstance(r, dict) and r.get("account_alias") == "A"
                and r.get("TradingDay") == day
                and r.get("identity_evidence", {}).get("broker") == "MATCH"
                and r.get("identity_evidence", {}).get("subject_vs_login_user") == "MATCH"
                for r in result), "UNPROVEN_" + kind.upper() + "_SCOPE")
        return result

    positions, orders, trades = rows("position", 11), rows("order", 12), rows("trade", 13)
    for r in positions:
        require(all(type(r.get(k)) is int and r[k] >= 0 for k in
                    ("Position", "TodayPosition", "LongFrozen", "ShortFrozen", "CombPosition", "TasPosition"))
                and r["TodayPosition"] <= r["Position"] and r.get("InvestUnitID") == "",
                "INVALID_POSITION_SCOPE")
    working = sum(r.get("OrderStatus") not in ("0", "2", "4", "5")
                  and r.get("OrderSubmitStatus") != "4" for r in orders)
    target = {symbol: sum(r["Position"] for r in positions if r.get("InstrumentID") == symbol)
              for symbol in TARGETS}
    frozen = sum(r["LongFrozen"] + r["ShortFrozen"] for r in positions)
    special = sum(r["CombPosition"] + r["TasPosition"] for r in positions)
    expected = {symbol: int(allow_dce_residual and symbol == "m2701") for symbol in TARGETS}
    if allow_dce_residual:
        residual = [r for r in positions if r.get("InstrumentID") == "m2701" and r["Position"]]
        require(len(residual) == 1 and residual[0].get("ExchangeID") == "DCE"
                and residual[0].get("Position") == residual[0].get("TodayPosition") == 1
                and residual[0].get("PosiDirection") == "2" and residual[0].get("HedgeFlag") == "1"
                and residual[0].get("YdPosition") == 0, "NOT_ONE_DCE_TODAY_LONG")
    ok = target == expected and working == frozen == special == 0
    return {"status": "PREFLIGHT_CLEAR" if ok else "PREFLIGHT_BLOCKED",
            "resume_dce_requested": allow_dce_residual,
            "trading_day": day, "target_positions": target, "active_orders": working,
            "frozen_quantity": frozen, "special_quantity": special, "query_trade_rows": len(trades),
            "events_sha256": hashlib.sha256(raw).hexdigest(),
            "remote_snapshot_atomicity": "UNPROVEN", "production_admission": "NONE"}


def cut_diagnostics(events):
    """Describe observed cut activity, never use a rejected cut as inventory."""
    cuts = []
    opened = {}
    accepted = {e.get("request_id") for e in events if e.get("kind") == "m3_stable_cut"}
    discarded = {e.get("request_id") for e in events if e.get("kind") == "m3_discarded_cut"}
    for i, event in enumerate(events):
        kind, req = event.get("kind"), event.get("request_id")
        if kind == "test_query_cut_begin":
            opened[req] = (i, event.get("data", {}))
        elif kind == "test_query_cut_end" and req in opened:
            start, data = opened.pop(req)
            end = event.get("data", {})
            private = [e for e in events[start+1:i] if e.get("domain") == "Trader"
                       and e.get("kind") in ("order_update", "trade_update", "front_disconnected")]
            cuts.append({"base": req, "start_epoch": data.get("execution_epoch"),
                         "end_epoch": end.get("execution_epoch"),
                         "local_epoch_unchanged": end.get("epoch_unchanged"),
                         "queue_and_epoch_valid": end.get("queue_and_epoch_valid"),
                         "order_updates_drained": sum(e["kind"] == "order_update" for e in private),
                         "trade_updates_drained": sum(e["kind"] == "trade_update" for e in private),
                         "disconnects_drained": sum(e["kind"] == "front_disconnected" for e in private),
                         "acceptance_marker": "ACCEPTED" if req in accepted else
                             "DISCARDED" if req in discarded else "NOT_RECORDED"})
    return {"query_cuts": cuts, "unfinished_query_cut_count": len(opened),
            "discarded_query_cuts": len(discarded), "accepted_query_cuts": len(accepted),
            "private_order_updates": sum(e.get("kind") == "order_update" for e in events),
            "private_trade_updates": sum(e.get("kind") == "trade_update" for e in events)}


def commission_cuts(events, symbol, exchange):
    """Compare raw account and position Commission in accepted query cuts.

    A position row can disappear when flat. Do not treat missing rows as
    zero cumulative fees or use position changes as proof of a fee charge.
    """
    result = []
    for cut in cut_diagnostics(events)["query_cuts"]:
        if cut["acceptance_marker"] != "ACCEPTED" or cut["queue_and_epoch_valid"] is not True:
            continue
        base = cut["base"]
        account = [e["data"] for e in events if e.get("kind") == "account"
                   and e.get("request_id") == base + 4 and isinstance(e.get("data"),dict)
                   and e["data"].get("CurrencyID") == "CNY"]
        positions = [e["data"] for e in events if e.get("kind") == "position"
                     and e.get("request_id") == base and isinstance(e.get("data"),dict)
                     and e["data"].get("InstrumentID") == symbol
                     and e["data"].get("ExchangeID") == exchange]
        def amount(row, field):
            try:
                return str(dec(row[field]))
            except (KeyError, ValueError, TypeError, ArithmeticError):
                return None
        result.append({"base":base,"account_commission":amount(account[0],"Commission") if len(account)==1 else None,
                       "account_frozen_commission":amount(account[0],"FrozenCommission") if len(account)==1 else None,
                       "target_position_rows":[{"position":r.get("Position"),"today_position":r.get("TodayPosition"),
                           "commission":amount(r,"Commission"),"frozen_commission":amount(r,"FrozenCommission")}
                           for r in positions],
                       "fee_component_attribution":"UNPROVEN"})
    return result


def summarize(run, resume_source=None):
    raw, events, s = read_capture(run)
    require(s["mode"] == "--m3-commission-test", "INVALID_TRIAL_MODE")
    confirmation = confirm_evidence(events, s)
    markers = [e["data"] for e in events if e["kind"] == "m3_fee_observation"]
    errors = sorted({e["error_id"] for e in events if isinstance(e.get("error_id"), int) and e["error_id"] != 0})
    result = {"capture_status": s["status"], "orders_submitted": s["orders_submitted"],
              "insert_attempts": sum(e["kind"] == "test_insert" for e in events),
              "cancel_attempts": sum(e["kind"] == "test_cancel" for e in events),
              "working_cuts": sum(e["kind"] == "m3_working_cut" for e in events),
              "error_ids": errors, "events_sha256": hashlib.sha256(raw).hexdigest(),
              "status": "INCOMPLETE_OBSERVATION", "production_admission": "NONE"}
    result.update(confirmation)
    result.update(cut_diagnostics(events))
    if s["status"] == "PASS":
        resumes = [(i, e["data"]) for i, e in enumerate(events) if e["kind"] == "m3_resumed_open"]
        expected_inserts = 1 if resumes else 2
        require(len(markers) == 1 and s["orders_submitted"] == expected_inserts
                and result["insert_attempts"] == expected_inserts and not errors,
                "PASS_WITHOUT_COMPLETE_TRIAL")
        if resumes:
            require(len(resumes) == 1 and resume_source is not None, "MISSING_RESUME_SOURCE")
            i, proof = resumes[0]
            inserts = [(j, e["data"]) for j, e in enumerate(events) if e["kind"] == "test_insert"]
            source_raw, source_events, source_summary = read_capture(resume_source)
            require(proof.get("prior_events_sha256") == hashlib.sha256(source_raw).hexdigest()
                    and proof.get("prior_baseline_verified") is True
                    and proof.get("instrument") == markers[0]["instrument"] == "m2701"
                    and proof.get("trading_day") == markers[0]["trading_day"]
                    and proof.get("open_fills") == markers[0]["open_fills"]
                    and source_summary["status"] == "FAIL"
                    and source_summary["mode"] == "--m3-commission-test"
                    and source_summary["orders_submitted"] == 1
                    and inserts[0][0] > i and inserts[0][1].get("InstrumentID") == "m2701"
                    and inserts[0][1].get("CombOffsetFlag") == "1"
                    and inserts[0][1].get("Direction") == "1"
                    and inserts[0][1].get("VolumeTotalOriginal") == 1,
                    "UNPROVEN_CLOSE_ONLY_RESUME")
            result["prior_events_sha256"] = proof["prior_events_sha256"]
            result["resumed_open"] = True
        else:
            require(resume_source is None, "RESUME_EXPECTED_BUT_NOT_OBSERVED")
        result.update(observation(markers[0]))
        result["commission_cuts"] = commission_cuts(events, result["instrument"], result["exchange"])
        result["status"] = "INTRADAY_OBSERVATION_ONLY"
    return result


def mixed_observations(cuts, marker, seed):
    labels = ["before", "opened"] if seed else ["before", "opened", "close1", "close2"]
    require([c["label"] for c in cuts] == labels, "MIXED_CUT_SEQUENCE")
    buckets = [(c["today"], c["yesterday"]) for c in cuts]
    require(buckets == [(0,0),(1,0)] if seed else
            buckets[:2] == [(0,1),(1,1)] and buckets[2] in ((1,0),(0,1))
            and buckets[3] == (0,0), "MIXED_INVENTORY_SEQUENCE")
    require(cuts[0]["fill"] == [], "MIXED_BASELINE_FILL")
    for i,c in enumerate(cuts[1:],1):
        fills = c["fill"]
        require(len(fills)==1 and fills[0]["quantity"]==1 and dec(fills[0]["price"])>0
                and (fills[0]["offset"]=="0" if i==1 else fills[0]["offset"] in ("1","3","4")),
                "MIXED_FILL")
    # No position row at baseline is NOT an observed cumulative zero.
    previous = dec(cuts[0]["account_commission"])
    legs = []
    for i,c in enumerate(cuts[1:],1):
        now = dec(c["account_commission"])
        delta = now - previous
        previous = now
        result = {"leg":c["label"],"account_commission_delta":str(delta),
                  "fill":c["fill"],"physical_before":{"today":buckets[i-1][0],"yesterday":buckets[i-1][1]},
                  "physical_after":{"today":buckets[i][0],"yesterday":buckets[i][1]}}
        # Compare only a uniquely observed same-scope position row. A missing
        # baseline (or missing final row) is not an observed zero Commission.
        prior_rows=cuts[i-1]["positions"] if "positions" in cuts[i-1] else []
        current_rows=c["positions"] if "positions" in c else []
        if len(prior_rows)==len(current_rows)==1:
            try:
                result["position_commission_delta"]=str(dec(current_rows[0]["commission"])-dec(prior_rows[0]["commission"]))
                result["account_minus_position_delta"]=str(delta-dec(result["position_commission_delta"]))
            except (KeyError,ValueError,TypeError,ArithmeticError):
                result["position_commission_delta"]=None
        else:
            result["position_commission_delta"]=None
        if not seed:
            f=c["fill"][0]
            terms=marker["rates"]
            candidates={}
            for tier in (("Open",) if i==1 else ("Close","CloseToday")):
                raw=dec(f["price"])*dec(marker["multiplier"])*dec(terms[tier+"RatioByMoney"])+dec(terms[tier+"RatioByVolume"])
                residual=delta-raw
                candidates[tier]={"raw":str(raw),"residual":str(residual),
                    "matches_raw":abs(residual)<=EPS,
                    "matches_raw_plus_half_cent":abs(residual-Decimal("0.005"))<=EPS,
                    "matches_raw_plus_one_and_half_cent":abs(residual-Decimal("1.005"))<=EPS}
            result["candidates"]=candidates
        legs.append(result)
    return legs


def summarize_mixed(run, source=None):
    raw, events, s = read_capture(run)
    seed = s["mode"] == "--m3-mixed-seed"
    require(seed or s["mode"]=="--m3-mixed-resume","INVALID_MIXED_MODE")
    result = {"capture_status":s["status"],"orders_submitted":s["orders_submitted"],
              "events_sha256":hashlib.sha256(raw).hexdigest(),"status":"INCOMPLETE_OBSERVATION",
              "production_admission":"NONE",**confirm_evidence(events,s),**cut_diagnostics(events)}
    errors=sorted({e["error_id"] for e in events if isinstance(e.get("error_id"),int) and e["error_id"]!=0})
    result["error_ids"]=errors
    result["insert_attempts"]=sum(e["kind"]=="test_insert" for e in events)
    result["cancel_attempts"]=sum(e["kind"]=="test_cancel" for e in events)
    cuts=[e["data"] for e in events if e["kind"]=="m3_mixed_cut"]
    result["observed_cut_labels"]=[c["label"] for c in cuts]
    if s["status"]!="PASS":
        return result
    markers=[e["data"] for e in events if e["kind"]==("m3_mixed_seed" if seed else "m3_mixed_observation")]
    require(len(markers)==1 and not errors and result["settlement_confirmed"]
            and result["orders_submitted"]==result["insert_attempts"]==(1 if seed else 3),
            "INCOMPLETE_MIXED_OBSERVATION")
    marker=markers[0]
    symbol,exchange,day=marker["instrument"],marker["exchange"],marker["trading_day"]
    require(symbol in ("m2701","MA701","IF2701","ps2701") and TARGETS[symbol]==(exchange,"1")
            and isinstance(day,str) and len(day)==8 and day.isdigit()
            and dec(marker["multiplier"])>0 and marker["settlement_verified"] is False,
            "INVALID_MIXED_MARKER")
    if seed:
        require(source is None and marker["carry_intentionally_open"] is True and marker["quantity"]==1,
                "INVALID_CARRY")
        result["status"]="SIMULATED_CARRY_SEEDED"
        result["carry_intentionally_open"]=True
    else:
        require(source is not None and marker["target_flat"] is True and marker["non_target_preserved"] is True,
                "MISSING_CARRY_SOURCE")
        previous=summarize_mixed(source)
        require(previous["status"]=="SIMULATED_CARRY_SEEDED"
                and previous["events_sha256"]==marker["source_sha256"]
                and previous["instrument"]==symbol and previous["exchange"]==exchange
                and previous["trading_day"]<day,"CARRY_SOURCE_MISMATCH")
        result["source_sha256"]=marker["source_sha256"]
        result["source_trading_day"]=previous["trading_day"]
        result["status"]="MIXED_INTRADAY_OBSERVATION_ONLY"
        result["rates"]=marker["rates"]
    result.update({"instrument":symbol,"exchange":exchange,"trading_day":day,"multiplier":marker["multiplier"],
                   "cuts":cuts,"legs":mixed_observations(cuts,marker,seed),
                   "remote_snapshot_atomicity":"UNPROVEN","settlement_verified":False,
                   "rate_effective_time":"UNPROVEN"})
    return result


def summarize_freeze(run):
    raw, events, s = read_capture(run)
    require(s["mode"]=="--m3-freeze-test","INVALID_FREEZE_MODE")
    result={"capture_status":s["status"],"events_sha256":hashlib.sha256(raw).hexdigest(),
            "orders_submitted":s["orders_submitted"],"status":"INCOMPLETE_OBSERVATION",
            "production_admission":"NONE",**confirm_evidence(events,s),**cut_diagnostics(events)}
    result["error_ids"]=sorted({e["error_id"] for e in events if type(e.get("error_id")) is int and e["error_id"]!=0})
    result["insert_attempts"]=sum(e["kind"]=="test_insert" for e in events)
    result["cancel_attempts"]=sum(e["kind"]=="test_cancel" for e in events)
    cuts=[e["data"] for e in events if e["kind"]=="m3_freeze_cut"]
    result["cuts"]=cuts
    if s["status"]!="PASS":
        return result
    markers=[e["data"] for e in events if e["kind"]=="m3_freeze_result"]
    require(len(markers)==1 and not result["error_ids"] and result["settlement_confirmed"]
            and result["insert_attempts"]==s["orders_submitted"],"INVALID_FREEZE_OBSERVATION")
    m=markers[0]
    symbol,exchange=m["instrument"],m["exchange"]
    target=({"rb2709":("SHFE","3")}|TARGETS).get(symbol)
    require(target is not None and target[0]==exchange and m["target_flat"] is True
            and m["non_target_preserved"] is True,"INVALID_FREEZE_TARGET")
    labels=[c["label"] for c in cuts]
    expected={"NO_WORKING_SAMPLE":(["before_passive","passive_filled"],2,0),
              "WORKING_THEN_FILLED":(["before_passive","working","filled_during_cancel"],2,1),
              "WORKING_CANCEL_RELEASE_OBSERVED":(["before_passive","working","released","closed"],3,1)}
    seq,inserts,cancels=expected[m["status"]]
    # Existing marketable leg can have its own cancellation on failure; a
    # complete success must have exactly the described command history.
    require(labels==seq and result["insert_attempts"]==inserts
            and result["cancel_attempts"]==cancels,"FREEZE_CUT_SEQUENCE")
    working=next((c for c in cuts if c["label"]=="working"),None)
    if working:
        order=working["order"]
        require(order["status"]=="3" and order["quantity"]==order["leaves"]==1
                and order["traded"]==0 and order["offset"]==target[1]
                and order["direction"]=="1","INVALID_WORKING_ORDER")
        r=working["positions"]
        require(sum(p["position"] for p in r)==1 and sum(p["today"] for p in r)==1,
                "INVALID_WORKING_POSITION")
        short=sum(p["short_frozen"] for p in r if p["direction"]=="2" and p["hedge"]=="1")
        long=sum(p["long_frozen"] for p in r if p["direction"]=="2" and p["hedge"]=="1")
        result["working_observation"]={"close_leaves":1,"long_position_short_frozen":short,
            "long_position_long_frozen":long,"close_freeze_equals_leaves":short==1,
            "native_reported_closable_candidate":1-short if short<=1 else None}
    result.update({"status":"FREEZE_OBSERVATION_ONLY","outcome":m["status"],
                   "instrument":symbol,"exchange":exchange,"trading_day":m["trading_day"],
                   "remote_snapshot_atomicity":"UNPROVEN","settlement_verified":False})
    return result


def self_test():
    d = {"instrument": "m2701", "exchange": "DCE", "requested_close_offset": "1",
         "trading_day": "20261211", "multiplier": 10, "baseline_restored": True,
         "settlement_verified": False, "open_fills": [{"price":"3000","quantity":1,"offset":"0"}],
         "close_fills": [{"price":"3001","quantity":1,"offset":"1"}],
         "rates": {"OpenRatioByMoney":"0","OpenRatioByVolume":"0.2","CloseRatioByMoney":"0",
                   "CloseRatioByVolume":"0.2","CloseTodayRatioByMoney":"0","CloseTodayRatioByVolume":"0.1"},
         "account_commission_before":"0","account_commission_open":"0.205","account_commission_close":"0.31"}
    r = observation(d)
    assert r["close_candidates"]["today"]["near_raw_plus_half_cent"]
    assert not r["close_candidates"]["ordinary"]["near_raw"]
    gfex = {**d, "instrument":"ps2701","exchange":"GFEX","multiplier":3,
            "rates":{**d["rates"],"OpenRatioByMoney":"0.0001","OpenRatioByVolume":"0",
                     "CloseRatioByMoney":"0.0001","CloseRatioByVolume":"0",
                     "CloseTodayRatioByMoney":"0","CloseTodayRatioByVolume":"0"},
            "account_commission_open":"0.9","account_commission_close":"0.9"}
    assert observation(gfex)["close_candidates"]["today"]["near_raw"]
    assert not observation(gfex)["close_candidates"]["ordinary"]["near_raw"]
    d["baseline_restored"] = False
    try:
        observation(d)
    except ValueError:
        pass
    else:
        raise AssertionError("baseline guard failed")
    assert confirm_evidence([], {"settlement_confirmed": False})["settlement_confirmed"] is False
    auth = {"kind": "commission_settlement_confirmation_authorized", "request_id": 19,
            "data": {"environment": "simnow", "mode": "--m3-commission-test",
                     "authorization": "EXPLICIT_OPERATOR_OPT_IN"}}
    reply = {"kind": "settlement_confirmation", "domain": "Trader", "connection": "primary",
             "request_id": 19, "is_last": True, "error_id": 0, "data": {}}
    insert = {"kind": "test_insert"}
    assert confirm_evidence([auth, reply, insert], {"settlement_confirmed": True})["settlement_confirmed"]
    for bad in ([reply, insert], [auth, insert, reply], [auth, insert]):
        try:
            confirm_evidence(bad, {"settlement_confirmed": True})
        except ValueError:
            pass
        else:
            raise AssertionError("confirmation guard failed")
    cut = cut_diagnostics([
        {"kind":"test_query_cut_begin","request_id":202,"data":{"execution_epoch":4}},
        {"kind":"trade_update","domain":"Trader"},
        {"kind":"test_query_cut_end","request_id":202,
         "data":{"execution_epoch":5,"epoch_unchanged":False,"queue_and_epoch_valid":False}},
        {"kind":"m3_discarded_cut","request_id":202}])
    assert cut["query_cuts"][0]["trade_updates_drained"] == 1
    assert cut["query_cuts"][0]["acceptance_marker"] == "DISCARDED"
    assert cut["accepted_query_cuts"] == 0
    assert commission_cuts([], "IF2701", "CFFEX") == []
    accepted = [
        {"kind":"test_query_cut_begin","request_id":100,"data":{"execution_epoch":0}},
        {"kind":"account","request_id":104,"data":{"CurrencyID":"CNY","Commission":"1"}},
        {"kind":"test_query_cut_end","request_id":100,
         "data":{"execution_epoch":0,"epoch_unchanged":True,"queue_and_epoch_valid":True}},
        {"kind":"m3_stable_cut","request_id":100}]
    c = commission_cuts(accepted,"IF2701","CFFEX")
    assert c[0]["account_commission"] == "1" and c[0]["target_position_rows"] == []
    sample=[{"label":label,"today":t,"yesterday":y,"account_commission":fee,
             "fill":[] if i==0 else [{"price":"100","quantity":1,"offset":"0" if i==1 else "1"}]}
            for i,(label,t,y,fee) in enumerate([("before",0,1,"0"),("opened",1,1,"0.2"),
                                                 ("close1",1,0,"0.3"),("close2",0,0,"0.5")])]
    legs=mixed_observations(sample,{"multiplier":10,"rates":d["rates"]},False)
    assert legs[1]["candidates"]["CloseToday"]["matches_raw"]
    assert legs[2]["candidates"]["Close"]["matches_raw"]
    assert legs[1]["physical_after"]=={"today":1,"yesterday":0}
    return {"self_test": "PASS"}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test", action="store_true")
    p.add_argument("--preflight", action="store_true")
    p.add_argument("--mixed", action="store_true")
    p.add_argument("--freeze", action="store_true")
    p.add_argument("--allow-dce-residual", action="store_true")
    p.add_argument("--resume-source", type=Path)
    p.add_argument("run", type=Path, nargs="?")
    a = p.parse_args()
    try:
        require(not a.allow_dce_residual or a.preflight, "RESIDUAL_ONLY_FOR_PREFLIGHT")
        result = (self_test() if a.self_test else preflight(a.run, a.allow_dce_residual)
                  if a.preflight else summarize_freeze(a.run) if a.freeze else summarize_mixed(a.run,a.resume_source) if a.mixed
                  else summarize(a.run, a.resume_source))
    except (OSError, ValueError, TypeError, KeyError, ArithmeticError):
        # Never echo private raw data or account identifiers.
        result = {"status": "BLOCKED_INVALID_OR_MISSING_CAPTURE", "production_admission": "NONE"}
    print(json.dumps(result, indent=2))
    raise SystemExit(0 if result.get("self_test") == "PASS" or
                     result.get("status") in ("INTRADAY_OBSERVATION_ONLY", "PREFLIGHT_CLEAR",
                                              "SIMULATED_CARRY_SEEDED","MIXED_INTRADAY_OBSERVATION_ONLY","FREEZE_OBSERVATION_ONLY") else 2)
