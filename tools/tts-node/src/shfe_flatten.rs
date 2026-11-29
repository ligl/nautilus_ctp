//! Observe commands from the actual strategy APIs without placing any broker orders.
use super::*;
use nautilus_common::actor::DataActor;
use nautilus_core::UUID4;
use nautilus_live::node::NodeRunMode;
use nautilus_model::{
    enums::OmsType,
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, InstrumentId, TraderId},
    instruments::{Instrument, InstrumentAny},
    position::Position,
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use std::cell::Cell;

const POS: [&str; 2] = ["LOCAL-FLATTEN-LONG", "LOCAL-FLATTEN-SHORT"];
const STRATEGY: &str = "CloseAllProbe-001";
const SYMBOL: &str = "rb2510";
const SOURCE_REQUESTS: [(i32, &str); 4] = [(63, "50"), (63, "51"), (133, "52"), (133, "53")];

#[derive(Debug)]
struct ProbeStrategy {
    core: StrategyCore,
    started: Rc<Cell<bool>>,
    instrument: InstrumentId,
    split: bool,
    lots: [u64; 4],
}

impl DataActor for ProbeStrategy {
    fn on_start(&mut self) -> Result<()> {
        let client = Some(ClientId::from("CTP-PROBE-TRADER"));
        if self.split {
            for (bucket, quantity) in self.lots.into_iter().enumerate().filter(|(_, n)| *n > 0) {
                let idx = bucket % 2;
                let side = if idx == 0 {
                    OrderSide::Sell
                } else {
                    OrderSide::Buy
                };
                let offset = if bucket < 2 {
                    "ctp.offset=CLOSE_YESTERDAY"
                } else {
                    "ctp.offset=CLOSE_TODAY"
                };
                let limit = Price::new(if idx == 0 { 2999.0 } else { 3000.0 }, 0);
                let order = self.order().limit(
                    self.instrument,
                    side,
                    Quantity::from(quantity),
                    limit,
                    Some(TimeInForce::Day),
                    None,
                    None,
                    Some(true),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(vec![offset.into()]),
                    None,
                );
                self.submit_order(order, Some(POS[idx].into()), client, None)?;
            }
        } else {
            self.close_all_positions(self.instrument, None, client, None, None, None, None, None)?;
        }
        self.started.set(true);
        Ok(())
    }
}
nautilus_strategy!(ProbeStrategy);

fn positions(
    events: &[Value],
    account: AccountId,
    instrument: &InstrumentAny,
    lots: [u64; 4],
) -> Result<[Option<Position>; 2]> {
    let mut output: [Option<Position>; 2] = [None, None];
    for (i, (request, reference)) in SOURCE_REQUESTS.into_iter().enumerate() {
        let matches: Vec<_> = query(events, "trade", request)?
            .into_iter()
            .filter(|e| e["data"]["OrderRef"] == reference)
            .collect();
        if lots[i] == 0 {
            ensure!(
                matches.is_empty(),
                "A supposedly empty bucket has an opening fill"
            );
            continue;
        }
        let [event] = matches.as_slice() else {
            anyhow::bail!("Missing opening execution for {reference}");
        };
        let trade = &event["data"];
        let side = if i % 2 == 0 {
            OrderSide::Buy
        } else {
            OrderSide::Sell
        };
        ensure!(
            trade["InstrumentID"] == SYMBOL
                && trade["ExchangeID"] == "SHFE"
                && trade["OffsetFlag"] == "0"
                && trade["Volume"] == lots[i]
                && trade["Direction"] == if i % 2 == 0 { "0" } else { "1" },
            "Opening trade disagrees with the held date and side"
        );
        let id = instrument.id();
        let timestamp = shanghai_time(text(trade, "TradeDate")?, text(trade, "TradeTime")?, 0)?;
        let fill = OrderFilled::new(
            TraderId::from("CTPCAPTURE-001"),
            STRATEGY.into(),
            id,
            ClientOrderId::from(format!("FLATTEN-OPEN-{reference}").as_str()),
            VenueOrderId::from(text(trade, "OrderSysID")?.trim()),
            account,
            TradeId::from(text(trade, "TradeID")?.trim()),
            side,
            OrderType::Limit,
            Quantity::from(lots[i]),
            Price::from_decimal_dp(decimal(trade, "Price")?, 0)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            timestamp,
            received(event)?,
            true,
            Some(POS[i % 2].into()),
            None,
            None,
        );
        if let Some(position) = &mut output[i % 2] {
            position.apply(&fill);
        } else {
            output[i % 2] = Some(Position::new(instrument, fill));
        }
    }
    Ok(output)
}

