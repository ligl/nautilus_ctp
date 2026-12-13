//! Isolated one-lot pure-today commission discriminator. Not a production execution path.
use super::*;

const RATE_FIELDS: [&str; 6] = ["OpenRatioByMoney", "OpenRatioByVolume",
    "CloseRatioByMoney", "CloseRatioByVolume", "CloseTodayRatioByMoney", "CloseTodayRatioByVolume"];

fn target(symbol: &str) -> Result<(&'static str, &'static str, &'static str)> {
    Ok(match symbol {
        "sc2701" => ("sc2701", "INE", "3"),
        "m2701" => ("m2701", "DCE", "1"),
        "MA701" => ("MA701", "CZCE", "1"),
        "IF2701" => ("IF2701", "CFFEX", "1"),
        "ps2701" => ("ps2701", "GFEX", "1"),
        _ => bail!("Unsupported M3 target"),
    })
}

fn identity(row: &Value) -> bool {
    row["account_alias"] == "A"
        && row["identity_evidence"]["broker"] == "MATCH"
        && row["identity_evidence"]["subject_vs_login_user"] == "MATCH"
}

// Target must start completely flat, including the opposite side and other
// hedge buckets. Other instruments are never sent orders. Preserve their
// actual quantities, not mark-dependent economics or zero-row artifacts.
fn inventory(rows: &[Value], symbol: &str, exchange: &str, day: &Value)
    -> Result<(Vec<String>, u64)> {
    let mut other = Vec::new();
    let mut keys = HashSet::new();
    let mut today = 0;
    for row in rows {
        ensure!(identity(row) && row["TradingDay"] == *day
            && row["InvestUnitID"] == "" && row["LongFrozen"] == 0 && row["ShortFrozen"] == 0
            && row["CombPosition"] == 0 && row["TasPosition"] == 0,
            "Unproven or frozen position scope");
        let qty = row["Position"].as_u64().context("Invalid position")?;
        let td = row["TodayPosition"].as_u64().context("Invalid TodayPosition")?;
        ensure!(td <= qty, "Today quantity exceeds position");
        if qty == 0 { continue; }
        let name = row["InstrumentID"].as_str().filter(|s| !s.is_empty()).context("Missing instrument")?;
        let venue = row["ExchangeID"].as_str().filter(|s| !s.is_empty()).context("Missing exchange")?;
        ensure!(matches!(row["PosiDirection"].as_str(), Some("2" | "3"))
            && matches!(row["PositionDate"].as_str(), Some("1" | "2"))
            && row["HedgeFlag"].as_str().is_some_and(|s| !s.is_empty())
            && row["YdPosition"].as_u64().is_some(), "Unproven position bucket");
        let key = serde_json::to_string(&json!([venue,name,row["PosiDirection"],row["PositionDate"],row["HedgeFlag"]]))?;
        ensure!(keys.insert(key.clone()), "Duplicate position bucket");
        if name == symbol && venue == exchange {
            ensure!(row["PosiDirection"] == "2" && row["HedgeFlag"] == "1"
                && row["PositionDate"] == "1" && qty == td && row["YdPosition"] == 0
                && today == 0, "Target inventory is not pure today speculative long");
            today = qty;
        } else {
            other.push(serde_json::to_string(&json!([key,qty,td,row["YdPosition"]]))?);
        }
    }
    other.sort_unstable();
    Ok((other,today))
}

// A post-command cut can race with the command's own delayed private
// callbacks. Discard the entire dirty cut and query again with fresh IDs;
// never replay an insert/cancel or consume a dirty position/fee observation.
// The pre-command baseline has no such owned activity and stays fail-closed.
fn stable_snapshot(test: &mut Test<'_>, id: i32, after_command: bool) -> Result<(Snapshot,u64)> {
    let attempts = if after_command { 3 } else { 1 };
    for attempt in 0..attempts {
        let base = if attempt == 0 { id } else { 10_000 + id * 10 + attempt * 5 };
        let epoch = test.collector.execution_epoch();
        let result = test.complete_snapshot(base, |_| Ok(()))?;
        if test.collector.can_publish_execution(epoch) {
            test.collector.record(&json!({"kind":"m3_stable_cut","request_id":base,
                "data":{"logical_base":id,"attempt":attempt+1,"execution_epoch":epoch}}))?;
            return Ok((result,epoch));
        }
        ensure!(!test.collector.failed.load(std::sync::atomic::Ordering::Acquire),
            "Callback queue failure; do not retry");
        test.collector.record(&json!({"kind":"m3_discarded_cut","request_id":base,
            "data":{"logical_base":id,"attempt":attempt+1,"start_epoch":epoch,
                "observed_epoch":test.collector.execution_epoch()}}))?;
    }
    bail!("Execution activity prevented a stable query cut; inspect simulated account")
}

