//! Exercise shared-account ownership through the public strategy and execution APIs.
use super::*;
use anyhow::bail;
use nautilus_common::{
    actor::DataActor,
    cache::Cache,
    live::runner::get_exec_event_sender,
    messages::{
        ExecutionEvent,
        execution::{ExecutionReport, SubmitOrder},
    },
};
use nautilus_core::UUID4;
use nautilus_live::node::NodeRunMode;
use nautilus_model::{
    enums::OmsType,
    events::{OrderAccepted, OrderFilled, OrderSubmitted},
    identifiers::{AccountId, InstrumentId, StrategyId, TraderId},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use std::{
    cell::{Cell, RefCell},
    process::{Command, Stdio},
};

const CLIENT: &str = "CTP-PROBE-TRADER";
const TRADER: &str = "CTPCAPTURE-001";
const EXTERNAL: &str = "EXTERNAL";
const A_CLOSE: &str = "OWN-A-CLOSE";

#[derive(Clone, Copy, Debug)]
struct Owner {
    strategy: &'static str,
    order: &'static str,
    position: &'static str,
    reference: &'static str,
    side: OrderSide,
}
const OWNERS: [Owner; 2] = [
    Owner {
        strategy: "OwnerA-001",
        order: "OWN-A",
        position: "OWN-A-LONG",
        reference: "50",
        side: OrderSide::Buy,
    },
    Owner {
        strategy: "OwnerB-002",
        order: "OWN-B",
        position: "OWN-B-SHORT",
        reference: "51",
        side: OrderSide::Sell,
    },
];

#[derive(Clone, Debug)]
struct Original {
    order: Value,
    trade: Value,
}
impl Original {
    fn read(events: &[Value], base: i32, reference: &str) -> Result<Self> {
        let order = original(events, "order", base + 2, reference)?.clone();
        let trade = original(events, "trade", base + 3, reference)?.clone();
        ensure!(
            order["data"]["OrderSysID"] == trade["data"]["OrderSysID"]
                && order["data"]["Direction"] == trade["data"]["Direction"]
                && order["data"]["TradingDay"] == trade["data"]["TradingDay"]
                && order["data"]["CombOffsetFlag"] == trade["data"]["OffsetFlag"]
                && order["data"]["OrderStatus"] == "0"
                && trade["data"]["Volume"] == 1,
            "Inconsistent native order and fill identity"
        );
        Ok(Self { order, trade })
    }
    fn fill(&self, cmd: FillContext, price_precision: u8) -> Result<OrderFilled> {
        let row = &self.trade["data"];
        Ok(OrderFilled::new(
            TraderId::from(TRADER),
            cmd.strategy,
            cmd.instrument,
            cmd.client_order,
            venue(&self.order)?,
            cmd.account,
            TradeId::from(text(row, "TradeID")?),
            direction(row)?,
            OrderType::Limit,
            Quantity::from(1),
            Price::from_decimal_dp(decimal(row, "Price")?, price_precision)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            shanghai_time(text(row, "TradeDate")?, text(row, "TradeTime")?, 0)?,
            received(&self.trade)?,
            true,
            Some(cmd.position),
            None,
            None,
        ))
    }
}

struct FillContext {
    instrument: InstrumentId,
    account: AccountId,
    strategy: StrategyId,
    client_order: ClientOrderId,
    position: PositionId,
}

fn send(event: ExecutionEvent) -> Result<()> {
    get_exec_event_sender()
        .send(event)
        .map_err(|_| anyhow::anyhow!("Execution event receiver closed"))
}

pub(crate) struct Transport {
    orders: [Original; 2],
    working_close: Option<Value>,
    precision: u8,
    commands: RefCell<Vec<Value>>,
}

impl Transport {
    pub(crate) fn submit(&self, cmd: SubmitOrder, account: AccountId) -> Result<()> {
        if cmd.client_order_id.as_str() == A_CLOSE {
            return self.submit_close(cmd, account);
        }
        let (owner, raw) = OWNERS
            .iter()
            .zip(&self.orders)
            .find(|(owner, _)| cmd.client_order_id.as_str() == owner.order)
            .context("Unknown ownership probe submission")?;
        let price =
            Price::from_decimal_dp(decimal(&raw.order["data"], "LimitPrice")?, self.precision)?;
        ensure!(
            cmd.strategy_id.as_str() == owner.strategy
                && cmd.position_id == Some(owner.position.into())
                && cmd.order_init.order_side == owner.side
                && cmd.order_init.quantity == Quantity::from(1)
                && cmd.order_init.price == Some(price)
                && !cmd.order_init.reduce_only
                && cmd.instrument_id.symbol.as_str() == "rb2510"
                && raw.order["data"]["CombOffsetFlag"] == "0"
                && direction(&raw.order["data"])? == owner.side
                && !self
                    .commands
                    .borrow()
                    .iter()
                    .any(|r| r["client_order_id"] == owner.order),
            "Strategy command does not match the captured SDK order"
        );
        self.commands.borrow_mut().push(json!(cmd));
        let ts = received(&raw.order)?;
        send(ExecutionEvent::Order(OrderEventAny::Submitted(
            OrderSubmitted::new(
                cmd.trader_id,
                cmd.strategy_id,
                cmd.instrument_id,
                cmd.client_order_id,
                account,
                UUID4::new(),
                ts,
                ts,
            ),
        )))?;
        send(ExecutionEvent::Order(OrderEventAny::Accepted(
            OrderAccepted::new(
                cmd.trader_id,
                cmd.strategy_id,
                cmd.instrument_id,
                cmd.client_order_id,
                venue(&raw.order)?,
                account,
                UUID4::new(),
                ts,
                ts,
                true,
            ),
        )))?;
        let fill = raw.fill(
            FillContext {
                instrument: cmd.instrument_id,
                account,
                strategy: cmd.strategy_id,
                client_order: cmd.client_order_id,
                position: owner.position.into(),
            },
            self.precision,
        )?;
        send(ExecutionEvent::Order(OrderEventAny::Filled(fill)))
    }
    fn submit_close(&self, cmd: SubmitOrder, account: AccountId) -> Result<()> {
        let owner = OWNERS[0];
        let original = self
            .working_close
            .as_ref()
            .context("No authorized close in this stage")?;
        let row = &original["data"];
        let price = Price::from_decimal_dp(decimal(row, "LimitPrice")?, self.precision)?;
        ensure!(
            cmd.strategy_id.as_str() == owner.strategy
                && cmd.position_id == Some(owner.position.into())
                && cmd.instrument_id.symbol.as_str() == "rb2510"
                && cmd.order_init.order_side == OrderSide::Sell
                && cmd.order_init.reduce_only
                && cmd.order_init.quantity == Quantity::from(1)
                && cmd.order_init.price == Some(price)
                && matches!(cmd.order_init.tags.as_deref(), Some([tag]) if tag.as_str() == "ctp.offset=CLOSE_TODAY")
                && row["CombOffsetFlag"] == "3"
                && row["OrderStatus"] == "3"
                && self.commands.borrow().is_empty(),
            "CloseToday does not belong to strategy A's original position"
        );
        self.commands.borrow_mut().push(json!(cmd));
        let ts = received(original)?;
        send(ExecutionEvent::Order(OrderEventAny::Submitted(
            OrderSubmitted::new(
                cmd.trader_id,
                cmd.strategy_id,
                cmd.instrument_id,
                cmd.client_order_id,
                account,
                UUID4::new(),
                ts,
                ts,
            ),
        )))?;
        send(ExecutionEvent::Order(OrderEventAny::Accepted(
            OrderAccepted::new(
                cmd.trader_id,
                cmd.strategy_id,
                cmd.instrument_id,
                cmd.client_order_id,
                venue(original)?,
                account,
                UUID4::new(),
                ts,
                ts,
                true,
            ),
        )))
    }
}

#[derive(Debug)]
struct Observer {
    core: StrategyCore,
    owner: Owner,
    instrument: InstrumentId,
    price: Option<Price>,
    close_price: Option<Price>,
    opening_gate: Option<Rc<Cell<bool>>>,
    callbacks: Rc<RefCell<Vec<Value>>>,
    restored_views: Rc<RefCell<Vec<Value>>>,
}
impl Observer {
    fn submit_open(&mut self, price: Price) -> Result<()> {
        let order = self.order().limit(
            self.instrument,
            self.owner.side,
            Quantity::from(1),
            price,
            Some(TimeInForce::Day),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(vec!["ctp.offset=OPEN".into()]),
            Some(self.owner.order.into()),
        );
        self.submit_order(
            order,
            Some(self.owner.position.into()),
            Some(CLIENT.into()),
            None,
        )?;
        Ok(())
    }
}

impl DataActor for Observer {
    fn on_start(&mut self) -> Result<()> {
        if let Some(price) = self.price {
            if self.opening_gate.is_some() {
                self.clock().set_timer(
                    "ownership-open",
                    Duration::from_millis(5),
                    None,
                    None,
                    None,
                    None,
                    None,
                )?;
            } else {
                self.submit_open(price)?;
            }
        } else {
            let position = self
                .cache()
                .position(&PositionId::from(self.owner.position))
                .context("Strategy could not read its restored position")?;
            ensure!(
                position.strategy_id.as_str() == self.owner.strategy,
                "Strategy position has a different owner after restart"
            );
            self.restored_views.borrow_mut().push(json!({
                "strategy":position.strategy_id,"position":position.id,"quantity":position.quantity,
                "trades":position.events.iter().map(|e| e.trade_id).collect::<Vec<_>>(),
            }));
        }
        if let Some(price) = self.close_price {
            let order = self.order().limit(
                self.instrument,
                OrderSide::Sell,
                Quantity::from(1),
                price,
                Some(TimeInForce::Day),
                None,
                None,
                Some(true),
                None,
                None,
                None,
                None,
                None,
                None,
                Some(vec!["ctp.offset=CLOSE_TODAY".into()]),
                Some(A_CLOSE.into()),
            );
            self.submit_order(
                order,
                Some(self.owner.position.into()),
                Some(CLIENT.into()),
                None,
            )?;
        }
        Ok(())
    }
    fn on_time_event(&mut self, _: &nautilus_common::timer::TimeEvent) -> Result<()> {
        if self.opening_gate.as_ref().is_some_and(|gate| gate.get()) {
            self.clock().cancel_timer("ownership-open");
            if let Some(price) = self.price.take() {
                self.submit_open(price)?;
            }
        }
        Ok(())
    }
}
nautilus_strategy!(Observer, {
    fn on_order_filled(&mut self, fill: &OrderFilled) {
        self.callbacks.borrow_mut().push(json!({
            "consumer":self.owner.strategy,"strategy":fill.strategy_id,
            "order":fill.client_order_id,"trade":fill.trade_id,
        }));
    }
});

fn original<'a>(
    events: &'a [Value],
    kind: &str,
    request: i32,
    reference: &str,
) -> Result<&'a Value> {
    let rows: Vec<_> = query(events, kind, request)?
        .into_iter()
        .filter(|row| row["data"]["OrderRef"] == reference)
        .collect();
    let [row] = rows.as_slice() else {
        bail!("Missing unique native row {kind} {reference}")
    };
    Ok(row)
}
fn venue(row: &Value) -> Result<VenueOrderId> {
    Ok(VenueOrderId::from(text(&row["data"], "OrderSysID")?))
}
fn direction(row: &Value) -> Result<OrderSide> {
    match text(row, "Direction")? {
        "0" => Ok(OrderSide::Buy),
        "1" => Ok(OrderSide::Sell),
        _ => bail!("Invalid native direction"),
    }
}
fn status(
    row: &Value,
    id: Option<ClientOrderId>,
    account: AccountId,
    instrument: InstrumentId,
    precision: u8,
) -> Result<OrderStatusReport> {
    let raw = &row["data"];
    let (status, filled) = match text(raw, "OrderStatus")? {
        "3" => (OrderStatus::Accepted, 0),
        "0" => (OrderStatus::Filled, 1),
        _ => bail!("Unexpected native order status"),
    };
    let ts = received(row)?;
    let mut report = OrderStatusReport::new(
        account,
        instrument,
        id,
        venue(row)?,
        Some(direction(raw)?),
        OrderType::Limit,
        TimeInForce::Day,
        status,
        Quantity::from(1),
        Quantity::from(filled),
        ts,
        ts,
        ts,
        None,
    );
    report.price = Some(Price::from_decimal_dp(
        decimal(raw, "LimitPrice")?,
        precision,
    )?);
    Ok(report)
}

