//! Read-only, explicitly approved local Bar history.

use std::{collections::BTreeMap, io::Read, num::NonZeroUsize};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::data::{Bar, BarType, Data, HasTsInit};
use serde::{Deserialize, Serialize};

use super::{
    CtpBar,
    bar::{deserialize_bar, same_bar},
};

/// One finalized window in an approved history input. Complete windows can be
/// stored as CtpBar alone. Standard-only windows retain the available OHLCV.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum CtpHistoryRow {
    Standard(#[serde(deserialize_with = "deserialize_bar")] Bar),
    Extended(CtpBar),
}

/// A locally approved, complete standard-Bar time range for one series.
/// The operator must establish coverage independently before writing the
/// manifest, including intervals with no trades. Bounds apply to window ends.
#[derive(Debug, Deserialize, Serialize)]
pub struct CtpHistorySeries {
    pub bar_type: BarType,
    pub source: String,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub rows: Vec<CtpHistoryRow>,
}

#[derive(Debug)]
struct Window {
    bar: Bar,
    extended: Option<CtpBar>,
}

#[derive(Debug)]
struct Series {
    start: UnixNanos,
    end: UnixNanos,
    windows: Vec<Window>,
}

/// Immutable local history loaded before the client starts. Requests select a
/// bounded slice using the source window end and the current visibility clock.
#[derive(Debug)]
pub struct CtpBarHistory {
    series: BTreeMap<BarType, Series>,
    max_response_rows: NonZeroUsize,
}

