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
    AccountSnapshot, CommandAttempt, ExecutionCoverage, InstrumentDefinition, InvestorRow,
    NativeLimitOrder, Offset, OrderSide as CtpOrderSide, OrderSnapshot, OrderState,
    LocalOrderIdentity, PositionBucket, PositionSide as CtpPositionSide, RateFacts,
    ReplyEvidence, TradeSnapshot, TraderHealth, TraderPrivateEvent, TraderSession,
    ReportBatch, ReportQuery, ReportRows, PositionSnapshot,
    discover_instruments, query_instruments,
};
#[cfg(test)]
pub(crate) use trader::PositionDetailSnapshot;
#[cfg(all(test, unix))]
pub(crate) use trader::PrivateBatch;
