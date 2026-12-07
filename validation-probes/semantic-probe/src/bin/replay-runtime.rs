//! P1/P2: exercise the public BacktestEngine extension boundary.
//! This is a transport/timer probe, NOT a CTP aggregation implementation.
//! Run with --features session-backtest --bin replay-runtime.
#[cfg(not(feature = "session-backtest"))]
fn main() {
    eprintln!("Enable --features session-backtest");
    std::process::exit(2);
}

#[cfg(feature = "session-backtest")]
fn main() -> anyhow::Result<()> {
    probe::run()
}

#[cfg(feature = "session-backtest")]
mod probe {
    use std::{any::Any, cell::RefCell, rc::Rc, sync::Arc};

    use anyhow::{Context, Result, ensure};
    use async_trait::async_trait;
    use nautilus_backtest::{
        config::{BacktestEngineConfig, SimulatedVenueConfig},
        engine::BacktestEngine,
    };
    use nautilus_common::{
        actor::DataActor,
        clients::DataClient,
        messages::data::{SubscribeBars, UnsubscribeBars},
        msgbus::{self, switchboard::MessagingSwitchboard},
        timer::TimeEvent,
    };
    use nautilus_core::UnixNanos;
    use nautilus_data::client::DataClientAdapter;
    use nautilus_execution::models::fee::{FeeModelAny, MakerTakerFeeModel};
    use nautilus_model::{
        data::{Bar, BarType, CustomData, Data, DataType, HasTsInit, custom::CustomDataTrait},
        enums::{AccountType, AssetClass, BookType, OmsType},
        identifiers::{ClientId, InstrumentId, Symbol, Venue},
        instruments::FuturesContract,
        types::{Currency, Money, Price, Quantity},
    };
    use nautilus_trading::{
        nautilus_strategy,
        strategy::{StrategyConfig, StrategyCore},
    };
    use rust_decimal::Decimal;

    const SECOND: u64 = 1_000_000_000;
    const FIRST: u64 = SECOND;
    const CLOSE_1: u64 = 62 * SECOND;
    const CLOSE_2: u64 = 122 * SECOND;
    const INPUT: &str = "CtpReplayRuntimeInput";

    fn id() -> InstrumentId { InstrumentId::from("PROBE.CTPBAR") }
    fn client() -> ClientId { ClientId::from("CTP-REPLAY-PROBE") }
    fn bar_type() -> BarType {
        "PROBE.CTPBAR-1-MINUTE-LAST-EXTERNAL".parse().unwrap()
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Frame { sequence: u64, timestamp: UnixNanos }

    impl HasTsInit for Frame {
        fn ts_init(&self) -> UnixNanos { self.timestamp }
    }
    impl CustomDataTrait for Frame {
        fn type_name(&self) -> &'static str { INPUT }
        fn as_any(&self) -> &dyn Any { self }
        fn ts_event(&self) -> UnixNanos { self.timestamp }
        fn to_json(&self) -> Result<String> {
            Ok(serde_json::json!({"sequence": self.sequence, "timestamp": self.timestamp.as_u64()}).to_string())
        }
        fn clone_arc(&self) -> Arc<dyn CustomDataTrait> { Arc::new(self.clone()) }
        fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
            other.as_any().downcast_ref::<Self>() == Some(self)
        }
    }

    #[derive(Debug, Default)]
    struct State {
        subscribed: bool,
        subscribe_calls: usize,
        trace: Vec<(String, u64)>,
        observed: Vec<Bar>,
    }

    // The subscription hook must be reached via DataEngine, not called by the probe.
    struct ReplayClient {
        state: Rc<RefCell<State>>,
        started: bool,
    }

