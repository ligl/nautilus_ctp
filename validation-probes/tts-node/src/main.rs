//! LiveNode lifecycle and captured CTP read-only replay evidence.
mod account_flatten;
#[path = "../../semantic-probe/src/file_cache.rs"]
mod file_cache;
mod read_only;

use std::{
    any::Any,
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    cache::CacheView,
    clients::{DataClient, ExecutionClient},
    clock::Clock,
    enums::Environment,
    factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
    messages::data::SubscribeQuotes,
    messages::execution::{
        BatchCancelOrders, CancelAllOrders, CancelOrder, ModifyOrder, QueryAccount, QueryOrder,
        SubmitOrder, SubmitOrderList,
    },
};
use nautilus_core::{Params, UnixNanos};
use nautilus_ctp_tts_probe::FrontSession;
use nautilus_live::{config::LiveNodeConfig, node::NodeState};
use nautilus_model::{
    accounts::AccountAny,
    enums::OmsType,
    identifiers::{AccountId, ClientId, InstrumentId, TraderId, Venue},
    reports::ExecutionMassStatus,
    types::{AccountBalance, MarginBalance},
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Fixture,
    FixtureExecFailure,
    TtsFronts,
    ReadOnly,
}

struct Link {
    mode: Mode,
    session: RefCell<Option<FrontSession>>,
    journal: RefCell<Vec<Value>>,
    md_connected: Cell<bool>,
    td_connected: Cell<bool>,
    replay: Option<Rc<read_only::Replay>>,
    flatten_dispatch: Option<Rc<RefCell<account_flatten::Dispatch>>>,
    strategy_bridge: Option<Rc<read_only::strategy_bridge::Bridge>>,
}
impl Link {
    fn record(&self, domain: &str, kind: &str) {
        self.journal
            .borrow_mut()
            .push(json!({"domain":domain,"kind":kind}));
    }
    async fn connect(&self, domain: &'static str) -> Result<()> {
        self.record(domain, "connect_requested");
        if self.mode == Mode::FixtureExecFailure && domain == "Trader" {
            self.record(domain, "initialization_failed_injected");
            bail!("Injected Trader initialization failure");
        }
        if self.mode == Mode::TtsFronts {
            {
                let mut session = self.session.borrow_mut();
                let session = session
                    .as_mut()
                    .expect("native session owned until disposal");
                if domain == "MD" {
                    session.init_md()?;
                } else {
                    session.init_trader()?;
                }
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = self.session.borrow().as_ref().unwrap().poll()?;
                    if let Some(event) = event {
                        let connected =
                            event["domain"] == domain && event["kind"] == "front_connected";
                        let disconnected = event["kind"] == "front_disconnected";
                        let error = event["error_id"].as_i64().is_some_and(|code| code != 0);
                        self.journal
                            .borrow_mut()
                            .push(json!({"source":"native_sdk","callback":event}));
                        ensure!(
                            !disconnected && !error,
                            "Native connection failed; recovery required"
                        );
                        if connected {
                            break;
                        }
                    } else {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
        }
        if domain == "MD" {
            self.md_connected.set(true);
        } else {
            self.td_connected.set(true);
        }
        self.record(domain, "connected");
        Ok(())
    }
    fn disconnect(&self, domain: &str) {
        self.record(domain, "disconnect_requested");
        if let Some(session) = self.session.borrow_mut().as_mut() {
            let released = if domain == "MD" {
                session.close_md()
            } else {
                session.close_trader()
            };
            if released {
                self.record(domain, "native_api_released");
            }
        }
        if domain == "MD" {
            self.md_connected.set(false);
        } else {
            self.td_connected.set(false);
        }
        self.record(domain, "disconnected");
    }
    fn count(&self, domain: &str, kind: &str) -> usize {
        self.journal
            .borrow()
            .iter()
            .filter(|e| e["domain"] == domain && e["kind"] == kind)
            .count()
    }
}

#[derive(Debug)]
struct Config;
impl ClientConfig for Config {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
struct Factory(Rc<Link>);
// Debug excludes native handles and callback records.
impl std::fmt::Debug for Factory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CtpNodeProbeFactory")
    }
}
struct Md {
    link: Rc<Link>,
    stopped: bool,
}
struct Trader {
    link: Rc<Link>,
    cache: CacheView,
    stopped: bool,
}

impl DataClientFactory for Factory {
    fn create(
        &self,
        _: &str,
        config: &dyn ClientConfig,
        _: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        ensure!(config.as_any().is::<Config>(), "Unexpected data config");
        self.0.record("MD", "created");
        Ok(Box::new(Md {
            link: self.0.clone(),
            stopped: false,
        }))
    }
    fn name(&self) -> &str {
        "CTP-NODE-PROBE-MD"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}
impl ExecutionClientFactory for Factory {
    fn create(
        &self,
        _: TraderId,
        _: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn ExecutionClient>> {
        ensure!(
            config.as_any().is::<Config>(),
            "Unexpected execution config"
        );
        self.0.record("Trader", "created");
        Ok(Box::new(Trader {
            link: self.0.clone(),
            cache,
            stopped: false,
        }))
    }
    fn name(&self) -> &str {
        "CTP-NODE-PROBE-TRADER"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}

#[async_trait(?Send)]
impl DataClient for Md {
    fn client_id(&self) -> ClientId {
        ClientId::from("CTP-PROBE-MD")
    }
    fn venue(&self) -> Option<Venue> {
        self.link.replay.as_ref().map(|r| r.instrument.id.venue)
    }
    fn start(&mut self) -> Result<()> {
        self.link.record("MD", "started");
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        if !self.stopped {
            self.link.record("MD", "stopped");
            self.stopped = true;
        }
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        bail!("Create a new isolated run instead of resetting this probe")
    }
    fn dispose(&mut self) -> Result<()> {
        self.link.record("MD", "disposed");
        Ok(())
    }
    fn is_connected(&self) -> bool {
        self.link.md_connected.get()
    }
    fn is_disconnected(&self) -> bool {
        !self.is_connected()
    }
    async fn connect(&mut self) -> Result<()> {
        if let Some(replay) = &self.link.replay {
            replay.publish_instrument()?;
        }
        self.link.connect("MD").await
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.link.disconnect("MD");
        Ok(())
    }
    fn subscribe_quotes(&mut self, cmd: SubscribeQuotes) -> Result<()> {
        let replay = self
            .link
            .replay
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No quote source"))?;
        ensure!(
            cmd.instrument_ids == [replay.instrument.id],
            "Unexpected replay quote subscription"
        );
        self.link.record("MD", "quote_subscribed");
        replay.publish_quotes()
    }
}

macro_rules! reject_command {
    ($name:ident, $ty:ty) => {
        fn $name(&self, _: $ty) -> Result<()> {
            bail!("Read-only node probe: {} is unsupported", stringify!($name))
        }
    };
}
#[async_trait(?Send)]
impl ExecutionClient for Trader {
    fn client_id(&self) -> ClientId {
        ClientId::from("CTP-PROBE-TRADER")
    }
    fn account_id(&self) -> AccountId {
        self.link
            .replay
            .as_ref()
            .map_or_else(|| AccountId::from("CTP-PROBE-A"), |r| r.account.account_id)
    }
    fn venue(&self) -> Venue {
        self.link
            .replay
            .as_ref()
            .map_or_else(|| Venue::from("CTP"), |r| r.instrument.id.venue)
    }
    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }
    fn is_connected(&self) -> bool {
        self.link.td_connected.get()
    }
    fn get_account(&self) -> Option<AccountAny> {
        self.link.replay.as_ref()?;
        self.cache.borrow().account_owned(&self.account_id())
    }
    fn retain_unresolved_submissions(&self) -> bool {
        true
    }
    fn requires_authoritative_fills(&self) -> bool {
        true
    }
    fn provides_bulk_position_coverage(&self, _: InstrumentId) -> bool {
        false
    }
    fn generate_account_state(
        &self,
        _: Vec<AccountBalance>,
        _: Vec<MarginBalance>,
        _: bool,
        _: UnixNanos,
        _: Option<Params>,
    ) -> Result<()> {
        bail!("Account projection not implemented; no balances fabricated")
    }
    fn start(&mut self) -> Result<()> {
        self.link.record("Trader", "started");
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        if !self.stopped {
            self.link.record("Trader", "stopped");
            self.stopped = true;
        }
        Ok(())
    }
    fn dispose(&mut self) -> Result<()> {
        self.link.record("Trader", "disposed");
        Ok(())
    }
    async fn connect(&mut self) -> Result<()> {
        if let Some(replay) = &self.link.replay {
            replay.publish_account();
        }
        self.link.connect("Trader").await
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.link.disconnect("Trader");
        Ok(())
    }
    async fn generate_mass_status(&self, _: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
        self.link.record("Trader", "mass_status_requested");
        if let Some(replay) = &self.link.replay {
            if let Some(result) = &replay.execution_mass {
                return match result {
                    Ok(mass) => {
                        self.link.record("Trader", "captured_mass_report_generated");
                        Ok(Some(mass.clone()))
                    }
                    Err(reason) => {
                        self.link.record("Trader", "captured_mass_report_rejected");
                        bail!("RECOVERY_REQUIRED: {reason}")
                    }
                };
            }
            replay.require_complete_empty_queries()?;
            self.link.record("Trader", "empty_mass_report_generated");
            return Ok(Some(ExecutionMassStatus::new(
                self.client_id(),
                self.account_id(),
                self.venue(),
                replay.account.ts_init,
                None,
            )));
        }
        bail!("RECOVERY_REQUIRED: Trader login, account and query coverage not established")
    }
    fn submit_order(&self, command: SubmitOrder) -> Result<()> {
        if let Some(transport) = self
            .link
            .replay
            .as_ref()
            .and_then(|replay| replay.instrument_probe.as_ref())
        {
            return transport.submit(command, self.account_id());
        }
        if let Some(transport) = self
            .link
            .replay
            .as_ref()
            .and_then(|replay| replay.ownership.as_ref())
        {
            return transport.submit(command, self.account_id());
        }
        if let Some(dispatch) = &self.link.flatten_dispatch {
            return dispatch.borrow_mut().accept(command);
        }
        if let Some(bridge) = &self.link.strategy_bridge {
            return bridge.submit(command, self.account_id());
        }
        self.link
            .journal
            .borrow_mut()
            .push(json!({"domain":"Trader","kind":"submit_rejected",
            "order":{"client_order_id":command.client_order_id,"position_id":command.position_id,
                "instrument_id":command.instrument_id,"strategy_id":command.strategy_id,
                "order_type":command.order_init.order_type,"side":command.order_init.order_side,
                "quantity":command.order_init.quantity,"reduce_only":command.order_init.reduce_only,
                "tags":command.order_init.tags}}));
        bail!("RECOVERY_REQUIRED: submissions disabled")
    }
    reject_command!(submit_order_list, SubmitOrderList);
    reject_command!(modify_order, ModifyOrder);
    fn cancel_order(&self, command: CancelOrder) -> Result<()> {
        let bridge = self
            .link
            .strategy_bridge
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No enabled order transport"))?;
        bridge.cancel(command)
    }
    reject_command!(cancel_all_orders, CancelAllOrders);
    reject_command!(batch_cancel_orders, BatchCancelOrders);
    reject_command!(query_account, QueryAccount);
    reject_command!(query_order, QueryOrder);
}

async fn run(mode: Mode, profile: Option<&str>, label: &str) -> Result<Value> {
    let session = profile.map(FrontSession::open).transpose()?;
    let native_run_dir = session.as_ref().map(|s| s.run_dir.clone());
    let link = Rc::new(Link {
        mode,
        session: RefCell::new(session),
        journal: RefCell::new(Vec::new()),
        md_connected: Cell::new(false),
        td_connected: Cell::new(false),
        replay: None,
        strategy_bridge: None,
        flatten_dispatch: None,
    });
    let mut config = LiveNodeConfig {
        trader_id: TraderId::from("CTP-PROBE-001"),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(7),
        timeout_reconciliation: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    // Only the explicitly synthetic lifecycle fixture skips reconciliation; TTS must fail closed.
    config.exec_engine.reconciliation = mode != Mode::Fixture;
    // from_config sets the short bounded test deadlines without changing upstream defaults.
    let node = nautilus_live::builder::LiveNodeBuilder::from_config(config)?;
    let mut node = node
        .with_name(label)
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .build()?;
    ensure!(
        link.count("MD", "created") == 1 && link.count("Trader", "created") == 1,
        "Factories must create each client once"
    );
    let started = tokio::time::timeout(Duration::from_secs(10), node.start()).await?;
    let start_error = started.as_ref().err().map(|e| format!("{e:#}"));
    let running_after_start = node.is_running();
    if running_after_start {
        node.stop().await?;
    }
    let stopped = node.state();
    node.dispose();
    drop(node);
    // Actual disconnect is driven by LiveNode; this fallback is Drop-only lifetime cleanup.
    drop(link.session.borrow_mut().take());
    ensure!(
        !link.md_connected.get() && !link.td_connected.get(),
        "LiveNode left a connection active"
    );
    ensure!(
        stopped == NodeState::Stopped,
        "Expected STOPPED after teardown, got {stopped:?}"
    );
    for domain in ["MD", "Trader"] {
        ensure!(
            link.count(domain, "connect_requested") == 1,
            "Expected one {domain} connect attempt"
        );
        ensure!(
            link.count(domain, "disconnect_requested") == 1,
            "Expected one {domain} disconnect attempt"
        );
    }
    if mode == Mode::Fixture {
        ensure!(
            started.is_ok() && running_after_start,
            "Lifecycle fixture did not run: {start_error:?}"
        );
    } else {
        ensure!(
            started.is_err() && !running_after_start,
            "Incomplete initialization entered RUNNING"
        );
    }
    if mode == Mode::FixtureExecFailure {
        ensure!(
            link.count("MD", "connected") == 1 && link.count("Trader", "connected") == 0,
            "Failure fixture must fail after MD connection and before Trader connection"
        );
        ensure!(
            link.count("Trader", "initialization_failed_injected") == 1,
            "Failure must come from the intended injection"
        );
    }
    if mode == Mode::TtsFronts {
        ensure!(
            link.count("MD", "connected") == 1 && link.count("Trader", "connected") == 1,
            "Both real SDK fronts must connect"
        );
        ensure!(
            link.count("Trader", "mass_status_requested") == 1,
            "Startup must request reconciliation"
        );
        for domain in ["MD", "Trader"] {
            ensure!(
                link.count(domain, "native_api_released") == 1,
                "Native release missing"
            );
        }
        ensure!(
            start_error
                .as_deref()
                .unwrap_or_default()
                .contains("RECOVERY_REQUIRED"),
            "Startup failed for an unrelated reason"
        );
    }
    Ok(
        json!({"label":label,"mode":format!("{mode:?}"),"assertions":"PASS", "start_error":start_error,
        "running_after_start":running_after_start,"final_state":format!("{stopped:?}"),
        "reconciliation_enabled":mode != Mode::Fixture,"business_ready":false,
        "order_transport_implemented":false,"native_run_dir":native_run_dir,
        "ctp_business_compatibility":"UNVERIFIED","events":link.journal.borrow().clone()}),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    use read_only::strategy_bridge::crash::CrashMode;
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [command, socket, capture, directory, request, action] = args.as_slice()
        && command == "--localctp-flatten-socket"
    {
        return account_flatten::flatten_socket(
            std::path::Path::new(socket),
            std::path::Path::new(capture),
            std::path::Path::new(directory),
            request,
            action,
        )
        .await;
    }
    if let [
        command,
        probe,
        library,
        hash,
        csv,
        directory,
        request_id,
        mode,
    ] = args.as_slice()
        && command == "--localctp-flatten-all"
    {
        return account_flatten::flatten_all(
            probe,
            library,
            hash,
            csv,
            std::path::Path::new(directory),
            request_id,
            mode,
        )
        .await;
    }
    if let [mode, capture, variant, output] = args.as_slice()
        && mode == "--localctp-flatten-observe"
    {
        return read_only::execution::flatten::run(capture, variant, std::path::Path::new(output))
            .await;
    }
    if let [mode, capture, output] = args.as_slice()
        && mode == "--localctp-rollover-replay"
    {
        return read_only::execution::localctp::run(capture, std::path::Path::new(output));
    }
    if let [mode, capture, stage, work] = args.as_slice()
        && mode == "--localctp-rollover-worker"
    {
        return read_only::execution::localctp::worker(capture, std::path::Path::new(work), stage)
            .await;
    }
    if let [command, source, market, mode, output] = args.as_slice()
        && command == "--tts-partial-close-replay"
    {
        return read_only::execution::partial::run(
            source,
            market,
            std::path::Path::new(output),
            mode,
        );
    }
    if let [command, source, market, mode, stage, work] = args.as_slice()
        && command == "--tts-partial-close-worker"
    {
        return read_only::execution::partial::worker(
            source,
            market,
            std::path::Path::new(work),
            mode,
            stage,
        )
        .await;
    }
    if let [mode, probe, profile, market, output] = args.as_slice()
        && matches!(
            mode.as_str(),
            "--tts-native-crash-recovery" | "--tts-native-cold-takeover" | "--tts-native-cold-fill"
        )
    {
        return read_only::strategy_bridge::crash::run(
            probe,
            profile,
            market,
            std::path::Path::new(output),
            match mode.as_str() {
                "--tts-native-cold-fill" => CrashMode::ColdFilled,
                "--tts-native-cold-takeover" => CrashMode::ColdWorking,
                _ => CrashMode::Controller,
            },
        );
    }
    if let [mode, probe, profile, market, directory] = args.as_slice()
        && mode == "--tts-native-cold-core-restore"
    {
        return read_only::strategy_bridge::crash::restore(
            market,
            std::path::Path::new(directory),
            Some((probe, profile)),
        )
        .await;
    }
    if let [mode, source, directory] = args.as_slice()
        && mode == "--tts-native-minimal-identity-prepare"
    {
        return read_only::strategy_bridge::crash::prepare_minimal(
            std::path::Path::new(source), std::path::Path::new(directory),
        );
    }
    if let [mode, market, directory] = args.as_slice()
        && mode == "--tts-native-minimal-identity-restore"
    {
        return read_only::strategy_bridge::crash::restore_minimal(
            market, std::path::Path::new(directory),
        ).await;
    }
    if let [mode, market, directory] = args.as_slice()
        && mode == "--tts-native-crash-core-restore"
    {
        return read_only::strategy_bridge::crash::restore(
            market,
            std::path::Path::new(directory),
            None,
        )
        .await;
    }
    if let [mode, market, directory] = args.as_slice()
        && mode == "--tts-native-filled-core-recheck"
    {
        return read_only::strategy_bridge::crash::recheck_filled(
            market,
            std::path::Path::new(directory),
        )
        .await;
    }
    if let [mode, probe, profile, market, output] = args.as_slice()
        && mode == "--tts-strategy-bridge"
    {
        return read_only::strategy_bridge::run(probe, profile, market, output, None).await;
    }
    if let [mode, probe, profile, market, directory] = args.as_slice()
        && mode == "--tts-ownership-bridge"
    {
        return read_only::strategy_bridge::ownership::run(
            probe,
            profile,
            market,
            std::path::Path::new(directory),
            None,
        )
        .await;
    }
    if let [mode, probe, profile, local, market, directory] = args.as_slice()
        && mode == "--simnow-ownership-bridge"
    {
        return read_only::strategy_bridge::ownership::run(
            probe,
            profile,
            market,
            std::path::Path::new(directory),
            Some(local),
        )
        .await;
    }
    if let [mode, market, observation, directory] = args.as_slice()
        && mode == "--tts-ownership-restore"
    {
        return read_only::strategy_bridge::ownership::restore(
            market,
            observation,
            std::path::Path::new(directory),
        )
        .await;
    }
    if let [mode, probe, profile, local, market, output] = args.as_slice()
        && mode == "--simnow-strategy-bridge"
    {
        return read_only::strategy_bridge::run(probe, profile, market, output, Some(local)).await;
    }
    if let [mode, execution, fees, output] = args.as_slice()
        && mode == "--tts-finite-recovery"
    {
        return read_only::execution::finite::run(execution, fees, output).await;
    }
    if let [mode, execution, fees, directory, stage] = args.as_slice()
        && mode == "--tts-dual-fill-worker"
    {
        return read_only::execution::online::dual_store::worker(
            execution,
            fees,
            std::path::Path::new(directory),
            stage,
        )
        .await;
    }
    if let [mode, execution, fees, output] = args.as_slice()
        && mode == "--tts-dual-fill-replay"
    {
        return read_only::execution::online::dual_store::run(
            execution,
            fees,
            std::path::Path::new(output),
        );
    }
    if let [mode, execution, fees, directory, stage] = args.as_slice()
        && mode == "--tts-online-fill-worker"
    {
        return read_only::execution::online::worker(
            execution,
            fees,
            std::path::Path::new(directory),
            stage,
        )
        .await;
    }
    if let [mode, execution, fees, output] = args.as_slice()
        && mode == "--tts-online-fill-replay"
    {
        return read_only::execution::online::run(execution, fees, std::path::Path::new(output));
    }
    if let [mode, directory, input, crash] = args.as_slice()
        && mode == "--tts-fill-journal-worker"
    {
        return read_only::execution::race::fill::journal::worker(
            std::path::Path::new(directory),
            std::path::Path::new(input),
            crash,
        );
    }
    if args.len() == 7 && args[0] == "--tts-project-fill-journal" {
        return read_only::execution::race::fill::journal::project(
            std::path::Path::new(&args[1]),
            &args[2..6],
            &args[6],
        )
        .await;
    }
    if args.len() == 6 && args[0] == "--tts-fill-journal-replay" {
        return read_only::execution::race::fill::journal::run(
            &args[1..5],
            std::path::Path::new(&args[5]),
        );
    }
    if let [mode, directory, output] = args.as_slice()
        && mode == "--localctp-ownership-replay"
    {
        return read_only::execution::ownership::run(directory, std::path::Path::new(output));
    }
    if let [mode, opening, closing, output] = args.as_slice()
        && mode == "--tts-rollover-replay"
    {
        return read_only::execution::localctp::normalized::run(
            opening,
            closing,
            std::path::Path::new(output),
        );
    }
    if let [mode, opening, closing, stage, work] = args.as_slice()
        && mode == "--tts-rollover-worker"
    {
        return read_only::execution::localctp::normalized::worker(
            opening,
            closing,
            stage,
            std::path::Path::new(work),
        )
        .await;
    }
    if let [mode, directory, stage, work] = args.as_slice()
        && mode == "--localctp-ownership-worker"
    {
        return read_only::execution::ownership::worker(
            directory,
            stage,
            std::path::Path::new(work),
        )
        .await;
    }
    if let [mode, directory, symbol, output] = args.as_slice()
        && mode == "--read-only-replay"
    {
        return read_only::run(directory, symbol, output).await;
    }
    if let [mode, tts, simnow, local, output] = args.as_slice()
        && mode == "--ctp-instrument-order-replay"
    {
        return read_only::instrument_probe::run(tts, simnow, local, output).await;
    }
    if let [mode, execution, fees, local, output] = args.as_slice()
        && mode == "--ctp-recovery-fault-replay"
    {
        return read_only::execution::race::reconnect::run(execution, fees, local, output).await;
    }
    if let [mode, execution, fees, output] = args.as_slice()
        && mode == "--tts-query-race-replay"
    {
        return read_only::execution::race::run(execution, fees, output).await;
    }
    if let [mode, execution, fees, baseline, output] = args.as_slice()
        && mode == "--tts-native-query-retry-replay"
    {
        return read_only::execution::race::run_native(execution, fees, baseline, output).await;
    }
    if let [mode, execution, fees, previous, opening, output] = args.as_slice()
        && mode == "--tts-fill-query-retry-replay"
    {
        return read_only::execution::race::fill::run(execution, fees, previous, opening, output)
            .await;
    }
    if let [mode, execution, fees, output] = args.as_slice()
        && matches!(
            mode.as_str(),
            "--tts-execution-replay" | "--tts-working-close-replay"
        )
    {
        return read_only::execution::run(
            execution,
            fees,
            output,
            mode == "--tts-working-close-replay",
        )
        .await;
    }
    ensure!(
        args.len() == 2 && matches!(args[0].as_str(), "--lifecycle" | "--tts-fronts"),
        "Usage: nautilus-ctp-tts-node --lifecycle <output.json> | --tts-fronts <profile.toml> | --read-only-replay <capture-dir> <symbol> <output.json> | <--tts-execution-replay|--tts-working-close-replay|--tts-query-race-replay> <execution-dir> <fee-dir> <output.json> | <--tts-online-fill-replay|--tts-dual-fill-replay> <execution-dir> <fee-dir> <output.json> | --tts-finite-recovery <execution-dir> <fee-dir> <output.json> | --tts-strategy-bridge <probe> <profile> <capture-dir> <output.json> | <--tts-native-crash-recovery|--tts-native-cold-takeover|--tts-native-cold-fill> <probe> <profile> <capture-dir> <output.json> | --simnow-strategy-bridge <probe> <profile> <local> <capture-dir> <output.json> | --localctp-flatten-all <probe> <library> <sha256> <csv> <job-dir> <request-id> <success|reject|lost-reply|empty> | --localctp-flatten-socket <socket> <capture-dir> <job-dir> <request-id> <start|resume> | --localctp-flatten-observe <capture-dir> <generic|split|generic-no-quote> <output.json> | <--localctp-rollover-replay|--localctp-ownership-replay> <capture-dir> <output.json> | --tts-rollover-replay <opening-dir> <closing-dir> <output.json> | --tts-partial-close-replay <capture-dir> <market-dir> <control|native> <output.json> | --tts-native-query-retry-replay <execution-dir> <fee-dir> <baseline-dir> <output.json> | --ctp-recovery-fault-replay <execution-dir> <fee-dir> <localctp-dir> <output.json> | --ctp-instrument-order-replay <tts-dir> <simnow-dir> <localctp-dir> <output.json> | <--tts-fill-query-retry-replay|--tts-fill-journal-replay> <execution-dir> <fee-dir> <previous-dir> <opening-baseline-dir> <output.json>"
    );
    let (output, results) = if args[0] == "--lifecycle" {
        let mut results = Vec::new();
        results.push(run(Mode::Fixture, None, "Lifecycle-A").await?);
        results.push(run(Mode::Fixture, None, "Lifecycle-B").await?);
        results.push(run(Mode::FixtureExecFailure, None, "Lifecycle-Failure").await?);
        (PathBuf::from(&args[1]), results)
    } else {
        let result = run(Mode::TtsFronts, Some(&args[1]), "TTS-Fronts").await?;
        let dir = PathBuf::from(
            result["native_run_dir"]
                .as_str()
                .expect("native run directory"),
        );
        (dir.join("node-result.json"), vec![result])
    };
    std::fs::write(
        &output,
        serde_json::to_vec_pretty(&json!({"results":results}))?,
    )?;
    println!("Assertions passed; evidence: {}", output.display());
    Ok(())
}
