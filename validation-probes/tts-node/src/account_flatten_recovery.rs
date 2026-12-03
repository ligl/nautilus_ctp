//! Rebuild settled children and resolve the pending child before any new send.
use super::*;
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_model::{
    events::OrderCanceled,
    orders::{LimitOrder, OrderAny},
};
use std::collections::BTreeSet;

struct Recovered {
    leg: Leg,
    order: Value,
    fills: Vec<Value>,
    lots: u64,
}

fn number(row: &Value, key: &str) -> Result<u64> {
    row[key].as_u64().with_context(|| format!("Missing {key}"))
}

fn read_child(snapshot: &Value, child: &Value, state: &Value) -> Result<Recovered> {
    // First-child journals created by the previous probe used the job's session.
    let origin = child.get("origin").unwrap_or(state);
    ensure!(
        origin["trading_day"] == snapshot["day"]
            && origin["front_id"].is_number()
            && origin["session_id"].is_number(),
        "Missing original child Trader identity"
    );
    let cmd = &child["command"];
    let symbol = text(cmd, "symbol")?;
    let reference = i32::try_from(number(cmd, "ref")?)?;
    let quantity = number(cmd, "quantity")?;
    let short = match text(cmd, "direction")? {
        "0" => true,
        "1" => false,
        _ => anyhow::bail!("Invalid close direction"),
    };
    let today = match text(cmd, "offset")? {
        "3" => true,
        "4" => false,
        _ => anyhow::bail!("Invalid close offset"),
    };
    let leg = Leg {
        bucket: Bucket {
            symbol: symbol.into(),
            today,
            short,
        },
        quantity,
        reference,
        price: Price::new(
            cmd["price"]
                .as_f64()
                .context("Missing original close price")?,
            0,
        ),
    };
    ensure!(
        child["client_order"] == leg.client_order().as_str() && SYMBOLS.contains(&symbol),
        "Durable child does not identify the account order"
    );
    let orders = snapshot["orders"]
        .as_array()
        .context("Missing recovery order query")?;
    let same: Vec<_> = orders
        .iter()
        .filter(|row| {
            row["OrderRef"] == reference.to_string()
                && row["FrontID"] == origin["front_id"]
                && row["SessionID"] == origin["session_id"]
                && row["TradingDay"] == origin["trading_day"]
        })
        .collect();
    let [order] = same.as_slice() else {
        anyhow::bail!("No unique original outbound order");
    };
    let system = text(order, "OrderSysID")?;
    ensure!(
        !system.trim().is_empty()
            && order["ExchangeID"] == "SHFE"
            && order["InstrumentID"] == symbol
            && order["Direction"] == cmd["direction"]
            && order["CombOffsetFlag"] == cmd["offset"]
            && order["CombHedgeFlag"] == "1"
            && order["InvestUnitID"] == ""
            && order["VolumeTotalOriginal"] == quantity
            && text(order, "LimitPrice")?.parse::<f64>()? == leg.price.as_f64(),
        "Original order differs from durable identity or intent"
    );
    let lots = number(order, "VolumeTraded")?;
    let status = text(order, "OrderStatus")?;
    ensure!(
        match status {
            "0" => lots == quantity && order["VolumeTotal"] == 0,
            "1" => lots > 0 && lots < quantity && order["VolumeTotal"] == quantity - lots,
            "3" => lots == 0 && order["VolumeTotal"] == quantity,
            "5" => lots < quantity,
            _ => false,
        },
        "Insufficient order state to recover original child"
    );
    let mut ids = BTreeSet::new();
    let mut total = 0_u64;
    let mut fills = Vec::new();
    for fill in snapshot["trade"]
        .as_array()
        .context("Missing complete recovery trade query")?
        .iter()
        .filter(|fill| fill["OrderSysID"] == system && fill["ExchangeID"] == "SHFE")
    {
        let id = text(fill, "TradeID")?;
        let volume = number(fill, "Volume")?;
        ensure!(
            !id.trim().is_empty()
                && ids.insert(id)
                && volume > 0
                && fill["OrderRef"] == order["OrderRef"]
                && fill["InstrumentID"] == symbol
                && fill["TradingDay"] == order["TradingDay"]
                && fill["Direction"] == cmd["direction"]
                && fill["OffsetFlag"] == cmd["offset"]
                && fill["HedgeFlag"] == "1",
            "Conflict in actual child trade identity or quantity"
        );
        total = total
            .checked_add(volume)
            .context("Overflow in recovered volume")?;
        fills.push(fill.clone());
    }
    ensure!(
        total == lots,
        "Original order volume is unsupported by the trade query"
    );
    fills.sort_by(|a, b| {
        a["TradeDate"]
            .as_str()
            .cmp(&b["TradeDate"].as_str())
            .then_with(|| a["TradeTime"].as_str().cmp(&b["TradeTime"].as_str()))
            .then_with(|| a["TradeID"].as_str().cmp(&b["TradeID"].as_str()))
    });
    Ok(Recovered {
        leg,
        order: (*order).clone(),
        fills,
        lots,
    })
}

