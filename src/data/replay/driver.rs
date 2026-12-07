//! Nautilus actor boundary for the synchronous replay feed.
//!
//! The input topic is deliberately separate from published CtpTick data.
//! Input callbacks only queue snapshots. VirtualClock alerts execute the
//! production feed outside the DataEngine borrow.

use std::{any::Any, cell::RefCell, rc::Rc, sync::Arc};

use anyhow::{Context, Result, ensure};
use nautilus_common::{
    actor::{DataActor, DataActorConfig, DataActorCore},
    msgbus::{self, switchboard::MessagingSwitchboard},
    nautilus_actor,
    timer::TimeEvent,
};
use nautilus_core::UnixNanos;
use nautilus_model::data::{CustomData, Data, DataType, HasTsInit, custom::CustomDataTrait};

use super::{CtpReplayFeed, CtpTick};

const INPUT: &str = "CtpReplayInput";
const DISPATCH: &str = "ctp-replay-dispatch";
const CLOSE: &str = "ctp-replay-close";

/// Historical source envelope, distinct from the adapter's public CtpTick.
/// A source loader supplies the original snapshot fields and receipt time.
#[derive(Clone, Debug, PartialEq)]
pub struct CtpReplayInput(pub CtpTick);

impl CtpReplayInput {
    #[must_use]
    pub fn data_type() -> DataType {
        DataType::new(INPUT, None, None)
    }

    #[must_use]
    pub fn into_data(self) -> Data {
        Data::Custom(CustomData::new(Arc::new(self), Self::data_type()))
    }
}

impl HasTsInit for CtpReplayInput {
    fn ts_init(&self) -> UnixNanos { self.0.ts_init }
}

impl CustomDataTrait for CtpReplayInput {
    fn type_name_static() -> &'static str { INPUT }
    fn type_name(&self) -> &'static str { INPUT }
    fn as_any(&self) -> &dyn Any { self }
    fn ts_event(&self) -> UnixNanos { self.0.ts_event() }
    fn to_json(&self) -> Result<String> { self.0.to_json() }
    fn from_json(value: serde_json::Value) -> Result<Arc<dyn CustomDataTrait>> {
        Ok(Arc::new(Self(serde_json::from_value(value)?)))
    }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> { Arc::new(self.clone()) }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

#[derive(Debug, Default)]
struct RunState {
    received: u64,
    processed: u64,
    failure: Option<String>,
}

/// Retained run evidence. Call ensure_complete after the historical run:
/// DataActor callbacks can log an error without returning it from Engine::run.
#[derive(Clone, Debug, Default)]
pub struct CtpReplayStatus(Rc<RefCell<RunState>>);

impl CtpReplayStatus {
    pub fn ensure_complete(&self, expected: u64) -> Result<()> {
        let state = self.0.borrow();
        if let Some(error) = &state.failure {
            anyhow::bail!("CTP replay driver failed: {error}");
        }
        ensure!(state.received == expected && state.processed == expected,
            "CTP replay count mismatch: received {}, processed {}, expected {expected}",
            state.received, state.processed);
        Ok(())
    }
}

/// Register as a normal DataActor on a Nautilus historical engine. Its feed
/// must use that engine's kernel clock. This actor does not advance time.
pub struct CtpReplayDriver {
    core: DataActorCore,
    feed: CtpReplayFeed,
    pending: Vec<CtpTick>,
    scheduled_close: Option<UnixNanos>,
    status: CtpReplayStatus,
}

impl std::fmt::Debug for CtpReplayDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CtpReplayDriver")
            .field("pending", &self.pending.len())
            .field("scheduled_close", &self.scheduled_close)
            .finish_non_exhaustive()
    }
}

impl CtpReplayDriver {
    pub fn new(config: DataActorConfig, feed: CtpReplayFeed) -> Result<(Self, CtpReplayStatus)> {
        nautilus_model::data::custom::ensure_custom_data_json_registered::<CtpReplayInput>()?;
        let status = CtpReplayStatus::default();
        Ok((Self {
            core: DataActorCore::new(config),
            feed,
            pending: Vec::new(),
            scheduled_close: None,
            status: status.clone(),
        }, status))
    }

    fn schedule_close(&mut self) -> Result<()> {
        let next = self.feed.next_deadline();
        if next == self.scheduled_close { return Ok(()); }
        if self.clock().timer_exists(CLOSE) { self.clock().cancel_timer(CLOSE); }
        self.scheduled_close = next;
        if let Some(at) = next {
            self.clock().set_time_alert_ns(CLOSE, at, None, Some(false))?;
        }
        Ok(())
    }

    fn receive(&mut self, data: &CustomData) -> Result<()> {
        let input = data.data.as_any().downcast_ref::<CtpReplayInput>()
            .context("Unexpected CTP replay input")?;
        let now = self.clock().timestamp_ns();
        ensure!(input.0.ts_init == now, "CTP replay input timestamp mismatch");
        if self.pending.is_empty() {
            self.clock().set_time_alert_ns(DISPATCH, now, None, Some(false))?;
        }
        self.pending.push(input.0.clone());
        self.status.0.borrow_mut().received += 1;
        Ok(())
    }

    fn publish(data: Vec<Data>) {
        for item in data {
            msgbus::send_data(MessagingSwitchboard::data_engine_process_data(), item);
        }
    }

    fn dispatch(&mut self, event: &TimeEvent) -> Result<()> {
        ensure!(event.ts_event == self.clock().timestamp_ns(), "CTP replay timer clock mismatch");
        if event.name.as_str() == CLOSE {
            self.scheduled_close = None;
        }
        // Both alerts may be due at the same timestamp. Whichever callback
        // executes first drains the received prefix before closing the bar.
        // This preserves native MD's FIFO close-barrier contract.
        for tick in std::mem::take(&mut self.pending) {
            Self::publish(self.feed.ingest(tick)?);
            self.status.0.borrow_mut().processed += 1;
        }
        Self::publish(self.feed.close_due()?);
        self.schedule_close()
    }

    fn fail(&self, error: &anyhow::Error) {
        let mut state = self.status.0.borrow_mut();
        if state.failure.is_none() { state.failure = Some(format!("{error:#}")); }
        drop(state);
        self.shutdown_system(Some(format!("CTP replay driver: {error:#}")));
    }
}

nautilus_actor!(CtpReplayDriver);

impl DataActor for CtpReplayDriver {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_data(CtpReplayInput::data_type(), None, None);
        Ok(())
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let result = self.receive(data);
        if let Err(error) = &result { self.fail(error); }
        result
    }
    fn on_time_event(&mut self, event: &TimeEvent) -> Result<()> {
        let result = self.dispatch(event);
        if let Err(error) = &result { self.fail(error); }
        result
    }
    fn on_stop(&mut self) -> Result<()> {
        self.unsubscribe_data(CtpReplayInput::data_type(), None, None);
        self.clock().cancel_timers();
        self.scheduled_close = None;
        if !self.pending.is_empty() {
            let error = anyhow::anyhow!("Undispatched CTP replay input at stop");
            self.fail(&error);
            return Err(error);
        }
        Ok(())
    }
}
