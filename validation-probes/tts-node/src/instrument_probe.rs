//! Verify captured instruments and the public order path before a CTP send boundary.
use super::*;
use nautilus_common::{
    live::runner::get_exec_event_sender,
    messages::{ExecutionEvent, execution::SubmitOrder},
};
use nautilus_model::{
    enums::{OrderSide, OrderType, TimeInForce},
    events::{OrderAccepted, OrderDenied, OrderEventAny, OrderRejected},
    identifiers::{ClientOrderId, Symbol, VenueOrderId},
    orders::Order,
};
use rust_decimal::prelude::ToPrimitive;
use std::collections::BTreeMap;

fn load(directory: &str) -> Result<Vec<Value>> {
    let raw = fs::read_to_string(Path::new(directory).join("events.jsonl"))?;
    Ok(raw
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?)
}

fn captured_quote<'a>(events: &'a [Value], symbol: &str) -> Result<&'a Value> {
    events
        .iter()
        .find(|row| {
            row["domain"] == "MD"
                && row["kind"] == "quote_snapshot"
                && row["data"]["InstrumentID"] == symbol
        })
        .context("Missing captured quote")
}

fn inspect(events: &[Value], symbol: &str, raw_exchange: &str) -> Result<Value> {
    let c = contract_for(events, symbol)?;
    let (quote, context) = normalize_quote(
        captured_quote(events, symbol)?,
        c.id,
        c.price_increment.as_decimal(),
        c.price_precision,
    )?;
    ensure!(
        c.id == InstrumentId::new(Symbol::from(symbol), Venue::from("SHFE"))
            && c.price_increment == Price::from("1")
            && c.price_precision == 0
            && c.multiplier == Quantity::from(10)
            && c.lot_size == Quantity::from(1)
            && context["raw_exchange"] == raw_exchange
            && quote.instrument_id == c.id
    );
    Ok(
        json!({"instrument":c.id,"tick":c.price_increment,"multiplier":c.multiplier,
        "lot_size":c.lot_size,"price_precision":c.price_precision,"raw_exchange":raw_exchange,
        "activation":c.activation_ns,"expiration":c.expiration_ns}),
    )
}

fn bad_fields(events: &[Value], contract: &FuturesContract) -> Result<Value> {
    let symbol = contract.id.symbol.as_str();
    let original = captured_quote(events, symbol)?;
    let tick = contract.price_increment.as_decimal();
    let price = decimal(&original["data"], "BidPrice1")?;
    let mut outcomes = BTreeMap::new();
    for (field, value, expected) in [
        ("InstrumentID", json!("hc2701"), "Quote symbol disagrees"),
        ("ExchangeID", json!("DCE"), "Quote venue disagrees"),
        (
            "BidPrice1",
            json!(f64::MAX.to_string()),
            "Invalid BidPrice1",
        ),
        (
            "AskPrice1",
            json!((price - tick).to_string()),
            "Invalid top of book",
        ),
        (
            "BidPrice1",
            json!((price - Decimal::new(1, 1)).to_string()),
            "Invalid top of book",
        ),
        ("AskVolume1", json!(0), "Invalid AskVolume1"),
        ("BidVolume1", json!(1.5), "Invalid BidVolume1"),
    ] {
        let mut event = original.clone();
        event["data"][field] = value.clone();
        let error = normalize_quote(&event, contract.id, tick, contract.price_precision)
            .err()
            .context("Invalid quote accepted")?;
        ensure!(
            error.to_string().starts_with(expected),
            "Unexpected quote error: {error:#}"
        );
        outcomes.insert(format!("{field}={value}"), error.to_string());
    }

    let mut metadata = events.to_vec();
    let selected = query(events, "instrument", 14)?
        .into_iter()
        .find(|e| e["data"]["InstrumentID"] == symbol)
        .context("Missing original instrument")?;
    let selected_index = metadata.iter().position(|e| e == selected).unwrap();
    let mut collision = selected.clone();
    collision["data"]["ExchangeID"] = json!("DCE");
    collision["is_last"] = json!(false);
    metadata.insert(selected_index, collision);
    let error = contract_for(&metadata, symbol)
        .err()
        .context("Ambiguous metadata accepted")?;
    ensure!(error.to_string() == "Missing or ambiguous contract metadata");

    let accepted = [
        ("PriceTick", json!("0"), "Invalid contract metadata"),
        ("VolumeMultiple", json!(0), "Invalid contract metadata"),
        ("ExpireDate", json!("20250101"), "Invalid contract metadata"),
        (
            "ProductClass",
            json!("2"),
            "Unsupported CTP instrument exchange or product class",
        ),
    ];
    let mut meta_outcomes = BTreeMap::new();
    let mut metadata = events.to_vec();
    for (field, value, expected) in accepted {
        metadata[selected_index]["data"][field] = value;
        let error = contract_for(&metadata, symbol)
            .err()
            .context("Invalid metadata accepted")?;
        ensure!(
            error.to_string() == expected,
            "Unexpected metadata error: {error:#}"
        );
        meta_outcomes.insert(field, expected);
        metadata[selected_index] = selected.clone();
    }

    Ok(
        json!({"quote_rejections":outcomes,"metadata_rejections":meta_outcomes,
        "same_symbol_two_venues_rejected":true}),
    )
}

