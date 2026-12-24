//! Native account binding and scoped account/order/trade/position queries.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_common::live::dst::time;
use nautilus_core::UnixNanos;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use crate::common::enums::split_future_id;
use super::{
    CommissionRateObservations, Event, ExecutionCoverage, OrderSnapshot, PositionSnapshot,
    TradeSnapshot, TraderLogin, TraderPrivateEvent, TraderSession,
    query::{QueryGuard, TraderEvents},
    snapshot::CoverageAccount,
};
use super::super::protocol::{Response, put, text};

/// An independent standard-report query. No position-detail or other unrelated
/// native query is a prerequisite.
pub(crate) enum ReportQuery {
    Orders(Option<(InstrumentId, String)>),
    Trades,
    Positions,
}

pub(crate) enum ReportRows {
    Orders(Vec<InvestorRow<OrderSnapshot>>),
    Trades(Vec<InvestorRow<TradeSnapshot>>),
    Positions(Vec<PositionSnapshot>),
}

pub(crate) struct ReportBatch {
    // Only trade queries may carry the same-generation bootstrap observation.
    pub rates: Option<Arc<CommissionRateObservations>>,
    pub bound_at: UnixNanos,
    pub trading_day: String,
    pub observed: UnixNanos,
    pub rows: ReportRows,
}

/// Owned native account amounts, before interpreting any Core cash or margin semantics.
/// None represents a value that cannot be represented by sdk_decimal, not zero.
#[cfg_attr(test, derive(Default))]
pub(crate) struct AccountSnapshot {
    pub currency_id: String,
    pub trading_day: String,
    pub received_at: UnixNanos,
    pub balance: Option<Decimal>,
    pub available: Option<Decimal>,
    pub position_profit: Option<Decimal>,
    pub pre_balance: Option<Decimal>,
    pub pre_margin: Option<Decimal>,
    pub deposit: Option<Decimal>,
    pub withdraw: Option<Decimal>,
    pub close_profit: Option<Decimal>,
    pub cash_in: Option<Decimal>,
    pub commission: Option<Decimal>,
    pub current_margin: Option<Decimal>,
    pub frozen_margin: Option<Decimal>,
    pub frozen_cash: Option<Decimal>,
    pub frozen_commission: Option<Decimal>,
}

/// Configured query subject and funds account, checked against the CNY reply.
pub(super) struct AccountBinding {
    pub(super) investor_id: String,
    pub(super) account_id: String,
}

pub(super) struct AccountReply {
    pub(super) broker_id: String,
    pub(super) account_id: String,
    pub(super) snapshot: AccountSnapshot,
}

impl AccountReply {
    pub(super) fn validate(&self, login: &TraderLogin, account_id: &str) -> Result<()> {
        ensure!(
            self.broker_id == login.broker_id
                && self.account_id == account_id
                && !self.account_id.is_empty()
                && self.snapshot.trading_day == login.trading_day
                && self.snapshot.currency_id == "CNY",
            "CTP funds account identity, currency or trading day mismatch"
        );
        Ok(())
    }
}

/// Identity is checked before projecting a native query row into business data.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InvestorRow<T> {
    pub(super) broker_id: String,
    pub(super) investor_id: String,
    pub(super) invest_unit_id: String,
    // The native order response has these fields; positions and trades do not.
    pub(super) account_id: Option<String>,
    pub(super) currency_id: Option<String>,
    pub(super) raw_system_id: Option<String>,
    pub(super) row: T,
}

impl<T> std::ops::Deref for InvestorRow<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.row
    }
}

impl<T> InvestorRow<T> {
    pub(super) fn into_row(self) -> T {
        self.row
    }

    pub(super) fn new(broker: &[i8], investor: &[i8], invest_unit: &[i8], row: T) -> Self {
        Self {
            broker_id: text(broker),
            investor_id: text(investor),
            invest_unit_id: text(invest_unit),
            account_id: None,
            currency_id: None,
            raw_system_id: None,
            row,
        }
    }

    pub(super) fn validate(&self, login: &TraderLogin, binding: &AccountBinding) -> Result<()> {
        self.ensure_scope(&login.broker_id, &binding.investor_id, &binding.account_id)
    }

    pub(crate) fn ensure_scope(&self, broker: &str, investor: &str, account: &str) -> Result<()> {
        ensure!(
            self.broker_id == broker
                && self.investor_id == investor
                && !self.investor_id.is_empty(),
            "CTP query row belongs to a different investor"
        );
        ensure!(
            self.invest_unit_id.is_empty(),
            "CTP investment unit scope is not supported"
        );
        ensure!(
            self.account_id.as_ref().is_none_or(|id| id.is_empty() || id == account)
                && self.currency_id.as_ref().is_none_or(|id| id.is_empty() || id == "CNY"),
            "CTP query row belongs to a different funds account or currency"
        );
        Ok(())
    }
}

impl InvestorRow<TradeSnapshot> {
    pub(crate) fn trade(&self) -> &TradeSnapshot { &self.row }

}

impl InvestorRow<OrderSnapshot> {
    pub(crate) fn order(&self) -> &OrderSnapshot {
        &self.row
    }

