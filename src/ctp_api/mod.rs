//! Private boundary for CTP SDK handles, requests and callbacks.
//!
//! MD and Trader own their native sessions. SDK types, callbacks, protocol
//! helpers and session validity are not part of the client-facing interface.

mod callback;
mod md;
mod native;
mod protocol;
mod trader;

pub(crate) use md::{BookLevel, MdEvent, MdSession, QuoteSnapshot};
pub(crate) use native::{NativeFrontSlot, NativeReleaseError};
pub(crate) use trader::{
    AccountSnapshot, ExecutionCoverage, Offset, OrderSide as CtpOrderSide, OrderSnapshot,
    OrderState, PositionBucket, PositionSide as CtpPositionSide, TraderHealth, TraderSession,
    query_instruments,
};
#[cfg(test)]
pub(crate) use trader::{PositionSnapshot, TradeSnapshot};
