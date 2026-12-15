//! One bounded native observation on an isolated SimNow first account.
//! No settlement confirmation, second insert, retry or automatic flattening.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    day: String,
    symbol: String,
    side: String,
    offset: String,
    quantity: u64,
    // Exact expected today and yesterday quantities in the selected direction.
    before: [u64; 2],
    min_available_cny: f64,
    price_floor: f64,
    price_ceiling: f64,
    baseline: PathBuf,
    events_sha256: String,
}

impl Plan {
    fn contract(&self) -> Result<(&'static str, &'static str)> {
        // Existing m2701 carry is deliberately outside this experiment.
        Ok(match self.symbol.as_str() {
            "rb2701" => ("rb2701", "SHFE"),
            "rb2705" => ("rb2705", "SHFE"),
            "sc2701" => ("sc2701", "INE"),
            "sc2702" => ("sc2702", "INE"),
            "m2705" => ("m2705", "DCE"),
            "MA701" => ("MA701", "CZCE"),
            "MA705" => ("MA705", "CZCE"),
            "IF2701" => ("IF2701", "CFFEX"),
            "IF2703" => ("IF2703", "CFFEX"),
            "ps2701" => ("ps2701", "GFEX"),
            "ps2705" => ("ps2705", "GFEX"),
            _ => bail!("Unsupported sample"),
        })
    }

