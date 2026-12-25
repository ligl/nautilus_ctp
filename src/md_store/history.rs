use std::{path::PathBuf, sync::Arc};

use crate::{
    calendar::TradingCalendar,
    exchange::split_future_id,
    history_source::{
        BarHistoryQuery, BarHistoryResult, BarHistorySource, bar_window_ends,
        select_visible_contract,
    },
    market_data::CtpBar,
};
use anyhow::{Context, Result, ensure};
use nautilus_model::data::Bar;

use super::{Store, validate_bar_type};

const MAX_ROWS: usize = 4096;

/// Supplies history over the store's current Catalog, including in-progress recordings.
pub struct StoreHistory {
    root: PathBuf,
    calendar: Arc<TradingCalendar>,
}

impl StoreHistory {
    pub fn new(root: PathBuf, calendar: Arc<TradingCalendar>) -> Self {
        Self { root, calendar }
    }

    fn coverage<T>(
        &self,
        store: &mut Store,
        query: BarHistoryQuery,
        bars: &[T],
        event: impl Fn(&T) -> nautilus_core::UnixNanos,
    ) -> Result<Option<String>> {
        let start = match query.start {
            Some(start) => start,
            None => {
                let requested = query
                    .limit
                    .context("Specify a history start or record limit")?;
                if bars.len() < requested.get() {
                    return Ok(Some(format!(
                        "CTP history has {} of {} requested recent bars",
                        bars.len(),
                        requested
                    )));
                }
                event(&bars[0])
            }
        };
        let end = if query.start.is_some()
            && query.limit.is_some_and(|limit| bars.len() == limit.get())
        {
            event(bars.last().expect("nonzero request limit"))
        } else {
            query.end
        };
        let instrument = query.bar_type.instrument_id();
        let definition = select_visible_contract(
            store
                .catalog
                .query_instruments(Some(&[instrument.to_string()]))?,
            instrument,
            query.available_at,
        )?;
        let exchange = self
            .calendar
            .exchange(split_future_id(&instrument)?.1)
            .context("CTP store has no calendar for the requested exchange")?;
        let missing = bar_window_ends(exchange, &definition, query.bar_type, start, end)?
            .into_iter()
            .find(|window| bars.binary_search_by_key(window, &event).is_err());
        Ok(missing.map(|missing| format!("CTP history coverage is unverified at {missing}")))
    }

    fn history<T>(
        &self,
        query: BarHistoryQuery,
        read: impl FnOnce(&mut Store) -> Result<Vec<T>>,
        event: impl Fn(&T) -> nautilus_core::UnixNanos,
    ) -> Result<BarHistoryResult<T>> {
        validate_bar_type(query.bar_type)?;
        ensure!(
            (query.start.is_some() || query.limit.is_some())
                && query.start.is_none_or(|start| start <= query.end)
                && query.end <= query.available_at,
            "Invalid CTP store history request"
        );
        let mut store = Store::open(&self.root)?;
        let bars = read(&mut store)?;
        let incomplete = match self.coverage(&mut store, query, &bars, event) {
            Ok(outcome) => outcome,
            Err(error) => Some(format!("CTP history coverage is unverified: {error:#}")),
        };
        Ok(BarHistoryResult { bars, incomplete })
    }
}

impl BarHistorySource for StoreHistory {
    fn bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult> {
        self.history(
            query,
            |store| {
                store.select_bars(
                    query.bar_type,
                    query.start,
                    query.end,
                    query.available_at,
                    query.limit.map(|limit| limit.get()),
                    Some(MAX_ROWS),
                )
            },
            |bar: &Bar| bar.ts_event,
        )
    }

    fn ctp_bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult<CtpBar>> {
        self.history(
            query,
            |store| {
                store.select_ctp_bars(
                    query.bar_type,
                    query.start,
                    query.end,
                    query.available_at,
                    query.limit.map(|limit| limit.get()),
                    Some(MAX_ROWS),
                )
            },
            |bar: &CtpBar| bar.ts_event,
        )
    }
}
