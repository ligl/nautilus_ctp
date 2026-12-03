//! Replay a TTS carry whose explicit native close request is reported as generic close.
use super::*;

const TTS_SYMBOL: &str = "rb2701";

struct Carry {
    opening: Vec<Value>,
    open_order: Value,
    open_trade: Value,
    working: Value,
    canceled: Value,
    close_order: Value,
    close_trade: Value,
    opening_day: String,
    closing_day: String,
    today: Phase,
    carried: Phase,
    released: Phase,
    flat: Phase,
}

fn capture(path: &str, mode: &str, orders: u64) -> Result<Vec<Value>> {
    let events = crate::read_only::strategy_bridge::rows(path)?;
    let summary: Value = serde_json::from_slice(&fs::read(Path::new(path).join("summary.json"))?)?;
    ensure!(
        summary["environment"] == "tts-7x24"
            && summary["mode"] == mode
            && summary["orders_submitted"] == orders
            && summary["event_count"] == events.len(),
        "Capture is outside the original TTS carry experiment"
    );
    Ok(events)
}

fn request(events: &[Value], kind: &str, id: i32) -> Result<Value> {
    let matches: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == kind && event["request_id"] == id)
        .collect();
    let [event] = matches.as_slice() else {
        anyhow::bail!("Capture lacks a unique {kind} request {id}");
    };
    Ok((*event).clone())
}

fn flat_orders(events: &[Value], request: i32) -> Result<()> {
    ensure!(
        query(events, "order", request)?
            .iter()
            .all(|event| matches!(event["data"]["OrderStatus"].as_str(), Some("0" | "5"))),
        "Active or unknown order in carry snapshot"
    );
    Ok(())
}

