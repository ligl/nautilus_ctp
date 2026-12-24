//! Instrument-scoped source normalization and projections shared by live and replay.

use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

use anyhow::{Result, ensure};
use jiff::civil::DateTime;
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
};
use nautilus_model::{
    data::{BarType, CustomData, Data, DataType, QuoteTick},
    identifiers::InstrumentId,
    instruments::FuturesContract,
    types::{Price, Quantity, quantity::QUANTITY_MAX},
};
use rust_decimal::Decimal;

use crate::{
    calendar::ExchangeCalendar,
    common::{enums::{CtpExchange, split_future_id}, sdk_decimal},
    market_data::{CTP_BOOK_LEVELS, CtpBar, CtpMarketDataLevel, CtpTick, RawMarketData, WireText},
};

use super::{
    bars::{self, BarSeries},
    book::{BookSnapshots, ValidatedBook},
    publication::DataPublisher,
    recording::{RecordingEvent, RecordingSender, RecordingSnapshot},
    bar_observation::BarObservationState,
    observation::{CounterIssue, MarketObservationState, auction_trade},
    subscriptions::Subscriptions,
    trade_ticks::TradeTicks,
};

// Live may turn a native frame into a recorder snapshot; replay has no native
// recorder. The pointer is statically typed and does not allocate.
pub(super) type NativeSnapshot<Admission> =
    fn(RawMarketData<Admission>, InstrumentId, Option<UnixNanos>) -> RecordingSnapshot;

// Admission ordering is supplied by the runtime: native callbacks use a
// monotonic Instant; a historical driver can use a deterministic event ordinal.
// Native workers borrow their configured calendar. Replay clients own a
// shared calendar because DataEngine registers 'static clients.
#[derive(Clone)]
pub(super) enum MarketCalendar<'a> {
    Borrowed(&'a ExchangeCalendar),
    Shared(Arc<crate::calendar::TradingCalendar>, CtpExchange),
}

impl MarketCalendar<'_> {
    pub(super) fn get(&self) -> &ExchangeCalendar {
        match self {
            Self::Borrowed(calendar) => calendar,
            Self::Shared(calendar, exchange) => calendar.exchange(*exchange)
                .expect("validated exchange calendar"),
        }
    }
}

pub(super) struct InstrumentData<'a, Admission = std::time::Instant> {
    pub(super) calendar: MarketCalendar<'a>,
    pub(super) bar_close_policy: bars::CtpBarClosePolicy,
    pub(super) instrument: FuturesContract,
    product: String,
    raw_type: DataType,
    pub(super) recording: Option<RecordingSender>,
    pub(super) desired: Subscriptions,
    pub(super) admitted_after: BTreeMap<u64, Admission>,
    last_quote: Option<QuoteTick>,
    observation: MarketObservationState,
    pub(super) bars: BTreeMap<BarType, (u64, BarSeries)>,
    bar_observations: BarObservationState,
    trade_ticks: TradeTicks,
    books: BookSnapshots,
    book_deltas: BookSnapshots,
    calendar_error: Option<String>,
}

impl<'a, Admission: Copy + Ord> InstrumentData<'a, Admission> {
    pub(super) fn new(
        instrument: FuturesContract,
        calendar: MarketCalendar<'a>,
    ) -> Self {
        let product = instrument.underlying.as_str().to_ascii_uppercase();
        let raw_type = CtpTick::data_type(instrument.id);
        Self {
            calendar,
            bar_close_policy: bars::CtpBarClosePolicy::default(),
            instrument,
            product,
            raw_type,
            recording: None,
            desired: Subscriptions::default(),
            admitted_after: BTreeMap::new(),
            last_quote: None,
            observation: MarketObservationState::default(),
            bars: BTreeMap::new(),
            bar_observations: BarObservationState::default(),
            trade_ticks: TradeTicks::default(),
            books: BookSnapshots::default(),
            book_deltas: BookSnapshots::default(),
            calendar_error: None,
        }
    }

