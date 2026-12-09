//! Kill the Nautilus controller between a native insert and delivery of its acknowledgement.
use super::{Bridge, Config, Factory, Link, Mode, ProbeStrategy, Replay, output_lines, rows};
use crate::{
    file_cache::FileFactory,
    read_only::{decimal, received, text},
};
use anyhow::{Context, Result, ensure};
use nautilus_common::enums::Environment;
use nautilus_core::UUID4;
use nautilus_live::{builder::LiveNodeBuilder, config::LiveNodeConfig, node::NodeRunMode};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::{OrderEventAny, OrderFilled},
    identifiers::{ClientId, ClientOrderId, TradeId, VenueOrderId},
    orders::{Order, OrderAny},
    reports::{ExecutionMassStatus, OrderStatusReport, PositionStatusReport},
    types::{Currency, Price, Quantity},
};
use nautilus_trading::strategy::{StrategyConfig, StrategyCore};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::fs::DirBuilderExt,
    os::unix::process::{CommandExt, ExitStatusExt},
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrashMode {
    Controller,
    ColdWorking,
    ColdFilled,
}

fn native_order<'a>(intent: &Value, snapshot: &'a Value, filled: bool) -> Result<&'a Value> {
    let orders = snapshot["orders"]
        .as_array()
        .context("No new order query")?;
    let mut active = orders.iter().filter(|row| {
        if filled {
            row["OrderRef"] == intent["OrderRef"]
                && row["FrontID"] == intent["FrontID"]
                && row["SessionID"] == intent["SessionID"]
        } else {
            row["OrderStatus"] == "3"
        }
    });
    let order = active.next().context("No matching native close")?;
    ensure!(active.next().is_none(), "Unexpected additional activity");
    for field in [
        "TradingDay",
        "FrontID",
        "SessionID",
        "OrderRef",
        "ExchangeID",
        "InstrumentID",
        "Direction",
        "CombOffsetFlag",
        "VolumeTotalOriginal",
    ] {
        ensure!(
            intent[field] == order[field],
            "Original outbound {field} changed"
        );
    }
    ensure!(
        text(&snapshot["new_login"], "TradingDay")? == text(order, "TradingDay")?
            && snapshot["new_login"]["SessionID"] != order["SessionID"]
            && snapshot["old_session"] == order["SessionID"]
            && order["CombOffsetFlag"] == "3"
            && !text(order, "OrderSysID")?.trim().is_empty()
            && if filled {
                order["OrderStatus"] == "0"
                    && order["VolumeTotal"] == 0
                    && order["VolumeTraded"] == 1
                    && orders.iter().all(|row| {
                        matches!(row["OrderStatus"].as_str(), Some("0" | "2" | "4" | "5"))
                            || row["OrderSubmitStatus"] == "4"
                    })
            } else {
                order["VolumeTotal"] == 1 && order["VolumeTraded"] == 0
            }
            && text(order, "LimitPrice")?.parse::<f64>().ok() == intent["LimitPrice"].as_f64(),
        "Session, offset, or remainder is not fully established"
    );
    Ok(order)
}

fn validate_open(snapshot: &Value, opening: &OrderFilled, closed: bool) -> Result<()> {
    let day = &snapshot["new_login"]["TradingDay"];
    let details = snapshot["position_detail"]
        .as_array()
        .context("Missing position details")?;
    let relevant_details: Vec<_> = details
        .iter()
        .filter(|row| {
            if closed {
                row["TradeID"].as_str().map(str::trim) == Some(opening.trade_id.as_str())
            } else {
                row["Volume"] != 0
            }
        })
        .collect();
    let [detail] = relevant_details.as_slice() else {
        anyhow::bail!("Expected a single position detail for the actual opening fill");
    };
    let trades = snapshot["trades"]
        .as_array()
        .context("Missing trade query")?;
    let matches: Vec<_> = trades
        .iter()
        .filter(|row| {
            row["ExchangeID"] == "SHFE"
                && row["InstrumentID"] == "rb2701"
                && row["TradeID"].as_str().map(str::trim) == Some(opening.trade_id.as_str())
        })
        .collect();
    let [trade] = matches.as_slice() else {
        anyhow::bail!("Missing or ambiguous original trade in the fresh session");
    };
    ensure!(
        snapshot["account_count"] == 1
            && detail["ExchangeID"] == "SHFE"
            && detail["InstrumentID"] == "rb2701"
            && &detail["TradingDay"] == day
            && &detail["OpenDate"] == day
            && detail["Direction"] == "0"
            && detail["HedgeFlag"] == "1"
            && detail["TradeID"] == trade["TradeID"]
            && detail["Volume"] == u64::from(!closed)
            && detail["CloseVolume"] == u64::from(closed)
            && (!closed || details.iter().all(|row| row["Volume"] == 0))
            && &trade["TradingDay"] == day
            && trade["Direction"] == "0"
            && trade["OffsetFlag"] == "0"
            && trade["HedgeFlag"] == "1"
            && trade["Volume"] == 1
            && text(trade, "OrderSysID")?.trim() == opening.venue_order_id.as_str()
            && decimal(trade, "Price")? == opening.last_px.as_decimal(),
        "Fresh detail or execution disagrees with the durable original opening"
    );
    Ok(())
}

