use std::{cell::RefCell, rc::Rc};

use nautilus_common::{cache::Cache, clock::VirtualClock};
use nautilus_core::UUID4;
use nautilus_ctp::instruments::{CtpInstrument, parse_future};
use nautilus_execution::{
    matching_engine::{OrderMatchingEngine, config::OrderMatchingEngineConfig},
    models::{
        fee::{FeeModelAny, MakerTakerFeeModel},
        fill::FillModelHandle,
    },
};
use nautilus_model::{
    data::{QuoteTick, TradeTick},
    enums::{AccountType, AggressorSide, BookType, OmsType, OrderSide, OrderStatus, TimeInForce},
    events::OrderEventAny,
    identifiers::{AccountId, ClientOrderId, StrategyId, TradeId, TraderId},
    orders::{LimitOrder, Order, OrderAny},
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

const START: u64 = 1_796_000_000_000_000_000;

fn filled(trade_execution: bool, snapshots: &[(i32, u32)]) -> Decimal {
    let contract = parse_future(
        CtpInstrument {
            instrument_id: "rb2701",
            exchange_id: "SHFE",
            product_id: "rb",
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260116",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: Decimal::ONE,
        },
        0.into(),
        0.into(),
    )
    .unwrap();
    let id = contract.id;
    let cache = Rc::new(RefCell::new(Cache::default()));
    let mut clock = VirtualClock::new();
    clock.advance_time(START.into(), true);
    let clock = Rc::new(RefCell::new(clock));
    let mut engine = OrderMatchingEngine::new(
        contract.into(),
        1,
        FillModelHandle::default(),
        FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into(),
        BookType::L1_MBP,
        OmsType::Netting,
        AccountType::Margin,
        clock.clone(),
        cache.clone(),
        OrderMatchingEngineConfig {
            trade_execution,
            liquidity_consumption: true,
            ..Default::default()
        },
    );
    let filled = Rc::new(RefCell::new(Decimal::ZERO));
    let observed = Rc::clone(&filled);
    let writer = Rc::clone(&cache);
    engine.set_event_handler(Rc::new(move |event| {
        if let OrderEventAny::Filled(fill) = &event {
            *observed.borrow_mut() += fill.last_qty.as_decimal();
        }
        writer.borrow_mut().update_order(&event).unwrap();
    }));
    engine.process_quote_tick(&QuoteTick::new(
        id,
        Price::from("3100"),
        Price::from("3102"),
        Quantity::from(20),
        Quantity::from(20),
        START.into(),
        START.into(),
    ));
    let mut order = OrderAny::Limit(LimitOrder::new(
        TraderId::from("TESTER-001"),
        StrategyId::from("CTP-001"),
        id,
        ClientOrderId::from("BUY"),
        OrderSide::Buy,
        Quantity::from(10),
        Price::from("3100"),
        TimeInForce::Gtc,
        None,
        false,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        UUID4::new(),
        START.into(),
    ));
    cache
        .borrow_mut()
        .add_order(order.clone(), None, None, false)
        .unwrap();
    engine.process_order(&mut order, AccountId::from("CTP-001"));
    assert_eq!(
        cache
            .borrow()
            .order(&order.client_order_id())
            .unwrap()
            .status(),
        OrderStatus::Accepted
    );
    for (index, &(price, size)) in snapshots.iter().enumerate() {
        let timestamp = (START + index as u64 + 1).into();
        clock.borrow_mut().advance_time(timestamp, true);
        engine.process_trade_tick(&TradeTick::new(
            id,
            Price::from_decimal_dp(price.into(), 0).unwrap(),
            Quantity::from(size),
            AggressorSide::NoAggressor,
            TradeId::new(format!("CTP-PROBE-{index}")),
            timestamp,
            timestamp,
        ));
    }
    *filled.borrow()
}

#[test]
fn approximate_snapshot_volume_can_change_l1_backtest_fills() {
    let individually_priced = [(3101, 4), (3100, 1)];
    let collapsed_to_last = [(3100, 5)];
    let reference = filled(true, &individually_priced);
    let approximation = filled(true, &collapsed_to_last);
    let quote_driven = filled(false, &collapsed_to_last);
    assert_eq!(
        (reference, approximation, quote_driven),
        (1.into(), 5.into(), 0.into())
    );
}


// These probes exercise the real local OrderEmulator, not native CTP orders.
// The RiskEngine endpoint is a recording sink, so release != risk approval/fill.
mod trigger_consumers {
    use super::*;
    use nautilus_common::{
        messages::{data::DataCommand, execution::{SubmitOrder, TradingCommand}},
        msgbus::{self, MessagingSwitchboard, TypedIntoHandler},
    };
    use nautilus_execution::order_emulator::emulator::OrderEmulator;
    use nautilus_model::{
        enums::TriggerType, identifiers::InstrumentId, orders::StopMarketOrder,
    };

    struct Harness {
        cache: Rc<RefCell<Cache>>,
        clock: Rc<RefCell<VirtualClock>>,
        emulator: Rc<RefCell<OrderEmulator>>,
        id: InstrumentId,
        released: Rc<RefCell<Vec<TradingCommand>>>,
        data_commands: Rc<RefCell<Vec<DataCommand>>>,
    }

    impl Harness {
        fn new() -> Self {
            let contract = parse_future(
                CtpInstrument {
                    instrument_id: "rb2701", exchange_id: "SHFE", product_id: "rb",
                    product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260116", expire_date: "20270115",
                    volume_multiple: 10, price_tick: Decimal::ONE,
                },
                0.into(), 0.into(),
            ).unwrap();
            let id = contract.id;
            let cache = Rc::new(RefCell::new(Cache::default()));
            cache.borrow_mut().add_instrument(contract.into()).unwrap();
            let mut clock = VirtualClock::new();
            clock.advance_time(START.into(), true);
            let clock = Rc::new(RefCell::new(clock));
            let emulator = Rc::new(RefCell::new(OrderEmulator::new(clock.clone(), cache.clone())));
            OrderEmulator::register_msgbus_handlers(&emulator);
            let released = Rc::new(RefCell::new(Vec::new()));
            let sink = released.clone();
            msgbus::register_trading_command_endpoint(
                MessagingSwitchboard::risk_engine_queue_execute(),
                TypedIntoHandler::from(move |cmd: TradingCommand| sink.borrow_mut().push(cmd)),
            );
            msgbus::register_order_event_endpoint(
                MessagingSwitchboard::risk_engine_process(),
                TypedIntoHandler::from(|_: OrderEventAny| {}),
            );
            let data_commands = Rc::new(RefCell::new(Vec::new()));
            let sink = data_commands.clone();
            msgbus::register_data_command_endpoint(
                MessagingSwitchboard::data_engine_queue_execute(),
                TypedIntoHandler::from(move |cmd: DataCommand| sink.borrow_mut().push(cmd)),
            );
            Self { cache, clock, emulator, id, released, data_commands }
        }

        fn quote(&self, bid: &str, ask: &str, bid_size: u32, ask_size: u32, n: u64) {
            let ts = (START+n).into();
            self.clock.borrow_mut().advance_time(ts,true);
            let quote = QuoteTick::new(self.id, Price::from(bid), Price::from(ask),
                Quantity::from(bid_size), Quantity::from(ask_size),ts,ts);
            self.cache.borrow_mut().add_quote(quote).unwrap();
            self.emulator.borrow_mut().on_quote_tick(quote);
        }

        fn trade(&self, price: &str, size: u32, n: u64) {
            let ts = (START+n).into();
            self.clock.borrow_mut().advance_time(ts,true);
            let trade = TradeTick::new(self.id,Price::from(price),Quantity::from(size),
                AggressorSide::NoAggressor,TradeId::new(format!("CTP-{n}")),ts,ts);
            self.cache.borrow_mut().add_trade(trade).unwrap();
            self.emulator.borrow_mut().on_trade_tick(trade);
        }

        fn submit(&self, side: OrderSide, trigger: TriggerType, price: &str, n: u64) -> ClientOrderId {
            let ts=(START+n).into();
            self.clock.borrow_mut().advance_time(ts,true);
            let id=ClientOrderId::from("STOP-001");
            let trader=TraderId::from("TESTER-001");
            let strategy=StrategyId::from("CTP-001");
            let order=OrderAny::StopMarket(StopMarketOrder::new(
                trader,strategy,self.id,id,side,Quantity::from(1),Price::from(price),
                trigger,TimeInForce::Gtc,None,false,false,None,Some(trigger),
                None,None,None,None,None,None,None,None,None,UUID4::new(),ts,
            ));
            let cmd=SubmitOrder::new(trader,None,strategy,self.id,id,order.init_event().clone(),
                None,None,None,UUID4::new(),ts,None, None);
            self.cache.borrow_mut().add_order(order,None,None,false).unwrap();
            self.emulator.borrow_mut().execute(TradingCommand::SubmitOrder(cmd));
            id
        }

        fn assert_held(&self,id: ClientOrderId) {
            assert!(self.released.borrow().is_empty());
            assert_eq!(self.cache.borrow().order(&id).unwrap().status(),OrderStatus::Emulated);
        }

        fn assert_released(&self,id: ClientOrderId) {
            assert!(matches!(self.released.borrow().as_slice(),
                [TradingCommand::SubmitOrder(cmd)] if cmd.client_order_id==id));
            assert_eq!(self.cache.borrow().order(&id).unwrap().status(),OrderStatus::Released);
        }
    }

    #[test]
    fn snapshot_last_trigger_does_not_require_aggressor_or_per_trade_size() {
        let h=Harness::new();
        let id=h.submit(OrderSide::Buy,TriggerType::LastPrice,"3105",1);
        h.assert_held(id);
        assert_eq!(h.emulator.borrow().subscribed_trades(),vec![h.id]);
        assert_eq!(h.data_commands.borrow().len(),1);
        h.quote("3110","3112",20,20,2);
        h.assert_held(id);
        h.trade("3104",100,3);
        h.assert_held(id);
        h.trade("3105",1,4);
        h.assert_released(id);
    }

    #[test]
    fn old_cached_last_can_release_new_emulated_stop() {
        let h=Harness::new();
        // Seed real-shaped but old observation; no new trade before submission.
        h.trade("3110",1,1);
        h.quote("3098","3100",20,20,2);
        let id=h.submit(OrderSide::Buy,TriggerType::LastPrice,"3105",60_000_000_001);
        h.assert_released(id);
    }

    #[test]
    fn empty_bid_encoded_as_zero_can_release_sell_stop() {
        let h=Harness::new();
        h.quote("3100","3102",20,20,1);
        let id=h.submit(OrderSide::Sell,TriggerType::BidAsk,"3000",2);
        h.assert_held(id);
        // No executable bid; zero must not be read as an actual market price.
        h.quote("0","3102",0,20,3);
        h.assert_released(id);
    }

    #[test]
    fn suppressing_one_sided_quote_leaves_cached_old_side() {
        let h=Harness::new();
        h.quote("2999","3001",20,20,1);
        // Source lost its bid; suppressing QuoteTick supplies no invalidation to Core.
        // Advance time only, without sending a fictitious zero-priced quote.
        let id=h.submit(OrderSide::Sell,TriggerType::BidAsk,"3000",60_000_000_001);
        h.assert_released(id);
    }
}
