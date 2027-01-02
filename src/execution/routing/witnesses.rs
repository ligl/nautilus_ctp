//! The sole active-generation state and its bounded native witness indexes.

use std::{collections::{HashMap, HashSet, hash_map::Entry}, sync::Arc};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_live::execution::context::OrderContext;
use nautilus_model::{
    identifiers::{AccountId, ClientOrderId, InstrumentId, TradeId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::FillReport,
    types::{Currency, Money},
};

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange, ctp_venue, split_future_id},
    ctp_api::{InvestorRow, OrderSnapshot, TradeSnapshot},
};
use super::{ExecutionRoutes, ReceivedTrade};
use super::super::{commission, native_facts};

pub(super) const MAX_TRADE_WITNESSES: usize = 16_384;
pub(super) const MAX_REPORT_ORDER_WITNESSES: usize = 4096;
pub(super) const MAX_HELD_REPORT_TRADES: usize = 256;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::execution) enum TradeCoverage {
    Query,
    Startup,
    ReportObserved,
    ReportEnqueued,
    HeldReport { received: UnixNanos },
    LocalObserved,
    LocalEnqueued,
    HeldLocal { received: UnixNanos, source: &'static str, rate_received: Option<u64> },
}

impl TradeCoverage {
    pub(in crate::execution) fn is_local(self) -> bool {
        matches!(self, Self::LocalObserved | Self::LocalEnqueued | Self::HeldLocal { .. })
    }

    pub(super) fn report_covered(self) -> bool {
        matches!(self, Self::Startup | Self::ReportEnqueued)
    }
}

pub(super) struct TradeWitness {
    pub(super) native: Arc<InvestorRow<TradeSnapshot>>,
    pub(super) venue: VenueOrderId,
    // None is a first observed unknown, only in the isolated typed path.
    pub(super) commission: Option<Money>,
    pub(super) coverage: TradeCoverage,
}

/// Native row plus a timestamp only for a proven terminal cancellation.
/// The existing bounded witness retains the date, not a second order state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::execution) enum OrderRoute {
    Local(ClientOrderId),
    Report,
}

impl OrderRoute {
    pub(in crate::execution) fn local(self) -> Option<ClientOrderId> {
        match self { Self::Local(id) => Some(id), Self::Report => None }
    }
}

pub(super) struct NativeOrderWitness {
    pub(super) native: Arc<InvestorRow<OrderSnapshot>>,
    pub(super) route: OrderRoute,
    // Report delivery maintains this witness; local delivery uses its own
    // cumulative-fill/cancellation progress (never a second timestamp).
    pub(super) canceled: Option<(i32, UnixNanos)>,
    pub(super) latest_fill_at: Option<UnixNanos>,
}

pub(super) struct ActiveExecutionRoutes {
    pub(super) generation: u64,
    pub(super) account: AccountId,
    // The worker owns local typed delivery. Both routes retain
    // native fees here, but only public report routes retain query-first fees.
    pub(super) public_report_scope: bool,
    pub(super) unresolved_instruments: HashSet<InstrumentId>,
    pub(super) definitions: HashMap<CtpExchange, HashMap<String, InstrumentAny>>,
    pub(super) core_attributions: HashMap<VenueOrderId, OrderContext>,
    // Positive original Core submission provenance for restored orders.
    pub(super) submitted_locally: HashSet<VenueOrderId>,
    pub(super) native_orders: HashMap<VenueOrderId, NativeOrderWitness>,
    pub(super) report_order_count: usize,
    // One pending index for both delivery paths, in native arrival order.
    // Report-held entries have a separate burst bound but reserve a slot
    // in the shared trade witness budget before delivery.
    pub(super) held: HashMap<VenueOrderId, Vec<TradeId>>,
    pub(super) held_count: usize,
    pub(super) trades: HashMap<TradeId, TradeWitness>,
    pub(super) fault: Option<String>,
}

impl ExecutionRoutes {
    /// Retain the first observation while its native order is unresolved.
    pub(in crate::execution) fn retain_held_local(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, receipt: ReceivedTrade<'_>,
        observation: commission::CommissionObservation) -> Result<()> {
        let ReceivedTrade { received, native: observation_row } = receipt;
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation && routes.account == account
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP held local trade outside active isolated route")?;
        let coverage = TradeCoverage::HeldLocal { received, source: observation.source,
            rate_received: observation.rate_received };
        let new = !routes.trades.contains_key(&trade);
        ensure!(routes.trades.get(&trade).is_none_or(|prior| prior.coverage == coverage),
            "CTP conflicting held local trade state");
        routes.check_pending_owner(venue, true)?;
        routes.retain_local_witness(trade, venue, observation_row, observation.fee, coverage)?;
        if new {
            routes.held.entry(venue).or_default().push(trade);
        }
        Ok(())
    }

