//! Native command wire preparation and owned reply facts.
//! No SDK send, Core event or order state transition occurs here.

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::{Decimal, prelude::ToPrimitive};

use super::{AccountBinding, LocalOrderIdentity, Offset, OrderSide, TraderLogin};
use super::super::protocol::{put, sdk_decimal, text};
use crate::common::{enums::{CtpExchange, split_future_id}, exchange_rules::ExchangeRules};
#[cfg(test)]
use crate::common::enums::native_future_symbol;

/// A transient encoding input, not an additional OMS or persistent intent.
pub(super) struct LimitOrder<'a> {
    pub instrument: InstrumentId,
    pub raw_symbol: &'a str,
    pub local: &'a LocalOrderIdentity,
    pub side: OrderSide,
    pub offset: Offset,
    pub quantity: i32,
    pub price: Decimal,
}

/// The caller must supply previously verified association, original spelling,
/// current day and native account. This type alone is not that proof.
pub(super) struct CancelTarget<'a> {
    pub instrument: InstrumentId,
    pub raw_symbol: &'a str,
    pub trading_day: &'a str,
    pub local: &'a LocalOrderIdentity,
    /// Original native spelling (including leading padding), not VenueOrderId.
    pub raw_system_id: Option<&'a str>,
}

fn scope(login: &TraderLogin, binding: &AccountBinding) -> Result<()> {
    ensure!([&login.broker_id, &login.user_id, &binding.investor_id, &binding.account_id]
        .iter().all(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic())),
        "Incomplete CTP command account identity");
    Ok(())
}

fn reference(local: &LocalOrderIdentity) -> Result<()> {
    ensure!(local.is_complete() && local.order_ref.len() <= 12
        && local.order_ref.bytes().all(|byte| byte.is_ascii_digit())
        && local.order_ref.parse::<u64>().is_ok_and(|value| value > 0),
        "Invalid CTP command local order identity");
    Ok(())
}

// Temporary native-send fixture boundary, not an exchange domain rule.
fn ensure_isolated_send_scope(instrument: InstrumentId) -> Result<()> {
    ensure!(split_future_id(&instrument)?.1 == CtpExchange::Shfe,
        "CTP native send outside validated isolated fixture scope");
    Ok(())
}

/// Validate the decimal to SDK double conversion at the wire boundary.
/// Tick/grid, position ownership, funds and durable intent belong upstream.
pub(super) fn insert_request(login: &TraderLogin, binding: &AccountBinding,
    order: &LimitOrder<'_>, request_id: i32,
) -> Result<CThostFtdcInputOrderField> {
    scope(login, binding)?;
    let exchange = split_future_id(&order.instrument)?.1;
    ensure!(ExchangeRules::new(exchange).accepts_order_offset(order.offset),
        "CTP command offset not applicable to market");
    reference(order.local)?;
    ensure!(order.local.front_id == login.front_id && order.local.session_id == login.session_id,
        "CTP submit identity is not from the current native session");
    ensure!(request_id > 0 && order.quantity > 0 && order.price > Decimal::ZERO,
        "Invalid CTP submit request values");
    let price = order.price.to_f64().context("CTP price cannot be encoded")?;
    ensure!(sdk_decimal(price) == Some(order.price), "CTP price loses precision at the SDK boundary");
    let offset = match order.offset {
        Offset::Open => THOST_FTDC_OF_Open,
        Offset::CloseToday => THOST_FTDC_OF_CloseToday,
        Offset::CloseYesterday => THOST_FTDC_OF_CloseYesterday,
        Offset::Close => THOST_FTDC_OF_Close,
    };
    let mut row = CThostFtdcInputOrderField::default();
    put(&mut row.BrokerID, &login.broker_id, "BrokerID")?;
    put(&mut row.UserID, &login.user_id, "UserID")?;
    put(&mut row.InvestorID, &binding.investor_id, "InvestorID")?;
    put(&mut row.AccountID, &binding.account_id, "AccountID")?;
    put(&mut row.CurrencyID, "CNY", "CurrencyID")?;
    put(&mut row.ExchangeID, exchange.as_str(), "ExchangeID")?;
    ensure!(!order.raw_symbol.is_empty(), "Missing CTP native instrument symbol");
    put(&mut row.InstrumentID, order.raw_symbol, "InstrumentID")?;
    put(&mut row.OrderRef, &order.local.order_ref, "OrderRef")?;
    row.Direction = match order.side {
        OrderSide::Buy => THOST_FTDC_D_Buy as i8,
        OrderSide::Sell => THOST_FTDC_D_Sell as i8,
    };
    row.OrderPriceType = THOST_FTDC_OPT_LimitPrice as i8;
    row.CombOffsetFlag[0] = offset as i8;
    row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation as i8;
    row.LimitPrice = price;
    row.VolumeTotalOriginal = order.quantity;
    row.TimeCondition = THOST_FTDC_TC_GFD as i8;
    row.VolumeCondition = THOST_FTDC_VC_AV as i8;
    row.MinVolume = 1;
    row.ContingentCondition = THOST_FTDC_CC_Immediately as i8;
    row.ForceCloseReason = THOST_FTDC_FCC_NotForceClose as i8;
    row.RequestID = request_id;
    Ok(row)
}

