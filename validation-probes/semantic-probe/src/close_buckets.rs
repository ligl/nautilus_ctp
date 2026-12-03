//! Bounded candidate adapter ledger; the golden trace lives outside this module.
use super::*;
use nautilus_model::data::{Data, HasTsInit, custom::CustomDataTrait};
use std::{collections::HashMap, sync::Arc};

const BUCKET_DATA: &str = "CtpCloseAvailability";

pub(super) fn bucket_data_type() -> DataType {
    DataType::new(BUCKET_DATA, None, None)
}

#[derive(Clone, Debug, PartialEq)]
struct Availability {
    payload: Value,
    ts: UnixNanos,
}

impl HasTsInit for Availability {
    fn ts_init(&self) -> UnixNanos {
        self.ts
    }
}

impl CustomDataTrait for Availability {
    fn type_name(&self) -> &'static str {
        BUCKET_DATA
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn ts_event(&self) -> UnixNanos {
        self.ts
    }
    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.payload)?)
    }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

#[derive(Default)]
pub(super) struct Book {
    today: u64,
    yesterday: u64,
    frozen_today: u64,
    frozen_yesterday: u64,
    reservation: Option<(SubmitOrder, String, u64)>,
    fills: HashMap<String, Value>,
}
impl Book {
    pub(super) fn new(case: Option<&Value>) -> Result<Self> {
        let init = case.map(|c| &c["bucket_initial"]);
        let mut book = Self {
            today: init.and_then(|v| v["today"].as_u64()).unwrap_or(0),
            yesterday: init.and_then(|v| v["yesterday"].as_u64()).unwrap_or(0),
            ..Self::default()
        };
        if let Some(frame) = case.and_then(|c| c.get("bucket_restore")) {
            ensure!(
                frame["schema"] == 1 && frame["stage"] == "ACKNOWLEDGED",
                "RECOVERY_STAGE_UNKNOWN"
            );
            let cmd: SubmitOrder = serde_json::from_value(frame["command"].clone())?;
            book.reserve(&cmd)?;
            ensure!(
                frame["book"] == book.snapshot()
                    && frame["remaining"] == json!(book.reservation.as_ref().unwrap().2),
                "RECOVERY_FROZEN_MISMATCH"
            );
        }
        Ok(book)
    }
    pub(super) fn snapshot(&self) -> Value {
        json!({"today":self.today,"yesterday":self.yesterday,"frozen_today":self.frozen_today,
            "frozen_yesterday":self.frozen_yesterday,"available_today":self.today-self.frozen_today,
            "available_yesterday":self.yesterday-self.frozen_yesterday})
    }
    fn reserve(&mut self, cmd: &SubmitOrder) -> Result<String> {
        ensure!(
            self.reservation.is_none(),
            "Singleton reservation probe only"
        );
        ensure!(
            cmd.order_init.order_side == OrderSide::Sell
                && cmd.order_init.reduce_only
                && cmd.position_id == Some(pid()),
            "CLOSE_REQUIRES_SELL_REDUCE_ONLY_POSITION"
        );
        let tags: Vec<String> = cmd
            .order_init
            .tags
            .as_ref()
            .map(|t| t.iter().map(ToString::to_string).collect())
            .unwrap_or_default();
        let offset = parse_ctp_offset(&tags)?;
        let qty: u64 = cmd.order_init.quantity.as_decimal().to_string().parse()?;
        ensure!(qty > 0, "Positive integral quantity required");
        match offset.as_str() {
            "CLOSE_TODAY" => {
                ensure!(qty <= self.today - self.frozen_today, "INSUFFICIENT_TODAY");
                self.frozen_today += qty;
            }
            "CLOSE_YESTERDAY" => {
                ensure!(
                    qty <= self.yesterday - self.frozen_yesterday,
                    "INSUFFICIENT_YESTERDAY"
                );
                self.frozen_yesterday += qty;
            }
            _ => bail!("Only explicit close buckets supported in this probe"),
        }
        self.reservation = Some((cmd.clone(), offset.clone(), qty));
        Ok(offset)
    }
    fn fill(&mut self, fill: &OrderFilled) -> Result<&'static str> {
        let key = fill.trade_id.to_string();
        let payload = json!({"account":fill.account_id,"instrument":fill.instrument_id,
            "order":fill.client_order_id,"venue_order":fill.venue_order_id,"position":fill.position_id,
            "side":fill.order_side,"qty":fill.last_qty,"price":fill.last_px,"ts_event":fill.ts_event,
            "fee":fill.commission});
        if let Some(previous) = self.fills.get(&key) {
            ensure!(*previous == payload, "CONFLICTING_FILL_PAYLOAD");
            return Ok("DUPLICATE");
        }
        let (cmd, offset, remaining) = self
            .reservation
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No reservation"))?;
        ensure!(
            fill.client_order_id == cmd.client_order_id
                && fill.position_id == Some(pid())
                && fill.account_id == account()
                && fill.instrument_id == instrument()
                && fill.order_side == OrderSide::Sell,
            "Fill must bind to the close reservation"
        );
        let qty: u64 = fill.last_qty.as_decimal().to_string().parse()?;
        ensure!(qty > 0 && qty <= *remaining, "Fill exceeds reservation");
        if offset == "CLOSE_TODAY" {
            self.today -= qty;
            self.frozen_today -= qty;
        } else {
            self.yesterday -= qty;
            self.frozen_yesterday -= qty;
        }
        *remaining -= qty;
        self.fills.insert(key, payload);
        Ok("APPLIED")
    }
    fn cancel(&mut self, id: ClientOrderId) -> Result<()> {
        let (cmd, offset, remaining) = self
            .reservation
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No reservation"))?;
        ensure!(id == cmd.client_order_id, "Cancel must bind to reservation");
        if offset == "CLOSE_TODAY" {
            self.frozen_today -= *remaining;
        } else {
            self.frozen_yesterday -= *remaining;
        }
        *remaining = 0;
        Ok(())
    }
}
fn send(event: OrderEventAny) -> Result<()> {
    get_exec_event_sender()
        .send(ExecutionEvent::Order(event))
        .map_err(|_| anyhow::anyhow!("Execution queue closed"))
}
impl Shared {
    pub(super) fn resuming_bucket(&self) -> bool {
        self.fee
            .as_ref()
            .is_some_and(|c| c["resume_accepted"] == true)
    }

