//! Replay a completed Tick file once for all requested Bar series.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::BufReader,
    path::Path,
    rc::Rc,
    sync::Arc,
};

use crate::{
    calendar::TradingCalendar,
    data::whole_contracts,
    exchange::split_future_id,
    history_source::bar_windows_for_day,
    market_data::CtpBar,
    replay::{CtpBarClosePolicy, CtpReplayDataClient},
};
use anyhow::{Context, Result, ensure};
use nautilus_common::{
    clients::DataClient, clock::VirtualClock, messages::data::SubscribeCustomData,
};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{BarType, Data},
    identifiers::ClientId,
    instruments::{Instrument, InstrumentAny},
};
use serde::Serialize;

use super::{
    Store, publish,
    tick_file::{Tick, TickFile},
    validate_bar_type,
};

#[derive(Debug, Serialize)]
pub struct SeriesResult {
    pub bar_type: BarType,
    pub inserted: usize,
    pub updated: usize,
    pub generated: usize,
    pub missing_windows: Vec<UnixNanos>,
}

/// Generates and publishes the requested series from the same Tick file.
pub fn aggregate(
    root: &Path,
    calendar: Arc<TradingCalendar>,
    input: &Path,
    kinds: &[BarType],
) -> Result<Vec<SeriesResult>> {
    let mut file: TickFile = serde_json::from_reader(BufReader::new(File::open(input)?))?;
    let id = file.instrument.id;
    ensure!(
        file.start < file.end && !file.ticks.is_empty(),
        "Empty reconciled Tick interval"
    );
    ensure!(!kinds.is_empty(), "Specify at least one Bar type");
    let exchange = calendar
        .exchange(split_future_id(&id)?.1)
        .context("Missing CTP exchange calendar")?;
    let product = file.instrument.underlying.to_ascii_uppercase();
    let phases = exchange.sessions(&product, file.trading_day)?;
    let first = phases.first().context("Missing trading-day phases")?.start;
    let close = phases
        .iter()
        .filter(|phase| phase.is_continuous())
        .map(|phase| phase.end)
        .max()
        .context("Missing trading-day close")?;
    ensure!(
        first <= file.start && file.end <= close,
        "Tick file is outside its trading day"
    );

    let mut expected = BTreeMap::new();
    for &kind in kinds {
        validate_bar_type(kind)?;
        ensure!(
            kind.instrument_id() == id,
            "Bar type {kind} does not match Tick file instrument {id}"
        );
        let windows = bar_windows_for_day(exchange, &file.instrument, kind, file.trading_day)?
            .into_iter()
            .filter_map(|(start, end)| (file.start <= start && end <= file.end).then_some(end))
            .collect::<BTreeSet<_>>();
        ensure!(
            expected.insert(kind, windows).is_none(),
            "Duplicate Bar type {kind}"
        );
    }
    let bars = replay(&mut file, calendar, kinds, first, &expected)?;

    fs::create_dir_all(root.join("catalog"))?;
    let mut store = Store::open(root)?;
    let _writer = publish::write_lock(&store.state)?;
    publish::recover(&store)?;
    publish::clean_staging(&store.state)?;
    let definition: InstrumentAny = file.instrument.into();
    let definitions = store.catalog.query_instruments_filtered(
        Some(&[id.to_string()]),
        Some(Instrument::ts_init(&definition)),
        Some(Instrument::ts_init(&definition)),
    )?;
    if let Some(current) = definitions.first() {
        ensure!(
            serde_json::to_value(current)? == serde_json::to_value(&definition)?,
            "Conflicting futures definition for {id}"
        );
    } else {
        store.catalog.write_instruments(vec![definition])?;
    }
    let mut results = Vec::with_capacity(kinds.len());
    for &kind in kinds {
        let previous = store.ctp_bars(kind, file.start, file.end, UnixNanos::from(u64::MAX))?;
        let previous_by_end: BTreeMap<_, _> =
            previous.iter().map(|bar| (bar.ts_event, *bar)).collect();
        let mut missing = expected.remove(&kind).expect("requested series");
        let mut result = SeriesResult {
            bar_type: kind,
            inserted: 0,
            updated: 0,
            generated: bars.get(&kind).map_or(0, Vec::len),
            missing_windows: Vec::new(),
        };
        let mut changes = Vec::new();
        for &bar in bars.get(&kind).into_iter().flatten() {
            missing.remove(&bar.ts_event);
            match previous_by_end.get(&bar.ts_event) {
                None => result.inserted += 1,
                Some(before) if *before != bar => result.updated += 1,
                Some(_) => continue,
            }
            changes.push(bar);
        }
        result.missing_windows = missing.into_iter().collect();
        publish::publish(&mut store, kind, &previous_by_end, &changes)?;
        results.push(result);
    }
    Ok(results)
}

