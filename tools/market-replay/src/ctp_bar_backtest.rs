//! Simulated matching evidence for the historical CtpBar loader.
use super::*;
use std::{num::NonZeroUsize, path::Path};

use nautilus_ctp::market_data::{CtpBarHistory, CtpHistoryRow, CtpHistorySeries};
use nautilus_model::{enums::OrderSide, events::OrderFilled};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};

#[derive(Debug, Default)]
struct Evidence {
    order: Vec<&'static str>,
    fills: usize,
    has_matching_bar: bool,
}

#[derive(Debug)]
struct BuyOnCtpBar {
    core: StrategyCore,
    kind: BarType,
    expected: CtpBar,
    source: Option<ClientId>,
    evidence: Rc<RefCell<Evidence>>,
}

nautilus_strategy!(BuyOnCtpBar, {
    fn on_order_filled(&mut self, event: &OrderFilled) {
        assert_eq!(event.last_qty, Quantity::from(1));
        self.evidence.borrow_mut().fills += 1;
    }
});

impl DataActor for BuyOnCtpBar {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_bars(self.kind, self.source, None);
        self.subscribe_data(CtpBar::data_type(self.kind), self.source, None);
        Ok(())
    }

    fn on_stop(&mut self) -> Result<()> {
        self.unsubscribe_bars(self.kind, self.source, None);
        self.unsubscribe_data(CtpBar::data_type(self.kind), self.source, None);
        Ok(())
    }

    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        ensure!(bar == &self.expected.bar(), "Unexpected simulated Bar");
        self.evidence.borrow_mut().order.push("Bar");
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let bar = data
            .data
            .as_any()
            .downcast_ref::<CtpBar>()
            .ok_or_else(|| anyhow::anyhow!("Expected CtpBar"))?;
        ensure!(
            bar == &self.expected && self.clock().timestamp_ns() == bar.ts_init,
            "Unexpected CtpBar or visibility time"
        );
        {
            let mut evidence = self.evidence.borrow_mut();
            evidence.order.push("CtpBar");
            evidence.has_matching_bar = self.cache().bar(&self.kind) == Some(bar.bar());
        }
        let order = self.order().market(
            self.kind.instrument_id(),
            OrderSide::Buy,
            Quantity::from(1),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        self.submit_order(order, None, None, None)
    }
}

pub fn storage(path: &Path, write: bool) -> Result<()> {
    let kind = "rb2701-XSGE.CTP-1-MINUTE-LAST-EXTERNAL".parse()?;
    let price = Price::from("3100.00");
    let bar = CtpBar::new(
        Bar::new(
            kind,
            price,
            price,
            price,
            price,
            Quantity::from(12),
            ts("09:01:00")?,
            ts("09:01:02")?,
        ),
        Quantity::from(0),
    )?;
    CtpBar::register_json()?;
    if write {
        let [_, Data::Custom(data)] = bar.into_backtest_data() else {
            unreachable!()
        };
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        serde_json::to_writer(&file, &data)?;
        file.sync_all()?;
    } else {
        let data = CustomData::from_json_bytes(&std::fs::read(path)?)?;
        ensure!(
            CtpBar::parse_data_type(&data.data_type)? == kind
                && data.data.as_any().downcast_ref::<CtpBar>() == Some(&bar),
            "JSON envelope or OHLCVI differs"
        );
    }
    println!("PASS CtpBar JSON write={write}");
    Ok(())
}

