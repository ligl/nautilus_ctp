//! Replay raw CTP snapshots through BacktestEngine and drive session close with its clock.
use super::*;
use anyhow::Context;
use nautilus_backtest::{
    config::{BacktestEngineConfig, SimulatedVenueConfig},
    engine::BacktestEngine,
};
use nautilus_common::{msgbus, msgbus::switchboard::MessagingSwitchboard, timer::TimeEvent};
use nautilus_execution::models::fee::{FeeModelAny, MakerTakerFeeModel};
use nautilus_model::{
    enums::{AccountType, AggregationSource, BookType, OmsType},
    types::Money,
};
use std::cell::Cell;

const SNAPSHOT: &str = "CtpSessionSnapshot";

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    ts: UnixNanos,
    raw: Option<Value>,
}

impl HasTsInit for Snapshot {
    fn ts_init(&self) -> UnixNanos {
        self.ts
    }
}

impl CustomDataTrait for Snapshot {
    fn type_name(&self) -> &'static str {
        SNAPSHOT
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn ts_event(&self) -> UnixNanos {
        self.ts
    }

    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.raw)?)
    }

    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }

    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

#[derive(Debug)]
struct Aggregator {
    core: StrategyCore,
    candidate: Candidate,
    boundary_snapshots: Vec<Value>,
    received: Rc<Cell<usize>>,
    last_clock: Rc<Cell<Option<UnixNanos>>>,
    timers: Rc<RefCell<Vec<u64>>>,
    reconnect_stats: Rc<RefCell<Value>>,
}

impl Aggregator {
    fn apply_snapshot(&mut self, raw: &Value) -> Result<()> {
        ensure!(
            self.candidate.input(raw)?.is_empty(),
            "A snapshot arrived after an unprocessed close timer"
        );
        self.received.set(self.received.get() + 1);
        *self.reconnect_stats.borrow_mut() = self.candidate.reconnect_stats();
        Ok(())
    }
}

impl DataActor for Aggregator {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_data(DataType::new(SNAPSHOT, None, None), Some(client()), None);
        for deadline in self.candidate.deadlines() {
            self.clock().set_time_alert_ns(
                &format!("ctp-close-{deadline}"),
                deadline.into(),
                None,
                Some(false),
            )?;
        }
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let item = data
            .data
            .as_any()
            .downcast_ref::<Snapshot>()
            .context("Unexpected snapshot input")?;
        if let Some(raw) = &item.raw {
            // BacktestEngine dispatches equal-timestamp data before its timers.
            // This half-open policy publishes the ending bar before applying that data.
            if self.candidate.next_deadline() == Some(item.ts.as_u64()) {
                self.boundary_snapshots.push(raw.clone());
            } else {
                self.apply_snapshot(raw)?;
            }
        } else {
            self.last_clock.set(Some(item.ts));
        }
        Ok(())
    }

    fn on_time_event(&mut self, event: &TimeEvent) -> Result<()> {
        let ts = event.ts_event.as_u64();
        self.timers.borrow_mut().push(ts);
        for emission in self.candidate.advance(ts) {
            let endpoint = MessagingSwitchboard::data_engine_process_data();
            let context = CustomData::from_arc(Arc::new(BarContext(emission.context)));
            msgbus::send_data(endpoint, Data::Custom(context));
            msgbus::send_data(endpoint, Data::Bar(emission.bar));
        }
        for raw in std::mem::take(&mut self.boundary_snapshots) {
            self.apply_snapshot(&raw)?;
        }
        Ok(())
    }
}
nautilus_strategy!(Aggregator, {});

