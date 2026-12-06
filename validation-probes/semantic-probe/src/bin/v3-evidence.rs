//! Offline V3 native evidence probe. No SDK, orders, network or credentials.
use anyhow::{Context, Result, ensure};
use nautilus_model::types::{AccountBalance, Currency, Money};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use std::{collections::{BTreeMap, HashSet}, fs, path::Path};

const QUERIES: [(&str, i64); 5] = [("account",10),("position",11),("order",12),("trade",13),("position_detail",15)];
// Actual request order of the read-only collector, not numerical request ID order.
const OPTIONAL: [(&str,i64);4] = [("broker_trading_params",20),("instrument",14),("margin_rate",18),("commission_rate",16)];

fn trader(e: &Value) -> bool { e["domain"] == "Trader" }
fn rows<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| trader(e) && e["kind"] == kind && e["data"].is_object())
        .map(|e| &e["data"]).collect()
}
fn error_free(e: &Value) -> bool { e.get("error_id").is_some_and(|v| v.is_null() || v == 0) }
fn identity(v: &Value, label: &str, gaps: &mut Vec<String>) {
    for field in ["broker","subject_vs_login_user"] {
        let s = v["identity_evidence"][field].as_str().unwrap_or("MISSING");
        if s != "MATCH" {
            let classification = match s {"DIFFERENT"|"EMPTY"|"UNVERIFIED"=>s,_=>"MISSING"};
            gaps.push(format!("{label}:{field}:{classification}"));
        }
    }
}

fn structure(events: &[Value], summary: &Value) -> Value {
    let mut errors = Vec::new();
    let mut gaps = Vec::new();
    let mut counts = serde_json::Map::new();
    let mut require = |ok: bool, label: &str| { if !ok { errors.push(label.to_owned()); } };
    require(summary["mode"]=="--read-only", "not_read_only");
    require(summary["status"]=="PASS", "collector_not_pass");
    require(summary["orders_submitted"]==0, "orders_submitted_not_zero");
    require(summary["event_count"].as_u64()==Some(events.len() as u64), "event_count_mismatch");
    require(events.iter().filter(|e| trader(e)).all(|e| e["connection"]=="primary"), "trader_connection_not_primary");
    let logins: Vec<_> = events.iter().enumerate().filter(|(_,e)| trader(e) && e["kind"]=="login").collect();
    require(logins.len()==1,"login_not_unique");
    let mut end = None;
    let mut day = None;
    if let [(i,e)] = logins.as_slice() {
        end=Some(*i);
        day=e["data"]["TradingDay"].as_str();
        require(day.is_some_and(|s| s.len()==8 && s.bytes().all(|b| b.is_ascii_digit())), "invalid_login_day");
        require(e["request_id"]==1 && e["is_last"]==true && error_free(e),"login_not_complete");
        identity(&e["data"],"login",&mut gaps);
    }
    for (kind, id) in QUERIES.into_iter().chain(OPTIONAL) {
        let stream: Vec<_> = events.iter().enumerate().filter(|(_,e)| trader(e)&&e["kind"]==kind).collect();
        if stream.is_empty() {
            if id <= 13 { require(false,&format!("{kind}:missing_response")); }
            else { gaps.push(format!("{kind}:not_observed")); }
            continue;
        }
        require(end.is_some_and(|i|stream[0].0>i), &format!("{kind}:query_order"));
        end=stream.last().map(|(i,_)|*i);
        let mut count=0;
        for (j,(_,e)) in stream.iter().enumerate() {
            let terminal=j+1==stream.len();
            require(e["request_id"]==id && e["is_last"]==terminal && error_free(e),&format!("{kind}:response_sequence"));
            let data=&e["data"];
            require(data.is_object() || terminal && data.is_null(),&format!("{kind}:invalid_payload"));
            if data.is_object() {
                count+=1;
                if id<=13 || id==15 {
                    identity(data,kind,&mut gaps);
                    require(data["TradingDay"].as_str()==day,&format!("{kind}:trading_day_mismatch"));
                    let subject=if kind=="account" {"AccountID"} else {"InvestorID"};
                    require(data["identity_subject"]==subject,&format!("{kind}:identity_subject"));
                    if kind=="account" { require(data["CurrencyID"]=="CNY","account:currency_not_cny"); }
                }
            }
        }
        if kind=="account" { require(count==1,"account:row_count_not_one"); }
        else if count==0 { gaps.push(format!("{kind}:empty_no_coverage")); }
        counts.insert(kind.to_owned(),json!(count));
    }
    if events.iter().any(|e| trader(e) && matches!(e["kind"].as_str(),Some("order_update"|"trade_update"|"front_disconnected"))) {
        gaps.push("execution_or_disconnect_observed".into());
    }
    errors.sort();errors.dedup();gaps.sort();gaps.dedup();
    json!({"status":if !errors.is_empty() {"REJECTED"} else if !gaps.is_empty() {"INCOMPLETE"} else {"MATCHED"},
        "errors":errors,"gaps":gaps,"row_counts":counts,"server_atomic_snapshot":"UNPROVEN","private_stream_coverage":"UNPROVEN"})
}

