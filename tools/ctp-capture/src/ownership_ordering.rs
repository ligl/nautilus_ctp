//! Counter-side lot selection on a separate contract in the SimNow simulation account.
use super::*;

const CONTRACT: &str = "rb2705";

fn inventory(snapshot: &Snapshot) -> Result<[u64; 2]> {
    let mut lots = [0, 0];
    for row in snapshot
        .positions
        .iter()
        .filter(|r| r["InstrumentID"] == CONTRACT)
    {
        let size = row["Position"]
            .as_u64()
            .context("Missing position volume")?;
        if size == 0 && row["LongFrozen"] == 0 && row["ShortFrozen"] == 0 {
            continue;
        }
        ensure!(
            row["ExchangeID"] == EXCHANGE
                && row["PositionDate"] == "1"
                && row["HedgeFlag"] == "1"
                && row["TodayPosition"] == size
                && row["LongFrozen"] == 0
                && row["ShortFrozen"] == 0,
            "Unexpected test contract position"
        );
        let index = match row["PosiDirection"].as_str() {
            Some("2") => 0,
            Some("3") => 1,
            _ => bail!("Unexpected position side"),
        };
        lots[index] += size;
    }
    ensure!(
        snapshot
            .orders
            .iter()
            .all(|r| r["InstrumentID"] != CONTRACT || terminal(r)),
        "An active order exists on the test contract"
    );
    Ok(lots)
}

fn send(test: &mut Test<'_>, dir: &Path, id: i32, side: u8, offset: u8) -> Result<Value> {
    let quote = test.quote()?;
    let (bid, ask) = (price(&quote, "BidPrice1")?, price(&quote, "AskPrice1")?);
    let (floor, ceiling) = (
        price(&quote, "LowerLimitPrice")?,
        price(&quote, "UpperLimitPrice")?,
    );
    ensure!(
        floor < bid && bid <= ask && ask < ceiling,
        "Invalid test book"
    );
    let limit = if side == b'0' {
        (ask + 2.0).min(ceiling)
    } else {
        (bid - 2.0).max(floor)
    };
    publish_checkpoint(
        dir,
        &format!("intent-{id}.json"),
        &json!({
            "symbol":CONTRACT,"day":test.session["TradingDay"],"session":test.session["SessionID"],
            "front":test.session["FrontID"],"reference":test.next_ref.checked_add(1).context("reference overflow")?.to_string(),
            "side":char::from(side),"offset":char::from(offset),"quantity":1,"limit":limit,
        }),
    )?;
    let reference = test.submit(id, side as i8, offset as i8, limit)?;
    let row = test.wait_order(&reference, true)?;
    ensure!(
        row["OrderStatus"] == "0" && row["VolumeTraded"] == 1,
        "Expected a complete one-lot order"
    );
    Ok(row)
}

fn fill<'a>(snapshot: &'a Snapshot, order: &Value) -> Result<&'a Value> {
    let rows: Vec<_> = snapshot
        .trades
        .iter()
        .filter(|r| {
            [
                "InstrumentID",
                "ExchangeID",
                "OrderSysID",
                "Direction",
                "TradingDay",
            ]
            .into_iter()
            .all(|k| r[k] == order[k])
        })
        .collect();
    let [row] = rows.as_slice() else {
        bail!("Expected exactly one order-linked fill")
    };
    ensure!(row["Volume"] == 1, "Unexpected fill size");
    Ok(row)
}

pub(super) fn run(test: &mut Test<'_>, replacement: TraderConnection, dir: &Path) -> Result<()> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("run.lock"))?;
    lock.try_lock()
        .context("Ownership fixture already running")?;
    ensure!(
        !dir.join("start.json").exists(),
        "Earlier ownership fixture needs reconciliation"
    );
    test.symbol = CONTRACT;
    let before = test.complete_snapshot(40, |_| Ok(()))?;
    ensure!(
        inventory(&before)? == [0, 0],
        "The test contract must start flat"
    );
    for row in &before.orders {
        if let Some(reference) = row["OrderRef"]
            .as_str()
            .and_then(|r| r.trim().parse::<u64>().ok())
        {
            test.next_ref = test.next_ref.max(reference);
        }
    }
    let mut instrument = CThostFtdcQryInstrumentField::default();
    put(&mut instrument.InstrumentID, CONTRACT, "ownership contract")?;
    std::thread::sleep(Duration::from_millis(1100));
    let code = test.trader.api.req_qry_instrument(&mut instrument, 45);
    let rows = test.query_rows("instrument", 45, code)?;
    let matching: Vec<_> = rows
        .iter()
        .filter(|r| r["InstrumentID"] == CONTRACT)
        .collect();
    ensure!(
        matches!(matching.as_slice(), [r] if r["ExchangeID"] == EXCHANGE
        && r["ProductClass"] == "1" && r["PriceTick"] == "1"),
        "Unexpected test contract"
    );
    ensure!(
        test.md.subscribe_market_data(&[CONTRACT]) == 0,
        "Market subscription failed"
    );
    publish_checkpoint(
        dir,
        "start.json",
        &json!({"day":test.session["TradingDay"],"symbol":CONTRACT}),
    )?;
    let result = run_case(test, replacement, dir);
    if let Err(error) = result {
        let cleanup = reconcile_abort(test, dir);
        return match cleanup {
            Ok(()) => Err(error.context("Scoped test was reconciled and flattened")),
            Err(cleanup) => Err(error.context(format!("Scoped cleanup needs review: {cleanup:#}"))),
        };
    }
    Ok(())
}

