//! Replay completed SDK captures via public clients and the actual LiveNode.
#[path = "execution.rs"]
pub(super) mod execution;
#[path = "strategy_bridge.rs"]
pub(super) mod strategy_bridge;
#[path = "instrument_probe.rs"]
pub(super) mod instrument_probe;

use super::{Config, Factory, Link, Mode};
use anyhow::{Context, Result, ensure};
use jiff::civil::DateTime;
use nautilus_common::{
    actor::DataActor,
    enums::Environment,
    live::runner::get_data_event_sender,
    messages::DataEvent,
    msgbus::{self, MessagingSwitchboard},
};
use nautilus_core::{UUID4, UnixNanos, datetime::get_timezone};
use nautilus_ctp::instruments::{CtpInstrument, parse_shfe_future};
use nautilus_live::{
    builder::LiveNodeBuilder,
    config::LiveNodeConfig,
    node::{LiveNodeHandle, NodeRunMode, NodeState},
};
use nautilus_model::{
    data::{CustomData, Data, DataType, HasTsInit, QuoteTick, custom::CustomDataTrait},
    enums::AccountType,
    events::AccountState,
    identifiers::{AccountId, ClientId, InstrumentId, Venue},
    instruments::{FuturesContract, InstrumentAny},
    reports::ExecutionMassStatus,
    types::{AccountBalance, Currency, Money, Price, Quantity},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{any::Any, cell::RefCell, fs, path::Path, rc::Rc, sync::Arc, time::Duration};

pub(super) const MARKET_CONTEXT: &str = "CtpMarketSnapshotContext";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CtpCustomData {
    pub(super) name: &'static str,
    pub(super) payload: Value,
    pub(super) ts_event: UnixNanos,
    pub(super) ts_init: UnixNanos,
}

impl HasTsInit for CtpCustomData {
    fn ts_init(&self) -> UnixNanos {
        self.ts_init
    }
}

impl CustomDataTrait for CtpCustomData {
    fn type_name(&self) -> &'static str {
        self.name
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn ts_event(&self) -> UnixNanos {
        self.ts_event
    }

    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.payload)?)
    }

    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }

    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

pub(super) struct Replay {
    events: Vec<Value>,
    pub instrument: FuturesContract,
    pub(super) quotes: Vec<QuoteTick>,
    quote_contexts: Vec<Value>,
    pub account: AccountState,
    pub execution_mass: Option<std::result::Result<ExecutionMassStatus, String>>,
    pub(super) ownership: Option<Rc<execution::ownership::Transport>>,
    pub(super) instrument_probe: Option<Rc<instrument_probe::Transport>>,
}

pub(super) fn text<'a>(row: &'a Value, field: &str) -> Result<&'a str> {
    row[field]
        .as_str()
        .with_context(|| format!("Missing {field}"))
}

pub(super) fn decimal(row: &Value, field: &str) -> Result<Decimal> {
    text(row, field)?
        .parse()
        .with_context(|| format!("Invalid {field}"))
}

pub(super) fn received(event: &Value) -> Result<UnixNanos> {
    Ok(UnixNanos::from(text(event, "received_ns")?.parse::<u64>()?))
}

pub(super) fn shanghai_time(date: &str, time: &str, ms: u64) -> Result<UnixNanos> {
    ensure!(ms < 1000, "Invalid UpdateMillisec");
    let local = DateTime::strptime("%Y%m%d %H:%M:%S%.f", format!("{date} {time}.{ms:03}"))?;
    Ok(UnixNanos::from(
        local.to_zoned(get_timezone("Asia/Shanghai")?)?.timestamp(),
    ))
}

pub(super) fn query<'a>(events: &'a [Value], kind: &str, id: i32) -> Result<Vec<&'a Value>> {
    let stream: Vec<_> = events
        .iter()
        .filter(|e| {
            e["domain"] == "Trader"
                && e["request_id"] == id
                && (e["kind"] == kind || e["kind"] == "error")
        })
        .collect();
    ensure!(
        stream
            .split_last()
            .is_some_and(|(last, preceding)| last["is_last"] == true
                && preceding.iter().all(|e| e["is_last"] == false)),
        "RECOVERY_REQUIRED: incomplete {kind} query"
    );
    ensure!(
        stream.iter().all(|e| e["kind"] == kind
            && e.get("error_id").is_some_and(|v| v.is_null() || v == 0)
            && e.get("data").is_some()),
        "RECOVERY_REQUIRED: failed {kind} query"
    );
    Ok(stream
        .into_iter()
        .filter(|e| !e["data"].is_null())
        .collect())
}

