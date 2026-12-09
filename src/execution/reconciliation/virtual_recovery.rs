//! Fully attributed current-day and settled prior-day recovery candidate. The broker report proves
//! physical facts; the projected report supplies Core order/fill facts without
//! claiming a CTP aggregate is a strategy PositionId. No runtime admission.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_model::{
    enums::{OmsType, OrderStatus},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, TradeId, Venue},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use super::{Inventory, build_mass_status_inner, ensure_order_ownership, instrument_id, inventory::observed_close_capacity};
use crate::{
    common::enums::CtpExchange,
    config::{CtpSettledExecutionHistory, CtpSettledTradeFee},
    ctp_api::{CtpPositionSide, ExecutionCoverage, PositionBucket},
    execution::{intent::SubmitIntent, intent_store::IntentStore,
        virtual_positions::{verify_close_target, verify_directional_inventory}},
};

pub(in crate::execution) struct VirtualRecovery {
    // Retain the original query's monotonic invalidation witness across Core apply.
    coverage: std::sync::Arc<ExecutionCoverage>,
    physical: ExecutionMassStatus,
    projected: ExecutionMassStatus,
}

impl VirtualRecovery {
    pub(in crate::execution) fn physical(&self) -> &ExecutionMassStatus { &self.physical }
    pub(in crate::execution) fn report(&self) -> Result<&ExecutionMassStatus> {
        self.coverage.ensure_current()?;
        Ok(&self.projected)
    }

    /// Physical query-cut candidate only; not Core logical availability,
    /// not a reservation, and not permission to send a native command.
    /// The original coverage was verified in build; retain no second ledger.
    #[allow(dead_code)]
    pub(in crate::execution) fn observed_close_capacity(
        &self, instrument: InstrumentId, side: CtpPositionSide, bucket: PositionBucket,
    ) -> Result<i64> {
        self.coverage.ensure_current()?;
        let mut inventory = Inventory::new();
        for row in self.coverage.positions.iter().filter(|row| row.has_exposure()) {
            let id = instrument_id(&row.instrument, &row.exchange)?;
            let side = row.side.context("Missing CTP position direction")?;
            let bucket = row.bucket.context("Missing CTP position date bucket")?;
            ensure!(inventory.insert(((id, side), bucket), i64::from(row.quantity)).is_none(),
                "Duplicate CTP close capacity bucket");
        }
        observed_close_capacity(&self.coverage, &inventory, (instrument, side), bucket)
    }

    /// A new durable intent can invalidate coverage before any SDK callback.
    /// Recheck the complete identity set, not merely store health.
    pub(in crate::execution) fn verify_identities(
        &self, cache: &Cache, store: &IntentStore, exchanges: &[CtpExchange],
    ) -> Result<()> {
        self.coverage.ensure_current()?;
        let associations = store.verified_orders_with_history(&self.coverage, cache,
            self.physical.client_id, self.physical.account_id, exchanges, Some(&self.physical), None)?;
        let rows = self.physical.order_reports();
        ensure!(associations.len() == rows.len() && rows.values().all(|row|
            associations.get(&row.venue_order_id).copied() == row.client_order_id),
            "CTP recovery identity set changed");
        store.verify_report_fees(&self.physical, &self.coverage.login_trading_day, true)?;
        self.coverage.ensure_current()
    }

    /// Revalidate the original native identities and current Core facts at the
    /// actual dispatch boundary, not only at initial report construction.
    pub(in crate::execution) fn verify_before_apply(
        &self, cache: &Cache, store: &IntentStore, exchanges: &[CtpExchange],
    ) -> Result<()> {
        self.verify_identities(cache, store, exchanges)?;
        verify_core(cache, &self.physical, false, None)?;
        self.coverage.ensure_current()
    }

    /// A successful report return is not a successful Core apply. Recheck
    /// actual events, order state, indexes and independent physical totals.
    pub(in crate::execution) fn verify_applied(&self, cache: &Cache) -> Result<()> {
        self.coverage.ensure_current()?;
        verify_core(cache, &self.physical, true, None)?;
        verify_directional_inventory(cache, &self.physical)?;
        self.coverage.ensure_current()
    }

