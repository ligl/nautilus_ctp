//! Bounded TTS smoke for the original callbacks of an open, a resting close, and its cancel.
use super::*;

#[path = "multi_rollover.rs"]
mod multi_rollover;
#[path = "ownership_ordering.rs"]
mod ownership_ordering;
#[path = "rollover.rs"]
mod rollover;
#[cfg(feature = "simnow")]
#[path = "m3_commission.rs"]
mod m3_commission;
#[cfg(feature = "simnow")]
pub(super) fn sample_target(sdk: &Sdk) -> Result<&'static str> {
    m3_commission::m3_sample::target_symbol(sdk)
}

const SYMBOL: &str = "rb2701";
const EXCHANGE: &str = "SHFE";
const MAX_PARTIAL_LOTS: i32 = 12;

struct Test<'a> {
    symbol: &'static str,
    exchange: &'static str,
    md: &'a MdApi,
    trader: TraderConnection,
    collector: &'a mut Collector,
    login: &'a Login,
    session: Value,
    connection: &'static str,
    submitted: &'a mut usize,
    next_ref: u64,
    bridge_commands: Option<Receiver<String>>,
    bridge_failed: bool,
    crash_dir: Option<PathBuf>,
    recovered_client: Option<String>,
    #[cfg(feature = "simnow")]
    memo_test: bool,
    identity_test: bool,
    identity_request_ids: [i32; 2],
}

struct Snapshot {
    positions: Vec<Value>,
    details: Vec<Value>,
    orders: Vec<Value>,
    trades: Vec<Value>,
    accounts: Vec<Value>,
}

// Compare inventory, not mark-dependent PnL or margin observation fields.
// Preserve multiplicity and ignore query row ordering.
fn inventory_evidence(rows: &[Value]) -> Vec<String> {
    const FIELDS: &[&str] = &["InstrumentID", "ExchangeID", "TradingDay", "PosiDirection",
        "HedgeFlag", "PositionDate", "Position", "YdPosition", "TodayPosition",
        "LongFrozen", "ShortFrozen", "PositionCost", "OpenCost", "InvestUnitID"];
    let mut result: Vec<_> = rows.iter().map(|row| {
        let values: Vec<_> = FIELDS.iter().map(|field| &row[*field]).collect();
        serde_json::to_string(&values).expect("JSON values are serializable")
    }).collect();
    result.sort_unstable();
    result
}

#[cfg(test)]
#[test]
fn inventory_evidence_excludes_mark_dependent_fields() {
    let original = json!({"InstrumentID":"rb2701","Position":1,"ShortFrozen":1,
        "PositionCost":"31000","OpenCost":"30000","PositionProfit":"100"});
    let mut changed = original.clone();
    changed["PositionProfit"] = json!("200");
    assert_eq!(inventory_evidence(std::slice::from_ref(&original)), inventory_evidence(std::slice::from_ref(&changed)));
    changed["ShortFrozen"] = json!(0);
    assert_ne!(inventory_evidence(std::slice::from_ref(&original)), inventory_evidence(std::slice::from_ref(&changed)));
    assert_eq!(inventory_evidence(&[original.clone(),changed.clone()]),
        inventory_evidence(&[changed,original]));
}

#[path = "../../checkpoint.rs"]
mod checkpoint;
use checkpoint::publish_checkpoint;

fn await_checkpoint(dir: &Path, name: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if dir.join(name).is_file() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    false
}

