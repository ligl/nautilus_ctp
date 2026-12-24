//! Synchronous CTP replay client and feed for Nautilus historical runtimes.
//!
//! The client handles normal DataEngine commands; its paired feed is driven
//! only by the historical runtime at virtual receipt/close times. No native
//! session, separate aggregation algorithm or realtime receipt is involved.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use nautilus_common::{
    clients::DataClient,
    clock::Clock,
    messages::data::{
        RequestBars, RequestCustomData, SubscribeBars, SubscribeBookDeltas, SubscribeBookDepth,
        SubscribeCustomData, SubscribeQuotes, SubscribeTrades, UnsubscribeBars, UnsubscribeBookDeltas,
        UnsubscribeBookDepth, UnsubscribeCustomData, UnsubscribeQuotes, UnsubscribeTrades,
    },
};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{BarType, Data, DataType, custom::ensure_custom_data_json_registered},
    identifiers::{ClientId, InstrumentId, Venue},
    instruments::FuturesContract,
};

use crate::{
    calendar::TradingCalendar,
    common::{enums::{ctp_venue, split_future_id}, parse::validate_definition},
    history_source,
    market_data::{CtpBar, CtpTick, RawMarketData},
};
use super::{
    bars, history, require_market_product,
    projection::{InstrumentData, MarketCalendar},
    subscriptions::{BookChannel, Subscriptions, require_bar_calendar, supported_book_depth},
};

mod driver;
pub use driver::{CtpReplayDriver, CtpReplayInput, CtpReplayStatus};
pub use super::bars::{CtpBarClosePolicy, CtpBarDiagnostics};

struct ReplayState {
    markets: BTreeMap<InstrumentId, InstrumentData<'static, u64>>,
    sequence: u64,
    started: bool,
    retired_bars: BTreeMap<BarType, CtpBarDiagnostics>,
}

/// DataClient registered with Nautilus DataEngine for historical CTP snapshots.
/// It never connects to a broker. Register the same instrument definitions in
/// the host engine before starting. The client and feed have one shared state.
pub struct CtpReplayDataClient {
    client_id: ClientId,
    history_source: Option<Arc<dyn history_source::BarHistorySource>>,
    history_responses: history::ReplayResponses,
    state: Rc<RefCell<ReplayState>>,
    clock: Rc<RefCell<dyn Clock>>,
}

/// Historical runtime boundary. The host must dispatch the returned Data
/// through DataEngine after releasing the input callback's engine borrow.
#[derive(Clone)]
pub struct CtpReplayFeed {
    state: Rc<RefCell<ReplayState>>,
    clock: Rc<RefCell<dyn Clock>>,
}

impl CtpReplayDataClient {
    pub fn new(
        client_id: ClientId,
        instruments: Vec<FuturesContract>,
        calendar: Arc<TradingCalendar>,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<(Self, CtpReplayFeed)> {
        Self::with_close_policy(client_id, instruments, calendar, clock, CtpBarClosePolicy::default())
    }

    /// Experimental replay budgets use the same production BarSeries.
    pub fn with_close_policy(
        client_id: ClientId,
        instruments: Vec<FuturesContract>,
        calendar: Arc<TradingCalendar>,
        clock: Rc<RefCell<dyn Clock>>,
        policy: CtpBarClosePolicy,
    ) -> Result<(Self, CtpReplayFeed)> {
        ensure!(!instruments.is_empty(), "CTP replay instruments are empty");
        ensure_custom_data_json_registered::<CtpTick>()?;
        CtpBar::register_json()?;
        let mut markets = BTreeMap::new();
        for instrument in instruments {
            let id = instrument.id;
            validate_definition(id, &instrument)?;
            let exchange = split_future_id(&id)?.1;
            let definition = calendar.exchange(exchange).context("Missing replay exchange calendar")?;
            ensure!(definition.timezone() == "Asia/Shanghai", "Invalid CTP calendar timezone");
            require_market_product(&instrument, definition)?;
            let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Shared(calendar.clone(), exchange));
            market.bar_close_policy = policy;
            ensure!(markets.insert(id, market).is_none(), "Duplicate replay instrument {id}");
        }
        let state = Rc::new(RefCell::new(ReplayState { markets, sequence: 0, started: false, retired_bars: BTreeMap::new() }));
        #[cfg(feature = "md-store")]
        let history_source = Some(Arc::new(crate::md_store::default_history(calendar)) as Arc<dyn history_source::BarHistorySource>);
        #[cfg(not(feature = "md-store"))]
        let history_source = None;
        Ok((
            Self {
                client_id, history_source, state: state.clone(), clock: clock.clone(),
                history_responses: history::ReplayResponses::new(client_id, clock.clone()),
            },
            CtpReplayFeed { state, clock },
        ))
    }

