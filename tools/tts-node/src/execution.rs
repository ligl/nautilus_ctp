//! Reconcile the bounded TTS one-lot capture into a cold LiveNode.
#[path = "finite_recovery.rs"]
pub(crate) mod finite;
#[path = "online_fill.rs"]
pub(crate) mod online;
#[path = "query_race.rs"]
pub(crate) mod race;

#[path = "partial_close.rs"]
pub(crate) mod partial;

#[path = "localctp_rollover.rs"]
pub(crate) mod localctp;

#[path = "localctp_ownership.rs"]
pub(crate) mod ownership;

#[path = "shfe_flatten.rs"]
pub(crate) mod flatten;

use super::{Config, Factory, Link, Mode, Replay, decimal, query, received, shanghai_time, text};
use anyhow::{Context, Result, ensure};
use nautilus_common::enums::Environment;
use nautilus_core::UnixNanos;
use nautilus_live::{builder::LiveNodeBuilder, config::LiveNodeConfig, node::NodeState};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::OrderEventAny,
    identifiers::{ClientId, ClientOrderId, PositionId, TradeId, VenueOrderId},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{Currency, Money, Price, Quantity},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{fs, path::Path, rc::Rc, time::Duration};

fn capture(directory: &str, mode: &str, order_count: u64) -> Result<Vec<Value>> {
    let path = Path::new(directory);
    let summary: Value = serde_json::from_slice(&fs::read(path.join("summary.json"))?)?;
    let events: Vec<Value> = fs::read_to_string(path.join("events.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    ensure!(
        summary["status"] == "PASS"
            && summary["environment"] == "tts-7x24"
            && summary["sdk_version"] == "6.7.11"
            && summary["mode"] == mode
            && summary["orders_submitted"] == order_count
            && summary["event_count"] == events.len()
            && !events.iter().any(|e| e["kind"] == "front_disconnected"),
        "Unexpected TTS capture scope or incomplete session"
    );
    Ok(events)
}

fn one<'a>(events: &'a [Value], kind: &str, id: i32) -> Result<&'a Value> {
    let rows = query(events, kind, id)?;
    let [row] = rows.as_slice() else {
        anyhow::bail!("Expected one {kind} row for request {id}");
    };
    Ok(row)
}

fn same_query(first: &[&Value], second: &[&Value]) -> bool {
    first.len() == second.len()
        && first
            .iter()
            .all(|row| second.iter().filter(|e| e["data"] == row["data"]).count() == 1)
}

fn added_rows<'a>(prior: &[&Value], rows: &[&'a Value], key: &str) -> Result<Vec<&'a Value>> {
    for (index, row) in rows.iter().enumerate() {
        let id = text(&row["data"], key)?.trim();
        ensure!(
            !id.is_empty()
                && !rows[..index]
                    .iter()
                    .any(|e| e["data"][key].as_str().map(str::trim) == Some(id)),
            "Duplicate or missing {key} in query"
        );
    }
    ensure!(
        prior
            .iter()
            .all(|old| rows.iter().any(|row| old["data"] == row["data"])),
        "Previously observed {key} history changed"
    );
    Ok(rows
        .iter()
        .copied()
        .filter(|row| !prior.iter().any(|old| old["data"] == row["data"]))
        .collect())
}

fn checked_fee(
    rate: &Value,
    trade: &Value,
    multiplier: Decimal,
    account_delta: Decimal,
) -> Result<(Decimal, Money)> {
    let unrounded = rated_fee(rate, trade, multiplier)?;
    let rounded = unrounded.round_dp(2);
    ensure!(
        rounded == account_delta,
        "Fee rate and isolated account delta disagree"
    );
    Ok((
        unrounded,
        Money::from_decimal_exact(rounded, Currency::CNY())?,
    ))
}