fn normalize_quote(
    quote_event: &Value,
    id: InstrumentId,
    tick: Decimal,
    precision: u8,
) -> Result<(QuoteTick, Value)> {
    let quote = &quote_event["data"];
    ensure!(text(quote, "InstrumentID")? == id.symbol.as_str(), "Quote symbol disagrees with metadata");
    let exchange = id.venue.as_str();
    let raw_exchange = text(quote, "ExchangeID")?;
    ensure!(
        raw_exchange.is_empty() || raw_exchange == exchange,
        "Quote venue disagrees with metadata"
    );
    let bid = decimal(quote, "BidPrice1")?;
    let ask = decimal(quote, "AskPrice1")?;
    let bid_size = quote["BidVolume1"]
        .as_u64()
        .filter(|&v| v > 0)
        .context("Invalid BidVolume1")?;
    let ask_size = quote["AskVolume1"]
        .as_u64()
        .filter(|&v| v > 0)
        .context("Invalid AskVolume1")?;
    ensure!(
        bid > Decimal::ZERO
            && ask >= bid
            && bid % tick == Decimal::ZERO
            && ask % tick == Decimal::ZERO,
        "Invalid top of book for contract tick"
    );
    let quote_tick = QuoteTick::new_checked(
        id,
        Price::from_decimal_dp(bid, precision)?,
        Price::from_decimal_dp(ask, precision)?,
        Quantity::from_decimal_dp(Decimal::from(bid_size), 0)?,
        Quantity::from_decimal_dp(Decimal::from(ask_size), 0)?,
        shanghai_time(
            text(quote, "ActionDay")?,
            text(quote, "UpdateTime")?,
            quote["UpdateMillisec"]
                .as_u64()
                .context("Invalid UpdateMillisec")?,
        )?,
        received(quote_event)?,
    )?;
    let quote_context = json!({
        "raw_exchange": raw_exchange, "resolved_exchange": exchange,
        "trading_day": quote["TradingDay"], "action_day": quote["ActionDay"],
        "update_time": quote["UpdateTime"], "update_millisec": quote["UpdateMillisec"], "cumulative_volume": quote["Volume"],
    });
    Ok((quote_tick, quote_context))
}

fn contract_for(events: &[Value], symbol: &str) -> Result<FuturesContract> {
    let instruments: Vec<_> = query(events, "instrument", 14)?
        .into_iter()
        .filter(|event| event["data"]["InstrumentID"] == symbol)
        .collect();
    let [instrument_event] = instruments.as_slice() else {
        anyhow::bail!("Missing or ambiguous contract metadata");
    };
    let instrument = &instrument_event["data"];
    let metadata_received = received(instrument_event)?;
    parse_shfe_future(
        CtpInstrument {
            instrument_id: symbol,
            exchange_id: text(instrument, "ExchangeID")?,
            product_id: text(instrument, "ProductID")?,
            product_class: text(instrument, "ProductClass")?,
            open_date: text(instrument, "OpenDate")?,
            expire_date: text(instrument, "ExpireDate")?,
            volume_multiple: instrument["VolumeMultiple"]
                .as_i64()
                .and_then(|quantity| i32::try_from(quantity).ok())
                .context("Invalid VolumeMultiple")?,
            price_tick: decimal(instrument, "PriceTick")?,
        },
        metadata_received,
        metadata_received,
    )
}

impl Replay {
    fn new(events: Vec<Value>, symbol: &str) -> Result<Self> {
        let accounts = query(&events, "account", 10)?;
        let [account] = accounts.as_slice() else {
            anyhow::bail!("Expected a single CNY account row");
        };
        let account = (*account).clone();
        Self::with_account(events, symbol, &account)
    }

    fn with_account(events: Vec<Value>, symbol: &str, account_event: &Value) -> Result<Self> {
        Self::with_risk_account(events, symbol, account_event, false)
    }

    pub(super) fn with_risk_account(
        events: Vec<Value>,
        symbol: &str,
        account_event: &Value,
        flat_cumulative: bool,
    ) -> Result<Self> {
        Self::with_risk_cash(events, symbol, account_event, flat_cumulative, false)
    }

    fn with_scoped_risk_account(
        events: Vec<Value>,
        symbol: &str,
        account_event: &Value,
    ) -> Result<Self> {
        // The test trades an isolated contract with other account positions already open.
        // Broker Available bounds local risk cash after the unrelated reservations.
        Self::with_risk_cash(events, symbol, account_event, true, true)
    }

