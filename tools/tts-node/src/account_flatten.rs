//! Adapter-owned, one-account LocalCTP flatten command and its Nautilus transport proof.
#[path = "account_flatten_recovery.rs"]
mod recovery;
use super::{
    Config, Factory, Link, Mode,
    read_only::{Replay, decimal, query, received, shanghai_time, strategy_bridge, text},
};
use anyhow::{Context, Result, ensure};
use nautilus_common::{
    actor::DataActor,
    enums::Environment,
    live::runner::get_exec_event_sender,
    messages::{ExecutionEvent, execution::SubmitOrder},
    timer::TimeEvent,
};
use nautilus_core::UUID4;
use nautilus_live::{builder::LiveNodeBuilder, config::LiveNodeConfig, node::NodeRunMode};
use nautilus_model::{
    enums::{LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType, TimeInForce},
    events::{OrderAccepted, OrderEventAny, OrderFilled, OrderRejected, OrderSubmitted},
    identifiers::{
        AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, TradeId, TraderId,
        VenueOrderId,
    },
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    position::Position,
    reports::ExecutionMassStatus,
    types::{Currency, Price, Quantity},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::mpsc::Receiver,
    time::Duration,
};

const CLIENT: &str = "CTP-PROBE-TRADER";
const STRATEGY: &str = "CtpAccountFlatten-001";
const TRADER: &str = "CTPFLAT-001";
const SYMBOLS: [&str; 2] = ["rb2510", "hc2510"];

struct Native {
    child: Option<Child>,
    input: Box<dyn Write>,
    output: Receiver<String>,
}

impl Native {
    fn open(
        probe: &str,
        library: &str,
        hash: &str,
        csv: &str,
        directory: &Path,
        mode: &str,
    ) -> Result<Self> {
        let mut child = Command::new(fs::canonicalize(probe)?)
            .current_dir(directory)
            .env("TZ", "Asia/Shanghai")
            .arg(fs::canonicalize(library)?)
            .arg(hash)
            .arg(fs::canonicalize(csv)?)
            .args(["--account-flatten", mode])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let input = child.stdin.take().context("No LocalCTP control input")?;
        let output = strategy_bridge::output_lines(&mut child)?;
        Ok(Self {
            child: Some(child),
            input: Box::new(input),
            output,
        })
    }

    fn attach(socket: &Path) -> Result<Self> {
        let input = UnixStream::connect(socket)?;
        let reader = BufReader::new(input.try_clone()?);
        let (tx, output) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in reader.lines().map_while(std::result::Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child: None,
            input: Box::new(input),
            output,
        })
    }

    fn receive(&self) -> Result<Value> {
        loop {
            let line = self
                .output
                .recv_timeout(Duration::from_secs(30))
                .context("LocalCTP response missing")?;
            if let Some(packet) = line.strip_prefix("CTP_ACCOUNT ") {
                let value: Value = serde_json::from_str(packet)?;
                ensure!(value["complete"] == true, "Incomplete account query");
                return Ok(value);
            }
        }
    }

    fn request(&mut self, value: Value) -> Result<Value> {
        writeln!(self.input, "{value}")?;
        self.input.flush()?;
        self.receive()
    }

    fn shutdown(&mut self) -> Result<()> {
        writeln!(self.input, "{}", json!({"kind":"stop"}))?;
        self.input.flush()?;
        if let Some(child) = &mut self.child {
            ensure!(
                child.wait()?.success(),
                "LocalCTP worker did not shut down cleanly"
            );
        }
        Ok(())
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn active(snapshot: &Value) -> Result<Vec<&Value>> {
    Ok(snapshot["orders"]
        .as_array()
        .context("Missing full order query")?
        .iter()
        .filter(|row| {
            !matches!(row["OrderStatus"].as_str(), Some("0" | "2" | "4" | "5"))
                && row["OrderSubmitStatus"] != "4"
        })
        .collect())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Bucket {
    symbol: String,
    short: bool,
    today: bool,
}
impl Bucket {
    fn position(&self) -> PositionId {
        position_id(&self.symbol, self.short)
    }
    fn instrument(&self) -> InstrumentId {
        InstrumentId::from(format!("{}.SHFE", self.symbol).as_str())
    }
    fn direction(&self) -> OrderSide {
        if self.short {
            OrderSide::Buy
        } else {
            OrderSide::Sell
        }
    }
    fn flag(&self) -> &'static str {
        if self.today { "3" } else { "4" }
    }
    fn tag(&self) -> &'static str {
        if self.today {
            "ctp.offset=CLOSE_TODAY"
        } else {
            "ctp.offset=CLOSE_YESTERDAY"
        }
    }
    fn description(&self) -> Value {
        json!({"symbol":self.symbol,"held_side":if self.short {"SHORT"} else {"LONG"},"date":if self.today {"TODAY"} else {"YESTERDAY"}})
    }
}
fn position_id(symbol: &str, short: bool) -> PositionId {
    PositionId::from(format!("CTP-FLAT-{symbol}-{}", if short { "SHORT" } else { "LONG" }).as_str())
}

