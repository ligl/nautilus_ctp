//! Full custom request/response and stream through DataEngine, the adapter's
//! replay client, and a real temporary Catalog. No native or simulated front.
use super::*;
use crate::{
    md_store::{Recording, StoreHistory},
    replay::CtpReplayDataClient,
};
use nautilus_common::{
    actor::{
        DataActor, DataActorConfig, DataActorCore,
        registry::{get_actor_unchecked, register_actor},
    },
    cache::Cache,
    clock::VirtualClock,
    component::Component,
    msgbus::MessageBus,
    nautilus_actor,
    runner::{SyncDataCommandSender, drain_data_cmd_queue, set_data_cmd_sender},
};
use nautilus_data::{client::DataClientAdapter, engine::DataEngine};
use nautilus_model::{
    data::Data,
    identifiers::{ActorId, TraderId},
    instruments::InstrumentAny,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Debug)]
struct Probe {
    core: DataActorCore,
    session: Option<CtpBarSession>,
    seen: Vec<CtpBar>,
    failures: Vec<String>,
    historical_payload_rows: usize,
}
nautilus_actor!(Probe);

impl CtpBarConsumer for Probe {
    fn ctp_session(&mut self) -> Option<&mut CtpBarSession> {
        self.session.as_mut()
    }
    fn on_ctp_bar(&mut self, bar: CtpBar) -> Result<()> {
        self.seen.push(bar);
        Ok(())
    }
    fn on_ctp_session_failed(&mut self, reason: &str) {
        self.failures.push(reason.to_owned());
    }
}
impl DataActor for Probe {
    fn on_start(&mut self) -> Result<()> {
        self.start_ctp_session()
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        if self.session.is_none() {
            self.seen
                .push(*data.data.as_any().downcast_ref::<CtpBar>().unwrap());
            return Ok(());
        }
        self.handle_ctp_session_data(data)
    }
    fn on_historical_data(&mut self, payload: &dyn std::any::Any) -> Result<()> {
        // Core exposes partial payloads before its terminal outcome. Count
        // here only as independent evidence; never apply them to the strategy.
        self.historical_payload_rows += payload.downcast_ref::<Vec<CustomData>>().unwrap().len();
        Ok(())
    }
    fn on_data_response(&mut self, envelope: &DataResponseEnvelope) -> Result<()> {
        self.handle_ctp_session_response(envelope)
    }
    fn on_stop(&mut self) -> Result<()> {
        self.close_ctp_session();
        Ok(())
    }
}