    fn direction(&self) -> &'static str {
        if (self.side == "long") == (self.offset == "0") {
            "0"
        } else {
            "1"
        }
    }

    fn validate(&self) -> Result<()> {
        let dated = matches!(self.contract()?.1, "SHFE" | "INE");
        ensure!(
            valid_day(&self.day)
                && self.events_sha256.len() == 64
                && self.events_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && matches!(self.side.as_str(), "long" | "short")
                && (1..=2).contains(&self.quantity)
                && self.before.iter().all(|&v| v <= 4)
                && self.min_available_cny.is_finite()
                && self.min_available_cny > 0.0
                && self.price_floor > 0.0
                && self.price_floor <= self.price_ceiling
                && self.price_ceiling < 1e8,
            "Invalid sample bounds"
        );
        let [today, yesterday] = self.before;
        ensure!(
            today + yesterday <= 4
                && match self.offset.as_str() {
                    "0" => today == 0 && yesterday <= 2,
                    "1" => !dated && today + yesterday >= self.quantity,
                    "3" => dated && today >= self.quantity,
                    "4" => dated && yesterday >= self.quantity,
                    _ => false,
                },
            "Unsupported sample offset or quantity"
        );
        Ok(())
    }

    fn other_positions(&self, rows: &[Value]) -> Result<Vec<String>> {
        let (symbol, exchange) = self.contract()?;
        let others = rows
            .iter()
            .filter(|r| r["InstrumentID"] != symbol)
            .cloned()
            .collect::<Vec<_>>();
        Ok(inventory_buckets(&others, symbol, exchange, &json!(self.day), false)?.0)
    }

    fn buckets(&self, rows: &[Value]) -> Result<[u64; 2]> {
        let (symbol, exchange) = self.contract()?;
        let mut buckets = [0, 0];
        let mut dates = HashSet::new();
        for row in rows.iter().filter(|r| r["InstrumentID"] == symbol) {
            ensure!(
                identity(row)
                    && row["TradingDay"] == self.day
                    && row["InvestUnitID"] == ""
                    && row["LongFrozen"] == 0
                    && row["ShortFrozen"] == 0
                    && row["CombPosition"] == 0
                    && row["TasPosition"] == 0,
                "Unproven or frozen inventory"
            );
            let qty = row["Position"].as_u64().context("Position")?;
            let today = row["TodayPosition"].as_u64().context("TodayPosition")?;
            ensure!(today <= qty && qty <= 4, "Inventory exceeds sample bounds");
            if qty == 0 {
                continue;
            }
            let date = row["PositionDate"].as_str().context("PositionDate")?;
            ensure!(
                row["InstrumentID"] == symbol
                    && row["ExchangeID"] == exchange
                    && row["HedgeFlag"] == "1"
                    && row["PosiDirection"] == if self.side == "long" { "2" } else { "3" }
                    && dates.insert(date)
                    && if matches!(exchange, "SHFE" | "INE") {
                        (date == "1" && today == qty) || (date == "2" && today == 0)
                    } else {
                        date == "1"
                    },
                "Account is not isolated or dated bucket conflicts"
            );
            buckets[0] += today;
            buckets[1] += qty - today;
        }
        Ok(buckets)
    }

    fn check_change(&self, after: [u64; 2], filled: u64) -> Result<()> {
        let [t, y] = self.before;
        ensure!(
            filled <= self.quantity
                && match self.offset.as_str() {
                    "0" => after == [t + filled, y],
                    "1" => after[0] <= t && after[1] <= y && t + y - after[0] - after[1] == filled,
                    "3" => after == [t - filled, y],
                    "4" => after == [t, y - filled],
                    _ => false,
                },
            "Physical quantity change conflicts with confirmed execution"
        );
        Ok(())
    }

    fn baseline(&self, snap: &Snapshot, rate: &Value) -> Result<()> {
        let raw = fs::read(self.baseline.join("events.jsonl"))?;
        ensure!(
            format!("{:x}", Sha256::digest(&raw)) == self.events_sha256,
            "Baseline hash mismatch"
        );
        let s: Value = serde_json::from_slice(&fs::read(self.baseline.join("summary.json"))?)?;
        let es = std::str::from_utf8(&raw)?
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<Vec<Value>, _>>()?;
        ensure!(
            s["environment"] == "simnow"
                && s["sdk_version"] == "6.7.13"
                && s["binding_revision"] == REVISION
                && s["mode"] == "--read-only"
                && s["status"] == "PASS"
                && s["query_only"] == true
                && s["orders_submitted"] == 0
                && s["settlement_confirmed"] == false
                && s["event_count"] == es.len()
                && !es.iter().any(|e| matches!(
                    e["kind"].as_str(),
                    Some(
                        "front_disconnected"
                            | "trade_update"
                            | "order_update"
                            | "test_insert"
                            | "test_cancel"
                            | "settlement_confirmation"
                    )
                ) || e["error_id"].as_i64().is_some_and(|v| v != 0)),
            "Invalid baseline"
        );
        let day = json!(self.day);
        let login = es
            .iter()
            .filter(|e| e["kind"] == "login" && e["domain"] == "Trader")
            .collect::<Vec<_>>();
        ensure!(
            matches!(login.as_slice(),[e] if e["data"]["TradingDay"]==day && identity(&e["data"])),
            "Baseline Trader day or identity mismatch"
        );
        let accounts = recorded_rows(&es, "account", 10)?;
        let old = Snapshot {
            accounts,
            positions: recorded_rows(&es, "position", 11)?,
            orders: recorded_rows(&es, "order", 12)?,
            trades: recorded_rows(&es, "trade", 13)?,
            details: recorded_rows(&es, "position_detail", 15)?,
        };
        let selector = es
            .iter()
            .filter(|e| e["request_id"] == 16)
            .collect::<Vec<_>>();
        ensure!(
            matches!(selector.as_slice(),[filter,send,rest @ ..]
                if filter["kind"]=="commission_rate_filter"
                && filter["data"]==json!({"InstrumentID":self.symbol,"ExchangeID":self.contract()?.1})
                && send["kind"]=="commission_rate_submission" && send["data"]["return_code"]==0
                && rest.iter().all(|e| e["kind"]=="commission_rate")),
            "Missing exact rate request"
        );
        let observed = recorded_rows(&es, "commission_rate", 16)?;
        ensure!(
            matches!(observed.as_slice(),[r] if r==rate)
                && self.other_positions(&old.positions)?
                    == self.other_positions(&snap.positions)?
                && self.buckets(&old.positions)? == self.before
                && self.buckets(&snap.positions)? == self.before
                && unrelated_orders(&old.orders, |_| false)?
                    == unrelated_orders(&snap.orders, |_| false)?
                && unrelated_orders(&old.details, |_| false)?
                    == unrelated_orders(&snap.details, |_| false)?
                && commission_trade_map(&old.trades)? == commission_trade_map(&snap.trades)?
                && account_fee(&old, &day)? == account_fee(snap, &day)?,
            "Source or account facts changed"
        );
        let mut lots = [0_u64; 2];
        let mut seen = HashSet::new();
        for r in snap
            .details
            .iter()
            .filter(|r| r["InstrumentID"] == self.symbol)
        {
            let volume = r["Volume"].as_u64().context("Invalid detail quantity")?;
            if volume == 0 {
                continue;
            }
            ensure!(
                identity(r)
                    && r["TradingDay"] == day
                    && r["HedgeFlag"] == "1"
                    && r["InvestUnitID"] == ""
                    && r["InstrumentID"] == self.symbol
                    && r["ExchangeID"] == self.contract()?.1
                    && r["TradeID"].as_str().is_some_and(|v| !v.trim().is_empty())
                    && r["Direction"] == if self.side == "long" { "0" } else { "1" },
                "Invalid detail scope"
            );
            let date = r["OpenDate"]
                .as_str()
                .filter(|d| valid_day(d) && *d <= self.day.as_str())
                .context("Bad opening day")?;
            ensure!(
                seen.insert((date, r["TradeID"].as_str().unwrap().trim())),
                "Duplicate detail identity"
            );
            let bucket = usize::from(date != self.day);
            lots[bucket] = lots[bucket]
                .checked_add(volume)
                .context("Detail overflow")?;
        }
        ensure!(lots == self.before, "Uncovered position detail");
        ensure!(
            snap.orders.iter().all(terminal)
                && snap
                    .orders
                    .iter()
                    .chain(&snap.trades)
                    .all(|r| identity(r) && r["TradingDay"] == day && r["InvestUnitID"] == ""),
            "Working orders or unrelated scope"
        );
        if self.offset == "0" {
            ensure!(
                !snap
                    .orders
                    .iter()
                    .chain(&snap.trades)
                    .any(|r| r["InstrumentID"] == self.symbol),
                "Already traded or attempted this target"
            );
        }
        let cny = snap
            .accounts
            .iter()
            .find(|r| r["CurrencyID"] == "CNY")
            .context("Missing CNY")?;
        for k in ["FrozenMargin", "FrozenCash", "FrozenCommission"] {
            ensure!(
                cny[k]
                    .as_str()
                    .context("Missing account freeze")?
                    .parse::<f64>()?
                    == 0.0,
                "Account freeze"
            );
        }
        let available = cny["Available"]
            .as_str()
            .context("Missing available funds")?
            .parse::<f64>()?;
        ensure!(
            (self.min_available_cny..f64::MAX).contains(&available),
            "Insufficient available balance"
        );
        Ok(())
    }
}