    pub(super) fn configure(&mut self, desired: Subscriptions, adopted_at: Admission) {
        let current: std::collections::BTreeSet<_> = desired.consumer_instances().collect();
        self.admitted_after.retain(|instance, _| current.contains(instance));
        for instance in current {
            self.admitted_after.entry(instance).or_insert(adopted_at);
        }
        if self.desired.quotes != desired.quotes {
            self.last_quote = None;
        }
        if self.desired.trade_ticks != desired.trade_ticks {
            self.trade_ticks.request_rebase();
        }
        if self.desired.book_depth != desired.book_depth {
            self.books.request_snapshot();
        }
        if self.desired.book_deltas != desired.book_deltas {
            self.book_deltas.request_snapshot();
        }
        self.bars
            .retain(|bar_type, (instance, _)| desired.bars.get(bar_type).is_some_and(|sub| sub.instance == *instance));
        for (&bar_type, subscription) in &desired.bars {
            self.bars
                .entry(bar_type)
                .or_insert_with(|| (subscription.instance, BarSeries::new(bar_type, subscription.period)
                    .with_close_policy(self.bar_close_policy)));
        }
        if self.bars.is_empty() {
            self.bar_observations = BarObservationState::default();
            self.calendar_error = None;
        }
        if !desired.requires_market_data() {
            self.observation.interrupt(CounterIssue::ContinuityLost);
        }
        self.desired = desired;
    }

    pub(super) fn interrupt_streams(&mut self) {
        self.observation.interrupt(CounterIssue::ContinuityLost);
        self.last_quote = None;
        self.trade_ticks.request_rebase();
        self.books.request_snapshot();
        self.book_deltas.request_snapshot();
        self.bar_observations.interrupt();
        for (_, series) in self.bars.values_mut() {
            series.interrupt();
        }
    }

    pub(super) fn disconnected(&mut self) {
        self.admitted_after.clear();
        self.interrupt_streams();
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        self.bars
            .values()
            .filter_map(|(_, series)| series.deadline())
            .min()
    }

    // The runtime chooses the eligible deadline horizon and publication time.
    // Both modes use the same BarSeries finalization and failure handling.
    pub(super) fn close_due(
        &mut self,
        cutoff: UnixNanos,
        now: UnixNanos,
        mut publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        for (kind, (_, bars)) in &mut self.bars {
            // Drain every window eligible under this same frozen cutoff.
            // An invalid/empty retired window must not block its successor,
            // and processing time must not expand the admitted FIFO horizon.
            while bars.deadline().is_some_and(|at| at <= cutoff.as_u64()) {
                match bars.close_at(cutoff, now, &self.instrument) {
                    Ok(Some((bar, open_interest))) => {
                        if !publish(bar.into())? {
                            return Ok(false);
                        }
                        bars.record_bar();
                        let custom = &self.desired.bars[kind].custom;
                        let recording = self.recording.as_ref().filter(|sender| sender.is_active());
                        if let Some(contracts) = open_interest {
                            if custom.is_some() || recording.is_some() {
                                let quantity = Quantity::from_mantissa_exponent_checked(contracts, 0, 0)?;
                                let extension = CtpBar::new(bar, quantity)?;
                                if let Some(recording) = recording {
                                    recording.offer(bar.ts_init, RecordingEvent::Bar(extension));
                                }
                                if let Some(data_type) = custom {
                                    if !publish(Data::Custom(CustomData::new(Arc::new(extension), data_type.as_ref().clone())))? {
                                        return Ok(false);
                                    }
                                    bars.record_extension(true);
                                }
                            }
                        } else if custom.is_some() || recording.is_some() {
                            bars.record_extension(false);
                            log::debug!("CTP bar {kind} at {} has missing or invalid final open interest", bar.ts_event);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => log::warn!("Skipped invalid CTP bar: {error:#}"),
                }
            }
        }
        Ok(true)
    }
}

impl InstrumentData<'_> {
    pub(super) fn process(
        &mut self,
        input: RawMarketData,
        publisher: &mut DataPublisher,
    ) -> Result<bool> {
        self.process_frame_with_recording(input, Some(RecordingSnapshot::native), |data| {
            publisher.publish(data)
        })
    }
}

impl<Admission: Copy + Ord> InstrumentData<'_, Admission> {
    // The caller owns callback admission order and the publication boundary.
    // Processing delay alone is not an interruption. The bounded native
    // callback queue and DataPublisher detect actual delivery failures.
    // Market observations and projections are shared.
    pub(super) fn process_frame(
        &mut self,
        input: RawMarketData<Admission>,
        publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        self.process_frame_with_recording(input, None, publish)
    }