fn run_case(test: &mut Test<'_>, replacement: TraderConnection, dir: &Path) -> Result<()> {
    let external = send(test, dir, 50, b'0', b'0')?;
    test.replace_trader(replacement)?;
    let a = send(test, dir, 51, b'0', b'0')?;
    let b = send(test, dir, 52, b'1', b'0')?;
    let opened = test.complete_snapshot(60, |_| Ok(()))?;
    ensure!(
        inventory(&opened)? == [2, 1] && external["SessionID"] != a["SessionID"],
        "Distinct owner setup did not reconcile"
    );
    let originals = [
        fill(&opened, &external)?,
        fill(&opened, &a)?,
        fill(&opened, &b)?,
    ];
    let close = send(test, dir, 53, b'1', b'3')?;
    let reduced = test.complete_snapshot(80, |_| Ok(()))?;
    ensure!(
        inventory(&reduced)? == [1, 1],
        "Expected one long lot removed"
    );
    let remaining: Vec<_> = originals
        .iter()
        .map(|f| {
            let rows: Vec<_> = reduced
                .details
                .iter()
                .filter(|r| r["InstrumentID"] == CONTRACT && r["TradeID"] == f["TradeID"])
                .collect();
            match rows.as_slice() {
                [row] => row["Volume"].as_u64().context("Missing detail volume"),
                [] => Ok(0),
                _ => bail!("Duplicate original detail identity"),
            }
        })
        .collect::<Result<_>>()?;
    ensure!(
        remaining == [0, 1, 1] || remaining == [1, 0, 1],
        "Cannot attribute which original long lot was removed"
    );
    publish_checkpoint(
        dir,
        "observation.json",
        &json!({
            "day":test.session["TradingDay"],"symbol":CONTRACT,"openings_external_a_b":originals,
            "remaining_external_a_b":remaining,"close":fill(&reduced,&close)?,
            "details":reduced.details.iter().filter(|r|r["InstrumentID"]==CONTRACT).collect::<Vec<_>>(),
            "account_after_open":opened.accounts,"account_after_close":reduced.accounts,
        }),
    )?;
    if env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1") {
        let observed = await_checkpoint(dir, "cleanup-ready", Duration::from_secs(90));
        test.collector.record(
            &json!({"kind":"ownership_observer","data":{"independent_query_ready":observed}}),
        )?;
    }
    send(test, dir, 54, b'1', b'3')?;
    send(test, dir, 55, b'0', b'3')?;
    let end = test.complete_snapshot(90, |_| Ok(()))?;
    ensure!(
        inventory(&end)? == [0, 0],
        "Scoped test cleanup did not reach flat"
    );
    publish_checkpoint(
        dir,
        "complete.json",
        &json!({"remaining":0,"orders_submitted":6}),
    )
}

fn reconcile_abort(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    let start: Value = serde_json::from_slice(&fs::read(dir.join("start.json"))?)?;
    ensure!(
        start["day"] == test.session["TradingDay"],
        "Trader day changed"
    );
    let mut intents = Vec::new();
    for id in 50..=55 {
        let path = dir.join(format!("intent-{id}.json"));
        if path.is_file() {
            intents.push(serde_json::from_slice::<Value>(&fs::read(path)?)?);
        }
    }
    let before = test.complete_snapshot(250, |_| Ok(()))?;
    let scoped: Vec<_> = before
        .orders
        .iter()
        .filter(|o| o["InstrumentID"] == CONTRACT)
        .collect();
    let ours = |row: &Value| {
        intents.iter().any(|intent| {
            row["TradingDay"] == intent["day"]
                && row["FrontID"] == intent["front"]
                && row["SessionID"] == intent["session"]
                && row["OrderRef"] == intent["reference"]
        })
    };
    let active: Vec<_> = scoped.iter().filter(|r| !terminal(r)).collect();
    ensure!(
        active.iter().all(|row| ours(row)),
        "Unknown working order in test scope"
    );
    for (index, row) in active.into_iter().enumerate() {
        let reference = text_ref(row)?;
        let canceled = test.cancel(270 + i32::try_from(index)?, reference, Some(row))?;
        ensure!(
            canceled["OrderStatus"] == "5" || canceled["OrderStatus"] == "0",
            "Unknown cancellation result"
        );
    }
    let snapshot = test.complete_snapshot(280, |_| Ok(()))?;
    for detail in snapshot
        .details
        .iter()
        .filter(|d| d["InstrumentID"] == CONTRACT && d["Volume"] != 0)
    {
        ensure!(
            snapshot
                .trades
                .iter()
                .any(|fill| fill["TradeID"] == detail["TradeID"]
                    && fill["InstrumentID"] == CONTRACT
                    && fill["OffsetFlag"] == "0"
                    && snapshot
                        .orders
                        .iter()
                        .any(|o| o["OrderSysID"] == fill["OrderSysID"] && ours(o))),
            "Unexpected surviving detail in test scope"
        );
    }
    let [long, short] = inventory(&snapshot)?;
    ensure!(long <= 2 && short <= 1, "Position exceeds the test bounds");
    for (id, side) in (300..).zip(
        std::iter::repeat_n(b'1', usize::try_from(long)?)
            .chain(std::iter::repeat_n(b'0', usize::try_from(short)?)),
    ) {
        send(test, dir, id, side, b'3')?;
    }
    ensure!(
        inventory(&test.complete_snapshot(320, |_| Ok(()))?)? == [0, 0],
        "Abort cleanup not flat"
    );
    Ok(())
}

fn text_ref(row: &Value) -> Result<&str> {
    Ok(row["OrderRef"]
        .as_str()
        .context("Missing native order reference")?
        .trim())
}
