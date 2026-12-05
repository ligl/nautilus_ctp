//! Nautilus market data client for CTP.

mod bars;
mod sessions;
mod trade_snapshots;

use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use jiff::civil::{Date, DateTime};
use nautilus_common::{
    clients::DataClient,
    clock::Clock,
    live::{dst::time, runner::get_data_event_sender},
    messages::{
        DataEvent,
        data::{SubscribeBars, SubscribeQuotes, UnsubscribeBars, UnsubscribeQuotes},
    },
};
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
    time::get_atomic_clock_realtime,
};
use nautilus_live::task::TaskGroup;
use nautilus_model::{
    data::{BarType, QuoteTick},
    identifiers::{ClientId, InstrumentId, Venue},
    instruments::{FuturesContract, InstrumentAny},
    types::{Price, Quantity},
};
use nautilus_network::backoff::ExponentialBackoff;
use rust_decimal::Decimal;
use tokio::sync::watch;

use crate::{
    calendar::{self, Environment, Published},
    common::enums::CtpExchange,
    common::parse::{CtpInstrument, parse_future},
    common::reconnect::{FrontStatus, front_backoff},
    config::CtpDataClientConfig,
    ctp_api::{MdEvent, MdSession, QuoteSnapshot, query_instrument},
};

use self::{
    bars::BarSeries,
    trade_snapshots::{CalendarInput, TradeSnapshots},
};

pub(crate) struct CtpDataClient {
    client_id: ClientId,
    config: CtpDataClientConfig,
    clock: Rc<RefCell<dyn Clock>>,
    connected: Arc<AtomicBool>,
    tasks: TaskGroup,
    commands: Option<watch::Sender<Subscriptions>>,
    subscription_busy: Option<watch::Receiver<bool>>,
}

#[derive(Clone, Default)]
struct Subscriptions {
    quotes: bool,
    bars: BTreeMap<BarType, BarSubscription>,
    next_bar_instance: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BarSubscription {
    width: u64,
    instance: u64,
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
        let commands = self.commands.as_ref().context("CTP MD is not started")?;
        let mut requests = commands.borrow().clone();
        requests.quotes = subscribe;
        commands.send(requests)?;
        Ok(())
    }

    fn set_bar_subscription(&self, types: &[BarType], subscribe: bool) -> Result<()> {
        ensure!(!types.is_empty(), "CTP bar subscription has no bar types");
        ensure!(
            !subscribe || self.config.calendar.is_some(),
            "CTP bar subscriptions require a configured trading calendar"
        );
        let commands = self.commands.as_ref().context("CTP MD is not started")?;
        let mut requests = commands.borrow().clone();
        for &bar_type in types {
            let width = bars::width(bar_type, self.config.instrument_id)?;
            if subscribe {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    requests.bars.entry(bar_type)
                {
                    requests.next_bar_instance = requests
                        .next_bar_instance
                        .checked_add(1)
                        .context("CTP bar subscription instances exhausted")?;
                    entry.insert(BarSubscription {
                        width,
                        instance: requests.next_bar_instance,
                    });
                }
            } else {
                requests.bars.remove(&bar_type);
            }
        }
        commands.send(requests)?;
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

        let (commands, requests) = watch::channel(Subscriptions::default());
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
            && commands.send(Subscriptions::default()).is_ok()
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

    fn subscribe_bars(&mut self, cmd: SubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, true)
    }

    fn unsubscribe_bars(&mut self, cmd: &UnsubscribeBars) -> Result<()> {
        self.set_bar_subscription(&cmd.bar_types, false)
    }
}

