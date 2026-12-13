//! CTP account observation -> Core reported balance. The raw observation is
//! preserved separately from the reported funding projection.

use anyhow::{Context, Result, ensure};
use nautilus_core::{Params, UnixNanos};
use nautilus_model::types::{AccountBalance, Currency, MarginBalance, Money};
use rust_decimal::Decimal;
use serde_json::json;

use crate::ctp_api::{AccountSnapshot, CommissionRateObservations};

/// One transient publication, not a second mutable account ledger.
/// The native account query has no exchange event timestamp; received_at is
/// the local receipt of its row, not the end of all execution queries.
pub(super) struct AccountProjection {
    pub balance: AccountBalance,
    pub margin: MarginBalance,
    pub info: Params,
    pub received_at: UnixNanos,
}

impl AccountProjection {
    pub(super) fn attach_rate_diagnostics(&mut self, facts: &CommissionRateObservations) -> Result<()> {
        // Separate schema: query observations are not the account row's
        // timestamp or a broker-atomic account snapshot.
        let mut info = (*self.info).clone();
        info.insert("ctp_rates".to_owned(), serde_json::to_value(facts)?);
        self.info = Params::new(info);
        Ok(())
    }
}

pub(super) fn project(snapshot: AccountSnapshot) -> Result<AccountProjection> {
    let (balance, margin) = parse_balance(&snapshot)?;
    fn amount(value: Option<Decimal>) -> Option<String> {
        value.map(|value| value.to_string())
    }
    // Decimal strings retain the observed precision without binary64
    // re-conversion. Missing/sentinel observations remain JSON null.
    // Raw account IDs/credentials are intentionally not included.
    // Adapter-owned keys follow AccountSnapshot (snake_case), not SDK spelling.
    let info = Params::new([("ctp_account".to_owned(), json!({
        "schema_version": 3,
        "trading_day": snapshot.trading_day,
        "received_at_ns": snapshot.received_at.as_u64(),
        "currency_id": snapshot.currency_id,
        "balance_projection": "available_plus_actual_locks",
        "portfolio_equity_matches_broker": false,
        "margin_projection": "account_scope",
        "balance": amount(snapshot.balance),
        "available": amount(snapshot.available),
        "position_profit": amount(snapshot.position_profit),
        "pre_balance": amount(snapshot.pre_balance),
        "pre_margin": amount(snapshot.pre_margin),
        "deposit": amount(snapshot.deposit),
        "withdraw": amount(snapshot.withdraw),
        "close_profit": amount(snapshot.close_profit),
        "cash_in": amount(snapshot.cash_in),
        "commission": amount(snapshot.commission),
        "current_margin": amount(snapshot.current_margin),
        "frozen_margin": amount(snapshot.frozen_margin),
        "frozen_cash": amount(snapshot.frozen_cash),
        "frozen_commission": amount(snapshot.frozen_commission),
    }))].into());
    Ok(AccountProjection { balance, margin, info, received_at: snapshot.received_at })
}

