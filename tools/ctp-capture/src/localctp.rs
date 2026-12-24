//! Native LocalCTP rollover using its offline backtest clock and an isolated scratch database.
use super::*;
#[path = "localctp_account.rs"]
mod account;
#[path = "localctp_flatten.rs"]
mod flatten;
#[path = "localctp_multi_rollover.rs"]
mod multi_rollover;

const SYMBOL: &str = "rb2510";
const EXCHANGE: &str = "SHFE";
const BROKER: &str = "9999";
const USER: &str = "rollover";
const FIRST: &str = "20250408";
const NEXT: &str = "20250409";
const CONFIG: &str = "running_mode=1\nbacktest_startdate=20250408\nexit_after_settlement=0\nsettlement_time=17:00:00\n";

struct Probe {
    trader: TraderConnection,
    collector: Collector,
    session: Value,
}
struct Snapshot {
    position: Vec<Value>,
    detail: Vec<Value>,
    orders: Vec<Value>,
    trades: Vec<Value>,
    account: Vec<Value>,
}

impl Probe {
    fn connect(library: &Path) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1024);
        let failed = Arc::new(AtomicBool::new(false));
        let execution_ingress = Arc::new(AtomicU64::new(0));
        let api = TraderApiBuilder::new()
            .with_dynlib(library)
            .flow_path("./flow/")
            .production_mode(false)
            .build()
            .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "Local Trader creation returned null"
        );
        let raw = Box::into_raw(Box::new(TraderCallbacks(Sink {
            domain: "Trader",
            connection: "primary",
            tx,
            failed: failed.clone(),
            execution_ingress: Some(execution_ingress.clone()),
            expected_identity: Some(Arc::new((BROKER.to_owned(), USER.to_owned()))),
        })) as Box<dyn TraderSpi>);
        api.register_spi(raw);
        let trader = TraderConnection {
            api,
            _callbacks: unsafe { Box::from_raw(raw) },
        };
        let mut this = Self {
            trader,
            collector: Collector {
                rx,
                failed,
                log: BufWriter::new(
                    fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open("events.jsonl")?,
                ),
                events: 0,
                execution_ingress,
                bridge: false,
                observed_rejection: None,
                read_only_restart: false,
            },
            session: Value::Null,
        };
        subscribe_quick(&this.trader.api);
        this.trader.api.init();
        this.collector
            .wait("local init", |e| e["kind"] == "front_connected")?;
        this.login(FIRST, 1)?;
        Ok(this)
    }

    fn login(&mut self, expected_day: &str, login_id: i32) -> Result<()> {
        let mut auth = CThostFtdcReqAuthenticateField::default();
        put(&mut auth.BrokerID, BROKER, "BrokerID")?;
        put(&mut auth.UserID, USER, "UserID")?;
        ensure!(
            self.trader.api.req_authenticate(&mut auth, login_id + 1) == 0,
            "Local authentication request failed"
        );
        self.collector.wait("local authentication", |e| {
            e["kind"] == "authenticate" && e["request_id"] == login_id + 1 && e["is_last"] == true
        })?;
        let mut login = CThostFtdcReqUserLoginField::default();
        put(&mut login.BrokerID, BROKER, "BrokerID")?;
        put(&mut login.UserID, USER, "UserID")?;
        ensure!(
            self.trader.api.req_user_login(&mut login, login_id) == 0,
            "Local login request failed"
        );
        let mut session = Value::Null;
        self.collector.wait("local login", |e| {
            if login_completed(e, "Trader", login_id) {
                session = e["data"].clone();
                return true;
            }
            false
        })?;
        ensure!(
            session["TradingDay"] == expected_day,
            "Local backtest date did not take effect"
        );
        self.session = session;
        Ok(())
    }

    fn rows(&mut self, kind: &str, id: i32, code: i32) -> Result<Vec<Value>> {
        ensure!(code == 0, "{kind} SDK request failed with {code}");
        let mut rows = Vec::new();
        self.collector.wait(kind, |e| {
            if e["kind"] != kind || e["request_id"] != id {
                return false;
            }
            if !e["data"].is_null() {
                rows.push(e["data"].clone());
            }
            e["is_last"] == true
        })?;
        Ok(rows)
    }

    fn feed(&mut self, day: &str, time: &str, volume: i32) -> Result<()> {
        self.feed_instrument(SYMBOL, day, time, volume)
    }

    fn feed_instrument(&mut self, symbol: &str, day: &str, time: &str, volume: i32) -> Result<()> {
        self.feed_book(
            symbol,
            day,
            time,
            volume,
            (2999.0, 3000.0),
            "quote_snapshot",
        )
    }

    fn feed_book(
        &mut self,
        symbol: &str,
        day: &str,
        time: &str,
        volume: i32,
        prices: (f64, f64),
        kind: &str,
    ) -> Result<()> {
        self.feed_book_with_depth(symbol, day, time, volume, (prices, (4, 4)), kind)
    }

    fn feed_book_with_depth(
        &mut self,
        symbol: &str,
        day: &str,
        time: &str,
        volume: i32,
        book: ((f64, f64), (i32, i32)),
        kind: &str,
    ) -> Result<()> {
        let mut q = CThostFtdcInputQuoteField::default();
        // These are the LocalCTP-only snapshot mappings for ReqQuoteInsert.
        for (field, value) in [
            (&mut q.BrokerID[..], day),
            (&mut q.InvestorID[..], day),
            (&mut q.ExchangeID[..], EXCHANGE),
            (&mut q.InstrumentID[..], symbol),
            (&mut q.ClientID[..], time),
            (&mut q.UserID[..], "3000"),
            (&mut q.ForQuoteSysID[..], "3000"),
            (&mut q.QuoteRef[..], "3000"),
            (&mut q.BidOrderRef[..], "3500"),
            (&mut q.AskOrderRef[..], "2500"),
            (&mut q.BusinessUnit[..], "100000"),
        ] {
            put(field, value, "LocalCTP replay field")?;
        }
        let ((bid, ask), (bid_size, ask_size)) = book;
        q.BidPrice = bid;
        q.AskPrice = ask;
        q.BidVolume = bid_size;
        q.AskVolume = ask_size;
        ensure!(
            self.trader.api.req_quote_insert(&mut q, volume) == 0,
            "Local snapshot input failed"
        );
        self.collector.record(&json!({"domain":"MD","kind":kind,"received_ns":now_ns().to_string(),
            "data":{"InstrumentID":symbol,"ExchangeID":EXCHANGE,"TradingDay":day,"ActionDay":day,
                "UpdateTime":time,"UpdateMillisec":0,"BidPrice1":bid.to_string(),"AskPrice1":ask.to_string(),"BidVolume1":bid_size,"AskVolume1":ask_size,
                "LastPrice":"3000","Volume":volume,"Turnover":"0","UpperLimitPrice":"3500","LowerLimitPrice":"2500"}}))
    }

    fn snapshot(&mut self, base: i32) -> Result<Snapshot> {
        macro_rules! query {
            ($kind:literal, $id:expr, $ty:ident, $method:ident) => {{
                let mut req = $ty::default();
                put(&mut req.BrokerID, BROKER, "BrokerID")?;
                put(&mut req.InvestorID, USER, "InvestorID")?;
                let code = self.trader.api.$method(&mut req, $id);
                self.rows($kind, $id, code)?
            }};
        }
        Ok(Snapshot {
            position: query!(
                "position",
                base,
                CThostFtdcQryInvestorPositionField,
                req_qry_investor_position
            ),
            detail: query!(
                "position_detail",
                base + 1,
                CThostFtdcQryInvestorPositionDetailField,
                req_qry_investor_position_detail
            ),
            orders: query!("order", base + 2, CThostFtdcQryOrderField, req_qry_order),
            trades: query!("trade", base + 3, CThostFtdcQryTradeField, req_qry_trade),
            account: query!(
                "account",
                base + 4,
                CThostFtdcQryTradingAccountField,
                req_qry_trading_account
            ),
        })
    }

    fn insert(&mut self, id: i32, direction: u8, offset: u8, limit: f64) -> Result<()> {
        self.insert_quantity(id, direction, offset, limit, 1)
    }

    fn insert_quantity(
        &mut self,
        id: i32,
        direction: u8,
        offset: u8,
        limit: f64,
        quantity: i32,
    ) -> Result<()> {
        self.insert_instrument(SYMBOL, id, direction, offset, limit, quantity)
    }

    fn insert_instrument(
        &mut self,
        symbol: &str,
        id: i32,
        direction: u8,
        offset: u8,
        limit: f64,
        quantity: i32,
    ) -> Result<()> {
        ensure!(
            (1..=4).contains(&quantity),
            "LocalCTP fixture quantity exceeds its bound"
        );
        let reference = id.to_string();
        let mut o = CThostFtdcInputOrderField::default();
        for (field, value) in [
            (&mut o.BrokerID[..], BROKER),
            (&mut o.InvestorID[..], USER),
            (&mut o.UserID[..], USER),
            (&mut o.InstrumentID[..], symbol),
            (&mut o.ExchangeID[..], EXCHANGE),
            (&mut o.OrderRef[..], &reference),
        ] {
            put(field, value, "LocalCTP order identity")?;
        }
        o.Direction = direction as i8;
        o.CombOffsetFlag[0] = offset as i8;
        o.CombHedgeFlag[0] = b'1' as i8;
        o.VolumeTotalOriginal = quantity;
        o.LimitPrice = limit;
        o.OrderPriceType = b'2' as i8;
        o.TimeCondition = b'3' as i8;
        o.VolumeCondition = b'1' as i8;
        o.MinVolume = 1;
        o.ContingentCondition = b'1' as i8;
        o.ForceCloseReason = b'0' as i8;
        o.RequestID = id;
        let code = self.trader.api.req_order_insert(&mut o, id);
        self.collector.record(&json!({"domain":"Trader","kind":"test_insert","request_id":id,
            "received_ns":now_ns().to_string(),"data":{"OrderRef":reference,"InstrumentID":symbol,"ExchangeID":EXCHANGE,
                "Direction":char::from(direction),"CombOffsetFlag":char::from(offset),"LimitPrice":limit,"VolumeTotalOriginal":quantity,
                "TradingDay":self.trader.api.get_trading_day(),"return_code":code}}))?;
        ensure!(code == 0, "Local insert returned {code}");
        Ok(())
    }

    fn order(&mut self, id: i32, status: &str) -> Result<Value> {
        let reference = id.to_string();
        let mut order = Value::Null;
        self.collector.wait("local original order status", |e| {
            let row = &e["data"];
            if e["kind"] == "order_update"
                && row["OrderRef"] == reference
                && row["OrderStatus"] == status
            {
                order = row.clone();
                return true;
            }
            false
        })?;
        Ok(order)
    }

    fn reject_bucket(&mut self, id: i32, offset: u8) -> Result<i64> {
        self.reject_quantity(id, b'1', offset, 1)
    }

    fn reject_quantity(
        &mut self,
        id: i32,
        direction: u8,
        offset: u8,
        quantity: i32,
    ) -> Result<i64> {
        let reference = id.to_string();
        self.collector.observed_rejection = Some((id, reference.clone()));
        self.insert_quantity(
            id,
            direction,
            offset,
            if direction == b'1' { 2998.0 } else { 3001.0 },
            quantity,
        )?;
        let mut reason = None;
        self.collector.wait("wrong local position bucket", |e| {
            if e["kind"] == "insert_response"
                && e["request_id"] == id
                && e["data"]["OrderRef"] == reference
            {
                reason = e["error_id"].as_i64().filter(|code| *code != 0);
                return reason.is_some();
            }
            false
        })?;
        reason.context("No wrong-bucket response")
    }

    fn cancel(&mut self, original: &Value) -> Result<()> {
        let mut req = CThostFtdcInputOrderActionField::default();
        let field = |name: &str| {
            original[name]
                .as_str()
                .with_context(|| format!("Missing original {name}"))
        };
        for (dst, value) in [
            (&mut req.BrokerID[..], BROKER),
            (&mut req.InvestorID[..], USER),
            (&mut req.UserID[..], USER),
            (&mut req.InstrumentID[..], field("InstrumentID")?),
            (&mut req.ExchangeID[..], EXCHANGE),
            (&mut req.OrderRef[..], field("OrderRef")?),
            (&mut req.OrderSysID[..], field("OrderSysID")?),
        ] {
            put(dst, value, "LocalCTP cancellation identity")?;
        }
        req.FrontID = i32::try_from(
            original["FrontID"]
                .as_i64()
                .context("Missing origin front")?,
        )?;
        req.SessionID = i32::try_from(
            original["SessionID"]
                .as_i64()
                .context("Missing origin session")?,
        )?;
        req.RequestID = 71;
        req.OrderActionRef = 71;
        req.ActionFlag = b'0' as i8;
        ensure!(
            self.trader.api.req_order_action(&mut req, 71) == 0,
            "Local cancel request failed"
        );
        let reference = field("OrderRef")?.parse()?;
        ensure!(
            self.order(reference, "5")?["OrderSysID"] == original["OrderSysID"],
            "Cancellation addressed a different order"
        );
        Ok(())
    }
}

