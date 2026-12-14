//! Two carried lots, two intraday opens and four closes. Observation only.
use super::*;

// Independent alternate contracts are candidates, not guaranteed listings or
// executable markets. prepare_contract, rates and the live quote fence are
// still mandatory for each selected target. No automatic substitution.
fn path_target(symbol: &str) -> Result<(&'static str, &'static str, &'static str)> {
    match symbol {
        "m2705" => Ok(("m2705", "DCE", "1")),
        "MA705" => Ok(("MA705", "CZCE", "1")),
        "IF2703" => Ok(("IF2703", "CFFEX", "1")),
        "ps2705" => Ok(("ps2705", "GFEX", "1")),
        _ => target(symbol),
    }
}

#[test]
fn path_alternate_targets_are_explicit_and_independent() {
    for (primary, alternate, exchange) in [
        ("m2701", "m2705", "DCE"), ("MA701", "MA705", "CZCE"),
        ("IF2701", "IF2703", "CFFEX"), ("ps2701", "ps2705", "GFEX"),
    ] {
        assert_eq!(path_target(primary).unwrap(), (primary, exchange, "1"));
        assert_eq!(path_target(alternate).unwrap(), (alternate, exchange, "1"));
        assert_ne!(primary, alternate);
    }
    assert!(path_target("m9999").is_err());
}

fn read_source(mode: &str, count: usize) -> Result<(String,Vec<Value>,Value)> {
    let p=PathBuf::from(env::var_os("CTP_CAPTURE_M3_PATH_SOURCE").context("Missing path source")?);
    let raw=fs::read(p.join("events.jsonl"))?;
    let hash=format!("{:x}",Sha256::digest(&raw));
    ensure!(hash==env::var("CTP_CAPTURE_M3_PATH_SHA256")?,"Path source hash mismatch");
    let s:Value=serde_json::from_slice(&fs::read(p.join("summary.json"))?)?;
    let events:Vec<Value>=std::str::from_utf8(&raw)?.lines().map(serde_json::from_str)
        .collect::<std::result::Result<_,_>>()?;
    ensure!(s["environment"]=="simnow" && s["sdk_version"]=="6.7.13"
        && s["binding_revision"]==REVISION && s["mode"]==mode && s["status"]=="PASS"
        && s["event_count"]==events.len() && s["orders_submitted"]==count
        && s["settlement_confirmed"]==true
        && s["md_api_version"].as_str().is_some_and(is_6713_version)
        && s["trader_api_version"].as_str().is_some_and(is_6713_version)
        && events.iter().filter(|e|e["kind"]=="test_insert").count()==count
        && !events.iter().any(|e|e["kind"]=="test_cancel" || e["kind"]=="front_disconnected"
            || e["error_id"].as_i64().is_some_and(|v|v!=0)),"Invalid path source");
    let markers:Vec<_>=events.iter().filter(|e|e["kind"]=="m3_path_result").collect();
    ensure!(markers.len()==1,"Expected unique path result");
    let marker=markers[0]["data"].clone();
    Ok((hash,events,marker))
}

fn final_cut(events: &[Value], logical: i32) -> Result<Snapshot> {
    let marks:Vec<_>=events.iter().filter(|e|e["kind"]=="m3_stable_cut"
        && e["data"]["logical_base"]==logical).collect();
    ensure!(marks.len()==1,"Missing unique stable source cut");
    let base=i32::try_from(marks[0]["request_id"].as_i64().context("Invalid cut id")?)?;
    let ends:Vec<_>=events.iter().filter(|e|e["kind"]=="test_query_cut_end" && e["request_id"]==base).collect();
    ensure!(matches!(ends.as_slice(),[e] if e["data"]["same_session"]==true
        && e["data"]["epoch_unchanged"]==true && e["data"]["queue_and_epoch_valid"]==true),
        "Source cut not locally stable");
    Ok(Snapshot{positions:recorded_rows(events,"position",base)?,
        details:recorded_rows(events,"position_detail",base+1)?,
        orders:recorded_rows(events,"order",base+2)?,
        trades:recorded_rows(events,"trade",base+3)?,
        accounts:recorded_rows(events,"account",base+4)?})
}

fn same_contract(test:&Test<'_>, marker:&Value)->bool {
    marker["instrument"]==test.symbol && marker["exchange"]==test.exchange
}

fn scope_detail(test:&Test<'_>, r:&Value, day:&Value)->bool {
    identity(r) && same_target(test,r) && r["TradingDay"]==*day && r["Direction"]=="0"
        && r["HedgeFlag"]=="1" && r["InvestUnitID"]==""
}