#[derive(Clone, Copy)]
struct Rule {
    id: InstrumentId,
    tick: Decimal,
    low: Decimal,
    high: Decimal,
}

impl Rule {
    fn rejection(self, command: &SubmitOrder) -> Option<&'static str> {
        let order = &command.order_init;
        if command.instrument_id != self.id {
            return Some("CTP_CONTRACT_MISMATCH");
        }
        if order.order_type != OrderType::Limit {
            return Some("CTP_UNSUPPORTED_ORDER_TYPE");
        }
        if order.time_in_force != TimeInForce::Day {
            return Some("CTP_UNSUPPORTED_TIME_IN_FORCE");
        }
        if order.post_only || order.quote_quantity || order.display_qty.is_some() {
            return Some("CTP_UNSUPPORTED_ORDER_OPTION");
        }
        let volume = order.quantity.as_decimal();
        if volume <= Decimal::ZERO || !volume.fract().is_zero() || volume > Decimal::from(i32::MAX)
        {
            return Some("CTP_INVALID_CONTRACT_VOLUME");
        }
        let price = order.price.map(|p| p.as_decimal()).unwrap_or_default();
        if price <= Decimal::ZERO || price % self.tick != Decimal::ZERO {
            return Some("CTP_PRICE_OFF_TICK");
        }
        if !(self.low..=self.high).contains(&price) {
            return Some("CTP_PRICE_OUTSIDE_BAND");
        }
        None
    }
}

pub(crate) struct Transport {
    rule: Rule,
    inspected: RefCell<Vec<ClientOrderId>>,
    sink: RefCell<BTreeMap<ClientOrderId, Value>>,
}

impl Transport {
    pub(crate) fn submit(&self, command: SubmitOrder, account: AccountId) -> Result<()> {
        self.inspected.borrow_mut().push(command.client_order_id);
        let ts = command.ts_init;
        let event = if let Some(reason) = self.rule.rejection(&command) {
            OrderEventAny::Rejected(OrderRejected::new(
                command.trader_id,
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                account,
                reason.into(),
                UUID4::new(),
                ts,
                ts,
                false,
                false,
            ))
        } else {
            let price = command
                .order_init
                .price
                .context("Missing validated limit price")?;
            let contracts = command
                .order_init
                .quantity
                .as_decimal()
                .to_i32()
                .context("Missing validated integer contract quantity")?;
            self.sink.borrow_mut().insert(
                command.client_order_id,
                json!({
                    "InstrumentID":command.instrument_id.symbol,
                    "ExchangeID":command.instrument_id.venue,
                    "LimitPrice":price.to_string(),
                    "VolumeTotalOriginal":contracts,
                }),
            );
            OrderEventAny::Accepted(OrderAccepted::new(
                command.trader_id,
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                VenueOrderId::from(command.client_order_id.as_str()),
                account,
                UUID4::new(),
                ts,
                ts,
                false,
            ))
        };
        get_exec_event_sender()
            .send(ExecutionEvent::Order(event))
            .map_err(|_| anyhow::anyhow!("Closed execution event receiver"))
    }
}

#[derive(Clone, Copy, Debug)]
struct Case {
    id: &'static str,
    price: Option<Price>,
    quantity: Quantity,
    tif: TimeInForce,
    post_only: bool,
    expected: &'static str,
}

#[derive(Debug)]
struct SubmitProbe {
    core: StrategyCore,
    handle: LiveNodeHandle,
    instrument: InstrumentId,
    cases: Vec<Case>,
    observed: Rc<RefCell<BTreeMap<String, (String, String)>>>,
    sent: bool,
}

impl SubmitProbe {
    fn observe(&self, id: ClientOrderId, verdict: &str, reason: &str) {
        self.observed
            .borrow_mut()
            .insert(id.to_string(), (verdict.into(), reason.into()));
        if self.observed.borrow().len() == self.cases.len() {
            self.handle.stop();
        }
    }
}