fn bucket(snapshot: &Snapshot, day: &str, kind: &str, freeze: u64) -> Result<()> {
    let nonzero: Vec<_> = snapshot
        .position
        .iter()
        .filter(|p| p["Position"] != 0)
        .collect();
    let [p] = nonzero.as_slice() else {
        bail!("Expected exactly one nonempty LocalCTP lot");
    };
    ensure!(
        p["InstrumentID"] == SYMBOL
            && p["ExchangeID"] == EXCHANGE
            && p["TradingDay"] == day
            && p["PosiDirection"] == "2"
            && p["HedgeFlag"] == "1"
            && p["PositionDate"] == kind
            && p["Position"] == 1
            && p["TodayPosition"] == u64::from(kind == "1")
            && p["ShortFrozen"] == freeze
            && p["LongFrozen"] == 0,
        "LocalCTP inventory disagrees with {day} bucket {kind}: {p}"
    );
    Ok(())
}

fn live_detail(snapshot: &Snapshot, day: &str, trade: &Value) -> Result<()> {
    let live: Vec<_> = snapshot
        .detail
        .iter()
        .filter(|d| d["Volume"] != 0)
        .collect();
    let [detail] = live.as_slice() else {
        bail!("Expected one live LocalCTP opening detail");
    };
    ensure!(
        detail["InstrumentID"] == SYMBOL
            && detail["ExchangeID"] == EXCHANGE
            && detail["OpenDate"] == FIRST
            && detail["TradingDay"] == day
            && detail["TradeID"] == trade["TradeID"]
            && detail["Volume"] == 1
            && detail["Direction"] == "0"
            && detail["HedgeFlag"] == "1",
        "LocalCTP did not preserve the opening lot identity: {detail}"
    );
    Ok(())
}

