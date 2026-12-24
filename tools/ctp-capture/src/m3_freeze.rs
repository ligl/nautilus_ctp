//! Isolated native close reservation observation, not a production rule.
use super::*;

fn freeze_target(symbol: &str) -> Result<(&'static str,&'static str,&'static str)> {
    // Avoid the existing SHFE rb2701 reserves in this simulation account.
    if symbol=="rb2709" { Ok(("rb2709","SHFE","3")) } else { target(symbol) }
}

fn order_for<'a>(test: &Test<'_>, snapshot: &'a Snapshot, reference: &str, offset: &str) -> Result<&'a Value> {
    let rows: Vec<_>=snapshot.orders.iter().filter(|r|own_order(test,r,reference)).collect();
    let [row]=rows.as_slice() else { bail!("Passive close identity not unique"); };
    ensure!(row["Direction"]=="1" && row["CombOffsetFlag"]==offset
        && row["CombHedgeFlag"]=="1" && row["VolumeTotalOriginal"]==1
        && row["OrderSysID"].as_str().is_some_and(|s|!s.trim().is_empty()),
        "Passive close identity or scope mismatch");
    Ok(*row)
}

fn unchanged_except_order(test: &Test<'_>, before: &Snapshot, after: &Snapshot, reference: &str) -> Result<()> {
    ensure!(commission_trade_map(&before.trades)?==commission_trade_map(&after.trades)?,
        "Trade set changed; no further command");
    ensure!(!before.orders.iter().any(|r|own_order(test,r,reference))
        && unrelated_orders(&before.orders, |_|false)?
            == unrelated_orders(&after.orders,|r|own_order(test,r,reference))?,
        "Unrelated order set changed");
    Ok(())
}

// Permit the *observed* target close freeze for this diagnostic only.
// Validate scope and underlying positions independently; never normalize
// a native freeze in the captured facts or promote it to runtime capacity.
fn frozen_inventory(rows: &[Value], symbol: &str, exchange: &str, day: &Value)
    -> Result<(Vec<String>,u64,Value)> {
    let mut projected=rows.to_vec();
    let mut target_rows=Vec::new();
    for row in &mut projected {
        if row["InstrumentID"]==symbol && row["ExchangeID"]==exchange {
            let l=row["LongFrozen"].as_u64().context("Invalid LongFrozen")?;
            let s=row["ShortFrozen"].as_u64().context("Invalid ShortFrozen")?;
            target_rows.push(json!({"position":row["Position"],"today":row["TodayPosition"],
                "yd_field":row["YdPosition"],"position_date":row["PositionDate"],
                "direction":row["PosiDirection"],"hedge":row["HedgeFlag"],
                "long_frozen":l,"short_frozen":s,"frozen_commission":row["FrozenCommission"]}));
            // A zero-quantity row in another hedge/side/bucket is not
            // permission to overlook that scope's unrelated freeze.
            if row["PosiDirection"]=="2" && row["HedgeFlag"]=="1" && row["PositionDate"]=="1" {
                row["LongFrozen"]=json!(0);
                row["ShortFrozen"]=json!(0);
            }

        }
    }
    let (other,qty)=inventory(&projected,symbol,exchange,day)?;
    Ok((other,qty,json!(target_rows)))
}

fn record_cut(test: &mut Test<'_>, snapshot: &Snapshot, label: &str, rows: Value,
    order: Option<&Value>) -> Result<()> {
    let fee=account_fee(snapshot,&test.session["TradingDay"])?;
    let order=order.map(|r|json!({"status":r["OrderStatus"],"submit_status":r["OrderSubmitStatus"],
        "quantity":r["VolumeTotalOriginal"],"traded":r["VolumeTraded"],"leaves":r["VolumeTotal"],
        "offset":r["CombOffsetFlag"],"direction":r["Direction"]}));
    test.collector.record(&json!({"kind":"m3_freeze_cut","data":{"label":label,
        "positions":rows,"order":order,"account_commission":fee}}))
}