fn rated_fee(rate: &Value, trade: &Value, multiplier: Decimal) -> Result<Decimal> {
    ensure!(
        rate["InstrumentID"] == trade["InstrumentID"]
            && rate["ExchangeID"] == trade["ExchangeID"]
            && rate["account_alias"] == trade["account_alias"]
            && rate["InvestorRange"] == "1"
            && rate["BizType"] == ""
            && rate["InvestUnitID"] == "",
        "Fee rate scope does not match this TTS capture"
    );
    let (by_money, by_volume) = match text(trade, "OffsetFlag")? {
        "0" => ("OpenRatioByMoney", "OpenRatioByVolume"),
        "3" => ("CloseTodayRatioByMoney", "CloseTodayRatioByVolume"),
        _ => anyhow::bail!("Unverified fee offset"),
    };
    let (by_money, by_volume) = (decimal(rate, by_money)?, decimal(rate, by_volume)?);
    ensure!(
        by_money >= Decimal::ZERO && by_volume >= Decimal::ZERO,
        "Invalid fee rate"
    );
    let volume = trade["Volume"].as_u64().context("Missing trade volume")?;
    Ok((decimal(trade, "Price")? * multiplier * by_money + by_volume) * Decimal::from(volume))
}

#[derive(Clone)]
struct History {
    mass: ExecutionMassStatus,
    orders: Vec<OrderStatusReport>,
    fills: Vec<FillReport>,
    net: Money,
    position_side: PositionSide,
    position_quantity: Quantity,
    evidence: Value,
}

fn assemble(replay: &Replay, events: &[Value], fee_events: &[Value]) -> Result<History> {
    assemble_with_fee_basis(replay, events, fee_events, None)
}