type Inventory = BTreeMap<Bucket, u64>;
fn inventory(snapshot: &Value, require_unfrozen: bool) -> Result<Inventory> {
    let mut buckets = BTreeMap::new();
    for row in snapshot["position"]
        .as_array()
        .context("Missing full position query")?
    {
        let quantity = row["Position"]
            .as_u64()
            .context("Invalid position quantity")?;
        let long_frozen = row["LongFrozen"].as_u64().context("Missing long freeze")?;
        let short_frozen = row["ShortFrozen"]
            .as_u64()
            .context("Missing short freeze")?;
        if quantity == 0 {
            ensure!(
                long_frozen == 0 && short_frozen == 0,
                "Freeze without a position"
            );
            continue;
        }
        let symbol = text(row, "InstrumentID")?;
        ensure!(
            row["ExchangeID"] == "SHFE"
                && SYMBOLS.contains(&symbol)
                && row["HedgeFlag"] == "1"
                && row["InvestUnitID"] == ""
                && row["TradingDay"] == snapshot["day"],
            "Unsupported nonempty account position: {row}"
        );
        let short = match text(row, "PosiDirection")? {
            "2" => false,
            "3" => true,
            _ => anyhow::bail!("Unrecognized account position direction"),
        };
        let today = match text(row, "PositionDate")? {
            "1" => true,
            "2" => false,
            _ => anyhow::bail!("Unrecognized account position date"),
        };
        ensure!(
            row["TodayPosition"] == if today { quantity } else { 0 }
                && long_frozen <= quantity
                && short_frozen <= quantity
                && (!require_unfrozen || long_frozen == 0 && short_frozen == 0),
            "Position/freeze snapshot does not reconcile"
        );
        ensure!(
            buckets
                .insert(
                    Bucket {
                        symbol: symbol.to_owned(),
                        short,
                        today
                    },
                    quantity
                )
                .is_none(),
            "Duplicate position bucket"
        );
    }
    Ok(buckets)
}
fn remaining(quantities: &Inventory) -> Vec<Value> {
    quantities
        .iter()
        .map(|(b, q)| {
            let mut row = b.description();
            row["lots"] = json!(q);
            row
        })
        .collect()
}

#[derive(Clone, Debug)]
struct Leg {
    bucket: Bucket,
    quantity: u64,
    reference: i32,
    price: Price,
}
impl Leg {
    fn client_order(&self) -> ClientOrderId {
        ClientOrderId::from(format!("CTP-FLATTEN-{}", self.reference).as_str())
    }
    fn native(&self) -> Value {
        json!({"kind":"close","symbol":self.bucket.symbol,"offset":self.bucket.flag(),
            "direction":if self.bucket.short {"0"} else {"1"},"quantity":self.quantity,
            "ref":self.reference,"price":self.price.as_f64()})
    }
}