#[test]
fn warmup_uses_core_responses_without_delaying_a_peer_or_reopening_a_closed_session() -> Result<()>
{
    let trader = TraderId::from("TRADER-001");
    let _bus = MessageBus::new(trader, UUID4::new(), None, None).register_message_bus();
    set_data_cmd_sender(Arc::new(SyncDataCommandSender));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let cache = Rc::new(RefCell::new(Cache::new(None, None)));
    let engine = Rc::new(RefCell::new(DataEngine::new(
        clock.clone(),
        cache.clone(),
        None,
    )));
    DataEngine::register_msgbus_handlers(&engine);
    let req = history("1-MINUTE", "09:01:00", "09:02:00");
    let kind = req.bar_type;
    let id = req.contract.id;
    let key = CtpBar::data_type(kind);
    let client = ClientId::from("CTP-REPLAY");
    let rows = [
        bar(kind, req.start, 0),
        bar(kind, req.end, 123),
        bar(kind, at("09:03:00"), 124),
        bar(kind, at("09:04:00"), 122),
    ];
    let dir = tempfile::tempdir()?;
    let cal = Arc::new(TradingCalendar::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test_data/trading-calendar"),
    )?);
    let mut writer = Recording::start(dir.path(), cal.clone())?;
    writer.instruments(vec![req.contract.clone().into()])?;
    writer.bar(rows[0])?;
    writer.bar(rows[1])?;
    writer.finish(true)?;
    let store = Arc::new(StoreHistory::new(dir.path().to_owned(), cal.clone()));
    let (adapter, _feed) = CtpReplayDataClient::new(
        client,
        vec![req.contract.clone()],
        cal.clone(),
        clock.clone(),
    )?;
    engine
        .borrow_mut()
        .process_data(InstrumentAny::from(req.contract.clone()).into());
    engine.borrow_mut().register_client(
        DataClientAdapter::new(
            client,
            Some(id.venue),
            false,
            false,
            Box::new(adapter.with_history_source(store)),
        ),
        Some(id.venue),
    );
    clock.borrow_mut().advance_time(at("09:02:01"), true);
    engine.borrow_mut().start();

    let open = |name: &str, session: Option<CtpBarSession>| -> Result<_> {
        let id = ActorId::from(name);
        let mut probe = Probe {
            core: DataActorCore::new(DataActorConfig {
                actor_id: Some(id),
                ..Default::default()
            }),
            session,
            seen: Vec::new(),
            failures: Vec::new(),
            historical_payload_rows: 0,
        };
        probe.register(trader, clock.clone(), cache.clone())?;
        register_actor(probe);
        get_actor_unchecked::<Probe>(&id.inner()).start()?;
        drain_data_cmd_queue();
        Ok(id.inner())
    };
    let peer = open("PEER-001", None)?;
    get_actor_unchecked::<Probe>(&peer).subscribe_data(key.clone(), Some(client), None);
    drain_data_cmd_queue();
    let a = open(
        "WARM-001",
        Some(CtpBarSession::new(
            client,
            cal.clone(),
            vec![req.clone()],
            4,
        )?),
    )?;
    let b = open(
        "CLOSING-001",
        Some(CtpBarSession::new(
            client,
            cal.clone(),
            vec![req.clone()],
            4,
        )?),
    )?;
    let missing_label: jiff::Timestamp = "2026-09-30T15:00:00+08:00".parse()?;
    let incomplete = open(
        "PARTIAL-001",
        Some(CtpBarSession::new(
            client,
            cal,
            vec![CtpBarHistory {
                start: u64::try_from(missing_label.as_nanosecond())?.into(),
                ..req
            }],
            4,
        )?),
    )?;
    assert_eq!(
        get_actor_unchecked::<Probe>(&a)
            .core
            .pending_requests()
            .len(),
        1
    );
    assert_eq!(
        get_actor_unchecked::<Probe>(&b)
            .core
            .pending_requests()
            .len(),
        1
    );

    // The adapter defers its actual historical response to a virtual timer.
    // Retain that timer while DataEngine delivers shared stream observations.
    let callbacks = {
        let mut c = clock.borrow_mut();
        let ev = c.advance_time(at("09:03:00"), true);
        c.match_handlers(ev)
    };
    for row in &rows[1..=2] {
        engine.borrow_mut().process_data(Data::Custom(event(*row)));
        drain_data_cmd_queue();
    }
    assert_eq!(get_actor_unchecked::<Probe>(&peer).seen, rows[1..=2]);
    assert!(get_actor_unchecked::<Probe>(&a).seen.is_empty());
    get_actor_unchecked::<Probe>(&b).close_ctp_session();
    drain_data_cmd_queue();
    assert_eq!(
        engine.borrow().subscribed_custom_data(),
        std::slice::from_ref(&key)
    );
    assert!(!callbacks.is_empty());
    for cb in callbacks {
        cb.run();
        drain_data_cmd_queue();
    }

    assert!(
        get_actor_unchecked::<Probe>(&a)
            .core
            .pending_requests()
            .is_empty()
    );
    assert!(
        get_actor_unchecked::<Probe>(&b)
            .core
            .pending_requests()
            .is_empty()
    );
    assert_eq!(
        get_actor_unchecked::<Probe>(&incomplete).historical_payload_rows,
        2
    );
    assert_eq!(get_actor_unchecked::<Probe>(&incomplete).failures.len(), 1);
    assert!(get_actor_unchecked::<Probe>(&incomplete).seen.is_empty());
    assert!(
        get_actor_unchecked::<Probe>(&incomplete)
            .core
            .pending_requests()
            .is_empty()
    );
    assert!(
        get_actor_unchecked::<Probe>(&incomplete)
            .session
            .as_ref()
            .unwrap()
            .subscriptions
            .is_empty()
    );
    assert_eq!(
        engine.borrow().subscribed_custom_data(),
        std::slice::from_ref(&key)
    );
    get_actor_unchecked::<Probe>(&incomplete).close_ctp_session();
    drain_data_cmd_queue();
    assert_eq!(get_actor_unchecked::<Probe>(&a).seen, rows[..3]);
    assert!(get_actor_unchecked::<Probe>(&b).seen.is_empty());
    assert_eq!(get_actor_unchecked::<Probe>(&peer).seen, rows[1..=2]);
    assert!(get_actor_unchecked::<Probe>(&a).failures.is_empty());
    assert!(
        get_actor_unchecked::<Probe>(&a)
            .session
            .as_ref()
            .unwrap()
            .is_live()
    );

    engine
        .borrow_mut()
        .process_data(Data::Custom(event(rows[2]))); // exact duplicate
    drain_data_cmd_queue();
    clock.borrow_mut().advance_time(rows[3].ts_init, true);
    engine
        .borrow_mut()
        .process_data(Data::Custom(event(rows[3])));
    drain_data_cmd_queue();
    assert_eq!(get_actor_unchecked::<Probe>(&a).seen, rows);
    // A skipped scheduled window closes only this consumer's gate.
    let gap = bar(kind, at("09:06:00"), 99);
    clock.borrow_mut().advance_time(gap.ts_init, true);
    engine.borrow_mut().process_data(Data::Custom(event(gap)));
    drain_data_cmd_queue();
    {
        let failed = get_actor_unchecked::<Probe>(&a);
        let session = failed.session.as_ref().unwrap();
        assert!(session.subscriptions.is_empty());
        assert_eq!(session.phase, Phase::Failed);
    }
    assert_eq!(
        engine.borrow().subscribed_custom_data(),
        std::slice::from_ref(&key)
    );
    clock.borrow_mut().advance_time(at("09:07:00"), true);
    engine
        .borrow_mut()
        .process_data(Data::Custom(event(bar(kind, at("09:07:00"), 99))));
    drain_data_cmd_queue();
    assert_eq!(get_actor_unchecked::<Probe>(&a).seen, rows);
    assert_eq!(get_actor_unchecked::<Probe>(&a).failures.len(), 1);
    assert_eq!(get_actor_unchecked::<Probe>(&peer).seen.len(), 6);
    get_actor_unchecked::<Probe>(&a).close_ctp_session();
    drain_data_cmd_queue();
    assert_eq!(
        get_actor_unchecked::<Probe>(&a)
            .session
            .as_ref()
            .unwrap()
            .phase,
        Phase::Failed
    );
    assert_eq!(
        engine.borrow().subscribed_custom_data(),
        std::slice::from_ref(&key)
    );
    get_actor_unchecked::<Probe>(&peer).unsubscribe_data(key, Some(client), None);
    drain_data_cmd_queue();
    assert!(engine.borrow().subscribed_custom_data().is_empty());
    Ok(())
}