    /// A complete candidate for external day-final confirmation. This is
    /// not itself proof of finality or a request to commit settled history.
    #[cfg(test)]
    pub(in crate::execution) fn archive_candidate(&self, cache: &Cache, store: &mut IntentStore,
        exchanges: &[CtpExchange], for_day: &str,
    ) -> Result<CtpSettledExecutionHistory> {
        ensure!(super::trading_date(for_day)? > super::trading_date(&self.coverage.login_trading_day)?,
            "CTP archive target must follow the observed trading day");
        self.verify_identities(cache, store, exchanges)?;
        self.verify_applied(cache)?;
        ensure!(self.coverage.positions.iter().all(|row| row.long_frozen == 0 && row.short_frozen == 0),
            "CTP archive candidate contains outstanding native freezes");
        let candidate = CtpSettledExecutionHistory { for_trading_day: for_day.to_owned(), report: self.physical.clone() };
        super::history::read(&candidate, cache, self.physical.account_id, self.physical.venue,
            for_day, nautilus_core::time::get_atomic_clock_realtime().get_time_ns())?;
        store.persist_archive_bindings(&self.coverage, cache, exchanges, &self.physical)?;
        verify_archive(cache, store, &candidate, exchanges)?;
        self.verify_identities(cache, store, exchanges)?;
        self.coverage.ensure_current()?;
        Ok(candidate)
    }

    /// Exercise the pre-send proof against the real Core initialization
    /// boundary. Not a permit: no atomic handoff to the native owner yet.
    /// Keep the candidate test-only until that handoff exists.
    #[cfg(test)]
    pub(in crate::execution) fn verify_new_close(
        &self, cache: &Cache, store: &IntentStore, command: &nautilus_common::messages::execution::SubmitOrder,
        trader: nautilus_model::identifiers::TraderId, exchanges: &[CtpExchange],
    ) -> Result<SubmitIntent> {
        let client = self.physical.client_id;
        let instrument = cache.instrument(&command.instrument_id).context("Missing CTP contract")?;
        let intent = SubmitIntent::from_command(command, trader, client, exchanges, instrument)?;
        let id = intent.client_order_id;
        ensure!(store.identity(id).is_none(), "CTP candidate has an existing durable intent");
        let order = cache.order(&id).context("Missing Core close initialization")?;
        let events = order.events();
        ensure!(order.status() == OrderStatus::Initialized && order.account_id().is_none()
            && !cache.is_order_dispatched(&id)
            && order.venue_order_id().is_none() && cache.venue_order_id(&id).is_none()
            && events.len() == 1
            && matches!(events.first().copied(), Some(OrderEventAny::Initialized(init)) if init == &command.order_init),
            "CTP candidate is not an undispatched Core initialization");
        self.verify_identities(cache, store, exchanges)?;
        self.verify_close_capacity(cache, &intent, None)?;
        Ok(intent)
    }

    #[cfg(test)]
    pub(in crate::execution) fn verify_prepared_close(
        &self, cache: &Cache, store: &IntentStore,
        identity: &crate::execution::intent_store::NativeOrderIdentity,
        facts: &SubmitIntent, exchanges: &[CtpExchange],
    ) -> Result<()> {
        let id = facts.client_order_id;
        ensure!(identity.client_order_id == id && store.identity(id) == Some(identity)
            && store.bound_venue_id(id)?.is_none(), "CTP prepared close durable identity mismatch");
        ensure!(identity.trading_day == self.coverage.login_trading_day
            && !self.coverage.orders.iter().any(|row| row.local == identity.local),
            "CTP prepared close must be absent from the original native cut");
        let order = cache.order(&id).context("Missing CTP prepared Core order")?;
        ensure!(order.status() == OrderStatus::Submitted && !cache.is_order_dispatched(&id)
            && order.events().len() == 2
            && SubmitIntent::from_live_order(cache, id, facts.trader_id, self.physical.client_id,
                self.physical.account_id, exchanges)? == *facts,
            "CTP prepared Core close changed before send");
        // Compare ALL other persisted identities with the original coverage.
        let associations = store.verified_orders_with_history(&self.coverage, cache,
            self.physical.client_id, self.physical.account_id, exchanges, Some(&self.physical), Some(id))?;
        let rows = self.physical.order_reports();
        ensure!(associations.len() == rows.len() && rows.values().all(|row|
            associations.get(&row.venue_order_id).copied() == row.client_order_id),
            "CTP prepared close recovery identity set changed");
        store.verify_report_fees(&self.physical, &self.coverage.login_trading_day, true)?;
        self.verify_close_capacity(cache, facts, Some(id))
    }

