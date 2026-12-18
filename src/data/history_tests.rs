use std::{any::Any, num::NonZeroUsize};

use nautilus_common::{
    actor::{
        DataActor, DataActorCore,
        data_actor::DataActorConfig,
        registry::{get_actor_unchecked, register_actor},
    },
    cache::{Cache, CacheConfig},
    clock::VirtualClock,
    component::Component,
    live::runner::{replace_data_event_sender, set_data_event_sender},
    messages::data::{DataCommand, DataResponseEnvelope},
    msgbus::{self, MessageBus, TypedIntoHandler, switchboard::MessagingSwitchboard},
    nautilus_actor,
    runner::{SyncDataCommandSender, set_data_cmd_sender},
};
use nautilus_core::UUID4;
use nautilus_data::{client::DataClientAdapter, engine::DataEngine};
#[cfg(feature = "native-indicator-probe")]
use nautilus_indicators::{
    average::ema::ExponentialMovingAverage as TestIndicator, indicator::Indicator,
};

#[cfg(not(feature = "native-indicator-probe"))]
#[derive(Debug, Default)]
struct TestIndicator {
    count: usize,
    value: f64,
}

#[cfg(not(feature = "native-indicator-probe"))]
impl TestIndicator {
    fn new(_: usize, _: Option<nautilus_model::enums::PriceType>) -> Self {
        Self::default()
    }
    fn handle_bar(&mut self, bar: &Bar) {
        self.count += 1;
        self.value += bar.close.as_f64();
    }
    fn initialized(&self) -> bool {
        self.count >= 2
    }
}

#[cfg(not(feature = "native-indicator-probe"))]
#[derive(Debug)]
struct SharedIndicator(Rc<RefCell<TestIndicator>>);

#[cfg(not(feature = "native-indicator-probe"))]
impl nautilus_common::actor::indicators::ActorIndicator for SharedIndicator {
    fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn initialized(&self) -> Result<bool> {
        Ok(self.0.borrow().initialized())
    }
    fn handle_quote(&self, _: &QuoteTick) -> Result<()> {
        Ok(())
    }
    fn handle_trade(&self, _: &nautilus_model::data::TradeTick) -> Result<()> {
        Ok(())
    }
    fn handle_bar(&self, bar: &Bar) -> Result<()> {
        self.0.borrow_mut().handle_bar(bar);
        Ok(())
    }
}
use nautilus_model::{
    data::Bar,
    identifiers::{ActorId, TraderId},
};

use super::*;
use crate::market_data::{CtpBarHistory, CtpHistoryRow, CtpHistorySeries};

const MINUTE: u64 = 60_000_000_000;

#[derive(Debug)]
struct Consumer {
    core: DataActorCore,
    automatic: Rc<RefCell<TestIndicator>>,
    manual: TestIndicator,
    historical: Vec<CtpBar>,
    buffered: Vec<CtpBar>,
    expected_history: Vec<UnixNanos>,
    cutoff: UnixNanos,
    request: Option<UUID4>,
    ready: bool,
    failed: bool,
    latest: Option<CtpBar>,
    bar_count: usize,
    custom_count: usize,
    historical_bars: usize,
    responses: Vec<(UUID4, bool)>,
}

impl Consumer {
    fn new(name: &str, expected_history: Vec<UnixNanos>, cutoff: UnixNanos) -> Self {
        Self {
            core: DataActorCore::new(DataActorConfig {
                actor_id: Some(ActorId::from(name)),
                ..Default::default()
            }),
            automatic: Rc::new(RefCell::new(TestIndicator::new(2, None))),
            manual: TestIndicator::new(2, None),
            historical: Vec::new(),
            buffered: Vec::new(),
            expected_history,
            cutoff,
            request: None,
            ready: false,
            failed: false,
            latest: None,
            bar_count: 0,
            custom_count: 0,
            historical_bars: 0,
            responses: Vec::new(),
        }
    }

    // This fixture uses a verified continuous minute range. A sparse strategy
    // needs separate source coverage evidence to distinguish gaps from silence.
    fn apply(&mut self, bar: CtpBar) -> Result<()> {
        if let Some(previous) = &self.latest {
            if previous.ts_event == bar.ts_event {
                ensure!(previous == &bar, "Conflicting history/live window");
                return Ok(());
            }
            ensure!(
                bar.ts_event.as_u64() == previous.ts_event.as_u64() + MINUTE,
                "Missing minute across the warmup seam"
            );
        }
        self.manual.handle_bar(&bar.bar());
        self.latest = Some(bar);
        Ok(())
    }
}