fn reconcile(snapshot: &Value, state: &Value, child: &Value) -> Result<Recovered> {
    ensure!(
        snapshot["day"] == state["trading_day"]
            && snapshot["session_id"] != state["session_id"]
            && snapshot["session_id"].is_number(),
        "Recovery requires a new Trader session on the original trading day"
    );
    ensure!(
        child["state"] == "PENDING_BROKER",
        "Missing durable native send intent"
    );
    let recovered = read_child(snapshot, child, state)?;
    let leg = &recovered.leg;
    let working = matches!(recovered.order["OrderStatus"].as_str(), Some("1" | "3"));
    let quantity = leg.quantity;
    let lots = recovered.lots;
    let active_orders = active(snapshot)?;
    ensure!(
        if working {
            matches!(active_orders.as_slice(),[r] if **r == recovered.order)
        } else {
            active_orders.is_empty()
        },
        "Other active account orders prevent recovery"
    );

    let mut expected = Inventory::new();
    for row in state["remaining"]
        .as_array()
        .context("Missing last confirmed inventory")?
    {
        let bucket = Bucket {
            symbol: text(row, "symbol")?.into(),
            short: match text(row, "held_side")? {
                "LONG" => false,
                "SHORT" => true,
                _ => anyhow::bail!("Invalid saved side"),
            },
            today: match text(row, "date")? {
                "YESTERDAY" => false,
                "TODAY" => true,
                _ => anyhow::bail!("Invalid saved bucket"),
            },
        };
        ensure!(
            expected.insert(bucket, number(row, "lots")?).is_none(),
            "Duplicate saved position"
        );
    }
    let size = expected
        .get_mut(&leg.bucket)
        .context("Original close has no recorded inventory")?;
    ensure!(
        *size >= quantity,
        "Original close exceeded its recorded inventory"
    );
    *size -= lots;
    if *size == 0 {
        expected.remove(&leg.bucket);
    }
    ensure!(
        inventory(snapshot, !working)? == expected,
        "Broker inventory outside the original child's fill changed"
    );
    if working {
        for row in snapshot["position"]
            .as_array()
            .context("Missing working inventory")?
        {
            let target = row["InstrumentID"] == leg.bucket.symbol.as_str()
                && row["PosiDirection"] == if leg.bucket.short { "3" } else { "2" }
                && row["PositionDate"] == if leg.bucket.today { "1" } else { "2" };
            let (long, short_freeze) = if target {
                if leg.bucket.short {
                    (quantity - lots, 0)
                } else {
                    (0, quantity - lots)
                }
            } else {
                (0, 0)
            };
            ensure!(
                row["LongFrozen"] == long && row["ShortFrozen"] == short_freeze,
                "Original remainder and broker freeze disagree"
            );
        }
    }
    Ok(recovered)
}

fn settled_child(snapshot: &Value, child: &Value, state: &Value) -> Result<Recovered> {
    let recovered = read_child(snapshot, child, state)?;
    let expected_status = match child["state"].as_str() {
        Some("FILLED" | "RECOVERED_FILLED") => "0",
        Some("RECOVERED_CANCELED") => "5",
        _ => anyhow::bail!("Earlier child lacks a durable terminal state"),
    };
    let actual = recovered.trade_ids();
    let recorded: BTreeSet<_> = if child["state"] == "FILLED" {
        [text(child, "trade")?].into_iter().collect()
    } else {
        child["trade_ids"]
            .as_array()
            .context("Missing settled child trade IDs")?
            .iter()
            .map(|id| id.as_str().context("Invalid settled child trade ID"))
            .collect::<Result<_>>()?
    };
    ensure!(
        recovered.order["OrderStatus"] == expected_status
            && child["venue_order"] == recovered.order["OrderSysID"]
            && actual == recorded,
        "Earlier child no longer matches its durable execution record"
    );
    Ok(recovered)
}

impl Recovered {
    fn trade_ids(&self) -> BTreeSet<&str> {
        self.fills
            .iter()
            .filter_map(|r| r["TradeID"].as_str())
            .collect()
    }
}