fn replay(
    file: &mut TickFile,
    calendar: Arc<TradingCalendar>,
    kinds: &[BarType],
    first: UnixNanos,
    expected: &BTreeMap<BarType, BTreeSet<UnixNanos>>,
) -> Result<BTreeMap<BarType, Vec<CtpBar>>> {
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    clock.borrow_mut().advance_time(first, true);
    let client_id = ClientId::from("CTP-AGGREGATE");
    let (mut client, feed) = CtpReplayDataClient::new(
        client_id,
        vec![file.instrument.clone()],
        calendar,
        clock.clone(),
    )?;
    client.start()?;
    for &kind in kinds {
        client.subscribe(SubscribeCustomData::new(
            Some(client_id),
            Some(file.instrument.id.venue),
            CtpBar::data_type(kind),
            Default::default(),
            first,
            None,
            None,
        ))?;
    }
    let mut bars = BTreeMap::<BarType, Vec<CtpBar>>::new();
    let mut collect = |batch: Vec<Data>| -> Result<()> {
        for item in batch {
            let Data::Custom(custom) = item else {
                continue;
            };
            let bar = *custom
                .data
                .as_any()
                .downcast_ref::<CtpBar>()
                .context("Unexpected Adapter replay data")?;
            let windows = expected
                .get(&bar.bar_type)
                .context("Unexpected Adapter Bar series")?;
            if windows.contains(&bar.ts_event) {
                let series = bars.entry(bar.bar_type).or_default();
                ensure!(
                    series
                        .last()
                        .is_none_or(|last| last.ts_event < bar.ts_event),
                    "Adapter replay emitted an unordered or duplicate Bar"
                );
                series.push(bar);
            }
        }
        Ok(())
    };
    let day = file.trading_day.strftime("%Y%m%d").to_string();
    let mut previous = first;
    for row in std::mem::take(&mut file.ticks) {
        let tick = match row {
            Tick::Recorded(tick) => *tick,
            Tick::Recovered(tick) => {
                ensure!(
                    file.start <= tick.ts_event
                        && tick.ts_init >= tick.ts_event
                        && tick.ts_event.as_u64() % 1_000_000 == 0
                        && whole_contracts(tick.open_interest as f64) == Some(tick.open_interest),
                    "Invalid recovered Tick timestamp"
                );
                tick.into_bar_input(&file.instrument, &day)?
            }
        };
        let at = tick.ts_init;
        ensure!(
            tick.instrument_id == file.instrument.id
                && tick.trading_day == day
                && tick
                    .exchange_timestamp
                    .is_some_and(|time| first <= time && time <= file.end)
                && previous <= at,
            "Invalid Tick identity, interval or receipt order"
        );
        while let Some(deadline) = feed.next_deadline().filter(|deadline| *deadline < at) {
            clock.borrow_mut().advance_time(deadline, true);
            collect(feed.close_due()?)?;
        }
        clock.borrow_mut().advance_time(at, true);
        collect(feed.ingest(tick)?)?;
        previous = at;
    }
    let horizon: UnixNanos = file
        .end
        .as_u64()
        .saturating_add(CtpBarClosePolicy::default().max_delay_ns())
        .into();
    while let Some(deadline) = feed.next_deadline().filter(|deadline| *deadline <= horizon) {
        clock.borrow_mut().advance_time(deadline, true);
        collect(feed.close_due()?)?;
    }
    client.stop()?;
    Ok(bars)
}
