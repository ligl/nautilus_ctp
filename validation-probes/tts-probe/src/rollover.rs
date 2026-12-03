//! One-lot carry with a durable opening identity and an inventory gate on the new day.
use super::*;

pub(super) fn directory() -> Result<PathBuf> {
    let path = PathBuf::from(env::var_os("CTP_CARRY_DIR").context("Missing CTP_CARRY_DIR")?);
    ensure!(
        path.is_dir(),
        "Create the private carry directory before running the experiment"
    );
    Ok(path)
}

fn read(dir: &Path, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(dir.join(name))?)?)
}

fn has_no_orders(snapshot: &Snapshot) -> bool {
    snapshot.orders.iter().all(terminal)
}

fn live_detail<'a>(
    snapshot: &'a Snapshot,
    opening_day: &Value,
    trade: &Value,
) -> Result<&'a Value> {
    let live: Vec<_> = snapshot
        .details
        .iter()
        .filter(|row| row["Volume"] != 0)
        .collect();
    let [detail] = live.as_slice() else {
        bail!("Expected exactly one active carried position detail");
    };
    ensure!(
        detail["InstrumentID"] == SYMBOL
            && detail["ExchangeID"] == EXCHANGE
            && detail["OpenDate"] == *opening_day
            && detail["TradeID"] == *trade
            && detail["Direction"] == "0"
            && detail["HedgeFlag"] == "1"
            && detail["Volume"] == 1
            && detail["CloseVolume"] == 0,
        "Opening detail does not match the carry checkpoint"
    );
    Ok(detail)
}

fn one_lot<'a>(snapshot: &'a Snapshot, day: &Value, prior: bool, frozen: u64) -> Result<&'a Value> {
    let live: Vec<_> = snapshot
        .positions
        .iter()
        .filter(|row| row["Position"] != 0)
        .collect();
    let [row] = live.as_slice() else {
        bail!("Expected exactly one position bucket for the carried lot");
    };
    ensure!(
        row["InstrumentID"] == SYMBOL
            && row["ExchangeID"] == EXCHANGE
            && row["TradingDay"] == *day
            && row["PosiDirection"] == "2"
            && row["HedgeFlag"] == "1"
            && row["PositionDate"] == if prior { "2" } else { "1" }
            && row["TodayPosition"] == u64::from(!prior)
            && row["Position"] == 1
            && row["ShortFrozen"] == frozen
            && snapshot.positions.iter().all(|r| r["LongFrozen"] == 0),
        "Reported carry bucket or freeze disagrees with the checkpoint"
    );
    Ok(row)
}

fn clean_flat(snapshot: &Snapshot) -> bool {
    has_no_orders(snapshot)
        && snapshot
            .positions
            .iter()
            .all(|row| row["Position"] == 0 && row["ShortFrozen"] == 0 && row["LongFrozen"] == 0)
        && snapshot.details.iter().all(|row| row["Volume"] == 0)
}

fn carry_offset_reported(raw: &Value) -> bool {
    raw == "4" || cfg!(feature = "tts") && raw == "1"
}

fn carry_close_fill<'a>(snapshot: &'a Snapshot, reference: &str, day: &str) -> Result<&'a Value> {
    let orders: Vec<_> = snapshot
        .orders
        .iter()
        .filter(|r| same_ref(r, reference))
        .collect();
    let [order] = orders.as_slice() else {
        bail!("No unique original carry close order");
    };
    let system = order["OrderSysID"]
        .as_str()
        .context("Missing original system order ID")?;
    ensure!(
        !system.trim().is_empty()
            && order["OrderStatus"] == "0"
            && order["VolumeTraded"] == 1
            && order["TradingDay"] == day
            && carry_offset_reported(&order["CombOffsetFlag"]),
        "Carry order is not a confirmed filled close"
    );
    let trades: Vec<_> = snapshot
        .trades
        .iter()
        .filter(|r| same_ref(r, reference) && r["OrderSysID"] == system)
        .collect();
    let [trade] = trades.as_slice() else {
        bail!("No unique original carry close fill");
    };
    ensure!(
        trade["ExchangeID"] == EXCHANGE
            && trade["InstrumentID"] == SYMBOL
            && trade["TradingDay"] == day
            && trade["Direction"] == "1"
            && trade["Volume"] == 1
            && trade["OffsetFlag"] == order["CombOffsetFlag"]
            && carry_offset_reported(&trade["OffsetFlag"]),
        "A different trade matched the carry close"
    );
    Ok(trade)
}

