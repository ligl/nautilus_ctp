//! Native MD requests and owned callbacks.

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_common::live::dst::time;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use rust_decimal::Decimal;

use super::{
    CallbackSink, CallbackStream, FrontRelease, Response, callback_queue, check_send, sdk_decimal,
    text, user_login,
};
use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange},
    config::CtpDataClientConfig,
};

#[derive(Clone)]
pub(crate) struct QuoteSnapshot {
    pub instrument_id: String,
    pub exchange: Option<CtpExchange>,
    pub action_day: String,
    pub trading_day: String,
    pub update_time: String,
    pub update_millis: i32,
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
    pub bid_volume: i32,
    pub ask_volume: i32,
    pub last_price: Option<Decimal>,
    pub day_high: Option<Decimal>,
    pub day_low: Option<Decimal>,
    pub volume: i32,
    pub turnover: Option<Decimal>,
    pub received: UnixNanos,
}

pub(crate) enum MdEvent {
    Connected,
    Disconnected(i32),
    LoggedIn,
    SubscriptionAck { subscribe: bool, error_id: i32 },
    UnknownQuoteExchange(UnknownCtpExchange),
    Quote(QuoteSnapshot),
}

enum Event {
    Md(MdEvent),
    Login(Response, bool),
    Subscription(bool, Response),
    Error(Response),
}

struct Callbacks(CallbackSink<Event>);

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
        _: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0
            .emit(Event::Subscription(true, Response::new(info, id, last)));
    }

    fn on_rsp_unsub_market_data(
        &mut self,
        _: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0
            .emit(Event::Subscription(false, Response::new(info, id, last)));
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
            self.0.emit(Event::Md(MdEvent::Quote(QuoteSnapshot {
                received: get_atomic_clock_realtime().get_time_ns(),
                instrument_id: text(&quote.InstrumentID),
                exchange,
                action_day: text(&quote.ActionDay),
                trading_day: text(&quote.TradingDay),
                update_time: text(&quote.UpdateTime),
                update_millis: quote.UpdateMillisec,
                bid: sdk_decimal(quote.BidPrice1),
                ask: sdk_decimal(quote.AskPrice1),
                bid_volume: quote.BidVolume1,
                ask_volume: quote.AskVolume1,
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

fn quote_exchange(raw: &[i8]) -> Result<Option<CtpExchange>, UnknownCtpExchange> {
    let code = text(raw);
    if code.is_empty() {
        Ok(None)
    } else {
        code.parse().map(Some)
    }
}

pub(crate) struct MdSession {
    api: MdApi,
    _callbacks: Box<dyn MdSpi>,
    _flow: tempfile::TempDir,
    events: CallbackStream<Event>,
    next_request_id: i32,
    login_pending: Option<i32>,
    release: std::sync::Arc<FrontRelease>,
}

impl Drop for MdSession {
    fn drop(&mut self) {
        self.release.wait_for_callbacks();
        // Keep the SPI registered and its storage alive through native Release.
        self.api.release();
    }
}

impl MdSession {
    pub(crate) async fn connect(config: &CtpDataClientConfig) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-md-")
            .tempdir()?;
        let api = MdApiBuilder::new()
            .with_dynlib(&config.fronts.md_library)
            .flow_path(format!("{}/", flow.path().display()))
            .production_mode(config.fronts.production_mode)
            .build()
            .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP MD API constructor returned null"
        );
        let (sender, events) = callback_queue(1024);
        let release = sender.release.clone();
        let mut callbacks: Box<dyn MdSpi> = Box::new(Callbacks(sender));
        api.register_spi(std::ptr::from_mut(callbacks.as_mut()));
        api.register_front(&config.fronts.md_address);
        api.init();
        let mut session = Self {
            api,
            _callbacks: callbacks,
            _flow: flow,
            events,
            next_request_id: 1,
            login_pending: None,
            release,
        };
        time::timeout(config.connect_timeout, async {
            loop {
                match session.next().await? {
                    MdEvent::Connected => session.login(config)?,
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
        .context("CTP MD bootstrap timed out")??;
        Ok(session)
    }

    pub(crate) fn login(&mut self, config: &CtpDataClientConfig) -> Result<()> {
        let request_id = self.next_request_id;
        self.next_request_id = request_id
            .checked_add(1)
            .context("CTP MD request IDs exhausted")?;
        let mut request = user_login(&config.credentials)?;
        let code = self.api.req_user_login(&mut request, request_id);
        request.Password.fill(0);
        check_send(code, "MD login")?;
        self.login_pending = Some(request_id);
        Ok(())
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
            match self.events.next().await? {
                Event::Md(MdEvent::Connected) => {
                    self.login_pending = None;
                    return Ok(MdEvent::Connected);
                }
                Event::Md(MdEvent::Disconnected(reason)) => {
                    self.login_pending = None;
                    return Ok(MdEvent::Disconnected(reason));
                }
                Event::Md(event) => return Ok(event),
                Event::Login(response, has_login)
                    if self.login_pending.is_some_and(|id| {
                        response.request_id == id
                            || (cfg!(feature = "ctp-simnow") && response.request_id == 0)
                    }) =>
                {
                    response.check("MD login")?;
                    if response.last {
                        ensure!(has_login, "CTP MD login omitted its result");
                        self.login_pending = None;
                        return Ok(MdEvent::LoggedIn);
                    }
                }
                Event::Subscription(subscribe, response)
                    if response.last || response.error_id != 0 =>
                {
                    return Ok(MdEvent::SubscriptionAck {
                        subscribe,
                        error_id: response.error_id,
                    });
                }
                Event::Error(response) => response.check("MD")?,
                Event::Subscription(..) | Event::Login(..) => {}
            }
        }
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
}