    #[cfg(test)]
    fn verify_close_capacity(&self, cache: &Cache, intent: &SubmitIntent,
        prepared: Option<ClientOrderId>,
    ) -> Result<()> {
        use crate::ctp_api::Offset;
        use nautilus_model::enums::OrderSide;
        let bucket = match intent.offset {
            Offset::CloseToday => PositionBucket::Today,
            Offset::CloseYesterday => PositionBucket::Yesterday,
            _ => anyhow::bail!("CTP close candidate requires explicit bucket"),
        };
        let side = match intent.side {
            OrderSide::Sell => CtpPositionSide::Long,
            OrderSide::Buy => CtpPositionSide::Short,
        };
        let reserved = verify_core(cache, &self.physical, true, prepared)?;
        verify_directional_inventory(cache, &self.physical)?;
        verify_close_target(cache, intent, self.physical.account_id, self.physical.client_id)?;
        let pid = intent.position_id.context("Missing Core close candidate position")?;
        let position = cache.position(&pid).context("Missing Core close candidate position")?;
        let existing = reserved.get(&pid).copied().unwrap_or_default();
        let demand = existing.checked_add(Decimal::from(intent.quantity)).context("CTP candidate demand overflow")?;
        ensure!(demand <= position.quantity.as_decimal(), "CTP new close exceeds unreserved Core target");
        ensure!(i64::from(intent.quantity) <= self.observed_close_capacity(intent.instrument_id, side, bucket)?,
            "CTP new close exceeds observed date-bucket capacity");
        self.coverage.ensure_current()
    }

    #[cfg(test)]
    pub(in crate::execution) fn fixture_coverage(&self) -> std::sync::Arc<ExecutionCoverage> {
        std::sync::Arc::clone(&self.coverage)
    }
}

#[cfg(test)]
pub(in crate::execution) fn build(
    coverage: ExecutionCoverage,
    cache: &Cache,
    client: ClientId,
    account: AccountId,
    fees: &[CtpSettledTradeFee],
    store: &IntentStore,
    exchanges: &[CtpExchange],
) -> Result<VirtualRecovery> {
    build_with_history(coverage, cache, client, account, fees, store, exchanges, None)
}

pub(in crate::execution) fn build_with_history(
    coverage: ExecutionCoverage, cache: &Cache, client: ClientId, account: AccountId,
    fees: &[CtpSettledTradeFee], store: &IntentStore, exchanges: &[CtpExchange],
    history: Option<&CtpSettledExecutionHistory>,
) -> Result<VirtualRecovery> {
    coverage.ensure_admission()?;
    let associations = store.verified_orders_with_history(&coverage, cache, client, account, exchanges,
        history.map(|history| &history.report), None)?;
    let physical = build_mass_status_inner(&coverage, cache, client, account,
        Venue::from("CTP"), fees, history, &associations)?;
    store.verify_report_fees(&physical, &coverage.login_trading_day, true)?;
    verify_core(cache, &physical, false, None)?;

    let mut projected = ExecutionMassStatus::new(client, account, physical.venue,
        physical.ts_init, None);
    let mut orders: Vec<_> = physical.order_reports().into_values().collect();
    let mut fills: Vec<_> = physical.fill_reports().into_values().flatten().collect();
    for row in &mut orders {
        // Core determines the virtual ID from its own index or OMS.
        row.venue_position_id = None;
    }
    for fill in &mut fills {
        fill.venue_position_id = None;
    }
    projected.add_order_reports(orders);
    projected.add_fill_reports(fills);
    coverage.ensure_current()?;
    Ok(VirtualRecovery { coverage: std::sync::Arc::new(coverage), physical, projected })
}

/// The same complete economic/ownership/fee/inventory checks as recovery,
/// but no projected report or VirtualRecovery can leave this function.
#[cfg(test)]
pub(in crate::execution) fn verify_observation(
    coverage: &ExecutionCoverage, cache: &Cache, client: ClientId, account: AccountId,
    fees: &[CtpSettledTradeFee], store: &IntentStore, exchanges: &[CtpExchange],
    history: Option<&CtpSettledExecutionHistory>,
) -> Result<()> {
    coverage.ensure_current()?;
    let associations = store.verified_orders_with_history(coverage, cache, client, account, exchanges,
        history.map(|history| &history.report), None)?;
    let physical = build_mass_status_inner(coverage, cache, client, account,
        Venue::from("CTP"), fees, history, &associations)?;
    store.verify_report_fees(&physical, &coverage.login_trading_day, true)?;
    verify_core(cache, &physical, false, None)?;
    coverage.ensure_current()
}