fn on_ref(rows: &[Value], id: i32) -> Result<&Value> {
    let reference = id.to_string();
    let matched: Vec<_> = rows.iter().filter(|r| r["OrderRef"] == reference).collect();
    let [row] = matched.as_slice() else {
        bail!("Missing or ambiguous LocalCTP row for {id}");
    };
    Ok(row)
}

fn verify_rejected(snapshot: &Snapshot, id: i32) -> Result<()> {
    let reference = id.to_string();
    ensure!(
        snapshot
            .orders
            .iter()
            .chain(&snapshot.trades)
            .all(|r| r["OrderRef"] != reference),
        "Rejected LocalCTP request allocated an order or fill"
    );
    Ok(())
}

pub fn run(mut args: Vec<String>) -> Result<()> {
    let multi = args.len() == 4 && args.last().is_some_and(|v| v == "--multi-rollover");
    if multi {
        args.pop();
    }
    let thin_book = args.len() == 4 && args.last().is_some_and(|v| v == "--thin-partial-control");
    if thin_book {
        args.pop();
    }
    let ownership_mode = match args.as_slice() {
        [_, _, _, flag]
            if matches!(
                flag.as_str(),
                "--ownership" | "--ownership-reduce" | "--ownership-reduce-external-first"
            ) =>
        {
            args.pop()
        }
        _ => None,
    };
    let (library, hash, contract_csv, matrix, account_mode, socket) = match args.as_slice() {
        [library, hash, contract_csv] => (library, hash, contract_csv, None, None, None),
        [library, hash, contract_csv, flag, case] if flag == "--flatten-case" => (
            library,
            hash,
            contract_csv,
            Some(flatten::Case::parse(case)?),
            None,
            None,
        ),
        [library, hash, contract_csv, flag, mode]
            if flag == "--account-flatten"
                && matches!(mode.as_str(), "success" | "reject" | "lost-reply" | "empty") =>
        {
            (library, hash, contract_csv, None, Some(mode.as_str()), None)
        }
        [library, hash, contract_csv, flag, socket, tail @ ..]
            if matches!(
                flag.as_str(),
                "--account-server" | "--account-working-server"
            ) =>
        {
            let child = match tail {
                [] => 1,
                [child] => child.parse::<i32>().context("Invalid interrupted child")?,
                _ => bail!("Expected the optional interrupted child index"),
            };
            ensure!(
                (1..=5).contains(&child),
                "Interrupted child must be in 1..=5"
            );
            (
                library,
                hash,
                contract_csv,
                None,
                None,
                Some((Path::new(socket), flag == "--account-working-server", child)),
            )
        }
        _ => bail!(
            "Usage: nautilus-ctp-localctp-probe <trader-library> <sha256> <instrument.csv> [--multi-rollover | --thin-partial-control | <--ownership|--ownership-reduce|--ownership-reduce-external-first> | --flatten-case <0..15|frozen|pending-open> | --account-flatten <success|reject|lost-reply|empty> | <--account-server|--account-working-server> <socket> [child-index]]"
        ),
    };
    let dir = env::current_dir()?;
    ensure!(
        fs::read_dir(&dir)?.next().is_none(),
        "Use an empty scratch directory for LocalCTP backtest"
    );
    let library = fs::canonicalize(library)?;
    verify_file(&library, hash)?;
    fs::copy(contract_csv, dir.join("instrument.csv"))?;
    fs::write(dir.join("localctp.config"), CONFIG)?;
    fs::create_dir(dir.join("flow"))?;
    let mut p = Probe::connect(&library)?;
    let mut instrument = CThostFtdcQryInstrumentField::default();
    put(&mut instrument.InstrumentID, SYMBOL, "InstrumentID")?;
    let code = p.trader.api.req_qry_instrument(&mut instrument, 14);
    let rows = p.rows("instrument", 14, code)?;
    ensure!(
        matches!(rows.as_slice(),[r] if r["ExchangeID"]==EXCHANGE && r["VolumeMultiple"]==10 && r["PriceTick"]=="1"),
        "Missing pinned SHFE instrument: {rows:?}"
    );
    p.feed(FIRST, "09:01:00", 1)?;
    let empty = p.snapshot(40)?;
    ensure!(
        empty.position.iter().all(|r| r["Position"] == 0)
            && empty.orders.is_empty()
            && empty.trades.is_empty()
            && empty.account.len() == 1,
        "Local scratch account was not empty"
    );
    if multi {
        return multi_rollover::run(&mut p, hash);
    }
    if thin_book {
        return thin_partial_control(&mut p);
    }
    if let Some(mode) = ownership_mode {
        return ownership_fixture(&mut p, hash, &mode[2..]);
    }
    if let Some(case) = matrix {
        return flatten::run(p, hash, case);
    }
    if let Some((socket, working, child)) = socket {
        return account::serve_socket(p, socket, working, child);
    }
    if let Some(mode) = account_mode {
        return account::serve(p, mode);
    }

    p.insert(50, b'0', b'0', 3000.0)?;
    let open_order = p.order(50, "0")?;
    let today = p.snapshot(60)?;
    bucket(&today, FIRST, "1", 0)?;
    let open = on_ref(&today.trades, 50)?;
    ensure!(
        open["Volume"] == 1
            && open["OffsetFlag"] == "0"
            && open["OrderSysID"] == open_order["OrderSysID"],
        "Opening execution does not match the raw order"
    );
    live_detail(&today, FIRST, open)?;
    let wrong_yesterday = p.reject_bucket(51, b'4')?;
    let unchanged = p.snapshot(80)?;
    bucket(&unchanged, FIRST, "1", 0)?;
    verify_rejected(&unchanged, 51)?;

    p.feed(FIRST, "17:01:00", 2)?;
    let start = Instant::now();
    while p.trader.api.get_trading_day() == FIRST && start.elapsed() < Duration::from_secs(16) {
        std::thread::sleep(Duration::from_millis(100));
    }
    ensure!(
        p.trader.api.get_trading_day() == NEXT,
        "Local settlement did not advance its trade date"
    );
    p.feed(NEXT, "09:01:00", 1)?;
    let mut statement = CThostFtdcQrySettlementInfoField::default();
    put(&mut statement.BrokerID, BROKER, "BrokerID")?;
    put(&mut statement.InvestorID, USER, "InvestorID")?;
    put(&mut statement.TradingDay, FIRST, "TradingDay")?;
    let code = p.trader.api.req_qry_settlement_info(&mut statement, 17);
    let fragments = p.rows("settlement_statement", 17, code)?;
    let bytes = fragments
        .iter()
        .map(|r| r["content_bytes"].as_u64().unwrap_or(0))
        .sum::<u64>();
    ensure!(
        bytes > 0 && fragments.iter().all(|r| r["TradingDay"] == FIRST),
        "No prior day LocalCTP settlement statement"
    );
    let epoch = p.collector.execution_epoch();
    let yesterday = p.snapshot(130)?;
    ensure!(
        p.collector.can_publish_execution(epoch),
        "Local execution changed during rollover queries"
    );
    bucket(&yesterday, NEXT, "2", 0)?;
    live_detail(&yesterday, NEXT, open)?;
    let wrong_today = p.reject_bucket(61, b'3')?;
    let unchanged = p.snapshot(135)?;
    bucket(&unchanged, NEXT, "2", 0)?;
    verify_rejected(&unchanged, 61)?;

    p.insert(70, b'1', b'4', 3010.0)?;
    let resting = p.order(70, "3")?;
    let frozen = p.snapshot(140)?;
    bucket(&frozen, NEXT, "2", 1)?;
    ensure!(
        on_ref(&frozen.orders, 70)? == &resting
            && resting["CombOffsetFlag"] == "4"
            && resting["VolumeTotal"] == 1,
        "Working CloseYesterday does not prove one-lot remainder"
    );
    p.cancel(&resting)?;
    let released = p.snapshot(150)?;
    bucket(&released, NEXT, "2", 0)?;
    ensure!(
        on_ref(&released.orders, 70)?["OrderStatus"] == "5"
            && on_ref(&released.orders, 70)?["OrderSysID"] == resting["OrderSysID"],
        "Cancellation did not terminate the original resting close"
    );
    p.insert(100, b'1', b'4', 2999.0)?;
    let close_order = p.order(100, "0")?;
    let flat = p.snapshot(160)?;
    let close = on_ref(&flat.trades, 100)?;
    ensure!(
        close["Volume"] == 1
            && close["OrderSysID"] == close_order["OrderSysID"]
            && close["TradingDay"] == NEXT
            && close["OffsetFlag"] == "4"
            && flat
                .position
                .iter()
                .all(|r| r["Position"] == 0 && r["ShortFrozen"] == 0)
            && flat.detail.iter().all(|r| r["Volume"] == 0),
        "CloseYesterday did not reconcile to flat: {close}"
    );
    fs::write(
        "summary.json",
        serde_json::to_vec_pretty(&json!({"status":"PASS","environment":"localctp",
        "api_version":p.trader.api.get_api_version(),"binding_revision":REVISION,"library_sha256":hash,"events":p.collector.events,
        "days":[FIRST,NEXT],"opening_trade":open["TradeID"],"closing_trade":close["TradeID"],
        "closing_offset":close["OffsetFlag"],"wrong_bucket_rejections":[wrong_yesterday,wrong_today],
        "settlement_sections":fragments.len(),"settlement_content_bytes":bytes,
        "final_position":0,"final_frozen":0}))?,
    )?;
    println!(
        "LocalCTP rollover passed. Evidence directory: {}",
        dir.display()
    );
    Ok(())
}

