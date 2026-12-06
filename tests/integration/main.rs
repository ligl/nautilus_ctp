//! Integration tests for the public CTP adapter interfaces.

mod instruments;
#[cfg(any(feature = "openctp-v6_7_11", feature = "ctp-v6_7_13"))]
mod venue_routing;
