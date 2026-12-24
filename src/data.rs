//! Nautilus market data client for CTP.

mod bar_observation;
mod bars;
mod history;
mod book;
mod publication;
mod observation;
pub mod replay;
#[cfg_attr(not(feature = "md-store"), allow(dead_code))]
pub mod recording;
mod trade_ticks;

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
            RequestBars, RequestCustomData, SubscribeBars, SubscribeBookDeltas, SubscribeBookDepth, SubscribeCustomData,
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
    types::{Price, Quantity, quantity::QUANTITY_MAX},
};
use rust_decimal::Decimal;
use tokio::sync::watch;

#[cfg(test)]
use crate::bar_plan::bar_schedule;

use crate::{
    bar_plan::periods,
    history_source,
    calendar::ExchangeCalendar,
    common::enums::{CtpExchange, ctp_venue, split_future_id},
    common::{sdk_decimal, parse::{cached_future, same_market_definition}},
    common::reconnect::{FrontSelection, FrontStatus, front_backoff, reset_md_backoff_after_session},
    config::{CtpDataClientConfig, CtpMarketDataMode},
    ctp_api::{
        MdEvent, MdRecoveryAction, MdSession, NativeFrontSlot,
    },
    market_data::{CTP_BOOK_LEVELS, CtpBar, CtpMarketDataLevel, CtpTick, RawMarketData, WireText},
    provider::CtpInstrumentProvider,
};

use self::{
    bars::{BarPeriod, BarSeries},
    book::{BookSnapshots, ValidatedBook},
    publication::DataPublisher,
    recording::{RecordingEvent, RecordingSender, RecordingSnapshot},
    bar_observation::BarObservationState,
    observation::{CounterIssue, MarketObservationState, auction_trade},
    trade_ticks::TradeTicks,
};

pub(crate) struct CtpDataClient {
    client_id: ClientId,
    config: CtpDataClientConfig,
    history: Option<history::LiveHistory>,
    #[cfg(feature = "md-store")]
    recording_enabled: bool,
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
    dispatcher_correlation: Option<nautilus_core::UUID4>,
}

type SubscriptionSet = BTreeMap<InstrumentId, Subscriptions>;