    /// Commit the same immutable selector used by the typed delivery record.
    /// Neither Core application nor a successful SDK response is inferred.
    pub(in crate::execution) fn bind_local_order(&self, generation: u64, venue: VenueOrderId,
        owner: ClientOrderId, native: Arc<InvestorRow<OrderSnapshot>>) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP local association outside active isolated route")?;
        ensure!(!routes.native_orders.contains_key(&venue), "CTP venue already has a native owner");
        routes.check_pending_owner(venue, true)?;
        ensure!(routes.core_attributions.get(&venue).is_none_or(|context| context.identity.client_order_id == owner),
            "CTP local order conflicts with registered Core attribution");
        let row = native.order();
        ensure!(native.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP local order lacks original venue selector");
        let id = routes.resolve_native(&row.instrument, &row.exchange)?;
        ensure!(native_facts::order_id(id, &row.trading_day, &row.system_id)? == venue,
            "CTP local native venue selector mismatch");
        routes.native_orders.insert(venue, NativeOrderWitness {
            native, route: OrderRoute::Local(owner), canceled: None, latest_fill_at: None,
        });
        Ok(())
    }
    /// Retain first fees after the entire selected fill projection validates.
    /// No Core apply ACK, native callback, or ownership change is implied.
    /// Recheck all existing witnesses under the same lock before committing
    /// any new row: a private callback may have won the race with projection.
    pub(in crate::execution) fn retain_query_commissions<'a>(&self, generation: u64, account: AccountId,
        facts: impl IntoIterator<Item = (&'a InvestorRow<TradeSnapshot>, &'a FillReport)>,
        independent_query: bool) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_mut() else { return Ok(()); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        let mut additions = Vec::new();
        let mut resolved = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (row, report) in facts {
            let trade = report.trade_id;
            let venue = report.venue_order_id;
            ensure!(seen.insert(trade) && report.account_id == account
                && report.commission.currency == Currency::CNY()
                && report.commission.as_decimal() >= rust_decimal::Decimal::ZERO,
                "CTP invalid query commission witness");
            if let Some(prior) = routes.trades.get(&trade) {
                ensure!(prior.native.trade() == row.trade() && prior.venue == venue
                    && prior.commission == Some(report.commission),
                    "CTP queried commission conflicts with retained evidence");
                if independent_query && matches!(prior.coverage, TradeCoverage::HeldReport { .. })
                    && row.offset != Some(crate::ctp_api::Offset::Open)
                    && !routes.submitted_locally.contains(&venue)
                    && routes.native_orders.contains_key(&venue)
                {
                    ensure!(routes.held.get(&venue).is_some_and(|ids| ids.contains(&trade)),
                        "CTP deferred external close lacks held witness");
                    resolved.push((venue, trade, report.ts_event));
                }
            } else if routes.public_report_scope {
                let canceled_at = routes.native_orders.get(&venue).and_then(|order| order.canceled.map(|(_, at)| at));
                ensure!(canceled_at.is_none_or(|at| report.ts_event <= at),
                    "CTP queried trade timestamp follows retained cancellation");
                additions.push((row, report));
            }
        }
        ensure!(routes.trades.len().saturating_add(additions.len()) <= MAX_TRADE_WITNESSES,
            "CTP report trade witness capacity exhausted");
        for (venue, trade, at) in resolved {
            routes.trades.get_mut(&trade).expect("Validated deferred close").coverage = TradeCoverage::Query;
            routes.remove_pending(venue, trade);
            routes.held_count -= 1;
            let order = routes.native_orders.get_mut(&venue).expect("Validated native selector");
            order.latest_fill_at = order.latest_fill_at.max(Some(at));
        }
        for (row, report) in additions {
            routes.trades.insert(report.trade_id, TradeWitness {
                native: Arc::new(row.clone()), venue: report.venue_order_id, commission: Some(report.commission),
                coverage: TradeCoverage::Query,
            });
            if let Some(order) = routes.native_orders.get_mut(&report.venue_order_id) {
                order.latest_fill_at = order.latest_fill_at.max(Some(report.ts_event));
            }
        }
        Ok(())
    }

}

impl ActiveExecutionRoutes {
    pub(super) fn check_pending_owner(&self, venue: VenueOrderId, local: bool) -> Result<()> {
        if let Some(ids) = self.held.get(&venue) {
            let prior = self.trades.get(&ids[0]).context("Missing CTP pending trade witness")?;
            ensure!(if local { matches!(prior.coverage, TradeCoverage::HeldLocal { .. }) }
                else { matches!(prior.coverage, TradeCoverage::HeldReport { .. }) },
                "CTP conflicting pending order ownership");
        }
        Ok(())
    }

    pub(super) fn remove_pending(&mut self, venue: VenueOrderId, trade: TradeId) {
        let ids = self.held.get_mut(&venue).expect("validated pending venue");
        let index = ids.iter().position(|id| *id == trade).expect("validated pending trade");
        ids.remove(index);
        if ids.is_empty() { self.held.remove(&venue); }
    }

