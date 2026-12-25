//! Consumer-local history/live handoff for the CTP custom Bar.
//!
//! Standard Nautilus Bar subscriptions keep Core's own warmup behavior. The
//! custom stream (which carries open interest) uses the same DataActor
//! subscription and history-response lifecycle, with its own gate per consumer.
//! Nothing is published back to the shared topic or to the market-data cache.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use nautilus_common::messages::data::{DataResponse, DataResponseEnvelope};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::{
    data::{BarType, CustomData, DataType},
    identifiers::ClientId,
    instruments::FuturesContract,
};

use crate::{
    calendar::{ExchangeCalendar, TradingCalendar},
    exchange::split_future_id,
    history_source::bar_window_ends,
    market_data::CtpBar,
};

#[path = "warmup/consumer.rs"]
mod consumer;
pub use consumer::CtpBarConsumer;

const MAX_ROWS: usize = 4096;
const MAX_STREAMS: usize = 32;
const MAX_BUFFERED: usize = 32_768;
// Bound intermediate planning allocations even for an invalid multi-year request.
const CHUNK: u64 = 7 * 86_400 * 1_000_000_000;

/// Inclusive first and last historical window labels. Live delivery continues
/// until the consumer closes, not until some predeclared final window.
#[derive(Clone, Debug)]
pub struct CtpBarHistory {
    pub bar_type: BarType,
    pub contract: FuturesContract,
    pub start: UnixNanos,
    pub end: UnixNanos,
}

