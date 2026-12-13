//! CTP venue-to-Nautilus integration for the native Rust runtime.

pub mod calendar;
pub mod common;
pub mod close;

// Preserve the original import paths used by existing Rust callers and probes.
pub use common::{enums as exchange, parse as instruments};

#[cfg(all(feature = "openctp", feature = "ctp"))]
compile_error!("Select exactly one SDK family: ctp or openctp");

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub mod config;
#[cfg(any(feature = "openctp", feature = "ctp"))]
mod ctp_api;
#[cfg(any(feature = "openctp", feature = "ctp"))]
mod data;
#[cfg(any(feature = "openctp", feature = "ctp"))]
pub use data::replay;
#[cfg(any(feature = "openctp", feature = "ctp"))]
mod execution;
#[cfg(any(feature = "openctp", feature = "ctp"))]
pub mod factories;
#[cfg(any(feature = "openctp", feature = "ctp"))]
pub mod provider;
pub mod market_data;

#[cfg(all(test, feature = "hotpath-alloc", any(feature = "ctp", feature = "openctp")))]
mod hotpath_alloc;
