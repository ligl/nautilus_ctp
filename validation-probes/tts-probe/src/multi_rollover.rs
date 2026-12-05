//! Bounded two-product carry fixture for an authorized simulation account.
use super::*;

const HOT: &str = "hc2701";
const PRODUCTS: [&str; 2] = [SYMBOL, HOT];
const ENVIRONMENT: &str = if cfg!(feature = "simnow") {
    "simnow-first"
} else {
    "tts-7x24"
};
type Inventory = [[[u64; 2]; 2]; 2];

fn verify_environment(state: &Value) -> Result<()> {
    ensure!(
        state["environment"] == ENVIRONMENT
            || ENVIRONMENT == "tts-7x24" && state.get("environment").is_none(),
        "Carry state belongs to another simulation environment"
    );
    Ok(())
}

fn inventory(snapshot: &Snapshot, allow_open_freeze: bool) -> Result<Inventory> {
    let mut stock = [[[0; 2]; 2]; 2];
    for row in &snapshot.positions {
        let quantity = row["Position"]
            .as_u64()
            .context("Missing position quantity")?;
        let long_freeze = row["LongFrozen"].as_u64().context("Missing long freeze")?;
        let short_freeze = row["ShortFrozen"]
            .as_u64()
            .context("Missing short freeze")?;
        if quantity == 0 && long_freeze == 0 && short_freeze == 0 {
            continue;
        }
        let index = PRODUCTS
            .iter()
            .position(|symbol| row["InstrumentID"] == *symbol)
            .context("Unexpected position on simulation account")?;
        ensure!(
            row["ExchangeID"] == EXCHANGE
                && row["HedgeFlag"] == "1"
                && row["InvestUnitID"] == ""
                && row["PosiDirection"] == if index == 0 { "2" } else { "3" }
                && if index == 0 {
                    long_freeze == 0 || allow_open_freeze && long_freeze == 1
                } else {
                    short_freeze == 0
                },
            "Unexpected position attributes"
        );
        let bucket = match row["PositionDate"].as_str() {
            Some("1") if row["TodayPosition"] == quantity => 0,
            Some("2") if row["TodayPosition"] == 0 => 1,
            _ => bail!("The simulation front did not provide an unambiguous dated bucket"),
        };
        stock[index][bucket][0] += quantity;
        stock[index][bucket][1] += if index == 0 {
            short_freeze
        } else {
            long_freeze
        };
    }
    Ok(stock)
}

fn no_active(snapshot: &Snapshot) -> bool {
    snapshot.orders.iter().all(terminal)
}

fn same_order(row: &Value, known: &Value) -> bool {
    [
        "ExchangeID",
        "InstrumentID",
        "OrderSysID",
        "OrderRef",
        "TradingDay",
    ]
    .iter()
    .all(|k| row[*k] == known[*k])
}

fn bump_ref(test: &mut Test<'_>, snapshot: &Snapshot) {
    for raw in &snapshot.orders {
        if let Some(n) = raw["OrderRef"]
            .as_str()
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            test.next_ref = test.next_ref.max(n);
        }
    }
}

fn prepare(test: &mut Test<'_>, products: &[&str]) -> Result<()> {
    for (idx, &symbol) in products.iter().enumerate() {
        let mut req = CThostFtdcQryInstrumentField::default();
        put(&mut req.InstrumentID, symbol, "test instrument")?;
        let id = 200 + i32::try_from(idx)?;
        std::thread::sleep(Duration::from_millis(1100));
        let code = test.trader.api.req_qry_instrument(&mut req, id);
        let rows = test.query_rows("instrument", id, code)?;
        let found: Vec<_> = rows
            .iter()
            .filter(|row| row["InstrumentID"] == symbol)
            .collect();
        ensure!(
            matches!(found.as_slice(), [row] if row["ExchangeID"] == EXCHANGE
                && row["PriceTick"] == "1" && row["ProductClass"] == "1"),
            "Missing simulation contract {symbol}"
        );
        ensure!(
            test.md.subscribe_market_data(&[symbol]) == 0,
            "Subscribe {symbol} failed"
        );
    }
    Ok(())
}