nautilus_actor!(Consumer);

impl DataActor for Consumer {
    fn on_bar(&mut self, _bar: &Bar) -> Result<()> {
        self.bar_count += 1;
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let bar = data
            .data
            .as_any()
            .downcast_ref::<CtpBar>()
            .context("CtpBar expected")?;
        ensure!(
            CtpBar::parse_data_type(&data.data_type)? == bar.bar_type,
            "CtpBar key mismatch"
        );
        self.custom_count += 1;
        if self.request.is_none() || self.failed {
            return Ok(());
        }
        if self.ready {
            if let Err(error) = self.apply(bar.clone()) {
                self.ready = false;
                self.failed = true;
                return Err(error);
            }
        } else if self.buffered.len() == 8 {
            self.failed = true;
        } else {
            self.buffered.push(bar.clone());
        }
        Ok(())
    }

    fn on_historical_data(&mut self, data: &dyn Any) -> Result<()> {
        let rows = data
            .downcast_ref::<Vec<CustomData>>()
            .context("Vec<CustomData> expected")?;
        for row in rows {
            self.historical.push(
                row.data
                    .as_any()
                    .downcast_ref::<CtpBar>()
                    .context("CtpBar expected")?
                    .clone(),
            );
        }
        Ok(())
    }

    fn on_historical_bars(&mut self, bars: &[Bar]) -> Result<()> {
        self.historical_bars += bars.len();
        Ok(())
    }

    fn on_data_response(&mut self, response: &DataResponseEnvelope) -> Result<()> {
        let success = response.completed() && response.failure_reason().is_none();
        self.responses.push((*response.correlation_id(), success));
        if Some(*response.correlation_id()) != self.request {
            return Ok(());
        }
        self.failed |= !success
            || !self
                .historical
                .iter()
                .map(|bar| bar.ts_event)
                .eq(self.expected_history.iter().copied())
            || self
                .historical
                .last()
                .is_none_or(|last| last.ts_event != self.cutoff);
        if self.failed {
            self.buffered.clear();
            return Ok(());
        }
        let mut bars = std::mem::take(&mut self.historical);
        bars.append(&mut self.buffered);
        bars.sort_by_key(|bar| bar.ts_event);
        for bar in bars {
            if let Err(error) = self.apply(bar) {
                self.failed = true;
                return Err(error);
            }
        }
        self.ready = self.manual.initialized();
        Ok(())
    }
}

fn advance(
    clock: &Rc<RefCell<VirtualClock>>,
    feed: &replay::CtpReplayFeed,
    engine: &Rc<RefCell<DataEngine>>,
    id: InstrumentId,
    time: &str,
    volume: i32,
) {
    let mut raw = worker_test_frame("20261008", time, volume, ());
    raw.open_interest = Some(0.0);
    let ts = raw.ts_init;
    clock.borrow_mut().advance_time(ts, true);
    for data in feed
        .ingest(raw.into_tick(id, Some(ts)))
        .unwrap()
        .into_iter()
        .chain(feed.close_due().unwrap())
    {
        engine.borrow_mut().process_data(data);
    }
}