pub fn run(case: Value) -> Result<Value> {
    let candidate = Candidate::new(&case)?;
    let deadlines: Vec<_> = candidate.deadlines().collect();
    let snapshots = case["snapshots"]
        .as_array()
        .context("Missing raw snapshots")?;
    let mut data = Vec::with_capacity(snapshots.len() + 1);
    for raw in snapshots {
        data.push(Data::Custom(CustomData::from_arc(Arc::new(Snapshot {
            ts: model::input_time(raw)?.into(),
            raw: Some(raw.clone()),
        }))));
    }
    let end = case["finish_ns"].as_u64().context("Missing finish_ns")?;
    let clock_after_close = UnixNanos::from(end.checked_add(1).context("Invalid close time")?);
    // Advance the backtest clock beyond the final close without adding a market tick.
    data.push(Data::Custom(CustomData::from_arc(Arc::new(Snapshot {
        ts: clock_after_close,
        raw: None,
    }))));
    let input_count = snapshots.len();
    let state = Rc::new(State {
        case,
        replay: None,
        journal: None,
        handle: RefCell::new(None),
        observed: RefCell::new(vec![]),
        context_events: RefCell::new(vec![]),
        errors: RefCell::new(vec![]),
        subscription_trace: RefCell::new(vec![]),
        wall_receipts: RefCell::new(vec![]),
        reconnect_stats: RefCell::new(Value::Null),
        md_health_events: RefCell::new(vec![]),
    });
    let received = Rc::new(Cell::new(0));
    let last_clock = Rc::new(Cell::new(None));
    let timers = Rc::new(RefCell::new(vec![]));
    let reconnect_stats = Rc::new(RefCell::new(Value::Null));
    let mut engine = BacktestEngine::new(BacktestEngineConfig::default())?;
    engine.add_venue(
        SimulatedVenueConfig::builder()
            .venue(model::instrument().venue)
            .oms_type(OmsType::Netting)
            .account_type(AccountType::Margin)
            .book_type(BookType::L1_MBP)
            .starting_balances(vec![Money::from("1000000 CNY")])
            .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
            .build()?,
    )?;
    engine.add_instrument(&probe_instrument()?)?;
    engine.add_data(data, Some(client()), true, true)?;
    engine.add_strategy(Consumer {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Session-001".into()),
            ..Default::default()
        }),
        state: state.clone(),
        contexts: BTreeMap::new(),
    })?;
    engine.add_strategy(Aggregator {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Aggregate-002".into()),
            ..Default::default()
        }),
        candidate,
        boundary_snapshots: Vec::new(),
        received: received.clone(),
        last_clock: last_clock.clone(),
        timers: timers.clone(),
        reconnect_stats: reconnect_stats.clone(),
    })?;
    engine.run(None, None, None, false)?;
    let actual = state.observed.borrow();
    let contexts = state.context_events.borrow();
    let bar_type = model::bar_type(&state.case, AggregationSource::External)?;
    let cache = engine.kernel().cache();
    let cached = cache.borrow();
    let mut assertions = json!({
        "all_snapshots_replayed": received.get()==input_count,
        "finished_without_market_tick": last_clock.get()==Some(clock_after_close),
        "engine_clock_ran_every_deadline": *timers.borrow()==deadlines,
        "strategy_matches_golden":json!(*actual)==state.case["expected"],
        "consumer_policy_matches_golden":json!(contexts.iter().map(model::context_policy).collect::<Vec<_>>())==state.case["expected_contexts"],
        "all_contexts_received":contexts.len()==actual.len(),
        "no_consumer_errors":state.errors.borrow().is_empty(),
        "cache_count":cached.bar_count(&bar_type)==actual.len(),
        "cache_last_bar":cached.bar(&bar_type).map(|bar|bar.ts_event.as_u64())==actual.last().and_then(|bar|bar["ts_event"].as_u64()),
    });
    if let Some(expected) = state.case.get("expected_reconnect_stats") {
        assertions["reconnect_stats_match_golden"] = json!(*reconnect_stats.borrow() == *expected);
    }
    drop(cached);
    engine.dispose();
    Ok(json!({
        "process_id":std::process::id(),"observed":*actual,"context_events":*contexts,
        "timer_events":*timers.borrow(),"assertions":assertions,"reconnect_stats":*reconnect_stats.borrow(),
        "matched":assertions.as_object().unwrap().values().all(|v|v==true),
    }))
}