pub(super) fn open(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    ensure!(
        !dir.join("opening-reservation.json").exists() && !dir.join("carry.json").exists(),
        "This carry directory already reserved its one opening order"
    );
    let quote = test.quote()?;
    let ask = price(&quote, "AskPrice1")?;
    let limit = price(&quote, "UpperLimitPrice").map_or(ask + 2.0, |max| (ask + 2.0).min(max));
    ensure!(limit >= ask, "Invalid carry opening price");
    let expected = test
        .next_ref
        .checked_add(1)
        .context("OrderRef overflow")?
        .to_string();
    publish_checkpoint(
        dir,
        "opening-reservation.json",
        &json!({"day":test.session["TradingDay"],
        "reference":expected,"limit":limit,"quantity":1,"instrument":SYMBOL,"exchange":EXCHANGE}),
    )?;
    let reference = test.submit(50, b'0' as i8, b'0' as i8, limit)?;
    let verified = (|| -> Result<()> {
        ensure!(reference == expected, "Opening identity changed");
        let order = test.wait_order(&reference, true)?;
        ensure!(order["OrderStatus"] == "0", "Carry opening did not execute");
        let snapshot = test.complete_snapshot(60, |_| Ok(()))?;
        ensure!(
            has_no_orders(&snapshot) && real_fill(&snapshot.trades, &reference, "0"),
            "Carry opening does not match actual isolated execution"
        );
        let trade = snapshot
            .trades
            .iter()
            .find(|trade| same_ref(trade, &reference))
            .context("Missing opening fill")?;
        let day = &test.session["TradingDay"];
        let detail = live_detail(&snapshot, day, &trade["TradeID"])?;
        let position = one_lot(&snapshot, day, false, 0)?;
        publish_checkpoint(
            dir,
            "carry.json",
            &json!({"status":"WAITING_FOR_NEW_TRADER_DAY","trading_day":day,
            "opening_order":order,"opening_trade":trade,"position_detail":detail,"position":position}),
        )?;
        println!("CTP_CARRY WAITING_FOR_NEW_TRADER_DAY");
        Ok(())
    })();
    if let Err(error) = verified {
        let (positions, orders, _) = test.snapshot(90)?;
        if let Some(order) = orders
            .iter()
            .find(|row| same_ref(row, &reference) && !terminal(row))
        {
            test.cancel(51, &reference, Some(order))?;
        }
        if today_long(&positions)? == 1 {
            test.flatten()?;
        }
        let snapshot = test.complete_snapshot(110, |_| Ok(()))?;
        ensure!(
            clean_flat(&snapshot),
            "Unverified carry opening required manual reconciliation"
        );
        return Err(error.context("Unverified carry opening was cleaned up"));
    }
    Ok(())
}

