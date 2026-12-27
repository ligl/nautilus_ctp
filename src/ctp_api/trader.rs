//! Native Trader session ownership and callback event routing.

mod bootstrap;
mod callback;
mod commands;
mod definitions;
mod evidence;
mod order_ref;
mod query;
mod rates;
mod reports;
mod snapshot;

use std::sync::{Arc, atomic::AtomicU64};

use anyhow::Result;
use ctp2rs::v1alpha1::{TraderApi, TraderSpi};
use nautilus_common::live::dst::time;
use nautilus_core::UnixNanos;

use super::{
    native::{NativeFront, NativeSessionValidity},
    protocol::Response,
};
use self::{
    bootstrap::{AuthenticationReply, TraderLogin},
    definitions::UnknownInstrumentExchange,
    query::{TraderRequests, TraderEvents},
    rates::CommissionRateRow,
    reports::{AccountBinding, AccountReply},
};

pub(crate) use commands::{CommandAttempt, NativeLimitOrder, ReplyEvidence, ensure_isolated_send_scope};
pub(crate) use definitions::{InstrumentDefinition, discover_instruments, query_instruments};
pub(crate) use evidence::{TraderPrivateEvent, TraderSessionEvidence};
pub(crate) use rates::CommissionRateObservations;
pub(crate) use reports::{AccountSnapshot, InvestorRow, ReportBatch, ReportQuery, ReportRows};
pub(crate) use snapshot::{
    ExecutionCoverage, LocalOrderIdentity, Offset, OrderSide, OrderSnapshot, OrderState,
    PositionBucket, PositionSide, PositionSnapshot, TradeSnapshot,
};

enum Event {
    Connected,
    Disconnected(i32),
    Private(TraderPrivateEvent),
    PrivateGap,
    PrivateActivity,
    Authentication(Response, Option<AuthenticationReply>),
    Login(Response, Option<TraderLogin>),
    Instrument(
        Response,
        Option<Result<InstrumentDefinition, UnknownInstrumentExchange>>,
    ),
    Account(Response, Option<AccountReply>),
    CommissionRate(Response, Option<CommissionRateRow>),
    Order(Response, Option<InvestorRow<OrderSnapshot>>),
    Position(Response, Option<InvestorRow<PositionSnapshot>>),
    Trade(Response, Option<InvestorRow<TradeSnapshot>>),
}

pub(crate) struct TraderSession {
    api: NativeFront<TraderApi, dyn TraderSpi>,
    events: TraderEvents,
    requests: TraderRequests,
    login: Option<TraderLogin>,
    account_binding: Option<AccountBinding>,
    bound_at: UnixNanos,
    command_revision: Arc<AtomicU64>,
    order_refs: Option<order_ref::OrderRefAllocator>,
    private_revision: Arc<AtomicU64>,
    session_valid: Arc<NativeSessionValidity>,
}

impl Drop for TraderSession {
    fn drop(&mut self) {
        self.session_valid.invalidate();
    }
}

impl TraderSession {
    pub(crate) async fn close(mut self) -> Result<()> {
        self.session_valid.invalidate();
        self.api.close().await
    }

    async fn next(&mut self, request_id: i32) -> Result<Event> {
        self.events.next(request_id).await
    }

    pub(crate) fn next_query_at(&self) -> time::Instant {
        self.requests.next_query_at()
    }
}

#[cfg(test)]
mod tests;