    fn with_risk_cash(
        events: Vec<Value>,
        symbol: &str,
        account_event: &Value,
        flat_cumulative: bool,
        scoped: bool,
    ) -> Result<Self> {
        let quotes: Vec<_> = events
            .iter()
            .filter(|event| {
                event["domain"] == "MD"
                    && event["kind"] == "quote_snapshot"
                    && event["data"]["InstrumentID"] == symbol
            })
            .collect();
        ensure!(
            !quotes.is_empty(),
            "No captured quotes for the requested contract"
        );
        let contract = contract_for(&events, symbol)?;
        let id = contract.id;
        let exchange = id.venue.as_str();
        let tick = contract.price_increment.as_decimal();
        let precision = contract.price_precision;
        let (quotes, quote_contexts): (Vec<_>, Vec<_>) = quotes
            .into_iter()
            .map(|event| normalize_quote(event, id, tick, precision))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        let raw_account = &account_event["data"];
        let total = decimal(raw_account, "Balance")?;
        let available = decimal(raw_account, "Available")?;
        ensure!(
            raw_account["CurrencyID"] == "CNY" && available >= Decimal::ZERO,
            "Invalid CNY available cash"
        );
        for field in [
            "CurrMargin",
            "FrozenMargin",
            "FrozenCash",
            "FrozenCommission",
            "PositionProfit",
        ] {
            ensure!(
                scoped || decimal(raw_account, field)?.is_zero(),
                "Unvalidated account economics: {field}"
            );
        }
        let commission = decimal(raw_account, "Commission")?;
        let close_profit = decimal(raw_account, "CloseProfit")?;
        if flat_cumulative {
            ensure!(
                scoped || total == available || total - available == commission - close_profit,
                "Flat native risk cash does not reconcile from reported fields"
            );
        } else {
            ensure!(
                total == available && commission.is_zero() && close_profit.is_zero(),
                "Only captured CNY with equal balance and available is supported"
            );
        }
        let currency = Currency::CNY();
        let risk_cash = if flat_cumulative {
            available.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::ToZero)
        } else {
            available
        };
        let reported = Money::from_decimal_exact(risk_cash, currency)?;
        let balance = AccountBalance::new_checked(reported, Money::zero(currency), reported)?;
        let account_ts = received(account_event)?;
        let account = AccountState::new(
            AccountId::from(format!("{exchange}-CTP-A").as_str()),
            AccountType::Margin,
            vec![balance],
            vec![],
            true,
            UUID4::new(),
            account_ts,
            account_ts,
            Some(currency),
        );
        Ok(Self {
            events,
            instrument: contract,
            quotes,
            quote_contexts,
            account,
            execution_mass: None,
            ownership: None,
            instrument_probe: None,
        })
    }

    pub fn publish_instrument(&self) -> Result<()> {
        get_data_event_sender()
            .send(DataEvent::Data(
                InstrumentAny::from(self.instrument.clone()).into(),
            ))
            .map_err(|_| anyhow::anyhow!("Instrument receiver closed"))
    }

    pub fn publish_quotes(&self) -> Result<()> {
        let sender = get_data_event_sender();
        for (index, (quote, context)) in self.quotes.iter().zip(&self.quote_contexts).enumerate() {
            let context = CtpCustomData {
                name: MARKET_CONTEXT,
                payload: json!({"index":index,"instrument":quote.instrument_id,"context":context}),
                ts_event: quote.ts_event,
                ts_init: quote.ts_init,
            };
            sender
                .send(DataEvent::Data(Data::Custom(CustomData::from_arc(
                    Arc::new(context),
                ))))
                .map_err(|_| anyhow::anyhow!("Quote context receiver closed"))?;
            sender
                .send(DataEvent::Data((*quote).into()))
                .map_err(|_| anyhow::anyhow!("Quote receiver closed"))?;
        }
        Ok(())
    }

    pub fn publish_account(&self) {
        msgbus::send_account_state(
            MessagingSwitchboard::portfolio_update_account(),
            &self.account,
        );
    }

    pub fn require_complete_empty_queries(&self) -> Result<()> {
        ensure!(
            !self.events.iter().any(|e| matches!(
                e["kind"].as_str(),
                Some("front_disconnected" | "order_update" | "trade_update")
            )),
            "RECOVERY_REQUIRED: capture contains a disconnect or execution update"
        );
        for (kind, id) in [("position", 11), ("order", 12), ("trade", 13)] {
            ensure!(
                query(&self.events, kind, id)?.is_empty(),
                "RECOVERY_REQUIRED: non-empty {kind} query needs reconciliation"
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Consumer {
    core: StrategyCore,
    handle: LiveNodeHandle,
    id: InstrumentId,
    account: AccountId,
    expected_quotes: usize,
    received_quotes: Vec<Value>,
    received_contexts: Vec<Value>,
    observed: Rc<RefCell<Option<Value>>>,
}

impl DataActor for Consumer {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_data(
            DataType::new(MARKET_CONTEXT, None, None),
            Some(ClientId::from("CTP-PROBE-MD")),
            None,
        );
        self.subscribe_quotes(self.id, Some(ClientId::from("CTP-PROBE-MD")), None);
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let value = data
            .data
            .as_any()
            .downcast_ref::<CtpCustomData>()
            .context("Expected a CTP snapshot context")?;
        self.received_contexts.push(json!({
            "payload":value.payload, "ts_event":value.ts_event, "ts_init":value.ts_init,
        }));
        Ok(())
    }

    fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
        let index = self.received_quotes.len();
        let context = self
            .received_contexts
            .get(index)
            .context("Quote arrived before its CTP snapshot context")?;
        ensure!(
            context["payload"]["index"] == index
                && context["payload"]["instrument"] == json!(quote.instrument_id)
                && context["ts_event"] == json!(quote.ts_event)
                && context["ts_init"] == json!(quote.ts_init),
            "Quote and CTP snapshot context disagree"
        );
        self.received_quotes.push(quote_fields(quote));
        if self.received_quotes.len() < self.expected_quotes {
            return Ok(());
        }
        let instrument = self.cache().instrument(&self.id);
        let account = self.cache().account(&self.account);
        let currency = Currency::CNY();
        let balance = account
            .as_ref()
            .and_then(|account| account.balance(Some(currency)));
        let portfolio = self
            .portfolio()
            .balances_locked(&self.id.venue, Some(&self.account));
        let portfolio_matches =
            balance.is_some_and(|b| portfolio.get(&currency) == Some(&b.locked));
        *self.observed.borrow_mut() = Some(json!({
            "quote": quote_fields(quote),
            "quotes": std::mem::take(&mut self.received_quotes),
            "market_contexts": std::mem::take(&mut self.received_contexts),
            "instrument": instrument.and_then(|i| match i {
                InstrumentAny::FuturesContract(c) => Some(json!({
                    "id": c.id, "increment": c.price_increment.to_string(),
                    "multiplier": c.multiplier.to_string(), "activation": c.activation_ns, "expiration": c.expiration_ns
                })),
                _ => None,
            }),
            "balance": balance,
            "portfolio_matches": portfolio_matches,
        }));
        self.handle.stop();
        Ok(())
    }
}
nautilus_strategy!(Consumer, {});

fn quote_fields(q: &QuoteTick) -> Value {
    json!({"instrument": q.instrument_id,"bid": q.bid_price.to_string(),"ask": q.ask_price.to_string(),
           "bid_size": q.bid_size.to_string(),"ask_size": q.ask_size.to_string(),"ts_event": q.ts_event,"ts_init": q.ts_init})
}

async fn run_case(replay: Replay, name: &str, rejection: Option<&str>) -> Result<Value> {
    let replay = Rc::new(replay);
    let link = Rc::new(Link {
        mode: Mode::ReadOnly,
        session: Default::default(),
        journal: Default::default(),
        md_connected: Default::default(),
        td_connected: Default::default(),
        replay: Some(replay.clone()),
        strategy_bridge: None,
        flatten_dispatch: None,
    });
    let mut config = LiveNodeConfig {
        trader_id: "CTPCAPTURE-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(2),
        timeout_reconciliation: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    config.exec_engine.reconciliation = true;
    let mut node = LiveNodeBuilder::from_config(config)?
        .with_name(name)
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .build()?;
    let observed = Rc::new(RefCell::new(None));
    node.add_strategy(Consumer {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Capture-001".into()),
            ..Default::default()
        }),
        handle: node.handle(),
        id: replay.instrument.id,
        account: replay.account.account_id,
        expected_quotes: replay.quotes.len(),
        received_quotes: Vec::new(),
        received_contexts: Vec::new(),
        observed: observed.clone(),
    })?;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await;
    let stopped = node.state() == NodeState::Stopped;
    node.dispose();
    let result = result.context("LiveNode replay did not complete")?;
    let mut observed = observed.borrow().clone();
    let account_matches = observed.as_mut().is_some_and(|row| {
        let balance = row.as_object_mut().and_then(|row| row.remove("balance"));
        row["account_balance_matches_capture"] =
            json!(balance == Some(json!(replay.account.balances[0])));
        row["account_balance_matches_capture"] == true
    });
    let error = result.as_ref().err().map(|e| format!("{e:#}"));
    let ready = link.count("Trader", "empty_mass_report_generated") == 1;
    let subscribed = link.count("MD", "quote_subscribed") == 1;
    let clean = stopped && !link.md_connected.get() && !link.td_connected.get();
    let outcome = match rejection {
        Some(reason) => {
            error.as_deref().is_some_and(|e| e.contains(reason))
                && observed.is_none()
                && !ready
                && !subscribed
        }
        None => {
            result.is_ok()
                && ready
                && subscribed
                && observed.as_ref().is_some_and(|row| {
                    row["quotes"]
                        == json!(replay.quotes.iter().map(quote_fields).collect::<Vec<_>>())
                        && row["market_contexts"] == json!(replay.quotes.iter().zip(&replay.quote_contexts)
                            .enumerate()
                            .map(|(index, (quote, context))| json!({
                                "payload":{"index":index,"instrument":quote.instrument_id,"context":context},
                                "ts_event":quote.ts_event,"ts_init":quote.ts_init,
                            })).collect::<Vec<_>>())
                        && row["instrument"]["id"] == json!(replay.instrument.id)
                        && row["instrument"]["increment"]
                            == replay.instrument.price_increment.to_string()
                        && row["instrument"]["multiplier"]
                            == replay.instrument.multiplier.to_string()
                        && row["instrument"]["activation"] == json!(replay.instrument.activation_ns)
                        && row["instrument"]["expiration"] == json!(replay.instrument.expiration_ns)
                        && account_matches
                        && row["portfolio_matches"] == true
                })
        }
    };
    Ok(
        json!({"case":name,"matched":clean&&outcome,"stopped_cleanly":clean,"error":error,
        "empty_mass_report_generated":ready,"quote_subscription_reached_client":subscribed,
        "observed":observed,"quote_context":replay.quote_contexts[0],"quote_contexts":replay.quote_contexts,"events":link.journal.borrow().clone()}),
    )
}