    pub(super) fn process_frame_with_recording(
        &mut self,
        mut input: RawMarketData<Admission>,
        native_snapshot: Option<NativeSnapshot<Admission>>,
        mut publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        // A frame already being copied at adoption must not become a new
        // consumer's first frame merely because it enters the FIFO later.
        let received_at = input.received_at;
        let admitted = |instance: Option<u64>| instance.is_some_and(|id| {
            self.admitted_after.get(&id).is_some_and(|boundary| received_at > *boundary)
        });
        let instrument = &self.instrument;
        let publish_raw = admitted(self.desired.raw_market_data);
        let needs_book = admitted(self.desired.quotes)
            || admitted(self.desired.book_depth.map(|book| book.instance))
            || admitted(self.desired.book_deltas.map(|book| book.instance));
        let needs_bar = !self.bars.is_empty();
        let needs_trade = admitted(self.desired.trade_ticks) || needs_bar;
        let needs_day_extrema = self.desired.needs_day_extrema(|instance| admitted(Some(instance)));
        let recording = self.recording.as_ref().filter(|recording| native_snapshot.is_some()
            && recording.is_active()
            && (publish_raw || needs_book || admitted(self.desired.quotes)
                || admitted(self.desired.trade_ticks)
                || self.desired.bars.values().any(|bar| admitted(Some(bar.instance)))));
        let mut raw = match MarketSnapshot::from_raw(
            &mut input, instrument, publish_raw || recording.is_some(), needs_book, needs_trade, needs_day_extrema,
        ) {
            Ok(raw) => raw,
            Err(error) => {
                self.interrupt_streams();
                log::debug!("Skipped invalid CTP snapshot identity: {error:#}");
                return Ok(true);
            }
        };
        if needs_bar {
            raw.open_interest = input.open_interest.and_then(whole_contracts);
        }
        let timed = TimedSnapshot::new(&raw, instrument);
        if publish_raw {
            let timestamp = timed.as_ref().ok().map(|snapshot| snapshot.timestamp);
            let custom = Arc::new(input.into_tick(instrument.id, timestamp));
            if let Some(recording) = recording {
                recording.offer(custom.ts_init, RecordingEvent::Snapshot(
                    RecordingSnapshot::shared(Arc::clone(&custom))
                ));
            }
            let event = CustomData::new(custom, self.raw_type.clone());
            if !publish(Data::Custom(event))? {
                return Ok(false);
            }
        } else if let Some(recording) = recording && let Some(native_snapshot) = native_snapshot {
            let timestamp = timed.as_ref().ok().map(|snapshot| snapshot.timestamp);
            recording.offer(input.ts_init, RecordingEvent::Snapshot(
                native_snapshot(input, instrument.id, timestamp)
            ));
        }
        let snapshot = match timed {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.interrupt_streams();
                log::debug!("Skipped invalid CTP snapshot: {error:#}");
                return Ok(true);
            }
        };
        // A valid market-time coordinate is common to all standard data.
        // Raw diagnostics retain the original facts, including rejected time.
        // Validate before committing either the watermark or any projection.
        let observed = match self.observation.observe(
            &snapshot, instrument, (self.calendar.get(), self.product.as_str()),
        ) {
            Ok(Some(observed)) => observed,
            Ok(None) => {
                log::debug!("Skipped old or out-of-lifetime CTP snapshot for {}", instrument.id);
                return Ok(true);
            }
            Err(error) => {
                let message = format!("{error:#}");
                if self.calendar_error.as_ref() != Some(&message) {
                    log::warn!("Skipped CTP standard data for {}: {message}", instrument.id);
                    self.calendar_error = Some(message);
                } else {
                    log::debug!("Skipped invalid CTP time domain: {message}; source={}, receipt={}", snapshot.timestamp, raw.received);
                }
                // The observation retains the more specific counter error.
                // Never bridge an untrusted time interval or publish its book.
                self.interrupt_streams();
                return Ok(true);
            }
        };
        // Maintain the common observation even with only Raw or Quote demand.
        // Independent field failures retain their existing projection policies.
        let (bars, bar_observations, trade_ticks, books, book_deltas) = (
            &mut self.bars,
            &mut self.bar_observations,
            &mut self.trade_ticks,
            &mut self.books,
            &mut self.book_deltas,
        );
        if bars.is_empty() {
            self.calendar_error = None;
        }
        let calendar = self.calendar.get();
        let calendar_context = (calendar, self.product.as_str());
        if observed.current.is_none() {
            bar_observations.interrupt();
            for (_, series) in bars.values_mut() {
                series.interrupt();
            }
        }
        let auction = if needs_trade {
            auction_trade(&snapshot, observed, instrument, calendar_context)
        } else {
            None
        };
        // Normalize the complete source book once, then project the requested
        // views. A malformed deeper level cannot silently become a new best.
        if needs_book {
            match ValidatedBook::new(&snapshot, instrument) {
                Ok(book) => {
                    // Quote precedes TradeTick, preserving existing publication order.
                    if admitted(self.desired.quotes) {
                        match book.quote(&snapshot, instrument) {
                            Ok(Some(quote)) if accept_quote(&mut self.last_quote, &quote) => {
                                if !publish(quote.into())? {
                                    return Ok(false);
                                }
                            }
                            Ok(None) => self.last_quote = None,
                            Ok(Some(_)) => {}
                            Err(error) => log::debug!("Skipped invalid CTP quote: {error:#}"),
                        }
                    }
                    if let Some(subscription) = self.desired.book_depth.filter(|book| admitted(Some(book.instance))) {
                        match book.depth(&snapshot, instrument, subscription.depth) {
                            Ok(book) if books.accept(&book) => {
                                if !publish(book.into())? {
                                    return Ok(false);
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                books.request_snapshot();
                                log::debug!("Skipped invalid CTP book depth: {error:#}");
                            }
                        }
                    }
                    if let Some(subscription) = self.desired.book_deltas.filter(|book| admitted(Some(book.instance))) {
                        match book.depth(&snapshot, instrument, subscription.depth) {
                            Ok(book) => {
                                if let Some(deltas) = book_deltas.deltas(&book)
                                    && !publish(deltas.into())?
                                {
                                    return Ok(false);
                                }
                            }
                            Err(error) => {
                                book_deltas.request_snapshot();
                                log::debug!("Skipped invalid CTP book snapshot for deltas: {error:#}");
                            }
                        }
                    }
                }
                Err(error) => {
                    // Do not clear the downstream book with an untrusted frame.
                    // Its next valid input must rebuild, not claim continuity.
                    self.last_quote = None;
                    books.request_snapshot();
                    book_deltas.request_snapshot();
                    log::debug!("Skipped invalid CTP book for {}: {error:#}", instrument.id);
                }
            }
        }
        if admitted(self.desired.trade_ticks) {
            let tick = trade_ticks.consume(&snapshot, observed, auction, instrument);
            match tick {
                Ok(Some(tick)) => {
                    if !publish(tick.into())? {
                        return Ok(false);
                    }
                }
                Ok(None) => {}
                Err(error) => log::debug!("Skipped invalid CTP trade tick: {error:#}"),
            }
        }
        if !bars.is_empty() {
            let product = self.product.as_str();
            match bar_observations.consume(&snapshot, observed, auction, instrument, calendar, product) {
                Ok(observation) => {
                    let mut covered = observation.is_some();
                    let mut planning_error = None;
                    for (subscription, series) in bars.values_mut() {
                        if !admitted(Some(*subscription)) {
                            covered = false;
                            continue;
                        }
                        let accepted = series.admit_source(observed, observation);
                        if let Some(observation) = accepted
                            && let Some(plan) = bar_observations.plan()
                        {
                            if let Err(error) = series.ingest_planned(
                                observation, plan, calendar, product, instrument,
                            ) {
                                if planning_error.is_none() {
                                    planning_error = Some(format!("{error:#}"));
                                }
                                covered = false;
                            }
                            covered &= series.has_planned_window(observation.session.trading_day);
                        }
                    }
                    if observation.is_some() {
                        if let Some(message) = planning_error {
                            if self.calendar_error.as_ref() != Some(&message) {
                                log::warn!("Skipped CTP bar window for {}: {message}", instrument.id);
                            }
                            self.calendar_error = Some(message);
                        } else if covered {
                            self.calendar_error = None;
                        }
                    }
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if self.calendar_error.as_ref() != Some(&message) {
                        log::warn!("Skipped CTP bar observation for {}: {message}", instrument.id);
                        self.calendar_error = Some(message);
                    }
                }
            }
        }
        Ok(true)
    }
}