// Bound recovery's wait for the actual dispatcher acknowledgement.
const DISPATCHER_RECOVERY_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn validate_bar_type(bar_type: BarType) -> Result<()> {
    bars::period(bar_type, bar_type.instrument_id()).map(drop)
}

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

    fn set_bar(
        &mut self,
        bar_type: BarType,
        period: BarPeriod,
        subscribe: bool,
        custom: bool,
    ) -> Result<()> {
        if subscribe && !self.bars.contains_key(&bar_type) {
            let instance = self.allocate_instance()?;
            self.bars.insert(bar_type, BarSubscription {
                period, instance, standard: false, custom: None,
            });
        }
        if let Some(subscription) = self.bars.get_mut(&bar_type) {
            if custom {
                if subscribe && subscription.custom.is_none() {
                    subscription.custom = Some(Arc::new(CtpBar::data_type(bar_type)));
                } else if !subscribe {
                    subscription.custom = None;
                }
            } else {
                subscription.standard = subscribe;
            }
            if !subscription.standard && subscription.custom.is_none() {
                self.bars.remove(&bar_type);
            }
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

#[derive(Clone)]
struct BarSubscription {
    period: BarPeriod,
    instance: u64,
    standard: bool,
    custom: Option<Arc<DataType>>,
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
        let mut identities =
            std::collections::HashSet::with_capacity(config.instrument_ids.len());
        for id in &config.instrument_ids {
            let exchange = split_future_id(id)?.1;
            let calendar = config.calendar.exchange(exchange)
                .with_context(|| format!("CTP calendar has no {exchange} data for {id}"))?;
            ensure!(
                calendar.timezone() == "Asia/Shanghai",
                "CTP calendar for {exchange} must use Asia/Shanghai, got {}",
                calendar.timezone()
            );
            ensure!(identities.insert(*id), "Duplicate CTP instrument {id}");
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
        CtpBar::register_json()?;
        #[cfg(feature = "md-store")]
        let history = Some(history::LiveHistory::new(Arc::new(crate::md_store::default_history(config.calendar.clone()))));
        #[cfg(not(feature = "md-store"))]
        let history = None;
        Ok(Self {
            client_id,
            config,
            history,
            #[cfg(feature = "md-store")]
            recording_enabled: false,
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
            dispatcher_correlation: None,
        })
    }

    pub(crate) fn with_history_source(mut self, source: Arc<dyn history_source::BarHistorySource>) -> Self {
        self.history = Some(history::LiveHistory::new(source));
        self
    }

    #[cfg(feature = "md-store")]
    pub(crate) fn enable_recording(mut self) -> Self {
        self.recording_enabled = true;
        self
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
        publication::remove_handler(&mut self.dispatcher_correlation)?;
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

    fn update_intent(&self, subscribe: bool, update: impl FnOnce(&mut SubscriptionSet) -> Result<()>) -> Result<()> {
        let Some(commands) = &self.commands else {
            // LiveNode can drain queued unsubscriptions after disconnect.
            // Validate them normally, but there is no native intent left
            // to release. Do not clear the host reset requirement here.
            ensure!(!subscribe && self.restart_requires_reset && !self.tasks.is_open()
                && self.tasks.is_empty(), "CTP MD is not started");
            self.native_slot.ensure_idle()?;
            return update(&mut SubscriptionSet::new());
        };
        let mut requests = commands.borrow().as_ref().context("CTP MD is shutting down")?.clone();
        update(&mut requests)?;
        commands.send(Some(requests))?;
        Ok(())
    }

    fn change_subscriptions(
        &self,
        ids: &[InstrumentId],
        subscribe: bool,
        mut change: impl FnMut(&mut Subscriptions) -> Result<()>,
    ) -> Result<()> {
        ensure!(!ids.is_empty(), "CTP subscription has no instruments");
        self.update_intent(subscribe, |requests| {
            for id in ids {
                ensure!(
                    self.config.instrument_ids.binary_search(id).is_ok(),
                    "CTP instrument {id} is not configured"
                );
                change(requests.entry(*id).or_default())?;
            }
            Ok(())
        })
    }

    fn set_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, subscribe, |requests| requests.set_quotes(subscribe))
    }

    fn set_trade_subscription(&self, ids: &[InstrumentId], subscribe: bool) -> Result<()> {
        self.change_subscriptions(ids, subscribe, |requests| requests.set_trades(subscribe))
    }

    fn set_raw_subscription(&self, data_type: &DataType, subscribe: bool) -> Result<()> {
        let id = self
            .config
            .instrument_ids
            .iter()
            .copied()
            .find(|&id| *data_type == CtpTick::data_type(id))
            .context("Expected CtpTick for a configured CTP instrument")?;
        self.change_subscriptions(&[id], subscribe, |requests| requests.set_raw(subscribe))
    }

    fn set_book_subscription(
        &self,
        ids: &[InstrumentId],
        channel: BookChannel,
        depth: Option<usize>,
    ) -> Result<()> {
        self.change_subscriptions(ids, depth.is_some(), |requests| requests.set_book(channel, depth))
    }

    fn require_exchange_calendar(&self, id: InstrumentId, period: BarPeriod) -> Result<()> {
        ensure!(self.config.market_data_mode == CtpMarketDataMode::Live,
            "CTP live bar subscriptions require live market data mode");
        let exchange = split_future_id(&id)?.1;
        let calendar = self.config.calendar
            .exchange(exchange)
            .with_context(|| format!("CTP bar calendar has no {exchange} data"))?;
        let instrument = self
            .definitions
            .get(&id)
            .context("CTP bar instrument definition is unavailable")?;
        require_bar_calendar(instrument, calendar, period, self.clock.borrow().timestamp_ns())
    }

    fn validate_history_series(&self, kind: BarType) -> Result<()> {
        let id = kind.instrument_id();
        ensure!(self.config.instrument_ids.binary_search(&id).is_ok(),
            "CTP instrument {id} is not configured");
        Ok(())
    }

    fn set_bar_subscription(&self, types: &[BarType], subscribe: bool, custom: bool) -> Result<()> {
        ensure!(!types.is_empty(), "CTP bar subscription has no bar types");
        self.update_intent(subscribe, |requests| {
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
                requests.set_bar(bar_type, period, subscribe, custom)?;
            }
            Ok(())
        })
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
        Some(ctp_venue())
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.begin_shutdown();
        publication::remove_handler(&mut self.dispatcher_correlation)
    }

    fn reset(&mut self) -> Result<()> {
        self.begin_shutdown();
        publication::remove_handler(&mut self.dispatcher_correlation)?;
        // DataEngine clears its retained subscription ownership on a
        // successful client reset. Native cleanup still gates connect().
        self.restart_requires_reset = false;
        Ok(())
    }

    fn dispose(&mut self) -> Result<()> {
        self.begin_shutdown();
        publication::remove_handler(&mut self.dispatcher_correlation)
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
        ensure!(!self.commands.as_ref().is_some_and(|commands| !commands.is_closed()),
            "CTP MD worker is recovering or shutting down; transport not connected");
        if !self.tasks.is_open() || self.commands.is_some() || self.dispatcher_correlation.is_some() {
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
        let mut wire_symbols = std::collections::HashSet::new();
        for instrument in definitions.values() {
            ensure!(wire_symbols.insert(instrument.raw_symbol),
                "Duplicate CTP wire symbol {}; MD subscriptions have no exchange argument", instrument.raw_symbol);
            let exchange = split_future_id(&instrument.id)?.1;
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
        #[cfg(feature = "md-store")]
        let recording = if self.recording_enabled {
            match crate::md_store::record::ClientRecording::start(
                self.client_id, self.config.calendar.clone(),
            ).await {
                Ok(recording) => Some(recording),
                Err(error) => {
                    log::error!("Could not start CTP recording for {}: {error:#}", self.client_id);
                    None
                }
            }
        } else {
            None
        };
        let bootstrap = (|| -> Result<DataPublisher> {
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
            DataPublisher::new(sender)
        })();
        let publisher = match bootstrap {
            Ok(publisher) => publisher,
            Err(error) => {
                let release = session.close().await;
                #[cfg(feature = "md-store")]
                if let Some(recording) = recording && let Err(error) = recording.finish(false).await {
                    log::error!("CTP recording shutdown failed for {}: {error:#}", self.client_id);
                }
                release.with_context(|| format!("CTP MD bootstrap failed: {error:#}"))?;
                return Err(error);
            }
        };
        #[cfg(feature = "md-store")]
        let publisher = {
            let mut publisher = publisher;
            if let Some(recording) = &recording {
                let sender = recording.sender();
                sender.offer(
                    get_atomic_clock_realtime().get_time_ns(),
                    RecordingEvent::Definitions(definitions.values().cloned().collect()),
                );
                publisher.recording = Some(sender);
            }
            publisher
        };
        self.dispatcher_correlation = Some(publisher.correlation());
        self.definitions = definitions.clone();
        let (commands, requests) = watch::channel(Some(SubscriptionSet::new()));
        #[cfg(feature = "md-store")]
        let recording_shutdown = recording.as_ref().map(|_| requests.clone());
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
                publisher,
                &mut status,
                ack,
                cancellation.cancelled(),
            )
            .await;
            connected.store(false, Ordering::Release);
            status.update(false);
            #[cfg(feature = "md-store")]
            if let Some(recording) = recording {
                let clean = result.is_ok() && (cancellation.is_cancelled()
                    || recording_shutdown.as_ref().is_some_and(|requests| requests.borrow().is_none()));
                if let Err(error) = recording.finish(clean).await {
                    log::error!("CTP recording shutdown failed for {}: {error:#}", status.client_id());
                }
            }
            if let Err(error) = result {
                log::warn!("CTP MD stopped: {error:#}");
            }
        });
        if result.is_err() {
            self.begin_shutdown();
            if let Err(error) = publication::remove_handler(&mut self.dispatcher_correlation) {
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
        if cmd.data_type.type_name() == "CtpBar" {
            let kind = CtpBar::parse_data_type(&cmd.data_type)?;
            self.set_bar_subscription(&[kind], true, true)
        } else {
            self.set_raw_subscription(&cmd.data_type, true)
        }
    }

    fn unsubscribe(&mut self, cmd: &UnsubscribeCustomData) -> Result<()> {
        if cmd.data_type.type_name() == "CtpBar" {
            let kind = CtpBar::parse_data_type(&cmd.data_type)?;
            self.set_bar_subscription(&[kind], false, true)
        } else {
            self.set_raw_subscription(&cmd.data_type, false)
        }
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

    fn request_bars(&self, request: RequestBars) -> Result<()> {
        if let Some(history) = &self.history {
            return history.request(
                &self.tasks, self.client_id,
                self.clock.borrow().timestamp_ns(), history::StoreRequest::Standard(request), |kind| self.validate_history_series(kind),
            );
        }
        history::missing_store(request.request_id, None, self.clock.borrow().timestamp_ns())
    }

    fn request_data(&self, request: RequestCustomData) -> Result<()> {
        if let Some(history) = &self.history {
            return history.request(&self.tasks, self.client_id, self.clock.borrow().timestamp_ns(),
                history::StoreRequest::Extended(request), |kind| self.validate_history_series(kind));
        }
        history::missing_store(request.request_id, None, self.clock.borrow().timestamp_ns())
    }

    fn subscribe_bars(&mut self, cmd: SubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, true, false)
    }

    fn unsubscribe_bars(&mut self, cmd: &UnsubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, false, false)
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

struct InstrumentData<'a, Admission = std::time::Instant> {
    calendar: MarketCalendar<'a>,
    bar_close_policy: bars::CtpBarClosePolicy,
    instrument: FuturesContract,
    product: String,
    raw_type: DataType,
    recording: Option<RecordingSender>,
    desired: Subscriptions,
    admitted_after: BTreeMap<u64, Admission>,
    last_quote: Option<QuoteTick>,
    observation: MarketObservationState,
    bars: BTreeMap<BarType, (u64, BarSeries)>,
    bar_observations: BarObservationState,
    trade_ticks: TradeTicks,
    books: BookSnapshots,
    book_deltas: BookSnapshots,
    calendar_error: Option<String>,
}

impl<'a, Admission: Copy + Ord> InstrumentData<'a, Admission> {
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
            recording: None,
            desired: Subscriptions::default(),
            admitted_after: BTreeMap::new(),
            last_quote: None,
            observation: MarketObservationState::default(),
            bars: BTreeMap::new(),
            bar_observations: BarObservationState::default(),
            trade_ticks: TradeTicks::default(),
            books: BookSnapshots::default(),
            book_deltas: BookSnapshots::default(),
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
            self.trade_ticks.request_rebase();
        }
        if self.desired.book_depth != desired.book_depth {
            self.books.request_snapshot();
        }
        if self.desired.book_deltas != desired.book_deltas {
            self.book_deltas.request_snapshot();
        }
        self.bars
            .retain(|bar_type, (instance, _)| desired.bars.get(bar_type).is_some_and(|sub| sub.instance == *instance));
        for (&bar_type, subscription) in &desired.bars {
            self.bars
                .entry(bar_type)
                .or_insert_with(|| (subscription.instance, BarSeries::new(bar_type, subscription.period)
                    .with_close_policy(self.bar_close_policy)));
        }
        if self.bars.is_empty() {
            self.bar_observations = BarObservationState::default();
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
        self.trade_ticks.request_rebase();
        self.books.request_snapshot();
        self.book_deltas.request_snapshot();
        self.bar_observations.interrupt();
        for (_, series) in self.bars.values_mut() {
            series.interrupt();
        }
    }

    fn disconnected(&mut self) {
        self.admitted_after.clear();
        self.interrupt_streams();
    }

    fn next_deadline(&self) -> Option<u64> {
        self.bars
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
        for (kind, (_, bars)) in &mut self.bars {
            // Drain every window eligible under this same frozen cutoff.
            // An invalid/empty retired window must not block its successor,
            // and processing time must not expand the admitted FIFO horizon.
            while bars.deadline().is_some_and(|at| at <= cutoff.as_u64()) {
                match bars.close_at(cutoff, now, &self.instrument) {
                    Ok(Some((bar, open_interest))) => {
                        if !publish(bar.into())? {
                            return Ok(false);
                        }
                        bars.record_bar();
                        let custom = &self.desired.bars[kind].custom;
                        let recording = self.recording.as_ref().filter(|sender| sender.is_active());
                        if let Some(contracts) = open_interest {
                            if custom.is_some() || recording.is_some() {
                                let quantity = Quantity::from_mantissa_exponent_checked(contracts, 0, 0)?;
                                let extension = CtpBar::new(bar, quantity)?;
                                if let Some(recording) = recording {
                                    recording.offer(bar.ts_init, RecordingEvent::Bar(extension));
                                }
                                if let Some(data_type) = custom {
                                    if !publish(Data::Custom(CustomData::new(Arc::new(extension), data_type.as_ref().clone())))? {
                                        return Ok(false);
                                    }
                                    bars.record_extension(true);
                                }
                            }
                        } else if custom.is_some() || recording.is_some() {
                            bars.record_extension(false);
                            log::debug!("CTP bar {kind} at {} has missing or invalid final open interest", bar.ts_event);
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
    mut publisher: DataPublisher,
    status: &mut FrontStatus,
    shutdown_ack: watch::Sender<bool>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let mut backoff = front_backoff()?;
    let calendar = &config.calendar;
    let client_id = status.client_id();
    let mut markets = BTreeMap::new();
    for instrument in definitions.into_values() {
        let exchange = split_future_id(&instrument.id)?.1;
        let exchange_calendar = calendar.exchange(exchange).context("Missing CTP exchange calendar")?;
        let symbol = instrument.raw_symbol.to_string();
        let mut market = InstrumentData::new(instrument, MarketCalendar::Borrowed(exchange_calendar));
        market.recording = publisher.recording.clone();
        markets.insert(symbol, market);
    }
    tokio::pin!(shutdown);
    loop {
        status.update(true);
        publisher.record_socket(true);
        // Reset only after a stable logged-in interval, including idle markets.
        // A subscription ACK alone cannot establish durable recovery.
        let session_started = std::time::Instant::now();
        let result = tokio::select! {
            biased;
            _ = &mut shutdown => Ok(()),
            result = run_md_session(
                &mut session, &mut requests, &mut markets,
                &mut publisher, &shutdown_ack,
            ) => result,
        };
        let session_ended = std::time::Instant::now();
        let session_uptime = session_ended.duration_since(session_started);
        connected.store(false, Ordering::Release);
        status.update(false);
        publisher.record_socket(false);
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
            result = time::timeout(DISPATCHER_RECOVERY_DRAIN_TIMEOUT, publisher.drain()) => {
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

// Keep only the earliest deadline and its owner, not a second timer queue.
// If that owner retires or postpones its deadline, rescan the authoritative
// series. Ordinary ticks on other instruments inspect just their own series.
fn earliest_bar_deadline(
    markets: &BTreeMap<String, InstrumentData<'_>>,
) -> Option<(u64, InstrumentId)> {
    markets.values()
        .filter_map(|market| market.next_deadline().map(|at| (at, market.instrument.id)))
        .min_by_key(|(at, _)| *at)
}

fn update_bar_deadline(
    current: Option<(u64, InstrumentId)>,
    instrument: InstrumentId,
    next: Option<u64>,
    recompute: impl FnOnce() -> Option<(u64, InstrumentId)>,
) -> Option<(u64, InstrumentId)> {
    match current {
        Some((at, owner)) if owner == instrument => {
            match next {
                Some(next) if next <= at => Some((next, instrument)),
                _ => recompute(),
            }
        }
        Some((at, _)) if next.is_none_or(|next| next >= at) => current,
        _ => next.map(|at| (at, instrument)),
    }
}

async fn run_md_session(
    session: &mut MdSession,
    requests: &mut watch::Receiver<Option<SubscriptionSet>>,
    markets: &mut BTreeMap<String, InstrumentData<'_>>,
    publisher: &mut DataPublisher,
    shutdown_ack: &watch::Sender<bool>,
) -> Result<()> {
    // MdSession owns the one in-flight native subscription and its reply.
    let mut configure = true;
    let mut closing = false;
    // Freeze the eligible deadline horizon together with the FIFO prefix.
    let mut bar_barrier: Option<(UnixNanos, usize)> = None;
    let mut bar_deadline = None;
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
            bar_deadline = earliest_bar_deadline(markets);
            configure = false;
        }
        if closing && session.is_unsubscribed() {
            shutdown_ack.send_replace(true);
            return Ok(());
        }

        let bar_at = bar_deadline.map(|(at, _)| at);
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
                    if !market.close_due(cutoff, now, |data| publisher.publish(data))? {
                        return Ok(());
                    }
                }
                bar_deadline = earliest_bar_deadline(markets);
            }
            event = session.next_callback() => {
                let event = event?;
                if let Some((_, remaining)) = bar_barrier.as_mut() {
                    *remaining = remaining.saturating_sub(1);
                }
                let changed = match event {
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
                        Some((market.instrument.id, market.next_deadline()))
                    }
                    Some(MdEvent::Quote(raw)) => {
                        if let Some(market) = markets.get_mut(raw.sdk_instrument_id.as_str())
                            && market.desired.requires_market_data()
                        {
                            if !market.process(raw, publisher)? {
                                return Ok(());
                            }
                            Some((market.instrument.id, market.next_deadline()))
                        } else {
                            None
                        }
                    }
                    None => None,
                };
                if let Some((instrument, next)) = changed {
                    bar_deadline = update_bar_deadline(bar_deadline, instrument, next,
                        || earliest_bar_deadline(markets));
                }
            },
        }
    }
}

impl InstrumentData<'_> {
    fn process(
        &mut self,
        input: RawMarketData,
        publisher: &mut DataPublisher,
    ) -> Result<bool> {
        self.process_frame_with_recording(input, Some(RecordingSnapshot::native), |data| {
            publisher.publish(data)
        })
    }
}

impl<Admission: Copy + Ord> InstrumentData<'_, Admission> {
    // The caller owns callback admission order and the publication boundary.
    // Processing delay alone is not an interruption. The bounded native
    // callback queue and DataPublisher detect actual delivery failures.
    // Market observations and projections are shared.
    fn process_frame(
        &mut self,
        input: RawMarketData<Admission>,
        publish: impl FnMut(Data) -> Result<bool>,
    ) -> Result<bool> {
        self.process_frame_with_recording(input, None, publish)
    }

    fn process_frame_with_recording(
        &mut self,
        mut input: RawMarketData<Admission>,
        native_snapshot: Option<fn(RawMarketData<Admission>, InstrumentId, Option<UnixNanos>) -> RecordingSnapshot>,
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
        let needs_bar = !self.bars.is_empty();
        let needs_trade = admitted(self.desired.trade_ticks) || needs_bar;
        let needs_day_extrema = self.desired.needs_day_extrema(|instance| admitted(Some(instance)));
        let recording = self.recording.as_ref().filter(|recording| native_snapshot.is_some()
            && recording.is_active()
            && (publish_raw || needs_book || admitted(self.desired.quotes)
                || admitted(self.desired.trade_ticks)
                || self.desired.bars.values().any(|bar| admitted(Some(bar.instance)))));
        let mut raw = match MarketSnapshot::from_raw(
            &mut input, instrument, publish_raw || recording.is_some(), needs_book, needs_trade, needs_day_extrema,
        ) {
            Ok(raw) => raw,
            Err(error) => {
                self.interrupt_streams();
                log::debug!("Skipped invalid CTP snapshot identity: {error:#}");
                return Ok(true);
            }
        };
        if needs_bar {
            raw.open_interest = input.open_interest.and_then(whole_contracts);
        }
        let timed = TimedSnapshot::new(&raw, instrument);
        if publish_raw {
            let timestamp = timed.as_ref().ok().map(|snapshot| snapshot.timestamp);
            let custom = Arc::new(input.into_tick(instrument.id, timestamp));
            if let Some(recording) = recording {
                recording.offer(custom.ts_init, RecordingEvent::Snapshot(
                    RecordingSnapshot::shared(Arc::clone(&custom))
                ));
            }
            let event = CustomData::new(custom, self.raw_type.clone());
            if !publish(Data::Custom(event))? {
                return Ok(false);
            }
        } else if let Some(recording) = recording && let Some(native_snapshot) = native_snapshot {
            let timestamp = timed.as_ref().ok().map(|snapshot| snapshot.timestamp);
            recording.offer(input.ts_init, RecordingEvent::Snapshot(
                native_snapshot(input, instrument.id, timestamp)
            ));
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
        let (bars, bar_observations, trade_ticks, books, book_deltas) = (
            &mut self.bars,
            &mut self.bar_observations,
            &mut self.trade_ticks,
            &mut self.books,
            &mut self.book_deltas,
        );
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
                        if !admitted(Some(*subscription)) {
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
struct MarketSnapshot {
    // Canonical identity established against the authoritative definition.
    pub instrument_id: InstrumentId,
    pub action_day: WireText<9>,
    pub trading_day: WireText<9>,
    pub update_time: WireText<9>,
    pub update_millis: i32,
    pub bids: [BookLevel; CTP_BOOK_LEVELS],
    pub asks: [BookLevel; CTP_BOOK_LEVELS],
    pub last_price: Option<Decimal>,
    pub open_interest: Option<u64>,
    pub day_high: Option<Decimal>,
    pub day_low: Option<Decimal>,
    pub volume: i32,
    pub turnover: Option<Decimal>,
    pub received: UnixNanos,
}

// Short-lived normalized input for the instrument worker. The callback
// queue owns only RawMarketData; the counter has one independent owner.
// The normalized fields are not retained as another raw market cache.
impl MarketSnapshot {
    fn from_raw<Receipt>(
        raw: &mut RawMarketData<Receipt>,
        instrument: &FuturesContract,
        preserve_raw: bool,
        needs_book: bool,
        needs_trade: bool,
        needs_day_extrema: bool,
    ) -> Result<Self> {
        let exchange = raw.exchange()?;
        let market = split_future_id(&instrument.id)?.1;
        ensure!(
            raw.sdk_instrument_id.as_str() == instrument.raw_symbol.as_str(),
            "CTP quote instrument mismatch"
        );
        ensure!(
            exchange.is_none_or(|exchange| exchange == market),
            "CTP quote exchange mismatch"
        );
        // Normal native labels are inline. Preserve raw ownership when
        // requested; otherwise move even the exceptional replay allocation.
        let text = |field: &mut WireText<9>| {
            if preserve_raw { field.clone() } else { std::mem::take(field) }
        };
        Ok(Self {
            instrument_id: instrument.id,
            action_day: text(&mut raw.action_day),
            trading_day: text(&mut raw.trading_day),
            update_time: text(&mut raw.update_time),
            update_millis: raw.update_millis,
            bids: if needs_book { raw.bids.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            asks: if needs_book { raw.asks.map(BookLevel::from_raw) } else { [BookLevel::default(); CTP_BOOK_LEVELS] },
            last_price: if needs_trade { raw.last_price.and_then(sdk_decimal) } else { None },
            open_interest: None,
            day_high: if needs_day_extrema { raw.highest_price.and_then(sdk_decimal) } else { None },
            day_low: if needs_day_extrema { raw.lowest_price.and_then(sdk_decimal) } else { None },
            volume: raw.volume,
            turnover: raw.turnover.and_then(sdk_decimal),
            received: raw.ts_init,
        })
    }
}

// Both locked fixed-point quantity limits are exact integers below 2^53.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn whole_contracts(value: f64) -> Option<u64> {
    if (0.0..=QUANTITY_MAX).contains(&value) && value.fract() == 0.0 {
        Some(value as u64)
    } else {
        None
    }
}

struct TimedSnapshot<'a> {
    raw: &'a MarketSnapshot,
    instrument: &'a FuturesContract,
    local: DateTime,
    timestamp: UnixNanos,
    // At most one validation for this frame, including an unavailable price.
    // This is not a carried reference price or a cross-frame cache.
    last_price: OnceCell<Option<Price>>,
}

impl<'a> TimedSnapshot<'a> {
    fn new(raw: &'a MarketSnapshot, instrument: &'a FuturesContract) -> Result<Self> {
        ensure!(raw.instrument_id == instrument.id, "CTP snapshot instrument mismatch");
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

fn snapshot_datetime(row: &MarketSnapshot) -> Result<DateTime> {
    ensure!(
        (0..1000).contains(&row.update_millis),
        "Invalid CTP UpdateMillisec"
    );
    let day = row.action_day.as_str();
    let time = row.update_time.as_str();
    const FORMAT: &str = "%Y%m%d %H:%M:%S%.f";
    if day.len() == 8 && time.len() == 8 {
        // Same parser and byte sequence as the former format! path,
        // but no intermediate heap string for native YYYYMMDD HH:MM:SS.
        let mut input = *b"00000000 00:00:00.000";
        input[..8].copy_from_slice(day.as_bytes());
        input[9..17].copy_from_slice(time.as_bytes());
        let value = row.update_millis as u16;
        input[18] = b'0' + (value / 100) as u8;
        input[19] = b'0' + ((value / 10) % 10) as u8;
        input[20] = b'0' + (value % 10) as u8;
        return Ok(DateTime::strptime(FORMAT, std::str::from_utf8(&input)?)?);
    }
    // Retain legacy parser behavior for unusual/malformed replay input.
    Ok(DateTime::strptime(FORMAT, format!("{day} {time}.{:03}", row.update_millis))?)
}

fn snapshot_timestamp(local: DateTime) -> Result<UnixNanos> {
    // The locked Core uses an immutable bundled IANA database. Cache only
    // this constant timezone, never a calendar, offset or trading date.
    static SHANGHAI: std::sync::OnceLock<jiff::tz::TimeZone> = std::sync::OnceLock::new();
    let timezone = match SHANGHAI.get() {
        Some(timezone) => timezone,
        None => {
            let _ = SHANGHAI.set(get_timezone("Asia/Shanghai")?);
            SHANGHAI.get().expect("initialized bundled CTP timezone")
        }
    };
    try_datetime_to_unix_nanos(timezone.to_ambiguous_timestamp(local).unambiguous()?)
}

#[cfg(test)]
mod tests;