fn assemble_with_fee_basis(
    replay: &Replay,
    events: &[Value],
    fee_events: &[Value],
    mut unrounded_cumulative: Option<Decimal>,
) -> Result<History> {
    let id = replay.instrument.id;
    let account = replay.account.account_id;
    let symbol = id.symbol.as_str();
    let venue = id.venue.as_str();
    let day = &one(events, "login", 1)?["data"]["TradingDay"];
    let before = one(events, "account", 44)?;
    let opened = one(events, "account", 64)?;
    let after = one(events, "account", 114)?;
    let after_read_only = one(fee_events, "account", 10)?;
    ensure!(
        day.as_str().is_some_and(|s| s.len() == 8)
            && *day == one(fee_events, "login", 1)?["data"]["TradingDay"]
            && after["data"] == after_read_only["data"]
            && [before, opened, after].iter().all(|e| {
                e["data"]["account_alias"] == "A"
                    && e["data"]["CurrencyID"] == "CNY"
                    && e["data"]["TradingDay"] == *day
            }),
        "Account snapshots and fee query differ in scope"
    );
    let flat = |row: &Value| {
        row["InstrumentID"] == symbol
            && row["ExchangeID"] == venue
            && row["TradingDay"] == *day
            && row["account_alias"] == "A"
            && [
                "Position",
                "TodayPosition",
                "YdPosition",
                "ShortFrozen",
                "LongFrozen",
            ]
            .iter()
            .all(|field| row[field] == 0)
    };
    let prior_orders = query(events, "order", 42)?;
    let prior_trades = query(events, "trade", 43)?;
    ensure!(
        query(events, "position", 40)?
            .iter()
            .all(|e| flat(&e["data"]))
            && prior_orders
                .iter()
                .all(|e| matches!(e["data"]["OrderStatus"].as_str(), Some("0" | "5"))),
        "Expected flat pre-trade inventory and no active orders"
    );
    let position = &one(events, "position", 110)?["data"];
    ensure!(flat(position), "Expected a fully closed position");
    let order_rows = query(events, "order", 112)?;
    let trade_rows = query(events, "trade", 113)?;
    ensure!(
        same_query(&order_rows, &query(fee_events, "order", 12)?)
            && same_query(&trade_rows, &query(fee_events, "trade", 13)?),
        "Order or fill query changed between captures"
    );
    let order_rows = added_rows(&prior_orders, &order_rows, "OrderSysID")?;
    let mut trade_rows = added_rows(&prior_trades, &trade_rows, "TradeID")?;
    ensure!(
        order_rows.len() == 3 && trade_rows.len() == 2,
        "Unexpected execution history delta"
    );
    let notifications: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "trade_update")
        .collect();
    ensure!(
        same_query(&trade_rows, &notifications),
        "Trade query and notifications disagree"
    );
    trade_rows.sort_by_key(|e| {
        (
            e["data"]["TradeDate"].as_str(),
            e["data"]["TradeTime"].as_str(),
        )
    });
    let scope_matches = |row: &Value| {
        row["account_alias"] == "A"
            && row["ExchangeID"] == venue
            && row["InstrumentID"] == symbol
            && row["TradingDay"] == *day
    };
    ensure!(
        order_rows
            .iter()
            .chain(&trade_rows)
            .all(|e| scope_matches(&e["data"])),
        "Execution scope mismatch"
    );

    let baseline_fee = decimal(&before["data"], "Commission")?;
    if let Some(cumulative) = unrounded_cumulative {
        ensure!(
            cumulative.round_dp(2) == baseline_fee,
            "Prior fee total does not reconcile"
        );
    }
    let open_fee = decimal(&opened["data"], "Commission")? - baseline_fee;
    let close_fee = decimal(&after["data"], "Commission")? - baseline_fee - open_fee;
    let gross = decimal(&after["data"], "CloseProfit")? - decimal(&before["data"], "CloseProfit")?;
    let multiplier = replay.instrument.multiplier.as_decimal();
    let rate = &one(fee_events, "commission_rate", 16)?["data"];
    let ts_init = received(after_read_only)?;
    let day_label = day.as_str().context("Missing validated trading day")?;
    let position_id = PositionId::from(format!("CTP-{id}-LONG-{day_label}").as_str());
    let mut fills = Vec::new();
    let mut fill_evidence = Vec::new();
    for (i, (direction, offset, side, delta)) in [
        ("0", "0", OrderSide::Buy, open_fee),
        ("1", "3", OrderSide::Sell, close_fee),
    ]
    .into_iter()
    .enumerate()
    {
        let trade = &trade_rows[i]["data"];
        let notification = notifications
            .iter()
            .find(|e| e["data"] == *trade)
            .context("Missing fill callback")?;
        ensure!(
            trade["Direction"] == direction
                && trade["OffsetFlag"] == offset
                && trade["HedgeFlag"] == "1"
                && trade["Volume"] == 1
                && trade["commission_source"] == "ABSENT_FROM_CTP_TRADE"
                && received(notification)? > received(if i == 0 { before } else { opened })?
                && received(notification)? < received(if i == 0 { opened } else { after })?,
            "Unexpected fill or non-isolated fee sample"
        );
        let (unrounded, fee) = if let Some(cumulative) = &mut unrounded_cumulative {
            let raw = rated_fee(rate, trade, multiplier)?;
            *cumulative += raw;
            let account_snapshot = if i == 0 { opened } else { after };
            ensure!(
                cumulative.round_dp(2) == decimal(&account_snapshot["data"], "Commission")?,
                "Cumulative fee and account checkpoint disagree"
            );
            (
                raw,
                Money::from_decimal_exact(raw.round_dp(2), Currency::CNY())?,
            )
        } else {
            checked_fee(rate, trade, multiplier, delta)?
        };
        let ts = shanghai_time(text(trade, "TradeDate")?, text(trade, "TradeTime")?, 0)?;
        let fill = FillReport::new(
            account,
            id,
            VenueOrderId::from(text(trade, "OrderSysID")?.trim()),
            TradeId::from(text(trade, "TradeID")?.trim()),
            side,
            Quantity::from(1),
            Price::from_decimal_dp(decimal(trade, "Price")?, replay.instrument.price_precision)?,
            fee,
            LiquiditySide::NoLiquiditySide,
            None,
            Some(position_id),
            ts,
            ts_init,
            None,
        );
        fill_evidence.push(json!({
            "trade_id": fill.trade_id, "venue_order_id": fill.venue_order_id,
            "offset": offset, "side": fill.order_side, "trade_date": trade["TradeDate"],
            "trade_time": trade["TradeTime"], "price": fill.last_px.to_string(), "quantity": 1,
            "calculated_before_rounding": unrounded.normalize().to_string(),
            "commission_cny": fee.as_decimal().to_string(),
            "account_commission_increment_cny": delta.to_string(),
        }));
        fills.push(fill);
    }
    ensure!(
        fills[0].ts_event < fills[1].ts_event
            && fills[0].trade_id != fills[1].trade_id
            && (fills[1].last_px.as_decimal() - fills[0].last_px.as_decimal()) * multiplier
                == gross,
        "Unexpected fill chronology or different gross close profit"
    );
    // Exercise the refusal to turn a missing or inconsistent rate into a reportable commission.
    let mut wrong_rate = rate.clone();
    wrong_rate["OpenRatioByMoney"] = json!("0.000100");
    ensure!(
        checked_fee(&wrong_rate, &trade_rows[0]["data"], multiplier, open_fee).is_err()
            && checked_fee(&Value::Null, &trade_rows[0]["data"], multiplier, open_fee).is_err(),
        "Fee negative control unexpectedly passed"
    );
    let mut orders = Vec::new();
    let mut order_evidence = Vec::new();
    for row in order_rows {
        let raw = &row["data"];
        let venue_order_id = VenueOrderId::from(text(raw, "OrderSysID")?.trim());
        let existing_fill = fills
            .iter()
            .position(|f| f.venue_order_id == venue_order_id);
        let (side, reduce_only) = match (text(raw, "Direction")?, text(raw, "CombOffsetFlag")?) {
            ("0", "0") => (OrderSide::Buy, false),
            ("1", "3") => (OrderSide::Sell, true),
            _ => anyhow::bail!("Unexpected captured order intent"),
        };
        let status = match (text(raw, "OrderStatus")?, existing_fill) {
            ("0", Some(i)) => {
                ensure!(
                    raw["VolumeTraded"] == 1
                        && raw["VolumeTotal"] == 0
                        && fills[i].order_side == side
                        && trade_rows[i]["data"]["OrderRef"] == raw["OrderRef"],
                    "Filled order and trade mismatch"
                );
                OrderStatus::Filled
            }
            ("5", None) if reduce_only && raw["VolumeTraded"] == 0 && raw["VolumeTotal"] == 1 => {
                OrderStatus::Canceled
            }
            _ => anyhow::bail!("Unexpected terminal order state"),
        };
        ensure!(
            raw["VolumeTotalOriginal"] == 1
                && raw["OrderSubmitStatus"] == "3"
                && raw["CombHedgeFlag"] == "1"
                && raw["InvestUnitID"] == "",
            "Unexpected order scope"
        );
        let mut updates = events.iter().filter(|e| {
            e["kind"] == "order_update" && e["data"]["OrderSysID"] == raw["OrderSysID"]
        });
        let working = updates.next().context("Missing working order update")?;
        let terminal = updates.next().context("Missing terminal order update")?;
        ensure!(
            working["data"]["OrderStatus"] == "3"
                && terminal["data"] == *raw
                && updates.next().is_none(),
            "Order callback and query timeline disagree"
        );
        let key = format!(
            "CTP-{}-{}-{}",
            raw["FrontID"].as_i64().context("Missing FrontID")?,
            raw["SessionID"].as_i64().context("Missing SessionID")?,
            text(raw, "OrderRef")?,
        );
        let client_order_id = ClientOrderId::from(key.as_str());
        let mut report = OrderStatusReport::new(
            account,
            id,
            Some(client_order_id),
            venue_order_id,
            Some(side),
            OrderType::Limit,
            TimeInForce::Day,
            status,
            Quantity::from(1),
            Quantity::from(u64::from(existing_fill.is_some())),
            received(working)?,
            received(terminal)?,
            ts_init,
            None,
        )
        .with_reduce_only(reduce_only);
        report.price = Some(Price::from_decimal_dp(
            decimal(raw, "LimitPrice")?,
            replay.instrument.price_precision,
        )?);
        report.venue_position_id = Some(position_id);
        if let Some(i) = existing_fill {
            fills[i].client_order_id = Some(client_order_id);
            report.avg_px = Some(fills[i].last_px.as_decimal());
        }
        order_evidence.push(json!({
            "venue_order_id": venue_order_id, "offset": raw["CombOffsetFlag"], "status": status,
            "raw_remaining": raw["VolumeTotal"], "filled": raw["VolumeTraded"],
        }));
        orders.push(report);
    }
    ensure!(
        fills.iter().all(|f| f.client_order_id.is_some())
            && orders
                .iter()
                .filter(|r| r.order_status == OrderStatus::Canceled)
                .count()
                == 1,
        "Incomplete order/fill join"
    );
    let mut mass = ExecutionMassStatus::new(
        ClientId::from("CTP-PROBE-TRADER"),
        account,
        id.venue,
        ts_init,
        None,
    );
    mass.add_order_reports(orders.clone());
    mass.add_fill_reports(fills.clone());
    mass.add_position_reports(vec![PositionStatusReport::new(
        account,
        id,
        PositionSide::Flat,
        Quantity::zero(0),
        ts_init,
        ts_init,
        None,
        Some(position_id),
        None,
    )]);
    let net = Money::from_decimal_exact(
        gross
            - fills
                .iter()
                .map(|fill| fill.commission.as_decimal())
                .sum::<Decimal>(),
        Currency::CNY(),
    )?;
    Ok(History {
        mass,
        orders,
        fills,
        net,
        position_side: PositionSide::Flat,
        position_quantity: Quantity::zero(0),
        evidence: json!({
            "trading_day": day, "instrument": id, "multiplier": multiplier.to_string(),
            "fee_source": if unrounded_cumulative.is_some() {"PER_FILL_ROUNDING_CANDIDATE_WITH_CUMULATIVE_CHECKPOINTS"} else {"TTS_RATE_QUERY_CROSS_CHECKED_WITH_ISOLATED_ACCOUNT_DELTAS"},
            "rate": {
                "open_by_money": rate["OpenRatioByMoney"], "open_by_volume": rate["OpenRatioByVolume"],
                "close_today_by_money": rate["CloseTodayRatioByMoney"],
                "close_today_by_volume": rate["CloseTodayRatioByVolume"],
            },
            "fills": fill_evidence,
            "orders": order_evidence,
            "gross_close_profit_cny": gross.to_string(),
            "expected_net_cny": net.as_decimal().to_string(),
            "rejects_missing_and_mismatched_fee_rate": true,
            "trade_callbacks_match_queries": true,
            "second_session_execution_queries_match": true,
            "order_timestamp_source": "CALLBACK_RECEIPT",
            "limit_and_day_source": "ONE_LOT_PROBE_ORDER_REQUEST",
            "client_order_identity_source": "CTP_FRONT_SESSION_REF_SYNTHETIC",
            "position_identity_source": "CAPTURE_SCOPED_LONG_POSITION_SYNTHETIC",
        }),
    })
}

