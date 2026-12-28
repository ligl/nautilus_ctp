//! CTP Bar admission and window width, independent of the native SDK.

use anyhow::{Context, Result, ensure};
use nautilus_model::{
    data::{BarSpecification, BarType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
};

use crate::common::enums::{CtpExchange, split_future_id};

use super::{bar_schedule::BarBoundaryPolicy, periods::CalendarPeriod};

// A boundary candidate is not an admitted Bar producer. Keep the profile
// selection and the production gate distinct even when policies coincide.
#[derive(Clone, Copy)]
enum BarProfile {
    ShfeRbHcBu,
    DceYDiagnostic,
}

fn profile(instrument: InstrumentId) -> Option<BarProfile> {
    let (contract, exchange) = split_future_id(&instrument).ok()?;
    let product = contract.trim_end_matches(|c: char| c.is_ascii_digit());
    match exchange {
        CtpExchange::Shfe
            if ["rb", "hc", "bu"]
                .iter()
                .any(|supported| product.eq_ignore_ascii_case(supported)) =>
        {
            Some(BarProfile::ShfeRbHcBu)
        }
        CtpExchange::Dce if product.eq_ignore_ascii_case("y") => {
            Some(BarProfile::DceYDiagnostic)
        }
        _ => None,
    }
}

/// Only the existing validated SHFE profiles are admitted to production.
pub(crate) fn supports_instrument(instrument: InstrumentId) -> bool {
    matches!(profile(instrument), Some(BarProfile::ShfeRbHcBu))
}

pub(crate) fn boundary_policy(instrument: InstrumentId) -> Result<BarBoundaryPolicy> {
    match profile(instrument).context("CTP instrument has no validated or diagnostic Bar profile")? {
        BarProfile::ShfeRbHcBu => Ok(BarBoundaryPolicy::ShfeHalfSecond),
        BarProfile::DceYDiagnostic => Ok(BarBoundaryPolicy::OrdinaryMinute),
    }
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