#[test]
fn actor_history_warmup_and_replay_share_native_cache_and_indicator_paths() {
    let trader = TraderId::from("TRADER-001");
    let _bus = MessageBus::new(trader, UUID4::new(), None, None).register_message_bus();
    set_data_cmd_sender(Arc::new(SyncDataCommandSender));
    let (sender, mut responses) = tokio::sync::mpsc::unbounded_channel();
    set_data_event_sender(sender);
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let cache = Rc::new(RefCell::new(Cache::new(
        Some(CacheConfig {
            bar_capacity: 1,
            data_capacity: 1,
            ..Default::default()
        }),
        None,
    )));
    let engine = Rc::new(RefCell::new(DataEngine::new(
        clock.clone(),
        cache.clone(),
        None,
    )));
    DataEngine::register_msgbus_handlers(&engine);
    let target = engine.clone();
    msgbus::register_data_command_endpoint(
        MessagingSwitchboard::data_engine_queue_execute(),
        TypedIntoHandler::from(move |command: DataCommand| target.borrow_mut().execute(command)),
    );

    let instrument = instrument();
    let id = instrument.id;
    let kind = test_bar_type(id, "1-MINUTE");
    let daily = test_bar_type(id, "1-DAY");
    let key = CtpBar::data_type(kind);
    let client_id = ClientId::from("CTP-REPLAY");
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let start = at("09:01:00");
    let end = at("09:02:00");
    let previous_close = trade_snapshot("20260930", "20260930", "15:00:00", 0, 3100).received;
    let extended_close = trade_snapshot("20260929", "20260929", "15:00:00", 0, 3100).received;
    let start_time =
        |time: UnixNanos| jiff::Timestamp::from_nanosecond(i128::from(time.as_u64())).unwrap();
    let make = |kind, ts, price: &str| {
        let price = Price::from(price);
        CtpBar::new(
            Bar::new(kind, price, price, price, price, Quantity::from(1), ts, ts),
            Quantity::from(123),
        )
        .unwrap()
    };
    let fixture = [make(kind, start, "3000"), make(kind, end, "3150")];
    let approved = vec![
        CtpHistorySeries {
            bar_type: kind,
            source: "controlled continuous minute fixture".into(),
            start,
            end,
            rows: fixture
                .iter()
                .cloned()
                .map(CtpHistoryRow::Extended)
                .collect(),
        },
        CtpHistorySeries {
            bar_type: daily,
            source: "controlled day fixture".into(),
            start: extended_close,
            end: previous_close,
            rows: vec![
                CtpHistoryRow::Extended(make(daily, extended_close, "3150")),
                CtpHistoryRow::Standard(make(daily, previous_close, "3150").bar()),
            ],
        },
    ];
    let local = tempfile::NamedTempFile::new().unwrap();
    serde_json::to_writer(local.as_file(), &approved).unwrap();
    let history = CtpBarHistory::read_approved(
        local.reopen().unwrap(),
        NonZeroUsize::new(8192).unwrap(),
        NonZeroUsize::new(12).unwrap(),
    )
    .unwrap();
    let (client, feed) = replay::CtpReplayDataClient::new(
        client_id,
        vec![instrument.clone()],
        Arc::new(test_calendar()),
        clock.clone(),
    )
    .unwrap();
    engine
        .borrow_mut()
        .process_data(InstrumentAny::from(instrument).into());
    engine.borrow_mut().register_client(
        DataClientAdapter::new(
            client_id,
            Some(id.venue),
            false,
            false,
            Box::new(client.with_bar_history(Arc::new(history))),
        ),
        Some(id.venue),
    );
    clock.borrow_mut().advance_time(at("08:59:00"), true);
    engine.borrow_mut().start();

    let mut standard = Consumer::new("STANDARD-001", vec![], end);
    let mut extended = Consumer::new("EXTENDED-001", vec![start, end], end);
    let mut peer = Consumer::new("PEER-001", vec![], previous_close);
    for actor in [&mut standard, &mut extended, &mut peer] {
        actor
            .register(trader, clock.clone(), cache.clone())
            .unwrap();
        #[cfg(feature = "native-indicator-probe")]
        let indicator = actor.automatic.clone();
        #[cfg(not(feature = "native-indicator-probe"))]
        let indicator = Rc::new(SharedIndicator(actor.automatic.clone()));
        actor.core.register_indicator_for_bars(kind, indicator);
        actor.start().unwrap();
    }
    let standard_id = ActorId::from("STANDARD-001").inner();
    let extended_id = ActorId::from("EXTENDED-001").inner();
    register_actor(standard);
    register_actor(extended);
    register_actor(peer);
    let standard = || get_actor_unchecked::<Consumer>(&standard_id);
    let extended = || get_actor_unchecked::<Consumer>(&extended_id);
    let peer_id = ActorId::from("PEER-001").inner();
    let peer = || get_actor_unchecked::<Consumer>(&peer_id);
    extended().subscribe_data(key.clone(), Some(client_id), None);
    peer().subscribe_data(key.clone(), Some(client_id), None);
    peer().subscribe_data(key.clone(), Some(client_id), None);
    for (time, volume) in [
        ("08:59:00", 0),
        ("09:00:00", 1),
        ("09:01:00", 2),
        ("09:02:02", 3),
    ] {
        advance(&clock, &feed, &engine, id, time, volume);
    }
    assert_eq!(extended().bar_count, 0);
    assert_eq!(extended().custom_count, 2);
    assert_eq!(peer().custom_count, 2);
    peer().unsubscribe_data(key.clone(), Some(client_id), None);
    assert_eq!(engine.borrow().subscribed_custom_data(), [key.clone()]);
    assert!(cache.borrow().bar(&kind).is_some());
    assert_eq!(cache.borrow().custom_data_history(&key).len(), 1);
    assert_eq!(extended().automatic.borrow().count, 0);
    standard().subscribe_bars(kind, Some(client_id), None);
    let requested = extended()
        .request_data(
            key.clone(),
            client_id,
            Some(start_time(start)),
            Some(start_time(end)),
            None,
            None,
        )
        .unwrap();
    extended().request = Some(requested);
    standard()
        .request_bars(
            kind,
            Some(start_time(start)),
            Some(start_time(end)),
            None,
            Some(client_id),
            None,
        )
        .unwrap();
    let drain = |responses: &mut tokio::sync::mpsc::UnboundedReceiver<DataEvent>| {
        while let Ok(event) = responses.try_recv() {
            match event {
                DataEvent::Response(response) => engine.borrow_mut().response(response),
                DataEvent::RequestFailed(failed) => engine.borrow_mut().request_failed(failed),
                _ => panic!("unexpected historical event"),
            }
        }
    };
    // Keep auto-indicator order deterministic while holding the custom response
    // to exercise real-time buffering during its outstanding request.
    let custom_response = responses.try_recv().unwrap();
    drain(&mut responses);
    advance(&clock, &feed, &engine, id, "09:03:00", 4);
    assert_eq!(extended().buffered.len(), 1);
    assert_eq!(peer().custom_count, 2);
    let DataEvent::Response(response) = custom_response else {
        panic!("expected typed history");
    };
    engine.borrow_mut().response(response);
    assert!(extended().ready);
    assert!(extended().core.pending_requests().is_empty());
    assert_eq!(standard().historical_bars, 2);
    let mut continuous = TestIndicator::new(2, None);
    for bar in [
        &fixture[0],
        &fixture[1],
        &make(kind, at("09:03:00"), "3100"),
    ] {
        continuous.handle_bar(&bar.bar());
    }
    assert!(continuous.initialized());
    for indicator in [&extended().manual, &*standard().automatic.borrow()] {
        assert_eq!(indicator.count, 3);
        assert!(indicator.initialized());
        assert_eq!(indicator.value, continuous.value);
    }
    assert_eq!(cache.borrow().bars(&kind).unwrap().len(), 1);
    assert_eq!(cache.borrow().custom_data_history(&key).len(), 1);

    let daily_history = standard()
        .request_bars(
            daily,
            Some(start_time(previous_close)),
            Some(start_time(previous_close)),
            None,
            Some(client_id),
            None,
        )
        .unwrap();
    let daily_extended = standard()
        .request_data(
            CtpBar::data_type(daily),
            client_id,
            None,
            Some(start_time(extended_close)),
            NonZeroUsize::new(1),
            None,
        )
        .unwrap();
    let missing = peer()
        .request_data(
            CtpBar::data_type(daily),
            client_id,
            Some(start_time(previous_close)),
            Some(start_time(previous_close)),
            None,
            None,
        )
        .unwrap();
    peer().request = Some(missing);
    drain(&mut responses);
    assert_eq!(peer().responses.last(), Some(&(missing, false)));
    assert!(peer().failed && !peer().ready);
    assert!(peer().core.pending_requests().is_empty());
    assert!(standard().responses.contains(&(daily_history, true)));
    assert_eq!(standard().responses.last(), Some(&(daily_extended, true)));
    assert_eq!(standard().historical[0].bar_type, daily);
    assert!(
        cache
            .borrow()
            .custom_data(&CtpBar::data_type(daily))
            .is_none()
    );
    assert_eq!(standard().historical_bars, 3);
    assert!(extended().core.pending_requests().is_empty());
    // The standalone backtest runner has no live data-event channel.
    // Its virtual-clock callback must deliver after Core releases the command.
    let (closed_sender, closed_receiver) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
    drop(closed_receiver);
    replace_data_event_sender(closed_sender);
    let virtual_request = standard()
        .request_bars(
            daily,
            Some(start_time(previous_close)),
            Some(start_time(previous_close)),
            None,
            Some(client_id),
            None,
        )
        .unwrap();
    assert!(standard().core.is_pending_request(&virtual_request));
    let handlers = {
        let mut clock = clock.borrow_mut();
        let now = clock.timestamp_ns();
        let events = clock.advance_time(now, true);
        clock.match_handlers(events)
    };
    assert_eq!(handlers.len(), 1);
    for handler in handlers {
        handler.run();
    }
    assert_eq!(standard().responses.last(), Some(&(virtual_request, true)));
    assert!(standard().core.pending_requests().is_empty());

    let latest_custom = cache.borrow().custom_data(&key).unwrap().clone();
    extended().unsubscribe_data(key.clone(), Some(client_id), None);
    advance(&clock, &feed, &engine, id, "09:04:00", 5);
    assert_eq!(cache.borrow().bar(&kind).unwrap().ts_event, at("09:04:00"));
    assert_eq!(cache.borrow().custom_data(&key), Some(&latest_custom));
    assert_eq!(standard().automatic.borrow().count, 4);
    assert_eq!(extended().manual.count, 3);
    standard().unsubscribe_bars(kind, Some(client_id), None);
    assert!(feed.next_deadline().is_none());
}