async fn wait_for<T>(mut read: impl FnMut() -> Option<T>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = read() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("Timed out waiting for ownership observation")
}

fn by_venue(
    cache: &Cache,
    account: AccountId,
    instrument: InstrumentId,
    venue: VenueOrderId,
) -> Option<(ClientOrderId, StrategyId, OrderStatus)> {
    cache
        .orders(None, Some(&instrument), None, Some(&account), None)
        .into_iter()
        .find(|order| order.venue_order_id() == Some(venue))
        .map(|order| (order.client_order_id(), order.strategy_id(), order.status()))
}

fn observe(
    cache: &Cache,
    account: AccountId,
    instrument: InstrumentId,
    originals: &[Original; 3],
) -> Result<Value> {
    let mut facts = Vec::new();
    for (index, raw) in originals.iter().enumerate() {
        let (id, strategy, state) = by_venue(cache, account, instrument, venue(&raw.order)?)
            .context("Core order missing at ownership checkpoint")?;
        let (expected, position) = OWNERS
            .get(index)
            .map(|o| (o.strategy, o.position))
            .unwrap_or((EXTERNAL, "OWN-EXTERNAL-LONG"));
        let position = cache
            .position(&PositionId::from(position))
            .context("Core position missing")?;
        let order = cache.order(&id).context("Core order missing")?;
        let source_id = text(&raw.trade["data"], "TradeID")?;
        ensure!(
            strategy.as_str() == expected
                && position.strategy_id == strategy
                && state == OrderStatus::Filled
                && position.quantity == Quantity::from(1)
                && position.side
                    == if direction(&raw.trade["data"])? == OrderSide::Buy {
                        PositionSide::Long
                    } else {
                        PositionSide::Short
                    }
                && matches!(position.events.as_slice(),[fill] if fill.trade_id.as_str()==source_id && fill.commission.is_none())
                && order.filled_qty() == Quantity::from(1),
            "Core changed ownership, lost the original fill or invented a second fill"
        );
        facts.push(
            json!({"order":id,"strategy":strategy,"position":position.id,
            "side":position.side,"lots":1,"trade":source_id,"venue_order":venue(&raw.order)?}),
        );
    }
    ensure!(
        cache
            .positions(None, Some(&instrument), None, Some(&account), None)
            .len()
            == 3,
        "Unexpected position produced by reconciliation"
    );
    Ok(json!(facts))
}