fn working_snapshot(history: History, events: &[Value]) -> Result<History> {
    let original = &one(events, "login", 1)?["data"];
    let replacement = &one(events, "login", 120)?["data"];
    let position_event = one(events, "position", 130)?;
    let ts = received(position_event)?;
    let mut releases = events
        .iter()
        .filter(|e| e["kind"] == "test_trader_released");
    let release = releases.next().context("Missing original Trader release")?;
    ensure!(
        releases.next().is_none()
            && original["TradingDay"] == replacement["TradingDay"]
            && original["SessionID"] != replacement["SessionID"]
            && release["data"]["old_session"] == original["SessionID"]
            && release["data"]["new_session"] == replacement["SessionID"]
            && received(release)? > received(one(events, "login", 120)?)?
            && received(release)? < ts,
        "Working snapshot is not from a replacement session"
    );
    let position = &position_event["data"];
    let detail = &one(events, "position_detail", 131)?["data"];
    let orders = query(events, "order", 132)?;
    let trades = query(events, "trade", 133)?;
    let observed = &one(events, "account", 134)?;
    let end = received(observed)?;
    ensure!(
        !events.iter().any(|e| {
            matches!(
                e["kind"].as_str(),
                Some("trade_update" | "order_update" | "test_insert")
            ) && received(e).is_ok_and(|time| time >= ts && time <= end)
        }) && same_query(&orders, &query(events, "order", 82)?)
            && same_query(&trades, &query(events, "trade", 83)?)
            && same_query(&[position_event], &query(events, "position", 80)?)
            && same_query(
                &[one(events, "position_detail", 131)?],
                &query(events, "position_detail", 81)?
            ),
        "Working snapshot differs across sessions or changed during query window"
    );
    let open = &history.fills[0];
    let [trade_event] = trades.as_slice() else {
        anyhow::bail!("Expected one trade during working snapshot");
    };
    ensure!(
        trade_event["data"]["TradeID"] == open.trade_id.as_str()
            && trade_event["data"]["OrderSysID"] == open.venue_order_id.as_str()
            && position["Position"] == 1
            && position["TodayPosition"] == 1
            && position["ShortFrozen"] == 1
            && position["LongFrozen"] == 0
            && position["PosiDirection"] == "2"
            && position["PositionDate"] == "1"
            && detail["TradeID"] == open.trade_id.as_str()
            && detail["Volume"] == 1
            && detail["OpenDate"] == original["TradingDay"]
            && observed["data"]["Commission"] == one(events, "account", 64)?["data"]["Commission"],
        "Opening lot or freeze did not reconcile during working snapshot"
    );
    let close = history
        .orders
        .iter()
        .find(|r| r.order_status == OrderStatus::Canceled)
        .context("Missing original closing order")?;
    let working_callback = events
        .iter()
        .find(|e| {
            e["kind"] == "order_update"
                && e["data"]["OrderSysID"] == close.venue_order_id.as_str()
                && e["data"]["OrderStatus"] == "3"
        })
        .context("Missing original working order callback")?;
    ensure!(
        orders.len() == 2
            && orders
                .iter()
                .any(|e| e["data"]["OrderSysID"] == open.venue_order_id.as_str()
                    && e["data"]["OrderStatus"] == "0")
            && orders.iter().any(|e| {
                let row = &e["data"];
                *row == working_callback["data"]
                    && row["OrderSubmitStatus"] == "3"
                    && row["SessionID"] == original["SessionID"]
                    && row["FrontID"] == original["FrontID"]
                    && row["CombOffsetFlag"] == "3"
                    && row["VolumeTotal"] == 1
                    && row["VolumeTraded"] == 0
            }),
        "Working snapshot missing the original resting CloseToday"
    );
    let venue_order = close.venue_order_id;
    let limit = decimal(&working_callback["data"], "LimitPrice")?;
    let mut close = close.clone();
    close.order_status = OrderStatus::Accepted;
    close.ts_last = close.ts_accepted;
    close.price = Some(Price::from_decimal_dp(limit, open.last_px.precision)?);
    let mut history = long_snapshot(history, close, ts, end)?;
    history.evidence = json!({
        "trading_day": original["TradingDay"], "instrument": history.fills[0].instrument_id,
        "scope": "TTS_REPLACEMENT_SESSION_WORKING_SNAPSHOT",
        "opening_fill": history.evidence["fills"][0],
        "working_close": {"venue_order_id":venue_order, "ctp_offset":"3", "remaining":1},
        "ctp_inventory": {"today":1, "yesterday":0, "frozen_today":1, "available_today":0},
        "distinct_trader_sessions":true, "queries_follow_original_release":true,
    });
    Ok(history)
}