pub(super) async fn restore(
    job: &mut Job,
    cache: &Rc<RefCell<nautilus_common::cache::Cache>>,
    mut snapshot: Value,
) -> Result<Value> {
    let (child, settled) = job.state["children"]
        .as_array()
        .and_then(|children| children.split_last())
        .context("Missing interrupted child")?;
    let child = child.clone();
    for (index, record) in settled.iter().chain(std::iter::once(&child)).enumerate() {
        ensure!(
            number(&record["command"], "ref")? == 100 + u64::try_from(index)?,
            "Journal has missing or repeated child references"
        );
    }
    let previous = settled
        .iter()
        .map(|record| settled_child(&snapshot, record, &job.state))
        .collect::<Result<Vec<_>>>()?;
    let original = reconcile(&snapshot, &job.state, &child)?;
    let was_working = matches!(original.order["OrderStatus"].as_str(), Some("1" | "3"));
    if was_working {
        job.state["recovery_cancellation"] = json!({"state":"PENDING","original":original.order});
        job.persist()?;
        let updated = job
            .native
            .request(json!({"kind":"cancel","order":original.order}))?;
        ensure!(
            updated["answer"]["kind"] == "canceled",
            "Old child cancellation not confirmed"
        );
        snapshot = updated;
        for (record, before) in job.state["children"]
            .as_array()
            .context("Missing settled children")?
            .iter()
            .zip(&previous)
        {
            ensure!(
                settled_child(&snapshot, record, &job.state)?.fills == before.fills,
                "Earlier child trade details changed during recovery"
            );
        }
    }
    let recovered = reconcile(&snapshot, &job.state, &child)?;
    ensure!(
        recovered.order["OrderSysID"] == original.order["OrderSysID"]
            && recovered.lots >= original.lots
            && original.trade_ids().is_subset(&recovered.trade_ids()),
        "Original order identity or cumulative fills changed during recovery"
    );
    for settled in &previous {
        replay_order(job, cache, settled).await?;
    }
    replay_order(job, cache, &recovered).await?;
    let canceled = recovered.order["OrderStatus"] == "5";
    job.state["recovery"] = json!({"old_pid":job.state["controller_pid"],"new_pid":std::process::id(),
        "old_session":job.state["session_id"],"new_session":snapshot["session_id"],
        "venue_order":recovered.order["OrderSysID"],
        "original_ref":recovered.leg.reference,"fill_ids":recovered.trade_ids(),
        "filled_lots":recovered.lots,"original_resends":0,"canceled_remainder":canceled,
        "restored_prior_orders":previous.iter().map(|item| json!({
            "ref":item.leg.reference,"venue_order":item.order["OrderSysID"],
            "filled_lots":item.lots,"trade_ids":item.trade_ids(),
        })).collect::<Vec<_>>()});
    if was_working {
        job.state["recovery_cancellation"]["state"] = json!("CANCELED");
    }
    let trade_ids = job.state["recovery"]["fill_ids"].clone();
    let child = job.state["children"]
        .as_array_mut()
        .and_then(|rows| rows.last_mut())
        .context("Missing pending child")?;
    child["state"] = json!(if canceled {
        "RECOVERED_CANCELED"
    } else {
        "RECOVERED_FILLED"
    });
    child["trade_ids"] = trade_ids;
    child["venue_order"] = recovered.order["OrderSysID"].clone();
    child["origin"] = json!({
        "trading_day": recovered.order["TradingDay"],
        "front_id": recovered.order["FrontID"],
        "session_id": recovered.order["SessionID"],
    });
    job.state["controller_pid"] = json!(std::process::id());
    job.state["status"] = json!("RUNNING");
    job.update_snapshot(&snapshot)?;
    Ok(snapshot)
}