fn closing_trade<'a>(
    snapshot: &'a Value,
    order: &Value,
    opening: &OrderFilled,
) -> Result<&'a Value> {
    let trades = snapshot["trades"]
        .as_array()
        .context("Missing trade query")?;
    let matches: Vec<_> = trades
        .iter()
        .filter(|row| {
            row["ExchangeID"] == order["ExchangeID"] && row["OrderSysID"] == order["OrderSysID"]
        })
        .collect();
    let [trade] = matches.as_slice() else {
        anyhow::bail!("Missing or ambiguous CTP closing trade");
    };
    let trade_id = text(trade, "TradeID")?.trim();
    ensure!(
        !trade_id.is_empty()
            && trade_id != opening.trade_id.as_str()
            && ["TradingDay", "OrderRef", "InstrumentID", "Direction"]
                .iter()
                .all(|field| trade[field] == order[field])
            && trade["OffsetFlag"] == "3"
            && trade["HedgeFlag"] == "1"
            && trade["Volume"] == 1
            && decimal(trade, "Price")? >= decimal(order, "LimitPrice")?,
        "Actual closing trade does not match the original CloseToday order"
    );
    Ok(trade)
}

pub(crate) async fn restore(market: &str, dir: &Path, restart: Option<(&str, &str)>) -> Result<()> {
    let mut native = restart
        .map(|(probe, profile)| {
            Command::new(probe)
                .args([profile, "--strategy-bridge-restart"])
                .env_remove("CTP_BRIDGE_CRASH_DIR")
                .env_remove("CTP_BRIDGE_QUERY_ACK")
                .env("CTP_BRIDGE_RESTART_DIR", dir)
                .env("CTP_TTS_INSTRUMENT", "rb2701")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        })
        .transpose()?;
    let result = restore_core(market, dir, native.as_mut(), false, false).await;
    if let Some(child) = native.as_mut() {
        child.stdin.take();
        let status = child.wait()?;
        result?;
        ensure!(
            status.success(),
            "Fresh native process failed or needed fallback"
        );
        Ok(())
    } else {
        result
    }
}

pub(crate) async fn recheck_filled(market: &str, dir: &Path) -> Result<()> {
    restore_core(market, dir, None, true, false).await
}


const IDENTITY_FIELDS: [&str; 8] = [
    "schema", "account_id", "client_id", "client_order_id",
    "TradingDay", "FrontID", "SessionID", "OrderRef",
];

fn validate_identity(identity: &Value) -> Result<()> {
    let fields = identity.as_object().context("Identity must be an object")?;
    ensure!(fields.len() == IDENTITY_FIELDS.len()
        && IDENTITY_FIELDS.iter().all(|key| fields.contains_key(*key))
        && identity["schema"] == 1, "Unexpected minimal identity fields");
    for field in ["account_id", "client_id", "client_order_id"] {
        ensure!(!text(identity, field)?.is_empty(), "Empty identity {field}");
    }
    let day = text(identity, "TradingDay")?;
    ensure!(day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit())
        && jiff::civil::Date::strptime("%Y%m%d", day).is_ok(), "Invalid identity day");
    for field in ["FrontID", "SessionID"] {
        ensure!(identity[field].as_i64().and_then(|v| i32::try_from(v).ok())
            .is_some_and(|v| v != 0), "Invalid identity {field}");
    }
    let reference = text(identity, "OrderRef")?;
    ensure!(!reference.is_empty() && reference.len() <= 12
        && reference.bytes().all(|b| b.is_ascii_digit())
        && reference.parse::<u64>().is_ok_and(|v| v > 0), "Invalid identity OrderRef");
    Ok(())
}

// Only the preparation side is permitted to read the original full outbound
// event. The recovery workspace contains no intent or controller checkpoint.
pub(crate) fn prepare_minimal(source: &Path, target: &Path) -> Result<()> {
    let full = read(&source.join("intent.json"))?;
    let data = &full["data"];
    let client = text(data, "nautilus_client_order_id")?;
    let cache = read(&source.join("core-cache.json"))?;
    let original = OrderAny::from_events(serde_json::from_value(cache["orders"][client].clone())?)?;
    let account = original.account_id().context("Original Core account missing")?;
    let before = read(&source.join("controller-ready.json"))?;
    ensure!(original.client_order_id().as_str() == client
        && before["client_order_id"] == client
        && before["strategy_id"] == original.strategy_id().as_str()
        && before["state"] == "SUBMITTED" && before["venue_order_id"].is_null()
        && original.status() == OrderStatus::Submitted && original.venue_order_id().is_none(),
        "Source is not an original unknown-submit checkpoint");
    let identity = json!({
        "schema": 1, "account_id": account, "client_id": cache["index_client"][client],
        "client_order_id": client, "TradingDay": data["TradingDay"],
        "FrontID": data["FrontID"], "SessionID": data["SessionID"], "OrderRef": data["OrderRef"],
    });
    validate_identity(&identity)?;
    fs::DirBuilder::new().mode(0o700).create(target)?;
    for file in ["core-cache.json", "fresh-query.json", "preflight-account.json"] {
        fs::copy(source.join(file), target.join(file))?;
    }
    fs::write(target.join("identity.json"), serde_json::to_vec_pretty(&identity)?)?;
    Ok(())
}

