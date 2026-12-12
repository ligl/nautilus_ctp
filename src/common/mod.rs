//! Types and parsing shared across the CTP adapter.

pub mod credential;
pub mod enums;
pub(crate) mod exchange_rules;
pub mod parse;

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) mod reconnect;