fn current_quote(test: &mut Test<'_>) -> Result<Value> {
    if ENVIRONMENT != "simnow-first" {
        return test.quote();
    }
    let minimum = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 8 * 3600)
        % 86400;
    let minimum = minimum.saturating_sub(15);
    let floor = format!(
        "{:02}:{:02}:{:02}",
        minimum / 3600,
        minimum / 60 % 60,
        minimum % 60
    );
    let trading_day = test.session["TradingDay"].clone();
    test.quote_matching(Duration::from_secs(25), |quote| {
        quote["TradingDay"] == trading_day
            && quote["UpdateTime"]
                .as_str()
                .is_some_and(|time| time >= floor.as_str())
    })
}

fn submit(
    test: &mut Test<'_>,
    dir: &Path,
    id: i32,
    symbol: &'static str,
    side: u8,
    offset: u8,
    passive: bool,
) -> Result<Value> {
    test.symbol = symbol;
    let quote = current_quote(test)?;
    let (bid, ask) = (price(&quote, "BidPrice1")?, price(&quote, "AskPrice1")?);
    let (lower, upper) = (
        price(&quote, "LowerLimitPrice")?,
        price(&quote, "UpperLimitPrice")?,
    );
    ensure!(
        lower > 0.0 && lower < bid && bid <= ask && ask < upper,
        "Invalid simulation quote for {}",
        test.symbol
    );
    let limit = match (side, passive) {
        (b'0', true) => lower,
        (b'0', false) => (ask + 2.0).min(upper),
        (b'1', false) => (bid - 2.0).max(lower),
        _ => bail!("Unsupported multi-product order pattern"),
    };
    let expected = test
        .next_ref
        .checked_add(1)
        .context("OrderRef overflow")?
        .to_string();
    publish_checkpoint(
        dir,
        &format!("intent-{id}.json"),
        &json!({
            "symbol":test.symbol,"day":test.session["TradingDay"],"session":test.session["SessionID"],
            "front":test.session["FrontID"],"reference":expected,"side":char::from(side),
            "offset":char::from(offset),"quantity":1,"limit":limit,
        }),
    )?;
    let reference = test.submit(id, side as i8, offset as i8, limit)?;
    ensure!(reference == expected, "Unexpected order reference");
    let order = test.wait_order(&reference, !passive)?;
    ensure!(
        order["OrderStatus"] == if passive { "3" } else { "0" }
            && order["OrderSysID"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            && order["TradingDay"] == test.session["TradingDay"]
            && order["VolumeTotalOriginal"] == 1
            && order["Direction"] == char::from(side).to_string(),
        "Unexpected order result for {}",
        test.symbol
    );
    Ok(order)
}

fn unique_fill(snapshot: &Snapshot, order: &Value) -> Result<Value> {
    let rows: Vec<_> = snapshot
        .trades
        .iter()
        .filter(|r| {
            [
                "InstrumentID",
                "ExchangeID",
                "TradingDay",
                "OrderRef",
                "OrderSysID",
                "Direction",
            ]
            .iter()
            .all(|k| r[*k] == order[*k])
        })
        .collect();
    let [fill] = rows.as_slice() else {
        bail!("No isolated fill for original system order");
    };
    ensure!(
        fill["Volume"] == 1 && fill["OffsetFlag"] == order["CombOffsetFlag"],
        "Unexpected trade quantity or offset report"
    );
    Ok((*fill).clone())
}

pub(super) fn open_reserves(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    ensure!(
        ENVIRONMENT == "simnow-first",
        "Reserves require SimNow first"
    );
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("run.lock"))?;
    lock.try_lock().context("Reserve opening already running")?;
    ensure!(
        !dir.join("start.json").exists(),
        "Reserve opening already attempted; reconcile its original orders before proceeding"
    );
    let before = test.complete_snapshot(40, |_| Ok(()))?;
    ensure!(
        before
            .positions
            .iter()
            .all(|row| row["Position"] == 0 && row["LongFrozen"] == 0 && row["ShortFrozen"] == 0)
            && before.details.iter().all(|row| row["Volume"] == 0)
            && before.orders.is_empty()
            && before.trades.is_empty(),
        "Reserve opening requires a clean SimNow account and trading day"
    );
    let products = [SYMBOL, HOT, "bu2701"];
    let legs = [
        (SYMBOL, b'0'),
        (HOT, b'1'),
        ("bu2701", b'0'),
        (SYMBOL, b'0'),
    ];
    prepare(test, &products)?;
    for symbol in products {
        test.symbol = symbol;
        current_quote(test)?;
    }
    let day = test.session["TradingDay"].clone();
    publish_checkpoint(
        dir,
        "start.json",
        &json!({"environment":ENVIRONMENT,"day":day,"products":products,"lots":legs.len()}),
    )?;
    let mut orders = Vec::new();
    for (index, (symbol, side)) in legs.into_iter().enumerate() {
        let id = 50 + i32::try_from(index)?;
        let order = submit(test, dir, id, symbol, side, b'0', false)?;
        publish_checkpoint(dir, &format!("order-{id}.json"), &order)?;
        orders.push(order);
    }
    let after = test.complete_snapshot(60, |_| Ok(()))?;
    ensure!(
        after.orders.len() == legs.len() && no_active(&after) && after.trades.len() == legs.len(),
        "Reserve account has unexpected orders or trades"
    );
    let fills = orders
        .iter()
        .map(|order| unique_fill(&after, order))
        .collect::<Result<Vec<_>>>()?;
    for (symbol, direction, quantity) in [(SYMBOL, "2", 2), (HOT, "3", 1), ("bu2701", "2", 1)] {
        let rows: Vec<_> = after
            .positions
            .iter()
            .filter(|row| row["InstrumentID"] == symbol && row["Position"] != 0)
            .collect();
        ensure!(
            matches!(rows.as_slice(), [row] if row["ExchangeID"] == EXCHANGE
                && row["TradingDay"] == day && row["PosiDirection"] == direction
                && row["HedgeFlag"] == "1" && row["PositionDate"] == "1"
                && row["Position"] == quantity && row["TodayPosition"] == quantity
                && row["LongFrozen"] == 0 && row["ShortFrozen"] == 0),
            "Unexpected reserve inventory for {symbol}"
        );
    }
    for fill in &fills {
        ensure!(
            after.details.iter().any(|row| {
                row["InstrumentID"] == fill["InstrumentID"]
                    && row["TradeID"] == fill["TradeID"]
                    && row["Direction"] == fill["Direction"]
                    && row["Volume"] == 1
            }),
            "Reserve fill is missing its one-lot position detail"
        );
    }
    publish_checkpoint(
        dir,
        "carry.json",
        &json!({"environment":ENVIRONMENT,"day":day,"opening_orders":orders,
            "opening_fills":fills,"positions":after.positions,"details":after.details}),
    )?;
    println!("CTP_MULTI_RESERVE SEEDED");
    Ok(())
}