/// Quote publication watermark, independent of native subscription state.
pub(super) fn accept_quote(last_quote: &mut Option<QuoteTick>, quote: &QuoteTick) -> bool {
    if last_quote.as_ref().is_some_and(|last| {
        quote.ts_event < last.ts_event
            || (quote.ts_event == last.ts_event
                && quote.bid_price == last.bid_price
                && quote.ask_price == last.ask_price
                && quote.bid_size == last.bid_size
                && quote.ask_size == last.ask_size)
    }) {
        return false;
    }
    *last_quote = Some(*quote);
    true
}

#[derive(Clone, Copy, Default)]
pub(super) struct BookLevel {
    pub price: Option<Decimal>,
    pub volume: i32,
}

impl BookLevel {
    fn from_raw(level: CtpMarketDataLevel) -> Self {
        Self {
            price: if level.volume == 0 {
                None
            } else {
                level.price.and_then(sdk_decimal)
            },
            volume: level.volume,
        }
    }
}

#[derive(Clone)]
pub(super) struct MarketSnapshot {
    // Canonical identity established against the authoritative definition.
    pub instrument_id: InstrumentId,
    pub action_day: WireText<9>,
    pub trading_day: WireText<9>,
    pub update_time: WireText<9>,
    pub update_millis: i32,
    pub bids: [BookLevel; CTP_BOOK_LEVELS],
    pub asks: [BookLevel; CTP_BOOK_LEVELS],
    pub last_price: Option<Decimal>,
    pub open_interest: Option<u64>,
    pub day_high: Option<Decimal>,
    pub day_low: Option<Decimal>,
    pub volume: i32,
    pub turnover: Option<Decimal>,
    pub received: UnixNanos,
}

