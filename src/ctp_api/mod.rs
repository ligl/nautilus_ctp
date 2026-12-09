//! Private boundary for CTP SDK handles, requests and callbacks.
//!
//! MD and Trader own their native sessions. SDK types, callbacks, protocol
//! helpers and session validity are not part of the client-facing interface.

mod callback;
mod md;
mod native;
mod protocol;
mod trader;

pub(crate) use md::{MdEvent, MdRecoveryAction, MdSession};
pub(crate) use native::{NativeFrontSlot, NativeReleaseError};
pub(crate) use trader::{
    AccountSnapshot, ExecutionCoverage, InstrumentDefinition, LocalOrderIdentity, Offset, OrderSide as CtpOrderSide, OrderSnapshot,
    OrderState, PrivateBatch, RateFacts, PositionBucket, PositionSide as CtpPositionSide, TraderHealth, TraderSession, TradeSnapshot,
    discover_instruments, query_instruments,
};
#[cfg(unix)]
pub(crate) use trader::InvestorRow;
#[cfg(test)]
pub(crate) use trader::{ObservationCoverage, PositionDetailSnapshot, PositionSnapshot, ReplyEvidence};
#[cfg(all(test, unix))]
pub(crate) use trader::FixtureInsert;