mod live_history_overlap {
    use std::{
        collections::HashMap,
        os::unix::net::UnixDatagram,
        path::PathBuf,
        time::{Duration, Instant},
    };

    use nautilus_common::messages::data::DataResponse;
    use nautilus_live::node::{LiveNode, LiveNodeHandle};

    use super::*;
    use crate::{
        config::{CtpCredentials, CtpDataClientConfig, CtpFrontConfig, CtpMarketDataMode},
        factories::CtpDataClientFactory,
        market_data::CtpTick,
    };

    const SECOND: u64 = 1_000_000_000;
    const CLIENT: &str = "CTP";

    #[derive(Debug)]
    enum HistoryKind {
        Standard(usize),
        Extended(usize),
        Uncovered,
    }

    #[derive(Debug, Default)]
    struct Delivery {
        raw_ns: [Vec<u64>; 2],
        bars: [Option<Bar>; 2],
        extensions: [Option<CtpBar>; 2],
        replies: Vec<u128>,
        barrier_ns: u128,
    }

    #[derive(Debug)]
    struct OverlapActor {
        core: DataActorCore,
        handle: LiveNodeHandle,
        directory: PathBuf,
        callbacks: UnixDatagram,
        expected: [[CtpBar; 2]; 2],
        close: UnixNanos,
        requested: HashMap<UUID4, (HistoryKind, Instant)>,
        delivery: Rc<RefCell<Delivery>>,
    }

