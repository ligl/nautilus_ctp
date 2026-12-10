//! Nautilus execution client and Trader session lifecycle.

mod account;
mod reconciliation;
mod session;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    cache::CacheView,
    clients::ExecutionClient,
    live::runner::{get_exec_event_sender, try_get_exec_event_sender},
    messages::execution::{
        BatchCancelOrders, CancelAllOrders, CancelOrder, ModifyOrder, QueryAccount, QueryOrder,
        SubmitOrder, SubmitOrderList, GenerateOrderStatusReport, GenerateOrderStatusReports,
        GenerateFillReports, GeneratePositionStatusReports,
    },
};
use nautilus_core::{Params, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::{execution::emitter::ExecutionEventEmitter, task::TaskGroup};
use nautilus_model::{
    accounts::AccountAny,
    enums::{AccountType, OmsType},
    identifiers::{AccountId, ClientId, TraderId, Venue},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance},
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    common::reconnect::FrontStatus,
    config::CtpExecutionClientConfig,
    ctp_api::{NativeFrontSlot, TraderHealth},
};

use session::{CoverageRequest, TraderWorker, WorkerRequest};

pub(crate) struct CtpExecutionClient {
    client_id: ClientId,
    trader_id: TraderId,
    config: CtpExecutionClientConfig,
    cache: CacheView,
    emitter: ExecutionEventEmitter,
    generation: Arc<AtomicU64>,
    health: Arc<Mutex<Option<TraderHealth>>>,
    account_status: Arc<Mutex<Option<FrontStatus>>>,
    tasks: TaskGroup,
    native_slot: NativeFrontSlot,
    worker_requests: Option<mpsc::Sender<WorkerRequest>>,
}

impl CtpExecutionClient {
    pub(crate) fn new(
        trader_id: TraderId,
        client_id: ClientId,
        cache: CacheView,
        config: CtpExecutionClientConfig,
    ) -> Result<Self> {
        config.trader.front.single_address()?;
        // R1.0 does not silently ignore a deployment's previous recovery inputs.
        ensure!(config.intent_store.is_none()
            && config.settled_execution_history.is_none()
            && config.settled_trade_fees.is_empty(),
            "Legacy CTP recovery inputs are unsupported during R1 cleanup");
        for identity in [&config.investor_id, &config.native_account_id] {
            ensure!(
                !identity.is_empty() && identity.bytes().all(|b| b.is_ascii_graphic()),
                "Invalid CTP account binding identity"
            );
        }
        ensure!(
            !config.connect_timeout.is_zero(),
            "CTP connect timeout must be positive"
        );
        ensure!(
            config.account_id.get_issuer() == Venue::from("CTP"),
            "The Nautilus account issuer must be CTP"
        );
        ensure!(!config.exchanges.is_empty(), "CTP execution routes are empty");
        let mut routes = std::collections::HashSet::new();
        ensure!(
            config.exchanges.iter().all(|exchange| routes.insert(*exchange)),
            "Duplicate CTP execution route"
        );
        let mut symbols = std::collections::HashSet::new();
        for instrument in &config.rate_instruments {
            let exchange = crate::common::enums::CtpExchange::try_from(instrument.venue)?;
            ensure!(routes.contains(&exchange), "CTP rate instrument outside configured execution routes");
            ensure!(symbols.insert(instrument.symbol), "Duplicate or ambiguous CTP rate instrument symbol");
        }
        let mut emitter = ExecutionEventEmitter::new(
            get_atomic_clock_realtime(),
            trader_id,
            config.account_id,
            AccountType::Margin,
            Some(Currency::CNY()),
        );
        if let Some(sender) = try_get_exec_event_sender() {
            emitter.set_sender(sender);
        }
        Ok(Self {
            client_id,
            trader_id,
            config,
            cache,
            emitter,
            generation: Arc::new(AtomicU64::new(0)),
            health: Arc::new(Mutex::new(None)),
            account_status: Arc::new(Mutex::new(None)),
            tasks: TaskGroup::new(),
            native_slot: NativeFrontSlot::default(),
            worker_requests: None,
        })
    }

    fn has_current_account_evidence(&self) -> bool {
        self.generation.load(Ordering::Acquire) != 0
            && self.health.lock().is_ok_and(|health| health.as_ref().is_some_and(TraderHealth::is_current))
    }

