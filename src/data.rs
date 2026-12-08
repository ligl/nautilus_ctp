//! Nautilus market data client for CTP.

mod bars;
mod book;
mod egress;
mod observation;
mod periods;
pub mod replay;
mod sessions;
mod trade_snapshots;

use std::{
    cell::{OnceCell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
#[cfg(test)]
use jiff::civil::Date;
use jiff::civil::DateTime;
use nautilus_common::{
    cache::CacheView,
    clients::DataClient,
    clock::Clock,
    providers::InstrumentProvider,
    live::{dst::time, runner::get_data_event_sender},
    messages::{
        DataEvent,
        data::{
            SubscribeBars, SubscribeBookDeltas, SubscribeBookDepth, SubscribeCustomData,
            SubscribeQuotes, SubscribeTrades, UnsubscribeBars, UnsubscribeBookDeltas,
            UnsubscribeBookDepth, UnsubscribeCustomData, UnsubscribeQuotes, UnsubscribeTrades,
        },
    },
};
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
    time::get_atomic_clock_realtime,
};
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::{
        BarType, CustomData, Data, DataType, QuoteTick, custom::ensure_custom_data_json_registered,
    },
    enums::BookType,
    identifiers::{ClientId, InstrumentId, Venue},
    instruments::{FuturesContract, InstrumentAny},
    types::Price,
};
use rust_decimal::Decimal;
use tokio::sync::watch;

use crate::{
    calendar::ExchangeCalendar,
    common::enums::CtpExchange,
    common::parse::sdk_decimal,
    common::reconnect::{FrontSelection, FrontStatus, front_backoff, reset_md_backoff_after_session},
    config::{CtpDataClientConfig, CtpMarketDataMode},
    ctp_api::{
        MdEvent, MdRecoveryAction, MdSession, NativeFrontSlot,
    },
    market_data::{CTP_BOOK_LEVELS, CtpMarketDataLevel, CtpTick, RawMarketData},
    provider::{CtpInstrumentProvider, cached_future, same_market_definition},
};

use self::{
    bars::{BarPeriod, BarSeries},
    book::{BookSnapshots, ValidatedBook},
    egress::Egress,
    observation::{CounterIssue, MarketObservationState},
    trade_snapshots::{BarObservations, TradeTicks, auction_trade},
};

pub(crate) struct CtpDataClient {
    client_id: ClientId,
    config: CtpDataClientConfig,
    provider: Option<CtpInstrumentProvider>,
    cache: CacheView,
    definitions: BTreeMap<InstrumentId, FuturesContract>,
    clock: Rc<RefCell<dyn Clock>>,
    connected: Arc<AtomicBool>,
    tasks: TaskGroup,
    native_slot: NativeFrontSlot,
    commands: Option<watch::Sender<Option<SubscriptionSet>>>,
    // The host retains subscription ownership across stop/disconnect. A
    // destroyed worker cannot silently restart with empty subscription state.
    restart_requires_reset: bool,
    shutdown_ack: Option<watch::Receiver<bool>>,
    egress_correlation: Option<nautilus_core::UUID4>,
}

type SubscriptionSet = BTreeMap<InstrumentId, Subscriptions>;

// Bound recovery's wait for the actual dispatcher acknowledgement.
const EGRESS_RECOVERY_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Default)]
struct Subscriptions {
    quotes: Option<u64>,
    book_depth: Option<BookSubscription>,
    book_deltas: Option<BookSubscription>,
    trade_ticks: Option<u64>,
    raw_market_data: Option<u64>,
    bars: BTreeMap<BarType, BarSubscription>,
    next_instance: u64,
    native_instance: Option<u64>,
}

impl Subscriptions {
    fn requires_market_data(&self) -> bool {
        self.quotes.is_some()
            || self.book_depth.is_some()
            || self.book_deltas.is_some()
            || self.trade_ticks.is_some()
            || self.raw_market_data.is_some()
            || !self.bars.is_empty()
    }

    /// Daily extrema are input only to calendar-period Bar consumers.
    fn needs_day_extrema(&self, admitted: impl Fn(u64) -> bool) -> bool {
        self.bars.values().any(|bar| {
            matches!(bar.period, BarPeriod::Calendar(_)) && admitted(bar.instance)
        })
    }

    fn consumer_instances(&self) -> impl Iterator<Item = u64> + '_ {
        [self.quotes, self.trade_ticks, self.raw_market_data,
            self.book_depth.map(|book| book.instance),
            self.book_deltas.map(|book| book.instance)]
            .into_iter().flatten()
            .chain(self.bars.values().map(|bar| bar.instance))
    }

    fn allocate_instance(&mut self) -> Result<u64> {
        self.next_instance = self.next_instance.checked_add(1)
            .context("CTP subscription instances exhausted")?;
        Ok(self.next_instance)
    }

    fn update_native_intent(&mut self) -> Result<()> {
        if self.requires_market_data() {
            if self.native_instance.is_none() {
                self.native_instance = Some(self.allocate_instance()?);
            }
        } else {
            self.native_instance = None;
        }
        Ok(())
    }

    fn set_bar(&mut self, bar_type: BarType, period: BarPeriod, subscribe: bool) -> Result<()> {
        if subscribe {
            if !self.bars.contains_key(&bar_type) {
                let instance = self.allocate_instance()?;
                self.bars.insert(bar_type, BarSubscription { period, instance });
            }
        } else {
            self.bars.remove(&bar_type);
        }
        self.update_native_intent()
    }

    fn set_quotes(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.quotes = None;
        } else if self.quotes.is_none() {
            self.quotes = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    fn set_trades(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.trade_ticks = None;
        } else if self.trade_ticks.is_none() {
            self.trade_ticks = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    fn set_raw(&mut self, subscribe: bool) -> Result<()> {
        if !subscribe {
            self.raw_market_data = None;
        } else if self.raw_market_data.is_none() {
            self.raw_market_data = Some(self.allocate_instance()?);
        }
        self.update_native_intent()
    }

    fn set_book(&mut self, channel: BookChannel, depth: Option<usize>) -> Result<()> {
        let previous = match channel {
            BookChannel::Depth => self.book_depth,
            BookChannel::Deltas => self.book_deltas,
        };
        if previous.map(|book| book.depth) != depth {
            let next = match depth {
                Some(depth) => Some(BookSubscription { depth, instance: self.allocate_instance()? }),
                None => None,
            };
            match channel {
                BookChannel::Depth => self.book_depth = next,
                BookChannel::Deltas => self.book_deltas = next,
            }
        }
        self.update_native_intent()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BookSubscription {
    depth: usize,
    instance: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BarSubscription {
    period: BarPeriod,
    instance: u64,
}

#[derive(Default)]
struct MarketStreams {
    bars: BTreeMap<BarType, (BarSubscription, BarSeries)>,
    bar_observations: BarObservations,
    trade_ticks: TradeTicks,
    books: BookSnapshots,
    book_deltas: BookSnapshots,
}

#[derive(Clone, Copy)]
enum BookChannel {
    Depth,
    Deltas,
}

fn supported_book_depth(
    book_type: BookType,
    depth: Option<std::num::NonZeroUsize>,
) -> Result<usize> {
    let maximum = match book_type {
        BookType::L1_MBP => 1,
        BookType::L2_MBP => CTP_BOOK_LEVELS,
        BookType::L3_MBO => anyhow::bail!("CTP book subscriptions require market by price"),
    };
    let depth = depth.map_or(maximum, std::num::NonZeroUsize::get);
    ensure!(depth <= maximum, "CTP {book_type:?} supports at most {maximum} levels");
    Ok(depth)
}

impl CtpDataClient {
    pub(crate) fn new(
        client_id: ClientId,
        cache: CacheView,
        mut config: CtpDataClientConfig,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Self> {
        ensure!(!config.instrument_ids.is_empty(), "CTP instruments are empty");
        config.instrument_ids.sort_unstable();
        let mut wire_symbols =
            std::collections::HashSet::with_capacity(config.instrument_ids.len());
        for id in &config.instrument_ids {
            let exchange = CtpExchange::try_from(id.venue)?;
            let calendar = config.calendar.exchange(exchange)
                .with_context(|| format!("CTP calendar has no {exchange} data for {id}"))?;
            ensure!(
                calendar.timezone() == "Asia/Shanghai",
                "CTP calendar for {exchange} must use Asia/Shanghai, got {}",
                calendar.timezone()
            );
            let symbol = id.symbol.as_str();
            ensure!(
                !symbol.is_empty() && symbol.bytes().all(|byte| byte.is_ascii_alphanumeric()),
                "Invalid CTP futures instrument code"
            );
            ensure!(
                wire_symbols.insert(symbol),
                "Duplicate CTP wire symbol {symbol}; MD subscriptions have no venue argument"
            );
        }
        config.front.validate()?;
        ensure!(
            !config.connect_timeout.is_zero(),
            "CTP connect timeout must be positive"
        );
        let provider = config.instrument_query.clone()
            .map(|query| CtpInstrumentProvider::new(query, config.connect_timeout, Rc::clone(&clock)))
            .transpose()?;
        ensure_custom_data_json_registered::<CtpTick>()?;
        Ok(Self {
            client_id,
            config,
            provider,
            cache,
            definitions: BTreeMap::new(),
            clock,
            connected: Arc::new(AtomicBool::new(false)),
            tasks: TaskGroup::new(),
            native_slot: NativeFrontSlot::default(),
            commands: None,
            restart_requires_reset: false,
            shutdown_ack: None,
            egress_correlation: None,
        })
    }

    /// Resolve instrument metadata on the host, borrowing CacheView only
    /// synchronously. A cache hit is never an instruction to query Trader again.
    async fn load_definitions(
        &mut self,
    ) -> Result<(BTreeMap<InstrumentId, FuturesContract>, Vec<InstrumentId>)> {
        let (mut definitions, missing) = {
            let cache = self
                .cache
                .try_borrow()
                .context("CTP instrument cache unavailable")?;
            let mut definitions = BTreeMap::new();
            let mut missing = Vec::new();
            for &id in &self.config.instrument_ids {
                if let Some(instrument) = cache.instrument(&id) {
                    definitions.insert(id, cached_future(id, instrument)?);
                } else {
                    missing.push(id);
                }
            }
            (definitions, missing)
        };
        if missing.is_empty() {
            return Ok((definitions, missing));
        }

        let provider = self.provider.as_mut()
            .context("CTP instrument definitions require an InstrumentProvider (Trader query connection)")?;
        provider.load_ids(&missing, None).await.inspect_err(|error| {
            log::error!("CTP instrument bootstrap failed for {}: {error:#}", self.client_id);
        })?;
        for &id in &missing {
            let instrument = provider.store().find(&id)
                .with_context(|| format!("Provider did not load CTP instrument {id}"))?;
            definitions.insert(id, cached_future(id, instrument)?);
        }
        Ok((definitions, missing))
    }

    /// Recheck after asynchronous bootstrap, without writing to Core Cache.
    /// Return only definitions that still need delivery to the data engine.
    fn pending_definitions(
        &self,
        definitions: &mut BTreeMap<InstrumentId, FuturesContract>,
        missing: &[InstrumentId],
    ) -> Result<Vec<InstrumentId>> {
        let cache = self
            .cache
            .try_borrow()
            .context("CTP instrument cache unavailable")?;
        let mut pending = Vec::new();
        for (id, selected) in definitions {
            match cache.instrument(id) {
                Some(current) => {
                    let current = cached_future(*id, current)?;
                    ensure!(
                        same_market_definition(selected, &current),
                        "Conflicting CTP instrument definition for {id}"
                    );
                    // Keep authoritative host metadata, including fields not
                    // owned by the market-data adapter (e.g. margin).
                    *selected = current;
                }
                None if missing.contains(id) => pending.push(*id),
                None => anyhow::bail!("CTP cached instrument disappeared: {id}"),
            }
        }
        Ok(pending)
    }

    fn remember_discarded_intent(&mut self) {
        if self.commands.as_ref().is_some_and(|commands| {
            commands.borrow().as_ref().is_some_and(|requests| {
                requests.values().any(Subscriptions::requires_market_data)
            })
        }) {
            self.restart_requires_reset = true;
        }
    }

    fn begin_shutdown(&mut self) {
        self.remember_discarded_intent();
        self.connected.store(false, Ordering::Release);
        self.commands = None;
        self.shutdown_ack = None;
        self.tasks.begin_shutdown();
    }

    async fn drain(&mut self) -> Result<()> {
        self.tasks
            .finish_shutdown(Duration::from_secs(3), Duration::from_secs(2))
            .await?;
        egress::remove_handler(&mut self.egress_correlation)?;
        // A cancelled reconnect can drop the NativeFront before its native
        // release worker returns. Joining the MD task is not sufficient.
        let md_release = self.native_slot.wait_idle(Duration::from_secs(2)).await;
        if let Some(provider) = &self.provider {
            provider.wait_idle().await?;
        }
        md_release?;
        log::info!("CTP MD native shutdown confirmed for {}", self.client_id);
        Ok(())
    }

    fn change_subscriptions(
        &self,
        ids: &[InstrumentId],
        mut change: impl FnMut(&mut Subscriptions) -> Result<()>,
    ) -> Result<()> {
        ensure!(!ids.is_empty(), "CTP subscription has no instruments");
        let commands = self.commands.as_ref().context("CTP MD is not started")?;
        let mut requests = commands.borrow().as_ref().context("CTP MD is shutting down")?.clone();
        for id in ids {
            ensure!(
                self.config.instrument_ids.binary_search(id).is_ok(),
                "CTP instrument {id} is not configured"
            );
            change(requests.entry(*id).or_default())?;
        }
        commands.send(Some(requests))?;
        Ok(())
    }

    fn set_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, |requests| requests.set_quotes(subscribe))
    }

    fn set_trade_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, |requests| requests.set_trades(subscribe))
    }

    fn set_raw_subscription(&self, data_type: &DataType, subscribe: bool) -> Result<()> {
        let id = self
            .config
            .instrument_ids
            .iter()
            .copied()
            .find(|&id| *data_type == CtpTick::data_type(id))
            .context("Expected CtpTick for a configured CTP instrument")?;
        self.change_subscriptions(&[id], |requests| requests.set_raw(subscribe))
    }

    fn set_book_subscription(
        &self,
        ids: &[InstrumentId],
        channel: BookChannel,
        depth: Option<usize>,
    ) -> Result<()> {
        self.change_subscriptions(ids, |requests| requests.set_book(channel, depth))
    }

    fn require_exchange_calendar(&self, id: InstrumentId, period: BarPeriod) -> Result<()> {
        ensure!(self.config.market_data_mode == CtpMarketDataMode::Live,
            "CTP live bar subscriptions require live market data mode");
        let exchange = CtpExchange::try_from(id.venue)?;
        let calendar = self.config.calendar
            .exchange(exchange)
            .with_context(|| format!("CTP bar calendar has no {exchange} data"))?;
        let instrument = self
            .definitions
            .get(&id)
            .context("CTP bar instrument definition is unavailable")?;
        require_bar_calendar(instrument, calendar, period, self.clock.borrow().timestamp_ns())
    }

    fn set_bar_subscription(&self, types: &[BarType], subscribe: bool) -> Result<()> {
        ensure!(!types.is_empty(), "CTP bar subscription has no bar types");
        let commands = self.commands.as_ref().context("CTP MD is not started")?;
        let mut requests = commands.borrow().as_ref().context("CTP MD is shutting down")?.clone();
        for &bar_type in types {
            let id = bar_type.instrument_id();
            ensure!(
                self.config.instrument_ids.binary_search(&id).is_ok(),
                "CTP instrument {id} is not configured"
            );
            let period = bars::period(bar_type, id)?;
            let requests = requests.entry(id).or_default();
            if subscribe {
                self.require_exchange_calendar(id, period)?;
            }
            requests.set_bar(bar_type, period, subscribe)?;
        }
        commands.send(Some(requests))?;
        Ok(())
    }
}

fn require_market_product(instrument: &FuturesContract, calendar: &ExchangeCalendar) -> Result<()> {
    let product = instrument.underlying.as_str().to_ascii_uppercase();
    ensure!(calendar.contains_product(&product),
        "CTP calendar has no product {product} for {}", instrument.id);
    Ok(())
}

fn require_bar_calendar(
    instrument: &FuturesContract,
    calendar: &ExchangeCalendar,
    period: BarPeriod,
    timestamp: UnixNanos,
) -> Result<()> {
    let id = instrument.id;
    let wall_time = jiff::Timestamp::from_nanosecond(i128::from(timestamp.as_u64()))?;
    let date = get_timezone("Asia/Shanghai")?.to_datetime(wall_time).date();
    let product = instrument.underlying.as_str().to_ascii_uppercase();
    calendar
        .validate_coverage(&product, date, date)
        .with_context(|| format!("CTP bar calendar does not cover {id} on {date}"))?;
    if let BarPeriod::Calendar(period) = period {
        let phase = match calendar.session_at(&product, timestamp)? {
            Some(phase) => phase,
            None => calendar.next_session(&product, timestamp)?,
        };
        periods::CalendarWindow::new(period, phase.trading_day, calendar, &product, instrument)
            .with_context(|| format!("CTP calendar cannot plan the current {id} bar window"))?;
    }
    Ok(())
}

#[async_trait(?Send)]
impl DataClient for CtpDataClient {
    fn client_id(&self) -> ClientId {
        self.client_id
    }

    fn venue(&self) -> Option<Venue> {
        None
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.begin_shutdown();
        egress::remove_handler(&mut self.egress_correlation)
    }

    fn reset(&mut self) -> Result<()> {
        self.begin_shutdown();
        egress::remove_handler(&mut self.egress_correlation)?;
        // DataEngine clears its retained subscription ownership on a
        // successful client reset. Native cleanup still gates connect().
        self.restart_requires_reset = false;
        Ok(())
    }

    fn dispose(&mut self) -> Result<()> {
        self.begin_shutdown();
        egress::remove_handler(&mut self.egress_correlation)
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
        if !self.tasks.is_open() || self.commands.is_some() || self.egress_correlation.is_some() {
            self.begin_shutdown();
            self.drain().await?;
            ensure!(!self.restart_requires_reset,
                "CTP MD worker lost retained subscriptions; reset DataEngine or rebuild the node before reconnecting");
            self.tasks.start_generation()?;
        }
        ensure!(!self.restart_requires_reset,
            "CTP MD worker lost retained subscriptions; reset DataEngine or rebuild the node before reconnecting");

        self.native_slot.ensure_idle()?;
        // A cancelled startup query may still be releasing its native owner.
        // Cache hits must not bypass that independent cleanup boundary.
        if let Some(provider) = &self.provider {
            provider.wait_idle().await?;
        }
        let (mut definitions, missing) = self.load_definitions().await?;
        // Use the actual instrument definition rather than guessing a product
        // from the wire symbol. Historical test coverage is checked at source
        // time; a live client must have coverage of the current natural day.
        let live_date = if self.config.market_data_mode == CtpMarketDataMode::Live {
            let now = self.clock.borrow().timestamp_ns();
            let now = jiff::Timestamp::from_nanosecond(i128::from(now.as_u64()))?;
            Some(get_timezone("Asia/Shanghai")?.to_datetime(now).date())
        } else { None };
        for instrument in definitions.values() {
            let exchange = CtpExchange::try_from(instrument.id.venue)?;
            let calendar = self.config.calendar.exchange(exchange).context("Missing CTP exchange calendar")?;
            require_market_product(instrument, calendar)?;
            if let Some(date) = live_date {
                let product = instrument.underlying.as_str().to_ascii_uppercase();
                calendar.validate_coverage(&product, date, date)
                    .with_context(|| format!("CTP calendar does not cover {} on {date}", instrument.id))?;
            }
        }
        let sender = get_data_event_sender();
        let mut fronts = FrontSelection::new(self.config.front.addresses.len())?;
        let session = connect_md_round(
            &mut fronts, &self.config, &self.native_slot, self.client_id,
        )
        .await
        .inspect_err(|error| {
            log::error!("CTP MD bootstrap failed for {}: {error:#}", self.client_id);
        })?;
        let bootstrap = (|| -> Result<Egress> {
            let pending = self.pending_definitions(&mut definitions, &missing)?;
            session.ensure_valid()?;
            for id in pending {
                let instrument = &definitions[&id];
                sender
                    .send(DataEvent::Data(
                        InstrumentAny::from(instrument.clone()).into(),
                    ))
                    .map_err(|_| anyhow::anyhow!("Nautilus instrument receiver closed"))?;
            }
            Egress::new(sender)
        })();
        let egress = match bootstrap {
            Ok(egress) => egress,
            Err(error) => {
                session
                    .close()
                    .await
                    .with_context(|| format!("CTP MD bootstrap failed: {error:#}"))?;
                return Err(error);
            }
        };
        self.egress_correlation = Some(egress.correlation());
        self.definitions = definitions.clone();
        let (commands, requests) = watch::channel(Some(SubscriptionSet::new()));
        let (ack, shutdown_ack) = watch::channel(false);
        let connected = Arc::clone(&self.connected);
        let cancellation = self.tasks.cancellation_token();
        let config = self.config.clone();
        let native_slot = self.native_slot.clone();
        let mut status = FrontStatus::new(self.client_id, None::<Venue>, "ctp-md");
        self.connected.store(true, Ordering::Release);
        let result = self.tasks.spawn(async move {
            let result = run_md(
                session,
                fronts,
                requests,
                definitions,
                &config,
                &native_slot,
                &connected,
                egress,
                &mut status,
                ack,
                cancellation.cancelled(),
            )
            .await;
            connected.store(false, Ordering::Release);
            status.update(false);
            if let Err(error) = result {
                log::warn!("CTP MD stopped: {error:#}");
            }
        });
        if result.is_err() {
            self.begin_shutdown();
            if let Err(error) = egress::remove_handler(&mut self.egress_correlation) {
                log::warn!("CTP dispatcher registration cleanup pending: {error:#}");
            }
        }
        result?;
        self.commands = Some(commands);
        self.shutdown_ack = Some(shutdown_ack);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        // Capture the discarded intent before the terminal watch value
        // replaces it. The runtime's internal failover does not take this path.
        self.remember_discarded_intent();
        // Give a live subscription a chance to acknowledge cancellation before SDK Release.
        if let (Some(commands), Some(ack)) = (&self.commands, &mut self.shutdown_ack)
            && commands.send(None).is_ok()
            && !matches!(time::timeout(Duration::from_secs(1), ack.wait_for(|confirmed| *confirmed)).await, Ok(Ok(_)))
        {
            log::warn!("CTP MD shutdown unsubscribe was not confirmed");
        }
        self.begin_shutdown();
        self.drain().await
    }

    fn subscribe_instruments(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstruments) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstruments")
    }

    fn subscribe_instrument(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrument) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrument")
    }

    fn subscribe_mark_prices(&mut self, _cmd: nautilus_common::messages::data::SubscribeMarkPrices) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeMarkPrices")
    }

    fn subscribe_index_prices(&mut self, _cmd: nautilus_common::messages::data::SubscribeIndexPrices) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeIndexPrices")
    }

    fn subscribe_funding_rates(&mut self, _cmd: nautilus_common::messages::data::SubscribeFundingRates) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeFundingRates")
    }

    fn subscribe_instrument_status(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrumentStatus) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrumentStatus")
    }

    fn subscribe_instrument_close(&mut self, _cmd: nautilus_common::messages::data::SubscribeInstrumentClose) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeInstrumentClose")
    }

    fn subscribe_option_greeks(&mut self, _cmd: nautilus_common::messages::data::SubscribeOptionGreeks) -> Result<()> {
        anyhow::bail!("CTP does not support SubscribeOptionGreeks")
    }

    fn subscribe_quotes(&mut self, cmd: SubscribeQuotes) -> Result<()> {
        self.set_subscription(&cmd.instrument_ids, true)
    }

    fn subscribe(&mut self, cmd: SubscribeCustomData) -> Result<()> {
        self.set_raw_subscription(&cmd.data_type, true)
    }

    fn unsubscribe(&mut self, cmd: &UnsubscribeCustomData) -> Result<()> {
        self.set_raw_subscription(&cmd.data_type, false)
    }

    fn unsubscribe_quotes(&mut self, cmd: &UnsubscribeQuotes) -> Result<()> {
        self.set_subscription(&cmd.instrument_ids, false)
    }

    fn subscribe_book_depth(&mut self, cmd: SubscribeBookDepth) -> Result<()> {
        let depth = supported_book_depth(cmd.book_type, cmd.depth)?;
        self.set_book_subscription(&cmd.instrument_ids, BookChannel::Depth, Some(depth))
    }

    fn unsubscribe_book_depth(&mut self, cmd: &UnsubscribeBookDepth) -> Result<()> {
        self.set_book_subscription(&cmd.instrument_ids, BookChannel::Depth, None)
    }

    fn subscribe_book_deltas(&mut self, cmd: SubscribeBookDeltas) -> Result<()> {
        let depth = supported_book_depth(cmd.book_type, cmd.depth)?;
        self.set_book_subscription(&cmd.instrument_ids, BookChannel::Deltas, Some(depth))
    }

    fn unsubscribe_book_deltas(&mut self, cmd: &UnsubscribeBookDeltas) -> Result<()> {
        self.set_book_subscription(&cmd.instrument_ids, BookChannel::Deltas, None)
    }

    fn subscribe_trades(&mut self, cmd: SubscribeTrades) -> Result<()> {
        self.set_trade_subscription(&cmd.instrument_ids, true)
            .inspect_err(|error| log::warn!("CTP trade subscription rejected: {error:#}"))
    }

    fn unsubscribe_trades(&mut self, cmd: &UnsubscribeTrades) -> Result<()> {
        self.set_trade_subscription(&cmd.instrument_ids, false)
    }

    fn subscribe_bars(&mut self, cmd: SubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, true)
    }

    fn unsubscribe_bars(&mut self, cmd: &UnsubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, false)
    }
}

// Admission ordering is supplied by the runtime: native callbacks use a
// monotonic Instant; a historical driver can use a deterministic event ordinal.
// Native workers borrow their configured calendar. Replay clients own a
// shared calendar because DataEngine registers 'static clients.
#[derive(Clone)]
enum MarketCalendar<'a> {
    Borrowed(&'a ExchangeCalendar),
    Shared(Arc<crate::calendar::TradingCalendar>, CtpExchange),
}

impl MarketCalendar<'_> {
    fn get(&self) -> &ExchangeCalendar {
        match self {
            Self::Borrowed(calendar) => calendar,
            Self::Shared(calendar, exchange) => calendar.exchange(*exchange)
                .expect("validated exchange calendar"),
        }
    }
}

struct ActiveMarket<'a, Admission = std::time::Instant> {
    calendar: MarketCalendar<'a>,
    bar_close_policy: bars::CtpBarClosePolicy,
    instrument: FuturesContract,
    product: String,
    raw_type: DataType,
    desired: Subscriptions,
    admitted_after: BTreeMap<u64, Admission>,
    last_quote: Option<QuoteTick>,
    observation: MarketObservationState,
    streams: MarketStreams,
    calendar_error: Option<String>,
}

impl<'a, Admission: Copy + Ord> ActiveMarket<'a, Admission> {
    fn new(
        instrument: FuturesContract,
        calendar: MarketCalendar<'a>,
    ) -> Self {
        let product = instrument.underlying.as_str().to_ascii_uppercase();
        let raw_type = CtpTick::data_type(instrument.id);
        Self {
            calendar,
            bar_close_policy: bars::CtpBarClosePolicy::default(),
            instrument,
            product,
            raw_type,
            desired: Subscriptions::default(),
            admitted_after: BTreeMap::new(),
            last_quote: None,
            observation: MarketObservationState::default(),
            streams: MarketStreams::default(),
            calendar_error: None,
        }
    }

    fn configure(&mut self, desired: Subscriptions, adopted_at: Admission) {
        let current: std::collections::BTreeSet<_> = desired.consumer_instances().collect();
        self.admitted_after.retain(|instance, _| current.contains(instance));
        for instance in current {
            self.admitted_after.entry(instance).or_insert(adopted_at);
        }
        if self.desired.quotes != desired.quotes {
            self.last_quote = None;
        }
        if self.desired.trade_ticks != desired.trade_ticks {
            self.streams.trade_ticks.request_rebase();
        }
        if self.desired.book_depth != desired.book_depth {
            self.streams.books.request_snapshot();
        }
        if self.desired.book_deltas != desired.book_deltas {
            self.streams.book_deltas.request_snapshot();
        }
        self.streams
            .bars
            .retain(|bar_type, (subscription, _)| desired.bars.get(bar_type) == Some(subscription));
        for (&bar_type, &subscription) in &desired.bars {
            self.streams
                .bars
                .entry(bar_type)
                .or_insert_with(|| (subscription, BarSeries::new(bar_type, subscription.period)
                    .with_close_policy(self.bar_close_policy)));
        }
        if self.streams.bars.is_empty() {
            self.streams.bar_observations = BarObservations::default();
            self.calendar_error = None;
        }
        if !desired.requires_market_data() {
            self.observation.interrupt(CounterIssue::ContinuityLost);
        }
        self.desired = desired;
    }

    fn interrupt_streams(&mut self) {
        self.observation.interrupt(CounterIssue::ContinuityLost);
        self.last_quote = None;
        self.streams.trade_ticks.request_rebase();
        self.streams.books.request_snapshot();
        self.streams.book_deltas.request_snapshot();
        self.streams.bar_observations.interrupt();
        for (_, series) in self.streams.bars.values_mut() {
            series.interrupt();
        }
    }

    fn disconnected(&mut self) {
        self.admitted_after.clear();
        self.interrupt_streams();
    }

    fn next_deadline(&self) -> Option<u64> {
        self.streams
            .bars
            .values()
            .filter_map(|(_, series)| series.deadline())
            .min()
    }

    // The runtime chooses the eligible deadline horizon and publication time.
    // Both modes use the same BarSeries finalization and failure handling.
    fn close_due(
        &mut self,
        cutoff: UnixNanos,
        now: UnixNanos,
        mut publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        for (_, bars) in self.streams.bars.values_mut() {
            // Drain every window eligible under this same frozen cutoff.
            // An invalid/empty retired window must not block its successor,
            // and processing time must not expand the admitted FIFO horizon.
            while bars.deadline().is_some_and(|at| at <= cutoff.as_u64()) {
                match bars.close_at(cutoff, now, &self.instrument) {
                    Ok(Some(bar)) => {
                        if !publish(bar.into())? {
                            return Ok(false);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => log::warn!("Skipped invalid CTP bar: {error:#}"),
                }
            }
        }
        Ok(true)
    }
}

/// Try each eligible endpoint at most once. Only evidence of a front
/// failure advances the cursor. Local/unknown failures return to the caller
/// with the cursor unchanged; fatal failures stop the entire recovery.
async fn try_md_fronts<T, F: Future<Output = Result<T>>>(
    fronts: &mut FrontSelection,
    mut attempt: impl FnMut(usize) -> F,
    classify: impl Fn(&anyhow::Error) -> MdRecoveryAction,
) -> Result<T> {
    for remaining in (1..=fronts.count()).rev() {
        match attempt(fronts.index()).await {
            Ok(session) => return Ok(session),
            Err(error) => {
                if classify(&error) != MdRecoveryAction::TryNextFront {
                    return Err(error);
                }
                fronts.advance();
                if remaining == 1 {
                    return Err(error);
                }
            }
        }
    }
    unreachable!("validated nonempty front selection")
}

async fn connect_md_round(
    fronts: &mut FrontSelection,
    config: &CtpDataClientConfig,
    native_slot: &NativeFrontSlot,
    client_id: ClientId,
) -> Result<MdSession> {
    try_md_fronts(fronts, |index| async move {
        let started = std::time::Instant::now();
        log::info!("CTP MD front attempt for {client_id}: front_index={index}");
        let result = MdSession::connect(
            &config.front, &config.front.addresses[index], &config.credentials,
            config.connect_timeout, native_slot,
        ).await;
        let elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok((session, timing)) => {
                log::info!("CTP MD login confirmed for {client_id}: front_index={index} bootstrap_ms={elapsed_ms} front_wait_ms={} login_wait_ms={}",
                    timing.front_wait.as_millis(), timing.login_wait.as_millis());
                Ok(session)
            }
            Err(error) => {
                log::warn!("CTP MD connection failed for {client_id}: front_index={index} attempt_ms={elapsed_ms} action={:?}: {error:#}", MdRecoveryAction::for_error(&error));
                Err(error)
            }
        }
    }, MdRecoveryAction::for_error).await
}

#[expect(clippy::too_many_arguments)]
async fn run_md(
    mut session: MdSession,
    mut fronts: FrontSelection,
    mut requests: watch::Receiver<Option<SubscriptionSet>>,
    definitions: BTreeMap<InstrumentId, FuturesContract>,
    config: &CtpDataClientConfig,
    native_slot: &NativeFrontSlot,
    connected: &AtomicBool,
    mut egress: Egress,
    status: &mut FrontStatus,
    shutdown_ack: watch::Sender<bool>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let mut backoff = front_backoff()?;
    let calendar = &config.calendar;
    let client_id = status.client_id();
    let mut markets = BTreeMap::new();
    for instrument in definitions.into_values() {
        let exchange = CtpExchange::try_from(instrument.id.venue)?;
        let exchange_calendar = calendar.exchange(exchange).context("Missing CTP exchange calendar")?;
        markets.insert(
            instrument.id.symbol.to_string(),
            ActiveMarket::new(instrument, MarketCalendar::Borrowed(exchange_calendar)),
        );
    }
    tokio::pin!(shutdown);
    loop {
        status.update(true);
        // Reset only after a stable logged-in interval, including idle markets.
        // A subscription ACK alone cannot establish durable recovery.
        let session_started = std::time::Instant::now();
        let result = tokio::select! {
            biased;
            _ = &mut shutdown => Ok(()),
            result = run_md_session(
                &mut session, &mut requests, &mut markets,
                &mut egress, &shutdown_ack,
            ) => result,
        };
        let session_ended = std::time::Instant::now();
        let session_uptime = session_ended.duration_since(session_started);
        connected.store(false, Ordering::Release);
        status.update(false);
        for market in markets.values_mut() {
            market.disconnected();
        }
        let release_started = std::time::Instant::now();
        let release = session.close().await;
        let release_ms = release_started.elapsed().as_millis();
        let uptime_ms = session_uptime.as_millis();
        match &release {
            Ok(()) => log::info!("CTP MD session released for {client_id}: front_index={} uptime_ms={uptime_ms} release_ms={release_ms}", fronts.index()),
            Err(error) => log::error!("CTP MD session release failed for {client_id}: front_index={} uptime_ms={uptime_ms} release_ms={release_ms}: {error:#}", fronts.index()),
        }
        release?;
        if requests.borrow().is_none() {
            return Ok(());
        }
        let Err(error) = result else { return Ok(()) };
        let action = MdRecoveryAction::for_error(&error);
        log::warn!("CTP MD session lost for {client_id}: front_index={} uptime_ms={uptime_ms} action={action:?}: {error:#}", fronts.index());
        // At least one maximum-backoff interval without a detected session
        // failure is required before clearing accumulated reconnect pacing.
        reset_md_backoff_after_session(&mut backoff, session_uptime);
        if action == MdRecoveryAction::TryNextFront {
            fronts.advance();
        }
        // A new native generation must not overtake an unmarked tail from
        // the previous one. A stalled dispatcher is not a recoverable feed
        // until the FIFO boundary has actually been observed.
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            result = time::timeout(EGRESS_RECOVERY_DRAIN_TIMEOUT, egress.drain()) => {
                result.context("CTP dispatcher recovery drain timed out")??;
            }
        }
        if action == MdRecoveryAction::Stop {
            return Err(error);
        }
        loop {
            let delay = backoff.next_duration();
            log::info!("CTP MD reconnect backoff for {client_id}: front_index={} delay_ms={}", fronts.index(), delay.as_millis());
            tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(()),
                _ = time::sleep(delay) => {}
            }
            if requests.borrow().is_none() {
                return Ok(());
            }
            let attempt = tokio::select! {
                biased;
                _ = &mut shutdown => {
                    log::info!("CTP MD reconnect cancelled for {client_id}");
                    return Ok(());
                },
                result = connect_md_round(&mut fronts, config, native_slot, client_id) => result,
            };
            match attempt {
                Ok(new_session) => {
                    session = new_session;
                    connected.store(true, Ordering::Release);
                    log::info!("CTP MD login recovered for {client_id}: front_index={} recovery_ms={}", fronts.index(), session_ended.elapsed().as_millis());
                    break;
                }
                Err(error) => {
                    let action = MdRecoveryAction::for_error(&error);
                    if action == MdRecoveryAction::Stop {
                        return Err(error);
                    }
                    log::warn!("CTP MD reconnect failed for {client_id} ({action:?}): {error:#}");
                }
            }
        }
    }
}

async fn run_md_session(
    session: &mut MdSession,
    requests: &mut watch::Receiver<Option<SubscriptionSet>>,
    markets: &mut BTreeMap<String, ActiveMarket<'_>>,
    egress: &mut Egress,
    shutdown_ack: &watch::Sender<bool>,
) -> Result<()> {
    // MdSession owns the one in-flight native subscription and its reply.
    let mut configure = true;
    let mut closing = false;
    // Freeze the eligible deadline horizon together with the FIFO prefix.
    let mut bar_barrier: Option<(UnixNanos, usize)> = None;
    loop {
        session.ensure_valid()?;
        if configure {
            let desired = requests.borrow_and_update();
            closing = desired.is_none();
            let adopted_at = std::time::Instant::now();
            for (symbol, market) in markets.iter_mut() {
                market.configure(
                    desired.as_ref()
                        .and_then(|desired| desired.get(&market.instrument.id))
                        .cloned()
                        .unwrap_or_default(),
                    adopted_at,
                );
                if let Some(instance) = market.desired.native_instance {
                    session.subscribe(symbol, instance)?;
                } else {
                    session.unsubscribe(symbol)?;
                }
            }
            configure = false;
        }
        if closing && session.is_unsubscribed() {
            shutdown_ack.send_replace(true);
            return Ok(());
        }

        let bar_at = markets
            .values()
            .filter_map(ActiveMarket::next_deadline)
            .min();
        tokio::select! {
            biased;
            changed = requests.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                configure = true;
            }
            () = async {
                if bar_barrier.is_some() {
                    return;
                }
                match bar_at {
                    Some(at) => {
                        let now = get_atomic_clock_realtime().get_time_ns().as_u64();
                        if at > now {
                            time::sleep(Duration::from_nanos(at - now)).await;
                        }
                    }
                    None => std::future::pending().await,
                }
            }, if bar_barrier.is_none_or(|(_, remaining)| remaining == 0) => {
                // Count the bounded FIFO prefix, including reserved callback
                // copies. New callbacks cannot indefinitely extend the prefix.
                let Some((cutoff, _)) = bar_barrier.take() else {
                    let cutoff = get_atomic_clock_realtime().get_time_ns();
                    bar_barrier = Some((cutoff, session.outstanding_callbacks()));
                    continue;
                };
                session.ensure_valid()?;
                let now = get_atomic_clock_realtime().get_time_ns();
                for market in markets.values_mut() {
                    if !market.close_due(cutoff, now, |data| egress.publish(data))? {
                        return Ok(());
                    }
                }
            }
            event = session.next_callback() => {
                let event = event?;
                if let Some((_, remaining)) = bar_barrier.as_mut() {
                    *remaining = remaining.saturating_sub(1);
                }
                match event {
                    Some(MdEvent::SubscriptionAck { subscribe, error_id, symbol }) => {
                        let market = markets.get_mut(&symbol).context("CTP MD acknowledgement for unknown instrument")?;
                        if !subscribe || error_id != 0 {
                            market.interrupt_streams();
                        }
                        if error_id == 0 {
                            log::info!("CTP MD subscription confirmed for {}: {subscribe}", market.instrument.id);
                        } else {
                            log::warn!("CTP MD subscription rejected for {}: {error_id}", market.instrument.id);
                        }
                    }
                    Some(MdEvent::Quote(raw)) => {
                        if let Some(market) = markets.get_mut(&raw.sdk_instrument_id)
                            && market.desired.requires_market_data()
                        {
                            if !market.process(raw, egress)? {
                                return Ok(());
                            }
                        }
                    }
                    None => {}
                }
            },
        }
    }
}

