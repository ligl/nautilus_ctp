//! Owned instrument definitions and read-only native lookup/discovery.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::{CThostFtdcQryInstrumentField, TraderApi};
use nautilus_common::live::dst::time;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, split_future_id, future_id, native_future_symbol},
    config::CtpTraderConfig,
};
use super::{Event, TraderPrivateEvent, TraderSession, bootstrap::TraderSessionPurpose,
    query::{QueryGuard, TraderEvents}};
use super::super::{native::NativeFrontSlot, protocol::put};

const DISCOVERY_QUEUE_CAPACITY: usize = 4096;
const MAX_DISCOVERED_FUTURES: usize = 16_384;

pub(crate) struct InstrumentDefinition {
    pub instrument_id: String,
    pub exchange: CtpExchange,
    pub product_id: String,
    pub product_class: i8,
    pub delivery_year: i32,
    pub delivery_month: i32,
    pub open_date: String,
    pub expire_date: String,
    pub volume_multiple: i32,
    pub price_tick: Option<Decimal>,
    pub quantity_limits: crate::common::parse::CtpOrderQuantityLimits,
}

/// Retain the original identity when exchange decoding fails. Discovery
/// must distinguish unsupported product classes from malformed futures.
#[derive(Debug)]
pub(super) struct UnknownInstrumentExchange {
    pub(super) exchange_id: String,
    pub(super) instrument_id: String,
    pub(super) product_id: String,
    pub(super) product_class: i8,
}

impl std::fmt::Display for UnknownInstrumentExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unknown CTP futures exchange {:?} for instrument {:?}, product {:?}, class {:?}",
            self.exchange_id, self.instrument_id, self.product_id,
            char::from(self.product_class as u8))
    }
}

impl std::error::Error for UnknownInstrumentExchange {}

impl TraderSession {
    pub(super) async fn lookup(&mut self, instrument_id: InstrumentId) -> Result<InstrumentDefinition> {
        self.lookup_with(instrument_id, None).await
    }

    pub(super) async fn lookup_with(&mut self, instrument_id: InstrumentId,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<InstrumentDefinition> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        // The instrument provider can be unbound; only the execution
        // consumer requires a verified investor and funds account.
        let scope = if on_private.is_some() {
            let (login, binding) = self.query_identity()?;
            Some((login.broker_id.clone(), binding.investor_id.clone(), binding.account_id.clone()))
        } else { None };
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                let (broker, investor, account) = scope.as_ref().context("Missing CTP private query scope")?;
                events.consume_scoped_private(broker, investor, account, consumer)?;
            }
            Ok(())
        };
        let mut request = CThostFtdcQryInstrumentField::default();
        let (_, exchange) = split_future_id(&instrument_id)?;
        let native = native_future_symbol(&instrument_id)?;
        put(&mut request.InstrumentID, &native, "InstrumentID")?;
        put(&mut request.ExchangeID, exchange.as_str(), "ExchangeID")?;
        let guard = QueryGuard::new(&self.session_valid);
        let api: &TraderApi = &self.api;
        let id = self
            .requests
            .send_with(&mut self.events, "instrument query", |id| {
                api.req_qry_instrument(&mut request, id)
            }, &mut deliver_private)
            .await?;
        let definition = collect_definition(self, id, &native, exchange, &mut deliver_private).await?;
        ensure!(future_id(definition.exchange, &definition.product_id, definition.delivery_year, definition.delivery_month)? == instrument_id,
            "CTP returned a different delivery contract");
        guard.complete()?;
        Ok(definition)
    }
}

async fn collect_definition(
    session: &mut TraderSession,
    request_id: i32,
    symbol: &str,
    exchange: CtpExchange,
    deliver_private: &mut (impl FnMut(&mut TraderEvents) -> Result<()> + Send),
) -> Result<InstrumentDefinition> {
    let mut definition = None;
    loop {
        let event = session.next(request_id).await;
        deliver_private(&mut session.events)?;
        if let Event::Instrument(response, row) = event?
            && response.request_id == request_id
        {
            response.check("instrument query")?;
            if let Some(row) = row.transpose()?
                && row.instrument_id == symbol
            {
                // MD subscriptions are symbol-only, and quotes may omit ExchangeID.
                ensure!(
                    row.exchange == exchange,
                    "CTP symbol {symbol:?} resolves to exchange {}, expected {exchange}",
                    row.exchange
                );
                ensure!(
                    definition.is_none(),
                    "CTP returned duplicate contract definitions"
                );
                definition = Some(row);
            }
            if response.last {
                return definition.context("CTP did not return the configured instrument");
            }
        }
    }
}

pub(crate) async fn query_instruments(
    config: &CtpTraderConfig,
    instrument_ids: &[InstrumentId],
    timeout: Duration,
    slot: &NativeFrontSlot,
) -> Result<Vec<InstrumentDefinition>> {
    let mut session = TraderSession::connect_for(
        config, timeout, slot, TraderSessionPurpose::InstrumentQuery, 128,
    ).await?;
    let result = async {
        let mut definitions = Vec::with_capacity(instrument_ids.len());
        for &id in instrument_ids {
            definitions.push(
                time::timeout(timeout, session.lookup(id))
                    .await
                    .with_context(|| format!("CTP instrument query timed out for {id}"))??,
            );
        }
        Ok(definitions)
    }
    .await;
    session.close().await?;
    result
}

/// Load the domestic futures universe in one read-only native request.
pub(crate) async fn discover_instruments(
    config: &CtpTraderConfig,
    timeout: Duration,
    slot: &NativeFrontSlot,
) -> Result<Vec<InstrumentDefinition>> {
    let mut session = TraderSession::connect_for(
        config, timeout, slot, TraderSessionPurpose::InstrumentDiscovery, DISCOVERY_QUEUE_CAPACITY,
    ).await?;
    let result = time::timeout(timeout, async {
        let mut request = CThostFtdcQryInstrumentField::default();
        let guard = QueryGuard::new(&session.session_valid);
        let api: &TraderApi = &session.api;
        let id = session.requests.send(&mut session.events, "instrument discovery",
            |id| api.req_qry_instrument(&mut request, id)).await?;
        let mut rows = Vec::new();
        loop {
            if let Event::Instrument(response, row) = session.next(id).await?
                && response.request_id == id
            {
                response.check("instrument discovery")?;
                if let Some(row) = row.transpose()? {
                    ensure!(rows.len() < MAX_DISCOVERED_FUTURES,
                        "CTP instrument discovery exceeds supported capacity");
                    rows.push(row);
                } else {
                    ensure!(response.last, "CTP instrument discovery returned a nonterminal null row");
                }
                if response.last {
                    break;
                }
            }
        }
        guard.complete()?;
        ensure!(!rows.is_empty(), "CTP instrument discovery returned no supported futures");
        Ok(rows)
    }).await.context("CTP instrument discovery timed out").and_then(|result| result);
    session.close().await?;
    result
}
