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
// The calendar planner belongs to the data contract, not the SDK session.
#[path = "data/bar_period.rs"]
mod bar_period;
#[path = "data/bar_schedule.rs"]
mod bar_schedule;
#[path = "data/periods.rs"]
mod periods;
#[path = "data/history_source.rs"]
pub mod history_source;
#[cfg(all(feature = "md-store", any(feature = "openctp", feature = "ctp")))]
pub(crate) use data::recording;
#[cfg(any(feature = "openctp", feature = "ctp"))]
mod execution;
#[cfg(any(feature = "openctp", feature = "ctp"))]
pub mod factories;
#[cfg(any(feature = "openctp", feature = "ctp"))]
pub mod provider;
pub mod market_data;
#[cfg(feature = "md-store")]
pub mod md_store;

// The test executable chooses the same allocator as Nautilus CLI. A normal
// rlib has no allocator declaration and inherits the final host binary.
#[cfg(all(test, not(all(feature = "hotpath-alloc", any(feature = "ctp", feature = "openctp")))))]
#[global_allocator]
static TEST_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(test, feature = "hotpath-alloc", any(feature = "ctp", feature = "openctp")))]
mod hotpath_alloc;