    pub(super) fn retain_local_witness(&mut self, trade: TradeId, venue: VenueOrderId,
        observation: &Arc<InvestorRow<TradeSnapshot>>, fee: Option<Money>, coverage: TradeCoverage) -> Result<&mut TradeWitness> {
        ensure!(fee.is_none_or(|fee| fee.currency == Currency::CNY()
            && fee.as_decimal() >= rust_decimal::Decimal::ZERO), "CTP invalid local commission");
        let has_capacity = self.trades.len() < MAX_TRADE_WITNESSES;
        match self.trades.entry(trade) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let prior = entry.into_mut();
                ensure!(prior.coverage.is_local() && prior.native.trade() == observation.trade() && prior.venue == venue
                    && prior.commission == fee, "CTP conflicting local commission witness");
                Ok(prior)
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                ensure!(has_capacity, "CTP report trade witness capacity exhausted");
                Ok(entry.insert(TradeWitness { native: Arc::clone(observation), venue, commission: fee, coverage }))
            }
        }
    }

    pub(super) fn resolve_native(&self, raw: &str, exchange: &Result<CtpExchange, UnknownCtpExchange>)
        -> Result<InstrumentId> {
        let exchange = *exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(self.definition(exchange, raw)
            .context("Missing native instrument definition")?.id())
    }

    // The physical market partitions the native symbol namespace.
    // Borrow the symbol for lookup, never allocate a temporary key.
    pub(super) fn definition(&self, exchange: CtpExchange, raw: &str) -> Option<&InstrumentAny> {
        self.definitions.get(&exchange)?.get(raw)
    }

    pub(super) fn insert_definition(&mut self, definition: InstrumentAny) -> Result<()> {
        let InstrumentAny::FuturesContract(future) = &definition else { return Ok(()); };
        if future.id.venue != ctp_venue() { return Ok(()); }
        crate::common::parse::validate_definition(future.id, future)?;
        let exchange = split_future_id(&future.id)?.1;
        let raw = definition.raw_symbol();
        let definitions = self.definitions.entry(exchange).or_default();
        ensure!(definitions.get(raw.as_str()).is_none_or(|prior| prior.id() == definition.id()),
            "Ambiguous CTP private report native instrument");
        if let Some(prior) = definitions.get_mut(raw.as_str()) {
            *prior = definition;
        } else {
            definitions.insert(raw.to_string(), definition);
        }
        Ok(())
    }

    pub(super) fn check_order_witness(&self, venue: VenueOrderId, observation: &InvestorRow<OrderSnapshot>) -> Result<()> {
        let row = observation.order();
        ensure!(observation.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP report-owned order lacks original venue selector");
        if let Some(prior) = self.native_orders.get(&venue) {
            ensure!(prior.route == OrderRoute::Report, "CTP venue has conflicting native owners");
            let prior = &prior.native;
            ensure!(prior.raw_system_id() == observation.raw_system_id(), "CTP conflicting raw venue selector");
            native_facts::check_native_order_terms(row, prior)?;
        } else {
            ensure!(self.report_order_count < MAX_REPORT_ORDER_WITNESSES,
                "CTP native report order witness capacity exhausted");
        }
        Ok(())
    }

    pub(super) fn retain_report_order(&mut self, venue: VenueOrderId,
        native: Arc<InvestorRow<OrderSnapshot>>, canceled: Option<(i32, UnixNanos)>) {
        match self.native_orders.entry(venue) {
            Entry::Occupied(mut entry) => {
                let witness = entry.get_mut();
                witness.native = native;
                witness.canceled = canceled;
            }
            Entry::Vacant(entry) => {
                entry.insert(NativeOrderWitness {
                    native, route: OrderRoute::Report, canceled, latest_fill_at: None,
                });
                self.report_order_count += 1;
            }
        }
    }

    pub(super) fn register(&mut self, venue: VenueOrderId, context: OrderContext) -> Result<()> {
        if let Some(OrderRoute::Local(id)) = self.native_orders.get(&venue).map(|witness| witness.route) {
            ensure!(id == context.identity.client_order_id, "CTP external attribution conflicts with local order");
            return Ok(());
        }
        if let Some(prior) = self.core_attributions.get(&venue) {
            ensure!(*prior == context, "Conflicting CTP Core external order attribution");
            return Ok(());
        }
        ensure!(self.core_attributions.len() < MAX_REPORT_ORDER_WITNESSES,
            "CTP report attribution capacity exhausted");
        ensure!(self.core_attributions.values().all(|prior|
                prior.identity.client_order_id != context.identity.client_order_id),
            "Conflicting CTP Core external order attribution");
        self.core_attributions.insert(venue, context);
        Ok(())
    }
}