fn parse_balance(snapshot: &AccountSnapshot) -> Result<(AccountBalance, MarginBalance)> {
    ensure!(snapshot.currency_id == "CNY", "CTP reported an unsupported currency");
    let currency = Currency::CNY();
    let required = |value: Option<Decimal>, name: &str| -> Result<Decimal> {
        let value = value.with_context(|| format!("Missing CTP {name}"))?;
        ensure!(value >= Decimal::ZERO, "Negative CTP {name}");
        Ok(value)
    };
    let current = required(snapshot.current_margin, "CurrMargin")?;
    let frozen = required(snapshot.frozen_margin, "FrozenMargin")?;
    let commission = required(snapshot.frozen_commission, "FrozenCommission")?;
    let cash = required(snapshot.frozen_cash, "FrozenCash")?;
    let free = snapshot.available.context("invalid CTP Available")?;
    let locked = current.checked_add(frozen)
        .and_then(|v| v.checked_add(commission))
        .and_then(|v| v.checked_add(cash))
        .context("CTP locked funds exceed Decimal bounds")?;
    let total = free.checked_add(locked).context("CTP total exceeds Decimal bounds")?;
    // Preserve a real deficit; do not use constructors which clamp free.
    let balance = AccountBalance::new_checked(
        Money::from_decimal_exact(total, currency)?,
        Money::from_decimal_exact(locked, currency)?,
        Money::from_decimal_exact(free, currency)?,
    )?;
    let margin = MarginBalance::new_checked(
        Money::from_decimal_exact(frozen, currency)?,
        Money::from_decimal_exact(current, currency)?,
        None,
    )?;
    Ok((balance, margin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> AccountSnapshot {
        AccountSnapshot {
            currency_id: "CNY".into(),
            trading_day: "20261207".into(),
            received_at: 123.into(),
            balance: Some(Decimal::from(120000)),
            position_profit: Some(Decimal::from(20000)),
            available: Some(Decimal::from(110000)),
            current_margin: Some(Decimal::from(9900)),
            frozen_margin: Some(Decimal::from(50)),
            frozen_commission: Some(Decimal::from(30)),
            frozen_cash: Some(Decimal::from(20)),
            ..Default::default()
        }
    }

    #[test]
    fn projects_actual_funds_and_account_scope_margin() {
        let result = project(snapshot()).unwrap();
        assert_eq!(result.balance.total.as_decimal(), Decimal::from(120000));
        assert_eq!(result.balance.free.as_decimal(), Decimal::from(110000));
        assert_eq!(result.balance.locked.as_decimal(), Decimal::from(10000));
        assert_eq!(result.margin.initial.as_decimal(), Decimal::from(50));
        assert_eq!(result.margin.maintenance.as_decimal(), Decimal::from(9900));
        assert_eq!(result.margin.instrument_id, None);
        assert_eq!(result.received_at, UnixNanos::from(123_u64));
        let raw = result.info.get("ctp_account").unwrap();
        assert_eq!(raw["schema_version"], 3);
        assert_eq!(raw["balance"], "120000");
        assert_eq!(raw["position_profit"], "20000");
        assert_eq!(raw["margin_projection"], "account_scope");
    }

    #[test]
    fn attaching_rate_diagnostics_does_not_change_account_projection() {
        let mut result = project(snapshot()).unwrap();
        let raw = result.info.get("ctp_account").unwrap().clone();
        let rates = CommissionRateObservations::for_fee_test(42);
        result.attach_rate_diagnostics(&rates).unwrap();
        assert_eq!(result.info.get("ctp_account").unwrap(), &raw);
        assert_eq!(result.info.get("ctp_rates").unwrap(), &serde_json::to_value(&rates).unwrap());
        assert_eq!(result.balance.total.as_decimal(), Decimal::from(120000));
        assert_eq!(result.balance.free.as_decimal(), Decimal::from(110000));
        assert_eq!(result.margin.maintenance.as_decimal(), Decimal::from(9900));
        assert_eq!(result.received_at, UnixNanos::from(123_u64));
    }

    #[test]
    fn preserves_negative_available() {
        let mut row = snapshot();
        row.available = Some(Decimal::from(-500));
        let (balance, _) = parse_balance(&row).unwrap();
        assert_eq!(balance.free.as_decimal(), Decimal::from(-500));
        assert_eq!(balance.total.as_decimal(), Decimal::from(9500));
        row.available = Some(Decimal::from(-11000));
        let (balance, _) = parse_balance(&row).unwrap();
        assert_eq!(balance.total.as_decimal(), Decimal::from(-1000));
    }

    #[test]
    fn missing_or_negative_occupation_is_not_zero() {
        let mut row = snapshot();
        row.frozen_cash = None;
        assert!(parse_balance(&row).is_err());
        row.frozen_cash = Some(Decimal::from(-1));
        assert!(parse_balance(&row).is_err());
    }
}