fn gross(events: &[Value], request: i32) -> Result<(u64, u64)> {
    let mut long = 0;
    let mut short = 0;
    for event in query(events, "position", request)? {
        let row = &event["data"];
        ensure!(
            row["InstrumentID"] == "rb2510"
                && row["PositionDate"] == "1"
                && row["HedgeFlag"] == "1"
                && row["LongFrozen"] == 0
                && row["ShortFrozen"] == 0,
            "Unexpected account bucket or freeze"
        );
        let qty = row["Position"]
            .as_u64()
            .context("Missing native position amount")?;
        match text(row, "PosiDirection")? {
            "2" => long += qty,
            "3" => short += qty,
            _ => bail!("Unknown position direction"),
        }
    }
    Ok((long, short))
}

fn projected_positions(
    saved: &Value,
    originals: &[Original; 3],
    counter: (u64, u64),
    account: AccountId,
    instrument: InstrumentId,
    ts: UnixNanos,
) -> Result<Vec<PositionStatusReport>> {
    let positions = saved["orders_and_positions"]
        .as_array()
        .context("Missing durable ownership records")?;
    ensure!(
        positions.len() == originals.len(),
        "Ownership ledger is incomplete"
    );
    let mut reports = Vec::new();
    let mut gross = (0_u64, 0_u64);
    for (index, (entry, original)) in positions.iter().zip(originals).enumerate() {
        let row = &original.trade["data"];
        let side = match direction(row)? {
            OrderSide::Buy => {
                gross.0 += 1;
                PositionSide::Long
            }
            OrderSide::Sell => {
                gross.1 += 1;
                PositionSide::Short
            }
        };
        let (owner, position) = OWNERS
            .get(index)
            .map(|o| (o.strategy, o.position))
            .unwrap_or((EXTERNAL, "OWN-EXTERNAL-LONG"));
        ensure!(
            entry["strategy"] == owner
                && entry["position"] == position
                && entry["trade"] == row["TradeID"]
                && entry["venue_order"] == json!(venue(&original.order)?)
                && entry["side"] == json!(side)
                && entry["lots"] == row["Volume"],
            "Durable owner or original trade differs from SDK query"
        );
        reports.push(PositionStatusReport::new(
            account,
            instrument,
            side,
            Quantity::from(1),
            ts,
            ts,
            None,
            Some(position.into()),
            Some(decimal(row, "Price")?),
        ));
    }
    ensure!(
        gross == counter,
        "BROKER_POSITION_DIFFERS_FROM_ATTRIBUTED_TRADES"
    );
    Ok(reports)
}