    #[async_trait(?Send)]
    impl DataClient for ReplayClient {
        fn client_id(&self) -> ClientId { client() }
        fn venue(&self) -> Option<Venue> { Some(id().venue) }
        fn start(&mut self) -> Result<()> { self.started = true; Ok(()) }
        fn stop(&mut self) -> Result<()> { self.started = false; Ok(()) }
        fn reset(&mut self) -> Result<()> { anyhow::bail!("fresh process required") }
        fn dispose(&mut self) -> Result<()> { Ok(()) }
        fn is_connected(&self) -> bool { self.started }
        fn is_disconnected(&self) -> bool { !self.started }
        fn subscribe_bars(&mut self, cmd: SubscribeBars) -> Result<()> {
            ensure!(self.started && cmd.bar_types == vec![bar_type()], "unexpected bar subscription");
            let mut state = self.state.borrow_mut();
            state.subscribed = true;
            state.subscribe_calls += 1;
            Ok(())
        }
        fn unsubscribe_bars(&mut self, _: &UnsubscribeBars) -> Result<()> {
            self.state.borrow_mut().subscribed = false;
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Driver {
        core: StrategyCore,
        state: Rc<RefCell<State>>,
        pending: Vec<Frame>,
        next_close: usize,
    }

    impl Driver {
        fn close_due(&mut self, now: u64) -> Result<()> {
            let deadlines = [CLOSE_1, CLOSE_2];
            while let Some(&deadline) = deadlines.get(self.next_close) {
                if deadline > now { break; }
                ensure!(deadline == now, "late timer");
                let index = self.next_close;
                self.next_close += 1;
                {
                    let mut state = self.state.borrow_mut();
                    ensure!(state.subscribed, "publication without subscription");
                    state.trace.push(("close".into(), now));
                }
                // Fixed sentinel values exercise actual engine ingress and recorder delivery.
                // They are deliberately not computed from input data.
                let price = Price::from(if index == 0 { "100" } else { "101" });
                let bar = Bar::new(bar_type(), price, price, price, price,
                    Quantity::from(1), (deadline - 2 * SECOND).into(), now.into());
                msgbus::send_data(MessagingSwitchboard::data_engine_process_data(), Data::Bar(bar));
            }
            Ok(())
        }
    }

    impl DataActor for Driver {
        fn on_start(&mut self) -> Result<()> {
            self.subscribe_data(DataType::new(INPUT, None, None), None, None);
            for deadline in [CLOSE_1, CLOSE_2] {
                self.clock().set_time_alert_ns(&format!("close-{deadline}"), deadline.into(), None, Some(false))?;
            }
            Ok(())
        }

        fn on_data(&mut self, data: &CustomData) -> Result<()> {
            let frame = data.data.as_any().downcast_ref::<Frame>().context("unexpected replay input")?;
            let now = self.clock().timestamp_ns();
            ensure!(now == frame.timestamp, "wrong virtual time");
            ensure!(self.state.borrow().subscribed, "input before subscription");
            // No nested DataEngine ingress from on_data. The timer is an execution
            // boundary, not a simulated time delay.
            if self.pending.is_empty() {
                self.clock().set_time_alert_ns("dispatch", now, None, Some(false))?;
            }
            self.pending.push(frame.clone());
            Ok(())
        }

        fn on_time_event(&mut self, event: &TimeEvent) -> Result<()> {
            let now = event.ts_event.as_u64();
            ensure!(self.clock().timestamp_ns() == event.ts_event, "timer clock mismatch");
            // Do not depend on ordering between two distinct timer names.
            // This probe explicitly selects deadline-before-input on a tie.
            self.close_due(now)?;
            if event.name.as_str() == "dispatch" {
                for frame in std::mem::take(&mut self.pending) {
                    ensure!(frame.timestamp.as_u64() == now, "dispatch changed event time");
                    self.state.borrow_mut().trace.push((format!("tick-{}", frame.sequence), now));
                }
            }
            Ok(())
        }
    }
    nautilus_strategy!(Driver, {});

    #[derive(Debug)]
    struct Recorder {
        core: StrategyCore,
        state: Rc<RefCell<State>>,
    }
    impl DataActor for Recorder {
        fn on_start(&mut self) -> Result<()> {
            self.subscribe_bars(bar_type(), Some(client()), None);
            Ok(())
        }
        fn on_bar(&mut self, bar: &Bar) -> Result<()> {
            self.state.borrow_mut().observed.push(*bar);
            Ok(())
        }
    }
    nautilus_strategy!(Recorder, {});

    pub fn run() -> Result<()> {
        let state = Rc::new(RefCell::new(State::default()));
        let mut engine = BacktestEngine::new(BacktestEngineConfig::default())?;
        engine.add_venue(
            SimulatedVenueConfig::builder()
                .venue(id().venue).oms_type(OmsType::Netting)
                .account_type(AccountType::Margin).book_type(BookType::L1_MBP)
                .starting_balances(vec![Money::from("1000000 CNY")])
                .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
                .build()?,
        )?;
        let instrument = FuturesContract::builder()
            .instrument_id(id()).raw_symbol(Symbol::from("PROBE"))
            .asset_class(AssetClass::Commodity).underlying("PROBE".into())
            .activation_ns(1.into()).expiration_ns((u64::MAX / 2).into())
            .currency(Currency::CNY()).price_precision(0)
            .price_increment(Price::from("1")).multiplier(Quantity::from("1"))
            .lot_size(Quantity::from("1")).margin_init(Decimal::ONE)
            .margin_maint(Decimal::ONE).ts_event(1.into()).ts_init(1.into())
            .build()?;
        engine.add_instrument(&instrument.into())?;
        engine.kernel().data_engine.borrow_mut().register_client(
            DataClientAdapter::new(client(), Some(id().venue), false, false,
                Box::new(ReplayClient { state: state.clone(), started: false })),
            None,
        );
        engine.add_strategy(Recorder {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("Recorder-001".into()), ..Default::default()
            }),
            state: state.clone(),
        })?;
        engine.add_strategy(Driver {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("Driver-002".into()), ..Default::default()
            }),
            state: state.clone(), pending: Vec::new(), next_close: 0,
        })?;
        let data = [(1, FIRST), (2, CLOSE_1), (3, CLOSE_1)].into_iter()
            .map(|(sequence, timestamp)| Data::Custom(CustomData::from_arc(Arc::new(Frame {
                sequence, timestamp: timestamp.into(),
            }))))
            .collect();
        engine.add_data(data, Some(client()), true, true)?;
        // Explicit final horizon; no fake tick is appended to trigger the final close.
        engine.run(Some(FIRST.into()), Some(CLOSE_2.into()), None, false)?;
        {
            let s = state.borrow();
            ensure!(s.subscribe_calls == 1, "expected one real DataClient subscription");
            let expected: Vec<(String, u64)> = [
                ("tick-1", FIRST), ("close", CLOSE_1), ("tick-2", CLOSE_1),
                ("tick-3", CLOSE_1), ("close", CLOSE_2),
            ].into_iter().map(|(name, ts)| (name.to_owned(), ts)).collect();
            ensure!(s.trace == expected, "event order mismatch: {:?}", s.trace);
            ensure!(s.observed.len() == 2, "wrong recorder bar count");
            for (bar, deadline) in s.observed.iter().zip([CLOSE_1, CLOSE_2]) {
                ensure!(bar.bar_type == bar_type() && bar.ts_init.as_u64() == deadline
                    && bar.ts_event.as_u64() == deadline - 2 * SECOND, "wrong bar timestamps");
            }
            let cache = engine.kernel().cache.borrow();
            ensure!(cache.bar_count(&bar_type()) == 2, "wrong cache bar count");
            ensure!(cache.bar(&bar_type()).map(|bar| bar.ts_event.as_u64()) == Some(CLOSE_2 - 2 * SECOND),
                "last cached bar mismatch");
            println!("PASS replay runtime: {:?}", s.trace);
        }
        engine.dispose();
        Ok(())
    }
}