fn thin_partial_control(p: &mut Probe) -> Result<()> {
    p.insert_quantity(50, b'0', b'0', 3000.0, 4)?;
    p.order(50, "0")?;
    p.insert_quantity(70, b'1', b'3', 3001.0, 4)?;
    p.order(70, "3")?;
    let before = p.snapshot(70)?;
    ensure!(
        matches!(before.position.as_slice(), [r] if r["PositionDate"]=="1"
            && r["TodayPosition"]==4 && r["ShortFrozen"]==4),
        "Four lots must be frozen before feeding the thin bid"
    );
    p.feed_book_with_depth(
        SYMBOL,
        FIRST,
        "09:01:01",
        2,
        ((3001.0, 3002.0), (1, 4)),
        "quote_snapshot",
    )?;
    p.order(70, "0")?;
    let after = p.snapshot(90)?;
    let order = on_ref(&after.orders, 70)?;
    let trade = on_ref(&after.trades, 70)?;
    ensure!(
        order["VolumeTraded"] == 4
            && order["VolumeTotal"] == 0
            && trade["Volume"] == 4
            && after
                .position
                .iter()
                .all(|r| r["Position"] == 0 && r["ShortFrozen"] == 0),
        "Thin-book full fill control did not match its expected native state"
    );
    fs::write(
        "summary.json",
        serde_json::to_vec_pretty(&json!({
            "status":"PASS","mode":"--thin-partial-control","depth":1,"fill":trade,
            "order":order,"reported_position":after.position,
        }))?,
    )?;
    Ok(())
}

