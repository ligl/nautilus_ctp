//! Experiment-only account session gate and independent submitting strategy.
use super::*;

#[derive(Default)]
pub(super) struct State {
    pub(super) ready: Cell<bool>,
    pre_rejected: Cell<bool>,
    checked: Cell<bool>,
    post_accepted: Cell<bool>,
    fill_started: Cell<bool>,
}
impl Shared {
    pub(super) fn gate_mode(&self) -> Option<&str> {
        self.fee
            .as_ref()
            .and_then(|c| c["submit_gate_mode"].as_str())
    }
}
impl Trader {
    pub(super) fn gate_submit(&self, cmd: &SubmitOrder, ts: UnixNanos) -> Result<bool> {
        let Some(mode) = self.state.gate_mode() else {
            return Ok(false);
        };
        // Account/session check precedes business routing, independent of strategy and order IDs.
        let blocked = mode == "enforced" && !self.state.gate.ready.get();
        self.state.event(
            "gate_client_check",
            json!({"command":cmd,"ready":self.state.gate.ready.get(),
            "blocked":blocked,"book":self.state.buckets.borrow().snapshot()}),
        );
        let event = if blocked {
            OrderEventAny::Rejected(OrderRejected::new(
                cmd.trader_id,
                cmd.strategy_id,
                cmd.instrument_id,
                cmd.client_order_id,
                account(),
                "RECOVERY_REQUIRED".into(),
                UUID4::new(),
                ts,
                ts,
                false,
                false,
            ))
        } else {
            let tags: Vec<_> = cmd
                .order_init
                .tags
                .as_ref()
                .unwrap()
                .iter()
                .map(ToString::to_string)
                .collect();
            ensure!(
                parse_ctp_offset(&tags)? == "OPEN" && cmd.order_init.order_side == OrderSide::Buy,
                "Gate experiment only mocks new buy-open orders"
            );
            self.state.event(
                "gate_transport_submit",
                json!({"command":cmd,"ready":self.state.gate.ready.get()}),
            );
            OrderEventAny::Accepted(OrderAccepted::new(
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
            ))
        };
        get_exec_event_sender()
            .send(ExecutionEvent::Order(event))
            .map_err(|_| anyhow::anyhow!("Execution queue closed"))?;
        Ok(true)
    }
}
impl ProbeStrategy {
    pub(super) fn poll_recovery_gate(&mut self) -> Result<()> {
        if self.state.gate_mode().is_none() {
            return Ok(());
        }
        if self.state.gate.pre_rejected.get() && !self.state.gate.checked.get() {
            self.state.gate.checked.set(true);
            if let Err(error) = self.bucket_resume() {
                self.state.event(
                    "bucket_recovery_blocked",
                    json!({"state":"RECOVERY_REQUIRED","reason":format!("{error:#}")}),
                );
            }
        }
        if self.state.gate.post_accepted.get() && !self.state.gate.fill_started.replace(true) {
            self.bucket_inject_fill()?;
        }
        Ok(())
    }
}
#[derive(Debug)]
pub(super) struct GateStrategy {
    core: StrategyCore,
    state: Rc<Shared>,
    post_sent: bool,
}
impl GateStrategy {
    pub(super) fn new(state: Rc<Shared>) -> Self {
        Self {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("Gate-002".into()),
                oms_type: Some(OmsType::Hedging),
                ..Default::default()
            }),
            state,
            post_sent: false,
        }
    }
    fn attempt(&mut self, id: &str) -> Result<()> {
        let order = self.order().limit(
            instrument(),
            OrderSide::Buy,
            Quantity::from("1"),
            Price::from("100"),
            Some(TimeInForce::Day),
            None,
            None,
            Some(false),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(vec!["ctp.offset=OPEN".into()]),
            Some(ClientOrderId::from(id)),
        );
        self.state.event(
            "gate_strategy_attempt",
            json!({"id":id,"strategy":"Gate-002",
            "ready":self.state.gate.ready.get(),"checked":self.state.gate.checked.get()}),
        );
        self.submit_order(order, None, Some(client()), None)
    }
}
impl DataActor for GateStrategy {
    fn on_start(&mut self) -> Result<()> {
        self.clock().set_timer(
            "gate-attempt",
            Duration::from_millis(1),
            None,
            None,
            None,
            None,
            None,
        )?;
        self.attempt("GATE-PRE")
    }
    fn on_time_event(&mut self, _: &nautilus_common::timer::TimeEvent) -> Result<()> {
        if self.state.gate.checked.get() && !self.post_sent {
            self.post_sent = true;
            self.attempt("GATE-POST")?;
        }
        Ok(())
    }
}
nautilus_strategy!(GateStrategy, {
    fn on_order_rejected(&mut self, event: OrderRejected) {
        self.state.event("gate_strategy_rejected", json!(event));
        if event.client_order_id == ClientOrderId::from("GATE-PRE") {
            self.state.gate.pre_rejected.set(true);
        } else {
            self.state.stop();
        }
    }
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        self.state.event("gate_strategy_accepted", json!(event));
        if event.client_order_id == ClientOrderId::from("GATE-PRE") {
            self.state.stop();
        } else {
            self.state.gate.post_accepted.set(true);
        }
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        self.state.event("gate_unexpected_denial", json!(event));
        self.state.stop();
    }
});