fn amount(row: &Value, key: &str) -> Result<Decimal> {
    let v=&row[key];
    let s=v.as_str().map(str::to_owned).or_else(||v.as_number().map(ToString::to_string))
        .with_context(||format!("missing numeric field {key}"))?;
    // The SDK collector emits plain decimal strings. Unsupported syntax or
    // precision is a coverage gap, not permission to round a raw observation.
    Decimal::from_str_exact(&s).with_context(||format!("unsupported numeric field {key}"))
}
fn add(a: Decimal,b: Decimal)->Result<Decimal>{a.checked_add(b).context("decimal add overflow")}
fn sub(a: Decimal,b: Decimal)->Result<Decimal>{a.checked_sub(b).context("decimal sub overflow")}
fn mul(a: Decimal,b: Decimal)->Result<Decimal>{a.checked_mul(b).context("decimal mul overflow")}
fn sum(values: impl IntoIterator<Item=Decimal>)->Result<Decimal>{values.into_iter().try_fold(Decimal::ZERO,add)}
fn round(v:Decimal)->Decimal{v.round_dp_with_strategy(2,RoundingStrategy::MidpointAwayFromZero)}
fn native_balance(total:Decimal,free:Decimal)->Result<Value>{
    let c=Currency::CNY();
    let t=Money::from_decimal(total,c)?;
    let f=Money::from_decimal(free,c)?;
    let l=t.checked_sub(f).context("native locked overflow")?;
    let strict=AccountBalance::new_checked(t,l,f)?;
    let helper=AccountBalance::from_total_and_free(total,free,c)?;
    Ok(json!({"strict":{"total":strict.total.as_decimal().to_string(),"free":strict.free.as_decimal().to_string(),
        "locked":strict.locked.as_decimal().to_string()},"helper_free":helper.free.as_decimal().to_string(),
        "helper_changes_free":helper.free!=strict.free,
        "currency_conversion_changes_free":strict.free.as_decimal()!=free,
        "currency_conversion_changes_total":strict.total.as_decimal()!=total}))
}
fn same_contract(a:&Value,b:&Value)->bool {
    ["ExchangeID","InstrumentID"].iter().all(|k|a[*k].as_str().is_some_and(|s|!s.is_empty()) && a[*k]==b[*k])
}
fn fee_observation(events:&[Value],a:&Value)->Result<Value>{
    let instruments=rows(events,"instrument");let rates=rows(events,"commission_rate");let trades=rows(events,"trade");
    let ([i],[r])=(instruments.as_slice(),rates.as_slice()) else {return Ok(json!({"status":"INCOMPLETE"}));};
    if !same_contract(i,r)||trades.is_empty(){return Ok(json!({"status":"INCOMPLETE"}));}
    let mut ids=HashSet::new();let mut estimates=Vec::new();
    let mult=amount(i,"VolumeMultiple")?;
    for t in trades {
        let Some(id)=t["TradeID"].as_str().map(str::trim).filter(|s|!s.is_empty()) else {return Ok(json!({"status":"INCOMPLETE"}));};
        let prefix=match t["OffsetFlag"].as_str(){Some("0")=>"Open",Some("3")=>"CloseToday",Some("4")=>"Close",_=>return Ok(json!({"status":"INCOMPLETE"}))};
        if !same_contract(t,i)||t["TradingDay"]!=a["TradingDay"]||!ids.insert(id){return Ok(json!({"status":"INCOMPLETE"}));}
        let q=amount(t,"Volume")?;let p=amount(t,"Price")?;
        let m=amount(r,&format!("{prefix}RatioByMoney"))?;let v=amount(r,&format!("{prefix}RatioByVolume"))?;
        if q<=Decimal::ZERO||p<=Decimal::ZERO||mult<=Decimal::ZERO||m<Decimal::ZERO||v<Decimal::ZERO{return Ok(json!({"status":"INCOMPLETE"}));}
        estimates.push(mul(q,add(mul(mul(p,mult)?,m)?,v)?)?);
    }
    let raw=sum(estimates.iter().copied())?;let aggregate=round(raw);let each=sum(estimates.iter().copied().map(round))?;
    let reported=amount(a,"Commission")?;
    Ok(json!({"status":"CANDIDATE_ONLY","trade_count":estimates.len(),"unrounded":raw.to_string(),
        "aggregate_round_half_up":aggregate.to_string(),"per_trade_round_half_up":each.to_string(),
        "aggregate_minus_account":sub(aggregate,reported)?.to_string(),"per_trade_minus_account":sub(each,reported)?.to_string(),
        "rate_scope_and_effective_time":"UNPROVEN","authoritative_per_trade_fee":"UNPROVEN"}))
}
fn margin_observation(events:&[Value],a:&Value)->Result<Value>{
    let positions=rows(events,"position");let instruments=rows(events,"instrument");
    let rates=rows(events,"margin_rate");let params=rows(events,"broker_trading_params");
    let margin=amount(a,"CurrMargin")?;
    let use_margin=sum(positions.iter().map(|p|amount(p,"UseMargin")).collect::<Result<Vec<_>>>()?)?;
    let mut result=json!({"account_curr_margin":margin.to_string(),"position_use_margin_sum":use_margin.to_string(),
        "position_row_count":positions.len(),"rate_estimate":{"status":"INCOMPLETE"}});
    let ([i],[r],[p])=(instruments.as_slice(),rates.as_slice(),params.as_slice()) else{return Ok(result);};
    if positions.is_empty()||!same_contract(i,r)||!matches!(p["CurrencyID"].as_str(),Some("CNY"|"RMB"))||
        p["MarginPriceType"]!="4"||r["IsRelative"]!=0||r["HedgeFlag"]!="1" {return Ok(result);}
    let mut estimates=Vec::new();
    for pos in positions {
        if !same_contract(pos,i)||pos["HedgeFlag"]!="1"||pos["InvestUnitID"]!=r["InvestUnitID"] {return Ok(result);}
        let side=match pos["PosiDirection"].as_str(){Some("2")=>"Long",Some("3")=>"Short",_=>return Ok(result)};
        let cost=amount(pos,"OpenCost")?;let q=amount(pos,"Position")?;
        let m=amount(r,&format!("{side}MarginRatioByMoney"))?;let v=amount(r,&format!("{side}MarginRatioByVolume"))?;
        if [cost,q,m,v].iter().any(|x|*x<Decimal::ZERO){return Ok(result);}
        estimates.push(add(mul(cost,m)?,mul(q,v)?)?);
    }
    let estimate=sum(estimates)?;
    result["rate_estimate"]=json!({"status":"CANDIDATE_ONLY","unrounded":estimate.to_string(),
        "minus_account_curr_margin":sub(estimate,margin)?.to_string(),"rate_scope_and_effective_time":"UNPROVEN"});
    Ok(result)
}
fn funds(events:&[Value])->Result<Value>{
    let accounts=rows(events,"account");
    let [a]=accounts.as_slice() else{anyhow::bail!("expected one account row");};
    let b=amount(a,"Balance")?;let f=amount(a,"Available")?;let u=amount(a,"PositionProfit")?;
    let total=sub(b,u)?;let locked=sub(total,f)?;
    let frozen=sum(["FrozenMargin","FrozenCash","FrozenCommission"].iter().map(|k|amount(a,k)).collect::<Result<Vec<_>>>()?)?;
    let fee=amount(a,"Commission")?;
    let native=match native_balance(total,f) {
        Ok(v)=>v, Err(_)=>json!({"status":"UNREPRESENTABLE_IN_NATIVE_TYPES"})
    };
    let mut out=json!({"balance_candidate":{"total":total.to_string(),"free":f.to_string(),"locked":locked.to_string(),
        "legacy_parse_rejects":f<Decimal::ZERO||locked<Decimal::ZERO},
        "native_balance":native,
        "available_residual":sub(sub(sub(b,amount(a,"CurrMargin")?)?,frozen)?,f)?.to_string(),
        "margin":margin_observation(events,a)?,"account_commission":fee.to_string(),
        "fee_estimate":fee_observation(events,a)?,"valuation_basis":"UNPROVEN","projection_proven":false});
    if ["PreBalance","Deposit","Withdraw","CloseProfit","CashIn"].iter().all(|k|a.get(*k).is_some()){
        let rhs=add(sub(add(add(sub(add(amount(a,"PreBalance")?,amount(a,"Deposit")?)?,amount(a,"Withdraw")?)?,
            amount(a,"CloseProfit")?)?,u)?,fee)?,amount(a,"CashIn")?)?;
        out["simple_equity_residual"]=json!(sub(b,rhs)?.to_string());
    }
    Ok(out)
}
// Compare only the captured economic trade facts, never treat QUICK/RESTART
// or a matching sample as proof of a complete private stream.
fn private_trade_observation(events:&[Value])->Result<Value>{
    let markers:Vec<_>=events.iter().filter(|e|e["kind"]=="test_private_flow_configuration").collect();
    let [marker]=markers.as_slice() else {anyhow::bail!("PRIVATE_FLOW_MARKER_NOT_UNIQUE");};
    let config=&marker["data"];
    let cutoff=events.last().context("CAPTURE_END_MISSING")?;
    ensure!(cutoff["kind"]=="test_private_flow_capture_end"
        && cutoff["data"]["boundary"]=="AFTER_API_DROP_QUEUE_DRAIN"
        && cutoff["data"]["server_replay_complete"]==false
        && cutoff["data"]["tail_events"].as_u64().is_some()
        && events.iter().filter(|e|e["kind"]=="test_private_flow_capture_end").count()==1,
        "CAPTURE_END_UNVERIFIED");
    ensure!(matches!(config["private_mode"].as_str(),Some("QUICK"|"RESTART"))
        && config["public_mode"]=="QUICK" && config["flow_directory"]=="FRESH_PER_RUN"
        && config["connection"]=="primary","UNVERIFIED_PRIVATE_FLOW_CONFIGURATION");
    let logins=rows(events,"login");
    let [login]=logins.as_slice() else {anyhow::bail!("LOGIN_NOT_UNIQUE");};
    let day=login["TradingDay"].as_str().context("MISSING_TRADING_DAY")?;
    ensure!(login["identity_evidence"]["broker"]=="MATCH"
        && login["identity_evidence"]["subject_vs_login_user"]=="MATCH","LOGIN_IDENTITY_UNVERIFIED");
    let mut maps:[BTreeMap<Vec<String>,Value>;2]=Default::default();
    let mut duplicates=[0usize;2];
    let mut conflicts=[0usize;2];
    for (index,kind) in ["trade","trade_update"].into_iter().enumerate(){
        for event in events.iter().filter(|e|trader(e)&&e["kind"]==kind){
            let row=&event["data"];
            if row.is_null() && index==0 && event["is_last"]==true {continue;}
            ensure!(row.is_object() && event["connection"]=="primary" && row["TradingDay"]==day
                && row["identity_subject"]=="InvestorID"
                && row["identity_evidence"]["broker"]=="MATCH"
                && row["identity_evidence"]["subject_vs_login_user"]=="MATCH",
                "PRIVATE_TRADE_SCOPE_UNVERIFIED");
            let required=|field:&str|->Result<String>{
                Ok(row[field].as_str().map(str::trim).filter(|s|!s.is_empty())
                    .with_context(||format!("MISSING_TRADE_FIELD:{field}"))?.to_owned())
            };
            let key=["TradingDay","ExchangeID","InstrumentID","TradeID"].iter()
                .map(|k|required(k)).collect::<Result<Vec<_>>>()?;
            let payload=json!({"system_id":required("OrderSysID")?,
                "direction":required("Direction")?,"offset":required("OffsetFlag")?,
                "hedge":required("HedgeFlag")?,"quantity":amount(row,"Volume")?.normalize().to_string(),
                "price":amount(row,"Price")?.normalize().to_string()});
            ensure!(amount(row,"Volume")?>Decimal::ZERO && amount(row,"Price")?>Decimal::ZERO,
                "INVALID_TRADE_QUANTITY_OR_PRICE");
            if let Some(prior)=maps[index].get(&key){
                if prior==&payload {duplicates[index]+=1;} else {conflicts[index]+=1;}
            }else{maps[index].insert(key,payload);}
        }
    }
    let mut matched=0usize;let mut different=0usize;let mut query_only=0usize;
    for (key,value) in &maps[0] {
        match maps[1].get(key) {Some(other) if other==value=>matched+=1,Some(_)=>different+=1,None=>query_only+=1}
    }
    let private_only=maps[1].keys().filter(|key|!maps[0].contains_key(*key)).count();
    let conflict=conflicts.iter().any(|n|*n!=0)||different!=0;
    Ok(json!({"status":if conflict {"CONFLICT"}else if matched==0 || query_only!=0 || private_only!=0 {"INCOMPLETE"}else{"SAMPLE_MATCHED"},
        "private_mode":config["private_mode"],"flow_directory":config["flow_directory"],
        "capture_cutoff":cutoff["data"],
        "query_keys":maps[0].len(),"private_keys":maps[1].len(),
        "query_duplicates":duplicates[0],"private_duplicates":duplicates[1],
        "within_source_conflicts":conflicts,"cross_source_conflicts":different,
        "matched":matched,"query_only":query_only,"private_only":private_only,
        "complete_private_stream":"UNPROVEN","source_ordering":"UNPROVEN",
        "durable_flow_resume":"NOT_RUN","production_ready":false}))
}