impl DataActor for SubmitProbe {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_quotes(self.instrument, Some(ClientId::from("CTP-PROBE-MD")), None);
        Ok(())
    }

    fn on_quote(&mut self, _: &QuoteTick) -> Result<()> {
        if self.sent {
            return Ok(());
        }
        self.sent = true;
        for case in self.cases.clone() {
            let id = Some(case.id.into());
            let order = if let Some(price) = case.price {
                self.order().limit(
                    self.instrument,
                    OrderSide::Buy,
                    case.quantity,
                    price,
                    Some(case.tif),
                    None,
                    Some(case.post_only),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    id,
                )
            } else {
                self.order().market(
                    self.instrument,
                    OrderSide::Buy,
                    case.quantity,
                    Some(case.tif),
                    None,
                    None,
                    None,
                    None,
                    None,
                    id,
                )
            };
            self.submit_order(order, None, Some(ClientId::from("CTP-PROBE-TRADER")), None)?;
        }
        Ok(())
    }
}

nautilus_strategy!(SubmitProbe, {
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        self.observe(event.client_order_id, "ACCEPTED", "");
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        self.observe(event.client_order_id, "DENIED", event.reason.as_str());
    }
    fn on_order_rejected(&mut self, event: OrderRejected) {
        self.observe(event.client_order_id, "REJECTED", event.reason.as_str());
    }
});

async fn exercise(mut replay: Replay, rule: Rule, cases: Vec<Case>) -> Result<Value> {
    let transport = Rc::new(Transport {
        rule,
        inspected: Default::default(),
        sink: Default::default(),
    });
    replay.instrument_probe = Some(transport.clone());
    let link = Rc::new(Link {
        mode: Mode::ReadOnly,
        session: Default::default(),
        journal: Default::default(),
        md_connected: Default::default(),
        td_connected: Default::default(),
        replay: Some(Rc::new(replay)),
        strategy_bridge: None,
        flatten_dispatch: None,
    });
    let mut config = LiveNodeConfig {
        trader_id: "CTPCAPTURE-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    config.exec_engine.reconciliation = false;
    let mut node = LiveNodeBuilder::from_config(config)?
        .with_name("CTP-Instrument-Orders")
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link)), Box::new(Config))?
        .build()?;
    let observed = Rc::new(RefCell::new(BTreeMap::new()));
    node.add_strategy(SubmitProbe {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Probe-001".into()),
            ..Default::default()
        }),
        handle: node.handle(),
        instrument: rule.id,
        cases: cases.clone(),
        observed: observed.clone(),
        sent: false,
    })?;
    tokio::time::timeout(
        Duration::from_secs(8),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await??;
    let cache = node.kernel().cache();
    let cache = cache.borrow();
    let outcomes: Vec<_> = cases.iter().map(|case| {
        let id = ClientOrderId::from(case.id);
        let observation = observed.borrow().get(case.id).cloned();
        let status = cache.order(&id).map(|order| order.status().to_string());
        let reached = transport.inspected.borrow().contains(&id);
        let payload = transport.sink.borrow().get(&id).cloned();
        let sent = payload.is_some();
        let matched = observation.as_ref().is_some_and(|(verdict, reason)| {
            status.as_ref() == Some(verdict) && match case.expected {
                "ACCEPTED" => verdict == "ACCEPTED" && reached && payload.as_ref().is_some_and(|payload|{
                    payload["InstrumentID"] == rule.id.symbol.as_str()
                        && payload["ExchangeID"] == rule.id.venue.as_str()
                        && payload["LimitPrice"] == json!(case.price.map(|price|price.to_string()))
                        && payload["VolumeTotalOriginal"] == json!(case.quantity.as_decimal().to_i32())
                }),
                expected if expected.starts_with("CORE:") => verdict == "DENIED"
                    && reason.starts_with(expected.trim_start_matches("CORE:")) && !reached && !sent,
                expected => verdict == "REJECTED" && reason == expected && reached && !sent,
            }
        });
        json!({"case":case.id,"matched":matched,"expected":case.expected,"observation":observation,
            "cache_status":status,"client_received":reached,"mock_send_payload":payload})
    }).collect();
    drop(cache);
    node.dispose();
    Ok(
        json!({"matched":outcomes.iter().all(|row| row["matched"] == true),"outcomes":outcomes,
             "mock_send_count":transport.sink.borrow().len()}),
    )
}