    nautilus_actor!(OverlapActor);

    fn fixture_index(ids: [InstrumentId; 2], id: InstrumentId) -> Result<usize> {
        ids.into_iter()
            .position(|known| known == id)
            .with_context(|| format!("Unexpected fixture instrument {id}"))
    }

    impl OverlapActor {
        fn ids(&self) -> [InstrumentId; 2] {
            self.expected
                .each_ref()
                .map(|rows| rows[0].bar_type.instrument_id())
        }

        fn request_history(&mut self) -> Result<()> {
            let client = ClientId::from(CLIENT);
            let timestamp =
                |ns: UnixNanos| jiff::Timestamp::from_nanosecond(i128::from(ns.as_u64()));
            let start = timestamp(self.expected[0][0].ts_event)?;
            let end = timestamp(self.expected[0][1].ts_event)?;
            let issued = Instant::now();
            let rejected = self.request_data(
                CtpBar::data_type(self.expected[0][0].bar_type),
                client,
                Some(start.checked_sub(jiff::Span::new().minutes(1))?),
                Some(end),
                None,
                None,
            )?;
            self.requested
                .insert(rejected, (HistoryKind::Uncovered, issued));
            for (index, kind) in self
                .expected
                .each_ref()
                .map(|bars| bars[0].bar_type)
                .into_iter()
                .enumerate()
            {
                let root =
                    self.request_bars(kind, Some(start), Some(end), None, Some(client), None)?;
                self.requested
                    .insert(root, (HistoryKind::Standard(index), issued));
                let root = self.request_data(
                    CtpBar::data_type(kind),
                    client,
                    Some(start),
                    Some(end),
                    None,
                    None,
                )?;
                self.requested
                    .insert(root, (HistoryKind::Extended(index), issued));
            }
            ensure!(
                self.requested.len() == 5 && self.core.pending_requests().len() == 5,
                "All five history requests must be pending before the native burst"
            );

            let barrier = Instant::now();
            std::fs::write(self.directory.join("requests"), [])?;
            let mut ack = [0; 1];
            ensure!(
                self.callbacks.recv(&mut ack)? == 1 && ack == *b"4",
                "Missing the four native callbacks during pending requests"
            );
            self.delivery.borrow_mut().barrier_ns = barrier.elapsed().as_nanos();
            Ok(())
        }

