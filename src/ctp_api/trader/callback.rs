//! Native Trader SPI callbacks: transfer owned response and private-event facts.

use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

use ctp2rs::v1alpha1::*;

use super::{
    AccountReply, AccountSnapshot, AuthenticationReply, Event, InstrumentDefinition,
    InvestorRow, OrderSnapshot, PositionDetailSnapshot, PositionSnapshot, TradeSnapshot, TraderLogin, UnknownInstrumentExchange,
    commands::{CommandObservation, CommandPayload, CommandSource, InsertEcho, CancelEcho},
};
use super::super::{
    callback::CallbackSink,
    protocol::{Response, sdk_decimal, text},
};

pub(super) struct Callbacks {
    pub(super) events: CallbackSink<Event>,
    pub(super) private_revision: Arc<AtomicU64>,
    pub(super) discovery: bool,
}

/// Only discovery may exclude out-of-scope rows; exact queries retain
/// their original response validation.
fn excluded_from_discovery(row: &CThostFtdcInstrumentField) -> bool {
    let mut code = [0u8; 8];
    let mut len = 0;
    for b in row.ExchangeID.iter().copied().take_while(|b| *b != 0) {
        if len == code.len() {
            return false;
        }
        code[len] = b as u8;
        len += 1;
    }
    let code = &code[..len];
    if code.is_empty() || !code.iter().all(u8::is_ascii_alphanumeric) {
        return false; // malformed identity must not be silently excluded
    }
    let domestic = matches!(code, b"SHFE" | b"INE" | b"DCE" | b"CZCE" | b"CFFEX" | b"GFEX");
    if !domestic {
        return true;
    }
    // Recognized unsupported product classes from the pinned SDKs.
    matches!(row.ProductClass as u8, b'2' | b'3' | b'4' | b'5' | b'6' | b'7' | b'I')
}

fn scoped_order(row: &CThostFtdcOrderField) -> InvestorRow<OrderSnapshot> {
    let mut scoped = InvestorRow::new(
        &row.BrokerID, &row.InvestorID, &row.InvestUnitID, OrderSnapshot::from(row),
    );
    scoped.account_id = Some(text(&row.AccountID));
    scoped.currency_id = Some(text(&row.CurrencyID));
    scoped.raw_system_id = Some(super::commands::raw_system_id(&row.OrderSysID));
    scoped
}

fn scoped_trade(row: &CThostFtdcTradeField) -> InvestorRow<TradeSnapshot> {
    InvestorRow::new(
        &row.BrokerID, &row.InvestorID, &row.InvestUnitID, TradeSnapshot::from(row),
    )
}

impl Callbacks {
    /// Increment before reserving/copying any private payload. A snapshot
    /// cannot confuse an in-flight callback with fully retained coverage.
    fn begin_private_observation(&self) {
        let mut revision = self.private_revision.load(Ordering::Acquire);
        loop {
            let Some(next) = revision.checked_add(1) else {
                self.events.validity().invalidate();
                return;
            };
            match self.private_revision.compare_exchange_weak(
                revision, next, Ordering::AcqRel, Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(current) => revision = current,
            }
        }
    }

    fn command_observation(&self, source: CommandSource, api_request_id: Option<i32>,
        last: Option<bool>, info: Option<&CThostFtdcRspInfoField>,
        payload: impl FnOnce() -> Option<CommandPayload>,
    ) {
        // A reply is an observation, not exchange acceptance or terminality.
        // Even missing/contradictory replies must survive the query consumer.
        self.begin_private_observation();
        self.events.emit_with(|| Event::PrivateCommand(
            nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
            Arc::new(CommandObservation {
                source, api_request_id, last,
                error_id: info.map(|row| row.ErrorID),
                error_message: info.map(|row| row.ErrorMsg.to_vec()),
                payload: payload(),
            }),
        ));
    }
}