fn main()->Result<()>{
    let mut args:Vec<_>=std::env::args().skip(1).collect();
    let private_mode=args.first().is_some_and(|v|v=="--private-flow");
    if private_mode {args.remove(0);}
    ensure!(args.len()==2,"usage: v3-evidence [--private-flow] <run_dir> <result.json>");
    let dir=Path::new(&args[0]);
    let raw=fs::read_to_string(dir.join("events.jsonl"))?;
    let events=raw.lines().map(serde_json::from_str).collect::<serde_json::Result<Vec<Value>>>()?;
    let summary:Value=serde_json::from_slice(&fs::read(dir.join("summary.json"))?)?;
    let structure=structure(&events,&summary);
    let mut result=json!({"structure":structure,"projection_proven":false,"synthetic":false,
        "input":{"event_bytes":raw.len(),"event_count":events.len()}});
    if private_mode {
        if result["structure"]["status"]!="REJECTED" {
            result["private_flow"]=match private_trade_observation(&events) {
                Ok(v)=>v,Err(e)=>json!({"status":"INCOMPLETE","reason":e.to_string()})
            };
        }
        fs::write(&args[1],serde_json::to_vec_pretty(&result)?)?;
        ensure!(result["structure"]["status"]!="REJECTED" && result["private_flow"]["status"]=="SAMPLE_MATCHED",
            "private flow sample incomplete or conflicted; see result");
        return Ok(());
    }
    if result["structure"]["status"]!="REJECTED" {
        match funds(&events) {
            Ok(v)=>result["observations"]=v,
            Err(_)=>{result["observations"]=json!({"status":"INCOMPLETE","reason":"unsupported_or_missing_numeric_fields"});}
        }
    }
    fs::write(&args[1],serde_json::to_vec_pretty(&result)?)?;
    ensure!(result["structure"]["status"]=="MATCHED" && result["observations"]["status"]!="INCOMPLETE",
        "native evidence incomplete or rejected; see result (arithmetic is never a projection proof)");
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    fn d(s:&str)->Decimal{Decimal::from_str_exact(s).unwrap()}
    #[test] fn native_signed_balance_and_clamp(){
        let v=native_balance(d("100"),d("105")).unwrap();
        assert_eq!(amount(&v["strict"],"locked").unwrap(),d("-5"));
        assert_eq!(v["helper_changes_free"],true);
        assert_eq!(native_balance(d("100"),d("-5")).unwrap()["helper_changes_free"],true);
    }
    #[test] fn structural_identity_and_terminal_checks(){
        let match_identity=json!({"broker":"MATCH","subject_vs_login_user":"MATCH"});
        let mut events=vec![json!({"domain":"Trader","connection":"primary","kind":"login",
            "request_id":1,"is_last":true,"error_id":0,
            "data":{"TradingDay":"20261201","identity_evidence":match_identity}})];
        for (kind,id) in QUERIES.into_iter().chain(OPTIONAL) {
            events.push(json!({"domain":"Trader","connection":"primary","kind":kind,
                "request_id":id,"is_last":true,"error_id":0,"data":{
                    "TradingDay":"20261201","CurrencyID":"CNY",
                    "identity_subject":if kind=="account"{"AccountID"}else{"InvestorID"},
                    "identity_evidence":match_identity}}));
        }
        let summary=json!({"mode":"--read-only","status":"PASS","orders_submitted":0,"event_count":events.len()});
        assert_eq!(structure(&events,&summary)["status"],"MATCHED");
        let mut wrong_order=events.clone();
        let n=wrong_order.len();
        wrong_order.swap(n-1,n-2);
        assert_eq!(structure(&wrong_order,&summary)["status"],"REJECTED");
        events[1]["data"]["identity_evidence"]["subject_vs_login_user"]=json!("DIFFERENT");
        assert_eq!(structure(&events,&summary)["status"],"INCOMPLETE");
        events[1]["data"]["identity_evidence"]["subject_vs_login_user"]=json!("MATCH");
        events[1]["data"]["CurrencyID"]=json!("USD");
        assert_eq!(structure(&events,&summary)["status"],"REJECTED");
        events[1]["data"]["CurrencyID"]=json!("CNY");
        events[2]["data"]=Value::Null;
        assert_eq!(structure(&events,&summary)["status"],"INCOMPLETE");
        events[2]["is_last"]=json!(false);
        assert_eq!(structure(&events,&summary)["status"],"REJECTED");
    }
    #[test] fn fee_margin_observations_are_candidates(){
        let event=|kind:&str,data:Value|json!({"domain":"Trader","kind":kind,"data":data});
        let a=json!({"TradingDay":"20261201","Commission":"0.01","CurrMargin":"4"});
        let mut events=vec![
            event("instrument",json!({"ExchangeID":"SHFE","InstrumentID":"I","VolumeMultiple":1})),
            event("commission_rate",json!({"ExchangeID":"SHFE","InstrumentID":"I","OpenRatioByMoney":"0","OpenRatioByVolume":"0.005"})),
            event("trade",json!({"ExchangeID":"SHFE","InstrumentID":"I","TradeID":"1","TradingDay":"20261201","OffsetFlag":"0","Volume":1,"Price":"1"})),
            event("trade",json!({"ExchangeID":"SHFE","InstrumentID":"I","TradeID":"2","TradingDay":"20261201","OffsetFlag":"0","Volume":1,"Price":"1"})),
            event("position",json!({"ExchangeID":"SHFE","InstrumentID":"I","OpenCost":"100","Position":1,"UseMargin":"4","HedgeFlag":"1","PosiDirection":"2","InvestUnitID":""})),
            event("broker_trading_params",json!({"CurrencyID":"CNY","MarginPriceType":"4"})),
            event("margin_rate",json!({"ExchangeID":"SHFE","InstrumentID":"I","IsRelative":0,"HedgeFlag":"1","InvestUnitID":"","LongMarginRatioByMoney":"0.04","LongMarginRatioByVolume":"0"}))];
        let fee=fee_observation(&events,&a).unwrap();
        assert_eq!(fee["status"],"CANDIDATE_ONLY");
        assert_eq!(amount(&fee,"aggregate_round_half_up").unwrap(),d("0.01"));
        assert_eq!(amount(&fee,"per_trade_round_half_up").unwrap(),d("0.02"));
        events[3]["data"]["OffsetFlag"]=json!("1");
        assert_eq!(fee_observation(&events,&a).unwrap()["status"],"INCOMPLETE");
        events[3]["data"]["OffsetFlag"]=json!("0");
        events[3]["data"]["TradeID"]=json!("1");
        assert_eq!(fee_observation(&events,&a).unwrap()["status"],"INCOMPLETE");
        let margin=margin_observation(&events,&a).unwrap();
        assert_eq!(amount(&margin["rate_estimate"],"minus_account_curr_margin").unwrap(),Decimal::ZERO);
        events[6]["data"]["IsRelative"]=json!(1);
        assert_eq!(margin_observation(&events,&a).unwrap()["rate_estimate"]["status"],"INCOMPLETE");
    }
    #[test] fn replay_duplicate_and_conflict_observations(){
        let event=|kind:&str,data:Value|json!({"domain":"Trader","connection":"primary","kind":kind,"data":data});
        let mut row=json!({"TradingDay":"20261201","ExchangeID":"SHFE","InstrumentID":"I",
            "TradeID":"T","OrderSysID":" 123","Direction":"0","OffsetFlag":"0","HedgeFlag":"1",
            "Volume":1,"Price":"10.00","identity_subject":"InvestorID",
            "identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"}});
        let mut events=vec![json!({"kind":"test_private_flow_configuration","data":{
            "connection":"primary","private_mode":"RESTART","public_mode":"QUICK","flow_directory":"FRESH_PER_RUN"}}),
            event("login",json!({"TradingDay":"20261201","identity_evidence":{
                "broker":"MATCH","subject_vs_login_user":"MATCH"}})),event("trade",row.clone())];
        assert!(private_trade_observation(&events).is_err());
        events.push(json!({"kind":"test_private_flow_capture_end","data":{
            "boundary":"AFTER_API_DROP_QUEUE_DRAIN","server_replay_complete":false,"tail_events":0}}));
        events[1]["data"]["identity_evidence"]["broker"]=json!("DIFFERENT");
        assert!(private_trade_observation(&events).is_err());
        events[1]["data"]["identity_evidence"]["broker"]=json!("MATCH");
        assert_eq!(private_trade_observation(&events).unwrap()["status"],"INCOMPLETE");
        row["Price"]=json!("10");
        events.insert(events.len()-1,event("trade_update",row.clone()));
        events.insert(events.len()-1,event("trade_update",row.clone()));
        let observation=private_trade_observation(&events).unwrap();
        assert_eq!(observation["status"],"SAMPLE_MATCHED");
        assert_eq!(observation["private_duplicates"],1);
        row["Volume"]=json!(2);
        events.insert(events.len()-1,event("trade_update",row));
        assert_eq!(private_trade_observation(&events).unwrap()["status"],"CONFLICT");
    }
    #[test] fn rounding_difference(){
        assert_eq!(round(d("0.005")+d("0.005")),d("0.01"));
        assert_eq!(round(d("0.005"))+round(d("0.005")),d("0.02"));
        assert!(amount(&json!({"x":"NaN"}),"x").is_err());
    }
}
