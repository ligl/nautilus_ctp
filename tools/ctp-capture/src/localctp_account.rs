//! Local SDK transport and account fixtures for the adapter's whole-account command.
use super::*;
use std::{
    io::{BufRead, BufReader},
    os::unix::net::UnixListener,
};

const HOT: &str = "hc2510";

fn reply(output: &mut impl Write, value: &Value) -> Result<()> {
    writeln!(output, "CTP_ACCOUNT {value}")?;
    output.flush()?;
    Ok(())
}

fn row_str<'a>(row: &'a Value, field: &str) -> Result<&'a str> {
    row[field]
        .as_str()
        .with_context(|| format!("Missing {field}"))
}

fn snapshot(probe: &mut Probe, next: &mut i32) -> Result<Snapshot> {
    for _ in 0..3 {
        let version = probe.collector.execution_epoch();
        let result = probe.snapshot(*next)?;
        *next += 5;
        if probe.collector.can_publish_execution(version) {
            return Ok(result);
        }
    }
    bail!("Execution changed during account query");
}

fn publish(probe: &mut Probe, next: &mut i32, output: &mut impl Write, extra: Value) -> Result<()> {
    let rows = snapshot(probe, next)?;
    reply(
        output,
        &json!({"complete":true,"day":probe.trader.api.get_trading_day(),
        "front_id":probe.session["FrontID"],"session_id":probe.session["SessionID"],
        "position":rows.position,"orders":rows.orders,"trade":rows.trades,"detail":rows.detail,
        "answer":extra}),
    )
}

fn seed(probe: &mut Probe, mode: &str) -> Result<()> {
    let mut req = CThostFtdcQryInstrumentField::default();
    put(&mut req.InstrumentID, HOT, "second contract")?;
    let code = probe.trader.api.req_qry_instrument(&mut req, 15);
    let instruments = probe.rows("instrument", 15, code)?;
    ensure!(
        matches!(instruments.as_slice(),[r] if r["ExchangeID"]==EXCHANGE && r["PriceTick"]=="1"),
        "Missing LocalCTP second contract"
    );
    probe.feed_instrument(HOT, FIRST, "09:01:00", 1)?;
    if mode == "empty" {
        probe.insert_instrument(HOT, 72, b'0', b'0', 2980.0, 1)?;
        probe.order(72, "3")?;
        return Ok(());
    }
    for (id, symbol, side) in [(50, SYMBOL, b'0'), (51, HOT, b'1')] {
        probe.insert_instrument(
            symbol,
            id,
            side,
            b'0',
            if side == b'0' { 3000.0 } else { 2999.0 },
            2,
        )?;
        probe.order(id, "0")?;
    }
    probe.snapshot(60)?;
    probe.feed(FIRST, "17:01:00", 2)?;
    let deadline = Instant::now() + Duration::from_secs(16);
    while probe.trader.api.get_trading_day() == FIRST && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    ensure!(
        probe.trader.api.get_trading_day() == NEXT,
        "Local account fixture did not settle"
    );
    for symbol in [SYMBOL, HOT] {
        probe.feed_instrument(symbol, NEXT, "09:01:00", 1)?;
    }
    for (id, symbol, side) in [(52, SYMBOL, b'0'), (53, HOT, b'1'), (54, SYMBOL, b'1')] {
        probe.insert_instrument(
            symbol,
            id,
            side,
            b'0',
            if side == b'0' { 3000.0 } else { 2999.0 },
            1,
        )?;
        probe.order(id, "0")?;
    }
    probe.snapshot(80)?;
    probe.insert_instrument(SYMBOL, 70, b'1', b'4', 3010.0, 1)?;
    probe.order(70, "3")?;
    probe.insert_instrument(HOT, 72, b'0', b'0', 2980.0, 1)?;
    probe.order(72, "3")?;
    Ok(())
}

pub(super) fn serve(mut probe: Probe, mode: &str) -> Result<()> {
    seed(&mut probe, mode)?;
    conversation(
        &mut probe,
        mode,
        &mut 300,
        &mut 0,
        0,
        std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    )?;
    Ok(())
}

pub(super) fn serve_socket(
    mut probe: Probe,
    path: &Path,
    working: bool,
    interrupt_child: i32,
) -> Result<()> {
    let listener = UnixListener::bind(path)?;
    seed(&mut probe, "success")?;
    let mut next = 300;
    let mut sent = 0;
    let (mut first, _) = listener.accept()?;
    let read = BufReader::new(first.try_clone()?);
    ensure!(
        !conversation(
            &mut probe,
            if working {
                "recover-working"
            } else {
                "recover-server"
            },
            &mut next,
            &mut sent,
            interrupt_child,
            read,
            &mut first
        )?,
        "Fixture exited before a process restart"
    );
    drop(first);
    let previous = probe.session["SessionID"].clone();
    let (mut second, _) = listener.accept()?;
    probe.login(NEXT, 3)?;
    ensure!(
        probe.session["SessionID"] != previous,
        "Local Trader session did not change"
    );
    let read = BufReader::new(second.try_clone()?);
    conversation(
        &mut probe,
        if working {
            "recover-working"
        } else {
            "success"
        },
        &mut next,
        &mut sent,
        interrupt_child,
        read,
        &mut second,
    )?;
    Ok(())
}

