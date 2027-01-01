//! Native command wire preparation and owned reply facts.
//! No SDK send, Core event or order state transition occurs here.

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_model::{enums::TimeInForce, identifiers::InstrumentId};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use super::{AccountBinding, LocalOrderIdentity, Offset, OrderSide, TraderLogin};
use super::super::protocol::{put, sdk_decimal, text};
use crate::common::{enums::{CtpExchange, split_future_id}, exchange_rules::{ExchangeRules, MarketDepth, supports_market_time_in_force}};
/// A transient encoding input, not an additional OMS or persistent intent.
pub(super) struct OrderRequest<'a> {
    pub instrument: InstrumentId,
    pub raw_symbol: &'a str,
    pub local: &'a LocalOrderIdentity,
    pub side: OrderSide,
    pub offset: Offset,
    pub quantity: i32,
    pub price: Option<Decimal>,
    pub market_depth: Option<MarketDepth>,
    pub time_in_force: TimeInForce,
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
pub(crate) fn ensure_isolated_send_scope(instrument: InstrumentId) -> Result<()> {
    ensure!(split_future_id(&instrument)?.1 == CtpExchange::Shfe,
        "CTP native send outside validated isolated fixture scope");
    Ok(())
}

/// Validate the decimal to SDK double conversion at the wire boundary.
/// Tick/grid, position ownership, funds and durable intent belong upstream.
pub(super) fn insert_request(login: &TraderLogin, binding: &AccountBinding,
    order: &OrderRequest<'_>, request_id: i32,
) -> Result<CThostFtdcInputOrderField> {
    scope(login, binding)?;
    let exchange = split_future_id(&order.instrument)?.1;
    ensure!(ExchangeRules::new(exchange).accepts_order_offset(order.offset),
        "CTP command offset not applicable to market");
    reference(order.local)?;
    ensure!(order.local.front_id == login.front_id && order.local.session_id == login.session_id,
        "CTP submit identity is not from the current native session");
    ensure!(request_id > 0 && order.quantity > 0,
        "Invalid CTP submit request values");
    let (price_type, price) = if let Some(decimal) = order.price {
        ensure!(order.market_depth.is_none(), "CTP limit order must not specify market depth");
        ensure!(decimal > Decimal::ZERO, "Invalid CTP limit price");
        let price = decimal.to_f64().context("CTP price cannot be encoded")?;
        ensure!(sdk_decimal(price) == Some(decimal), "CTP price loses precision at the SDK boundary");
        (THOST_FTDC_OPT_LimitPrice, price)
    } else if let Some(depth) = order.market_depth {
        ensure!(MarketDepth::supports(exchange, order.time_in_force),
            "Unsupported CTP depth-limited market order terms");
        (match depth {
            MarketDepth::One => THOST_FTDC_OPT_BestPrice,
            MarketDepth::Five => THOST_FTDC_OPT_FiveLevelPrice,
        }, 0.0)
    } else {
        ensure!(supports_market_time_in_force(exchange, order.time_in_force),
            "Unsupported CTP unprotected market order terms");
        (THOST_FTDC_OPT_AnyPrice, 0.0)
    };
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
    row.OrderPriceType = price_type as i8;
    row.CombOffsetFlag[0] = offset as i8;
    row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation as i8;
    row.LimitPrice = price;
    row.VolumeTotalOriginal = order.quantity;
    let (time, volume) = match order.time_in_force {
        TimeInForce::Day => (THOST_FTDC_TC_GFD, THOST_FTDC_VC_AV),
        TimeInForce::Ioc => (THOST_FTDC_TC_IOC, THOST_FTDC_VC_AV),
        TimeInForce::Fok => (THOST_FTDC_TC_IOC, THOST_FTDC_VC_CV),
        _ => anyhow::bail!("Unsupported CTP time in force"),
    };
    row.TimeCondition = time as i8;
    row.VolumeCondition = volume as i8;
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
}

macro_rules! cancel_fields {
    ($row:ident) => {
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
        }
    }
}