        fn finish_if_complete(&self) {
            let delivery = self.delivery.borrow();
            if delivery.replies.len() == 5
                && delivery.raw_ns.iter().all(|rows| rows.len() == 3)
                && delivery.bars.iter().all(Option::is_some)
                && delivery.extensions.iter().all(Option::is_some)
            {
                self.handle.stop();
            }
        }
    }

    impl DataActor for OverlapActor {
        fn on_start(&mut self) -> Result<()> {
            let client = Some(ClientId::from(CLIENT));
            for kind in self.expected.each_ref().map(|bars| bars[0].bar_type) {
                self.subscribe_bars(kind, client, None);
                self.subscribe_data(CtpBar::data_type(kind), client, None);
                self.subscribe_data(CtpTick::data_type(kind.instrument_id()), client, None);
            }
            Ok(())
        }

        fn on_stop(&mut self) -> Result<()> {
            ensure!(
                self.requested.is_empty() && self.core.pending_requests().is_empty(),
                "History request was still pending at shutdown"
            );
            Ok(())
        }

        fn on_bar(&mut self, bar: &Bar) -> Result<()> {
            let index = fixture_index(self.ids(), bar.bar_type.instrument_id())?;
            ensure!(
                bar.bar_type == self.expected[index][0].bar_type && bar.ts_event == self.close,
                "Unexpected or duplicate standard Bar at the history/live seam"
            );
            ensure!(
                self.delivery.borrow_mut().bars[index]
                    .replace(*bar)
                    .is_none(),
                "Duplicate real-time standard Bar"
            );
            self.finish_if_complete();
            Ok(())
        }

        fn on_data(&mut self, event: &CustomData) -> Result<()> {
            if let Some(tick) = event.data.as_any().downcast_ref::<CtpTick>() {
                let index = fixture_index(self.ids(), tick.instrument_id)?;
                let initial_pair = {
                    let mut delivery = self.delivery.borrow_mut();
                    let rows = &mut delivery.raw_ns[index];
                    ensure!(
                        tick.volume == ((index + 1) * rows.len()) as i32,
                        "Missing, repeated or cross-instrument native volume"
                    );
                    let now = get_atomic_clock_realtime().get_time_ns().as_u64();
                    rows.push(
                        now.checked_sub(tick.ts_init.as_u64())
                            .context("Invalid receipt clock")?,
                    );
                    delivery.raw_ns.iter().all(|rows| rows.len() == 1)
                };
                if initial_pair {
                    self.request_history()?;
                }
            } else {
                let bar = event
                    .data
                    .as_any()
                    .downcast_ref::<CtpBar>()
                    .context("Expected CtpBar")?;
                let index = fixture_index(self.ids(), bar.bar_type.instrument_id())?;
                ensure!(
                    bar.ts_event == self.close
                        && event.data_type == CtpBar::data_type(bar.bar_type),
                    "Unexpected CtpBar identity or window"
                );
                ensure!(
                    self.delivery.borrow_mut().extensions[index]
                        .replace(bar.clone())
                        .is_none(),
                    "Duplicate real-time CtpBar"
                );
            }
            self.finish_if_complete();
            Ok(())
        }