fn account_fee(snapshot: &Snapshot, day: &Value) -> Result<Value> {
    let rows: Vec<_> = snapshot.accounts.iter().filter(|r| r["CurrencyID"] == "CNY").collect();
    ensure!(matches!(rows.as_slice(), [r] if identity(r) && r["TradingDay"] == *day),
        "Expected one CNY account observation");
    let fee = rows[0]["Commission"].as_str().context("Missing account Commission")?;
    ensure!(fee.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0), "Invalid Commission");
    Ok(json!(fee))
}

fn rates(test: &mut Test<'_>, id: i32) -> Result<Value> {
    let mut req = CThostFtdcQryInstrumentCommissionRateField::default();
    put(&mut req.BrokerID, &test.login.broker, "BrokerID")?;
    put(&mut req.InvestorID, &test.login.user, "InvestorID")?;
    put(&mut req.InstrumentID, test.symbol, "InstrumentID")?;
    put(&mut req.ExchangeID, test.exchange, "ExchangeID")?;
    // Existing SDK probe query pacing, not an execution synchronization barrier.
    std::thread::sleep(Duration::from_millis(1100));
    let code = test.trader.api.req_qry_instrument_commission_rate(&mut req, id);
    let rows = test.query_rows("commission_rate", id, code)?;
    ensure!(matches!(rows.as_slice(), [r] if identity(r) && r["InstrumentID"] == test.symbol
        && (r["ExchangeID"] == "" || r["ExchangeID"] == test.exchange)
        && matches!(r["BizType"].as_str(), Some("" | "1"))
        && r["InvestorRange"] == "3" && r["InvestUnitID"] == ""),
        "Expected one exact scoped fee row");
    let row = &rows[0];
    for field in RATE_FIELDS {
        ensure!(row[field].as_str().and_then(|s| s.parse::<f64>().ok())
            .is_some_and(|v| v.is_finite() && v >= 0.0), "Invalid fee term");
    }
    Ok(row.clone())
}

fn order_in_session(test: &Test<'_>, row: &Value, reference: &str, session: &Value) -> bool {
    identity(row) && symbol_ref(row, test.symbol, reference)
        && row["ExchangeID"] == test.exchange && row["TradingDay"] == session["TradingDay"]
        && row["FrontID"] == session["FrontID"] && row["SessionID"] == session["SessionID"]
        && row["InvestUnitID"] == ""
}

fn own_order(test: &Test<'_>, row: &Value, reference: &str) -> bool {
    order_in_session(test, row, reference, &test.session)
}

fn unrelated_orders(rows: &[Value], mut exclude: impl FnMut(&Value) -> bool) -> Result<Vec<String>> {
    let mut observations = Vec::new();
    for row in rows {
        if !exclude(row) {
            observations.push(serde_json::to_string(row)?);
        }
    }
    observations.sort_unstable();
    Ok(observations)
}