fn open(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    if dir.join("carry.json").exists() {
        verify_environment(&serde_json::from_slice(&fs::read(dir.join("carry.json"))?)?)?;
        println!("CTP_MULTI_CARRY SEEDED");
        return Ok(());
    }
    if dir.join("start.json").exists() {
        verify_environment(&serde_json::from_slice(&fs::read(dir.join("start.json"))?)?)?;
        return recover_seed(test, dir);
    }
    let before = test.complete_snapshot(40, |_| Ok(()))?;
    ensure!(
        inventory(&before, false)? == [[[0; 2]; 2]; 2] && no_active(&before),
        "Opening requires a flat test account without active orders"
    );
    bump_ref(test, &before);
    prepare(test, &PRODUCTS)?;
    if ENVIRONMENT == "simnow-first" {
        for symbol in PRODUCTS {
            test.symbol = symbol;
            current_quote(test)?;
        }
    }
    publish_checkpoint(
        dir,
        "start.json",
        &json!({"environment":ENVIRONMENT,"day":test.session["TradingDay"],"products":PRODUCTS}),
    )?;
    let rb = submit(test, dir, 50, SYMBOL, b'0', b'0', false)?;
    let hc = submit(test, dir, 51, HOT, b'1', b'0', false)?;
    let rb_pending = submit(test, dir, 52, SYMBOL, b'0', b'0', true)?;
    let hc_pending = submit(test, dir, 53, HOT, b'0', b'3', true)?;
    let after = test.complete_snapshot(60, |_| Ok(()))?;
    finish_open(test, dir, &after, [rb, hc, rb_pending, hc_pending])
}

