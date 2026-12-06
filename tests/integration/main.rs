//! Integration tests for the public CTP adapter interfaces.

mod instruments;
#[cfg(any(feature = "openctp", feature = "ctp"))]
mod venue_routing;