fn ownership_fixture(p: &mut Probe, hash: &str, mode: &str) -> Result<()> {
    let external_first = mode == "ownership-reduce-external-first";
    let mut trader = p.session["SessionID"].clone();
    if !external_first {
        ownership_open_strategies(p, 2)?;
        p.login(FIRST, 3)?;
    }
    let manual = p.session["SessionID"].clone();
    p.insert(52, b'0', b'0', 2998.0)?;
    p.order(52, "3")?;
    let working = p.snapshot(70)?;
    let earlier_trades = if external_first { 0 } else { 2 };
    ensure!(
        on_ref(&working.orders, 52)?["SessionID"] == manual
            && working.trades.len() == earlier_trades,
        "Manual order was not separately observable before its fill"
    );
    p.feed_book(
        SYMBOL,
        FIRST,
        "09:01:01",
        2,
        (2997.0, 2998.0),
        "quote_snapshot",
    )?;
    p.order(52, "0")?;
    if external_first {
        p.login(FIRST, 3)?;
        trader = p.session["SessionID"].clone();
        p.feed_instrument(SYMBOL, FIRST, "09:01:02", 3)?;
        ownership_open_strategies(p, 3)?;
    }
    ensure!(trader != manual, "External order must use another session");
    let filled = p.snapshot(80)?;
    ensure!(filled.trades.len() == 3, "Manual fill is absent");
    p.login(FIRST, 5)?;
    let recovery = p.session["SessionID"].clone();
    let queried = p.snapshot(90)?;
    ensure!(
        recovery != manual
            && recovery != trader
            && queried.orders == filled.orders
            && queried.trades == filled.trades
            && queried.position == filled.position,
        "New Trader session did not recover original account facts"
    );
    if mode != "ownership" {
        p.insert(53, b'1', b'3', 3001.0)?;
        p.order(53, "3")?;
        let closing = p.snapshot(110)?;
        ensure!(
            closing
                .position
                .iter()
                .filter(|r| r["PosiDirection"] == "2")
                .all(|r| r["Position"] == 2 && r["ShortFrozen"] == 1)
                && on_ref(&closing.orders, 53)?["CombOffsetFlag"] == "3"
                && closing.trades.len() == 3,
            "A working CloseToday must freeze exactly one shared long"
        );
        p.feed_book(
            SYMBOL,
            FIRST,
            "09:01:03",
            4,
            (3001.0, 3002.0),
            "quote_snapshot",
        )?;
    } else {
        p.insert(53, b'1', b'3', 2997.0)?;
    }
    p.order(53, "0")?;
    let reduced = p.snapshot(100)?;
    ensure!(
        on_ref(&reduced.trades, 53)?["OffsetFlag"] == "3"
            && reduced
                .position
                .iter()
                .filter(|r| r["Position"] == 1)
                .count()
                == 2,
        "CloseToday did not reduce the shared long inventory"
    );
    if mode != "ownership" {
        p.login(FIRST, 6)?;
        let reopened = p.snapshot(120)?;
        ensure!(
            p.session["SessionID"] != recovery
                && reopened.orders == reduced.orders
                && reopened.trades == reduced.trades
                && reopened.position == reduced.position
                && reopened.detail == reduced.detail
                && reopened.account == reduced.account,
            "Fresh Trader session did not recover the post-close ledger"
        );
    }
    fs::write(
        "summary.json",
        serde_json::to_vec_pretty(&json!({
            "status":"PASS","environment":"localctp","mode":mode,"events":p.collector.events,
            "library_sha256":hash,"trading_day":FIRST,"strategy_trader_session":trader,
            "manual_trader_session":manual,"recovery_trader_session":recovery,
            "strategy_refs":[50,51],"manual_ref":52,"close_ref":53,
        }))?,
    )?;
    Ok(())
}

fn ownership_open_strategies(p: &mut Probe, expected_trade_count: usize) -> Result<()> {
    p.insert(50, b'0', b'0', 3000.0)?;
    p.order(50, "0")?;
    p.insert(51, b'1', b'0', 2999.0)?;
    p.order(51, "0")?;
    let internal = p.snapshot(60)?;
    ensure!(
        internal.trades.len() == expected_trade_count
            && on_ref(&internal.orders, 50)?["SessionID"] == p.session["SessionID"]
            && on_ref(&internal.orders, 51)?["SessionID"] == p.session["SessionID"],
        "Expected two internal fills in the same Trader session"
    );
    Ok(())
}