    pub(crate) fn raw_system_id(&self) -> Option<&str> {
        self.raw_system_id.as_deref()
    }

}

impl TraderSession {
    /// Query the funds account and bind subsequent investor-scoped requests.
    pub(crate) async fn bind_account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
        timeout: Duration,
    ) -> Result<AccountSnapshot> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        ensure!(self.account_binding.is_none(), "CTP Trader account is already bound");
        ensure!(!investor_id.is_empty() && !native_account_id.is_empty(), "Missing CTP account identity");
        let guard = QueryGuard::new(&self.session_valid);
        let account = time::timeout(timeout, self.query_account(investor_id, native_account_id, None))
            .await
            .context("CTP account query timed out")??;
        guard.complete()?;
        self.bound_at = account.received_at;
        self.account_binding = Some(AccountBinding {
            investor_id: investor_id.to_owned(),
            account_id: native_account_id.to_owned(),
        });
        Ok(account)
    }

    /// Query the already-bound funds account without changing session identity.
    /// This observes balances only; it does not certify order/position recovery.
    pub(crate) async fn refresh_account(
        &mut self,
        timeout: Duration,
        on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<AccountSnapshot> {
        let (_, binding) = self.query_identity()?;
        let investor_id = binding.investor_id.clone();
        let account_id = binding.account_id.clone();
        let guard = QueryGuard::new(&self.session_valid);
        let account = time::timeout(timeout, self.query_account(&investor_id, &account_id, on_private))
            .await
            .context("CTP account refresh timed out")??;
        guard.complete()?;
        Ok(account)
    }

    async fn query_account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<AccountSnapshot> {
        let mut request = CThostFtdcQryTradingAccountField::default();
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, investor_id, "InvestorID")?;
        put(&mut request.AccountID, native_account_id, "AccountID")?;
        put(&mut request.CurrencyID, "CNY", "CurrencyID")?;
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                events.consume_scoped_private(&login.broker_id, investor_id, native_account_id, consumer)?;
            }
            Ok(())
        };
        let api: &TraderApi = &self.api;
        let request_id = self
            .requests
            .send_with(&mut self.events, "account query", |id| {
                api.req_qry_trading_account(&mut request, id)
            }, &mut deliver_private)
            .await?;
        let mut account = None;
        loop {
            let event = self.events.next(request_id).await;
            deliver_private(&mut self.events)?;
            if let Event::Account(response, row) = event?
                && response.request_id == request_id
            {
                response.check("account query")?;
                if let Some(row) = row {
                    let login = self.login.as_ref().context("CTP Trader is not logged in")?;
                    row.validate(login, native_account_id)?;
                    ensure!(account.is_none(), "CTP returned duplicate CNY account rows");
                    account = Some(row.snapshot);
                }
                if response.last {
                    return account.context("CTP did not return a CNY account");
                }
            }
        }
    }

    pub(crate) fn login_trading_day(&self) -> Result<&str> {
        Ok(self.query_identity()?.0.trading_day.as_str())
    }

    pub(super) fn query_identity(&self) -> Result<(&TraderLogin, &AccountBinding)> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        Ok((
            self.login.as_ref().context("CTP Trader is not logged in")?,
            self.account_binding.as_ref().context("CTP Trader account is not bound")?,
        ))
    }

    /// Isolated startup collection: no private route is installed yet.
    /// Independent runtime reports and physical refresh use collect_report.
    /// The zero-activity witness does not certify atomic remote data.
    pub(crate) async fn execution_coverage(
        &mut self,
        timeout: Duration,
    ) -> Result<ExecutionCoverage> {
        let revision = (0, 0);
        let collected_from = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
        let mut on_private = None;
        let (login, binding) = self.query_identity()?;
        let login_trading_day = login.trading_day.clone();
        let account = CoverageAccount {
            broker_id: login.broker_id.clone(),
            investor_id: binding.investor_id.clone(),
            funds_account_id: binding.account_id.clone(),
        };
        let guard = QueryGuard::new(&self.session_valid);
        let coverage = time::timeout(timeout, async {
            // Match the standard mass report collection order. No
            // additional position-detail or account query is required.
            let orders = self.query_orders(None, &mut on_private).await?;
            let trades = self.query_trades(&mut on_private).await?;
            let positions = self.query_positions(&mut on_private).await?;
            // The execution report and close constraints need no opening-lot detail.
            ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
            Ok::<_, anyhow::Error>(ExecutionCoverage {
                account: Some(account),
                login_trading_day,
                positions,
                orders,
                trades,
                session_evidence: self.session_evidence(),
                revision,
                collected_from,
            })
        })
        .await
        .context("CTP execution queries timed out")??;
        guard.complete()?;
        Ok(coverage)
    }

    /// One successful account-scoped query, not a four-stream recovery batch.
    pub(crate) async fn collect_report(
        &mut self,
        query: ReportQuery,
        timeout: Duration,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<ReportBatch> {
        let trading_day = self.query_identity()?.0.trading_day.clone();
        let session_evidence = self.session_evidence();
        let revision = session_evidence.activity_revision();
        let guard = QueryGuard::new(&self.session_valid);
        let rows = time::timeout(timeout, async {
            match query {
                ReportQuery::Orders(scope) => {
                    let rows = self.query_orders(
                        scope.as_ref().map(|(id, raw)| (*id, raw.as_str())), &mut on_private,
                    ).await?;
                    if let Some((id, raw)) = scope {
                        let exchange = split_future_id(&id)?.1;
                        ensure!(rows.iter().all(|row| row.instrument == raw
                            && row.exchange.as_ref().ok() == Some(&exchange)),
                            "CTP order report query returned a row outside its instrument");
                    }
                    Ok::<_, anyhow::Error>(ReportRows::Orders(rows))
                }
                ReportQuery::Trades => Ok(ReportRows::Trades(self.query_trades(&mut on_private).await?)),
                ReportQuery::Positions => Ok(ReportRows::Positions(self.query_positions(&mut on_private).await?)),
            }
        }).await.context("CTP independent report query timed out")??;
        guard.complete()?;
        // Conservative observation barrier until private-event routing is
        // replaced. It is not a statement of atomic remote snapshots.
        ensure!(session_evidence.activity_revision() == revision, "CTP private evidence changed during report query");
        Ok(ReportBatch {
            rates: None, bound_at: self.bound_at, trading_day,
            observed: nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
            rows,
        })
    }

    async fn query_positions(
        &mut self, on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<PositionSnapshot>> {
        let mut request = CThostFtdcQryInvestorPositionField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        self.collect_investor_query("position query", |api, id| api.req_qry_investor_position(&mut request, id),
            |event| match event { Event::Position(response, row) => Some((response, row)), _ => None },
            on_private).await.map(|rows| rows.into_iter().map(InvestorRow::into_row).collect())
    }

    async fn query_trades(
        &mut self, on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<InvestorRow<TradeSnapshot>>> {
        let mut request = CThostFtdcQryTradeField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        self.collect_investor_query("trade query", |api, id| api.req_qry_trade(&mut request, id),
            |event| match event { Event::Trade(response, row) => Some((response, row)), _ => None },
            on_private).await
    }

    pub(crate) async fn query_instrument_orders(
        &mut self,
        instrument: InstrumentId,
        raw_symbol: &str,
        trading_day: &str,
        timeout: Duration,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<OrderSnapshot>> {
        let (login, _) = self.query_identity()?;
        ensure!(login.trading_day == trading_day, "CTP order query only covers the login trading day");
        let session_evidence = self.session_evidence();
        let revision = session_evidence.activity_revision();
        let guard = QueryGuard::new(&self.session_valid);
        let rows = time::timeout(timeout, self.query_orders(Some((instrument, raw_symbol)), &mut on_private))
            .await.context("CTP scoped order query timed out")??;
        let exchange = split_future_id(&instrument)?.1;
        ensure!(rows.iter().all(|row| row.instrument == raw_symbol
            && row.exchange.as_ref().ok() == Some(&exchange)
            && row.trading_day == trading_day),
            "CTP scoped order query returned a row outside its instrument or trading day");
        guard.complete()?;
        ensure!(session_evidence.activity_revision() == revision, "CTP private evidence changed during order query");
        Ok(rows.into_iter().map(InvestorRow::into_row).collect())
    }

    async fn query_orders(&mut self, instrument: Option<(InstrumentId, &str)>,
        on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>)
        -> Result<Vec<InvestorRow<OrderSnapshot>>> {
        let mut request = CThostFtdcQryOrderField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        if let Some((instrument, raw_symbol)) = instrument {
            let exchange = split_future_id(&instrument)?.1;
            put(&mut request.ExchangeID, exchange.as_str(), "ExchangeID")?;
            put(&mut request.InstrumentID, raw_symbol, "InstrumentID")?;
        }
        self.collect_investor_query("order snapshot query", |api, id| api.req_qry_order(&mut request, id),
            |event| match event { Event::Order(response, row) => Some((response, row)), _ => None },
            on_private).await
    }

    /// One account-scoped query consumer for all four native facts.
    async fn collect_investor_query<T: Send>(
        &mut self, operation: &str,
        mut submit: impl FnMut(&TraderApi, i32) -> i32 + Send,
        extract: impl Fn(Event) -> Option<(Response, Option<InvestorRow<T>>)> + Send,
        on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<InvestorRow<T>>> {
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        let binding = self.account_binding.as_ref().context("CTP Trader account is not bound")?;
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                events.consume_scoped_private(&login.broker_id, &binding.investor_id, &binding.account_id, consumer)?;
            }
            Ok(())
        };
        let api: &TraderApi = &self.api;
        let id = self.requests.send_with(&mut self.events, operation, |id| submit(api, id),
            &mut deliver_private).await?;
        let mut rows = Vec::new();
        loop {
            let event = self.events.next(id).await;
            deliver_private(&mut self.events)?;
            if let Some((response, row)) = extract(event?) && response.request_id == id {
                response.check(operation)?;
                if let Some(row) = row {
                    row.validate(login, binding)?;
                    rows.push(row);
                }
                if response.last { return Ok(rows); }
            }
        }
    }
}