    pub(super) fn public_bucket_data(&self) -> bool {
        self.fee
            .as_ref()
            .is_some_and(|c| c["public_bucket_data"] == true)
    }

    pub(super) fn publish_bucket(&self, phase: &str, ts: UnixNanos) -> Result<()> {
        if !self.public_bucket_data() {
            return Ok(());
        }
        let availability = Availability {
            payload: json!({"account":account(),"instrument":instrument(),"position":pid(),
                "phase":phase,"book":self.buckets.borrow().snapshot()}),
            ts,
        };
        get_data_event_sender()
            .send(DataEvent::Data(Data::Custom(CustomData::from_arc(
                Arc::new(availability),
            ))))
            .map_err(|_| anyhow::anyhow!("Availability data queue closed"))
    }

    pub(super) fn bucket_error(&self, error: anyhow::Error) {
        self.event("bucket_harness_error", json!(format!("{error:#}")));
        self.stop();
    }
}
impl Trader {
    pub(super) fn bucket_submit(&self, cmd: SubmitOrder, ts: UnixNanos) -> Result<()> {
        let decision = self.state.buckets.borrow_mut().reserve(&cmd);
        match decision {
            Ok(offset) => {
                self.state.event(
                    "bucket_transport_submit",
                    json!({"offset":offset,"command":cmd}),
                );
                send(OrderEventAny::Accepted(OrderAccepted::new(
                    cmd.trader_id,
                    cmd.strategy_id,
                    cmd.instrument_id,
                    cmd.client_order_id,
                    VenueOrderId::from(cmd.client_order_id.as_str()),
                    account(),
                    UUID4::new(),
                    ts,
                    ts,
                    false,
                )))?;
                self.state.publish_bucket("accepted", ts)
            }
            Err(error) => {
                self.state.event(
                    "bucket_adapter_reject",
                    json!({"reason":error.to_string(),"command":cmd}),
                );
                send(OrderEventAny::Rejected(OrderRejected::new(
                    cmd.trader_id,
                    cmd.strategy_id,
                    cmd.instrument_id,
                    cmd.client_order_id,
                    account(),
                    error.to_string().into(),
                    UUID4::new(),
                    ts,
                    ts,
                    false,
                    false,
                )))
            }
        }
    }
    pub(super) fn bucket_cancel(&self, cmd: CancelOrder, ts: UnixNanos) -> Result<()> {
        self.state.event(
            "bucket_transport_cancel",
            json!({"command":cmd,
            "book_before_ack":self.state.buckets.borrow().snapshot()}),
        );
        // Mock counter acknowledges immediately; normalization releases on this fact,
        // not on a mere cancel request. Delayed/rejected acknowledgments are untested.
        let ack = OrderCanceled::new(
            cmd.trader_id,
            cmd.strategy_id,
            cmd.instrument_id,
            cmd.client_order_id,
            UUID4::new(),
            ts,
            ts,
            false,
            cmd.venue_order_id,
            Some(account()),
            Some("SYNTHETIC_CANCEL_ACK".into()),
        );
        self.state.event("bucket_input_cancel_ack", json!(ack));
        self.state
            .buckets
            .borrow_mut()
            .cancel(ack.client_order_id)?;
        send(OrderEventAny::Canceled(ack))?;
        self.state.publish_bucket("canceled", ts)
    }
}
impl ProbeStrategy {
    pub(super) fn consume_bucket(&mut self, data: &CustomData) -> Result<()> {
        let Some(availability) = data.data.as_any().downcast_ref::<Availability>() else {
            return Ok(());
        };
        ensure!(
            self.state.public_bucket_data(),
            "Unexpected public bucket data"
        );
        let payload = &availability.payload;
        ensure!(
            payload["account"] == json!(account())
                && payload["instrument"] == json!(instrument())
                && payload["position"] == json!(pid()),
            "Availability scope does not match strategy position"
        );
        let phase = payload["phase"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing availability phase"))?;
        let expected_phase = match self.public_bucket_phase.as_deref() {
            None if self.state.resuming_bucket() => "restored",
            None => "initial",
            Some("initial") => "accepted",
            Some("accepted") => "filled",
            Some("restored") => "filled",
            Some("filled") => "canceled",
            _ => bail!("Unexpected extra availability snapshot"),
        };
        ensure!(
            phase == expected_phase,
            "Out-of-order availability phase: {phase}"
        );
        self.public_bucket_phase = Some(phase.into());
        self.state.event("bucket_public_observed", payload.clone());
        if phase == "restored" {
            return self.bucket_inject_fill();
        }
        if phase == "initial" {
            let row = self.state.fee.as_ref().unwrap()["order"].clone();
            let tags: Vec<String> = serde_json::from_value(row["tags"].clone())?;
            let offset = parse_ctp_offset(&tags)?;
            let field = match offset.as_str() {
                "CLOSE_TODAY" => "available_today",
                "CLOSE_YESTERDAY" => "available_yesterday",
                _ => bail!("Unexpected close intent"),
            };
            let qty = s(&row, "quantity").parse::<u64>()?;
            let available = payload["book"][field]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("Missing public availability"))?;
            self.state.event(
                "bucket_public_decision",
                json!({"offset":offset,"quantity":qty,"available":available}),
            );
            if qty <= available {
                self.submit_probe_order(&row)?;
            } else {
                self.state.event(
                    "bucket_public_skip",
                    json!({"offset":offset,"quantity":qty,"available":available}),
                );
                self.state.stop();
            }
        }
        if phase == "canceled" && self.public_cancel_seen {
            self.state.stop();
        }
        Ok(())
    }

