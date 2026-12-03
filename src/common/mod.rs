//! Types and parsing shared across the CTP adapter.

pub mod credential;
pub mod enums;
pub mod parse;

#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
pub(crate) mod reconnect;