impl From<&CThostFtdcInputOrderActionField> for CancelEcho {
    fn from(row: &CThostFtdcInputOrderActionField) -> Self {
        cancel_fields!(row)
    }
}

impl From<&CThostFtdcOrderActionField> for CancelEcho {
    fn from(row: &CThostFtdcOrderActionField) -> Self {
        cancel_fields!(row)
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
    fn verify_insert_echo(&self, expected: &InsertEcho, api_request_id: i32) -> Result<ReplyEvidence> {
        let evidence = self.verify_envelope(CommandSource::InsertResponse,
            CommandSource::InsertError, api_request_id)?;
        let Some(CommandPayload::Insert(echo)) = &self.payload else {
            anyhow::bail!("Missing CTP insert response identity");
        };
        ensure!(echo == expected, "CTP insert response payload conflicts with request");
        Ok(evidence)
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

impl CommandAttempt {
    pub(crate) fn id(&self) -> i32 { self.id }

    pub(crate) fn local(&self) -> &LocalOrderIdentity { &self.local }

    /// Confirm protocol attribution independently of the economic result.
    pub(crate) fn verify(&self, reply: &CommandObservation) -> Result<ReplyEvidence> {
        match &self.payload {
            CommandPayload::Insert(echo) => reply.verify_insert_echo(echo, self.id),
            CommandPayload::Cancel(echo) => reply.verify_cancel_echo(echo, self.id),
        }
    }

}

/// Wire terms for one CTP limit or unprotected market order. The session assigns protocol identity.
pub(crate) struct NativeOrder {
    pub instrument: InstrumentId,
    pub side: OrderSide,
    pub offset: Offset,
    pub quantity: i32,
    pub price: Option<Decimal>,
    pub market_depth: Option<MarketDepth>,
    pub time_in_force: TimeInForce,
}

impl super::TraderSession {
    pub(crate) fn seed_order_refs(&mut self, coverage: &super::ExecutionCoverage) -> Result<()> {
        coverage.ensure_current()?;
        ensure!(self.session_evidence().same_generation(&coverage.session_evidence), "CTP order reference coverage belongs to another generation");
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
        order: NativeOrder,
        raw_symbol: &str,
        before_send: impl FnOnce(CommandAttempt) -> Result<()>,
    ) -> Result<i32> {
        ensure_isolated_send_scope(order.instrument)?;
        ensure!(order.price.is_some() && order.market_depth.is_none(), "CTP market native dispatch not validated");
        let allocator = self.order_refs.as_mut().context("CTP order references unavailable")?;
        let order_ref = allocator.allocate()?;
        let id = self.requests.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let local = login.local_order_identity(order_ref);
        let mut request = insert_request(login, binding, &OrderRequest {
            instrument: order.instrument, raw_symbol, local: &local, side: order.side, offset: order.offset,
            quantity: order.quantity, price: order.price, market_depth: order.market_depth, time_in_force: order.time_in_force,
        }, id)?;
        self.session_evidence().record_followup_command()?;
        before_send(CommandAttempt { id, local, payload: CommandPayload::Insert(InsertEcho::from(&request)) })?;
        if !self.session_evidence().is_transport_valid() {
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
        let id = self.requests.reserve_id()?;
        let (login, binding) = self.query_identity()?;
        let mut request = cancel_request(login, binding, &CancelTarget {
            instrument, raw_symbol, trading_day: &row.trading_day, local: &row.local, raw_system_id: Some(raw_system_id),
        }, id, id)?;
        self.session_evidence().record_followup_command()?;
        before_send(CommandAttempt { id, local: row.local.clone(),
            payload: CommandPayload::Cancel(CancelEcho::from(&request)) });
        if !self.session_evidence().is_transport_valid() {
            return Ok(-1);
        }
        Ok(self.api.req_order_action(&mut request, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl CommandObservation {
        fn verify_insert_reply(&self, request: &CThostFtdcInputOrderField,
            api_request_id: i32) -> Result<ReplyEvidence> {
            self.verify_insert_echo(&InsertEcho::from(request), api_request_id)
        }
    

        fn verify_cancel_reply(&self, request: &CThostFtdcInputOrderActionField,
            api_request_id: i32) -> Result<ReplyEvidence> {
            self.verify_cancel_echo(&CancelEcho::from(request), api_request_id)
        }
    
    }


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
                let order = OrderRequest { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
                    side, offset, quantity: 2, price: Some(Decimal::new(31005, 1)), market_depth: None, time_in_force: TimeInForce::Day };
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
                assert_eq!(echo.price, order.price);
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
                    let request = insert_request(&login(), &binding(), &OrderRequest {
                        instrument, raw_symbol: raw, local: &local, side, offset,
                        quantity: 2, price: Some(Decimal::from(3100)), market_depth: None, time_in_force: TimeInForce::Day,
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
    fn limit_tif_encodes_and_decodes_exact_wire_terms_for_all_markets() {
        use super::super::snapshot::OrderSnapshot;
        let local = local();
        for (id, raw) in [
            ("rb2701-XSGE.CTP", "rb2701"), ("sc2701-XINE.CTP", "sc2701"),
            ("m2701-XDCE.CTP", "m2701"), ("MA2701-XZCE.CTP", "MA701"),
            ("IF2701-CCFX.CTP", "IF2701"), ("si2701-GFEX.CTP", "si2701"),
        ] {
            for (tif, time, volume) in [
                (TimeInForce::Day, b'3', b'1'),
                (TimeInForce::Ioc, b'1', b'1'),
                (TimeInForce::Fok, b'1', b'3'),
            ] {
                let mut order = OrderRequest { instrument: id.parse().unwrap(), raw_symbol: raw,
                    local: &local, side: OrderSide::Buy, offset: Offset::Open,
                    quantity: 2, price: Some(Decimal::from(3100)), market_depth: None, time_in_force: tif };
                let request = insert_request(&login(), &binding(), &order, 71).unwrap();
                assert_eq!((request.TimeCondition as u8, request.VolumeCondition as u8), (time, volume));
                let mut row = CThostFtdcOrderField {
                    OrderPriceType: request.OrderPriceType, TimeCondition: request.TimeCondition,
                    VolumeCondition: request.VolumeCondition, ContingentCondition: request.ContingentCondition,
                    ForceCloseReason: request.ForceCloseReason, CombHedgeFlag: request.CombHedgeFlag,
                    CombOffsetFlag: request.CombOffsetFlag, ..Default::default()
                };
                assert_eq!(OrderSnapshot::from(&row).time_in_force, Some(tif));
                row.VolumeCondition = THOST_FTDC_VC_MV as i8;
                assert_eq!(OrderSnapshot::from(&row).time_in_force, None);
                order.time_in_force = TimeInForce::Gtc;
                assert!(insert_request(&login(), &binding(), &order, 71).is_err());
            }
        }
    }

    #[test]
    fn market_wire_roundtrip_is_restricted_to_evidenced_immediate_terms() {
        use nautilus_model::enums::OrderType;
        use super::super::snapshot::OrderSnapshot;
        let local = local();
        for (market, id, raw) in [
            (CtpExchange::Shfe, "rb2701-XSGE.CTP", "rb2701"),
            (CtpExchange::Ine, "sc2701-XINE.CTP", "sc2701"),
            (CtpExchange::Dce, "m2701-XDCE.CTP", "m2701"),
            (CtpExchange::Czce, "MA2701-XZCE.CTP", "MA701"),
            (CtpExchange::Cffex, "IF2701-CCFX.CTP", "IF2701"),
            (CtpExchange::Gfex, "si2701-GFEX.CTP", "si2701"),
        ] {
            for tif in [TimeInForce::Day, TimeInForce::Gtc, TimeInForce::Ioc, TimeInForce::Fok] {
                let expected = matches!((market, tif),
                    (CtpExchange::Dce | CtpExchange::Gfex, TimeInForce::Ioc | TimeInForce::Fok)
                    | (CtpExchange::Czce, TimeInForce::Ioc));
                for side in [OrderSide::Buy, OrderSide::Sell] {
                    for offset in [Offset::Open, Offset::Close] {
                        let request = insert_request(&login(), &binding(), &OrderRequest {
                            instrument: id.parse().unwrap(), raw_symbol: raw, local: &local, side, offset,
                            quantity: 2, price: None, market_depth: None, time_in_force: tif,
                        }, 71);
                        assert_eq!(request.is_ok(), expected, "{market:?}/{tif:?}/{offset:?}");
                        if let Ok(request) = request {
                            assert_eq!(request.OrderPriceType as u8, THOST_FTDC_OPT_AnyPrice);
                            assert_eq!(request.LimitPrice, 0.0);
                            assert_eq!(request.TimeCondition as u8, THOST_FTDC_TC_IOC);
                            assert_eq!(request.VolumeCondition as u8, if tif == TimeInForce::Fok {
                                THOST_FTDC_VC_CV
                            } else { THOST_FTDC_VC_AV });
                            let mut row = CThostFtdcOrderField {
                                ExchangeID: request.ExchangeID, OrderPriceType: request.OrderPriceType,
                                TimeCondition: request.TimeCondition, VolumeCondition: request.VolumeCondition,
                                ContingentCondition: request.ContingentCondition, ForceCloseReason: request.ForceCloseReason,
                                CombHedgeFlag: request.CombHedgeFlag, CombOffsetFlag: request.CombOffsetFlag,
                                LimitPrice: request.LimitPrice, ..Default::default()
                            };
                            let snapshot = OrderSnapshot::from(&row);
                            assert_eq!(snapshot.order_type, Some(OrderType::Market));
                            assert_eq!(snapshot.time_in_force, Some(tif));
                            assert_eq!(snapshot.price, None);
                            assert_eq!(snapshot.market_depth, None);
                            if market == CtpExchange::Gfex {
                                use super::super::snapshot::OrderState;
                                row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted as i8;
                                row.VolumeTotalOriginal = 2;
                                for (status, traded, expected) in [
                                    (THOST_FTDC_OST_NoTradeNotQueueing, 0, OrderState::Canceled),
                                    (THOST_FTDC_OST_PartTradedNotQueueing, 1, OrderState::Canceled),
                                    (THOST_FTDC_OST_AllTraded, 2, OrderState::Filled),
                                ] {
                                    // A confirmed partial fill remains an economic fact
                                    // even if the FOK venue rule was violated.
                                    row.OrderStatus = status as i8;
                                    row.VolumeTraded = traded;
                                    row.VolumeTotal = 0;
                                    let terminal = OrderSnapshot::from(&row);
                                    assert_eq!(terminal.state, Some(expected));
                                    assert_eq!(terminal.traded, traded);
                                    assert_eq!(terminal.time_in_force, Some(tif));
                                }
                            }
                            row.LimitPrice = 3100.0;
                            assert_eq!(OrderSnapshot::from(&row).order_type, None);
                            row.LimitPrice = 0.0;
                            row.TimeCondition = THOST_FTDC_TC_GFD as i8;
                            assert_eq!(OrderSnapshot::from(&row).order_type, None);
                        }
                    }
                }
                // The decoder must independently reject unsupported markets,
                // even when a row has the otherwise expected native fields.
                let mut row = CThostFtdcOrderField {
                    OrderPriceType: THOST_FTDC_OPT_AnyPrice as i8,
                    TimeCondition: if tif == TimeInForce::Day { THOST_FTDC_TC_GFD as i8 }
                        else if tif == TimeInForce::Gtc { THOST_FTDC_TC_GTC as i8 }
                        else { THOST_FTDC_TC_IOC as i8 },
                    VolumeCondition: if tif == TimeInForce::Fok { THOST_FTDC_VC_CV as i8 }
                        else { THOST_FTDC_VC_AV as i8 },
                    ContingentCondition: THOST_FTDC_CC_Immediately as i8,
                    ForceCloseReason: THOST_FTDC_FCC_NotForceClose as i8,
                    ..Default::default()
                };
                put(&mut row.ExchangeID, market.as_str(), "ExchangeID").unwrap();
                row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation as i8;
                assert_eq!(OrderSnapshot::from(&row).order_type, expected.then_some(OrderType::Market));
            }
        }
    }

    #[test]
    fn cffex_depth_market_wire_roundtrip_and_rejection_matrix() {
        use nautilus_model::enums::OrderType;
        use super::super::snapshot::OrderSnapshot;
        let local = local();
        for (depth, code) in [
            (MarketDepth::One, THOST_FTDC_OPT_BestPrice),
            (MarketDepth::Five, THOST_FTDC_OPT_FiveLevelPrice),
        ] {
            for (exchange, id, raw) in [
                (CtpExchange::Shfe, "rb2701-XSGE.CTP", "rb2701"),
                (CtpExchange::Ine, "sc2701-XINE.CTP", "sc2701"),
                (CtpExchange::Dce, "m2701-XDCE.CTP", "m2701"),
                (CtpExchange::Czce, "MA2701-XZCE.CTP", "MA701"),
                (CtpExchange::Cffex, "IF2701-CCFX.CTP", "IF2701"),
                (CtpExchange::Gfex, "si2701-GFEX.CTP", "si2701"),
            ] {
                for tif in [TimeInForce::Day, TimeInForce::Gtc, TimeInForce::Ioc, TimeInForce::Fok] {
                    for side in [OrderSide::Buy, OrderSide::Sell] {
                        for offset in [Offset::Open, Offset::Close] {
                            let valid = exchange == CtpExchange::Cffex && tif == TimeInForce::Ioc;
                            let mut order = OrderRequest {
                                instrument: id.parse().unwrap(), raw_symbol: raw, local: &local,
                                side, offset, quantity: 2, price: None, market_depth: Some(depth), time_in_force: tif,
                            };
                            let request = insert_request(&login(), &binding(), &order, 71);
                            assert_eq!(request.is_ok(), valid);
                            if let Ok(request) = request {
                                assert_eq!(request.OrderPriceType as u8, code);
                                assert_eq!(request.TimeCondition as u8, THOST_FTDC_TC_IOC);
                                assert_eq!(request.VolumeCondition as u8, THOST_FTDC_VC_AV);
                                assert_eq!(request.LimitPrice, 0.0);
                            }
                            order.price = Some(Decimal::from(3100));
                            assert!(insert_request(&login(), &binding(), &order, 71).is_err());
                        }
                    }
                    // Decode independently of whether insert_request succeeded.
                    let mut row = CThostFtdcOrderField {
                        OrderPriceType: code as i8,
                        TimeCondition: (match tif {
                            TimeInForce::Day => THOST_FTDC_TC_GFD,
                            TimeInForce::Gtc => THOST_FTDC_TC_GTC,
                            _ => THOST_FTDC_TC_IOC,
                        }) as i8,
                        VolumeCondition: (if tif == TimeInForce::Fok { THOST_FTDC_VC_CV }
                            else { THOST_FTDC_VC_AV }) as i8,
                        ContingentCondition: THOST_FTDC_CC_Immediately as i8,
                        ForceCloseReason: THOST_FTDC_FCC_NotForceClose as i8,
                        ..Default::default()
                    };
                    put(&mut row.ExchangeID, exchange.as_str(), "ExchangeID").unwrap();
                    row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation as i8;
                    let snapshot = OrderSnapshot::from(&row);
                    let valid = exchange == CtpExchange::Cffex && tif == TimeInForce::Ioc;
                    assert_eq!(snapshot.order_type, valid.then_some(OrderType::Market));
                    assert_eq!(snapshot.market_depth, valid.then_some(depth));
                    assert_eq!(snapshot.time_in_force, valid.then_some(tif));
                    if valid {
                        use super::super::snapshot::OrderState;
                        assert_eq!(snapshot.price, None);
                        row.OrderSubmitStatus = THOST_FTDC_OSS_Accepted as i8;
                        row.VolumeTotalOriginal = 2;
                        for (status, traded, state) in [
                            (THOST_FTDC_OST_NoTradeNotQueueing, 0, OrderState::Canceled),
                            (THOST_FTDC_OST_PartTradedNotQueueing, 1, OrderState::Canceled),
                            (THOST_FTDC_OST_AllTraded, 2, OrderState::Filled),
                        ] {
                            row.OrderStatus = status as i8;
                            row.VolumeTraded = traded;
                            row.VolumeTotal = 0;
                            let terminal = OrderSnapshot::from(&row);
                            assert_eq!(terminal.market_depth, Some(depth));
                            assert_eq!(terminal.state, Some(state));
                            assert_eq!(terminal.traded, traded);
                        }
                        row.VolumeCondition = THOST_FTDC_VC_MV as i8;
                        assert_eq!(OrderSnapshot::from(&row).order_type, None);
                        row.VolumeCondition = THOST_FTDC_VC_AV as i8;
                    }
                    row.LimitPrice = 3100.0;
                    assert_eq!(OrderSnapshot::from(&row).order_type, None);
                }
            }
        }
    }

    #[test]
    fn protected_market_native_rows_remain_unclassified_without_protocol_evidence() {
        use super::super::snapshot::OrderSnapshot;
        for exchange in ["SHFE", "INE"] {
            for volume in [THOST_FTDC_VC_AV, THOST_FTDC_VC_CV] {
                let mut row = CThostFtdcOrderField {
                    OrderPriceType: THOST_FTDC_OPT_AnyPrice as i8,
                    TimeCondition: THOST_FTDC_TC_IOC as i8,
                    VolumeCondition: volume as i8,
                    ContingentCondition: THOST_FTDC_CC_Immediately as i8,
                    ForceCloseReason: THOST_FTDC_FCC_NotForceClose as i8,
                    LimitPrice: 3100.0,
                    ..Default::default()
                };
                put(&mut row.ExchangeID, exchange, "ExchangeID").unwrap();
                row.CombHedgeFlag[0] = THOST_FTDC_HF_Speculation as i8;
                let snapshot = OrderSnapshot::from(&row);
                assert_eq!(snapshot.order_type, None);
                assert_eq!(snapshot.time_in_force, None);
                // Keep the observed raw value, but never reinterpret it as
                // either a confirmed limit or a verified protection price.
                assert_eq!(snapshot.price, Some(Decimal::from(3100)));
            }
        }
    }

    #[test]
    fn invalid_wire_values_are_rejected_before_any_send() {
        let local = local();
        let mut order = OrderRequest { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
            side: OrderSide::Buy, offset: Offset::Open, quantity: 1, price: Some(Decimal::ONE), market_depth: None, time_in_force: TimeInForce::Day };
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
        order.price = Some(Decimal::ZERO);
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.price = Some(Decimal::from(9_007_199_254_740_993_i64));
        assert!(insert_request(&login(), &binding(), &order, 1).is_err());
        order.price = Some(Decimal::ONE);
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
        let order = OrderRequest { instrument: "rb2701-XSGE.CTP".parse().unwrap(), raw_symbol: "rb2701", local: &local,
            side: OrderSide::Buy, offset: Offset::Open, quantity: 1, price: Some(Decimal::from(3100)), market_depth: None, time_in_force: TimeInForce::Day };
        let request = insert_request(&login(), &binding(), &order, 71).unwrap();
        // Explicitly distinct IDs, as observed in the historical SDK probe.
        let mut reply = CommandObservation {
            source: CommandSource::InsertResponse, api_request_id: Some(81), last: Some(true),
            error_id: None,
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
            error_id: Some(0),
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