pub(crate) async fn run(capture: &str, mode: &str, output: &Path) -> Result<()> {
    ensure!(
        matches!(mode, "generic" | "split" | "generic-no-quote"),
        "Invalid flatten observation mode"
    );
    let split = mode == "split";
    let no_quote = mode == "generic-no-quote";
    let summary: Value =
        serde_json::from_slice(&fs::read(Path::new(capture).join("summary.json"))?)?;
    let events = crate::read_only::strategy_bridge::rows(capture)?;
    ensure!(
        summary["status"] == "PASS"
            && summary["mode"] == "flatten"
            && events.len() == summary["events"],
        "Invalid LocalCTP flatten capture"
    );
    let lots: [u64; 4] = serde_json::from_value(summary["initial"].clone())?;
    let totals = [lots[0] + lots[2], lots[1] + lots[3]];
    let expected = if split {
        lots.iter().filter(|q| **q > 0).count()
    } else {
        totals.iter().filter(|q| **q > 0).count()
    };
    let mut account = one(&events, "account", 44)?.clone();
    // Scoped command-observation account. All orders are reduce-only and disabled at transport.
    account["data"]["CurrencyID"] = json!("CNY");
    account["data"]["Balance"] = account["data"]["Available"].clone();
    let mut replay = Replay::with_risk_account(events.clone(), SYMBOL, &account, true)?;
    let id = replay.instrument.id;
    let trading_account = replay.account.account_id;
    let instrument = InstrumentAny::from(replay.instrument.clone());
    let positions = positions(&events, trading_account, &instrument, lots)?;
    let quote = replay
        .quotes
        .last()
        .context("No captured LocalCTP quote")?
        .clone();
    replay.execution_mass = Some(Ok(ExecutionMassStatus::new(
        ClientId::from("CTP-PROBE-TRADER"),
        trading_account,
        id.venue,
        replay.account.ts_init,
        None,
    )));
    let (mut node, link) = build_node_with_database(replay, "LocalCTP-CloseAll-Observation", None)?;
    if !no_quote {
        node.kernel().cache().borrow_mut().add_quote(quote)?;
    }
    for (side, position) in positions.into_iter().enumerate() {
        if let Some(position) = position {
            ensure!(
                position.quantity == Quantity::from(totals[side]),
                "Core position does not match native fills"
            );
            node.kernel()
                .cache()
                .borrow_mut()
                .add_position_without_order(&position, OmsType::Hedging)?;
        }
    }
    let started = Rc::new(Cell::new(false));
    node.add_strategy(ProbeStrategy {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some(STRATEGY.into()),
            ..Default::default()
        }),
        started: started.clone(),
        instrument: id,
        split,
        lots,
    })?;
    let handle = node.handle();
    let monitor = async {
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            while !started.get()
                || (!no_quote && link.count("Trader", "submit_rejected") < expected)
            {
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            // Let queued execution commands drain before checking the exact total.
            tokio::time::sleep(Duration::from_millis(15)).await;
        })
        .await
        .context("Strategy did not reach the observing execution client");
        handle.stop();
        result
    };
    let (lifecycle, monitor) = tokio::join!(node.run_with_mode(NodeRunMode::Hosted), monitor);
    lifecycle?;
    monitor?;
    let observed: Vec<_> = link
        .journal
        .borrow()
        .iter()
        .filter(|e| e["kind"] == "submit_rejected")
        .map(|e| e["order"].clone())
        .collect();
    let mut denied_orders = 0;
    if no_quote {
        let cache = node.kernel().cache();
        let cache = cache.borrow();
        let orders = cache.orders(None, Some(&id), None, None, None);
        denied_orders=orders.iter().filter(|order|order.events().iter().any(|event| {
            matches!(event, OrderEventAny::Denied(denied) if denied.reason.as_str().contains("MARKET_PRICE_UNAVAILABLE"))
        })).count();
        ensure!(
            denied_orders == expected && observed.is_empty(),
            "Missing quote did not lead to the expected safe rejection"
        );
    }
    node.dispose();
    if no_quote {
        fs::write(
            output,
            serde_json::to_vec_pretty(&json!({"case":summary["case"],"mode":mode,
            "denied_orders":denied_orders,"reason":"MARKET_PRICE_UNAVAILABLE","broker_sends":0,"assertions":"PASS"}))?,
        )?;
        return Ok(());
    }
    ensure!(
        observed.len() == expected,
        "Unexpected number of strategy commands"
    );
    for entry in &observed {
        ensure!(
            entry["reduce_only"] == true && entry["strategy_id"] == STRATEGY,
            "Command lost reduce-only or strategy ownership"
        );
    }
    for (side, position) in POS.iter().enumerate() {
        let direction = if side == 0 { "SELL" } else { "BUY" };
        let commands: Vec<_> = observed
            .iter()
            .filter(|e| e["position_id"] == *position)
            .collect();
        ensure!(
            commands.iter().all(|e| e["side"] == direction),
            "Position closed with the wrong side"
        );
        if split {
            for (bucket, tag) in [
                (side, "ctp.offset=CLOSE_YESTERDAY"),
                (side + 2, "ctp.offset=CLOSE_TODAY"),
            ] {
                let tagged: Vec<_> = commands
                    .iter()
                    .copied()
                    .filter(|e| e["tags"] == json!([tag]))
                    .collect();
                let quantity = lots[bucket];
                if quantity == 0 {
                    ensure!(tagged.is_empty(), "Order was sent for an empty bucket");
                } else {
                    ensure!(
                        matches!(tagged.as_slice(),[o] if o["quantity"]==quantity.to_string() && o["order_type"]=="LIMIT"),
                        "Strategy child differs from native date bucket"
                    );
                }
            }
        } else {
            let quantity = totals[side];
            if quantity == 0 {
                ensure!(commands.is_empty(), "Command was sent for empty side");
            } else {
                ensure!(
                    matches!(commands.as_slice(),[o] if o["quantity"]==quantity.to_string() && o["order_type"]=="MARKET" && o["tags"].is_null()),
                    "Generic close-all behavior differs from its pinned contract"
                );
            }
        }
    }
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({
            "case":summary["case"],"scope":"TRANSPORT_OBSERVATION","mode":mode,
            "initial":lots,"commands":observed,"broker_sends":0,"assertions":"PASS",
        }))?,
    )?;
    Ok(())
}
