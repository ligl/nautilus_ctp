use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    exchange::split_future_id,
    history_source::{BarHistoryQuery, BarHistoryResult, BarHistorySource, first_missing_minute},
};
use nautilus_model::{
    data::{Bar, NautilusDataType},
    enums::{BarAggregation, PriceType},
    instruments::InstrumentAny,
};
use nautilus_persistence::backend::parquet::paths::parse_filename_timestamps;

use crate::{Store, publish};

const MAX_ROWS: usize = 4096;
const FILE_BATCH_SIZE: usize = 64;

/// Supplies history over the store's current Catalog, including in-progress recordings.
pub struct StoreHistory {
    root: PathBuf,
    calendar: Arc<TradingCalendar>,
}

impl StoreHistory {
    pub fn new(root: PathBuf, calendar: Arc<TradingCalendar>) -> Self {
        Self { root, calendar }
    }

    fn coverage(
        &self,
        store: &Store,
        query: BarHistoryQuery,
        bars: &[Bar],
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
                bars[0].ts_event
            }
        };
        let end = if query.start.is_some()
            && query.limit.is_some_and(|limit| bars.len() == limit.get())
        {
            bars.last().expect("nonzero request limit").ts_event
        } else {
            query.end
        };
        let instrument = query.bar_type.instrument_id();
        let definition = store
            .catalog
            .query_instruments(Some(&[instrument.to_string()]))?
            .into_iter()
            .find_map(|item| match item {
                InstrumentAny::FuturesContract(item) if item.id == instrument => Some(item),
                _ => None,
            })
            .context("CTP store has no recorded futures definition for coverage")?;
        let exchange = self
            .calendar
            .exchange(split_future_id(&instrument)?.1)
            .context("CTP store has no calendar for the requested exchange")?;
        let product = definition.underlying.to_ascii_uppercase();
        Ok(first_missing_minute(exchange, &product, start, end, bars)?
            .map(|missing| format!("CTP history coverage is unverified at {missing}")))
    }

    fn select(
        store: &mut Store,
        query: BarHistoryQuery,
        overlay: &publish::Overlay,
    ) -> Result<Vec<Bar>> {
        let limit = query.limit.map_or(MAX_ROWS, |limit| limit.get());
        ensure!(
            limit <= MAX_ROWS,
            "CTP store history limit exceeds {MAX_ROWS} rows"
        );
        let key = query.bar_type.to_string();
        let mut files = store.catalog.query_files(
            &NautilusDataType::Bar.into(),
            Some(vec![key]),
            query.start,
            Some(query.available_at),
        )?;
        // A file's largest ts_init bounds its largest possible ts_event.
        // Newest-first lets a recent-count request stop once older files
        // cannot contribute rows. Untimed filenames are always read.
        let upper = |file: &str| parse_filename_timestamps(file).map_or(u64::MAX, |(_, end)| end);
        let recent = query.start.is_none();
        if recent {
            files.sort_unstable_by_key(|file| std::cmp::Reverse(upper(file)));
        }
        let filter = format!(
            "CAST(ts_event AS BIGINT) >= {} AND CAST(ts_event AS BIGINT) <= {}",
            query.start.unwrap_or(UnixNanos::from(0)).as_u64(),
            query.end.as_u64(),
        );
        let mut rows = BTreeMap::new();
        let restored = overlay
            .restored()
            .map(|bar| (bar.ts_event, bar))
            .collect::<BTreeMap<_, _>>();
        let add = |rows: &mut BTreeMap<_, _>, bar: Bar| -> Result<()> {
            ensure!(
                rows.insert(bar.ts_event, bar).is_none(),
                "Duplicate CTP Bar window at {}",
                bar.ts_event
            );
            if rows.len() > limit {
                ensure!(
                    query.limit.is_some(),
                    "CTP history response exceeds {MAX_ROWS} rows"
                );
                if recent {
                    rows.pop_first();
                } else {
                    rows.pop_last();
                }
            }
            Ok(())
        };
        for bar in restored.values() {
            add(&mut rows, *bar)?;
        }
        for group in files.chunks(FILE_BATCH_SIZE) {
            if recent
                && rows.len() == limit
                && rows
                    .first_key_value()
                    .is_some_and(|(first, _): (&UnixNanos, &Bar)| first.as_u64() > upper(&group[0]))
            {
                break;
            }
            let matched = store
                .catalog
                .query::<Bar>()
                .files(group.to_vec())
                .optimize_file_loading(false)
                .maybe_start(query.start)
                .end(query.available_at)
                .where_clause(&filter)
                .execute()?;
            for bar in matched {
                ensure!(
                    bar.bar_type == query.bar_type && bar.ts_event <= bar.ts_init,
                    "Invalid Bar in CTP store Catalog"
                );
                if !restored.contains_key(&bar.ts_event)
                    && let Some(bar) = overlay.row(bar)
                {
                    add(&mut rows, bar)?;
                }
            }
        }
        Ok(rows.into_values().collect())
    }
}

impl BarHistorySource for StoreHistory {
    fn bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult> {
        let spec = query.bar_type.spec();
        ensure!(
            query.bar_type.is_standard()
                && query.bar_type.is_externally_aggregated()
                && spec.step.get() == 1
                && spec.aggregation == BarAggregation::Minute
                && spec.price_type == PriceType::Last,
            "CTP store currently provides standard external one-minute LAST Bars"
        );
        ensure!(
            (query.start.is_some() || query.limit.is_some())
                && query.start.is_none_or(|start| start <= query.end)
                && query.end <= query.available_at,
            "Invalid CTP store history request"
        );
        let mut store = Store::open(&self.root)?;
        let _reading = publish::read_lock(&self.root)?;
        let overlay = publish::overlay(
            &self.root,
            query.bar_type,
            query.start,
            query.end,
            query.available_at,
        )?;
        let bars = Self::select(&mut store, query, &overlay)?;
        let incomplete = match self.coverage(&store, query, &bars) {
            Ok(outcome) => outcome,
            Err(error) => Some(format!("CTP history coverage is unverified: {error:#}")),
        };
        Ok(BarHistoryResult { bars, incomplete })
    }
}
