//! Verifies CTP market data through the standard Rust LiveNode, without order access.

#[cfg(not(any(feature = "openctp", feature = "ctp")))]
fn main() {
    eprintln!("Use default features (CTP 6.7.13), or --no-default-features --features openctp");
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    native::run().await
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
#[path = "support/instrument_capture.rs"]
mod instrument_capture;

#[cfg(any(feature = "openctp", feature = "ctp"))]
mod native {
    use std::{
        cell::RefCell, collections::HashSet, env, num::NonZeroUsize, path::Path, rc::Rc, sync::Arc,
        time::Duration,
    };

    use anyhow::{Context, Result, ensure};
    use nautilus_common::{
        actor::DataActor, enums::Environment, live::dst::time, messages::system::SocketStateChanged,
        msgbus::{self, MessagingSwitchboard},
    };
    use nautilus_ctp::{
        calendar::TradingCalendar,
        common::enums::CtpExchange,
        config::{
            CtpAuthentication, CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig,
            CtpFrontConfig, CtpMarketDataMode, CtpSettledExecutionHistory, CtpSettledTradeFee, CtpTraderConfig,
        },
        factories::{CtpDataClientFactory, CtpExecutionClientFactory},
        market_data::CtpTick,
    };
    use nautilus_live::{
        builder::LiveNodeBuilder,
        config::LiveNodeConfig,
        node::{LiveNodeHandle, NodeRunMode},
    };
    use nautilus_model::{
        data::{Bar, BarType, CustomData, OrderBookDeltas, OrderBookDepth, QuoteTick, TradeTick},
        enums::{BarAggregation, BookAction, BookType, RecordFlag},
        events::OrderEventAny,
        identifiers::{AccountId, ClientId, InstrumentId},
        instruments::InstrumentAny,
        orderbook::OrderBook,
        orders::Order,
        reports::ExecutionMassStatus,
    };
    use nautilus_trading::{
        nautilus_strategy,
        strategy::{StrategyConfig, StrategyCore},
    };
    use rust_decimal::Decimal;
    use serde_json::Value;

    #[derive(Debug)]
    struct QuoteConsumer {
        core: StrategyCore,
        handle: LiveNodeHandle,
        routes: Vec<(InstrumentId, Option<ClientId>)>,
        account_id: Option<AccountId>,
        received: Rc<RefCell<HashSet<InstrumentId>>>,
        observe: bool,
        expected_recovered_position: Option<Decimal>,
        inspect_recovery: bool,
        bar_subscriptions: Vec<(BarType, Option<ClientId>)>,
        bar_received: Rc<RefCell<HashSet<BarType>>>,
        trade_route: Option<(InstrumentId, Option<ClientId>)>,
        trade_received: Rc<RefCell<bool>>,
        raw_route: Option<(InstrumentId, Option<ClientId>)>,
        raw_received: Rc<RefCell<bool>>,
        book_route: Option<(InstrumentId, Option<ClientId>, NonZeroUsize)>,
        book_received: Rc<RefCell<bool>>,
        delta_route: Option<(InstrumentId, Option<ClientId>, NonZeroUsize)>,
        delta_received: Rc<RefCell<bool>>,
        reconstructed_book: Option<OrderBook>,
        book_once: bool,
        book_managed: bool,
        book_interval: Option<NonZeroUsize>,
    }

    fn observation_ns() -> Option<u128> {
        if env::var("CTP_TEST_DELIVERY_LATENCY").as_deref() != Ok("1") {
            return None;
        }
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .ok().map(|duration| duration.as_nanos())
    }

    fn print_delivery(kind: &str, event: u64, init: u64, delivered: Option<u128>) {
        if let Some(at) = delivered {
            println!("CTP probe delivery {kind} event_ns={event} init_ns={init} actor_ns={at}");
        }
    }

    impl QuoteConsumer {
        fn unsubscribe_book(&mut self) {
            if let Some((id, client_id, _)) = self.book_route.take() {
                if let Some(interval) = self.book_interval {
                    self.unsubscribe_book_at_interval(id, interval, client_id, None);
                } else {
                    self.unsubscribe_book_depth(id, client_id, None);
                }
            }
        }

        fn record_book(&mut self) {
            *self.book_received.borrow_mut() = true;
            if self.book_once {
                self.unsubscribe_book();
            }
            self.stop_after_expected_data();
        }

        fn stop_after_expected_data(&self) {
            if !self.observe
                && self.received.borrow().len() == self.routes.len()
                && self.bar_received.borrow().len() == self.bar_subscriptions.len()
                && (self.trade_route.is_none() || *self.trade_received.borrow())
                && (self.raw_route.is_none() || *self.raw_received.borrow())
                && (self.book_route.is_none() || *self.book_received.borrow())
                && (self.delta_route.is_none() || *self.delta_received.borrow())
            {
                self.handle.stop();
            }
        }

        fn print_recovery(&self, id: InstrumentId) -> Result<()> {
            let cache = self.cache();
            let positions =
                cache.positions_open(None, Some(&id), None, self.account_id.as_ref(), None);
            let orders = cache.orders(None, Some(&id), None, self.account_id.as_ref(), None);
            let mut fills = Vec::new();
            for order in &orders {
                for event in order.events() {
                    if let OrderEventAny::Filled(fill) = event {
                        fills.push(serde_json::json!({
                            "order_id": fill.venue_order_id.as_str(),
                            "trade_id": fill.trade_id.as_str(),
                            "quantity": fill.last_qty.to_string(),
                            "price": fill.last_px.to_string(),
                            "commission": fill.commission.context("Recovered fill omitted commission")?.to_string(),
                        }));
                    }
                }
            }
            let positions: Vec<_> = positions
                .iter()
                .map(|position| serde_json::json!({
                    "quantity": position.signed_decimal_qty().to_string(),
                    "trade_count": position.trade_ids.len(),
                    "commission": position.commissions.values().map(|fee| fee.as_decimal()).sum::<Decimal>().to_string(),
                }))
                .collect();
            println!(
                "CTP recovery {}",
                serde_json::json!({
                    "instrument": id.to_string(), "positions": positions,
                    "order_count": orders.len(), "fills": fills,
                })
            );
            Ok(())
        }
    }

    impl DataActor for QuoteConsumer {
        fn on_start(&mut self) -> Result<()> {
            if self.observe {
                self.subscribe_socket_state(None, None, None);
            }
            for (id, client_id) in self.routes.clone() {
                self.subscribe_quotes(id, client_id, None);
            }
            for (bar_type, client_id) in self.bar_subscriptions.clone() {
                self.subscribe_bars(bar_type, client_id, None);
            }
            if let Some((id, client_id)) = self.trade_route {
                self.subscribe_trades(id, client_id, None);
            }
            if let Some((id, client_id)) = self.raw_route {
                self.subscribe_data(CtpTick::data_type(id), client_id, None);
            }
            if let Some((id, client_id, depth)) = self.delta_route {
                self.subscribe_book_deltas(id, BookType::L2_MBP, Some(depth), client_id, true, None);
            }
            if let Some((id, client_id, depth)) = self.book_route {
                if let Some(interval) = self.book_interval {
                    self.subscribe_book_at_interval(
                        id,
                        BookType::L2_MBP,
                        Some(depth),
                        interval,
                        client_id,
                        None,
                    );
                } else {
                    self.subscribe_book_depth(
                        id,
                        BookType::L2_MBP,
                        Some(depth),
                        client_id,
                        self.book_managed,
                        None,
                    );
                }
            }
            Ok(())
        }

        fn on_socket_state(&mut self, event: &SocketStateChanged) -> Result<()> {
            println!("CTP socket {} {:?}", event.endpoint, event.state);
            Ok(())
        }

        fn on_stop(&mut self) -> Result<()> {
            for (bar_type, client_id) in self.bar_subscriptions.clone() {
                self.unsubscribe_bars(bar_type, client_id, None);
            }
            for (id, client_id) in self.routes.clone() {
                self.unsubscribe_quotes(id, client_id, None);
            }
            if let Some((id, client_id)) = self.trade_route {
                self.unsubscribe_trades(id, client_id, None);
            }
            if let Some((id, client_id)) = self.raw_route {
                self.unsubscribe_data(CtpTick::data_type(id), client_id, None);
            }
            if let Some((id, client_id, _)) = self.delta_route {
                let reconstructed = self.reconstructed_book.as_ref().context("Missing reconstructed book")?;
                {
                    let cache = self.cache();
                    let managed = cache.order_book(&id).context("Missing delta-managed CTP book")?;
                    ensure!(managed.best_bid_price() == reconstructed.best_bid_price()
                        && managed.best_ask_price() == reconstructed.best_ask_price()
                        && managed.best_bid_size() == reconstructed.best_bid_size()
                        && managed.best_ask_size() == reconstructed.best_ask_size(),
                        "Managed CTP book and delta reconstruction differ");
                }
                println!("CTP delta cache matched {id}");
                self.unsubscribe_book_deltas(id, client_id, None);
            }
            self.unsubscribe_book();
            Ok(())
        }

        fn on_book_deltas(&mut self, batch: &OrderBookDeltas) -> Result<()> {
            print_delivery("deltas", batch.ts_event.as_u64(), batch.ts_init.as_u64(), observation_ns());
            ensure!(self.delta_route.is_some_and(|(id, _, _)| id == batch.instrument_id),
                "Received unexpected CTP book deltas");
            ensure!(batch.deltas.last().is_some_and(|delta| RecordFlag::F_LAST.matches(delta.flags)),
                "Missing CTP delta batch terminator");
            let clears = batch.deltas.iter().filter(|delta| delta.action == BookAction::Clear).count();
            ensure!(clears == 0 || (clears == 1 && batch.deltas.first().is_some_and(|d| d.action == BookAction::Clear)),
                "Misplaced or duplicated CTP Clear");
            if clears == 1 {
                ensure!(batch.deltas.iter().skip(1).all(|d| d.action == BookAction::Add
                    && RecordFlag::F_SNAPSHOT.matches(d.flags)), "Invalid CTP snapshot rebuild");
            }
            let book = self.reconstructed_book.as_mut().context("Missing reconstructed CTP book")?;
            book.apply_deltas(batch)?;
            println!("CTP deltas {} event_ns={} clear={} bid={} ask={} bid_size={} ask_size={}",
                batch.instrument_id, batch.ts_event.as_u64(), clears,
                book.best_bid_price().map(|v| v.to_string()).unwrap_or_else(|| "none".into()),
                book.best_ask_price().map(|v| v.to_string()).unwrap_or_else(|| "none".into()),
                book.best_bid_size().map(|v| v.to_string()).unwrap_or_else(|| "none".into()),
                book.best_ask_size().map(|v| v.to_string()).unwrap_or_else(|| "none".into()));
            *self.delta_received.borrow_mut() = true;
            self.stop_after_expected_data();
            Ok(())
        }

        fn on_book_depth(&mut self, book: &OrderBookDepth) -> Result<()> {
            print_delivery("depth", book.ts_event.as_u64(), book.ts_init.as_u64(), observation_ns());
            ensure!(
                self.book_route
                    .is_some_and(|(id, _, _)| id == book.instrument_id),
                "Received an unexpected CTP book snapshot"
            );
            let levels = |orders: &[nautilus_model::data::BookOrder]| {
                orders
                    .iter()
                    .map(|order| format!("{}@{}", order.price, order.size))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            println!(
                "CTP book {} bids=[{}] asks=[{}] event_ns={}",
                book.instrument_id,
                levels(&book.bids),
                levels(&book.asks),
                book.ts_event
            );
            if env::var("CTP_TEST_SOAK_RECEIPTS").as_deref() == Ok("1") {
                println!("CTP probe receipt book {} event_ns={} init_ns={}",
                         book.instrument_id, book.ts_event.as_u64(), book.ts_init.as_u64());
            }
            if self.book_managed {
                let cache = self.cache();
                let cached = cache
                    .order_book(&book.instrument_id)
                    .context("Missing managed CTP book")?;
                ensure!(
                    cached.best_bid_price() == book.bids.first().map(|order| order.price)
                        && cached.best_ask_price() == book.asks.first().map(|order| order.price)
                        && cached.best_bid_size() == book.bids.first().map(|order| order.size)
                        && cached.best_ask_size() == book.asks.first().map(|order| order.size),
                    "Managed CTP book and depth snapshot differ"
                );
                println!(
                    "CTP managed book {} event_ns={}",
                    book.instrument_id, cached.ts_last
                );
            }
            self.record_book();
            Ok(())
        }

        fn on_book(&mut self, book: &OrderBook) -> Result<()> {
            ensure!(
                self.book_route
                    .is_some_and(|(id, _, _)| id == book.instrument_id),
                "Received an unexpected periodic CTP book"
            );
            println!(
                "CTP periodic book {} bid={:?} ask={:?} event_ns={}",
                book.instrument_id,
                book.best_bid_price(),
                book.best_ask_price(),
                book.ts_last
            );
            self.record_book();
            Ok(())
        }

        fn on_trade(&mut self, trade: &TradeTick) -> Result<()> {
            print_delivery("trade", trade.ts_event.as_u64(), trade.ts_init.as_u64(), observation_ns());
            ensure!(
                self.trade_route
                    .is_some_and(|(id, _)| id == trade.instrument_id),
                "Received an unexpected CTP trade tick"
            );
            println!(
                "CTP trade {} trade_id={} price={} size={} event_ns={}",
                trade.instrument_id, trade.trade_id, trade.price, trade.size, trade.ts_event,
            );
            *self.trade_received.borrow_mut() = true;
            self.stop_after_expected_data();
            Ok(())
        }

        fn on_data(&mut self, custom: &CustomData) -> Result<()> {
            let delivered = observation_ns();
            let raw = custom
                .data
                .as_any()
                .downcast_ref::<CtpTick>()
                .context("Unexpected CTP custom data type")?;
            ensure!(
                self.raw_route
                    .is_some_and(|(id, _)| id == raw.instrument_id),
                "Unexpected CTP raw instrument"
            );
            print_delivery("raw", raw.exchange_timestamp.unwrap_or(raw.ts_init).as_u64(),
                raw.ts_init.as_u64(), delivered);
            println!(
                "CTP raw {} volume={} last={:?} event_ns={:?}",
                raw.instrument_id,
                raw.volume,
                raw.last_price,
                raw.exchange_timestamp.map(|ts| ts.as_u64())
            );
            if env::var("CTP_TEST_SOAK_RECEIPTS").as_deref() == Ok("1") {
                if let Some(event) = raw.exchange_timestamp {
                    println!("CTP probe receipt raw {} event_ns={} init_ns={}",
                             raw.instrument_id, event.as_u64(), raw.ts_init.as_u64());
                }
            }
            *self.raw_received.borrow_mut() = true;
            self.stop_after_expected_data();
            Ok(())
        }

        fn on_bar(&mut self, bar: &Bar) -> Result<()> {
            print_delivery("bar", bar.ts_event.as_u64(), bar.ts_init.as_u64(), observation_ns());
            ensure!(
                self.bar_subscriptions
                    .iter()
                    .any(|(bar_type, _)| *bar_type == bar.bar_type),
                "Received an unexpected CTP bar"
            );
            println!(
                "CTP bar {} event_ns={} open={} high={} low={} close={} volume={}",
                bar.bar_type,
                bar.ts_event.as_u64(),
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.volume
            );
            if env::var("CTP_TEST_BAR_PUBLICATION").as_deref() == Ok("1") {
                println!("CTP probe bar publication {} event_ns={} init_ns={}",
                    bar.bar_type, bar.ts_event.as_u64(), bar.ts_init.as_u64());
            }
            self.bar_received.borrow_mut().insert(bar.bar_type);
            self.stop_after_expected_data();
            Ok(())
        }

        fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
            print_delivery("quote", quote.ts_event.as_u64(), quote.ts_init.as_u64(), observation_ns());
            let id = quote.instrument_id;
            ensure!(
                self.routes.iter().any(|(instrument, _)| *instrument == id),
                "Unexpected quote instrument {id}"
            );
            if !self.observe && self.received.borrow().contains(&id) {
                return Ok(());
            }
            ensure!(
                self.cache().instrument(&id).is_some(),
                "Quote for {id} arrived before definition"
            );
            if let Some(account_id) = &self.account_id {
                let cache = self.cache();
                let account = cache.account(account_id)
                    .context("Read-only CTP account bootstrap was not visible in Nautilus")?;
                // Validate the actual Core-applied native account event,
                // not only the adapter's locally constructed projection.
                if !self.received.borrow().contains(&id) {
                    let state = account.events().into_iter().rev()
                        .find(|state| state.info.as_ref().is_some_and(|info| info.get("ctp_account").is_some()))
                        .context("Missing CTP account observation in Core")?;
                    let raw = state.info.as_ref().and_then(|info| info.get("ctp_account"))
                        .context("Missing CTP account metadata")?;
                    ensure!(
                        state.is_reported
                            && raw["schema_version"] == 2
                            && raw["currency_id"] == "CNY"
                            && raw["received_at_ns"].as_u64() == Some(state.ts_event.as_u64())
                            && raw["balance"].is_string()
                            && raw["available"].is_string()
                            && raw["position_profit"].is_string()
                            && raw["margin_projection"] == "unmapped",
                        "CTP account observation changed across the Core boundary"
                    );
                    println!("CTP account facts visible in Nautilus");
                    if env::var("CTP_TEST_RATE_FACTS").as_deref() == Ok("1") {
                        let rates = state.info.as_ref().and_then(|info| info.get("ctp_rates"))
                            .context("Missing CTP rate observations in Core")?;
                        let rows = rates["contracts"].as_array().context("Missing contract rate rows")?;
                        let row = rows.iter().find(|row| row["instrument_id"] == id.to_string())
                            .context("Missing requested contract rate")?;
                        ensure!(
                            rates["schema_version"] == 1
                                && rates["login_trading_day"] == raw["trading_day"]
                                && rates["effective_time_verified"] == false
                                && row["multiplier"].as_i64().is_some_and(|value| value > 0)
                                && row["margin"]["received_at_ns"].as_u64().is_some()
                                && row["commission"]["received_at_ns"].as_u64().is_some(),
                            "CTP rate observation changed across the Core boundary"
                        );
                        if env::var("CTP_FIXTURE_VERIFY_RATE_VALUES").as_deref() == Ok("1") {
                            ensure!(
                                row["margin"]["investor_range"] == "single"
                                    && row["margin"]["exchange_reported"] == false
                                    && row["margin"]["rate"]["long"]["by_money"] == "0.16"
                                    && row["margin"]["rate"]["short"]["by_volume"].is_null()
                                    && row["commission"]["investor_range"] == "all"
                                    && row["commission"]["exchange_reported"] == true
                                    && row["commission"]["rate"]["close_today"]["by_money"] == "0.000101"
                                    && rates["broker_params"]["currency_id"] == "RMB"
                                    && rates["broker_params"]["margin_price_type"] == "4",
                                "CTP fixture rate values differ from the native input"
                            );
                        }
                        println!("CTP rate facts visible in Nautilus: {id}");
                    }
                }
                println!("CTP account bootstrap visible in Nautilus");
            }
            if let Some(expected) = self.expected_recovered_position {
                let cache = self.cache();
                let positions =
                    cache.positions_open(None, Some(&id), None, self.account_id.as_ref(), None);
                ensure!(positions.len() == 1, "Expected one recovered position");
                let position = &positions[0];
                ensure!(
                    position.signed_decimal_qty() == expected && position.trade_ids.len() == 1,
                    "Recovered positions or trades differ from the expected fixture"
                );
                let commission: Decimal = position
                    .commissions
                    .values()
                    .map(|value| value.as_decimal())
                    .sum();
                let orders = cache.orders(None, Some(&id), None, self.account_id.as_ref(), None);
                ensure!(orders.len() == 1, "Expected one recovered external order");
                let venue_order_id = orders[0]
                    .venue_order_id()
                    .context("Recovered order has no venue identity")?;
                let trade_id = position
                    .trade_ids
                    .iter()
                    .next()
                    .context("Recovered position has no trade identity")?;
                let fill_price = orders[0]
                    .avg_px()
                    .context("Recovered order has no execution price")?;
                println!(
                    "CTP restored {} lot(s), 1 trade, 1 external order, commission={commission}, order={venue_order_id}, trade={trade_id}, fill_price={}",
                    position.quantity,
                    fill_price.normalize()
                );
            }
            if self.inspect_recovery {
                self.print_recovery(id)?;
            }
            println!(
                "{} bid={} ask={} event_ns={}",
                id, quote.bid_price, quote.ask_price, quote.ts_event
            );
            if env::var("CTP_TEST_SOAK_RECEIPTS").as_deref() == Ok("1") {
                println!("CTP probe receipt quote {} event_ns={} init_ns={}",
                         id, quote.ts_event.as_u64(), quote.ts_init.as_u64());
            }
            self.received.borrow_mut().insert(id);
            self.stop_after_expected_data();
            Ok(())
        }
    }
    nautilus_strategy!(QuoteConsumer, {});

    fn setting(key: &str) -> Result<String> {
        let value = env::var(key).with_context(|| format!("set {key}"))?;
        ensure!(!value.is_empty(), "{key} must be nonempty");
        Ok(value)
    }

    fn read_settled_fees() -> Result<Vec<CtpSettledTradeFee>> {
        let Some(file) = env::var_os("CTP_TEST_SETTLED_FEES") else {
            return Ok(Vec::new());
        };
        let rows: Vec<Value> = serde_json::from_slice(&std::fs::read(file)?)?;
        rows.iter()
            .map(|row| {
                let get = |key| {
                    row.get(key)
                        .and_then(Value::as_str)
                        .with_context(|| format!("Missing settlement field {key}"))
                };
                Ok(CtpSettledTradeFee {
                    instrument_id: get("instrument_id")?.parse()?,
                    trading_day: get("trading_day")?.into(),
                    trade_id: get("trade_id")?.into(),
                    order_system_id: get("order_system_id")?.into(),
                    quantity: get("quantity")?.parse()?,
                    price: get("price")?.parse()?,
                    commission_cny: get("commission_cny")?.parse()?,
                })
            })
            .collect()
    }

    fn read_settled_history() -> Result<Option<CtpSettledExecutionHistory>> {
        env::var_os("CTP_TEST_SETTLED_HISTORY")
            .map(|file| {
                let evidence: Value = serde_json::from_slice(&std::fs::read(file)?)?;
                let day = evidence
                    .get("for_trading_day")
                    .and_then(Value::as_str)
                    .context("Missing CTP history trading day")?;
                let report: ExecutionMassStatus = serde_json::from_value(
                    evidence
                        .get("report")
                        .cloned()
                        .context("Missing settled CTP execution report")?,
                )?;
                Ok(CtpSettledExecutionHistory {
                    for_trading_day: day.into(),
                    report,
                })
            })
            .transpose()
    }

    pub(super) async fn run() -> Result<()> {
        let inspect_recovery = env::var("CTP_TEST_RECOVERY_DETAILS").as_deref() == Ok("1");
        let test_bar = env::var("CTP_TEST_BAR").unwrap_or_default();
        let test_trade = env::var("CTP_TEST_TRADE").as_deref() == Ok("1");
        let test_raw = env::var("CTP_TEST_RAW").as_deref() == Ok("1");
        let test_deltas = env::var("CTP_TEST_BOOK_DELTAS").as_deref() == Ok("1");
        let test_book = env::var("CTP_TEST_BOOK_DEPTH")
            .ok()
            .map(|value| {
                value
                    .parse::<NonZeroUsize>()
                    .context("Invalid CTP_TEST_BOOK_DEPTH")
            })
            .transpose()?;
        let book_interval = env::var("CTP_TEST_BOOK_INTERVAL_MS")
            .ok()
            .map(|value| {
                value
                    .parse::<NonZeroUsize>()
                    .context("Invalid CTP_TEST_BOOK_INTERVAL_MS")
            })
            .transpose()?;
        let expected_recovered_position = env::var("CTP_TEST_EXPECT_RECOVERED_POSITION")
            .ok()
            .map(|value| value.parse::<Decimal>())
            .transpose()?;
        let observe = env::var("CTP_TEST_OBSERVE_SECS")
            .ok()
            .map(|value| {
                value
                    .parse::<u64>()
                    .context("Invalid CTP_TEST_OBSERVE_SECS")
            })
            .transpose()?;
        ensure!(observe != Some(0), "CTP_TEST_OBSERVE_SECS must be positive");
        let id: InstrumentId = setting("CTP_INSTRUMENT")?.parse()?;
        let mut instruments = match env::var("CTP_PEER_INSTRUMENT") {
            Ok(value) => {
                let peer: InstrumentId = value.parse()?;
                ensure!(
                    id.venue != peer.venue,
                    "CTP peer must use a distinct exchange"
                );
                vec![id, peer]
            }
            Err(env::VarError::NotPresent) => vec![id],
            Err(error) => return Err(error).context("Read CTP_PEER_INSTRUMENT"),
        };
        match env::var("CTP_EXTRA_INSTRUMENTS") {
            Ok(value) => {
                for entry in value.split(',') {
                    let extra: InstrumentId = entry.trim().parse()?;
                    ensure!(
                        !instruments.contains(&extra),
                        "Extra CTP instruments must be unique"
                    );
                    instruments.push(extra);
                }
            }
            Err(env::VarError::NotPresent) => {}
            Err(error) => return Err(error).context("Read CTP_EXTRA_INSTRUMENTS"),
        }
        let instrument_capture = env::var_os("CTP_TEST_INSTRUMENT_CAPTURE");
        let account_id = env::var("CTP_TEST_ACCOUNT_ID")
            .ok()
            .map(AccountId::new_checked)
            .transpose()?;
        ensure!(instrument_capture.is_none() || account_id.is_none(),
                "Recorded instrument bootstrap is MD-only; execution is not allowed");
        let captured = instrument_capture.as_ref()
            .map(|path| super::instrument_capture::load(Path::new(path), &instruments))
            .transpose()?;
        let calendar_dir = env::var_os("CTP_CALENDAR_DIR")
            .unwrap_or_else(|| "config/calendar".into());
        let calendar = Arc::new(TradingCalendar::load(Path::new(&calendar_dir))?);
        let production_mode = setting("CTP_PRODUCTION_MODE")?.parse()?;
        let credentials = CtpCredentials {
            broker_id: setting("CTP_BROKER_ID")?,
            user_id: setting("CTP_USER_ID")?,
            password: setting("CTP_PASSWORD")?.into(),
        };
        let trader = if captured.is_some() {
            None
        } else {
            let authentication = match (
            env::var("CTP_APP_ID").ok().filter(|s| !s.is_empty()),
            env::var("CTP_AUTH_CODE").ok().filter(|s| !s.is_empty()),
        ) {
            (Some(app_id), Some(auth_code)) => Some(CtpAuthentication {
                app_id,
                auth_code: auth_code.into(),
            }),
            (None, None) => None,
            _ => anyhow::bail!("Set both CTP_APP_ID and CTP_AUTH_CODE"),
        };
            Some(CtpTraderConfig {
                front: CtpFrontConfig {
                    library: setting("CTP_TRADER_LIBRARY")?.into(),
                    addresses: vec![setting("CTP_TRADER_FRONT")?],
                    production_mode,
                },
                credentials: credentials.clone(),
                authentication,
            })
        };
        let market_data_mode = match env::var("CTP_TEST_MARKET_DATA_MODE").as_deref() {
            Ok("historical-test") => CtpMarketDataMode::HistoricalTest,
            Ok("live") | Err(env::VarError::NotPresent) => CtpMarketDataMode::Live,
            _ => anyhow::bail!("CTP_TEST_MARKET_DATA_MODE must be live or historical-test"),
        };
        ensure!(market_data_mode == CtpMarketDataMode::Live || test_bar.is_empty(),
            "Historical test fronts do not support live Bar deadlines");
        let ctp = CtpDataClientConfig {
            front: CtpFrontConfig {
                library: setting("CTP_MD_LIBRARY")?.into(),
                addresses: setting("CTP_MD_FRONT")?.split(',').map(|s| s.trim().to_owned()).collect(),
                production_mode,
            },
            credentials,
            instrument_query: trader.clone(),
            instrument_ids: instruments.clone(),
            calendar,
            connect_timeout: Duration::from_secs(12),
            market_data_mode,
        };
        let mut config = LiveNodeConfig {
            trader_id: "CTP-001".into(),
            environment: Environment::Sandbox,
            delay_post_stop: Duration::ZERO,
            // Each MD candidate has its own bootstrap budget; retain the
            // original minimum and leave room for instrument queries/releases.
            timeout_connection: Duration::from_secs(28).max(
                ctp.connect_timeout.saturating_mul(u32::try_from(ctp.front.addresses.len())?.saturating_add(1))
                    .saturating_add(Duration::from_secs(12)),
            ),
            ..Default::default()
        };
        // The Rust LiveNode initializes logging from its config, not
        // implicitly from NAUTILUS_LOG. Respect the probe's explicit spec
        // so Debug-only retained-callback witnesses can actually be observed.
        if env::var_os("NAUTILUS_LOG").is_some() {
            config.logging = nautilus_common::logging::logger::LoggerConfig::from_env()?;
        }
        config.exec_engine.reconciliation = env::var("CTP_TEST_RECONCILE").as_deref() == Ok("1");
        if env::var("CTP_TEST_DERIVED_QUOTES").as_deref() == Ok("1") {
            config.data_engine.emit_quotes_from_book = true;
            config.data_engine.emit_quotes_from_book_depths = true;
        }
        if test_deltas {
            config.data_engine.emit_quotes_from_book = false;
            config.data_engine.emit_quotes_from_book_depths = false;
        }
        if expected_recovered_position.is_some() || inspect_recovery {
            config.exec_engine.generate_missing_orders = false;
        }
        let mut builder = LiveNodeBuilder::from_config(config)?;
        if let Some(account_id) = account_id {
            let mut exchanges = instruments
                .iter()
                .map(|id| CtpExchange::try_from(id.venue))
                .collect::<Result<Vec<_>, _>>()?;
            exchanges.sort_unstable_by_key(|exchange| exchange.as_str());
            exchanges.dedup();
            let execution = CtpExecutionClientConfig {
                trader: trader.context("Missing execution Trader configuration")?,
                exchanges,
                account_id,
                investor_id: setting("CTP_INVESTOR_ID")?,
                native_account_id: setting("CTP_NATIVE_ACCOUNT_ID")?,
                connect_timeout: ctp.connect_timeout,
                rate_instruments: if env::var("CTP_TEST_RATE_FACTS").as_deref() == Ok("1") {
                    instruments.clone()
                } else { Vec::new() },
                settled_trade_fees: read_settled_fees()?,
                settled_execution_history: read_settled_history()?,
                intent_store: None,
            };
            let routing = execution.routing();
            builder = builder.add_exec_client_with_routing(
                None,
                Box::new(CtpExecutionClientFactory),
                Box::new(execution),
                routing,
            )?;
        }
        let routing = ctp.routing();
        builder = builder.add_data_client_with_routing(
            None,
            Box::new(CtpDataClientFactory),
            Box::new(ctp),
            routing,
        )?;
        let routes: Vec<_> = instruments.iter().copied().map(|id| (id, None)).collect();
        let mut node = builder.build()?;
        if let Some(definitions) = captured {
            // The host DataEngine owns Cache writes. Its typed endpoint is
            // registered during node construction, before client connect.
            for definition in definitions {
                let id = definition.id;
                msgbus::send_data(
                    MessagingSwitchboard::data_engine_process_data(),
                    InstrumentAny::from(definition).into(),
                );
                println!("CTP probe preloaded instrument {id}");
            }
            // Missing/rejected metadata cannot silently fall back to Trader:
            // instrument_query=None makes the data client's bootstrap fail.
        }
        let mut bar_subscriptions: Vec<(BarType, Option<ClientId>)> = Vec::new();
        if test_bar == "all" || test_bar == "1" {
            let requested = env::var("CTP_TEST_BAR_PERIODS").unwrap_or_else(|_| "1-MINUTE".into());
            for (instrument_id, route) in &routes {
                if test_bar == "all" || *instrument_id == id {
                    for period in requested.split(',').map(str::trim) {
                        let bar_type: BarType =
                            format!("{instrument_id}-{period}-LAST-EXTERNAL").parse()?;
                        ensure!(
                            matches!(
                                bar_type.spec().aggregation,
                                BarAggregation::Minute
                                    | BarAggregation::Hour
                                    | BarAggregation::Day
                                    | BarAggregation::Week
                            ),
                            "CTP_TEST_BAR_PERIODS requires MINUTE, HOUR, DAY or WEEK periods"
                        );
                        ensure!(
                            !bar_subscriptions
                                .iter()
                                .any(|(subscribed, _)| *subscribed == bar_type),
                            "Duplicate CTP bar subscription {bar_type}"
                        );
                        bar_subscriptions.push((bar_type, *route));
                    }
                }
            }
        }
        let expected_bars = env::var("CTP_TEST_EXPECT_BAR_COUNT")
            .ok().map(|count| count.parse::<usize>()).transpose()?
            .unwrap_or(bar_subscriptions.len());
        ensure!(expected_bars <= bar_subscriptions.len(), "Invalid expected Bar series count");
        let trade_route = if test_trade {
            Some(
                *routes
                    .iter()
                    .find(|(instrument, _)| *instrument == id)
                    .context("Missing CTP trade route")?,
            )
        } else {
            None
        };
        let raw_route = test_raw.then(|| (id, Some(ClientId::from("CTP"))));
        let book_route = test_book
            .map(|depth| {
                let &(id, route) = routes
                    .iter()
                    .find(|(instrument, _)| *instrument == id)
                    .context("Missing CTP book route")?;
                Ok::<_, anyhow::Error>((id, route, depth))
            })
            .transpose()?;
        let delta_route = if test_deltas { Some(book_route.context("CTP_TEST_BOOK_DELTAS requires CTP_TEST_BOOK_DEPTH")?) } else { None };
        let delta_received = Rc::new(RefCell::new(false));
        let default_observation = bar_subscriptions
            .iter()
            .map(|(bar, _)| bar.spec().timedelta().as_secs() as u64)
            .max()
            .map_or(45, |seconds| (2 * seconds + 10).max(180));
        let bar_received = Rc::new(RefCell::new(HashSet::new()));
        let trade_received = Rc::new(RefCell::new(false));
        let raw_received = Rc::new(RefCell::new(false));
        let book_received = Rc::new(RefCell::new(false));
        let received = Rc::new(RefCell::new(HashSet::new()));
        let handle = node.handle();
        node.add_strategy(QuoteConsumer {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("QuoteProbe-001".into()),
                ..Default::default()
            }),
            handle: handle.clone(),
            routes,
            account_id,
            received: Rc::clone(&received),
            observe: observe.is_some(),
            expected_recovered_position,
            inspect_recovery,
            bar_subscriptions,
            bar_received: Rc::clone(&bar_received),
            trade_route,
            trade_received: Rc::clone(&trade_received),
            raw_route,
            raw_received: Rc::clone(&raw_received),
            book_route,
            book_received: Rc::clone(&book_received),
            delta_route,
            delta_received: Rc::clone(&delta_received),
            reconstructed_book: delta_route.map(|(id, _, _)| OrderBook::new(id, BookType::L2_MBP)),
            book_once: env::var("CTP_TEST_BOOK_ONCE").as_deref() == Ok("1"),
            book_managed: env::var("CTP_TEST_BOOK_MANAGED").as_deref() == Ok("1"),
            book_interval,
        })?;
        // Opt-in test controller: an external relay probe can stop the
        // hosted node at a witnessed lifecycle boundary, not a guessed delay.
        let stop_on_signal = env::var("CTP_TEST_STOP_SIGNAL").as_deref() == Ok("1");
        #[cfg(unix)]
        let stop_signal = if stop_on_signal {
            Some(tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())?)
        } else {
            None
        };
        #[cfg(not(unix))]
        ensure!(!stop_on_signal, "CTP_TEST_STOP_SIGNAL requires Unix");
        let stop_requested = async {
            let deadline = time::sleep(Duration::from_secs(observe.unwrap_or(default_observation)));
            #[cfg(unix)]
            if let Some(mut signal) = stop_signal {
                tokio::select! {
                    _ = signal.recv() => println!("CTP probe stop signal received"),
                    () = deadline => {},
                }
                return;
            }
            deadline.await;
        };
        let mut run = std::pin::pin!(node.run_with_mode(NodeRunMode::Hosted));
        tokio::select! {
            result = &mut run => result?,
            () = stop_requested => {
                handle.stop();
                time::timeout(Duration::from_secs(8), &mut run).await.context("CTP node shutdown timed out")??;
            }
        }
        let received = received.borrow();
        for id in instruments {
            ensure!(
                received.contains(&id),
                "No valid quote for {id} reached the strategy"
            );
        }
        ensure!(
            bar_received.borrow().len() == expected_bars,
            "Expected {expected_bars} CTP minute bar series, received {:?}",
            bar_received.borrow()
        );
        ensure!(
            !test_trade || *trade_received.borrow(),
            "No CTP trade tick for {id} reached the strategy"
        );
        ensure!(
            !test_raw || *raw_received.borrow(),
            "No CTP raw snapshot for {id} reached the strategy"
        );
        ensure!(
            test_book.is_none() || *book_received.borrow(),
            "No CTP book snapshot for {id} reached the strategy"
        );
        ensure!(!test_deltas || *delta_received.borrow(), "No CTP book deltas reached the strategy");
        Ok(())
    }
}