#[derive(Default, Debug)]
pub(crate) struct Dispatch {
    next: Option<Leg>,
    expected: Option<Leg>,
    accepted: Option<SubmitOrder>,
    error: Option<String>,
    blocked_submissions: u64,
}
impl Dispatch {
    pub(crate) fn accept(&mut self, command: SubmitOrder) -> Result<()> {
        let valid = self.expected.as_ref().is_some_and(|leg| {
            let order = &command.order_init;
            command.client_order_id == leg.client_order()
                && command.strategy_id.as_str() == STRATEGY
                && command.trader_id.as_str() == TRADER
                && command.instrument_id == leg.bucket.instrument()
                && command.position_id == Some(leg.bucket.position())
                && order.reduce_only
                && order.order_type == OrderType::Limit
                && order.time_in_force == TimeInForce::Day
                && order.order_side == leg.bucket.direction()
                && order.price == Some(leg.price)
                && order.quantity == Quantity::from(leg.quantity)
                && matches!(order.tags.as_deref(), Some([tag]) if tag.as_str()==leg.bucket.tag())
        }) && self.accepted.is_none();
        if !valid {
            self.blocked_submissions += 1;
            anyhow::bail!("Account execution reserved by flatten job");
        }
        self.expected.take();
        self.accepted = Some(command);
        Ok(())
    }
}

/// Publishes an adapter-planned child through the registered Nautilus order API.
#[derive(Debug)]
struct OrderRelay {
    core: StrategyCore,
    dispatch: Rc<RefCell<Dispatch>>,
}
impl DataActor for OrderRelay {
    fn on_start(&mut self) -> Result<()> {
        self.clock().set_timer(
            "ctp-flat-relay",
            Duration::from_millis(5),
            None,
            None,
            None,
            None,
            None,
        )?;
        Ok(())
    }
    fn on_time_event(&mut self, _: &TimeEvent) -> Result<()> {
        let Some(leg) = self.dispatch.borrow_mut().next.take() else {
            return Ok(());
        };
        let order = self.order().limit(
            leg.bucket.instrument(),
            leg.bucket.direction(),
            Quantity::from(leg.quantity),
            leg.price,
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
            Some(vec![leg.bucket.tag().into()]),
            Some(leg.client_order()),
        );
        if let Err(error) = self.submit_order(
            order,
            Some(leg.bucket.position()),
            Some(ClientId::from(CLIENT)),
            None,
        ) {
            self.dispatch.borrow_mut().error = Some(format!("{error:#}"));
        }
        Ok(())
    }
}
nautilus_strategy!(OrderRelay);