#[test]
fn warmup_store_coverage_uses_only_contract_definitions_visible_at_the_request() -> Result<()> {
    use crate::history_source::{BarHistoryQuery, BarHistorySource};
    let req = history("1-MINUTE", "09:01:00", "09:01:00");
    let kind = req.bar_type;
    let mut definition = req.contract;
    definition.ts_init = at("09:02:00");
    let cal = Arc::new(TradingCalendar::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test_data/trading-calendar"),
    )?);
    let dir = tempfile::tempdir()?;
    let mut recorder = Recording::start(dir.path(), cal.clone())?;
    recorder.instruments(vec![definition.into()])?;
    let row = bar(kind, req.start, 101);
    recorder.bar(row)?;
    recorder.finish(true)?;
    let source = StoreHistory::new(dir.path().to_owned(), cal);
    let query = BarHistoryQuery {
        bar_type: kind,
        start: Some(req.start),
        end: req.end,
        limit: None,
        available_at: at("09:01:10"),
    };
    let partial = source.ctp_bars(query)?;
    assert_eq!(partial.bars, [row]);
    assert!(
        partial
            .incomplete
            .as_deref()
            .is_some_and(|r| r.contains("Missing visible recorded CTP contract"))
    );
    assert!(source.bars(query)?.incomplete.is_some());
    let visible = source.ctp_bars(BarHistoryQuery {
        available_at: at("09:02:00"),
        ..query
    })?;
    assert_eq!(visible.bars, [row]);
    assert!(visible.incomplete.is_none());
    Ok(())
}
