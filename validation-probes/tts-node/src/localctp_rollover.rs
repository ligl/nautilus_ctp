//! Replay LocalCTP native settlement and closing evidence into independent Core processes.
#[path = "tts_rollover_normalized.rs"]
pub(crate) mod normalized;

use super::*;
use crate::read_only::CtpCustomData;
use nautilus_common::{
    actor::DataActor,
    msgbus::{self, MessagingSwitchboard},
};
use nautilus_core::UUID4;
use nautilus_model::{
    data::{CustomData, Data, DataType},
    events::{OrderAccepted, OrderCanceled, OrderFilled, OrderSubmitted},
    identifiers::TraderId,
    orders::{LimitOrder, OrderAny},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{StrategyConfig, StrategyCore},
};
use std::{
    cell::RefCell,
    process::{Command, Stdio},
    sync::Arc,
};

const SYMBOL: &str = "rb2510";
const POS: &str = "LOCAL-CTP-RB-LONG";
const AVAILABILITY: &str = "CtpCloseAvailability";

struct Phase {
    total: u64,
    today: u64,
    yesterday: u64,
    frozen_yesterday: u64,
}

impl Phase {
    fn capture(events: &[Value], id: i32, day: &str) -> Result<Self> {
        Self::capture_symbol(events, id, day, SYMBOL)
    }

    fn capture_symbol(events: &[Value], id: i32, day: &str, symbol: &str) -> Result<Self> {
        let rows = query(events, "position", id)?;
        let mut phase = Self {
            total: 0,
            today: 0,
            yesterday: 0,
            frozen_yesterday: 0,
        };
        for event in rows {
            let row = &event["data"];
            ensure!(
                row["InstrumentID"] == symbol
                    && row["ExchangeID"] == "SHFE"
                    && row["TradingDay"] == day
                    && row["PosiDirection"] == "2"
                    && row["HedgeFlag"] == "1"
                    && row["LongFrozen"] == 0,
                "Unexpected LocalCTP inventory identity"
            );
            let number = |field: &str| {
                row[field]
                    .as_u64()
                    .with_context(|| format!("Missing {field}"))
            };
            let qty = number("Position")?;
            let today = number("TodayPosition")?;
            let frozen = number("ShortFrozen")?;
            match text(row, "PositionDate")? {
                "1" if qty == today && frozen == 0 => phase.today += qty,
                "2" if today == 0 && frozen <= qty => {
                    phase.yesterday += qty;
                    phase.frozen_yesterday += frozen;
                }
                _ => anyhow::bail!("Unable to reconstruct LocalCTP date bucket"),
            }
            phase.total += qty;
        }
        Ok(phase)
    }

    fn evidence(&self) -> Value {
        json!({"position_lots":self.total,"today":self.today,"yesterday":self.yesterday,
            "available_today":self.today,
            "frozen_yesterday":self.frozen_yesterday,"available_yesterday":self.yesterday-self.frozen_yesterday})
    }
}

#[derive(Debug)]
struct AvailabilityObserver {
    core: StrategyCore,
    instrument: nautilus_model::identifiers::InstrumentId,
    account: nautilus_model::identifiers::AccountId,
    observed: Rc<RefCell<Vec<Value>>>,
}

impl DataActor for AvailabilityObserver {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_data(
            DataType::new(AVAILABILITY, None, None),
            Some(ClientId::from("CTP-PROBE-MD")),
            None,
        );
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let payload = data
            .data
            .as_any()
            .downcast_ref::<CtpCustomData>()
            .context("Unexpected availability payload")?;
        ensure!(
            payload.payload["instrument"] == self.instrument.to_string()
                && payload.payload["account"] == self.account.as_str()
                && payload.payload["position"] == POS,
            "Availability delivered for a different position"
        );
        let position = self
            .cache()
            .position(&PositionId::from(POS))
            .context("Strategy could not read the original Core position")?;
        self.observed.borrow_mut().push(json!({
            "venue_snapshot":payload.payload,
            "core_position":{
                "id":position.id,"quantity":position.quantity,"side":position.side,
                "trade_ids":position.events.iter().map(|event| event.trade_id).collect::<Vec<_>>(),
            }
        }));
        Ok(())
    }
}

