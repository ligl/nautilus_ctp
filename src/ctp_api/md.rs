//! Native MD requests and owned callbacks.

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_common::live::dst::time;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use super::{
    CallbackSink, CallbackStream, NativeFront, Response, callback_queue, check_send,
    keep_sdk_loaded, sdk_decimal, sdk_path, text, user_login,
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, UnknownCtpExchange},
    },
    config::CtpFrontConfig,
    market_data::{CtpMarketDataLevel, CtpTick},
};

pub(crate) use crate::market_data::CTP_BOOK_LEVELS;

#[derive(Clone, Copy, Default)]
pub(crate) struct BookLevel {
    pub price: Option<Decimal>,
    pub volume: i32,
}

impl BookLevel {
    fn from_sdk(price: f64, volume: i32) -> Self {
        Self {
            price: if volume == 0 || price == f64::MAX {
                None
            } else {
                sdk_decimal(price)
            },
            volume,
        }
    }
}

#[derive(Clone)]
pub(crate) struct QuoteSnapshot {
    pub instrument_id: String,
    pub exchange: Option<CtpExchange>,
    pub action_day: String,
    pub trading_day: String,
    pub update_time: String,
    pub update_millis: i32,
    pub bids: [BookLevel; CTP_BOOK_LEVELS],
    pub asks: [BookLevel; CTP_BOOK_LEVELS],
    pub last_price: Option<Decimal>,
    pub day_high: Option<Decimal>,
    pub day_low: Option<Decimal>,
    pub volume: i32,
    pub turnover: Option<Decimal>,
    pub received: UnixNanos,
    pub raw: Option<Box<CtpTick>>,
}

pub(crate) enum MdEvent {
    Connected,
    Disconnected(i32),
    LoggedIn,
    SubscriptionAck {
        subscribe: bool,
        error_id: i32,
        symbol: Option<String>,
    },
    UnknownQuoteExchange(UnknownCtpExchange),
    Quote(QuoteSnapshot),
}

enum Event {
    Md(MdEvent),
    Login(Response, bool),
    Subscription(bool, Response, Option<String>),
    Error(Response),
}

type RawSubscriptions = BTreeMap<String, InstrumentId>;

struct Callbacks(CallbackSink<Event>, Arc<RwLock<RawSubscriptions>>);

