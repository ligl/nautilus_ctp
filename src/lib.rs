//! CTP venue-to-Nautilus integration for the native Rust runtime.

pub mod calendar;
pub mod common;

// Preserve the original import paths used by existing Rust callers and probes.
pub use common::{enums as exchange, parse as instruments};

#[cfg(all(feature = "ctp-tts", feature = "ctp-simnow"))]
compile_error!("Select one CTP SDK version per build");

#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
pub mod config;
#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
mod ctp_api;
#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
mod data;
#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
mod execution;
#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
pub mod factories;
pub mod market_data;
