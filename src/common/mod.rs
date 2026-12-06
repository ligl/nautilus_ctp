//! Types and parsing shared across the CTP adapter.

pub mod credential;
pub mod enums;
pub mod parse;

#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
pub(crate) mod reconnect;