// Rebuild the native order attributes from actual persisted Core order events,
// not from a copy of the original outbound command. This is a bounded SHFE
// one-lot fixture, not a general adapter mapping implementation.
fn minimal_intent(dir: &Path) -> Result<Value> {
    ensure!(!dir.join("intent.json").exists() && !dir.join("controller-ready.json").exists(),
        "Minimal recovery must not have access to the full intent or controller checkpoint");
    let identity = read(&dir.join("identity.json"))?;
    validate_identity(&identity)?;
    let client = text(&identity, "client_order_id")?;
    let cache = read(&dir.join("core-cache.json"))?;
    ensure!(cache["orders"][client].is_array(), "Minimal identity Core order missing");
    let original = OrderAny::from_events(serde_json::from_value(cache["orders"][client].clone())?)?;
    ensure!(original.client_order_id().as_str() == client
        && original.account_id().is_some_and(|id| id.as_str() == identity["account_id"].as_str().unwrap_or(""))
        && cache["index_client"][client] == identity["client_id"]
        && identity["client_id"] == "CTP-PROBE-TRADER", "Minimal identity Core account or client route mismatch");
    ensure!(original.status() == OrderStatus::Submitted && original.venue_order_id().is_none()
        && original.is_reduce_only() && original.order_side() == OrderSide::Sell
        && original.order_type() == OrderType::Limit && original.time_in_force() == TimeInForce::Day
        && original.quantity() == Quantity::from(1)
        && original.instrument_id().to_string() == "rb2701.SHFE"
        && original.tags().is_some_and(|tags| tags.len() == 1 && tags[0].as_str() == "ctp.offset=CLOSE_TODAY"),
        "Minimal recovery Core order shape unsupported");
    let price = original.price().context("Minimal recovery Core limit price missing")?;
    let snapshot = read(&dir.join("fresh-query.json"))?;
    let rows = snapshot["orders"].as_array().context("Missing native order query")?;
    let fields = ["TradingDay", "FrontID", "SessionID", "OrderRef"];
    let mut matching = rows.iter().filter(|row| fields.iter().all(|f| row[*f] == identity[*f]));
    let row = matching.next().context("Minimal native identity not found")?;
    ensure!(matching.next().is_none(), "Minimal native identity duplicated");
    let system = text(row, "OrderSysID")?.trim();
    ensure!(!system.is_empty(), "Minimal native identity has no system ID");
    ensure!(rows.iter().filter(|other|
        other["TradingDay"] == row["TradingDay"] && other["ExchangeID"] == row["ExchangeID"]
        && other["InstrumentID"] == row["InstrumentID"]
        && other["OrderSysID"].as_str().is_some_and(|v| v.trim() == system)).count() == 1,
        "Minimal native system identity duplicated");
    ensure!(row["InstrumentID"] == original.instrument_id().symbol.as_str()
        && row["ExchangeID"] == original.instrument_id().venue.as_str()
        && row["Direction"] == "1" && row["CombOffsetFlag"] == "3"
        && row["VolumeTotalOriginal"] == 1
        && decimal(row, "LimitPrice")? == price.as_decimal(),
        "Minimal native order disagrees with Core attributes");
    // The older offline reconciliation fixture uses a collection timestamp.
    // Here use the actual persisted Submitted event time; it is not a claim
    // about exchange acceptance time and not part of the identity record.
    Ok(json!({"received_ns": original.ts_last().as_u64().to_string(), "data": {
        "nautilus_client_order_id": client, "TradingDay": identity["TradingDay"],
        "FrontID": identity["FrontID"], "SessionID": identity["SessionID"], "OrderRef": identity["OrderRef"],
        "InstrumentID": original.instrument_id().symbol.as_str(),
        "ExchangeID": original.instrument_id().venue.as_str(),
        "Direction": "1", "CombOffsetFlag": "3", "VolumeTotalOriginal": 1, "LimitPrice": price.as_f64(),
    }}))
}

pub(crate) async fn restore_minimal(market: &str, dir: &Path) -> Result<()> {
    ensure!(!dir.join("restored-core.json").exists() && !dir.join("core-recovery.json").exists(),
        "Use a fresh minimal recovery workspace");
    restore_core(market, dir, None, false, true).await
}