    fn begin_shutdown(&mut self) {
        self.generation.store(0, Ordering::Release);
        if let Ok(mut status) = self.account_status.lock() {
            status.take();
        }
        self.worker_requests = None;
        self.tasks.begin_shutdown();
    }

    async fn drain(&self) -> Result<()> {
        let result: Result<()> = async {
            self.tasks
                .finish_shutdown(Duration::from_secs(3), Duration::from_secs(2))
                .await?;
            // Cancellation during reconnect can transfer native ownership
            // to the release thread. Joining the task is not a release proof.
            // Use the same bounded completion notification as the MD client.
            self.native_slot.wait_idle(Duration::from_secs(2)).await?;
            Ok(())
        }.await;
        match &result {
            Ok(()) => log::info!("CTP Trader native shutdown confirmed for {}", self.client_id),
            Err(error) => log::error!("CTP Trader shutdown failed for {}: {error:#}", self.client_id),
        }
        result
    }
}

#[async_trait(?Send)]
impl ExecutionClient for CtpExecutionClient {
    fn is_connected(&self) -> bool {
        self.generation.load(Ordering::Acquire) != 0
            && self
                .health
                .lock()
                .is_ok_and(|health| health.as_ref().is_some_and(TraderHealth::is_transport_valid))
    }

    fn client_id(&self) -> ClientId {
        self.client_id
    }

    fn account_id(&self) -> AccountId {
        self.config.account_id
    }

    fn venue(&self) -> Venue {
        self.config.account_id.get_issuer()
    }

    fn handles_order_venue(&self, venue: Venue) -> bool {
        // The account issuer identifies the gateway, not a contract exchange.
        crate::common::enums::CtpExchange::try_from(venue)
            .is_ok_and(|exchange| self.config.exchanges.contains(&exchange))
    }

    fn supports_order_status_query(&self, _instrument_id: nautilus_model::identifiers::InstrumentId) -> bool {
        // The current read-only client implements mass reconciliation, not
        // targeted native order queries. Do not advertise unsupported queries.
        false
    }

    fn provides_bulk_position_coverage(&self, _: nautilus_model::identifiers::InstrumentId) -> bool {
        // No strategy-level granular position snapshot is available. An
        // absent report must not be interpreted as a flat position.
        false
    }

    async fn generate_order_status_report(&self, _: &GenerateOrderStatusReport)
        -> Result<Option<OrderStatusReport>> {
        bail!("CTP targeted order status reports are not implemented")
    }

    async fn generate_order_status_reports(&self, _: &GenerateOrderStatusReports)
        -> Result<Vec<OrderStatusReport>> {
        bail!("CTP bulk order status reports are not implemented; full reconciliation required")
    }

    async fn generate_fill_reports(&self, _: GenerateFillReports) -> Result<Vec<FillReport>> {
        bail!("CTP granular fill reports are not implemented; full reconciliation required")
    }

