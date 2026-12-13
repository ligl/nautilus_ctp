//! Native MD SPI callbacks and market snapshot mapping.

use ctp2rs::v1alpha1::*;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};

use crate::market_data::{CtpMarketDataLevel, RawMarketData, WireText};

use super::{Event, MdEvent, MdLogin};
use super::super::{
    callback::CallbackSink,
    protocol::{Response, text},
};

pub(super) struct Callbacks {
    pub(super) events: CallbackSink<Event>,
}

impl MdSpi for Callbacks {
    fn on_front_connected(&mut self) {
        self.events.front_connected();
        self.events.emit(Event::Connected);
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.events.front_disconnected(reason);
        self.events.emit(Event::Disconnected(reason));
    }

    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit_with(|| Event::Login(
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
        self.events.emit_with(|| Event::Subscription(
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
        self.events.emit_with(|| Event::Subscription(
            false,
            Response::new(info, id, last),
            row.map(|row| text(&row.InstrumentID))
                .filter(|symbol| !symbol.is_empty()),
        ));
    }

    fn on_rtn_depth_market_data(&mut self, quote: Option<&CThostFtdcDepthMarketDataField>) {
        if let Some(quote) = quote {
            self.events.emit_with(|| {
                let received = get_atomic_clock_realtime().get_time_ns();
                Event::Md(MdEvent::Quote(raw_snapshot(quote, received)))
            });
        } else {
            self.events.mark_callback();
        }
    }

    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.events.emit(Event::Error(Response::new(info, id, last)));
    }
}

pub(super) fn raw_snapshot(
    quote: &CThostFtdcDepthMarketDataField,
    ts_init: UnixNanos,
) -> RawMarketData {
    let received_at = std::time::Instant::now();
    let finite = |value: f64| value.is_finite().then_some(value);
    let level = |price, volume| CtpMarketDataLevel {
        price: finite(price),
        volume,
    };
    RawMarketData {
        sdk_instrument_id: WireText::from_sdk(&quote.InstrumentID),
        exchange_id: WireText::from_sdk(&quote.ExchangeID),
        exchange_instrument_id: WireText::from_sdk(&quote.ExchangeInstID),
        trading_day: WireText::from_sdk(&quote.TradingDay),
        action_day: WireText::from_sdk(&quote.ActionDay),
        update_time: WireText::from_sdk(&quote.UpdateTime),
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
        ts_init,
        received_at,
    }
}