impl TraderSpi for Callbacks {
    fn on_rsp_order_insert(
        &mut self, row: Option<&CThostFtdcInputOrderField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool,
    ) {
        self.command_observation(CommandSource::InsertResponse, Some(id), Some(last), info,
            || row.map(|row| CommandPayload::Insert(InsertEcho::from(row))));
    }

    fn on_err_rtn_order_insert(
        &mut self, row: Option<&CThostFtdcInputOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
    ) {
        self.command_observation(CommandSource::InsertError, None, None, info,
            || row.map(|row| CommandPayload::Insert(InsertEcho::from(row))));
    }

    fn on_rsp_order_action(
        &mut self, row: Option<&CThostFtdcInputOrderActionField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool,
    ) {
        self.command_observation(CommandSource::CancelResponse, Some(id), Some(last), info,
            || row.map(|row| CommandPayload::Cancel(CancelEcho::from(row))));
    }

    fn on_err_rtn_order_action(
        &mut self, row: Option<&CThostFtdcOrderActionField>,
        info: Option<&CThostFtdcRspInfoField>,
    ) {
        self.command_observation(CommandSource::CancelError, None, None, info,
            || row.map(|row| CommandPayload::Cancel(CancelEcho::from(row))));
    }

    fn on_front_connected(&mut self) {
        self.events.front_connected();
        self.events.emit(Event::Connected);
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.events.front_disconnected(reason);
        self.events.emit(Event::Disconnected(reason));
    }

