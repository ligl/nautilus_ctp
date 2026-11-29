//! CTP partial-bar state through real LiveNode save_state/load_state lifecycle hooks.
use crate::{case, model, read};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use nautilus_common::{actor::DataActor, cache::CacheConfig, enums::Environment};
use nautilus_infrastructure::redis::cache::RedisCacheConfig;
use nautilus_live::{
    builder::LiveNodeBuilder,
    config::LiveNodeConfig,
    node::{NodeRunMode, NodeState},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{StrategyConfig, StrategyCore},
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    fmt,
    path::Path,
    rc::Rc,
    time::Duration,
};
struct State {
    case: Value,
    phase: String,
    agg: RefCell<Option<model::Candidate>>,
    cursor: Cell<usize>,
    loads: Cell<u32>,
    saves: Cell<u32>,
    loaded: RefCell<Option<Value>>,
    saved: RefCell<Option<Value>>,
    emitted: RefCell<Vec<Value>>,
}
impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CtpBarHookState")
    }
}
#[derive(Debug)]
struct Stateful {
    core: StrategyCore,
    state: Rc<State>,
}
impl DataActor for Stateful {
    fn on_load(&mut self, state: IndexMap<String, Vec<u8>>) -> Result<()> {
        let v: Value = serde_json::from_slice(
            state
                .get("ctp_bar_checkpoint")
                .context("HOOK_CHECKPOINT_MISSING")?,
        )?;
        ensure!(v["schema"] == 1, "HOOK_CHECKPOINT_VERSION");
        let cursor = v["cursor"].as_u64().context("HOOK_CURSOR")? as usize;
        ensure!(
            cursor <= self.state.case["snapshots"].as_array().unwrap().len(),
            "HOOK_CURSOR"
        );
        let agg = model::Candidate::restore(&self.state.case, &v["model"])?;
        *self.state.agg.borrow_mut() = Some(agg);
        self.state.cursor.set(cursor);
        self.state.loads.set(self.state.loads.get() + 1);
        *self.state.loaded.borrow_mut() = Some(v);
        Ok(())
    }
    fn on_save(&self) -> Result<IndexMap<String, Vec<u8>>> {
        let v = json!({"schema":1,"cursor":self.state.cursor.get(),"model":self.state.agg.borrow().as_ref().context("HOOK_STATE_MISSING")?.checkpoint()});
        self.state.saves.set(self.state.saves.get() + 1);
        *self.state.saved.borrow_mut() = Some(v.clone());
        Ok(IndexMap::from([(
            "ctp_bar_checkpoint".into(),
            serde_json::to_vec(&v)?,
        )]))
    }
    fn on_start(&mut self) -> Result<()> {
        let source = self.state.phase == "auto_source";
        if source {
            *self.state.agg.borrow_mut() = Some(model::Candidate::new(&self.state.case)?);
        } else {
            ensure!(self.state.loads.get() == 1, "HOOK_LOAD_REQUIRED");
        }
        let input = self.state.case["snapshots"].as_array().unwrap();
        let end = if source { 5 } else { input.len() };
        let start = self.state.cursor.get();
        let mut model = self.state.agg.borrow_mut();
        let agg = model.as_mut().context("HOOK_AGGREGATOR")?;
        for (index, raw) in input.iter().enumerate().take(end).skip(start) {
            self.state
                .emitted
                .borrow_mut()
                .extend(agg.snapshot(raw)?.iter().map(model::canonical_emission));
            self.state.cursor.set(index + 1);
        }
        if !source {
            self.state.emitted.borrow_mut().extend(
                agg.advance(self.state.case["finish_ns"].as_u64().unwrap())
                    .iter()
                    .map(model::canonical_emission),
            );
        }
        Ok(())
    }
}
nautilus_strategy!(Stateful, {});
pub async fn run(root: &Path, phase: &str) -> Result<Value> {
    let state = Rc::new(State {
        case: case(root, "two_trading_days")?,
        phase: phase.into(),
        agg: RefCell::new(None),
        cursor: Cell::new(0),
        loads: Cell::new(0),
        saves: Cell::new(0),
        loaded: RefCell::new(None),
        saved: RefCell::new(None),
        emitted: RefCell::new(vec![]),
    });
    let mut cfg = LiveNodeConfig {
        trader_id: "CTPHOOK-001".into(),
        environment: Environment::Sandbox,
        load_state: phase != "auto_source",
        save_state: true,
        cache: Some(CacheConfig {
            use_trader_prefix: true,
            use_instance_id: false,
            buffer_interval_ms: Some(0),
            ..Default::default()
        }),
        delay_post_stop: Duration::ZERO,
        ..Default::default()
    };
    cfg.exec_engine.reconciliation = false;
    cfg.exec_engine.load_cache = false;
    let server = read(root.join("redis.json"))?;
    let db = RedisCacheConfig {
        host: Some("127.0.0.1".into()),
        port: Some(server["port"].as_u64().unwrap() as u16),
        number_of_retries: 0,
        ..Default::default()
    };
    let mut node = LiveNodeBuilder::from_config(cfg)?
        .with_name(phase)
        .with_cache_database_factory(Box::new(db))
        .build()?;
    node.add_strategy(Stateful {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("CtpState-001".into()),
            ..Default::default()
        }),
        state: state.clone(),
    })?;
    let handle = node.handle();
    let wait_until_running = async {
        while !handle.is_running() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let run = node.run_with_mode(NodeRunMode::Hosted);
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => (result, false),
            () = wait_until_running => {
                handle.stop();
                (run.await, true)
            }
        }
    })
    .await;
    let stopped = node.state() == NodeState::Stopped;
    node.dispose();
    let (result, reached_running) = result?;
    let source = phase == "auto_source";
    let again = phase == "auto_again";
    let emitted = state.emitted.borrow().clone();
    let previous_phase = if again { "auto_resume" } else { "auto_source" };
    let loaded_from_previous = if source {
        state.loaded.borrow().is_none()
    } else {
        let previous = read(root.join(format!("{previous_phase}.json")))?;
        state.loaded.borrow().as_ref() == previous.get("saved")
    };
    let assertions = json!({"node_completed":result.is_ok(),"stopped_after_running":reached_running&&stopped,
        "save_hook_once":state.saves.get()==1,
        "load_hook_expected":state.loads.get()==if source{0}else{1},
        "loaded_from_previous_save":loaded_from_previous,
        "emissions_match":if source||again{emitted.is_empty()}else{json!(emitted)==state.case["expected"]},
        "cursor_match":state.cursor.get()==if source{5}else{state.case["snapshots"].as_array().unwrap().len()}});
    Ok(
        json!({"assertions":assertions,"matched":assertions.as_object().unwrap().values().all(|v|v==true),
        "phase":phase,"loaded":state.loaded.borrow().clone(),"saved":state.saved.borrow().clone(),"emitted":emitted,"run_error":result.err().map(|e|format!("{e:#}"))}),
    )
}