// Short-lived normalized input for the instrument worker. The callback
// queue owns only RawMarketData; the counter has one independent owner.
// The normalized fields are not retained as another raw market cache.
impl MarketSnapshot {
    pub(super) fn from_raw<Receipt>(
        raw: &mut RawMarketData<Receipt>,
        instrument: &FuturesContract,
        preserve_raw: bool,
        needs_book: bool,
        needs_trade: bool,
        needs_day_extrema: bool,
    ) -> Result<Self> {
        let exchange = raw.exchange()?;
        let market = split_future_id(&instrument.id)?.1;
        ensure!(
            raw.sdk_instrument_id.as_str() == instrument.raw_symbol.as_str(),
            "CTP quote instrument mismatch"
        );
        ensure!(
            exchange.is_none_or(|exchange| exchange == market),
            "CTP quote exchange mismatch"
        );
        // Normal native labels are inline. Preserve raw ownership when
        // requested; otherwise move even the exceptional replay allocation.
        let text = |field: &mut WireText<9>| {
            if preserve_raw { field.clone() } else { std::mem::take(field) }
        };
        Ok(Self {
            instrument_id: instrument.id,
            action_day: text(&mut raw.action_day),
            trading_day: text(&mut raw.trading_day),
            update_time: text(&mut raw.update_time),
            update_millis: raw.update_millis,
            bids: if needs_book { raw.bids.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            asks: if needs_book { raw.asks.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            last_price: if needs_trade { raw.last_price.and_then(sdk_decimal) } else { None },
            open_interest: None,
            day_high: if needs_day_extrema { raw.highest_price.and_then(sdk_decimal) } else { None },
            day_low: if needs_day_extrema { raw.lowest_price.and_then(sdk_decimal) } else { None },
            volume: raw.volume,
            turnover: raw.turnover.and_then(sdk_decimal),
            received: raw.ts_init,
        })
    }
}

// Both locked fixed-point quantity limits are exact integers below 2^53.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn whole_contracts(value: f64) -> Option<u64> {
    if (0.0..=QUANTITY_MAX).contains(&value) && value.fract() == 0.0 {
        Some(value as u64)
    } else {
        None
    }
}

pub(super) struct TimedSnapshot<'a> {
    pub(super) raw: &'a MarketSnapshot,
    instrument: &'a FuturesContract,
    pub(super) local: DateTime,
    pub(super) timestamp: UnixNanos,
    // At most one validation for this frame, including an unavailable price.
    // This is not a carried reference price or a cross-frame cache.
    pub(super) last_price: OnceCell<Option<Price>>,
}