impl Carry {
    fn load(opening: &str, closing: &str) -> Result<Self> {
        let mut opening = capture(opening, "--rollover-open", 1)?;
        let closing = capture(closing, "--rollover-resume", 2)?;
        let [open_req, working_req, close_req] = [
            request(&opening, "test_insert", 50)?,
            request(&closing, "test_insert", 70)?,
            request(&closing, "test_insert", 100)?,
        ];
        for (event, offset, direction) in [
            (&open_req, "0", "0"),
            (&working_req, "4", "1"),
            (&close_req, "4", "1"),
        ] {
            let raw = &event["data"];
            ensure!(
                raw["InstrumentID"] == TTS_SYMBOL
                    && raw["ExchangeID"] == "SHFE"
                    && raw["CombOffsetFlag"] == offset
                    && raw["Direction"] == direction
                    && raw["VolumeTotalOriginal"] == 1,
                "Unexpected original CTP request"
            );
        }
        let opening_day = text(&open_req["data"], "TradingDay")?.to_owned();
        let closing_day = text(&close_req["data"], "TradingDay")?.to_owned();
        let open_ref = text(&open_req["data"], "OrderRef")?;
        let working_ref = text(&working_req["data"], "OrderRef")?;
        let close_ref = text(&close_req["data"], "OrderRef")?;
        ensure!(
            closing_day > opening_day
                && working_ref != close_ref
                && working_req["data"]["TradingDay"] == closing_day,
            "Missing genuine Trader day or order identity change"
        );

        let open_order = row(&opening, "order", 62, open_ref)?;
        let open_trade = row(&opening, "trade", 63, open_ref)?;
        let canceled = row(&closing, "order", 162, working_ref)?;
        let close_order = row(&closing, "order", 172, close_ref)?;
        let close_trade = row(&closing, "trade", 173, close_ref)?;
        let cancel = request(&closing, "test_cancel", 71)?;
        let working_rows: Vec<_> = closing
            .iter()
            .filter(|e| {
                e["kind"] == "order_update"
                    && e["data"]["OrderRef"] == working_ref
                    && e["data"]["OrderStatus"] == "3"
            })
            .collect();
        let [working] = working_rows.as_slice() else {
            anyhow::bail!("Missing initial accepted passive order");
        };
        for (request, response) in [
            (&open_req, &open_order),
            (&working_req, &canceled),
            (&close_req, &close_order),
        ] {
            ensure!(
                [
                    "TradingDay",
                    "FrontID",
                    "SessionID",
                    "OrderRef",
                    "InstrumentID",
                    "ExchangeID",
                    "VolumeTotalOriginal"
                ]
                .iter()
                .all(|key| request["data"][*key] == response["data"][*key]),
                "Native request and order response have different identities"
            );
        }
        ensure!(
            open_order["data"]["OrderStatus"] == "0"
                && open_trade["data"]["OffsetFlag"] == "0"
                && open_trade["data"]["TradingDay"] == opening_day
                && working["data"]["OrderSysID"] == canceled["data"]["OrderSysID"]
                && cancel["data"]["OrderSysID"] == canceled["data"]["OrderSysID"]
                && cancel["data"]["FrontID"] == canceled["data"]["FrontID"]
                && cancel["data"]["SessionID"] == canceled["data"]["SessionID"]
                && working["data"]["CombOffsetFlag"] == "1"
                && canceled["data"]["CombOffsetFlag"] == "1"
                && canceled["data"]["OrderStatus"] == "5"
                && canceled["data"]["VolumeTraded"] == 0
                && close_order["data"]["OrderStatus"] == "0"
                && close_order["data"]["CombOffsetFlag"] == "1"
                && close_trade["data"]["OffsetFlag"] == "1"
                && close_trade["data"]["Volume"] == 1
                && close_trade["data"]["OrderSysID"] == close_order["data"]["OrderSysID"]
                && close_trade["data"]["TradingDay"] == closing_day
                && close_trade["data"]["Direction"] == "1",
            "A generic close report cannot be linked to the original explicit request"
        );
        for id in [132, 162, 172] {
            flat_orders(&closing, id)?;
        }
        for id in [133, 163] {
            ensure!(
                query(&closing, "trade", id)?.is_empty(),
                "Another trade changed carry inventory"
            );
        }
        ensure!(
            query(&closing, "trade", 173)?.len() == 1,
            "Carry closing trade was not isolated"
        );
        for id in [61, 131, 161] {
            let input = if id == 61 { &opening } else { &closing };
            let held = detail(input, id)?;
            ensure!(
                held["TradeID"] == open_trade["data"]["TradeID"]
                    && held["OpenDate"] == opening_day
                    && held["InstrumentID"] == TTS_SYMBOL
                    && held["ExchangeID"] == "SHFE"
                    && held["Direction"] == "0"
                    && held["HedgeFlag"] == "1"
                    && held["Volume"] == 1
                    && held["CloseVolume"] == 0,
                "Missing exact original one-lot carry detail"
            );
        }
        ensure!(
            query(&closing, "position_detail", 171)?
                .iter()
                .all(|event| event["data"]["Volume"] == 0),
            "Nonzero detail after closed TTS capture"
        );
        let today = Phase::capture_symbol(&opening, 60, &opening_day, TTS_SYMBOL)?;
        let carried = Phase::capture_symbol(&closing, 130, &closing_day, TTS_SYMBOL)?;
        let released = Phase::capture_symbol(&closing, 160, &closing_day, TTS_SYMBOL)?;
        let flat = Phase::capture_symbol(&closing, 170, &closing_day, TTS_SYMBOL)?;
        ensure!(
            (
                today.total,
                today.today,
                carried.total,
                carried.yesterday,
                carried.frozen_yesterday,
                released.total,
                released.yesterday,
                released.frozen_yesterday,
                flat.total
            ) == (1, 1, 1, 1, 0, 1, 1, 0, 0),
            "An unproven inventory bucket prevents inferring CloseYesterday from Close"
        );
        // The original TTS fixture asked for metadata under request 45.
        // Normalize only that request number to the shared replay client's metadata slot.
        for event in &mut opening {
            if event["kind"] == "instrument" && event["request_id"] == 45 {
                event["request_id"] = json!(14);
            }
        }
        Ok(Self {
            opening,
            open_order,
            open_trade,
            working: (*working).clone(),
            canceled,
            close_order,
            close_trade,
            opening_day,
            closing_day,
            today,
            carried,
            released,
            flat,
        })
    }
}