/// Explicit import validation; the input's day-finality remains an external
/// broker-evidence precondition. Never derive it from Core terminal status.
pub(in crate::execution) fn verify_archive(cache: &Cache, store: &IntentStore,
    history: &CtpSettledExecutionHistory, exchanges: &[CtpExchange],
) -> Result<()> {
    store.verify_archive_identities(cache, history, exchanges)?;
    let report = &history.report;
    store.verify_report_fees(report, &history.for_trading_day, false)?;
    super::history::read(history, cache, report.account_id, report.venue,
        &history.for_trading_day, nautilus_core::time::get_atomic_clock_realtime().get_time_ns())?;
    verify_core(cache, report, true, None)?;
    verify_directional_inventory(cache, report)
}

pub(in crate::execution) fn same_fill(event: &OrderFilled, fill: &FillReport, client: ClientOrderId) -> bool {
    event.client_order_id == client && event.account_id == fill.account_id
        && event.instrument_id == fill.instrument_id && event.venue_order_id == fill.venue_order_id
        && event.trade_id == fill.trade_id && event.order_side == fill.order_side
        && event.last_qty == fill.last_qty && event.last_px == fill.last_px
        && event.commission == Some(fill.commission) && event.ts_event == fill.ts_event
}

fn verify_core(cache: &Cache, physical: &ExecutionMassStatus, applied: bool,
    prepared: Option<ClientOrderId>,
) -> Result<HashMap<PositionId, Decimal>> {
    let account = physical.account_id;
    let client = physical.client_id;
    ensure_order_ownership(cache, account, client)?;
    let orders = physical.order_reports();
    let fills = physical.fill_reports();
    let mut attributed = HashSet::new();
    let mut known_trades = HashMap::<TradeId, (&FillReport, ClientOrderId)>::new();
    let mut pending_close = HashMap::<PositionId, Decimal>::new();
    for row in orders.values() {
        let id = row.client_order_id.context("Unattributed CTP order in virtual recovery")?;
        ensure!(Some(id) != prepared && attributed.insert(id), "Duplicate CTP logical order identity or prepared order already covered");
        let order = cache.order(&id).context("Missing CTP virtual recovery Core order")?;
        ensure!(order.account_id() == Some(account) && cache.client_id(&id) == Some(&client)
            && !order.strategy_id().is_external()
            && cache.resolve_oms_type_with_fallback(order.strategy_id(), || OmsType::Hedging) == OmsType::Hedging
            && order.venue_order_id().is_none_or(|venue| venue == row.venue_order_id)
            && order.instrument_id() == row.instrument_id && Some(order.order_side()) == row.order_side
            && order.quantity() == row.quantity && order.price() == row.price
            && order.is_reduce_only() == row.reduce_only,
            "CTP virtual recovery Core order scope or facts mismatch");
        if applied {
            ensure!(order.status() == row.order_status && order.filled_qty() == row.filled_qty
                && order.venue_order_id() == Some(row.venue_order_id)
                && cache.client_order_id(&row.venue_order_id) == Some(&id)
                && cache.venue_order_id(&id) == Some(&row.venue_order_id),
                "CTP virtual recovery order not fully applied");
        }

        let rows = fills.get(&row.venue_order_id).map(Vec::as_slice).unwrap_or_default();
        let mut observed = HashSet::new();
        for fill in rows {
            ensure!(fill.client_order_id == Some(id)
                && known_trades.insert(fill.trade_id, (fill, id)).is_none(),
                "CTP virtual recovery fill ownership conflict");
        }
        let mut recorded = Decimal::ZERO;
        for event in order.events() {
            if let OrderEventAny::Filled(event) = event {
                let fill = rows.iter().find(|fill| fill.trade_id == event.trade_id)
                    .context("Cached CTP fill absent from verified history")?;
                ensure!(observed.insert(event.trade_id) && same_fill(event, fill, id)
                    && event.strategy_id == order.strategy_id() && event.trader_id == order.trader_id(),
                    "Cached CTP fill differs from verified history");
                recorded = recorded.checked_add(event.last_qty.as_decimal()).context("CTP fill sum overflow")?;
                let pid = cache.position_id(&id).context("Missing applied CTP fill position index")?;
                let position = cache.position(pid).context("Missing applied CTP fill position")?;
                ensure!(position.account_id == account && position.instrument_id == order.instrument_id()
                    && position.strategy_id == order.strategy_id() && position.trader_id == order.trader_id()
                    && cache.oms_type(pid) == Some(OmsType::Hedging)
                    && position.events.iter().filter(|e| same_fill(e, fill, id)
                        && e.strategy_id == order.strategy_id() && e.trader_id == order.trader_id()).count() == 1,
                    "Applied CTP fill missing from its original Core position");
            }
        }
        ensure!(recorded == order.filled_qty().as_decimal()
            && recorded <= row.filled_qty.as_decimal(),
            "CTP cached fill accounting mismatch");
        let missing = row.filled_qty.as_decimal() - recorded;
        if applied {
            ensure!(missing.is_zero() && observed.len() == rows.len(),
                "CTP virtual recovery fills not fully applied");
        }
        // The current Core position has already consumed recorded fills.
        // Missing native fills and still-working leaves both claim its
        // remaining quantity; terminal cancellation releases only leaves.
        if row.reduce_only {
            let leaves = match row.order_status {
                OrderStatus::Accepted | OrderStatus::PartiallyFilled =>
                    row.quantity.as_decimal() - row.filled_qty.as_decimal(),
                OrderStatus::Filled | OrderStatus::Canceled => Decimal::ZERO,
                _ => anyhow::bail!("Unsupported CTP close reservation status"),
            };
            ensure!(leaves >= Decimal::ZERO, "Negative CTP close leaves");
            let required = missing.checked_add(leaves).context("CTP close demand overflow")?;
            if required > Decimal::ZERO {
                let mut intent = SubmitIntent::from_recovered_order(cache, id, order.trader_id(),
                    client, account, &[CtpExchange::Shfe])?;
                intent.quantity = required.to_i32().context("Invalid pending CTP close quantity")?;
                verify_close_target(cache, &intent, account, client)?;
                let pid = intent.position_id.context("Missing CTP close position")?;
                let total = pending_close.entry(pid).or_default();
                *total = total.checked_add(required).context("CTP pending close overflow")?;
            }
        }
    }
    for (pid, qty) in &pending_close {
        let position = cache.position(pid).context("Missing pending close target")?;
        ensure!(*qty <= position.quantity.as_decimal(),
            "CTP aggregate close demand exceeds Core target");
    }
    // This intentionally bounded candidate requires a complete account-day
    // order set, not merely coverage of a convenient subset of active orders.
    for id in cache.client_order_ids(None, None, None, Some(&account)) {
        ensure!(Some(id) == prepared || attributed.contains(&id), "Core order outside complete CTP day recovery");
    }
    // A locally active order can already have been dispatched before its
    // Submitted event is applied; it may not yet be in the account index.
    // Use the existing Core active-local index, not a second dispatch table.
    for order in cache.orders_active_local_refs(None, None, None, None, None) {
        let id = order.client_order_id();
        if !cache.is_order_dispatched(&id) { continue; }
        let owner = cache.client_id(&id);
        let bound = order.account_id();
        let owner_account = owner.and_then(|id| cache.account_id_for_client(id));
        if owner == Some(&client) || bound == Some(account)
            || (bound.is_none() && owner_account.is_none() && CtpExchange::try_from(order.instrument_id().venue).is_ok())
        {
            ensure!(attributed.contains(&id), "Dispatched Core order outside complete CTP day recovery");
        }
    }
    // Closed positions also carry execution history. A duplicate or foreign
    // event must not disappear from the proof simply because exposure is zero.
    let mut position_trades = HashSet::new();
    for position in cache.positions_refs(None, None, None, Some(&account), None) {
        ensure!(!position.strategy_id.is_external() && cache.oms_type(&position.id) == Some(OmsType::Hedging),
            "Unsupported Core position ownership in CTP virtual recovery");
        ensure!(!position.events.is_empty(), "Core position lacks verified CTP executions");
        for event in &position.events {
            let (fill, id) = known_trades.get(&event.trade_id)
                .context("Core position history absent from verified CTP day")?;
            let order = cache.order(id).context("Core position has no original order")?;
            ensure!(position_trades.insert(event.trade_id)
                && same_fill(event, fill, *id) && cache.position_id(id) == Some(&position.id)
                && event.strategy_id == position.strategy_id && event.trader_id == position.trader_id
                && order.strategy_id() == position.strategy_id && order.trader_id() == position.trader_id
                && order.events().iter().any(|e| matches!(e, OrderEventAny::Filled(e) if same_fill(e, fill, *id))),
                "Core position history conflicts with CTP identity");
        }
    }
    Ok(pending_close)
}
