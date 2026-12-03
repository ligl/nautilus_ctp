//! Nautilus market data client for CTP.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use jiff::civil::DateTime;
use nautilus_common::{
    clients::DataClient,
    clock::Clock,
    live::{dst::time, runner::get_data_event_sender},
    messages::{
        DataEvent,
        data::{SubscribeQuotes, UnsubscribeQuotes},
    },
};
use nautilus_core::datetime::{get_timezone, try_datetime_to_unix_nanos};
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::QuoteTick,
    identifiers::{ClientId, InstrumentId, Venue},
    instruments::{FuturesContract, InstrumentAny},
    types::{Price, Quantity},
};
use nautilus_network::backoff::ExponentialBackoff;
use rust_decimal::Decimal;
use tokio::sync::watch;

use crate::{
    common::enums::CtpExchange,
    common::parse::{CtpInstrument, parse_future},
    common::reconnect::{FrontStatus, front_backoff},
    config::CtpDataClientConfig,
    ctp_api::{MdEvent, MdSession, QuoteSnapshot, query_instrument},
};

pub(crate) struct CtpDataClient {
    client_id: ClientId,
    config: CtpDataClientConfig,
    clock: Rc<RefCell<dyn Clock>>,
    connected: Arc<AtomicBool>,
    tasks: TaskGroup,
    commands: Option<watch::Sender<bool>>,
    subscription_busy: Option<watch::Receiver<bool>>,
}

impl CtpDataClient {
    pub(crate) fn new(
        client_id: ClientId,
        config: CtpDataClientConfig,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Self> {
        CtpExchange::try_from(config.instrument_id.venue)?;
        let symbol = config.instrument_id.symbol.as_str();
        ensure!(
            !symbol.is_empty() && symbol.bytes().all(|byte| byte.is_ascii_alphanumeric()),
            "Invalid CTP futures instrument code"
        );
        for front in [&config.fronts.md_address, &config.fronts.trader_address] {
            ensure!(
                front.starts_with("tcp://") && !front.as_bytes().contains(&0),
                "Invalid CTP front address"
            );
        }
        ensure!(
            !config.connect_timeout.is_zero(),
            "CTP connect timeout must be positive"
        );
        Ok(Self {
            client_id,
            config,
            clock,
            connected: Arc::new(AtomicBool::new(false)),
            tasks: TaskGroup::new(),
            commands: None,
            subscription_busy: None,
        })
    }

    fn begin_shutdown(&mut self) {
        self.connected.store(false, Ordering::Release);
        self.commands = None;
        self.subscription_busy = None;
        self.tasks.begin_shutdown();
    }

    async fn drain(&self) -> Result<()> {
        self.tasks
            .finish_shutdown(Duration::from_secs(2), Duration::from_secs(2))
            .await?;
        Ok(())
    }

    fn set_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        ensure!(
            ids == [self.config.instrument_id],
            "CTP data client only supports its configured quote instrument"
        );
        self.commands
            .as_ref()
            .context("CTP MD is not started")?
            .send(subscribe)?;
        Ok(())
    }
}

#[async_trait(?Send)]
impl DataClient for CtpDataClient {
    fn client_id(&self) -> ClientId {
        self.client_id
    }