async fn reduction_result(
    events: &[Value],
    cache: &Rc<RefCell<Cache>>,
    account: AccountId,
    instrument: InstrumentId,
    precision: u8,
    openings: &[Original; 3],
    before: Value,
    callbacks: &Rc<RefCell<Vec<Value>>>,
    transport: &Transport,
    external_first: bool,
) -> Result<Value> {
    let a = OWNERS[0];
    let close = Original::read(events, 100, "53")?;
    let working = original(events, "order", 112, "53")?;
    let system = venue(working)?;
    let command = wait_for(|| transport.commands.borrow().first().cloned()).await?;
    let (_, strategy, _) = wait_for(|| {
        by_venue(&cache.borrow(), account, instrument, system)
            .filter(|(_, _, state)| *state == OrderStatus::Accepted)
    })
    .await?;
    ensure!(
        command["position_id"] == a.position
            && strategy.as_str() == a.strategy
            && venue(&close.order)? == system
            && close.trade["data"]["OffsetFlag"] == "3",
        "Reduction differs from the original working close"
    );
    let frozen = query(events, "position", 110)?
        .into_iter()
        .find(|r| r["data"]["PosiDirection"] == "2")
        .context("Missing native long freeze")?;
    ensure!(
        frozen["data"]["Position"] == 2 && frozen["data"]["ShortFrozen"] == 1,
        "Expected one frozen lot in the native long inventory"
    );
    let callback = close.fill(
        FillContext {
            instrument,
            account,
            strategy,
            client_order: A_CLOSE.into(),
            position: a.position.into(),
        },
        precision,
    )?;
    let close_trade = callback.trade_id;
    send(ExecutionEvent::Order(OrderEventAny::Filled(callback)))?;
    wait_for(|| {
        by_venue(&cache.borrow(), account, instrument, system)
            .filter(|(_, _, status)| *status == OrderStatus::Filled)
    })
    .await?;
    let mut after = Vec::new();
    let end = query(events, "position_detail", 101)?;
    let native_closed = if external_first { 2 } else { 0 };
    let mut core_close_pnl = None;
    let cache = cache.borrow();
    for (index, opening) in openings.iter().enumerate() {
        let old = &before[index];
        let position = cache
            .position(&PositionId::from(text(old, "position")?))
            .context("Original position missing after strategy close")?;
        let ids = position
            .events
            .iter()
            .map(|f| f.trade_id.as_str())
            .collect::<Vec<_>>();
        let opening_trade = text(&opening.trade["data"], "TradeID")?;
        let native = end
            .iter()
            .find(|row| row["data"]["TradeID"] == opening_trade)
            .context("Original native opening detail disappeared")?;
        let remaining = u64::from(index != 0);
        let native_remaining = u64::from(index != native_closed);
        ensure!(
            position.strategy_id.as_str() == text(old, "strategy")?
                && position.quantity == Quantity::from(remaining)
                && native["data"]["Volume"] == native_remaining
                && native["data"]["CloseVolume"] == 1 - native_remaining,
            "Reduction changed the owner or the wrong opening detail"
        );
        if index == 0 {
            core_close_pnl = position.realized_pnl.map(|pnl| pnl.as_decimal());
            ensure!(
                ids == [opening_trade, close_trade.as_str()],
                "Strategy close did not update its original position"
            );
        } else {
            ensure!(
                ids == [opening_trade],
                "Another owner's fill history changed"
            );
        }
        after.push(
            json!({"strategy":position.strategy_id,"position":position.id,
            "quantity":position.quantity,"trades":ids,"native_opening_detail_remaining":native_remaining}),
        );
    }
    ensure!(
        callbacks.borrow().as_slice()
            == [json!({"consumer":a.strategy,
            "strategy":a.strategy,"order":A_CLOSE,"trade":close_trade})]
            && transport.commands.borrow().len() == 1
            && gross(events, 100)? == (1, 1),
        "Unexpected strategy callbacks, submissions or closing inventory"
    );
    let source_close = decimal(&one(events, "account", 104)?["data"], "CloseProfit")?
        - decimal(&one(events, "account", 94)?["data"], "CloseProfit")?;
    let core_close = core_close_pnl.context("Missing closed strategy PnL")?;
    let close_price = decimal(&close.trade["data"], "Price")?;
    let opening_price = |index: usize| decimal(&openings[index].trade["data"], "Price");
    let multiplier = Decimal::from(
        one(events, "instrument", 14)?["data"]["VolumeMultiple"]
            .as_u64()
            .context("Missing contract multiplier")?,
    );
    ensure!(
        source_close == (close_price - opening_price(native_closed)?) * multiplier
            && core_close == (close_price - opening_price(0)?) * multiplier,
        "Native and strategy PnL do not match their respective opening prices"
    );
    Ok(
        json!({"pid":std::process::id(),"positions_before":before,"positions_after":after,
        "strategy_callbacks":*callbacks.borrow(),"command":command,
        "native_close":{"ref":"53","offset":"3","trade":close_trade,"venue_order":system},
        "native_long_before":2,"native_long_frozen_while_working":1,"native_long_after":1,
        "native_long_frozen_after":0,"native_short_after":1,
        "core_closed_position":a.position,"native_closed_opening_trade":openings[native_closed].trade["data"]["TradeID"],
        "core_strategy_gross_pnl_cny":core_close.to_string(),"native_account_close_profit_cny":source_close.to_string(),
        "account_minus_strategy_pnl_cny":(source_close-core_close).to_string()}),
    )
}