fn carry(test:&Test<'_>, before:&Snapshot, events:&[Value], marker:&Value)->Result<()> {
    let old=marker["trading_day"].as_str().filter(|d|valid_day(d)).context("Invalid old day")?;
    let day=&test.session["TradingDay"];
    ensure!(same_contract(test,marker) && day.as_str().is_some_and(|d|d>old)
        && marker["phase"]=="seed" && marker["remaining"]==2,"Wrong seed or Trader day");
    let prior=final_cut(events,242)?;
    let (_,buckets)=inventory_buckets(&prior.positions,test.symbol,test.exchange,&json!(old),false)?;
    ensure!(buckets==[2,0] && prior.orders.iter().all(terminal),"Seed inventory invalid");
    let mut ids=HashSet::new();
    for req in [200,240] {
        let inserts:Vec<_>=events.iter().filter(|e|e["kind"]=="test_insert" && e["request_id"]==req).collect();
        ensure!(matches!(inserts.as_slice(),[e] if same_target(test,&e["data"])
            && e["data"]["TradingDay"]==old && e["data"]["Direction"]=="0"
            && e["data"]["CombOffsetFlag"]=="0" && e["data"]["VolumeTotalOriginal"]==1),
            "Seed insert identity mismatch");
        let intent=&inserts[0]["data"];
        let reference=intent["OrderRef"].as_str().context("Missing seed ref")?;
        let rows:Vec<_>=prior.orders.iter().filter(|r|order_in_session(test,r,reference,intent)).collect();
        ensure!(matches!(rows.as_slice(),[r] if r["OrderStatus"]=="0" && r["VolumeTraded"]==1
            && r["VolumeTotalOriginal"]==1),"Seed order not filled");
        let trades:Vec<_>=prior.trades.iter().filter(|r|scope_detail(test,r,&json!(old))
            && symbol_ref(r,test.symbol,reference) && r["OrderSysID"]==rows[0]["OrderSysID"]
            && r["OffsetFlag"]=="0" && r["Volume"]==1).collect();
        ensure!(trades.len()==1,"Seed trade not unique");
        let id=trades[0]["TradeID"].as_str().filter(|v|!v.trim().is_empty()).context("Missing TradeID")?;
        ensure!(ids.insert(id.to_owned()),"Repeated seed trade");
    }
    let details:Vec<_>=before.details.iter().filter(|r|same_target(test,r)
        && r["Volume"].as_u64().is_some_and(|v|v>0)).collect();
    ensure!(details.len()==2,"Expected exactly two surviving old lots");
    for r in details {
        ensure!(scope_detail(test,r,day) && r["OpenDate"]==old && r["Volume"]==1
            && r["TradeID"].as_str().is_some_and(|id|ids.remove(id)),
            "Old lot identity not proven");
    }
    ensure!(ids.is_empty(),"Missing carried trade");
    Ok(())
}

fn continue_same_day(test:&Test<'_>, before:&Snapshot, events:&[Value], marker:&Value,
    rate:&Value,multiplier:u64)->Result<()> {
    let day=&test.session["TradingDay"];
    ensure!(same_contract(test,marker) && marker["phase"]=="resume"
        && marker["trading_day"]==*day && marker["remaining"]==2
        && marker["multiplier"]==multiplier,"Wrong same-day checkpoint");
    let prior=final_cut(events,322)?;
    let a=inventory_buckets(&prior.positions,test.symbol,test.exchange,day,false)?;
    let b=inventory_buckets(&before.positions,test.symbol,test.exchange,day,false)?;
    ensure!(a==b && a.1.iter().sum::<u64>()==2
        && prior.orders.iter().all(terminal) && before.orders.iter().all(terminal)
        && unrelated_orders(&prior.orders, |_|false)?==unrelated_orders(&before.orders, |_|false)?
        && commission_trade_map(&prior.trades)?==commission_trade_map(&before.trades)?
        && account_fee(&prior,day)?==account_fee(before,day)?,
        "Checkpoint changed across sessions");
    let fields=["Position","TodayPosition","YdPosition","OpenVolume","CloseVolume","Commission"];
    let project=|s:&Snapshot|->Result<Vec<String>> {
        let mut out=s.positions.iter().filter(|r|same_target(test,r))
            .map(|r|serde_json::to_string(&fields.map(|k|r[k].clone())))
            .collect::<std::result::Result<Vec<_>,_>>()?;
        out.sort_unstable(); Ok(out)
    };
    ensure!(project(&prior)?==project(before)? && RATE_FIELDS.iter().all(|f|marker["rates"][*f]==rate[*f]),
        "Position counters or fee terms changed across sessions");
    Ok(())
}