fn long_snapshot(
    mut history: History,
    mut close: OrderStatusReport,
    position_time: UnixNanos,
    collection_time: UnixNanos,
) -> Result<History> {
    let opening_id = history.fills[0].venue_order_id;
    let mut opening = history
        .orders
        .iter()
        .find(|r| r.venue_order_id == opening_id)
        .context("Missing filled opening order")?
        .clone();
    opening.ts_init = collection_time;
    close.ts_init = collection_time;
    history.orders = vec![opening, close];
    history.fills.truncate(1);
    history.fills[0].ts_init = collection_time;
    let open = &history.fills[0];
    let quantity = Quantity::from(1);
    let mut mass = ExecutionMassStatus::new(
        ClientId::from("CTP-PROBE-TRADER"),
        open.account_id,
        open.instrument_id.venue,
        collection_time,
        None,
    );
    mass.add_order_reports(history.orders.clone());
    mass.add_fill_reports(history.fills.clone());
    mass.add_position_reports(vec![PositionStatusReport::new(
        open.account_id,
        open.instrument_id,
        PositionSide::Long,
        quantity,
        position_time,
        collection_time,
        None,
        open.venue_position_id,
        Some(open.last_px.as_decimal()),
    )]);
    history.mass = mass;
    history.position_side = PositionSide::Long;
    history.position_quantity = quantity;
    history.net = Money::from_decimal_exact(-open.commission.as_decimal(), Currency::CNY())?;
    Ok(history)
}