/// Cancel by original order identity, never by a newly allocated reference.
/// A prior session on the same trading day is allowed; actual authorization,
/// identity lookup and supported broker routes are separate.
pub(super) fn cancel_request(login: &TraderLogin, binding: &AccountBinding,
    target: &CancelTarget<'_>, request_id: i32, action_ref: i32,
) -> Result<CThostFtdcInputOrderActionField> {
    scope(login, binding)?;
    let exchange = split_future_id(&target.instrument)?.1;
    reference(target.local)?;
    ensure!(target.trading_day == login.trading_day && request_id > 0 && action_ref > 0,
        "Invalid CTP cancel day or request identity");
    let mut row = CThostFtdcInputOrderActionField::default();
    put(&mut row.BrokerID, &login.broker_id, "BrokerID")?;
    put(&mut row.UserID, &login.user_id, "UserID")?;
    put(&mut row.InvestorID, &binding.investor_id, "InvestorID")?;
    put(&mut row.ExchangeID, exchange.as_str(), "ExchangeID")?;
    ensure!(!target.raw_symbol.is_empty(), "Missing CTP native instrument symbol");
    put(&mut row.InstrumentID, target.raw_symbol, "InstrumentID")?;
    put(&mut row.OrderRef, &target.local.order_ref, "OrderRef")?;
    if let Some(raw) = target.raw_system_id {
        ensure!(!raw.trim().is_empty() && raw.trim().bytes().all(|byte| byte.is_ascii_graphic() && byte != b':'),
            "Invalid original CTP OrderSysID");
        put(&mut row.OrderSysID, raw, "OrderSysID")?;
    }
    row.FrontID = target.local.front_id;
    row.SessionID = target.local.session_id;
    row.RequestID = request_id;
    row.OrderActionRef = action_ref;
    row.ActionFlag = THOST_FTDC_AF_Delete as i8;
    Ok(row)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandSource {
    InsertResponse, InsertError, CancelResponse, CancelError, GeneralError,
}

/// Callback argument ID, payload ID, terminal flag and error are independent.
/// Missing info is not an authoritative zero. No accepted/filled/canceled
/// event can be derived from this observation alone.
pub(crate) struct CommandObservation {
    pub(super) source: CommandSource,
    pub(super) api_request_id: Option<i32>,
    pub(super) last: Option<bool>,
    pub(super) error_id: Option<i32>,
    pub(super) error_message: Option<Vec<i8>>,
    pub(super) payload: Option<CommandPayload>,
}

pub(super) enum CommandPayload {
    Insert(InsertEcho),
    Cancel(CancelEcho),
}

#[derive(PartialEq, Eq)]
pub(super) struct InsertEcho {
    pub broker: String,
    pub investor: String,
    pub user: String,
    pub account: String,
    pub currency: String,
    pub invest_unit: String,
    pub instrument: String,
    pub exchange: String,
    pub order_ref: String,
    pub request_id: i32,
    pub direction: i8,
    pub offsets: Vec<i8>,
    pub hedges: Vec<i8>,
    pub quantity: i32,
    pub price: Option<Decimal>,
    pub price_type: i8,
    pub time_condition: i8,
    pub volume_condition: i8,
    pub contingent_condition: i8,
    pub force_close_reason: i8,
    pub min_volume: i32,
    pub is_auto_suspend: i32,
    pub user_force_close: i32,
    pub is_swap_order: i32,
}

impl From<&CThostFtdcInputOrderField> for InsertEcho {
    fn from(row: &CThostFtdcInputOrderField) -> Self {
        Self {
            broker: text(&row.BrokerID), investor: text(&row.InvestorID), user: text(&row.UserID),
            account: text(&row.AccountID), currency: text(&row.CurrencyID),
            invest_unit: text(&row.InvestUnitID),
            instrument: text(&row.InstrumentID), exchange: text(&row.ExchangeID),
            order_ref: text(&row.OrderRef), request_id: row.RequestID,
            direction: row.Direction, offsets: row.CombOffsetFlag.to_vec(), hedges: row.CombHedgeFlag.to_vec(),
            quantity: row.VolumeTotalOriginal, price: sdk_decimal(row.LimitPrice),
            price_type: row.OrderPriceType, time_condition: row.TimeCondition,
            volume_condition: row.VolumeCondition, contingent_condition: row.ContingentCondition,
            force_close_reason: row.ForceCloseReason, min_volume: row.MinVolume,
            is_auto_suspend: row.IsAutoSuspend, user_force_close: row.UserForceClose, is_swap_order: row.IsSwapOrder,
        }
    }
}

pub(super) fn raw_system_id(field: &[i8]) -> String {
    let bytes: Vec<u8> = field.iter().take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(super) struct CancelEcho {
    pub broker: String,
    pub investor: String,
    pub user: String,
    pub invest_unit: String,
    pub instrument: String,
    pub exchange: String,
    pub local: LocalOrderIdentity,
    pub system_id: String,
    pub request_id: i32,
    pub action_ref: i32,
    pub action_flag: i8,
    pub limit_price: Option<Decimal>,
    pub volume_change: i32,
    pub action_status: Option<i8>,
    pub action_date: Option<String>,
    pub action_time: Option<String>,
    pub status_message: Option<Vec<i8>>,
}

macro_rules! cancel_fields {
    ($row:ident, $status:expr, $date:expr, $time:expr, $message:expr) => {
        CancelEcho {
            broker: text(&$row.BrokerID), investor: text(&$row.InvestorID), user: text(&$row.UserID),
            invest_unit: text(&$row.InvestUnitID),
            instrument: text(&$row.InstrumentID), exchange: text(&$row.ExchangeID),
            local: LocalOrderIdentity {
                front_id: $row.FrontID, session_id: $row.SessionID, order_ref: text(&$row.OrderRef),
            },
            system_id: raw_system_id(&$row.OrderSysID),
            request_id: $row.RequestID, action_ref: $row.OrderActionRef,
            action_flag: $row.ActionFlag, limit_price: sdk_decimal($row.LimitPrice),
            volume_change: $row.VolumeChange,
            action_status: $status, action_date: $date, action_time: $time, status_message: $message,
        }
    }
}

impl From<&CThostFtdcInputOrderActionField> for CancelEcho {
    fn from(row: &CThostFtdcInputOrderActionField) -> Self {
        cancel_fields!(row, None, None, None, None)
    }
}

impl From<&CThostFtdcOrderActionField> for CancelEcho {
    fn from(row: &CThostFtdcOrderActionField) -> Self {
        cancel_fields!(row, Some(row.OrderActionStatus), Some(text(&row.ActionDate)),
            Some(text(&row.ActionTime)), Some(row.StatusMsg.to_vec()))
    }
}

/// Classification is limited to command protocol evidence. No variant
/// proves exchange acceptance, a canceled order, or absence of a fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyEvidence {
    Incomplete,
    ResponseOk,
    ReportedError(i32),
}

impl CommandObservation {
    fn verify_envelope(&self, response: CommandSource, error: CommandSource,
        expected_api_id: i32) -> Result<ReplyEvidence> {
        ensure!(expected_api_id > 0, "Invalid expected CTP command request ID");
        if self.source == response {
            ensure!(self.api_request_id == Some(expected_api_id) && self.last.is_some(),
                "CTP command callback argument identity mismatch");
        } else {
            ensure!(self.source == error && self.api_request_id.is_none() && self.last.is_none(),
                "CTP command callback source or envelope mismatch");
        }
        // An asynchronous error with missing/zero info is not a success.
        // A non-terminal response must not finalize the request.
        if self.source == response && self.last != Some(true) {
            return Ok(ReplyEvidence::Incomplete);
        }
        Ok(match self.error_id {
            Some(id) if id != 0 => ReplyEvidence::ReportedError(id),
            Some(0) if self.source == response => ReplyEvidence::ResponseOk,
            _ => ReplyEvidence::Incomplete,
        })
    }

    /// Strict echo correlation for the initially supported wire profile.
    /// The original SDK request must be retained by the same session owner.
    /// Do not infer identity from request ID alone or normalize mismatches.
    pub(super) fn verify_insert_reply(&self, request: &CThostFtdcInputOrderField,
        api_request_id: i32) -> Result<ReplyEvidence> {
        self.verify_insert_echo(&InsertEcho::from(request), api_request_id)
    }

    fn verify_insert_echo(&self, expected: &InsertEcho, api_request_id: i32) -> Result<ReplyEvidence> {
        let evidence = self.verify_envelope(CommandSource::InsertResponse,
            CommandSource::InsertError, api_request_id)?;
        let Some(CommandPayload::Insert(echo)) = &self.payload else {
            anyhow::bail!("Missing CTP insert response identity");
        };
        ensure!(echo == expected, "CTP insert response payload conflicts with request");
        Ok(evidence)
    }

    pub(super) fn verify_cancel_reply(&self, request: &CThostFtdcInputOrderActionField,
        api_request_id: i32) -> Result<ReplyEvidence> {
        self.verify_cancel_echo(&CancelEcho::from(request), api_request_id)
    }

    fn verify_cancel_echo(&self, expected: &CancelEcho, api_request_id: i32) -> Result<ReplyEvidence> {
        let evidence = self.verify_envelope(CommandSource::CancelResponse,
            CommandSource::CancelError, api_request_id)?;
        let Some(CommandPayload::Cancel(echo)) = &self.payload else {
            anyhow::bail!("Missing CTP cancel response identity");
        };
        ensure!(echo.broker == expected.broker && echo.investor == expected.investor
            && echo.user == expected.user && echo.invest_unit == expected.invest_unit
            && echo.instrument == expected.instrument && echo.exchange == expected.exchange
            && echo.local == expected.local && echo.system_id == expected.system_id
            && echo.request_id == expected.request_id && echo.action_ref == expected.action_ref
            && echo.action_flag == expected.action_flag && echo.limit_price == expected.limit_price
            && echo.volume_change == expected.volume_change,
            "CTP cancel response payload conflicts with request");
        Ok(evidence)
    }
}

/// Same native session's original attempt. Only owned wire echoes cross
/// the thread boundary; no native SDK handle or mutable order state.
pub(crate) struct CommandAttempt {
    pub(super) id: i32,
    pub(super) trading_day: String,
    pub(super) local: LocalOrderIdentity,
    pub(super) payload: CommandPayload,
}

impl CommandObservation {
    pub(crate) fn payload_id(&self) -> Option<i32> {
        match self.payload.as_ref()? {
            CommandPayload::Insert(row) => Some(row.request_id),
            CommandPayload::Cancel(row) => Some(row.request_id),
        }
    }
}

/// Immutable result at the time a native attempt was fully consumed.
/// This is a protocol witness, not an updatable order state.
#[derive(Clone, Copy)]
pub(super) enum CommandOutcome {
    Accepted, Rejected, Canceled, Filled,
}

impl CommandOutcome {
    pub(super) fn from_order(row: &super::OrderSnapshot) -> Option<Self> {
        if row.order_status == b'5' as i8 && row.order_submit_status == b'4' as i8
            && row.system_id.is_empty() && row.traded == 0
        {
            Some(Self::Rejected)
        } else if !row.system_id.is_empty() {
            match row.state? {
                super::OrderState::Resting | super::OrderState::Partial => Some(Self::Accepted),
                super::OrderState::Canceled => Some(Self::Canceled),
                super::OrderState::Filled => Some(Self::Filled),
            }
        } else { None }
    }
}

impl CommandAttempt {
    pub(crate) fn id(&self) -> i32 { self.id }

    pub(crate) fn local(&self) -> &LocalOrderIdentity { &self.local }

    pub(crate) fn trading_day(&self) -> &str { &self.trading_day }

    pub(super) fn accepts_outcome(&self, outcome: CommandOutcome, evidence: Option<ReplyEvidence>) -> bool {
        use CommandOutcome::*;
        match &self.payload {
            CommandPayload::Insert(_) => match evidence {
                None | Some(ReplyEvidence::ResponseOk) => true,
                Some(ReplyEvidence::ReportedError(_)) => matches!(outcome, Rejected),
                Some(ReplyEvidence::Incomplete) => false,
            },
            CommandPayload::Cancel(_) => match evidence {
                None | Some(ReplyEvidence::ResponseOk) => matches!(outcome, Canceled | Filled),
                Some(ReplyEvidence::ReportedError(_)) => matches!(outcome, Filled),
                Some(ReplyEvidence::Incomplete) => false,
            },
        }
    }

    /// Confirm protocol attribution independently of the economic result.
    pub(crate) fn verify(&self, reply: &CommandObservation) -> Result<ReplyEvidence> {
        match &self.payload {
            CommandPayload::Insert(echo) => reply.verify_insert_echo(echo, self.id),
            CommandPayload::Cancel(echo) => reply.verify_cancel_echo(echo, self.id),
        }
    }

    /// A matched response may be retired only with an independently
    /// confirmed native order outcome. It never creates that outcome.
    pub(super) fn resolved_by(&self, observation: &super::InvestorRow<super::OrderSnapshot>,
        evidence: Option<ReplyEvidence>,
    ) -> Result<bool> {
        let row = observation.order();
        ensure!(self.local == row.local && self.trading_day == row.trading_day,
            "CTP command attempt belongs to a different order");
        let outcome = CommandOutcome::from_order(row);
        match &self.payload {
            CommandPayload::Insert(echo) => {
                observation.ensure_scope(&echo.broker, &echo.investor, &echo.account)?;
                ensure!(echo.exchange == row.exchange.as_ref().map_err(|_| anyhow::anyhow!("Unknown CTP order exchange"))?.as_str()
                    && echo.instrument == row.instrument && echo.order_ref == row.local.order_ref
                    && echo.quantity == row.quantity && echo.price == row.price
                    && row.side.is_some_and(|side| match side {
                        OrderSide::Buy => echo.direction as u8 == THOST_FTDC_D_Buy,
                        OrderSide::Sell => echo.direction as u8 == THOST_FTDC_D_Sell,
                    })
                    && row.offset.is_some_and(|offset| match offset {
                        Offset::Open => echo.offsets.first().copied() == Some(THOST_FTDC_OF_Open as i8),
                        Offset::CloseToday => echo.offsets.first().copied() == Some(THOST_FTDC_OF_CloseToday as i8),
                        Offset::CloseYesterday => echo.offsets.first().copied() == Some(THOST_FTDC_OF_CloseYesterday as i8),
                        Offset::Close => echo.offsets.first().copied() == Some(THOST_FTDC_OF_Close as i8),
                    }) && row.is_speculative_limit_day,
                    "CTP command attempt economics conflict with native order");
                Ok(outcome.is_some_and(|outcome| self.accepts_outcome(outcome, evidence)))
            }
            CommandPayload::Cancel(echo) => {
                // The original order carries the funds account; cancel
                // payloads do not. Match exact raw venue identity.
                ensure!(echo.broker == observation.broker_id && echo.investor == observation.investor_id
                    && echo.invest_unit == observation.invest_unit_id
                    && echo.exchange == row.exchange.as_ref().map_err(|_| anyhow::anyhow!("Unknown CTP order exchange"))?.as_str()
                    && echo.instrument == row.instrument && echo.local == row.local
                    && !row.system_id.is_empty() && observation.raw_system_id() == Some(echo.system_id.as_str()),
                    "CTP cancellation attempt conflicts with native order");
                // A fully filled order cannot be canceled. Its terminal
                // economics (checked by the host before acknowledgement)
                // resolve a matched cancellation attempt even if the action
                // returned an error. No synthetic CancelRejected follows a
                // Filled terminal. A cancel error plus Canceled is ambiguous.
                Ok(outcome.is_some_and(|outcome| self.accepts_outcome(outcome, evidence)))
            }
        }
    }
}

/// Wire terms for one CTP limit order. The session assigns protocol identity.
pub(crate) struct NativeLimitOrder {
    pub instrument: InstrumentId,
    pub side: OrderSide,
    pub offset: Offset,
    pub quantity: i32,
    pub price: Decimal,
}

impl super::TraderSession {
    pub(crate) fn seed_order_refs(&mut self, coverage: &super::ExecutionCoverage) -> Result<()> {
        coverage.ensure_current()?;
        ensure!(self.health().same_generation(&coverage.health), "CTP order reference coverage belongs to another generation");
        let (login, binding) = self.query_identity()?;
        coverage.ensure_account(&login.broker_id, &binding.investor_id, &binding.account_id)?;
        ensure!(self.order_refs.is_none(), "CTP order references already initialized");
        let mut allocator = login.order_ref_allocator()?;
        ensure!(login.trading_day == coverage.login_trading_day, "CTP order reference day changed");
        for row in &coverage.orders {
            login.observe_order_ref(&mut allocator, &row.trading_day, &row.local)?;
        }
        coverage.ensure_current()?;
        self.order_refs = Some(allocator);
        Ok(())
    }

    /// `before_send` commits the association and publishes local submission.
    /// SDK return codes after handoff are dispatch evidence and never trigger retry.
    pub(crate) fn dispatch_insert(
        &mut self,
        order: NativeLimitOrder,
        raw_symbol: &str,
        before_send: impl FnOnce(CommandAttempt) -> Result<()>,
    ) -> Result<i32> {
        ensure_isolated_send_scope(order.instrument)?;
        let allocator = self.order_refs.as_mut().context("CTP order references unavailable")?;
        let order_ref = allocator.allocate()?;
        let id = self.queries.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let local = login.local_order_identity(order_ref);
        let trading_day = login.trading_day.clone();
        let mut request = insert_request(login, binding, &LimitOrder {
            instrument: order.instrument, raw_symbol, local: &local, side: order.side, offset: order.offset,
            quantity: order.quantity, price: order.price,
        }, id)?;
        self.health().record_followup_command()?;
        before_send(CommandAttempt { id, trading_day, local, payload: CommandPayload::Insert(InsertEcho::from(&request)) })?;
        if !self.health().is_transport_valid() {
            return Ok(-1);
        }
        Ok(self.api.req_order_insert(&mut request, id))
    }

    pub(crate) fn dispatch_cancel(
        &mut self,
        observation: &super::InvestorRow<super::OrderSnapshot>,
        instrument: InstrumentId,
        raw_symbol: &str,
        before_send: impl FnOnce(CommandAttempt),
    ) -> Result<i32> {
        ensure_isolated_send_scope(instrument)?;
        let exchange = split_future_id(&instrument)?.1;
        let (login, binding) = self.query_identity()?;
        observation.validate(login, binding)?;
        let row = observation.order();
        let raw_system_id = observation.raw_system_id().context("Missing original CTP OrderSysID")?;
        ensure!(row.instrument == raw_symbol
            && row.exchange.as_ref().ok() == Some(&exchange)
            && raw_system_id.trim() == row.system_id && !row.system_id.is_empty(),
            "CTP cancellation target identity mismatch");
        let id = self.queries.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let mut request = cancel_request(login, binding, &CancelTarget {
            instrument, raw_symbol, trading_day: &row.trading_day, local: &row.local, raw_system_id: Some(raw_system_id),
        }, id, id)?;
        self.health().record_followup_command()?;
        before_send(CommandAttempt { id, trading_day: row.trading_day.clone(), local: row.local.clone(),
            payload: CommandPayload::Cancel(CancelEcho::from(&request)) });
        if !self.health().is_transport_valid() {
            return Ok(-1);
        }
        Ok(self.api.req_order_action(&mut request, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> TraderLogin {
        TraderLogin { broker_id: "0000".into(), user_id: "login".into(),
            trading_day: "20261209".into(), front_id: 7, session_id: -42,
            max_order_ref: "99".into() }
    }

    fn binding() -> AccountBinding {
        AccountBinding { investor_id: "investor".into(), account_id: "funds".into() }
    }

    fn local() -> LocalOrderIdentity {
        LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "100".into() }
    }

    #[test]
    fn explicit_shfe_wire_mapping_preserves_scope_and_all_six_side_offsets() {
        let local = local();
        for side in [OrderSide::Buy, OrderSide::Sell] {
            for (offset, code) in [(Offset::Open, b'0'), (Offset::CloseToday, b'3'), (Offset::CloseYesterday, b'4')] {
                let order = LimitOrder { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
                    side, offset, quantity: 2, price: Decimal::new(31005, 1) };
                let row = insert_request(&login(), &binding(), &order, 71).unwrap();
                let echo = InsertEcho::from(&row);
                assert_eq!(echo.broker, "0000");
                assert_eq!(echo.user, "login");
                assert_eq!(echo.investor, "investor");
                assert_eq!(echo.account, "funds");
                assert_eq!(echo.currency, "CNY");
                assert_eq!(echo.exchange, "SHFE");
                assert_eq!(echo.instrument, "rb2701");
                assert_eq!(echo.order_ref, "100");
                assert_eq!(echo.request_id, 71);
                assert_eq!(echo.direction as u8, if side == OrderSide::Buy { b'0' } else { b'1' });
                assert_eq!(echo.offsets[0] as u8, code);
                assert!(echo.offsets[1..].iter().all(|byte| *byte == 0));
                assert_eq!(echo.hedges[0] as u8, b'1');
                assert!(echo.hedges[1..].iter().all(|byte| *byte == 0));
                assert_eq!(echo.quantity, 2);
                assert_eq!(echo.price, Some(order.price));
                assert_eq!(echo.price_type as u8, b'2');
                assert_eq!(echo.time_condition as u8, b'3');
                assert_eq!(echo.volume_condition as u8, b'1');
                assert_eq!(echo.contingent_condition as u8, b'1');
                assert_eq!(echo.force_close_reason as u8, b'0');
                assert_eq!(echo.min_volume, 1);
                assert_eq!(echo.is_auto_suspend, 0);
                assert_eq!(echo.user_force_close, 0);
                assert_eq!(echo.is_swap_order, 0);
                assert!(echo.invest_unit.is_empty());
            }
        }
    }

    #[test]
    fn wire_encoding_uses_actual_exchange_and_raw_symbol_for_all_markets() {
        let local = local();
        for (market, id, raw) in [
            (CtpExchange::Shfe, "rb2701-XSGE.CTP", "rb2701"),
            (CtpExchange::Ine, "sc2701-XINE.CTP", "sc2701"),
            (CtpExchange::Dce, "m2701-XDCE.CTP", "m2701"),
            (CtpExchange::Czce, "MA2701-XZCE.CTP", "MA701"),
            (CtpExchange::Cffex, "IF2701-CCFX.CTP", "IF2701"),
            (CtpExchange::Gfex, "si2701-GFEX.CTP", "si2701"),
        ] {
            let instrument = id.parse().unwrap();
            let dated = matches!(market, CtpExchange::Shfe | CtpExchange::Ine);
            for side in [OrderSide::Buy, OrderSide::Sell] {
                for (offset, code, valid) in [
                    (Offset::Open, b'0', true), (Offset::Close, b'1', !dated),
                    (Offset::CloseToday, b'3', dated), (Offset::CloseYesterday, b'4', dated),
                ] {
                    let request = insert_request(&login(), &binding(), &LimitOrder {
                        instrument, raw_symbol: raw, local: &local, side, offset,
                        quantity: 2, price: Decimal::from(3100),
                    }, 71);
                    assert_eq!(request.is_ok(), valid, "{market:?}/{offset:?}");
                    if let Ok(request) = request {
                        let echo = InsertEcho::from(&request);
                        assert_eq!(echo.exchange, market.as_str());
                        assert_eq!(echo.instrument, raw);
                        assert_eq!(echo.offsets[0] as u8, code);
                    }
                }
            }
            let action = cancel_request(&login(), &binding(), &CancelTarget {
                instrument, raw_symbol: raw, trading_day: "20261209",
                local: &local, raw_system_id: Some("   42"),
            }, 81, 5).unwrap();
            let echo = CancelEcho::from(&action);
            assert_eq!(echo.exchange, market.as_str());
            assert_eq!(echo.instrument, raw);
            assert_eq!(echo.system_id, "   42");
            assert_eq!(ensure_isolated_send_scope(instrument).is_ok(), market == CtpExchange::Shfe);
        }
    }

    #[test]
    fn invalid_wire_values_are_rejected_before_any_send() {
        let local = local();
        let mut order = LimitOrder { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
            side: OrderSide::Buy, offset: Offset::Open, quantity: 1, price: Decimal::ONE };
        assert!(insert_request(&login(), &binding(), &order, 1).is_ok());
        assert!(insert_request(&login(), &binding(), &order, 0).is_err());
        order.raw_symbol = "";
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.raw_symbol = "rb2701";
        order.offset = Offset::Close;
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.offset = Offset::Open;
        order.quantity = 0;
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.quantity = 1;
        order.price = Decimal::ZERO;
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.price = Decimal::from(9_007_199_254_740_993_i64);
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.price = Decimal::ONE;
        order.instrument = "rb2701.XSGE".parse().unwrap();
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.instrument = "rb2701-XSGE.CTP".parse().unwrap();
        let mut changed_login = login();
        changed_login.session_id = 99;
        assert!(insert_request(&changed_login, &binding(), &order, 1).is_err());
    }

    #[test]
    fn insert_reply_requires_exact_payload_and_separate_api_identity() {
        let local = local();
        let order = LimitOrder { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
            side: OrderSide::Buy, offset: Offset::Open, quantity: 1, price: Decimal::from(3100) };
        let request = insert_request(&login(), &binding(), &order, 71).unwrap();
        // Explicitly distinct IDs, as observed in the historical SDK probe.
        let mut reply = CommandObservation {
            source: CommandSource::InsertResponse, api_request_id: Some(81), last: Some(true),
            error_id: None, error_message: None,
            payload: Some(CommandPayload::Insert(InsertEcho::from(&request))),
        };
        assert_eq!(reply.verify_insert_reply(&request, 81).unwrap(), ReplyEvidence::Incomplete);
        reply.error_id = Some(0);
        assert_eq!(reply.verify_insert_reply(&request, 81).unwrap(), ReplyEvidence::ResponseOk);
        assert!(reply.verify_insert_reply(&request, 71).is_err());
        reply.last = Some(false);
        assert_eq!(reply.verify_insert_reply(&request, 81).unwrap(), ReplyEvidence::Incomplete);
        reply.source = CommandSource::InsertError;
        reply.api_request_id = None;
        reply.last = None;
        assert_eq!(reply.verify_insert_reply(&request, 81).unwrap(), ReplyEvidence::Incomplete);
        reply.error_id = Some(31);
        assert_eq!(reply.verify_insert_reply(&request, 81).unwrap(), ReplyEvidence::ReportedError(31));
        if let Some(CommandPayload::Insert(echo)) = &mut reply.payload { echo.request_id = 81; }
        assert!(reply.verify_insert_reply(&request, 81).is_err());
        if let Some(CommandPayload::Insert(echo)) = &mut reply.payload {
            echo.request_id = 71;
            echo.quantity = 2;
        }
        assert!(reply.verify_insert_reply(&request, 81).is_err());
        reply.payload = None;
        assert!(reply.verify_insert_reply(&request, 81).is_err());
    }

    #[test]
    fn cancel_reply_does_not_prove_canceled_and_must_match_original_target() {
        let local = local();
        let target = CancelTarget { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701",
            trading_day: "20261209", local: &local, raw_system_id: Some("  42") };
        let request = cancel_request(&login(), &binding(), &target, 71, 4).unwrap();
        let mut reply = CommandObservation {
            source: CommandSource::CancelResponse, api_request_id: Some(81), last: Some(true),
            error_id: Some(0), error_message: None,
            payload: Some(CommandPayload::Cancel(CancelEcho::from(&request))),
        };
        assert_eq!(reply.verify_cancel_reply(&request, 81).unwrap(), ReplyEvidence::ResponseOk);
        reply.source = CommandSource::CancelError;
        reply.api_request_id = None;
        reply.last = None;
        reply.error_id = Some(32);
        assert_eq!(reply.verify_cancel_reply(&request, 81).unwrap(), ReplyEvidence::ReportedError(32));
        if let Some(CommandPayload::Cancel(echo)) = &mut reply.payload { echo.action_ref = 5; }
        assert!(reply.verify_cancel_reply(&request, 81).is_err());
        if let Some(CommandPayload::Cancel(echo)) = &mut reply.payload {
            echo.action_ref = 4;
            echo.local.session_id = 9;
        }
        assert!(reply.verify_cancel_reply(&request, 81).is_err());
        if let Some(CommandPayload::Cancel(echo)) = &mut reply.payload {
            echo.local.session_id = local.session_id;
            echo.system_id = "42".into();
        }
        assert!(reply.verify_cancel_reply(&request, 81).is_err());
    }

    #[test]
    fn matched_cancel_reply_resolution_depends_on_actual_terminal_order() {
        let local = local();
        let target = CancelTarget { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701",
            trading_day: "20261209", local: &local, raw_system_id: Some("  42") };
        let request = cancel_request(&login(), &binding(), &target, 71, 4).unwrap();
        let attempt = CommandAttempt { id: 71, trading_day: target.trading_day.into(),
            local: local.clone(), payload: CommandPayload::Cancel(CancelEcho::from(&request)) };
        let observation = |state, traded| {
            super::super::InvestorRow::order_for_test(super::super::OrderSnapshot {
                local: local.clone(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                system_id: "42".into(), side: Some(OrderSide::Buy), state,
                offset: Some(Offset::Open), is_speculative_limit_day: true,
                order_status: match state {
                    Some(super::super::OrderState::Filled) => b'0' as i8,
                    Some(super::super::OrderState::Canceled) => b'5' as i8,
                    _ => b'3' as i8,
                },
                order_submit_status: b'3' as i8, quantity: 1, traded, remaining: 1 - traded,
                price: Some(Decimal::from(3100)), insert_date: "20261209".into(),
                insert_time: "09:00:00".into(), cancel_time: "09:01:00".into(),
                trading_day: "20261209".into(),
            }, "0000", "investor", "funds", "  42")
        };
        let resting = observation(Some(super::super::OrderState::Resting), 0);
        let canceled = observation(Some(super::super::OrderState::Canceled), 0);
        let filled = observation(Some(super::super::OrderState::Filled), 1);
        assert!(!attempt.resolved_by(&resting, None).unwrap());
        assert!(attempt.resolved_by(&canceled, None).unwrap());
        assert!(attempt.resolved_by(&filled, None).unwrap());
        assert!(!attempt.resolved_by(&resting, Some(ReplyEvidence::ResponseOk)).unwrap());
        assert!(!attempt.resolved_by(&resting, Some(ReplyEvidence::ReportedError(32))).unwrap());
        assert!(attempt.resolved_by(&canceled, Some(ReplyEvidence::ResponseOk)).unwrap());
        assert!(!attempt.resolved_by(&canceled, Some(ReplyEvidence::ReportedError(32))).unwrap());
        assert!(attempt.resolved_by(&filled, Some(ReplyEvidence::ResponseOk)).unwrap());
        assert!(attempt.resolved_by(&filled, Some(ReplyEvidence::ReportedError(32))).unwrap());
        assert!(!attempt.resolved_by(&filled, Some(ReplyEvidence::Incomplete)).unwrap());
    }

    #[test]
    fn cancel_uses_original_session_and_unmodified_system_id() {
        let mut original = local();
        original.session_id = -31;
        let mut target = CancelTarget { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701",
            trading_day: "20261209", local: &original, raw_system_id: Some("       42  ") };
        let row = cancel_request(&login(), &binding(), &target, 81, 5).unwrap();
        let echo = CancelEcho::from(&row);
        assert_eq!(echo.local, original);
        assert_eq!(echo.system_id, "       42  ");
        assert_eq!(echo.request_id, 81);
        assert_eq!(echo.action_ref, 5);
        assert_eq!(echo.action_flag as u8, b'0');
        assert_eq!(echo.limit_price, Some(Decimal::ZERO));
        assert_eq!(echo.volume_change, 0);
        assert!(echo.action_status.is_none());
        target.raw_system_id = None;
        let row = cancel_request(&login(), &binding(), &target, 82, 6).unwrap();
        assert!(text(&row.OrderSysID).is_empty());
        target.raw_system_id = Some("rb2701-XSGE.CTP:20261209:42");
        assert!(cancel_request(&login(), &binding(), &target, 83, 7).is_err());
        target.raw_system_id = Some("   ");
        assert!(cancel_request(&login(), &binding(), &target, 83, 7).is_err());
        target.raw_system_id = None;
        target.trading_day = "20261208";
        assert!(cancel_request(&login(), &binding(), &target, 83, 7).is_err());
    }
}


// These SDK calls are compiled ONLY into the test binary. The production
// client still denies commands; a fixture is not a trading admission policy.
#[cfg(test)]
pub(crate) struct FixtureInsert {
    local: LocalOrderIdentity,
    trading_day: String,
    health: super::TraderHealth,
    request: CThostFtdcInputOrderField,
    id: i32,
}

#[cfg(test)]
impl FixtureInsert {
    pub(crate) fn local(&self) -> &LocalOrderIdentity { &self.local }
    pub(crate) fn trading_day(&self) -> &str { &self.trading_day }
}

#[cfg(test)]
pub(crate) struct FixtureInsertReceipt {
    pub code: i32,
    request: CThostFtdcInputOrderField,
    id: i32,
}

#[cfg(test)]
pub(crate) struct FixtureCancelReceipt {
    pub code: i32,
    request: CThostFtdcInputOrderActionField,
    id: i32,
}

#[cfg(test)]
impl FixtureInsertReceipt {
    pub(crate) fn reply(&self, batch: &super::PrivateBatch, index: usize) -> Result<ReplyEvidence> {
        match batch.events.get(index) {
            Some(super::Event::PrivateCommand(_, row)) => row.verify_insert_reply(&self.request, self.id),
            _ => anyhow::bail!("Expected native insert reply"),
        }
    }
}

#[cfg(test)]
impl FixtureCancelReceipt {
    pub(crate) fn reply(&self, batch: &super::PrivateBatch, index: usize) -> Result<ReplyEvidence> {
        match batch.events.get(index) {
            Some(super::Event::PrivateCommand(_, row)) => row.verify_cancel_reply(&self.request, self.id),
            _ => anyhow::bail!("Expected native cancel reply"),
        }
    }
}

#[cfg(test)]
impl super::TraderSession {
    /// Controlled native protocol preparation, independent of Core persistence.
    /// The reference allocator remains owned by this fixture session across preparations.
    pub(crate) fn prepare_fixture_insert(&mut self, coverage: &super::ExecutionCoverage,
        instrument: InstrumentId, side: OrderSide, offset: Offset, quantity: i32,
        price: Decimal,
    ) -> Result<FixtureInsert> {
        ensure_isolated_send_scope(instrument)?;
        coverage.ensure_current()?;
        let health = self.health();
        ensure!(health.same_generation(&coverage.health), "Foreign fixture coverage");
        coverage.ensure_current()?;
        let (login, binding) = self.query_identity()?;
        coverage.ensure_account(&login.broker_id, &binding.investor_id, &binding.account_id)?;
        if self.fixture_order_refs.is_none() {
            self.fixture_order_refs = Some(login.order_ref_allocator()?);
        }
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        let allocator = self.fixture_order_refs.as_mut().context("Missing fixture reference allocator")?;
        ensure!(login.trading_day == coverage.login_trading_day,
            "Fixture reference allocator day changed");
        for row in &coverage.orders {
            login.observe_order_ref(allocator, &row.trading_day, &row.local)?;
        }
        let local = login.local_order_identity(allocator.allocate()?);
        let trading_day = login.trading_day.clone();
        // Query IDs and native command IDs cannot alias in a single session.
        let id = self.queries.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let raw_symbol = native_future_symbol(&instrument)?;
        let request = insert_request(login, binding, &LimitOrder {
            instrument, raw_symbol: raw_symbol.as_ref(), local: &local, side, offset, quantity, price,
        }, id)?;
        coverage.ensure_current()?;
        Ok(FixtureInsert { local, trading_day, health, request, id })
    }

    /// One SDK attempt. Return the raw code even when negative: do not emit a
    /// terminal event or retry merely because the immediate return failed.
    pub(crate) fn send_fixture_insert(&mut self, prepared: FixtureInsert) -> Result<FixtureInsertReceipt> {
        ensure!(self.health().same_generation(&prepared.health),
            "Fixture submit generation changed before send");
        // Test-only initial command latch, not a reusable admission cut.
        prepared.health.claim_initial_command()?;
        let mut request = prepared.request;
        let before = InsertEcho::from(&request);
        self.events.register_attempt(CommandAttempt {
            id: prepared.id, trading_day: prepared.trading_day, local: prepared.local,
            payload: CommandPayload::Insert(InsertEcho::from(&request)),
        })?;
        ensure!(prepared.health.is_transport_valid() && prepared.health.private_revision() == 0,
            "Native evidence changed before fixture send");
        let code = self.api.req_order_insert(&mut request, prepared.id);
        ensure!(InsertEcho::from(&request) == before, "Fixture mutated the original insert request");
        Ok(FixtureInsertReceipt { code, request, id: prepared.id })
    }

    /// Fixture-only cancellation using the exact raw order observation.
    /// Real inventory/funds/recovery admission remains intentionally closed.
    pub(crate) fn send_fixture_cancel(&mut self, observation: &super::InvestorRow<super::OrderSnapshot>,
        instrument: InstrumentId,
    ) -> Result<FixtureCancelReceipt> {
        let (login, binding) = self.query_identity()?;
        observation.validate(login, binding)?;
        let row = observation.order();
        ensure!(row.instrument == native_future_symbol(&instrument)?.as_ref()
            && row.exchange.as_ref().ok() == Some(&CtpExchange::Shfe)
            && row.state == Some(super::OrderState::Resting)
            && row.traded == 0 && row.remaining == row.quantity,
            "Fixture cancellation target mismatch");
        let raw = observation.raw_system_id().context("Missing raw fixture OrderSysID")?;
        ensure!(!row.system_id.is_empty() && raw.trim() == row.system_id, "Fixture venue identity mismatch");
        let id = self.queries.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let mut request = cancel_request(login, binding, &CancelTarget {
            instrument, raw_symbol: &row.instrument, trading_day: &row.trading_day, local: &row.local, raw_system_id: Some(raw),
        }, id, id)?;
        self.events.register_attempt(CommandAttempt {
            id, trading_day: row.trading_day.clone(), local: row.local.clone(),
            payload: CommandPayload::Cancel(CancelEcho::from(&request)),
        })?;
        // A cancellation can also invalidate a refreshed inventory cut
        // before its first callback (including an unknown immediate return).
        self.health().record_followup_command()?;
        let code = self.api.req_order_action(&mut request, id);
        Ok(FixtureCancelReceipt { code, request, id })
    }

    /// Wait on actual callback delivery, not a fixed delay. Fixture asserts
    /// the exact number of responses it generates, including reentrant ones.
    pub(crate) async fn fixture_private_batch(&mut self, expected: usize,
        timeout: std::time::Duration,
    ) -> Result<super::PrivateBatch> {
        nautilus_common::live::dst::time::timeout(timeout, async {
            loop {
                if let Ok(batch) = self.private_batch() {
                    ensure!(batch.len() <= expected, "Unexpected extra fixture private callbacks");
                    if batch.len() == expected {
                        return Ok(batch);
                    }
                }
                self.wait_for_private_activity().await?;
            }
        }).await.context("Fixture private callback delivery timed out")?
    }
}