async fn replay_order(
    job: &Job,
    cache: &Rc<RefCell<nautilus_common::cache::Cache>>,
    recovered: &Recovered,
) -> Result<()> {
    let leg = &recovered.leg;
    let canceled = recovered.order["OrderStatus"] == "5";
    ensure!(
        canceled || recovered.order["OrderStatus"] == "0",
        "Original child is still active"
    );
    let venue = VenueOrderId::from(text(&recovered.order, "OrderSysID")?);
    let client_order = leg.client_order();
    let now = get_atomic_clock_realtime().get_time_ns();
    let order: OrderAny = LimitOrder::new(
        TraderId::from(TRADER),
        STRATEGY.into(),
        leg.bucket.instrument(),
        client_order,
        leg.bucket.direction(),
        Quantity::from(leg.quantity),
        leg.price,
        TimeInForce::Day,
        None,
        false,
        true,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(vec![leg.bucket.tag().into()]),
        UUID4::new(),
        now,
    )
    .into();
    cache.borrow_mut().add_order(
        order.clone(),
        Some(leg.bucket.position()),
        Some(ClientId::from(CLIENT)),
        false,
    )?;
    send(OrderEventAny::Submitted(OrderSubmitted::new(
        order.trader_id(),
        order.strategy_id(),
        order.instrument_id(),
        client_order,
        job.account,
        UUID4::new(),
        now,
        now,
    )))?;
    send(OrderEventAny::Accepted(OrderAccepted::new(
        order.trader_id(),
        order.strategy_id(),
        order.instrument_id(),
        client_order,
        venue,
        job.account,
        UUID4::new(),
        now,
        now,
        true,
    )))?;
    for fill in &recovered.fills {
        send(OrderEventAny::Filled(OrderFilled::new(
            order.trader_id(),
            order.strategy_id(),
            order.instrument_id(),
            client_order,
            venue,
            job.account,
            TradeId::from(text(fill, "TradeID")?),
            leg.bucket.direction(),
            OrderType::Limit,
            Quantity::from(number(fill, "Volume")?),
            Price::from_decimal_dp(decimal(fill, "Price")?, 0)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            shanghai_time(text(fill, "TradeDate")?, text(fill, "TradeTime")?, 0)?,
            now,
            true,
            Some(leg.bucket.position()),
            None,
            None,
        )))?;
    }
    if canceled {
        send(OrderEventAny::Canceled(OrderCanceled::new(
            order.trader_id(),
            order.strategy_id(),
            order.instrument_id(),
            client_order,
            UUID4::new(),
            now,
            now,
            true,
            Some(venue),
            Some(job.account),
            None,
        )))?;
    }
    wait_order_status(
        cache,
        client_order,
        if canceled {
            OrderStatus::Canceled
        } else {
            OrderStatus::Filled
        },
    )
    .await?;
    ensure!(
        cache
            .borrow()
            .order(&client_order)
            .is_some_and(|o| o.filled_qty() == Quantity::from(recovered.lots)
                && o.venue_order_id() == Some(venue)),
        "Core did not restore the original close identity"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_query_needs_trade_remainder_and_bucket_freeze() {
        let state = json!({"trading_day":"20250409","front_id":1,"session_id":10,"children":[{
            "client_order":"CTP-FLATTEN-100","state":"PENDING_BROKER","command":{
                "symbol":"hc2510","direction":"0","offset":"4","quantity":2,"ref":100,"price":3000.0
            }}],"remaining":[{"symbol":"hc2510","held_side":"SHORT","date":"YESTERDAY","lots":2}]});
        let mut snapshot = json!({"day":"20250409","front_id":1,"session_id":11,"orders":[{
            "FrontID":1,"SessionID":10,"TradingDay":"20250409","OrderRef":"100","OrderSysID":"77",
            "ExchangeID":"SHFE","InstrumentID":"hc2510","Direction":"0","CombOffsetFlag":"4","CombHedgeFlag":"1","InvestUnitID":"",
            "VolumeTotalOriginal":2,"VolumeTraded":1,"VolumeTotal":1,"LimitPrice":"3000","OrderStatus":"1"}],
            "position":[{"InstrumentID":"hc2510","ExchangeID":"SHFE","TradingDay":"20250409",
                "Position":1,"TodayPosition":0,"PositionDate":"2","PosiDirection":"3","InvestUnitID":"","HedgeFlag":"1","LongFrozen":1,"ShortFrozen":0}],
            "trade":[{"TradeID":"800","OrderRef":"100","OrderSysID":"77","ExchangeID":"SHFE","InstrumentID":"hc2510",
                "TradingDay":"20250409","Direction":"0","OffsetFlag":"4","HedgeFlag":"1","Volume":1}]});
        assert_eq!(
            reconcile(&snapshot, &state, &state["children"][0])
                .unwrap()
                .lots,
            1
        );
        let retained = snapshot.clone();
        snapshot["trade"] = json!([]);
        assert!(reconcile(&snapshot, &state, &state["children"][0]).is_err());
        snapshot = retained.clone();
        snapshot["position"][0]["LongFrozen"] = json!(0);
        assert!(reconcile(&snapshot, &state, &state["children"][0]).is_err());
        snapshot["orders"][0]["OrderStatus"] = json!("5");
        assert_eq!(
            reconcile(&snapshot, &state, &state["children"][0])
                .unwrap()
                .lots,
            1
        );
        snapshot = retained;
        snapshot["orders"][0]["SessionID"] = json!(99);
        assert!(reconcile(&snapshot, &state, &state["children"][0]).is_err());
    }
}