fn journal(directory: &Path, state: &Value) -> Result<()> {
    let pending = directory.join("job.pending");
    let mut file = fs::File::create(&pending)?;
    serde_json::to_writer(&mut file, state)?;
    file.sync_all()?;
    fs::rename(pending, directory.join("job.json"))?;
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

fn send(event: OrderEventAny) -> Result<()> {
    get_exec_event_sender()
        .send(ExecutionEvent::Order(event))
        .map_err(|_| anyhow::anyhow!("Core execution ingress closed"))
}

fn opening_positions(
    events: &[Value],
    instruments: &[InstrumentAny],
    account: AccountId,
) -> Result<Vec<Position>> {
    let mut positions: BTreeMap<PositionId, Position> = BTreeMap::new();
    for event in events.iter().filter(|e| e["kind"] == "trade_update") {
        let raw = &event["data"];
        if raw["OffsetFlag"] != "0" {
            continue;
        }
        let short = raw["Direction"] == "1";
        let symbol = text(raw, "InstrumentID")?;
        let id = position_id(symbol, short);
        let instrument = instruments
            .iter()
            .find(|instrument| instrument.id().symbol.as_str() == symbol)
            .context("Opening trade for an unknown instrument")?;
        let time = received(event)?;
        let fill = OrderFilled::new(
            TraderId::from(TRADER),
            STRATEGY.into(),
            instrument.id(),
            ClientOrderId::from(format!("CTP-SCRATCH-{}", text(raw, "OrderRef")?).as_str()),
            VenueOrderId::from(text(raw, "OrderSysID")?),
            account,
            TradeId::from(text(raw, "TradeID")?),
            if short {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            },
            OrderType::Limit,
            Quantity::from(raw["Volume"].as_u64().context("Invalid opening trade")?),
            Price::from_decimal_dp(decimal(raw, "Price")?, 0)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            shanghai_time(text(raw, "TradeDate")?, text(raw, "TradeTime")?, 0)?,
            time,
            true,
            Some(id),
            None,
            None,
        );
        if let Some(position) = positions.get_mut(&id) {
            position.apply(&fill);
        } else {
            positions.insert(id, Position::new(instrument, fill));
        }
    }
    Ok(positions.into_values().collect())
}

struct Job {
    directory: PathBuf,
    state: Value,
    native: Native,
    dispatch: Rc<RefCell<Dispatch>>,
    account: AccountId,
}

impl Job {
    fn persist(&self) -> Result<()> {
        journal(&self.directory, &self.state)
    }
    fn update_snapshot(&mut self, snapshot: &Value) -> Result<Inventory> {
        let stock = inventory(snapshot, active(snapshot)?.is_empty())?;
        self.state["remaining"] = json!(remaining(&stock));
        self.state["remaining_confirmed"] = json!(true);
        self.state["active_orders"] = json!(active(snapshot)?.len());
        self.persist()?;
        Ok(stock)
    }

    async fn execute(
        &mut self,
        node_cache: &Rc<RefCell<nautilus_common::cache::Cache>>,
        mut snapshot: Value,
    ) -> Result<()> {
        let day = snapshot["day"].clone();
        let front = snapshot["front_id"]
            .as_i64()
            .context("Missing Trader front identity")?;
        let session = snapshot["session_id"]
            .as_i64()
            .context("Missing Trader session identity")?;
        let same_session = |snapshot: &Value| {
            snapshot["day"] == day
                && snapshot["front_id"] == front
                && snapshot["session_id"] == session
        };
        self.state["trading_day"] = day.clone();
        self.state["front_id"] = json!(front);
        self.state["session_id"] = json!(session);
        let mut prior = self.update_snapshot(&snapshot)?;
        while let Some(original) = active(&snapshot)?.first() {
            ensure!(
                original["ExchangeID"] == "SHFE"
                    && original["TradingDay"] == day
                    && !text(original, "OrderSysID")?.trim().is_empty(),
                "Unrecognized active account order identity"
            );
            let intent = json!({"kind":"cancel","order":original});
            self.state["cancellations"]
                .as_array_mut()
                .expect("array")
                .push(json!({
                    "order":original,"state":"PENDING"
                }));
            self.state["remaining_confirmed"] = json!(false);
            self.persist()?;
            snapshot = self.native.request(intent)?;
            ensure!(
                same_session(&snapshot)
                    && snapshot["answer"]["kind"] == "canceled"
                    && !active(&snapshot)?
                        .iter()
                        .any(|row| row["OrderSysID"] == snapshot["answer"]["venue_order"]),
                "Cancellation not proved"
            );
            self.state["cancellations"]
                .as_array_mut()
                .expect("array")
                .last_mut()
                .expect("intent")["state"] = json!("CANCELED");
            prior = self.update_snapshot(&snapshot)?;
        }
        let core_quantities: BTreeMap<PositionId, u64> = node_cache
            .borrow()
            .positions_open(None, None, None, None, None)
            .iter()
            .map(|p| Ok((p.id, p.quantity.as_decimal().try_into()?)))
            .collect::<Result<_>>()?;
        let mut aggregate = BTreeMap::new();
        for (bucket, quantity) in &prior {
            *aggregate.entry(bucket.position()).or_insert(0) += *quantity;
        }
        ensure!(
            aggregate == core_quantities,
            "Cancellation changed inventory without matching Core fills"
        );

        let mut reference = 100
            + i32::try_from(
                self.state["children"]
                    .as_array()
                    .context("Missing durable children")?
                    .len(),
            )?;
        while let Some((bucket, quantity)) = prior.first_key_value() {
            let quote = node_cache
                .borrow()
                .quote(&bucket.instrument())
                .cloned()
                .context("No current limit-price input")?;
            let price = if bucket.short {
                quote.ask_price
            } else {
                quote.bid_price
            };
            let leg = Leg {
                bucket: bucket.clone(),
                quantity: *quantity,
                reference,
                price,
            };
            self.state["children"]
                .as_array_mut()
                .expect("array")
                .push(json!({
                    "client_order":leg.client_order(),"command":leg.native(),"state":"PENDING_CORE",
                    "origin":{"trading_day":day,"front_id":front,"session_id":session}
                }));
            self.persist()?;
            {
                let mut dispatch = self.dispatch.borrow_mut();
                dispatch.expected = Some(leg.clone());
                dispatch.next = Some(leg.clone());
            }
            let command = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    {
                        let mut port = self.dispatch.borrow_mut();
                        if let Some(error) = port.error.take() {
                            anyhow::bail!(error);
                        }
                        if let Some(sent) = port.accepted.take() {
                            return Ok::<_, anyhow::Error>(sent);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(4)).await;
                }
            })
            .await
            .context("Core did not pass the closing child to the execution client")??;

            let now = command.ts_init;
            send(OrderEventAny::Submitted(OrderSubmitted::new(
                command.trader_id,
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                self.account,
                UUID4::new(),
                now,
                now,
            )))?;
            self.state["children"]
                .as_array_mut()
                .expect("array")
                .last_mut()
                .expect("intent")["state"] = json!("PENDING_BROKER");
            self.state["remaining_confirmed"] = json!(false);
            self.persist()?;
            snapshot = self.native.request(leg.native())?;
            ensure!(
                same_session(&snapshot) && snapshot["answer"]["ref"] == reference,
                "Broker close response lacks identity"
            );
            let answer = &snapshot["answer"];
            if answer["kind"] == "rejected" {
                let actual = self.update_snapshot(&snapshot)?;
                ensure!(
                    actual == prior && active(&snapshot)?.is_empty(),
                    "Rejected child changed account inventory"
                );
                send(OrderEventAny::Rejected(OrderRejected::new(
                    command.trader_id,
                    command.strategy_id,
                    command.instrument_id,
                    command.client_order_id,
                    self.account,
                    format!("CTP {}", answer["error_id"]).into(),
                    UUID4::new(),
                    now,
                    now,
                    true,
                    false,
                )))?;
                wait_order_status(node_cache, command.client_order_id, OrderStatus::Rejected)
                    .await?;
                self.state["children"]
                    .as_array_mut()
                    .expect("array")
                    .last_mut()
                    .expect("intent")["state"] = json!("REJECTED");
                self.state["status"] = json!("BLOCKED");
                self.state["reason"] = json!("CHILD_REJECTED");
                self.persist()?;
                return Ok(());
            }
            ensure!(answer["kind"] == "filled", "Unknown LocalCTP child outcome");
            let raw = &answer["order"];
            let raw_venue = text(raw, "OrderSysID")?;
            let trade_rows = snapshot["trade"]
                .as_array()
                .context("Missing trade query")?;
            let matches: Vec<_> = trade_rows
                .iter()
                .filter(|fill| {
                    fill["OrderSysID"] == raw_venue
                        && fill["OrderRef"] == reference.to_string()
                        && fill["InstrumentID"] == leg.bucket.symbol
                        && fill["TradingDay"] == day
                })
                .collect();
            let [trade] = matches.as_slice() else {
                anyhow::bail!("Missing unique full child execution");
            };
            ensure!(
                trade["Volume"] == leg.quantity
                    && trade["OffsetFlag"] == leg.bucket.flag()
                    && trade["Direction"] == leg.native()["direction"],
                "Child trade does not match its date and direction"
            );
            let mut next = prior.clone();
            next.remove(&leg.bucket);
            ensure!(
                inventory(&snapshot, true)? == next && active(&snapshot)?.is_empty(),
                "A child altered another position bucket"
            );
            let venue = VenueOrderId::from(raw_venue);
            let trade_id = TradeId::from(text(trade, "TradeID")?);
            send(OrderEventAny::Accepted(OrderAccepted::new(
                command.trader_id,
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                venue,
                self.account,
                UUID4::new(),
                now,
                now,
                true,
            )))?;
            send(OrderEventAny::Filled(OrderFilled::new(
                command.trader_id,
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                venue,
                self.account,
                trade_id,
                leg.bucket.direction(),
                OrderType::Limit,
                Quantity::from(leg.quantity),
                Price::from_decimal_dp(decimal(trade, "Price")?, 0)?,
                Currency::CNY(),
                LiquiditySide::NoLiquiditySide,
                UUID4::new(),
                shanghai_time(text(trade, "TradeDate")?, text(trade, "TradeTime")?, 0)?,
                now,
                true,
                Some(leg.bucket.position()),
                None,
                None,
            )))?;
            wait_order_status(node_cache, command.client_order_id, OrderStatus::Filled).await?;
            let child = self.state["children"]
                .as_array_mut()
                .expect("array")
                .last_mut()
                .expect("intent");
            child["state"] = json!("FILLED");
            child["trade"] = json!(trade_id);
            child["venue_order"] = json!(venue);
            prior = self.update_snapshot(&snapshot)?;
            reference += 1;
        }
        let final_query = self.native.request(json!({"kind":"snapshot"}))?;
        ensure!(
            same_session(&final_query)
                && self.update_snapshot(&final_query)?.is_empty()
                && active(&final_query)?.is_empty()
                && final_query["detail"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().all(|row| row["Volume"] == 0))
                && node_cache
                    .borrow()
                    .positions_open(None, None, None, None, None)
                    .is_empty(),
            "Account is not proved flat"
        );
        self.state["status"] = json!("COMPLETED");
        self.persist()
    }
}

