//! Exercise close-all decomposition against the real LocalCTP SDK in isolated accounts.
use super::*;

const BUCKETS: [(u8, u8); 4] = [(b'1', b'4'), (b'0', b'4'), (b'1', b'3'), (b'0', b'3')];

#[derive(Clone, Copy)]
pub(super) struct Case {
    mask: u8,
    existing: Option<ExistingOrder>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExistingOrder {
    Close,
    Open,
}

impl Case {
    pub(super) fn parse(raw: &str) -> Result<Self> {
        if raw == "frozen" {
            return Ok(Self {
                mask: 15,
                existing: Some(ExistingOrder::Close),
            });
        }
        if raw == "pending-open" {
            return Ok(Self {
                mask: 0,
                existing: Some(ExistingOrder::Open),
            });
        }
        let mask = raw.parse::<u8>()?;
        ensure!(mask < 16, "Flatten case must be 0 to 15");
        Ok(Self {
            mask,
            existing: None,
        })
    }

    fn lots(self) -> [i32; 4] {
        std::array::from_fn(|i| {
            if self.mask & (1 << i) == 0 {
                0
            } else if i < 2 {
                2
            } else {
                1
            }
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Inventory {
    lots: [i32; 4],
    frozen: [i32; 4],
}

fn inventory(snapshot: &Snapshot) -> Result<Inventory> {
    let mut result = Inventory::default();
    let mut seen = [false; 4];
    for row in &snapshot.position {
        ensure!(
            row["InstrumentID"] == SYMBOL
                && row["ExchangeID"] == EXCHANGE
                && row["TradingDay"] == NEXT
                && row["HedgeFlag"] == "1",
            "Unexpected LocalCTP flatten inventory scope: {row}"
        );
        let date = match row["PositionDate"].as_str() {
            Some("2") => 0,
            Some("1") => 2,
            _ => bail!("Unrecognized SHFE position date"),
        };
        let (side, frozen, irrelevant) = match row["PosiDirection"].as_str() {
            Some("2") => (0, "ShortFrozen", "LongFrozen"),
            Some("3") => (1, "LongFrozen", "ShortFrozen"),
            _ => bail!("Unrecognized SHFE position direction"),
        };
        let index = date + side;
        let number = |field: &str| -> Result<i32> {
            Ok(i32::try_from(
                row[field]
                    .as_i64()
                    .with_context(|| format!("Missing {field}"))?,
            )?)
        };
        let quantity = number("Position")?;
        let freeze = number(frozen)?;
        ensure!(
            !seen[index]
                && (0..=quantity).contains(&freeze)
                && row[irrelevant] == 0
                && number("TodayPosition")? == if date == 2 { quantity } else { 0 },
            "Duplicate or inconsistent position bucket: {row}"
        );
        seen[index] = true;
        result.lots[index] = quantity;
        result.frozen[index] = freeze;
    }
    Ok(result)
}

fn plan(snapshot: &Snapshot, positions: &Inventory) -> Result<Vec<(usize, i32)>> {
    ensure!(
        positions.frozen == [0; 4]
            && snapshot.orders.iter().all(|r| matches!(
                r["OrderStatus"].as_str(),
                Some("0" | "2" | "4" | "5")
            ) || r["OrderSubmitStatus"] == "4"),
        "RECONCILE_ACTIVE_ORDERS_BEFORE_FLATTEN"
    );
    Ok(positions
        .lots
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, lots)| *lots > 0)
        .collect())
}

fn seed(p: &mut Probe, lots: [i32; 4]) -> Result<()> {
    for (i, quantity) in lots.into_iter().take(2).enumerate().filter(|(_, n)| *n > 0) {
        let side = if i == 0 { b'0' } else { b'1' };
        let id = 50 + i32::try_from(i)?;
        p.insert_quantity(id, side, b'0', market_price(side), quantity)?;
        p.order(id, "0")?;
    }
    p.snapshot(60)?;
    p.feed(FIRST, "17:01:00", 2)?;
    let deadline = Instant::now() + Duration::from_secs(16);
    while p.trader.api.get_trading_day() == FIRST && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    ensure!(
        p.trader.api.get_trading_day() == NEXT,
        "Local flatten fixture did not settle"
    );
    p.feed(NEXT, "09:01:00", 1)?;
    for (i, quantity) in lots.into_iter().skip(2).enumerate().filter(|(_, n)| *n > 0) {
        let side = if i == 0 { b'0' } else { b'1' };
        let id = 52 + i32::try_from(i)?;
        p.insert_quantity(id, side, b'0', market_price(side), quantity)?;
        p.order(id, "0")?;
    }
    Ok(())
}

fn market_price(side: u8) -> f64 {
    if side == b'1' { 2999.0 } else { 3000.0 }
}

pub(super) fn run(mut p: Probe, hash: &str, case: Case) -> Result<()> {
    let lots = case.lots();
    seed(&mut p, lots)?;
    let mut current = p.snapshot(130)?;
    let mut state = inventory(&current)?;
    ensure!(
        state.lots == lots && state.frozen == [0; 4],
        "Native starting buckets differ from fixture"
    );
    let mut whole_order_rejections = Vec::new();
    let mut next_rejection = 80;
    for i in 0..2 {
        let yesterday = lots[i];
        let today = lots[i + 2];
        let direction = BUCKETS[i].0;
        for (offset, bucket_lots) in [(b'1', yesterday), (b'4', yesterday), (b'3', today)] {
            let total = today + yesterday;
            if total == 0 || total <= bucket_lots {
                continue;
            }
            let id = next_rejection;
            let rejection = p.reject_quantity(id, direction, offset, total)?;
            current = p.snapshot(200 + (id - 80) * 5)?;
            ensure!(
                inventory(&current)? == state,
                "Oversized one-order control changed inventory"
            );
            verify_rejected(&current, id)?;
            whole_order_rejections.push(json!({"side":char::from(direction),"offset":char::from(offset),"quantity":total,"error_id":rejection}));
            next_rejection += 1;
        }
    }
    let mut protected = false;
    if let Some(existing) = case.existing {
        let (direction, offset, limit, frozen) = match existing {
            ExistingOrder::Close => (b'1', b'4', 3010.0, [1, 0, 0, 0]),
            ExistingOrder::Open => (b'0', b'0', 2980.0, [0; 4]),
        };
        p.insert(70, direction, offset, limit)?;
        let resting = p.order(70, "3")?;
        let snapshot = p.snapshot(140)?;
        let pending = inventory(&snapshot)?;
        ensure!(
            pending.lots == lots && pending.frozen == frozen && plan(&snapshot, &pending).is_err(),
            "Flatten did not stop for the existing reservation"
        );
        p.cancel(&resting)?;
        current = p.snapshot(145)?;
        ensure!(
            inventory(&current)? == state && on_ref(&current.orders, 70)?["OrderStatus"] == "5",
            "Original freeze was not released before replanning"
        );
        protected = true;
    }

    let mut legs = Vec::new();
    for (bucket, volume) in plan(&current, &state)? {
        let (direction, offset) = BUCKETS[bucket];
        let id = 100 + i32::try_from(bucket)?;
        let price = market_price(direction);
        p.insert_quantity(id, direction, offset, price, volume)?;
        let terminal = p.order(id, "0")?;
        current = p.snapshot(160 + i32::try_from(bucket)? * 5)?;
        let after = inventory(&current)?;
        let trade = on_ref(&current.trades, id)?;
        ensure!(
            on_ref(&current.orders, id)?["OrderSysID"] == terminal["OrderSysID"]
                && trade["OrderSysID"] == terminal["OrderSysID"]
                && trade["Volume"] == volume
                && trade["Direction"] == char::from(direction).to_string()
                && trade["OffsetFlag"] == char::from(offset).to_string(),
            "Native child did not produce the requested one-bucket fill"
        );
        state.lots[bucket] = 0;
        ensure!(
            after == state,
            "A close child changed a different bucket or left a freeze"
        );
        legs.push(
            json!({"side":char::from(direction),"offset":char::from(offset),"quantity":volume,
            "trade_id":trade["TradeID"],"remaining_buckets":after.lots}),
        );
    }
    let repeated = p.snapshot(190)?;
    let terminal = inventory(&repeated)?;
    ensure!(
        terminal == Inventory::default()
            && repeated.detail.iter().all(|r| r["Volume"] == 0)
            && plan(&repeated, &terminal)?.is_empty(),
        "Neither inventory nor active orders are flat"
    );
    fs::write(
        "summary.json",
        serde_json::to_vec_pretty(&json!({
            "mode":"flatten","status":"PASS","environment":"localctp","initial":lots,
            "rows":["yesterday_long","yesterday_short","today_long","today_short"],
            "case":case.mask,"preexisting_frozen":case.existing==Some(ExistingOrder::Close),
            "preexisting_open":case.existing==Some(ExistingOrder::Open),"protected_until_canceled":protected,
            "native_children":legs,"oversized_single_order_rejections":whole_order_rejections,"second_flatten_orders":0,
            "final":[0,0,0,0],"events":p.collector.events,"library_sha256":hash,
        }))?,
    )?;
    println!("LocalCTP flatten case {} passed", case.mask);
    Ok(())
}
