//! Shared carry directory and retained deterministic dated-inventory evidence checks.
use super::*;

pub(super) fn directory() -> Result<PathBuf> {
    let path = PathBuf::from(env::var_os("CTP_CARRY_DIR").context("Missing CTP_CARRY_DIR")?);
    ensure!(
        path.is_dir(),
        "Create the private carry directory before running the experiment"
    );
    Ok(path)
}

#[cfg(test)]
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

#[cfg(test)]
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

#[cfg(test)]
fn carry_offset_reported(raw: &Value) -> bool {
    raw == "4"
}

#[cfg(test)]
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
        assert!(carry_close_fill(&snapshot, "3", "20261130").is_err());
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
