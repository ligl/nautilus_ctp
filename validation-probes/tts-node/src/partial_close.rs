//! Cold replay of a bounded partial CloseToday, with a labelled field-shaped control.
use super::*;
use nautilus_core::UUID4;
use nautilus_model::{
    events::{OrderAccepted, OrderCanceled, OrderFilled, OrderSubmitted},
    identifiers::TraderId,
    orders::{LimitOrder, OrderAny},
};
use std::{
    collections::BTreeSet,
    process::{Command, Stdio},
};

const OPEN: &str = "CTP-PARTIAL-OPEN";
const CLOSE: &str = "CTP-PARTIAL-CLOSE";
const POS: &str = "CTP-PARTIAL-RB-LONG";
const CLIENT: &str = "CTP-PROBE-TRADER";

struct Scenario {
    opening_order: Value,
    opening_trades: Vec<Value>,
    close_order: Value,
    close_trades: Vec<Value>,
    position: Value,
    after_cancel: Value,
    canceled: Value,
    ts: UnixNanos,
}

fn number(row: &Value, field: &str) -> Result<u64> {
    row[field]
        .as_u64()
        .with_context(|| format!("Missing {field}"))
}

fn today_inventory(row: &Value) -> Result<(u64, u64, u64)> {
    let lots = number(row, "TodayPosition")?;
    let frozen = number(row, "ShortFrozen")?;
    Ok((
        lots,
        frozen,
        lots.checked_sub(frozen)
            .context("Today freeze exceeds inventory")?,
    ))
}

fn order_rows(events: &[Value], kind: &str, id: i32, reference: &str) -> Result<Vec<Value>> {
    Ok(query(events, kind, id)?
        .into_iter()
        .map(|e| &e["data"])
        .filter(|r| {
            r["InstrumentID"] == "rb2701"
                && r["ExchangeID"] == "SHFE"
                && r["OrderRef"].as_str().map(str::trim) == Some(reference)
        })
        .cloned()
        .collect())
}

fn original_ref(events: &[Value], id: i32) -> Result<&str> {
    let event = events
        .iter()
        .find(|e| e["kind"] == "test_insert" && e["request_id"] == id)
        .context("Missing bounded native insert")?;
    Ok(text(&event["data"], "OrderRef")?.trim())
}

fn load(events: &[Value], native: bool) -> Result<Scenario> {
    let opening = original_ref(events, 50)?;
    let closing = original_ref(events, 70)?;
    let [opening_order]: [Value; 1] = order_rows(events, "order", 62, opening)?
        .try_into()
        .ok()
        .context("Missing original opening order")?;
    let opening_trades = order_rows(events, "trade", 63, opening)?;
    let symbol = text(&opening_order, "InstrumentID")?;
    let (mut close_order, mut close_trades, mut position, mut after_cancel, mut canceled) =
        if native {
            ensure!(
                events
                    .iter()
                    .any(|row| row["kind"] == "test_partial_observation"
                        && row["data"]["same_order_still_partial"] == true
                        && row["data"]["execution_epoch_unchanged"] == true),
                "No complete native partial snapshot"
            );
            let [close]: [Value; 1] = order_rows(events, "order", 132, closing)?
                .try_into()
                .ok()
                .context("Missing partial order")?;
            let [canceled]: [Value; 1] = order_rows(events, "order", 142, closing)?
                .try_into()
                .ok()
                .context("Missing native canceled order")?;
            (
                close,
                order_rows(events, "trade", 133, closing)?,
                scoped_position(events, 130, symbol)?,
                scoped_position(events, 140, symbol)?,
                canceled,
            )
        } else {
            let [close]: [Value; 1] = order_rows(events, "order", 92, closing)?
                .try_into()
                .ok()
                .context("Missing unconditional close control")?;
            ensure!(
                close["OrderStatus"] == "0" && close["VolumeTraded"] == 4,
                "Control requires original four-lot full execution"
            );
            let trades = order_rows(events, "trade", 93, closing)?;
            ensure!(
                trades.len() == 1 && trades[0]["Volume"] == 4,
                "Expected one native four-lot close"
            );
            (
                close.clone(),
                trades,
                one(events, "position", 90)?["data"].clone(),
                one(events, "position", 90)?["data"].clone(),
                close,
            )
        };
    if !native {
        close_order["OrderStatus"] = json!("1");
        close_order["VolumeTraded"] = json!(1);
        close_order["VolumeTotal"] = json!(3);
        close_trades[0]["Volume"] = json!(1);
        position["Position"] = json!(3);
        position["TodayPosition"] = json!(3);
        position["ShortFrozen"] = json!(3);
        after_cancel = position.clone();
        after_cancel["ShortFrozen"] = json!(0);
        canceled = close_order.clone();
        canceled["OrderStatus"] = json!("5");
    }
    Ok(Scenario {
        opening_order,
        opening_trades,
        close_order,
        close_trades,
        position,
        after_cancel,
        canceled,
        ts: received(one(events, "account", 64)?)?,
    })
}