pub(crate) async fn worker(opening: &str, closing: &str, stage: &str, work: &Path) -> Result<()> {
    ensure!(
        matches!(stage, "opening" | "rollover"),
        "Invalid TTS replay stage"
    );
    let carry = Carry::load(opening, closing)?;
    let mut account_snapshot = one(&carry.opening, "account", 44)?.clone();
    account_snapshot["data"]["Balance"] = account_snapshot["data"]["Available"].clone();
    let mut replay =
        Replay::with_risk_account(carry.opening.clone(), TTS_SYMBOL, &account_snapshot, true)?;
    let instrument = replay.instrument.id;
    let account = replay.account.account_id;
    let precision = replay.instrument.price_precision;
    let time = received(&carry.open_trade)?;
    let client = ClientId::from("CTP-PROBE-TRADER");
    let mut mass = ExecutionMassStatus::new(client, account, instrument.venue, time, None);
    if stage == "rollover" {
        let now = received(&carry.working)?;
        mass.add_position_reports(vec![PositionStatusReport::new(
            account,
            instrument,
            PositionSide::Long,
            Quantity::from(1),
            now,
            now,
            None,
            Some(POS.into()),
            Some(decimal(&carry.open_trade["data"], "Price")?),
        )]);
    }
    replay.execution_mass = Some(Ok(mass));
    let (mut node, link) = build_node_with_database(
        replay,
        "TTS-Rollover",
        Some(crate::file_cache::FileFactory::new(work.join("core.json"))),
    )?;
    let seen = Rc::new(RefCell::new(Vec::new()));
    node.add_strategy(AvailabilityObserver {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("RolloverObserver-001".into()),
            ..Default::default()
        }),
        instrument,
        account,
        observed: seen.clone(),
    })?;
    node.start().await?;
    let result = (|| -> Result<Value> {
        let engine = Exec {
            node: &node,
            client,
            id: instrument,
            account,
            precision,
        };
        if stage == "opening" {
            let order = engine.accept(&carry.open_order, "TTS-OPEN", OrderSide::Buy)?;
            engine.fill(&order, &carry.open_order["data"], &carry.open_trade)?;
            engine.check(
                &carry.today,
                "TTS-OPEN",
                OrderStatus::Filled,
                &[&carry.open_trade["data"]],
            )?;
            engine.publish_availability(&carry.today, "opening", &carry.opening_day, time);
        } else {
            engine.check(
                &carry.carried,
                "TTS-OPEN",
                OrderStatus::Filled,
                &[&carry.open_trade["data"]],
            )?;
            engine.publish_availability(
                &carry.carried,
                "carried",
                &carry.closing_day,
                received(&carry.working)?,
            );
            let working =
                engine.accept_report(&carry.working, "TTS-PASSIVE", OrderSide::Sell, "1")?;
            engine.cancel(&working, &carry.canceled)?;
            engine.check(
                &carry.released,
                "TTS-PASSIVE",
                OrderStatus::Canceled,
                &[&carry.open_trade["data"]],
            )?;
            engine.publish_availability(
                &carry.released,
                "canceled",
                &carry.closing_day,
                received(&carry.canceled)?,
            );
            let close =
                engine.accept_report(&carry.close_order, "TTS-CLOSE", OrderSide::Sell, "1")?;
            ensure!(
                matches!(close.tags().as_deref(), Some([tag]) if tag.as_str()=="ctp.offset=CLOSE_YESTERDAY"),
                "Request intent was not carried on the Nautilus order"
            );
            engine.fill(&close, &carry.close_order["data"], &carry.close_trade)?;
            engine.check(
                &carry.flat,
                "TTS-CLOSE",
                OrderStatus::Filled,
                &[&carry.open_trade["data"], &carry.close_trade["data"]],
            )?;
            engine.publish_availability(
                &carry.flat,
                "closed",
                &carry.closing_day,
                received(&carry.close_trade)?,
            );
        }
        let count = if stage == "opening" { 1 } else { 3 };
        ensure!(
            seen.borrow().len() == count,
            "Strategy did not consume the native carry snapshots"
        );
        Ok(
            json!({"pid":std::process::id(),"strategy_seen":*seen.borrow(),
            "trade_intent":{"requested":"4","reported":"1","resolution":"CLOSE_YESTERDAY",
            "opening_trade":carry.open_trade["data"]["TradeID"],"closing_trade":carry.close_trade["data"]["TradeID"]},
            "passive_freeze_observed":false}),
        )
    })();
    node.stop().await?;
    node.dispose();
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Passive replay attempted an outbound order"
    );
    fs::write(
        work.join(format!("{stage}.json")),
        serde_json::to_vec_pretty(&result?)?,
    )?;
    Ok(())
}

pub(crate) fn run(opening: &str, closing: &str, output: &Path) -> Result<()> {
    let work = crate::read_only::execution::race::fill::journal::run_directory(
        output,
        "tts-rollover-046",
    )?;
    let mut results = Vec::new();
    let exe = std::env::current_exe()?;
    for stage in ["opening", "rollover"] {
        let log = fs::File::create(work.join(format!("{stage}.log")))?;
        let success = Command::new(&exe)
            .args(["--tts-rollover-worker", opening, closing, stage])
            .arg(&work)
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .status()?
            .success();
        ensure!(
            success,
            "TTS carry stage {stage} failed. See {}",
            work.display()
        );
        results.push(serde_json::from_slice::<Value>(&fs::read(
            work.join(format!("{stage}.json")),
        )?)?);
    }
    let original = &results[0]["strategy_seen"][0]["core_position"];
    let seen = results[1]["strategy_seen"]
        .as_array()
        .context("Missing next day observations")?;
    ensure!(
        results[0]["pid"] != results[1]["pid"]
            && seen[0]["core_position"] == *original
            && seen[0]["venue_snapshot"]["inventory"]["available_yesterday"] == 1
            && seen[2]["venue_snapshot"]["inventory"]["position_lots"] == 0,
        "TTS carry failed the strategy consumer cross-day comparison"
    );
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({"case":"CTP-TTS-ROLLOVER-046","assertions":"PASS",
        "work":work,"opening":results[0],"rollover":results[1],"new_orders_sent":0}))?,
    )?;
    Ok(())
}