    /// Supplies standard Bar history for deterministic requests during replay.
    #[must_use]
    pub fn with_history_source(mut self, source: Arc<dyn history_source::BarHistorySource>) -> Self {
        self.history_source = Some(source);
        self
    }

    fn validate_history_series(&self, kind: BarType) -> Result<()> {
        let id = kind.instrument_id();
        ensure!(self.state.borrow().markets.contains_key(&id),
            "Unconfigured replay instrument {id}");
        Ok(())
    }

    // Stage all changes before adopting any, as in the native client.
    fn change(
        &self,
        ids: &[InstrumentId],
        mut apply: impl FnMut(&InstrumentData<'static, u64>, &mut Subscriptions) -> Result<()>,
    ) -> Result<()> {
        ensure!(!ids.is_empty(), "CTP replay subscription has no instruments");
        let mut state = self.state.borrow_mut();
        let mut changes = BTreeMap::new();
        for id in ids {
            let market = state.markets.get(id).context("Unconfigured replay instrument")?;
            let desired = changes.entry(*id).or_insert_with(|| market.desired.clone());
            apply(market, desired)?;
        }
        let sequence = state.sequence;
        for (id, desired) in changes {
            state.markets.get_mut(&id).expect("validated instrument").configure(desired, sequence);
        }
        Ok(())
    }

    fn set_bars(&self, types: &[BarType], subscribe: bool, custom: bool) -> Result<()> {
        ensure!(!types.is_empty(), "CTP replay bar subscription has no bar types");
        let timestamp = self.clock.borrow().timestamp_ns();
        let mut state = self.state.borrow_mut();
        let mut changes = BTreeMap::new();
        for &kind in types {
            let id = kind.instrument_id();
            let market = state.markets.get(&id).context("Unconfigured replay instrument")?;
            let period = bars::period(kind, id)?;
            if subscribe {
                let calendar = market.calendar.get();
                require_bar_calendar(&market.instrument, calendar, period, timestamp)?;
            }
            let desired = changes.entry(id).or_insert_with(|| market.desired.clone());
            desired.set_bar(kind, period, subscribe, custom)?;
        }
        let sequence = state.sequence;
        for (id, desired) in changes {
            // Nautilus actors unsubscribe on stop, before the caller can
            // inspect run evidence. Retain only bounded aggregate totals,
            // not the retired subscription or its windows.
            let state = &mut *state;
            let market = state.markets.get_mut(&id).expect("validated instrument");
            for (&kind, (subscription, series)) in &market.bars {
                if desired.bars.get(&kind).is_none_or(|sub| sub.instance != *subscription) {
                    let mut snapshot = series.diagnostics();
                    // Explicit cancellation discards pending windows.
                    snapshot.invalidated_quantity += snapshot.pending_quantity;
                    snapshot.pending_quantity = 0;
                    accumulate(state.retired_bars.entry(kind).or_default(), snapshot);
                }
            }
            market.configure(desired, sequence);
        }
        Ok(())
    }

    fn set_custom(&self, kind: &DataType, subscribe: bool) -> Result<()> {
        if kind.type_name() == "CtpBar" {
            let bar_type = CtpBar::parse_data_type(kind)?;
            return self.set_bars(&[bar_type], subscribe, true);
        }
        let id = self.state.borrow().markets.keys().copied()
            .find(|&id| *kind == CtpTick::data_type(id)).context("Unknown CTP replay data type")?;
        self.change(&[id], |_, desired| desired.set_raw(subscribe))
    }
}

#[async_trait(?Send)]
impl DataClient for CtpReplayDataClient {
    fn client_id(&self) -> ClientId { self.client_id }
    fn venue(&self) -> Option<Venue> { Some(ctp_venue()) }
    fn start(&mut self) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if !state.started {
            // stop() interrupts coverage and clears admission, but retains
            // subscription intent and the source watermark. Re-adopt the
            // intent at the current ordinal, just as a new MD generation does.
            let sequence = state.sequence;
            for market in state.markets.values_mut() {
                market.configure(market.desired.clone(), sequence);
            }
            state.started = true;
        }
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        self.history_responses.interrupt();
        let mut state = self.state.borrow_mut();
        state.started = false;
        for market in state.markets.values_mut() {
            market.disconnected();
        }
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        self.history_responses.interrupt();
        let mut state = self.state.borrow_mut();
        state.started = false;
        state.sequence = 0;
        state.retired_bars.clear();
        for market in state.markets.values_mut() {
            let mut next = InstrumentData::<u64>::new(market.instrument.clone(), market.calendar.clone());
            next.bar_close_policy = market.bar_close_policy;
            *market = next;
        }
        Ok(())
    }
    fn dispose(&mut self) -> Result<()> { self.reset() }
    fn is_connected(&self) -> bool { self.state.borrow().started }
    fn is_disconnected(&self) -> bool { !self.is_connected() }

