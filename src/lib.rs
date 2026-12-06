//! CTP venue-to-Nautilus integration for the native Rust runtime.

pub mod calendar;
pub mod common;

// Preserve the original import paths used by existing Rust callers and probes.
pub use common::{enums as exchange, parse as instruments};

#[cfg(all(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
compile_error!("Select one CTP SDK version per build");

#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
pub mod config;
#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
mod ctp_api;
#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
mod data;
#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
mod execution;
#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
pub mod factories;
pub mod market_data;