impl CtpBarHistory {
    /// Reads an operator-approved JSON manifest within the explicit byte limit.
    /// Call at configuration time, outside the market data worker.
    pub fn read_approved(
        reader: impl Read,
        max_bytes: NonZeroUsize,
        max_response_rows: NonZeroUsize,
    ) -> Result<Self> {
        let cap = u64::try_from(max_bytes.get())?
            .checked_add(1)
            .context("History byte limit overflow")?;
        let mut bytes = Vec::new();
        reader.take(cap).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= max_bytes.get(),
            "Approved CTP history exceeds its byte limit"
        );
        Self::from_approved(serde_json::from_slice(&bytes)?, max_response_rows)
    }

    /// Builds the same read-only index from approved native Bars or Catalog
    /// results, with independently established coverage for each series.
    pub fn from_approved(
        inputs: Vec<CtpHistorySeries>,
        max_response_rows: NonZeroUsize,
    ) -> Result<Self> {
        let mut series = BTreeMap::new();
        for input in inputs {
            ensure!(
                input.start <= input.end && !input.source.trim().is_empty(),
                "CTP history requires a source and a valid approved range"
            );
            let mut windows = BTreeMap::<UnixNanos, Window>::new();
            for row in input.rows {
                let (bar, extended) = match row {
                    CtpHistoryRow::Standard(bar) => (CtpBar::checked_projection(bar)?, None),
                    CtpHistoryRow::Extended(bar) => {
                        let projection = CtpBar::checked_projection(bar.bar())?;
                        let extension = CtpBar::new(projection, bar.open_interest)?;
                        (projection, Some(extension))
                    }
                };
                ensure!(
                    bar.bar_type == input.bar_type
                        && (input.start..=input.end).contains(&bar.ts_event),
                    "CTP history row at {} is outside its approved series/range",
                    bar.ts_event
                );
                match windows.entry(bar.ts_event) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(Window { bar, extended });
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        let window = entry.get_mut();
                        ensure!(
                            same_bar(&window.bar, &bar),
                            "Conflicting approved Bars at {}",
                            bar.ts_event
                        );
                        if let Some(extended) = extended {
                            ensure!(
                                window
                                    .extended
                                    .as_ref()
                                    .is_none_or(|existing| existing == &extended),
                                "Conflicting CtpBars at {}",
                                bar.ts_event
                            );
                            window.extended = Some(extended);
                        }
                    }
                }
            }
            let approved = Series {
                start: input.start,
                end: input.end,
                windows: windows.into_values().collect(),
            };
            ensure!(
                series.insert(input.bar_type, approved).is_none(),
                "Duplicate approved history series {}",
                input.bar_type
            );
        }
        Ok(Self {
            series,
            max_response_rows,
        })
    }

    /// Returns standard OHLCV, including complete CtpBar projections and
    /// standard-only windows. Bounds are inclusive, rows are chronological.
    pub fn bars(
        &self,
        kind: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        limit: Option<NonZeroUsize>,
        visible_at: UnixNanos,
    ) -> Result<Vec<Bar>> {
        Ok(self
            .select(kind, start, end, limit, visible_at)?
            .iter()
            .map(|window| window.bar)
            .collect())
    }

    /// Returns complete OHLCVI. A selected standard-only window causes an
    /// explicit error identifying the missing extension.
    pub fn ctp_bars(
        &self,
        kind: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        limit: Option<NonZeroUsize>,
        visible_at: UnixNanos,
    ) -> Result<Vec<CtpBar>> {
        self.select(kind, start, end, limit, visible_at)?
            .iter()
            .map(|window| {
                window.extended.clone().with_context(|| {
                    format!(
                        "Missing approved open interest for {kind} at {}",
                        window.bar.ts_event
                    )
                })
            })
            .collect()
    }

    /// Produces sorted market data for one approved range. Each selected
    /// window contributes exactly one standard Bar to the backtest iterator.
    pub fn backtest_data(
        &self,
        kind: BarType,
        start: UnixNanos,
        end: UnixNanos,
        visible_at: UnixNanos,
    ) -> Result<Vec<Data>> {
        let mut data = Vec::new();
        for window in self.select(kind, Some(start), end, None, visible_at)? {
            if let Some(bar) = &window.extended {
                data.extend(bar.clone().into_backtest_data());
            } else {
                data.push(Data::Bar(window.bar));
            }
        }
        data.sort_by_key(HasTsInit::ts_init);
        Ok(data)
    }

    fn select(
        &self,
        kind: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        limit: Option<NonZeroUsize>,
        visible_at: UnixNanos,
    ) -> Result<&[Window]> {
        let series = self
            .series
            .get(&kind)
            .with_context(|| format!("No approved CTP history for {kind}"))?;
        ensure!(
            end <= visible_at && end <= series.end && end >= series.start,
            "CTP history end is outside approved visible coverage"
        );
        ensure!(
            start.is_some() || limit.is_some(),
            "Specify a CTP history start or record limit"
        );
        let from = start.unwrap_or(series.start);
        ensure!(
            from >= series.start && from <= end,
            "CTP history start is outside approved coverage"
        );
        let first = series
            .windows
            .partition_point(|window| window.bar.ts_event < from);
        let last = series
            .windows
            .partition_point(|window| window.bar.ts_event <= end);
        let selected = match (start, limit) {
            (None, Some(limit)) => {
                ensure!(
                    last - first >= limit.get(),
                    "Approved CTP history does not cover the requested recent row count"
                );
                &series.windows[last - limit.get()..last]
            }
            (_, Some(limit)) => &series.windows[first..first + limit.get().min(last - first)],
            (_, None) => &series.windows[first..last],
        };
        ensure!(
            selected.len() <= self.max_response_rows.get(),
            "CTP history response exceeds configured row limit"
        );
        ensure!(
            selected
                .iter()
                .all(|window| window.bar.ts_init <= visible_at),
            "Selected CTP history includes a window not yet visible"
        );
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nautilus_model::types::{Price, Quantity};
    use serde_json::json;

    #[test]
    #[ignore = "offline history selection benchmark"]
    fn benchmark_approved_history_queries() {
        use std::{hint::black_box, time::Instant};

        let bar_type = "rb2701-XSGE.CTP-1-MINUTE-LAST-EXTERNAL".parse().unwrap();
        let price = Price::from("3100");
        let step = 60_000_000_000_u64;
        let count = 30_000_u64;
        let rows = (1..=count)
            .map(|i| {
                let at = UnixNanos::from(i * step);
                let bar = Bar::new(
                    bar_type,
                    price,
                    price,
                    price,
                    price,
                    Quantity::from(5),
                    at,
                    at,
                );
                CtpHistoryRow::Extended(CtpBar::new(bar, Quantity::from(i)).unwrap())
            })
            .collect();
        let end = UnixNanos::from(count * step);
        let history = CtpBarHistory::from_approved(
            vec![CtpHistorySeries {
                bar_type,
                source: "controlled history benchmark".into(),
                start: step.into(),
                end,
                rows,
            }],
            NonZeroUsize::new(500).unwrap(),
        )
        .unwrap();

        for limit in [1, 32, 500] {
            for custom in [false, true] {
                let mut times = Vec::with_capacity(2000);
                for offset in 0..2000 {
                    let finish = UnixNanos::from((count - offset) * step);
                    let start = Instant::now();
                    let rows = if custom {
                        black_box(
                            history
                                .ctp_bars(bar_type, None, finish, NonZeroUsize::new(limit), end)
                                .unwrap(),
                        )
                        .len()
                    } else {
                        black_box(
                            history
                                .bars(bar_type, None, finish, NonZeroUsize::new(limit), end)
                                .unwrap(),
                        )
                        .len()
                    };
                    times.push(start.elapsed().as_nanos());
                    assert_eq!(rows, limit);
                }
                times.sort_unstable();
                println!(
                    "CTP_HISTORY_BENCH windows={count} queries={} custom={custom} limit={limit} p50_ns={} p99_ns={}",
                    times.len(),
                    times[999],
                    times[1979]
                );
            }
        }
    }

    #[test]
    fn approved_reader_preserves_standard_only_and_rejects_uncovered_or_future_rows() {
        let kind: BarType = "rb2701-XSGE.CTP-1-DAY-LAST-EXTERNAL".parse().unwrap();
        let ts = |value: u64| UnixNanos::from(value);
        let make = |start, end| {
            let p = Price::from("3000.0");
            Bar::new(kind, p, p, p, p, Quantity::from(2), ts(start), ts(end))
        };
        let first = CtpBar::new(make(10, 12), Quantity::from(0)).unwrap();
        let second = make(20, 22);
        let manifest = json!([{
            "bar_type": kind, "source": "controlled fixture", "start": 10, "end": 25,
            "rows": [
                {"kind": "standard", "data": first.bar()},
                {"kind": "extended", "data": first},
                {"kind": "standard", "data": second}
            ]
        }]);
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let limit = NonZeroUsize::new(2).unwrap();
        let history = CtpBarHistory::read_approved(
            bytes.as_slice(),
            NonZeroUsize::new(bytes.len()).unwrap(),
            limit,
        )
        .unwrap();
        let date_range = history
            .bars(kind, Some(ts(10)), ts(20), None, ts(22))
            .unwrap();
        assert_eq!(date_range, [first.bar(), second]);
        assert_eq!(
            history
                .ctp_bars(kind, Some(ts(10)), ts(10), None, ts(12))
                .unwrap(),
            [first]
        );
        assert!(
            history
                .ctp_bars(kind, Some(ts(10)), ts(20), None, ts(22))
                .is_err()
        );
        assert!(
            history
                .bars(kind, Some(ts(10)), ts(20), None, ts(21))
                .is_err()
        );
        assert!(
            history
                .bars(kind, Some(ts(9)), ts(20), None, ts(22))
                .is_err()
        );
        assert!(
            history
                .bars(kind, Some(ts(10)), ts(26), None, ts(26))
                .is_err()
        );
        assert!(
            history
                .bars(kind, Some(ts(13)), ts(19), None, ts(22))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            history
                .bars(kind, None, ts(20), NonZeroUsize::new(1), ts(22))
                .unwrap(),
            [second]
        );
        assert!(
            CtpBarHistory::read_approved(bytes.as_slice(), NonZeroUsize::new(1).unwrap(), limit)
                .is_err()
        );
        assert!(matches!(
            history
                .backtest_data(kind, ts(10), ts(20), ts(22))
                .unwrap()
                .as_slice(),
            [Data::Bar(_), Data::Custom(_), Data::Bar(_)]
        ));
    }
}