// Confirm terminal order and all added trades are attributable to this one
// native command. Preserve actual offset; do not assume requested offset is
// the fee allocation returned by the exchange.
fn fills(test: &Test<'_>, previous: &Snapshot, current: &Snapshot,
    reference: &str, direction: &str, session: &Value) -> Result<Vec<Value>> {
    let old = commission_trade_map(&previous.trades)?;
    let new = commission_trade_map(&current.trades)?;
    ensure!(old.iter().all(|(k,v)| new.get(k) == Some(v)), "Previous trade facts changed");
    ensure!(current.orders.iter().all(terminal), "Active order remains");
    // An otherwise quiet retry is not permission to ignore unrelated orders.
    // Compare all queried non-command order rows, including terminal orders.
    ensure!(!previous.orders.iter().any(|r| order_in_session(test,r,reference,session)),
        "Current command identity already existed");
    let old_orders = unrelated_orders(&previous.orders, |_| false)?;
    let current_orders = unrelated_orders(&current.orders, |r| order_in_session(test,r,reference,session))?;
    ensure!(old_orders == current_orders, "Unrelated order facts changed");
    let matching: Vec<_> = current.orders.iter().filter(|r| order_in_session(test,r,reference,session)).collect();
    ensure!(matching.len() == 1 && matching[0]["VolumeTotalOriginal"] == 1
        && matching[0]["VolumeTraded"] == 1 && matching[0]["OrderStatus"] == "0",
        "One-lot fill not established by terminal order");
    let sys = matching[0]["OrderSysID"].as_str().map(str::trim).filter(|s| !s.is_empty())
        .context("Missing OrderSysID")?;
    let mut observations = Vec::new();
    for (key, row) in new {
        if old.contains_key(&key) { continue; }
        ensure!(identity(row) && symbol_ref(row,test.symbol,reference) && row["ExchangeID"] == test.exchange
            && row["TradingDay"] == session["TradingDay"] && row["InvestUnitID"] == ""
            && row["OrderSysID"].as_str().map(str::trim) == Some(sys)
            && row["HedgeFlag"] == "1" && row["Direction"] == direction && row["Volume"] == 1
            && if direction == "0" { row["OffsetFlag"] == "0" }
               else { matches!(row["OffsetFlag"].as_str(), Some("1" | "3" | "4")) },
            "Unrelated or unproven native fill");
        let _ = price(row,"Price")?;
        observations.push(json!({"price":row["Price"],"quantity":row["Volume"],"offset":row["OffsetFlag"]}));
    }
    ensure!(observations.len() == 1, "Expected exactly one one-lot fill");
    Ok(observations)
}

fn leg(test: &mut Test<'_>, id: i32, opening: bool, offset: i8, epoch: u64) -> Result<(String,Snapshot,u64)> {
    let quote = test.quote()?;
    let limit = price(&quote, if opening {"AskPrice1"} else {"BidPrice1"})?;
    ensure!(limit >= price(&quote,"LowerLimitPrice")? && limit <= price(&quote,"UpperLimitPrice")?,
        "Quote outside price limits");
    ensure!(test.collector.can_publish_execution(epoch), "Execution changed since baseline");
    // Exact displayed opposite best price, not a guessed tick or aggressive
    // price increment. No repeat or market order if this doesn't fill.
    let reference = test.submit_quantity(id, if opening {b'0' as i8} else {b'1' as i8}, offset, limit, 1)?;
    let _callback = test.wait_order(&reference,true);
    let (mut snapshot,mut cut_epoch) = stable_snapshot(test,id+2,true)?;
    let active: Vec<_> = snapshot.orders.iter().filter(|r| !terminal(r)).collect();
    if !active.is_empty() {
        ensure!(matches!(active.as_slice(), [r] if own_order(test,r,&reference)),
            "Refusing to cancel unrelated order");
        let row = (*active[0]).clone();
        // The accepted query base may differ after a discarded cut. Do not
        // relabel the original dirty snapshot as a working observation.
        test.collector.record(&json!({"kind":"m3_working_cut","request_id":id,
            "data":{"opening":opening,"logical_snapshot_base":id+2,"execution_epoch":cut_epoch}}))?;
        ensure!(test.collector.can_publish_execution(cut_epoch), "Working cut changed before cancellation; inspect account");
        test.cancel(id+1,&reference,Some(&row))?;
        (snapshot,cut_epoch) = stable_snapshot(test,id+7,true)?;
    }
    Ok((reference,snapshot,cut_epoch))
}

// Recovery of an interrupted research trial only. The old cut at base
// 202 was rejected; never use it for quantities or Commission. Reuse only
// the locally quiet pre-command cut, original intent and private trade.
struct ResumeProof {
    hash: String,
    fills: Vec<Value>,
    fee_before: Value,
}

fn recorded_rows(events: &[Value], kind: &str, id: i32) -> Result<Vec<Value>> {
    let group: Vec<_> = events.iter().filter(|e| e["kind"] == kind && e["request_id"] == id).collect();
    ensure!(!group.is_empty() && group.iter().all(|e| e["domain"] == "Trader"
        && e["connection"] == "primary" && (e["error_id"].is_null() || e["error_id"] == 0))
        && group.last().is_some_and(|e| e["is_last"] == true)
        && group.iter().filter(|e| e["is_last"] == true).count() == 1,
        "Prior query incomplete");
    Ok(group.into_iter().filter(|e| !e["data"].is_null()).map(|e| e["data"].clone()).collect())
}