#[expect(clippy::too_many_arguments)]
async fn run_md(
    mut session: MdSession,
    mut requests: watch::Receiver<Subscriptions>,
    instrument: &FuturesContract,
    config: &CtpDataClientConfig,
    connected: &AtomicBool,
    sender: &nautilus_common::live::sender::EventSender<DataEvent>,
    status: &mut FrontStatus,
    busy: watch::Sender<bool>,
) -> Result<()> {
    let mut backoff = front_backoff()?;
    let mut subscription = QuoteSubscription::default();
    let mut calendar = config.calendar.as_ref().map(|calendar| CalendarFeed {
        directory: calendar.directory.clone(),
        environment: calendar.environment,
        active: None,
        last_error: None,
    });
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
            calendar.as_mut(),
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

struct CalendarFeed {
    directory: PathBuf,
    environment: Environment,
    active: Option<Published>,
    last_error: Option<String>,
}

#[derive(Default)]
struct CalendarReplay {
    verified_day: Option<Date>,
    waiting_day: Option<Date>,
    rows: Vec<(Date, QuoteSnapshot)>,
}

impl CalendarReplay {
    fn verified(&mut self, day: Date, row: &QuoteSnapshot) {
        if self.verified_day.is_some_and(|current| day < current) {
            return;
        }
        if self.verified_day != Some(day) {
            self.rows.retain(|(retained_day, _)| *retained_day >= day);
            self.verified_day = Some(day);
        }
        if self.waiting_day.is_some_and(|waiting| waiting <= day) {
            self.waiting_day = None;
        }
        self.rows.push((day, row.clone()));
    }

    fn pending(&mut self, day: Date, row: &QuoteSnapshot) {
        if self.verified_day.is_some_and(|verified| day < verified) {
            return;
        }
        if self.verified_day == Some(day) {
            self.rows.push((day, row.clone()));
            return;
        }
        if self.waiting_day != Some(day) {
            // Keep the confirmed day intact when the feed reports an unverified date.
            self.rows
                .retain(|(retained_day, _)| Some(*retained_day) == self.verified_day);
            self.waiting_day = Some(day);
        }
        self.rows.push((day, row.clone()));
    }
}

impl CalendarFeed {
    async fn refresh(&mut self, instrument: InstrumentId, days: [Option<Date>; 2]) -> bool {
        let directory = self.directory.clone();
        let version = self.active.as_ref().map(|active| active.version.clone());
        let result = tokio::task::spawn_blocking(move || -> Result<Option<Published>> {
            if let Some(version) = version {
                let current = calendar::current_version(&directory)?;
                if version == current {
                    return Ok(None);
                }
                return Ok(Some(calendar::load_version(&directory, &current)?));
            }
            Ok(Some(calendar::load_active(&directory)?))
        })
        .await
        .context("CTP calendar load task failed")
        .and_then(|result| result)
        .and_then(|candidate| {
            if let Some(candidate) = &candidate {
                ensure!(
                    candidate.calendar.environment() == self.environment,
                    "calendar environment differs from the CTP front"
                );
            }
            Ok(candidate)
        });
        match result {
            Ok(Some(candidate)) => {
                let changed = days.into_iter().flatten().any(|day| {
                    let exchange = instrument.venue.as_str();
                    let symbol = instrument.symbol.as_str();
                    let old = self
                        .active
                        .as_ref()
                        .and_then(|active| active.calendar.segments(exchange, symbol, day).ok());
                    let new = candidate.calendar.segments(exchange, symbol, day).ok();
                    old != new
                });
                log::info!("Loaded CTP calendar {} for {instrument}", candidate.version);
                self.active = Some(candidate);
                self.last_error = None;
                changed
            }
            Ok(None) => {
                self.last_error = None;
                false
            }
            Err(error) => {
                let message = format!("{error:#}");
                if self.last_error.as_ref() != Some(&message) {
                    log::warn!("CTP calendar update for {instrument} failed: {message}");
                    self.last_error = Some(message);
                }
                false
            }
        }
    }
}

#[expect(clippy::too_many_arguments)]
async fn run_md_session(
    session: &mut MdSession,
    requests: &mut watch::Receiver<Subscriptions>,
    instrument: &FuturesContract,
    timeout: Duration,
    subscription: &mut QuoteSubscription,
    sender: &nautilus_common::live::sender::EventSender<DataEvent>,
    backoff: &mut ExponentialBackoff,
    busy: &watch::Sender<bool>,
    mut calendar: Option<&mut CalendarFeed>,
) -> Result<()> {
    let symbol = instrument.id.symbol.as_str();
    let mut deadline = None;
    let mut bars = BTreeMap::new();
    let mut trades = TradeSnapshots::default();
    let mut replay = CalendarReplay::default();
    let mut quotes = false;
    let mut configure = true;
    let mut next_calendar_read = time::Instant::now();
    let mut calendar_error = None;
    loop {
        if configure {
            let desired = requests.borrow_and_update();
            quotes = desired.quotes;
            subscription.desired = quotes || !desired.bars.is_empty();
            bars.retain(|bar_type, (subscription, _)| {
                desired.bars.get(bar_type) == Some(subscription)
            });
            for (&bar_type, &subscription) in &desired.bars {
                bars.entry(bar_type).or_insert_with(|| {
                    let mut series = BarSeries::new(bar_type, subscription.width);
                    if let Some((_, previous)) = replay.rows.last() {
                        series.set_replay_start(previous.received.as_u64());
                    }
                    (subscription, series)
                });
            }
            if bars.is_empty() {
                trades = TradeSnapshots::default();
                replay = CalendarReplay::default();
            }
            configure = false;
        }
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
            changed = requests.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                configure = true;
            }
            () = time::sleep_until(next_calendar_read), if calendar.is_some() => {
                let feed = calendar.as_deref_mut().expect("calendar refresh is enabled");
                let days = [replay.verified_day, replay.waiting_day];
                if feed.refresh(instrument.id, days).await {
                    trades = TradeSnapshots::default();
                    for (_, series) in bars.values_mut() {
                        series.reset_unpublished();
                    }
                    if let Some(active) = &feed.active {
                        log::info!("Replaying buffered CTP inputs after calendar {} changed the active day for {}", active.version, instrument.id);
                        for (_, raw) in std::mem::take(&mut replay).rows {
                            let input = TimedSnapshot::new(&raw, instrument.id)?;
                            match trades.ingest_with_calendar(&input, instrument, &active.calendar) {
                                Ok(CalendarInput::Verified { day, observation }) => {
                                    replay.verified(day, &raw);
                                    if let Some(observation) = observation && let Some(plan) = trades.plan() {
                                        for (_, series) in bars.values_mut() {
                                            series.replay(observation, plan, raw.received.as_u64());
                                        }
                                    }
                                }
                                Ok(CalendarInput::Uncovered(day) | CalendarInput::OutsideSchedule(day)) => replay.pending(day, &raw),
                                Ok(CalendarInput::Ignored) => {}
                                Err(error) => log::debug!("Skipped replayed CTP bar input for {}: {error:#}", instrument.id),
                            }
                        }
                    }
                }
                next_calendar_read = time::Instant::now() + Duration::from_secs(1);
            }
            () = async {
                match bars.values().filter_map(|(_, series)| series.deadline()).min() {
                    Some(at) => {
                        let now = get_atomic_clock_realtime().get_time_ns().as_u64();
                        time::sleep(Duration::from_nanos(at.saturating_sub(now))).await;
                    }
                    None => std::future::pending().await,
                }
            } => {
                let now = get_atomic_clock_realtime().get_time_ns();
                for (_, bars) in bars.values_mut() {
                    match bars.close(now, instrument) {
                        Ok(Some(bar)) => if sender.send(DataEvent::Data(bar.into())).is_err() {
                            return Ok(());
                        },
                        Ok(None) => {}
                        Err(error) => log::warn!("Skipped invalid CTP bar: {error:#}"),
                    }
                }
            },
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
                    let snapshot = match TimedSnapshot::new(&snapshot, instrument.id) {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            log::debug!("Skipped invalid CTP snapshot: {error:#}");
                            continue;
                        }
                    };
                    if !bars.is_empty() {
                        let observation = match calendar.as_deref().and_then(|feed| feed.active.as_ref()) {
                            Some(active) => trades.ingest_with_calendar(&snapshot, instrument, &active.calendar),
                            None => TradeSnapshots::reported_day(&snapshot).map(CalendarInput::Uncovered),
                        };
                        match observation {
                            Ok(CalendarInput::Verified { day, observation }) => {
                                calendar_error = None;
                                replay.verified(day, snapshot.raw);
                                if let Some(observation) = observation && let Some(plan) = trades.plan() {
                                    for (_, bars) in bars.values_mut() {
                                        bars.ingest_on_day(observation, plan);
                                    }
                                }
                            }
                            Ok(CalendarInput::Uncovered(day)) => {
                                replay.pending(day, snapshot.raw);
                                let message = format!("no validated CTP calendar coverage for {day}");
                                if calendar_error.as_ref() != Some(&message) {
                                    log::warn!("Deferred CTP bar input for {}: {message}", instrument.id);
                                    calendar_error = Some(message);
                                }
                            }
                            Ok(CalendarInput::OutsideSchedule(day)) => replay.pending(day, snapshot.raw),
                            Ok(CalendarInput::Ignored) => {}
                            Err(error) => {
                                let message = format!("{error:#}");
                                if calendar_error.as_ref() != Some(&message) {
                                    log::warn!("Skipped CTP bar input for {}: {message}", instrument.id);
                                    calendar_error = Some(message);
                                }
                            }
                        }
                    }
                    if !quotes {
                        continue;
                    }
                    // Invalid or one-sided book snapshots cannot form a standard two-sided quote.
                    match snapshot.quote(instrument) {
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
    local: DateTime,
    timestamp: UnixNanos,
}

impl<'a> TimedSnapshot<'a> {
    fn new(raw: &'a QuoteSnapshot, instrument_id: InstrumentId) -> Result<Self> {
        check_instrument(raw, instrument_id)?;
        let local = snapshot_datetime(raw)?;
        let timestamp = snapshot_timestamp(local)?;
        Ok(Self {
            raw,
            local,
            timestamp,
        })
    }

    fn quote(&self, instrument: &FuturesContract) -> Result<QuoteTick> {
        let row = self.raw;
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
        QuoteTick::new_checked(
            instrument.id,
            Price::from_decimal_dp(bid, instrument.price_precision)?,
            Price::from_decimal_dp(ask, instrument.price_precision)?,
            Quantity::from_decimal_dp(row.bid_volume.into(), instrument.size_precision)?,
            Quantity::from_decimal_dp(row.ask_volume.into(), instrument.size_precision)?,
            self.timestamp,
            row.received,
        )
    }
}

#[cfg(test)]
fn parse_quote(row: &QuoteSnapshot, instrument: &FuturesContract) -> Result<QuoteTick> {
    TimedSnapshot::new(row, instrument.id)?.quote(instrument)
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
    try_datetime_to_unix_nanos(local.to_zoned(get_timezone("Asia/Shanghai")?)?.timestamp())
}

#[cfg(test)]
mod tests {
    use nautilus_core::UnixNanos;
    use rstest::rstest;
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn calendar_feed_uses_published_holiday_sessions_and_retains_valid_version() {
        use std::{fs, path::Path};

        let directory = tempfile::tempdir().unwrap();
        let base = Path::new("config/calendar/shfe-2026.toml");
        let manual = Path::new("config/calendar/production-overrides.toml");
        let version =
            calendar::publish(directory.path(), &calendar::compile(base, manual).unwrap()).unwrap();
        let instrument = instrument();
        let mut feed = CalendarFeed {
            directory: directory.path().to_owned(),
            environment: Environment::Production,
            active: None,
            last_error: None,
        };
        let day = "2026-10-08".parse().unwrap();
        assert!(feed.refresh(instrument.id, [Some(day), None]).await);
        let original = &feed.active.as_ref().unwrap().calendar;
        let opening = sessions::locate_in_calendar(
            original,
            instrument.id,
            "2026-10-08T08:59:30".parse().unwrap(),
            "20261008",
        )
        .unwrap()
        .unwrap();
        assert!(opening.1);
        assert!(
            sessions::locate_in_calendar(
                original,
                instrument.id,
                "2026-09-30T21:30:00".parse().unwrap(),
                "20261008",
            )
            .unwrap()
            .is_none()
        );
        assert!(
            sessions::locate_in_calendar(
                original,
                instrument.id,
                "2026-10-08T21:30:00".parse().unwrap(),
                "20261009",
            )
            .unwrap()
            .is_some()
        );

        fs::write(directory.path().join("current"), "not-a-valid-index").unwrap();
        assert!(!feed.refresh(instrument.id, [Some(day), None]).await);
        assert_eq!(feed.active.as_ref().unwrap().version, version);
        assert!(feed.last_error.is_some());
    }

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
            trading_day: String::new(),
            update_time: text("UpdateTime"),
            update_millis: int("UpdateMillisec"),
            bid: text("BidPrice1").parse().ok(),
            ask: text("AskPrice1").parse().ok(),
            bid_volume: int("BidVolume1"),
            ask_volume: int("AskVolume1"),
            last_price: None,
            volume: 0,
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

    #[test]
    fn calendar_resolves_the_night_session_before_accepting_the_ctp_trading_day() {
        let calendar = calendar::compile(
            std::path::Path::new("config/calendar/shfe-2026.toml"),
            std::path::Path::new("config/calendar/production-overrides.toml"),
        )
        .unwrap();
        let instrument = instrument();
        let wrong = trade_snapshot("20261008", "20261008", "21:30:00", 20, 100);
        let right = trade_snapshot("20261008", "20261009", "21:30:00", 20, 100);
        let closed = trade_snapshot("20261010", "20261010", "09:30:00", 20, 100);
        let malformed = trade_snapshot("20261008", "2026100X", "21:30:00", 20, 100);
        let mut trades = TradeSnapshots::default();
        let error = trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&wrong, instrument.id).unwrap(),
                &instrument,
                &calendar,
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
                    &TimedSnapshot::new(&malformed, instrument.id).unwrap(),
                    &instrument,
                    &calendar,
                )
                .is_err()
        );
        assert!(matches!(trades.ingest_with_calendar(
            &TimedSnapshot::new(&right, instrument.id).unwrap(), &instrument, &calendar,
        ).unwrap(), CalendarInput::Verified { day, .. } if day == "2026-10-09".parse::<Date>().unwrap()));
        assert!(matches!(trades.ingest_with_calendar(
            &TimedSnapshot::new(&closed, instrument.id).unwrap(), &instrument, &calendar,
        ).unwrap(), CalendarInput::OutsideSchedule(day) if day == "2026-10-10".parse::<Date>().unwrap()));
    }

    #[test]
    fn unverified_future_input_never_evicts_verified_replay_snapshots() {
        let day = "2026-10-08".parse::<Date>().unwrap();
        let unknown = "2027-01-01".parse::<Date>().unwrap();
        let next_day = "2026-10-09".parse::<Date>().unwrap();
        let first = trade_snapshot("20261008", "20261008", "10:15:00", 20, 100);
        let claimed_future = trade_snapshot("20261008", "20270101", "10:20:00", 20, 100);
        let resumed = trade_snapshot("20261008", "20261008", "10:30:00", 21, 101);
        let night = trade_snapshot("20261008", "20261009", "21:00:00", 2, 101);
        let mut replay = CalendarReplay::default();
        replay.verified(day, &first);
        replay.pending(unknown, &claimed_future);
        replay.verified(day, &resumed);
        assert_eq!(replay.verified_day, Some(day));
        assert_eq!(replay.waiting_day, Some(unknown));
        let received: Vec<_> = replay.rows.iter().map(|(_, row)| row.received).collect();
        assert_eq!(
            received,
            [first.received, claimed_future.received, resumed.received]
        );
        replay.verified(next_day, &night);
        assert_eq!(replay.verified_day, Some(next_day));
        assert_eq!(replay.rows.len(), 2);
        assert_eq!(replay.rows.last().unwrap().1.received, night.received);
    }

    #[test]
    fn calendar_bars_keep_volume_across_recesses_and_on_the_closing_tail() {
        use std::path::Path;

        let calendar = calendar::compile(
            Path::new("config/calendar/shfe-2026.toml"),
            Path::new("config/calendar/production-overrides.toml"),
        )
        .unwrap();
        let instrument = instrument();
        let mut series =
            ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"].map(|period| {
                let bar_type = test_bar_type(instrument.id, period);
                BarSeries::new(bar_type, bars::width(bar_type, instrument.id).unwrap())
            });
        let mut published: [Vec<nautilus_model::data::Bar>; 5] = Default::default();
        let mut normalized = TradeSnapshots::default();
        let row =
            |time: &str, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        let baseline = row("08:59:00", 100, 100);
        let date = |time: &str| row(time, 0, 0).received;
        normalized
            .ingest_with_calendar(
                &TimedSnapshot::new(&baseline, instrument.id).unwrap(),
                &instrument,
                &calendar,
            )
            .unwrap();
        let mut volume = 100;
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
                let input = TimedSnapshot::new(&snapshot, instrument.id).unwrap();
                let observation = normalized
                    .ingest_with_calendar(&input, &instrument, &calendar)
                    .unwrap()
                    .observation()
                    .unwrap();
                for (series, published) in series.iter_mut().zip(&mut published) {
                    if let Some(bar) = series.close(snapshot.received, &instrument).unwrap() {
                        published.push(bar);
                    }
                    series.ingest_on_day(observation, normalized.plan().unwrap());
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
    fn calendar_bars_distinguish_confirmed_empty_minutes_from_snapshot_gaps() {
        use std::path::Path;

        let calendar = calendar::compile(
            Path::new("config/calendar/shfe-2026.toml"),
            Path::new("config/calendar/production-overrides.toml"),
        )
        .unwrap();
        let instrument = instrument();
        let bar_type = test_bar_type(instrument.id, "1-MINUTE");
        let mut series = BarSeries::new(bar_type, bars::width(bar_type, instrument.id).unwrap());
        let mut trades = TradeSnapshots::default();
        let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
        for (time, volume, price) in [
            ("08:59:00", 100, 80),
            ("09:00:00", 101, 100),
            ("09:00:30", 101, 100),
            ("09:01:00", 101, 100),
            ("09:01:30", 101, 100),
            ("09:03:10", 105, 120),
            ("09:03:50", 105, 120),
            ("09:04:00", 105, 120),
            ("09:04:50", 105, 120),
            ("09:05:00", 106, 99),
            ("09:05:50", 107, 98),
        ] {
            let snapshot = row(time, volume, price);
            let input = TimedSnapshot::new(&snapshot, instrument.id).unwrap();
            if let Some(observation) = trades
                .ingest_with_calendar(&input, &instrument, &calendar)
                .unwrap()
                .observation()
            {
                series.ingest_on_day(observation, trades.plan().unwrap());
            }
        }
        let now = row("09:06:02", 107, 98).received;
        let first = series.close(now, &instrument).unwrap().unwrap();
        let empty = series.close(now, &instrument).unwrap().unwrap();
        let recovered = series.close(now, &instrument).unwrap().unwrap();
        assert_eq!(first.volume.as_decimal(), Decimal::ONE);
        assert_eq!(empty.ts_event, row("09:02:00", 0, 0).received);
        assert_eq!(
            [empty.open, empty.high, empty.low, empty.close],
            [Price::from("100"); 4]
        );
        assert_eq!(empty.volume.as_decimal(), Decimal::ZERO);
        assert_eq!(recovered.ts_event, row("09:06:00", 0, 0).received);
        assert_eq!(recovered.volume.as_decimal(), Decimal::from(2));
        assert!(series.close(now, &instrument).unwrap().is_none());
    }

    struct ReplayBars {
        series: BarSeries,
        snapshots: TradeSnapshots,
    }

    impl ReplayBars {
        fn new(id: InstrumentId, period: &str) -> Self {
            let bar_type = test_bar_type(id, period);
            Self {
                series: BarSeries::new(bar_type, bars::width(bar_type, id).unwrap()),
                snapshots: TradeSnapshots::default(),
            }
        }

        fn ingest(&mut self, row: &QuoteSnapshot, instrument: &FuturesContract) -> Result<()> {
            if let Some(input) = self
                .snapshots
                .ingest(&TimedSnapshot::new(row, instrument.id)?, instrument)?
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
            self.series.close(now, instrument)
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
            row("10:24:00", 1000),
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
            row("09:02:30", 15),
            row("09:03:00", 16),
        ] {
            bars.ingest(&snapshot, &instrument).unwrap();
        }
        let bar = bars
            .close(row("09:04:02", 16).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.ts_event, row("09:04:00", 0).received);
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
            requested.map(|bar| BarSeries::new(bar, bars::width(bar, instrument_id).unwrap()));
        let mut snapshots = TradeSnapshots::default();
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
            let snapshot = TimedSnapshot::new(&snapshot, instrument_id).unwrap();
            if let Some(observation) = snapshots.ingest(&snapshot, &instrument).unwrap() {
                one.ingest(observation);
                five.ingest(observation);
            }
        }
        let now = row("21:05:02", 82, 100).received;
        let mut minute_total = Decimal::ZERO;
        while let Some(bar) = one.close(now, &instrument).unwrap() {
            minute_total += bar.volume.as_decimal();
        }
        let bar = five.close(now, &instrument).unwrap().unwrap();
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
    #[case("1-DAY", None)]
    fn validates_bar_durations_from_the_nautilus_spec(
        #[case] period: &str,
        #[case] expected_seconds: Option<u64>,
    ) {
        let id = instrument().id;
        assert_eq!(
            bars::width(test_bar_type(id, period), id).ok(),
            expected_seconds.map(|seconds| seconds * sessions::SECOND)
        );
    }

    #[test]
    fn standard_bar_commands_track_each_subscription_independently() {
        use nautilus_common::clock::VirtualClock;

        let id = instrument().id;
        let config = CtpDataClientConfig {
            fronts: crate::config::CtpFronts {
                md_library: "unused".into(),
                trader_library: "unused".into(),
                md_address: "tcp://127.0.0.1:1".into(),
                trader_address: "tcp://127.0.0.1:2".into(),
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(),
                user_id: "test".into(),
                password: "test".into(),
                authentication: None,
            },
            instrument_id: id,
            connect_timeout: Duration::from_secs(1),
            calendar: None,
        };
        let client_id = ClientId::from("CTP");
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let mut client = CtpDataClient::new(client_id, config, clock).unwrap();
        let (commands, reader) = watch::channel(Subscriptions::default());
        client.commands = Some(commands);

        let short = test_bar_type(id, "3-MINUTE");
        let long = test_bar_type(id, "1-HOUR");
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
        let missing = client.subscribe_bars(subscribe(vec![short])).unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("require a configured trading calendar")
        );
        assert!(reader.borrow().bars.is_empty());
        client.config.calendar = Some(crate::config::CtpCalendarConfig {
            directory: "unused".into(),
            environment: Environment::Simulation,
        });
        client.subscribe_bars(subscribe(vec![short, long])).unwrap();
        let initial = reader.borrow().bars[&short].instance;
        client.subscribe_bars(subscribe(vec![short])).unwrap();
        assert_eq!(reader.borrow().bars[&short].instance, initial);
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
            reader.borrow().bars.keys().copied().collect::<Vec<_>>(),
            [long]
        );
        let unsupported = test_bar_type(id, "1-SECOND");
        assert!(
            client
                .subscribe_bars(subscribe(vec![short, unsupported]))
                .is_err()
        );
        assert_eq!(reader.borrow().bars.len(), 1);
        client.subscribe_bars(subscribe(vec![short])).unwrap();
        assert!(reader.borrow().bars[&short].instance > initial);
        assert_eq!(reader.borrow().bars[&long].width, 3600 * sessions::SECOND);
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
        let mut bars = BarSeries::new(bar_type, bars::width(bar_type, instrument.id).unwrap());
        for minute in 0..minutes {
            bars.ingest(Observation {
                session,
                timestamp: start + minute * sessions::MINUTE,
                activity: Activity::Trade {
                    price: Price::from("100"),
                    quantity: 2,
                },
            });
        }
        let bar = bars
            .close(snapshot(publish).received, &instrument)
            .unwrap()
            .unwrap();
        assert_eq!(bar.bar_type, bar_type);
        assert_eq!(bar.ts_event, snapshot(stop).received);
        assert_eq!(bar.volume.as_decimal(), Decimal::from(2 * minutes));
    }

    type ReplayBar = (u64, [String; 4], String);

    fn replay_bars(case: &Value, pre_open: Option<&Value>, period: &str) -> Vec<ReplayBar> {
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
        assert_eq!(replay_bars(case, pre_open, "1-MINUTE"), expected);
    }

    #[test]
    #[ignore = "requires the local SimNow captured replay specified by CTP_BAR_REPLAY"]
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
                replay_bars(case, None, &format!("{minutes}-MINUTE")),
                expected
            );
        }
    }

    #[test]
    #[ignore = "requires the local SimNow opening replay specified by CTP_BAR_OPEN_REPLAY"]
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