pub(super) async fn run(directory: &str, symbol: &str, output: &str) -> Result<()> {
    let path = Path::new(directory);
    let summary: Value = serde_json::from_slice(&fs::read(path.join("summary.json"))?)?;
    let rows: Vec<Value> = fs::read_to_string(path.join("events.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    ensure!(
        summary["status"] == "PASS"
            && summary["mode"] == "--read-only"
            && matches!(summary["environment"].as_str(), Some("tts-7x24" | "simnow"))
            && summary["orders_submitted"] == 0
            && summary["settlement_confirmed"] == false
            && summary["event_count"] == rows.len(),
        "Capture is incomplete"
    );

    let replay = Replay::new(rows.clone(), symbol)?;
    if let Some(count) = summary["quote_snapshots_collected"].as_u64() {
        ensure!(
            count == replay.quotes.len() as u64,
            "Capture quote count differs from summary"
        );
    }
    let mut results = vec![run_case(replay, "capture", None).await?];
    for (name, expected) in [
        ("missing_terminal", "incomplete trade query"),
        ("query_error", "failed trade query"),
        ("nonempty_trade", "non-empty trade query"),
        ("disconnect", "capture contains a disconnect"),
    ] {
        let mut input = rows.clone();
        let terminal = input
            .iter_mut()
            .find(|e| e["kind"] == "trade" && e["request_id"] == 13 && e["is_last"] == true)
            .context("Original trade terminal missing")?;
        match name {
            "missing_terminal" => terminal["is_last"] = json!(false),
            "query_error" => terminal["error_id"] = json!(1),
            "nonempty_trade" => terminal["data"] = json!({"synthetic_control":true}),
            "disconnect" => input.push(json!({"domain":"Trader","kind":"front_disconnected"})),
            _ => unreachable!(),
        }
        results.push(run_case(Replay::new(input, symbol)?, name, Some(expected)).await?);
    }
    let matched = results.iter().all(|r| r["matched"] == true);
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({
            "capture": directory, "environment": summary["environment"], "matched": matched,
            "sdk_connected_from_node": false, "order_transport_implemented": false, "results": results
        }))?,
    )?;
    ensure!(
        matched,
        "Read-only replay expectations unmet; inspect {output}"
    );
    println!("Captured CTP read-only LiveNode evidence: {output}");
    Ok(())
}