fn scoped_position(events: &[Value], request: i32, symbol: &str) -> Result<Value> {
    let positions: Vec<_> = query(events, "position", request)?
        .into_iter()
        .filter(|row| row["data"]["InstrumentID"] == symbol && row["data"]["Position"] != 0)
        .collect();
    let [position] = positions.as_slice() else {
        anyhow::bail!("Expected one nonempty position on the partial-close contract");
    };
    Ok(position["data"].clone())
}

impl Scenario {
    fn sizes(&self) -> Result<(u64, u64, u64)> {
        let original = number(&self.close_order, "VolumeTotalOriginal")?;
        let executed = number(&self.close_order, "VolumeTraded")?;
        let rest = number(&self.close_order, "VolumeTotal")?;
        ensure!(
            original == number(&self.opening_order, "VolumeTraded")?
                && self.opening_order["OrderStatus"] == "0"
                && self.close_order["OrderStatus"] == "1"
                && (2..=12).contains(&original)
                && executed > 0
                && rest > 0
                && executed.checked_add(rest) == Some(original),
            "Conflicting original and remaining order quantities"
        );
        let mut seen = BTreeSet::new();
        for (order, trades, expected, side, offset) in [
            (
                &self.opening_order,
                &self.opening_trades,
                original,
                "0",
                "0",
            ),
            (&self.close_order, &self.close_trades, executed, "1", "3"),
        ] {
            ensure!(
                order["Direction"] == side
                    && order["CombOffsetFlag"] == offset
                    && !text(order, "OrderSysID")?.trim().is_empty(),
                "Unexpected order identity or offset"
            );
            let mut sum = 0_u64;
            for trade in trades {
                ensure!(
                    trade["TradingDay"] == order["TradingDay"]
                        && trade["OrderRef"] == order["OrderRef"]
                        && trade["OrderSysID"] == order["OrderSysID"]
                        && trade["Direction"] == side
                        && trade["OffsetFlag"] == offset
                        && trade["HedgeFlag"] == "1"
                        && seen.insert(text(trade, "TradeID")?.trim())
                        && !text(trade, "TradeID")?.trim().is_empty(),
                    "Unexpected, ambiguous or duplicate trade"
                );
                let quantity = number(trade, "Volume")?;
                ensure!(
                    quantity > 0 && quantity <= expected,
                    "Invalid trade quantity"
                );
                sum = sum
                    .checked_add(quantity)
                    .context("Trade quantity overflow")?;
            }
            ensure!(sum == expected, "Reported execution has no matching trades");
        }
        for (p, frozen) in [(&self.position, rest), (&self.after_cancel, 0)] {
            ensure!(
                p["PosiDirection"] == "2"
                    && p["HedgeFlag"] == "1"
                    && p["InstrumentID"] == "rb2701"
                    && p["ExchangeID"] == "SHFE"
                    && p["TradingDay"] == self.close_order["TradingDay"]
                    && p["Position"] == rest
                    && p["TodayPosition"] == rest
                    && p["YdPosition"] == 0
                    && p["LongFrozen"] == 0
                    && p["ShortFrozen"] == frozen,
                "Position or freeze conflicts with the remaining order"
            );
        }
        ensure!(
            self.canceled["OrderStatus"] == "5"
                && self.canceled["VolumeTraded"] == executed
                && [
                    "TradingDay",
                    "OrderRef",
                    "ExchangeID",
                    "InstrumentID",
                    "OrderSysID",
                    "SessionID",
                    "FrontID"
                ]
                .iter()
                .all(|field| self.canceled[field] == self.close_order[field]),
            "Cancellation does not close the same remainder"
        );
        Ok((original, executed, rest))
    }
}