nautilus_strategy!(AvailabilityObserver);

fn row(events: &[Value], kind: &str, request: i32, reference: &str) -> Result<Value> {
    let matched: Vec<_> = query(events, kind, request)?
        .into_iter()
        .filter(|e| e["data"]["OrderRef"] == reference)
        .collect();
    let [event] = matched.as_slice() else {
        anyhow::bail!("Missing original LocalCTP {kind} row {reference}");
    };
    Ok((*event).clone())
}

fn detail(events: &[Value], request: i32) -> Result<Value> {
    let active: Vec<_> = query(events, "position_detail", request)?
        .into_iter()
        .filter(|e| e["data"]["Volume"] != 0)
        .collect();
    let [event] = active.as_slice() else {
        anyhow::bail!("Missing original carried detail");
    };
    Ok(event["data"].clone())
}

struct Exec<'a> {
    node: &'a nautilus_live::node::LiveNode,
    client: ClientId,
    id: nautilus_model::identifiers::InstrumentId,
    account: nautilus_model::identifiers::AccountId,
    precision: u8,
}
impl Exec<'_> {
    fn publish_availability(&self, phase: &Phase, label: &str, day: &str, ts: UnixNanos) {
        let payload = json!({
            "phase":label,"trading_day":day,"account":self.account,"instrument":self.id,
            "position":POS,"inventory":phase.evidence(),
        });
        msgbus::send_data(
            MessagingSwitchboard::data_engine_process_data(),
            Data::Custom(CustomData::from_arc(Arc::new(CtpCustomData {
                name: AVAILABILITY,
                payload,
                ts_event: ts,
                ts_init: ts,
            }))),
        );
    }
    fn apply(&self, event: OrderEventAny) {
        self.node
            .kernel()
            .exec_engine()
            .borrow_mut()
            .process(&event);
    }

    fn accept(&self, event: &Value, client_order: &str, side: OrderSide) -> Result<OrderAny> {
        let offset = if side == OrderSide::Buy { "0" } else { "4" };
        self.accept_report(event, client_order, side, offset)
    }

    fn accept_report(
        &self,
        event: &Value,
        client_order: &str,
        side: OrderSide,
        reported_offset: &str,
    ) -> Result<OrderAny> {
        let raw = &event["data"];
        ensure!(
            raw["CombOffsetFlag"] == reported_offset
                && raw["Direction"] == if side == OrderSide::Buy { "0" } else { "1" },
            "Order report changed opening or CloseYesterday intent"
        );
        let time = received(event)?;
        let id = client_order.into();
        let order: OrderAny = LimitOrder::new(
            TraderId::from("CTPCAPTURE-001"),
            "LocalRollover-001".into(),
            self.id,
            id,
            side,
            Quantity::from(1),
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
            Some(vec![if side == OrderSide::Buy {
                "ctp.offset=OPEN".into()
            } else {
                "ctp.offset=CLOSE_YESTERDAY".into()
            }]),
            UUID4::new(),
            time,
        )
        .into();
        self.node.kernel().cache().borrow_mut().add_order(
            order.clone(),
            Some(POS.into()),
            Some(self.client),
            false,
        )?;
        self.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            order.trader_id(),
            order.strategy_id(),
            self.id,
            id,
            self.account,
            UUID4::new(),
            time,
            time,
        )));
        self.apply(OrderEventAny::Accepted(OrderAccepted::new(
            order.trader_id(),
            order.strategy_id(),
            self.id,
            id,
            VenueOrderId::from(text(raw, "OrderSysID")?.trim()),
            self.account,
            UUID4::new(),
            time,
            time,
            true,
        )));
        Ok(order)
    }

    fn fill(&self, order: &OrderAny, raw_order: &Value, event: &Value) -> Result<()> {
        let raw = &event["data"];
        ensure!(
            raw["Volume"] == 1
                && raw_order["OrderSysID"] == raw["OrderSysID"]
                && raw_order["TradingDay"] == raw["TradingDay"]
                && raw_order["Direction"] == raw["Direction"]
                && raw_order["CombOffsetFlag"] == raw["OffsetFlag"],
            "Trade does not join original order and offset"
        );
        self.apply(OrderEventAny::Filled(OrderFilled::new(
            order.trader_id(),
            order.strategy_id(),
            self.id,
            order.client_order_id(),
            VenueOrderId::from(text(raw, "OrderSysID")?.trim()),
            self.account,
            TradeId::from(text(raw, "TradeID")?.trim()),
            order.order_side(),
            OrderType::Limit,
            Quantity::from(1),
            Price::from_decimal_dp(decimal(raw, "Price")?, self.precision)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            shanghai_time(text(raw, "TradeDate")?, text(raw, "TradeTime")?, 0)?,
            received(event)?,
            true,
            Some(POS.into()),
            None,
            None,
        )));
        Ok(())
    }

    fn cancel(&self, order: &OrderAny, event: &Value) -> Result<()> {
        let raw = &event["data"];
        ensure!(
            raw["OrderStatus"] == "5" && raw["VolumeTraded"] == 0,
            "Expected unfilled canceled CloseYesterday"
        );
        let time = received(event)?;
        self.apply(OrderEventAny::Canceled(OrderCanceled::new(
            order.trader_id(),
            order.strategy_id(),
            self.id,
            order.client_order_id(),
            UUID4::new(),
            time,
            time,
            true,
            Some(VenueOrderId::from(text(raw, "OrderSysID")?.trim())),
            Some(self.account),
            None,
        )));
        Ok(())
    }

    fn check(
        &self,
        phase: &Phase,
        order: &str,
        status: OrderStatus,
        fills: &[&Value],
    ) -> Result<()> {
        let cache = self.node.kernel().cache();
        let cache = cache.borrow();
        let order = cache
            .order(&order.into())
            .context("Missing Core local order")?;
        let position = cache
            .position(&POS.into())
            .context("Missing original Core position")?;
        ensure!(
            order.status() == status
                && position.quantity == Quantity::from(phase.total)
                && position.events.len() == fills.len()
                && position
                    .events
                    .iter()
                    .zip(fills)
                    .all(|(core, raw)| raw["TradeID"].as_str().map(str::trim)
                        == Some(core.trade_id.as_str())
                        && core.commission.is_none()),
            "Core invented a fill, changed the carried position, or lost the original strategy order"
        );
        Ok(())
    }
}

