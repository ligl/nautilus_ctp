//! CTP-driven Core position/recovery experiments. All input is explicitly synthetic.
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    cache::CacheView,
    clients::{DataClient, ExecutionClient},
    clock::Clock,
    enums::Environment,
    factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
    live::runner::get_data_event_sender,
    messages::DataEvent,
    msgbus::{self, MessagingSwitchboard},
};
use nautilus_core::{Params, UUID4, UnixNanos};
use nautilus_live::{builder::LiveNodeBuilder, config::LiveNodeConfig, node::LiveNode};
use nautilus_model::{
    accounts::AccountAny,
    data::QuoteTick,
    enums::{
        AccountType, AssetClass, LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType,
        PositionSide, TimeInForce,
    },
    events::{OrderEventAny, account::state::AccountState},
    identifiers::{
        AccountId, ClientId, InstrumentId, PositionId, Symbol, TradeId, TraderId, Venue,
        VenueOrderId,
    },
    instruments::{FuturesContract, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance, Money, Price, Quantity},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

const BASE: u64 = 1_794_300_000_000_000_000;
fn account() -> AccountId {
    AccountId::from("SIMCTP-A")
}
fn client() -> ClientId {
    ClientId::from("CTP-SEMANTIC")
}
fn instrument() -> InstrumentId {
    InstrumentId::from("I.SIMCTP")
}
fn pid(side: &str, enabled: bool) -> Option<PositionId> {
    enabled.then(|| PositionId::from(format!("A-I-{side}").as_str()))
}
fn decimal(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap()
}

fn row_totals(fixture: &Value) -> (i64, i64) {
    let mut totals = (0, 0);
    for row in fixture["target_ctp_rows"].as_array().unwrap() {
        // Only this fixture's declared disjoint-row profile is supported here.
        let quantity = row["Position"].as_i64().unwrap();
        assert!(quantity >= 0 && matches!(text(row, "PositionDate"), "1" | "2"));
        match text(row, "PosiDirection") {
            "2" => totals.0 += quantity,
            "3" => totals.1 += quantity,
            _ => panic!("Unspecified direction in authored fixture"),
        }
    }
    totals
}

#[derive(Clone, Copy)]
struct Variant {
    partial: bool,
    reverse: bool,
    identity: bool,
    avg: bool,
    generate: bool,
    retained: bool,
    reduce_close: bool,
}
impl Variant {
    fn label(self) -> String {
        let base = format!(
            "{}-{}-id{}-avg{}-gen{}-{}",
            if self.partial { "partial" } else { "full" },
            if self.reverse { "SL" } else { "LS" },
            self.identity as u8,
            self.avg as u8,
            self.generate as u8,
            if self.retained { "retained" } else { "empty" }
        );
        if self.reduce_close {
            format!("{base}-reduce-close")
        } else {
            base
        }
    }
    fn value(self) -> Value {
        json!({"history":if self.partial {"partial"}else{"full"},
        "report_order":if self.reverse {"SL"}else{"LS"},"stable_position_identity":self.identity,
        "average_price_present":self.avg,"generate_missing_orders":self.generate,"retained_seed":self.retained,"reduce_only_close_mapping":self.reduce_close})
    }
}

fn mass(fixture: &Value, variant: Variant, seed: bool) -> ExecutionMassStatus {
    let mut m = ExecutionMassStatus::new(
        client(),
        account(),
        Venue::from("SIMCTP"),
        UnixNanos::from(BASE + 10_000_000_000),
        None,
    );
    let rows = if variant.partial && !seed {
        &fixture["partial_history"]
    } else {
        &fixture["full_history"]
    };
    let mut orders = Vec::new();
    let mut fills = Vec::new();
    for row in rows.as_array().unwrap() {
        let quantity = if seed && text(row, "trade_id") == "LT" {
            Quantity::from(text(&fixture["retained_seed"], "long_today_open_quantity"))
        } else {
            Quantity::from(text(row, "quantity"))
        };
        let side = match text(row, "side") {
            "BUY" => OrderSide::Buy,
            "SELL" => OrderSide::Sell,
            _ => unreachable!(),
        };
        let id = VenueOrderId::from(text(row, "order_id"));
        let ts = UnixNanos::from(BASE + row["time_step"].as_u64().unwrap() * 1_000_000_000);
        let mut order = OrderStatusReport::new(
            account(),
            instrument(),
            None,
            id,
            Some(side),
            OrderType::Limit,
            TimeInForce::Day,
            OrderStatus::Filled,
            quantity,
            quantity,
            ts,
            ts,
            ts,
            None,
        );
        order.price = Some(Price::from(text(row, "price")));
        order.avg_px = Some(decimal(&row["price"]));
        order.reduce_only = variant.reduce_close && text(row, "offset") == "CLOSE_TODAY";
        order.venue_position_id = pid(text(row, "position"), variant.identity);
        let fill = FillReport::new(
            account(),
            instrument(),
            id,
            TradeId::from(text(row, "trade_id")),
            side,
            quantity,
            Price::from(text(row, "price")),
            Money::new(0.0, Currency::CNY()),
            LiquiditySide::NoLiquiditySide,
            None,
            pid(text(row, "position"), variant.identity),
            ts,
            ts,
            None,
        );
        orders.push(order);
        fills.push(fill);
    }
    m.add_order_reports(orders);
    m.add_fill_reports(fills);
    let totals = if seed {
        (
            decimal(&fixture["retained_seed"]["long"]),
            decimal(&fixture["retained_seed"]["short"]),
        )
    } else {
        let (long, short) = row_totals(fixture);
        (Decimal::from(long), Decimal::from(short))
    };
    let mut reports = vec![
        PositionStatusReport::new(
            account(),
            instrument(),
            PositionSide::Long,
            Quantity::from(totals.0.to_string().as_str()),
            UnixNanos::from(BASE + 9_000_000_000),
            m.ts_init,
            None,
            pid("L", variant.identity),
            variant
                .avg
                .then(|| decimal(&fixture["reported_average_prices"]["long"])),
        ),
        PositionStatusReport::new(
            account(),
            instrument(),
            PositionSide::Short,
            Quantity::from(totals.1.to_string().as_str()),
            UnixNanos::from(BASE + 9_000_000_000),
            m.ts_init,
            None,
            pid("S", variant.identity),
            variant
                .avg
                .then(|| decimal(&fixture["reported_average_prices"]["short"])),
        ),
    ];
    if variant.reverse {
        reports.reverse();
    }
    m.add_position_reports(reports);
    if variant.partial && !seed {
        m.set_report_window(Some(UnixNanos::from(BASE + 5_000_000_000)), true);
    }
    m
}

fn contract() -> Result<InstrumentAny> {
    Ok(FuturesContract::builder()
        .instrument_id(instrument())
        .raw_symbol(Symbol::from("I"))
        .asset_class(AssetClass::Commodity)
        .underlying("I".into())
        .activation_ns(UnixNanos::from(1))
        .expiration_ns(UnixNanos::from(u64::MAX / 2))
        .currency(Currency::CNY())
        .price_precision(0)
        .price_increment(Price::from("1"))
        .multiplier(Quantity::from("1"))
        .lot_size(Quantity::from("1"))
        .ts_event(UnixNanos::from(BASE))
        .ts_init(UnixNanos::from(BASE))
        .build()?
        .into())
}

struct State {
    mass: ExecutionMassStatus,
    requests: Cell<usize>,
    instrument_events: Cell<usize>,
    account_events: Cell<usize>,
}
#[derive(Debug)]
struct Config;
impl ClientConfig for Config {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
struct Factory(Rc<State>);
impl std::fmt::Debug for Factory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SemanticProbeFactory")
    }
}
struct Md {
    state: Rc<State>,
    connected: bool,
}
struct Trader {
    state: Rc<State>,
    cache: CacheView,
    connected: bool,
}
impl DataClientFactory for Factory {
    fn create(
        &self,
        _: &str,
        _: &dyn ClientConfig,
        _: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        Ok(Box::new(Md {
            state: self.0.clone(),
            connected: false,
        }))
    }
    fn name(&self) -> &str {
        "SEMANTIC-MD"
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
        _: &dyn ClientConfig,
        cache: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn ExecutionClient>> {
        Ok(Box::new(Trader {
            state: self.0.clone(),
            cache,
            connected: false,
        }))
    }
    fn name(&self) -> &str {
        "SEMANTIC-EXEC"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}
#[async_trait(?Send)]
impl DataClient for Md {
    fn client_id(&self) -> ClientId {
        ClientId::from("SEMANTIC-MD")
    }
    fn venue(&self) -> Option<Venue> {
        Some(Venue::from("SIMCTP"))
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        bail!("Each experiment must construct fresh state")
    }
    fn dispose(&mut self) -> Result<()> {
        Ok(())
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn is_disconnected(&self) -> bool {
        !self.connected
    }
    async fn connect(&mut self) -> Result<()> {
        get_data_event_sender()
            .send(DataEvent::Data(contract()?.into()))
            .map_err(|_| anyhow::anyhow!("Instrument event receiver closed"))?;
        get_data_event_sender()
            .send(DataEvent::Data(
                QuoteTick::new(
                    instrument(),
                    Price::from("104"),
                    Price::from("106"),
                    Quantity::from("10"),
                    Quantity::from("10"),
                    UnixNanos::from(BASE),
                    UnixNanos::from(BASE),
                )
                .into(),
            ))
            .map_err(|_| anyhow::anyhow!("Quote event receiver closed"))?;
        self.state
            .instrument_events
            .set(self.state.instrument_events.get() + 1);
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }
}
#[async_trait(?Send)]
impl ExecutionClient for Trader {
    fn client_id(&self) -> ClientId {
        client()
    }
    fn account_id(&self) -> AccountId {
        account()
    }
    fn venue(&self) -> Venue {
        Venue::from("SIMCTP")
    }
    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn get_account(&self) -> Option<AccountAny> {
        self.cache.borrow().account_owned(&account())
    }
    fn retain_unresolved_submissions(&self) -> bool {
        true
    }
    fn requires_authoritative_fills(&self) -> bool {
        true
    }
    fn provides_bulk_position_coverage(&self, _: InstrumentId) -> bool {
        true
    }
    fn generate_account_state(
        &self,
        balances: Vec<AccountBalance>,
        margins: Vec<MarginBalance>,
        reported: bool,
        ts: UnixNanos,
        info: Option<Params>,
    ) -> Result<()> {
        let event = AccountState::new(
            account(),
            AccountType::Margin,
            balances,
            margins,
            reported,
            UUID4::new(),
            ts,
            ts,
            Some(Currency::CNY()),
        )
        .with_info(info);
        msgbus::send_account_state(MessagingSwitchboard::portfolio_update_account(), &event);
        self.state
            .account_events
            .set(self.state.account_events.get() + 1);
        Ok(())
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    async fn connect(&mut self) -> Result<()> {
        self.generate_account_state(
            vec![AccountBalance::new(
                Money::from("100000 CNY"),
                Money::from("0 CNY"),
                Money::from("100000 CNY"),
            )],
            vec![],
            true,
            UnixNanos::from(BASE),
            None,
        )?;
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }
    async fn generate_mass_status(&self, _: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
        self.state.requests.set(self.state.requests.get() + 1);
        Ok(Some(self.state.mass.clone()))
    }
}

fn snapshot(node: &LiveNode) -> Value {
    let cache = node.kernel().cache();
    let cache = cache.borrow();
    let mut long = Decimal::ZERO;
    let mut short = Decimal::ZERO;
    let mut long_cost = Decimal::ZERO;
    let mut short_cost = Decimal::ZERO;
    let mut positions = Vec::new();
    for p in cache.positions(None, Some(&instrument()), None, Some(&account()), None) {
        let qty = p.quantity.as_decimal();
        match p.side {
            PositionSide::Long => {
                long += qty;
                long_cost += qty * p.avg_px_open;
            }
            PositionSide::Short => {
                short += qty;
                short_cost += qty * p.avg_px_open;
            }
            _ => {}
        }
        positions.push(json!({"id":p.id,"side":p.side,"quantity":p.quantity.to_string(),"avg":p.avg_px_open.to_string(),
            "realized_pnl":p.realized_pnl,"events":p.events,"adjustments":p.adjustments}));
    }
    positions.sort_by_key(|p| p["id"].to_string());
    let mut orders = Vec::new();
    let mut trade_counts = BTreeMap::<String, usize>::new();
    let mut fills = Vec::new();
    for o in cache.orders(None, Some(&instrument()), None, Some(&account()), None) {
        orders.push(json!({"client_id":o.client_order_id(),"venue_id":o.venue_order_id(),"status":o.status(),"filled_qty":o.filled_qty().to_string()}));
        for event in o.events() {
            if let OrderEventAny::Filled(fill) = event {
                *trade_counts.entry(fill.trade_id.to_string()).or_default() += 1;
                fills.push(json!(fill));
            }
        }
    }
    orders.sort_by_key(|o| o["client_id"].to_string());
    fills.sort_by_key(|f| f["trade_id"].to_string());
    let mut archives: Vec<Value> = cache
        .position_snapshots(None, Some(&account()))
        .into_iter()
        .filter(|p| p.instrument_id == instrument())
        .map(|p| {
            json!({"id":p.id,"side":p.side,"quantity":p.quantity.to_string(),
            "avg":p.avg_px_open.to_string(),"realized_pnl":p.realized_pnl,"events":p.events})
        })
        .collect();
    archives.sort_by_key(|p| (p["id"].to_string(), p["events"].to_string()));
    let account_balances = cache.account_owned(&account()).map(|a| a.balances());
    let account_present = cache.account(&account()).is_some();
    let instrument_present = cache.instrument(&instrument()).is_some();
    drop(cache);
    let realized = node
        .kernel()
        .portfolio
        .borrow_mut()
        .realized_pnl_for_account(&instrument(), Some(&account()), Some(Currency::CNY()));
    json!({"long":long.to_string(),"short":short.to_string(),
        "long_avg":if long.is_zero(){None}else{Some((long_cost/long).to_string())},
        "short_avg":if short.is_zero(){None}else{Some((short_cost/short).to_string())},
        "positions":positions,"archived_positions":archives,"orders":orders,"fill_events":fills,"trade_counts":trade_counts,
        "portfolio_realized_pnl":realized.map(|m|m.as_decimal().to_string()),"account_balances":account_balances,
        "account_present":account_present,"instrument_present":instrument_present})
}

fn known_close_reduces_long(snapshot: &Value, fixture: &Value) -> bool {
    fixture["partial_history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|close| {
            let mut matches = 0;
            for p in snapshot["positions"]
                .as_array()
                .unwrap()
                .iter()
                .chain(snapshot["archived_positions"].as_array().unwrap())
            {
                let mut prior = Decimal::ZERO;
                for event in p["events"].as_array().unwrap() {
                    let qty = decimal(&event["last_qty"]);
                    if event["trade_id"] == close["trade_id"]
                        && event["order_side"] == "SELL"
                        && prior >= qty
                    {
                        matches += 1;
                    }
                    if event["order_side"] == "BUY" {
                        prior += qty;
                    } else {
                        prior -= qty;
                    }
                }
            }
            matches == 1
        })
}
fn apply(node: &mut LiveNode, mass: &ExecutionMassStatus) -> Value {
    let engine = node.kernel().exec_engine().clone();
    let result = node
        .exec_manager_mut()
        .reconcile_execution_mass_status(mass, &engine);
    json!({"unresolved_positions":result.unresolved_positions,"events":result.events})
}
async fn run(fixture: &Value, v: Variant) -> Result<Value> {
    let target = mass(fixture, v, false);
    let startup = if v.retained {
        mass(fixture, v, true)
    } else {
        target.clone()
    };
    let state = Rc::new(State {
        mass: startup.clone(),
        requests: Cell::new(0),
        instrument_events: Cell::new(0),
        account_events: Cell::new(0),
    });
    let mut cfg = LiveNodeConfig {
        trader_id: TraderId::from("CTP-SEMANTIC-001"),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(2),
        timeout_reconciliation: Duration::from_secs(2),
        timeout_portfolio: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    cfg.exec_engine.reconciliation = true;
    cfg.exec_engine.generate_missing_orders = v.generate;
    cfg.exec_engine.reconciliation_lookback_mins = None;
    let mut node = LiveNodeBuilder::from_config(cfg)?
        .with_name(v.label())
        .add_data_client(None, Box::new(Factory(state.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(state.clone())), Box::new(Config))?
        .build()?;
    let start = tokio::time::timeout(Duration::from_secs(10), node.start()).await?;
    let start_error = start.as_ref().err().map(|e| format!("{e:#}"));
    let running = node.is_running();
    let after_start = snapshot(&node);
    ensure!(
        state.requests.get() == 1
            && state.instrument_events.get() == 1
            && state.account_events.get() == 1,
        "Harness failed to deliver public input events or request startup reports"
    );
    ensure!(
        after_start["account_present"] == true && after_start["instrument_present"] == true,
        "Harness initialization incomplete"
    );
    let target_application = if v.retained && running {
        Some(apply(&mut node, &target))
    } else {
        None
    };
    let before_repeat = snapshot(&node);
    let repeat = if running {
        Some(apply(&mut node, &target))
    } else {
        None
    };
    let after_repeat = snapshot(&node);
    let expected = &fixture["expected"];
    let quantities = decimal(&before_repeat["long"]) == decimal(&expected["long"])
        && decimal(&before_repeat["short"]) == decimal(&expected["short"]);
    let averages = before_repeat["long_avg"]
        .as_str()
        .is_some_and(|s| s.parse::<Decimal>().unwrap() == decimal(&expected["long_avg"]))
        && before_repeat["short_avg"]
            .as_str()
            .is_some_and(|s| s.parse::<Decimal>().unwrap() == decimal(&expected["short_avg"]));
    let mut known: Vec<String> = if !v.partial || v.retained {
        fixture["full_history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| text(r, "trade_id").to_owned())
            .collect()
    } else {
        vec![]
    };
    if v.partial {
        known.extend(
            fixture["partial_history"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| text(r, "trade_id").to_owned()),
        );
    }
    let preserved = known
        .iter()
        .all(|id| before_repeat["trade_counts"][id].as_u64() == Some(1));
    let generated: Vec<_> = before_repeat["fill_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| !known.iter().any(|id| f["trade_id"] == id.as_str()))
        .cloned()
        .collect();
    let idempotent = running && before_repeat == after_repeat;
    let close_semantics = !v.partial || known_close_reduces_long(&before_repeat, fixture);
    let realized_matches = before_repeat["portfolio_realized_pnl"]
        .as_str()
        .is_some_and(|s| {
            s.parse::<Decimal>().unwrap()
                == decimal(
                    &expected[if v.partial {
                        "partial_realized_pnl"
                    } else {
                        "full_realized_pnl"
                    }],
                )
        });
    let recovered = running && quantities && averages && preserved && idempotent;
    if running {
        node.stop().await?;
    }
    let final_state = format!("{:?}", node.state());
    node.dispose();
    drop(node);
    Ok(
        json!({"label":v.label(),"variant":v.value(),"input_target":target,"input_startup":startup,
        "startup_error":start_error,"running_after_start":running,"final_state":final_state,"after_start":after_start,
        "target_application":target_application,"before_repeat":before_repeat,"repeat":repeat,"after_repeat":after_repeat,
        "assertions":{"side_quantities":quantities,"side_averages":averages,"authored_trades_once":preserved,"repeat_unchanged":idempotent,"known_close_reduces_long":close_semantics,"reference_realized_pnl":realized_matches},
        "generated_fill_events":generated,"outcome":if recovered {if !close_semantics || !realized_matches {"EXPOSURE_ONLY_RECOVERY"}else if generated.is_empty(){"RECOVERED_WITHOUT_GENERATED_FILLS"}else{"RECOVERED_WITH_GENERATED_FILLS"}}
            else if !running {"STARTUP_BLOCKED"}else{"SEMANTIC_MISMATCH"},"ctp_compatibility":"UNVERIFIED"}),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        matches!(args.len(), 2 | 3),
        "Usage: nautilus-ctp-semantic-probe <fixture.json> <results.json> [exact-case-label]"
    );
    let fixture: Value = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    ensure!(
        fixture["origin"] == "synthetic_authored_business_examples_not_counter_callbacks",
        "Fixture provenance required"
    );
    ensure!(
        fixture["schema_version"] == 1
            && fixture["profile"] == "SYNTHETIC_DISJOINT_DATE_ROWS_SINGLE_HEDGE_ATTRIBUTE"
            && fixture["fee_assumption"]
                == "known_zero_for_this_synthetic_fixture_only_not_unknown_ctp_fee",
        "Only this explicit synthetic row and fee profile is supported"
    );
    let mut results = Vec::new();
    let mut variants = Vec::new();
    for partial in [false, true] {
        for reverse in [false, true] {
            for identity in [true, false] {
                for avg in [true, false] {
                    for generate in [true, false] {
                        for retained in [false, true] {
                            if !partial && retained {
                                continue;
                            }
                            let v = Variant {
                                partial,
                                reverse,
                                identity,
                                avg,
                                generate,
                                retained,
                                reduce_close: false,
                            };
                            variants.push(v);
                        }
                    }
                }
            }
        }
    }
    for reverse in [false, true] {
        for retained in [false, true] {
            variants.push(Variant {
                partial: true,
                reverse,
                retained,
                identity: true,
                avg: true,
                generate: true,
                reduce_close: true,
            });
        }
    }
    for v in variants {
        if args.get(2).is_some_and(|label| label != &v.label()) {
            continue;
        }
        match run(&fixture, v).await {
            Ok(result) => {
                println!("{}: {}", v.label(), result["outcome"]);
                results.push(result);
            }
            Err(error) => {
                println!("{}: HARNESS_ERROR {error:#}", v.label());
                results.push(json!({"label":v.label(),"variant":v.value(),"outcome":"HARNESS_ERROR","error":format!("{error:#}")}));
            }
        }
    }
    let mut counts = BTreeMap::<String, usize>::new();
    ensure!(!results.is_empty(), "No cases matched");
    for result in &results {
        *counts
            .entry(text(result, "outcome").to_owned())
            .or_default() += 1;
    }
    let out = PathBuf::from(&args[1]);
    std::fs::write(
        out,
        serde_json::to_vec_pretty(
            &json!({"origin":fixture["origin"],"counts":counts,"results":results}),
        )?,
    )?;
    ensure!(
        !counts.contains_key("HARNESS_ERROR"),
        "Harness errors occurred; see output"
    );
    println!(
        "Recorded semantic outcomes: {counts:?}. Exit 0 means the experiment completed, not all variants supported."
    );
    Ok(())
}