    pub(super) fn bucket_checkpoint(&self, phase: &str) -> Result<()> {
        let row = &self.state.fee.as_ref().unwrap()["order"];
        let id = ClientOrderId::from(s(row, "id"));
        let order=self.cache().order(&id).map(|o|json!({"id":o.client_order_id(),"strategy_id":o.strategy_id(),
            "status":o.status(),"filled":o.filled_qty().to_string(),"leaves":o.leaves_qty().to_string()}));
        let positions = self.cache().positions(
            None,
            Some(&instrument()),
            self.strategy_id().as_ref(),
            Some(&account()),
            None,
        );
        let legacy_book =
            (!self.state.public_bucket_data()).then(|| self.state.buckets.borrow().snapshot());
        self.state.event("bucket_checkpoint",json!({"phase":phase,"book":legacy_book,
            "core_order":order,"strategy_positions":positions.iter().map(|p|json!({"id":p.id,"strategy_id":p.strategy_id,
                "quantity":p.quantity.to_string(),"side":p.side,"realized_pnl":p.realized_pnl})).collect::<Vec<_>>()}));
        Ok(())
    }
    pub(super) fn bucket_accepted(&mut self) -> Result<()> {
        self.bucket_checkpoint("accepted")?;
        if self
            .state
            .fee
            .as_ref()
            .is_some_and(|c| c["stop_at_accepted"] == true)
        {
            let book = self.state.buckets.borrow();
            let (command, _, remaining) = book.reservation.as_ref().unwrap();
            self.state.event(
                "bucket_durable_state",
                json!({"schema":1,"stage":"ACKNOWLEDGED",
                "book":book.snapshot(),"command":command,"remaining":remaining}),
            );
            self.state.stop();
            return Ok(());
        }
        self.bucket_inject_fill()
    }
    pub(super) fn bucket_inject_fill(&mut self) -> Result<()> {
        let cmd = self
            .state
            .buckets
            .borrow()
            .reservation
            .as_ref()
            .unwrap()
            .0
            .clone();
        let ts = self.clock().timestamp_ns();
        let original = OrderFilled::new(
            cmd.trader_id,
            cmd.strategy_id,
            instrument(),
            cmd.client_order_id,
            VenueOrderId::from(cmd.client_order_id.as_str()),
            account(),
            TradeId::from("CLOSE-T1"),
            OrderSide::Sell,
            OrderType::Limit,
            Quantity::from("1"),
            Price::from("105"),
            Currency::CNY(),
            LiquiditySide::Taker,
            UUID4::new(),
            ts,
            ts,
            false,
            Some(pid()),
            Some(money("0")),
            None,
        );
        let repetitions = self.state.fee.as_ref().unwrap()["fill_repetitions"]
            .as_u64()
            .unwrap_or(1);
        for _ in 0..repetitions {
            let mut fill = original.clone();
            fill.event_id = UUID4::new();
            let disposition = self.state.buckets.borrow_mut().fill(&fill)?;
            self.state.event(
                "bucket_input_fill",
                json!({"disposition":disposition,"event":fill}),
            );
            send(OrderEventAny::Filled(fill))?;
            if disposition == "APPLIED" {
                self.state.publish_bucket("filled", ts)?;
            }
        }
        Ok(())
    }
    pub(super) fn bucket_resume(&mut self) -> Result<()> {
        let (id, command) = {
            let book = self.state.buckets.borrow();
            let cmd = &book.reservation.as_ref().unwrap().0;
            (cmd.client_order_id, cmd.clone())
        };
        let order = self
            .cache()
            .order(&id)
            .ok_or_else(|| anyhow::anyhow!("RECOVERY_ORDER_MISSING"))?;
        let mass = self.state.mass_input.borrow().clone();
        let mass = mass
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("RECOVERY_QUERY_MISSING"))?;
        let reports = mass.order_reports();
        let report = reports
            .get(&VenueOrderId::from(id.as_str()))
            .ok_or_else(|| anyhow::anyhow!("RECOVERY_QUERY_ORDER_MISSING"))?;
        ensure!(
            mass.reports_complete()
                && mass.lookback_start().is_none()
                && mass.account_id == account()
                && mass.client_id == client()
                && report.client_order_id == Some(id)
                && report.account_id == account()
                && report.instrument_id == command.instrument_id
                && report.order_status == OrderStatus::Accepted
                && report.quantity == command.order_init.quantity
                && report.filled_qty.is_zero(),
            "RECOVERY_QUERY_ORDER_MISMATCH"
        );
        ensure!(
            order.status() == OrderStatus::Accepted
                && order.init_event() == &command.order_init
                && order.account_id() == Some(account())
                && order.venue_order_id() == Some(report.venue_order_id)
                && order.strategy_id() == self.strategy_id().unwrap(),
            "RECOVERY_ORDER_INIT_OR_STATUS_MISMATCH"
        );
        let view = self.cache();
        // Verify the live kernel's restored indices, not just command JSON roundtrip.
        ensure!(
            view.position_id(&id) == Some(pid()) && view.client_id(&id) == Some(client()),
            "RECOVERY_INDEX_MISSING"
        );
        let positions = view.positions(
            None,
            Some(&instrument()),
            self.strategy_id().as_ref(),
            Some(&account()),
            None,
        );
        let book = self.state.buckets.borrow();
        ensure!(
            positions.len() == 1
                && positions[0].id == pid()
                && positions[0].side == PositionSide::Long
                && positions[0].quantity
                    == Quantity::from((book.today + book.yesterday).to_string().as_str()),
            "RECOVERY_POSITION_MISMATCH"
        );
        drop(book);
        self.state.event("bucket_recovery_ready",json!({"order_id":id,"tags":order.tags(),"position_id":command.position_id,"state":"READY"}));
        if self.state.gate_mode().is_some() {
            self.state.gate.ready.set(true);
            return Ok(());
        }
        if self.state.public_bucket_data() {
            return Ok(());
        }
        self.bucket_inject_fill()
    }
    pub(super) fn bucket_filled(&mut self, event: &OrderFilled) -> Result<()> {
        self.bucket_checkpoint("filled")?;
        self.cancel_order(event.client_order_id, Some(client()), None)
    }
}