pub(crate) async fn worker(capture: &str, work: &Path, stage: &str) -> Result<()> {
    let summary: Value =
        serde_json::from_slice(&fs::read(Path::new(capture).join("summary.json"))?)?;
    let events = crate::read_only::strategy_bridge::rows(capture)?;
    ensure!(
        summary["status"] == "PASS"
            && summary["environment"] == "localctp"
            && summary["events"] == events.len(),
        "Expected complete successful LocalCTP capture"
    );
    let first = "20250408";
    let next = "20250409";
    let [today, carried, frozen, released, flat] = [
        Phase::capture(&events, 60, first)?,
        Phase::capture(&events, 130, next)?,
        Phase::capture(&events, 140, next)?,
        Phase::capture(&events, 150, next)?,
        Phase::capture(&events, 160, next)?,
    ];
    ensure!(
        (
            today.today,
            carried.yesterday,
            frozen.frozen_yesterday,
            released.frozen_yesterday,
            flat.total
        ) == (1, 1, 1, 0, 0),
        "LocalCTP date buckets did not follow the required sequence"
    );
    let d1 = detail(&events, 61)?;
    let d2 = detail(&events, 131)?;
    let open = row(&events, "trade", 63, "50")?;
    ensure!(
        d1["TradeID"] == open["data"]["TradeID"]
            && d2["TradeID"] == d1["TradeID"]
            && d1["OpenDate"] == first
            && d2["OpenDate"] == first
            && d2["TradingDay"] == next,
        "Carry changed identity"
    );
    let statements = query(&events, "settlement_statement", 17)?;
    ensure!(
        !statements.is_empty()
            && statements
                .iter()
                .all(|fragment| fragment["data"]["CurrencyID"] == "CNY"
                    && fragment["data"]["TradingDay"] == first)
            && statements
                .iter()
                .any(|fragment| fragment["data"]["content_bytes"]
                    .as_u64()
                    .is_some_and(|n| n > 0)),
        "Local settlement does not establish the scratch account currency"
    );
    let mut risk_account = one(&events, "account", 44)?.clone();
    ensure!(
        matches!(
            risk_account["data"]["CurrencyID"].as_str(),
            Some("" | "CNY")
        ),
        "Local account currency conflicts with the settlement"
    );
    // For execution replay only, seed spendable cash from Available. The scratch account's
    // pre-order Balance and Available differ, so a full economic projection is out of scope.
    risk_account["data"]["CurrencyID"] = json!("CNY");
    risk_account["data"]["Balance"] = risk_account["data"]["Available"].clone();
    let mut replay = Replay::with_risk_account(events.clone(), SYMBOL, &risk_account, true)?;
    let client = ClientId::from("CTP-PROBE-TRADER");
    let instrument = replay.instrument.id;
    let account = replay.account.account_id;
    let precision = replay.instrument.price_precision;
    let time = received(&open)?;
    let mut mass = ExecutionMassStatus::new(client, account, instrument.venue, time, None);
    if stage == "rollover" {
        mass.add_position_reports(vec![PositionStatusReport::new(
            account,
            instrument,
            PositionSide::Long,
            Quantity::from(carried.total),
            time,
            time,
            None,
            Some(POS.into()),
            Some(decimal(&open["data"], "Price")?),
        )]);
    }
    replay.execution_mass = Some(Ok(mass));
    let (mut node, link) = build_node_with_database(
        replay,
        "LocalCTP-Rollover",
        Some(crate::file_cache::FileFactory::new(work.join("core.json"))),
    )?;
    let observed = Rc::new(RefCell::new(Vec::new()));
    node.add_strategy(AvailabilityObserver {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("RolloverObserver-001".into()),
            ..Default::default()
        }),
        instrument,
        account,
        observed: observed.clone(),
    })?;
    node.start().await?;
    let result = (|| -> Result<Value> {
        let engine = Exec {
            node: &node,
            client,
            id: instrument,
            account,
            precision,
        };
        match stage {
            "opening" => {
                let opening = row(&events, "order", 62, "50")?;
                let order = engine.accept(&opening, "LOCAL-OPEN-50", OrderSide::Buy)?;
                engine.fill(&order, &opening["data"], &open)?;
                engine.check(
                    &today,
                    "LOCAL-OPEN-50",
                    OrderStatus::Filled,
                    &[&open["data"]],
                )?;
                engine.publish_availability(&today, "opening", first, time);
                Ok(json!({"pid":std::process::id(),"day":first,"inventory":today.evidence()}))
            }
            "rollover" => {
                engine.check(
                    &carried,
                    "LOCAL-OPEN-50",
                    OrderStatus::Filled,
                    &[&open["data"]],
                )?;
                engine.publish_availability(
                    &carried,
                    "carried",
                    next,
                    received(one(&events, "account", 134)?)?,
                );
                let resting = row(&events, "order", 142, "70")?;
                let resting_order = engine.accept(&resting, "LOCAL-CY-70", OrderSide::Sell)?;
                engine.check(
                    &frozen,
                    "LOCAL-CY-70",
                    OrderStatus::Accepted,
                    &[&open["data"]],
                )?;
                engine.publish_availability(&frozen, "working", next, received(&resting)?);
                engine.cancel(&resting_order, &row(&events, "order", 152, "70")?)?;
                engine.check(
                    &released,
                    "LOCAL-CY-70",
                    OrderStatus::Canceled,
                    &[&open["data"]],
                )?;
                engine.publish_availability(
                    &released,
                    "canceled",
                    next,
                    received(&row(&events, "order", 152, "70")?)?,
                );
                let closing = row(&events, "order", 162, "100")?;
                let close = row(&events, "trade", 163, "100")?;
                let closing_order = engine.accept(&closing, "LOCAL-CY-100", OrderSide::Sell)?;
                engine.fill(&closing_order, &closing["data"], &close)?;
                engine.check(
                    &flat,
                    "LOCAL-CY-100",
                    OrderStatus::Filled,
                    &[&open["data"], &close["data"]],
                )?;
                engine.publish_availability(&flat, "closed", next, received(&close)?);
                Ok(
                    json!({"pid":std::process::id(),"day":next,"carried":carried.evidence(),
                    "working":frozen.evidence(),"canceled":released.evidence(),"closed":flat.evidence(),
                    "opening_trade":open["data"]["TradeID"],"closing_trade":close["data"]["TradeID"]}),
                )
            }
            _ => anyhow::bail!("Unexpected LocalCTP replay stage"),
        }
    })();
    node.stop().await?;
    node.dispose();
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "LocalCTP replay attempted new submission"
    );
    let mut result = result?;
    let expected = if stage == "opening" { 1 } else { 4 };
    ensure!(
        observed.borrow().len() == expected,
        "Strategy missed a public availability snapshot"
    );
    result["strategy_availability"] = json!(*observed.borrow());
    fs::write(
        work.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&result)?,
    )?;
    Ok(())
}