pub(crate) async fn run(
    execution_dir: &str,
    fee_dir: &str,
    output: &str,
    working: bool,
) -> Result<()> {
    let mode = if working {
        "--working-close-recovery"
    } else {
        "--one-lot-test"
    };
    let events = capture(execution_dir, mode, 3)?;
    let fee_events = capture(fee_dir, "--read-only", 0)?;
    let before = one(&events, "account", 44)?;
    let replay = Replay::with_account(fee_events.clone(), "rb2701", before)?;
    let mut history = assemble(&replay, &events, &fee_events)?;
    if working {
        history = working_snapshot(history, &events)?;
    }
    let evidence = run_node(replay, Ok(history)).await?;
    fs::write(output, serde_json::to_string_pretty(&evidence)? + "\n")?;
    println!("Captured execution replay passed; evidence: {output}");
    Ok(())
}

fn build_node_with_database(
    replay: Replay,
    label: &str,
    database: Option<crate::file_cache::FileFactory>,
) -> Result<(nautilus_live::node::LiveNode, Rc<Link>)> {
    build_replay_node(replay, label, database, false)
}

fn build_replay_node(
    replay: Replay,
    label: &str,
    database: Option<crate::file_cache::FileFactory>,
    generate_missing_orders: bool,
) -> Result<(nautilus_live::node::LiveNode, Rc<Link>)> {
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
        timeout_reconciliation: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    config.exec_engine.reconciliation = true;
    config.exec_engine.generate_missing_orders = generate_missing_orders;
    config.exec_engine.load_cache = database.is_some();
    let mut builder = LiveNodeBuilder::from_config(config)?
        .with_name(label)
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?;
    if let Some(database) = database {
        builder = builder.with_cache_database_factory(Box::new(database));
    }
    let node = builder.build()?;
    Ok((node, link))
}