impl Test<'_> {
    fn query_rows(&mut self, kind: &str, id: i32, code: i32) -> Result<Vec<Value>> {
        ensure!(code == 0, "{kind} request {id} returned {code}");
        let mut rows = Vec::new();
        let connection = self.connection;
        self.collector.wait(kind, |event| {
            if event["domain"] == "Trader" && event["connection"] == connection
                && event["request_id"] == id && event["kind"] == kind {
                if !event["data"].is_null() {
                    rows.push(event["data"].clone());
                }
                event["is_last"] == true
            } else {
                false
            }
        })?;
        Ok(rows)
    }

    fn snapshot(&mut self, base: i32) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>)> {
        self.snapshot_with(base, |_| Ok(()))
    }

    fn snapshot_with(
        &mut self,
        base: i32,
        after_position: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>)> {
        let snapshot = self.complete_snapshot(base, after_position)?;
        Ok((snapshot.positions, snapshot.orders, snapshot.trades))
    }

    fn complete_snapshot(
        &mut self,
        base: i32,
        after_position: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Snapshot> {
        let start_epoch = self.collector.execution_epoch();
        let start_day = self.session["TradingDay"].clone();
        let start_connection = self.connection;
        let start_front = self.session["FrontID"].clone();
        let start_session = self.session["SessionID"].clone();
        self.collector.record(&json!({"kind":"test_query_cut_begin","request_id":base,
            "received_ns":now_ns().to_string(),"data":{"connection":start_connection,
                "trading_day":start_day,"front_id":start_front,"session_id":start_session,"execution_epoch":start_epoch}}))?;
        macro_rules! query {
            ($kind:literal, $id:expr, $ty:ident, $method:ident) => {{
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = $ty::default();
                put(&mut req.BrokerID, &self.login.broker, "BrokerID")?;
                put(&mut req.InvestorID, &self.login.user, "InvestorID")?;
                let code = self.trader.api.$method(&mut req, $id);
                self.query_rows($kind, $id, code)?
            }};
        }
        let positions = query!(
            "position",
            base,
            CThostFtdcQryInvestorPositionField,
            req_qry_investor_position
        );
        after_position(self)?;
        let details = query!(
            "position_detail",
            base + 1,
            CThostFtdcQryInvestorPositionDetailField,
            req_qry_investor_position_detail
        );
        let orders = query!("order", base + 2, CThostFtdcQryOrderField, req_qry_order);
        let trades = query!("trade", base + 3, CThostFtdcQryTradeField, req_qry_trade);
        let accounts = query!(
            "account",
            base + 4,
            CThostFtdcQryTradingAccountField,
            req_qry_trading_account
        );
        let end_epoch = self.collector.execution_epoch();
        let same_session = self.connection == start_connection && self.session["TradingDay"] == start_day
            && self.session["FrontID"] == start_front && self.session["SessionID"] == start_session;
        self.collector.record(&json!({"kind":"test_query_cut_end","request_id":base,
            "received_ns":now_ns().to_string(),"data":{"connection":self.connection,
                "trading_day":self.session["TradingDay"],"front_id":self.session["FrontID"],
                "session_id":self.session["SessionID"],"execution_epoch":end_epoch,
                "same_session":same_session,"epoch_unchanged":start_epoch==end_epoch,
                "queue_and_epoch_valid":self.collector.can_publish_execution(start_epoch),
                "row_counts":{"position":positions.len(),"position_detail":details.len(),
                    "order":orders.len(),"trade":trades.len(),"account":accounts.len()}}}))?;
        // Deliberately dirty batches are returned to the caller's counterexample
        // assertions. This marker is evidence, not permission to publish.
        Ok(Snapshot {
            positions,
            details,
            orders,
            trades,
            accounts,
        })
    }

    fn retry_after_cancel(
        &mut self,
        original: &Value,
        reference: &str,
        canceled: &mut bool,
    ) -> Result<()> {
        let revision = self.collector.execution_epoch();
        let (positions, orders, _) = self.snapshot_with(130, |test| {
            let terminal = test.cancel(71, reference, Some(original))?;
            *canceled = terminal["OrderStatus"] == "5";
            ensure!(
                *canceled && terminal["OrderSysID"] == original["OrderSysID"],
                "Original close not canceled during query"
            );
            Ok(())
        })?;
        let original_order = |row: &Value| {
            row["OrderSysID"] == original["OrderSysID"]
                && row["SessionID"] == original["SessionID"]
                && row["FrontID"] == original["FrontID"]
        };
        ensure!(
            self.collector.execution_epoch() > revision
                && today_long(&positions)? == 1
                && positions.iter().any(|row| row["ShortFrozen"] == 1)
                && orders.iter().all(terminal)
                && orders
                    .iter()
                    .any(|row| original_order(row) && row["OrderStatus"] == "5"),
            "Expected an execution update and conflicting frozen quantity across native query streams"
        );
        self.collector.record(&json!({"kind":"test_recovery_batch_rejected","request_id":130,
            "received_ns":now_ns().to_string(),"data":{"reason":"EXECUTION_ACTIVITY_AND_FROZEN_ORDER_MISMATCH"}}))?;
        let revision = self.collector.execution_epoch();
        let (positions, orders, trades) = self.snapshot(140)?;
        ensure!(
            today_long(&positions)? == 1
                && positions
                    .iter()
                    .all(|row| row["ShortFrozen"] == 0 && row["LongFrozen"] == 0)
                && orders.iter().all(terminal)
                && orders
                    .iter()
                    .any(|row| original_order(row) && row["OrderStatus"] == "5")
                && trades.iter().all(|row| !same_ref(row, reference))
                && self.collector.can_publish_execution(revision),
            "Fresh native query batch did not reconcile the canceled close and restored availability"
        );
        self.collector.record(&json!({"kind":"test_recovery_batch_accepted","request_id":140,
            "received_ns":now_ns().to_string(),"data":{"available_today":1,"active_close_remaining":0}}))?;
        Ok(())
    }

    fn flatten(&mut self) -> Result<String> {
        let quote = self.quote()?;
        let bid = price(&quote, "BidPrice1")?;
        let limit =
            price(&quote, "LowerLimitPrice").map_or(bid - 2.0, |floor| (bid - 2.0).max(floor));
        ensure!(limit <= bid, "Lower limit above best bid");
        let reference = self.submit(100, b'1' as i8, b'3' as i8, limit)?;
        match self.wait_order(&reference, true) {
            Ok(row) => ensure!(
                row["OrderStatus"] == "0",
                "CloseToday did not fully execute"
            ),
            Err(error) => {
                let cleanup = self.cancel(101, &reference, None);
                return Err(error.context(format!(
                    "Flattening order cancel attempt completed: {}",
                    cleanup.is_ok()
                )));
            }
        }
        Ok(reference)
    }

    fn retry_after_fill(&mut self) -> Result<String> {
        let revision = self.collector.execution_epoch();
        let mut close = None;
        let (positions, orders, trades) = self.snapshot_with(130, |test| {
            close = Some(test.flatten()?);
            Ok(())
        })?;
        let close = close.context("Missing closing order")?;
        ensure!(
            today_long(&positions)? == 1
                && positions.iter().all(|r| r["ShortFrozen"] == 0)
                && orders.iter().all(terminal)
                && real_fill(&trades, &close, "3")
                && self.collector.execution_epoch() > revision,
            "Expected conflicting native inventory and closing trade during query"
        );
        self.collector.record(&json!({"kind":"test_recovery_batch_rejected","request_id":130,
            "received_ns":now_ns().to_string(),"data":{"reason":"EXECUTION_ACTIVITY_AND_POSITION_TRADE_MISMATCH"}}))?;
        let revision = self.collector.execution_epoch();
        let (positions, orders, trades) = self.snapshot(140)?;
        ensure!(
            today_long(&positions)? == 0
                && orders.iter().all(terminal)
                && real_fill(&trades, &close, "3")
                && self.collector.can_publish_execution(revision),
            "Fresh native query batch did not reconcile the closing fill"
        );
        self.collector.record(&json!({"kind":"test_recovery_batch_accepted","request_id":140,
            "received_ns":now_ns().to_string(),"data":{"available_today":0,"active_close_remaining":0,
                "execution_epoch":revision}}))?;
        Ok(close)
    }

    // This diagnostic uses the existing bounded simulator command path.
    // Never infer per-fill settled fees from account-level Commission deltas.
    #[cfg(feature = "simnow")]
    fn commission_rate(&mut self, id: i32) -> Result<()> {
        let mut request = CThostFtdcQryInstrumentCommissionRateField::default();
        put(&mut request.BrokerID, &self.login.broker, "BrokerID")?;
        put(&mut request.InvestorID, &self.login.user, "InvestorID")?;
        put(&mut request.InstrumentID, self.symbol, "InstrumentID")?;
        put(&mut request.ExchangeID, EXCHANGE, "ExchangeID")?;
        std::thread::sleep(Duration::from_millis(1100));
        self.collector.record(&json!({"kind":"commission_rate_filter","request_id":id,
            "received_ns":now_ns().to_string(),
            "data":{"InstrumentID":self.symbol,"ExchangeID":EXCHANGE}}))?;
        let code = self.trader.api.req_qry_instrument_commission_rate(&mut request, id);
        let rows = self.query_rows("commission_rate", id, code)?;
        ensure!(matches!(rows.as_slice(), [r] if r["InstrumentID"] == self.symbol
            && matches!(r["ExchangeID"].as_str(), Some("" | "SHFE"))
            && matches!(r["BizType"].as_str(), Some("" | "1"))
            && r["InvestorRange"] == "3" && r["InvestUnitID"] == ""),
            "Commission test requires one exact candidate rate row");
        Ok(())
    }

    #[cfg(feature = "simnow")]
    fn commission_leg(&mut self, id: i32, quantity: i32, opening: bool)
        -> Result<(String, Snapshot)> {
        let quote = self.quote()?;
        let (direction, offset, limit) = if opening {
            let ask = price(&quote, "AskPrice1")?;
            let ceiling = price(&quote, "UpperLimitPrice")?;
            ensure!(ceiling >= ask, "Invalid upper limit");
            (b'0', b'0', (ask + 2.0).min(ceiling))
        } else {
            let bid = price(&quote, "BidPrice1")?;
            let floor = price(&quote, "LowerLimitPrice")?;
            ensure!(floor <= bid, "Invalid lower limit");
            (b'1', b'3', (bid - 2.0).max(floor))
        };
        let reference = self.submit_quantity(id, direction as i8, offset as i8, limit, quantity)?;
        let callback = self.wait_order(&reference, true);
        // Query authoritative current state even after an ambiguous callback.
        // If this fails, stop: no blind retry, no inferred available inventory.
        let mut snapshot_base = id + 2;
        let mut snapshot = self.complete_snapshot(snapshot_base, |_| Ok(()))?;
        let active: Vec<_> = snapshot.orders.iter().filter(|r| !terminal(r)).collect();
        if !active.is_empty() {
            ensure!(matches!(active.as_slice(), [r] if same_ref(r, &reference)
                && r["ExchangeID"] == EXCHANGE && r["FrontID"] == self.session["FrontID"]
                && r["SessionID"] == self.session["SessionID"]),
                "Refusing to cancel an unrelated or ambiguous active order");
            let row = (*active[0]).clone();
            self.cancel(id + 1, &reference, Some(&row))?;
            snapshot_base = id + 7;
            snapshot = self.complete_snapshot(snapshot_base, |_| Ok(()))?;
        }
        ensure!(snapshot.orders.iter().all(terminal), "Active order remains after bounded leg");
        ensure!(snapshot.orders.iter().filter(|r| same_ref(r, &reference)
            && r["ExchangeID"] == EXCHANGE && r["FrontID"] == self.session["FrontID"]
            && r["SessionID"] == self.session["SessionID"]).count() == 1,
            "Order identity not established by final query");
        self.collector.record(&json!({"kind":"commission_leg_observation","request_id":id,
            "received_ns":now_ns().to_string(),"data":{"opening":opening,
                "requested_quantity":quantity,"OrderRef":reference,
                "callback_terminal_observed":callback.is_ok(),
                "final_account_request_id":snapshot_base+4,
                "final_trade_request_id":snapshot_base+3}}))?;
        Ok((reference, snapshot))
    }

    #[cfg(feature = "simnow")]
    fn commission_trial(&mut self, before: &[Value], trades: &[Value]) -> Result<()> {
        let day = self.session["TradingDay"].clone();
        let (baseline, today) = commission_inventory(before, &day)?;
        ensure!(today == 0, "Commission test requires zero initial rb2701 speculative long today inventory");
        let mut previous_trades = trades.to_vec();
        self.commission_rate(46)?;
        for (index, quantity) in [1_i32, 2].into_iter().enumerate() {
            let id = 200 + i32::try_from(index)? * 40;
            let (open, opened) = self.commission_leg(id, quantity, true)?;
            let (preserved, actual) = commission_inventory(&opened.positions, &day)?;
            ensure!(preserved == baseline && actual <= u64::try_from(quantity)?,
                "Commission test baseline inventory changed; stop and inspect account");
            let filled = commission_new_fills(&previous_trades, &opened, &open, &self.session, "0", "0")?;
            ensure!(actual > 0 && filled == actual, "No proved opening fill; stop without further order");
            let (close, finished) = self.commission_leg(id + 20, i32::try_from(actual)?, false)?;
            let (preserved, remaining) = commission_inventory(&finished.positions, &day)?;
            ensure!(preserved == baseline && remaining == 0,
                "Commission test did not restore baseline; manual simulated cleanup required");
            let closed = commission_new_fills(&opened.trades, &finished, &close, &self.session, "1", "3")?;
            ensure!(closed == actual, "Closing fills do not reconcile");
            previous_trades = finished.trades;
            println!("Commission trial: requested {quantity}, opened {actual}, closed {closed}, baseline restored");
            ensure!(actual == u64::try_from(quantity)?, "Partial open sample; baseline restored but trial incomplete");
        }
        self.commission_rate(48)?;
        Ok(())
    }

    fn quote(&mut self) -> Result<Value> {
        self.quote_matching(Duration::from_secs(25), |_| true)
    }

    fn quote_matching(
        &mut self,
        timeout: Duration,
        mut matches: impl FnMut(&Value) -> bool,
    ) -> Result<Value> {
        let mut quote = None;
        let symbol = self.symbol;
        self.collector
            .wait_for("selected instrument quote", timeout, |e| {
                if e["domain"] == "MD"
                    && e["kind"] == "quote_snapshot"
                    && e["data"]["InstrumentID"] == symbol
                    && matches(&e["data"])
                {
                    quote = Some(e["data"].clone());
                }
                quote.is_some()
            })?;
        quote.context("Missing quote")
    }

    fn command(&mut self, id: i32, expected: Value) -> Result<Option<String>> {
        if self.bridge_commands.is_none()
            || (env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1")
                && self.symbol == "rb2705"
                && !(51..=53).contains(&id))
        {
            return Ok(None);
        }
        let checked = (|| -> Result<String> {
            self.collector
                .record(&json!({"kind":"command_required","request_id":id,
                "received_ns":now_ns().to_string(),"data":expected}))?;
            let wait = if self.symbol == "rb2705" { 35 } else { 9 };
            let raw = self
                .bridge_commands
                .as_ref()
                .context("Missing protocol input")?
                .recv_timeout(Duration::from_secs(wait))
                .context("Nautilus command timed out")?;
            let message: Value = serde_json::from_str(&raw)?;
            ensure!(
                message["request_id"] == id && message["order"] == expected,
                "Nautilus command did not match the bounded native phase"
            );
            if id == 71
                && let Some(client) = &self.recovered_client
            {
                ensure!(
                    message["client_order_id"] == client.as_str(),
                    "Wrong recovered client order"
                );
            }
            Ok(message["client_order_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .context("Missing Nautilus order identity")?
                .to_owned())
        })();
        match checked {
            Ok(id) => Ok(Some(id)),
            Err(error) => {
                self.bridge_failed = true;
                self.bridge_commands = None;
                self.collector.bridge = false;
                if matches!(id, 71 | 100) {
                    // Only cancellation and one-lot flatten can continue as bounded cleanup.
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn submit(&mut self, id: i32, direction: i8, offset: i8, price: f64) -> Result<String> {
        self.submit_quantity(id, direction, offset, price, 1)
    }

    fn submit_quantity(
        &mut self,
        id: i32,
        direction: i8,
        offset: i8,
        price: f64,
        quantity: i32,
    ) -> Result<String> {
        ensure!(price.is_finite() && price > 0.0, "Invalid test limit price");
        ensure!(
            (1..=MAX_PARTIAL_LOTS).contains(&quantity),
            "Bounded simulated volume exceeded"
        );
        let ctp_intent = json!({"operation":"insert","side":char::from(direction as u8),
            "offset":char::from(offset as u8),"price":price,"quantity":quantity});
        let client_order = self.command(id, ctp_intent)?;
        let increment = if self.identity_test { match id { 50 => 17, 70 => 31, _ => 1 } } else { 1 };
        self.next_ref = self.next_ref.checked_add(increment).context("OrderRef overflow")?;
        let reference = self.next_ref.to_string();
        let mut order = CThostFtdcInputOrderField::default();
        put(&mut order.BrokerID, &self.login.broker, "BrokerID")?;
        put(&mut order.InvestorID, &self.login.user, "InvestorID")?;
        put(&mut order.UserID, &self.login.user, "UserID")?;
        put(&mut order.InstrumentID, self.symbol, "InstrumentID")?;
        put(&mut order.ExchangeID, self.exchange, "ExchangeID")?;
        put(&mut order.OrderRef, &reference, "OrderRef")?;
        // Use distinct synthetic values, one at the C string capacity boundary.
        #[cfg(feature = "simnow")]
        let memo = if self.memo_test {
            match id { 50 => "OM-Open", 70 => "OM-Close1234", _ => "" }
        } else { "" };
        #[cfg(feature = "simnow")]
        if self.memo_test {
            put(&mut order.OrderMemo, memo, "OrderMemo")?;
        }
        order.OrderPriceType = b'2' as i8; // Limit
        order.Direction = direction;
        order.CombOffsetFlag[0] = offset;
        order.CombHedgeFlag[0] = b'1' as i8; // Speculation
        order.LimitPrice = price;
        order.VolumeTotalOriginal = quantity;
        order.TimeCondition = b'3' as i8; // Good for day, with explicit cleanup below
        order.VolumeCondition = b'1' as i8; // Any volume
        order.MinVolume = 1;
        order.ContingentCondition = b'1' as i8; // Immediately
        order.ForceCloseReason = b'0' as i8;
        // The payload request ID is deliberately different from the API argument.
        // Cleanup keeps the established request numbering.
        order.RequestID = match (self.identity_test, id) {
            (true, 50) => self.identity_request_ids[0],
            (true, 70) => self.identity_request_ids[1],
            _ => id,
        };
        let mut sending = json!({"kind":"test_insert","request_id":id,"received_ns":now_ns().to_string(),
            "data":{"InstrumentID":self.symbol,"ExchangeID":self.exchange,"OrderRef":reference,
                "Direction":char::from(direction as u8),"CombOffsetFlag":char::from(offset as u8),
                "VolumeTotalOriginal":quantity,"LimitPrice":price,"nautilus_client_order_id":client_order,
                "TradingDay":self.session["TradingDay"],"FrontID":self.session["FrontID"],
                "SessionID":self.session["SessionID"]}});
        #[cfg(feature = "simnow")]
        if self.memo_test {
            sending["data"]["OrderMemoBytes"] = json!(memo.as_bytes());
        }
        if self.identity_test {
            sending["data"]["OrderRefBytes"] = json!(reference.as_bytes());
            sending["data"]["InputRequestID"] = json!(order.RequestID);
            sending["data"]["ApiRequestID"] = json!(id);
        }
        if id == 70
            && let Some(dir) = &self.crash_dir
        {
            publish_checkpoint(dir, "intent.json", &sending)?;
        }
        self.collector.record(&sending)?;
        let code = self.trader.api.req_order_insert(&mut order, id);
        ensure!(code == 0, "SDK order insert {id} returned {code}");
        *self.submitted += 1;
        Ok(reference)
    }

    fn wait_order(&mut self, reference: &str, terminal_only: bool) -> Result<Value> {
        let mut observed = None;
        let symbol = self.symbol;
        self.collector
            .wait_for("one-lot order update", Duration::from_secs(14), |event| {
                if event["kind"] == "order_update" && symbol_ref(&event["data"], symbol, reference)
                {
                    let row = &event["data"];
                    if terminal(row) || (!terminal_only && row["OrderStatus"] == "3") {
                        observed = Some(row.clone());
                    }
                }
                observed.is_some()
            })?;
        observed.context("Missing requested order")
    }

    fn cancel(&mut self, id: i32, reference: &str, row: Option<&Value>) -> Result<Value> {
        let client_order = if id == 71 {
            self.command(
                id,
                json!({"operation":"cancel","venue_order_id":row.and_then(|r|r["OrderSysID"].as_str()).map(str::trim)}),
            )?
        } else {
            None
        };
        let mut request = CThostFtdcInputOrderActionField::default();
        put(&mut request.BrokerID, &self.login.broker, "BrokerID")?;
        put(&mut request.InvestorID, &self.login.user, "InvestorID")?;
        put(&mut request.UserID, &self.login.user, "UserID")?;
        put(&mut request.InstrumentID, self.symbol, "InstrumentID")?;
        put(&mut request.ExchangeID, self.exchange, "ExchangeID")?;
        put(&mut request.OrderRef, reference, "OrderRef")?;
        if let Some(order_sys_id) = row
            .and_then(|r| r["OrderSysID"].as_str())
            .filter(|s| !s.trim().is_empty())
        {
            put(&mut request.OrderSysID, order_sys_id, "OrderSysID")?;
        }
        let order_session = row.unwrap_or(&self.session);
        request.FrontID = i32::try_from(
            order_session["FrontID"]
                .as_i64()
                .context("Missing order FrontID")?,
        )?;
        request.SessionID = i32::try_from(
            order_session["SessionID"]
                .as_i64()
                .context("Missing order SessionID")?,
        )?;
        request.OrderActionRef = id;
        request.RequestID = id;
        request.ActionFlag = b'0' as i8; // Delete
        self.collector.record(
            &json!({"kind":"test_cancel","request_id":id,"received_ns":now_ns().to_string(),
            "data":{"OrderRef":reference,"FrontID":request.FrontID,"SessionID":request.SessionID,
                "OrderSysID":row.map(|r| &r["OrderSysID"]),
                "current_session":self.session["SessionID"],"nautilus_client_order_id":client_order}}),
        )?;
        let code = self.trader.api.req_order_action(&mut request, id);
        ensure!(code == 0, "SDK cancel {id} returned {code}");
        self.wait_order(reference, true)
    }

    fn replace_trader(&mut self, next: TraderConnection) -> Result<()> {
        next.init();
        self.collector.wait("replacement Trader connect", |event| {
            event["domain"] == "Trader" && event["connection"] == "replacement"
                && event["kind"] == "front_connected"
        })?;
        #[cfg(feature = "simnow")]
        authenticate(&next.api, self.collector, self.login, 119)?;
        let mut req = CThostFtdcReqUserLoginField::default();
        put(&mut req.BrokerID, &self.login.broker, "BrokerID")?;
        put(&mut req.UserID, &self.login.user, "UserID")?;
        put(&mut req.Password, &self.login.password, "Password")?;
        let accepted = next.api.req_user_login(&mut req, 120);
        req.Password.fill(0);
        ensure!(accepted == 0, "Replacement Trader login request failed");
        let mut session = Value::Null;
        self.collector.wait("replacement Trader login", |event| {
            let done = event["connection"] == "replacement" && login_completed(event, "Trader", 120);
            if done {
                session = event["data"].clone();
            }
            done
        })?;
        let distinct = session["SessionID"] != self.session["SessionID"]
            || session["FrontID"] != self.session["FrontID"];
        let same_day = session["TradingDay"] == self.session["TradingDay"];
        let next_ref = session["MaxOrderRef"]
            .as_str()
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        let original_session = std::mem::replace(&mut self.session, session);
        drop(std::mem::replace(&mut self.trader, next));
        self.connection = "replacement";
        if let Some(next_ref) = next_ref {
            self.next_ref = self.next_ref.max(next_ref);
        }
        self.collector.record(&json!({
            "kind":"test_trader_released",
            "received_ns":now_ns().to_string(),
            "data":{
                "old_front":original_session["FrontID"],"old_session":original_session["SessionID"],
                "new_front":self.session["FrontID"],"new_session":self.session["SessionID"],
            },
        }))?;
        ensure!(
            distinct && same_day,
            "Expected distinct Trader session on the same trading day"
        );
        Ok(())
    }

    fn resume(&mut self, dir: &Path) -> Result<()> {
        let intent: Value = serde_json::from_slice(&fs::read(dir.join("intent.json"))?)?;
        let intent = &intent["data"];
        let revision = self.collector.execution_epoch();
        let snapshot = self.complete_snapshot(130, |_| Ok(()))?;
        if env::var("CTP_BRIDGE_CLOSE_BEFORE_ACK").as_deref() == Ok("1")
            && snapshot.orders.iter().all(terminal)
            && today_long(&snapshot.positions)? == 0
        {
            ensure!(
                self.collector.can_publish_execution(revision),
                "Execution changed during the terminal restart snapshot"
            );
            return self.publish_resume(dir, intent, &snapshot, Some(now_ns().to_string()));
        }
        let active: Vec<_> = snapshot
            .orders
            .iter()
            .filter(|row| !terminal(row))
            .collect();
        let [original] = active.as_slice() else {
            bail!("Cold restart requires exactly one active order");
        };
        let reference = intent["OrderRef"]
            .as_str()
            .context("No original order reference")?;
        let system = original["OrderSysID"].as_str().unwrap_or_default().trim();
        ensure!(
            [
                "TradingDay",
                "FrontID",
                "SessionID",
                "OrderRef",
                "ExchangeID",
                "InstrumentID",
                "Direction",
                "CombOffsetFlag",
                "VolumeTotalOriginal"
            ]
            .iter()
            .all(|field| intent[field] == original[field])
                && original["TradingDay"] == self.session["TradingDay"]
                && original["SessionID"] != self.session["SessionID"]
                && original["InstrumentID"] == SYMBOL
                && original["ExchangeID"] == EXCHANGE
                && original["Direction"] == "1"
                && original["CombOffsetFlag"] == "3"
                && original["OrderStatus"] == "3"
                && original["VolumeTotal"] == 1
                && original["VolumeTraded"] == 0
                && !system.is_empty()
                && original["LimitPrice"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    == intent["LimitPrice"].as_f64()
                && today_long(&snapshot.positions)? == 1
                && snapshot
                    .positions
                    .iter()
                    .map(|row| row["ShortFrozen"].as_i64())
                    .sum::<Option<i64>>()
                    == Some(1)
                && snapshot.positions.iter().all(|row| row["LongFrozen"] == 0)
                && snapshot
                    .trades
                    .iter()
                    .all(|row| row["OrderSysID"].as_str().map(str::trim) != Some(system))
                && self.collector.can_publish_execution(revision),
            "Cold broker snapshot did not prove the same order and frozen today lot"
        );
        let client = intent["nautilus_client_order_id"]
            .as_str()
            .context("No original client id")?;
        self.recovered_client = Some(client.to_owned());
        for order in &snapshot.orders {
            if let Some(reference) = order["OrderRef"]
                .as_str()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
            {
                self.next_ref = self.next_ref.max(reference);
            }
        }
        ensure!(
            self.md.subscribe_market_data(&[SYMBOL]) == 0,
            "Quote subscription request failed"
        );
        let expected_working = env::var("CTP_BRIDGE_CLOSE_BEFORE_ACK").as_deref() != Ok("1");
        if expected_working {
            self.publish_resume(dir, original, &snapshot, None)?;
        } else {
            self.bridge_commands = None;
            self.collector.bridge = false;
        }
        let canceled = self.cancel(71, reference, Some(original))?;
        ensure!(
            canceled["OrderStatus"] == "5" && canceled["OrderSysID"] == original["OrderSysID"],
            "Cold restart did not cancel the same order"
        );
        let (after_cancel, orders, _) = self.snapshot(90)?;
        ensure!(
            today_long(&after_cancel)? == 1
                && orders.iter().all(terminal)
                && after_cancel
                    .iter()
                    .all(|row| row["ShortFrozen"] == 0 && row["LongFrozen"] == 0),
            "Canceled order did not release the original freeze"
        );
        let flatten = self.flatten()?;
        let (finished, orders, trades) = self.snapshot(110)?;
        ensure!(
            today_long(&finished)? == 0
                && orders.iter().all(terminal)
                && real_fill(&trades, &flatten, "3"),
            "Cold restart did not verify flat cleanup"
        );
        ensure!(
            expected_working && !self.bridge_failed,
            "Cold restart needed native safety fallback"
        );
        Ok(())
    }

    fn publish_resume(
        &self,
        dir: &Path,
        original: &Value,
        snapshot: &Snapshot,
        capture_completed_ns: Option<String>,
    ) -> Result<()> {
        publish_checkpoint(
            dir,
            "fresh-query.json",
            &json!({
                "old_session":original["SessionID"],"new_login":self.session,
                "position":snapshot.positions,"orders":snapshot.orders,
                "position_detail":snapshot.details,"trades":snapshot.trades,
                "account_count":snapshot.accounts.len(),
                "fill_capture_completed_ns":capture_completed_ns,
            }),
        )
    }

    fn partial_close(&mut self, replacement: TraderConnection) -> Result<()> {
        let symbol = self.symbol;
        let scoped_today = |rows: &[Value]| today_long_for(rows, symbol, symbol != SYMBOL);
        let scoped_active = |rows: &[Value]| {
            rows.iter()
                .filter(|r| !terminal(r) && (symbol == SYMBOL || r["InstrumentID"] == symbol))
                .count()
        };
        let target = match env::var("CTP_PARTIAL_LOTS") {
            Ok(raw) => raw.parse::<i32>().context("Invalid CTP_PARTIAL_LOTS")?,
            Err(env::VarError::NotPresent) => 4,
            Err(error) => return Err(error.into()),
        };
        ensure!(
            (2..=MAX_PARTIAL_LOTS).contains(&target),
            "Partial test requires 2–12 simulated lots"
        );
        let bound = u64::try_from(target)?;
        let require_thin_bid = env::var("CTP_PARTIAL_REQUIRE_THIN_BID").as_deref() == Ok("1");
        let passive = matches!(symbol, "rb2704" | "rb2709")
            && env::var("CTP_PARTIAL_PASSIVE").as_deref() == Ok("1");
        ensure!(
            !cfg!(feature = "simnow")
                || target == if symbol == "rb2709" { 2 } else { 4 }
                    && (require_thin_bid || passive),
            "SimNow test requires its bounded lot count and a thin bid or passive limit"
        );
        let quote = self.quote()?;
        let ask = price(&quote, "AskPrice1")?;
        let limit =
            price(&quote, "UpperLimitPrice").map_or(ask + 2.0, |ceiling| (ask + 2.0).min(ceiling));
        ensure!(limit >= ask, "Invalid opening limit");
        let open = self.submit_quantity(50, b'0' as i8, b'0' as i8, limit, target)?;
        let mut close_reference = None;
        let scope = (|| -> Result<()> {
            self.wait_order(&open, true)?;
            let (opened, orders, _) = self.snapshot(60)?;
            let quantity = scoped_today(&opened)?;
            ensure!(
                quantity <= bound && scoped_active(&orders) == 0,
                "Unresolved opening order"
            );
            if quantity < 2 {
                return Ok(());
            }
            let quote = self.quote_matching(Duration::from_secs(35), |quote| {
                !require_thin_bid
                    || quote["BidVolume1"]
                        .as_u64()
                        .is_some_and(|bid| bid > 0 && bid < quantity)
            });
            let quote = match quote {
                Ok(quote) => quote,
                Err(error)
                    if require_thin_bid
                        && error.to_string() == "Timeout during selected instrument quote" =>
                {
                    self.collector.record(&json!({
                        "kind":"test_partial_observation","request_id":70,"received_ns":now_ns().to_string(),
                        "data":{"partial_observed":false,"reason":"THIN_BID_NOT_SEEN","original":quantity},
                    }))?;
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let bid = price(&quote, "BidPrice1")?;
            let close_price = if passive {
                let ask = price(&quote, "AskPrice1")?;
                if cfg!(feature = "simnow") || symbol == "rb2709" {
                    (bid + 1.0).min(ask)
                } else {
                    ask
                }
            } else {
                bid
            };
            ensure!(
                !passive || close_price > bid,
                "Passive test requires an uncrossed book"
            );
            self.collector.record(&json!({
                "kind":"test_partial_quote","request_id":70,"received_ns":now_ns().to_string(),
                "data":{"bid":bid,"bid_lots":quote["BidVolume1"],"target_lots":quantity,
                    "limit":close_price,"passive":passive},
            }))?;
            let reference = self.submit_quantity(
                70,
                b'1' as i8,
                b'3' as i8,
                close_price,
                i32::try_from(quantity)?,
            )?;
            close_reference = Some(reference.clone());
            let mut order = None;
            let result = self.collector.wait_for(
                "initial result of the bounded close",
                Duration::from_secs(if passive { 35 } else { 12 }),
                |event| {
                    if event["kind"] == "order_update"
                        && symbol_ref(&event["data"], symbol, &reference)
                    {
                        let row = &event["data"];
                        if terminal(row) || row["OrderStatus"] == "1" {
                            order = Some(row.clone());
                        }
                    }
                    order.is_some()
                },
            );
            if let Some(observed) = &order
                && observed["OrderStatus"] == "1"
            {
                let mut req = CThostFtdcQryInvestorPositionField::default();
                put(&mut req.BrokerID, &self.login.broker, "BrokerID")?;
                put(&mut req.InvestorID, &self.login.user, "InvestorID")?;
                let code = self.trader.api.req_qry_investor_position(&mut req, 80);
                let positions = self.query_rows("position", 80, code)?;
                self.replace_trader(replacement)?;
                let epoch = self.collector.execution_epoch();
                let snapshot = self.complete_snapshot(130, |_| Ok(()))?;
                let active: Vec<_> = snapshot
                    .orders
                    .iter()
                    .filter(|row| {
                        !terminal(row) && (symbol == SYMBOL || row["InstrumentID"] == symbol)
                    })
                    .collect();
                let observed_inventory = scoped_today(&positions)?;
                let replacement_inventory = scoped_today(&snapshot.positions)?;
                let frozen: Vec<_> = snapshot
                    .positions
                    .iter()
                    .filter(|r| r["InstrumentID"] == symbol)
                    .map(|r| r["ShortFrozen"].clone())
                    .collect();
                self.collector.record(&json!({
                    "kind":"test_partial_observation","request_id":130,"received_ns":now_ns().to_string(),
                    "data":{"partial_observed":true,"portion":observed["VolumeTraded"],
                        "original":quantity,"remainder":observed["VolumeTotal"],"old_position":observed_inventory,
                        "new_position":replacement_inventory,"native_short_frozen":frozen,
                        "same_order_still_partial":matches!(active.as_slice(),[row]
                            if row["OrderSysID"]==observed["OrderSysID"] && row["SessionID"]==observed["SessionID"]
                            && row["OrderStatus"]=="1" && row["VolumeTraded"]==observed["VolumeTraded"]
                            && row["VolumeTotal"]==observed["VolumeTotal"]),
                        "execution_epoch_unchanged":self.collector.can_publish_execution(epoch)}}))?;
            } else {
                self.collector.record(&json!({
                    "kind":"test_partial_observation","request_id":70,"received_ns":now_ns().to_string(),
                    "data":{"partial_observed":false,"terminal_status":order.as_ref().map(|o| &o["OrderStatus"]),
                        "callback_arrived":result.is_ok(),"original":quantity}}))?;
            }
            Ok(())
        })();
        let (positions, orders, _) = self.snapshot(90)?;
        for order in orders
            .iter()
            .filter(|r| !terminal(r) && (symbol == SYMBOL || r["InstrumentID"] == symbol))
        {
            ensure!(
                scoped_active(&orders) == 1
                    && order["InstrumentID"] == symbol
                    && order["ExchangeID"] == EXCHANGE
                    && (symbol_ref(order, symbol, &open)
                        || close_reference
                            .as_ref()
                            .is_some_and(|r| symbol_ref(order, symbol, r))),
                "Refusing cleanup of another active order"
            );
            let reference = order["OrderRef"]
                .as_str()
                .context("Missing cleanup reference")?
                .trim();
            self.cancel(91, reference, Some(order))?;
        }
        let mut remaining = scoped_today(&positions)?;
        for attempt in 0..3 {
            // Recheck before sending anything after a cancellation or a marketable close.
            let (positions, orders, _) = self.snapshot(140 + attempt * 10)?;
            remaining = scoped_today(&positions)?;
            ensure!(
                remaining <= bound && scoped_active(&orders) == 0,
                "Unexpected exposure during cleanup"
            );
            if remaining == 0 {
                break;
            }
            let quote = self.quote()?;
            let bid = price(&quote, "BidPrice1")?;
            let limit =
                price(&quote, "LowerLimitPrice").map_or(bid - 2.0, |floor| (bid - 2.0).max(floor));
            ensure!(limit <= bid, "Invalid cleanup limit");
            let reference = self.submit_quantity(
                100 + attempt * 2,
                b'1' as i8,
                b'3' as i8,
                limit,
                i32::try_from(remaining)?,
            )?;
            if self.wait_order(&reference, true).is_err() {
                self.cancel(101 + attempt * 2, &reference, None)?;
            }
        }
        let (positions, orders, _) = self.snapshot(180)?;
        ensure!(
            scoped_today(&positions)? == 0 && scoped_active(&orders) == 0,
            "Native test remained open after bounded cleanup (prior quantity {remaining})"
        );
        scope
    }
    fn yesterday_offset_control(&mut self) -> Result<()> {
        let flag = match env::var("CTP_CONTROL_CLOSE_OFFSET").as_deref() {
            Ok("4") | Err(env::VarError::NotPresent) => b'4',
            Ok("1") => b'1',
            _ => bail!("Expected CTP_CONTROL_CLOSE_OFFSET=4 or 1"),
        };
        let quote = self.quote()?;
        let ask = price(&quote, "AskPrice1")?;
        let opening =
            price(&quote, "UpperLimitPrice").map_or(ask + 2.0, |max| (ask + 2.0).min(max));
        ensure!(opening >= ask, "Invalid opening limit");
        let open = self.submit(50, b'0' as i8, b'0' as i8, opening)?;
        if let Err(error) = self.wait_order(&open, true) {
            let cancellation = self.cancel(51, &open, None);
            return Err(error.context(format!(
                "Opening cleanup cancellation completed: {}",
                cancellation.is_ok()
            )));
        }
        let outcome = self.try_yesterday_offset(flag, &open);
        let (remaining, orders, _) = self.snapshot(90)?;
        ensure!(
            orders.iter().all(terminal),
            "Unknown order still active during yesterday control cleanup"
        );
        if today_long(&remaining)? == 1 {
            self.flatten()?;
        }
        let (flat, orders, _) = self.snapshot(110)?;
        ensure!(
            today_long(&flat)? == 0 && orders.iter().all(terminal),
            "Yesterday offset control cleanup left an open position or active order"
        );
        outcome
    }

    fn try_yesterday_offset(&mut self, flag: u8, open: &str) -> Result<()> {
        let before = self.complete_snapshot(60, |_| Ok(()))?;
        ensure!(
            today_long(&before.positions)? == 1
                && before
                    .positions
                    .iter()
                    .all(|p| p["YdPosition"] == 0 && p["ShortFrozen"] == 0)
                && before.orders.iter().all(terminal)
                && real_fill(&before.trades, open, "0"),
            "Wrong-bucket control needs one confirmed unfrozen today lot and no yesterday lots"
        );
        let live_details: Vec<_> = before.details.iter().filter(|d| d["Volume"] != 0).collect();
        let [detail] = live_details.as_slice() else {
            bail!("Expected a single live opening detail");
        };
        ensure!(
            detail["OpenDate"] == self.session["TradingDay"]
                && detail["Volume"] == 1
                && before
                    .trades
                    .iter()
                    .any(|t| same_ref(t, open) && t["TradeID"] == detail["TradeID"]),
            "Opening detail is not the current simulated trade"
        );
        let quote = self.quote()?;
        let bid = price(&quote, "BidPrice1")?;
        let limit =
            price(&quote, "LowerLimitPrice").map_or(bid - 2.0, |lower| (bid - 2.0).max(lower));
        ensure!(limit <= bid, "Invalid closing limit");
        let reference = self.submit(70, b'1' as i8, flag as i8, limit)?;
        self.collector.observed_rejection = Some((70, reference.clone()));
        let mut rejection = None;
        let mut callback = None;
        let observed =
            self.collector
                .wait_for("wrong-bucket outcome", Duration::from_secs(8), |e| {
                    if matches!(e["kind"].as_str(), Some("insert_response" | "insert_error"))
                        && e["request_id"] == 70
                        && let Some(code) = e["error_id"].as_i64().filter(|code| *code != 0)
                    {
                        rejection = Some(code);
                    }
                    if e["kind"] == "order_update"
                        && same_ref(&e["data"], &reference)
                        && terminal(&e["data"])
                    {
                        callback = Some(e["data"]["OrderStatus"].clone());
                    }
                    rejection.is_some() || callback.is_some()
                });
        match observed {
            Err(error) if error.to_string() != "Timeout during wrong-bucket outcome" => {
                return Err(error);
            }
            _ => {}
        }
        let snapshot = self.complete_snapshot(80, |_| Ok(()))?;
        let quantity = today_long(&snapshot.positions)?;
        let orders: Vec<_> = snapshot
            .orders
            .iter()
            .filter(|row| same_ref(row, &reference))
            .collect();
        let fills: Vec<_> = snapshot
            .trades
            .iter()
            .filter(|row| same_ref(row, &reference))
            .collect();
        ensure!(
            quantity <= 1
                && orders.len() <= 1
                && fills.len() <= 1
                && snapshot
                    .orders
                    .iter()
                    .all(|row| terminal(row) || same_ref(row, &reference)),
            "Unexpected order or inventory during wrong-bucket control"
        );
        let disposition = if let Some(order) = orders.iter().copied().find(|order| !terminal(order))
        {
            self.cancel(71, &reference, Some(order))?;
            "WORKING_ORDER_CANCELED"
        } else if matches!(fills.as_slice(), [fill] if fill["Volume"]==1) {
            ensure!(
                quantity == 0 && rejection.is_none(),
                "Unexpected inventory or rejection for a filled wrong-bucket order"
            );
            "WRONG_BUCKET_FILLED"
        } else if rejection.is_some() {
            ensure!(
                quantity == 1 && fills.is_empty(),
                "Rejected order changed position"
            );
            "REJECTED"
        } else {
            ensure!(
                quantity == 1 && fills.is_empty(),
                "Missing actual close execution"
            );
            "NO_DEFINITIVE_REJECTION"
        };
        self.collector.record(&json!({"kind":"test_yesterday_offset","request_id":70,
            "received_ns":now_ns().to_string(),
            "data":{"requested_offset":char::from(flag),"disposition":disposition,"error_id":rejection,
                "order_callback_status":callback, "queried_order_status":orders.first().map(|o|&o["OrderStatus"]),
                "queried_trade_offset":fills.first().map(|f|&f["OffsetFlag"]),"today_after_attempt":quantity,
                "trading_day":self.session["TradingDay"]}}))
    }
}

fn same_ref(row: &Value, reference: &str) -> bool {
    symbol_ref(row, SYMBOL, reference)
}

fn symbol_ref(row: &Value, symbol: &str, reference: &str) -> bool {
    row["InstrumentID"] == symbol
        && row["OrderRef"]
            .as_str()
            .is_some_and(|r| r.trim() == reference)
}

fn terminal(row: &Value) -> bool {
    matches!(row["OrderStatus"].as_str(), Some("0" | "2" | "4" | "5"))
        || row["OrderSubmitStatus"] == "4"
}

fn today_long(positions: &[Value]) -> Result<u64> {
    today_long_for(positions, SYMBOL, false)
}

fn today_long_for(positions: &[Value], symbol: &str, scoped: bool) -> Result<u64> {
    let mut actual = 0;
    for position in positions {
        if scoped && position["InstrumentID"] != symbol {
            continue;
        }
        let size = position["Position"]
            .as_u64()
            .context("Missing position size")?;
        if size == 0 {
            continue;
        }
        ensure!(
            position["InstrumentID"] == symbol
                && position["ExchangeID"] == EXCHANGE
                && position["PosiDirection"] == "2"
                && position["HedgeFlag"] == "1"
                && position["TodayPosition"].as_u64() == Some(size),
            "Unexpected position outside the test's long today inventory"
        );
        actual += size;
    }
    Ok(actual)
}

// Position quantities only: costs, margins and marks may change while old
// positions remain intact. SHFE's separate today/history buckets are required.
#[cfg(feature = "simnow")]
fn commission_inventory(rows: &[Value], day: &Value) -> Result<(Vec<String>, u64)> {
    let mut preserved = Vec::new();
    let mut keys = HashSet::new();
    let mut today = 0_u64;
    for row in rows {
        let qty = row["Position"].as_u64().context("Missing position quantity")?;
        ensure!(row["LongFrozen"].as_u64() == Some(0) && row["ShortFrozen"].as_u64() == Some(0),
            "Commission test requires no frozen positions");
        if qty == 0 {
            ensure!(row["TodayPosition"].as_u64() == Some(0), "Inconsistent zero position");
            continue; // YdPosition can retain the opening-day quantity on an empty row.
        }
        let symbol = row["InstrumentID"].as_str().filter(|s| !s.is_empty()).context("Missing position instrument")?;
        ensure!(row["TradingDay"] == *day && row["ExchangeID"] == EXCHANGE
            && matches!(row["PosiDirection"].as_str(), Some("2" | "3"))
            && row["HedgeFlag"].as_str().is_some_and(|s| !s.is_empty())
            && row["InvestUnitID"].is_string(),
            "Unsupported commission baseline position scope");
        let date = row["PositionDate"].as_str().context("Missing position date")?;
        ensure!(match date {
            "1" => row["TodayPosition"].as_u64() == Some(qty),
            "2" => row["TodayPosition"].as_u64() == Some(0),
            _ => false,
        } && row["YdPosition"].as_u64().is_some(), "Invalid SHFE position bucket");
        let key = serde_json::to_string(&json!([symbol, row["PosiDirection"], row["HedgeFlag"],
            date, row["InvestUnitID"]]))?;
        ensure!(keys.insert(key.clone()), "Duplicate commission position bucket");
        if symbol == SYMBOL && date == "1" && row["PosiDirection"] == "2"
            && row["HedgeFlag"] == "1" && row["InvestUnitID"] == ""
        {
            today = qty;
        } else {
            preserved.push(serde_json::to_string(&json!([key, qty, row["TodayPosition"], row["YdPosition"]]))?);
        }
    }
    preserved.sort_unstable();
    Ok((preserved, today))
}

#[cfg(feature = "simnow")]
fn commission_trade_map(rows: &[Value]) -> Result<std::collections::BTreeMap<[String; 4], &Value>> {
    let mut result = std::collections::BTreeMap::new();
    for row in rows {
        let mut key: [String; 4] = Default::default();
        for (part, name) in key.iter_mut().zip(["TradingDay", "ExchangeID", "InstrumentID", "TradeID"]) {
            *part = row[name].as_str().map(str::trim).filter(|s| !s.is_empty())
                .context("Missing commission trade identity")?.to_owned();
        }
        ensure!(result.insert(key, row).is_none(), "Duplicate commission trade identity");
    }
    Ok(result)
}

#[cfg(feature = "simnow")]
fn commission_new_fills(previous: &[Value], snapshot: &Snapshot, reference: &str,
    session: &Value, direction: &str, offset: &str) -> Result<u64>
{
    let old = commission_trade_map(previous)?;
    let current = commission_trade_map(&snapshot.trades)?;
    ensure!(old.iter().all(|(k, v)| current.get(k) == Some(v)), "Previous trade facts changed");
    let orders = snapshot.orders.iter().filter(|r| same_ref(r, reference) && r["ExchangeID"] == EXCHANGE
        && r["FrontID"] == session["FrontID"] && r["SessionID"] == session["SessionID"]).collect::<Vec<_>>();
    ensure!(orders.len() == 1, "Commission order identity ambiguous");
    let sys = orders[0]["OrderSysID"].as_str().map(str::trim).filter(|s| !s.is_empty())
        .context("Missing commission order system ID")?;
    let mut quantity = 0_u64;
    for (key, trade) in current {
        if old.contains_key(&key) { continue; }
        ensure!(trade["TradingDay"] == session["TradingDay"] && trade["ExchangeID"] == EXCHANGE
            && same_ref(trade, reference) && trade["OrderSysID"].as_str().map(str::trim) == Some(sys)
            && trade["HedgeFlag"] == "1" && trade["Direction"] == direction && trade["OffsetFlag"] == offset,
            "Unrelated or unproven commission fill; stop and inspect account");
        let q = trade["Volume"].as_u64().filter(|q| *q > 0).context("Missing fill quantity")?;
        quantity = quantity.checked_add(q).context("Trade quantity overflow")?;
    }
    Ok(quantity)
}

#[cfg(all(test, feature = "simnow"))]
#[test]
fn commission_inventory_preserves_observed_history() {
    let day = json!("20261211");
    let position = |symbol, direction, date, qty, today, yd| json!({
        "InstrumentID":symbol,"ExchangeID":"SHFE","TradingDay":day,
        "PosiDirection":direction,"HedgeFlag":"1","PositionDate":date,
        "Position":qty,"TodayPosition":today,"YdPosition":yd,
        "LongFrozen":0,"ShortFrozen":0,"InvestUnitID":""
    });
    let before = vec![position("bu2701","2","2",1,0,1),
        position("rb2701","2","2",2,0,2), position("hc2701","3","2",1,0,1)];
    let (baseline, today) = commission_inventory(&before, &day).unwrap();
    assert_eq!(today, 0);
    let mut opened = before.clone();
    opened.push(position("rb2701","2","1",2,2,0));
    assert_eq!(commission_inventory(&opened,&day).unwrap(), (baseline.clone(),2));
    opened[3]["Position"] = json!(0);
    opened[3]["TodayPosition"] = json!(0);
    assert_eq!(commission_inventory(&opened,&day).unwrap(), (baseline.clone(),0));
    opened[1]["Position"] = json!(1);
    assert_ne!(commission_inventory(&opened,&day).unwrap().0, baseline);
    opened[0]["LongFrozen"] = json!(1);
    assert!(commission_inventory(&opened,&day).is_err());
    let mut duplicate = before.clone();
    duplicate.push(before[0].clone());
    assert!(commission_inventory(&duplicate,&day).is_err());
}

fn price(quote: &Value, name: &str) -> Result<f64> {
    let price = quote[name]
        .as_str()
        .context("Missing quote price")?
        .parse::<f64>()?;
    ensure!(
        price.is_finite() && (0.0..100_000_000.0).contains(&price) && price > 0.0,
        "Invalid quote {name}"
    );
    Ok(price)
}

fn real_fill(trades: &[Value], reference: &str, offset: &str) -> bool {
    let matched: Vec<_> = trades.iter().filter(|t| same_ref(t, reference)).collect();
    matches!(matched.as_slice(), [t] if t["OffsetFlag"] == offset && t["Volume"] == 1)
}

// Diagnostic fields may differ across callbacks; collect them rather than
// interrupting the bounded cleanup because the experiment found a difference.
fn same_order_observation(left: &Value, right: &Value, identity_test: bool) -> bool {
    if !identity_test { return left == right; }
    let mut left = left.clone();
    let mut right = right.clone();
    for key in ["OrderRefBytes", "OriginalRequestID"] {
        if let Some(row) = left.as_object_mut() { row.remove(key); }
        if let Some(row) = right.as_object_mut() { row.remove(key); }
    }
    left == right
}

/// Selects the order experiment and its optional recovery resources.
pub(super) struct Experiment<'a> {
    pub mode: &'a str,
    pub crash_dir: Option<&'a Path>,
    pub replacement: Option<TraderConnection>,
}

pub(super) fn run(
    md: &MdApi,
    trader: TraderConnection,
    collector: &mut Collector,
    login: &Login,
    session: Value,
    submitted: &mut usize,
    experiment: Experiment<'_>,
) -> Result<()> {
    let Experiment { mode, crash_dir, mut replacement } = experiment;
    let next_ref = session["MaxOrderRef"]
        .as_str()
        .context("Missing MaxOrderRef")?
        .trim();
    let next_ref = if next_ref.is_empty() {
        0
    } else {
        next_ref.parse()?
    };
    let ownership_bridge = mode == "--ownership-ordering-test"
        && env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1");
    let bridge_commands = (matches!(mode, "--strategy-bridge-test" | "--strategy-bridge-restart")
        || ownership_bridge)
        .then(|| {
            use std::io::BufRead;
            let (tx, rx) = mpsc::sync_channel(2);
            std::thread::spawn(move || {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            rx
        });
    let identity_request_ids = match env::var("CTP_IDENTITY_REQUEST_CASE") {
        Err(env::VarError::NotPresent) => [100_050, 100_070],
        Ok(case) if mode == "--order-identity-test" => match case.as_str() {
            "duplicate-max" => [i32::MAX, i32::MAX],
            "zero-min" => [0, i32::MIN],
            "zero-only" => [0, 100_070],
            "min-only" => [100_050, i32::MIN],
            _ => bail!("Unknown CTP_IDENTITY_REQUEST_CASE"),
        },
        _ => bail!("CTP_IDENTITY_REQUEST_CASE requires --order-identity-test"),
    };
    let mut test = Test {
        symbol: SYMBOL,
        exchange: EXCHANGE,
        md,
        trader,
        collector,
        login,
        session,
        connection: "primary",
        submitted,
        next_ref,
        bridge_commands,
        bridge_failed: false,
        crash_dir: crash_dir.map(Path::to_path_buf),
        recovered_client: None,
        #[cfg(feature = "simnow")]
        memo_test: mode == "--order-memo-test",
        identity_test: mode == "--order-identity-test",
        identity_request_ids,
    };
    #[cfg(feature = "simnow")]
    if mode == "--m3-sample" {
        return m3_commission::m3_sample::run(&mut test);
    }
    #[cfg(feature = "simnow")]
    if mode == "--m3-commission-test" {
        return m3_commission::run(&mut test);
    }
    #[cfg(feature = "simnow")]
    if mode == "--m3-freeze-test" {
        return m3_commission::run_freeze(&mut test);
    }
    #[cfg(feature = "simnow")]
    if matches!(mode, "--m3-mixed-seed" | "--m3-mixed-resume") {
        return m3_commission::run_mixed(&mut test, mode == "--m3-mixed-seed");
    }
    #[cfg(feature = "simnow")]
    if matches!(mode, "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish") {
        return m3_commission::run_path(&mut test, mode);
    }
    if mode == "--strategy-bridge-restart" {
        let dir = env::var_os("CTP_BRIDGE_RESTART_DIR")
            .map(PathBuf::from)
            .context("Missing bounded restart directory")?;
        return test.resume(&dir);
    }
    if matches!(mode, "--multi-rollover-open" | "--multi-rollover-resume") {
        return multi_rollover::run(
            &mut test,
            &rollover::directory()?,
            mode == "--multi-rollover-open",
        );
    }
    if mode == "--multi-reserve-open" {
        return multi_rollover::open_reserves(&mut test, &rollover::directory()?);
    }
    if mode == "--rollover-resume" {
        return rollover::resume(&mut test, &rollover::directory()?);
    }
    if mode == "--ownership-ordering-test" {
        return ownership_ordering::run(
            &mut test,
            replacement.context("Missing separate Trader session")?,
            &rollover::directory()?,
        );
    }
    if mode == "--partial-close-test" {
        test.symbol = if cfg!(feature = "simnow") {
            if env::var("CTP_SIMNOW_INSTRUMENT").as_deref() == Ok("rb2709") {
                "rb2709"
            } else {
                "rb2704"
            }
        } else {
            match env::var("CTP_TTS_INSTRUMENT").as_deref() {
                Ok("rb2704") => "rb2704",
                Ok("rb2709") => "rb2709",
                _ => SYMBOL,
            }
        };
    }
    let scoped = test.symbol != SYMBOL;
    let (before, orders, _trades) = test.snapshot(40)?;
    if mode == "--commission-test" {
        #[cfg(feature = "simnow")]
        {
            let (_, today) = commission_inventory(&before, &test.session["TradingDay"])?;
            ensure!(today == 0 && orders.iter().all(terminal),
                "Commission test requires zero target long today inventory and no active orders");
        }
        #[cfg(not(feature = "simnow"))]
        bail!("Commission test is SimNow-only");
    } else {
        ensure!(
            today_long_for(&before, test.symbol, scoped)? == 0
                && orders
                    .iter()
                    .all(|r| terminal(r) || scoped && r["InstrumentID"] != test.symbol),
            "Test requires flat inventory and no active orders in scope"
        );
    }
    for order in &orders {
        if let Some(reference) = order["OrderRef"]
            .as_str()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
        {
            test.next_ref = test.next_ref.max(reference);
        }
    }
    let mut req = CThostFtdcQryInstrumentField::default();
    put(&mut req.InstrumentID, test.symbol, "InstrumentID")?;
    std::thread::sleep(Duration::from_millis(1100));
    let code = test.trader.api.req_qry_instrument(&mut req, 45);
    let rows = test.query_rows("instrument", 45, code)?;
    let selected: Vec<_> = rows
        .iter()
        .filter(|r| r["InstrumentID"] == test.symbol)
        .collect();
    ensure!(
        matches!(selected.as_slice(), [i] if i["ExchangeID"] == EXCHANGE && i["ProductClass"] == "1"
        && i["PriceTick"] == "1"),
        "Expected one SHFE futures definition with a 1 yuan tick"
    );
    ensure!(
        test.md.subscribe_market_data(&[test.symbol]) == 0,
        "Quote subscription request failed"
    );
    #[cfg(feature = "simnow")]
    if mode == "--commission-test" {
        return test.commission_trial(&before, &_trades);
    }
    if mode == "--rollover-open" {
        return rollover::open(&mut test, &rollover::directory()?);
    }
    if mode == "--yesterday-offset-control" {
        return test.yesterday_offset_control();
    }
    if mode == "--partial-close-test" {
        return test
            .partial_close(replacement.context("Missing replacement Trader for partial close")?);
    }

    let quote = test.quote()?;
    let ask = price(&quote, "AskPrice1")?;
    let open_price =
        price(&quote, "UpperLimitPrice").map_or(ask + 2.0, |limit| (ask + 2.0).min(limit));
    ensure!(open_price >= ask, "Upper limit below best ask");
    let open = test.submit(50, b'0' as i8, b'0' as i8, open_price)?;
    if let Err(error) = test.wait_order(&open, true) {
        let cleanup = test.cancel(51, &open, None);
        return Err(error.context(format!(
            "Opening order cancel attempt completed: {}",
            cleanup.is_ok()
        )));
    }
    let (opened, _, trades) = test.snapshot(60)?;
    ensure!(
        today_long(&opened)? == 1 && real_fill(&trades, &open, "0"),
        "Opening trade and one-lot today position did not reconcile"
    );

    let freeze_result = (|| -> Result<()> {
        let quote = test.quote()?;
        let close_before_ack =
            crash_dir.is_some() && env::var("CTP_BRIDGE_CLOSE_BEFORE_ACK").as_deref() == Ok("1");
        let limit = if close_before_ack {
            let bid = price(&quote, "BidPrice1")?;
            let limit =
                price(&quote, "LowerLimitPrice").map_or(bid - 2.0, |floor| (bid - 2.0).max(floor));
            ensure!(limit <= bid, "Lower limit above best bid");
            limit
        } else {
            let ask = price(&quote, "AskPrice1")?;
            let limit = price(&quote, "UpperLimitPrice")
                .map_or(ask + 30.0, |floor| (ask + 30.0).min(floor));
            ensure!(limit > ask, "No valid resting sell price above best ask");
            limit
        };
        let revision_before_send = test.collector.execution_epoch();
        let close = test.submit(70, b'1' as i8, b'3' as i8, limit)?;
        // After the outbound intent is fsynced, withhold broker ACK from the old Core.
        if crash_dir.is_some() {
            test.collector.bridge = false;
        }
        if close_before_ack && let Some(dir) = crash_dir {
            let delta = test.collector.execution_epoch() - revision_before_send;
            publish_checkpoint(
                dir,
                "broker-has-order.json",
                &json!({
                    "order_ref":close,"sdk_insert_return_code":0,"execution_callbacks_at_local_return":delta,
                    "received_ns":now_ns().to_string(),
                }),
            )?;
            test.bridge_commands = None;
            await_checkpoint(dir, "controller-killed", Duration::from_secs(10));
        }
        let observed = test.wait_order(&close, false);
        let mut canceled_in_query = false;
        let check = (|| -> Result<()> {
            ensure!(
                observed.as_ref().is_ok_and(|r| r["OrderStatus"] == "3"),
                "No resting close acknowledged"
            );
            if let Some(dir) = crash_dir {
                test.bridge_commands = None;
                publish_checkpoint(dir, "broker-has-order.json", &json!({"order_ref":close}))?;
                ensure!(
                    await_checkpoint(dir, "controller-killed", Duration::from_secs(10)),
                    "Controller crash handshake timed out; cleaning up natively"
                );
            }
            let (position, orders, _) = test.snapshot(80)?;
            ensure!(
                today_long(&position)? == 1
                    && orders
                        .iter()
                        .any(|r| same_ref(r, &close) && r["OrderStatus"] == "3"),
                "No observed active close with matching inventory"
            );
            if mode != "--working-close-fill-retry"
                && let Some(replacement) = replacement.take()
            {
                let original = observed.as_ref().expect("working order verified");
                test.replace_trader(replacement)?;
                if mode == "--working-close-query-retry" {
                    return test.retry_after_cancel(original, &close, &mut canceled_in_query);
                }
                let (recovered_positions, recovered_orders, recovered_trades) =
                    test.snapshot(130)?;
                let active: Vec<_> = recovered_orders
                    .iter()
                    .filter(|row| !terminal(row))
                    .collect();
                ensure!(
                    matches!(active.as_slice(), [row] if same_order_observation(row, original, test.identity_test)
                        && row["CombOffsetFlag"] == "3" && row["VolumeTotal"] == 1)
                        && today_long(&recovered_positions)? == 1
                        && inventory_evidence(&recovered_positions) == inventory_evidence(&position)
                        && recovered_trades.iter().all(|row| !same_ref(row, &close)),
                    "Replacement query could not reconcile original resting CloseToday"
                );
                if let Some(dir) = crash_dir {
                    publish_checkpoint(
                        dir,
                        "fresh-query.json",
                        &json!({
                            "old_session":original["SessionID"],"new_login":test.session,
                            "position":recovered_positions,"orders":recovered_orders,
                        }),
                    )?;
                    ensure!(
                        await_checkpoint(dir, "recovery-finished", Duration::from_secs(15)),
                        "Recovery node did not finish before native cleanup deadline"
                    );
                }
            }
            Ok(())
        })();
        if !canceled_in_query && !observed.as_ref().is_ok_and(terminal) {
            let canceled = test.cancel(71, &close, observed.as_ref().ok())?;
            ensure!(
                canceled["OrderStatus"] == "5",
                "Resting close did not finish as Canceled"
            );
        }
        check
    })();

    let (after_cancel, orders, _) = test.snapshot(90)?;
    ensure!(
        orders.iter().all(terminal),
        "An order remains active; refusing another submission"
    );
    if today_long(&after_cancel)? == 1 {
        let flatten = if mode == "--working-close-fill-retry" && freeze_result.is_ok() {
            test.replace_trader(replacement.context("Missing replacement Trader for fill test")?)?;
            test.retry_after_fill()?
        } else {
            test.flatten()?
        };
        let (finished, orders, trades) = test.snapshot(110)?;
        ensure!(
            today_long(&finished)? == 0
                && orders.iter().all(terminal)
                && real_fill(&trades, &flatten, "3"),
            "Cleanup did not verify a flat account with a CloseToday trade"
        );
    }
    freeze_result?;
    ensure!(
        !test.bridge_failed,
        "Strategy-command chain failed and native bounded cleanup ran"
    );
    if crash_dir.is_none() {
        println!("TTS one-lot open, resting CloseToday, cancel and flat cleanup verified");
    }
    Ok(())
}