fn resume_open(test: &Test<'_>, current: &Snapshot, rate: &Value, multiplier: u64,
    path: &Path) -> Result<ResumeProof> {
    let expected = env::var("CTP_CAPTURE_M3_RESUME_SHA256").context("Missing prior capture hash")?;
    let raw = fs::read(path.join("events.jsonl"))?;
    let hash = format!("{:x}", Sha256::digest(&raw));
    ensure!(hash == expected, "Prior capture hash mismatch");
    let summary: Value = serde_json::from_slice(&fs::read(path.join("summary.json"))?)?;
    let events: Vec<Value> = std::str::from_utf8(&raw)?.lines()
        .map(serde_json::from_str).collect::<std::result::Result<_,_>>()?;
    ensure!(summary["environment"] == "simnow" && summary["sdk_version"] == "6.7.13"
        && summary["binding_revision"] == REVISION && summary["mode"] == "--m3-commission-test"
        && summary["status"] == "FAIL" && summary["orders_submitted"] == 1
        && summary["settlement_confirmed"] == true && summary["event_count"] == events.len()
        && summary["md_api_version"].as_str().is_some_and(is_6713_version)
        && summary["trader_api_version"].as_str().is_some_and(is_6713_version)
        && !events.iter().any(|e| e["kind"] == "test_cancel" || e["kind"] == "m3_fee_observation"
            || e["kind"] == "m3_resumed_open" || e["kind"] == "front_disconnected"
            || e["error_id"].as_i64().is_some_and(|n| n != 0)),
        "Prior capture is not an interrupted one-open trial");
    let inserts: Vec<_> = events.iter().enumerate().filter(|(_,e)| e["kind"] == "test_insert").collect();
    ensure!(inserts.len() == 1 && inserts[0].1["request_id"] == 200, "Prior insert is not unique");
    let (insert_idx, event) = inserts[0];
    let intent = &event["data"];
    let reference = intent["OrderRef"].as_str().filter(|v| !v.is_empty()).context("Missing prior OrderRef")?;
    let day = &test.session["TradingDay"];
    ensure!(intent["InstrumentID"] == test.symbol && intent["ExchangeID"] == test.exchange
        && intent["TradingDay"] == *day && intent["Direction"] == "0"
        && intent["CombOffsetFlag"] == "0" && intent["VolumeTotalOriginal"] == 1
        && intent["FrontID"].is_i64() && intent["SessionID"].is_i64(),
        "Prior intent does not match current day and target");
    let before_events = &events[..insert_idx];
    let begin: Vec<_> = before_events.iter().enumerate().filter(|(_,e)|
        e["kind"] == "test_query_cut_begin" && e["request_id"] == 100).collect();
    let end: Vec<_> = before_events.iter().enumerate().filter(|(_,e)|
        e["kind"] == "test_query_cut_end" && e["request_id"] == 100).collect();
    ensure!(begin.len() == 1 && end.len() == 1 && begin[0].0 < end[0].0
        && end[0].1["data"]["same_session"] == true
        && end[0].1["data"]["epoch_unchanged"] == true
        && end[0].1["data"]["queue_and_epoch_valid"] == true
        && [begin[0].1,end[0].1].iter().all(|e| e["data"]["trading_day"] == *day
            && e["data"]["front_id"] == intent["FrontID"]
            && e["data"]["session_id"] == intent["SessionID"]),
        "Prior pre-command cut was not stable");
    let cut = &before_events[begin[0].0+1..end[0].0];
    ensure!(!cut.iter().any(|e| matches!(e["kind"].as_str(), Some("order_update" | "trade_update"))),
        "Prior pre-command cut contained private activity");
    let prior = Snapshot {
        positions: recorded_rows(cut,"position",100)?,
        details: recorded_rows(cut,"position_detail",101)?,
        orders: recorded_rows(cut,"order",102)?,
        trades: recorded_rows(cut,"trade",103)?,
        accounts: recorded_rows(cut,"account",104)?,
    };
    let prior_rates = recorded_rows(before_events,"commission_rate",46)?;
    let prior_instrument = recorded_rows(before_events,"instrument",45)?;
    ensure!(matches!(prior_rates.as_slice(), [r] if r == rate)
        && prior_instrument.iter().filter(|r| r["InstrumentID"] == test.symbol
            && r["ExchangeID"] == test.exchange && r["VolumeMultiple"] == multiplier).count() == 1,
        "Prior fee/contract facts differ");
    let (baseline,qty) = inventory(&prior.positions,test.symbol,test.exchange,day)?;
    let (actual,current_qty) = inventory(&current.positions,test.symbol,test.exchange,day)?;
    ensure!(qty == 0 && current_qty == 1 && baseline == actual && prior.orders.iter().all(terminal),
        "Prior and current inventory cannot be reconciled");
    let proven = fills(test,&prior,current,reference,"0",intent)?;
    let previous_trades = commission_trade_map(&prior.trades)?;
    let current_trades = commission_trade_map(&current.trades)?;
    let added: Vec<_> = current_trades.iter().filter(|(k,_)| !previous_trades.contains_key(*k)).collect();
    let private: Vec<_> = events[insert_idx+1..].iter().filter(|e| e["kind"] == "trade_update"
        && e["domain"] == "Trader" && e["connection"] == "primary").collect();
    ensure!(added.len() == 1 && private.len() == 1 && identity(&private[0]["data"])
        && ["TradingDay","ExchangeID","InstrumentID","TradeID","OrderSysID","OrderRef",
            "Direction","OffsetFlag","HedgeFlag","Volume","Price","InvestUnitID"]
            .iter().all(|k| private[0]["data"][*k] == added[0].1[*k]),
        "Prior private trade does not match the fresh query");
    Ok(ResumeProof { hash, fills: proven, fee_before: account_fee(&prior,day)? })
}

