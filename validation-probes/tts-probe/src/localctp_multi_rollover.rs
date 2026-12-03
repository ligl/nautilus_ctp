//! Compare old orders, dated buckets, and explicit closes for two SHFE products.
use super::*;

const HOT: &str = "hc2510";
const PRODUCTS: [&str; 2] = [SYMBOL, HOT];

fn buckets(snapshot: &Snapshot, day: &str) -> Result<[[[u64; 2]; 2]; 2]> {
    let mut result = [[[0; 2]; 2]; 2];
    for row in &snapshot.position {
        let product = PRODUCTS
            .iter()
            .position(|p| row["InstrumentID"] == *p)
            .context("Position for an unexpected product")?;
        ensure!(
            row["ExchangeID"] == EXCHANGE
                && row["HedgeFlag"] == "1"
                && row["TradingDay"] == day
                && row["InvestUnitID"] == "",
            "Unexpected dated inventory identity"
        );
        let date = match row["PositionDate"].as_str() {
            Some("1") => 0,
            Some("2") => 1,
            _ => bail!("Unknown position date bucket"),
        };
        let size = row["Position"]
            .as_u64()
            .context("Missing position quantity")?;
        let frozen = match (product, row["PosiDirection"].as_str()) {
            (0, Some("2")) => {
                ensure!(
                    row["LongFrozen"] == 0,
                    "Unexpected frozen side for long position"
                );
                row["ShortFrozen"].as_u64()
            }
            (1, Some("3")) => {
                ensure!(
                    row["ShortFrozen"] == 0,
                    "Unexpected frozen side for short position"
                );
                row["LongFrozen"].as_u64()
            }
            _ => bail!("Unexpected position side in product fixture"),
        }
        .context("Missing position freeze")?;
        ensure!(
            row["TodayPosition"] == if date == 0 { size } else { 0 } && frozen <= size,
            "Inconsistent native position date or freeze"
        );
        result[product][date][0] += size;
        result[product][date][1] += frozen;
    }
    Ok(result)
}

fn checkpoint(
    p: &mut Probe,
    id: i32,
    expected: [[[u64; 2]; 2]; 2],
    stage: &str,
) -> Result<Snapshot> {
    let current = p.snapshot(id)?;
    let day = p.trader.api.get_trading_day();
    let actual = buckets(&current, &day)?;
    ensure!(
        actual == expected,
        "{stage}: expected {expected:?}, got {actual:?}"
    );
    p.collector
        .record(&json!({"kind":"test_multi_stage","request_id":id,
        "received_ns":now_ns().to_string(),"data":{"stage":stage,"day":day,"inventory":actual}}))?;
    Ok(current)
}

fn close(p: &mut Probe, id: i32, symbol: &str, offset: u8) -> Result<Value> {
    let (side, price) = if symbol == SYMBOL {
        (b'1', 2999.0)
    } else {
        (b'0', 3000.0)
    };
    p.insert_instrument(symbol, id, side, offset, price, 1)?;
    p.order(id, "0")
}

fn check_fill(snapshot: &Snapshot, order: &Value, reference: i32, offset: &str) -> Result<()> {
    let trade = on_ref(&snapshot.trades, reference)?;
    ensure!(
        trade["OrderSysID"] == order["OrderSysID"]
            && trade["TradingDay"] == NEXT
            && trade["InstrumentID"] == order["InstrumentID"]
            && trade["Direction"] == order["Direction"]
            && trade["Volume"] == 1
            && trade["OffsetFlag"] == offset,
        "Dated close did not match returned trade and order identity"
    );
    Ok(())
}