fn conversation(
    probe: &mut Probe,
    mode: &str,
    next: &mut i32,
    sent: &mut i32,
    interrupt_child: i32,
    input: impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    publish(probe, next, output, json!({"kind":"ready"}))?;
    for line in input.lines() {
        let cmd: Value = serde_json::from_str(&line?)?;
        let kind = row_str(&cmd, "kind")?;
        let extra = match kind {
            "snapshot" => json!({"kind":"snapshot"}),
            "cancel" => {
                let prior = snapshot(probe, next)?;
                let matches: Vec<_> = prior
                    .orders
                    .iter()
                    .filter(|row| {
                        [
                            "TradingDay",
                            "ExchangeID",
                            "InstrumentID",
                            "OrderSysID",
                            "OrderRef",
                            "FrontID",
                            "SessionID",
                        ]
                        .iter()
                        .all(|k| row[*k] == cmd["order"][*k])
                    })
                    .collect();
                let [original] = matches.as_slice() else {
                    bail!("Unknown cancellation identity");
                };
                ensure!(
                    matches!(original["OrderStatus"].as_str(), Some("1" | "3")),
                    "Expected a working LocalCTP order"
                );
                probe.cancel(original)?;
                if mode == "recover-working" {
                    let reference = (99 + interrupt_child).to_string();
                    if original["OrderRef"] == reference.as_str() {
                        probe.feed_instrument(
                            row_str(original, "InstrumentID")?,
                            NEXT,
                            "09:02:00",
                            3,
                        )?;
                    }
                }
                json!({"kind":"canceled","venue_order":original["OrderSysID"]})
            }
            "close" => {
                let symbol = row_str(&cmd, "symbol")?;
                let side = row_str(&cmd, "direction")?.as_bytes();
                let offset = row_str(&cmd, "offset")?.as_bytes();
                ensure!(
                    matches!(symbol, SYMBOL | HOT)
                        && matches!(side, b"0" | b"1")
                        && matches!(offset, b"3" | b"4"),
                    "Out of scope LocalCTP close"
                );
                let id = i32::try_from(cmd["ref"].as_i64().context("No outbound OrderRef")?)?;
                ensure!(
                    id == 100 + *sent,
                    "Duplicate or out of order native request"
                );
                *sent += 1;
                let qty = i32::try_from(cmd["quantity"].as_u64().context("No close quantity")?)?;
                let price = cmd["price"].as_f64().context("No limit price")?;
                ensure!(
                    (1..=2).contains(&qty) && price == if side == b"0" { 3000.0 } else { 2999.0 },
                    "Unbounded LocalCTP close"
                );
                if mode == "recover-working" && *sent == interrupt_child {
                    let book = if side == b"0" {
                        (2999.0, 3001.0)
                    } else {
                        (2998.0, 3000.0)
                    };
                    probe.feed_book(symbol, NEXT, "09:01:01", 2, book, "test_fixture_quote")?;
                    probe.insert_instrument(symbol, id, side[0], offset[0], price, qty)?;
                    let order = probe.order(id, "3")?;
                    let current = snapshot(probe, next)?;
                    ensure!(
                        on_ref(&current.orders, id)?["OrderSysID"] == order["OrderSysID"]
                            && i64::from(qty) == order["VolumeTotal"].as_i64().unwrap_or_default()
                            && on_ref(&current.trades, id).is_err(),
                        "Working reply fixture must retain the entire close quantity"
                    );
                    probe.collector.record(&json!({
                        "kind":"test_close_working_reply_withheld","request_id":id,
                        "received_ns":now_ns().to_string(),"data":{"working_quantity":qty},
                    }))?;
                    continue;
                }
                if mode == "reject" && *sent == 2 {
                    let reference = id.to_string();
                    probe.collector.observed_rejection = Some((id, reference.clone()));
                    probe.collector.record(
                        &json!({"kind":"test_close_rejection_injected","request_id":id,
                        "received_ns":now_ns().to_string(),"data":{"requested":qty,"sent":4}}),
                    )?;
                    probe.insert_instrument(symbol, id, side[0], offset[0], price, 4)?;
                    let mut error = None;
                    probe
                        .collector
                        .wait("LocalCTP closing child rejection", |e| {
                            if e["kind"] == "insert_response"
                                && e["request_id"] == id
                                && e["data"]["OrderRef"] == reference
                            {
                                error = e["error_id"].as_i64().filter(|n| *n != 0);
                            }
                            error.is_some()
                        })?;
                    json!({"kind":"rejected","ref":id,"error_id":error})
                } else {
                    probe.insert_instrument(symbol, id, side[0], offset[0], price, qty)?;
                    let order = probe.order(id, "0")?;
                    if mode == "lost-reply" || mode == "recover-server" && *sent == interrupt_child
                    {
                        let settled = snapshot(probe, next)?;
                        let actual = on_ref(&settled.trades, id)?;
                        ensure!(
                            actual["Volume"] == qty && actual["OrderSysID"] == order["OrderSysID"],
                            "Withheld reply fixture did not actually execute"
                        );
                        probe.collector.record(&json!({
                            "kind":"test_close_reply_withheld","request_id":id,
                            "received_ns":now_ns().to_string(),"data":{"trade_id":actual["TradeID"],"quantity":qty},
                        }))?;
                        if mode == "recover-server" {
                            continue;
                        }
                        return Ok(false);
                    }
                    json!({"kind":"filled","ref":id,"order":order})
                }
            }
            "stop" => return Ok(true),
            _ => bail!("Unknown account control command"),
        };
        publish(probe, next, output, extra)?;
    }
    Ok(false)
}