pub(super) fn run(test: &mut Test<'_>) -> Result<()> {
    let symbol = env::var("CTP_SIMNOW_INSTRUMENT")?;
    let (symbol,exchange,close) = target(&symbol)?;
    test.symbol = symbol;
    test.exchange = exchange;
    let day = test.session["TradingDay"].clone();
    let mut req = CThostFtdcQryInstrumentField::default();
    put(&mut req.InstrumentID,symbol,"InstrumentID")?;
    put(&mut req.ExchangeID,exchange,"ExchangeID")?;
    std::thread::sleep(Duration::from_millis(1100));
    let code = test.trader.api.req_qry_instrument(&mut req,45);
    let rows = test.query_rows("instrument",45,code)?;
    let selected: Vec<_> = rows.iter().filter(|r| r["InstrumentID"] == symbol && r["ExchangeID"] == exchange).collect();
    ensure!(matches!(selected.as_slice(), [r] if r["ProductClass"] == "1"
        && r["MinLimitOrderVolume"] == 1 && r["MaxLimitOrderVolume"].as_i64().is_some_and(|v|v>=1)),
        "One-lot limit order not supported by exact definition");
    let multiplier = selected[0]["VolumeMultiple"].as_u64().filter(|v|*v>0).context("Invalid multiplier")?;
    let first_rate = rates(test,46)?;
    ensure!(first_rate["CloseRatioByMoney"] != first_rate["CloseTodayRatioByMoney"]
        || first_rate["CloseRatioByVolume"] != first_rate["CloseTodayRatioByVolume"],
        "Current fee terms do not discriminate close tiers; no orders submitted");
    let (before,epoch) = stable_snapshot(test,100,false)?;
    let (baseline,qty) = inventory(&before.positions,symbol,exchange,&day)?;
    ensure!(before.orders.iter().all(terminal), "Account has active orders");
    for order in &before.orders {
        if let Some(reference) = order["OrderRef"].as_str().and_then(|v|v.trim().parse::<u64>().ok()) {
            test.next_ref = test.next_ref.max(reference);
        }
    }
    // Resume only the explicitly supplied, hash-bound failed opening. In
    // normal mode the original target-flat gate is unchanged.
    let resume = env::var_os("CTP_CAPTURE_M3_RESUME_DCE");
    let (opened,epoch,open_fills,fee_before) = if let Some(path) = resume {
        ensure!(symbol == "m2701" && qty == 1, "Resume requires exactly one target today lot");
        let proof = resume_open(test,&before,&first_rate,multiplier,Path::new(&path))?;
        ensure!(test.collector.can_publish_execution(epoch), "Recovery cut changed; no command");
        test.collector.record(&json!({"kind":"m3_resumed_open","data":{
            "prior_events_sha256":proof.hash,"instrument":symbol,"trading_day":day,
            "open_fills":proof.fills,"prior_baseline_verified":true}}))?;
        ensure!(test.md.subscribe_market_data(&[symbol]) == 0, "Quote subscription failed");
        (before,epoch,proof.fills,proof.fee_before)
    } else {
        ensure!(qty == 0, "Target must be flat");
        let fee_before = account_fee(&before,&day)?;
        ensure!(test.collector.can_publish_execution(epoch), "Baseline changed before subscription");
        ensure!(test.md.subscribe_market_data(&[symbol]) == 0, "Quote subscription failed");
        let (open_ref,opened,epoch) = leg(test,200,true,b'0' as i8,epoch)?;
        let (other,qty) = inventory(&opened.positions,symbol,exchange,&day)?;
        ensure!(other == baseline && qty == 1, "Opening inventory not proven; inspect simulated account");
        let open_fills = fills(test,&before,&opened,&open_ref,"0",&test.session)?;
        (opened,epoch,open_fills,fee_before)
    };
    let fee_open = account_fee(&opened,&day)?;
    let (close_ref,finished,epoch) = leg(test,240,false,close.as_bytes()[0] as i8,epoch)?;
    let (other,qty) = inventory(&finished.positions,symbol,exchange,&day)?;
    ensure!(other == baseline && qty == 0, "Baseline not restored; inspect simulated account");
    let close_fills = fills(test,&opened,&finished,&close_ref,"1",&test.session)?;
    let fee_close = account_fee(&finished,&day)?;
    let last_rate = rates(test,48)?;
    ensure!(first_rate == last_rate && test.collector.can_publish_execution(epoch),
        "Fee observations changed or callback failure");
    let terms: serde_json::Map<String,Value> = RATE_FIELDS.iter()
        .map(|field| (field.to_string(), first_rate[*field].clone())).collect();
    test.collector.record(&json!({"kind":"m3_fee_observation","data":{
        "instrument":symbol,"exchange":exchange,"trading_day":day,"multiplier":multiplier,
        "requested_close_offset":close,"open_fills":open_fills,"close_fills":close_fills,
        "rates":terms,"account_commission_before":fee_before,"account_commission_open":fee_open,
        "account_commission_close":fee_close,"baseline_restored":true,
        "rate_effective_time":"UNPROVEN","settlement_verified":false}}))?;
    println!("M3 pure-today trial complete; baseline restored");
    Ok(())
}