struct CoreInputs {
    id: nautilus_model::identifiers::InstrumentId,
    account: nautilus_model::identifiers::AccountId,
    precision: u8,
    ts: UnixNanos,
}

impl CoreInputs {
    fn order(&self, raw: &Value, client: &str, side: OrderSide, qty: u64) -> Result<OrderAny> {
        Ok(LimitOrder::new(
            TraderId::from("CTPCAPTURE-001"),
            "CtpPartial-001".into(),
            self.id,
            client.into(),
            side,
            Quantity::from(qty),
            Price::from_decimal_dp(decimal(raw, "LimitPrice")?, self.precision)?,
            TimeInForce::Day,
            None,
            false,
            side == OrderSide::Sell,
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
            Some(vec![if side == OrderSide::Sell {
                "ctp.offset=CLOSE_TODAY".into()
            } else {
                "ctp.offset=OPEN".into()
            }]),
            UUID4::new(),
            self.ts,
        )
        .into())
    }

    fn fill(&self, order: &OrderAny, trade: &Value) -> Result<OrderFilled> {
        Ok(OrderFilled::new(
            order.trader_id(),
            order.strategy_id(),
            self.id,
            order.client_order_id(),
            VenueOrderId::from(text(trade, "OrderSysID")?.trim()),
            self.account,
            TradeId::from(text(trade, "TradeID")?.trim()),
            order.order_side(),
            OrderType::Limit,
            Quantity::from(number(trade, "Volume")?),
            Price::from_decimal_dp(decimal(trade, "Price")?, self.precision)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            shanghai_time(text(trade, "TradeDate")?, text(trade, "TradeTime")?, 0)?,
            self.ts,
            true,
            Some(POS.into()),
            None,
            None,
        ))
    }
}