impl<'a> TimedSnapshot<'a> {
    pub(super) fn new(raw: &'a MarketSnapshot, instrument: &'a FuturesContract) -> Result<Self> {
        ensure!(raw.instrument_id == instrument.id, "CTP snapshot instrument mismatch");
        let local = snapshot_datetime(raw)?;
        let timestamp = snapshot_timestamp(local)?;
        Ok(Self {
            raw,
            instrument,
            local,
            timestamp,
            last_price: OnceCell::new(),
        })
    }

    pub(super) fn trade_price(&self) -> Option<Price> {
        *self.last_price.get_or_init(|| validated_price(self.raw.last_price, self.instrument))
    }
}

/// Common positive, on-grid CTP futures price contract. Missing and invalid
/// prices remain unavailable, independent of the consumer of this field.
pub(super) fn validated_price(value: Option<Decimal>, instrument: &FuturesContract) -> Option<Price> {
    let price = value?;
    let tick = instrument.price_increment.as_decimal();
    if price <= Decimal::ZERO || tick <= Decimal::ZERO || price.checked_rem(tick)? != Decimal::ZERO {
        return None;
    }
    Price::from_decimal_dp(price, instrument.price_precision).ok()
}

pub(super) fn snapshot_datetime(row: &MarketSnapshot) -> Result<DateTime> {
    ensure!(
        (0..1000).contains(&row.update_millis),
        "Invalid CTP UpdateMillisec"
    );
    let day = row.action_day.as_str();
    let time = row.update_time.as_str();
    const FORMAT: &str = "%Y%m%d %H:%M:%S%.f";
    if day.len() == 8 && time.len() == 8 {
        // Same parser and byte sequence as the former format! path,
        // but no intermediate heap string for native YYYYMMDD HH:MM:SS.
        let mut input = *b"00000000 00:00:00.000";
        input[..8].copy_from_slice(day.as_bytes());
        input[9..17].copy_from_slice(time.as_bytes());
        let value = row.update_millis as u16;
        input[18] = b'0' + (value / 100) as u8;
        input[19] = b'0' + ((value / 10) % 10) as u8;
        input[20] = b'0' + (value % 10) as u8;
        return Ok(DateTime::strptime(FORMAT, std::str::from_utf8(&input)?)?);
    }
    // Retain legacy parser behavior for unusual/malformed replay input.
    Ok(DateTime::strptime(FORMAT, format!("{day} {time}.{:03}", row.update_millis))?)
}

pub(super) fn snapshot_timestamp(local: DateTime) -> Result<UnixNanos> {
    // The locked Core uses an immutable bundled IANA database. Cache only
    // this constant timezone, never a calendar, offset or trading date.
    static SHANGHAI: std::sync::OnceLock<jiff::tz::TimeZone> = std::sync::OnceLock::new();
    let timezone = match SHANGHAI.get() {
        Some(timezone) => timezone,
        None => {
            let _ = SHANGHAI.set(get_timezone("Asia/Shanghai")?);
            SHANGHAI.get().expect("initialized bundled CTP timezone")
        }
    };
    try_datetime_to_unix_nanos(timezone.to_ambiguous_timestamp(local).unambiguous()?)
}