pub(super) fn run(test: &mut Test<'_>) -> Result<()> {
    let name=env::var("CTP_SIMNOW_INSTRUMENT")?;
    let (symbol,exchange,offset)=freeze_target(&name)?;
    test.symbol=symbol;
    test.exchange=exchange;
    let day=test.session["TradingDay"].clone();
    let _multiplier=prepare_contract(test)?;
    let (before,epoch)=stable_snapshot(test,100,false)?;
    let (baseline,qty)=inventory(&before.positions,symbol,exchange,&day)?;
    ensure!(qty==0 && before.orders.iter().all(terminal),"Freeze trial requires flat target and no working orders");
    for order in &before.orders {
        if let Some(reference)=order["OrderRef"].as_str().and_then(|r|r.trim().parse::<u64>().ok()) {
            test.next_ref=test.next_ref.max(reference);
        }
    }
    ensure!(test.collector.can_publish_execution(epoch),"Baseline changed");
    ensure!(test.md.subscribe_market_data(&[symbol])==0,"Quote subscription failed");
    // Check a usable passive price before opening; this is not a promise
    // that the order will remain working later.
    let quote=test.quote()?;
    ensure!(price(&quote,"UpperLimitPrice")?>price(&quote,"AskPrice1")?
        && price(&quote,"AskPrice1")?>=price(&quote,"BidPrice1")?,
        "No distinguishable passive close price; no orders submitted");
    let (open_ref,opened,epoch)=leg(test,200,true,b'0' as i8,epoch)?;
    let (other,qty,rows)=frozen_inventory(&opened.positions,symbol,exchange,&day)?;
    ensure!(other==baseline && qty==1 && inventory(&opened.positions,symbol,exchange,&day)?.1==1,
        "Opening inventory not proven");
    let _=fills(test,&before,&opened,&open_ref,"0",&test.session)?;
    record_cut(test,&opened,"before_passive",rows,None)?;
    let quote=test.quote()?;
    let limit=price(&quote,"UpperLimitPrice")?;
    ensure!(limit>price(&quote,"AskPrice1")? && limit>price(&quote,"BidPrice1")?
        && limit>=price(&quote,"LowerLimitPrice")?,
        "No passive price; inspect simulation lot");
    ensure!(test.collector.can_publish_execution(epoch),"Activity before passive close");
    let reference=test.submit_quantity(240,b'1' as i8,offset.as_bytes()[0] as i8,limit,1)?;
    test.wait_order(&reference,false)?;
    let (working,epoch)=stable_snapshot(test,242,true)?;
    let row=order_for(test,&working,&reference,offset)?.clone();
    let (other,qty,rows)=frozen_inventory(&working.positions,symbol,exchange,&day)?;
    ensure!(other==baseline,"Non-target inventory changed");
    if terminal(&row) {
        // A passive order can execute. Record a valid filled result only;
        // never submit a second close to manufacture a working sample.
        ensure!(qty==0 && inventory(&working.positions,symbol,exchange,&day)?.1==0,
            "Passive terminal state ambiguous; no retry");
        let _=fills(test,&opened,&working,&reference,"1",&test.session)?;
        record_cut(test,&working,"passive_filled",rows,Some(&row))?;
        test.collector.record(&json!({"kind":"m3_freeze_result","data":{"instrument":symbol,
            "exchange":exchange,"trading_day":day,"status":"NO_WORKING_SAMPLE",
            "target_flat":true,"non_target_preserved":true}}))?;
        return Ok(());
    }
    unchanged_except_order(test,&opened,&working,&reference)?;
    ensure!(qty==1 && row["OrderStatus"]=="3" && row["VolumeTraded"]==0
        && row["VolumeTotal"]==1 && working.orders.iter().filter(|r|!terminal(r)).count()==1,
        "Passive close not uniquely working; no further command");
    record_cut(test,&working,"working",rows,Some(&row))?;
    // Mismatched native freeze values remain observations; do not leave a
    // known own working order just because they differ from the candidate.
    ensure!(test.collector.can_publish_execution(epoch),"Working cut changed; inspect account");
    test.cancel(241,&reference,Some(&row))?;
    let (released,epoch)=stable_snapshot(test,247,true)?;
    let terminal_row=order_for(test,&released,&reference,offset)?;
    let (other,qty,rows)=frozen_inventory(&released.positions,symbol,exchange,&day)?;
    ensure!(other==baseline && released.orders.iter().all(terminal),"Unexpected post-cancel state");
    if terminal_row["OrderStatus"]=="0" {
        ensure!(qty==0 && inventory(&released.positions,symbol,exchange,&day)?.1==0,
            "Cancel raced with execution; inventory ambiguous");
        let _=fills(test,&opened,&released,&reference,"1",&test.session)?;
        record_cut(test,&released,"filled_during_cancel",rows,Some(terminal_row))?;
        test.collector.record(&json!({"kind":"m3_freeze_result","data":{"instrument":symbol,
            "exchange":exchange,"trading_day":day,"status":"WORKING_THEN_FILLED",
            "target_flat":true,"non_target_preserved":true}}))?;
        return Ok(());
    }
    unchanged_except_order(test,&opened,&released,&reference)?;
    // Preserve the actual post-cancel fields even if release is incomplete.
    record_cut(test,&released,"released",rows,Some(terminal_row))?;
    ensure!(terminal_row["OrderStatus"]=="5" && terminal_row["VolumeTraded"]==0
        && qty==1 && inventory(&released.positions,symbol,exchange,&day)?.1==1,
        "Cancellation or release not established; inspect simulation lot");
    let (close_ref,finished,epoch)=leg(test,280,false,offset.as_bytes()[0] as i8,epoch)?;
    let (other,qty,rows)=frozen_inventory(&finished.positions,symbol,exchange,&day)?;
    ensure!(other==baseline && qty==0 && inventory(&finished.positions,symbol,exchange,&day)?.1==0,
        "Final inventory not restored");
    let _=fills(test,&released,&finished,&close_ref,"1",&test.session)?;
    ensure!(test.collector.can_publish_execution(epoch),"Final cut changed");
    record_cut(test,&finished,"closed",rows,None)?;
    test.collector.record(&json!({"kind":"m3_freeze_result","data":{"instrument":symbol,
        "exchange":exchange,"trading_day":day,"status":"WORKING_CANCEL_RELEASE_OBSERVED",
        "target_flat":true,"non_target_preserved":true}}))?;
    Ok(())
}

#[cfg(test)]
#[test]
fn freeze_observation_does_not_replace_raw_facts() {
    let day=json!("20261211");
    let row=json!({"account_alias":"A","identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"},
        "TradingDay":day,"InstrumentID":"m2701","ExchangeID":"DCE","InvestUnitID":"",
        "LongFrozen":0,"ShortFrozen":1,"CombPosition":0,"TasPosition":0,"PosiDirection":"2",
        "HedgeFlag":"1","PositionDate":"1","Position":1,"TodayPosition":1,"YdPosition":0});
    let (_,qty,obs)=frozen_inventory(std::slice::from_ref(&row),"m2701","DCE",&day).unwrap();
    assert_eq!(qty,1);
    assert_eq!(obs[0]["short_frozen"],1);
    assert!(inventory(std::slice::from_ref(&row),"m2701","DCE",&day).is_err());
    assert!(frozen_inventory(&[row],"MA701","CZCE",&day).is_err());
    assert_eq!(freeze_target("rb2709").unwrap(),("rb2709","SHFE","3"));
}