async fn restore_core(
    market: &str,
    dir: &Path,
    mut native_child: Option<&mut std::process::Child>,
    committed: bool,
    minimal: bool,
) -> Result<()> {
    let rx = native_child.as_deref_mut().map(output_lines).transpose()?;
    if let Some(child) = native_child.as_deref_mut() {
        tokio::time::timeout(Duration::from_secs(38), async {
            while !dir.join("fresh-query.json").is_file() {
                ensure!(
                    child.try_wait()?.is_none(),
                    "Fresh native process exited before proving original order"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("Timed out waiting for fresh broker snapshot")??;
    }
    let intent_event = if minimal { minimal_intent(dir)? } else { read(&dir.join("intent.json"))? };
    let intent = &intent_event["data"];
    let before = if minimal { Value::Null } else { read(&dir.join("controller-ready.json"))? };
    let snapshot = read(&dir.join("fresh-query.json"))?;
    let filled = snapshot["fill_capture_completed_ns"].is_string();
    ensure!(
        !committed || filled,
        "Committed replay requires a terminal CTP snapshot"
    );
    let raw = native_order(intent, &snapshot, filled)?;
    let positions = snapshot["position"]
        .as_array()
        .context("Missing replacement positions")?;
    let flat = |p: &Value| {
        [
            "Position",
            "TodayPosition",
            "YdPosition",
            "ShortFrozen",
            "LongFrozen",
        ]
        .iter()
        .all(|field| p[field] == 0)
    };
    let (positions, other): (Vec<_>, Vec<_>) = positions
        .iter()
        .partition(|p| p["InstrumentID"] == intent["InstrumentID"]);
    ensure!(
        other.into_iter().all(flat),
        "Replacement account has exposure outside the probe contract"
    );
    ensure!(
        if filled {
            positions.into_iter().all(flat)
        } else {
            matches!(positions.as_slice(),[p] if p["Position"] == 1 && p["TodayPosition"] == 1
                && p["YdPosition"] == 0 && p["ShortFrozen"] == 1 && p["LongFrozen"] == 0)
        },
        "Wrong native inventory after takeover"
    );
    let client = ClientOrderId::from(text(intent, "nautilus_client_order_id")?);
    let venue = VenueOrderId::from(text(raw, "OrderSysID")?.trim());
    ensure!(
        minimal || (before["client_order_id"] == client.as_str()
            && before["state"] == "SUBMITTED"
            && before["venue_order_id"].is_null()),
        "Old controller was past the unknown-submit state"
    );

    let cache_path = dir.join("core-cache.json");
    let persisted = read(&cache_path)?;
    let order_events: Vec<OrderEventAny> =
        serde_json::from_value(persisted["orders"][client.as_str()].clone())?;
    let original = OrderAny::from_events(order_events)?;
    ensure!(
        original.status() == OrderStatus::Submitted
            && original.venue_order_id().is_none()
            && original.is_reduce_only()
            && (minimal || original.strategy_id().as_str() == before["strategy_id"]),
        "Durable closing order is inconsistent with the crash checkpoint"
    );
    let orig_positions = persisted["positions"]
        .as_object()
        .context("Missing durable positions")?;
    let [stored] = orig_positions
        .values()
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .context("Missing durable opening position")?;
    let stored: nautilus_model::position::Position = serde_json::from_value(stored.clone())?;
    ensure!(
        stored.quantity == Quantity::from(1)
            && stored.events.len() == 1
            && stored.events[0].commission.is_none(),
        "Expected single actual durable opening trade with unknown fees"
    );
    if rx.is_some() || snapshot.get("position_detail").is_some() {
        validate_open(&snapshot, &stored.events[0], filled)?;
    }

    let native = read(&dir.join("preflight-account.json"))?;
    let mut replay = Replay::with_risk_account(rows(market)?, "rb2701", &native, true)?;
    let collection = received(&intent_event)?;
    let account = replay.account.account_id;
    let id = replay.instrument.id;
    if minimal {
        ensure!(original.account_id() == Some(account) && original.instrument_id() == id,
            "Minimal recovery replay account or instrument mismatch");
        ensure!(persisted["index_position"][client.as_str()] == json!(stored.id),
            "Minimal recovery Core position index missing or inconsistent");
    }
    let status = if filled {
        OrderStatus::Filled
    } else {
        OrderStatus::Accepted
    };
    let fill = if filled {
        let trade = closing_trade(&snapshot, raw, &stored.events[0])?;
        let ts_event = crate::read_only::shanghai_time(
            text(trade, "TradeDate")?,
            text(trade, "TradeTime")?,
            0,
        )?;
        ensure!(
            ts_event > stored.events[0].ts_event,
            "Closing trade precedes durable opening"
        );
        let ts_init = received(&json!({"received_ns":snapshot["fill_capture_completed_ns"]}))?;
        Some(OrderFilled::new(
            original.trader_id(),
            original.strategy_id(),
            id,
            client,
            venue,
            account,
            TradeId::from(text(trade, "TradeID")?.trim()),
            OrderSide::Sell,
            OrderType::Limit,
            Quantity::from(1),
            Price::from_decimal_dp(decimal(trade, "Price")?, replay.instrument.price_precision)?,
            Currency::CNY(),
            LiquiditySide::NoLiquiditySide,
            UUID4::new(),
            ts_event,
            ts_init,
            true,
            Some(stored.id),
            None,
            None,
        ))
    } else {
        None
    };
    let mut order = OrderStatusReport::new(
        account,
        id,
        Some(client),
        venue,
        Some(OrderSide::Sell),
        OrderType::Limit,
        TimeInForce::Day,
        status,
        Quantity::from(1),
        Quantity::from(u64::from(filled)),
        collection,
        collection,
        collection,
        None,
    )
    .with_reduce_only(true);
    order.price = Some(Price::from_decimal_dp(
        decimal(raw, "LimitPrice")?,
        replay.instrument.price_precision,
    )?);
    order.venue_position_id = Some(stored.id);
    order.avg_px = fill.as_ref().map(|fill| fill.last_px.as_decimal());
    let mut mass = ExecutionMassStatus::new(
        ClientId::from("CTP-PROBE-TRADER"),
        account,
        id.venue,
        collection,
        None,
    );
    mass.add_order_reports(vec![order]);
    if !filled {
        mass.add_position_reports(vec![PositionStatusReport::new(
            account,
            id,
            PositionSide::Long,
            Quantity::from(1),
            collection,
            collection,
            None,
            Some(stored.id),
            Some(stored.avg_px_open),
        )]);
    }
    replay.execution_mass = Some(Ok(mass));
    let online = native_child.filter(|_| !filled).map(|child| {
        let bridge = Rc::new(Bridge::new(child.stdin.take(), false));
        {
            let mut state = bridge.0.borrow_mut();
            state.venues.insert(venue.to_string(), client);
            state.accepted.insert(client);
            state.recovered = Some((original.clone(), raw.clone()));
        }
        bridge
    });
    let link = Rc::new(Link {
        mode: Mode::ReadOnly,
        session: Default::default(),
        journal: Default::default(),
        md_connected: Default::default(),
        td_connected: Default::default(),
        replay: Some(Rc::new(replay)),
        strategy_bridge: online.clone(),
        flatten_dispatch: None,
    });
    // Work from a byte-for-byte copy to retain the actual stopped controller state.
    let restored = if committed {
        let checked = dir.join("rechecked-core.json");
        fs::copy(dir.join("restored-core.json"), &checked)?;
        checked
    } else {
        let restored = dir.join("restored-core.json");
        fs::copy(&cache_path, &restored)?;
        restored
    };
    let mut config = LiveNodeConfig {
        trader_id: "CTPBRIDGE-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        ..Default::default()
    };
    config.exec_engine.reconciliation = true;
    config.exec_engine.load_cache = true;
    config.exec_engine.generate_missing_orders = false;
    let mut node = LiveNodeBuilder::from_config(config)?
        .with_name("TTS-Unknown-Submit-Recovery")
        .with_cache_database_factory(Box::new(FileFactory::new(restored)))
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .build()?;
    let cache = node.kernel().cache();
    let checked = || -> Result<()> {
        let cache = cache.borrow();
        let accepted = cache.order(&client).context("Original Core order lost")?;
        let positions = cache.positions_open(None, Some(&id), None, Some(&account), None);
        ensure!(
            accepted.status() == OrderStatus::Accepted
                && accepted.venue_order_id() == Some(venue)
                && accepted.leaves_qty() == Quantity::from(1)
                && accepted.strategy_id() == original.strategy_id()
                && matches!(positions.as_slice(), [p] if p.quantity == Quantity::from(1)
                    && p.events.len()==1 && p.events[0].trade_id==stored.events[0].trade_id),
            "Recovered Core did not preserve original strategy order and opening trade"
        );
        Ok(())
    };
    let mut online_report = None;
    let mut close_report = None;
    if let Some(fill) = fill {
        // Keep all strategy commands disabled until the actual trade and flat query agree.
        // The terminal report binds the venue ID but cannot carry a CTP fill with an unknown fee.
        node.start().await?;
        ensure!(node.is_running(), "Terminal recovery Core did not start");
        let reconciled = (|| -> Result<Value> {
            if !committed {
                checked()?;
                node.kernel()
                    .exec_engine()
                    .borrow_mut()
                    .process(&OrderEventAny::Filled(fill.clone()));
            }
            inspect_closed(&cache.borrow(), &fill, &stored.events[0])
        })();
        node.stop().await?;
        close_report = Some(reconciled?);
    } else if let (Some(bridge), Some(rx)) = (online, rx) {
        node.add_strategy(ProbeStrategy {
            ownership_role_b: None,
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some(original.strategy_id()),
                ..Default::default()
            }),
            bridge: bridge.clone(),
        })?;
        let handle = node.handle();
        let drive = async {
            let result = async {
                while !handle.is_running() {
                    tokio::time::sleep(Duration::from_millis(3)).await;
                }
                checked()?;
                loop {
                    if let Some(error) = bridge.0.borrow().error.clone() {
                        anyhow::bail!(error);
                    }
                    match rx.try_recv() {
                        Ok(line) => {
                            if let Some(value) = line.strip_prefix("CTP_BRIDGE ") {
                                bridge.ingest(serde_json::from_str(value)?, account)?;
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    }
                }
                let state = bridge.0.borrow();
                let [cancel, flatten] = state.commands.as_slice() else {
                    anyhow::bail!("Recovered strategy did not send exactly two commands");
                };
                let orders = cache.borrow();
                ensure!(
                    cancel["request_id"] == 71 && cancel["client_order_id"] == client.as_str()
                        && flatten["request_id"] == 100 && flatten["order"]["offset"] == "3"
                        && matches!(orders.order(&client), Some(order) if order.status() == OrderStatus::Canceled)
                        && orders.positions_open(None, Some(&id), None, Some(&account), None).is_empty()
                        && state.strategy_events.iter().any(|e| e["kind"] == "canceled" && e["client"] == client.as_str())
                        && state.strategy_events.iter().any(|e| e["kind"] == "filled" && e["client"] == "CTP-STRATEGY-100"),
                    "Recovered strategy did not observe the cancel and the new closing fill"
                );
                Ok::<_, anyhow::Error>(json!({"commands":state.commands,"strategy_events":state.strategy_events,
                    "final_net_lots":0}))
            }.await;
            bridge.0.borrow_mut().input.take();
            handle.stop();
            result
        };
        let (lifecycle, result) = tokio::time::timeout(Duration::from_secs(100), async {
            tokio::join!(node.run_with_mode(NodeRunMode::Hosted), drive)
        })
        .await
        .context("Online recovery timed out")?;
        lifecycle?;
        online_report = Some(result?);
    } else {
        node.start().await?;
        ensure!(node.is_running(), "Recovered Core did not enter running");
        let reconciled = checked();
        node.stop().await?;
        reconciled?;
    }
    node.dispose();
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Restored Core attempted old submission"
    );
    let report = json!({"order_status":if filled {"FILLED"} else {"ACCEPTED"},"client_order_id":client,"venue_order_id":venue,
        "strategy_id":original.strategy_id(),"position_lots":u64::from(!filled),
        "frozen_lots":u64::from(!filled),"available_today":0,
        "restored_open_trade":stored.events[0].trade_id,"new_orders_sent":0,
        "cold_process_pid":std::process::id(),"online":online_report,"closing":close_report,
        "closing_events_dispatched":u64::from(filled && !committed)});
    fs::write(
        dir.join(if committed {
            "core-recheck.json"
        } else {
            "core-recovery.json"
        }),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(())
}

fn inspect_closed(
    cache: &nautilus_common::cache::Cache,
    fill: &OrderFilled,
    opening: &OrderFilled,
) -> Result<Value> {
    let order = cache
        .order(&fill.client_order_id)
        .context("Recovered closing order lost")?;
    let positions = cache.positions(
        None,
        Some(&fill.instrument_id),
        None,
        Some(&fill.account_id),
        None,
    );
    let [position] = positions.as_slice() else {
        anyhow::bail!("Expected exactly the original Core position");
    };
    let is_actual = |candidate: &OrderFilled| {
        candidate.trade_id == fill.trade_id
            && candidate.client_order_id == fill.client_order_id
            && candidate.venue_order_id == fill.venue_order_id
            && candidate.strategy_id == fill.strategy_id
            && candidate.last_px == fill.last_px
            && candidate.last_qty == fill.last_qty
            && candidate.ts_event == fill.ts_event
            && candidate.commission.is_none()
    };
    let actual_fills: Vec<_> = order
        .events()
        .iter()
        .filter_map(|event| match event {
            OrderEventAny::Filled(event) => Some(event),
            _ => None,
        })
        .collect();
    ensure!(
        order.status() == OrderStatus::Filled
            && order.venue_order_id() == Some(fill.venue_order_id)
            && order.strategy_id() == fill.strategy_id
            && matches!(actual_fills.as_slice(), [event] if is_actual(event))
            && position.quantity.is_zero()
            && position.is_closed()
            && matches!(position.events.as_slice(), [first, last] if first.trade_id == opening.trade_id
            && first.last_px == opening.last_px && first.commission.is_none() && is_actual(last)),
        "Closing trade was not accounted exactly once against the original position"
    );
    Ok(
        json!({"trade_id":fill.trade_id,"trade_price":fill.last_px,"quantity":fill.last_qty,
        "commission":null,"order_fill_event_count":1,"position_trade_count":2,
        "core_realized_pnl_without_unknown_fees_cny":position.realized_pnl.map(|m|m.as_decimal().to_string())}),
    )
}

fn wait(deadline: Instant, mut condition: impl FnMut() -> Result<bool>) -> Result<()> {
    while Instant::now() < deadline {
        if condition()? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(18));
    }
    anyhow::bail!("Timed out waiting for the bounded native recovery checkpoint")
}

pub(crate) fn run(
    probe: &str,
    profile: &str,
    market: &str,
    output: &Path,
    mode: CrashMode,
) -> Result<()> {
    let dir = crate::read_only::execution::race::fill::journal::run_directory(
        output,
        "native-strategy-crash",
    )?;
    let exe = std::env::current_exe()?;
    let log = File::create(dir.join("controller.log"))?;
    let mut command = Command::new(&exe);
    command
        .process_group(0)
        .arg("--tts-strategy-bridge")
        .args([probe, profile, market])
        .arg(dir.join("controller.json"))
        .env("CTP_BRIDGE_CRASH_DIR", &dir)
        .env_remove("CTP_BRIDGE_QUERY_ACK")
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .env_remove("CTP_BRIDGE_CLOSE_BEFORE_ACK");
    if mode == CrashMode::ColdFilled {
        command.env("CTP_BRIDGE_CLOSE_BEFORE_ACK", "1");
    }
    let mut child = command.spawn()?;
    let ready = wait(Instant::now() + Duration::from_secs(50), || {
        ensure!(
            child.try_wait()?.is_none(),
            "Strategy controller exited before interruption"
        );
        Ok(dir.join("controller-ready.json").is_file())
    });
    if ready.is_err() {
        if child.try_wait()?.is_none() {
            child.kill()?;
            child.wait()?;
        }
        // Unblock native bounded cancel/flatten even if the desired checkpoint could not be reached.
        fs::write(dir.join("controller-killed"), b"1")?;
        fs::write(dir.join("recovery-finished"), b"1")?;
        if let Ok(native) = fs::read_to_string(dir.join("native-dir")) {
            wait(Instant::now() + Duration::from_secs(55), || {
                Ok(Path::new(&native).join("summary.json").is_file())
            })?;
        }
        return ready;
    }
    if mode != CrashMode::Controller {
        return restart_group(child, &exe, probe, profile, market, &dir, output, mode);
    }
    child.kill()?;
    ensure!(
        child.wait()?.signal() == Some(9),
        "Controller was not terminated by SIGKILL"
    );
    fs::write(dir.join("controller-killed"), b"1")?;
    let native = fs::read_to_string(dir.join("native-dir"))?;
    let recovery = (|| -> Result<()> {
        wait(Instant::now() + Duration::from_secs(24), || {
            Ok(dir.join("fresh-query.json").is_file())
        })?;
        let log = File::create(dir.join("recovery.log"))?;
        let status = Command::new(&exe)
            .arg("--tts-native-crash-core-restore")
            .arg(market)
            .arg(&dir)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?;
        ensure!(
            status.success(),
            "Fresh Core recovery failed; see {}",
            dir.join("recovery.log").display()
        );
        Ok(())
    })();
    fs::write(dir.join("recovery-finished"), b"1")?;
    let summary = Path::new(&native).join("summary.json");
    wait(Instant::now() + Duration::from_secs(60), || {
        Ok(summary.is_file() && read(&summary).is_ok())
    })?;
    recovery?;
    ensure!(
        read(&summary)?["status"] == "PASS",
        "Native emergency cleanup or query failed"
    );
    let events = rows(&native)?;
    let old = read(&dir.join("intent.json"))?;
    let recovery = read(&dir.join("core-recovery.json"))?;
    let before = read(&dir.join("controller-ready.json"))?;
    ensure!(
        before["controller_pid"] != recovery["cold_process_pid"]
            && events
                .iter()
                .filter(|e| e["kind"] == "test_insert" && e["request_id"] == 70)
                .count()
                == 1,
        "Continuation reused the controller or resubmitted"
    );
    let canceled = events
        .iter()
        .find(|e| e["kind"] == "test_cancel" && e["request_id"] == 71)
        .context("Missing native cleanup cancellation")?;
    ensure!(
        canceled["data"]["OrderSysID"] == recovery["venue_order_id"]
            && canceled["data"]["SessionID"] == old["data"]["SessionID"]
            && canceled["data"]["current_session"] != old["data"]["SessionID"],
        "Cleanup did not cancel the same order from the replacement session"
    );
    let report = json!({"id":"CTP-NATIVE-UNKNOWN-SUBMIT-027","assertions":"PASS",
        "native_capture":native,"crash_checkpoint":before,"recovery":recovery,
        "controller_killed_with_sigkill":true,"resting_order_resubmissions":0,
        "native_cleanup":"REPLACEMENT_SESSION_CANCEL_AND_FLATTEN"});
    fs::write(output, serde_json::to_string_pretty(&report)? + "\n")?;
    println!(
        "Native unknown submit recovered; evidence: {}",
        output.display()
    );
    Ok(())
}

fn restart_group(
    mut controller: std::process::Child,
    exe: &Path,
    probe: &str,
    profile: &str,
    market: &str,
    dir: &Path,
    output: &Path,
    mode: CrashMode,
) -> Result<()> {
    let native_pid: u32 = fs::read_to_string(dir.join("native-pid"))?.parse()?;
    let controller_pid = controller.id();
    let before = read(&dir.join("controller-ready.json"))?;
    let native = fs::read_to_string(dir.join("native-dir"))?;
    let old_snapshot = read(&dir.join("core-cache.json"))?;
    let client = text(&before, "client_order_id")?;
    let order = OrderAny::from_events(serde_json::from_value(
        old_snapshot["orders"][client].clone(),
    )?)?;
    let proc_identity = |pid: u32| -> Result<Option<(String, u32)>> {
        let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut fields = stat
            .rsplit_once(") ")
            .context("Missing proc status")?
            .1
            .split_whitespace();
        let state = fields.next().context("Missing process state")?.to_owned();
        let group = fields.nth(1).context("Missing process group")?.parse()?;
        Ok(Some((state, group)))
    };
    ensure!(
        before["controller_pid"] == controller_pid
            && native_pid != controller_pid
            && matches!(proc_identity(native_pid)?, Some((state, group)) if state != "Z" && group == controller_pid)
            && order.status() == OrderStatus::Submitted
            && order.venue_order_id().is_none(),
        "Old SDK process group or durable unknown order was not established"
    );
    let killed = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{controller_pid}")])
        .status()?;
    ensure!(
        killed.success() && controller.wait()?.signal() == Some(9),
        "Old process group did not receive SIGKILL"
    );
    wait(Instant::now() + Duration::from_secs(4), || {
        Ok(proc_identity(native_pid)?.is_none_or(|(state, _)| state == "Z" || state == "X"))
    })?;
    let log = File::create(dir.join("recovery.log"))?;
    let mut command = Command::new(exe);
    command
        .args(["--tts-native-cold-core-restore", probe, profile, market])
        .arg(dir)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .env_remove("CTP_BRIDGE_CLOSE_BEFORE_ACK");
    if mode == CrashMode::ColdFilled {
        command.env("CTP_BRIDGE_CLOSE_BEFORE_ACK", "1");
    }
    let status = command.status()?;
    ensure!(
        status.success(),
        "Cold recovery failed; see {}",
        dir.join("recovery.log").display()
    );
    let fresh_native = fs::read_to_string(dir.join("fresh-native-dir"))?;
    let recovery = read(&dir.join("core-recovery.json"))?;
    let fresh = read(&dir.join("fresh-query.json"))?;
    let old = read(&dir.join("intent.json"))?;
    let old_events = rows(&native)?;
    let events = rows(&fresh_native)?;
    let inserts: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "test_insert")
        .collect();
    let cancellation: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "test_cancel")
        .collect();
    let filled = mode == CrashMode::ColdFilled;
    let checkpoint = read(&dir.join("broker-has-order.json"))?;
    let mut replay = None;
    if filled {
        ensure!(
            checkpoint["sdk_insert_return_code"] == 0
                && recovery["order_status"] == "FILLED"
                && recovery["closing"]["order_fill_event_count"] == 1
                && old_events.iter().all(|e| !matches!(
                    e["kind"].as_str(),
                    Some("order_update" | "trade_update")
                ) || e["data"]["OrderRef"] != old["data"]["OrderRef"])
                && inserts.is_empty()
                && cancellation.is_empty(),
            "Terminal recovery issued a command or did not prove the missing original closing execution"
        );
        let log = File::create(dir.join("recheck.log"))?;
        let status = Command::new(exe)
            .args(["--tts-native-filled-core-recheck", market])
            .arg(dir)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?;
        ensure!(status.success(), "Persisted fill recovery recheck failed");
        let recheck = read(&dir.join("core-recheck.json"))?;
        ensure!(
            recheck["closing"] == recovery["closing"]
                && recheck["cold_process_pid"] != recovery["cold_process_pid"]
                && recheck["closing_events_dispatched"] == 0,
            "A further cold start changed the already recovered closing execution"
        );
        replay = Some(recheck);
    }
    ensure!(
        old_events
            .iter()
            .filter(|e| e["kind"] == "test_insert")
            .count()
            == 2
            && old_events.iter().all(|e| e["kind"] != "test_cancel")
            && (filled
                || matches!(inserts.as_slice(), [i] if i["request_id"] == 100
                && i["data"]["nautilus_client_order_id"] == "CTP-STRATEGY-100"
                && i["data"]["CombOffsetFlag"] == "3")
                    && matches!(cancellation.as_slice(), [c] if c["request_id"] == 71
                && c["data"]["nautilus_client_order_id"] == client
                && c["data"]["OrderSysID"].as_str().map(str::trim) == recovery["venue_order_id"].as_str()
                && c["data"]["OrderRef"] == old["data"]["OrderRef"]
                && c["data"]["SessionID"] == old["data"]["SessionID"]
                && c["data"]["current_session"] == fresh["new_login"]["SessionID"]))
            && fresh_native != native,
        "Native capture does not prove zero resend and same-order online cancellation"
    );
    let evidence = json!({"id":if filled {"CTP-NATIVE-COLD-FILL-029"} else {"CTP-NATIVE-COLD-TAKEOVER-028"},"assertions":"PASS",
        "old_native_pid":native_pid,"old_native_capture":native,"fresh_native_capture":fresh_native,
        "old_process_group_sigkill":true,"crash_checkpoint":before,"native_cut_checkpoint":checkpoint,"recovery":recovery,
        "original_order_resubmissions":0,"committed_recheck":replay});
    fs::write(output, serde_json::to_string_pretty(&evidence)? + "\n")?;
    println!(
        "Cold process group takeover passed. Evidence in {}",
        output.display()
    );
    Ok(())
}