async fn wait_order_status(
    cache: &Rc<RefCell<nautilus_common::cache::Cache>>,
    id: ClientOrderId,
    status: OrderStatus,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !cache
            .borrow()
            .order(&id)
            .is_some_and(|o| o.status() == status)
        {
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
    })
    .await
    .context("Core did not observe the broker order outcome")?;
    Ok(())
}

pub(crate) async fn flatten_all(
    probe: &str,
    library: &str,
    hash: &str,
    csv: &str,
    directory: &Path,
    request_id: &str,
    mode: &str,
) -> Result<()> {
    ensure!(
        !request_id.is_empty() && matches!(mode, "success" | "reject" | "lost-reply" | "empty"),
        "Invalid LocalCTP request"
    );
    if directory.join("job.json").is_file() {
        let state: Value = serde_json::from_slice(&fs::read(directory.join("job.json"))?)?;
        ensure!(
            state["request_id"] == request_id,
            "This adapter proof directory is already bound to another request"
        );
        println!(
            "{}",
            json!({"duplicate":true,"status":state["status"],"broker_calls":0,
            "reconciliation_required":state["status"]=="RUNNING" || state["status"]=="RECONCILIATION_REQUIRED"})
        );
        return Ok(());
    }
    fs::DirBuilder::new().mode(0o700).create(directory)?;
    let scratch = directory.join("broker");
    fs::DirBuilder::new().mode(0o700).create(&scratch)?;
    let state =
        json!({"request_id":request_id,"status":"RUNNING","cancellations":[],"children":[]});
    journal(directory, &state)?;
    let native = Native::open(probe, library, hash, csv, &scratch, mode)?;
    run_with_native(directory, &scratch, state, native, false).await
}