pub fn run(paired: bool, from_driver: bool) -> Result<()> {
    let instrument = parse_future(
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
    )?;
    let id = instrument.id;
    let kind = format!("{id}-1-MINUTE-LAST-EXTERNAL").parse()?;
    let mut engine = BacktestEngine::new(BacktestEngineConfig {
        logging: replay_logging()?,
        ..Default::default()
    })?;
    engine.add_venue(
        SimulatedVenueConfig::builder()
            .venue(id.venue)
            .oms_type(OmsType::Netting)
            .account_type(AccountType::Margin)
            .book_type(BookType::L1_MBP)
            .starting_balances(vec![Money::from("1000000 CNY")])
            .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
            .build()?,
    )?;
    engine.add_instrument(&instrument.clone().into())?;
    let make = |event: &str, init: &str| {
        let p = Price::from("3100");
        CtpBar::new(
            Bar::new(kind, p, p, p, p, Quantity::from(10), ts(event)?, ts(init)?),
            Quantity::from(12),
        )
    };
    let mut current = make("09:01:00", "09:01:02")?;
    let future = make("09:02:00", "09:02:02")?;
    let client_id = ClientId::from("CTP-REPLAY");
    let mut driver_status = None;
    let data = if from_driver {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let calendar = Arc::new(TradingCalendar::load(
            &root.join("test_data/trading-calendar"),
        )?);
        let (client, feed) = CtpReplayDataClient::new(
            client_id,
            vec![instrument],
            calendar,
            engine.kernel().clock.clone(),
        )?;
        engine.kernel().data_engine.borrow_mut().register_client(
            DataClientAdapter::new(client_id, None, false, false, Box::new(client)),
            None,
        );
        let (driver, status) = CtpReplayDriver::new(
            DataActorConfig {
                actor_id: Some(ActorId::from("CtpReplayDriver-001")),
                ..Default::default()
            },
            feed,
        )?;
        engine.add_actor(driver)?;
        driver_status = Some(status);
        current.volume = Quantity::from(1);
        [("08:59:00", 0), ("09:00:00", 1), ("09:00:59", 1)]
            .into_iter()
            .map(|(time, volume)| {
                let mut source = input(id, time, volume)?;
                source.0.open_interest = Some(12.0);
                Ok(source.into_data())
            })
            .collect::<Result<Vec<_>>>()?
    } else if paired {
        let history = CtpBarHistory::from_approved(
            vec![CtpHistorySeries {
                bar_type: kind,
                start: current.ts_event,
                end: future.ts_event,
                source: "controlled backtest fixture".into(),
                rows: vec![
                    CtpHistoryRow::Standard(current.bar()),
                    CtpHistoryRow::Extended(current.clone()),
                    CtpHistoryRow::Extended(future.clone()),
                ],
            }],
            NonZeroUsize::new(10).unwrap(),
        )?;
        history.backtest_data(kind, current.ts_event, future.ts_event, future.ts_init)?
    } else {
        [current.clone(), future]
            .into_iter()
            .map(|bar| {
                let [_, extension] = bar.into_backtest_data();
                extension
            })
            .collect()
    };
    let evidence = Rc::new(RefCell::new(Evidence::default()));
    engine.add_strategy(BuyOnCtpBar {
        core: StrategyCore::new(StrategyConfig::default()),
        kind,
        expected: current,
        source: from_driver.then_some(client_id),
        evidence: evidence.clone(),
    })?;
    let input_count = u64::try_from(data.len())?;
    engine.add_data(data, Some(ClientId::from("CTP")), true, true)?;
    let start = if from_driver { "08:59:00" } else { "09:00:00" };
    engine.run(Some(ts(start)?), Some(ts("09:01:30")?), None, false)?;
    if let Some(status) = driver_status {
        status.ensure_complete(input_count)?;
    }
    let evidence = evidence.borrow();
    let expected: &[&str] = if paired || from_driver {
        &["Bar", "CtpBar"]
    } else {
        &["CtpBar"]
    };
    ensure!(
        evidence.order == expected
            && evidence.has_matching_bar == (paired || from_driver)
            && evidence.fills == usize::from(paired),
        "Unexpected matching evidence: {evidence:?}"
    );
    println!(
        "PASS simulated CtpBar matching paired={paired} from_driver={from_driver} {evidence:?}"
    );
    Ok(())
}
