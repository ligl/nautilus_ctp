//! Nautilus market data client for CTP.

mod bar_observation;
mod bars;
mod history;
mod book;
mod live_session;
mod publication;
mod observation;
mod projection;
pub mod replay;
#[cfg_attr(not(feature = "md-store"), allow(dead_code))]
pub mod recording;
mod subscriptions;
mod trade_ticks;

use std::{
    cell::RefCell,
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
use nautilus_core::datetime::get_timezone;
#[cfg(feature = "md-store")]
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::{BarType, custom::ensure_custom_data_json_registered},
    identifiers::{ClientId, InstrumentId, Venue},
    instruments::{FuturesContract, InstrumentAny},
};
use tokio::sync::watch;

use crate::{
    history_source,
    calendar::ExchangeCalendar,
    common::enums::{ctp_venue, split_future_id},
    common::parse::{cached_future, same_market_definition},
    common::reconnect::{FrontSelection, FrontStatus},
    config::{CtpDataClientConfig, CtpMarketDataMode},
    ctp_api::NativeFrontSlot,
    market_data::{CtpBar, CtpTick},
    provider::CtpInstrumentProvider,
};

use self::{
    live_session::{connect_md_round, run_md},
    publication::DataPublisher,
    subscriptions::{BookChannel, SubscriptionSet, Subscriptions, supported_book_depth},
};
#[cfg(feature = "md-store")]
use self::recording::RecordingEvent;

pub(crate) use subscriptions::validate_bar_type;
#[cfg(feature = "md-store")]
pub(crate) use projection::whole_contracts;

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

    fn validate_history_series(&self, kind: BarType) -> Result<()> {
        let id = kind.instrument_id();
        ensure!(self.config.instrument_ids.binary_search(&id).is_ok(),
            "CTP instrument {id} is not configured");
        Ok(())
    }
}

fn require_market_product(instrument: &FuturesContract, calendar: &ExchangeCalendar) -> Result<()> {
    let product = instrument.underlying.as_str().to_ascii_uppercase();
    ensure!(calendar.contains_product(&product),
        "CTP calendar has no product {product} for {}", instrument.id);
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

#[cfg(test)]
mod tests;
