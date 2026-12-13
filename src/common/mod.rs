//! Types and parsing shared across the CTP adapter.

pub mod credential;
pub mod enums;
pub(crate) mod exchange_rules;
pub mod parse;

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) mod reconnect;

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) fn sdk_decimal(value: f64) -> Option<rust_decimal::Decimal> {
    // CTP exposes these fields as doubles and can return DBL_MAX for a missing price.
    if !value.is_finite() || value == f64::MAX || value == -f64::MAX {
        return None;
    }
    value.to_string().parse().ok()
}
