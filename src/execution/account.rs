//! CTP account observation -> Core reported balance. The raw observation is
//! preserved separately from the deliberately limited cash projection.

use anyhow::{Context, Result, ensure};
use nautilus_core::{Params, UnixNanos};
use nautilus_model::types::{AccountBalance, Currency, Money};
use rust_decimal::Decimal;
use serde_json::json;

use crate::ctp_api::{AccountSnapshot, RateFacts};

/// One transient publication, not a second mutable account ledger.
/// The native account query has no exchange event timestamp; received_at is
/// the local receipt of its row, not the end of all execution queries.
pub(super) struct AccountProjection {
    pub balance: AccountBalance,
    pub info: Params,
    pub received_at: UnixNanos,
    pub rate_facts: Option<RateFacts>,
}

impl AccountProjection {
    pub(super) fn attach_rate_facts(&mut self, facts: RateFacts) -> Result<()> {
        // Separate schema: query observations are not the account row's
        // timestamp or a broker-atomic account snapshot.
        let mut info = (*self.info).clone();
        info.insert("ctp_rates".to_owned(), serde_json::to_value(&facts)?);
        self.info = Params::new(info);
        self.rate_facts = Some(facts);
        Ok(())
    }
}

pub(super) fn project(snapshot: AccountSnapshot) -> Result<AccountProjection> {
    let balance = parse_balance(&snapshot)?;
    fn amount(value: Option<Decimal>) -> Option<String> {
        value.map(|value| value.to_string())
    }
    // Decimal strings retain the observed precision without binary64
    // re-conversion. Missing/sentinel observations remain JSON null.
    // Raw account IDs/credentials are intentionally not included.
    // Adapter-owned keys follow AccountSnapshot (snake_case), not SDK spelling.
    let info = Params::new([("ctp_account".to_owned(), json!({
        "schema_version": 2,
        "trading_day": snapshot.trading_day,
        "received_at_ns": snapshot.received_at.as_u64(),
        "currency_id": snapshot.currency_id,
        "balance_projection": "balance_minus_position_profit",
        "valuation_basis_verified": false,
        "margin_projection": "unmapped",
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
    Ok(AccountProjection { balance, info, received_at: snapshot.received_at, rate_facts: None })
}

fn parse_balance(snapshot: &AccountSnapshot) -> Result<AccountBalance> {
    ensure!(
        snapshot.currency_id == "CNY",
        "CTP reported an unsupported currency"
    );
    let currency = Currency::CNY();
    let total = snapshot
        .balance
        .context("invalid CTP Balance")?
        .checked_sub(
            snapshot
                .position_profit
                .context("invalid CTP PositionProfit")?,
        )
        .context("CTP cash total is outside Decimal bounds")?;
    let free = snapshot.available.context("invalid CTP Available")?;
    ensure!(
        !free.is_sign_negative() && total >= free,
        "CTP cash and available funds cannot form a consistent account balance"
    );
    let locked = total - free;
    Ok(AccountBalance::new_checked(
        Money::from_decimal_exact(total, currency)?,
        Money::from_decimal_exact(locked, currency)?,
        Money::from_decimal_exact(free, currency)?,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    fn projects_cny_available_and_excludes_floating_pnl() {
        let balance = parse_balance(&AccountSnapshot {
            currency_id: "CNY".to_owned(),
            balance: "21999970.747".parse().ok(),
            available: "21995041.233000003".parse().ok(),
            position_profit: "-10".parse().ok(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            balance.total.as_decimal(),
            "21999980.747".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            balance.free.as_decimal(),
            "21995041.233000003".parse::<Decimal>().unwrap()
        );
        assert_eq!(
            balance.locked.as_decimal(),
            "4939.513999997".parse::<Decimal>().unwrap()
        );
    }

    #[rstest]
    fn rejects_inconsistent_cash() {
        assert!(
            parse_balance(&AccountSnapshot {
                currency_id: "CNY".to_owned(),
                balance: "100".parse().ok(),
                available: "99".parse().ok(),
                position_profit: "10".parse().ok(),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn observation_preserves_unmapped_amounts_and_receipt() {
        let result = project(AccountSnapshot {
            currency_id: "CNY".into(),
            trading_day: "20261207".into(),
            received_at: 123.into(),
            balance: "21999970.747".parse().ok(),
            available: "21995041.233000003".parse().ok(),
            position_profit: "-10".parse().ok(),
            current_margin: "4926.40".parse().ok(),
            frozen_commission: "3.114".parse().ok(),
            commission: Some(Decimal::ZERO),
            ..Default::default()
        }).unwrap();
        assert_eq!(result.received_at, UnixNanos::from(123_u64));
        let raw = result.info.get("ctp_account").unwrap();
        assert_eq!(raw["schema_version"], 2);
        let keys = [
            "schema_version", "trading_day", "received_at_ns", "currency_id",
            "balance_projection", "valuation_basis_verified", "margin_projection",
            "balance", "available", "position_profit", "pre_balance", "pre_margin",
            "deposit", "withdraw", "close_profit", "cash_in", "commission",
            "current_margin", "frozen_margin", "frozen_cash", "frozen_commission",
        ];
        let object = raw.as_object().unwrap();
        assert_eq!(object.len(), keys.len());
        assert!(keys.iter().all(|key| object.contains_key(*key)));
        assert_eq!(raw["trading_day"], "20261207");
        assert_eq!(raw["received_at_ns"], 123);
        assert_eq!(raw["available"], "21995041.233000003");
        assert_eq!(raw["current_margin"], "4926.40");
        assert_eq!(raw["frozen_commission"], "3.114");
        assert_eq!(raw["commission"], "0");
        assert!(raw["frozen_cash"].is_null());
        assert_eq!(raw["valuation_basis_verified"], false);
        assert_eq!(raw["margin_projection"], "unmapped");
    }
}