    async fn generate_position_status_reports(&self, _: &GeneratePositionStatusReports)
        -> Result<Vec<PositionStatusReport>> {
        bail!("CTP granular position reports are not implemented; full reconciliation required")
    }

    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }

    fn get_account(&self) -> Option<AccountAny> {
        if !self.has_current_account_evidence() {
            return None;
        }
        self.cache
            .try_borrow()
            .ok()?
            .account_owned(&self.config.account_id)
    }

    fn generate_account_state(
        &self,
        balances: Vec<AccountBalance>,
        margins: Vec<MarginBalance>,
        reported: bool,
        ts_event: UnixNanos,
        info: Option<Params>,
    ) -> Result<()> {
        self.emitter
            .try_emit_account_state(balances, margins, reported, ts_event, info)
    }

    fn requires_authoritative_fills(&self) -> bool {
        true
    }

    fn retain_unresolved_submissions(&self) -> bool {
        true
    }

    fn start(&mut self) -> Result<()> {
        self.emitter.set_sender(get_exec_event_sender());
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

    async fn connect(&mut self) -> Result<()> {
        if self
            .worker_requests
            .as_ref()
            .is_some_and(|requests| !requests.is_closed())
        {
            return Ok(());
        }
        if !self.tasks.is_open() || !self.tasks.is_empty() {
            self.begin_shutdown();
            self.drain().await?;
            self.tasks.start_generation()?;
        }
        self.native_slot.ensure_idle()?;
        let config = &self.config;
        let (session, account) = session::open_account(config, &self.native_slot).await?;
        let bootstrap = (|| -> Result<(TraderWorker, FrontStatus)> {
            let health = session.health();
            ensure!(
                health.is_current(),
                "CTP Trader account changed during bootstrap"
            );
            *self
                .health
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP Trader health unavailable"))? = Some(health);
            self.generate_account_state(
                vec![account.balance], Vec::new(), true, account.received_at, Some(account.info),
            )?;

            let worker = TraderWorker {
                config: config.clone(),
                emitter: self.emitter.clone(),
                generation: Arc::clone(&self.generation),
                account_status: Arc::clone(&self.account_status),
            };
            let status = FrontStatus::new(self.client_id, self.venue(), "ctp-trader");
            *self
                .account_status
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP account status unavailable"))? =
                Some(status.child("ctp-trader-account".into()));
            Ok((worker, status))
        })();
        let (worker, mut status) = match bootstrap {
            Ok(bootstrap) => bootstrap,
            Err(error) => {
                session.close().await
                    .with_context(|| format!("CTP Trader bootstrap failed: {error:#}"))?;
                return Err(error);
            }
        };
        let (worker_requests, requests) = mpsc::channel(1);
        let generation = Arc::clone(&self.generation);
        let cancellation = self.tasks.cancellation_token();
        self.generation.store(1, Ordering::Release);
        let result = self.tasks.spawn(async move {
            let result = worker
                .run(session, requests, &mut status, cancellation.cancelled())
                .await;
            generation.store(0, Ordering::Release);
            status.update(false);
            if let Err(error) = result {
                log::warn!("CTP Trader worker ended: {error:#}");
            }
        });
        if result.is_err() {
            self.generation.store(0, Ordering::Release);
        }
        result?;
        self.worker_requests = Some(worker_requests);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        self.begin_shutdown();
        self.drain().await?;
        Ok(())
    }

    async fn generate_mass_status(
        &self,
        lookback: Option<u64>,
    ) -> Result<Option<ExecutionMassStatus>> {
        ensure!(
            lookback.is_none(),
            "CTP does not yet support bounded execution history"
        );
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(
            generation != 0 && self.is_connected(),
            "CTP Trader is disconnected or recovering"
        );
        ensure!(self.has_current_account_evidence(),
            "CTP private execution state changed before reconciliation");
        let (sender, receiver) = oneshot::channel();
        self.worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .try_send(WorkerRequest::Coverage(CoverageRequest {
                generation,
                response: sender,
            }))?;
        let coverage = receiver
            .await
            .context("CTP Trader stopped during execution queries")??;
        coverage.ensure_account(&self.config.trader.credentials.broker_id,
            &self.config.investor_id, &self.config.native_account_id)?;
        let cache = self
            .cache
            .try_borrow()
            .context("Nautilus execution cache is unavailable")?;
        let report = reconciliation::build_mass_status(
            coverage,
            &cache,
            self.client_id,
            self.account_id(),
            self.venue(),
        )?;
        ensure!(
            self.generation.load(Ordering::Acquire) == generation && self.has_current_account_evidence(),
            "CTP Trader session or evidence changed before reconciliation"
        );
        if let Ok(mut status) = self.account_status.lock()
            && self.has_current_account_evidence()
            && let Some(status) = status.as_mut()
        {
            status.update(true);
        }
        Ok(Some(report))
    }

    fn submit_order(&self, _: SubmitOrder) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn submit_order_list(&self, _: SubmitOrderList) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn modify_order(&self, _: ModifyOrder) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn cancel_order(&self, _: CancelOrder) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn cancel_all_orders(&self, _: CancelAllOrders) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn batch_cancel_orders(&self, _: BatchCancelOrders) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn query_account(&self, command: QueryAccount) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.account_id == self.config.account_id
            && command.client_id.is_none_or(|id| id == self.client_id),
            "CTP account query identity or route mismatch");
        ensure!(command.params.is_none(), "Unsupported CTP account query parameters");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && self.has_current_account_evidence(),
            "CTP account refresh requires a current read-only session");
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryAccount {
                generation,
                command_id: command.command_id,
            })?;
        Ok(())
    }

    fn query_order(&self, _: QueryOrder) -> Result<()> {
        bail!("CTP order queries are not available in the read-only bootstrap")
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nautilus_common::cache::Cache;
    use nautilus_model::{
        enums::{OrderSide, OrderStatus},
        types::Quantity,
    };
    use rstest::rstest;
    use rust_decimal::Decimal;

    use super::*;
    use crate::{
        common::enums::CtpExchange,
        common::parse::{CtpInstrument, parse_future},
        config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, ExecutionCoverage, Offset, OrderSnapshot, OrderState},
    };

    #[rstest]
    #[case::empty(0, 0, CtpExchange::Dce, false, true)]
    #[case::one_unfilled_order(1, 0, CtpExchange::Dce, false, true)]
    #[case::duplicate(2, 0, CtpExchange::Dce, false, false)]
    #[case::partial_fill(1, 1, CtpExchange::Dce, false, false)]
    #[case::missing_other_exchange_definition(1, 0, CtpExchange::Shfe, false, false)]
    #[case::two_markets_one_account(2, 0, CtpExchange::Dce, true, true)]
    #[tokio::test]
    async fn startup_report_requires_complete_consistent_queries(
        #[case] rows: usize,
        #[case] traded: i32,
        #[case] exchange: CtpExchange,
        #[case] with_peer: bool,
        #[case] succeeds: bool,
    ) {
        let account_id = AccountId::from("CTP-TEST");
        let mut cache = Cache::default();
        let instrument = parse_future(
            CtpInstrument {
                instrument_id: "m2701",
                exchange_id: "DCE",
                product_id: "m",
                product_class: "1",
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            UnixNanos::default(),
            UnixNanos::default(),
        )
        .unwrap();
        cache.add_instrument(instrument.into()).unwrap();
        if with_peer {
            let peer = parse_future(
                CtpInstrument {
                    instrument_id: "rb2701",
                    exchange_id: "SHFE",
                    product_id: "rb",
                    product_class: "1",
                    open_date: "20260102",
                    expire_date: "20270115",
                    volume_multiple: 10,
                    price_tick: Decimal::ONE,
                },
                UnixNanos::default(),
                UnixNanos::default(),
            ).unwrap();
            cache.add_instrument(peer.into()).unwrap();
        }
        let mut client = CtpExecutionClient::new(
            TraderId::from("TEST-001"),
            ClientId::from("CTP"),
            CacheView::new(Rc::new(RefCell::new(cache))),
            CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig {
                        library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".to_owned()],
                        production_mode: false,
                    },
                    credentials: CtpCredentials {
                        broker_id: "test".to_owned(),
                        user_id: "test".to_owned(),
                        password: "test".into(),
                    },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Dce],
                account_id,
                investor_id: "investor".into(),
                native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(1),
                rate_instruments: Vec::new(),
                settled_trade_fees: Vec::new(),
                settled_execution_history: None,
                intent_store: None,
            },
        )
        .unwrap();
        assert!(client.generate_mass_status(None).await.is_err());

        let (queries, mut requests) = mpsc::channel(1);
        client.worker_requests = Some(queries);
        client.generation.store(1, Ordering::Release);
        *client.health.lock().unwrap() = Some(TraderHealth::for_test());
        // Even a queryable session cannot provide independent granular
        // reports. Verify the public trait contract before using the native
        // request channel: unsupported is not a successful empty snapshot.
        let instrument = "m2701.DCE".parse().unwrap();
        let uuid = nautilus_core::UUID4::new();
        let ts = UnixNanos::default();
        assert!(!client.supports_order_status_query(instrument));
        assert!(!client.provides_bulk_position_coverage(instrument));
        assert!(client.generate_order_status_report(&GenerateOrderStatusReport::new(
            uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
        assert!(client.generate_order_status_reports(&GenerateOrderStatusReports::new(
            uuid, ts, true, Some(instrument), None, None, None, None)).await.is_err());
        assert!(client.generate_fill_reports(GenerateFillReports::new(
            uuid, ts, Some(instrument), None, None, None, None, None)).await.is_err());
        assert!(client.generate_position_status_reports(&GeneratePositionStatusReports::new(
            uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        // QueryAccount is a standard asynchronous command, not a mass report.
        let query = QueryAccount::new(client.trader_id, Some(client.client_id),
            account_id, uuid, ts, None, None);
        let mut foreign = query.clone();
        foreign.account_id = AccountId::from("CTP-OTHER");
        assert!(client.query_account(foreign).is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        client.query_account(query.clone()).unwrap();
        // The bounded worker queue cannot silently accept a second command.
        assert!(client.query_account(query.clone()).is_err());
        match requests.try_recv().unwrap() {
            WorkerRequest::QueryAccount { generation, command_id } => {
                assert_eq!(generation, 1);
                assert_eq!(command_id, uuid);
            }
            _ => panic!("unexpected worker request"),
        }
        let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
            let WorkerRequest::Coverage(reply) = requests.recv().await.unwrap()
                else { panic!("unexpected private snapshot request") };
            let orders = (0..rows)
                .map(|index| OrderSnapshot {
                    local: crate::ctp_api::LocalOrderIdentity::default(),
                    order_status: b'3' as i8,
                    order_submit_status: b'3' as i8,
                    exchange: Ok(if with_peer && index == 1 { CtpExchange::Shfe } else { exchange }),
                    instrument: if with_peer && index == 1 { "rb2701" } else { "m2701" }.into(),
                    system_id: "123".into(),
                    side: Some(CtpOrderSide::Sell),
                    state: Some(OrderState::Resting),
                    offset: Some(Offset::Open),
                    is_speculative_limit_day: true,
                    quantity: 2,
                    traded,
                    remaining: 2 - traded,
                    price: Some(Decimal::from(3238)),
                    insert_date: "20261113".into(),
                    insert_time: "21:00:00".into(),
                    cancel_time: String::new(),
                    trading_day: "20261116".into(),
                })
                .collect();
            assert!(
                reply
                    .response
                    .send(Ok(ExecutionCoverage::for_test(
                        "20261116".into(),
                        Vec::new(),
                        orders,
                        Vec::new(),
                        TraderHealth::for_test(),
                    ).with_account_for_test("test", "investor", "funds")))
                    .is_ok()
            );
        });
        if !succeeds {
            assert!(report.is_err());
            return;
        }
        let report = report.unwrap().unwrap();
        assert_eq!(report.account_id, account_id);
        assert_eq!(report.client_id, ClientId::from("CTP"));
        assert_eq!(report.venue, Venue::from("CTP"));
        let orders = report.order_reports();
        assert_eq!(orders.len(), rows);
        if with_peer {
            // SHFE is not a configured command route. It still belongs to
            // the account and must appear in the complete recovery report.
            assert!(orders.values().any(|order| order.instrument_id.to_string() == "rb2701.SHFE"));
            assert!(orders.values().all(|order| order.account_id == account_id));
        }
        if let Some(order) = orders.values().find(|order| order.instrument_id.to_string() == "m2701.DCE") {
            assert_eq!(order.venue_order_id.as_str(), "m2701.DCE:20261116:123");
            assert_eq!(order.ts_accepted.as_u64(), 1_794_574_800_000_000_000);
            assert_eq!(order.order_status, OrderStatus::Accepted);
            assert_eq!(order.order_side, Some(OrderSide::Sell));
            assert_eq!(order.filled_qty, Quantity::from(0));
            assert!(order.client_order_id.is_none());
        }
        assert!(orders.values().all(|order| order.venue_position_id.is_none()));
        assert!(report.fill_reports().is_empty());
        assert!(report.position_reports().is_empty());
        let callback_health = client.health.lock().unwrap().clone().unwrap();
        assert!(client.is_connected());
        callback_health.mark_private_update_for_test();
        assert!(client.is_connected());
        assert!(!client.has_current_account_evidence());
        assert!(client.query_account(query).is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert!(client.get_account().is_none());
        assert!(client.generate_mass_status(None).await.is_err());
    }

    /// Actual SDK ABI fixture: reported account publication, native query
    /// coverage, refusal of nonempty recovery, runtime account refresh and
    /// confirmed native release. No broker or order send.
    #[tokio::test]
    #[ignore = "requires the local SDK fixture built by run-trader-r1-cleanup-fixture.py"]
    async fn native_r1_cleanup_read_only_fixture() -> Result<()> {
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_live::runner::AsyncRunner;
        use crate::config::CtpAuthentication;

        let library = std::path::PathBuf::from(std::env::var("CTP_R1_CLEANUP_FIXTURE_LIBRARY")?);
        ensure!(library.is_absolute()
            && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
            "R1 cleanup test requires the compiled local fixture");
        let nonempty = std::env::var("CTP_FIXTURE_SETTLED_TRADE").is_ok();
        let runner = AsyncRunner::new();
        runner.bind_senders();
        let mut channels = runner.take_channels();
        let trader = TraderId::from("TESTER-001");
        let client_id = ClientId::from("CTP");
        let account_id = AccountId::from("CTP-TEST");
        let mut client = CtpExecutionClient::new(trader, client_id,
            CacheView::new(Rc::new(RefCell::new(Cache::default()))),
            CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig {
                        library, addresses: vec!["tcp://127.0.0.1:1".into()],
                        production_mode: false,
                    },
                    credentials: CtpCredentials {
                        broker_id: "0000".into(), user_id: "fixture".into(),
                        password: "fixture".into(),
                    },
                    authentication: Some(CtpAuthentication {
                        app_id: "fixture".into(), auth_code: "fixture".into(),
                    }),
                },
                exchanges: vec![CtpExchange::Shfe],
                account_id, investor_id: "investor".into(),
                native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(15),
                rate_instruments: vec![], settled_trade_fees: vec![],
                settled_execution_history: None, intent_store: None,
            },
        )?;
        client.connect().await?;
        let result: Result<()> = async {
            let first = tokio::time::timeout(Duration::from_secs(5), channels.exec_evt_rx.recv())
                .await?.context("Missing bootstrap AccountState")?;
            let first_id = first.dispatch(|event| -> Result<_> {
                let ExecutionEvent::Account(state) = event else {
                    bail!("Unexpected bootstrap execution event");
                };
                assert_eq!(state.account_id, account_id);
                assert_eq!(state.account_type, AccountType::Margin);
                assert!(state.is_reported);
                assert_eq!(state.balances.len(), 1);
                assert_eq!(state.balances[0].total.as_decimal(), Decimal::from(1_000_000));
                assert_eq!(state.balances[0].free.as_decimal(), Decimal::from(1_000_000));
                Ok(state.event_id)
            })?;
            let report = client.generate_mass_status(None).await;
            if nonempty {
                let Err(error) = report else { bail!("Nonempty recovery must fail closed"); };
                ensure!(error.to_string().contains("empty position and trade state")
                    || error.to_string().contains("position details"),
                    "Unexpected nonempty rejection: {error:#}");
            } else {
                let report = report?.context("Missing mass status")?;
                assert!(report.order_reports().is_empty());
                assert!(report.fill_reports().is_empty());
                assert!(report.position_reports().is_empty());
                assert_eq!(report.account_id, account_id);
            }
            client.query_account(QueryAccount::new(trader, Some(client_id), account_id,
                nautilus_core::UUID4::new(), UnixNanos::default(), None, None))?;
            let refreshed = tokio::time::timeout(Duration::from_secs(10), channels.exec_evt_rx.recv())
                .await?.context("Missing refreshed AccountState")?;
            refreshed.dispatch(|event| -> Result<()> {
                let ExecutionEvent::Account(state) = event else {
                    bail!("Unexpected refresh execution event");
                };
                assert_eq!(state.account_id, account_id);
                assert!(state.is_reported);
                assert_ne!(state.event_id, first_id);
                assert_eq!(state.balances[0].total.as_decimal(), Decimal::from(1_000_000));
                Ok(())
            })?;
            assert!(matches!(channels.exec_evt_rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
            Ok(())
        }.await;
        client.disconnect().await?;
        assert!(!client.is_connected());
        result?;
        println!("R1 cleanup read-only fixture PASS: nonempty={nonempty}");
        Ok(())
    }
}