#[cfg(test)]
#[test]
fn target_and_inventory_guards() {
    assert_eq!(target("IF2701").unwrap(),("IF2701","CFFEX","1"));
    assert_eq!(target("sc2701").unwrap().2,"3");
    assert_eq!(target("ps2701").unwrap(),("ps2701","GFEX","1"));
    assert!(target("lc2701").is_err());
    assert!(target("rb2701").is_err());
    let day = json!("20261211");
    let row = json!({"account_alias":"A","identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"},
        "TradingDay":day,"InstrumentID":"m2701","ExchangeID":"DCE","InvestUnitID":"",
        "LongFrozen":0,"ShortFrozen":0,"CombPosition":0,"TasPosition":0,"PosiDirection":"2",
        "HedgeFlag":"1","PositionDate":"1","Position":1,"TodayPosition":1,"YdPosition":0});
    assert_eq!(inventory(&[row.clone()],"m2701","DCE",&day).unwrap().1,1);
    let mut old = row.clone();
    old["TodayPosition"] = json!(0);
    assert!(inventory(&[old],"m2701","DCE",&day).is_err());
    let mut frozen = row;
    frozen["ShortFrozen"] = json!(1);
    assert!(inventory(&[frozen],"m2701","DCE",&day).is_err());
}

#[cfg(test)]
#[test]
fn unrelated_order_comparison_preserves_multiplicity() {
    let a = json!({"OrderRef":"1","OrderStatus":"0"});
    let b = json!({"OrderRef":"2","OrderStatus":"5"});
    let own = json!({"OrderRef":"3","OrderStatus":"0"});
    let old = unrelated_orders(&[a.clone(),b.clone()], |_| false).unwrap();
    assert_eq!(old, unrelated_orders(&[b.clone(),own.clone(),a.clone()], |r| r["OrderRef"]=="3").unwrap());
    assert_ne!(old, unrelated_orders(&[a.clone(),b.clone(),b], |_| false).unwrap());
    assert_ne!(old, unrelated_orders(&[a,own], |r| r["OrderRef"]=="3").unwrap());
}