pub(crate) async fn worker(capture: &str, stage: &str, work: &Path) -> Result<()> {
    ensure!(
        matches!(
            stage,
            "online" | "aggregate" | "restart" | "reduce" | "after-close"
        ),
        "Unknown ownership stage"
    );
    let online = stage == "online";
    let reduction = stage == "reduce";
    let after_close = stage == "after-close";
    let events = crate::read_only::strategy_bridge::rows(capture)?;
    let summary: Value =
        serde_json::from_slice(&fs::read(Path::new(capture).join("summary.json"))?)?;
    ensure!(
        summary["status"] == "PASS"
            && matches!(
                summary["mode"].as_str(),
                Some("ownership" | "ownership-reduce" | "ownership-reduce-external-first")
            )
            && summary["events"] == events.len(),
        "Incomplete LocalCTP ownership fixture"
    );
    let external_first = summary["mode"] == "ownership-reduce-external-first";
    ensure!(
        gross(&events, 60)? == (if external_first { 2 } else { 1 }, 1)
            && gross(&events, 90)? == (2, 1)
            && gross(&events, 100)? == (1, 1),
        "Unexpected gross account inventory"
    );
    let owned_case = summary["mode"] != "ownership";
    ensure!(
        !reduction || owned_case,
        "Expected a native strategy reduction capture"
    );
    let [a, b] = OWNERS;
    let originals = [
        Original::read(&events, if online { 60 } else { 90 }, a.reference)?,
        Original::read(&events, if online { 60 } else { 90 }, b.reference)?,
        Original::read(&events, if online { 80 } else { 90 }, "52")?,
    ];
    ensure!(
        originals[0].order["data"]["SessionID"] == summary["strategy_trader_session"]
            && originals[1].order["data"]["SessionID"] == summary["strategy_trader_session"]
            && originals[2].order["data"]["SessionID"] == summary["manual_trader_session"]
            && summary["manual_trader_session"] != summary["strategy_trader_session"],
        "Manual order did not use an independent session"
    );
    let mut risk = one(&events, "account", 44)?.clone();
    risk["data"]["CurrencyID"] = json!("CNY");
    risk["data"]["Balance"] = risk["data"]["Available"].clone();
    let mut replay = Replay::with_risk_account(events.clone(), "rb2510", &risk, true)?;
    let instrument = replay.instrument.id;
    let account = replay.account.account_id;
    let precision = replay.instrument.price_precision;
    let working_close = reduction
        .then(|| original(&events, "order", 112, "53").cloned())
        .transpose()?;
    let transport = Rc::new(Transport {
        orders: [originals[0].clone(), originals[1].clone()],
        working_close: working_close.clone(),
        precision,
        commands: RefCell::new(vec![]),
    });
    let ts = received(&originals[2].order)?;
    let mut mass = ExecutionMassStatus::new(CLIENT.into(), account, instrument.venue, ts, None);
    let after_close_proof = if after_close {
        ensure!(
            gross(&events, 120)? == (1, 1),
            "Unexpected native post-close inventory"
        );
        let prior: Value = serde_json::from_slice(&fs::read(work.join("reduce.json"))?)?;
        let close = Original::read(&events, 120, "53")?;
        ensure!(
            prior["native_close"]["trade"] == close.trade["data"]["TradeID"]
                && prior["native_close"]["venue_order"] == json!(venue(&close.order)?),
            "Post-close query lost the original closing identity"
        );
        mass.add_order_reports(vec![status(
            &close.order,
            Some(A_CLOSE.into()),
            account,
            instrument,
            precision,
        )?]);
        Some((prior, close))
    } else {
        None
    };
    if online {
        replay.ownership = Some(transport.clone());
    } else {
        let reports = originals
            .iter()
            .enumerate()
            .map(|(idx, raw)| {
                status(
                    &raw.order,
                    OWNERS.get(idx).map(|o| o.order.into()),
                    account,
                    instrument,
                    precision,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        mass.add_order_reports(reports);
        if stage == "aggregate" {
            for (side, lots) in [(PositionSide::Long, 2), (PositionSide::Short, 1)] {
                mass.add_position_reports(vec![PositionStatusReport::new(
                    account,
                    instrument,
                    side,
                    Quantity::from(lots),
                    ts,
                    ts,
                    None,
                    None,
                    None,
                )]);
            }
        } else {
            let saved: Value = serde_json::from_slice(&fs::read(work.join("online.json"))?)?;
            let mut positions = projected_positions(
                &saved,
                &originals,
                gross(&events, 90)?,
                account,
                instrument,
                ts,
            )?;
            if after_close {
                positions.remove(0);
            }
            mass.add_position_reports(positions);
            if !owned_case {
                let error = projected_positions(
                    &saved,
                    &originals,
                    gross(&events, 100)?,
                    account,
                    instrument,
                    ts,
                )
                .expect_err("Manual reduction must require ownership reconciliation");
                ensure!(
                    error.to_string() == "BROKER_POSITION_DIFFERS_FROM_ATTRIBUTED_TRADES",
                    "Unexpected manual reduction result"
                );
            }
        }
    }
    if reduction {
        replay.ownership = Some(transport.clone());
    }
    replay.execution_mass = Some(Ok(mass));
    let (mut node, link) = build_node_with_database(
        replay,
        "LocalCTP-Ownership",
        Some(crate::file_cache::FileFactory::new(work.join(
            if stage == "aggregate" {
                "aggregate-core.json"
            } else {
                "core.json"
            },
        ))),
    )?;
    let cache = node.kernel().cache();
    let callbacks = Rc::new(RefCell::new(vec![]));
    let opening_gate = Rc::new(Cell::new(false));
    let restored_views = Rc::new(RefCell::new(vec![]));
    for (owner, raw) in OWNERS.into_iter().zip(&originals) {
        let price = online
            .then(|| -> Result<_> {
                Ok(Price::from_decimal_dp(
                    decimal(&raw.order["data"], "LimitPrice")?,
                    precision,
                )?)
            })
            .transpose()?;
        node.add_strategy(Observer {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some(owner.strategy.into()),
                oms_type: Some(OmsType::Hedging),
                ..Default::default()
            }),
            owner,
            instrument,
            price,
            close_price: working_close
                .as_ref()
                .filter(|_| owner.strategy == a.strategy)
                .map(|raw| -> Result<_> {
                    Ok(Price::from_decimal_dp(
                        decimal(&raw["data"], "LimitPrice")?,
                        precision,
                    )?)
                })
                .transpose()?,
            opening_gate: (online && external_first).then(|| opening_gate.clone()),
            callbacks: callbacks.clone(),
            restored_views: restored_views.clone(),
        })?;
    }
    if stage == "aggregate" {
        let error = node
            .start()
            .await
            .expect_err("Bare account buckets should expose the ownership mismatch");
        node.dispose();
        let reason = format!("{error:#}");
        ensure!(
            reason.contains("Unresolved positions")
                && reason.contains("venue_position_id=None")
                && link.count("Trader", "submit_rejected") == 0,
            "Unexpected aggregate control outcome: {reason}"
        );
        fs::write(
            work.join("aggregate.json"),
            serde_json::to_vec_pretty(&json!({"status":"BLOCKED","reason":reason}))?,
        )?;
        return Ok(());
    }
    let handle = node.handle();
    let run = async {
        let result=async {
            wait_for(||handle.is_running().then_some(())).await?;
            let mut manual_before_fill=Value::Null;
            if online {
                if !external_first {
                    wait_for(||(callbacks.borrow().len()==2).then_some(())).await?;
                }
                let report=status(original(&events,"order",72,"52")?,None,account,instrument,precision)?;
                let system=report.venue_order_id;
                send(ExecutionEvent::Report(ExecutionReport::Order(Box::new(report))))?;
                let (id,strategy,status)=wait_for(||by_venue(&cache.borrow(),account,instrument,system)).await?;
                ensure!(strategy.as_str()==EXTERNAL && status==OrderStatus::Accepted,
                    "Manual working order was assigned to a strategy");
                manual_before_fill=json!({"order":id,"strategy":strategy,"status":status});
                let fill=originals[2].fill(FillContext{instrument,account,strategy,client_order:id,position:"OWN-EXTERNAL-LONG".into()},precision)?;
                send(ExecutionEvent::Order(OrderEventAny::Filled(fill)))?;
                wait_for(||by_venue(&cache.borrow(),account,instrument,system)
                    .filter(|(_,_,status)|*status==OrderStatus::Filled)).await?;
                opening_gate.set(true);
                wait_for(||(callbacks.borrow().len()==2).then_some(())).await?;
                let expected=OWNERS.iter().zip(&originals).map(|(o,r)|json!({
                    "consumer":o.strategy,"strategy":o.strategy,"order":o.order,"trade":r.trade["data"]["TradeID"]
                })).collect::<Vec<_>>();
                ensure!(callbacks.borrow().len()==2 && expected.iter().all(|e|callbacks.borrow().contains(e)),
                    "Strategy received a fill for another owner");
            }
            if let Some((prior, close)) = &after_close_proof {
                let close_trade = text(&close.trade["data"], "TradeID")?;
                let close_system = venue(&close.order)?;
                let cache = cache.borrow();
                let resumed: Vec<Value> = OWNERS.iter().map(|o| (o.strategy, o.position))
                    .chain([(EXTERNAL, "OWN-EXTERNAL-LONG")])
                    .map(|(owner,id)| {
                        let pos = cache.position(&PositionId::from(id)).context("Missing recovered position")?;
                        ensure!(pos.strategy_id.as_str() == owner, "Recovered ownership changed");
                        Ok(json!({"strategy":owner,"position":id,"quantity":pos.quantity,
                            "trades":pos.events.iter().map(|f| f.trade_id).collect::<Vec<_>>() }))
                    }).collect::<Result<_>>()?;
                let previous = prior["positions_after"].as_array().context("Missing previous holdings")?;
                ensure!(resumed.iter().zip(previous).all(|(got, old)| {
                    ["strategy", "position", "quantity", "trades"].iter().all(|key| got[*key] == old[*key])
                }) && resumed.len() == previous.len(), "Recovered positions or fill identities changed");
                let closed = cache.position(&PositionId::from(a.position)).context("Closed strategy missing")?;
                let strategy_pnl = closed.realized_pnl.context("Missing restored PnL")?.as_decimal();
                let counter_pnl = decimal(&one(&events, "account", 124)?["data"], "CloseProfit")?
                    - decimal(&one(&events, "account", 94)?["data"], "CloseProfit")?;
                ensure!(
                    strategy_pnl == decimal(prior, "core_strategy_gross_pnl_cny")?
                        && counter_pnl == decimal(prior, "native_account_close_profit_cny")?
                        && by_venue(&cache, account, instrument, close_system)
                            == Some((A_CLOSE.into(), a.strategy.into(), OrderStatus::Filled))
                        && resumed[0]["trades"].as_array().is_some_and(|trades| trades.iter().filter(|id| *id == close_trade).count() == 1)
                        && callbacks.borrow().is_empty() && transport.commands.borrow().is_empty(),
                    "Recovery changed cost, duplicated a fill or submitted a new order"
                );
                return Ok(json!({"pid":std::process::id(),"positions":resumed,"close_trade":close_trade,
                    "strategy_pnl_cny":strategy_pnl.to_string(),"native_pnl_cny":counter_pnl.to_string(),
                    "new_orders":0,"strategy_fill_callbacks":0}));
            }
            let view=observe(&cache.borrow(),account,instrument,&originals)?;
            if !online {
                let expected = OWNERS.iter().zip(&originals).map(|(owner, raw)| json!({
                    "strategy":owner.strategy,"position":owner.position,"quantity":"1",
                    "trades":[raw.trade["data"]["TradeID"]],
                })).collect::<Vec<_>>();
                ensure!(restored_views.borrow().len() == expected.len()
                        && expected.iter().all(|row| restored_views.borrow().contains(row)),
                    "A strategy was unable to read its own recovered position");
            }
            if reduction {
                return reduction_result(&events, &cache, account, instrument, precision, &originals,
                    view, &callbacks, &transport, external_first).await;
            }
            ensure!(transport.commands.borrow().len()==if online {2}else{0}, "Unexpected submissions");
            let ambiguity = if owned_case {
                Value::Null
            } else {
                let ambiguous_close=Original::read(&events,100,"53")?;
                let candidates=cache.borrow().positions(None,Some(&instrument),None,Some(&account),Some(PositionSide::Long)).len();
                ensure!(ambiguous_close.trade["data"]["OffsetFlag"]=="3" && candidates==2,
                    "Manual close ambiguity control lacks two owners");
                json!({"candidate_long_positions":candidates,
                    "native_trade":ambiguous_close.trade["data"]["TradeID"],
                    "account_after_manual_close":{"long":1,"short":1},"strategy_assignment":"UNRESOLVED"})
            };
            Ok::<_,anyhow::Error>(json!({"pid":std::process::id(),"orders_and_positions":view,
                "manual_working":manual_before_fill,"callbacks":*callbacks.borrow(),
                "strategy_restored_views":*restored_views.borrow(),
                "transport_commands":transport.commands.borrow().len(),
                "ambiguous_manual_close":ambiguity}))
        }.await;
        handle.stop();
        result
    };
    let (lifecycle, result) = tokio::join!(node.run_with_mode(NodeRunMode::Hosted), run);
    node.dispose();
    lifecycle?;
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Recovery attempted a new order"
    );
    fs::write(
        work.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&result?)?,
    )?;
    Ok(())
}

