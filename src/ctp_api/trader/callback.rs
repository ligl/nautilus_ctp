//! Native Trader SPI callbacks: own response rows and signal private updates.

use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use ctp2rs::v1alpha1::*;

use super::{
    AccountReply, AccountSnapshot, AuthenticationReply, Event, InstrumentDefinition,
    InvestorRow, OrderSnapshot, PositionSnapshot, TradeSnapshot, TraderLogin, UnknownInstrumentExchange,
};
use super::super::{
    callback::CallbackSink,
    protocol::{Response, sdk_decimal, text},
};

pub(super) struct Callbacks {
    pub(super) events: CallbackSink<Event>,
    pub(super) private_update: Arc<AtomicBool>,
}

impl TraderSpi for Callbacks {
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
                open_date: text(&row.OpenDate),
                expire_date: text(&row.ExpireDate),
                volume_multiple: row.VolumeMultiple,
                price_tick: sdk_decimal(row.PriceTick),
            })
        });
        self.events
            .emit(Event::Instrument(Response::new(info, id, last), definition));
    }

    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.events
            .emit(Event::Error(Response::new(info, id, last)));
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
            trading_day: text(&row.TradingDay),
            snapshot: AccountSnapshot {
                currency_id: text(&row.CurrencyID),
                balance: sdk_decimal(row.Balance),
                available: sdk_decimal(row.Available),
                position_profit: sdk_decimal(row.PositionProfit),
            },
        });
        self.events
            .emit(Event::Account(Response::new(info, id, last), account));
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

    fn on_rsp_qry_order(
        &mut self,
        row: Option<&CThostFtdcOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Order(
            Response::new(info, id, last),
            row.map(|row| {
                let mut scoped = InvestorRow::new(
                    &row.BrokerID,
                    &row.InvestorID,
                    &row.InvestUnitID,
                    OrderSnapshot::from(row),
                );
                scoped.account_id = Some(text(&row.AccountID));
                scoped.currency_id = Some(text(&row.CurrencyID));
                scoped
            }),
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
            row.map(|row| InvestorRow::new(
                &row.BrokerID,
                &row.InvestorID,
                &row.InvestUnitID,
                TradeSnapshot::from(row),
            )),
        ));
    }

    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        if row.is_some() {
            self.events.mark_callback();
            if !self.private_update.swap(true, Ordering::AcqRel) {
                self.events.emit(Event::PrivateUpdate);
            }
        }
    }

    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        if row.is_some() {
            self.events.mark_callback();
            if !self.private_update.swap(true, Ordering::AcqRel) {
                self.events.emit(Event::PrivateUpdate);
            }
        }
    }
}