impl MdSpi for Callbacks {
    fn on_front_connected(&mut self) {
        self.0.emit(Event::Md(MdEvent::Connected));
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.0.emit(Event::Md(MdEvent::Disconnected(reason)));
    }

    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0
            .emit(Event::Login(Response::new(info, id, last), login.is_some()));
    }

    fn on_rsp_sub_market_data(
        &mut self,
        row: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(Event::Subscription(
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
        self.0.emit(Event::Subscription(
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
                    self.0.emit(Event::Md(MdEvent::UnknownQuoteExchange(error)));
                    return;
                }
            };
            let received = get_atomic_clock_realtime().get_time_ns();
            let instrument_id = text(&quote.InstrumentID);
            let raw = self
                .1
                .read()
                .ok()
                .and_then(|ids| ids.get(instrument_id.as_str()).copied())
                .map(|id| Box::new(raw_snapshot(quote, id, received)));
            self.0.emit(Event::Md(MdEvent::Quote(QuoteSnapshot {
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
        self.0.emit(Event::Error(Response::new(info, id, last)));
    }
}

fn raw_snapshot(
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

fn quote_exchange(raw: &[i8]) -> Result<Option<CtpExchange>, UnknownCtpExchange> {
    let code = text(raw);
    if code.is_empty() {
        Ok(None)
    } else {
        code.parse().map(Some)
    }
}

pub(crate) struct MdSession {
    api: NativeFront<MdApi, dyn MdSpi>,
    events: CallbackStream<Event>,
    capture_raw: Arc<RwLock<RawSubscriptions>>,
    next_request_id: i32,
    login_pending: Option<i32>,
}

impl MdSession {
    pub(crate) async fn close(mut self) -> Result<()> {
        self.api.close().await
    }

    pub(crate) async fn connect(
        front: &CtpFrontConfig,
        credentials: &CtpCredentials,
        timeout: Duration,
    ) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-md-")
            .tempdir()?;
        let path = sdk_path(&front.library)?;
        let mut api = std::panic::catch_unwind(|| {
            MdApiBuilder::new()
                .with_dynlib(&path)
                .flow_path(format!("{}/", flow.path().display()))
                .production_mode(front.production_mode)
                .build()
        })
        .map_err(|_| anyhow::anyhow!("Could not initialize CTP Md SDK from {}", path.display()))?
        .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP Md API constructor returned null"
        );
        keep_sdk_loaded(path, api.dynlib.take());
        let (sender, events) = callback_queue(1024);
        let release = sender.release.clone();
        let capture_raw = Arc::new(RwLock::new(BTreeMap::new()));
        let mut callbacks: Box<dyn MdSpi> = Box::new(Callbacks(sender, Arc::clone(&capture_raw)));
        api.register_spi(std::ptr::from_mut(callbacks.as_mut()));
        api.register_front(&front.address);
        api.init();
        let mut session = Self {
            api: NativeFront::new(api, callbacks, flow, release, MdApi::release),
            events,
            capture_raw,
            next_request_id: 1,
            login_pending: None,
        };
        let result = time::timeout(timeout, async {
            loop {
                match session.next().await? {
                    MdEvent::Connected => session.login(credentials)?,
                    MdEvent::LoggedIn => return Ok::<(), anyhow::Error>(()),
                    MdEvent::Disconnected(reason) => {
                        bail!("CTP MD disconnected during login ({reason})")
                    }
                    MdEvent::Quote(_)
                    | MdEvent::SubscriptionAck { .. }
                    | MdEvent::UnknownQuoteExchange(_) => {}
                }
            }
        })
        .await
        .context("CTP MD bootstrap timed out")
        .and_then(|login| login);
        if let Err(error) = result {
            session
                .close()
                .await
                .with_context(|| format!("CTP MD bootstrap failed: {error:#}"))?;
            return Err(error);
        }
        Ok(session)
    }

    fn login(&mut self, credentials: &CtpCredentials) -> Result<()> {
        let request_id = self.next_request_id;
        self.next_request_id = request_id
            .checked_add(1)
            .context("CTP MD request IDs exhausted")?;
        let mut request = user_login(credentials)?;
        let code = self.api.req_user_login(&mut request, request_id);
        request.Password.fill(0);
        check_send(code, "MD login")?;
        self.login_pending = Some(request_id);
        Ok(())
    }

    pub(crate) fn set_capture_raw(&self, subscriptions: RawSubscriptions) -> Result<()> {
        *self
            .capture_raw
            .write()
            .map_err(|_| anyhow::anyhow!("CTP raw subscription state is unavailable"))? =
            subscriptions;
        Ok(())
    }

    pub(crate) fn queued_callbacks(&self) -> usize {
        self.events.queued()
    }

    pub(crate) fn subscribe(&self, symbol: &str) -> Result<()> {
        check_send(self.api.subscribe_market_data(&[symbol]), "MD subscribe")
    }

    pub(crate) fn unsubscribe(&self, symbol: &str) -> Result<()> {
        check_send(
            self.api.unsubscribe_market_data(&[symbol]),
            "MD unsubscribe",
        )
    }

    pub(crate) async fn next(&mut self) -> Result<MdEvent> {
        loop {
            if let Some(event) = self.next_callback().await? {
                return Ok(event);
            }
        }
    }

    pub(crate) async fn next_callback(&mut self) -> Result<Option<MdEvent>> {
        Ok(match self.events.next().await? {
            Event::Md(event @ (MdEvent::Connected | MdEvent::Disconnected(_))) => {
                self.login_pending = None;
                Some(event)
            }
            Event::Md(event) => Some(event),
            Event::Login(response, has_login)
                if self.login_pending.is_some_and(|id| {
                    response.request_id == id
                        || (cfg!(feature = "ctp-v6_7_13") && response.request_id == 0)
                }) =>
            {
                response.check("MD login")?;
                if response.last {
                    ensure!(has_login, "CTP MD login omitted its result");
                    self.login_pending = None;
                    Some(MdEvent::LoggedIn)
                } else {
                    None
                }
            }
            Event::Subscription(subscribe, response, symbol)
                if response.last || response.error_id != 0 =>
            {
                Some(MdEvent::SubscriptionAck {
                    subscribe,
                    error_id: response.error_id,
                    symbol,
                })
            }
            Event::Error(response) => {
                response.check("MD")?;
                None
            }
            Event::Subscription(..) | Event::Login(..) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    fn distinguishes_a_missing_exchange_from_an_unknown_code() {
        assert_eq!(quote_exchange(&[0; 5]).unwrap(), None);
        assert_eq!(
            quote_exchange(&[68, 67, 69, 0]).unwrap(),
            Some(CtpExchange::Dce)
        );
        assert!(quote_exchange(&[88, 0]).is_err());
    }

    #[test]
    fn raw_market_data_keeps_native_precision_and_unavailable_fields() {
        let sdk = CThostFtdcDepthMarketDataField {
            LastPrice: f64::MAX,
            PreClosePrice: f64::NAN,
            BidPrice4: 1.234_567_890_123_456_7,
            BidVolume4: 7,
            ..Default::default()
        };
        let id = "rb2701.SHFE".parse().unwrap();
        let raw = raw_snapshot(&sdk, id, 100.into());
        assert_eq!(raw.last_price, Some(f64::MAX));
        assert_eq!(raw.prev_close_price, None);
        assert_eq!(raw.bids[3].price, Some(sdk.BidPrice4));
        assert_eq!(raw.bids[3].volume, 7);
        assert_eq!(raw.exchange_timestamp, None);
        let json = serde_json::to_string(&raw).unwrap();
        assert_eq!(serde_json::from_str::<CtpTick>(&json).unwrap(), raw);
        assert_ne!(
            CtpTick::data_type(id),
            CtpTick::data_type("bu2701.SHFE".parse().unwrap()),
        );
    }
}