pub(crate) async fn flatten_socket(
    socket: &Path,
    capture: &Path,
    directory: &Path,
    request_id: &str,
    action: &str,
) -> Result<()> {
    ensure!(
        !request_id.is_empty() && matches!(action, "start" | "resume"),
        "Invalid socket flatten request"
    );
    let resume = action == "resume";
    if !resume {
        fs::DirBuilder::new().mode(0o700).create(directory)?;
    }
    let reservation = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("run.lock"))?;
    reservation
        .try_lock()
        .context("Another adapter process owns this job")?;
    let state = if resume {
        let existing: Value = serde_json::from_slice(&fs::read(directory.join("job.json"))?)?;
        ensure!(existing["request_id"] == request_id, "Job identity changed");
        ensure!(
            matches!(
                existing["status"].as_str(),
                Some("RUNNING" | "RECONCILIATION_REQUIRED")
            ),
            "Job is not resumable"
        );
        existing
    } else {
        let fresh = json!({"request_id":request_id,"status":"RUNNING","cancellations":[],"children":[],
            "controller_pid":std::process::id()});
        journal(directory, &fresh)?;
        fresh
    };
    run_with_native(directory, capture, state, Native::attach(socket)?, resume).await
}

async fn run_with_native(
    directory: &Path,
    scratch: &Path,
    state: Value,
    native: Native,
    resume: bool,
) -> Result<()> {
    let first = native.receive()?;
    ensure!(
        first["answer"]["kind"] == "ready",
        "Local account not ready"
    );
    let events = strategy_bridge::rows(
        scratch
            .to_str()
            .context("Local capture path must be UTF-8")?,
    )?;
    let mut risk = query(&events, "account", 44)?
        .into_iter()
        .next()
        .context("Missing account bootstrap")?
        .clone();
    risk["data"]["CurrencyID"] = json!("CNY");
    risk["data"]["Balance"] = risk["data"]["Available"].clone();
    let mut replays = Vec::new();
    for (index, symbol) in SYMBOLS.into_iter().enumerate() {
        let metadata = 14 + i32::try_from(index)?;
        let normalized = events
            .iter()
            .filter(|event| event["kind"] != "instrument" || event["request_id"] == metadata)
            .map(|event| {
                let mut row = event.clone();
                if row["kind"] == "instrument" {
                    row["request_id"] = json!(14);
                }
                row
            })
            .collect();
        replays.push(Replay::with_risk_account(normalized, symbol, &risk, true)?);
    }
    let instruments: Vec<_> = replays
        .iter()
        .map(|r| InstrumentAny::from(r.instrument.clone()))
        .collect();
    let quotes: Vec<_> = replays
        .iter()
        .filter_map(|r| r.quotes.last().cloned())
        .collect();
    let mut replay = replays.remove(0);
    let account = replay.account.account_id;
    let positions = opening_positions(&events, &instruments, account)?;
    replay.execution_mass = Some(Ok(ExecutionMassStatus::new(
        ClientId::from(CLIENT),
        account,
        replay.instrument.id.venue,
        replay.account.ts_init,
        None,
    )));
    let dispatch = Rc::new(RefCell::new(Dispatch::default()));
    let link = Rc::new(Link {
        mode: Mode::ReadOnly,
        session: Default::default(),
        journal: Default::default(),
        md_connected: Default::default(),
        td_connected: Default::default(),
        replay: Some(Rc::new(replay)),
        strategy_bridge: None,
        flatten_dispatch: Some(dispatch.clone()),
    });
    let mut config = LiveNodeConfig {
        trader_id: TRADER.into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        ..Default::default()
    };
    config.exec_engine.generate_missing_orders = false;
    let mut node = LiveNodeBuilder::from_config(config)?
        .with_name("CTP-Account-Flatten")
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link)), Box::new(Config))?
        .build()?;
    let cache = node.kernel().cache();
    {
        let mut cache = cache.borrow_mut();
        for instrument in instruments {
            cache.add_instrument(instrument)?;
        }
        for quote in quotes {
            cache.add_quote(quote)?;
        }
        for position in positions {
            cache.add_position_without_order(&position, OmsType::Hedging)?;
        }
    }
    node.add_strategy(OrderRelay {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some(STRATEGY.into()),
            ..Default::default()
        }),
        dispatch: dispatch.clone(),
    })?;
    let handle = node.handle();
    let mut job = Job {
        directory: directory.to_path_buf(),
        state,
        native,
        dispatch,
        account,
    };
    let run = async {
        let result = async {
            tokio::time::timeout(Duration::from_secs(8), async {
                while !handle.is_running() {
                    tokio::time::sleep(Duration::from_millis(4)).await;
                }
            })
            .await
            .context("Nautilus node did not become ready")?;
            let initial = if resume {
                recovery::restore(&mut job, &cache, first).await?
            } else {
                first
            };
            job.execute(&cache, initial).await
        }
        .await;
        handle.stop();
        result
    };
    let (lifecycle, result) = tokio::join!(node.run_with_mode(NodeRunMode::Hosted), run);
    node.dispose();
    if let Err(error) = result {
        job.state["status"] = json!("RECONCILIATION_REQUIRED");
        job.state["reason"] = json!(format!("{error:#}"));
        job.persist()?;
        return Err(error);
    }
    lifecycle?;
    job.native.shutdown()?;
    println!("{}", job.state);
    Ok(())
}