pub(super) fn resume(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    if dir.join("result.json").is_file() {
        let previous = read(dir, "result.json")?;
        println!(
            "CTP_CARRY {}",
            previous["status"]
                .as_str()
                .context("Missing carry outcome")?
        );
        return Ok(());
    }
    let carried = read(dir, "carry.json")?;
    let opening_day = carried["trading_day"]
        .as_str()
        .context("Missing original day")?;
    let day = test.session["TradingDay"]
        .as_str()
        .context("Missing new trader day")?
        .to_owned();
    ensure!(
        day.len() == 8
            && opening_day.len() == 8
            && day
                .bytes()
                .chain(opening_day.bytes())
                .all(|b| b.is_ascii_digit())
            && day.as_str() >= opening_day,
        "Invalid or backward Trader day"
    );
    let snapshot = test.complete_snapshot(130, |_| Ok(()))?;
    ensure!(
        has_no_orders(&snapshot),
        "Working orders prevent a carry decision"
    );
    if day == opening_day {
        live_detail(
            &snapshot,
            &carried["trading_day"],
            &carried["opening_trade"]["TradeID"],
        )?;
        one_lot(&snapshot, &test.session["TradingDay"], false, 0)?;
        println!("CTP_CARRY WAITING_FOR_NEW_TRADER_DAY");
        return Ok(());
    }
    ensure!(
        !dir.join("close-reservation.json").exists(),
        "A previous close reservation needs reconciliation before concluding anything about the carry"
    );
    if clean_flat(&snapshot) {
        publish_checkpoint(
            dir,
            "result.json",
            &json!({"status":"CARRY_MISSING_AFTER_DAY_CHANGE",
            "opening_day":opening_day,"new_day":day}),
        )?;
        println!("CTP_CARRY CARRY_MISSING_AFTER_DAY_CHANGE");
        return Ok(());
    }
    let detail = live_detail(
        &snapshot,
        &carried["trading_day"],
        &carried["opening_trade"]["TradeID"],
    )?;
    let yesterday = one_lot(&snapshot, &test.session["TradingDay"], true, 0)?;
    for order in &snapshot.orders {
        if let Some(reference) = order["OrderRef"]
            .as_str()
            .and_then(|r| r.trim().parse::<u64>().ok())
        {
            test.next_ref = test.next_ref.max(reference);
        }
    }
    let mut request = CThostFtdcQryInstrumentField::default();
    put(&mut request.InstrumentID, SYMBOL, "InstrumentID")?;
    std::thread::sleep(Duration::from_millis(1100));
    let code = test.trader.api.req_qry_instrument(&mut request, 135);
    let contracts = test.query_rows("instrument", 135, code)?;
    ensure!(
        matches!(contracts.as_slice(),[c] if c["ExchangeID"]==EXCHANGE && c["InstrumentID"]==SYMBOL
        && c["PriceTick"]=="1" && c["ProductClass"]=="1"),
        "Carried instrument changed"
    );
    ensure!(
        test.md.subscribe_market_data(&[SYMBOL]) == 0,
        "Market data subscription failed"
    );
    let quote = test.quote()?;
    let ask = price(&quote, "AskPrice1")?;
    let limit = price(&quote, "UpperLimitPrice").map_or(ask + 30.0, |max| (ask + 30.0).min(max));
    ensure!(limit > ask, "No passive CloseYesterday price");
    publish_checkpoint(
        dir,
        "close-reservation.json",
        &json!({"new_day":day,"previous_opening":carried["opening_trade"]["TradeID"],
        "yesterday":yesterday,"detail":detail,"close_limit":limit}),
    )?;
    let working_ref = test.submit(70, b'1' as i8, b'4' as i8, limit)?;
    let working = test.wait_order(&working_ref, false);
    let verified = (|| -> Result<Value> {
        let accepted = working.as_ref().map_err(|err| anyhow::anyhow!("{err:#}"))?;
        ensure!(
            accepted["OrderStatus"] == "3" && carry_offset_reported(&accepted["CombOffsetFlag"]),
            "CloseYesterday did not enter the working state"
        );
        let frozen = test.complete_snapshot(140, |_| Ok(()))?;
        one_lot(&frozen, &test.session["TradingDay"], true, 1)?;
        ensure!(
            frozen
                .orders
                .iter()
                .filter(|row| !terminal(row))
                .eq(std::iter::once(accepted)),
            "Frozen lot is not attributable to the requested CloseYesterday"
        );
        Ok(accepted.clone())
    })();
    let cancellation = if working.as_ref().is_ok_and(|row| !terminal(row)) {
        Some(test.cancel(71, &working_ref, working.as_ref().ok())?)
    } else if working.is_err() {
        let current = test.complete_snapshot(150, |_| Ok(()))?;
        if let Some(order) = current
            .orders
            .iter()
            .find(|row| same_ref(row, &working_ref) && !terminal(row))
        {
            Some(test.cancel(71, &working_ref, Some(order))?)
        } else {
            None
        }
    } else {
        None
    };
    let before_final = test.complete_snapshot(160, |_| Ok(()))?;
    let closing_trade = if clean_flat(&before_final) {
        carry_close_fill(&before_final, &working_ref, &day)?.clone()
    } else {
        one_lot(&before_final, &test.session["TradingDay"], true, 0)?;
        ensure!(
            has_no_orders(&before_final),
            "Original CloseYesterday remains active"
        );
        let quote = test.quote()?;
        let bid = price(&quote, "BidPrice1")?;
        let price = price(&quote, "LowerLimitPrice").map_or(bid - 2.0, |min| (bid - 2.0).max(min));
        ensure!(price <= bid, "Invalid CloseYesterday liquidation price");
        let close = test.submit(100, b'1' as i8, b'4' as i8, price)?;
        match test.wait_order(&close, true) {
            Ok(order) => ensure!(
                order["OrderStatus"] == "0",
                "Liquidating CloseYesterday was terminal without a fill"
            ),
            Err(error) => {
                let canceled = test.cancel(101, &close, None);
                return Err(error.context(format!(
                    "CloseYesterday cleanup cancellation completed: {}",
                    canceled.is_ok()
                )));
            }
        }
        let final_state = test.complete_snapshot(170, |_| Ok(()))?;
        ensure!(
            clean_flat(&final_state),
            "CloseYesterday did not flatten the carried lot"
        );
        carry_close_fill(&final_state, &close, &day)?.clone()
    };
    let (status, passive) = match (verified, cancellation) {
        (Ok(working), Some(canceled))
            if canceled["OrderStatus"] == "5"
                && canceled["OrderSysID"] == working["OrderSysID"] =>
        {
            let status = if closing_trade["OffsetFlag"] == "1" {
                "CLOSE_YESTERDAY_VERIFIED_WITH_NORMALIZED_OFFSET"
            } else {
                "CLOSE_YESTERDAY_VERIFIED"
            };
            (status, Some(working))
        }
        _ => (
            "CLOSE_YESTERDAY_FILLED_WITHOUT_COMPLETE_PASSIVE_PROOF",
            None,
        ),
    };
    publish_checkpoint(
        dir,
        "result.json",
        &json!({"status":status,"opening_day":opening_day,
        "closing_day":day,"opening_trade":carried["opening_trade"]["TradeID"],
        "requested_offset":"4","reported_offset":closing_trade["OffsetFlag"],
        "closing_trade":closing_trade,"passive":passive,"final_position_lots":0}),
    )?;
    println!("CTP_CARRY {status}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_close_requires_same_system_id_and_supported_offset() {
        let mut snapshot = snapshot(Value::Null);
        snapshot.orders.push(json!({
            "OrderRef":"3","OrderSysID":"5678","TradingDay":"20261130","InstrumentID":"rb2701",
            "OrderStatus":"0","VolumeTraded":1,"CombOffsetFlag":"1",
        }));
        snapshot.trades.push(json!({
            "OrderRef":"3","OrderSysID":"5678","TradingDay":"20261130",
            "ExchangeID":"SHFE","InstrumentID":"rb2701","Direction":"1",
            "Volume":1,"OffsetFlag":"1",
        }));
        assert_eq!(
            carry_close_fill(&snapshot, "3", "20261130").is_ok(),
            cfg!(feature = "tts")
        );
        snapshot.orders[0]["CombOffsetFlag"] = json!("4");
        snapshot.trades[0]["OffsetFlag"] = json!("4");
        assert!(carry_close_fill(&snapshot, "3", "20261130").is_ok());
        snapshot.trades[0]["OrderSysID"] = json!("other");
        assert!(carry_close_fill(&snapshot, "3", "20261130").is_err());
    }

    fn snapshot(position: Value) -> Snapshot {
        Snapshot {
            positions: vec![position],
            details: vec![
                json!({"InstrumentID":SYMBOL,"ExchangeID":EXCHANGE,"OpenDate":"20261129",
                "TradeID":"756","Direction":"0","HedgeFlag":"1","Volume":1,"CloseVolume":0}),
            ],
            orders: Vec::new(),
            trades: Vec::new(),
            accounts: Vec::new(),
        }
    }

    #[test]
    fn yesterday_gate_uses_current_position_bucket_and_exact_opening_identity() {
        let today = json!("20261130");
        let previous = json!("20261129");
        let good = snapshot(json!({
            "InstrumentID":SYMBOL,"ExchangeID":EXCHANGE,"TradingDay":today,
            "PosiDirection":"2","HedgeFlag":"1","PositionDate":"2","Position":1,
            "YdPosition":1,"TodayPosition":0,"ShortFrozen":0,"LongFrozen":0,
        }));
        assert!(one_lot(&good, &today, true, 0).is_ok());
        assert!(live_detail(&good, &previous, &json!("756")).is_ok());
        assert!(live_detail(&good, &previous, &json!("another-trade")).is_err());
        assert!(live_detail(&good, &today, &json!("756")).is_err());
        let mut mislabeled = snapshot(good.positions[0].clone());
        mislabeled.positions[0]["PositionDate"] = json!("1");
        assert!(one_lot(&mislabeled, &today, true, 0).is_err());
        let mut frozen = snapshot(good.positions[0].clone());
        frozen.positions[0]["ShortFrozen"] = json!(1);
        assert!(one_lot(&frozen, &today, true, 0).is_err());
        assert!(one_lot(&frozen, &today, true, 1).is_ok());
    }
}