pub(crate) async fn worker(
    execution: &str,
    market: &str,
    work: &Path,
    mode: &str,
    stage: &str,
) -> Result<()> {
    ensure!(
        matches!(mode, "control" | "native") && matches!(stage, "seed" | "recover"),
        "Unexpected partial replay mode"
    );
    let native = mode == "native";
    let path = Path::new(execution);
    let summary: Value = serde_json::from_slice(&fs::read(path.join("summary.json"))?)?;
    let count = number(&summary, "orders_submitted")?;
    let events = capture(execution, "--partial-close-test", count)?;
    let mut scenario = load(&events, native)?;
    let mut rejected = Vec::new();
    if stage == "recover" {
        let correct = scenario.position["ShortFrozen"].clone();
        scenario.position["ShortFrozen"] = json!(0);
        ensure!(
            scenario.sizes().is_err(),
            "Partial replay accepted missing freeze"
        );
        scenario.position["ShortFrozen"] = correct;
        rejected.push("MISSING_FREEZE");
        let trade = scenario
            .close_trades
            .pop()
            .context("Missing closing trade")?;
        ensure!(
            scenario.sizes().is_err(),
            "Partial replay accepted missing close execution"
        );
        scenario.close_trades.push(trade.clone());
        rejected.push("MISSING_TRADE");
        scenario.close_trades.push(trade);
        ensure!(
            scenario.sizes().is_err(),
            "Partial replay accepted ambiguous closing trade"
        );
        scenario.close_trades.pop();
        rejected.push("DUPLICATE_TRADE");
        let remainder = scenario.close_order["VolumeTotal"].clone();
        scenario.close_order["VolumeTotal"] = json!(0);
        ensure!(
            scenario.sizes().is_err(),
            "Partial replay accepted conflicting leaves"
        );
        scenario.close_order["VolumeTotal"] = remainder;
        rejected.push("CONFLICTING_LEAVES");
    }
    let (original, executed, rest) = scenario.sizes()?;
    let metadata = crate::read_only::strategy_bridge::rows(market)?;
    let symbol = text(&scenario.opening_order, "InstrumentID")?;
    let funds = one(&events, "account", 44)?;
    let mut replay = if matches!(symbol, "rb2704" | "rb2709") {
        Replay::with_scoped_risk_account(metadata, symbol, funds)?
    } else {
        Replay::with_risk_account(metadata, symbol, funds, true)?
    };
    let inputs = CoreInputs {
        id: replay.instrument.id,
        account: replay.account.account_id,
        precision: replay.instrument.price_precision,
        ts: scenario.ts,
    };
    let client = ClientId::from(CLIENT);
    let venue = VenueOrderId::from(text(&scenario.close_order, "OrderSysID")?.trim());
    let mut mass =
        ExecutionMassStatus::new(client, inputs.account, inputs.id.venue, inputs.ts, None);
    if stage == "recover" {
        let mut report = OrderStatusReport::new(
            inputs.account,
            inputs.id,
            Some(CLOSE.into()),
            venue,
            Some(OrderSide::Sell),
            OrderType::Limit,
            TimeInForce::Day,
            OrderStatus::PartiallyFilled,
            Quantity::from(original),
            Quantity::from(executed),
            inputs.ts,
            inputs.ts,
            inputs.ts,
            None,
        )
        .with_reduce_only(true);
        report.price = Some(Price::from_decimal_dp(
            decimal(&scenario.close_order, "LimitPrice")?,
            inputs.precision,
        )?);
        report.venue_position_id = Some(POS.into());
        mass.add_order_reports(vec![report]);
    }
    replay.execution_mass = Some(Ok(mass));
    let db = crate::file_cache::FileFactory::new(work.join("core-cache.json"));
    let (mut node, link) = build_node_with_database(replay, "TTS-Partial-Close", Some(db))?;
    node.start().await?;
    ensure!(node.is_running(), "Core did not start");
    let cache = node.kernel().cache();
    let exec = node.kernel().exec_engine();
    let result = (|| -> Result<Value> {
        if stage == "seed" {
            for (raw, id, side) in [
                (&scenario.opening_order, OPEN, OrderSide::Buy),
                (&scenario.close_order, CLOSE, OrderSide::Sell),
            ] {
                let order = inputs.order(raw, id, side, original)?;
                cache.borrow_mut().add_order(
                    order.clone(),
                    Some(POS.into()),
                    Some(client),
                    false,
                )?;
                exec.borrow_mut()
                    .process(&OrderEventAny::Submitted(OrderSubmitted::new(
                        order.trader_id(),
                        order.strategy_id(),
                        inputs.id,
                        id.into(),
                        inputs.account,
                        UUID4::new(),
                        inputs.ts,
                        inputs.ts,
                    )));
                if side == OrderSide::Buy {
                    exec.borrow_mut()
                        .process(&OrderEventAny::Accepted(OrderAccepted::new(
                            order.trader_id(),
                            order.strategy_id(),
                            inputs.id,
                            id.into(),
                            VenueOrderId::from(text(raw, "OrderSysID")?.trim()),
                            inputs.account,
                            UUID4::new(),
                            inputs.ts,
                            inputs.ts,
                            true,
                        )));
                    for trade in &scenario.opening_trades {
                        exec.borrow_mut()
                            .process(&OrderEventAny::Filled(inputs.fill(&order, trade)?));
                    }
                }
            }
            let cache = cache.borrow();
            ensure!(
                cache.order(&CLOSE.into()).is_some_and(
                    |o| o.status() == OrderStatus::Submitted && o.venue_order_id().is_none()
                ) && cache
                    .position(&POS.into())
                    .is_some_and(|p| p.quantity == Quantity::from(original))
                    && cache
                        .order(&OPEN.into())
                        .is_some_and(|o| o.status() == OrderStatus::Filled),
                "The durable opening or unknown close was not seeded"
            );
            return Ok(
                json!({"pid":std::process::id(),"closing_status":"SUBMITTED","position_lots":original}),
            );
        }
        let order = cache
            .borrow()
            .order(&CLOSE.into())
            .context("Original closing order missing")?
            .clone();
        ensure!(
            order.status() == OrderStatus::Accepted
                && order.venue_order_id() == Some(venue)
                && order.filled_qty().is_zero(),
            "Status alone changed executed inventory"
        );
        let mut applied = BTreeSet::new();
        let mut duplicates = 0;
        for trade in scenario.close_trades.iter().chain(&scenario.close_trades) {
            let fill = inputs.fill(&order, trade)?;
            if applied.insert(fill.trade_id) {
                exec.borrow_mut().process(&OrderEventAny::Filled(fill));
            } else {
                duplicates += 1;
            }
        }
        {
            let cache = cache.borrow();
            ensure!(
                cache.order(&CLOSE.into()).is_some_and(|o| o.status()
                    == OrderStatus::PartiallyFilled
                    && o.filled_qty() == Quantity::from(executed)
                    && o.leaves_qty() == Quantity::from(rest)
                    && o.strategy_id() == order.strategy_id())
                    && cache
                        .position(&POS.into())
                        .is_some_and(|p| p.quantity == Quantity::from(rest)
                            && p.events.len() == scenario.opening_trades.len() + applied.len()
                            && p.events.iter().all(|e| e.commission.is_none())),
                "Core partial fill inventory differs from the broker shape"
            );
        }
        exec.borrow_mut()
            .process(&OrderEventAny::Canceled(OrderCanceled::new(
                order.trader_id(),
                order.strategy_id(),
                inputs.id,
                CLOSE.into(),
                UUID4::new(),
                inputs.ts,
                inputs.ts,
                true,
                Some(venue),
                Some(inputs.account),
                None,
            )));
        let cache = cache.borrow();
        ensure!(
            cache
                .order(&CLOSE.into())
                .is_some_and(|o| o.status() == OrderStatus::Canceled
                    && o.filled_qty() == Quantity::from(executed))
                && cache
                    .position(&POS.into())
                    .is_some_and(|p| p.quantity == Quantity::from(rest)),
            "Canceled remainder changed executed inventory"
        );
        let (holding, frozen, available) = today_inventory(&scenario.position)?;
        let (released_holding, released_frozen, released_available) =
            today_inventory(&scenario.after_cancel)?;
        Ok(
            json!({"pid":std::process::id(),"after_partial":{"status":"PARTIALLY_FILLED",
            "filled_lots":executed,"leaves_lots":rest,"position_lots":holding,"frozen_today":frozen,"available_today":available},
            "after_cancel":{"status":"CANCELED","position_lots":released_holding,"frozen_today":released_frozen,
                "available_today":released_available},
            "duplicate_fills_skipped":duplicates,"closing_commission":"UNKNOWN","rejected_inputs":rejected}),
        )
    })();
    node.stop().await?;
    node.dispose();
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Recovery attempted to resend an order"
    );
    fs::write(
        work.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&result?)?,
    )?;
    Ok(())
}