        fn on_data_response(&mut self, response: &DataResponseEnvelope) -> Result<()> {
            let (kind, issued) = self
                .requested
                .remove(response.correlation_id())
                .context("Unexpected or duplicate historical request completion")?;
            ensure!(response.completed(), "Unexpected partial history response");
            match (kind, response.response()) {
                (HistoryKind::Uncovered, None) => {
                    ensure!(
                        response
                            .failure_reason()
                            .is_some_and(|reason| reason.contains("outside approved coverage")),
                        "Uncovered request must fail"
                    );
                }
                (HistoryKind::Standard(index), Some(DataResponse::Bars(payload))) => {
                    ensure!(
                        response.failure_reason().is_none(),
                        "Standard history failed"
                    );
                    ensure!(
                        payload
                            .data
                            .iter()
                            .copied()
                            .eq(self.expected[index].iter().map(CtpBar::bar)),
                        "Wrong standard history rows or instrument"
                    );
                }
                (HistoryKind::Extended(index), Some(DataResponse::Data(payload))) => {
                    ensure!(
                        response.failure_reason().is_none(),
                        "Extended history failed"
                    );
                    let rows = payload
                        .data
                        .downcast_ref::<Vec<CustomData>>()
                        .context("Expected typed custom history rows")?;
                    ensure!(
                        rows.iter()
                            .map(|row| row.data.as_any().downcast_ref::<CtpBar>())
                            .eq(self.expected[index].iter().map(Some)),
                        "Wrong CtpBar history rows, instrument or OI"
                    );
                }
                _ => anyhow::bail!("Unexpected history payload for its request ID"),
            }
            self.delivery
                .borrow_mut()
                .replies
                .push(issued.elapsed().as_nanos());
            self.finish_if_complete();
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires the compiled local MD SDK fixture, no broker access"]
    async fn native_two_contracts_during_history_requests() -> Result<()> {
        let directory = PathBuf::from(std::env::var("CTP_FIXTURE_MD_HISTORY_DIR")?);
        let library = directory.join("fixture-trader.so");
        ensure!(
            library.is_absolute() && library.is_file(),
            "Local MD fixture required"
        );
        let callbacks = UnixDatagram::bind(directory.join("callbacks.sock"))?;
        callbacks.set_read_timeout(Some(Duration::from_secs(5)))?;

        let now = get_atomic_clock_realtime().get_time_ns().as_u64();
        let open = now / SECOND + 6;
        let close = open + 7;
        let zone = get_timezone("Asia/Shanghai")?;
        let at = |seconds: u64| -> Result<_> {
            Ok(jiff::Timestamp::from_second(seconds.try_into()?)?.to_zoned(zone.clone()))
        };
        let opening = at(open)?;
        let closing = at(close)?;
        let date = opening.date();
        let next_date = date.tomorrow()?;
        let previous_date = date.yesterday()?;
        let auction = at(open - 2)?;
        ensure!(
            at(now / SECOND)?.date() == date && auction.date() == date && closing.date() == date,
            "The short fixture session must stay on a single civil date"
        );
        let calendar = directory.join("calendar");
        let exchange = calendar.join("SHFE");
        std::fs::create_dir_all(&exchange)?;
        let dates = [previous_date, date, next_date];
        for year in dates
            .map(|date| date.year())
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
        {
            let dates = dates
                .into_iter()
                .filter(|date| date.year() == year)
                .collect::<Vec<_>>();
            let days = dates
                .iter()
                .map(|date| format!("{{ date = {date} }}"))
                .collect::<Vec<_>>()
                .join(", ");
            std::fs::write(
                exchange.join(format!("{year}.toml")),
                format!(
                    "schema_version = 1\nexchange = \"SHFE\"\ncoverage_start = {}\ncoverage_end = {}\ndays = [{days}]\n",
                    dates[0],
                    dates.last().unwrap(),
                ),
            )?;
        }
        std::fs::write(
            exchange.join("schedule.toml"),
            format!(
                "schema_version = 1\nexchange = \"SHFE\"\ntimezone = \"Asia/Shanghai\"\n[schedules.FIXTURE]\nday = [{{ start = {}, end = {}, phase = \"auction_matching\" }}, {{ start = {}, end = {}, phase = \"continuous\" }}]\n[[assignments]]\nschedule = \"FIXTURE\"\nproducts = [\"RB\", \"HC\"]\nvalid_from = {date}\nvalid_until = {next_date}\n",
                auction.time(),
                opening.time(),
                opening.time(),
                closing.time(),
            ),
        )?;
        std::fs::write(
            directory.join("schedule"),
            format!("{} {open}\n", opening.strftime("%Y%m%d")),
        )?;

        let instruments = ["rb2701", "hc2701"].map(shfe_test_instrument);
        let kinds = instruments
            .each_ref()
            .map(|instrument| test_bar_type(instrument.id, "1-MINUTE"));
        let expected = [
            (kinds[0], Price::from("3000"), 10_u64),
            (kinds[1], Price::from("3050"), 20_u64),
        ]
        .map(|(kind, price, oi)| {
            [open - 62, open - 2].map(|end| {
                let ts = UnixNanos::from(end * SECOND);
                let window = Bar::new(kind, price, price, price, price, Quantity::from(1), ts, ts);
                CtpBar::new(window, Quantity::from(oi + u64::from(end == open - 2))).unwrap()
            })
        });
        let history = CtpBarHistory::from_approved(
            expected
                .iter()
                .map(|rows| CtpHistorySeries {
                    bar_type: rows[0].bar_type,
                    source: "controlled two-contract fixture".into(),
                    start: rows[0].ts_event,
                    end: rows[1].ts_event,
                    rows: rows.iter().cloned().map(CtpHistoryRow::Extended).collect(),
                })
                .collect(),
            NonZeroUsize::new(2).unwrap(),
        )?;
        let calendar = TradingCalendar::load(&calendar)?;
        for product in ["RB", "HC"] {
            calendar
                .exchange(CtpExchange::Shfe)
                .context("Fixture calendar is missing SHFE")?
                .validate_coverage(product, date, date)?;
        }
        let config = CtpDataClientConfig {
            front: CtpFrontConfig {
                library,
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: CtpCredentials {
                broker_id: "0000".into(),
                user_id: "fixture".into(),
                password: "fixture".into(),
            },
            instrument_query: None,
            instrument_ids: instruments.iter().map(|instrument| instrument.id).collect(),
            bar_history: Some(Arc::new(history)),
            connect_timeout: Duration::from_secs(5),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(calendar),
        };
        let routing = config.routing();
        let mut node = LiveNode::builder(
            TraderId::from("TESTER-001"),
            nautilus_common::enums::Environment::Sandbox,
        )?
        .with_delay_post_stop_secs(0)
        .with_cache_config(CacheConfig {
            bar_capacity: 1,
            data_capacity: 1,
            ..Default::default()
        })
        .add_data_client_with_routing(
            Some(CLIENT.into()),
            Box::new(CtpDataClientFactory),
            Box::new(config),
            routing,
        )?
        .build()?;
        for instrument in instruments {
            node.kernel()
                .cache()
                .borrow_mut()
                .add_instrument(instrument.into())?;
        }
        let handle = node.handle();
        let delivery = Rc::new(RefCell::new(Delivery::default()));
        node.add_actor(OverlapActor {
            core: DataActorCore::new(DataActorConfig {
                actor_id: Some(ActorId::from("OVERLAP-001")),
                ..Default::default()
            }),
            handle,
            directory,
            callbacks,
            expected,
            close: UnixNanos::from(close * SECOND),
            requested: HashMap::new(),
            delivery: delivery.clone(),
        })?;
        tokio::time::timeout(
            Duration::from_secs(22),
            node.run_with_mode(nautilus_live::node::NodeRunMode::Hosted),
        )
        .await
        .with_context(|| format!("Fixture did not finish: {:?}", delivery.borrow()))??;

        let delivery = delivery.borrow();
        assert_eq!(delivery.replies.len(), 5);
        for (index, kind) in kinds.into_iter().enumerate() {
            assert_eq!(delivery.raw_ns[index].len(), 3);
            let bar = delivery.bars[index].context("Missing standard live window")?;
            let extension = delivery.extensions[index]
                .as_ref()
                .context("Missing extended live window")?;
            assert_eq!(extension.bar(), bar);
            assert_eq!(
                bar.close,
                Price::from(if index == 0 { "3100" } else { "3200" })
            );
            assert_eq!(bar.volume, Quantity::from(2 * (index + 1) as u64));
            assert_eq!(
                extension.open_interest,
                Quantity::from(1000 * (index + 1) as u64 + 2)
            );
            let cache = node.kernel().cache();
            let cache = cache.borrow();
            assert_eq!(cache.bar(&kind), Some(&bar));
            assert_eq!(cache.custom_data_history(&CtpBar::data_type(kind)).len(), 1);
        }
        println!(
            "CTP history overlap PASS raw_delivery_ns={:?} history_terminal_ns={:?} fixture_barrier_ns={}",
            delivery.raw_ns, delivery.replies, delivery.barrier_ns
        );
        node.dispose();
        Ok(())
    }
}