pub(super) fn run(p: &mut Probe, hash: &str) -> Result<()> {
    let mut req = CThostFtdcQryInstrumentField::default();
    put(&mut req.InstrumentID, HOT, "second contract")?;
    let code = p.trader.api.req_qry_instrument(&mut req, 15);
    let products = p.rows("instrument", 15, code)?;
    ensure!(
        matches!(products.as_slice(),[r] if r["ExchangeID"]==EXCHANGE && r["ProductID"]=="hc"),
        "Second SHFE product could not be established"
    );
    p.feed_instrument(HOT, FIRST, "09:01:00", 1)?;
    for (id, product, side, price) in [
        (50, SYMBOL, b'0', 3000.0),
        (51, HOT, b'1', 2999.0),
        (52, SYMBOL, b'0', 3000.0),
        (53, HOT, b'1', 2999.0),
    ] {
        p.insert_instrument(product, id, side, b'0', price, 1)?;
        p.order(id, "0")?;
    }
    p.insert_instrument(SYMBOL, 54, b'0', b'0', 2970.0, 1)?;
    p.order(54, "3")?;
    p.insert_instrument(HOT, 55, b'0', b'3', 2980.0, 1)?;
    p.order(55, "3")?;
    let before = checkpoint(
        p,
        60,
        [[[2, 0], [0, 0]], [[2, 1], [0, 0]]],
        "before_settlement",
    )?;
    let eligible_openings: Vec<_> = (50..=53)
        .map(|id| on_ref(&before.trades, id))
        .collect::<Result<_>>()?;

    p.feed(FIRST, "17:01:00", 2)?;
    let deadline = Instant::now() + Duration::from_secs(16);
    while p.trader.api.get_trading_day() == FIRST && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    ensure!(
        p.trader.api.get_trading_day() == NEXT,
        "No LocalCTP rollover"
    );
    for symbol in PRODUCTS {
        p.feed_instrument(symbol, NEXT, "09:01:00", 1)?;
    }
    let former_session = p.session["SessionID"].clone();
    p.login(NEXT, 3)?;
    ensure!(
        p.session["SessionID"] != former_session,
        "Trader session did not change"
    );
    let rollover = p.snapshot(100)?;
    let mut old_orders = Vec::new();
    for reference in 50..=55 {
        let old = on_ref(&before.orders, reference)?;
        let returned: Vec<_> = rollover
            .orders
            .iter()
            .filter(|r| {
                r["OrderRef"] == old["OrderRef"]
                    && r["OrderSysID"] == old["OrderSysID"]
                    && r["TradingDay"] == FIRST
            })
            .collect();
        ensure!(
            returned.len() <= 1,
            "Repeated original order in next-day query"
        );
        let status = returned.first().map(|r| r["OrderStatus"].clone());
        if let [active] = returned.as_slice()
            && matches!(active["OrderStatus"].as_str(), Some("1" | "3"))
        {
            p.cancel(active)?;
        }
        old_orders.push(json!({"reference":reference,"before":old["OrderStatus"],
            "next_day_status":status,"original_system_id":old["OrderSysID"],
            "original_trade_day":FIRST,
            "query_status":if status.is_some() {"RETURNED"} else {"ABSENT"}}));
    }
    let carried = checkpoint(
        p,
        110,
        [[[0, 0], [2, 0]], [[0, 0], [2, 0]]],
        "isolated_carry",
    )?;
    for source in eligible_openings {
        ensure!(
            carried
                .detail
                .iter()
                .any(|r| r["InstrumentID"] == source["InstrumentID"]
                    && r["TradeID"] == source["TradeID"]
                    && r["OpenDate"] == FIRST
                    && r["TradingDay"] == NEXT
                    && r["Volume"] == 1),
            "Next-day position lost an original opening detail"
        );
    }

    p.insert_instrument(SYMBOL, 60, b'0', b'0', 3000.0, 1)?;
    p.order(60, "0")?;
    p.insert_instrument(HOT, 61, b'1', b'0', 2999.0, 1)?;
    p.order(61, "0")?;
    checkpoint(
        p,
        120,
        [[[1, 0], [2, 0]], [[1, 0], [2, 0]]],
        "mixed_inventory",
    )?;

    let rb_yesterday = close(p, 70, SYMBOL, b'4')?;
    let after_rb = checkpoint(
        p,
        130,
        [[[1, 0], [1, 0]], [[1, 0], [2, 0]]],
        "rb_close_yesterday",
    )?;
    check_fill(&after_rb, &rb_yesterday, 70, "4")?;
    p.insert_instrument(HOT, 71, b'0', b'4', 2980.0, 1)?;
    let resting = p.order(71, "3")?;
    checkpoint(
        p,
        140,
        [[[1, 0], [1, 0]], [[1, 0], [2, 1]]],
        "hc_freeze_yesterday",
    )?;
    p.cancel(&resting)?;
    checkpoint(
        p,
        150,
        [[[1, 0], [1, 0]], [[1, 0], [2, 0]]],
        "hc_release_yesterday",
    )?;
    let hc_yesterday = close(p, 72, HOT, b'4')?;
    let after_hc = checkpoint(
        p,
        160,
        [[[1, 0], [1, 0]], [[1, 0], [1, 0]]],
        "hc_close_yesterday",
    )?;
    check_fill(&after_hc, &hc_yesterday, 72, "4")?;

    let rb_today = close(p, 73, SYMBOL, b'3')?;
    let after_rb = checkpoint(
        p,
        170,
        [[[0, 0], [1, 0]], [[1, 0], [1, 0]]],
        "rb_close_today",
    )?;
    check_fill(&after_rb, &rb_today, 73, "3")?;
    let hc_today = close(p, 74, HOT, b'3')?;
    let after_hc = checkpoint(
        p,
        180,
        [[[0, 0], [1, 0]], [[0, 0], [1, 0]]],
        "hc_close_today",
    )?;
    check_fill(&after_hc, &hc_today, 74, "3")?;

    let rb_left = close(p, 75, SYMBOL, b'4')?;
    let hc_left = close(p, 76, HOT, b'4')?;
    let end = checkpoint(p, 190, [[[0, 0], [0, 0]], [[0, 0], [0, 0]]], "flat")?;
    check_fill(&end, &rb_left, 75, "4")?;
    check_fill(&end, &hc_left, 76, "4")?;
    ensure!(
        end.detail.iter().all(|r| r["Volume"] == 0)
            && end
                .orders
                .iter()
                .all(|r| matches!(r["OrderStatus"].as_str(), Some("0" | "5"))),
        "Remaining native positions or orders"
    );
    fs::write(
        "summary.json",
        serde_json::to_vec_pretty(&json!({
            "status":"PASS","mode":"multi-rollover","environment":"localctp",
            "trading_day_before":FIRST,"trading_day_after":NEXT,"symbols":PRODUCTS,
            "library_sha256":hash,"events":p.collector.events,"old_orders":old_orders,
            "final":{"position_lots":0,"frozen":0,"active_orders":0},
        }))?,
    )?;
    Ok(())
}