fn recover_seed(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    let after = test.complete_snapshot(60, |_| Ok(()))?;
    let mut known = Vec::new();
    for id in 50..=53 {
        let intent: Value =
            serde_json::from_slice(&fs::read(dir.join(format!("intent-{id}.json")))?)?;
        ensure!(
            test.session["TradingDay"] == intent["day"],
            "Seed reconciliation requires the same Trader day"
        );
        let rows: Vec<_> = after
            .orders
            .iter()
            .filter(|row| {
                row["TradingDay"] == intent["day"]
                    && row["InstrumentID"] == intent["symbol"]
                    && row["FrontID"] == intent["front"]
                    && row["SessionID"] == intent["session"]
                    && row["OrderRef"] == intent["reference"]
                    && row["Direction"] == intent["side"]
                    && row["CombOffsetFlag"] == intent["offset"]
                    && row["VolumeTotalOriginal"] == intent["quantity"]
            })
            .collect();
        let [matched] = rows.as_slice() else {
            bail!("Seed intent {id} has no uniquely confirmed native order")
        };
        ensure!(
            matched["OrderStatus"] == if id <= 51 { "0" } else { "3" },
            "Seed order {id} changed before reconciliation"
        );
        known.push((*matched).clone());
    }
    let orders: [Value; 4] = known
        .try_into()
        .map_err(|_| anyhow::anyhow!("Missing one seed order"))?;
    finish_open(test, dir, &after, orders)
}

fn finish_open(
    test: &Test<'_>,
    dir: &Path,
    after: &Snapshot,
    [rb, hc, rb_pending, hc_pending]: [Value; 4],
) -> Result<()> {
    let stock = inventory(after, true)?;
    ensure!(
        stock == [[[1, 0], [0, 0]], [[1, 1], [0, 0]]],
        "Multi-product carry did not establish one lot each and the intended freeze"
    );
    let active: Vec<_> = after.orders.iter().filter(|r| !terminal(r)).collect();
    ensure!(
        active.len() == 2
            && [&rb_pending, &hc_pending].iter().all(|pending| active
                .iter()
                .any(|r| r["OrderSysID"] == pending["OrderSysID"])),
        "Unexpected active orders after test seed"
    );
    let fills = [unique_fill(after, &rb)?, unique_fill(after, &hc)?];
    ensure!(
        fills.iter().all(|r| r["OffsetFlag"] == "0"),
        "Seed lacks two opening trades"
    );
    publish_checkpoint(
        dir,
        "carry.json",
        &json!({"environment":ENVIRONMENT,"day":test.session["TradingDay"],"stock":stock,
        "opening_orders":[rb,hc],"opening_fills":fills,"pending_orders":[rb_pending,hc_pending]}),
    )?;
    println!("CTP_MULTI_CARRY SEEDED");
    Ok(())
}