fn check_order<'a>(
    session: &Value,
    plan: &Plan,
    previous: &Snapshot,
    snap: &'a Snapshot,
    reference: &str,
    limit: f64,
) -> Result<(&'a Value, Vec<Value>)> {
    let (symbol, exchange) = plan.contract()?;
    let own = |r: &Value| {
        identity(r)
            && symbol_ref(r, symbol, reference)
            && r["ExchangeID"] == exchange
            && r["TradingDay"] == plan.day
            && r["InvestUnitID"] == ""
            && r["FrontID"] == session["FrontID"]
            && r["SessionID"] == session["SessionID"]
    };
    let selected = snap.orders.iter().filter(|r| own(r)).collect::<Vec<_>>();
    let [row] = selected.as_slice() else {
        bail!("Unknown or ambiguous submission")
    };
    ensure!(
        unrelated_orders(&previous.orders, |_| false)? == unrelated_orders(&snap.orders, own)?
            && !previous.orders.iter().any(own)
            && row["Direction"] == plan.direction()
            && row["CombOffsetFlag"] == plan.offset
            && row["CombHedgeFlag"] == "1"
            && row["VolumeTotalOriginal"] == plan.quantity
            && price(row, "LimitPrice")? == limit
            && row["OrderPriceType"] == "2"
            && row["TimeCondition"] == "3"
            && (row["OrderSubmitStatus"] == "3"
                || (row["OrderStatus"] == "0" && row["OrderSubmitStatus"] == "0")),
        "Unexpected order terms or activity"
    );
    let sys = row["OrderSysID"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Missing system ID")?;
    let old = commission_trade_map(&previous.trades)?;
    let new = commission_trade_map(&snap.trades)?;
    ensure!(
        old.iter().all(|(k, v)| new.get(k) == Some(v)),
        "Trade history changed"
    );
    let mut fills = vec![];
    let mut filled = 0_u64;
    for (key, r) in new {
        if old.contains_key(&key) {
            continue;
        }
        ensure!(
            identity(r)
                && symbol_ref(r, symbol, reference)
                && r["ExchangeID"] == exchange
                && r["TradingDay"] == plan.day
                && r["InvestUnitID"] == ""
                && r["HedgeFlag"] == "1"
                && r["OrderSysID"].as_str().map(str::trim) == Some(sys)
                && r["Direction"] == plan.direction()
                && r["OffsetFlag"] == plan.offset,
            "Unexpected fill scope"
        );
        let volume = r["Volume"]
            .as_u64()
            .filter(|v| (1..=2).contains(v))
            .context("Invalid fill volume")?;
        let execution = price(r, "Price")?;
        ensure!(
            if plan.direction() == "0" {
                execution <= limit
            } else {
                execution >= limit
            },
            "Trade price conflicts with limit"
        );
        filled += volume;
        fills.push(json!({"quantity":volume,"price":r["Price"],"offset":r["OffsetFlag"]}));
    }
    ensure!(
        filled <= plan.quantity
            && row["VolumeTraded"] == filled
            && row["VolumeTotal"] == plan.quantity - filled,
        "Quantity reconciliation failed"
    );
    Ok((row, fills))
}

pub(in crate::one_lot) fn target_symbol(sdk: &Sdk) -> Result<&'static str> {
    let plan: Plan = serde_json::from_str(&env::var("CTP_CAPTURE_M3_SAMPLE")?)?;
    plan.validate()?;
    let summary: Value = serde_json::from_slice(&fs::read(plan.baseline.join("summary.json"))?)?;
    ensure!(
        summary["md_library_sha256"] == sdk.md_sha256
            && summary["trader_library_sha256"] == sdk.trader_sha256
            && ["md_api_version", "trader_api_version"]
                .iter()
                .all(|key| summary[*key]
                    .as_str()
                    .is_some_and(|v| v.starts_with("v6.7.13"))),
        "Baseline SDK mismatch"
    );
    Ok(plan.contract()?.0)
}

