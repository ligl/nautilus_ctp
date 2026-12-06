//! Native MD SPI callbacks and market snapshot mapping.

use std::sync::{Arc, RwLock};

use ctp2rs::v1alpha1::*;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::identifiers::InstrumentId;

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange},
    market_data::{CtpMarketDataLevel, CtpTick},
};

use super::{BookLevel, Event, MdEvent, MdLogin, QuoteSnapshot, RawSubscriptions};
use super::super::{
    callback::CallbackSink,
    native::NativeSessionValidity,
    protocol::{Response, sdk_decimal, text},
};

pub(super) struct Callbacks {
    pub(super) events: CallbackSink<Event>,
    pub(super) capture_raw: Arc<RwLock<RawSubscriptions>>,
    pub(super) validity: Arc<NativeSessionValidity>,
}

impl MdSpi for Callbacks {
    fn on_front_connected(&mut self) {
        self.validity.front_connected();
        self.events.emit(Event::Md(MdEvent::Connected));
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.validity.invalidate();
        self.events.emit(Event::Md(MdEvent::Disconnected(reason)));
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
            login.map(|row| MdLogin {
                broker_id: text(&row.BrokerID),
                user_id: text(&row.UserID),
                trading_day: text(&row.TradingDay),
            }),
        ));
    }

    fn on_rsp_sub_market_data(
        &mut self,
        row: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Subscription(
            true,
            Response::new(info, id, last),
            row.map(|row| text(&row.InstrumentID))
                .filter(|symbol| !symbol.is_empty()),
        ));
    }

    fn on_rsp_unsub_market_data(
        &mut self,
        row: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Subscription(
            false,
            Response::new(info, id, last),
            row.map(|row| text(&row.InstrumentID))
                .filter(|symbol| !symbol.is_empty()),
        ));
    }

    fn on_rtn_depth_market_data(&mut self, quote: Option<&CThostFtdcDepthMarketDataField>) {
        if let Some(quote) = quote {
            let exchange = match quote_exchange(&quote.ExchangeID) {
                Ok(exchange) => exchange,
                Err(error) => {
                    self.events.emit(Event::Md(MdEvent::UnknownQuoteExchange(error)));
                    return;
                }
            };
            let received = get_atomic_clock_realtime().get_time_ns();
            let instrument_id = text(&quote.InstrumentID);
            let raw = self
                .capture_raw
                .read()
                .ok()
                .and_then(|ids| ids.get(instrument_id.as_str()).copied())
                .map(|id| Box::new(raw_snapshot(quote, id, received)));
            self.events.emit(Event::Md(MdEvent::Quote(QuoteSnapshot {
                received,
                raw,
                instrument_id,
                exchange,
                action_day: text(&quote.ActionDay),
                trading_day: text(&quote.TradingDay),
                update_time: text(&quote.UpdateTime),
                update_millis: quote.UpdateMillisec,
                bids: [
                    BookLevel::from_sdk(quote.BidPrice1, quote.BidVolume1),
                    BookLevel::from_sdk(quote.BidPrice2, quote.BidVolume2),
                    BookLevel::from_sdk(quote.BidPrice3, quote.BidVolume3),
                    BookLevel::from_sdk(quote.BidPrice4, quote.BidVolume4),
                    BookLevel::from_sdk(quote.BidPrice5, quote.BidVolume5),
                ],
                asks: [
                    BookLevel::from_sdk(quote.AskPrice1, quote.AskVolume1),
                    BookLevel::from_sdk(quote.AskPrice2, quote.AskVolume2),
                    BookLevel::from_sdk(quote.AskPrice3, quote.AskVolume3),
                    BookLevel::from_sdk(quote.AskPrice4, quote.AskVolume4),
                    BookLevel::from_sdk(quote.AskPrice5, quote.AskVolume5),
                ],
                last_price: sdk_decimal(quote.LastPrice),
                day_high: sdk_decimal(quote.HighestPrice),
                day_low: sdk_decimal(quote.LowestPrice),
                volume: quote.Volume,
                turnover: sdk_decimal(quote.Turnover),
            })));
        }
    }

    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.events.emit(Event::Error(Response::new(info, id, last)));
    }
}

pub(super) fn raw_snapshot(
    quote: &CThostFtdcDepthMarketDataField,
    instrument_id: InstrumentId,
    ts_init: UnixNanos,
) -> CtpTick {
    let finite = |value: f64| value.is_finite().then_some(value);
    let level = |price, volume| CtpMarketDataLevel {
        price: finite(price),
        volume,
    };
    CtpTick {
        instrument_id,
        sdk_instrument_id: text(&quote.InstrumentID),
        exchange_id: text(&quote.ExchangeID),
        exchange_instrument_id: text(&quote.ExchangeInstID),
        trading_day: text(&quote.TradingDay),
        action_day: text(&quote.ActionDay),
        update_time: text(&quote.UpdateTime),
        update_millis: quote.UpdateMillisec,
        volume: quote.Volume,
        last_price: finite(quote.LastPrice),
        prev_settlement_price: finite(quote.PreSettlementPrice),
        prev_close_price: finite(quote.PreClosePrice),
        prev_open_interest: finite(quote.PreOpenInterest),
        open_price: finite(quote.OpenPrice),
        highest_price: finite(quote.HighestPrice),
        lowest_price: finite(quote.LowestPrice),
        turnover: finite(quote.Turnover),
        open_interest: finite(quote.OpenInterest),
        close_price: finite(quote.ClosePrice),
        settlement_price: finite(quote.SettlementPrice),
        upper_limit_price: finite(quote.UpperLimitPrice),
        lower_limit_price: finite(quote.LowerLimitPrice),
        prev_delta: finite(quote.PreDelta),
        curr_delta: finite(quote.CurrDelta),
        average_price: finite(quote.AveragePrice),
        banding_upper_price: finite(quote.BandingUpperPrice),
        banding_lower_price: finite(quote.BandingLowerPrice),
        bids: [
            level(quote.BidPrice1, quote.BidVolume1),
            level(quote.BidPrice2, quote.BidVolume2),
            level(quote.BidPrice3, quote.BidVolume3),
            level(quote.BidPrice4, quote.BidVolume4),
            level(quote.BidPrice5, quote.BidVolume5),
        ],
        asks: [
            level(quote.AskPrice1, quote.AskVolume1),
            level(quote.AskPrice2, quote.AskVolume2),
            level(quote.AskPrice3, quote.AskVolume3),
            level(quote.AskPrice4, quote.AskVolume4),
            level(quote.AskPrice5, quote.AskVolume5),
        ],
        exchange_timestamp: None,
        ts_init,
    }
}

pub(super) fn quote_exchange(raw: &[i8]) -> Result<Option<CtpExchange>, UnknownCtpExchange> {
    let code = text(raw);
    if code.is_empty() {
        Ok(None)
    } else {
        code.parse().map(Some)
    }
}