async fn run_node(replay: Replay, history: Result<History>) -> Result<Value> {
    run_node_with_database(replay, history, None).await
}

async fn run_node_with_database(
    mut replay: Replay,
    history: Result<History>,
    database: Option<crate::file_cache::FileFactory>,
) -> Result<Value> {
    replay.execution_mass = Some(match &history {
        Ok(history) => Ok(history.mass.clone()),
        Err(error) => Err(format!("{error:#}")),
    });
    let id = replay.instrument.id;
    let account = replay.account.account_id;
    let (mut node, link) = build_node_with_database(replay, "TTS-Captured-Execution", database)?;
    let start = node.start().await;
    let mut history = match history {
        Ok(history) => {
            start?;
            history
        }
        Err(error) => {
            let blocked = start.as_ref().err().is_some_and(|e| {
                format!("{e:#}").contains(&format!("RECOVERY_REQUIRED: {error:#}"))
            });
            let running = node.is_running();
            if running {
                node.stop().await?;
            }
            let stopped = node.state() == NodeState::Stopped;
            let empty = {
                let handle = node.kernel().cache();
                let cache = handle.borrow();
                cache
                    .orders(None, Some(&id), None, Some(&account), None)
                    .is_empty()
                    && cache
                        .positions(None, Some(&id), None, Some(&account), None)
                        .is_empty()
            };
            node.dispose();
            ensure!(
                blocked
                    && !running
                    && stopped
                    && empty
                    && !link.md_connected.get()
                    && !link.td_connected.get()
                    && link.count("Trader", "captured_mass_report_rejected") == 1
                    && link.count("Trader", "captured_mass_report_generated") == 0
                    && link.count("Trader", "submit_rejected") == 0,
                "LiveNode did not reject the invalid recovery batch before materializing execution state"
            );
            return Ok(json!({
                "assertions":"PASS", "recovery_required":true, "reason":format!("{error:#}"),
                "entered_running":false,"execution_state_materialized":false,
                "new_orders_sent":0,"stopped_cleanly":true,
            }));
        }
    };
    ensure!(node.is_running(), "LiveNode did not finish startup");
    let checked = (|| -> Result<Value> {
        let cache_handle = node.kernel().cache();
        let cache = cache_handle.borrow();
        let orders = cache.orders(None, Some(&id), None, Some(&account), None);
        let positions = cache.positions(None, Some(&id), None, Some(&account), None);
        ensure!(
            orders.len() == history.orders.len(),
            "Missing Core order history"
        );
        let mut seen = Vec::new();
        let mut cached_orders = Vec::new();
        for order in &orders {
            let venue_order = order
                .venue_order_id()
                .context("Missing cached venue order ID")?;
            let expected = history
                .orders
                .iter()
                .find(|r| r.venue_order_id == venue_order)
                .context("Unexpected Core order")?;
            ensure!(
                order.status() == expected.order_status
                    && order.is_reduce_only() == expected.reduce_only
                    && Some(order.client_order_id()) == expected.client_order_id
                    && order.quantity() == expected.quantity
                    && order.filled_qty() == expected.filled_qty,
                "Core order does not match the CTP report"
            );
            let mut cached = json!({
                "venue_order_id": venue_order, "status": order.status(),
                "reduce_only": order.is_reduce_only(), "strategy_id": order.strategy_id(),
            });
            if expected.order_status == OrderStatus::Accepted {
                ensure!(
                    order.leaves_qty() == expected.quantity,
                    "Core lost the working remainder"
                );
                cached["remaining"] = json!(order.leaves_qty().to_string());
            }
            cached_orders.push(cached);
            for event in order.events() {
                let OrderEventAny::Filled(fill) = event else {
                    continue;
                };
                let expected = history
                    .fills
                    .iter()
                    .find(|f| f.trade_id == fill.trade_id)
                    .context("Unexpected Core fill")?;
                ensure!(
                    !seen.contains(&fill.trade_id)
                        && fill.venue_order_id == expected.venue_order_id
                        && fill.account_id == expected.account_id
                        && fill.instrument_id == expected.instrument_id
                        && Some(fill.client_order_id) == expected.client_order_id
                        && fill.position_id == expected.venue_position_id
                        && fill.order_side == expected.order_side
                        && fill.last_qty == expected.last_qty
                        && fill.last_px == expected.last_px
                        && fill.liquidity_side == expected.liquidity_side
                        && fill.commission == Some(expected.commission)
                        && fill.ts_event == expected.ts_event,
                    "A Core fill differs from the captured report"
                );
                seen.push(fill.trade_id);
            }
        }
        ensure!(
            seen.len() == history.fills.len(),
            "Core did not restore all observed fills"
        );
        let [position] = positions.as_slice() else {
            anyhow::bail!("Expected one Core position, found {}", positions.len());
        };
        ensure!(
            position.side == history.position_side
                && position.quantity == history.position_quantity
                && position.realized_pnl == Some(history.net),
            "Core position differs from TTS fills: side={:?}, net={:?}",
            position.side,
            position.realized_pnl
        );
        let portfolio_net = node.kernel().portfolio().net_position(&id);
        ensure!(
            portfolio_net == history.position_quantity.as_decimal(),
            "Core portfolio exposure differs from the captured position"
        );
        cached_orders.sort_by_key(|order| {
            order["venue_order_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        });
        Ok(json!({
            "orders": cached_orders, "matched_fills": seen.len(),
            "final_position_quantity": position.quantity.to_string(),
            "portfolio_net_position": portfolio_net.to_string(),
            "realized_pnl_cny": history.net.as_decimal().to_string(),
        }))
    })();
    node.stop().await?;
    let stopped = node.state() == NodeState::Stopped;
    node.dispose();
    ensure!(
        stopped
            && !link.md_connected.get()
            && !link.td_connected.get()
            && link.count("Trader", "captured_mass_report_generated") == 1,
        "LiveNode reconciliation lifecycle mismatch"
    );
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Replay tried to submit an order"
    );
    history.evidence["core"] = checked?;
    history.evidence["assertions"] = json!("PASS");
    history.evidence["new_orders_sent"] = json!(0);
    history.evidence["stopped_cleanly"] = json!(true);
    Ok(history.evidence)
}