pub(in crate::one_lot) fn run(test: &mut Test<'_>) -> Result<()> {
    let plan: Plan = serde_json::from_str(&env::var("CTP_CAPTURE_M3_SAMPLE")?)?;
    plan.validate()?;
    (test.symbol, test.exchange) = plan.contract()?;
    ensure!(
        test.session["TradingDay"] == plan.day && identity(&test.session),
        "Wrong login or day"
    );
    let multiplier = prepare_contract_for(test, plan.quantity)?;
    let rate = rates(test, 46)?;
    let (before, epoch) = stable_snapshot(test, 100, false)?;
    plan.baseline(&before, &rate)?;
    for r in &before.orders {
        test.next_ref = test.next_ref.max(
            r["OrderRef"]
                .as_str()
                .context("Missing ref")?
                .trim()
                .parse()?,
        );
    }
    ensure!(
        test.md.subscribe_market_data(&[test.symbol]) == 0,
        "Subscription failed"
    );
    let quote = fresh_normal_quote(test)?;
    let limit = price(
        &quote,
        if plan.direction() == "0" {
            "AskPrice1"
        } else {
            "BidPrice1"
        },
    )?;
    ensure!(
        (plan.price_floor..=plan.price_ceiling).contains(&limit)
            && limit >= price(&quote, "LowerLimitPrice")?
            && limit <= price(&quote, "UpperLimitPrice")?
            && test.collector.can_publish_execution(epoch),
        "Price or activity changed"
    );
    test.collector
        .record(&json!({"kind":"m3_sample_intent","data":{
        "source_sha256":plan.events_sha256, "side":plan.side, "before":plan.before,
        "price_floor":plan.price_floor,"price_ceiling":plan.price_ceiling}}))?;
    ensure!(
        test.collector.can_publish_execution(epoch),
        "Activity before command"
    );
    let reference = test.submit_quantity(
        200,
        plan.direction().as_bytes()[0] as i8,
        plan.offset.as_bytes()[0] as i8,
        limit,
        plan.quantity as i32,
    )?;
    let (mut after, mut cut) = stable_snapshot(test, 202, true)?;
    let (working, _) = check_order(&test.session, &plan, &before, &after, &reference, limit)?;
    let system = working["OrderSysID"].clone();
    let first_trades = after.trades.clone();
    let canceled = !terminal(working);
    if canceled {
        ensure!(
            matches!(working["OrderStatus"].as_str(), Some("1" | "3"))
                && working["VolumeTotal"].as_u64().is_some_and(|q| q > 0)
                && test.collector.can_publish_execution(cut),
            "Unknown working state"
        );
        test.cancel(201, &reference, Some(working))?;
        (after, cut) = stable_snapshot(test, 207, true)?;
    }
    let (order, fills) = check_order(&test.session, &plan, &before, &after, &reference, limit)?;
    let final_trades = commission_trade_map(&after.trades)?;
    ensure!(
        order["OrderSysID"] == system
            && commission_trade_map(&first_trades)?
                .iter()
                .all(|(k, v)| final_trades.get(k) == Some(v))
            && plan.other_positions(&before.positions)?
                == plan.other_positions(&after.positions)?,
        "Working order or non-target facts changed"
    );
    let filled = order["VolumeTraded"]
        .as_u64()
        .context("Missing traded quantity")?;
    ensure!(
        (order["OrderStatus"] == "0" && filled == plan.quantity)
            || (canceled && order["OrderStatus"] == "5" && filled < plan.quantity),
        "Unresolved order"
    );
    let buckets = plan.buckets(&after.positions)?;
    plan.check_change(buckets, filled)?;
    mixed_cut(test, &before, "before", plan.before, &[])?;
    mixed_cut(test, &after, "after", buckets, &fills)?;
    let last = rates(test, 48)?;
    ensure!(
        test.collector.can_publish_execution(cut),
        "Activity after terminal cut"
    );
    test.collector
        .record(&json!({"kind":"m3_sample_result","data":{
        "exchange":test.exchange,"instrument":test.symbol,"trading_day":plan.day,"side":plan.side,
        "quantity":plan.quantity,"filled":filled,"offset":plan.offset,"multiplier":multiplier,
        "rate_unchanged":rate==last,"source_sha256":plan.events_sha256,
        "cancel_requested":canceled,"settlement_verified":false}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(symbol: &str) -> Plan {
        Plan {
            day: "20261216".into(),
            symbol: symbol.into(),
            side: "short".into(),
            offset: "0".into(),
            quantity: 2,
            before: [0, 2],
            min_available_cny: 1000.,
            price_floor: 10.,
            price_ceiling: 10000.,
            baseline: PathBuf::new(),
            events_sha256: "a".repeat(64),
        }
    }
    #[test]
    fn sample_requires_matching_snapshot_hash_cash_and_rate() -> Result<()> {
        let mut p = sample("sc2701");
        p.before = [0, 0];
        p.baseline =
            env::temp_dir().join(format!("m3-baseline-{}-{}", std::process::id(), now_ns()));
        fs::create_dir(&p.baseline)?;
        let account = json!({"account_alias":"A","identity_evidence":{
            "broker":"MATCH","subject_vs_login_user":"MATCH"},"TradingDay":p.day,
            "CurrencyID":"CNY","Commission":"1","FrozenMargin":"0","FrozenCash":"0",
            "FrozenCommission":"0","Available":"1200"});
        let rate = json!({"InstrumentID":"sc2701","OpenRatioByVolume":"20"});
        let row = |kind: &str, id: i32, data: Value| {
            json!({"kind":kind,"domain":"Trader",
            "request_id":id,"data":data,"is_last":true,"connection":"primary","error_id":0})
        };
        let events = [
            row("login", 1, account.clone()),
            row("account", 10, account.clone()),
            row("position", 11, Value::Null),
            row("order", 12, Value::Null),
            row("trade", 13, Value::Null),
            row("position_detail", 15, Value::Null),
            row(
                "commission_rate_filter",
                16,
                json!({"InstrumentID":"sc2701","ExchangeID":"INE"}),
            ),
            row("commission_rate_submission", 16, json!({"return_code":0})),
            row("commission_rate", 16, rate.clone()),
        ];
        let raw = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(p.baseline.join("events.jsonl"), &raw)?;
        fs::write(
            p.baseline.join("summary.json"),
            json!({"environment":"simnow","sdk_version":"6.7.13",
            "binding_revision":REVISION,"mode":"--read-only","status":"PASS","query_only":true,
            "orders_submitted":0,"settlement_confirmed":false,"event_count":events.len()})
            .to_string(),
        )?;
        let mut snap = Snapshot {
            positions: vec![],
            accounts: vec![account],
            orders: vec![],
            trades: vec![],
            details: vec![],
        };
        assert!(p.baseline(&snap, &rate).is_err());
        p.events_sha256 = format!("{:x}", Sha256::digest(raw.as_bytes()));
        p.baseline(&snap, &rate)?;
        assert!(p.baseline(&snap, &Value::Null).is_err());
        snap.accounts[0]["FrozenCash"] = json!("1");
        assert!(p.baseline(&snap, &rate).is_err());
        snap.accounts[0]["FrozenCash"] = json!("0");
        snap.accounts[0]["Available"] = json!("999");
        assert!(p.baseline(&snap, &rate).is_err());
        fs::remove_file(p.baseline.join("events.jsonl"))?;
        fs::remove_file(p.baseline.join("summary.json"))?;
        fs::remove_dir(p.baseline)?;
        Ok(())
    }

    #[test]
    fn malformed_plan_never_admits_a_command() {
        let mut p = sample("sc2701");
        for qty in [0, 3, u64::MAX] {
            p.quantity = qty;
            assert!(p.validate().is_err());
        }
        p.quantity = 1;
        p.min_available_cny = 0.;
        assert!(p.validate().is_err());
        p.min_available_cny = 1000.;
        p.price_floor = p.price_ceiling + 1.;
        assert!(p.validate().is_err());
        p.price_floor = 1.;
        p.events_sha256.clear();
        assert!(p.validate().is_err());
    }

    #[test]
    fn six_market_offsets_preserve_physical_buckets() -> Result<()> {
        assert!(sample("m2701").validate().is_err());
        for symbol in ["rb2701", "sc2701", "m2705", "MA701", "IF2701", "ps2701"] {
            for side in ["long", "short"] {
                let mut p = sample(symbol);
                p.side = side.into();
                p.validate()?;
                let direction = p.direction();
                assert_eq!(direction, if side == "short" { "1" } else { "0" });
                p.check_change([1, 2], 1)?;
                p.check_change([2, 2], 2)?;
                p.before = [2, 2];
                assert!(p.validate().is_err());
                let market = p.contract()?.1;
                let dated = matches!(market, "SHFE" | "INE");
                let row = |date, qty, td| {
                    json!({"account_alias":"A","identity_evidence":{
                    "broker":"MATCH","subject_vs_login_user":"MATCH"},"InstrumentID":symbol,
                    "ExchangeID":market,"PosiDirection":if side=="long" {"2"} else {"3"},
                    "PositionDate":date,"TradingDay":"20261216","Position":qty,"TodayPosition":td,
                    "InvestUnitID":"","LongFrozen":0,"ShortFrozen":0,"CombPosition":0,"TasPosition":0,"HedgeFlag":"1"})
                };
                let mut rows = if dated {
                    vec![row("1", 2, 2), row("2", 2, 0)]
                } else {
                    vec![row("1", 4, 2)]
                };
                assert_eq!(p.buckets(&rows)?, [2, 2]);
                rows[0]["LongFrozen"] = json!(1);
                assert!(p.buckets(&rows).is_err());
                for offset in ["1", "3", "4"] {
                    p.offset = offset.into();
                    assert_ne!(p.direction(), direction);
                    assert_eq!(p.validate().is_ok(), dated == (offset != "1"));
                    if p.validate().is_ok() {
                        assert_eq!(p.check_change([2, 0], 2).is_ok(), offset != "3");
                        assert_eq!(p.check_change([0, 2], 2).is_ok(), offset != "4");
                        assert_eq!(p.check_change([1, 1], 2).is_ok(), !dated);
                        assert!(p.check_change([1, 2], 2).is_err());
                    }
                }
                p.before = [0, 1];
                assert!(p.validate().is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn partial_short_close_requires_one_order_and_every_trade() -> Result<()> {
        let mut p = sample("sc2701");
        p.offset = "4".into();
        let session = json!({"FrontID":1,"SessionID":2});
        let before = Snapshot {
            positions: vec![],
            accounts: vec![],
            trades: vec![],
            orders: vec![],
            details: vec![],
        };
        let order = json!({"account_alias":"A","identity_evidence":{"broker":"MATCH","subject_vs_login_user":"MATCH"},
            "FrontID":1,"SessionID":2,"InstrumentID":"sc2701","ExchangeID":"INE","InvestUnitID":"",
            "OrderRef":"3","OrderSysID":"SYS","TradingDay":"20261216","Direction":"0",
            "OrderStatus":"1","OrderSubmitStatus":"3","VolumeTotalOriginal":2,"VolumeTraded":1,
            "VolumeTotal":1,"CombOffsetFlag":"4","CombHedgeFlag":"1","OrderPriceType":"2",
            "TimeCondition":"3","LimitPrice":"100"});
        let mut trade = order.clone();
        trade["TradeID"] = json!("T1");
        trade["Volume"] = json!(1);
        trade["Price"] = json!("99");
        trade["OffsetFlag"] = json!("4");
        trade["HedgeFlag"] = json!("1");
        let mut after = Snapshot {
            positions: vec![],
            accounts: vec![],
            trades: vec![trade.clone()],
            orders: vec![order],
            details: vec![],
        };
        let verify = |snap: &Snapshot| {
            check_order(&session, &p, &before, snap, "3", 100.).map(|(_, v)| v.len())
        };
        assert_eq!(verify(&after)?, 1);
        after.orders[0]["OrderStatus"] = json!("5");
        assert_eq!(verify(&after)?, 1);
        after.orders[0]["OrderStatus"] = json!("0");
        after.orders[0]["OrderSubmitStatus"] = json!("0");
        after.orders[0]["VolumeTraded"] = json!(2);
        after.orders[0]["VolumeTotal"] = json!(0);
        assert!(verify(&after).is_err());
        after.trades.push(trade);
        assert!(verify(&after).is_err());
        after.trades[1]["TradeID"] = json!("T2");
        assert_eq!(verify(&after)?, 2);
        after.trades[1]["OrderSysID"] = json!("other");
        assert!(verify(&after).is_err());
        after.trades[1]["OrderSysID"] = json!("SYS");
        after.orders[0]["SessionID"] = json!(3);
        assert!(verify(&after).is_err());
        Ok(())
    }
}
