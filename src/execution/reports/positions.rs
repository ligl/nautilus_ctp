//! Projection of independent, directional native position facts.

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::PositionSide,
    identifiers::{AccountId, InstrumentId},
    reports::PositionStatusReport,
    types::Quantity,
};
use rust_decimal::Decimal;
use std::collections::{HashMap, HashSet};

use crate::{
    common::enums::{CtpExchange, split_future_id},
    ctp_api::{CtpPositionSide, PositionBucket, PositionSnapshot},
    execution::native_facts::{contract, matches_native, resolve_instrument, trading_date},
};

pub(in crate::execution) enum PositionReportScope<'a> {
    Startup(&'a HashSet<InstrumentId>),
    Query(Option<InstrumentId>),
}

/// Gross position facts come directly from the native position query, not
/// opening lots, trade history, or current close commitments.
pub(in crate::execution) fn independent_position_reports(
    rows: &[PositionSnapshot],
    day: &str,
    observed: UnixNanos,
    cache: &Cache,
    account: AccountId,
    selection: PositionReportScope<'_>,
) -> Result<Vec<PositionStatusReport>> {
    trading_date(day)?;
    let scope = match selection {
        PositionReportScope::Startup(_) => None,
        PositionReportScope::Query(instrument) => instrument,
    };
    let mut quantities = HashMap::<InstrumentId, [Option<i64>; 2]>::new();
    let mut seen = HashSet::new();
    for row in rows {
        if let Some(id) = scope
            && !matches_native(contract(cache, id)?, &row.instrument, &row.exchange)?
        {
            continue;
        }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        contract(cache, id)?;
        // A valid explicit zero is not an assertion about an omitted instrument.
        ensure!(
            row.speculative && row.trading_day == day && row.quantity >= 0 && row.today >= 0,
            "CTP unsupported or invalid position report scope"
        );
        let side = match row.side.context("Missing native position direction")? {
            CtpPositionSide::Long => 0,
            CtpPositionSide::Short => 1,
        };
        let date = row.bucket.context("Missing native position bucket")?;
        let bucket = match split_future_id(&id)?.1 {
            CtpExchange::Shfe | CtpExchange::Ine => {
                let today = date == PositionBucket::Today;
                ensure!(
                    row.today == if today { row.quantity } else { 0 },
                    "CTP inconsistent PositionDate/TodayPosition"
                );
                u8::from(today)
            }
            // A single directional total can include earlier lots. Do not
            // add TodayPosition or allow a second row to double-count it.
            CtpExchange::Dce | CtpExchange::Czce | CtpExchange::Cffex | CtpExchange::Gfex => {
                ensure!(
                    row.today <= row.quantity,
                    "CTP TodayPosition exceeds Position"
                );
                0
            }
        };
        ensure!(
            seen.insert((id, side, bucket)),
            "CTP duplicate native position bucket"
        );
        let total = quantities.entry(id).or_default()[side].get_or_insert(0);
        *total = total
            .checked_add(i64::from(row.quantity))
            .context("CTP position quantity overflow")?;
    }
    let mut reports = Vec::with_capacity(quantities.len());
    for (id, [long, short]) in quantities {
        // Runtime can compare observed directions even at zero quantity.
        // Startup keeps one flat report for an explicitly observed flat instrument.
        let (long, short, flat) = match selection {
            PositionReportScope::Startup(netting) if netting.contains(&id) && long.is_some() && short.is_some() => {
                // The Netting consumer compares both observed directions, including zero.
                (long, short, None)
            }
            PositionReportScope::Startup(_) => {
                let long = long.filter(|qty| *qty > 0);
                let short = short.filter(|qty| *qty > 0);
                (
                    long,
                    short,
                    (long.is_none() && short.is_none()).then_some(0),
                )
            }
            PositionReportScope::Query(_) => (long, short, None),
        };
        for (side, qty) in [
            (PositionSide::Long, long),
            (PositionSide::Short, short),
            (PositionSide::Flat, flat),
        ] {
            let Some(qty) = qty else {
                continue;
            };
            reports.push(PositionStatusReport::new(
                account,
                id,
                side,
                Quantity::from_decimal_dp(Decimal::from(qty), 0)?,
                observed,
                observed,
                None,
                None,
                None,
            ));
        }
    }
    reports.sort_by_key(|row| row.instrument_id);
    Ok(reports)
}