pub(crate) fn run(capture: &str, output: &Path) -> Result<()> {
    let dir = super::race::fill::journal::run_directory(output, "localctp-ownership")?;
    let exe = std::env::current_exe()?;
    let mut proof = Vec::new();
    let summary: Value =
        serde_json::from_slice(&fs::read(Path::new(capture).join("summary.json"))?)?;
    let mut stages = vec!["online", "aggregate", "restart"];
    let reduction = summary["mode"] != "ownership";
    if reduction {
        stages.extend(["reduce", "after-close"]);
    }
    for stage in stages {
        if stage == "aggregate" {
            fs::copy(dir.join("core.json"), dir.join("aggregate-core.json"))?;
        }
        let log = fs::File::create(dir.join(format!("{stage}.log")))?;
        let ok = Command::new(&exe)
            .args(["--localctp-ownership-worker", capture, stage])
            .arg(&dir)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?
            .success();
        ensure!(ok, "Ownership stage {stage} failed. See {}", dir.display());
        proof.push(serde_json::from_slice::<Value>(&fs::read(
            dir.join(format!("{stage}.json")),
        )?)?);
    }
    ensure!(
        proof[0]["pid"] != proof[2]["pid"]
            && proof[0]["orders_and_positions"] == proof[2]["orders_and_positions"],
        "Cold restart changed strategy or external ownership"
    );
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({
            "case":match summary["mode"].as_str() {
                Some("ownership-reduce-external-first") => "CTP-OWNED-REDUCTION-ORDER-045",
                Some("ownership-reduce") => "CTP-OWNED-REDUCTION-044",
                _ => "CTP-OWNERSHIP-042",
            },
            "capture":capture,"work":dir,"online":proof[0],"aggregate_control":proof[1],
            "restart":proof[2],"strategy_reduction":proof.get(3),"post_close_restart":proof.get(4),"assertions":"PASS",
        }))?,
    )?;
    Ok(())
}