    fn subscribe_instruments(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstruments) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstruments")
    }

    fn subscribe_instrument(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrument) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrument")
    }

    fn subscribe_mark_prices(&mut self, _cmd: nautilus_common::messages::data::SubscribeMarkPrices) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeMarkPrices")
    }

    fn subscribe_index_prices(&mut self, _cmd: nautilus_common::messages::data::SubscribeIndexPrices) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeIndexPrices")
    }

    fn subscribe_funding_rates(&mut self, _cmd: nautilus_common::messages::data::SubscribeFundingRates) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeFundingRates")
    }

    fn subscribe_instrument_status(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrumentStatus) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrumentStatus")
    }

    fn subscribe_instrument_close(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrumentClose) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrumentClose")
    }

    fn subscribe_option_greeks(&mut self, _cmd: nautilus_common::messages::data::SubscribeOptionGreeks) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeOptionGreeks")
    }

    fn request_bars(&self, request: RequestBars) -> Result<()> {
        let now = self.clock.borrow().timestamp_ns();
        if let Some(source) = &self.history_source {
            return history::request_replay_source(
                source.as_ref(), self.client_id, now, history::StoreRequest::Standard(request), &self.history_responses,
                |kind| self.validate_history_series(kind),
            );
        }
        history::missing_store(request.request_id, Some(&self.history_responses), now)
    }

    fn request_data(&self, request: RequestCustomData) -> Result<()> {
        let now = self.clock.borrow().timestamp_ns();
        if let Some(source) = &self.history_source {
            return history::request_replay_source(source.as_ref(), self.client_id, now,
                history::StoreRequest::Extended(request), &self.history_responses,
                |kind| self.validate_history_series(kind));
        }
        history::missing_store(request.request_id, Some(&self.history_responses), now)
    }

    fn subscribe_bars(&mut self, cmd: SubscribeBars) -> Result<()> { self.set_bars(&cmd.bar_types, true, false) }
    fn unsubscribe_bars(&mut self, cmd: &UnsubscribeBars) -> Result<()> { self.set_bars(&cmd.bar_types, false, false) }
    fn subscribe_quotes(&mut self, cmd: SubscribeQuotes) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_quotes(true))
    }
    fn unsubscribe_quotes(&mut self, cmd: &UnsubscribeQuotes) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_quotes(false))
    }
    fn subscribe_trades(&mut self, cmd: SubscribeTrades) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_trades(true))
    }
    fn unsubscribe_trades(&mut self, cmd: &UnsubscribeTrades) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_trades(false))
    }
    fn subscribe(&mut self, cmd: SubscribeCustomData) -> Result<()> { self.set_custom(&cmd.data_type, true) }
    fn unsubscribe(&mut self, cmd: &UnsubscribeCustomData) -> Result<()> { self.set_custom(&cmd.data_type, false) }
    fn subscribe_book_depth(&mut self, cmd: SubscribeBookDepth) -> Result<()> {
        let depth = supported_book_depth(cmd.book_type, cmd.depth)?;
        self.change(&cmd.instrument_ids, |_, desired| desired.set_book(BookChannel::Depth, Some(depth)))
    }
    fn unsubscribe_book_depth(&mut self, cmd: &UnsubscribeBookDepth) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_book(BookChannel::Depth, None))
    }
    fn subscribe_book_deltas(&mut self, cmd: SubscribeBookDeltas) -> Result<()> {
        let depth = supported_book_depth(cmd.book_type, cmd.depth)?;
        self.change(&cmd.instrument_ids, |_, desired| desired.set_book(BookChannel::Deltas, Some(depth)))
    }
    fn unsubscribe_book_deltas(&mut self, cmd: &UnsubscribeBookDeltas) -> Result<()> {
        self.change(&cmd.instrument_ids, |_, desired| desired.set_book(BookChannel::Deltas, None))
    }
}

