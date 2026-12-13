//! Commission decisions shared by standard report and isolated typed paths.
//! This module owns no history, quota, order or position state. The caller
//! proves the native fact and any allocation, and retains the first result.
//! Production reports require prior rate observation; the isolated fixture
//! may attest stable rates or exercise candidate settlement rounding.

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::TradeId, instruments::{Instrument, InstrumentAny},
    types::{Currency, Money, Price},
};
use rust_decimal::Decimal;

use crate::{common::exchange_rules::CommissionAllocation, ctp_api::{Offset, RateFacts}};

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
        return Ok(CommissionObservation { fee: Some(fee), source: "fixture_oracle", rate_received: None });
    }
    estimate()
}

/// A rate observation is not a settlement statement. Its time must be
/// strictly earlier than the native execution time on the standard path.
/// The other two modes are restricted to the isolated SDK test profile.
#[derive(Clone, Copy)]
pub(super) enum RateEvidence {
    PriorTo(UnixNanos),
    IsolatedStable,
    IsolatedSettlementCandidate,
}

pub(super) fn from_rate(
    rates: &RateFacts, definition: &InstrumentAny, day: &str,
    allocation: CommissionAllocation, price: Price, evidence: RateEvidence,
) -> Result<CommissionObservation> {
    ensure!(!matches!(evidence, RateEvidence::IsolatedSettlementCandidate),
        "CTP settlement candidate requires its own arithmetic");
    let (amount, observed) = rates.estimate_allocation(definition.id(), day,
        price.as_decimal(), definition.multiplier().as_decimal(), allocation)?;
    from_amount(amount, observed, evidence)
}

/// The isolated settlement candidate uses different arithmetic but the
/// same validation and Money conversion; never select it for a report.
pub(super) fn isolated_settlement(
    rates: &RateFacts, definition: &InstrumentAny, day: &str,
    offset: Offset, price: Price, quantity: u32,
) -> Result<CommissionObservation> {
    let (amount, observed) = rates.estimate_settlement_commission(definition.id(), day,
        offset, price.as_decimal(), definition.multiplier().as_decimal(), quantity)?;
    from_amount(amount, observed, RateEvidence::IsolatedSettlementCandidate)
}

fn from_amount(amount: Decimal, observed: u64, evidence: RateEvidence)
    -> Result<CommissionObservation> {
    ensure!(amount >= Decimal::ZERO, "CTP negative commission estimate");
    if let RateEvidence::PriorTo(executed) = evidence {
        ensure!(executed.as_u64() > observed,
            "CTP trade not proven later than commission rate observation");
    }
    Ok(CommissionObservation {
        fee: Some(Money::from_decimal_exact(amount, Currency::CNY())?),
        source: match evidence {
            RateEvidence::PriorTo(_) | RateEvidence::IsolatedStable => "calculated_from_rate",
            RateEvidence::IsolatedSettlementCandidate => "settlement_estimate_from_rate",
        },
        rate_received: Some(observed),
    })
}

/// A standard report requires a known fee; the isolated typed-event
/// exception for unknown commission cannot enter this API.
pub(super) fn report_fee(
    original: Option<Money>, rates: Option<&RateFacts>, definition: &InstrumentAny,
    day: &str, allocation: CommissionAllocation, price: Price, at: UnixNanos,
    trade: TradeId,
) -> Result<Money> {
    let observation = resolve(original, || from_rate(
        rates.context("CTP new historical/external fill has no proven original commission")?,
        definition, day, allocation, price, RateEvidence::PriorTo(at)))?;
    if let Some(observed) = observation.rate_received {
        // FillReport has no info field. Correlate with reported ctp_rates.
        log::info!("CTP trade {trade} commission_source=calculated_from_rate rate_received_at_ns={observed}");
    }
    observation.fee.context("CTP report commission unknown")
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
    fn standard_and_isolated_rates_share_exact_money_but_not_time_admission() -> Result<()> {
        let executed = UnixNanos::from(100_u64);
        let amount = Decimal::new(31062, 4);
        let standard = from_amount(amount, 99, RateEvidence::PriorTo(executed))?;
        let stable = from_amount(amount, 100, RateEvidence::IsolatedStable)?;
        assert_eq!(standard.fee, stable.fee);
        assert_eq!(standard.source, stable.source);
        assert_eq!(standard.rate_received, Some(99));
        assert!(from_amount(amount, 100, RateEvidence::PriorTo(executed)).is_err());
        assert!(from_amount(amount, 101, RateEvidence::PriorTo(executed)).is_err());
        for evidence in [RateEvidence::PriorTo(executed), RateEvidence::IsolatedStable,
            RateEvidence::IsolatedSettlementCandidate] {
            assert!(from_amount(-Decimal::ONE, 99, evidence).is_err());
            assert!(from_amount(Decimal::new(1, 20), 99, evidence).is_err());
            assert_eq!(from_amount(Decimal::ZERO, 99, evidence)?.fee, Some(Money::from("0 CNY")));
        }
        Ok(())
    }
}