fn record_leg(test:&mut Test<'_>, snap:&Snapshot, label:&str, buckets:[u64;2], fill:&[Value])->Result<()> {
    mixed_cut(test,snap,label,buckets,fill)
}

pub(super) fn run(test:&mut Test<'_>,mode:&str)->Result<()> {
    let name=env::var("CTP_SIMNOW_INSTRUMENT")?;
    let (symbol,exchange,close)=path_target(&name)?;
    ensure!(close=="1","Only ordinary Close");
    test.symbol=symbol; test.exchange=exchange;
    let day=test.session["TradingDay"].clone();
    ensure!(day.as_str().is_some_and(valid_day),"Invalid day");
    let multiplier=prepare_contract(test)?;
    let rate=rates(test,46)?;
    ensure!(rate["CloseRatioByMoney"]!=rate["CloseTodayRatioByMoney"]
        || rate["CloseRatioByVolume"]!=rate["CloseTodayRatioByVolume"],"No fee discriminator");
    let (mut snap,mut epoch)=stable_snapshot(test,100,false)?;
    let (baseline,initial)=inventory_buckets(&snap.positions,symbol,exchange,&day,false)?;
    ensure!(snap.orders.iter().all(terminal),"Working orders present");
    let phase=match mode {"--m3-path-seed"=>"seed","--m3-path-resume"=>"resume","--m3-path-finish"=>"finish",_=>bail!("Invalid phase")};
    let source=match phase {
        "seed"=>{ensure!(initial==[0,0] && !snap.trades.iter().any(|r|same_target(test,r)),
            "Seed requires flat untraded target"); None},
        "resume"=>{ensure!(initial==[0,2] && !snap.trades.iter().any(|r|same_target(test,r)),
            "Resume requires two yesterday lots and no target trades");
            let (hash,events,marker)=read_source("--m3-path-seed",2)?;
            carry(test,&snap,&events,&marker)?;Some(hash)},
        _=>{let (hash,events,marker)=read_source("--m3-path-resume",4)?;
            continue_same_day(test,&snap,&events,&marker,&rate,multiplier)?;Some(hash)}
    };
    record_leg(test,&snap,"before",initial,&[])?;
    for order in &snap.orders {
        if let Some(r)=order["OrderRef"].as_str().and_then(|r|r.trim().parse::<u64>().ok()) {
            test.next_ref=test.next_ref.max(r);
        }
    }
    ensure!(test.collector.can_publish_execution(epoch),"Baseline changed");
    ensure!(test.md.subscribe_market_data(&[symbol])==0,"Quote subscription failed");
    let legs:&[(i32,bool,&str)]=match phase {
        "seed"=>&[(200,true,"seed1"),(240,true,"seed2")],
        "resume"=>&[(200,true,"open1"),(240,false,"close1"),(280,false,"close2"),(320,true,"open2")],
        _=>&[(360,false,"close3"),(400,false,"close4")],
    };
    let mut buckets=initial;
    for &(req,opening,label) in legs {
        let (reference,next,next_epoch)=leg_with_quote(test,req,opening,
            if opening {b'0' as i8} else {b'1' as i8},epoch,true)?;
        let (other,after)=inventory_buckets(&next.positions,symbol,exchange,&day,false)?;
        ensure!(other==baseline && if opening {after==[buckets[0]+1,buckets[1]]}
            else {after.iter().sum::<u64>()+1==buckets.iter().sum::<u64>()
                && after[0]<=buckets[0] && after[1]<=buckets[1]},
            "Unexpected physical change");
        let fill=fills(test,&snap,&next,&reference,if opening {"0"} else {"1"},&test.session)?;
        record_leg(test,&next,label,after,&fill)?;
        buckets=after; snap=next; epoch=next_epoch;
    }
    let last=rates(test,48)?;
    ensure!(rate==last && test.collector.can_publish_execution(epoch),"Fee or activity changed");
    let remaining=buckets.iter().sum::<u64>();
    ensure!(remaining==if phase=="finish" {0} else {2},"Unexpected final position");
    let terms:serde_json::Map<String,Value>=RATE_FIELDS.iter().map(|f|(f.to_string(),rate[*f].clone())).collect();
    test.collector.record(&json!({"kind":"m3_path_result","data":{
        "phase":phase,"instrument":symbol,"exchange":exchange,"trading_day":day,
        "source_sha256":source,"multiplier":multiplier,"rates":terms,"remaining":remaining,
        "target_flat":remaining==0,"non_target_preserved":true,
        "settlement_verified":false,"rate_effective_time":"UNPROVEN"}}))?;
    println!("M3 path {phase} completed: target remaining {remaining} simulated lots");
    Ok(())
}