fn resume(test: &mut Test<'_>, dir: &Path) -> Result<()> {
    if dir.join("result.json").exists() {
        let result: Value = serde_json::from_slice(&fs::read(dir.join("result.json"))?)?;
        verify_environment(&result)?;
        println!(
            "CTP_MULTI_CARRY {}",
            result["status"].as_str().unwrap_or("COMPLETED")
        );
        return Ok(());
    }
    let state: Value = serde_json::from_slice(&fs::read(dir.join("carry.json"))?)?;
    verify_environment(&state)?;
    let old = state["day"].as_str().context("Missing carry day")?;
    let day = test.session["TradingDay"]
        .as_str()
        .context("Missing Trader day")?
        .to_owned();
    ensure!(day.as_str() >= old, "Trader day moved backward");
    let first = test.complete_snapshot(130, |_| Ok(()))?;
    let pending = state["pending_orders"]
        .as_array()
        .context("Missing recorded passive orders")?;
    ensure!(
        pending.len() == 2,
        "Expected one original passive order per product"
    );
    if day == old {
        let active: Vec<_> = first.orders.iter().filter(|r| !terminal(r)).collect();
        ensure!(
            json!(inventory(&first, true)?) == state["stock"]
                && active.len() == pending.len()
                && pending
                    .iter()
                    .all(|known| active.iter().any(|row| same_order(row, known))),
            "Original hold or passive orders changed on the same Trader day"
        );
        println!("CTP_MULTI_CARRY WAITING_FOR_NEW_TRADER_DAY");
        return Ok(());
    }
    ensure!(
        !dir.join("resume.json").exists(),
        "Earlier next-day attempt needs reconciliation"
    );
    let prior = inventory(&first, true)?;
    ensure!(
        prior.iter().all(|p| p[0] == [0, 0] && p[1][0] == 1),
        "Each product must still have exactly its original one-lot yesterday inventory"
    );
    let fills = state["opening_fills"]
        .as_array()
        .context("Missing original fills")?;
    ensure!(
        fills.len() == 2
            && fills.iter().all(
                |f| first.details.iter().any(|d| d["TradeID"] == f["TradeID"]
                    && d["InstrumentID"] == f["InstrumentID"]
                    && d["OpenDate"] == old
                    && d["TradingDay"] == day
                    && d["Volume"] == 1)
            ),
        "Original opening identities cannot be proven"
    );
    let opened = state["opening_orders"]
        .as_array()
        .context("Missing original orders")?;
    ensure!(
        first
            .orders
            .iter()
            .filter(|r| !terminal(r))
            .all(|r| pending.iter().any(|known| same_order(r, known))),
        "Unrelated working order prevents isolated continuation"
    );
    let old_reports: Vec<_> = opened
        .iter()
        .chain(pending)
        .map(|known| {
            let returned = first.orders.iter().find(|r| same_order(r, known));
            json!({"original":known,"next_day":returned})
        })
        .collect();
    prepare(test, &PRODUCTS)?;
    bump_ref(test, &first);
    publish_checkpoint(
        dir,
        "resume.json",
        &json!({"old_day":old,"day":day,"old_orders":old_reports,"before":prior}),
    )?;
    for (idx, order) in pending.iter().enumerate() {
        if let Some(active) = first
            .orders
            .iter()
            .find(|r| same_order(r, order) && !terminal(r))
        {
            test.symbol = PRODUCTS[idx];
            let reference = active["OrderRef"]
                .as_str()
                .context("Missing old order reference")?
                .trim();
            let result = test.cancel(235 + i32::try_from(idx)?, reference, Some(active))?;
            ensure!(
                result["OrderStatus"] == "5" && result["OrderSysID"] == active["OrderSysID"],
                "Old active order was not canceled"
            );
        }
    }
    let released = test.complete_snapshot(140, |_| Ok(()))?;
    ensure!(
        no_active(&released) && inventory(&released, false)? == [[[0, 0], [1, 0]]; 2],
        "Old order cleanup did not leave the original unfrozen yesterday positions"
    );
    let rb_today = submit(test, dir, 201, SYMBOL, b'0', b'0', false)?;
    let hc_today = submit(test, dir, 202, HOT, b'1', b'0', false)?;
    let both = test.complete_snapshot(150, |_| Ok(()))?;
    ensure!(
        inventory(&both, false)? == [[[1, 0], [1, 0]]; 2] && no_active(&both),
        "The simulation front did not establish separate today and yesterday positions"
    );
    for order in [&rb_today, &hc_today] {
        unique_fill(&both, order)?;
    }

    let mut previous = inventory(&both, false)?;
    let mut trials = Vec::new();
    for (product, side, first_flag) in [(0, b'1', b'4'), (1, b'0', b'3')] {
        for take in 0..2 {
            let flag = if take == 0 {
                first_flag
            } else if previous[product][0][0] == 1 {
                b'3'
            } else {
                b'4'
            };
            let id = 210 + i32::try_from(trials.len())?;
            let order = submit(test, dir, id, PRODUCTS[product], side, flag, false)?;
            let batch =
                test.complete_snapshot(160 + 10 * i32::try_from(trials.len())?, |_| Ok(()))?;
            let got = inventory(&batch, false)?;
            ensure!(
                no_active(&batch),
                "Unexpected working order after fixture close"
            );
            let consumed = (0..2)
                .find(|&bucket| {
                    let mut expected = previous;
                    if expected[product][bucket][0] == 0 {
                        return false;
                    }
                    expected[product][bucket][0] -= 1;
                    got == expected
                })
                .context("Close changed more than a single intended product lot")?;
            trials.push(json!({"product":PRODUCTS[product],"requested":char::from(flag),
                "reported":order["CombOffsetFlag"],"removed_bucket":if consumed==0 {"TODAY"}else{"YESTERDAY"},
                "bucket_matches_intent":(flag==b'3')==(consumed==0),"fill":unique_fill(&batch,&order)?}));
            previous = got;
        }
    }
    ensure!(
        previous == [[[0; 2]; 2]; 2],
        "Final multi-product test inventory was not flat"
    );
    let status = if trials
        .iter()
        .all(|row| row["bucket_matches_intent"] == true)
    {
        "COMPLETED"
    } else {
        "CLOSE_BUCKET_MISMATCH"
    };
    publish_checkpoint(
        dir,
        "result.json",
        &json!({"status":status,"environment":ENVIRONMENT,"old_day":old,"day":day,"old_orders":old_reports,
        "new_today":[rb_today,hc_today],"trials":trials,"final":previous}),
    )?;
    println!("CTP_MULTI_CARRY {status}");
    Ok(())
}

