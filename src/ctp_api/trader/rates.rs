//! Account-bound, read-only rate observations. Query receipt is not proof of
//! the broker's effective rate at an earlier fill or of an atomic account cut.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::{
    *, THOST_FTDC_IR_All as INVESTOR_RANGE_ALL, THOST_FTDC_IR_Single as INVESTOR_RANGE_SINGLE,
};
use nautilus_common::live::dst::time;
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::common::enums::{native_future_symbol, split_future_id};
use crate::common::exchange_rules::{RateTerms, CommissionAllocation};

use super::{AccountBinding, Event, Offset, TraderLogin, TraderPrivateEvent, TraderSession,
    query::{QueryGuard, TraderEvents}};
use super::super::protocol::{Response, put, sdk_decimal, text};

fn receipt_ns() -> u64 {
    get_atomic_clock_realtime().get_time_ns().as_u64()
}

fn code(value: i8) -> Option<char> {
    let value = value as u8;
    value.is_ascii_graphic().then_some(char::from(value))
}

impl RateTerms {
    fn from_sdk(by_money: f64, by_volume: f64) -> Self {
        Self { by_money: sdk_decimal(by_money), by_volume: sdk_decimal(by_volume) }
    }

    /// Candidate settlement estimate, independently of reported account funds.
    /// Only the isolated fixture exercises this policy; applicability must
    /// be established by the caller. Mixed/sub-cent fixed terms are unverified.
    fn settlement_candidate(self, price: Decimal, multiplier: i32, qty: u32) -> Result<Decimal> {
        let money = self.by_money.context("Unknown by-money rate")?;
        let volume = self.by_volume.context("Unknown by-volume rate")?;
        ensure!(money.is_zero() || volume.is_zero(), "Mixed fee settlement unverified");
        ensure!(volume.round_dp(2) == volume, "Sub-cent fixed fee settlement unverified");
        let raw = self.estimate(price, multiplier, qty)?;
        Ok(raw.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum InvestorRange {
    All,
    Single,
}

#[derive(Clone, Serialize)]
pub(crate) struct MarginRate {
    pub long: RateTerms,
    pub short: RateTerms,
    // Preserve the source mode, including unsupported values. In
    // particular, a relative rate is not an absolute broker rate.
    pub is_relative: i32,
    pub hedge_flag: Option<char>,
}

#[derive(Clone, Serialize)]
pub(crate) struct CommissionRate {
    pub open: RateTerms,
    pub close: RateTerms,
    pub close_today: RateTerms,
    pub business_type: Option<char>,
}

impl CommissionRate {
    fn validate_futures_scope(&self) -> Result<()> {
        // The exact instrument definition already establishes futures scope.
        // A missing BizType adds no information, but a conflicting code matters.
        ensure!(self.business_type.is_none_or(|code| code == char::from(THOST_FTDC_BZTP_Future)),
            "CTP commission business type mismatch");
        Ok(())
    }
}

pub(super) struct ContractRateRow<T> {
    broker_id: String,
    investor_id: String,
    instrument: String,
    exchange: String,
    invest_unit_id: String,
    investor_range: i8,
    received_at_ns: u64,
    rate: T,
}

impl From<&CThostFtdcInstrumentMarginRateField> for ContractRateRow<MarginRate> {
    fn from(row: &CThostFtdcInstrumentMarginRateField) -> Self {
        Self {
            broker_id: text(&row.BrokerID),
            investor_id: text(&row.InvestorID),
            instrument: text(&row.InstrumentID),
            exchange: text(&row.ExchangeID),
            invest_unit_id: text(&row.InvestUnitID),
            investor_range: row.InvestorRange,
            received_at_ns: receipt_ns(),
            rate: MarginRate {
                long: RateTerms::from_sdk(row.LongMarginRatioByMoney, row.LongMarginRatioByVolume),
                short: RateTerms::from_sdk(row.ShortMarginRatioByMoney, row.ShortMarginRatioByVolume),
                is_relative: row.IsRelative,
                hedge_flag: code(row.HedgeFlag),
            },
        }
    }
}

impl From<&CThostFtdcInstrumentCommissionRateField> for ContractRateRow<CommissionRate> {
    fn from(row: &CThostFtdcInstrumentCommissionRateField) -> Self {
        Self {
            broker_id: text(&row.BrokerID),
            investor_id: text(&row.InvestorID),
            instrument: text(&row.InstrumentID),
            exchange: text(&row.ExchangeID),
            invest_unit_id: text(&row.InvestUnitID),
            investor_range: row.InvestorRange,
            received_at_ns: receipt_ns(),
            rate: CommissionRate {
                open: RateTerms::from_sdk(row.OpenRatioByMoney, row.OpenRatioByVolume),
                close: RateTerms::from_sdk(row.CloseRatioByMoney, row.CloseRatioByVolume),
                close_today: RateTerms::from_sdk(row.CloseTodayRatioByMoney, row.CloseTodayRatioByVolume),
                // Do not collapse malformed nonblank bytes into an absent code.
                business_type: match row.BizType as u8 {
                    0 | b' ' => None,
                    value => Some(char::from(value)),
                },
            },
        }
    }
}

#[derive(Clone, Serialize)]
struct ObservedRate<T> {
    investor_range: InvestorRange,
    exchange_reported: bool,
    received_at_ns: u64,
    rate: T,
}

impl<T> ContractRateRow<T> {
    /// The caller must already have established a unique exact instrument
    /// definition in this session, including the exchange. This is why an
    /// empty response ExchangeID does not become an invented venue.
    fn bind(self, login: &TraderLogin, binding: &AccountBinding, instrument: InstrumentId) -> Result<ObservedRate<T>> {
        ensure!(self.broker_id == login.broker_id, "CTP rate broker mismatch");
        ensure!(self.instrument == native_future_symbol(&instrument)?.as_ref(), "CTP rate instrument mismatch");
        ensure!(self.exchange.is_empty() || self.exchange == split_future_id(&instrument)?.1.as_str(), "CTP rate exchange mismatch");
        ensure!(self.invest_unit_id.is_empty(), "CTP rate investment unit unsupported");
        let investor_range = match self.investor_range as u8 {
            INVESTOR_RANGE_ALL => {
                ensure!(self.investor_id.is_empty() || self.investor_id == binding.investor_id,
                    "CTP rate investor mismatch");
                InvestorRange::All
            }
            INVESTOR_RANGE_SINGLE => {
                ensure!(self.investor_id == binding.investor_id, "CTP rate investor mismatch");
                InvestorRange::Single
            }
            _ => anyhow::bail!("CTP rate investor range cannot be verified"),
        };
        Ok(ObservedRate {
            investor_range, exchange_reported: !self.exchange.is_empty(),
            received_at_ns: self.received_at_ns, rate: self.rate,
        })
    }
}

#[derive(Clone, Serialize)]
struct BrokerParams {
    currency_id: String,
    account_id_reported: bool,
    received_at_ns: u64,
    margin_price_type: Option<char>,
    algorithm: Option<char>,
    available_include_close_profit: Option<char>,
    option_royalty_price_type: Option<char>,
}

pub(super) struct BrokerParamsRow {
    broker_id: String,
    investor_id: String,
    account_id: String,
    params: BrokerParams,
}

impl From<&CThostFtdcBrokerTradingParamsField> for BrokerParamsRow {
    fn from(row: &CThostFtdcBrokerTradingParamsField) -> Self {
        let account_id = text(&row.AccountID);
        Self {
            broker_id: text(&row.BrokerID),
            investor_id: text(&row.InvestorID),
            params: BrokerParams {
                currency_id: text(&row.CurrencyID),
                account_id_reported: !account_id.is_empty(),
                received_at_ns: receipt_ns(),
                margin_price_type: code(row.MarginPriceType),
                algorithm: code(row.Algorithm),
                available_include_close_profit: code(row.AvailIncludeCloseProfit),
                option_royalty_price_type: code(row.OptionRoyaltyPriceType),
            },
            account_id,
        }
    }
}

impl BrokerParamsRow {
    fn bind(self, login: &TraderLogin, binding: &AccountBinding) -> Result<BrokerParams> {
        ensure!(self.broker_id == login.broker_id && self.investor_id == binding.investor_id,
            "CTP trading parameters investor mismatch");
        ensure!(self.account_id.is_empty() || self.account_id == binding.account_id,
            "CTP trading parameters account mismatch");
        ensure!(matches!(self.params.currency_id.as_str(), "CNY" | "RMB"),
            "CTP trading parameters currency mismatch");
        Ok(self.params)
    }
}

#[derive(Clone, Serialize)]
struct ContractRates {
    instrument_id: InstrumentId,
    multiplier: i32,
    margin: Option<ObservedRate<MarginRate>>,
    commission: ObservedRate<CommissionRate>,
}

/// An observed set, not an account-level margin model or a readiness receipt.
#[derive(Clone, Serialize)]
pub(crate) struct RateFacts {
    schema_version: u8,
    login_trading_day: String,
    effective_time_verified: bool,
    broker_params: Option<BrokerParams>,
    contracts: Vec<ContractRates>,
}

impl RateFacts {
    /// Coverage means a scoped rate row was observed, not that its six
    /// values are all valid or that its effective time is certified.
    pub(crate) fn has_contract(&self, instrument: InstrumentId, day: &str) -> bool {
        self.login_trading_day == day && self.contracts.iter().any(|row| row.instrument_id == instrument)
    }

    fn append_commission(prior: Option<&Self>, day: String, row: ContractRates) -> Result<Self> {
        let mut facts = if let Some(prior) = prior {
            ensure!(prior.login_trading_day == day, "CTP commission observation belongs to another trading day");
            ensure!(!prior.has_contract(row.instrument_id, &day), "CTP commission observation already exists");
            prior.clone()
        } else {
            Self { schema_version: 2, login_trading_day: day, effective_time_verified: false,
                broker_params: None, contracts: Vec::new() }
        };
        // Version 1 is the legacy complete diagnostics observation. A
        // commission-only row explicitly has no margin observation.
        facts.schema_version = 2;
        facts.contracts.push(row);
        Ok(facts)
    }

    /// Calculate from the bound observation, not from an instrument-wide fee
    /// model. Caller must independently establish effective-time applicability.
    /// The returned timestamp identifies the rate observation, not the fill.
    pub(crate) fn estimate_commission(
        &self, instrument: InstrumentId, day: &str, offset: Offset,
        price: Decimal, multiplier: Decimal, quantity: u32,
    ) -> Result<(Decimal, u64)> {
        // Existing live callers have no certified quota allocation. Retain
        // the observed-offset behavior and all scope/time admission checks.
        self.estimate_allocation(instrument, day, price, multiplier,
            CommissionAllocation::from_observed_offset(offset, quantity))
    }

    /// Rate binding and arithmetic for a caller-proven allocation. This
    /// does not establish that a mixed allocation is applicable to a market
    /// or authorize any order; the execution owner must prove that separately.
    pub(crate) fn estimate_allocation(
        &self, instrument: InstrumentId, day: &str, price: Decimal,
        multiplier: Decimal, allocation: CommissionAllocation,
    ) -> Result<(Decimal, u64)> {
        let row = self.bound_contract(instrument, day, multiplier)?;
        let rate = &row.commission.rate;
        let amount = allocation.estimate(price, row.multiplier,
            rate.open, rate.close, rate.close_today)?;
        Ok((amount, row.commission.received_at_ns))
    }

    /// Same bound facts and scope as the raw estimate, but with the candidate
    /// settled-cent arithmetic. Not a settlement report or a production gate.
    pub(crate) fn estimate_settlement_commission(
        &self, instrument: InstrumentId, day: &str, offset: Offset,
        price: Decimal, multiplier: Decimal, quantity: u32,
    ) -> Result<(Decimal, u64)> {
        let row = self.bound_contract(instrument, day, multiplier)?;
        let rate = &row.commission.rate;
        // Keep the isolated settlement experiment limited to identical
        // terms. Its rounding assumptions do not cover arbitrary splits.
        ensure!(offset != Offset::Close || rate.close == rate.close_today,
            "CTP generic close settlement allocation unverified");
        let terms = match offset {
            Offset::Open => rate.open,
            Offset::Close | Offset::CloseYesterday => rate.close,
            Offset::CloseToday => rate.close_today,
        };
        Ok((terms.settlement_candidate(price, row.multiplier, quantity)?, row.commission.received_at_ns))
    }

    fn bound_contract(&self, instrument: InstrumentId, day: &str, multiplier: Decimal) -> Result<&ContractRates> {
        ensure!(day == self.login_trading_day, "CTP commission rate trading day mismatch");
        let row = self.contracts.iter().find(|row| row.instrument_id == instrument)
            .context("Missing bound CTP commission rate")?;
        ensure!(Decimal::from(row.multiplier) == multiplier, "CTP commission multiplier mismatch");
        Ok(row)
    }
}

impl TraderSession {
    /// Serial query on the same bound Trader generation. The timeout covers
    /// the entire explicit list; no automatic universe scan or retry of a
    /// timed-out accepted request.
    pub(crate) async fn query_rate_facts(&mut self, instruments: &[InstrumentId], timeout: Duration) -> Result<RateFacts> {
        let day = self.query_identity()?.0.trading_day.clone();
        ensure!(!instruments.is_empty(), "CTP rate query has no instruments");
        let guard = QueryGuard::new(&self.session_valid);
        let facts = time::timeout(timeout, async {
            let broker_params = self.query_broker_params().await?;
            let mut contracts = Vec::with_capacity(instruments.len());
            for &instrument in instruments {
                let definition = self.lookup(instrument).await?;
                ensure!(definition.product_class as u8 == THOST_FTDC_PC_Futures && definition.volume_multiple > 0,
                    "CTP rate query requires a futures contract");
                let margin = self.query_margin_rate(instrument).await?;
                let commission = self.query_commission_rate(instrument, None).await?
                    .context("CTP returned no row for commission rate query")?;
                contracts.push(ContractRates { instrument_id: instrument, multiplier: definition.volume_multiple,
                    margin: Some(margin), commission });
            }
            ensure!(self.health().is_current(), "CTP account changed during rate queries");
            Ok::<_, anyhow::Error>(RateFacts {
                schema_version: 1, login_trading_day: day, effective_time_verified: false,
                broker_params: Some(broker_params), contracts,
            })
        }).await.context("CTP rate queries timed out")??;
        guard.complete()?;
        Ok(facts)
    }

    /// Acquire a missing commission row independently of margin and funds
    /// diagnostics. Only the same bound session can extend its own facts.
    /// Keep old observations while routing private callbacks during both
    /// requests. The caller installs the new snapshot only after success.
    pub(crate) async fn query_missing_commission(&mut self, prior: Option<&RateFacts>,
        instrument: InstrumentId, timeout: Duration,
        on_private: &mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send),
    ) -> Result<Option<RateFacts>> {
        let day = self.query_identity()?.0.trading_day.clone();
        if let Some(prior) = prior {
            ensure!(prior.login_trading_day == day && !prior.has_contract(instrument, &day),
                "CTP missing commission query requires a new same-day contract");
        }
        let guard = QueryGuard::new(&self.session_valid);
        let row = time::timeout(timeout, async {
            let definition = self.lookup_with(instrument, Some(&mut *on_private)).await?;
            ensure!(definition.product_class as u8 == THOST_FTDC_PC_Futures && definition.volume_multiple > 0,
                "CTP commission query requires a futures contract");
            let commission = self.query_commission_rate(instrument, Some(&mut *on_private)).await?;
            Ok::<_, anyhow::Error>(commission.map(|commission| ContractRates {
                instrument_id: instrument, multiplier: definition.volume_multiple,
                margin: None, commission,
            }))
        }).await.context("CTP independent commission query timed out")??;
        // A successful terminal response without a row completes the
        // query without establishing a rate or invalidating transport.
        guard.complete()?;
        row.map(|row| RateFacts::append_commission(prior, day, row)).transpose()
    }

    async fn query_broker_params(&mut self) -> Result<BrokerParams> {
        let (login, binding) = self.query_identity()?;
        let mut request = CThostFtdcQryBrokerTradingParamsField::default();
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        put(&mut request.AccountID, &binding.account_id, "AccountID")?;
        put(&mut request.CurrencyID, "CNY", "CurrencyID")?;
        let api: &TraderApi = &self.api;
        let id = self.queries.send(&mut self.events, "broker trading parameters query", |id| {
            api.req_qry_broker_trading_params(&mut request, id)
        }).await?;
        let row = self.collect_single_rate(id, "broker trading parameters query", |event| match event {
            Event::BrokerParams(response, row) => Some((response, row)), _ => None,
        }).await?;
        let (login, binding) = self.query_identity()?;
        row.bind(login, binding)
    }

    async fn query_margin_rate(&mut self, instrument: InstrumentId) -> Result<ObservedRate<MarginRate>> {
        let (login, binding) = self.query_identity()?;
        let mut request = CThostFtdcQryInstrumentMarginRateField::default();
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        put(&mut request.InstrumentID, native_future_symbol(&instrument)?.as_ref(), "InstrumentID")?;
        put(&mut request.ExchangeID, split_future_id(&instrument)?.1.as_str(), "ExchangeID")?;
        request.HedgeFlag = THOST_FTDC_HF_Speculation as i8;
        let api: &TraderApi = &self.api;
        let id = self.queries.send(&mut self.events, "margin rate query", |id| {
            api.req_qry_instrument_margin_rate(&mut request, id)
        }).await?;
        let row = self.collect_single_rate(id, "margin rate query", |event| match event {
            Event::MarginRate(response, row) => Some((response, row)), _ => None,
        }).await?;
        ensure!(row.rate.hedge_flag == Some(char::from(THOST_FTDC_HF_Speculation)), "CTP margin hedge flag mismatch");
        let (login, binding) = self.query_identity()?;
        row.bind(login, binding, instrument)
    }

    async fn query_commission_rate(&mut self, instrument: InstrumentId,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Option<ObservedRate<CommissionRate>>> {
        let (login, binding) = self.query_identity()?;
        let mut request = CThostFtdcQryInstrumentCommissionRateField::default();
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        put(&mut request.InstrumentID, native_future_symbol(&instrument)?.as_ref(), "InstrumentID")?;
        put(&mut request.ExchangeID, split_future_id(&instrument)?.1.as_str(), "ExchangeID")?;
        let scope = (login.broker_id.clone(), binding.investor_id.clone(), binding.account_id.clone());
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                events.consume_private(|event| consumer(Self::scope_private_event(
                    event, &scope.0, &scope.1, &scope.2)?))?;
            }
            Ok(())
        };
        let api: &TraderApi = &self.api;
        let id = self.queries.send_with(&mut self.events, "commission rate query", |id| {
            api.req_qry_instrument_commission_rate(&mut request, id)
        }, &mut deliver_private).await?;
        let row = self.collect_single_rate_with(id, "commission rate query", |event| match event {
            Event::CommissionRate(response, row) => Some((response, row)), _ => None,
        }, &mut deliver_private).await?;
        let Some(row) = row else { return Ok(None); };
        row.rate.validate_futures_scope()?;
        let (login, binding) = self.query_identity()?;
        row.bind(login, binding, instrument).map(Some)
    }

    async fn collect_single_rate<T>(&mut self, id: i32, operation: &str,
        extract: impl Fn(Event) -> Option<(Response, Option<T>)>) -> Result<T> {
        self.collect_single_rate_with(id, operation, extract, &mut |_| Ok(())).await?
            .with_context(|| format!("CTP returned no row for {operation}"))
    }

    async fn collect_single_rate_with<T>(&mut self, id: i32, operation: &str,
        extract: impl Fn(Event) -> Option<(Response, Option<T>)>,
        deliver_private: &mut (impl FnMut(&mut TraderEvents) -> Result<()> + Send),
    ) -> Result<Option<T>> {
        let mut result = None;
        loop {
            let event = self.next(id).await;
            deliver_private(&mut self.events)?;
            if let Some((response, row)) = extract(event?) && response.request_id == id {
                response.check(operation)?;
                if let Some(row) = row {
                    ensure!(result.is_none(), "CTP returned duplicate rows for {operation}");
                    result = Some(row);
                }
                if response.last {
                    return Ok(result);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> TraderLogin {
        TraderLogin { broker_id: "9999".into(), user_id: "login".into(), trading_day: "20261208".into(),
            front_id: 1, session_id: 2, max_order_ref: "3".into() }
    }

    fn binding() -> AccountBinding {
        AccountBinding { investor_id: "investor".into(), account_id: "funds".into() }
    }

    fn row() -> CThostFtdcInstrumentMarginRateField {
        let mut row = CThostFtdcInstrumentMarginRateField::default();
        put(&mut row.BrokerID, "9999", "BrokerID").unwrap();
        put(&mut row.InvestorID, "investor", "InvestorID").unwrap();
        put(&mut row.InstrumentID, "rb2701", "InstrumentID").unwrap();
        row.InvestorRange = INVESTOR_RANGE_SINGLE as i8;
        row.HedgeFlag = THOST_FTDC_HF_Speculation as i8;
        row.LongMarginRatioByMoney = 0.16;
        row.ShortMarginRatioByMoney = 0.07;
        row.ShortMarginRatioByVolume = f64::MAX;
        row
    }

    impl RateFacts {
        pub(crate) fn for_fee_test(observed: u64) -> Self {
            Self::for_fee_test_contract(observed, "rb2701-XSGE.CTP".parse().unwrap())
        }

        pub(crate) fn for_fee_test_contract(observed: u64, id: InstrumentId) -> Self {
            let mut margin = row();
            put(&mut margin.InstrumentID, native_future_symbol(&id).unwrap().as_ref(), "InstrumentID").unwrap();
            put(&mut margin.ExchangeID, split_future_id(&id).unwrap().1.as_str(), "ExchangeID").unwrap();
            let raw = CThostFtdcInstrumentCommissionRateField {
                BrokerID: margin.BrokerID, InvestorID: margin.InvestorID,
                InstrumentID: margin.InstrumentID, InvestorRange: margin.InvestorRange,
                OpenRatioByMoney: 0.0001002, CloseTodayRatioByVolume: 4.0,
                CloseRatioByVolume: 5.0, ..Default::default()
            };
            let mut commission = ContractRateRow::from(&raw).bind(&login(), &binding(), id).unwrap();
            commission.received_at_ns = observed;
            let margin = ContractRateRow::from(&margin).bind(&login(), &binding(), id).unwrap();
            Self {
                schema_version: 1, login_trading_day: "20261201".into(), effective_time_verified: false,
                broker_params: Some(BrokerParamsRow::from(&CThostFtdcBrokerTradingParamsField::default()).params),
                contracts: vec![ContractRates { instrument_id: id, multiplier: 10, margin: Some(margin), commission }],
            }
        }
    }

    #[test]
    fn commission_only_acquisition_does_not_require_or_replace_other_observations() {
        let first = RateFacts::for_fee_test(1);
        let id: InstrumentId = "rb2702-XSGE.CTP".parse().unwrap();
        let mut row = RateFacts::for_fee_test_contract(2, id).contracts.remove(0);
        row.margin = None;
        let only = RateFacts::append_commission(None, "20261201".into(), row.clone()).unwrap();
        let merged = RateFacts::append_commission(Some(&first), "20261201".into(), row.clone()).unwrap();
        assert!(only.broker_params.is_none() && only.contracts[0].margin.is_none());
        assert!(merged.broker_params.is_some() && merged.contracts[0].margin.is_some());
        assert!(merged.contracts[1].margin.is_none());
        assert_eq!(first.contracts.len(), 1);
        assert_eq!(merged.schema_version, 2);
        assert!(merged.has_contract(id, "20261201"));
        assert!(!merged.has_contract(id, "20261202"));
        assert_eq!(merged.estimate_commission(id, "20261201", Offset::Open,
            Decimal::from(3100), Decimal::TEN, 1).unwrap(), (Decimal::new(31062, 4), 2));
        assert_eq!(merged.contracts[0].commission.received_at_ns, 1);
        assert!(RateFacts::append_commission(Some(&merged), "20261201".into(), row.clone()).is_err());
        assert!(RateFacts::append_commission(Some(&first), "20261202".into(), row).is_err());
    }

    #[test]
    fn explicit_fee_tiers_are_distinct_and_day_bound() {
        let rates = RateFacts::for_fee_test(1);
        let estimate = |offset, day| rates.estimate_commission("rb2701-XSGE.CTP".parse().unwrap(),
            day, offset, Decimal::from(3100), Decimal::TEN, 2);
        assert_eq!(estimate(Offset::Open, "20261201").unwrap().0, Decimal::new(62124, 4));
        assert_eq!(estimate(Offset::CloseToday, "20261201").unwrap().0, Decimal::from(8));
        assert_eq!(estimate(Offset::CloseYesterday, "20261201").unwrap().0, Decimal::from(10));
        assert!(estimate(Offset::Close, "20261201").is_err());
        assert!(estimate(Offset::Open, "20261202").is_err());
    }

    #[test]
    fn allocated_fee_uses_one_bound_contract_and_returns_one_amount() {
        let rates = RateFacts::for_fee_test(123);
        let id = "rb2701-XSGE.CTP".parse().unwrap();
        // Arithmetic test, not a SHFE mixed-offset permission.
        let allocation = CommissionAllocation::Close { ordinary: 1, today: 2 };
        let estimate = |id, day, multiplier| rates.estimate_allocation(
            id, day, Decimal::from(3100), multiplier, allocation);
        assert_eq!(estimate(id, "20261201", Decimal::TEN).unwrap(), (Decimal::from(13), 123));
        assert!(estimate(id, "20261202", Decimal::TEN).is_err());
        assert!(estimate(id, "20261201", Decimal::ONE).is_err());
        assert!(estimate("rb2702-XSGE.CTP".parse().unwrap(), "20261201", Decimal::TEN).is_err());
        // Live callers still cannot infer the same split from generic Close.
        assert!(rates.estimate_commission(id, "20261201", Offset::Close,
            Decimal::from(3100), Decimal::TEN, 3).is_err());
    }

    #[test]
    fn commission_is_bound_to_the_exact_contract_in_one_account() {
        let mut rates = RateFacts::for_fee_test(1);
        let mut second = RateFacts::for_fee_test(2).contracts.remove(0);
        second.instrument_id = "rb2702-XSGE.CTP".parse().unwrap();
        second.commission.rate.open = RateTerms::from_sdk(0.0, 2.0);
        rates.contracts.push(second);
        let estimate = |id: &str, multiplier| rates.estimate_commission(
            id.parse().unwrap(), "20261201", Offset::Open, Decimal::from(3100), multiplier, 1);
        assert_eq!(estimate("rb2701-XSGE.CTP", Decimal::TEN).unwrap(), (Decimal::new(31062, 4), 1));
        assert_eq!(estimate("rb2702-XSGE.CTP", Decimal::TEN).unwrap(), (Decimal::from(2), 2));
        assert!(estimate("rb2703-XSGE.CTP", Decimal::TEN).is_err());
        assert!(estimate("rb2702-XSGE.CTP", Decimal::ONE).is_err());
    }

    #[test]
    fn generic_close_compares_unrounded_cost_per_lot_at_fill_price() {
        let mut rates = RateFacts::for_fee_test(1);
        let row = &mut rates.contracts[0];
        row.commission.rate.close = RateTerms::from_sdk(0.0001, 0.0);
        row.commission.rate.close_today = RateTerms::from_sdk(0.0, 3.1);
        let id = row.instrument_id;
        let estimate = |price| rates.estimate_commission(id, "20261201", Offset::Close,
            Decimal::from(price), Decimal::TEN, 3);
        assert_eq!(estimate(3100).unwrap().0, Decimal::new(93, 1));
        // 3.101 and 3.100 would both round to 3.10.
        assert!(estimate(3101).is_err());
        assert!(rates.estimate_settlement_commission(id,
            "20261201", Offset::Close, Decimal::from(3100), Decimal::TEN, 3).is_err());
    }

    #[test]
    fn generic_close_requires_valid_unambiguous_fees() {
        let mut rates = RateFacts::for_fee_test(1);
        let estimate = |rates: &RateFacts| rates.estimate_commission(
            "rb2701-XSGE.CTP".parse().unwrap(), "20261201", Offset::Close,
            Decimal::from(3100), Decimal::TEN, 2);
        assert!(estimate(&rates).is_err()); // different fixed fees
        let terms = RateTerms::from_sdk(0.0001, 1.0);
        rates.contracts[0].commission.rate.close = terms;
        rates.contracts[0].commission.rate.close_today = terms;
        assert_eq!(estimate(&rates).unwrap().0, Decimal::new(82, 1));
        rates.contracts[0].commission.rate.close_today.by_money = Some(Decimal::ZERO);
        assert!(estimate(&rates).is_err());
        for invalid in [RateTerms::from_sdk(f64::MAX, 1.0), RateTerms::from_sdk(0.0, -1.0)] {
            rates.contracts[0].commission.rate.close = invalid;
            rates.contracts[0].commission.rate.close_today = invalid;
            assert!(estimate(&rates).is_err());
        }
        let zero = RateTerms::from_sdk(0.0, 0.0);
        rates.contracts[0].commission.rate.close = zero;
        rates.contracts[0].commission.rate.close_today = zero;
        assert_eq!(estimate(&rates).unwrap().0, Decimal::ZERO);
    }

    #[test]
    fn commission_business_type_is_optional_but_must_not_conflict() {
        for (value, expected) in [(0, None), (b' ', None), (THOST_FTDC_BZTP_Future, Some('1'))] {
            let raw = CThostFtdcInstrumentCommissionRateField { BizType: value as i8, ..Default::default() };
            let rate = ContractRateRow::from(&raw).rate;
            rate.validate_futures_scope().unwrap();
            assert_eq!(rate.business_type, expected);
        }
        for value in [THOST_FTDC_BZTP_Stock, b'?', 0xff] {
            let raw = CThostFtdcInstrumentCommissionRateField { BizType: value as i8, ..Default::default() };
            assert!(ContractRateRow::from(&raw).rate.validate_futures_scope().is_err());
        }
    }

    #[test]
    fn scope_and_missing_exchange_are_explicit() {
        let mut raw = row();
        let id: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let fact = ContractRateRow::from(&raw).bind(&login(), &binding(), id).unwrap();
        assert_eq!(fact.investor_range, InvestorRange::Single);
        assert!(!fact.exchange_reported);
        assert_eq!(fact.rate.long.by_money, Some(Decimal::new(16, 2)));
        assert_eq!(fact.rate.short.by_volume, None);
        assert!(fact.rate.short.estimate(Decimal::from(3079), 10, 1).is_err());
        assert_eq!(fact.rate.long.estimate(Decimal::from(3079), 10, 1).unwrap(), Decimal::new(492640, 2));
        put(&mut raw.ExchangeID, "DCE", "ExchangeID").unwrap();
        assert!(ContractRateRow::from(&raw).bind(&login(), &binding(), id).is_err());
        put(&mut raw.ExchangeID, "SHFE", "ExchangeID").unwrap();
        put(&mut raw.InvestorID, "other", "InvestorID").unwrap();
        assert!(ContractRateRow::from(&raw).bind(&login(), &binding(), id).is_err());
        put(&mut raw.InvestorID, "", "InvestorID").unwrap();
        raw.InvestorRange = INVESTOR_RANGE_ALL as i8;
        assert_eq!(ContractRateRow::from(&raw).bind(&login(), &binding(), id).unwrap().investor_range, InvestorRange::All);
        raw.InvestorRange = THOST_FTDC_IR_Group as i8;
        assert!(ContractRateRow::from(&raw).bind(&login(), &binding(), id).is_err());
    }

    #[test]
    fn rate_estimate_is_unrounded_and_requires_both_terms() {
        let terms = RateTerms { by_money: Some(Decimal::new(101, 6)), by_volume: Some(Decimal::new(25, 2)) };
        assert_eq!(terms.estimate(Decimal::from(3079), 10, 1).unwrap(), Decimal::new(335979, 5));
        let invalid = RateTerms { by_money: Some(Decimal::from(-1)), ..terms };
        assert!(invalid.estimate(Decimal::ONE, 1, 1).is_err());
        assert!(terms.estimate(Decimal::MAX, 10, 1).is_err());
    }


    #[test]
    fn settlement_candidate_external_observations() {
        let data = include_str!(concat!(env!("CARGO_MANIFEST_DIR"),
            "/test_data/commission/settlement-observations.csv"));
        let mut count = 0;
        let mut shfe = 0;
        let mut amount_based = 0;
        let mut multi_lot = 0;
        for line in data.lines().skip(1) {
            let fields: Vec<_> = line.split(',').collect();
            assert_eq!(fields.len(), 10, "{line}");
            let price: Decimal = fields[4].parse().unwrap();
            let multiplier: i32 = fields[5].parse().unwrap();
            let qty: u32 = fields[6].parse().unwrap();
            let money: Decimal = fields[7].parse().unwrap();
            let volume: Decimal = fields[8].parse().unwrap();
            let expected: Decimal = fields[9].parse().unwrap();
            let terms = RateTerms { by_money: Some(money), by_volume: Some(volume) };
            let fee = terms.settlement_candidate(price, multiplier, qty).unwrap();
            assert_eq!(fee, expected, "{line}");
            let core_money = nautilus_model::types::Money::from_decimal_exact(
                fee, nautilus_model::types::Currency::CNY()).unwrap();
            assert_eq!(core_money.as_decimal(), expected, "{line}");
            count += 1;
            shfe += usize::from(fields[2].starts_with("SHFE."));
            amount_based += usize::from(!money.is_zero());
            multi_lot += usize::from(!money.is_zero() && qty > 1);
        }
        assert_eq!((count, shfe, amount_based, multi_lot), (86, 39, 63, 16));
    }

    #[test]
    fn settlement_candidate_rounds_per_fill_and_rejects_unverified_scope() {
        let terms = RateTerms { by_money: Some(Decimal::new(1, 4)), by_volume: Some(Decimal::ZERO) };
        let fee = |price, qty| terms.settlement_candidate(Decimal::from(price), 10, qty).unwrap();
        assert_eq!(fee(3105, 1), Decimal::new(311, 2));
        assert_eq!(fee(3104, 1), Decimal::new(310, 2));
        assert_eq!(fee(3105, 2), Decimal::new(621, 2));
        assert_ne!(fee(3105, 1) + fee(3105, 1), fee(3105, 2));
        let mixed = RateTerms { by_volume: Some(Decimal::ONE), ..terms };
        let subcent = RateTerms { by_money: Some(Decimal::ZERO), by_volume: Some(Decimal::new(5, 3)) };
        let unknown = RateTerms { by_volume: None, ..terms };
        for invalid in [mixed, subcent, unknown] {
            assert!(invalid.settlement_candidate(Decimal::ONE, 1, 1).is_err());
        }
    }
}