impl ActiveMarket<'_> {
    fn process(
        &mut self,
        input: RawMarketData,
        egress: &mut Egress,
    ) -> Result<bool> {
        self.process_frame(input, |data| egress.publish(data))
    }
}

impl<Admission: Copy + Ord> ActiveMarket<'_, Admission> {
    // The caller owns callback admission order and the publication boundary.
    // Processing delay alone is not an interruption. The bounded native
    // callback queue and Egress detect actual delivery failures.
    // Market observations and projections are shared.
    fn process_frame(
        &mut self,
        mut input: RawMarketData<Admission>,
        mut publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        // A frame already being copied at adoption must not become a new
        // consumer's first frame merely because it enters the FIFO later.
        let received_at = input.received_at;
        let admitted = |instance: Option<u64>| instance.is_some_and(|id| {
            self.admitted_after.get(&id).is_some_and(|boundary| received_at > *boundary)
        });
        let instrument = &self.instrument;
        let publish_raw = admitted(self.desired.raw_market_data);
        let needs_book = admitted(self.desired.quotes)
            || admitted(self.desired.book_depth.map(|book| book.instance))
            || admitted(self.desired.book_deltas.map(|book| book.instance));
        let needs_bar = !self.streams.bars.is_empty();
        let needs_trade = admitted(self.desired.trade_ticks) || needs_bar;
        let needs_day_extrema = self.desired.needs_day_extrema(|instance| admitted(Some(instance)));
        let raw = match QuoteSnapshot::from_raw(
            &mut input, instrument.id, publish_raw, needs_book, needs_trade, needs_day_extrema,
        ) {
            Ok(raw) => raw,
            Err(error) => {
                self.interrupt_streams();
                log::debug!("Skipped invalid CTP snapshot identity: {error:#}");
                return Ok(true);
            }
        };
        let timed = TimedSnapshot::new(&raw, instrument);
        if publish_raw {
            let timestamp = timed.as_ref().ok().map(|snapshot| snapshot.timestamp);
            let custom = input.into_tick(instrument.id, timestamp);
            let event = CustomData::new(Arc::new(custom), self.raw_type.clone());
            if !publish(Data::Custom(event))? {
                return Ok(false);
            }
        }
        let snapshot = match timed {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.interrupt_streams();
                log::debug!("Skipped invalid CTP snapshot: {error:#}");
                return Ok(true);
            }
        };
        // A valid market-time coordinate is common to all standard data.
        // Raw diagnostics retain the original facts, including rejected time.
        // Validate before committing either the watermark or any projection.
        let observed = match self.observation.observe(
            &snapshot, instrument, (self.calendar.get(), self.product.as_str()),
        ) {
            Ok(Some(observed)) => observed,
            Ok(None) => {
                log::debug!("Skipped old or out-of-lifetime CTP snapshot for {}", instrument.id);
                return Ok(true);
            }
            Err(error) => {
                let message = format!("{error:#}");
                if self.calendar_error.as_ref() != Some(&message) {
                    log::warn!("Skipped CTP standard data for {}: {message}", instrument.id);
                    self.calendar_error = Some(message);
                } else {
                    log::debug!("Skipped invalid CTP time domain: {message}; source={}, receipt={}", snapshot.timestamp, raw.received);
                }
                // The observation retains the more specific counter error.
                // Never bridge an untrusted time interval or publish its book.
                self.interrupt_streams();
                return Ok(true);
            }
        };
        // Maintain the common observation even with only Raw or Quote demand.
        // Independent field failures retain their existing projection policies.
        let MarketStreams {
            bars,
            bar_observations,
            trade_ticks,
            books,
            book_deltas,
        } = &mut self.streams;
        if bars.is_empty() {
            self.calendar_error = None;
        }
        let calendar = self.calendar.get();
        let calendar_context = (calendar, self.product.as_str());
        if observed.current.is_none() {
            bar_observations.interrupt();
            for (_, series) in bars.values_mut() {
                series.interrupt();
            }
        }
        let auction = if needs_trade {
            auction_trade(&snapshot, observed, instrument, calendar_context)
        } else {
            None
        };
        // Normalize the complete source book once, then project the requested
        // views. A malformed deeper level cannot silently become a new best.
        if needs_book {
            match ValidatedBook::new(&snapshot, instrument) {
                Ok(book) => {
                    // Quote precedes TradeTick, preserving existing publication order.
                    if admitted(self.desired.quotes) {
                        match book.quote(&snapshot, instrument) {
                            Ok(Some(quote)) if accept_quote(&mut self.last_quote, &quote) => {
                                if !publish(quote.into())? {
                                    return Ok(false);
                                }
                            }
                            Ok(None) => self.last_quote = None,
                            Ok(Some(_)) => {}
                            Err(error) => log::debug!("Skipped invalid CTP quote: {error:#}"),
                        }
                    }
                    if let Some(subscription) = self.desired.book_depth.filter(|book| admitted(Some(book.instance))) {
                        match book.depth(&snapshot, instrument, subscription.depth) {
                            Ok(book) if books.accept(&book) => {
                                if !publish(book.into())? {
                                    return Ok(false);
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                books.request_snapshot();
                                log::debug!("Skipped invalid CTP book depth: {error:#}");
                            }
                        }
                    }
                    if let Some(subscription) = self.desired.book_deltas.filter(|book| admitted(Some(book.instance))) {
                        match book.depth(&snapshot, instrument, subscription.depth) {
                            Ok(book) => {
                                if let Some(deltas) = book_deltas.deltas(&book)
                                    && !publish(deltas.into())?
                                {
                                    return Ok(false);
                                }
                            }
                            Err(error) => {
                                book_deltas.request_snapshot();
                                log::debug!("Skipped invalid CTP book snapshot for deltas: {error:#}");
                            }
                        }
                    }
                }
                Err(error) => {
                    // Do not clear the downstream book with an untrusted frame.
                    // Its next valid input must rebuild, not claim continuity.
                    self.last_quote = None;
                    books.request_snapshot();
                    book_deltas.request_snapshot();
                    log::debug!("Skipped invalid CTP book for {}: {error:#}", instrument.id);
                }
            }
        }
        if admitted(self.desired.trade_ticks) {
            let tick = trade_ticks.consume(&snapshot, observed, auction, instrument);
            match tick {
                Ok(Some(tick)) => {
                    if !publish(tick.into())? {
                        return Ok(false);
                    }
                }
                Ok(None) => {}
                Err(error) => log::debug!("Skipped invalid CTP trade tick: {error:#}"),
            }
        }
        if !bars.is_empty() {
            let product = self.product.as_str();
            match bar_observations.consume(&snapshot, observed, auction, instrument, calendar, product) {
                Ok(observation) => {
                    let mut covered = observation.is_some();
                    let mut planning_error = None;
                    for (subscription, series) in bars.values_mut() {
                        if !admitted(Some(subscription.instance)) {
                            covered = false;
                            continue;
                        }
                        let accepted = series.admit_source(observed, observation);
                        if let Some(observation) = accepted
                            && let Some(plan) = bar_observations.plan()
                        {
                            if let Err(error) = series.ingest_planned(
                                observation, plan, calendar, product, instrument,
                            ) {
                                if planning_error.is_none() {
                                    planning_error = Some(format!("{error:#}"));
                                }
                                covered = false;
                            }
                            covered &= series.has_planned_window(observation.session.trading_day);
                        }
                    }
                    if observation.is_some() {
                        if let Some(message) = planning_error {
                            if self.calendar_error.as_ref() != Some(&message) {
                                log::warn!("Skipped CTP bar window for {}: {message}", instrument.id);
                            }
                            self.calendar_error = Some(message);
                        } else if covered {
                            self.calendar_error = None;
                        }
                    }
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if self.calendar_error.as_ref() != Some(&message) {
                        log::warn!("Skipped CTP bar observation for {}: {message}", instrument.id);
                        self.calendar_error = Some(message);
                    }
                }
            }
        }
        Ok(true)
    }
}

/// Quote publication watermark, independent of native subscription state.
fn accept_quote(last_quote: &mut Option<QuoteTick>, quote: &QuoteTick) -> bool {
    if last_quote.as_ref().is_some_and(|last| {
        quote.ts_event < last.ts_event
            || (quote.ts_event == last.ts_event
                && quote.bid_price == last.bid_price
                && quote.ask_price == last.ask_price
                && quote.bid_size == last.bid_size
                && quote.ask_size == last.ask_size)
    }) {
        return false;
    }
    *last_quote = Some(*quote);
    true
}

#[derive(Clone, Copy, Default)]
struct BookLevel {
    pub price: Option<Decimal>,
    pub volume: i32,
}

impl BookLevel {
    fn from_raw(level: CtpMarketDataLevel) -> Self {
        Self {
            price: if level.volume == 0 {
                None
            } else {
                level.price.and_then(sdk_decimal)
            },
            volume: level.volume,
        }
    }
}

#[derive(Clone)]
struct QuoteSnapshot {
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
}

// Short-lived normalized input for the instrument worker. The callback
// queue owns only RawMarketData; the counter has one independent owner.
// The normalized fields are not retained as another raw market cache.
impl QuoteSnapshot {
    fn from_raw<Receipt>(
        raw: &mut RawMarketData<Receipt>,
        id: InstrumentId,
        preserve_raw: bool,
        needs_book: bool,
        needs_trade: bool,
        needs_day_extrema: bool,
    ) -> Result<Self> {
        let exchange = raw.exchange()?;
        ensure!(
            raw.sdk_instrument_id == id.symbol.as_str(),
            "CTP quote instrument mismatch"
        );
        ensure!(
            exchange.is_none_or(|exchange| Venue::from(exchange) == id.venue),
            "CTP quote exchange mismatch"
        );
        // Raw delivery needs the original strings. Otherwise move their
        // allocations from the owned callback input instead of copying them.
        let text = |field: &mut String| {
            if preserve_raw { field.clone() } else { std::mem::take(field) }
        };
        Ok(Self {
            instrument_id: text(&mut raw.sdk_instrument_id),
            exchange,
            action_day: text(&mut raw.action_day),
            trading_day: text(&mut raw.trading_day),
            update_time: text(&mut raw.update_time),
            update_millis: raw.update_millis,
            bids: if needs_book { raw.bids.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            asks: if needs_book { raw.asks.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            last_price: if needs_trade { raw.last_price.and_then(sdk_decimal) } else { None },
            day_high: if needs_day_extrema { raw.highest_price.and_then(sdk_decimal) } else { None },
            day_low: if needs_day_extrema { raw.lowest_price.and_then(sdk_decimal) } else { None },
            volume: raw.volume,
            turnover: raw.turnover.and_then(sdk_decimal),
            received: raw.ts_init,
        })
    }
}

fn check_instrument(row: &QuoteSnapshot, id: InstrumentId) -> Result<()> {
    ensure!(
        row.instrument_id == id.symbol.as_str(),
        "CTP quote instrument mismatch"
    );
    ensure!(
        row.exchange
            .is_none_or(|exchange| Venue::from(exchange) == id.venue),
        "CTP quote exchange mismatch"
    );
    Ok(())
}

struct TimedSnapshot<'a> {
    raw: &'a QuoteSnapshot,
    instrument: &'a FuturesContract,
    local: DateTime,
    timestamp: UnixNanos,
    // At most one validation for this frame, including an unavailable price.
    // This is not a carried reference price or a cross-frame cache.
    last_price: OnceCell<Option<Price>>,
}

impl<'a> TimedSnapshot<'a> {
    fn new(raw: &'a QuoteSnapshot, instrument: &'a FuturesContract) -> Result<Self> {
        check_instrument(raw, instrument.id)?;
        let local = snapshot_datetime(raw)?;
        let timestamp = snapshot_timestamp(local)?;
        Ok(Self {
            raw,
            instrument,
            local,
            timestamp,
            last_price: OnceCell::new(),
        })
    }

    fn trade_price(&self) -> Option<Price> {
        *self.last_price.get_or_init(|| validated_price(self.raw.last_price, self.instrument))
    }
}

/// Common positive, on-grid CTP futures price contract. Missing and invalid
/// prices remain unavailable, independent of the consumer of this field.
fn validated_price(value: Option<Decimal>, instrument: &FuturesContract) -> Option<Price> {
    let price = value?;
    let tick = instrument.price_increment.as_decimal();
    if price <= Decimal::ZERO || tick <= Decimal::ZERO || price.checked_rem(tick)? != Decimal::ZERO {
        return None;
    }
    Price::from_decimal_dp(price, instrument.price_precision).ok()
}

#[cfg(test)]
fn parse_quote(row: &QuoteSnapshot, instrument: &FuturesContract) -> Result<QuoteTick> {
    let snapshot = TimedSnapshot::new(row, instrument)?;
    ValidatedBook::new(&snapshot, instrument)?
        .quote(&snapshot, instrument)?
        .context("CTP quote requires both valid sides")
}

fn snapshot_datetime(row: &QuoteSnapshot) -> Result<DateTime> {
    ensure!(
        (0..1000).contains(&row.update_millis),
        "Invalid CTP UpdateMillisec"
    );
    Ok(DateTime::strptime(
        "%Y%m%d %H:%M:%S%.f",
        format!(
            "{} {}.{:03}",
            row.action_day, row.update_time, row.update_millis
        ),
    )?)
}

fn snapshot_timestamp(local: DateTime) -> Result<UnixNanos> {
    let timezone = get_timezone("Asia/Shanghai")?;
    try_datetime_to_unix_nanos(timezone.to_ambiguous_timestamp(local).unambiguous()?)
}

#[cfg(test)]
mod tests {
    use nautilus_core::UnixNanos;
    use rstest::rstest;
    use serde_json::Value;

    use super::*;

    fn scripted_recovery_action(error: &anyhow::Error) -> MdRecoveryAction {
        use std::io::ErrorKind;
        match error.downcast_ref::<std::io::Error>().unwrap().kind() {
            ErrorKind::ConnectionRefused => MdRecoveryAction::TryNextFront,
            ErrorKind::PermissionDenied => MdRecoveryAction::Stop,
            _ => MdRecoveryAction::RetryCurrent,
        }
    }

    #[tokio::test]
    async fn md_front_sweep_is_bounded_sticky_and_wraps() {
        use std::{future::ready, io::ErrorKind};
        let mut fronts = FrontSelection::new(3).unwrap();
        let mut visited = Vec::new();
        let session = try_md_fronts(&mut fronts, |index| {
            visited.push(index);
            ready(if index == 1 { Ok(index) } else { Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()) })
        }, scripted_recovery_action).await.unwrap();
        assert_eq!(session, 1);
        assert_eq!(visited, [0, 1]);
        assert_eq!(fronts.index(), 1);

