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
