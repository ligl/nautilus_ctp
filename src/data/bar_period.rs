//! CTP Bar admission and window width, independent of the native SDK.

use anyhow::{Context, Result, ensure};
use nautilus_model::{
    data::{BarSpecification, BarType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
};

use crate::{
    common::enums::{CtpExchange, split_future_id},
    periods::CalendarPeriod,
};

pub(crate) fn supports_instrument(instrument: InstrumentId) -> bool {
    let Ok((contract, CtpExchange::Shfe)) = split_future_id(&instrument) else {
        return false;
    };
    let product = contract.trim_end_matches(|c: char| c.is_ascii_digit());
    ["rb", "hc", "bu"]
        .iter()
        .any(|supported| product.eq_ignore_ascii_case(supported))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarPeriod {
    Intraday(u64),
    Calendar(CalendarPeriod),
}

pub(crate) fn period(bar_type: BarType, instrument: InstrumentId) -> Result<BarPeriod> {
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
                BarAggregation::Minute
                    | BarAggregation::Hour
                    | BarAggregation::Day
                    | BarAggregation::Week
            ),
        "CTP requires a MINUTE, HOUR, DAY or WEEK LAST bar"
    );
    let checked =
        BarSpecification::new_checked(spec.step.get(), spec.aggregation, spec.price_type)?;
    Ok(match checked.aggregation {
        BarAggregation::Day => BarPeriod::Calendar(CalendarPeriod::Days(checked.step.get())),
        BarAggregation::Week => BarPeriod::Calendar(CalendarPeriod::Weeks(checked.step.get())),
        _ => BarPeriod::Intraday(
            u64::try_from(checked.timedelta().as_nanos()).context("CTP bar duration overflows")?,
        ),
    })
}