pub(crate) fn run(capture: &str, output: &Path) -> Result<()> {
    let directory = super::race::fill::journal::run_directory(output, "localctp-core-rollover")?;
    let exe = std::env::current_exe()?;
    let mut proof = Vec::new();
    for stage in ["opening", "rollover"] {
        let log = fs::File::create(directory.join(format!("{stage}.log")))?;
        let status = Command::new(&exe)
            .args(["--localctp-rollover-worker", capture, stage])
            .arg(&directory)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?;
        ensure!(
            status.success(),
            "LocalCTP stage {stage} failed; see {}",
            directory.display()
        );
        proof.push(serde_json::from_slice::<Value>(&fs::read(
            directory.join(format!("{stage}.json")),
        )?)?);
    }
    ensure!(
        proof[0]["pid"] != proof[1]["pid"],
        "LocalCTP recovery did not start a new Core process"
    );
    let opening = proof[0]["strategy_availability"]
        .as_array()
        .context("Missing opening strategy observations")?;
    let rollover = proof[1]["strategy_availability"]
        .as_array()
        .context("Missing rollover strategy observations")?;
    let expected = [
        ("opening", "20250408", "1", 1, 0),
        ("carried", "20250409", "1", 0, 1),
        ("working", "20250409", "1", 0, 0),
        ("canceled", "20250409", "1", 0, 1),
        ("closed", "20250409", "0", 0, 0),
    ];
    ensure!(
        opening.len() + rollover.len() == expected.len(),
        "Incomplete strategy trace"
    );
    for (row, (phase, day, qty, today, yesterday)) in opening.iter().chain(rollover).zip(expected) {
        let venue = &row["venue_snapshot"];
        let core = &row["core_position"];
        let original_id = &proof[1]["opening_trade"];
        let trades = if phase == "closed" {
            json!([original_id, proof[1]["closing_trade"]])
        } else {
            json!([original_id])
        };
        ensure!(
            venue["phase"] == phase
                && venue["trading_day"] == day
                && core["quantity"] == qty
                && core["id"] == POS
                && core["trade_ids"] == trades
                && venue["inventory"]["available_today"] == today
                && venue["inventory"]["available_yesterday"] == yesterday,
            "Strategy observation disagrees with the expected LocalCTP transition at {phase}"
        );
    }
    fs::write(
        output,
        serde_json::to_vec_pretty(
            &json!({"id":"CTP-LOCALCTP-ROLLOVER-032","assertions":"PASS",
        "capture":capture,"opening":proof[0],"rollover":proof[1],"new_orders_sent":0}),
        )?,
    )?;
    println!(
        "LocalCTP Core replay passed. Evidence: {}",
        output.display()
    );
    Ok(())
}