    fn venue(&self) -> Option<Venue> {
        Some(self.config.instrument_id.venue)
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    fn dispose(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn is_disconnected(&self) -> bool {
        !self.is_connected()
    }

    async fn connect(&mut self) -> Result<()> {
        if self.is_connected() {
            return Ok(());
        }
        // The running worker owns reconnects and the latest subscription intent.
        if self
            .commands
            .as_ref()
            .is_some_and(|commands| !commands.is_closed())
        {
            return Ok(());
        }
        if !self.tasks.is_open() || self.commands.is_some() {
            self.begin_shutdown();
            self.drain().await?;
            self.tasks.start_generation()?;
        }

        let sender = get_data_event_sender();
        let row = query_instrument(&self.config).await?;
        let timestamp = self.clock.borrow().timestamp_ns();
        let product_class = char::from(row.product_class as u8).to_string();
        let instrument = parse_future(
            CtpInstrument {
                instrument_id: &row.instrument_id,
                exchange_id: row.exchange.as_str(),
                product_id: &row.product_id,
                product_class: &product_class,
                open_date: &row.open_date,
                expire_date: &row.expire_date,
                volume_multiple: row.volume_multiple,
                price_tick: row.price_tick.context("invalid CTP PriceTick")?,
            },
            timestamp,
            timestamp,
        )?;
        ensure!(
            instrument.id == self.config.instrument_id,
            "CTP instrument definition differs from the configured instrument"
        );
        log::info!("Loaded CTP futures definition: {}", instrument.id);
        let session = MdSession::connect(&self.config).await?;
        sender
            .send(DataEvent::Data(
                InstrumentAny::from(instrument.clone()).into(),
            ))
            .map_err(|_| anyhow::anyhow!("Nautilus instrument receiver closed"))?;

        let (commands, requests) = watch::channel(false);
        let (busy, subscription_busy) = watch::channel(false);
        let connected = Arc::clone(&self.connected);
        let cancellation = self.tasks.cancellation_token();
        let config = self.config.clone();
        let mut status = FrontStatus::new(self.client_id, instrument.id.venue, "ctp-md");
        self.connected.store(true, Ordering::Release);
        let result = self.tasks.spawn(async move {
            let result = tokio::select! {
                biased;
                _ = cancellation.cancelled() => Ok(()),
                result = run_md(session, requests, &instrument, &config, &connected, &sender, &mut status, busy) => result,
            };
            connected.store(false, Ordering::Release);
            status.update(false);
            if let Err(error) = result {
                log::warn!("CTP MD stopped: {error:#}");
            }
        });
        if result.is_err() {
            self.connected.store(false, Ordering::Release);
        }
        result?;
        self.commands = Some(commands);
        self.subscription_busy = Some(subscription_busy);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        // Give a live subscription a chance to acknowledge cancellation before SDK Release.
        if let (Some(commands), Some(busy)) = (&self.commands, &mut self.subscription_busy)
            && commands.send(false).is_ok()
            && time::timeout(Duration::from_secs(1), busy.wait_for(|active| !*active))
                .await
                .is_err()
        {
            log::warn!("CTP MD shutdown unsubscribe acknowledgement timed out");
        }
        self.begin_shutdown();
        self.drain().await
    }

    fn subscribe_quotes(&mut self, cmd: SubscribeQuotes) -> Result<()> {
        self.set_subscription(&cmd.instrument_ids, true)
    }

    fn unsubscribe_quotes(&mut self, cmd: &UnsubscribeQuotes) -> Result<()> {
        self.set_subscription(&cmd.instrument_ids, false)
    }
}

#[expect(clippy::too_many_arguments)]
async fn run_md(
    mut session: MdSession,
    mut requests: watch::Receiver<bool>,
    instrument: &FuturesContract,
    config: &CtpDataClientConfig,
    connected: &AtomicBool,
    sender: &nautilus_common::live::sender::EventSender<DataEvent>,
    status: &mut FrontStatus,
    busy: watch::Sender<bool>,
) -> Result<()> {
    let mut backoff = front_backoff()?;
    let mut subscription = QuoteSubscription::default();
    loop {
        status.update(true);
        let result = run_md_session(
            &mut session,
            &mut requests,
            instrument,
            config.connect_timeout,
            &mut subscription,
            sender,
            &mut backoff,
            &busy,
        )
        .await;
        connected.store(false, Ordering::Release);
        status.update(false);
        busy.send_replace(false);
        let Err(error) = result else { return Ok(()) };
        log::warn!("CTP MD session lost for {}: {error:#}", instrument.id);
        time::sleep(backoff.next_duration()).await;
        drop(session);
        loop {
            match MdSession::connect(config).await {
                Ok(new_session) => {
                    session = new_session;
                    subscription.reset_front();
                    connected.store(true, Ordering::Release);
                    log::info!("CTP MD login recovered for {}", instrument.id);
                    break;
                }
                Err(error) => {
                    log::warn!("CTP MD reconnect failed for {}: {error:#}", instrument.id);
                    time::sleep(backoff.next_duration()).await;
                }
            }
        }
    }
}

#[expect(clippy::too_many_arguments)]
async fn run_md_session(
    session: &mut MdSession,
    requests: &mut watch::Receiver<bool>,
    instrument: &FuturesContract,
    timeout: Duration,
    subscription: &mut QuoteSubscription,
    sender: &nautilus_common::live::sender::EventSender<DataEvent>,
    backoff: &mut ExponentialBackoff,
    busy: &watch::Sender<bool>,
) -> Result<()> {
    let symbol = instrument.id.symbol.as_str();
    let mut deadline = None;
    loop {
        subscription.desired = *requests.borrow_and_update();
        if let Some(subscribe) = subscription.next_change() {
            busy.send_replace(true);
            if subscribe {
                session.subscribe(symbol)?;
            } else {
                session.unsubscribe(symbol)?;
            }
            subscription.pending = Some(subscribe);
            deadline = Some(time::Instant::now() + timeout);
        }
        tokio::select! {
            biased;
            () = async {
                match deadline {
                    Some(at) => time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => anyhow::bail!("CTP MD subscription acknowledgement timed out"),
            changed = requests.changed() => if changed.is_err() { return Ok(()); },
            event = session.next() => match event? {
                MdEvent::Connected | MdEvent::LoggedIn => anyhow::bail!("CTP MD front changed"),
                MdEvent::Disconnected(reason) => anyhow::bail!("CTP MD front disconnected ({reason})"),
                MdEvent::SubscriptionAck { subscribe, error_id } => {
                    if subscription.acknowledge(subscribe, error_id)? {
                        deadline = None;
                        busy.send_replace(subscribe);
                        backoff.reset();
                        log::info!("CTP MD subscription confirmed for {}: {subscribe}", instrument.id);
                    }
                }
                MdEvent::UnknownQuoteExchange(error) => log::debug!("Skipped CTP quote: {error}"),
                MdEvent::Quote(snapshot) if subscription.desired && subscription.active => {
                    // Invalid or one-sided book snapshots cannot form a standard two-sided quote.
                    match parse_quote(&snapshot, instrument) {
                        Ok(quote) if subscription.accept_quote(&quote) => {
                            if sender.send(DataEvent::Data(quote.into())).is_err() {
                                return Ok(());
                            }
                        }
                        Ok(_) => {}
                        Err(error) => log::debug!("Skipped invalid CTP quote: {error:#}"),
                    }
                }
                MdEvent::Quote(_) => {}
            },
        }
    }
}

/// One configured instrument, with at most one MD subscription change in flight.
#[derive(Default)]
struct QuoteSubscription {
    desired: bool,
    active: bool,
    pending: Option<bool>,
    last_quote: Option<QuoteTick>,
}

impl QuoteSubscription {
    fn accept_quote(&mut self, quote: &QuoteTick) -> bool {
        if self.last_quote.is_some_and(|last| {
            quote.ts_event < last.ts_event
                || (quote.ts_event == last.ts_event
                    && quote.bid_price == last.bid_price
                    && quote.ask_price == last.ask_price
                    && quote.bid_size == last.bid_size
                    && quote.ask_size == last.ask_size)
        }) {
            return false;
        }
        self.last_quote = Some(*quote);
        true
    }

    fn reset_front(&mut self) {
        self.active = false;
        self.pending = None;
    }

    fn next_change(&self) -> Option<bool> {
        (self.pending.is_none() && self.desired != self.active).then_some(self.desired)
    }

    fn acknowledge(&mut self, subscribe: bool, error_id: i32) -> Result<bool> {
        if self.pending != Some(subscribe) {
            return Ok(false);
        }
        ensure!(
            error_id == 0,
            "CTP MD subscription change rejected ({error_id})"
        );
        self.active = subscribe;
        self.pending = None;
        Ok(true)
    }
}

fn parse_quote(row: &QuoteSnapshot, instrument: &FuturesContract) -> Result<QuoteTick> {
    let id = instrument.id;
    ensure!(
        row.instrument_id == id.symbol.as_str(),
        "CTP quote instrument mismatch"
    );
    ensure!(
        row.exchange
            .is_none_or(|exchange| Venue::from(exchange) == id.venue),
        "CTP quote exchange mismatch"
    );
    let bid = row.bid.context("missing CTP bid")?;
    let ask = row.ask.context("missing CTP ask")?;
    let tick = instrument.price_increment.as_decimal();
    ensure!(
        bid.is_sign_positive()
            && bid != Decimal::ZERO
            && ask >= bid
            && bid % tick == Decimal::ZERO
            && ask % tick == Decimal::ZERO,
        "Invalid CTP top-of-book prices"
    );
    ensure!(
        row.bid_volume > 0 && row.ask_volume > 0,
        "Invalid CTP top-of-book sizes"
    );
    ensure!(
        (0..1000).contains(&row.update_millis),
        "Invalid CTP UpdateMillisec"
    );
    let timestamp = DateTime::strptime(
        "%Y%m%d %H:%M:%S%.f",
        format!(
            "{} {}.{:03}",
            row.action_day, row.update_time, row.update_millis
        ),
    )?
    .to_zoned(get_timezone("Asia/Shanghai")?)?
    .timestamp();
    QuoteTick::new_checked(
        id,
        Price::from_decimal_dp(bid, instrument.price_precision)?,
        Price::from_decimal_dp(ask, instrument.price_precision)?,
        Quantity::from_decimal_dp(row.bid_volume.into(), instrument.size_precision)?,
        Quantity::from_decimal_dp(row.ask_volume.into(), instrument.size_precision)?,
        try_datetime_to_unix_nanos(timestamp)?,
        row.received,
    )
}

#[cfg(test)]
mod tests {
    use nautilus_core::UnixNanos;
    use rstest::rstest;
    use serde_json::Value;

    use super::*;

    fn instrument() -> FuturesContract {
        parse_future(
            CtpInstrument {
                instrument_id: "rb2701",
                exchange_id: "SHFE",
                product_id: "rb",
                product_class: "1",
                open_date: "20260116",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            0.into(),
            0.into(),
        )
        .unwrap()
    }

    fn captured_quote() -> QuoteSnapshot {
        let capture: Value =
            serde_json::from_str(include_str!("../test_data/shfe_rb2701_quote.json")).unwrap();
        let data = &capture["data"];
        let text = |field: &str| data[field].as_str().unwrap().to_owned();
        let int = |field: &str| i32::try_from(data[field].as_i64().unwrap()).unwrap();
        QuoteSnapshot {
            instrument_id: text("InstrumentID"),
            exchange: data["ExchangeID"]
                .as_str()
                .filter(|code| !code.is_empty())
                .map(str::parse)
                .transpose()
                .unwrap(),
            action_day: text("ActionDay"),
            update_time: text("UpdateTime"),
            update_millis: int("UpdateMillisec"),
            bid: text("BidPrice1").parse().ok(),
            ask: text("AskPrice1").parse().ok(),
            bid_volume: int("BidVolume1"),
            ask_volume: int("AskVolume1"),
            received: UnixNanos::from(
                capture["received_ns"]
                    .as_str()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap(),
            ),
        }
    }

    #[rstest]
    fn maps_captured_quote_using_the_loaded_definition() {
        let instrument = instrument();
        let quote = parse_quote(&captured_quote(), &instrument).unwrap();
        assert_eq!(quote.instrument_id, instrument.id);
        assert_eq!(quote.bid_price, Price::from("3073"));
        assert_eq!(quote.ask_price, Price::from("3074"));
        assert_eq!(quote.bid_size, Quantity::from(110));
        assert_eq!(quote.ask_size, Quantity::from(66));
        assert_eq!(quote.ts_init.as_u64(), 1_796_101_567_902_968_851);
        assert_eq!(quote.ts_event.as_u64(), 1_796_095_800_000_000_000);
    }

    #[rstest]
    fn rejects_a_wrong_exchange_and_a_one_sided_quote() {
        let instrument = instrument();
        let mut quote = captured_quote();
        quote.exchange = Some(CtpExchange::Dce);
        assert!(parse_quote(&quote, &instrument).is_err());
        quote.exchange = None;
        quote.ask = None;
        assert!(parse_quote(&quote, &instrument).is_err());
    }

    #[rstest]
    fn replays_subscription_intent_after_reconnect() {
        let mut subscription = QuoteSubscription {
            desired: true,
            ..Default::default()
        };
        assert_eq!(subscription.next_change(), Some(true));
        subscription.pending = Some(true);
        assert!(!subscription.acknowledge(false, 0).unwrap());
        assert!(subscription.acknowledge(true, 0).unwrap());
        assert_eq!(subscription.next_change(), None);
        subscription.reset_front();
        assert_eq!(subscription.next_change(), Some(true));
        subscription.pending = Some(true);
        subscription.desired = false;
        assert_eq!(subscription.next_change(), None);
        assert!(subscription.acknowledge(true, 0).unwrap());
        assert_eq!(subscription.next_change(), Some(false));
    }

    #[rstest]
    fn reconnect_retains_the_quote_watermark_without_losing_same_time_book_changes() {
        let mut subscription = QuoteSubscription::default();
        let first = parse_quote(&captured_quote(), &instrument()).unwrap();
        assert!(subscription.accept_quote(&first));
        subscription.reset_front();

        let mut duplicate = first;
        duplicate.ts_init = (first.ts_init.as_u64() + 1).into();
        assert!(!subscription.accept_quote(&duplicate));

        let mut stale = first;
        stale.ts_event = (first.ts_event.as_u64() - 1).into();
        assert!(!subscription.accept_quote(&stale));

        let mut changed_book = first;
        changed_book.bid_size = Quantity::from(2);
        if first.bid_size == changed_book.bid_size {
            changed_book.bid_size = Quantity::from(3);
        }
        assert!(subscription.accept_quote(&changed_book));
    }
}