pub(crate) fn run(execution: &str, market: &str, output: &Path, mode: &str) -> Result<()> {
    let work = super::race::fill::journal::run_directory(output, "tts-partial-close")?;
    let exe = std::env::current_exe()?;
    let mut records = Vec::new();
    for stage in ["seed", "recover"] {
        let log = fs::File::create(work.join(format!("{stage}.log")))?;
        let status = Command::new(&exe)
            .args(["--tts-partial-close-worker", execution, market, mode, stage])
            .arg(&work)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?;
        ensure!(
            status.success(),
            "Partial recovery stage {stage} failed. See {}",
            work.display()
        );
        records.push(serde_json::from_slice::<Value>(&fs::read(
            work.join(format!("{stage}.json")),
        )?)?);
    }
    ensure!(
        records[0]["pid"] != records[1]["pid"],
        "Expected two separate Core processes"
    );
    fs::write(
        output,
        serde_json::to_string_pretty(&json!({"id":"CTP-PARTIAL-CLOSE-030","assertions":"PASS",
        "source":if mode=="native" {"NATIVE_PARTIAL_QUERY"} else {"FIELD_SHAPED_VARIANT_OF_NATIVE_FULL_FILL"},
        "capture":execution,"seed":records[0],"recovery":records[1],"resubmissions":0}))?
            + "\n",
    )?;
    println!(
        "Partial recovery {mode} passed. Evidence in {}",
        output.display()
    );
    Ok(())
}
