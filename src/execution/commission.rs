//! Commission decisions shared by standard report and isolated typed paths.
//! This module owns no history, quota, order or position state. The caller
//! proves the native fact and any allocation, and retains the first result.
//! All rate-derived fees require an observation strictly before execution.

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::{InstrumentId, TradeId}, instruments::{Instrument, InstrumentAny},
    types::{Currency, Money, Price},
};
use rust_decimal::Decimal;

use crate::{common::exchange_rules::CommissionAllocation, ctp_api::{Offset, CommissionRateObservations, TradeSnapshot}};

/// Private report construction can retry a fee failure without treating
/// the native session or order identity as invalid.
#[derive(Debug)]
pub(super) struct UnpricedTrade {
    pub instrument: InstrumentId,
    pub trade: TradeId,
}

impl std::fmt::Display for UnpricedTrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CTP private trade {} commission unavailable", self.trade)
    }
}

#[derive(Clone, Copy)]
pub(super) struct CommissionObservation {
    pub(super) fee: Option<Money>,
    pub(super) source: &'static str,
    pub(super) rate_received: Option<u64>,
}

impl CommissionObservation {
    pub(super) const fn unknown() -> Self {
        Self { fee: None, source: "unknown", rate_received: None }
    }
}

/// A supplied original fee wins; an invalid one is a conflict, not an
/// invitation to fall back to a fresh estimate. A genuine zero is valid.
pub(super) fn resolve(
    original: Option<Money>,
    estimate: impl FnOnce() -> Result<CommissionObservation>,
) -> Result<CommissionObservation> {
    if let Some(fee) = original {
        ensure!(fee.currency == Currency::CNY() && fee.as_decimal() >= Decimal::ZERO,
            "CTP invalid original commission");
        return Ok(CommissionObservation { fee: Some(fee), source: "original_fee", rate_received: None });
    }
    estimate()
}

/// Rate observations are not settlement statements. Require temporal
/// evidence and preserve exact decimal money.
pub(super) fn from_rate(
    rates: &CommissionRateObservations, definition: &InstrumentAny, day: &str,
    allocation: CommissionAllocation, price: Price, executed: UnixNanos,
) -> Result<CommissionObservation> {
    let (amount, observed) = rates.estimate_allocation(definition.id(), day,
        price.as_decimal(), definition.multiplier().as_decimal(), allocation)?;
    from_amount(amount, observed, executed)
}

fn from_amount(amount: Decimal, observed: u64, executed: UnixNanos)
    -> Result<CommissionObservation> {
    ensure!(amount >= Decimal::ZERO, "CTP negative commission estimate");
    ensure!(executed.as_u64() > observed,
        "CTP trade not proven later than commission rate observation");
    Ok(CommissionObservation {
        fee: Some(Money::from_decimal_exact(amount, Currency::CNY())?),
        source: "calculated_from_rate",
        rate_received: Some(observed),
    })
}

/// A standard report requires a known fee.
pub(super) fn report_fee(
    original: Option<Money>, rates: Option<&CommissionRateObservations>, definition: &InstrumentAny,
    day: &str, allocation: CommissionAllocation, trade: &super::native_facts::ValidatedTrade<'_>,
) -> Result<Money> {
    let observation = resolve(original, || from_rate(
        rates.context("CTP new historical/external fill has no proven original commission")?,
        definition, day, allocation, trade.price, trade.at))?;
    if let Some(observed) = observation.rate_received {
        // FillReport has no info field. Correlate with reported ctp_rates.
        log::info!("CTP trade {} commission_source=calculated_from_rate rate_received_at_ns={observed}", trade.id);
    }
    observation.fee.context("CTP report commission unknown")
}


/// Retain the first fee observation for typed delivery. An unknown fee
/// cannot be emitted as an economic fill.
pub(super) fn observe_commission(rates: Option<&CommissionRateObservations>, definition: &InstrumentAny,
    row: &TradeSnapshot, offset: Offset, trade: TradeId,
    price: Price, at: UnixNanos) -> CommissionObservation {
    let result = rates.context("Missing CTP rate observations").and_then(|rates|
        from_rate(rates, definition, &row.trading_day,
            CommissionAllocation::from_observed_offset(offset, row.quantity as u32),
            price, at));
    match result {
        Ok(observation) => observation,
        Err(error) => {
            log::warn!("CTP commission unavailable for {trade}: {error:#}");
            CommissionObservation::unknown()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_fee_is_authoritative_including_zero_and_invalid_evidence() -> Result<()> {
        let never = || -> Result<CommissionObservation> { panic!("Original fee must not be replaced") };
        for fee in [Money::from("2 CNY"), Money::from("0 CNY")] {
            let observation = resolve(Some(fee), never)?;
            assert_eq!(observation.fee, Some(fee));
            assert_eq!(observation.rate_received, None);
        }
        assert!(resolve(Some(Money::from("-1 CNY")), never).is_err());
        assert!(resolve(Some(Money::from("2 USD")), never).is_err());
        assert!(resolve(None, || Ok(CommissionObservation::unknown()))?.fee.is_none());
        Ok(())
    }

    #[test]
    fn all_rate_observations_require_strict_time_and_exact_money() -> Result<()> {
        let executed = UnixNanos::from(100_u64);
        let amount = Decimal::new(31062, 4);
        let standard = from_amount(amount, 99, executed)?;
        assert_eq!(standard.fee, Some(Money::from_decimal_exact(amount, Currency::CNY())?));
        assert_eq!(standard.source, "calculated_from_rate");
        assert_eq!(standard.rate_received, Some(99));
        assert!(from_amount(amount, 100, executed).is_err());
        assert!(from_amount(amount, 101, executed).is_err());
        assert!(from_amount(-Decimal::ONE, 99, executed).is_err());
        assert!(from_amount(Decimal::new(1, 20), 99, executed).is_err());
        assert_eq!(from_amount(Decimal::ZERO, 99, executed)?.fee, Some(Money::from("0 CNY")));
        Ok(())
    }
}