fn accumulate(total: &mut CtpBarDiagnostics, value: CtpBarDiagnostics) {
    total.published_quantity += value.published_quantity;
    total.published_bars += value.published_bars;
    total.published_extensions += value.published_extensions;
    total.admitted_observations += value.admitted_observations;
    total.invalid_oi_observations += value.invalid_oi_observations;
    total.missing_extensions += value.missing_extensions;
    total.pending_quantity += value.pending_quantity;
    total.late_quantity += value.late_quantity;
    total.unallocated_quantity += value.unallocated_quantity;
    total.invalidated_quantity += value.invalidated_quantity;
}

impl CtpReplayFeed {
    /// Aggregate per BarType since reset, including retired subscriptions.
    /// Pending volume cancelled on unsubscribe/stop is invalidated, not
    /// published. Take the snapshot before disposal resets the client.
    #[must_use]
    pub fn bar_diagnostics(&self) -> BTreeMap<BarType, CtpBarDiagnostics> {
        let state = self.state.borrow();
        let mut totals = state.retired_bars.clone();
        for market in state.markets.values() {
            for (&kind, (_, bars)) in &market.bars {
                accumulate(totals.entry(kind).or_default(), bars.diagnostics());
            }
        }
        totals
    }

    /// Earliest pending production close deadline, in virtual time.
    #[must_use]
    pub fn next_deadline(&self) -> Option<UnixNanos> {
        self.state.borrow().markets.values().filter_map(InstrumentData::next_deadline).min().map(Into::into)
    }

    /// Admit one snapshot at its virtual receipt timestamp. At an equal-time
    /// close boundary, the driver must first admit the already received FIFO
    /// prefix, then call close_due. Earlier deadlines cannot be skipped.
    pub fn ingest(&self, tick: CtpTick) -> Result<Vec<Data>> {
        let now = self.clock.borrow().timestamp_ns();
        ensure!(tick.ts_init == now, "CTP replay receipt differs from virtual clock");
        ensure!(self.next_deadline().is_none_or(|deadline| deadline >= now), "CTP replay missed close deadline");
        let mut state = self.state.borrow_mut();
        ensure!(state.started, "CTP replay client not started");
        let id = tick.instrument_id;
        ensure!(state.markets.contains_key(&id), "Unconfigured replay instrument {id}");
        state.sequence = state.sequence.checked_add(1).context("CTP replay sequence exhausted")?;
        let sequence = state.sequence;
        let market = state.markets.get_mut(&id).expect("validated instrument");
        let mut output = Vec::new();
        if market.desired.requires_market_data() {
            ensure!(market.process_frame(RawMarketData::from_tick(tick, sequence), |data| {
                output.push(data);
                Ok(true)
            })?, "CTP replay output interrupted");
        }
        Ok(output)
    }

    /// Close at the current virtual time, without fabricating source coverage.
    /// Only a deadline actually reached by the historical runtime can fire.
    pub fn close_due(&self) -> Result<Vec<Data>> {
        let now = self.clock.borrow().timestamp_ns();
        let mut state = self.state.borrow_mut();
        ensure!(state.started, "CTP replay client not started");
        let mut output = Vec::new();
        if let Some(deadline) = state.markets.values().filter_map(InstrumentData::next_deadline).min()
            && deadline <= now.as_u64()
        {
            ensure!(deadline == now.as_u64(), "CTP replay close timer fired late");
            for market in state.markets.values_mut() {
                ensure!(market.close_due(now, now, |data| { output.push(data); Ok(true) })?,
                    "CTP replay output interrupted");
            }
        }
        Ok(output)
    }
}
