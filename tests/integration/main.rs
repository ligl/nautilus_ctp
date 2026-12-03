//! Integration tests for the public CTP adapter interfaces.

mod instruments;
#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
mod venue_routing;