pub(super) fn run(test: &mut Test<'_>, dir: &Path, seed: bool) -> Result<()> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("run.lock"))?;
    lock.try_lock()
        .context("Multi-product carry already running")?;
    if seed {
        open(test, dir)
    } else {
        resume(test, dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_open_freeze_does_not_reduce_close_availability() {
        let snapshot = Snapshot {
            positions: vec![
                json!({"InstrumentID":SYMBOL,"ExchangeID":EXCHANGE,"PositionDate":"1",
                    "PosiDirection":"2","HedgeFlag":"1","InvestUnitID":"","Position":1,
                    "TodayPosition":1,"LongFrozen":1,"ShortFrozen":0}),
                json!({"InstrumentID":HOT,"ExchangeID":EXCHANGE,"PositionDate":"1",
                    "PosiDirection":"3","HedgeFlag":"1","InvestUnitID":"","Position":1,
                    "TodayPosition":1,"LongFrozen":1,"ShortFrozen":0}),
            ],
            orders: vec![],
            trades: vec![],
            details: vec![],
            accounts: vec![],
        };
        assert_eq!(
            inventory(&snapshot, true).unwrap(),
            [[[1, 0], [0, 0]], [[1, 1], [0, 0]]]
        );
        assert!(inventory(&snapshot, false).is_err());
    }
}