    fn on_rsp_authenticate(
        &mut self,
        row: Option<&CThostFtdcRspAuthenticateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Authentication(
            Response::new(info, id, last),
            row.map(|row| AuthenticationReply {
                broker_id: text(&row.BrokerID),
                user_id: text(&row.UserID),
                app_id: text(&row.AppID),
            }),
        ));
    }

    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Login(
            Response::new(info, id, last),
            login.map(|row| TraderLogin {
                broker_id: text(&row.BrokerID),
                user_id: text(&row.UserID),
                trading_day: text(&row.TradingDay),
                front_id: row.FrontID,
                session_id: row.SessionID,
                max_order_ref: text(&row.MaxOrderRef),
            }),
        ));
    }

    fn on_rsp_qry_instrument(
        &mut self,
        row: Option<&CThostFtdcInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        let response = Response::new(info, id, last);
        if self.discovery {
            // Errors and terminal callbacks must survive payload filtering.
            if response.error_id != 0 {
                self.events.emit(Event::Instrument(response, None));
                return;
            }
            if row.is_some_and(excluded_from_discovery) {
                if last {
                    self.events.emit(Event::Instrument(response, None));
                } else {
                    self.events.mark_callback();
                }
                return;
            }
        }
        let definition = row.map(|row| {
            let exchange_id = text(&row.ExchangeID);
            let exchange = exchange_id.parse().map_err(|_| UnknownInstrumentExchange {
                exchange_id,
                instrument_id: text(&row.InstrumentID),
                product_id: text(&row.ProductID),
                product_class: row.ProductClass,
            })?;
            Ok(InstrumentDefinition {
                instrument_id: text(&row.InstrumentID),
                exchange,
                product_id: text(&row.ProductID),
                product_class: row.ProductClass,
                delivery_year: row.DeliveryYear,
                delivery_month: row.DeliveryMonth,
                open_date: text(&row.OpenDate),
                expire_date: text(&row.ExpireDate),
                volume_multiple: row.VolumeMultiple,
                price_tick: sdk_decimal(row.PriceTick),
                quantity_limits: crate::common::parse::CtpOrderQuantityLimits {
                    min_limit_order_volume: Some(row.MinLimitOrderVolume),
                    max_limit_order_volume: Some(row.MaxLimitOrderVolume),
                    min_market_order_volume: Some(row.MinMarketOrderVolume),
                    max_market_order_volume: Some(row.MaxMarketOrderVolume),
                },
            })
        });
        self.events
            .emit(Event::Instrument(response, definition));
    }

    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        // Generic errors may refer to commands, queries or the session.
        // Preserve the actual envelope even when no query is awaiting it.
        self.command_observation(CommandSource::GeneralError, Some(id), Some(last), info, || None);
    }

    fn on_rsp_qry_trading_account(
        &mut self,
        row: Option<&CThostFtdcTradingAccountField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        let account = row.map(|row| AccountReply {
            broker_id: text(&row.BrokerID),
            account_id: text(&row.AccountID),
            snapshot: AccountSnapshot {
                currency_id: text(&row.CurrencyID),
                trading_day: text(&row.TradingDay),
                received_at: nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
                balance: sdk_decimal(row.Balance),
                available: sdk_decimal(row.Available),
                position_profit: sdk_decimal(row.PositionProfit),
                pre_balance: sdk_decimal(row.PreBalance),
                pre_margin: sdk_decimal(row.PreMargin),
                deposit: sdk_decimal(row.Deposit),
                withdraw: sdk_decimal(row.Withdraw),
                close_profit: sdk_decimal(row.CloseProfit),
                cash_in: sdk_decimal(row.CashIn),
                commission: sdk_decimal(row.Commission),
                current_margin: sdk_decimal(row.CurrMargin),
                frozen_margin: sdk_decimal(row.FrozenMargin),
                frozen_cash: sdk_decimal(row.FrozenCash),
                frozen_commission: sdk_decimal(row.FrozenCommission),
            },
        });
        self.events
            .emit(Event::Account(Response::new(info, id, last), account));
    }

    fn on_rsp_qry_broker_trading_params(
        &mut self, row: Option<&CThostFtdcBrokerTradingParamsField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool,
    ) {
        self.events.emit(Event::BrokerParams(Response::new(info, id, last), row.map(Into::into)));
    }

    fn on_rsp_qry_instrument_margin_rate(
        &mut self, row: Option<&CThostFtdcInstrumentMarginRateField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool,
    ) {
        self.events.emit(Event::MarginRate(Response::new(info, id, last), row.map(Into::into)));
    }

    fn on_rsp_qry_instrument_commission_rate(
        &mut self, row: Option<&CThostFtdcInstrumentCommissionRateField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool,
    ) {
        self.events.emit(Event::CommissionRate(Response::new(info, id, last), row.map(Into::into)));
    }

    fn on_rsp_qry_investor_position(
        &mut self,
        row: Option<&CThostFtdcInvestorPositionField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Position(
            Response::new(info, id, last),
            row.map(|row| InvestorRow::new(
                &row.BrokerID,
                &row.InvestorID,
                &row.InvestUnitID,
                PositionSnapshot::from(row),
            )),
        ));
    }

    fn on_rsp_qry_investor_position_detail(
        &mut self,
        row: Option<&CThostFtdcInvestorPositionDetailField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit_with(|| Event::PositionDetail(
            Response::new(info, id, last),
            row.map(|row| InvestorRow::new(
                &row.BrokerID, &row.InvestorID, &row.InvestUnitID,
                PositionDetailSnapshot::from(row),
            )),
        ));
    }

    fn on_rsp_qry_order(
        &mut self,
        row: Option<&CThostFtdcOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Order(
            Response::new(info, id, last),
            row.map(scoped_order),
        ));
    }

    fn on_rsp_qry_trade(
        &mut self,
        row: Option<&CThostFtdcTradeField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Trade(
            Response::new(info, id, last),
            row.map(scoped_trade),
        ));
    }

    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        // Invalidate evidence before copying/enqueueing any private fact.
        self.begin_private_observation();
        if let Some(row) = row {
            self.events.emit_with(|| Event::PrivateOrder(
                nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
                Arc::new(scoped_order(row)),
            ));
        } else {
            self.events.emit(Event::PrivateGap);
        }
    }

    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        // Invalidate evidence before copying/enqueueing any private fact.
        self.begin_private_observation();
        if let Some(row) = row {
            self.events.emit_with(|| Event::PrivateTrade(
                nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
                Arc::new(scoped_trade(row)),
            ));
        } else {
            self.events.emit(Event::PrivateGap);
        }
    }
}