        // Active endpoint fails: start from its successor, not the primary.
        fronts.advance();
        visited.clear();
        let result = try_md_fronts::<(), _>(&mut fronts, |index| {
            visited.push(index);
            ready(Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()))
        }, scripted_recovery_action).await;
        assert!(result.is_err());
        assert_eq!(visited, [2, 0, 1]);
        assert_eq!(fronts.index(), 2);
    }

    #[tokio::test]
    async fn md_front_sweep_does_not_rotate_on_local_or_fatal_failure() {
        use std::{future::ready, io::ErrorKind};
        for kind in [ErrorKind::Other, ErrorKind::PermissionDenied] {
            let mut fronts = FrontSelection::new(3).unwrap();
            fronts.advance();
            let mut visited = Vec::new();
            let result = try_md_fronts::<(), _>(&mut fronts, |index| {
                visited.push(index);
                ready(Err(std::io::Error::from(kind).into()))
            }, scripted_recovery_action).await;
            assert!(result.is_err());
            assert_eq!(visited, [1]);
            assert_eq!(fronts.index(), 1);
        }
        let mut fronts = FrontSelection::new(1).unwrap();
        let mut visited = Vec::new();
        assert!(try_md_fronts::<(), _>(&mut fronts, |index| {
            visited.push(index);
            ready(Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()))
        }, scripted_recovery_action).await.is_err());
        assert_eq!(visited, [0]);
        assert_eq!(fronts.index(), 0);
        assert!(FrontSelection::new(0).is_err());
    }

    use nautilus_model::types::Quantity;
    use crate::{calendar::TradingCalendar, common::parse::{CtpInstrument, parse_future},
        provider::validate_definition};

    fn test_calendar() -> TradingCalendar {
        TradingCalendar::load(std::path::Path::new("test_data/trading-calendar")).unwrap()
    }

    fn instrument() -> FuturesContract {
        shfe_test_instrument("rb2701")
    }

    fn shfe_test_instrument(symbol: &str) -> FuturesContract {
        parse_future(
            CtpInstrument {
                instrument_id: symbol,
                exchange_id: "SHFE",
                product_id: symbol.trim_end_matches(|c: char| c.is_ascii_digit()),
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

    #[tokio::test]
    async fn existing_host_instrument_needs_no_trader_and_is_not_republished() {
        use nautilus_common::{cache::Cache, clock::VirtualClock};

        let host = Rc::new(RefCell::new(Cache::default()));
        let future = instrument();
        let id = future.id;
        host.borrow_mut().add_instrument(future.into()).unwrap();
        let mut config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(),
                user_id: "test".into(),
                password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![id],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
        };
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let mut client = CtpDataClient::new(
            ClientId::from("CTP"),
            CacheView::new(host.clone()),
            config.clone(),
            clock.clone(),
        )
        .unwrap();
        let (mut definitions, missing) = client.load_definitions().await.unwrap();
        assert!(missing.is_empty());
        assert_eq!(definitions.len(), 1);
        assert!(client.pending_definitions(&mut definitions, &missing).unwrap().is_empty());

        // A definition that differs in its market facts cannot replace the
        // host definition, even when the instrument ID compares equal.
        definitions.get_mut(&id).unwrap().multiplier = Quantity::from(20);
        assert!(client.pending_definitions(&mut definitions, &missing).is_err());

        config.instrument_query = Some(crate::config::CtpTraderConfig {
            front: crate::config::CtpFrontConfig {
                library: "must-not-load-trader-sdk".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: config.credentials.clone(),
            authentication: None,
        });
        let mut client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host.clone()),
            config.clone(), clock.clone()).unwrap();
        let (_, missing) = client.load_definitions().await.unwrap();
        assert!(missing.is_empty());
        assert!(client.provider.as_ref().unwrap().store().is_empty());
        config.instrument_query = None;
        config.instrument_ids.push("hc2701.SHFE".parse().unwrap());
        let mut client = CtpDataClient::new(
            ClientId::from("CTP"),
            CacheView::new(host),
            config,
            clock,
        )
        .unwrap();
        let error = client.load_definitions().await.unwrap_err();
        assert!(error.to_string().contains("instrument definitions require an InstrumentProvider"));
    }

    #[test]
    fn mixed_instrument_bootstrap_rechecks_cache_before_publication() {
        use nautilus_common::{cache::Cache, clock::VirtualClock};

        let host = Rc::new(RefCell::new(Cache::default()));
        let rb = instrument();
        let hc = shfe_test_instrument("hc2701");
        let rb_id = rb.id;
        let hc_id = hc.id;
        host.borrow_mut().add_instrument(rb.clone().into()).unwrap();
        let config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(),
                user_id: "test".into(),
                password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![rb_id, hc_id],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
        };
        let client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host.clone()),
            config, Rc::new(RefCell::new(VirtualClock::new()))).unwrap();

        // Model the selection after the missing HC definition has been loaded.
        // The provider is not allowed to write into the host cache.
        let selected = BTreeMap::from([(rb_id, rb.clone()), (hc_id, hc.clone())]);
        let missing = [hc_id];
        let mut definitions = selected.clone();
        assert_eq!(client.pending_definitions(&mut definitions, &missing).unwrap(), [hc_id]);
        assert!(host.borrow().instrument(&hc_id).is_none());

        // Another source may publish HC while the native query or MD login
        // is in flight. Preserve the authoritative host metadata and don't
        // publish a duplicate when market facts agree.
        let mut authoritative = hc.clone();
        authoritative.ts_init = 123.into();
        host.borrow_mut().add_instrument(authoritative.into()).unwrap();
        let mut definitions = selected.clone();
        assert!(client.pending_definitions(&mut definitions, &missing).unwrap().is_empty());
        assert_eq!(definitions[&hc_id].ts_init.as_u64(), 123);

        // Same ID but conflicting multiplier must fail before publication.
        let mut conflict = selected;
        conflict.get_mut(&hc_id).unwrap().multiplier = Quantity::from(20);
        assert!(client.pending_definitions(&mut conflict, &missing).unwrap_err()
            .to_string().contains("Conflicting CTP instrument definition"));
        let cache = host.borrow();
        let current = cached_future(hc_id, cache.instrument(&hc_id).unwrap()).unwrap();
        assert_eq!(current.multiplier, hc.multiplier);
        assert_eq!(current.ts_init.as_u64(), 123);
    }

    #[test]
    fn market_calendar_requires_the_actual_instrument_product() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        assert!(require_market_product(&instrument(), exchange).is_ok());
        assert!(require_market_product(&shfe_test_instrument("ag2701"), exchange).is_err());
    }

    #[tokio::test]
    async fn live_client_rejects_unknown_product_and_uncovered_date_before_native_connect() {
        use nautilus_common::{cache::Cache, clock::VirtualClock};

        for (symbol, day, expected) in [
            ("ag2701", "20261008", "no product AG"),
            ("rb2701", "20261130", "does not cover"),
        ] {
            let instrument = shfe_test_instrument(symbol);
            let id = instrument.id;
            let host = Rc::new(RefCell::new(Cache::default()));
            host.borrow_mut().add_instrument(instrument.into()).unwrap();
            let mut clock = VirtualClock::new();
            clock.advance_time(trade_snapshot(day, day, "09:00:00", 0, 3100).received, true);
            let config = CtpDataClientConfig {
                front: crate::config::CtpFrontConfig {
                    library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: crate::config::CtpCredentials {
                    broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
                },
                instrument_query: None,
                instrument_ids: vec![id],
                connect_timeout: Duration::from_secs(1),
                market_data_mode: CtpMarketDataMode::Live,
                calendar: Arc::new(test_calendar()),
            };
            let mut client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host), config,
                Rc::new(RefCell::new(clock))).unwrap();
            let error = client.connect().await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
            assert!(!client.is_connected());
        }
    }

    #[test]
    fn replay_client_rejects_unknown_product_at_construction() {
        let clock = Rc::new(RefCell::new(nautilus_common::clock::VirtualClock::new()));
        let result = replay::CtpReplayDataClient::new(ClientId::from("CTP"),
            vec![shfe_test_instrument("ag2701")], Arc::new(test_calendar()), clock);
        assert!(result.err().unwrap().to_string().contains("no product AG"));
    }

    #[test]
    fn cached_definition_must_match_ctp_market_facts() {
        let mut future = instrument();
        let id = future.id;
        validate_definition(id, &future).unwrap();
        future.lot_size = Quantity::from(2);
        assert!(validate_definition(id, &future).is_err());
        future.lot_size = Quantity::from(1);
        future.raw_symbol = nautilus_model::identifiers::Symbol::new_checked("other").unwrap();
        assert!(validate_definition(id, &future).is_err());
    }

    fn raw_input() -> RawMarketData {
        raw_input_at(std::time::Instant::now())
    }

    fn raw_input_at<Receipt>(received_at: Receipt) -> RawMarketData<Receipt> {
        RawMarketData {
            sdk_instrument_id: "rb2701".into(),
            exchange_id: "SHFE".into(),
            exchange_instrument_id: String::new(),
            trading_day: "20261130".into(),
            action_day: "20261130".into(),
            update_time: "09:00:00".into(),
            update_millis: 500,
            last_price: Some(3100.0),
            prev_settlement_price: None,
            prev_close_price: None,
            prev_open_interest: None,
            open_price: None,
            highest_price: None,
            lowest_price: None,
            volume: 42,
            turnover: Some(1_302_000.0),
            open_interest: None,
            close_price: None,
            settlement_price: None,
            upper_limit_price: None,
            lower_limit_price: None,
            prev_delta: None,
            curr_delta: None,
            bids: [CtpMarketDataLevel { price: Some(f64::MAX), volume: 5 }; CTP_BOOK_LEVELS],
            asks: [CtpMarketDataLevel { price: None, volume: 0 }; CTP_BOOK_LEVELS],
            average_price: None,
            banding_upper_price: None,
            banding_lower_price: None,
            ts_init: 100.into(),
            received_at,
        }
    }

    #[test]
    fn raw_input_resolves_identity_before_projection() {
        let id = instrument().id;
        let mut raw = raw_input();
        assert!(QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).is_ok());
        raw.exchange_id.clear();
        assert!(QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).is_ok());
        raw.exchange_id = "DCE".into();
        assert!(QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).is_err());
        raw.exchange_id = "X".into();
        assert!(QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).is_err());
        raw.exchange_id = "SHFE".into();
        raw.sdk_instrument_id = "cu2701".into();
        assert!(QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).is_err());
    }

    #[test]
    fn normalization_moves_owned_labels_and_skips_unused_price_fields() {
        let id = instrument().id;
        let mut raw = raw_input();
        let label = raw.trading_day.as_ptr();
        let normalized = QuoteSnapshot::from_raw(&mut raw, id, false, false, false, false).unwrap();
        assert_eq!(normalized.trading_day.as_ptr(), label);
        assert!(raw.trading_day.is_empty());
        assert_eq!(normalized.volume, 42);
        assert_eq!(normalized.turnover, Some(Decimal::from(1_302_000)));
        assert!(normalized.last_price.is_none());
        assert!(normalized.bids.iter().all(|level| level.volume == 0));

        let mut raw = raw_input();
        let normalized = QuoteSnapshot::from_raw(&mut raw, id, true, false, true, false).unwrap();
        assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
        assert_eq!(raw.trading_day, "20261130");
        assert_eq!(raw.bids[0].price, Some(f64::MAX));
        assert_eq!(raw.bids[0].volume, 5);
    }

    #[rstest]
    #[case("1-MINUTE", true, false)]
    #[case("30-MINUTE", true, false)]
    #[case("1-HOUR", true, false)]
    #[case("1-DAY", false, false)]
    #[case("1-DAY", true, true)]
    #[case("1-WEEK", true, true)]
    fn only_admitted_calendar_bars_need_daily_extrema(
        #[case] period: &str,
        #[case] admit: bool,
        #[case] expected: bool,
    ) {
        let instrument = instrument();
        let id = instrument.id;
        let mut desired = Subscriptions::default();
        let intraday = test_bar_type(id, "5-MINUTE");
        desired.bars.insert(intraday, BarSubscription {
            period: bars::period(intraday, id).unwrap(), instance: 1,
        });
        let kind = test_bar_type(id, period);
        desired.bars.insert(kind, BarSubscription {
            period: bars::period(kind, id).unwrap(), instance: 2,
        });
        let needs_day_extrema = desired.needs_day_extrema(|instance| instance == 1 || admit);
        assert_eq!(needs_day_extrema, expected);
        let mut raw = raw_input();
        raw.highest_price = Some(3200.0);
        raw.lowest_price = Some(3000.0);
        let normalized = QuoteSnapshot::from_raw(&mut raw, id, true, false, true, needs_day_extrema).unwrap();
        assert_eq!(normalized.day_high, expected.then_some(Decimal::from(3200)));
        assert_eq!(normalized.day_low, expected.then_some(Decimal::from(3000)));
        // The raw subscriber and the instrument-wide counter retain their
        // independent facts, irrespective of which Bar periods are admitted.
        assert_eq!(raw.highest_price, Some(3200.0));
        assert_eq!(raw.lowest_price, Some(3000.0));
        assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
        assert_eq!(normalized.volume, 42);
        assert_eq!(normalized.turnover, Some(Decimal::from(1_302_000)));
    }

    #[test]
    fn last_price_validation_is_lazy_and_local_to_each_timed_snapshot() {
        let instrument = instrument();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        let first = row("09:00:00", 1, 100);
        let valid = TimedSnapshot::new(&first, &instrument).unwrap();
        assert!(valid.last_price.get().is_none());
        assert_eq!(valid.trade_price(), Some(Price::from("100")));
        assert_eq!(valid.last_price.get(), Some(&Some(Price::from("100"))));
        assert_eq!(valid.trade_price(), Some(Price::from("100")));

        let mut invalid_row = row("09:00:01", 2, 100);
        invalid_row.last_price = Some(Decimal::new(1005, 1));
        let invalid = TimedSnapshot::new(&invalid_row, &instrument).unwrap();
        assert!(invalid.last_price.get().is_none());
        assert_eq!(invalid.trade_price(), None);
        assert_eq!(invalid.last_price.get(), Some(&None));
        assert_eq!(invalid.trade_price(), None);
        assert_eq!(valid.trade_price(), Some(Price::from("100")));

        let next = row("09:00:02", 3, 102);
        let next = TimedSnapshot::new(&next, &instrument).unwrap();
        assert!(next.last_price.get().is_none());
        assert_eq!(next.trade_price(), Some(Price::from("102")));
    }

    #[test]
    fn raw_input_preserves_public_fields_and_independent_time_validity() {
        let instrument = instrument();
        let id = instrument.id;
        let mut raw = raw_input();
        let normalized = QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).unwrap();
        assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
        assert_eq!(normalized.volume, 42);
        assert_eq!(normalized.bids[0].price, None);
        assert_eq!(normalized.bids[0].volume, 5);
        let timestamp = TimedSnapshot::new(&normalized, &instrument).unwrap().timestamp;
        assert_eq!(raw.ts_init, UnixNanos::from(100));
        raw.update_millis = 1000;
        let invalid = QuoteSnapshot::from_raw(&mut raw, id, true, true, true, true).unwrap();
        assert!(TimedSnapshot::new(&invalid, &instrument).is_err());
        let tick = raw.into_tick(id, None);
        assert_eq!(tick.instrument_id, id);
        assert_eq!(tick.exchange_timestamp, None);
        assert_eq!(tick.bids[0].price, Some(f64::MAX));
        assert_eq!(tick.bids[0].volume, 5);
        assert_eq!(tick.update_millis, 1000);
        assert_eq!(tick.last_price, Some(3100.0));
        assert_ne!(timestamp, tick.ts_init);
    }

    fn captured_quote() -> QuoteSnapshot {
        let capture: Value =
            serde_json::from_str(include_str!("../test_data/shfe_rb2701_quote.json")).unwrap();
        let data = &capture["data"];
        let text = |field: &str| data[field].as_str().unwrap().to_owned();
        let int = |field: &str| i32::try_from(data[field].as_i64().unwrap()).unwrap();
        let mut bids = [BookLevel::default(); CTP_BOOK_LEVELS];
        let mut asks = bids;
        bids[0] = BookLevel {
            price: text("BidPrice1").parse().ok(),
            volume: int("BidVolume1"),
        };
        asks[0] = BookLevel {
            price: text("AskPrice1").parse().ok(),
            volume: int("AskVolume1"),
        };
        QuoteSnapshot {
            instrument_id: text("InstrumentID"),
            exchange: data["ExchangeID"]
                .as_str()
                .filter(|code| !code.is_empty())
                .map(str::parse)
                .transpose()
                .unwrap(),
            action_day: text("ActionDay"),
            trading_day: String::new(),
            update_time: text("UpdateTime"),
            update_millis: int("UpdateMillisec"),
            bids,
            asks,
            last_price: None,
            day_high: None,
            day_low: None,
            volume: 0,
            turnover: None,
            received: UnixNanos::from(
                capture["received_ns"]
                    .as_str()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap(),
            ),
        }
    }

    fn trade_snapshot(
        action_day: &str,
        trading_day: &str,
        time: &str,
        volume: i32,
        price: i32,
    ) -> QuoteSnapshot {
        let mut row = captured_quote();
        row.action_day = action_day.into();
        row.trading_day = trading_day.into();
        row.update_time = time.into();
        row.update_millis = 0;
        row.volume = volume;
        row.last_price = Some(price.into());
        row.received = snapshot_timestamp(snapshot_datetime(&row).unwrap()).unwrap();
        row
    }

    fn test_bar_type(id: InstrumentId, period: &str) -> BarType {
        format!("{id}-{period}-LAST-EXTERNAL").parse().unwrap()
    }

    // Test harnesses drive the same public counter and projection as the worker.
    #[derive(Default)]
    struct TestBarObservations {
        observation: MarketObservationState,
        projection: BarObservations,
    }

    impl TestBarObservations {
        fn plan(&self) -> Option<&sessions::TradingDay> {
            self.projection.plan()
        }

        fn disconnected(&mut self) {
            self.observation.interrupt(CounterIssue::ContinuityLost);
            self.projection.interrupt();
        }

        fn ingest_with_calendar(
            &mut self,
            snapshot: &TimedSnapshot<'_>,
            instrument: &FuturesContract,
            calendar: &ExchangeCalendar,
            product: &str,
        ) -> Result<Option<trade_snapshots::Observation>> {
            let context = (calendar, product);
            let Some(observed) = self.observation.observe(snapshot, instrument, context)? else {
                return Ok(None);
            };
            let auction = auction_trade(snapshot, observed, instrument, context);
            self.projection.consume(snapshot, observed, auction, instrument, calendar, product)
        }

        fn ingest(
            &mut self,
            snapshot: &TimedSnapshot<'_>,
            instrument: &FuturesContract,
        ) -> Result<Option<trade_snapshots::Observation>> {
            let located = sessions::locate_legacy_fixture(
                snapshot.local, snapshot.timestamp.as_u64(), &snapshot.raw.trading_day,
            )?;
            let Some(observed) = self.observation.observe_legacy_fixture(snapshot, instrument)? else {
                return Ok(None);
            };
            Ok(located.and_then(|(session, auction)| {
                self.projection.ingest_located(snapshot, observed, None, instrument, session, auction)
            }))
        }
    }

    #[derive(Default)]
    struct TestTradeTicks {
        observation: MarketObservationState,
        projection: TradeTicks,
    }

    impl TestTradeTicks {
        fn request_rebase(&mut self) {
            self.observation.interrupt(CounterIssue::ContinuityLost);
            self.projection.request_rebase();
        }

        fn ingest(
            &mut self,
            snapshot: &TimedSnapshot<'_>,
            instrument: &FuturesContract,
            calendar: (&ExchangeCalendar, &str),
        ) -> Result<Option<nautilus_model::data::TradeTick>> {
            match self.observation.observe(snapshot, instrument, calendar)? {
                Some(observed) => self.projection.consume(
                    snapshot, observed, auction_trade(snapshot, observed, instrument, calendar),
                    instrument,
                ),
                None => Ok(None),
            }
        }
    }

    #[test]
    fn trade_ticks_publish_only_observed_forward_volume_with_snapshot_time() {
        use nautilus_model::enums::AggressorSide;

        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut stream = TestTradeTicks::default();
        let mut ingest = |clock, millis, volume, price, reconnect| {
            let mut row = trade_snapshot("20261008", "20261008", clock, volume, price);
            row.update_millis = millis;
            let ts_event = snapshot_timestamp(snapshot_datetime(&row).unwrap()).unwrap();
            row.received = UnixNanos::new(ts_event.as_u64() + 10_000_000);
            if reconnect {
                stream.request_rebase();
            }
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap()
        };

        assert!(ingest("09:00:58", 500, 100, 3079, false).is_none());
        let first = ingest("09:00:59", 500, 105, 3080, false).unwrap();
        assert_eq!(first.instrument_id, instrument.id);
        assert_eq!(first.price, Price::from("3080"));
        assert_eq!(first.size.as_decimal(), Decimal::from(5));
        assert_eq!(first.aggressor_side, AggressorSide::NoAggressor);
        assert_eq!(
            first.ts_event.as_u64(),
            snapshot_timestamp("2026-10-08T09:00:59.5".parse().unwrap())
                .unwrap()
                .as_u64()
        );
        assert_eq!(first.ts_init.as_u64(), first.ts_event.as_u64() + 10_000_000);
        assert!(ingest("09:00:59", 500, 105, 3080, false).is_none());
        let same_time = ingest("09:00:59", 500, 106, 3081, false).unwrap();
        assert_eq!(same_time.ts_event, first.ts_event);
        assert_ne!(same_time.trade_id, first.trade_id);
        assert!(ingest("09:01:01", 0, 120, 3081, true).is_none());
        assert!(ingest("09:01:02", 0, 118, 3081, false).is_none());
        assert!(ingest("09:01:03", 0, 121, 3081, false).is_none());
        let recovered = ingest("09:01:04", 0, 123, 3082, false).unwrap();
        assert_eq!(recovered.size.as_decimal(), Decimal::from(2));
        let sparse = ingest("09:02:05", 0, 140, 3083, false).unwrap();
        assert_eq!(sparse.size, Quantity::from(17));
        assert_eq!(sparse.price, Price::from("3083"));
        assert!(ingest("09:04:05", 0, 140, 3083, false).is_none());
        assert!(ingest("09:06:05", 0, 150, 3084, true).is_none());
        assert_eq!(ingest("09:08:05", 0, 151, 3085, false).unwrap().size, Quantity::from(1));
    }

    #[test]
    fn trade_subscription_does_not_reset_the_market_counter() {
        use observation::{CounterChange, CounterDelta};

        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut state = MarketObservationState::default();
        let mut projection = TradeTicks::default();
        for (second, volume, subscribed) in [(1, 100, false), (2, 105, false), (3, 108, true), (4, 112, true)] {
            let row = trade_snapshot("20261008", "20261008", &format!("09:00:{second:02}"), volume, 3079);
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            let observed = state.observe(&snapshot, &instrument, (exchange, "RB")).unwrap().unwrap();
            if second == 3 {
                assert!(matches!(observed.change, CounterChange::Delta(CounterDelta { quantity: 3, .. })));
            }
            if subscribed {
                let result = projection.consume(&snapshot, observed, None, &instrument).unwrap();
                assert_eq!(result.map(|tick| tick.size), (second == 4).then_some(Quantity::from(4)));
            }
        }
    }

    #[test]
    fn trade_ticks_use_first_and_post_reconnect_rows_as_baselines_without_bar_deadlines() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut stream = TestTradeTicks::default();
        let mut ingest = |clock, volume, price_valid: bool, reconnect| {
            let mut row = trade_snapshot("20261008", "20261008", clock, volume, 3079);
            if !price_valid {
                row.last_price = None;
            }
            row.received = UnixNanos::new(row.received.as_u64() + 10 * sessions::SECOND);
            if reconnect {
                stream.request_rebase();
            }
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap()
        };
        assert!(ingest("09:00:58", 100, false, false).is_none());
        assert_eq!(
            ingest("09:00:59", 101, true, false).unwrap().size,
            Quantity::from(1)
        );
        assert!(ingest("09:01:00", 102, false, false).is_none());
        assert_eq!(
            ingest("09:01:01", 104, true, false).unwrap().size,
            Quantity::from(2)
        );
        assert!(ingest("09:01:02", 130, true, true).is_none());
        assert_eq!(
            ingest("09:01:03", 133, true, false).unwrap().size,
            Quantity::from(3)
        );
        assert!(ingest("09:01:04", 150, false, true).is_none());
        assert_eq!(
            ingest("09:01:05", 154, true, false).unwrap().size,
            Quantity::from(4)
        );
    }

    #[rstest]
    #[case::at_open("21:00:00", false, true, true)]
    #[case::after_first_second("21:00:03", false, true, true)]
    #[case::sparse_open("21:10:00", false, true, true)]
    #[case::reconnect("21:00:03", true, true, false)]
    #[case::invalid_price("21:00:03", false, false, false)]
    fn trade_ticks_sample_adjacent_matching_and_continuous_delta_without_time_budget(
        #[case] clock: &str,
        #[case] reconnect: bool,
        #[case] price_valid: bool,
        #[case] publish: bool,
    ) {
        use nautilus_model::enums::AggressorSide;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let context = (exchange, "RB");
        let mut stream = TestTradeTicks::default();
        let matching = trade_snapshot("20261008", "20261009", "20:59:00", 20, 100);
        // A subscription starting at a matching observation establishes
        // its own baseline, without claiming the earlier auction volume.
        let input = TimedSnapshot::new(&matching, &instrument).unwrap();
        assert!(stream.ingest(&input, &instrument, context).unwrap().is_none());
        if reconnect {
            stream.request_rebase();
        }
        let mut opening = trade_snapshot("20261008", "20261009", clock, 25, 105);
        // Turnover is optional for sampled positive deltas; it is not a
        // reconstructed per-fill price or a proof of the phase split.
        opening.turnover = None;
        if !price_valid {
            opening.last_price = None;
        }
        opening.received = UnixNanos::new(opening.received.as_u64() + 10_000_000);
        let input = TimedSnapshot::new(&opening, &instrument).unwrap();
        let tick = stream.ingest(&input, &instrument, context).unwrap();
        assert_eq!(tick.map(|tick| (tick.price, tick.size, tick.aggressor_side, tick.ts_event, tick.ts_init)),
            publish.then_some((Price::from("105"), Quantity::from(5), AggressorSide::NoAggressor,
                input.timestamp, opening.received)));
        assert!(stream.ingest(&input, &instrument, context).unwrap().is_none());
        let recovery = trade_snapshot("20261008", "20261009", "21:11:00", 27, 106);
        let input = TimedSnapshot::new(&recovery, &instrument).unwrap();
        assert_eq!(stream.ingest(&input, &instrument, context).unwrap().unwrap().size, Quantity::from(2));
    }

    #[test]
    fn trade_ticks_do_not_allocate_closed_interval_volume_to_the_open() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut stream = TestTradeTicks::default();
        for (time, volume, expected) in [
            ("10:29:59", 100, None),
            ("10:30:00", 105, None),
            ("10:30:01", 107, Some(2)),
        ] {
            let row = trade_snapshot("20261008", "20261008", time, volume, 3100);
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            let trade = stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap();
            assert_eq!(trade.map(|trade| trade.size), expected.map(|size: u32| Quantity::from(size)));
        }
    }

    #[test]
    fn trade_ticks_do_not_treat_uncovered_dates_as_continuous() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        // The final listed business day (Oct 13) does not have complete
        // natural-date coverage: its following night assignment is unknown.
        // Oct 12 is fully covered and provides a valid initial observation.
        for day in ["20261013", "20261014"] {
            let mut stream = TestTradeTicks::default();
            let before = trade_snapshot("20261012", "20261012", "09:00:00", 100, 3100);
            assert!(exchange.session_at("RB", before.received).unwrap().unwrap().is_continuous());
            assert!(stream.ingest(&TimedSnapshot::new(&before, &instrument).unwrap(),
                &instrument, (exchange, "RB")).unwrap().is_none());

            let unknown = trade_snapshot(day, day, "09:00:00", 105, 3101);
            assert_eq!(exchange.session_at("RB", unknown.received),
                Err(crate::calendar::CalendarQueryError::OutOfCoverage));
            assert!(stream.ingest(&TimedSnapshot::new(&unknown, &instrument).unwrap(),
                &instrument, (exchange, "RB")).is_err());
        }
    }

    #[test]
    fn snapshot_trade_identity_is_deterministic_and_turnover_is_not_per_price_evidence() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let make = |time, volume, turnover: i32| {
            let mut row = trade_snapshot("20261008", "20261008", time, volume, 3100);
            row.turnover = Some(turnover.into());
            row
        };
        let replay = || {
            let mut stream = TestTradeTicks::default();
            let mut trades = Vec::new();
            for row in [make("09:00:01", 100, 3_100_000), make("09:00:02", 105, 3_255_000), make("09:00:02", 108, 3_348_000)] {
                let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
                if let Some(trade) = stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap() {
                    trades.push(trade);
                }
            }
            trades
        };
        let first = replay();
        let second = replay();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].size, Quantity::from(5));
        assert_eq!(first[0].price, Price::from("3100"));
        assert_eq!(first[0].ts_event, first[1].ts_event);
        assert_ne!(first[0].trade_id, first[1].trade_id);
        assert_eq!(first[0].trade_id, second[0].trade_id);
        assert_eq!(first[1].trade_id, second[1].trade_id);
        assert!(first.iter().all(|trade| trade.trade_id.as_str().len() <= 36));
        // Same total quantity, turnover and final price; different price distribution.
        let individual = 3099 * 2 + 3101 * 2 + 3100;
        assert_eq!(individual, 3100 * 5);
    }

    #[test]
    fn trade_ticks_publish_verified_simnow_auction_once_at_the_matching_time() {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let calendar = (exchange, "RB");
        let mut stream = TestTradeTicks::default();
        // The first three reference rows from the 2026-12-01 SimNow night open.
        let make = |time, volume, price, turnover| {
            let mut row = trade_snapshot("20261130", "20261201", time, volume, price);
            row.turnover = Some(Decimal::from(turnover));
            row
        };
        let before = make("19:53:17", 0, 3073, 0);
        let auction = make("20:59:00", 7_207, 3071, 221_326_970);
        let continuous = make("21:00:00", 7_267, 3072, 223_169_670);
        let ingest = |stream: &mut TestTradeTicks, row: &QuoteSnapshot, calendar| {
            stream
                .ingest(
                    &TimedSnapshot::new(row, &instrument).unwrap(),
                    &instrument,
                    calendar,
                )
                .unwrap()
        };
        assert!(ingest(&mut stream, &before, calendar).is_none());
        let matched = ingest(&mut stream, &auction, calendar).unwrap();
        assert_eq!(
            (matched.price, matched.size, matched.ts_event),
            (Price::from("3071"), Quantity::from(7_207), auction.received)
        );
        assert!(ingest(&mut stream, &auction, calendar).is_none());
        assert_eq!(
            ingest(&mut stream, &continuous, calendar).unwrap().size,
            Quantity::from(60)
        );
        let mut reconnect = TestTradeTicks::default();
        assert!(ingest(&mut reconnect, &auction, calendar).is_none());
        assert_eq!(
            ingest(&mut reconnect, &continuous, calendar).unwrap().size,
            Quantity::from(60)
        );
    }

    #[rstest]
    #[case::exact_close("23:00:00", 51_500, true)]
    #[case::last_second_is_not_close("22:59:59", 51_500, false)]
    #[case::earlier("22:59:58", 51_500, false)]
    #[case::amount_conflict("23:00:00", 51_499, false)]
    fn trade_ticks_bridge_a_later_auction_only_with_a_confirmed_prior_close(
        #[case] close: &str,
        #[case] auction_turnover: i32,
        #[case] publishes: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut stream = TestTradeTicks::default();
        let mut ingest = |action_day, clock, volume, price, turnover: i32| {
            let mut row = trade_snapshot(action_day, "20261009", clock, volume, price);
            row.turnover = Some(turnover.into());
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            stream
                .ingest(&snapshot, &instrument, (exchange, "RB"))
                .unwrap()
        };
        assert!(ingest("20261008", close, 50, 100, 50_000).is_none());
        let matched = ingest("20261009", "08:59:00", 51, 150, auction_turnover);
        assert_eq!(
            matched.map(|tick| tick.size),
            publishes.then_some(Quantity::from(1))
        );
        assert_eq!(
            ingest("20261009", "09:00:00", 53, 151, auction_turnover + 3_020)
                .unwrap()
                .size,
            Quantity::from(2),
        );
    }

    #[rstest]
    #[case("08:58:59", true)]
    #[case("08:56:00", true)]
    #[case("08:54:59", false)]
    fn auction_interval_requires_phase_and_amount_not_elapsed_time(#[case] prior: &str, #[case] valid_phase: bool) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        for (amount, expected) in [(51_500, valid_phase), (51_499, false)] {
            let mut stream = TestTradeTicks::default();
            let mut left = trade_snapshot("20261009", "20261009", prior, 50, 100);
            left.turnover = Some(50_000.into());
            let mut right = trade_snapshot("20261009", "20261009", "08:59:00", 51, 150);
            right.turnover = Some(amount.into());
            assert!(stream.ingest(&TimedSnapshot::new(&left, &instrument).unwrap(), &instrument, (exchange, "RB")).unwrap().is_none());
            let tick = stream.ingest(&TimedSnapshot::new(&right, &instrument).unwrap(), &instrument, (exchange, "RB")).unwrap();
            assert_eq!(tick.map(|tick| tick.size), expected.then_some(Quantity::from(1)));
        }
    }

    #[test]
    fn short_gap_to_matching_does_not_prove_the_auction_increment() {
        use super::observation::{CounterChange, CounterDelta, CounterObservation, CounterSample};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut row = trade_snapshot("20261009", "20261009", "08:59:00", 51, 150);
        row.turnover = Some(51_500.into());
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let matching = *exchange.session_at("RB", snapshot.timestamp).unwrap().unwrap();
        let previous_time = trade_snapshot("20261009", "20261009", "08:58:59", 50, 100).received;
        let ordering = *exchange.session_at("RB", previous_time).unwrap().unwrap();
        let previous = CounterSample {
            trading_day: matching.trading_day,
            ts_event: previous_time,
            volume: 50,
            turnover: Some(50_000.into()),
            turnover_conflicted: false,
            phase: Some(ordering),
        };
        let current = CounterSample {
            trading_day: matching.trading_day,
            ts_event: snapshot.timestamp,
            volume: 51,
            turnover: Some(51_500.into()),
            turnover_conflicted: false,
            phase: Some(matching),
        };
        // Synthetic observations isolate the attribution contract: a short
        // wall-time gap with no known preceding phase is not an auction proof.
        let observed = |previous| CounterObservation {
            current: Some(current),
            change: CounterChange::Delta(CounterDelta {
                previous, quantity: 1, turnover: Some(1_500.into()),
            }),
            phase: Some(matching),
        };
        let context = (exchange, "RB");
        assert_eq!(auction_trade(&snapshot, observed(previous), &instrument, context).unwrap().quantity, 1);
        assert!(auction_trade(
            &snapshot, observed(CounterSample { phase: None, ..previous }), &instrument, context
        ).is_none());
    }

    #[test]
    fn conflicting_auction_observations_cannot_publish_a_partial_opening_bar() {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        for (volume, price, turnover) in [(21, 111, 23_110), (20, 110, 22_001)] {
            let mut source = TestBarObservations::default();
            let bar_type = test_bar_type(instrument.id, "1-MINUTE");
            let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
            let row = |time, volume, price, turnover: i32| {
                let mut raw = trade_snapshot("20261008", "20261009", time, volume, price);
                raw.turnover = Some(turnover.into());
                raw
            };
            for frame in [
                row("20:58:59", 0, 110, 0),
                row("20:59:00", 20, 110, 22_000),
                row("20:59:01", volume, price, turnover),
                row("21:00:00", volume + 2, 101, turnover + 2_020),
                row("21:00:30", volume + 3, 103, turnover + 3_050),
                row("21:00:59", volume + 3, 103, turnover + 3_050),
                row("21:01:00", volume + 4, 104, turnover + 4_090),
                row("21:01:59", volume + 5, 105, turnover + 5_140),
            ] {
                let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
                if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
                    if frame.update_time == "21:00:00" {
                        assert!(matches!(observation.activity, Activity::Rebase));
                        assert!(observation.opening_auction.is_none());
                    }
                    bars.ingest_on_day(observation, source.plan().unwrap());
                }
            }
            let now = row("21:02:02", volume + 5, 105, turnover + 5_140).received;
            let recovered = bars.close(now, &instrument).unwrap().unwrap();
            assert_eq!(recovered.ts_event, row("21:02:00", 0, 0, 0).received);
            assert_eq!(recovered.volume, Quantity::from(2));
            assert!(bars.deadline().is_none());
        }
    }

    #[test]
    fn bar_and_trade_tick_share_auction_and_continuous_counter_facts() {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut state = MarketObservationState::default();
        let mut ticks = TradeTicks::default();
        let mut projection = BarObservations::default();
        let mut early = BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(sessions::MINUTE));
        let mut late = BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(sessions::MINUTE));
        let context = (exchange, "RB");
        for (index, (time, volume, amount)) in [
            ("20:58:59", 0, 0),
            ("20:59:00", 20, 20_000),
            ("20:59:00", 20, 20_000),
            ("21:00:00", 22, 22_000),
            ("21:00:30", 23, 23_000),
            ("21:00:59", 23, 23_000),
        ].into_iter().enumerate() {
            let mut row = trade_snapshot("20261008", "20261009", time, volume, 100);
            row.turnover = Some(Decimal::from(amount));
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
            let matched = auction_trade(&snapshot, observed, &instrument, context);
            let trade = ticks.consume(&snapshot, observed, matched, &instrument).unwrap();
            let bar = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB").unwrap();
            let admitted = early.admit_source(observed, bar);
            let late_admitted = (index >= 2).then(|| late.admit_source(observed, bar)).flatten();
            if index == 1 {
                assert_eq!(trade.unwrap().size, Quantity::from(20));
            } else if index == 2 {
                assert!(trade.is_none());
            } else if index == 3 {
                let admitted = admitted.unwrap();
                assert_eq!(admitted.opening_auction.unwrap().quantity, 20);
                assert!(matches!(admitted.activity, Activity::Trade { quantity: 2, .. }));
                assert_eq!(trade.unwrap().size, Quantity::from(2));
                assert!(matches!(late_admitted.unwrap().activity, Activity::Rebase));
            }
            if let Some(admitted) = admitted {
                early.ingest_on_day(admitted, projection.plan().unwrap());
            }
            if let Some(admitted) = late_admitted {
                late.ingest_on_day(admitted, projection.plan().unwrap());
            }
        }
        let end = trade_snapshot("20261008", "20261009", "21:01:02", 23, 100).received;
        assert_eq!(early.close(end, &instrument).unwrap().unwrap().volume, Quantity::from(23));
        assert!(late.close(end, &instrument).unwrap().is_none());
    }

    #[rstest]
    #[case::within_first_minute("21:00:03", 0, "21:00:30", true)]
    #[case::mapped_next_minute("21:00:59", 500, "21:01:30", false)]
    #[case::after_first_minute("21:01:03", 0, "21:01:30", false)]
    fn verified_auction_zero_prefix_is_not_limited_to_first_second(
        #[case] first: &str,
        #[case] millis: i32,
        #[case] later: &str,
        #[case] first_minute: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |time: &str, volume: i32, price: i32, amount: i32| {
            let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
            frame.turnover = Some(Decimal::from(amount));
            frame
        };
        for frame in [
            row("20:58:59", 0, 100, 0),
            row("20:59:00", 20, 100, 20_000),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let mut opening = row(first, 20, 100, 20_000);
        opening.update_millis = millis;
        opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
        ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
        let later_frame = row(later, 22, 105, 22_100);
        ingest_recorded_bar_frame(&mut source, &mut series, &later_frame, &instrument, exchange, "RB").unwrap();
        let minute = series[0].1.close(row("21:02:02", 22, 105, 22_100).received, &instrument).unwrap().unwrap();
        let expected_end = if first_minute { "21:01:00" } else { "21:02:00" };
        assert_eq!((minute.ts_event, minute.volume, minute.open, minute.close),
            (row(expected_end, 0, 100, 0).received,
             Quantity::from(if first_minute { 22 } else { 2 }),
             Price::from(if first_minute { "100" } else { "105" }), Price::from("105")));
        assert!(series[0].1.deadline().is_none());
        assert_eq!(series[0].1.diagnostics().invalidated_quantity, if first_minute { 0 } else { 20 });
        let tail = row("21:04:59", 22, 105, 22_100);
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("21:05:02", 22, 105, 22_100).received, &instrument).unwrap().unwrap();
        assert_eq!((parent.volume, parent.open, parent.close),
            (Quantity::from(22), Price::from("100"), Price::from("105")));
        assert_eq!(series[1].1.diagnostics().invalidated_quantity, 0);
    }

    #[rstest]
    #[case::within_first_minute("21:00:03", 0, true)]
    #[case::mapped_next_minute("21:00:59", 500, false)]
    #[case::after_first_minute("21:01:03", 0, false)]
    fn verified_auction_positive_prefix_requires_a_containing_window(
        #[case] first: &str,
        #[case] millis: i32,
        #[case] first_minute: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let context = (exchange, "RB");
        let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let mut ticks = TestTradeTicks::default();
        let row = |time: &str, volume: i32, price: i32, amount: i32| {
            let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
            frame.turnover = Some(Decimal::from(amount));
            frame
        };
        for frame in [
            row("20:58:59", 0, 100, 0),
            row("20:59:00", 20, 100, 20_000),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            let trade = ticks.ingest(&snapshot, &instrument, context).unwrap();
            assert_eq!(trade.map(|trade| trade.size), (frame.volume > 0).then_some(Quantity::from(20)));
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let mut opening = row(first, 22, 105, 22_100);
        opening.update_millis = millis;
        opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
        let snapshot = TimedSnapshot::new(&opening, &instrument).unwrap();
        // TradeTick samples the direct adjacent-phase increment at its
        // source coordinate, independently of any Bar's window coverage.
        let tick = ticks.ingest(&snapshot, &instrument, context).unwrap().unwrap();
        assert_eq!((tick.price, tick.size, tick.ts_event, tick.ts_init),
            (Price::from("105"), Quantity::from(2), snapshot.timestamp, opening.received));
        assert!(ticks.ingest(&snapshot, &instrument, context).unwrap().is_none());
        ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
        let minute = series[0].1.close(row("21:02:02", 22, 105, 22_100).received, &instrument).unwrap();
        assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
            first_minute.then_some((row("21:01:00", 0, 100, 0).received,
                Quantity::from(22), Price::from("100"), Price::from("105"))));
        assert_eq!(series[0].1.diagnostics().invalidated_quantity, if first_minute { 0 } else { 20 });
        assert_eq!(series[0].1.diagnostics().unallocated_quantity, if first_minute { 0 } else { 2 });
        let recovery = row("21:02:30", 23, 106, 23_160);
        let snapshot = TimedSnapshot::new(&recovery, &instrument).unwrap();
        assert_eq!(ticks.ingest(&snapshot, &instrument, context).unwrap().unwrap().size, Quantity::from(1));
        ingest_recorded_bar_frame(&mut source, &mut series, &recovery, &instrument, exchange, "RB").unwrap();
        let recovered = series[0].1.close(row("21:03:02", 23, 106, 23_160).received, &instrument).unwrap().unwrap();
        assert_eq!((recovered.ts_event, recovered.volume),
            (row("21:03:00", 0, 100, 0).received, Quantity::from(1)));
        let tail = row("21:04:59", 23, 106, 23_160);
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("21:05:02", 23, 106, 23_160).received, &instrument).unwrap().unwrap();
        assert_eq!((parent.volume, parent.open, parent.close),
            (Quantity::from(23), Price::from("100"), Price::from("106")));
        assert_eq!(series[1].1.diagnostics().invalidated_quantity, 0);
        assert_eq!(series[1].1.diagnostics().unallocated_quantity, 0);
    }

    #[rstest]
    #[case::empty_baseline(0, 0, false, true)]
    #[case::positive_baseline(20, 0, false, false)]
    #[case::empty_baseline_after_interrupt(0, 0, true, true)]
    #[case::positive_baseline_after_interrupt(20, 0, true, false)]
    #[case::observed_matching_after_empty_baseline(0, 20, false, true)]
    #[case::observed_matching_after_empty_reset(0, 20, true, true)]
    #[case::partial_matching_after_positive_baseline(20, 5, false, false)]
    #[case::partial_matching_after_positive_reset(20, 5, true, false)]
    fn matching_subscription_baseline_excludes_only_historical_auction_quantity(
        #[case] matched_volume: i32,
        #[case] additional_matching: i32,
        #[case] interrupted: bool,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let context = (exchange, "RB");
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let mut state = MarketObservationState::default();
        let mut projection = BarObservations::default();
        let row = |clock: &str, volume: i32, price: i32, amount: i32| {
            let mut frame = trade_snapshot("20261008", "20261009", clock, volume, price);
            frame.turnover = Some(Decimal::from(amount));
            frame
        };
        // Shared observations start before this Bar subscription. Reset
        // only the subscription in the interrupted case, not the shared
        // instrument stream (as when a Bar subscription is replaced).
        for (index, frame) in [
            row("20:58:59", 0, 100, 0),
            row("20:59:00", matched_volume, 100, matched_volume * 1000),
            row("20:59:01", matched_volume + additional_matching, 100,
                (matched_volume + additional_matching) * 1000),
            row("21:00:03", matched_volume + additional_matching + 2, 105,
                (matched_volume + additional_matching) * 1000 + 2100),
            row("21:00:59", matched_volume + additional_matching + 2, 105,
                (matched_volume + additional_matching) * 1000 + 2100),
        ].into_iter().enumerate() {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
            let matched = auction_trade(&snapshot, observed, &instrument, context);
            let observation = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB").unwrap();
            if index == 0 {
                if interrupted {
                    assert!(bars.admit_source(observed, observation).is_none());
                    bars.interrupt();
                }
                continue;
            }
            if let Some(admitted) = bars.admit_source(observed, observation) {
                if index == 3 {
                    assert_eq!(admitted.opening_prefix, publish);
                    assert_eq!(matches!(admitted.activity, trade_snapshots::Activity::Rebase), !publish);
                    assert_eq!(admitted.opening_auction.map(|trade| trade.quantity),
                        (publish && additional_matching > 0).then_some(additional_matching as u64));
                }
                bars.ingest_on_day(admitted, projection.plan().unwrap());
            }
        }
        let end = row("21:01:02", 0, 100, 0).received;
        assert_eq!(bars.close(end, &instrument).unwrap().map(|bar| (bar.volume, bar.open, bar.close)),
            publish.then_some((Quantity::from((additional_matching + 2) as u64),
                Price::from(if additional_matching > 0 { "100" } else { "105" }), Price::from("105"))));
        let diagnostics = bars.diagnostics();
        assert_eq!(diagnostics.published_quantity, if publish { (additional_matching + 2) as u128 } else { 0 });
        // The direct continuous increment after this subscription's
        // baseline is known even when historical auction carry-in is refused.
        assert_eq!(diagnostics.invalidated_quantity, if publish { 0 } else { 2 });
        assert_eq!(diagnostics.pending_quantity, 0);
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case::positive_in_first_minute("21:00:03", 0, 2, true)]
    #[case::positive_in_next_minute("21:00:59", 500, 2, false)]
    #[case::positive_after_first_minute("21:01:03", 0, 2, false)]
    #[case::zero_after_first_minute("21:01:03", 0, 0, true)]
    fn empty_first_auction_provides_prefix_without_synthetic_trades(
        #[case] first: &str,
        #[case] millis: i32,
        #[case] volume: i32,
        #[case] minute_publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |time: &str, volume: i32, price: i32| {
            let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
            frame.turnover = None;
            frame
        };
        for frame in [row("20:58:59", 0, 100), row("20:59:00", 0, 100)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let mut opening = row(first, volume, 105);
        opening.update_millis = millis;
        opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
        ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
        let later = if first == "21:00:03" { "21:00:30" } else { "21:01:30" };
        let next = row(later, volume + 1, 106);
        ingest_recorded_bar_frame(&mut source, &mut series, &next, &instrument, exchange, "RB").unwrap();
        let minute = series[0].1.close(row("21:02:02", 0, 0).received, &instrument).unwrap();
        let minute_quantity: u64 = if volume == 0 { 1 } else { 3 };
        assert_eq!(minute.map(|bar| (bar.volume, bar.open, bar.close)),
            minute_publish.then_some((Quantity::from(minute_quantity),
                Price::from(if volume == 0 { "106" } else { "105" }), Price::from("106"))));
        assert_eq!(series[0].1.diagnostics().unallocated_quantity, if minute_publish { 0 } else { 2 });
        let tail = row("21:04:59", volume + 1, 106);
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("21:05:02", 0, 0).received, &instrument).unwrap().unwrap();
        assert_eq!((parent.volume, parent.open, parent.close),
            (Quantity::from((volume + 1) as u64),
                Price::from(if volume == 0 { "106" } else { "105" }), Price::from("106")));
    }

    #[rstest]
    #[case(0, true)]
    #[case(5, false)]
    fn later_auction_zero_or_positive_quantity_respects_unverified_bar_profile(
        #[case] quantity: i32,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let mut before = trade_snapshot("20261008", "20261009", "23:00:00", 100, 100);
        before.turnover = Some(100_000.into());
        let snapshot = TimedSnapshot::new(&before, &instrument).unwrap();
        source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
        let row = |time: &str, volume: i32, price: i32, amount: i32| {
            let mut row = trade_snapshot("20261009", "20261009", time, volume, price);
            row.turnover = Some(amount.into());
            row
        };
        for frame in [
            row("08:59:00", 100 + quantity, 100, 100_000 + quantity * 1000),
            row("09:00:00", 102 + quantity, 101, 102_020 + quantity * 1000),
            row("09:00:59", 103 + quantity, 102, 103_040 + quantity * 1000),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
                bars.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        let bar = bars.close(row("09:01:02", 103 + quantity, 102, 103_040 + quantity * 1000).received, &instrument).unwrap();
        assert_eq!(bar.map(|bar| bar.volume), publish.then_some(Quantity::from(3)));
    }

    #[rstest]
    #[case(0, true)]
    #[case(5, false)]
    fn missing_later_matching_snapshot_does_not_allocate_positive_volume_to_continuous_open(
        #[case] increment: i32,
        #[case] allocated: bool,
    ) {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let before = trade_snapshot("20261008", "20261009", "23:00:00", 100, 100);
        let snapshot = TimedSnapshot::new(&before, &instrument).unwrap();
        source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
        let after = trade_snapshot("20261009", "20261009", "09:00:00", 100 + increment, 101);
        let snapshot = TimedSnapshot::new(&after, &instrument).unwrap();
        let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
        if allocated {
            assert!(matches!(observation.activity, Activity::NoTrade));
        } else {
            assert!(matches!(observation.activity, Activity::Unallocated { quantity: 5, .. }));
        }
        let next = trade_snapshot("20261009", "20261009", "09:00:01", 101 + increment, 102);
        let snapshot = TimedSnapshot::new(&next, &instrument).unwrap();
        let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
        assert!(matches!(observation.activity, Activity::Trade { quantity: 1, .. }));
    }

    #[test]
    fn first_auction_frame_alone_is_not_a_verified_trade() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let context = (exchange, "RB");
        let mut state = MarketObservationState::default();
        let mut bars = BarObservations::default();
        let mut row = trade_snapshot("20261008", "20261009", "20:59:00", 20, 100);
        row.turnover = Some(20_000.into());
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
        let auction = auction_trade(&snapshot, observed, &instrument, context);
        assert!(auction.is_none());
        assert!(bars.consume(&snapshot, observed, auction, &instrument, exchange, "RB").unwrap().is_none());
        let row = trade_snapshot("20261008", "20261009", "21:00:00", 22, 100);
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
        let bar = bars.consume(&snapshot, observed, None, &instrument, exchange, "RB").unwrap().unwrap();
        assert!(bar.opening_auction.is_none());
        assert!(matches!(bar.activity, trade_snapshots::Activity::Rebase));
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        series.ingest_on_day(bar, bars.plan().unwrap());
        assert!(series.deadline().is_none());
    }

    #[test]
    fn closed_frame_counter_is_not_ignored_by_bar_consumer() {
        let instrument = instrument();
        let mut bars = TestBarObservations::default();
        for (time, volume, expected) in [
            ("10:14:59", 715, Some(false)),
            ("10:24:00", 1000, None),
            ("10:30:01", 900, Some(false)),
            ("10:31:01", 903, Some(false)),
            ("10:32:01", 1001, Some(false)),
            ("10:33:01", 1002, Some(true)),
        ] {
            let row = trade_snapshot("20261204", "20261204", time, volume, 100);
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            let observed = bars.ingest(&snapshot, &instrument).unwrap();
            assert_eq!(observed.map(|bar| matches!(bar.activity, trade_snapshots::Activity::Trade { quantity: 1, .. })), expected);
        }
    }

    #[test]
    fn late_bar_frame_advances_counter_without_attributing_its_trades_to_next_window() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut snapshots = TestBarObservations::default();
        let mut bars = BarSeries::new(
            test_bar_type(instrument.id, "1-MINUTE"),
            BarPeriod::Intraday(sessions::MINUTE),
        );
        let row =
            |clock, volume, price| trade_snapshot("20261008", "20261009", clock, volume, price);
        let mut baseline = row("20:58:59", 0, 100);
        baseline.turnover = Some(Decimal::ZERO);
        let mut auction = row("20:59:00", 10, 100);
        auction.turnover = Some(Decimal::from(10_000));
        let mut late = row("21:00:59", 17, 102);
        late.received = row("21:01:02", 0, 0).received;
        for frame in [
            baseline,
            auction,
            row("21:00:00", 10, 100),
            row("21:00:40", 12, 101),
            late,
            row("21:01:03", 18, 103),
            row("21:01:55", 18, 103),
            row("21:01:59", 18, 103),
            row("21:02:00", 19, 104),
            row("21:02:59", 19, 104),
        ] {
            if frame.update_time == "21:00:59" {
                let first = bars.close(frame.received, &instrument).unwrap().unwrap();
                assert_eq!(first.ts_event, row("21:01:00", 0, 0).received);
                assert_eq!(first.volume, Quantity::from(12));
            }
            if let Some(observation) = snapshots
                .ingest_with_calendar(
                    &TimedSnapshot::new(&frame, &instrument).unwrap(),
                    &instrument,
                    exchange,
                    "RB",
                )
                .unwrap()
            {
                if frame.update_time == "21:00:59" {
                    assert!(matches!(observation.activity, trade_snapshots::Activity::Trade { quantity: 5, .. }));
                }
                if frame.update_time == "21:01:03" {
                    assert!(matches!(observation.activity, trade_snapshots::Activity::Trade { quantity: 1, .. }));
                }
                bars.ingest_on_day(observation, snapshots.plan().unwrap());
            }
        }
        // The late five contracts cannot enter either the retired window
        // or the next Bar. The next observed delta is exactly one.
        let next = bars.close(row("21:02:02", 0, 0).received, &instrument).unwrap().unwrap();
        assert_eq!(next.ts_event, row("21:02:00", 0, 0).received);
        assert_eq!(next.volume, Quantity::from(1));
        assert_eq!(next.open, Price::from("103"));
        let close = row("21:03:02", 0, 0).received;
        let bar = bars.close(close, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, row("21:03:00", 0, 0).received);
        assert_eq!(bar.volume, Quantity::from(1));
        assert_eq!(bar.open, Price::from("104"));
        assert!(bars.close(close, &instrument).unwrap().is_none());
    }

    #[test]
    fn delayed_minute_increment_remains_available_to_open_parent_window() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let mut series = [
            ("1", BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(sessions::MINUTE))),
            ("5", BarSeries::new(test_bar_type(instrument.id, "5-MINUTE"), BarPeriod::Intraday(5 * sessions::MINUTE))),
        ];
        let row = |clock, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame
        };
        for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        // The minute is retired before the delayed positive snapshot arrives.
        let minute_cutoff = row("09:01:02", 0).received;
        let minute = series[0].1.close(minute_cutoff, &instrument).unwrap().unwrap();
        assert_eq!(minute.ts_event, row("09:01:00", 0).received);
        assert_eq!(minute.volume, Quantity::from(1));
        let mut delayed = row("09:00:59", 2);
        delayed.received = row("09:01:03", 0).received;
        ingest_recorded_bar_frame(&mut source, &mut series, &delayed, &instrument, exchange, "RB").unwrap();
        assert!(series[0].1.deadline().is_none());
        ingest_recorded_bar_frame(&mut source, &mut series, &row("09:04:59", 2), &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("09:05:02", 0).received, &instrument).unwrap().unwrap();
        assert_eq!(parent.ts_event, row("09:05:00", 0).received);
        assert_eq!(parent.volume, Quantity::from(2));
    }

    #[test]
    fn calendar_resolves_the_night_session_before_accepting_the_ctp_trading_day() {
        let calendar = test_calendar();
        let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let wrong = trade_snapshot("20261008", "20261008", "21:30:00", 20, 100);
        let right = trade_snapshot("20261008", "20261009", "21:30:00", 20, 100);
        let closed = trade_snapshot("20261010", "20261010", "09:30:00", 20, 100);
        let malformed = trade_snapshot("20261008", "2026100X", "21:30:00", 20, 100);
        let mut trades = TestBarObservations::default();
        let error = trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&wrong, &instrument).unwrap(),
                &instrument,
                calendar,
                "RB",
            )
            .err()
            .expect("wrong trading day must surface as an error");
        assert!(
            error
                .to_string()
                .contains("conflicts with calendar business day 2026-10-09")
        );
        assert!(
            trades
                .ingest_with_calendar(
                    &TimedSnapshot::new(&malformed, &instrument).unwrap(),
                    &instrument,
                    calendar,
                    "RB",
                )
                .is_err()
        );
        let observation = trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&right, &instrument).unwrap(),
                &instrument,
                calendar,
                "RB",
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            observation.session.trading_day,
            "2026-10-09".parse::<Date>().unwrap()
        );
        assert!(
            trades
                .ingest_with_calendar(
                    &TimedSnapshot::new(&closed, &instrument).unwrap(),
                    &instrument,
                    calendar,
                    "RB",
                )
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn closing_tick_at_uncovered_midnight_uses_the_covered_phase_on_its_left() {
        let root = tempfile::tempdir().unwrap();
        let exchange_dir = root.path().join("SHFE");
        std::fs::create_dir(&exchange_dir).unwrap();
        let schedule = include_str!("../test_data/trading-calendar/SHFE/schedule.toml")
            .replace("end = 23:00:00", "end = 00:00:00, end_day_offset = 1")
            .replace("valid_until = 2027-01-01", "valid_until = 2027-02-01");
        std::fs::write(exchange_dir.join("schedule.toml"), schedule).unwrap();
        std::fs::write(
            exchange_dir.join("2026.toml"),
            r#"
schema_version = 1
exchange = "SHFE"
coverage_start = 2026-10-08
coverage_end = 2026-10-08
days = [{date = 2026-10-08}]
"#,
        )
        .unwrap();
        std::fs::write(
            exchange_dir.join("2027.toml"),
            r#"
schema_version = 1
exchange = "SHFE"
coverage_start = 2027-01-04
coverage_end = 2027-01-04
days = [{date = 2027-01-04, night = 2026-10-08}]
"#,
        )
        .unwrap();
        let calendar = TradingCalendar::load(root.path()).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut trades = TestBarObservations::default();
        let before = trade_snapshot("20261008", "20270104", "23:59:59", 20, 100);
        let close = trade_snapshot("20261009", "20270104", "00:00:00", 21, 101);
        let after = trade_snapshot("20261009", "20270104", "00:00:01", 22, 102);
        let ingest = |trades: &mut TestBarObservations, raw| {
            trades.ingest_with_calendar(
                &TimedSnapshot::new(raw, &instrument).unwrap(),
                &instrument,
                exchange,
                "RB",
            )
        };
        assert!(exchange.session_at("RB", close.received).is_err());
        // Exact closure is not permission to initialize or resume an
        // unobserved phase at an unknown calendar boundary.
        let mut unanchored = TestBarObservations::default();
        assert!(ingest(&mut unanchored, &close).is_err());
        let mut interrupted = TestBarObservations::default();
        assert!(ingest(&mut interrupted, &before).unwrap().is_some());
        interrupted.disconnected();
        assert!(ingest(&mut interrupted, &close).is_err());
        let mut conflicting = TestBarObservations::default();
        assert!(ingest(&mut conflicting, &before).unwrap().is_some());
        let wrong_day = trade_snapshot("20261009", "20270105", "00:00:00", 21, 101);
        assert!(ingest(&mut conflicting, &wrong_day).is_err());

        assert!(ingest(&mut trades, &before).unwrap().is_some());
        let close = ingest(&mut trades, &close).unwrap().unwrap();
        assert_eq!(close.timestamp, close.session.end);
        assert!(matches!(
            close.activity,
            trade_snapshots::Activity::Trade { quantity: 1, .. }
        ));
        assert!(ingest(&mut trades, &after).is_err());
    }

    #[rstest]
    #[case("test_data/trading-calendar")]
    #[case("config/calendar")]
    fn calendar_bars_keep_volume_across_recesses_and_on_the_closing_tail(#[case] root: &str) {
        let calendar = TradingCalendar::load(std::path::Path::new(root)).unwrap();
        let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series =
            ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"].map(|period| {
                let bar_type = test_bar_type(instrument.id, period);
                BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap())
            });
        let mut published: [Vec<nautilus_model::data::Bar>; 5] = Default::default();
        let mut normalized = TestBarObservations::default();
        let row =
            |time: &str, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        let mut baseline = row("08:59:00", 0, 100);
        baseline.turnover = Some(Decimal::ZERO);
        let date = |time: &str| row(time, 0, 0).received;
        normalized
            .ingest_with_calendar(
                &TimedSnapshot::new(&baseline, &instrument).unwrap(),
                &instrument,
                calendar,
                "RB",
            )
            .unwrap();
        let mut volume = 0;
        for (start, end) in [(540, 615), (630, 690), (810, 900)] {
            // Include each exact segment-close snapshot once as well as the opening snapshot.
            for minute in start..=end {
                volume += 1;
                let time = format!("{:02}:{:02}:00", minute / 60, minute % 60);
                let price = match minute {
                    615 => 130,
                    630 => 90,
                    690 => 140,
                    900 => 150,
                    600..615 => 110,
                    _ => 100,
                };
                let snapshot = row(&time, volume, price);
                let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
                let observation = normalized
                    .ingest_with_calendar(&input, &instrument, calendar, "RB")
                    .unwrap()
                    .unwrap();
                for (series, published) in series.iter_mut().zip(&mut published) {
                    if let Some(bar) = series.close(snapshot.received, &instrument).unwrap() {
                        published.push(bar);
                    }
                    series.ingest_on_day(observation, normalized.plan().unwrap());
                }
                if minute < end {
                    let tail_time = format!("{:02}:{:02}:59", minute / 60, minute % 60);
                    let tail = row(&tail_time, volume, price);
                    let input = TimedSnapshot::new(&tail, &instrument).unwrap();
                    let observation = normalized
                        .ingest_with_calendar(&input, &instrument, calendar, "RB")
                        .unwrap().unwrap();
                    assert!(matches!(observation.activity, trade_snapshots::Activity::NoTrade));
                    for series in &mut series {
                        series.ingest_on_day(observation, normalized.plan().unwrap());
                    }
                }
            }
        }
        for (series, published) in series.iter_mut().zip(&mut published) {
            while let Some(bar) = series.close(date("15:00:02"), &instrument).unwrap() {
                published.push(bar);
            }
            assert_eq!(
                published
                    .iter()
                    .map(|bar| bar.volume.as_decimal())
                    .sum::<Decimal>(),
                Decimal::from(228)
            );
        }
        let [one, five, fifteen, thirty, hour] = published;
        assert_eq!([one.len(), five.len(), fifteen.len()], [225, 45, 15]);
        let check_ends = |bars: &[nautilus_model::data::Bar], expected: &[&str]| {
            assert_eq!(
                bars.iter().map(|bar| bar.ts_event).collect::<Vec<_>>(),
                expected.iter().map(|time| date(time)).collect::<Vec<_>>()
            );
        };
        check_ends(
            &thirty,
            &[
                "09:30:00", "10:00:00", "10:45:00", "11:15:00", "13:45:00", "14:15:00", "14:45:00",
                "15:00:00",
            ],
        );
        check_ends(&hour, &["10:00:00", "11:15:00", "14:15:00", "15:00:00"]);
        assert_eq!(thirty[2].high, Price::from("130"));
        assert_eq!(hour[1].high, Price::from("130"));
        assert_eq!(thirty.last().unwrap().close, Price::from("150"));
        assert_eq!(hour.last().unwrap().close, Price::from("150"));
        assert_eq!(thirty[2].volume.as_decimal(), Decimal::from(31));
        assert_eq!(hour[1].volume.as_decimal(), Decimal::from(61));
        assert_eq!(
            thirty.last().unwrap().volume.as_decimal(),
            Decimal::from(16)
        );
        assert_eq!(hour.last().unwrap().volume.as_decimal(), Decimal::from(46));
    }

    #[test]
    fn invalid_window_inputs_and_quantity_overflow_cannot_produce_a_bar() {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let phase = phases.iter().find(|phase| phase.is_continuous()).unwrap();
        let (session, _) = plan.session_for_phase(phase).unwrap();
        let width = sessions::MINUTE;
        assert!(plan.window(session, session.start - 1, width).is_none());
        assert!(plan.window(session, session.end + 1, width).is_none());
        assert!(plan.window(session, session.start, 0).is_none());
        assert!(plan.window(session, session.end, width).is_some());

        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bar = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let observe = |offset: u64, quantity| Observation {
            session, timestamp: session.start + offset,
            received: (session.start + offset).into(),
            activity: Activity::Trade { price: Price::from("100"), quantity },
            continuous_delta: None,
            opening_prefix: false, opening_auction: None, day_extrema: None,
        };
        // Synthetic internal range test, not a claim about native i32 Volume.
        bar.ingest_on_day(observe(0, u64::MAX), &plan);
        assert!(bar.deadline().is_some());
        bar.ingest_on_day(observe(sessions::SECOND, 1), &plan);
        bar.ingest_on_day(observe(2 * sessions::SECOND, 2), &plan);
        assert!(bar.deadline().is_none());
        assert!(bar.close((session.start + width + 2 * sessions::SECOND).into(), &instrument).unwrap().is_none());
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    fn incomplete_progress_is_sticky_until_a_new_window(
        #[case] interrupt: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let observe = |second: u64, activity| Observation {
            session,
            timestamp: session.start + second * sessions::SECOND,
            received: (session.start + second * sessions::SECOND).into(),
            activity,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        let trade = Activity::Trade { price: Price::from("100"), quantity: 2 };
        // A complete earlier window can still await publication while
        // the current window has no eligible OHLCV.
        bars.ingest_on_day(observe(0, trade), &plan);
        bars.ingest_on_day(observe(59, Activity::NoTrade), &plan);
        bars.ingest_on_day(observe(60, Activity::Rebase), &plan);
        bars.ingest_on_day(observe(61, trade), &plan);
        let first_end = session.start + 60 * sessions::SECOND;
        let first = bars.close((first_end + trade_snapshots::CLOSE_DELAY).into(), &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event.as_u64(), first_end);
        assert_eq!(first.volume, Quantity::from(2));
        assert!(bars.deadline().is_none());
        if interrupt {
            bars.interrupt();
        }
        // Neither a valid new trade nor a tail observation can restore
        // the rejected window, with or without an intervening interruption.
        bars.ingest_on_day(observe(90, trade), &plan);
        bars.ingest_on_day(observe(119, Activity::NoTrade), &plan);
        assert!(bars.deadline().is_none());
        bars.ingest_on_day(observe(120, trade), &plan);
        bars.ingest_on_day(observe(179, Activity::NoTrade), &plan);
        let end = session.start + 180 * sessions::SECOND;
        let recovered = bars.close((end + trade_snapshots::CLOSE_DELAY).into(), &instrument).unwrap().unwrap();
        assert_eq!(recovered.ts_event.as_u64(), end);
        assert_eq!(recovered.volume, Quantity::from(2));
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn recess_increment_without_close_endpoint_is_not_allocated_to_the_reopen() {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let mut series = ["1-MINUTE", "30-MINUTE"].map(|period| {
            let kind = test_bar_type(instrument.id, period);
            BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
        });
        let row = |time, volume| trade_snapshot("20261008", "20261008", time, volume, 100);
        // Establish a genuinely open 30m window, not merely a window
        // already rejected for a mid-window subscription start.
        let baseline = row("09:59:59", 980);
        let snapshot = TimedSnapshot::new(&baseline, &instrument).unwrap();
        source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
        for minute in 0..14 {
            let time = format!("10:{minute:02}:00");
            let frame = trade_snapshot("20261008", "20261008", &time, 981 + minute, 100);
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
            for bar in &mut series {
                while bar.deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                    bar.close(frame.received, &instrument).unwrap();
                }
                bar.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        assert!(series[1].deadline().is_some());
        let mut reopen = row("10:30:00", 1020);
        reopen.update_millis = 500;
        reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
        for frame in [
            row("10:13:59", 995),
            row("10:14:00", 998),
            row("10:14:05", 1000),
            reopen,
            row("10:30:30", 1023),
            row("10:30:59", 1023),
            row("10:31:00", 1024),
            row("10:31:59", 1025),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB")
                .unwrap().unwrap();
            if frame.volume == 1000 {
                while series[0].deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                    series[0].close(frame.received, &instrument).unwrap();
                }
                assert!(series[1].deadline().is_some());
            }
            if frame.volume == 1020 {
                assert!(matches!(observation.activity, Activity::Unallocated { quantity: 20, .. }));
            }
            if frame.update_time == "10:30:30" {
                assert!(matches!(observation.activity, Activity::Trade { quantity: 3, .. }));
            }
            if frame.update_time == "10:30:59" {
                assert!(matches!(observation.activity, Activity::NoTrade));
            }
            for bar in &mut series {
                bar.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        let now = row("10:32:02", 1025).received;
        let recovered = series[0].close(now, &instrument).unwrap().unwrap();
        assert_eq!(recovered.ts_event, row("10:32:00", 0).received);
        assert_eq!(recovered.volume, Quantity::from(2));
        assert!(series[0].deadline().is_none());
        assert!(series[1].deadline().is_none());
    }

    #[rstest]
    #[case(0, true)]
    #[case(30, true)]
    #[case(58, true)]
    #[case(59, true)]
    fn ordinary_planned_bar_does_not_require_tail_evidence(
        #[case] last_second: u64,
        #[case] publish: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let first = Observation {
            session,
            timestamp: session.start,
            received: (session.start).into(),
            activity: Activity::Trade { price: Price::from("100"), quantity: 2 },
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        bars.ingest_on_day(first, &plan);
        let tail = Observation {
            timestamp: session.start + last_second * sessions::SECOND,
            activity: Activity::NoTrade,
            ..first
        };
        if last_second != 0 {
            bars.ingest_on_day(tail, &plan);
        }
        let end = session.start + sessions::MINUTE;
        assert!(bars.close(end.into(), &instrument).unwrap().is_none());
        let bar = bars.close((end + trade_snapshots::CLOSE_DELAY).into(), &instrument).unwrap();
        assert_eq!(bar.map(|bar| bar.volume), publish.then_some(Quantity::from(2)));
        // Neither a published nor a retired incomplete window can reopen.
        bars.ingest_on_day(Observation { timestamp: end - sessions::SECOND, ..first }, &plan);
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case::exact_close(60, 0, true)]
    #[case::last_second_is_not_close(59, 0, false)]
    #[case::earlier(30, 0, false)]
    #[case::half_second_after_open(60, 500, false)]
    #[case::late_open(60, 1000, false)]
    #[case::both_missing(30, 1000, false)]
    fn bar_spanning_a_recess_requires_independent_phase_edges(
        #[case] tail_second: u64,
        #[case] reopen_millis: u64,
        #[case] publish: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let mut sessions = phases.iter().filter(|phase| phase.is_continuous())
            .map(|phase| plan.session_for_phase(phase).unwrap().0);
        let morning = sessions.next().unwrap();
        let reopen = sessions.next().unwrap();
        let kind = test_bar_type(instrument.id, "30-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let observe = |session, timestamp, activity| Observation {
            session, timestamp, received: timestamp.into(), activity, continuous_delta: None, opening_prefix: false, opening_auction: None, day_extrema: None,
        };
        let trade = Activity::Trade { price: Price::from("100"), quantity: 1 };
        let minute = sessions::MINUTE;
        let second = sessions::SECOND;
        // 10:00..10:15 + 10:30..10:45: one 30-minute trading-time window.
        let start = morning.end - 15 * minute;
        for timestamp in (start..morning.end).step_by(minute as usize) {
            bars.ingest_on_day(observe(morning, timestamp, trade), &plan);
        }
        bars.ingest_on_day(observe(morning, morning.end - minute + tail_second * second, Activity::NoTrade), &plan);
        bars.ingest_on_day(observe(reopen, reopen.start + reopen_millis * 1_000_000, Activity::NoTrade), &plan);
        for timestamp in (reopen.start + minute..reopen.start + 15 * minute).step_by(minute as usize) {
            bars.ingest_on_day(observe(reopen, timestamp, trade), &plan);
        }
        let end = reopen.start + 15 * minute;
        bars.ingest_on_day(observe(reopen, end - second, Activity::NoTrade), &plan);
        let bar = bars.close((end + trade_snapshots::CLOSE_DELAY).into(), &instrument).unwrap();
        assert_eq!(bar.map(|bar| bar.volume), publish.then_some(Quantity::from(29)));
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case(0, true, 0, 0, true)]
    #[case(0, true, 500, 0, true)]
    #[case(1, true, 0, 0, true)]
    #[case(0, false, 0, 0, true)]
    #[case(0, true, 0, 2, true)]
    fn ordinary_prior_window_is_unchanged_by_following_sampled_increment(
        #[case] increment: i32,
        #[case] known_turnover: bool,
        #[case] millis: i32,
        #[case] receive_delay: u64,
        #[case] publish_previous: bool,
    ) {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let mut source = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        let mut baseline = row("08:59:00", 0, 100);
        baseline.turnover = Some(Decimal::ZERO);
        let mut first = row("09:00:00", 1, 100);
        first.turnover = Some(Decimal::from(1000));
        let mut middle = row("09:00:30", 1, 100);
        middle.turnover = first.turnover;
        let mut boundary = row(if millis == 500 { "09:00:59" } else { "09:01:00" }, 1 + increment, 101);
        boundary.update_millis = millis;
        boundary.received = snapshot_timestamp(snapshot_datetime(&boundary).unwrap()).unwrap();
        boundary.received = UnixNanos::new(boundary.received.as_u64() + receive_delay * sessions::SECOND);
        boundary.turnover = known_turnover.then_some(Decimal::from(1000 + 1010 * increment));
        let mut tail = row("09:01:59", 1 + increment, 101);
        tail.turnover = boundary.turnover;
        for (index, frame) in [baseline, first, middle, boundary, tail].into_iter().enumerate() {
            let input = TimedSnapshot::new(&frame, &instrument).unwrap();
            if let Some(observation) = source.ingest_with_calendar(&input, &instrument, exchange, "RB").unwrap() {
                if index == 3 {
                    assert_eq!(observation.continuous_delta.is_some(), increment > 0 || known_turnover);
                    assert_eq!(matches!(observation.activity, Activity::NoTrade), increment == 0);
                }
                bars.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        let first_end = row("09:01:00", 0, 0).received;
        let first_bar = bars.close(row("09:01:02", 0, 0).received, &instrument).unwrap();
        assert_eq!(first_bar.map(|bar| (bar.ts_event, bar.volume, bar.close)),
            publish_previous.then_some((first_end, Quantity::from(1), Price::from("100"))));
        // Sample the positive increment at the current coordinate. A
        // zero increment does not manufacture an empty Bar.
        let second = bars.close(row("09:02:02", 0, 0).received, &instrument).unwrap();
        assert_eq!(second.map(|bar| (bar.ts_event, bar.volume, bar.open)),
            (increment > 0).then_some((row("09:02:00", 0, 0).received,
                Quantity::from(increment as u64), Price::from("101"))));
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case("09:00:59", 0, 1, "09:00:00", "09:01:00")]
    #[case("09:00:59", 500, 1, "09:01:00", "09:02:00")]
    #[case("10:14:59", 500, 1, "10:14:00", "10:15:00")]
    #[case("10:15:00", 0, 1, "10:14:00", "10:15:00")]
    #[case("10:14:59", 0, 30, "10:00:00", "10:45:00")]
    #[case("10:30:00", 0, 30, "10:00:00", "10:45:00")]
    #[case("10:30:00", 0, 15, "10:30:00", "10:45:00")]
    fn located_segment_window_keeps_exact_recess_and_half_second_boundaries(
        #[case] clock: &str,
        #[case] millis: i32,
        #[case] minutes: u64,
        #[case] start: &str,
        #[case] end: &str,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let row = |time: &str| trade_snapshot("20261008", "20261008", time, 0, 100);
        let mut frame = row(clock);
        frame.update_millis = millis;
        let timestamp = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap().as_u64();
        let phase = phases.iter().find(|phase| phase.is_continuous()
            && (phase.start.as_u64()..=phase.end.as_u64()).contains(&timestamp)).unwrap();
        let (session, _) = plan.session_for_phase(phase).unwrap();
        let window = plan.window(session, timestamp, minutes * sessions::MINUTE).unwrap();
        assert_eq!(window.start, row(start).received.as_u64());
        assert_eq!(window.end, row(end).received.as_u64());
    }

    #[rstest]
    #[case(1)]
    #[case(5)]
    #[case(15)]
    #[case(30)]
    #[case(60)]
    fn native_half_second_windows_are_monotone_on_observed_coordinate_domain(
        #[case] minutes: u64,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let day = "2026-10-09".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let step = sessions::SECOND / 2;
        let width = minutes * sessions::MINUTE;
        let mut previous = None;
        for phase in phases.iter().filter(|phase| phase.is_continuous()) {
            let (session, _) = plan.session_for_phase(phase).unwrap();
            for timestamp in (session.start..=session.end).step_by(step as usize) {
                let window = plan.window(session, timestamp, width).unwrap();
                assert!(window.start < window.end);
                assert!(window.start <= timestamp || window.start - timestamp == step);
                assert!(timestamp <= window.end);
                if let Some((start, end, elapsed)) = previous {
                    assert!(window.start >= start && window.end >= end && window.elapsed >= elapsed,
                        "mapped window regressed at {timestamp} for {minutes}m");
                }
                previous = Some((window.start, window.end, window.elapsed));
            }
        }
    }

    #[rstest]
    #[case(58_500, 59_500, 254, 10, true, true)]
    #[case(58_500, 59_500, 247, 1, true, true)]
    #[case(58_000, 60_500, 1343, 2, true, true)]
    #[case(58_000, 59_500, 1929, 1, true, true)]
    #[case(57_500, 60_500, 250, 2, true, true)]
    #[case(58_000, 61_000, 250, 2, true, true)]
    #[case(58_000, 60_500, 1500, 2, true, true)]
    fn recorded_boundary_trade_profile_preserves_ordinary_prior_window(
        #[case] previous_ms: u64,
        #[case] current_ms: u64,
        #[case] receipt_delay_ms: u64,
        #[case] quantity: i32,
        #[case] publish_prior: bool,
        #[case] publish_current: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock, volume, price| trade_snapshot("20261008", "20261008", clock, volume, price);
        let mut baseline = row("08:59:00", 0, 100);
        baseline.turnover = Some(Decimal::ZERO);
        let mut first = row("09:00:00", 1, 100);
        first.turnover = Some(1000.into());
        let make_frame = |offset: u64, volume, price, delay: u64| {
            let seconds = offset / 1000;
            let clock = format!("09:{:02}:{:02}", seconds / 60, seconds % 60);
            let mut frame = trade_snapshot("20261008", "20261008", &clock, volume, price);
            frame.update_millis = (offset % 1000) as i32;
            frame.received = UnixNanos::new(snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap().as_u64()
                + delay * 1_000_000);
            frame.turnover = Some(Decimal::from(1000 + (volume - 1) * 1050));
            frame
        };
        let prior = make_frame(previous_ms, 1, 100, 0);
        let current = make_frame(current_ms, 1 + quantity, 105, receipt_delay_ms);
        let tail = make_frame(119_000, 1 + quantity, 105, 0);
        let mut previous = None;
        for frame in [baseline, first, prior, current] {
            // Match the deterministic replay's receipt deadline ordering.
            while series[0].1.deadline().is_some_and(|at| at <= frame.received.as_u64()) {
                assert!(previous.is_none());
                previous = series[0].1.close(frame.received, &instrument).unwrap();
            }
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let cutoff = row("09:01:02", 0, 0).received;
        if previous.is_none() {
            previous = series[0].1.close(cutoff, &instrument).unwrap();
        }
        assert_eq!(previous.map(|bar| (bar.volume, bar.close)),
            publish_prior.then_some((Quantity::from(1), Price::from("100"))));
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let current = series[0].1.close(row("09:02:02", 0, 0).received, &instrument).unwrap();
        assert_eq!(current.map(|bar| (bar.volume.as_decimal(), bar.open, bar.close)),
            publish_current.then_some((Decimal::from(quantity), Price::from("105"), Price::from("105"))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case("09:00:01")]
    #[case("09:00:30")]
    #[case("09:00:59")]
    fn same_phase_positive_cross_window_increment_is_sampled_consistently(
        #[case] previous: &str,
    ) {
        use trade_snapshots::Activity;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let mut series = ["1-MINUTE", "5-MINUTE"].map(|period| {
            let kind = test_bar_type(instrument.id, period);
            BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
        });
        let mut published: [Vec<nautilus_model::data::Bar>; 2] = Default::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        let mut baseline = row("08:59:00", 0, 100);
        baseline.turnover = Some(Decimal::ZERO);
        for frame in [
            baseline,
            row("09:00:00", 1, 100),
            row(previous, 1, 100),
            row("09:01:00", 4, 105),
            row("09:01:59", 4, 105),
            row("09:02:00", 5, 98),
            row("09:02:59", 5, 98),
            row("09:03:00", 6, 110),
            row("09:03:59", 6, 110),
            row("09:04:00", 7, 103),
            row("09:04:59", 7, 103),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
                if frame.update_time == "09:01:00" {
                    // The same observed increment is sampled for every period.
                    assert!(matches!(observation.activity, Activity::Trade { quantity: 3, .. }));
                    assert_eq!(observation.continuous_delta.unwrap().previous_timestamp,
                        row(previous, 0, 0).received.as_u64());
                }
                for bars in &mut series {
                    bars.ingest_on_day(observation, source.plan().unwrap());
                }
            }
            for (bars, output) in series.iter_mut().zip(&mut published) {
                while bars.deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                    if let Some(bar) = bars.close(frame.received, &instrument).unwrap() {
                        output.push(bar);
                    }
                }
            }
        }
        let now = row("09:05:02", 0, 0).received;
        for (bars, output) in series.iter_mut().zip(&mut published) {
            while bars.deadline().is_some_and(|deadline| deadline <= now.as_u64()) {
                if let Some(bar) = bars.close(now, &instrument).unwrap() {
                    output.push(bar);
                }
            }
        }
        let [minutes, five] = published;
        assert_eq!(five.len(), 1);
        let five = &five[0];
        assert_eq!(five.ts_event, row("09:05:00", 0, 0).received);
        assert_eq!(five.volume, Quantity::from(7));
        assert_eq!([five.open, five.high, five.low, five.close],
            [100, 110, 98, 103].map(|value| Price::from_decimal_dp(Decimal::from(value), 0).unwrap()));
        assert_eq!(minutes.len(), 5);
        assert_eq!(minutes[0].open, five.open);
        assert_eq!(minutes[0].volume, Quantity::from(1));
        assert_eq!(minutes[1].volume, Quantity::from(3));
        assert_eq!(minutes[1].open, Price::from("105"));
        assert_eq!(minutes.last().unwrap().close, five.close);
        assert_eq!(minutes.iter().map(|bar| bar.high).max().unwrap(), five.high);
        assert_eq!(minutes.iter().map(|bar| bar.low).min().unwrap(), five.low);
        assert_eq!(minutes.iter().map(|bar| bar.volume.as_decimal()).sum::<Decimal>(), five.volume.as_decimal());
    }


    #[rstest]
    #[case(false)]
    #[case(true)]
    fn direct_bar_ohlc_excludes_carried_prices_when_the_window_has_trades(
        #[case] traded: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let mut series = ["1-MINUTE", "5-MINUTE"].map(|period| {
            let kind = test_bar_type(instrument.id, period);
            BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
        });
        let second = sessions::SECOND;
        let observe = |offset: u64, activity| Observation {
            session,
            timestamp: session.start + offset * second,
            received: (session.start + offset * second).into(),
            activity,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        let trade = |price| Activity::Trade { price, quantity: 2 };
        // Establish the preceding complete 5m at a different price.
        for offset in [0, 60, 120, 180, 240] {
            for bars in &mut series {
                bars.ingest_on_day(observe(offset, trade(Price::from("100"))), &plan);
                bars.ingest_on_day(observe(offset + 59, Activity::NoTrade), &plan);
            }
        }
        let cutoff = UnixNanos::new(session.start + 300 * second + trade_snapshots::CLOSE_DELAY);
        for bars in &mut series {
            while bars.deadline().is_some_and(|at| at <= cutoff.as_u64()) {
                assert!(bars.close(cutoff, &instrument).unwrap().is_some());
            }
        }

        // Empty child windows are absent, not carried-price Bars.
        // Their time still belongs to the fixed five-minute parent.
        for offset in [300, 360, 420, 480, 540] {
            let activity = if traded && offset == 360 {
                trade(Price::from("110"))
            } else if traded && offset == 480 {
                trade(Price::from("112"))
            } else {
                Activity::NoTrade
            };
            for bars in &mut series {
                bars.ingest_on_day(observe(offset, activity), &plan);
                bars.ingest_on_day(observe(offset + 59, Activity::NoTrade), &plan);
            }
        }
        let now = UnixNanos::new(session.start + 600 * second + trade_snapshots::CLOSE_DELAY);
        let [one, five] = &mut series;
        let mut children = Vec::new();
        while one.deadline().is_some() {
            children.push(one.close(now, &instrument).unwrap().unwrap());
        }
        let parent = five.close(now, &instrument).unwrap();
        if traded {
            let parent = parent.unwrap();
            assert_eq!(children.len(), 2);
            assert_eq!(children[0].ts_event.as_u64(), session.start + 420 * second);
            assert_eq!(children[1].ts_event.as_u64(), session.start + 540 * second);
            assert_eq!(parent.ts_event.as_u64(), session.start + 600 * second);
            assert_eq!(parent.volume, Quantity::from(4));
            assert_eq!(parent.volume.as_decimal(), children.iter().map(|bar| bar.volume.as_decimal()).sum::<Decimal>());
            assert_eq!([parent.open, parent.high, parent.low, parent.close],
                [Price::from("110"), Price::from("112"), Price::from("110"), Price::from("112")]);
            assert_eq!(parent.open, children[0].open);
            assert_eq!(parent.high, children.iter().map(|bar| bar.high).max().unwrap());
            assert_eq!(parent.low, children.iter().map(|bar| bar.low).min().unwrap());
            assert_eq!(parent.close, children.last().unwrap().close);
        } else {
            assert!(children.is_empty());
            assert!(parent.is_none());
        }
        assert!(five.deadline().is_none());
    }

    #[test]
    fn ordered_pending_windows_preserve_unaffected_prefix_and_recovery() {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let second = sessions::SECOND;
        let observe = |offset: u64, activity| Observation {
            session,
            timestamp: session.start + offset * second,
            received: (session.start + offset * second).into(),
            activity,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        let trade = |price| Activity::Trade { price, quantity: 2 };
        // Three pending windows, as can occur while a cutoff prefix is
        // being drained. No fixed two-window capacity is assumed.
        for offset in [0, 60, 120] {
            bars.ingest_on_day(observe(offset, trade(Price::from("100"))), &plan);
            bars.ingest_on_day(observe(offset + 59, Activity::NoTrade), &plan);
        }
        bars.ingest_on_day(observe(180, Activity::Unallocated {
            quantity: 5,
            previous_session: session,
            previous_timestamp: session.start + 179 * second,
        }), &plan);
        bars.ingest_on_day(observe(239, trade(Price::from("110"))), &plan);
        bars.ingest_on_day(observe(240, trade(Price::from("105"))), &plan);
        bars.ingest_on_day(observe(299, Activity::NoTrade), &plan);

        let now = UnixNanos::new(session.start + 300 * second + trade_snapshots::CLOSE_DELAY);
        let first_cutoff = UnixNanos::new(session.start + 60 * second + trade_snapshots::CLOSE_DELAY);
        let first = bars.close_at(first_cutoff, now, &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event.as_u64(), session.start + 60 * second);
        assert_eq!(first.volume, Quantity::from(2));
        assert!(bars.close_at(first_cutoff, now, &instrument).unwrap().is_none());
        let next = bars.close_at(now, now, &instrument).unwrap().unwrap();
        assert_eq!(next.ts_event.as_u64(), session.start + 120 * second);
        assert_eq!(next.volume, Quantity::from(2));
        let recovered = bars.close_at(now, now, &instrument).unwrap().unwrap();
        assert_eq!(recovered.ts_event.as_u64(), session.start + 300 * second);
        assert_eq!(recovered.volume, Quantity::from(2));
        assert_eq!(recovered.close, Price::from("105"));
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn draining_a_cutoff_cannot_close_a_window_that_became_due_later() {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        for second in [0, 59, 60, 119] {
            bars.ingest_on_day(Observation {
                session,
                timestamp: session.start + second * sessions::SECOND,
                received: (session.start + second * sessions::SECOND).into(),
                activity: Activity::Trade { price: Price::from("100"), quantity: 1 },
                continuous_delta: None,
                opening_prefix: false, opening_auction: None,
                day_extrema: None,
            }, &plan);
        }
        let first_end = session.start + sessions::MINUTE;
        let second_end = first_end + sessions::MINUTE;
        let cutoff = UnixNanos::new(first_end + trade_snapshots::CLOSE_DELAY);
        let now = UnixNanos::new(second_end + trade_snapshots::CLOSE_DELAY);
        let first = bars.close_at(cutoff, now, &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event.as_u64(), first_end);
        assert_eq!(first.ts_init, now);
        assert!(bars.close_at(cutoff, now, &instrument).unwrap().is_none());
        assert_eq!(bars.deadline(), Some(now.as_u64()));
        let second = bars.close_at(now, now, &instrument).unwrap().unwrap();
        assert_eq!(second.ts_event.as_u64(), second_end);
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn ordinary_later_window_does_not_require_near_start_snapshot() {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let observe = |second: u64, activity| Observation {
            session,
            timestamp: session.start + second * sessions::SECOND,
            received: (session.start + second * sessions::SECOND).into(),
            activity,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        let trade = Activity::Trade { price: Price::from("100"), quantity: 1 };
        // A zero prefix before any observed trade is valid coverage even
        // though it cannot seed OHLCV. The first actual trade sets the open.
        bars.ingest_on_day(observe(0, Activity::NoTrade), &plan);
        assert!(bars.deadline().is_none());
        bars.ingest_on_day(observe(30, trade), &plan);
        bars.ingest_on_day(observe(59, Activity::NoTrade), &plan);
        // The subscription already has an observed continuous phase.
        // Silence at the next window's start is not a new subscription gap.
        bars.ingest_on_day(observe(70, Activity::NoTrade), &plan);
        bars.ingest_on_day(observe(90, trade), &plan);
        bars.ingest_on_day(observe(119, Activity::NoTrade), &plan);
        bars.ingest_on_day(observe(120, trade), &plan);
        bars.ingest_on_day(observe(179, Activity::NoTrade), &plan);
        let now = (session.start + 182 * sessions::SECOND).into();
        let first = bars.close(now, &instrument).unwrap().unwrap();
        let second = bars.close(now, &instrument).unwrap().unwrap();
        let recovered = bars.close(now, &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event.as_u64(), session.start + 60 * sessions::SECOND);
        assert_eq!(second.ts_event.as_u64(), session.start + 120 * sessions::SECOND);
        assert_eq!(recovered.ts_event.as_u64(), session.start + 180 * sessions::SECOND);
        assert_eq!(first.volume, Quantity::from(1));
        assert_eq!(second.volume, Quantity::from(1));
        assert_eq!(recovered.volume, Quantity::from(1));
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn zero_volume_windows_do_not_publish_before_or_after_a_trade() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut source = TestBarObservations::default();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let row = |time: &str, volume: i32, price: i32| {
            trade_snapshot("20261008", "20261008", time, volume, price)
        };
        for frame in [
            row("08:59:00", 0, 80),
            row("09:00:00", 0, 80),
            row("09:00:59", 0, 80),
            row("09:01:00", 1, 100),
            row("09:01:59", 1, 150),
            row("09:02:00", 1, 150),
            row("09:02:59", 1, 150),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
                bars.ingest_on_day(observation, source.plan().unwrap());
            }
            if frame.update_time == "09:00:59" {
                assert!(bars.deadline().is_none());
            }
        }
        let now = row("09:03:02", 1, 150).received;
        let traded = bars.close(now, &instrument).unwrap().unwrap();
        assert_eq!(traded.ts_event, row("09:02:00", 0, 0).received);
        assert_eq!(traded.volume, Quantity::from(1));
        assert_eq!([traded.open, traded.high, traded.low, traded.close], [Price::from("100"); 4]);
        assert!(bars.close(now, &instrument).unwrap().is_none());
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn planned_sparse_bars_sample_positive_quantity_without_filling_empty_windows() {
        let calendar = test_calendar();
        let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let mut trades = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        for (time, volume, price) in [
            ("08:59:00", 0, 80),
            ("09:00:00", 1, 100),
            ("09:00:30", 1, 100),
            ("09:00:59", 1, 100),
            ("09:01:00", 1, 100),
            ("09:01:30", 1, 100),
            ("09:01:59", 1, 100),
            ("09:03:10", 5, 120),
            ("09:03:50", 5, 120),
            ("09:04:00", 5, 120),
            ("09:04:50", 5, 120),
            ("09:04:59", 5, 120),
            ("09:05:00", 6, 99),
            ("09:05:50", 7, 98),
            ("09:05:59", 7, 98),
        ] {
            let snapshot = row(time, volume, price);
            let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            if let Some(observation) = trades
                .ingest_with_calendar(&input, &instrument, calendar, "RB")
                .unwrap()
            {
                series.ingest_on_day(observation, trades.plan().unwrap());
            }
        }
        let now = row("09:06:02", 7, 98).received;
        let first = series.close(now, &instrument).unwrap().unwrap();
        let sparse = series.close(now, &instrument).unwrap().unwrap();
        let recovered = series.close(now, &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event, row("09:01:00", 0, 0).received);
        assert_eq!(first.volume.as_decimal(), Decimal::ONE);
        // No invented intermediate Bars; the observed quantity is sampled
        // in the later window, not retrospectively distributed.
        assert_eq!(sparse.ts_event, row("09:04:00", 0, 0).received);
        assert_eq!(sparse.volume, Quantity::from(4));
        assert_eq!(sparse.open, Price::from("120"));
        assert_eq!(recovered.ts_event, row("09:06:00", 0, 0).received);
        assert_eq!(recovered.volume.as_decimal(), Decimal::from(2));
        assert!(series.close(now, &instrument).unwrap().is_none());
    }

    #[test]
    fn shfe_bar_attribution_moves_the_last_half_second_at_an_interior_minute() {
        let calendar = test_calendar();
        let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let mut trades = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        for (time, millis, volume, price) in [
            ("08:59:00", 0, 0, 99),
            ("09:00:00", 0, 1, 100),
            ("09:00:59", 0, 3, 101),
            ("09:00:59", 500, 8, 102),
            ("09:01:00", 0, 11, 103),
            ("09:01:59", 0, 13, 104),
        ] {
            let mut snapshot = row(time, volume, price);
            snapshot.update_millis = millis;
            snapshot.received = snapshot_timestamp(snapshot_datetime(&snapshot).unwrap()).unwrap();
            let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            if let Some(observation) = trades
                .ingest_with_calendar(&input, &instrument, calendar, "RB")
                .unwrap()
            {
                bars.ingest_on_day(observation, trades.plan().unwrap());
            }
        }
        let publish_at = row("09:02:02", 0, 1).received;
        let first = bars.close(publish_at, &instrument).unwrap().unwrap();
        let second = bars.close(publish_at, &instrument).unwrap().unwrap();
        assert_eq!(first.ts_event, row("09:01:00", 0, 1).received);
        assert_eq!(
            (first.close, first.volume.as_decimal()),
            (Price::from("101"), Decimal::from(3))
        );
        assert_eq!(second.ts_event, row("09:02:00", 0, 1).received);
        assert_eq!(
            (second.open, second.volume.as_decimal()),
            (Price::from("102"), Decimal::from(10))
        );

        let plan = trades.plan().unwrap();
        let mut before_recess = row("10:14:59", 0, 1);
        before_recess.update_millis = 500;
        let timestamp = snapshot_timestamp(snapshot_datetime(&before_recess).unwrap()).unwrap();
        let phase = calendar.session_at("RB", timestamp).unwrap().unwrap();
        let (session, _) = plan.session_for_phase(phase).unwrap();
        let closing = plan
            .window(session, timestamp.as_u64(), sessions::MINUTE)
            .unwrap();
        assert_eq!(closing.end, row("10:15:00", 0, 1).received.as_u64());
    }

    #[rstest]
    #[case(
        "20261008",
        "20:59:00",
        "21:00:00",
        "21:00:30",
        "21:01:02",
        Some(22_000),
        20
    )]
    #[case(
        "20261008",
        "20:59:00",
        "21:00:00",
        "21:00:30",
        "21:01:02",
        Some(21_999),
        0
    )]
    #[case("20261008", "20:59:00", "21:00:00", "21:00:30", "21:01:02", None, 0)]
    #[case(
        "20261009",
        "08:59:00",
        "09:00:00",
        "09:00:30",
        "09:01:02",
        Some(22_000),
        0
    )]
    fn opening_bar_requires_verified_auction_and_supported_attribution(
        #[case] civil_day: &str,
        #[case] auction: &str,
        #[case] start: &str,
        #[case] later: &str,
        #[case] publish_at: &str,
        #[case] turnover: Option<i32>,
        #[case] expected_auction: u64,
    ) {
        let calendar = test_calendar();
        let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(bar_type, BarPeriod::Intraday(sessions::MINUTE));
        let mut trades = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot(civil_day, "20261009", time, volume, price);
        let before_time = if auction == "20:59:00" { "20:58:59" } else { "08:58:59" };
        let mut before = row(before_time, 0, 110);
        before.turnover = Some(Decimal::ZERO);
        let mut matching = row(auction, 20, 110);
        matching.turnover = turnover.map(Decimal::from);
        for snapshot in [
            before,
            matching.clone(),
            matching,
            row(start, 22, 101),
            row(later, 23, 103),
            row(if start == "21:00:00" { "21:00:59" } else { "09:00:59" }, 23, 103),
        ] {
            let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            if let Some(observation) = trades
                .ingest_with_calendar(&input, &instrument, calendar, "RB")
                .unwrap()
            {
                bars.ingest_on_day(observation, trades.plan().unwrap());
            }
        }
        let bar = bars
            .close(row(publish_at, 23, 103).received, &instrument)
            .unwrap();
        if expected_auction == 0 {
            assert!(bar.is_none(), "unknown or unsupported auction cannot publish a complete opening bar");
            assert!(bars.deadline().is_none());
            return;
        }
        let bar = bar.unwrap();
        assert_eq!(bar.volume.as_decimal(), Decimal::from(3 + expected_auction));
        let expected_open = if expected_auction > 0 { 110 } else { 101 };
        assert_eq!(
            [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
            [expected_open, expected_open.max(103), 101, 103].map(Decimal::from)
        );
    }

    fn ingest_calendar_days(
        bars: &mut BarSeries,
        instrument: &FuturesContract,
        exchange: &ExchangeCalendar,
        days: &[&str],
    ) -> (UnixNanos, u64) {
        use trade_snapshots::{Activity, AuctionTrade, Observation};

        let mut last_close = 0;
        let mut quantity = 0;
        for (index, day) in days.iter().enumerate() {
            let day = day.parse::<Date>().unwrap();
            let phases = exchange.sessions("RB", day).unwrap();
            let plan = sessions::TradingDay::new(phases).unwrap();
            let price = Price::from_decimal_dp(Decimal::from(100 + index as u64), 0).unwrap();
            let low = Price::from_decimal_dp(Decimal::from(90 + index as u64), 0).unwrap();
            let high = Price::from_decimal_dp(Decimal::from(120 - index as u64), 0).unwrap();
            for phase in phases.iter().filter(|phase| phase.is_continuous()) {
                let (session, _) = plan.session_for_phase(phase).unwrap();
                for timestamp in (session.start..session.end).step_by(sessions::MINUTE as usize) {
                    let auction = plan.is_first(session) && timestamp == session.start;
                    bars.ingest_planned(
                        Observation {
                            session,
                            timestamp,
                            received: (timestamp).into(),
                            activity: Activity::Trade { price, quantity: 1 },
                            continuous_delta: None,
                            opening_prefix: auction,
                            opening_auction: auction.then(|| AuctionTrade {
                                price: Price::from("101"),
                                quantity: 1,
                            }),
                            day_extrema: Some((low, high)),
                        },
                        &plan,
                        exchange,
                        "RB",
                        instrument,
                    )
                    .unwrap();
                    quantity += 1 + u64::from(auction);
                }
                bars.ingest_planned(
                    Observation {
                        session,
                        timestamp: session.end,
                        received: (session.end).into(),
                        activity: Activity::NoTrade,
                        continuous_delta: None,
                        opening_prefix: false, opening_auction: None,
                        day_extrema: Some((low, high)),
                    },
                    &plan, exchange, "RB", instrument,
                ).unwrap();
                last_close = session.end;
            }
        }
        (UnixNanos::new(last_close), quantity)
    }

    #[rstest]
    #[case("1-DAY", &["2026-10-09"], 346)]
    #[case("2-DAY", &["2026-10-08", "2026-10-09"], 572)]
    #[case("1-WEEK", &["2026-10-08", "2026-10-09"], 572)]
    #[case("2-WEEK", &["2026-09-28", "2026-09-29", "2026-09-30", "2026-10-08", "2026-10-09"], 1490)]
    fn calendar_bars_close_at_the_last_trading_session(
        #[case] period: &str,
        #[case] days: &[&str],
        #[case] expected_volume: u64,
    ) {
        let root = std::path::Path::new("config/calendar");
        let calendar = TradingCalendar::load(root).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, period);
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let (close, quantity) = ingest_calendar_days(&mut bars, &instrument, exchange, days);
        assert_eq!(quantity, expected_volume);
        assert_eq!(
            bars.deadline(),
            Some(close.as_u64() + trade_snapshots::CLOSE_DELAY)
        );
        assert!(bars.close(close, &instrument).unwrap().is_none());
        let at = UnixNanos::new(bars.deadline().unwrap());
        let bar = bars.close(at, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, close);
        assert_eq!(bar.volume.as_decimal(), Decimal::from(expected_volume));
        let last_price = Decimal::from(99 + days.len() as u64);
        assert_eq!(
            [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
            [
                Decimal::from(101),
                Decimal::from(120),
                Decimal::from(90),
                last_price
            ],
        );
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case::rebar("rb2701", "20261202", "20261203", ["22:13:25", "22:13:26"], [67915, 3079, 3068, 3082])]
    #[case::bitumen("bu2701", "20261203", "20261204", ["22:38:25", "22:38:26"], [91711, 4382, 4344, 4407])]
    #[case::hot_rolled_coil("hc2701", "20261203", "20261204", ["22:38:24", "22:38:25"], [84063, 3213, 3192, 3217])]
    fn calendar_bar_uses_captured_day_extrema_without_repricing_the_minute(
        #[case] symbol: &str,
        #[case] action_day: &str,
        #[case] trading_day: &str,
        #[case] update_times: [&str; 2],
        #[case] values: [i32; 4],
    ) {
        use trade_snapshots::{Activity, Observation};

        let [first_time, second_time] = update_times;
        let [volume, last, low, high] = values;
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = shfe_test_instrument(symbol);
        let product = symbol
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .to_ascii_uppercase();
        let mut series = ["1-DAY", "1-MINUTE"].map(|period| {
            let bar_type = test_bar_type(instrument.id, period);
            BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap())
        });
        let price = |value: i32| Price::from_decimal_dp(value.into(), 0).unwrap();
        let trade_price = price(last);
        let mut trades = TestBarObservations::default();
        let mut ingest = |row: &QuoteSnapshot| {
            let snapshot = TimedSnapshot::new(row, &instrument).unwrap();
            trades
                .ingest_with_calendar(&snapshot, &instrument, exchange, &product)
                .unwrap()
                .unwrap()
        };
        // SimNow snapshots with unchanged cumulative volume. The
        // captured range is replayed inside a controlled full-day sequence.
        let mut quote = trade_snapshot(action_day, trading_day, first_time, volume, last);
        quote.instrument_id = symbol.into();
        quote.day_high = Some(high.into());
        quote.day_low = Some(low.into());
        assert!(matches!(ingest(&quote).activity, Activity::Rebase));
        quote.update_time = second_time.into();
        quote.received = snapshot_timestamp(snapshot_datetime(&quote).unwrap()).unwrap();
        let captured = ingest(&quote);
        assert!(matches!(captured.activity, Activity::NoTrade));
        assert_eq!(captured.day_extrema, Some((price(low), price(high))));
        quote.day_low = Some((last + 1).into());
        assert_eq!(ingest(&quote).day_extrema, None);

        let phases = exchange
            .sessions(&product, captured.session.trading_day)
            .unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let mut quantity = 0_u64;
        let captured_minute = captured.timestamp / sessions::MINUTE * sessions::MINUTE;
        series[1].ingest_on_day(
            Observation {
                timestamp: captured_minute,
                activity: Activity::Trade {
                    price: trade_price,
                    quantity: 1,
                },
                ..captured
            },
            &plan,
        );
        series[1].ingest_on_day(captured, &plan);
        series[1].ingest_on_day(
            Observation { timestamp: captured_minute + 59 * sessions::SECOND, ..captured },
            &plan,
        );
        for phase in phases.iter().filter(|phase| phase.is_continuous()) {
            let (session, _) = plan.session_for_phase(phase).unwrap();
            for timestamp in (session.start..session.end).step_by(sessions::MINUTE as usize) {
                series[0]
                    .ingest_planned(
                        Observation {
                            session,
                            timestamp,
                            received: (timestamp).into(),
                            activity: Activity::Trade {
                                price: trade_price,
                                quantity: 1,
                            },
                            continuous_delta: None,
                            opening_prefix: false, opening_auction: None,
                            day_extrema: (timestamp == captured_minute)
                                .then(|| (price(low - 3), price(high + 3))),
                        },
                        &plan,
                        exchange,
                        &product,
                        &instrument,
                    )
                    .unwrap();
                quantity += 1;
                if timestamp == captured_minute {
                    series[0]
                        .ingest_planned(captured, &plan, exchange, &product, &instrument)
                        .unwrap();
                    // A synthetically changed LastPrice with unchanged volume
                    // cannot replace a verified range around the actual trade.
                    series[0]
                        .ingest_planned(
                            Observation {
                                day_extrema: Some((price(high + 1), price(high + 5))),
                                ..captured
                            },
                            &plan, exchange, &product, &instrument,
                        )
                        .unwrap();
                }
            }
            series[0].ingest_planned(
                Observation {
                    session,
                    timestamp: session.end,
                    received: (session.end).into(),
                    activity: Activity::NoTrade,
                    continuous_delta: None,
                    opening_prefix: false, opening_auction: None,
                    day_extrema: None,
                },
                &plan, exchange, &product, &instrument,
            ).unwrap();
        }
        let [daily, minute] = series.map(|mut bars| {
            let deadline = bars.deadline().unwrap();
            bars.close(deadline.into(), &instrument).unwrap().unwrap()
        });
        assert_eq!((daily.open, daily.close), (trade_price, trade_price));
        assert_eq!((daily.low, daily.high), (price(low), price(high)));
        assert_eq!(daily.volume.as_decimal(), Decimal::from(quantity));
        assert_eq!(
            (minute.open, minute.high, minute.low, minute.close),
            (trade_price, trade_price, trade_price, trade_price)
        );
        assert_eq!(minute.volume.as_decimal(), Decimal::ONE);
    }

    #[test]
    fn calendar_bars_reject_missing_market_days_and_unverified_calendar_ranges() {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "2-DAY");
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let (close, _) = ingest_calendar_days(&mut bars, &instrument, exchange, &["2026-10-09"]);
        assert!(
            bars.close(
                UnixNanos::new(close.as_u64() + trade_snapshots::CLOSE_DELAY),
                &instrument
            )
            .unwrap()
            .is_none()
        );

        let partial = test_calendar();
        let exchange = partial.exchange(CtpExchange::Shfe).unwrap();
        let day = "2026-10-12".parse().unwrap();
        let error = periods::CalendarWindow::new(
            periods::CalendarPeriod::Weeks(1),
            day,
            exchange,
            "RB",
            &instrument,
        )
        .err()
        .unwrap();
        assert!(
            error
                .to_string()
                .contains("outside known calendar coverage")
        );
    }

    #[test]
    fn calendar_week_starts_with_the_friday_night_of_the_following_business_week() {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let friday = "2026-10-09".parse().unwrap();
        let monday = "2026-10-12".parse().unwrap();
        let night_start = snapshot_timestamp("2026-10-09T21:00:00".parse().unwrap()).unwrap();
        let phase = exchange.session_at("RB", night_start).unwrap().unwrap();
        assert_eq!(phase.trading_day, monday);
        let plan = sessions::TradingDay::new(exchange.sessions("RB", monday).unwrap()).unwrap();
        let (session, _) = plan.session_for_phase(phase).unwrap();
        let calendar_window = periods::CalendarWindow::new(
            periods::CalendarPeriod::Weeks(1),
            monday,
            exchange,
            "RB",
            &instrument,
        )
        .unwrap();
        assert!(!calendar_window.contains(friday));
        let window = calendar_window
            .window(session, night_start.as_u64())
            .unwrap();
        assert_eq!(window.start, night_start.as_u64());
        assert_eq!(window.elapsed, 0);
        let friday_close = snapshot_timestamp("2026-10-16T15:00:00".parse().unwrap()).unwrap();
        assert_eq!(window.end, friday_close.as_u64());
    }

    #[test]
    fn a_gap_retires_pending_intraday_windows_without_reopening_closed_bars() {
        use trade_snapshots::{Activity, Observation};
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let start = trade_snapshot("20261008", "20261008", "09:00:00", 0, 100).received.as_u64();
        let session = sessions::Session {
            start,
            end: start + 10 * sessions::MINUTE,
            trading_day: "2026-10-08".parse().unwrap(),
        };
        let trade = |timestamp| Observation {
            session,
            timestamp,
            received: (timestamp).into(),
            activity: Activity::Trade { price: Price::from("100"), quantity: 1 },
            day_extrema: None,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
        };
        let first_end = start + sessions::MINUTE;
        let second_end = first_end + sessions::MINUTE;
        series.ingest(trade(start));
        series.ingest(trade(first_end - sessions::SECOND));
        assert!(series.close((first_end + 2 * sessions::SECOND).into(), &instrument).unwrap().is_some());
        series.ingest(trade(first_end + 3 * sessions::SECOND));
        assert!(series.deadline().is_some());
        series.interrupt();
        assert!(series.deadline().is_none());
        series.ingest(trade(start));
        series.ingest(trade(first_end + 5 * sessions::SECOND));
        assert!(series.deadline().is_none());
        series.ingest(trade(second_end));
        series.ingest(trade(second_end + 59 * sessions::SECOND));
        assert!(series.close((second_end + sessions::MINUTE + 2 * sessions::SECOND).into(), &instrument).unwrap().is_some());
    }

    #[test]
    fn a_front_gap_during_continuous_trading_discards_the_open_calendar_bar() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "1-DAY");
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let mut trades = TestBarObservations::default();
        let row = |time, volume| trade_snapshot("20261008", "20261008", time, volume, 100);
        for snapshot in [row("08:59:00", 0), row("09:00:00", 1)] {
            let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            if let Some(observation) = trades
                .ingest_with_calendar(&input, &instrument, exchange, "RB")
                .unwrap()
            {
                bars.ingest_planned(
                    observation,
                    trades.plan().unwrap(),
                    exchange,
                    "RB",
                    &instrument,
                )
                .unwrap();
            }
        }
        assert!(bars.deadline().is_some());
        trades.disconnected();
        bars.interrupt();
        let raw = row("09:00:02", 4);
        let observation = trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&raw, &instrument).unwrap(),
                &instrument,
                exchange,
                "RB",
            )
            .unwrap()
            .unwrap();
        assert!(matches!(
            observation.activity,
            trade_snapshots::Activity::Rebase
        ));
        bars.ingest_planned(
            observation,
            trades.plan().unwrap(),
            exchange,
            "RB",
            &instrument,
        )
        .unwrap();
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn calendar_day_groups_end_at_the_last_session_before_contract_expiry() {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let mut instrument = instrument();
        instrument.expiration_ns =
            snapshot_timestamp("2026-10-08T23:59:59".parse().unwrap()).unwrap();
        let bar_type = test_bar_type(instrument.id, "2-DAY");
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let (close, _) = ingest_calendar_days(&mut bars, &instrument, exchange, &["2026-10-08"]);
        let bar = bars
            .close(
                UnixNanos::new(close.as_u64() + trade_snapshots::CLOSE_DELAY),
                &instrument,
            )
            .unwrap()
            .unwrap();
        assert_eq!(bar.ts_event, close);
        assert_eq!(bar.volume.as_decimal(), Decimal::from(226));
    }

    struct ReplayBars {
        series: BarSeries,
        snapshots: TestBarObservations,
    }

    impl ReplayBars {
        fn new(id: InstrumentId, period: &str) -> Self {
            let bar_type = test_bar_type(id, period);
            Self {
                series: BarSeries::new(bar_type, bars::period(bar_type, id).unwrap()),
                snapshots: TestBarObservations::default(),
            }
        }

        fn ingest(&mut self, row: &QuoteSnapshot, instrument: &FuturesContract) -> Result<()> {
            if let Some(input) = self
                .snapshots
                .ingest(&TimedSnapshot::new(row, instrument)?, instrument)?
            {
                self.series.ingest(input);
            }
            Ok(())
        }

        fn deadline(&self) -> Option<u64> {
            self.series.deadline()
        }

        fn close(
            &mut self,
            now: UnixNanos,
            instrument: &FuturesContract,
        ) -> Result<Option<nautilus_model::data::Bar>> {
            self.series.close_legacy_fixture(now, instrument)
        }
    }

    #[test]
    fn minute_bar_uses_only_trade_volume_and_rebases_after_a_disconnect() {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, "1-MINUTE");
        let row = |time, volume, price| trade_snapshot("20261204", "20261207", time, volume, price);
        for snapshot in [
            row("20:59:59", 10, 90),
            row("21:00:15", 14, 101),
            row("21:01:00", 15, 102),
            row("21:01:10", 15, 150),
            row("21:01:20", 18, 103),
            row("21:01:50", 20, 100),
        ] {
            bars.ingest(&snapshot, &instrument).unwrap();
        }
        let boundary = row("21:02:00", 21, 104);
        assert!(
            bars.close(boundary.received, &instrument)
                .unwrap()
                .is_none()
        );
        let now = row("21:02:02", 21, 104).received;
        let bar = bars.close(now, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, boundary.received);
        assert_eq!(
            [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
            [102, 103, 100, 100].map(Decimal::from),
        );
        assert_eq!(bar.volume.as_decimal(), Decimal::from(6));
        bars.ingest(&boundary, &instrument).unwrap();
        bars = ReplayBars::new(instrument.id, "1-MINUTE");
        bars.ingest(&row("21:03:30", 200, 150), &instrument)
            .unwrap();
        bars.ingest(&row("21:03:40", 201, 152), &instrument)
            .unwrap();
        bars.ingest(&row("21:04:05", 205, 151), &instrument)
            .unwrap();
        let bar = bars
            .close(row("21:05:02", 205, 151).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.volume.as_decimal(), Decimal::from(4));
        assert_eq!(bar.open.as_decimal(), Decimal::from(151));
    }

    #[test]
    fn minute_bar_excludes_breaks_and_uses_a_new_business_day_counter() {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, "1-MINUTE");
        let row = |time, volume| trade_snapshot("20261204", "20261204", time, volume, 100);
        for snapshot in [
            row("10:13:20", 710),
            row("10:14:10", 715),
            row("10:15:03", 722),
            row("10:24:00", 722),
            row("10:30:01", 900),
            row("10:31:01", 903),
        ] {
            bars.ingest(&snapshot, &instrument).unwrap();
        }
        let first = bars
            .close(row("10:32:02", 903).received, &instrument)
            .unwrap()
            .unwrap();
        let second = bars
            .close(row("10:32:02", 903).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(first.ts_event, row("10:15:00", 0).received);
        assert_eq!(first.volume.as_decimal(), Decimal::from(5));
        assert_eq!(second.ts_event, row("10:32:00", 0).received);
        assert_eq!(second.volume.as_decimal(), Decimal::from(3));
        assert!(bars.deadline().is_none());
        let night = |time, volume| trade_snapshot("20261204", "20261207", time, volume, 99);
        bars.ingest(&night("21:00:10", 5), &instrument).unwrap();
        bars.ingest(&night("21:01:00", 7), &instrument).unwrap();
        let bar = bars
            .close(night("21:02:02", 7).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.volume.as_decimal(), Decimal::from(2));
    }

    #[test]
    fn minute_bar_rejects_a_silent_gap_and_a_counter_regression() {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, "1-MINUTE");
        let row = |time, volume| trade_snapshot("20261204", "20261204", time, volume, 100);
        for snapshot in [
            row("09:00:01", 100),
            row("09:01:40", 170),
            row("09:01:50", 175),
            row("09:02:10", 180),
            row("09:02:15", 12),
            row("09:02:30", 179),
            row("09:03:00", 182),
            row("09:04:00", 183),
        ] {
            bars.ingest(&snapshot, &instrument).unwrap();
        }
        let bar = bars
            .close(row("09:05:02", 183).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.ts_event, row("09:05:00", 0).received);
        assert_eq!(bar.volume.as_decimal(), Decimal::ONE);
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case("20261204", "20261207", "20:59:00", "21:00:00", "21:00:15", "21:01:02")]
    #[case("20261207", "20261207", "08:59:00", "09:00:00", "09:00:15", "09:01:02")]
    fn minute_bar_excludes_auction_prints_from_the_first_continuous_window(
        #[case] action_day: &str,
        #[case] trading_day: &str,
        #[case] auction: &str,
        #[case] open: &str,
        #[case] later: &str,
        #[case] close: &str,
    ) {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, "1-MINUTE");
        let row =
            |time, volume, price| trade_snapshot(action_day, trading_day, time, volume, price);
        let opening_balance = row(auction, 7207, 90);
        bars.ingest(&opening_balance, &instrument).unwrap();
        bars.ingest(&opening_balance, &instrument).unwrap();
        assert!(bars.deadline().is_none());
        bars.ingest(&row(open, 7267, 102), &instrument).unwrap();
        bars.ingest(&row(later, 7272, 103), &instrument).unwrap();
        let bar = bars
            .close(row(close, 0, 0).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(
            [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
            [102, 103, 102, 103].map(Decimal::from)
        );
        assert_eq!(bar.volume.as_decimal(), Decimal::from(65));
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case("rb2701.SHFE", true)]
    #[case("hc2701.SHFE", true)]
    #[case("bu2701.SHFE", true)]
    #[case("au2702.SHFE", false)]
    #[case("rb2701.DCE", false)]
    fn minute_bar_accepts_only_the_supported_product_profiles(
        #[case] instrument: &str,
        #[case] supported: bool,
    ) {
        assert_eq!(
            bars::supports_instrument(instrument.parse().unwrap()),
            supported
        );
    }

    #[rstest]
    #[case("hc2701")]
    #[case("bu2701")]
    fn minute_bar_uses_each_contracts_own_snapshots(#[case] symbol: &str) {
        let mut instrument = instrument();
        instrument.id = format!("{symbol}.SHFE").parse().unwrap();
        let mut bars = ReplayBars::new(instrument.id, "1-MINUTE");
        let mut auction = trade_snapshot("20261204", "20261207", "20:59:00", 70, 90);
        assert!(bars.ingest(&auction, &instrument).is_err());
        auction.instrument_id = symbol.into();
        bars.ingest(&auction, &instrument).unwrap();
        let mut first = trade_snapshot("20261204", "20261207", "21:00:00", 75, 100);
        first.instrument_id = symbol.into();
        bars.ingest(&first, &instrument).unwrap();
        let now = trade_snapshot("20261204", "20261207", "21:01:02", 75, 100).received;
        let bar = bars.close(now, &instrument).unwrap().unwrap();
        assert_eq!(bar.bar_type, test_bar_type(instrument.id, "1-MINUTE"));
        assert_eq!(bar.volume.as_decimal(), Decimal::from(5));
    }

    #[test]
    fn five_minute_bar_uses_the_same_trade_deltas_without_filling_empty_minutes() {
        let instrument = instrument();
        let instrument_id = instrument.id;
        let requested = [
            test_bar_type(instrument_id, "1-MINUTE"),
            test_bar_type(instrument_id, "5-MINUTE"),
        ];
        let [mut one, mut five] =
            requested.map(|bar| BarSeries::new(bar, bars::period(bar, instrument_id).unwrap()));
        let mut snapshots = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot("20261204", "20261207", time, volume, price);
        for snapshot in [
            row("20:59:00", 70, 90),
            row("21:00:00", 75, 102),
            row("21:00:55", 76, 104),
            row("21:01:45", 76, 150),
            row("21:02:30", 78, 101),
            row("21:03:15", 80, 103),
            row("21:04:00", 82, 100),
            row("21:04:50", 82, 50),
        ] {
            let snapshot = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            if let Some(observation) = snapshots.ingest(&snapshot, &instrument).unwrap() {
                one.ingest(observation);
                five.ingest(observation);
            }
        }
        let now = row("21:05:02", 82, 100).received;
        let mut minute_total = Decimal::ZERO;
        while let Some(bar) = one.close_legacy_fixture(now, &instrument).unwrap() {
            minute_total += bar.volume.as_decimal();
        }
        let bar = five.close_legacy_fixture(now, &instrument).unwrap().unwrap();
        assert_eq!(bar.bar_type, test_bar_type(instrument.id, "5-MINUTE"));
        assert_eq!(bar.ts_event, row("21:05:00", 0, 0).received);
        assert_eq!(
            [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
            [102, 104, 100, 100].map(Decimal::from)
        );
        assert_eq!(bar.volume.as_decimal(), Decimal::from(12));
        assert_eq!(bar.volume.as_decimal(), minute_total);
    }

    #[test]
    fn five_minute_bar_drops_a_window_without_fresh_observations_near_its_end() {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, "5-MINUTE");
        let row = |time, volume| trade_snapshot("20261204", "20261207", time, volume, 100);
        bars.ingest(&row("20:59:00", 10), &instrument).unwrap();
        bars.ingest(&row("21:00:01", 11), &instrument).unwrap();
        bars.ingest(&row("21:01:01", 12), &instrument).unwrap();
        let now = row("21:05:02", 12).received;
        assert!(bars.close(now, &instrument).unwrap().is_none());
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case("3-MINUTE", Some(180))]
    #[case("12-MINUTE", Some(720))]
    #[case("1-HOUR", Some(3600))]
    #[case("2-HOUR", Some(7200))]
    #[case("3-HOUR", Some(10800))]
    #[case("1-SECOND", None)]
    fn validates_bar_durations_from_the_nautilus_spec(
        #[case] period: &str,
        #[case] expected_seconds: Option<u64>,
    ) {
        let id = instrument().id;
        assert_eq!(
            bars::period(test_bar_type(id, period), id).ok(),
            expected_seconds.map(|seconds| BarPeriod::Intraday(seconds * sessions::SECOND))
        );
    }

    // Exercise the production projection entry, not a test-only counter
    // adapter. Source wall time is explicit; monotonic timestamps are
    // controlled relative to adoption, without sleeping or a native SDK.
    fn worker_test_frame<Receipt>(day: &str, time: &str, volume: i32, at: Receipt) -> RawMarketData<Receipt> {
        let mut raw = raw_input_at(at);
        raw.action_day = day.into();
        raw.trading_day = day.into();
        raw.update_time = time.into();
        raw.update_millis = 0;
        raw.volume = volume;
        raw.turnover = Some(f64::from(volume) * 31_000.0);
        raw.bids = [CtpMarketDataLevel { price: None, volume: 0 }; CTP_BOOK_LEVELS];
        raw.asks = raw.bids;
        raw.bids[0] = CtpMarketDataLevel { price: Some(3100.0), volume: 10 };
        raw.asks[0] = CtpMarketDataLevel { price: Some(3101.0), volume: 10 };
        raw.ts_init = trade_snapshot(day, day, time, volume, 3100).received;
        raw
    }

    // Exercise the production projection state across repeated subscription
    // generation changes and the same disconnect boundary used by run_md.
    // This is synthetic; it does not establish native SDK failover behavior.
    #[test]
    #[ignore = "release-mode subscription lifecycle soak"]
    fn soak_data_subscription_lifecycle() {
        use nautilus_model::enums::BookAction;
        const CYCLES: usize = 240;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let one = test_bar_type(instrument.id, "1-MINUTE");
        let five = test_bar_type(instrument.id, "5-MINUTE");
        let p1 = bars::period(one, instrument.id).unwrap();
        let p5 = bars::period(five, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_quotes(true).unwrap();
        desired.set_bar(one, p1, true).unwrap();
        market.configure(desired.clone(), 0);

        let mut sequence = 0_u64;
        let mut volume = 100_i32;
        let mut last_bar = BTreeMap::new();
        let mut max_pending = 0;
        let mut switches = 0;
        let started = std::time::Instant::now();

        fn step(
            market: &mut ActiveMarket<'_, u64>,
            sequence: &mut u64,
            volume: &mut i32,
            last_bar: &mut BTreeMap<BarType, UnixNanos>,
            max_pending: &mut usize,
        ) -> Vec<Data> {
            *sequence += 1;
            *volume += 1;
            let time = format!("09:{:02}:{:02}", *sequence / 60, *sequence % 60);
            let mut raw = worker_test_frame("20261008", &time, *volume, *sequence);
            raw.bids[0].volume = 10 + *sequence as i32;
            let now = raw.ts_init;
            let mut output = Vec::new();
            let mut sink = |event: Data| -> Result<bool> {
                if let Data::Bar(bar) = &event {
                    if let Some(previous) = last_bar.insert(bar.bar_type, bar.ts_event) {
                        assert!(bar.ts_event > previous, "published Bar reopened or duplicated");
                    }
                }
                output.push(event);
                Ok(true)
            };
            while let Some(deadline) = market.next_deadline().filter(|d| *d < now.as_u64()) {
                let at = UnixNanos::new(deadline);
                assert!(market.close_due(at, at, &mut sink).unwrap());
            }
            assert!(market.process_frame(raw, &mut sink).unwrap());
            assert!(market.close_due(now, now, &mut sink).unwrap());
            for (_, series) in market.streams.bars.values() {
                let (pending, _) = series.pending_storage();
                *max_pending = (*max_pending).max(pending);
                assert!(pending <= 2);
            }
            output
        }

        let trade_sizes = |output: &[Data]| output.iter().filter_map(|event| {
            if let Data::Trade(tick) = event { Some(tick.size) } else { None }
        }).collect::<Vec<_>>();
        let has_quote = |output: &[Data]| output.iter().any(|event| matches!(event, Data::Quote(_)));
        let has_clear = |output: &[Data]| output.iter().any(|event| match event {
            Data::BookDeltas(book) => book.deltas.iter().any(|delta| delta.action == BookAction::Clear),
            _ => false,
        });

        for cycle in 0..CYCLES {
            if cycle > 0 && cycle % 16 == 0 {
                // True session gap: never allocate its accumulated volume
                // to the first newly admitted observation.
                market.disconnected();
                assert!(market.admitted_after.is_empty());
                volume += 50;
                switches += 1;
                market.configure(desired.clone(), sequence);
            }
            let native = desired.native_instance;
            let quote = desired.quotes.unwrap();
            let stable_bar = desired.bars[&one].instance;
            let stable_admission = market.admitted_after[&stable_bar];

            desired.set_trades(true).unwrap();
            desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
            desired.set_bar(five, p5, true).unwrap();
            market.configure(desired.clone(), sequence);
            let trade = desired.trade_ticks.unwrap();
            let delta = desired.book_deltas.unwrap().instance;
            let churn_bar = desired.bars[&five].instance;
            assert_eq!(market.admitted_after.len(), 5);
            assert_eq!(desired.native_instance, native);
            assert_eq!(market.admitted_after[&stable_bar], stable_admission);

            let first = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
            assert!(has_quote(&first));
            assert!(trade_sizes(&first).is_empty());
            assert!(has_clear(&first));
            let second = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
            assert_eq!(trade_sizes(&second), vec![Quantity::from(1)]);
            assert!(!has_clear(&second));

            // Change only Quote generation; the Trade and 1m Bar consumer
            // retain their admission boundaries and their projection state.
            desired.set_quotes(false).unwrap();
            desired.set_quotes(true).unwrap();
            market.configure(desired.clone(), sequence);
            assert!(!market.admitted_after.contains_key(&quote));
            assert_eq!(desired.trade_ticks, Some(trade));
            assert_eq!(market.admitted_after[&stable_bar], stable_admission);
            assert_eq!(desired.native_instance, native);
            let third = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
            assert!(has_quote(&third));
            assert_eq!(trade_sizes(&third), vec![Quantity::from(1)]);
            assert!(!has_clear(&third));

            desired.set_trades(false).unwrap();
            desired.set_book(BookChannel::Deltas, None).unwrap();
            desired.set_bar(five, p5, false).unwrap();
            market.configure(desired.clone(), sequence);
            assert_eq!(market.admitted_after.len(), 2);
            assert_eq!(market.streams.bars.len(), 1);
            for instance in [trade, delta, churn_bar] {
                assert!(!market.admitted_after.contains_key(&instance));
            }
            assert_eq!(market.admitted_after[&stable_bar], stable_admission);
            let fourth = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
            assert!(has_quote(&fourth));
            assert!(trade_sizes(&fourth).is_empty());
            assert!(!fourth.iter().any(|event| matches!(event, Data::BookDeltas(_))));

            if (cycle + 1) % 24 == 0 {
                desired.set_quotes(false).unwrap();
                desired.set_bar(one, p1, false).unwrap();
                market.configure(desired.clone(), sequence);
                assert!(market.admitted_after.is_empty());
                assert!(market.streams.bars.is_empty());
                assert!(market.next_deadline().is_none());
                assert!(desired.native_instance.is_none());
                desired.set_quotes(true).unwrap();
                desired.set_bar(one, p1, true).unwrap();
                market.configure(desired.clone(), sequence);
                assert_ne!(desired.native_instance, native);
                assert_eq!(market.admitted_after.len(), 2);
            }
        }
        assert_eq!(sequence, (CYCLES * 4) as u64);
        println!("DATA_SUBSCRIPTION_SOAK cycles={CYCLES} frames={sequence} session_interruptions={switches} max_pending_per_series={max_pending} elapsed_ns={}", started.elapsed().as_nanos());
    }

    // Exercise persistent market state without a preloaded historical
    // stream, Core Cache, or retained output vector. Synthetic business
    // days, not an exchange schedule or a real-time latency measurement.
    #[test]
    #[ignore = "release-mode streaming data soak"]
    fn soak_data_projection_state() {
        use jiff::{Span, civil::{Date, Weekday}};
        use std::{fmt::Write, time::Instant};
        const CONTRACTS: usize = 12;
        const DAYS: usize = 20;
        const SECONDS: usize = 3600;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("SHFE");
        std::fs::create_dir(&directory).unwrap();
        let dates: Vec<_> = Date::new(2026, 10, 1).unwrap()
            .series(Span::new().days(1))
            .filter(|date| !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday))
            // Include one following business day to prove the final
            // measured civil day's night coverage. Closed civil dates
            // alone do not establish the next business day's night.
            .take(DAYS + 1).collect();
        let mut annual = String::from(
            "schema_version = 1\nexchange = \"SHFE\"\ncoverage_start = 2026-09-30\ncoverage_end = 2026-10-31\ndays = [\n"
        );
        for date in &dates {
            writeln!(annual, "{{ date = {date} }},").unwrap();
        }
        annual.push(']');
        std::fs::write(directory.join("2026.toml"), annual).unwrap();
        std::fs::write(directory.join("schedule.toml"), r#"
schema_version = 1
exchange = "SHFE"
timezone = "Asia/Shanghai"
[schedules.SOAK]
day = [
    { start = 08:59:00, end = 09:00:00, phase = "auction_matching" },
    { start = 09:00:00, end = 10:00:00, phase = "continuous" },
]
[[assignments]]
schedule = "SOAK"
products = ["RB"]
valid_from = 2026-01-01
valid_until = 2027-01-01
"#).unwrap();
        let calendar = TradingCalendar::load(root.path()).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        for &date in dates.iter().take(DAYS) {
            exchange.validate_coverage("RB", date, date)
                .unwrap_or_else(|error| panic!("soak calendar coverage for {date}: {error}"));
        }
        let mut markets: Vec<_> = (0..CONTRACTS).map(|i| {
            let instrument = shfe_test_instrument(&format!("rb27{:02}", i + 1));
            let mut market = ActiveMarket::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
            let mut desired = Subscriptions::default();
            desired.set_raw(true).unwrap();
            desired.set_quotes(true).unwrap();
            desired.set_trades(true).unwrap();
            desired.set_book(BookChannel::Depth, Some(CTP_BOOK_LEVELS)).unwrap();
            desired.set_book(BookChannel::Deltas, Some(CTP_BOOK_LEVELS)).unwrap();
            let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"]
                .map(|period| test_bar_type(market.instrument.id, period));
            for kind in kinds {
                desired.set_bar(kind, bars::period(kind, market.instrument.id).unwrap(), true).unwrap();
            }
            market.configure(desired, 0);
            (market, kinds)
        }).collect();

        // Linux process-level RSS includes test harness, allocator retained
        // pages and calendar. Missing procfs is reported, not treated as 0.
        let memory = || {
            let status = std::fs::read_to_string("/proc/self/status").ok();
            let field = |key: &str| -> Option<u64> {
                status.as_deref()?.lines().find(|line| line.starts_with(key))?
                    .split_whitespace().nth(1)?.parse().ok()
            };
            (field("VmRSS:"), field("VmHWM:"))
        };
        println!("DATA_SOAK initial contracts={CONTRACTS} days={DAYS} memory_kib={:?}", memory());
        let mut first_capacity = None;
        let mut sequence = 0_u64;
        for (day_index, date) in dates.into_iter().take(DAYS).enumerate() {
            let day = date.to_string().replace('-', "");
            let started = Instant::now();
            let mut counts = [[0_usize; 5]; CONTRACTS];
            let mut trade_volume = [0_u64; CONTRACTS];
            let mut published = [[[0_u64; 2]; 5]; CONTRACTS];
            let mut max_pending = 0;
            let mut sink = |i: usize, kinds: &[BarType; 5], data: Data| -> Result<bool> {
                let price = 3100 + 10 * i as i32;
                match data {
                    Data::Custom(_) => counts[i][0] += 1,
                    Data::Quote(_) => counts[i][1] += 1,
                    Data::Trade(tick) => {
                        counts[i][2] += 1;
                        assert_eq!(tick.price.as_decimal(), Decimal::from(price));
                        assert_eq!(tick.size, Quantity::from(1 + (i % 3) as u64));
                        trade_volume[i] += 1 + (i % 3) as u64;
                    }
                    Data::BookDepth(_) => counts[i][3] += 1,
                    Data::BookDeltas(_) => counts[i][4] += 1,
                    Data::Bar(bar) => {
                        let p = kinds.iter().position(|kind| *kind == bar.bar_type).unwrap();
                        let width = [60, 300, 900, 1800, 3600][p];
                        let volume = width * (1 + (i % 3) as u64);
                        assert!([bar.open, bar.high, bar.low, bar.close].iter()
                            .all(|p| p.as_decimal() == Decimal::from(price)));
                        assert_eq!(bar.volume, Quantity::from(volume));
                        published[i][p][0] += 1;
                        published[i][p][1] += volume;
                    }
                    _ => panic!("unexpected projection"),
                }
                Ok(true)
            };

            for index in 0..=SECONDS {
                let clock = if index == 0 { "08:59:00".to_owned() } else {
                    format!("09:{:02}:{:02}", (index - 1) / 60, (index - 1) % 60)
                };
                for (i, (market, kinds)) in markets.iter_mut().enumerate() {
                    sequence += 1;
                    let price = 3100 + 10 * i as i32;
                    let volume = (index * (1 + i % 3)) as i32;
                    let mut raw = worker_test_frame(&day, &clock, volume, sequence);
                    raw.sdk_instrument_id = market.instrument.id.symbol.to_string();
                    raw.last_price = Some(f64::from(price));
                    raw.turnover = Some(f64::from(volume) * f64::from(price) * 10.0);
                    for level in 0..CTP_BOOK_LEVELS {
                        raw.bids[level] = CtpMarketDataLevel {
                            price: Some(f64::from(price) - level as f64),
                            volume: if index == 0 { 9 } else { 10 + (index % 2) as i32 },
                        };
                        raw.asks[level] = CtpMarketDataLevel {
                            price: Some(f64::from(price) + 1.0 + level as f64), volume: 20,
                        };
                    }
                    let now = raw.ts_init;
                    while let Some(deadline) = market.next_deadline().filter(|d| *d < now.as_u64()) {
                        let at = UnixNanos::new(deadline);
                        assert!(market.close_due(at, at, |data| sink(i, kinds, data)).unwrap());
                    }
                    assert!(market.process_frame(raw, |data| sink(i, kinds, data)).unwrap());
                    for (_, series) in market.streams.bars.values() {
                        let (pending, _) = series.pending_storage();
                        max_pending = max_pending.max(pending);
                        assert!(pending <= 2, "unbounded pending windows under timely stream");
                    }
                    assert!(market.close_due(now, now, |data| sink(i, kinds, data)).unwrap());
                }
            }
            let cutoff = trade_snapshot(&day, &day, "10:00:02", 0, 3100).received;
            for (i, (market, kinds)) in markets.iter_mut().enumerate() {
                assert!(market.close_due(cutoff, cutoff, |data| sink(i, kinds, data)).unwrap());
            }
            drop(sink);
            let mut capacity = 0;
            for (i, (market, kinds)) in markets.iter().enumerate() {
                let total = SECONDS as u64 * (1 + (i % 3) as u64);
                assert_eq!(counts[i], [SECONDS + 1, SECONDS + 1, SECONDS, SECONDS + 1, SECONDS + 1],
                    "projection counts on {date} for {}", market.instrument.id);
                assert_eq!(trade_volume[i], total);
                assert_eq!(market.admitted_after.len(), 10);
                assert_eq!(market.streams.bars.len(), 5);
                assert!(market.next_deadline().is_none());
                for (p, kind) in kinds.iter().enumerate() {
                    assert_eq!(published[i][p], [[60,12,4,2,1][p], total]);
                    let series = &market.streams.bars.get(kind).unwrap().1;
                    let (pending, reserved) = series.pending_storage();
                    assert_eq!(pending, 0);
                    capacity += reserved;
                    let d = series.diagnostics();
                    assert_eq!(d.published_quantity, u128::from(total) * (day_index + 1) as u128);
                    assert_eq!(d.pending_quantity + d.late_quantity + d.unallocated_quantity + d.invalidated_quantity, 0);
                }
            }
            if let Some(first) = first_capacity {
                assert_eq!(capacity, first, "pending allocation capacity grew under repeated workload");
            } else {
                first_capacity = Some(capacity);
            }
            println!("DATA_SOAK day={} frames_total={sequence} max_pending_per_series={max_pending} pending_capacity={capacity} elapsed_ns={} memory_kib={:?}",
                day_index + 1, started.elapsed().as_nanos(), memory());
        }
        assert_eq!(sequence, (CONTRACTS * DAYS * (SECONDS + 1)) as u64);
        println!("PASS data-soak contracts={CONTRACTS} days={DAYS} frames={sequence}");
    }

    // Benchmark the shared production market path, without SDK callback
    // copying, queueing, Egress or Core. Inputs are prebuilt; no real sleeps.
    // This is a correctness-checked microbenchmark, not a live latency SLA.
    #[test]
    #[ignore = "release-mode data-path benchmark"]
    fn benchmark_data_projection_profiles() {
        use std::{hint::black_box, time::Instant};
        const FRAMES: usize = 3600;
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"]
            .map(|period| test_bar_type(instrument.id, period));
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
        for (profile, raw_on, book_on, trade_on, bars_on) in [
            ("raw", true, false, false, false),
            ("quote-book-trade", false, true, true, false),
            ("bars-5-periods", false, false, false, true),
            ("all-projections", true, true, true, true),
        ] {
            for round in 0..4 {
                let mut market = ActiveMarket::<u64>::new(
                    instrument.clone(), MarketCalendar::Borrowed(exchange),
                );
                let mut desired = Subscriptions::default();
                desired.set_raw(raw_on).unwrap();
                desired.set_quotes(book_on).unwrap();
                desired.set_trades(trade_on).unwrap();
                if book_on {
                    desired.set_book(BookChannel::Depth, Some(CTP_BOOK_LEVELS)).unwrap();
                    desired.set_book(BookChannel::Deltas, Some(CTP_BOOK_LEVELS)).unwrap();
                }
                if bars_on {
                    for kind in kinds {
                        desired.set_bar(kind, bars::period(kind, instrument.id).unwrap(), true).unwrap();
                    }
                }
                market.configure(desired, 0);
                let frame = |clock: &str, volume: i32, sequence: u64| {
                    let mut raw = worker_test_frame("20261008", clock, volume, sequence);
                    for index in 0..CTP_BOOK_LEVELS {
                        raw.bids[index] = CtpMarketDataLevel {
                            price: Some(3100.0 - index as f64),
                            volume: 10 + (volume % 2),
                        };
                        raw.asks[index] = CtpMarketDataLevel {
                            price: Some(3101.0 + index as f64), volume: 10,
                        };
                    }
                    raw
                };
                let inputs: Vec<_> = (0..FRAMES).map(|i| {
                    let clock = format!("09:{:02}:{:02}", i / 60, i % 60);
                    frame(&clock, (i + 1) as i32, i as u64 + 2)
                }).collect();
                // Start with a valid empty opening-auction baseline.
                assert!(market.process_frame(frame("08:59:00", 0, 1), |_| Ok(true)).unwrap());
                let mut counts = [0_usize; 5]; // raw, quote, trade, depth, deltas
                let mut volume_by_bar = BTreeMap::<BarType, (usize, Decimal)>::new();
                let mut trade_volume = Decimal::ZERO;
                let mut sink = |data: Data| -> Result<bool> {
                    match black_box(data) {
                        Data::Custom(_) => counts[0] += 1,
                        Data::Quote(_) => counts[1] += 1,
                        Data::Trade(tick) => {
                            counts[2] += 1;
                            trade_volume += tick.size.as_decimal();
                        }
                        Data::BookDepth(_) => counts[3] += 1,
                        Data::BookDeltas(_) => counts[4] += 1,
                        Data::Bar(bar) => {
                            let total = volume_by_bar.entry(bar.bar_type).or_default();
                            total.0 += 1;
                            total.1 += bar.volume.as_decimal();
                            assert_eq!(bar.open, Price::from("3100"));
                            assert_eq!(bar.close, Price::from("3100"));
                        }
                        _ => panic!("unexpected market output"),
                    }
                    Ok(true)
                };
                let mut samples = Vec::with_capacity(FRAMES);
                let start = Instant::now();
                for input in inputs {
                    let receipt = input.ts_init;
                    let began = Instant::now();
                    // Strictly earlier deadline first; equal receipt
                    // prefix is admitted before close, as in replay.
                    while let Some(deadline) = market.next_deadline().filter(|d| *d < receipt.as_u64()) {
                        let deadline = UnixNanos::new(deadline);
                        assert!(market.close_due(deadline, deadline, &mut sink).unwrap());
                    }
                    assert!(market.process_frame(input, &mut sink).unwrap());
                    assert!(market.close_due(receipt, receipt, &mut sink).unwrap());
                    samples.push(began.elapsed().as_nanos());
                }
                let cutoff = at("10:00:02");
                while let Some(deadline) = market.next_deadline().filter(|d| *d <= cutoff.as_u64()) {
                    let deadline = UnixNanos::new(deadline);
                    assert!(market.close_due(deadline, deadline, &mut sink).unwrap());
                }
                let elapsed = start.elapsed();
                drop(sink);
                assert!(market.next_deadline().is_none());
                assert_eq!(counts, [
                    if raw_on { FRAMES } else { 0 },
                    if book_on { FRAMES } else { 0 },
                    if trade_on { FRAMES } else { 0 },
                    if book_on { FRAMES } else { 0 },
                    if book_on { FRAMES } else { 0 },
                ]);
                assert_eq!(trade_volume, Decimal::from(if trade_on { FRAMES as u64 } else { 0 }));
                assert_eq!(volume_by_bar.len(), if bars_on { kinds.len() } else { 0 });
                if bars_on {
                    for (kind, count) in kinds.into_iter().zip([60, 12, 4, 2, 1]) {
                        assert_eq!(volume_by_bar.get(&kind), Some(&(count, Decimal::from(FRAMES as u64))));
                        let d = market.streams.bars.get(&kind).unwrap().1.diagnostics();
                        assert_eq!(d.published_quantity, FRAMES as u128);
                        assert_eq!(d.pending_quantity + d.invalidated_quantity + d.late_quantity + d.unallocated_quantity, 0);
                    }
                }
                samples.sort_unstable();
                let percentile = |p: usize| samples[(samples.len() - 1) * p / 100];
                // Round zero is warm-up. No machine-specific speed gate.
                println!("DATA_BENCH profile={profile} round={round} frames={FRAMES} elapsed_ns={} frames_per_sec={:.0} p50_ns={} p95_ns={} p99_ns={} max_ns={} output_counts={counts:?}",
                    elapsed.as_nanos(), FRAMES as f64 / elapsed.as_secs_f64(),
                    percentile(50), percentile(95), percentile(99), samples[FRAMES - 1]);
            }
        }
    }

    #[test]
    fn worker_and_recorded_replay_agree_on_bar_admission_and_counter_interruption() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
        let (sender, events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
        let now = std::time::Instant::now();
        let mut desired = Subscriptions::default();
        desired.bars.insert(kind, BarSubscription { period, instance: 1 });
        market.configure(desired, now - Duration::from_millis(1));
        let mut source = TestBarObservations::default();
        let mut replay = [("1", BarSeries::new(kind, period))];
        for (clock, volume) in [
            ("09:00:00", 100),
            ("09:00:59", 101),
            ("09:01:00", 102),
            ("09:01:30", 103),
            ("09:01:59", -1),
            ("09:02:00", 104),
            ("09:02:59", 105),
            ("09:03:00", 106),
            ("09:03:59", 107),
        ] {
            let mut raw = worker_test_frame("20261008", clock, volume, now);
            let normalized = QuoteSnapshot::from_raw(&mut raw, instrument.id, true, false, true, false).unwrap();
            assert!(market.process(raw, &mut egress).unwrap());
            ingest_recorded_bar_frame(&mut source, &mut replay, &normalized, &instrument, exchange, "RB").unwrap();
            assert_eq!(market.next_deadline(), replay[0].1.deadline());
            if matches!(clock, "09:00:59" | "09:01:59" | "09:02:59") {
                assert!(market.next_deadline().is_none());
            }
            if clock == "09:01:30" {
                assert!(market.next_deadline().is_some());
            }
        }
        let cutoff = trade_snapshot("20261008", "20261008", "09:04:02", 107, 3100).received;
        let worker = market.streams.bars.get_mut(&kind).unwrap().1.close_at(cutoff, cutoff, &instrument).unwrap().unwrap();
        let recorded = replay[0].1.close(cutoff, &instrument).unwrap().unwrap();
        assert_eq!(worker.ts_event, recorded.ts_event);
        assert_eq!(worker.ts_event, trade_snapshot("20261008", "20261008", "09:04:00", 0, 3100).received);
        assert_eq!([worker.open, worker.high, worker.low, worker.close], [recorded.open, recorded.high, recorded.low, recorded.close]);
        assert_eq!(worker.volume, recorded.volume);
        assert_eq!(worker.volume, Quantity::from(2));
        assert!(market.next_deadline().is_none());
        assert!(replay[0].1.deadline().is_none());
        assert!(events.is_empty());
        egress::remove_handler(&mut Some(egress.correlation())).unwrap();
    }

    #[rstest]
    #[case(0, 0)]
    #[case(400, 1000)]
    #[case(2000, 2000)]
    fn planned_window_deadlines_use_actual_calendar_end_class(
        #[case] ordinary: u64,
        #[case] phase_end: u64,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let phases = exchange.sessions("RB", "2026-10-08".parse().unwrap()).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(
            phases.iter().find(|phase| phase.is_continuous()).unwrap(),
        ).unwrap();
        let policy = bars::CtpBarClosePolicy::from_millis(ordinary, phase_end).unwrap();
        for (period, width, start, end, budget) in [
            ("1-MINUTE", 1, 0, 1, ordinary),
            ("15-MINUTE", 15, 60, 75, phase_end),
            // Ends in the next phase, at 10:45, not a phase boundary.
            ("30-MINUTE", 30, 60, 105, ordinary),
        ] {
            let kind = test_bar_type(instrument.id, period);
            let mut bars = BarSeries::new(kind, BarPeriod::Intraday(width * sessions::MINUTE))
                .with_close_policy(policy);
            let at = session.start + start * sessions::MINUTE;
            bars.ingest_on_day(Observation {
                session, timestamp: at, received: at.into(),
                activity: Activity::Trade { price: Price::from("100"), quantity: 1 },
                continuous_delta: None, opening_prefix: false, opening_auction: None, day_extrema: None,
            }, &plan);
            assert_eq!(bars.deadline(), Some(session.start + end * sessions::MINUTE + budget * 1_000_000));
        }
    }

    #[rstest]
    #[case(59_500, 0, 60_000, true)]
    #[case(59_500, 750, 60_250, true)]
    #[case(60_000, 300, 60_300, false)]
    #[case(60_000, 2500, 62_000, false)]
    fn ordinary_bar_hybrid_deadline_uses_valid_progress_or_clock(
        #[case] source_ms: u64,
        #[case] receipt_delay_ms: u64,
        #[case] expected_ms: u64,
        #[case] positive: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(
            phases.iter().find(|phase| phase.is_continuous()).unwrap(),
        ).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let first = Observation {
            session,
            timestamp: session.start,
            received: session.start.into(),
            activity: Activity::Trade { price: Price::from("100"), quantity: 2 },
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        bars.ingest_on_day(first, &plan);
        let end = session.start + sessions::MINUTE;
        assert_eq!(bars.deadline(), Some(end + trade_snapshots::CLOSE_DELAY));
        let receipt = session.start + (source_ms + receipt_delay_ms) * 1_000_000;
        bars.ingest_on_day(Observation {
            timestamp: session.start + source_ms * 1_000_000,
            received: receipt.into(),
            activity: if positive {
                Activity::Trade { price: Price::from("105"), quantity: 3 }
            } else { Activity::NoTrade },
            ..first
        }, &plan);
        let expected = session.start + expected_ms * 1_000_000;
        assert_eq!(bars.deadline(), Some(expected));
        assert!(bars.close_at((expected - 1).into(), receipt.max(expected).into(), &instrument).unwrap().is_none());
        let bar = bars.close_at(expected.into(), receipt.max(expected).into(), &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event.as_u64(), end);
        assert_eq!(bar.ts_init.as_u64(), receipt.max(expected));
        assert_eq!(bar.volume, Quantity::from(2));
        assert_eq!(bar.close, Price::from("100"));
        let next = bars.close((end + sessions::MINUTE + trade_snapshots::CLOSE_DELAY).into(), &instrument).unwrap();
        assert_eq!(next.map(|bar| (bar.volume, bar.open)),
            positive.then_some((Quantity::from(3), Price::from("105"))));
        assert!(bars.deadline().is_none());
    }

    #[test]
    fn replay_feed_rearms_close_at_progress_receipt_and_admits_equal_time_prefix() {
        use nautilus_common::clock::VirtualClock;
        let instrument = instrument();
        let id = instrument.id;
        let kind = test_bar_type(id, "1-MINUTE");
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
        let start = at("08:59:00");
        let mut clock = VirtualClock::new();
        clock.advance_time(start, true);
        let clock = Rc::new(RefCell::new(clock));
        let client_id = ClientId::from("CTP-REPLAY");
        let (mut client, feed) = replay::CtpReplayDataClient::new(
            client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
        ).unwrap();
        client.start().unwrap();
        client.subscribe_bars(SubscribeBars::new(
            vec![kind], Some(client_id), Some(id.venue), Default::default(), start, None, None,
        )).unwrap();
        for (time, volume) in [("08:59:00", 0), ("09:00:00", 1)] {
            let raw = worker_test_frame("20261008", time, volume, ());
            let ts = raw.ts_init;
            clock.borrow_mut().advance_time(ts, true);
            assert!(feed.ingest(raw.into_tick(id, Some(ts))).unwrap().is_empty());
        }
        assert_eq!(feed.next_deadline(), Some(at("09:01:02")));
        let receipt = at("09:01:01");
        clock.borrow_mut().advance_time(receipt, true);
        for (time, volume) in [("09:01:00", 2), ("09:01:00", 3)] {
            let mut raw = worker_test_frame("20261008", time, volume, ());
            let source = raw.ts_init;
            raw.ts_init = receipt;
            assert!(feed.ingest(raw.into_tick(id, Some(source))).unwrap().is_empty());
        }
        assert_eq!(feed.next_deadline(), Some(receipt));
        let output = feed.close_due().unwrap();
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one prior Bar"); };
        assert_eq!(bar.ts_event, at("09:01:00"));
        assert_eq!(bar.ts_init, receipt);
        assert_eq!(bar.volume, Quantity::from(1));
        let next = at("09:02:02");
        assert_eq!(feed.next_deadline(), Some(next));
        clock.borrow_mut().advance_time(next, true);
        let output = feed.close_due().unwrap();
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected next Bar"); };
        assert_eq!(bar.volume, Quantity::from(2));
        assert_eq!(bar.ts_init, next);
        assert!(feed.next_deadline().is_none());
        client.dispose().unwrap();
    }

    #[test]
    fn pending_bar_admits_reserved_prefix_until_retired() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(
            instrument, MarketCalendar::Borrowed(exchange),
        );
        let mut desired = Subscriptions::default();
        desired.bars.insert(kind, BarSubscription { period, instance: 1 });
        market.configure(desired, 0);
        for (i, (clock, volume)) in [
            ("08:59:00", 0), ("09:00:00", 1),
        ].into_iter().enumerate() {
            assert!(market.process_frame(
                worker_test_frame("20261008", clock, volume, i as u64 + 1),
                |_| panic!("unexpected output before Bar close"),
            ).unwrap());
        }
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
        let cutoff = at("09:01:02");
        let now = at("09:01:03");
        // Simulate a callback reserved in the frozen FIFO prefix whose
        // recorded receipt is after the nominal deadline.
        let mut reserved = worker_test_frame("20261008", "09:00:59", 2, 3);
        reserved.ts_init = now;
        assert!(market.process_frame(reserved, |_| panic!("unexpected output")).unwrap());
        let mut output = Vec::new();
        assert!(market.close_due(cutoff, now, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one Bar"); };
        assert_eq!(bar.ts_event, at("09:01:00"));
        assert_eq!(bar.ts_init, now);
        assert_eq!(bar.volume, Quantity::from(2));

        // The next callback was not part of the drained prefix. Even with
        // the same source timestamp, its increment cannot reopen the Bar.
        let mut late = worker_test_frame("20261008", "09:00:59", 3, 4);
        late.ts_init = now;
        assert!(market.process_frame(late, |_| panic!("unexpected output")).unwrap());
        assert!(market.next_deadline().is_none());
        let mut next = worker_test_frame("20261008", "09:01:04", 4, 5);
        next.ts_init = at("09:01:04");
        assert!(market.process_frame(next, |_| panic!("unexpected output")).unwrap());
        output.clear();
        let next_cutoff = at("09:02:02");
        assert!(market.close_due(next_cutoff, next_cutoff, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected next Bar"); };
        assert_eq!(bar.ts_event, at("09:02:00"));
        assert_eq!(bar.volume, Quantity::from(1));
        assert!(market.next_deadline().is_none());
    }

    #[rstest]
    #[case(0, true)]
    #[case(1, false)]
    fn empty_window_uses_receipt_deadline_even_without_timer(
        #[case] beyond_cutoff_ns: u64,
        #[case] publish: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(
            phases.iter().find(|phase| phase.is_continuous()).unwrap(),
        ).unwrap();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        let end = session.start + sessions::MINUTE;
        let cutoff = end + trade_snapshots::CLOSE_DELAY;
        let first = Observation {
            session,
            timestamp: session.start,
            received: session.start.into(),
            activity: Activity::NoTrade,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        };
        series.ingest_on_day(first, &plan);
        assert!(series.deadline().is_none());
        series.ingest_on_day(Observation {
            timestamp: end - sessions::SECOND,
            received: (cutoff + beyond_cutoff_ns).into(),
            activity: Activity::Trade { price: Price::from("100"), quantity: 1 },
            ..first
        }, &plan);
        let now = UnixNanos::new(cutoff + beyond_cutoff_ns);
        let result = series.close(now, &instrument).unwrap();
        assert_eq!(result.map(|bar| (bar.ts_event.as_u64(), bar.volume)),
            publish.then_some((end, Quantity::from(1))));
        assert!(series.deadline().is_none());
    }

    #[test]
    fn market_drains_all_due_windows_under_one_frozen_cutoff() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(
            instrument, MarketCalendar::Borrowed(exchange),
        );
        let mut desired = Subscriptions::default();
        desired.bars.insert(kind, BarSubscription { period, instance: 1 });
        market.configure(desired, 0);
        for (i, (clock, volume)) in [
            ("08:59:00", 0), ("09:00:00", 1),
            ("09:01:00", 2), ("09:02:00", 3),
        ].into_iter().enumerate() {
            assert!(market.process_frame(
                worker_test_frame("20261008", clock, volume, i as u64 + 1),
                |_| panic!("unexpected output before Bar close"),
            ).unwrap());
        }
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
        let cutoff = at("09:02:02");
        let now = at("09:03:02");
        let mut output = Vec::new();
        assert!(market.close_due(cutoff, now, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        let [Data::Bar(first), Data::Bar(second)] = output.as_slice() else {
            panic!("expected exactly two eligible windows");
        };
        assert_eq!(first.ts_event, at("09:01:00"));
        assert_eq!(second.ts_event, at("09:02:00"));
        assert_eq!(first.ts_init, now);
        assert_eq!(second.ts_init, now);
        assert_eq!(first.volume, Quantity::from(1));
        assert_eq!(second.volume, Quantity::from(1));
        assert_eq!(market.next_deadline(), Some(now.as_u64()));
        output.clear();
        assert!(market.close_due(now, now, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        let [Data::Bar(third)] = output.as_slice() else {
            panic!("expected only the newly eligible window");
        };
        assert_eq!(third.ts_event, at("09:03:00"));
        assert_eq!(third.volume, Quantity::from(1));
        assert!(market.next_deadline().is_none());
    }

    #[test]
    fn replay_client_subscriptions_and_feed_drive_production_bar() {
        use nautilus_common::clock::VirtualClock;
        let instrument = instrument();
        let id = instrument.id;
        let kind = test_bar_type(id, "5-MINUTE");
        let mut clock = VirtualClock::new();
        let start = trade_snapshot("20261008", "20261008", "08:59:00", 0, 3100).received;
        clock.advance_time(start, true);
        let clock = Rc::new(RefCell::new(clock));
        let client_id = ClientId::from("CTP-REPLAY");
        let (mut client, feed) = replay::CtpReplayDataClient::new(
            client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
        ).unwrap();
        client.start().unwrap();
        client.subscribe_bars(SubscribeBars::new(
            vec![kind], Some(client_id), Some(id.venue), Default::default(), start, None, None,
        )).unwrap();

        for (time, volume) in [
            ("08:59:00", 0), ("09:00:00", 1), ("09:03:00", 1),
            ("09:03:30", 2), ("09:04:59", 2),
        ] {
            let raw = worker_test_frame("20261008", time, volume, ());
            let ts = raw.ts_init;
            clock.borrow_mut().advance_time(ts, true);
            let tick = raw.into_tick(id, Some(ts));
            assert!(feed.ingest(tick).unwrap().is_empty());
        }
        let close = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
        assert_eq!(feed.next_deadline(), Some(close));
        clock.borrow_mut().advance_time(close, true);
        let output = feed.close_due().unwrap();
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected replay bar"); };
        assert_eq!(bar.bar_type, kind);
        assert_eq!(bar.ts_event, trade_snapshot("20261008", "20261008", "09:05:00", 2, 3100).received);
        assert_eq!(bar.ts_init, close);
        assert_eq!(bar.volume, Quantity::from(2));
        assert!(feed.next_deadline().is_none());
        assert!(feed.close_due().unwrap().is_empty());
        client.dispose().unwrap();
        assert!(client.is_disconnected());
    }

    #[test]
    fn replay_restart_readopts_retained_subscriptions_without_bridging_gap() {
        use nautilus_common::clock::VirtualClock;
        let instrument = instrument();
        let id = instrument.id;
        let kind = test_bar_type(id, "1-MINUTE");
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
        let mut clock = VirtualClock::new();
        clock.advance_time(at("08:59:00"), true);
        let clock = Rc::new(RefCell::new(clock));
        let client_id = ClientId::from("CTP-REPLAY");
        let (mut client, feed) = replay::CtpReplayDataClient::new(
            client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
        ).unwrap();
        client.start().unwrap();
        client.subscribe_bars(SubscribeBars::new(
            vec![kind], Some(client_id), Some(id.venue), Default::default(), at("08:59:00"), None, None,
        )).unwrap();
        client.subscribe_trades(SubscribeTrades::new(
            id, Some(client_id), None, Default::default(), at("08:59:00"), None, None,
        )).unwrap();
        let input = |time, volume| {
            let mut raw = worker_test_frame("20261008", time, volume, ());
            raw.last_price = Some(3100.0);
            let ts = raw.ts_init;
            clock.borrow_mut().advance_time(ts, true);
            raw.into_tick(id, Some(ts))
        };
        let trade_sizes = |data: &[Data]| data.iter().filter_map(|data| match data {
            Data::Trade(tick) => Some(tick.size),
            _ => None,
        }).collect::<Vec<_>>();
        assert!(feed.ingest(input("08:59:00", 0)).unwrap().is_empty());
        feed.ingest(input("09:00:00", 100)).unwrap();
        assert_eq!(trade_sizes(&feed.ingest(input("09:00:10", 105)).unwrap()), vec![Quantity::from(5)]);
        assert!(feed.next_deadline().is_some());

        client.stop().unwrap();
        assert!(client.is_disconnected());
        assert!(feed.next_deadline().is_none());
        assert!(feed.ingest(input("09:00:20", 120)).is_err());
        client.start().unwrap();
        // No repeated subscription command. An idempotent start must not
        // replace the already admitted endpoints.
        assert!(feed.ingest(input("09:00:30", 130)).unwrap().is_empty());
        client.start().unwrap();
        assert_eq!(trade_sizes(&feed.ingest(input("09:00:50", 138)).unwrap()), vec![Quantity::from(8)]);
        assert_eq!(trade_sizes(&feed.ingest(input("09:01:03", 140)).unwrap()), vec![Quantity::from(2)]);
        clock.borrow_mut().advance_time(at("09:02:02"), true);
        let output = feed.close_due().unwrap();
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected recovered minute"); };
        assert_eq!(bar.bar_type, kind);
        assert_eq!(bar.ts_event, at("09:02:00"));
        assert_eq!(bar.volume, Quantity::from(2));
        assert!(feed.next_deadline().is_none());
        client.reset().unwrap();
        client.start().unwrap();
        assert!(feed.ingest(input("09:02:03", 142)).unwrap().is_empty());
    }

    #[test]
    fn replay_receipt_order_uses_the_same_market_processing_and_close_as_live() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "5-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut live = ActiveMarket::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
        // Replay uses the same source observation and projection without a
        // native connection or a real monotonic clock.
        let mut replay = ActiveMarket::<u64>::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
        let now = std::time::Instant::now();
        let mut desired = Subscriptions::default();
        desired.bars.insert(kind, BarSubscription { period, instance: 1 });
        live.configure(desired.clone(), now - Duration::from_millis(1));
        replay.configure(desired, 0);
        let mut output = Vec::new();
        for (i, (clock, volume)) in [
            ("08:59:00", 0), ("09:00:00", 1), ("09:03:00", 1),
            ("09:03:30", 2),
        ].into_iter().enumerate() {
            assert!(live.process(worker_test_frame("20261008", clock, volume, now), &mut egress).unwrap());
            assert!(replay.process_frame(worker_test_frame("20261008", clock, volume, i as u64 + 1), |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            assert_eq!(live.next_deadline(), replay.next_deadline());
        }
        assert!(output.is_empty());
        assert!(events.is_empty());
        let cutoff = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
        assert!(live.close_due(cutoff, cutoff, |data| egress.publish(data)).unwrap());
        assert!(replay.close_due(cutoff, cutoff, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        let DataEvent::Data(Data::Bar(live_bar)) = events.try_recv().unwrap() else {
            panic!("expected live bar");
        };
        let [Data::Bar(replay_bar)] = output.as_slice() else {
            panic!("expected one replay bar");
        };
        assert_eq!(live_bar.bar_type, replay_bar.bar_type);
        assert_eq!(live_bar.ts_event, replay_bar.ts_event);
        assert_eq!(live_bar.ts_init, replay_bar.ts_init);
        assert_eq!([live_bar.open, live_bar.high, live_bar.low, live_bar.close],
                   [replay_bar.open, replay_bar.high, replay_bar.low, replay_bar.close]);
        assert_eq!(live_bar.volume, replay_bar.volume);
        assert_eq!(live_bar.volume, Quantity::from(2));
        assert!(events.is_empty());
        assert!(live.next_deadline().is_none());
        assert!(replay.next_deadline().is_none());
        egress::remove_handler(&mut Some(egress.correlation())).unwrap();
    }

    #[rstest]
    #[case::silent(false, 0)]
    #[case::interrupted(true, 0)]
    #[case::queued_silent(false, 6)]
    #[case::queued_interrupted(true, 6)]
    fn worker_sparse_silence_is_not_a_counter_or_bar_interruption(
        #[case] interrupt: bool,
        #[case] queue_age_secs: u64,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "5-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
        let (sender, events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
        // Model a callback already waiting in the FIFO without sleeping or
        // altering its captured wall-clock receipt or source time.
        let now = std::time::Instant::now() - Duration::from_secs(queue_age_secs);
        let mut desired = Subscriptions::default();
        desired.bars.insert(kind, BarSubscription { period, instance: 1 });
        market.configure(desired, now - Duration::from_millis(1));

        for (clock, volume) in [("08:59:00", 0), ("09:00:00", 1)] {
            assert!(market.process(worker_test_frame("20261008", clock, volume, now), &mut egress).unwrap());
        }
        let deadline = market.next_deadline().unwrap();
        // No observation is not an interruption. The next source timestamp
        // advances by three minutes without any synthetic state transition.
        if interrupt {
            market.interrupt_streams();
            assert!(market.next_deadline().is_none());
        } else {
            assert_eq!(market.next_deadline(), Some(deadline));
        }

        for (clock, volume) in [("09:03:00", 1), ("09:03:30", 2), ("09:04:59", 2)] {
            assert!(market.process(worker_test_frame("20261008", clock, volume, now), &mut egress).unwrap());
        }
        let cutoff = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
        let bar = market.streams.bars.get_mut(&kind).unwrap().1.close_at(cutoff, cutoff, &instrument).unwrap();
        assert_eq!(bar.map(|bar| (bar.ts_event.as_u64(), bar.volume, bar.open, bar.close)),
            (!interrupt).then_some((deadline - trade_snapshots::CLOSE_DELAY, Quantity::from(2),
                                    Price::from("3100"), Price::from("3100"))));
        assert!(market.next_deadline().is_none());
        assert!(events.is_empty());
        egress::remove_handler(&mut Some(egress.correlation())).unwrap();
    }

    #[rstest]
    #[case::timely(0)]
    #[case::queued(6)]
    fn worker_preserves_counter_facts_across_subscriptions_invalid_prices_and_recovery(
        #[case] queue_age_secs: u64,
    ) {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let mut market = ActiveMarket::new(instrument(), MarketCalendar::Borrowed(exchange));
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
        // Preserve the exact relative subscription boundaries even when all
        // frames have waited longer than the former queue-age threshold.
        let now = std::time::Instant::now() - Duration::from_secs(queue_age_secs);
        let original = now - Duration::from_millis(20);
        let boundary = now - Duration::from_millis(10);
        let before = now - Duration::from_millis(15);
        let mut desired = Subscriptions::default();
        desired.set_raw(true).unwrap();
        desired.set_quotes(true).unwrap();
        desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
        market.configure(desired.clone(), original);

        let mut frame = |market: &mut ActiveMarket<'_>, raw: RawMarketData| {
            assert!(market.process(raw, &mut egress).unwrap());
            let mut data = Vec::new();
            while let Ok(event) = events.try_recv() {
                let DataEvent::Data(event) = event else { panic!("unexpected dispatcher marker") };
                data.push(event);
            }
            data
        };
        let raw = |time, volume, at| worker_test_frame("20261130", time, volume, at);
        let trades = |data: &[Data]| data.iter().filter_map(|event| {
            if let Data::Trade(tick) = event { Some(tick.size) } else { None }
        }).collect::<Vec<_>>();
        let first = frame(&mut market, raw("09:00:01", 100, before));
        assert!(matches!(first.as_slice(), [Data::Custom(_), Data::Quote(_), Data::BookDeltas(_)]));
        assert!(trades(&frame(&mut market, raw("09:00:02", 105, before))).is_empty());

        desired.set_trades(true).unwrap();
        market.configure(desired, boundary);
        let buffered = frame(&mut market, raw("09:00:03", 108, before));
        assert!(buffered.iter().any(|event| matches!(event, Data::Quote(_))));
        assert!(trades(&buffered).is_empty());
        assert!(trades(&frame(&mut market, raw("09:00:04", 110, now))).is_empty());
        assert_eq!(trades(&frame(&mut market, raw("09:00:05", 112, now))), vec![Quantity::from(2)]);

        let mut missing_price = raw("09:00:06", 115, now);
        missing_price.last_price = None;
        assert!(trades(&frame(&mut market, missing_price)).is_empty());
        assert_eq!(trades(&frame(&mut market, raw("09:00:07", 118, now))), vec![Quantity::from(3)]);

        let mut bad_book = raw("09:00:08", 120, now);
        bad_book.bids[0].price = Some(f64::MAX);
        let projected = frame(&mut market, bad_book);
        assert!(!projected.iter().any(|event| matches!(event, Data::Quote(_) | Data::BookDeltas(_))));
        assert_eq!(trades(&projected), vec![Quantity::from(2)]);

        market.interrupt_streams();
        let recovery = frame(&mut market, raw("09:00:09", 130, now));
        assert!(matches!(recovery.as_slice(), [Data::Custom(_), Data::Quote(_), Data::BookDeltas(_)]));
        assert_eq!(trades(&frame(&mut market, raw("09:00:10", 132, now))), vec![Quantity::from(2)]);
        egress::remove_handler(&mut Some(egress.correlation())).unwrap();
    }

    #[test]
    fn worker_rejects_out_of_lifetime_frames_before_advancing_standard_watermark() {
        let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let mut market = ActiveMarket::new(instrument(), MarketCalendar::Borrowed(exchange));
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
        let now = std::time::Instant::now();
        let mut desired = Subscriptions::default();
        desired.set_raw(true).unwrap();
        desired.set_quotes(true).unwrap();
        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Depth, Some(1)).unwrap();
        market.configure(desired, now - Duration::from_millis(1));
        let expired = worker_test_frame("20270116", "09:00:00", 500, now);
        assert!(expired.ts_init > market.instrument.expiration_ns);
        assert!(market.process(expired, &mut egress).unwrap());
        assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Custom(_))));
        assert!(events.is_empty());
        let valid = worker_test_frame("20261130", "09:00:00", 100, now);
        assert!(market.process(valid, &mut egress).unwrap());
        assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Custom(_))));
        assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Quote(_))));
        assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::BookDepth(_))));
        assert!(events.is_empty());
        egress::remove_handler(&mut Some(egress.correlation())).unwrap();
    }

    #[test]
    fn monotonic_admission_boundary_applies_only_to_new_consumer_instances() {
        let instrument = instrument();
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let mut market = ActiveMarket::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        let start = std::time::Instant::now();
        let second = start + Duration::from_secs(1);
        let third = second + Duration::from_secs(1);
        desired.set_quotes(true).unwrap();
        let quote = desired.quotes.unwrap();
        market.configure(desired.clone(), start);
        assert_eq!(market.admitted_after.get(&quote), Some(&start));

        desired.set_trades(true).unwrap();
        let trade = desired.trade_ticks.unwrap();
        market.configure(desired.clone(), second);
        assert_eq!(market.admitted_after.get(&trade), Some(&second));
        assert_eq!(market.admitted_after.get(&quote), Some(&start));
        market.configure(desired.clone(), third);
        assert_eq!(market.admitted_after.get(&trade), Some(&second));
        desired.set_trades(false).unwrap();
        desired.set_trades(true).unwrap();
        market.configure(desired.clone(), third);
        assert!(!market.admitted_after.contains_key(&trade));
        assert_eq!(market.admitted_after.get(&desired.trade_ticks.unwrap()), Some(&third));
    }

    // The same market object survives native generation replacement in run_md.
    // Exercise actual disconnect/adoption and every standard projection together.
    #[rstest]
    #[case::exact_open(true)]
    #[case::sparse_open(false)]
    fn worker_recovery_isolates_gap_quantity_and_retires_interrupted_bars(
        #[case] exact_open: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_raw(true).unwrap();
        desired.set_quotes(true).unwrap();
        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Depth, Some(1)).unwrap();
        desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
        desired.set_bar(kind, period, true).unwrap();
        market.configure(desired.clone(), 0);
        let frame = |market: &mut ActiveMarket<'_, u64>, clock, volume, sequence| {
            let mut raw = worker_test_frame("20261008", clock, volume, sequence);
            raw.last_price = Some(3100.0);
            raw.bids[0].volume += volume;
            let mut output = Vec::new();
            assert!(market.process_frame(raw, |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            output
        };
        let trades = |output: &[Data]| output.iter().filter_map(|event| match event {
            Data::Trade(tick) => Some(tick.size),
            _ => None,
        }).collect::<Vec<_>>();
        let has_clear = |output: &[Data]| output.iter().any(|event| match event {
            Data::BookDeltas(book) => book.deltas.iter().any(|delta|
                delta.action == nautilus_model::enums::BookAction::Clear),
            _ => false,
        });
        let at = |clock| trade_snapshot("20261008", "20261008", clock, 0, 3100).received;
        let close = |market: &mut ActiveMarket<'_, u64>, clock| {
            let now = at(clock);
            let mut output = Vec::new();
            assert!(market.close_due(now, now, |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            output
        };

        frame(&mut market, "08:59:00", 0, 1);
        frame(&mut market, "09:00:00", 100, 2);
        assert_eq!(trades(&frame(&mut market, "09:00:10", 105, 3)), vec![Quantity::from(5)]);
        assert_eq!(trades(&frame(&mut market, "09:00:20", 110, 4)), vec![Quantity::from(5)]);
        assert!(market.next_deadline().is_some());
        market.disconnected();
        assert!(market.admitted_after.is_empty());
        assert!(market.next_deadline().is_none());
        market.configure(desired, 5);
        // Old source time, even with a new receipt, is diagnostic raw only.
        assert!(matches!(frame(&mut market, "09:00:19", 108, 6).as_slice(), [Data::Custom(_)]));
        let resumed = frame(&mut market, "09:00:30", 130, 7);
        assert!(resumed.iter().any(|event| matches!(event, Data::Quote(_))));
        assert!(has_clear(&resumed));
        assert!(trades(&resumed).is_empty());
        assert_eq!(trades(&frame(&mut market, "09:00:40", 133, 8)), vec![Quantity::from(3)]);
        assert_eq!(trades(&frame(&mut market, "09:00:50", 138, 9)), vec![Quantity::from(5)]);
        assert!(close(&mut market, "09:00:59").is_empty());

        // The first entirely covered later window can publish; neither the
        // disconnected quantity nor the retired minute may reappear in it.
        // A direct same-phase delta can use a newly admitted endpoint
        // in the retired minute; no exact opening snapshot is required.
        if exact_open {
            assert!(trades(&frame(&mut market, "09:01:00", 138, 10)).is_empty());
        }
        assert!(close(&mut market, "09:01:02").is_empty());
        assert_eq!(trades(&frame(&mut market, "09:01:03", 140, 11)), vec![Quantity::from(2)]);
        let output = close(&mut market, "09:02:02");
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one recovered Bar"); };
        assert_eq!(bar.ts_event, at("09:02:00"));
        assert_eq!(bar.volume, Quantity::from(2));
        assert!(close(&mut market, "09:03:02").is_empty());
    }

    // A recovered minute must not rehabilitate a longer interrupted window.
    // The same observation and counter drive all subscribed periods.
    #[test]
    fn worker_recovery_keeps_period_retirement_independent() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "1-DAY"]
            .map(|period| test_bar_type(instrument.id, period));
        let mut market = ActiveMarket::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_trades(true).unwrap();
        for kind in kinds {
            let period = bars::period(kind, market.instrument.id).unwrap();
            desired.set_bar(kind, period, true).unwrap();
        }
        market.configure(desired.clone(), 0);
        let frame = |market: &mut ActiveMarket<'_, u64>, clock, volume, sequence| {
            let mut raw = worker_test_frame("20261008", clock, volume, sequence);
            raw.last_price = Some(3100.0);
            let mut output = Vec::new();
            assert!(market.process_frame(raw, |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            output
        };
        let close = |market: &mut ActiveMarket<'_, u64>, clock| {
            let at = trade_snapshot("20261008", "20261008", clock, 0, 3100).received;
            let mut output = Vec::new();
            assert!(market.close_due(at, at, |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            output
        };
        frame(&mut market, "08:59:00", 0, 1);
        frame(&mut market, "09:00:00", 100, 2);
        frame(&mut market, "09:00:20", 110, 3);
        assert!(market.streams.bars.values().all(|(_, series)| series.deadline().is_some()));
        market.disconnected();
        assert!(market.next_deadline().is_none());
        market.configure(desired, 4);
        assert!(frame(&mut market, "09:00:30", 130, 5).is_empty());
        frame(&mut market, "09:00:50", 138, 6);
        frame(&mut market, "09:01:03", 140, 7);
        let output = close(&mut market, "09:02:02");
        let [Data::Bar(bar)] = output.as_slice() else { panic!("expected only recovered minute"); };
        assert_eq!(bar.bar_type, kinds[0]);
        assert_eq!(bar.volume, Quantity::from(2));

        // 5m and 15m retain independent retirement boundaries.
        frame(&mut market, "09:04:50", 140, 8);
        assert!(close(&mut market, "09:05:02").is_empty());
        frame(&mut market, "09:05:03", 143, 9);
        let output = close(&mut market, "09:10:02");
        assert_eq!(output.len(), 2);
        for kind in &kinds[..2] {
            assert!(output.iter().any(|data| matches!(data, Data::Bar(bar)
                if bar.bar_type == *kind && bar.volume == Quantity::from(3))));
        }
        frame(&mut market, "09:14:50", 143, 10);
        assert!(close(&mut market, "09:15:02").is_empty());
        frame(&mut market, "09:15:03", 147, 11);
        let output = close(&mut market, "09:30:02");
        assert_eq!(output.len(), 3);
        for kind in &kinds[..3] {
            assert!(output.iter().any(|data| matches!(data, Data::Bar(bar)
                if bar.bar_type == *kind && bar.volume == Quantity::from(4))));
        }
        assert!(market.streams.bars[&kinds[3]].1.deadline().is_none());
        assert!(close(&mut market, "15:00:02").is_empty());
    }

    // Crossing a scheduled recess or a business-day reset never turns an
    // interrupted cumulative difference into a newly observed trade.
    #[rstest]
    #[case::recess("20261008", "10:14:00", "20261008", "10:30:03", "10:30:04", 130)]
    #[case::new_day("20261008", "14:59:00", "20261009", "09:00:03", "09:00:04", 7)]
    fn worker_recovery_rebases_across_market_boundaries(
        #[case] old_day: &str,
        #[case] old_clock: &str,
        #[case] new_day: &str,
        #[case] new_clock: &str,
        #[case] next_clock: &str,
        #[case] resumed_volume: i32,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let mut market = ActiveMarket::<u64>::new(instrument(), MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_trades(true).unwrap();
        market.configure(desired.clone(), 0);
        let frame = |market: &mut ActiveMarket<'_, u64>, day, clock, volume, sequence| {
            let mut raw = worker_test_frame(day, clock, volume, sequence);
            raw.last_price = Some(3100.0);
            let mut output = Vec::new();
            assert!(market.process_frame(raw, |data| {
                output.push(data);
                Ok(true)
            }).unwrap());
            output
        };
        assert!(frame(&mut market, old_day, old_clock, 100, 1).is_empty());
        market.disconnected();
        market.configure(desired, 2);
        assert!(frame(&mut market, new_day, new_clock, resumed_volume, 3).is_empty());
        let output = frame(&mut market, new_day, next_clock, resumed_volume + 3, 4);
        let [Data::Trade(tick)] = output.as_slice() else { panic!("expected only post-baseline trade"); };
        assert_eq!(tick.size, Quantity::from(3));
    }

    #[rstest]
    #[case::near_receipt("09:00:09")]
    #[case::ahead_of_receipt("09:00:30")]
    fn worker_rejects_untrusted_time_before_watermark_and_rebases_projections(
        #[case] bad_time: &str,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_raw(true).unwrap();
        desired.set_quotes(true).unwrap();
        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
        desired.bars.insert(kind, BarSubscription { period, instance: 100 });
        market.configure(desired, 0);

        let frame = |time, volume, sequence| {
            let mut frame = worker_test_frame("20261008", time, volume, sequence);
            frame.bids[0].volume += volume;
            frame
        };
        let process = |market: &mut ActiveMarket<'_, u64>, frame| {
            let mut output = Vec::new();
            assert!(market.process_frame(frame, |event| {
                output.push(event);
                Ok(true)
            }).unwrap());
            output
        };
        let trades = |output: &[Data]| output.iter().filter_map(|event| match event {
            Data::Trade(tick) => Some(tick.size),
            _ => None,
        }).collect::<Vec<_>>();
        let has_clear = |output: &[Data]| output.iter().any(|event| match event {
            Data::BookDeltas(book) => book.deltas.iter().any(|delta|
                delta.action == nautilus_model::enums::BookAction::Clear),
            _ => false,
        });

        process(&mut market, frame("08:59:00", 0, 1));
        process(&mut market, frame("09:00:00", 1, 2));
        assert_eq!(trades(&process(&mut market, frame("09:00:05", 2, 3))), vec![Quantity::from(1)]);
        assert!(market.next_deadline().is_some());

        // Both coordinates are ahead of the following valid observation.
        // The proven business-day conflict, not their distance from the
        // receipt clock, is what prevents them from advancing the watermark.
        let mut bad = frame(bad_time, 3, 4);
        bad.ts_init = frame("09:00:07", 3, 4).ts_init;
        bad.trading_day = "20261009".into();
        assert!(matches!(process(&mut market, bad).as_slice(), [Data::Custom(_)]));
        assert!(market.next_deadline().is_none());

        // The invalid coordinate never became the accepted watermark.
        // Recover without attributing the uncertain quantity to this price.
        let resumed = process(&mut market, frame("09:00:08", 4, 5));
        assert!(resumed.iter().any(|event| matches!(event, Data::Quote(_))));
        assert!(has_clear(&resumed));
        assert!(trades(&resumed).is_empty());
        assert_eq!(trades(&process(&mut market, frame("09:00:09", 5, 6))), vec![Quantity::from(1)]);

        // Ordinary old arrivals do not break the newly trusted interval.
        let mut stale = frame("09:00:07", 99, 7);
        stale.ts_init = frame("09:00:10", 6, 7).ts_init;
        assert!(matches!(process(&mut market, stale).as_slice(), [Data::Custom(_)]));
        let next = process(&mut market, frame("09:00:10", 6, 8));
        assert_eq!(trades(&next), vec![Quantity::from(1)]);
        assert!(!has_clear(&next));
    }

    #[rstest]
    #[case::delayed(6_000_000_000, 0)]
    #[case::source_ahead(-6_000_000_000, -6_000_000_000)]
    fn ordered_native_snapshots_preserve_all_projections_across_clock_offsets(
        #[case] offset_ns: i64,
        #[case] tail_offset_ns: i64,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let period = bars::period(kind, instrument.id).unwrap();
        let mut market = ActiveMarket::<u64>::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_quotes(true).unwrap();
        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
        desired.bars.insert(kind, BarSubscription { period, instance: 100 });
        market.configure(desired, 0);

        let mut output = Vec::new();
        for (index, (clock, volume, offset)) in [
            ("08:59:00", 0, offset_ns),
            ("09:00:00", 1, offset_ns),
            ("09:00:10", 2, offset_ns),
            ("09:00:59", 3, tail_offset_ns),
        ].into_iter().enumerate() {
            let mut frame = worker_test_frame("20261008", clock, volume, index as u64 + 1);
            let source = frame.ts_init;
            let received: UnixNanos = source.as_u64().checked_add_signed(offset).unwrap().into();
            frame.ts_init = received;
            // Each observation changes the bid size, so every admitted
            // book emits an update instead of a forced replacement.
            frame.bids[0].volume += volume;
            output.clear();
            assert!(market.process_frame(frame, |event| {
                output.push(event);
                Ok(true)
            }).unwrap());
            let quote = output.iter().find_map(|event| match event {
                Data::Quote(quote) => Some(quote),
                _ => None,
            }).expect("ordered observation produces a quote");
            assert_eq!(quote.ts_event, source);
            assert_eq!(quote.ts_init, received);
            let book = output.iter().find_map(|event| match event {
                Data::BookDeltas(book) => Some(book),
                _ => None,
            }).expect("ordered observation produces a book update");
            assert_eq!(book.deltas.iter().any(|delta| delta.action == nautilus_model::enums::BookAction::Clear), index == 0);
            assert_eq!(book.ts_event, source);
            assert_eq!(book.ts_init, received);
            let trades: Vec<_> = output.iter().filter_map(|event| match event {
                Data::Trade(trade) => Some(trade),
                _ => None,
            }).collect();
            if index >= 2 {
                assert_eq!(trades.len(), 1);
                assert_eq!(trades[0].size, Quantity::from(1));
                assert_eq!(trades[0].ts_event, source);
                assert_eq!(trades[0].ts_init, received);
            }
        }
        if offset_ns < 0 {
            // Source progress crosses the minute boundary while the runtime
            // receipt clock is still before that boundary. It may arm early
            // publication, but cannot publish before the planned window end.
            let mut next = worker_test_frame("20261008", "09:01:00", 3, 5_u64);
            let end = next.ts_init;
            let received: UnixNanos = end.as_u64().checked_add_signed(offset_ns).unwrap().into();
            next.ts_init = received;
            assert!(market.process_frame(next, |_| Ok(true)).unwrap());
            assert!(market.next_deadline().is_some_and(|deadline| deadline >= end.as_u64()));
            let mut early = Vec::new();
            assert!(market.close_due(received, received, |event| {
                early.push(event);
                Ok(true)
            }).unwrap());
            assert!(early.is_empty());
        }
        // A late arrival with an older source coordinate remains inadmissible;
        // it must not overwrite the quote or change the Bar counter.
        let mut old = worker_test_frame("20261008", "09:00:05", 100, 6_u64);
        old.ts_init = trade_snapshot("20261008", "20261008", "09:01:00", 3, 3100).received;
        output.clear();
        assert!(market.process_frame(old, |event| {
            output.push(event);
            Ok(true)
        }).unwrap());
        assert!(output.is_empty());
        let cutoff = trade_snapshot("20261008", "20261008", "09:01:02", 3, 3100).received;
        let bar = market.streams.bars.get_mut(&kind).unwrap().1
            .close_at(cutoff, cutoff, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, trade_snapshot("20261008", "20261008", "09:01:00", 3, 3100).received);
        assert_eq!(bar.volume, Quantity::from(3));
        assert!(market.next_deadline().is_none());
    }

    #[tokio::test]
    async fn shutdown_confirmation_cannot_be_satisfied_by_the_initial_state() {
        let (commands, mut requests) = watch::channel(Some(SubscriptionSet::new()));
        let (ack, mut confirmed) = watch::channel(false);
        commands.send(None).unwrap();
        assert!(!*confirmed.borrow());
        requests.changed().await.unwrap();
        assert!(requests.borrow_and_update().is_none());
        ack.send_replace(true);
        assert!(*confirmed.wait_for(|done| *done).await.unwrap());
    }

    #[test]
    fn coalesced_consumer_changes_keep_instances_and_native_demand_distinct() {
        let mut requests = Subscriptions::default();
        requests.set_quotes(true).unwrap();
        let quote = requests.quotes;
        let native = requests.native_instance;
        requests.set_quotes(true).unwrap();
        assert_eq!(requests.quotes, quote);
        requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
        requests.set_book(BookChannel::Depth, Some(1)).unwrap();
        requests.set_raw(true).unwrap();
        requests.set_trades(true).unwrap();
        let old_delta = requests.book_deltas;
        let old_depth = requests.book_depth;
        let old_raw = requests.raw_market_data;
        let old_trade = requests.trade_ticks;
        requests.set_book(BookChannel::Deltas, None).unwrap();
        requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
        requests.set_book(BookChannel::Depth, Some(2)).unwrap();
        requests.set_raw(false).unwrap();
        requests.set_raw(true).unwrap();
        requests.set_quotes(false).unwrap();
        requests.set_quotes(true).unwrap();
        assert_ne!(requests.book_deltas, old_delta);
        assert_ne!(requests.book_depth, old_depth);
        assert_ne!(requests.raw_market_data, old_raw);
        assert_ne!(requests.quotes, quote);
        assert_eq!(requests.trade_ticks, old_trade);
        assert_eq!(requests.native_instance, native);
        let delta = requests.book_deltas;
        requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
        assert_eq!(requests.book_deltas, delta);
        requests.set_book(BookChannel::Deltas, None).unwrap();
        requests.set_book(BookChannel::Depth, None).unwrap();
        requests.set_raw(false).unwrap();
        requests.set_trades(false).unwrap();
        requests.set_quotes(false).unwrap();
        assert_eq!(requests.native_instance, None);
        requests.set_quotes(true).unwrap();
        assert_ne!(requests.native_instance, native);
    }

    #[test]
    fn common_price_contract_rejects_missing_nonpositive_and_off_grid_prices() {
        let mut instrument = instrument();
        assert!(validated_price(None, &instrument).is_none());
        assert!(validated_price(Some(Decimal::ZERO), &instrument).is_none());
        assert!(validated_price(Some(Decimal::from(-1)), &instrument).is_none());
        assert!(validated_price(Some(Decimal::new(31005, 1)), &instrument).is_none());
        assert_eq!(
            validated_price(Some(Decimal::from(3100)), &instrument),
            Some(Price::from("3100"))
        );
        instrument.price_increment = Price::from("0");
        assert!(validated_price(Some(Decimal::from(3100)), &instrument).is_none());
    }

    #[test]
    fn bar_day_plan_rejects_unmatched_auction_without_rewriting_calendar_semantics() {
        use crate::calendar::{TradingPhase, TradingSession};
        let day = "2026-10-08".parse().unwrap();
        let phase = |start: u64, end: u64, phase| TradingSession {
            trading_day: day, start: start.into(), end: end.into(), phase,
        };
        let matching = phase(10, 20, TradingPhase::AuctionMatching);
        let continuous = phase(30, 40, TradingPhase::Continuous);
        assert!(sessions::TradingDay::new(&[matching, continuous]).is_err());
        let continuous = phase(20, 40, TradingPhase::Continuous);
        assert!(sessions::TradingDay::new(&[matching, continuous]).is_ok());
        assert!(sessions::TradingDay::new(&[]).is_err());
    }

    #[test]
    fn shared_bar_plan_failure_replaces_stale_plan_without_interrupting_source_counter() {
        use observation::CounterChange;
        use trade_snapshots::Activity;
        let root = tempfile::tempdir().unwrap();
        let exchange_dir = root.path().join("SHFE");
        std::fs::create_dir(&exchange_dir).unwrap();
        // A valid calendar can describe a matching phase unsupported by
        // this Bar profile. Only the day without a night uses this template.
        let schedule = include_str!("../test_data/trading-calendar/SHFE/schedule.toml")
            .replace("[[assignments]]", r#"
day_without_night = [
    { start = 09:00:00, end = 15:00:00, phase = "continuous" },
    { start = 15:00:00, end = 15:01:00, phase = "auction_matching" },
]
[[assignments]]"#);
        std::fs::write(exchange_dir.join("schedule.toml"), schedule).unwrap();
        // session_at requires full civil-date coverage, including the
        // possible evening session of the next business day. Extend the
        // fixture past the recovery date rather than treating its
        // unknown night as closed.
        let annual = include_str!("../test_data/trading-calendar/SHFE/2026.toml")
            .replace("{ date = 2026-10-12, night = 2026-10-09 }", "{ date = 2026-10-12 }")
            .replace("coverage_end = 2026-10-13", "coverage_end = 2026-10-14")
            .replace("{ date = 2026-10-13, night = 2026-10-12 },",
                "{ date = 2026-10-13, night = 2026-10-12 },\n    { date = 2026-10-14, night = 2026-10-13 },");
        std::fs::write(exchange_dir.join("2026.toml"), annual).unwrap();
        let calendar = TradingCalendar::load(root.path()).unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut state = MarketObservationState::default();
        let mut projection = BarObservations::default();
        let context = (exchange, "RB");
        let row = |day, time, volume| {
            let mut frame = trade_snapshot(day, day, time, volume, 100);
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame
        };
        let mut failure = None;
        for (index, frame) in [
            row("20261009", "09:00:00", 10),
            row("20261009", "09:00:01", 11),
            row("20261012", "09:00:00", 20),
            row("20261012", "09:00:01", 22),
            row("20261013", "09:00:00", 30),
            row("20261013", "09:00:01", 33),
        ].into_iter().enumerate() {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            let observed = state.observe(&snapshot, &instrument, context)
                .unwrap_or_else(|error| panic!("source domain failed at fixture frame {index}: {error:#}"))
                .expect("fixture source frame must be admitted");
            let matched = auction_trade(&snapshot, observed, &instrument, context);
            let result = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB");
            match index {
                2 | 3 => {
                    let message = result.err().expect("unsupported matching phase").to_string();
                    assert!(message.contains("auction matching to end at its continuous open"));
                    assert!(projection.plan().is_none(), "old successful plan is not a fallback");
                    if let Some(previous) = &failure {
                        assert_eq!(&message, previous);
                    }
                    failure = Some(message);
                    if index == 3 {
                        assert!(matches!(observed.change, CounterChange::Delta(delta) if delta.quantity == 2));
                    }
                }
                _ => {
                    let observation = result.unwrap().unwrap();
                    assert!(projection.plan().is_some());
                    match index {
                        0 | 4 => assert!(matches!(observation.activity, Activity::Rebase)),
                        1 => assert!(matches!(observation.activity, Activity::Trade { quantity: 1, .. })),
                        5 => assert!(matches!(observation.activity, Activity::Trade { quantity: 3, .. })),
                        _ => unreachable!(),
                    }
                }
            }
        }
    }

    #[test]
    fn failed_calendar_plan_remains_a_failure_on_the_same_day() {
        use trade_snapshots::{Activity, Observation};
        let instrument = instrument();
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let phase = phases.iter().find(|phase| phase.is_continuous()).unwrap();
        let (session, _) = plan.session_for_phase(phase).unwrap();
        let bar_type = test_bar_type(instrument.id, "1-DAY");
        let mut series = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let observation = Observation {
            session, timestamp: session.start, received: session.start.into(), activity: Activity::NoTrade,
            continuous_delta: None,
            opening_prefix: false, opening_auction: None, day_extrema: None,
        };
        for _ in 0..2 {
            assert!(series.ingest_planned(observation, &plan, exchange, "UNKNOWN", &instrument).is_err());
            assert!(!series.has_planned_window(day));
        }
    }

    #[test]
    fn client_rejects_missing_exchange_calendar_before_native_connect() {
        use nautilus_common::clock::VirtualClock;

        let id = instrument().id;
        let other: InstrumentId = "m2701.DCE".parse().unwrap();
        let config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(),
                user_id: "test".into(),
                password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![id, other],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(test_calendar()),
        };
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
        let error = CtpDataClient::new(ClientId::from("CTP"), cache, config, clock).err().unwrap();
        assert!(error.to_string().contains("CTP calendar has no DCE data"));
    }

    #[tokio::test]
    async fn live_shutdown_with_retained_intent_requires_host_reset() {
        use nautilus_common::clock::VirtualClock;
        let id = instrument().id;
        let client_id = ClientId::from("CTP");
        let config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![id],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(test_calendar()),
        };
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
        let mut client = CtpDataClient::new(client_id, cache, config, clock.clone()).unwrap();
        let (mut replay, _) = replay::CtpReplayDataClient::new(
            client_id, vec![instrument()], Arc::new(test_calendar()), clock,
        ).unwrap();
        let unsupported = || nautilus_common::messages::data::SubscribeInstrument::new(
            id, Some(client_id), None, Default::default(), 0.into(), None, None,
        );
        assert!(client.subscribe_instrument(unsupported()).is_err());
        assert!(replay.subscribe_instrument(unsupported()).is_err());
        let (commands, receiver) = watch::channel(Some(SubscriptionSet::new()));
        client.commands = Some(commands);
        client.set_trade_subscription(&[id], true).unwrap();
        assert!(receiver.borrow().as_ref().unwrap()[&id].requires_market_data());
        // An explicit disconnect must remember the intent even after it
        // sends the terminal watch value. No native connection is needed.
        let (ack, shutdown_ack) = watch::channel(true);
        client.shutdown_ack = Some(shutdown_ack);
        client.disconnect().await.unwrap();
        drop(ack);
        assert!(client.restart_requires_reset);
        assert!(client.connect().await.unwrap_err().to_string().contains("reset DataEngine"));
        client.reset().unwrap();
        assert!(!client.restart_requires_reset);

        // A stopped empty worker has not discarded any host subscription.
        let (commands, _receiver) = watch::channel(Some(SubscriptionSet::new()));
        client.commands = Some(commands);
        client.stop().unwrap();
        assert!(!client.restart_requires_reset);
    }

    #[test]
    fn standard_bar_commands_track_each_subscription_independently() {
        use nautilus_common::clock::VirtualClock;

        let id = instrument().id;
        let config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(),
                user_id: "test".into(),
                password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![id],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
        };
        let client_id = ClientId::from("CTP");
        let mut clock = VirtualClock::new();
        clock.advance_time(
            trade_snapshot("20261009", "20261009", "09:00:00", 0, 100).received,
            true,
        );
        let clock = Rc::new(RefCell::new(clock));
        let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
        let mut client = CtpDataClient::new(client_id, cache, config, clock.clone()).unwrap();
        let (commands, receiver) =
            watch::channel(Some(SubscriptionSet::from([(id, Subscriptions::default())])));
        client.commands = Some(commands);
        client.definitions.insert(id, instrument());
        let reader = || receiver.borrow().as_ref().unwrap().clone();

        let short = test_bar_type(id, "3-MINUTE");
        let long = test_bar_type(id, "1-HOUR");
        let daily = test_bar_type(id, "2-DAY");
        let weekly = test_bar_type(id, "2-WEEK");
        let subscribe = |bar_types: Vec<_>| {
            SubscribeBars::new(
                bar_types,
                Some(client_id),
                Some(id.venue),
                Default::default(),
                0.into(),
                None,
                None,
            )
        };
        let book = |book_type, depth| {
            SubscribeBookDepth::new(
                id,
                book_type,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                std::num::NonZeroUsize::new(depth),
                false,
                None,
                None,
            )
        };
        assert!(client.subscribe_book_depth(book(BookType::L3_MBO, 5)).is_err());
        assert!(client.subscribe_book_depth(book(BookType::L2_MBP, 10)).is_err());
        assert!(client.subscribe_book_depth(book(BookType::L1_MBP, 2)).is_err());
        client.subscribe_book_depth(book(BookType::L2_MBP, 5)).unwrap();
        assert_eq!(reader()[&id].book_depth.map(|book| book.depth), Some(CTP_BOOK_LEVELS));
        client
            .subscribe_book_deltas(SubscribeBookDeltas::new(
                id,
                BookType::L1_MBP,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                None,
                true,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(reader()[&id].book_deltas.map(|book| book.depth), Some(1));
        let subscribe_trades = || {
            SubscribeTrades::new(
                id,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                None,
                None,
            )
        };
        client.subscribe_trades(subscribe_trades()).unwrap();
        let trade_instance = reader()[&id].trade_ticks.unwrap();
        client.config.market_data_mode = CtpMarketDataMode::HistoricalTest;
        let historical = client.subscribe_bars(subscribe(vec![short])).unwrap_err();
        assert!(historical.to_string().contains("require live market data mode"));
        assert!(reader()[&id].bars.is_empty());
        client.config.market_data_mode = CtpMarketDataMode::Live;
        client.subscribe_trades(subscribe_trades()).unwrap();
        assert_eq!(reader()[&id].trade_ticks, Some(trade_instance));
        assert!(reader()[&id].bars.is_empty());
        client
            .unsubscribe_book_depth(&UnsubscribeBookDepth::new(
                id,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                None,
                None,
            ))
            .unwrap();
        assert_eq!(reader()[&id].book_depth, None);
        assert_eq!(reader()[&id].book_deltas.map(|book| book.depth), Some(1));
        client
            .unsubscribe_book_deltas(&UnsubscribeBookDeltas::new(
                id,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                None,
                None,
            ))
            .unwrap();
        assert_eq!(reader()[&id].book_deltas, None);
        assert_eq!(reader()[&id].trade_ticks, Some(trade_instance));
        client
            .subscribe_bars(subscribe(vec![short, long, daily, weekly]))
            .unwrap();
        client
            .unsubscribe_trades(&UnsubscribeTrades::new(
                id,
                Some(client_id),
                None,
                Default::default(),
                0.into(),
                None,
                None,
            ))
            .unwrap();
        assert_eq!(reader()[&id].trade_ticks, None);
        client.subscribe_trades(subscribe_trades()).unwrap();
        assert_ne!(reader()[&id].trade_ticks.unwrap(), trade_instance);
        assert_eq!(
            reader()[&id].bars[&daily].period,
            BarPeriod::Calendar(periods::CalendarPeriod::Days(2))
        );
        assert_eq!(
            reader()[&id].bars[&weekly].period,
            BarPeriod::Calendar(periods::CalendarPeriod::Weeks(2))
        );
        let initial = reader()[&id].bars[&short].instance;
        client.subscribe_bars(subscribe(vec![short])).unwrap();
        assert_eq!(reader()[&id].bars[&short].instance, initial);
        client
            .unsubscribe_bars(&UnsubscribeBars::new(
                short,
                Some(client_id),
                Some(id.venue),
                Default::default(),
                0.into(),
                None,
                None,
            ))
            .unwrap();
        assert_eq!(
            reader()[&id].bars.keys().copied().collect::<Vec<_>>(),
            [long, daily, weekly]
        );
        let unsupported = test_bar_type(id, "1-SECOND");
        assert!(
            client
                .subscribe_bars(subscribe(vec![short, unsupported]))
                .is_err()
        );
        assert_eq!(reader()[&id].bars.len(), 3);
        client.subscribe_bars(subscribe(vec![short])).unwrap();
        assert!(reader()[&id].bars[&short].instance > initial);
        assert_eq!(
            reader()[&id].bars[&long].period,
            BarPeriod::Intraday(3600 * sessions::SECOND)
        );
        clock.borrow_mut().advance_time(
            trade_snapshot("20261231", "20261231", "09:00:00", 0, 100).received,
            true,
        );
        let pending = test_bar_type(id, "1-MINUTE");
        let error = client.subscribe_bars(subscribe(vec![pending])).unwrap_err();
        assert!(error.to_string().contains("does not cover"));
        assert!(!reader()[&id].bars.contains_key(&pending));
    }

    #[rstest]
    #[case("12-MINUTE", 12, "10:42:00", "10:42:02")]
    #[case("1-HOUR", 60, "11:30:00", "11:30:02")]
    fn legacy_fixtures_align_each_period_to_the_continuous_session_start(
        #[case] period: &str,
        #[case] minutes: u64,
        #[case] stop: &str,
        #[case] publish: &str,
    ) {
        use super::trade_snapshots::{Activity, Observation};

        let instrument = instrument();
        let snapshot = |time| trade_snapshot("20261204", "20261204", time, 0, 0);
        let opening = snapshot("10:30:00");
        let start = opening.received.as_u64();
        let (session, _) = sessions::locate_legacy_fixture(
            snapshot_datetime(&opening).unwrap(),
            start,
            &opening.trading_day,
        )
        .unwrap()
        .unwrap();
        let bar_type = test_bar_type(instrument.id, period);
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        for minute in 0..minutes {
            bars.ingest(Observation {
                session,
                timestamp: start + minute * sessions::MINUTE,
                received: (start + minute * sessions::MINUTE).into(),
                activity: Activity::Trade {
                    price: Price::from("100"),
                    quantity: 2,
                },
                continuous_delta: None,
                opening_prefix: false, opening_auction: None,
                day_extrema: None,
            });
        }
        let bar = bars
            .close_legacy_fixture(snapshot(publish).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.bar_type, bar_type);
        assert_eq!(bar.ts_event, snapshot(stop).received);
        assert_eq!(bar.volume.as_decimal(), Decimal::from(2 * minutes));
    }

    type ReplayBar = (u64, [String; 4], String);

    // Historical SimNow fixture lacks recorded arrival/adoption evidence.
    // Keep its original oracle as a legacy regression, not a production
    // coverage/receipt/auction acceptance test.
    fn replay_legacy_fixture_bars(case: &Value, pre_open: Option<&Value>, period: &str) -> Vec<ReplayBar> {
        let instrument = instrument();
        let mut bars = ReplayBars::new(instrument.id, period);
        let mut actual = Vec::new();
        let mut drain = |bars: &mut ReplayBars, now: UnixNanos| {
            while bars
                .deadline()
                .is_some_and(|deadline| deadline <= now.as_u64())
            {
                if let Some(bar) = bars.close(now, &instrument).unwrap() {
                    actual.push((
                        bar.ts_event.as_u64(),
                        [bar.open, bar.high, bar.low, bar.close].map(|p| p.to_string()),
                        bar.volume.to_string(),
                    ));
                }
            }
        };
        for raw in pre_open
            .into_iter()
            .chain(case["snapshots"].as_array().unwrap())
        {
            let mut row = trade_snapshot(
                raw["ActionDay"].as_str().unwrap(),
                raw["TradingDay"].as_str().unwrap(),
                raw["UpdateTime"].as_str().unwrap(),
                raw["Volume"].as_i64().unwrap().try_into().unwrap(),
                raw["LastPrice"].as_str().unwrap().parse().unwrap(),
            );
            row.update_millis = raw["UpdateMillisec"].as_i64().unwrap().try_into().unwrap();
            row.received = snapshot_timestamp(snapshot_datetime(&row).unwrap()).unwrap();
            drain(&mut bars, row.received);
            bars.ingest(&row, &instrument).unwrap();
        }
        drain(
            &mut bars,
            (case["finish_ns"].as_u64().unwrap() + 2_000_000_000).into(),
        );
        actual
    }

    fn assert_minute_replay(case: &Value, pre_open: Option<&Value>) {
        let expected: Vec<_> = case["expected"]
            .as_array()
            .unwrap()
            .iter()
            .skip(usize::from(pre_open.is_none()))
            .map(|row| {
                (
                    row["ts_event"].as_u64().unwrap(),
                    ["open", "high", "low", "close"]
                        .map(|key| row[key].as_str().unwrap().to_owned()),
                    row["volume"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(replay_legacy_fixture_bars(case, pre_open, "1-MINUTE"), expected);
    }

    #[test]
    #[ignore = "legacy fixture only; requires CTP_BAR_REPLAY, not production acceptance"]
    fn minute_bars_match_the_captured_simnow_replay() {
        let path = std::env::var_os("CTP_BAR_REPLAY").expect("set CTP_BAR_REPLAY");
        let spec: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let case = &spec["cases"][0];
        assert_eq!(case["trade_ohlc_only"], true);
        assert_minute_replay(case, None);
        for minutes in [3_u64, 5, 15] {
            let span = minutes * sessions::MINUTE;
            let mut groups = BTreeMap::<_, Vec<_>>::new();
            for row in case["expected"].as_array().unwrap() {
                let end = row["ts_event"].as_u64().unwrap();
                groups
                    .entry((end - 1) / span * span + span)
                    .or_default()
                    .push(row);
            }
            let expected: Vec<_> = groups
                .into_iter()
                .filter(|(_, rows)| rows.len() == minutes as usize)
                .map(|(end, rows)| {
                    let get = |row: &Value, key: &str| {
                        row[key].as_str().unwrap().parse::<Decimal>().unwrap()
                    };
                    let high = rows.iter().map(|row| get(row, "high")).max().unwrap();
                    let low = rows.iter().map(|row| get(row, "low")).min().unwrap();
                    let volume = rows.iter().map(|row| get(row, "volume")).sum::<Decimal>();
                    (
                        end,
                        [
                            get(rows[0], "open"),
                            high,
                            low,
                            get(rows.last().unwrap(), "close"),
                        ]
                        .map(|price| price.to_string()),
                        volume.to_string(),
                    )
                })
                .collect();
            assert!(!expected.is_empty());
            assert_eq!(
                replay_legacy_fixture_bars(case, None, &format!("{minutes}-MINUTE")),
                expected
            );
        }
    }

    #[test]
    #[ignore = "legacy fixture only; requires CTP_BAR_OPEN_REPLAY, not production acceptance"]
    fn minute_bars_match_simnow_opening_auction_capture() {
        let path = std::path::PathBuf::from(
            std::env::var_os("CTP_BAR_OPEN_REPLAY").expect("set CTP_BAR_OPEN_REPLAY"),
        );
        let spec: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let case = &spec["cases"][0];
        let first = &case["snapshots"][0];
        let captured = std::fs::read_to_string(path.with_file_name("events.jsonl")).unwrap();
        let auction = captured
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event["kind"] == "quote_snapshot")
            .map(|event| event["data"].clone())
            .find(|row| {
                row["UpdateTime"] == "20:59:00"
                    && row["TradingDay"] == first["TradingDay"]
                    && row["InstrumentID"] == first["InstrumentID"]
            })
            .expect("missing the captured SimNow auction");
        assert_eq!(auction["Volume"], case["initial_cumulative_volume"]);
        assert_minute_replay(case, Some(&auction));
    }

    // Recorded-receipt replay of the production counter, projection and
    // per-subscription admission. All requested series are adopted before
    // the first captured frame; the recording contains no adoption events.
    fn ingest_recorded_bar_frame(
        source: &mut TestBarObservations,
        series: &mut [(&str, BarSeries)],
        row: &QuoteSnapshot,
        instrument: &FuturesContract,
        calendar: &ExchangeCalendar,
        product: &str,
    ) -> Result<()> {
        let snapshot = TimedSnapshot::new(row, instrument)?;
        let context = (calendar, product);
        let Some(observed) = source.observation.observe(&snapshot, instrument, context)? else {
            return Ok(());
        };
        if observed.current.is_none() {
            source.projection.interrupt();
            for (_, bars) in series.iter_mut() {
                bars.interrupt();
            }
        }
        let auction = auction_trade(&snapshot, observed, instrument, context);
        let observation = source.projection.consume(&snapshot, observed, auction, instrument, calendar, product)?;
        for (_, bars) in series {
            if let Some(accepted) = bars.admit_source(observed, observation)
                && let Some(plan) = source.plan()
            {
                bars.ingest_planned(accepted, plan, calendar, product, instrument)?;
            }
        }
        Ok(())
    }

    #[rstest]
    #[case::missing_price(None)]
    #[case::off_grid_price(Some("100.5"))]
    fn rejected_price_rebase_accounts_for_known_direct_quantity(
        #[case] bad_price: Option<&str>,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |time, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", time, volume, 100);
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame
        };
        for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let mut bad = row("09:00:30", 6);
        bad.last_price = bad_price.map(|price| price.parse::<Decimal>().unwrap());
        ingest_recorded_bar_frame(&mut source, &mut series, &bad, &instrument, exchange, "RB").unwrap();
        for (_, bars) in &series {
            let d = bars.diagnostics();
            assert_eq!((d.invalidated_quantity, d.pending_quantity, d.published_quantity), (6, 0, 0));
            assert_eq!(d.unallocated_quantity, 0);
            assert!(bars.deadline().is_none());
        }
        // Neither a duplicate invalid-price observation nor subsequent
        // valid trades can recover the invalidated window's earlier quantity.
        ingest_recorded_bar_frame(&mut source, &mut series, &bad, &instrument, exchange, "RB").unwrap();
        for frame in [row("09:00:45", 7), row("09:01:00", 8), row("09:01:58", 8)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let minute = series[0].1.close(row("09:02:02", 8).received, &instrument).unwrap().unwrap();
        assert_eq!(minute.volume, Quantity::from(1));
        assert!(series[1].1.close(row("09:05:02", 8).received, &instrument).unwrap().is_none());
        for (_, bars) in &series {
            let d = bars.diagnostics();
            assert_eq!(d.published_quantity + d.pending_quantity + d.invalidated_quantity
                + d.unallocated_quantity + d.late_quantity, 8);
        }
    }

    #[rstest]
    #[case::known_zero(Some(1000), 1, false, true)]
    #[case::unknown_amount(None, 1, false, true)]
    #[case::contradictory_amount(Some(1100), 1, false, true)]
    #[case::multi_lot_gap(Some(3000), 3, false, true)]
    #[case::single_lot_wrong_amount(Some(2001), 2, false, true)]
    #[case::interrupted(Some(1000), 1, true, false)]
    fn sparse_parent_keeps_same_phase_quantity_but_not_interrupted_intervals(
        #[case] amount: Option<i32>,
        #[case] volume: i32,
        #[case] interrupt: bool,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "5-MINUTE");
        let mut series = [("5", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume, price, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = amount.map(Decimal::from);
            frame
        };
        for frame in [row("08:59:00", 0, 100, Some(0)), row("09:00:00", 1, 100, Some(1000))] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        if interrupt {
            source.observation.interrupt(CounterIssue::ContinuityLost);
            source.projection.interrupt();
            series[0].1.interrupt();
        }
        for frame in [
            row("09:03:00", volume, 100, amount),
            row("09:03:30", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
            row("09:04:59", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let bar = series[0].1.close(row("09:05:02", 0, 0, None).received, &instrument).unwrap();
        assert_eq!(bar.map(|bar| (bar.volume, bar.open, bar.close)),
            publish.then_some((Quantity::from((volume + 1) as u64), Price::from("100"), Price::from("105"))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case::exact_amount(Some(2050), true)]
    #[case::wrong_amount(Some(2051), true)]
    #[case::unknown_amount(None, true)]
    fn sparse_long_positive_interval_keeps_parent_independent_of_turnover(
        #[case] amount: Option<i32>,
        #[case] publish_parent: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume, price, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = amount.map(Decimal::from);
            frame
        };
        let mut minutes = Vec::new();
        for frame in [
            row("08:59:00", 0, 100, Some(0)),
            row("09:00:00", 1, 100, Some(1000)),
            row("09:03:15", 2, 105, amount),
            row("09:03:59", 2, 105, amount),
            row("09:04:59", 2, 105, amount),
        ] {
            for (label, bars) in &mut series {
                while bars.deadline().is_some_and(|at| at <= frame.received.as_u64()) {
                    if let Some(bar) = bars.close(frame.received, &instrument).unwrap() {
                        assert_eq!(*label, "1");
                        minutes.push(bar);
                    }
                }
            }
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        assert_eq!(minutes.len(), 2);
        assert_eq!(minutes[0].ts_event, row("09:01:00", 0, 0, None).received);
        assert_eq!(minutes[0].volume, Quantity::from(1));
        assert_eq!(minutes[1].ts_event, row("09:04:00", 0, 0, None).received);
        assert_eq!(minutes[1].volume, Quantity::from(1));
        assert_eq!(minutes[1].open, Price::from("105"));
        let cutoff = row("09:05:02", 0, 0, None).received;
        assert!(series[0].1.close(cutoff, &instrument).unwrap().is_none());
        let parent = series[1].1.close(cutoff, &instrument).unwrap();
        assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.high, bar.low, bar.close)),
            publish_parent.then_some((Quantity::from(2), Price::from("100"), Price::from("105"),
                                     Price::from("100"), Price::from("105"))));
        assert!(series.iter().all(|(_, bars)| bars.deadline().is_none()));
    }

    #[rstest]
    #[case::known_zero(true, true)]
    #[case::unknown_amount(false, true)]
    fn sparse_same_phase_zero_preserves_later_window_without_reopening_old_windows(
        #[case] known: bool,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume, price, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = amount.map(Decimal::from);
            frame
        };
        for frame in [
            row("08:59:00", 0, 100, Some(0)),
            row("09:00:00", 1, 100, Some(1000)),
            row("09:00:59", 1, 100, Some(1000)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let old = series[0].1.close(row("09:01:02", 0, 0, None).received, &instrument).unwrap().unwrap();
        assert_eq!(old.volume, Quantity::from(1));
        for frame in [
            row("09:03:15", 1, 100, known.then_some(1000)),
            row("09:03:30", 2, 105, Some(2050)),
            row("09:03:59", 2, 105, Some(2050)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let bar = series[0].1.close(row("09:04:02", 0, 0, None).received, &instrument).unwrap();
        assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume, bar.open)),
            publish.then_some((row("09:04:00", 0, 0, None).received, Quantity::from(1), Price::from("105"))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case::known_zero(Some(1000), 1, true)]
    #[case::unknown_amount(None, 1, true)]
    #[case::contradicted_amount(Some(1100), 1, false)]
    #[case::regressed_amount(Some(900), 1, false)]
    #[case::positive_gap(Some(2000), 2, false)]
    fn sparse_zero_interval_can_cover_recess_edges_inside_a_parent(
        #[case] amount: Option<i32>,
        #[case] volume: i32,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "30-MINUTE");
        let mut series = [("30", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume, price, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = amount.map(Decimal::from);
            frame
        };
        for frame in [
            row("09:59:59", 0, 100, Some(0)),
            row("10:00:00", 1, 100, Some(1000)),
            row("10:10:00", 1, 100, Some(1000)),
            row("10:35:00", volume, 100, amount),
            row("10:35:30", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
            row("10:44:59", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let cutoff = row("10:45:02", 0, 0, None).received;
        let parent = series[0].1.close(cutoff, &instrument).unwrap();
        assert_eq!(parent.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
            publish.then_some((row("10:45:00", 0, 0, None).received, Quantity::from(2),
                               Price::from("100"), Price::from("105"))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case::exact_close_timely("10:15:00", false)]
    #[case::exact_close_late("10:15:00", true)]
    #[case::missing_close_timely("10:14:59", false)]
    #[case::missing_close_late("10:14:59", true)]
    fn skipped_phase_positive_delta_invalidates_pending_windows_even_if_right_is_late(
        #[case] left: &str,
        #[case] late: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |time, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", time, volume, 100);
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame
        };
        // Simulate a reserved FIFO prefix: no timer retirement between
        // the affected left window and the later admitted callback.
        for frame in [row("09:59:59", 0), row("10:00:00", 1),
            row("10:14:00", 2), row(left, 2)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let mut right = row("13:30:00", 4);
        if late {
            right.received = row("14:00:00", 4).received;
        }
        // An entire continuous phase (10:30–11:30) was unobserved.
        // Even an exact 10:15 close cannot allocate its positive delta.
        ingest_recorded_bar_frame(&mut source, &mut series, &right, &instrument, exchange, "RB").unwrap();
        let cutoff = row("14:00:02", 4).received;
        let earlier = series[0].1.close(cutoff, &instrument).unwrap().unwrap();
        assert_eq!((earlier.ts_event, earlier.volume),
            (row("10:01:00", 0).received, Quantity::from(1)));
        assert!(series[0].1.deadline().is_none());
        assert!(series[1].1.deadline().is_none());
        for (label, bars) in &series {
            let d = bars.diagnostics();
            assert_eq!(d.unallocated_quantity, 2);
            assert_eq!(d.late_quantity, 0);
            assert_eq!(d.invalidated_quantity, if *label == "1" { 1 } else { 2 });
            assert_eq!(d.published_quantity + d.pending_quantity + d.invalidated_quantity
                + d.unallocated_quantity + d.late_quantity, 4);
        }
    }

    #[rstest]
    #[case::first_minute("10:30:03", 0, true)]
    #[case::half_second_boundary("10:30:59", 500, false)]
    #[case::second_minute("10:31:03", 0, false)]
    fn exact_close_positive_reopen_is_allocated_by_target_window(
        #[case] clock: &str,
        #[case] millis: i32,
        #[case] minute_publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume: i32, price: i32, amount: i32| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = Some(Decimal::from(amount));
            frame
        };
        for frame in [
            row("09:59:59", 0, 100, 0),
            row("10:00:00", 1, 100, 1000),
            row("10:15:00", 1, 100, 1000),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let before_reopen = row("10:15:02", 1, 100, 1000).received;
        assert_eq!(series[0].1.close(before_reopen, &instrument).unwrap().unwrap().volume, Quantity::from(1));
        assert!(series[0].1.deadline().is_none());
        assert!(series[1].1.deadline().is_some());
        let mut reopen = row(clock, 3, 105, 3100);
        reopen.update_millis = millis;
        reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
        ingest_recorded_bar_frame(&mut source, &mut series, &reopen, &instrument, exchange, "RB").unwrap();
        let cutoff = row("10:32:02", 3, 105, 3100).received;
        let minute = series[0].1.close(cutoff, &instrument).unwrap();
        assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume)),
            minute_publish.then_some((row("10:31:00", 0, 100, 0).received, Quantity::from(2))));
        assert_eq!(series[0].1.diagnostics().unallocated_quantity, if minute_publish { 0 } else { 2 });
        let tail = row("10:44:59", 3, 105, 3100);
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("10:45:02", 3, 105, 3100).received, &instrument).unwrap().unwrap();
        assert_eq!((parent.ts_event, parent.volume, parent.open, parent.close),
            (row("10:45:00", 0, 100, 0).received, Quantity::from(3), Price::from("100"), Price::from("105")));
        assert_eq!(series[1].1.diagnostics().unallocated_quantity, 0);
    }

    #[rstest]
    #[case::missing_at_open(None, 0, true, true)]
    #[case::missing_after_open(None, 500, true, true)]
    #[case::conflicting_at_open(Some(1100), 0, true, false)]
    #[case::conflicting_after_open(Some(1100), 500, false, false)]
    fn zero_quantity_at_reopen_distinguishes_missing_and_conflicting_amount(
        #[case] amount: Option<i32>,
        #[case] millis: i32,
        #[case] minute_publish: bool,
        #[case] parent_publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume, price, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
            frame.turnover = amount.map(Decimal::from);
            frame
        };
        for frame in [
            row("09:59:59", 0, 100, Some(0)),
            row("10:00:00", 1, 100, Some(1000)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let cutoff = row("10:01:02", 0, 0, None).received;
        assert_eq!(series[0].1.close(cutoff, &instrument).unwrap().unwrap().volume, Quantity::from(1));

        // Unchanged quantity directly bridges adjacent continuous phases
        // if amount is unavailable, but not if it contradicts the counters.
        // Without that bridge, a fresh 1m window needs its actual
        // opening coordinate, not a sample up to one second later.
        let mut reopen = row("10:30:00", 1, 100, amount);
        reopen.update_millis = millis;
        reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
        for frame in [
            row("10:10:00", 1, 100, Some(1000)),
            reopen,
            row("10:30:30", 2, 105, Some(2050)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        assert_eq!(series[1].1.deadline().is_some(), parent_publish);
        let cutoff = row("10:31:02", 0, 0, None).received;
        let minute = series[0].1.close(cutoff, &instrument).unwrap();
        assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
            minute_publish.then_some((row("10:31:00", 0, 0, None).received,
                Quantity::from(1), Price::from("105"), Price::from("105"))));
        let tail = row("10:44:59", 2, 105, Some(2050));
        ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
        let parent = series[1].1.close(row("10:45:02", 0, 0, None).received, &instrument).unwrap();
        assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.close)),
            parent_publish.then_some((Quantity::from(2), Price::from("100"), Price::from("105"))));
    }

    #[rstest]
    #[case::timely(0, 0, true)]
    #[case::timely_after_positive_boundary_budget(1500, 0, true)]
    #[case::cutoff(0, 2000, true)]
    #[case::event_at_cutoff(2000, 0, true)]
    #[case::late(1500, 1000, true)]
    fn sparse_ordinary_parent_closes_without_a_timely_following_snapshot(
        #[case] event_offset_ms: u64,
        #[case] delay_ms: u64,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "5-MINUTE");
        let mut series = [("5", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame
        };
        for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let cutoff = row("09:05:02", 1).received;
        let boundary_time = if event_offset_ms >= 2000 {
            "09:05:02"
        } else if event_offset_ms >= 1000 {
            "09:05:01"
        } else {
            "09:05:00"
        };
        let mut boundary = row(boundary_time, 1);
        boundary.update_millis = (event_offset_ms % 1000) as i32;
        boundary.received = UnixNanos::new(
            snapshot_timestamp(snapshot_datetime(&boundary).unwrap()).unwrap().as_u64()
                + delay_ms * 1_000_000,
        );
        let mut bar = None;
        if boundary.received >= cutoff {
            bar = series[0].1.close(cutoff, &instrument).unwrap();
        }
        ingest_recorded_bar_frame(&mut source, &mut series, &boundary, &instrument, exchange, "RB").unwrap();
        if bar.is_none() {
            bar = series[0].1.close(cutoff, &instrument).unwrap();
        }
        assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
            publish.then_some((row("09:05:00", 1).received, Quantity::from(1))));
        assert!(series[0].1.deadline().is_none());
    }

    #[test]
    fn exact_phase_end_is_left_owned_and_zero_progress_does_not_shorten_deadline() {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, millis: i32, volume: i32| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.update_millis = millis;
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
            frame
        };
        let end = row("10:15:00", 0, 0).received;
        let fallback = row("10:15:02", 0, 0).received;
        for frame in [
            row("10:13:59", 0, 0),
            row("10:14:00", 0, 1),
            row("10:14:59", 500, 2),
            row("10:15:00", 0, 3),
            row("10:15:00", 0, 4),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        assert_eq!(series[0].1.deadline(), Some(fallback.as_u64()));
        assert!(series[0].1.close(end, &instrument).unwrap().is_none());
        let progress = row("10:15:00", 500, 4);
        ingest_recorded_bar_frame(&mut source, &mut series, &progress, &instrument, exchange, "RB").unwrap();
        assert_eq!(series[0].1.deadline(), Some(fallback.as_u64()));
        assert!(series[0].1.close(progress.received, &instrument).unwrap().is_none());
        let bar = series[0].1.close(fallback, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, end);
        assert_eq!(bar.ts_init, fallback);
        assert_eq!(bar.volume, Quantity::from(4));
        assert!(series[0].1.deadline().is_none());

        // Later abnormal quantity cannot mutate a retired standard Bar.
        let later = row("10:15:03", 0, 5);
        ingest_recorded_bar_frame(&mut source, &mut series, &later, &instrument, exchange, "RB").unwrap();
        let diagnostics = series[0].1.diagnostics();
        assert_eq!(diagnostics.published_quantity, 4);
        assert_eq!(diagnostics.unallocated_quantity, 1);
        assert_eq!(diagnostics.invalidated_quantity, 0);
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case("1-MINUTE", "10:14:00", "10:15:00", true)]
    #[case("15-MINUTE", "10:00:00", "10:15:00", true)]
    #[case("30-MINUTE", "10:00:00", "10:45:00", false)]
    fn clock_close_distinguishes_final_phase_silence_from_unobserved_phase(
        #[case] period: &str,
        #[case] start: &str,
        #[case] end: &str,
        #[case] publish: bool,
    ) {
        use trade_snapshots::{Activity, Observation};
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = "2026-10-08".parse().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = sessions::TradingDay::new(phases).unwrap();
        let (session, _) = plan.session_for_phase(
            phases.iter().find(|phase| phase.is_continuous()).unwrap(),
        ).unwrap();
        let at = |time| trade_snapshot("20261008", "20261008", time, 0, 100).received;
        let kind = test_bar_type(instrument.id, period);
        let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
        bars.ingest_on_day(Observation {
            session,
            timestamp: at(start).as_u64(),
            received: at(start),
            activity: Activity::Trade { price: Price::from("100"), quantity: 2 },
            continuous_delta: None,
            opening_prefix: false, opening_auction: None,
            day_extrema: None,
        }, &plan);
        let cutoff = UnixNanos::new(at(end).as_u64() + trade_snapshots::CLOSE_DELAY);
        assert_eq!(bars.deadline(), Some(cutoff.as_u64()));
        let bar = bars.close(cutoff, &instrument).unwrap();
        assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
            publish.then_some((at(end), Quantity::from(2))));
        assert!(bars.deadline().is_none());
    }

    #[rstest]
    #[case(false)]
    #[case(true)]
    fn off_session_positive_delta_invalidates_pending_close_and_spanning_parent(
        #[case] after_zero: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("15", "15-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |clock, millis, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.update_millis = millis;
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
            frame
        };
        for frame in [row("09:59:59", 0, 0), row("10:00:00", 0, 1), row("10:14:59", 500, 2)] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        assert!(series.iter().all(|(_, bars)| bars.deadline().is_some()));
        if after_zero {
            let frame = row("10:15:00", 500, 2);
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
            // The timer can actually run between the two callbacks.
            // Zero progress must not retire the phase-ending Bar early.
            for (_, bars) in &mut series {
                assert!(bars.close(frame.received, &instrument).unwrap().is_none());
            }
        }
        // The positive callback arrives before the configured cutoff.
        let frame = row("10:15:01", 0, 3);
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        assert!(series.iter().all(|(_, bars)| bars.deadline().is_none()));
    }

    #[rstest]
    #[case::direct(false, false, false)]
    #[case::after_zero(true, false, true)]
    #[case::retired(false, true, true)]
    fn off_session_positive_interval_respects_pending_ordinary_window_coverage(
        #[case] after_zero: bool,
        #[case] retired: bool,
        #[case] minute_publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let mut series = [("1", "1-MINUTE"), ("15", "15-MINUTE")].map(|(label, period)| {
            let kind = test_bar_type(instrument.id, period);
            (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
        });
        let mut source = TestBarObservations::default();
        let row = |clock, millis, volume| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.update_millis = millis;
            frame.turnover = Some(Decimal::from(volume * 1000));
            frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
            frame
        };
        for frame in [
            row("09:59:59", 0, 0), row("10:00:00", 0, 1),
            row("10:13:00", 0, 2), row("10:13:30", 0, 3),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let cutoff = row("10:13:30", 0, 3).received;
        assert_eq!(series[0].1.close(cutoff, &instrument).unwrap().unwrap().volume, Quantity::from(1));
        let mut minute = None;
        if retired {
            minute = series[0].1.close(row("10:14:02", 0, 3).received, &instrument).unwrap();
        }
        // Without retirement, model the already reserved callback prefix.
        // A zero interval first proves no extra volume through the
        // ordinary window; a direct positive interval does not.
        if after_zero {
            ingest_recorded_bar_frame(&mut source, &mut series,
                &row("10:15:00", 500, 3), &instrument, exchange, "RB").unwrap();
        }
        ingest_recorded_bar_frame(&mut source, &mut series,
            &row("10:15:01", 0, 4), &instrument, exchange, "RB").unwrap();
        let cutoff = row("10:15:02", 0, 4).received;
        if minute.is_none() {
            minute = series[0].1.close(cutoff, &instrument).unwrap();
        }
        assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume)),
            minute_publish.then_some((row("10:14:00", 0, 0).received, Quantity::from(2))));
        assert!(series[1].1.close(cutoff, &instrument).unwrap().is_none());
        let d = series[0].1.diagnostics();
        assert_eq!(d.published_quantity, if minute_publish { 3 } else { 1 });
        assert_eq!(d.invalidated_quantity, if minute_publish { 0 } else { 2 });
        let d = series[1].1.diagnostics();
        assert_eq!(d.invalidated_quantity, 3);
        for (_, bars) in &series {
            let d = bars.diagnostics();
            assert_eq!(d.unallocated_quantity, 1);
            assert_eq!(d.published_quantity + d.invalidated_quantity + d.unallocated_quantity, 4);
            assert!(bars.deadline().is_none());
        }
    }

    #[rstest]
    #[case::known_zero(Some(1000), 1, 0, true)]
    #[case::unknown_amount(None, 1, 0, true)]
    #[case::contradictory_amount(Some(1100), 1, 0, true)]
    #[case::positive_increment(Some(2000), 2, 0, false)]
    #[case::late_zero(Some(1000), 1, 2000, true)]
    fn off_session_progress_and_phase_close_validity_are_independent(
        #[case] amount: Option<i32>,
        #[case] volume: i32,
        #[case] delay_ms: u64,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, millis: i32, volume: i32, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.update_millis = millis;
            frame.turnover = amount.map(Decimal::from);
            frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
            frame
        };
        for frame in [
            row("10:13:59", 0, 0, Some(0)),
            row("10:14:00", 0, 0, Some(0)),
            row("10:14:15", 0, 1, Some(1000)),
            row("10:14:58", 500, 1, Some(1000)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let end = row("10:15:00", 0, 0, None).received;
        let cutoff = row("10:15:02", 0, 0, None).received;
        let mut boundary = row("10:15:00", 500, volume, amount);
        boundary.received = UnixNanos::new(boundary.received.as_u64() + delay_ms * 1_000_000);
        let mut bar = None;
        if boundary.received >= cutoff {
            bar = series[0].1.close(cutoff, &instrument).unwrap();
        }
        ingest_recorded_bar_frame(&mut source, &mut series, &boundary, &instrument, exchange, "RB").unwrap();
        if boundary.received < cutoff {
            let expected = if volume > 1 {
                None
            } else {
                Some(cutoff.as_u64())
            };
            assert_eq!(series[0].1.deadline(), expected);
        }
        if bar.is_none() {
            bar = series[0].1.close(cutoff, &instrument).unwrap();
        }
        assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
            publish.then_some((end, Quantity::from(1), Price::from("100"), Price::from("100"))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case::unchanged(Some(1000), 1, Some(1000), 1, false, true)]
    #[case::unknown_amount(None, 1, Some(1000), 1, false, true)]
    #[case::all_amounts_missing(None, 1, None, 1, false, true)]
    #[case::conflict_after_missing(None, 1, Some(1100), 1, false, false)]
    #[case::conflict_then_restored(Some(1100), 1, Some(1000), 1, false, false)]
    #[case::changed_off_session(Some(2000), 2, Some(2000), 2, false, false)]
    #[case::changed_reopen(Some(1000), 1, Some(2000), 2, false, false)]
    #[case::interrupted(Some(1000), 1, Some(1000), 1, true, false)]
    fn off_session_zero_chain_preserves_reopen_prefix(
        #[case] off_amount: Option<i32>,
        #[case] off_volume: i32,
        #[case] reopen_amount: Option<i32>,
        #[case] reopen_volume: i32,
        #[case] interrupt: bool,
        #[case] publish: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |clock: &str, millis: i32, volume: i32, amount: Option<i32>| {
            let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
            frame.update_millis = millis;
            frame.turnover = amount.map(Decimal::from);
            frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
            frame
        };
        for frame in [
            row("10:13:59", 0, 0, Some(0)),
            row("10:14:00", 0, 0, Some(0)),
            row("10:14:15", 0, 1, Some(1000)),
            row("10:14:58", 500, 1, Some(1000)),
            row("10:15:00", 500, off_volume, off_amount),
            row("10:16:00", 0, off_volume, off_amount),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
            // Retire the previous window at its actual cutoff, before
            // advancing through the recess.
            if frame.update_time == "10:15:00" {
                let cutoff = row("10:15:02", 0, 0, None).received;
                let _ = series[0].1.close(cutoff, &instrument).unwrap();
            }
        }
        if interrupt {
            source.disconnected();
            series[0].1.interrupt();
        }
        for frame in [
            row("10:30:00", 500, reopen_volume, reopen_amount),
            row("10:30:02", 500, reopen_volume + 1, reopen_amount.map(|amount| amount + 1000)),
            row("10:30:59", 0, reopen_volume + 1, reopen_amount.map(|amount| amount + 1000)),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let end = row("10:31:00", 0, 0, None).received;
        let cutoff = row("10:31:02", 0, 0, None).received;
        let bar = series[0].1.close(cutoff, &instrument).unwrap();
        assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
            publish.then_some((end, Quantity::from(1))));
        assert!(series[0].1.deadline().is_none());
    }

    #[rstest]
    #[case::initial_at_open(0, false)]
    #[case::initial_after_open(500, false)]
    #[case::reconnect_at_open(0, true)]
    #[case::reconnect_after_open(500, true)]
    fn recorded_bar_replay_does_not_claim_an_unobserved_subscription_prefix(
        #[case] millis: i32,
        #[case] reconnect: bool,
    ) {
        let calendar = test_calendar();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let kind = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
        let mut source = TestBarObservations::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        // Starting at a continuous open with a nonzero cumulative amount
        // is not equivalent to having witnessed its auction/prefix.
        if reconnect {
            ingest_recorded_bar_frame(&mut source, &mut series, &row("08:59:00", 0, 100), &instrument, exchange, "RB").unwrap();
            source.disconnected();
            series[0].1.interrupt();
        }
        let mut first = row("09:00:00", 100, 100);
        first.update_millis = millis;
        first.received = snapshot_timestamp(snapshot_datetime(&first).unwrap()).unwrap();
        for frame in [
            first,
            row("09:00:59", 101, 101),
            row("09:01:00", 102, 102),
            row("09:01:59", 103, 103),
        ] {
            ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        }
        let now = row("09:02:02", 103, 103).received;
        let bar = series[0].1.close(now, &instrument).unwrap().unwrap();
        assert_eq!(bar.ts_event, row("09:02:00", 0, 0).received);
        assert_eq!(bar.volume, Quantity::from(2));
        assert_eq!(bar.open, Price::from("102"));
        assert!(series[0].1.deadline().is_none());

        // An invalid cumulative observation retires any still-pending Bar.
        ingest_recorded_bar_frame(&mut source, &mut series, &row("09:02:00", 104, 104), &instrument, exchange, "RB").unwrap();
        assert!(series[0].1.deadline().is_some());
        ingest_recorded_bar_frame(&mut source, &mut series, &row("09:02:01", -1, 104), &instrument, exchange, "RB").unwrap();
        assert!(series[0].1.deadline().is_none());
    }

    #[test]
    #[ignore = "requires a recorded quote capture and CSV output; RB2709 additionally requires a recorded contract definition"]
    fn export_rb2701_wh6_replay() -> Result<()> {
        use std::{
            env, fs,
            io::{BufRead, BufReader, BufWriter, Write},
            path::Path,
        };

        let capture = env::var_os("CTP_WH6_CAPTURE").context("set CTP_WH6_CAPTURE")?;
        let output = env::var_os("CTP_WH6_CSV").context("set CTP_WH6_CSV")?;
        let day = env::var("CTP_WH6_TRADING_DAY").context("set CTP_WH6_TRADING_DAY")?;
        let trading_day = Date::strptime("%Y%m%d", &day)?;
        let calendar_bars = env::var("CTP_WH6_CALENDAR_BARS").as_deref() == Ok("1");
        let last_day = env::var("CTP_WH6_LAST_TRADING_DAY").unwrap_or_else(|_| day.clone());
        let end_day = Date::strptime("%Y%m%d", &last_day)?;
        ensure!(
            end_day >= trading_day,
            "reversed CTP replay trading-day range"
        );
        ensure!(
            calendar_bars || end_day == trading_day,
            "intraday export requires one trading day"
        );
        let calendar = TradingCalendar::load(Path::new("config/calendar"))?;
        let exchange = calendar
            .exchange(CtpExchange::Shfe)
            .context("missing SHFE calendar")?;
        // Keep the historical RB2701 fixture and command unchanged.
        // Never assign RB2701's activation/expiration dates to RB2709.
        let symbol = env::var("CTP_WH6_INSTRUMENT").unwrap_or_else(|_| "rb2701".to_owned());
        ensure!(matches!(symbol.as_str(), "rb2701" | "rb2709"), "unsupported recorded replay symbol");
        let instrument = if symbol == "rb2701" {
            instrument()
        } else {
            let metadata = env::var_os("CTP_WH6_INSTRUMENT_CAPTURE")
                .context("set CTP_WH6_INSTRUMENT_CAPTURE to a completed CTP read-only instrument query log")?;
            let mut definition = None;
            let mut query_id = None;
            let mut completed = false;
            for line in BufReader::new(fs::File::open(metadata)?).lines() {
                let event: Value = serde_json::from_str(&line?)?;
                if event["kind"] != "instrument" || event["domain"] != "Trader" {
                    continue;
                }
                let raw = &event["data"];
                let id = event["request_id"].as_i64().context("missing instrument query request ID")?;
                if raw["InstrumentID"] == symbol.as_str() {
                    ensure!(event["error_id"].as_i64().unwrap_or(0) == 0, "instrument query error");
                    ensure!(definition.is_none(), "duplicate replay contract definitions");
                    query_id = Some(id);
                    definition = Some(raw.clone());
                }
                if query_id == Some(id) {
                    ensure!(event["error_id"].as_i64().unwrap_or(0) == 0, "instrument query error");
                    if event["is_last"] == true {
                        completed = true;
                    }
                }
            }
            ensure!(completed, "no completed replay instrument query");
            let raw = definition.context("missing replay contract definition")?;
            let field = |name: &str| -> Result<&str> {
                raw[name].as_str().with_context(|| format!("missing instrument field {name}"))
            };
            ensure!(field("ExchangeID")? == "SHFE" && field("ProductID")?.eq_ignore_ascii_case("rb"),
                "unexpected replay instrument identity");
            parse_future(CtpInstrument {
                instrument_id: field("InstrumentID")?,
                exchange_id: field("ExchangeID")?,
                product_id: field("ProductID")?,
                product_class: field("ProductClass")?,
                open_date: field("OpenDate")?,
                expire_date: field("ExpireDate")?,
                volume_multiple: raw["VolumeMultiple"].as_i64().context("missing VolumeMultiple")?.try_into()?,
                price_tick: field("PriceTick")?.parse()?,
            }, 0.into(), 0.into())?
        };
        exchange.sessions("RB", trading_day)?;
        let mut snapshots = TestBarObservations::default();
        let periods: &[(&str, &str)] = if calendar_bars {
            &[("1-DAY", "1-DAY"), ("1-WEEK", "1-WEEK")]
        } else {
            &[("1", "1-MINUTE"), ("5", "5-MINUTE"), ("15", "15-MINUTE"),
              ("30", "30-MINUTE"), ("60", "1-HOUR")]
        };
        let mut series = periods
            .iter()
            .map(|&(label, period)| {
                let bar_type = test_bar_type(instrument.id, period);
                (
                    label,
                    BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap()),
                )
            })
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        let drain = |series: &mut [(&'static str, BarSeries)],
                     now: UnixNanos,
                     rows: &mut Vec<_>|
         -> Result<()> {
            for (label, series) in series {
                while series
                    .deadline()
                    .is_some_and(|deadline| deadline <= now.as_u64())
                {
                    if let Some(bar) = series.close(now, &instrument)? {
                        rows.push((*label, bar));
                    }
                }
            }
            Ok(())
        };
        let mut previous = UnixNanos::default();
        let mut count = 0;
        for line in BufReader::new(fs::File::open(capture)?).lines() {
            let event: Value = serde_json::from_str(&line?)?;
            let raw = &event["data"];
            if event["kind"] != "quote_snapshot"
                || raw["InstrumentID"] != instrument.id.symbol.as_str()
            {
                continue;
            }
            let source_day = raw["TradingDay"].as_str().context("missing TradingDay")?;
            if source_day < day.as_str() || source_day > last_day.as_str() {
                continue;
            }
            let mut row = trade_snapshot(
                raw["ActionDay"].as_str().context("missing ActionDay")?,
                source_day,
                raw["UpdateTime"].as_str().context("missing UpdateTime")?,
                raw["Volume"]
                    .as_i64()
                    .context("missing Volume")?
                    .try_into()?,
                0,
            );
            row.instrument_id = symbol.clone();
            // Preserve missing/non-representable prices as unavailable,
            // rather than aborting an otherwise useful zero-counter frame.
            row.last_price = raw["LastPrice"].as_str().and_then(|price| price.parse().ok());
            if let Some(exchange_id) = raw["ExchangeID"].as_str().filter(|value| !value.is_empty()) {
                ensure!(exchange_id == "SHFE", "unexpected replay quote exchange");
            }
            row.update_millis = raw["UpdateMillisec"]
                .as_i64()
                .context("missing UpdateMillisec")?
                .try_into()?;
            row.turnover = raw["Turnover"]
                .as_str()
                .and_then(|amount| amount.parse().ok());
            row.day_high = raw["HighestPrice"]
                .as_str()
                .and_then(|price| price.parse().ok());
            row.day_low = raw["LowestPrice"]
                .as_str()
                .and_then(|price| price.parse().ok());
            row.received = UnixNanos::new(
                event["received_ns"]
                    .as_str()
                    .context("missing receipt timestamp")?
                    .parse()?,
            );
            ensure!(
                row.received >= previous,
                "quote receipt times are out of order"
            );
            previous = row.received;
            count += 1;
            drain(&mut series, row.received, &mut rows)?;
            ingest_recorded_bar_frame(
                &mut snapshots, &mut series, &row, &instrument, exchange, "RB",
            )?;
        }
        ensure!(count > 0, "no matching {symbol} snapshots for {trading_day}");
        // Let the publication grace period expire without extending market-data coverage.
        drain(
            &mut series,
            UnixNanos::new(previous.as_u64() + trade_snapshots::CLOSE_DELAY),
            &mut rows,
        )?;
        rows.sort_unstable_by_key(|(period, bar)| (*period, bar.ts_event));
        let mut csv = BufWriter::new(fs::File::create_new(output)?);
        let column = if calendar_bars {
            "period"
        } else {
            "period_minutes"
        };
        writeln!(
            csv,
            "instrument,trading_day,{column},end,open,high,low,close,volume"
        )?;
        let timezone = get_timezone("Asia/Shanghai")?;
        for (period, bar) in rows {
            let timestamp = jiff::Timestamp::from_nanosecond(i128::from(bar.ts_event.as_u64()))?;
            let close_day = if calendar_bars {
                timezone.to_datetime(timestamp).date()
            } else {
                trading_day
            };
            writeln!(
                csv,
                "{},{close_day},{period},{timestamp},{},{},{},{},{}",
                instrument.id, bar.open, bar.high, bar.low, bar.close, bar.volume,
            )?;
        }
        csv.flush()?;
        Ok(())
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
        quote.asks[0].price = None;
        assert!(parse_quote(&quote, &instrument).is_err());
    }

    #[test]
    fn book_depth_keeps_contiguous_levels_and_can_clear_either_side() {
        use nautilus_model::orderbook::OrderBook;

        let instrument = instrument();
        let mut raw = captured_quote();
        raw.bids[1] = BookLevel {
            price: Some(3071.into()),
            volume: 8,
        };
        raw.asks[0].volume = 0;
        let read = |raw: &QuoteSnapshot| {
            TimedSnapshot::new(raw, &instrument)
                .unwrap()
                .book_depth(&instrument, CTP_BOOK_LEVELS)
                .unwrap()
        };
        let depth = read(&raw);
        assert_eq!(
            depth
                .bids
                .iter()
                .map(|order| order.price)
                .collect::<Vec<_>>(),
            [Price::from("3073"), Price::from("3071")]
        );
        assert!(depth.asks.is_empty());
        assert_eq!(depth.bid_counts.as_slice(), &[0, 0]);
        let mut book = OrderBook::new(instrument.id, BookType::L2_MBP);
        book.apply_depth(&depth).unwrap();
        assert_eq!(book.best_bid_price(), Some(Price::from("3073")));
        raw.bids.fill(BookLevel::default());
        book.apply_depth(&read(&raw)).unwrap();
        assert!(book.best_bid_price().is_none());
        assert!(book.best_ask_price().is_none());
    }

    #[test]
    fn all_book_views_reject_invalid_or_noncontiguous_source_levels() {
        let instrument = instrument();
        let valid = captured_quote();
        let bad = [
            BookLevel { price: None, volume: 5 },
            BookLevel { price: Some(Decimal::ZERO), volume: 5 },
            BookLevel { price: None, volume: -1 },
            BookLevel { price: Some(Decimal::new(30725, 1)), volume: 5 },
            BookLevel { price: Some(3073.into()), volume: 5 },
            BookLevel { price: Some(3074.into()), volume: 5 },
        ];
        for level in bad {
            let mut raw = valid.clone();
            raw.bids[1] = level;
            let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
            assert!(ValidatedBook::new(&snapshot, &instrument).is_err());
            assert!(parse_quote(&raw, &instrument).is_err());
            assert!(snapshot.book_depth(&instrument, 1).is_err());
        }
        let mut raw = valid;
        raw.bids[2] = BookLevel { price: Some(3071.into()), volume: 5 };
        let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
        assert!(ValidatedBook::new(&snapshot, &instrument).is_err());
        raw.bids[0] = BookLevel { price: None, volume: 5 };
        assert!(parse_quote(&raw, &instrument).is_err());
    }

    #[test]
    fn quote_and_depth_use_the_same_validated_top_and_preserve_empty_sides() {
        let instrument = instrument();
        let mut raw = captured_quote();
        raw.bids[1] = BookLevel { price: Some(3071.into()), volume: 8 };
        let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
        let book = ValidatedBook::new(&snapshot, &instrument).unwrap();
        let quote = book.quote(&snapshot, &instrument).unwrap().unwrap();
        let full = book.depth(&snapshot, &instrument, 5).unwrap();
        let top = book.depth(&snapshot, &instrument, 1).unwrap();
        assert_eq!(quote.bid_price, full.bids[0].price);
        assert_eq!(quote.bid_size, full.bids[0].size);
        assert_eq!(quote.ask_price, top.asks[0].price);
        assert_eq!(quote.ask_size, top.asks[0].size);
        assert_eq!(top.bids.len(), 1);
        assert_eq!(full.bids.len(), 2);
        assert!(book.depth(&snapshot, &instrument, 6).is_err());
        assert!(book.depth(&snapshot, &instrument, 0).is_err());

        raw.asks.fill(BookLevel::default());
        let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
        let book = ValidatedBook::new(&snapshot, &instrument).unwrap();
        assert!(book.quote(&snapshot, &instrument).unwrap().is_none());
        let depth = book.depth(&snapshot, &instrument, 5).unwrap();
        assert!(depth.asks.is_empty());
        assert_eq!(depth.bids.len(), 2);
    }

    #[test]
    fn book_depth_detects_same_time_size_changes_and_resends_after_reconnect() {
        let instrument = instrument();
        let mut raw = captured_quote();
        let read = |raw: &QuoteSnapshot| {
            TimedSnapshot::new(raw, &instrument)
                .unwrap()
                .book_depth(&instrument, CTP_BOOK_LEVELS)
        };
        let mut snapshots = BookSnapshots::default();
        let first = read(&raw).unwrap();
        assert!(snapshots.accept(&first));
        assert!(!snapshots.accept(&first));
        raw.bids[0].volume += 1;
        let changed = read(&raw).unwrap();
        assert!(snapshots.accept(&changed));
        snapshots.request_snapshot();
        let mut old = changed.clone();
        old.ts_event = UnixNanos::new(changed.ts_event.as_u64() - 1);
        assert!(!snapshots.accept(&old));
        assert!(snapshots.accept(&changed));
        assert!(!snapshots.accept(&changed));
        raw.asks[0].price = Some(3072.into());
        assert!(read(&raw).is_err());
    }

    #[test]
    fn book_deltas_reconcile_new_prices_and_reset_on_reconnect() {
        use nautilus_model::{
            enums::{BookAction, RecordFlag},
            orderbook::OrderBook,
        };

        let instrument = instrument();
        let mut raw = captured_quote();
        let read = |raw: &QuoteSnapshot| {
            TimedSnapshot::new(raw, &instrument)
                .unwrap()
                .book_depth(&instrument, CTP_BOOK_LEVELS)
                .unwrap()
        };
        let mut snapshots = BookSnapshots::default();
        let mut book = OrderBook::new(instrument.id, BookType::L2_MBP);
        let initial = read(&raw);
        let first = snapshots.deltas(&initial).unwrap();
        assert_eq!(first.deltas[0].action, BookAction::Clear);
        assert!(RecordFlag::F_SNAPSHOT.matches(first.flags));
        assert!(RecordFlag::F_LAST.matches(first.flags));
        book.apply_deltas(&first).unwrap();
        assert!(snapshots.deltas(&initial).is_none());

        raw.bids[0].volume += 5;
        raw.bids[1] = BookLevel {
            price: Some(3071.into()),
            volume: 8,
        };
        raw.asks[0].volume = 0;
        let newer = read(&raw);
        let update = snapshots.deltas(&newer).unwrap();
        assert_eq!(
            update
                .deltas
                .iter()
                .map(|delta| delta.action)
                .collect::<Vec<_>>(),
            [BookAction::Delete, BookAction::Update, BookAction::Add]
        );
        assert!(!RecordFlag::F_SNAPSHOT.matches(update.flags));
        book.apply_deltas(&update).unwrap();
        assert_eq!(book.best_bid_size(), Some(Quantity::from(115)));
        assert!(book.best_ask_price().is_none());

        snapshots.request_snapshot();
        let mut stale = newer.clone();
        stale.ts_event = UnixNanos::new(newer.ts_event.as_u64() - 1);
        assert!(snapshots.deltas(&stale).is_none());
        let repeated = snapshots.deltas(&newer).unwrap();
        assert_eq!(repeated.deltas[0].action, BookAction::Clear);
        book.apply_deltas(&repeated).unwrap();
        assert_eq!(book.best_bid_size(), Some(Quantity::from(115)));

        snapshots.request_snapshot();
        raw.bids.fill(BookLevel::default());
        let empty = snapshots.deltas(&read(&raw)).unwrap();
        assert_eq!(empty.deltas.len(), 1);
        assert!(RecordFlag::F_LAST.matches(empty.flags));
        book.apply_deltas(&empty).unwrap();
        assert!(book.best_bid_price().is_none());
    }

    #[rstest]
    fn reconnect_retains_the_quote_watermark_without_losing_same_time_book_changes() {
        let mut last_quote = None;
        let first = parse_quote(&captured_quote(), &instrument()).unwrap();
        assert!(accept_quote(&mut last_quote, &first));
        // A new native generation does not reset this publication watermark.

        let mut duplicate = first;
        duplicate.ts_init = (first.ts_init.as_u64() + 1).into();
        assert!(!accept_quote(&mut last_quote, &duplicate));

        let mut stale = first;
        stale.ts_event = (first.ts_event.as_u64() - 1).into();
        assert!(!accept_quote(&mut last_quote, &stale));

        let mut changed_book = first;
        changed_book.bid_size = Quantity::from(2);
        if first.bid_size == changed_book.bid_size {
            changed_book.bid_size = Quantity::from(3);
        }
        assert!(accept_quote(&mut last_quote, &changed_book));
    }
}
