//! CTP venue-to-Nautilus integration for the native Rust runtime.

pub mod calendar;
pub mod common;
pub mod close;

// Preserve the original import paths used by existing Rust callers and probes.
pub use common::{enums as exchange, parse as instruments};

#[cfg(feature = "ctp")]
pub mod config;
#[cfg(feature = "ctp")]
mod ctp_api;
#[cfg(feature = "ctp")]
mod data;
#[cfg(feature = "ctp")]
pub use data::replay;
// Window planning and the history contract do not require a native SDK.
mod bar_plan;
pub mod history_source;
// Consumer-local CtpBar handoff uses the native DataActor API, not an SDK.
#[path = "data/warmup.rs"]
pub mod warmup;
#[cfg(all(feature = "md-store", feature = "ctp"))]
pub(crate) use data::recording;
#[cfg(feature = "ctp")]
mod execution;
#[cfg(feature = "ctp")]
pub mod factories;
#[cfg(feature = "ctp")]
pub mod provider;
pub mod market_data;
#[cfg(feature = "md-store")]
pub mod md_store;

// The test executable chooses the same allocator as Nautilus CLI. A normal
// rlib has no allocator declaration and inherits the final host binary.
#[cfg(all(test, not(all(feature = "hotpath-alloc", feature = "ctp"))))]
#[global_allocator]
static TEST_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(test, feature = "hotpath-alloc", feature = "ctp"))]
mod hotpath_alloc;