impl CtpBarHistory {
    fn exchange<'a>(&self, calendar: &'a TradingCalendar) -> Result<&'a ExchangeCalendar> {
        calendar
            .exchange(split_future_id(&self.bar_type.instrument_id())?.1)
            .context("Missing CTP exchange calendar")
    }

    fn labels(&self, calendar: &TradingCalendar) -> Result<Vec<UnixNanos>> {
        ensure!(
            self.contract.id == self.bar_type.instrument_id() && self.start <= self.end,
            "Invalid CTP history identity or range: {}",
            self.bar_type
        );
        let exchange = self.exchange(calendar)?;
        let mut labels = Vec::new();
        let mut start = self.start.as_u64();
        loop {
            let end = start.saturating_add(CHUNK).min(self.end.as_u64());
            labels.extend(bar_window_ends(
                exchange,
                &self.contract,
                self.bar_type,
                start.into(),
                end.into(),
            )?);
            ensure!(
                labels.len() <= MAX_ROWS,
                "CTP warmup history exceeds {MAX_ROWS} windows"
            );
            if end == self.end.as_u64() {
                break;
            }
            start = end + 1;
        }
        ensure!(
            labels.first() == Some(&self.start) && labels.last() == Some(&self.end),
            "CTP history bounds must be exact planned window labels: {}",
            self.bar_type
        );
        Ok(labels)
    }

    /// Stop at the first planned label. A recess, holiday or overnight gap is
    /// not itself missing data. Unknown calendar coverage is an error.
    fn next_through(
        &self,
        calendar: &TradingCalendar,
        after: UnixNanos,
        through: UnixNanos,
    ) -> Result<Option<UnixNanos>> {
        if through <= after {
            return Ok(None);
        }
        let exchange = self.exchange(calendar)?;
        let mut start = after.as_u64() + 1;
        loop {
            let end = start.saturating_add(CHUNK).min(through.as_u64());
            if let Some(first) = bar_window_ends(
                exchange,
                &self.contract,
                self.bar_type,
                start.into(),
                end.into(),
            )?
            .first()
            {
                return Ok(Some(*first));
            }
            if end == through.as_u64() {
                return Ok(None);
            }
            start = end + 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Created,
    Loading,
    Live,
    Failed,
    Closed,
}

#[derive(Debug)]
struct Stream {
    history: CtpBarHistory,
    data_type: DataType,
    expected: Vec<UnixNanos>,
    received: Option<Vec<CtpBar>>,
    last: Option<CtpBar>,
}

fn same_type(actual: &DataType, expected: &DataType) -> bool {
    actual == expected
        && actual.identifier() == expected.identifier()
        && actual.metadata() == expected.metadata()
}

impl Stream {
    fn row(&self, data: &CustomData) -> Result<CtpBar> {
        let bar = data
            .data
            .as_any()
            .downcast_ref::<CtpBar>()
            .context("Expected a CtpBar payload")?;
        ensure!(
            same_type(&data.data_type, &self.data_type)
                && self.history.bar_type == bar.bar_type
                && bar.ts_event <= bar.ts_init,
            "CTP Bar identity or availability mismatch"
        );
        CtpBar::new(bar.bar(), bar.open_interest)
    }

    fn advance(&mut self, calendar: &TradingCalendar, bar: CtpBar) -> Result<Option<CtpBar>> {
        let last = self.last.context("Missing CTP warmup cursor")?;
        if last.ts_event == bar.ts_event {
            ensure!(last == bar, "Conflicting CTP live duplicate");
            return Ok(None);
        }
        ensure!(
            last.ts_event < bar.ts_event && last.ts_init <= bar.ts_init,
            "Out-of-order CTP live window"
        );
        let expected = self
            .history
            .next_through(calendar, last.ts_event, bar.ts_event)?;
        ensure!(
            expected == Some(bar.ts_event),
            "CTP live coverage gap: next planned {expected:?}, received {}",
            bar.ts_event
        );
        self.last = Some(bar);
        Ok(Some(bar))
    }
}

/// A single attempt owned by one registered DataActor or native Strategy.
/// Accepted bars retain the original BarType, timestamps, precision and OI.
#[derive(Debug)]
pub struct CtpBarSession {
    client: ClientId,
    calendar: Arc<TradingCalendar>,
    streams: BTreeMap<BarType, Stream>,
    pending: HashMap<UUID4, BarType>,
    buffered: Vec<CtpBar>,
    capacity: usize,
    cutoff: UnixNanos,
    phase: Phase,
    // Only release subscriptions actually acquired by this session.
    subscriptions: Vec<DataType>,
}

impl CtpBarSession {
    pub fn new(
        client_id: ClientId,
        calendar: Arc<TradingCalendar>,
        history: Vec<CtpBarHistory>,
        max_buffered: usize,
    ) -> Result<Self> {
        ensure!(
            !history.is_empty() && history.len() <= MAX_STREAMS,
            "Invalid CTP warmup stream count"
        );
        ensure!(
            (1..=MAX_BUFFERED).contains(&max_buffered),
            "Invalid CTP warmup buffer capacity"
        );
        let mut streams = BTreeMap::new();
        for request in history {
            let bar_type = request.bar_type;
            let expected = request.labels(&calendar)?;
            ensure!(
                streams
                    .insert(
                        bar_type,
                        Stream {
                            history: request,
                            data_type: CtpBar::data_type(bar_type),
                            expected,
                            received: None,
                            last: None,
                        }
                    )
                    .is_none(),
                "Duplicate CTP warmup BarType {bar_type}"
            );
        }
        Ok(Self {
            client: client_id,
            calendar,
            streams,
            pending: HashMap::new(),
            buffered: Vec::new(),
            capacity: max_buffered,
            cutoff: UnixNanos::default(),
            phase: Phase::Created,
            subscriptions: Vec::new(),
        })
    }

    pub fn bar_types(&self) -> Vec<BarType> {
        self.streams.keys().copied().collect()
    }

    /// History and any buffered overlap passed validation. This is not a
    /// finite research task's completion or confirmation of its downstream state.
    pub fn is_live(&self) -> bool {
        self.phase == Phase::Live
    }

    fn begin(&mut self, cutoff: UnixNanos) -> Result<()> {
        ensure!(
            self.phase == Phase::Created,
            "CTP session cannot be restarted"
        );
        for stream in self.streams.values() {
            ensure!(
                stream.history.contract.ts_init <= cutoff,
                "CTP warmup contract is not visible"
            );
            ensure!(
                stream.history.end <= cutoff
                    && stream
                        .history
                        .next_through(&self.calendar, stream.history.end, cutoff)?
                        .is_none(),
                "CTP warmup cutoff misses the seam for {}",
                stream.history.bar_type
            );
        }
        self.cutoff = cutoff;
        self.phase = Phase::Loading;
        Ok(())
    }

    fn accept_data(&mut self, data: &CustomData) -> Result<Option<CtpBar>> {
        if matches!(self.phase, Phase::Failed | Phase::Closed) {
            return Ok(None);
        }
        ensure!(self.phase != Phase::Created, "CTP session has not started");
        let kind = data
            .data
            .as_any()
            .downcast_ref::<CtpBar>()
            .map(|bar| bar.bar_type);
        let Some(stream) = kind.and_then(|kind| self.streams.get_mut(&kind)) else {
            // Other custom types and other subscribed streams may share the
            // same actor hook. A wrong payload on OUR topic is not unrelated.
            ensure!(
                !self.streams.values().any(|s| s.data_type == data.data_type),
                "Unexpected payload on a configured CtpBar topic"
            );
            return Ok(None);
        };
        let bar = stream.row(data)?;
        if self.phase == Phase::Loading {
            ensure!(
                self.buffered.len() < self.capacity,
                "CTP warmup buffer overflow"
            );
            self.buffered.push(bar);
            Ok(None)
        } else {
            stream.advance(&self.calendar, bar)
        }
    }

    fn response(&mut self, envelope: &DataResponseEnvelope) -> Result<Option<Vec<CtpBar>>> {
        // Consumers can also issue unrelated standard requests on this actor.
        let Some(kind) = self.pending.remove(envelope.correlation_id()) else {
            return Ok(None);
        };
        ensure!(envelope.completed(), "Nonterminal CTP history response");
        ensure!(
            envelope.failure_reason().is_none(),
            "CTP history request failed: {:?}",
            envelope.failure_reason()
        );
        let Some(DataResponse::Data(payload)) = envelope.response() else {
            anyhow::bail!("Missing CtpBar response payload");
        };
        let stream = self
            .streams
            .get_mut(&kind)
            .context("Unknown CTP history stream")?;
        ensure!(
            payload.client_id == self.client
                && payload.correlation_id == *envelope.correlation_id()
                && same_type(&payload.data_type, &stream.data_type),
            "CTP history response identity mismatch"
        );
        let rows = payload
            .data
            .downcast_ref::<Vec<CustomData>>()
            .context("Expected typed CtpBar history rows")?;
        ensure!(
            rows.len() == stream.expected.len(),
            "CTP history coverage is incomplete"
        );
        let mut history = Vec::with_capacity(rows.len());
        for (row, expected) in rows.iter().zip(&stream.expected) {
            let bar = stream.row(row)?;
            ensure!(
                bar.ts_event == *expected
                    && bar.ts_init <= self.cutoff
                    && history
                        .last()
                        .is_none_or(|last: &CtpBar| last.ts_init <= bar.ts_init),
                "CTP history window or availability mismatch"
            );
            history.push(bar);
        }
        stream.received = Some(history);
        if self.streams.values().any(|s| s.received.is_none()) {
            return Ok(None);
        }

        // Check the complete multi-stream seam before emitting even the first row.
        let mut accepted = Vec::new();
        for s in self.streams.values_mut() {
            let rows = s.received.as_ref().context("Missing history")?;
            s.last = rows.last().copied();
            accepted.extend_from_slice(rows);
        }
        for bar in std::mem::take(&mut self.buffered) {
            let s = self
                .streams
                .get_mut(&bar.bar_type)
                .context("Unknown buffered CTP stream")?;
            if let Ok(i) = s.expected.binary_search(&bar.ts_event) {
                ensure!(
                    s.received.as_ref().and_then(|rows| rows.get(i)) == Some(&bar),
                    "Conflicting CTP history/live overlap"
                );
            } else if let Some(bar) = s.advance(&self.calendar, bar)? {
                accepted.push(bar);
            }
        }
        accepted.sort_by_key(|bar| (bar.ts_init, bar.bar_type, bar.ts_event));
        self.release_history();
        self.phase = Phase::Live;
        Ok(Some(accepted))
    }

    fn release_history(&mut self) {
        self.pending.clear();
        self.buffered = Vec::new();
        for stream in self.streams.values_mut() {
            stream.received = None;
            stream.expected = Vec::new();
        }
    }
}

#[cfg(test)]
#[path = "warmup/tests.rs"]
mod tests;
