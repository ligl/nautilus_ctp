//! Session-aligned windows for standard external trade-price bar subscriptions.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarSpecification, BarType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
    instruments::FuturesContract,
    types::{Price, Quantity},
};

use crate::common::enums::CtpExchange;

use super::{
    sessions::{SECOND, TradingDay, Window},
    trade_snapshots::{Activity, CLOSE_DELAY, MAX_SNAPSHOT_GAP, Observation},
};

pub(super) fn supports_instrument(instrument: InstrumentId) -> bool {
    let symbol = instrument.symbol.as_str();
    let product = symbol.trim_end_matches(|c: char| c.is_ascii_digit());
    instrument.venue == CtpExchange::Shfe.into()
        && product.len() < symbol.len()
        && ["rb", "hc", "bu"]
            .iter()
            .any(|supported| product.eq_ignore_ascii_case(supported))
}

pub(super) fn width(bar_type: BarType, instrument: InstrumentId) -> Result<u64> {
    ensure!(
        bar_type.instrument_id() == instrument
            && supports_instrument(instrument)
            && bar_type.is_standard()
            && bar_type.is_externally_aggregated(),
        "CTP requires an external bar for the configured SHFE rb, hc or bu contract"
    );
    let spec = bar_type.spec();
    ensure!(
        spec.price_type == PriceType::Last
            && matches!(
                spec.aggregation,
                BarAggregation::Minute | BarAggregation::Hour
            ),
        "CTP currently supports MINUTE or HOUR LAST bars"
    );
    let checked =
        BarSpecification::new_checked(spec.step.get(), spec.aggregation, spec.price_type)?;
    u64::try_from(checked.timedelta().as_nanos()).context("CTP bar duration overflows")
}

pub(super) struct BarSeries {
    bar_type: BarType,
    width: u64,
    started: bool,
    incomplete: Option<u64>,
    closed_through: u64,
    replay_after: u64,
    reference: Option<(Date, Price)>,
    windows: BTreeMap<u64, Ohlcv>,
}

struct Ohlcv {
    open: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: u64,
    last_observation: u64,
    last_elapsed: u64,
}

impl BarSeries {
    pub(super) fn new(bar_type: BarType, width: u64) -> Self {
        Self {
            bar_type,
            width,
            started: false,
            incomplete: None,
            closed_through: 0,
            replay_after: 0,
            reference: None,
            windows: BTreeMap::new(),
        }
    }

    pub(super) fn set_replay_start(&mut self, last_received: u64) {
        self.replay_after = last_received;
    }

    pub(super) fn replay(&mut self, observation: Observation, plan: &TradingDay, received: u64) {
        if received > self.replay_after {
            self.ingest_on_day(observation, plan);
        }
    }

    pub(super) fn deadline(&self) -> Option<u64> {
        self.windows
            .first_key_value()
            .map(|(end, _)| *end + CLOSE_DELAY)
    }

    pub(super) fn reset_unpublished(&mut self) {
        self.started = false;
        self.incomplete = None;
        self.reference = None;
        self.windows.clear();
    }

    #[cfg(test)]
    pub(super) fn ingest(&mut self, observation: Observation) {
        let Observation {
            session, timestamp, ..
        } = observation;
        let start = session.start + (timestamp - session.start) / self.width * self.width;
        let end = start + self.width;
        if end <= session.end {
            self.ingest_window(
                observation,
                Window {
                    start,
                    end,
                    elapsed: timestamp,
                },
                false,
            );
        }
    }

    pub(super) fn ingest_on_day(&mut self, observation: Observation, plan: &TradingDay) {
        if let Some(window) = plan.window(observation.session, observation.timestamp, self.width) {
            self.ingest_window(observation, window, true);
        }
    }

    fn ingest_window(&mut self, observation: Observation, window: Window, calendar_window: bool) {
        let Observation {
            session,
            timestamp,
            activity,
        } = observation;
        let Window {
            start,
            end,
            elapsed,
        } = window;
        if calendar_window {
            match activity {
                Activity::Trade { price, .. } => {
                    self.reference = Some((session.trading_day, price))
                }
                Activity::Rebase => self.reference = None,
                Activity::NoTrade => {}
            }
        }
        if end <= self.closed_through {
            return;
        }
        let first_window = !std::mem::replace(&mut self.started, true);
        let lost_coverage = calendar_window
            && self.windows.get(&end).is_some_and(|window| {
                elapsed.saturating_sub(window.last_elapsed) > MAX_SNAPSHOT_GAP
            });
        if matches!(activity, Activity::Rebase)
            || first_window && timestamp >= start + SECOND
            || lost_coverage
        {
            self.incomplete = Some(end);
            self.windows.remove(&end);
            log::trace!(
                "CTP bar {} has incomplete coverage for window ending at {end}",
                self.bar_type
            );
            return;
        }
        if self.incomplete == Some(end) {
            return;
        }
        if let Some(window) = self.windows.get_mut(&end) {
            window.last_observation = timestamp;
            window.last_elapsed = elapsed;
        }
        match activity {
            Activity::Trade { price, quantity } => {
                let window = self
                    .windows
                    .entry(end)
                    .or_insert_with(|| Ohlcv::new(price, timestamp, elapsed));
                // If a seeded zero-volume window trades, its first real trade sets OHLC.
                if window.volume == 0 {
                    *window = Ohlcv::new(price, timestamp, elapsed);
                }
                window.high = window.high.max(price);
                window.low = window.low.min(price);
                window.close = price;
                window.volume += quantity;
            }
            Activity::NoTrade => {
                if let Some((day, price)) = self.reference
                    && day == session.trading_day
                {
                    self.windows
                        .entry(end)
                        .or_insert_with(|| Ohlcv::new(price, timestamp, elapsed));
                }
            }
            Activity::Rebase => {}
        }
    }

    pub(super) fn close(
        &mut self,
        now: UnixNanos,
        instrument: &FuturesContract,
    ) -> Result<Option<Bar>> {
        if self.deadline().is_none_or(|at| now.as_u64() < at) {
            return Ok(None);
        }
        let (end, window) = self
            .windows
            .pop_first()
            .expect("the deadline belongs to a window");
        self.closed_through = end;
        if window.last_observation < end - MAX_SNAPSHOT_GAP {
            log::trace!(
                "CTP bar {} lacks observations near its close at {end}",
                self.bar_type
            );
            return Ok(None);
        }
        Ok(Some(Bar::new_checked(
            self.bar_type,
            window.open,
            window.high,
            window.low,
            window.close,
            Quantity::from_decimal_dp(window.volume.into(), instrument.size_precision)?,
            end.into(),
            now,
        )?))
    }
}

impl Ohlcv {
    fn new(price: Price, timestamp: u64, elapsed: u64) -> Self {
        Self {
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 0,
            last_observation: timestamp,
            last_elapsed: elapsed,
        }
    }
}