pub(crate) async fn run(tts: &str, simnow: &str, local: &str, output: &str) -> Result<()> {
    let tts = load(tts)?;
    let simnow = load(simnow)?;
    let local = load(local)?;
    let tts_checks = inspect(&tts, "rb2701", "SHFE")?;
    let sim_checks = inspect(&simnow, "rb2701", "")?;
    let local_checks = inspect(&local, "rb2510", "SHFE")?;
    let contract = contract_for(&tts, "rb2701")?;
    let negative = bad_fields(&tts, &contract)?;
    let quote = &captured_quote(&tts, "rb2701")?["data"];
    let rule = Rule {
        id: contract.id,
        tick: contract.price_increment.as_decimal(),
        low: decimal(quote, "LowerLimitPrice")?,
        high: decimal(quote, "UpperLimitPrice")?,
    };
    ensure!(
        rule.low > Decimal::ZERO && rule.low <= rule.high,
        "Invalid captured price band"
    );
    let inside = decimal(quote, "BidPrice1")?;
    let good = Case {
        id: "PRICE-OK",
        price: Some(Price::from_decimal_dp(inside, 0)?),
        quantity: Quantity::from(1),
        tif: TimeInForce::Day,
        post_only: false,
        expected: "ACCEPTED",
    };
    let cases = vec![
        good,
        Case {
            id: "SIZE-TWO",
            quantity: Quantity::from(2),
            ..good
        },
        Case {
            id: "PRICE-LOWER",
            price: Some(Price::from_decimal_dp(rule.low, 0)?),
            ..good
        },
        Case {
            id: "PRICE-UPPER",
            price: Some(Price::from_decimal_dp(rule.high, 0)?),
            ..good
        },
        Case {
            id: "PRICE-DECIMAL",
            price: Some(Price::from_decimal_dp(inside + Decimal::new(1, 1), 1)?),
            expected: "CORE:PRICE_PRECISION_EXCEEDS_MAXIMUM",
            ..good
        },
        Case {
            id: "SIZE-DECIMAL",
            quantity: Quantity::from("1.5"),
            expected: "CORE:QUANTITY_PRECISION_EXCEEDS_MAXIMUM",
            ..good
        },
        Case {
            id: "BAND-ABOVE",
            price: Some(Price::from_decimal_dp(rule.high + rule.tick, 0)?),
            expected: "CTP_PRICE_OUTSIDE_BAND",
            ..good
        },
        Case {
            id: "BAND-BELOW",
            price: Some(Price::from_decimal_dp(rule.low - rule.tick, 0)?),
            expected: "CTP_PRICE_OUTSIDE_BAND",
            ..good
        },
        Case {
            id: "TYPE-MARKET",
            price: None,
            expected: "CTP_UNSUPPORTED_ORDER_TYPE",
            ..good
        },
        Case {
            id: "TIF-GTC",
            tif: TimeInForce::Gtc,
            expected: "CTP_UNSUPPORTED_TIME_IN_FORCE",
            ..good
        },
        Case {
            id: "TIF-FOK",
            tif: TimeInForce::Fok,
            expected: "CTP_UNSUPPORTED_TIME_IN_FORCE",
            ..good
        },
        Case {
            id: "POST-ONLY",
            post_only: true,
            expected: "CTP_UNSUPPORTED_ORDER_OPTION",
            ..good
        },
    ];
    let accounts = query(&tts, "account", 10)?;
    let [account] = accounts.as_slice() else {
        anyhow::bail!("Expected one captured CNY account")
    };
    let account = (*account).clone();
    let replay = Replay::with_scoped_risk_account(tts.clone(), "rb2701", &account)?;
    let actual = exercise(replay, rule, cases).await?;

    // Existing captures all have tick 1. An authored coarser grid distinguishes decimal precision from tick alignment.
    let mut coarse = tts;
    for event in &mut coarse {
        if event["data"]["InstrumentID"] != "rb2701" {
            continue;
        }
        if event["kind"] == "instrument" {
            event["data"]["PriceTick"] = json!("5");
        }
        if event["kind"] == "quote_snapshot" {
            event["data"]["BidPrice1"] = json!("3070");
            event["data"]["AskPrice1"] = json!("3075");
        }
    }
    let replay = Replay::with_scoped_risk_account(coarse, "rb2701", &account)?;
    let coarse = exercise(
        replay,
        Rule {
            tick: Decimal::from(5),
            ..rule
        },
        vec![
            Case {
                id: "GRID-OK",
                price: Some(Price::from("3070")),
                ..good
            },
            Case {
                id: "GRID-OFF",
                price: Some(Price::from("3071")),
                expected: "CTP_PRICE_OFF_TICK",
                ..good
            },
        ],
    )
    .await?;

    let matched = actual["matched"] == true && coarse["matched"] == true;
    fs::write(
        output,
        serde_json::to_string_pretty(&json!({
            "id":"CTP-INSTRUMENT-ORDER-057","matched":matched,
            "metadata":{"tts":tts_checks,"simnow":sim_checks,"localctp":local_checks},
            "negative_input":negative,"captured_rb_live":actual,"authored_tick_5_live":coarse,
            "sdk_sends":0,
        }))? + "\n",
    )?;
    ensure!(
        matched,
        "Instrument or order results differ from expected; inspect {output}"
    );
    Ok(())
}
