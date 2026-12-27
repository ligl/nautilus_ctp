//! Isolated native send admission and physical inventory availability.

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{identifiers::InstrumentId, types::Quantity};
use crate::{common::enums::{CtpExchange, UnknownCtpExchange, split_future_id},
    ctp_api::{CtpOrderSide, InvestorRow, Offset, OrderSnapshot, TraderSession, ensure_isolated_send_scope}};
use super::{NativeCommandSeed, TraderWorker};
use super::super::inventory::closing_side;

impl TraderWorker {
    pub(in crate::execution) fn ready(&self) -> bool { self.baseline_day.is_some() }

    pub(in crate::execution) fn consumes_private(&self, epoch: u64) -> bool {
        self.ready() || (self.physical.is_none() && self.execution_routes.is_active(epoch))
    }

    /// Isolated send admission, independent of restored order ownership.
    /// Native coverage seeds the OrderRef allocator; Core owns history.
    pub(in crate::execution) fn install_routes(&mut self, session: &mut TraderSession,
        coverage: &crate::ctp_api::ExecutionCoverage, seed: NativeCommandSeed) -> Result<()> {
        ensure!(!self.ready() && self.local_orders.is_empty() && self.attempts.is_empty()
            && self.pending_local == 0, "CTP native routes already installed or contaminated");
        coverage.ensure_current()?;
        if let Err(error) = session.seed_order_refs(coverage) {
            // The report is still usable if only native allocation failed.
            coverage.ensure_current()?;
            log::warn!("CTP native command allocator unavailable; report route remains active: {error:#}");
            self.execution_routes.disable_native_dispatch(self.generation.load(std::sync::atomic::Ordering::Acquire))?;
            self.physical = None;
            return Ok(());
        }
        coverage.ensure_current()?;
        self.physical.as_mut().context("CTP execution is read-only")?.install(seed.physical, seed.instruments);
        self.command_scope = seed.scope;
        self.blocked_commands = seed.blocked;
        self.unknown_fee = seed.unknown_fee;
        self.baseline_day = Some(coverage.login_trading_day.clone());
        self.publish_availability()
    }

    pub(in crate::execution) fn command_allowed(&self, id: InstrumentId) -> bool {
        self.physical_in_scope(id) && !self.blocked_commands.contains(&id)
    }

    pub(in crate::execution) fn physical_in_scope(&self, id: InstrumentId) -> bool {
        ensure_isolated_send_scope(id).is_ok()
            && split_future_id(&id).is_ok_and(|(_, exchange)| self.config.exchanges.contains(&exchange))
            && (self.command_scope.is_empty() || self.command_scope.contains(&id))
    }

    pub(in crate::execution) fn physical_row_in_scope(&self, epoch: u64, raw: &str,
        exchange: &Result<CtpExchange, UnknownCtpExchange>) -> bool {
        if exchange.as_ref().is_ok_and(|market| *market != CtpExchange::Shfe || !self.config.exchanges.contains(market)) {
            return false;
        }
        self.execution_routes.resolve_native(epoch, raw, exchange).map_or(true, |id| self.physical_in_scope(id))
    }

    pub(in crate::execution) fn invalidate_availability(&mut self) -> Result<()> {
        self.baseline_day = None;
        if let Some(physical) = &mut self.physical {
            physical.invalidate();
        }
        self.publish_availability()
    }

    pub(in crate::execution) fn suspend_inventory(&mut self) -> Result<()> {
        self.physical.as_mut().context("Missing CTP physical availability")?.invalidate();
        self.publish_availability()
    }

    pub(in crate::execution) fn publish_availability(&mut self) -> Result<()> {
        let Some(physical) = &mut self.physical else { return Ok(()); };
        let result = physical.publish(self.baseline_day.as_deref(), self.pending_local == 0);
        if result.is_err() {
            self.baseline_day = None;
        }
        result
    }

    /// A snapshot cannot be rebased over an unresolved local submit,
    /// cancel attempt, delayed fill, or held trade. No query is an ACK.
    pub(in crate::execution) fn needs_physical_refresh(&self) -> bool {
        self.ready() && self.physical.as_ref().is_some_and(|physical| !physical.is_valid()) && self.pending_local == 0
            && self.local_orders.can_rebase()
    }

    /// Rebase only the covered physical directions. All tracked cumulative
    /// executions must already be delivered, and every active local
    /// commitment must occur in the same native order observation.
    /// Retain the old contract scope so previously published rows can be
    /// explicitly revalidated, including zero positions after a close.
    pub(in crate::execution) fn install_physical_refresh(&mut self, day: &str,
        rows: &[InvestorRow<OrderSnapshot>], rows_physical: &[crate::close::CloseInventory],
        observed: UnixNanos) -> Result<()> {
        ensure!(self.needs_physical_refresh() && self.baseline_day.as_deref() == Some(day),
            "CTP physical rebase has unresolved native activity or stale day");
        self.local_orders.verify_physical_refresh(day, rows, observed, self.emitter.account_id())?;
        self.physical.as_mut().context("Missing CTP physical availability")?.rebase(rows_physical)?;
        self.publish_availability()
    }

    /// Physical admission reads the same incremental inventory as publication.
    /// No history scan. Unknown day or unassociated callback blocks sending.
    pub(in crate::execution) fn native_close_available(&self, instrument: InstrumentId, day: &str,
        side: CtpOrderSide, offset: Offset) -> Result<Quantity> {
        ensure!(self.baseline_day.as_deref() == Some(day)
            && self.pending_local == 0, "CTP physical inventory is not covered");
        self.physical.as_ref().context("Missing CTP physical availability")?.available(instrument, closing_side(side), offset)
    }

    pub(in crate::execution) fn report_refresh_safe(&self, epoch: u64) -> bool {
        self.execution_routes.physical_refresh_safe(epoch, &self.attempts)
    }

}
