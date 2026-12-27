//! Native callbacks emit owned, redacted evidence into the bounded sink.

use super::*;

#[derive(Clone)]
pub(super) struct Sink {
    pub(super) domain: &'static str,
    pub(super) connection: &'static str,
    pub(super) tx: SyncSender<Value>,
    pub(super) failed: Arc<AtomicBool>,
    pub(super) execution_ingress: Option<Arc<AtomicU64>>,
    pub(super) expected_identity: Option<Arc<(String, String)>>,
}

// Compare inside the callback; never emit raw account or investor identifiers.
pub(super) fn identity_relation(raw: &[i8], expected: Option<&str>) -> &'static str {
    let actual = text(raw);
    if actual.is_empty() {
        "EMPTY"
    } else {
        match expected {
            Some(value) if actual == value => "MATCH",
            Some(_) => "DIFFERENT",
            None => "UNVERIFIED",
        }
    }
}

pub(super) static SETTLEMENT_BODY: std::sync::OnceLock<std::sync::Mutex<fs::File>> =
    std::sync::OnceLock::new();
impl Sink {
    fn identity(&self, broker: &[i8], subject: &[i8]) -> Value {
        let expected = self.expected_identity.as_deref();
        json!({
            "broker": identity_relation(broker, expected.map(|e| e.0.as_str())),
            "subject_vs_login_user": identity_relation(subject, expected.map(|e| e.1.as_str()))
        })
    }

    pub(super) fn emit(
        &self,
        kind: &str,
        request: Option<i32>,
        last: Option<bool>,
        info: Option<&CThostFtdcRspInfoField>,
        data: Option<Value>,
    ) {
        if self.domain == "Trader"
            && matches!(kind, "order_update" | "trade_update" | "front_disconnected")
            && let Some(ingress) = &self.execution_ingress
        {
            ingress.fetch_add(1, Ordering::AcqRel);
        }
        let event = json!({"domain":self.domain,"connection":self.connection,"kind":kind,"received_ns":now_ns().to_string(),
            "request_id":request,"is_last":last,"error_id":info.map(|i| i.ErrorID),"data":data});
        if self.tx.try_send(event).is_err() {
            self.failed.store(true, Ordering::Release);
        }
    }
}

pub(super) struct MdCallbacks(pub(super) Sink);

impl MdSpi for MdCallbacks {
    fn on_front_connected(&mut self) {
        self.0.emit("front_connected", None, None, None, None);
    }
    fn on_front_disconnected(&mut self, reason: i32) {
        self.0.emit(
            "front_disconnected",
            None,
            None,
            None,
            Some(json!({"reason":reason})),
        );
    }
    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "login",
            Some(id),
            Some(last),
            info,
            login.map(|r| {
                let mut data = login_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.UserID);
                data
            }),
        );
    }
    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.0.emit("error", Some(id), Some(last), info, None);
    }
    fn on_rsp_sub_market_data(
        &mut self,
        item: Option<&CThostFtdcSpecificInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "subscribe",
            Some(id),
            Some(last),
            info,
            item.map(|i| json!({"InstrumentID":text(&i.InstrumentID)})),
        );
    }
    fn on_rtn_depth_market_data(&mut self, tick: Option<&CThostFtdcDepthMarketDataField>) {
        self.0
            .emit("quote_snapshot", None, None, None, tick.map(depth_data));
    }
}

fn depth_data(t: &CThostFtdcDepthMarketDataField) -> Value {
    json!({
        "InstrumentID":text(&t.InstrumentID),"ExchangeID":text(&t.ExchangeID),
        "TradingDay":text(&t.TradingDay),"ActionDay":text(&t.ActionDay),
        "UpdateTime":text(&t.UpdateTime),"UpdateMillisec":t.UpdateMillisec,
        "BidPrice1":t.BidPrice1.to_string(),"AskPrice1":t.AskPrice1.to_string(),
        "BidVolume1":t.BidVolume1,"AskVolume1":t.AskVolume1,
        "UpperLimitPrice":t.UpperLimitPrice.to_string(),"LowerLimitPrice":t.LowerLimitPrice.to_string(),
        "LastPrice":t.LastPrice.to_string(),"Volume":t.Volume,"Turnover":t.Turnover.to_string(),
        "OpenPrice":t.OpenPrice.to_string(),"HighestPrice":t.HighestPrice.to_string(),
        "LowestPrice":t.LowestPrice.to_string(),"ClosePrice":t.ClosePrice.to_string(),
        "SettlementPrice":t.SettlementPrice.to_string(),"OpenInterest":t.OpenInterest.to_string(),
        "PreSettlementPrice":t.PreSettlementPrice.to_string(),"PreClosePrice":t.PreClosePrice.to_string(),
        "PreOpenInterest":t.PreOpenInterest.to_string()
    })
}

fn login_data(l: &CThostFtdcRspUserLoginField) -> Value {
    json!({"account_alias":"A","TradingDay":text(&l.TradingDay),"FrontID":l.FrontID,"SessionID":l.SessionID,"MaxOrderRef":text(&l.MaxOrderRef)})
}

pub(super) fn login_completed(event: &Value, domain: &str, request_id: i32) -> bool {
    // SimNow 6.7.13 returned zero for MD login despite request ID 2.
    // The collector has only one MD login in flight on its fresh API instance.
    let matches_request =
        event["request_id"] == request_id || (domain == "MD" && event["request_id"] == 0);
    event["domain"] == domain
        && event["kind"] == "login"
        && matches_request
        && event["is_last"] == true
        && !event["data"].is_null()
}

pub(super) struct TraderCallbacks(pub(super) Sink);
impl TraderSpi for TraderCallbacks {
    fn on_rtn_private_seq_no(&mut self, seq_no: i32) {
        if native_diagnostics() {
            // This is a pre-processing notification, not a delivery/commit ACK.
            self.0.emit(
                "private_sequence",
                None,
                None,
                None,
                Some(json!({"SequenceNo":seq_no,"boundary":"BEFORE_PRIVATE_PROCESSING"})),
            );
        }
    }
    fn on_front_connected(&mut self) {
        self.0.emit("front_connected", None, None, None, None);
    }
    fn on_front_disconnected(&mut self, reason: i32) {
        self.0.emit(
            "front_disconnected",
            None,
            None,
            None,
            Some(json!({"reason":reason})),
        );
    }
    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "login",
            Some(id),
            Some(last),
            info,
            login.map(|r| {
                let mut data = login_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.UserID);
                data
            }),
        );
    }

    fn on_rsp_authenticate(
        &mut self,
        response: Option<&CThostFtdcRspAuthenticateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "authenticate",
            Some(id),
            Some(last),
            info,
            response.map(|_| json!({"account_alias":"A"})),
        );
    }
    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.0.emit("error", Some(id), Some(last), info, None);
    }
    fn on_rsp_qry_trading_account(
        &mut self,
        row: Option<&CThostFtdcTradingAccountField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("account", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","CurrencyID":text(&r.CurrencyID),"TradingDay":text(&r.TradingDay),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.AccountID),
            "identity_subject":"AccountID",
            "Balance":r.Balance.to_string(),"Available":r.Available.to_string(),"CurrMargin":r.CurrMargin.to_string(),
            "FrozenMargin":r.FrozenMargin.to_string(),"FrozenCash":r.FrozenCash.to_string(),"FrozenCommission":r.FrozenCommission.to_string(),
            "Commission":r.Commission.to_string(),"CloseProfit":r.CloseProfit.to_string(),"PositionProfit":r.PositionProfit.to_string(),
            "PreBalance":r.PreBalance.to_string(),"PreMargin":r.PreMargin.to_string(),
            "Deposit":r.Deposit.to_string(),"Withdraw":r.Withdraw.to_string(),
            "CashIn":r.CashIn.to_string(),"SettlementID":r.SettlementID
        })));
    }
    fn on_rsp_qry_investor_position(
        &mut self,
        row: Option<&CThostFtdcInvestorPositionField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("position", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),"identity_subject":"InvestorID",
            "TradingDay":text(&r.TradingDay),"PosiDirection":flag(r.PosiDirection),"HedgeFlag":flag(r.HedgeFlag),"PositionDate":flag(r.PositionDate),
            "Position":r.Position,"YdPosition":r.YdPosition,"TodayPosition":r.TodayPosition,
            "OpenVolume":r.OpenVolume,"CloseVolume":r.CloseVolume,
            "CombPosition":r.CombPosition,"TasPosition":r.TasPosition,
            "LongFrozen":r.LongFrozen,"ShortFrozen":r.ShortFrozen,
            "PositionCost":r.PositionCost.to_string(),"OpenCost":r.OpenCost.to_string(),
            "PreSettlementPrice":r.PreSettlementPrice.to_string(),"SettlementPrice":r.SettlementPrice.to_string(),
            "PositionProfit":r.PositionProfit.to_string(),"CloseProfit":r.CloseProfit.to_string(),
            "UseMargin":r.UseMargin.to_string(),"SettlementID":r.SettlementID,
            "Commission":r.Commission.to_string(),"FrozenCommission":r.FrozenCommission.to_string(),
            "InvestUnitID":text(&r.InvestUnitID)
        })));
    }
    fn on_rsp_qry_order(
        &mut self,
        row: Option<&CThostFtdcOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "order",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                let mut data = order_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
                data["identity_subject"] = json!("InvestorID");
                data
            }),
        );
    }
    fn on_rsp_qry_investor_position_detail(
        &mut self,
        row: Option<&CThostFtdcInvestorPositionDetailField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("position_detail", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),"identity_subject":"InvestorID",
            "TradingDay":text(&r.TradingDay),"OpenDate":text(&r.OpenDate),"TradeID":text(&r.TradeID),
            "Direction":flag(r.Direction),"HedgeFlag":flag(r.HedgeFlag),"InvestUnitID":text(&r.InvestUnitID),
            "TradeType":flag(r.TradeType),"SpecPosiType":flag(r.SpecPosiType),"CombInstrumentID":text(&r.CombInstrumentID),
            "Volume":r.Volume,"CloseVolume":r.CloseVolume,"TimeFirstVolume":r.TimeFirstVolume
        })));
    }
    fn on_rsp_qry_trade(
        &mut self,
        row: Option<&CThostFtdcTradeField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "trade",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                let mut data = trade_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
                data["identity_subject"] = json!("InvestorID");
                data
            }),
        );
    }
    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        self.0.emit(
            "order_update",
            None,
            None,
            None,
            row.map(|r| {
                let mut data = order_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
                data["identity_subject"] = json!("InvestorID");
                data
            }),
        );
    }
    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        self.0.emit(
            "trade_update",
            None,
            None,
            None,
            row.map(|r| {
                let mut data = trade_data(r);
                data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
                data["identity_subject"] = json!("InvestorID");
                data
            }),
        );
    }
    fn on_rsp_order_insert(
        &mut self,
        order: Option<&CThostFtdcInputOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "insert_response",
            Some(id),
            Some(last),
            info,
            order.map(|o| {
                #[allow(unused_mut)]
                let mut data = json!({"OrderRef":text(&o.OrderRef)});

                capture_memo(&mut data, &o.OrderMemo);
                capture_order_request(&mut data, &o.OrderRef, o.RequestID);
                data
            }),
        );
    }
    fn on_err_rtn_order_insert(
        &mut self,
        order: Option<&CThostFtdcInputOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
    ) {
        self.0.emit(
            "insert_error",
            order.map(|o| o.RequestID),
            None,
            info,
            order.map(|o| {
                #[allow(unused_mut)]
                let mut data = json!({"OrderRef":text(&o.OrderRef)});

                capture_memo(&mut data, &o.OrderMemo);
                capture_order_request(&mut data, &o.OrderRef, o.RequestID);
                data
            }),
        );
    }
    fn on_rsp_order_action(
        &mut self,
        action: Option<&CThostFtdcInputOrderActionField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "cancel_response",
            Some(id),
            Some(last),
            info,
            action.map(|a| json!({"OrderRef":text(&a.OrderRef)})),
        );
    }
    fn on_err_rtn_order_action(
        &mut self,
        action: Option<&CThostFtdcOrderActionField>,
        info: Option<&CThostFtdcRspInfoField>,
    ) {
        self.0.emit(
            "cancel_error",
            action.map(|a| a.RequestID),
            None,
            info,
            action.map(|a| json!({"OrderRef":text(&a.OrderRef)})),
        );
    }

    fn on_rsp_qry_depth_market_data(
        &mut self,
        row: Option<&CThostFtdcDepthMarketDataField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "survey_depth",
            Some(id),
            Some(last),
            info,
            row.map(depth_data),
        );
    }
    fn on_rsp_qry_instrument(
        &mut self,
        row: Option<&CThostFtdcInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("instrument", Some(id), Some(last), info, row.map(|r| json!({"InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "ProductID":text(&r.ProductID),"ProductClass":flag(r.ProductClass),"OpenDate":text(&r.OpenDate),"ExpireDate":text(&r.ExpireDate),
            "IsTrading":r.IsTrading,"InstLifePhase":flag(r.InstLifePhase),
            "DeliveryYear":r.DeliveryYear,"DeliveryMonth":r.DeliveryMonth,
            "MinLimitOrderVolume":r.MinLimitOrderVolume,"MaxLimitOrderVolume":r.MaxLimitOrderVolume,
            "MinMarketOrderVolume":r.MinMarketOrderVolume,"MaxMarketOrderVolume":r.MaxMarketOrderVolume,
            "VolumeMultiple":r.VolumeMultiple,"PriceTick":r.PriceTick.to_string(),"PositionDateType":flag(r.PositionDateType)})));
    }
    fn on_rsp_settlement_info_confirm(
        &mut self,
        row: Option<&CThostFtdcSettlementInfoConfirmField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "settlement_confirmation",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                json!({
                    "account_alias":"A", "ConfirmDate":text(&r.ConfirmDate),
                    "SettlementID":r.SettlementID,
                })
            }),
        );
    }

    fn on_rsp_qry_settlement_info_confirm(
        &mut self,
        row: Option<&CThostFtdcSettlementInfoConfirmField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "settlement_confirmation_status",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                json!({
                    "identity_evidence":self.0.identity(&r.BrokerID, &r.InvestorID),
                    "account_vs_login_user":identity_relation(&r.AccountID,
                        self.0.expected_identity.as_deref().map(|e| e.1.as_str())),
                    "CurrencyID":text(&r.CurrencyID),
                    "ConfirmDate":text(&r.ConfirmDate),
                    "ConfirmTime":text(&r.ConfirmTime),
                    "SettlementID":r.SettlementID,
                })
            }),
        );
    }
    fn on_rsp_qry_settlement_info(
        &mut self,
        row: Option<&CThostFtdcSettlementInfoField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "settlement_statement",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                let content: Vec<u8> = r
                    .Content
                    .iter()
                    .take_while(|&&byte| byte != 0)
                    .map(|&byte| byte as u8)
                    .collect();
                if id == 17
                    && let Some(body) = SETTLEMENT_BODY.get()
                    && !body
                        .lock()
                        .is_ok_and(|mut file| file.write_all(&content).is_ok())
                {
                    self.0.failed.store(true, Ordering::Release);
                }
                json!({
                    "account_alias":"A", "TradingDay":text(&r.TradingDay),
                    "CurrencyID":text(&r.CurrencyID),
                    "SettlementID":r.SettlementID,"SequenceNo":r.SequenceNo,
                    "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),
                    "account_vs_login_user":identity_relation(&r.AccountID,
                        self.0.expected_identity.as_deref().map(|e| e.1.as_str())),
                    "content_bytes":content.len(),
                    "content_sha256":format!("{:x}", Sha256::digest(&content)),
                })
            }),
        );
    }
    fn on_rsp_qry_instrument_margin_rate(
        &mut self,
        row: Option<&CThostFtdcInstrumentMarginRateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("margin_rate", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "InvestorRange":flag(r.InvestorRange),"HedgeFlag":flag(r.HedgeFlag),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),"identity_subject":"InvestorID",
            "InvestUnitID":text(&r.InvestUnitID),"IsRelative":r.IsRelative,
            "LongMarginRatioByMoney":r.LongMarginRatioByMoney.to_string(),
            "LongMarginRatioByVolume":r.LongMarginRatioByVolume.to_string(),
            "ShortMarginRatioByMoney":r.ShortMarginRatioByMoney.to_string(),
            "ShortMarginRatioByVolume":r.ShortMarginRatioByVolume.to_string(),
        })));
    }

    fn on_rsp_qry_broker_trading_params(
        &mut self,
        row: Option<&CThostFtdcBrokerTradingParamsField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit(
            "broker_trading_params",
            Some(id),
            Some(last),
            info,
            row.map(|r| {
                json!({
                    "account_alias":"A", "CurrencyID":text(&r.CurrencyID),
                    "MarginPriceType":flag(r.MarginPriceType), "Algorithm":flag(r.Algorithm),
                    "AvailIncludeCloseProfit":flag(r.AvailIncludeCloseProfit),
                    "OptionRoyaltyPriceType":flag(r.OptionRoyaltyPriceType),
                })
            }),
        );
    }

    fn on_rsp_qry_instrument_order_comm_rate(
        &mut self,
        row: Option<&CThostFtdcInstrumentOrderCommRateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("order_commission_rate", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "InvestorRange":flag(r.InvestorRange),"HedgeFlag":flag(r.HedgeFlag),
            "InvestUnitID":text(&r.InvestUnitID),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),"identity_subject":"InvestorID",
            "OrderCommByVolume":r.OrderCommByVolume.to_string(),
            "OrderActionCommByVolume":r.OrderActionCommByVolume.to_string(),
            "OrderCommByTrade":r.OrderCommByTrade.to_string(),
            "OrderActionCommByTrade":r.OrderActionCommByTrade.to_string()
        })));
    }

    fn on_rsp_qry_instrument_commission_rate(
        &mut self,
        row: Option<&CThostFtdcInstrumentCommissionRateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("commission_rate", Some(id), Some(last), info, row.map(|r| json!({
            "account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
            "InvestorRange":flag(r.InvestorRange),"BizType":flag(r.BizType),"InvestUnitID":text(&r.InvestUnitID),
            "identity_evidence":self.0.identity(&r.BrokerID,&r.InvestorID),"identity_subject":"InvestorID",
            "OpenRatioByMoney":r.OpenRatioByMoney.to_string(),"OpenRatioByVolume":r.OpenRatioByVolume.to_string(),
            "CloseRatioByMoney":r.CloseRatioByMoney.to_string(),"CloseRatioByVolume":r.CloseRatioByVolume.to_string(),
            "CloseTodayRatioByMoney":r.CloseTodayRatioByMoney.to_string(),"CloseTodayRatioByVolume":r.CloseTodayRatioByVolume.to_string()
        })));
    }
}

fn capture_memo(data: &mut Value, memo: &[i8]) {
    if env::var("CTP_CAPTURE_ORDER_MEMO").as_deref() == Ok("1") {
        // Exact bytes up to the first NUL, without lossy text decoding.
        let bytes: Vec<u8> = memo
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| *b as u8)
            .collect();
        data["OrderMemoBytes"] = json!(bytes);
    }
}
fn capture_order_reference(data: &mut Value, reference: &[i8]) {
    if env::var("CTP_CAPTURE_ORDER_IDENTITY").as_deref() == Ok("1") {
        let bytes: Vec<u8> = reference
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| *b as u8)
            .collect();
        data["OrderRefBytes"] = json!(bytes);
    }
}
fn capture_order_request(data: &mut Value, reference: &[i8], request: i32) {
    capture_order_reference(data, reference);
    if env::var("CTP_CAPTURE_ORDER_IDENTITY").as_deref() == Ok("1") {
        data["OriginalRequestID"] = json!(request);
    }
}
fn order_data(r: &CThostFtdcOrderField) -> Value {
    #[allow(unused_mut)]
    let mut data = json!({"account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
        "TradingDay":text(&r.TradingDay),"OrderRef":text(&r.OrderRef),"OrderSysID":text(&r.OrderSysID),
        "FrontID":r.FrontID,"SessionID":r.SessionID,"Direction":flag(r.Direction),
        "CombOffsetFlag":text(&r.CombOffsetFlag),"CombHedgeFlag":text(&r.CombHedgeFlag),"InvestUnitID":text(&r.InvestUnitID),
        "OrderStatus":flag(r.OrderStatus),"OrderSubmitStatus":flag(r.OrderSubmitStatus),
        "InsertDate":text(&r.InsertDate),"InsertTime":text(&r.InsertTime),"CancelTime":text(&r.CancelTime),
        "OrderPriceType":flag(r.OrderPriceType),"TimeCondition":flag(r.TimeCondition),"VolumeCondition":flag(r.VolumeCondition),
        "ContingentCondition":flag(r.ContingentCondition),"ForceCloseReason":flag(r.ForceCloseReason),
        "IsAutoSuspend":r.IsAutoSuspend,"UserForceClose":r.UserForceClose,
        "VolumeTotalOriginal":r.VolumeTotalOriginal,"VolumeTraded":r.VolumeTraded,"VolumeTotal":r.VolumeTotal,"LimitPrice":r.LimitPrice.to_string()});

    capture_memo(&mut data, &r.OrderMemo);
    capture_order_request(&mut data, &r.OrderRef, r.RequestID);

    if native_diagnostics() {
        data["OrderSysIDBytes"] = json!(native_id_bytes(&r.OrderSysID));
        data["OrderLocalIDBytes"] = json!(native_id_bytes(&r.OrderLocalID));
        data["SessionReqSeq"] = json!(r.SessionReqSeq);
        data["SequenceNo"] = json!(r.SequenceNo);
        data["NotifySequence"] = json!(r.NotifySequence);
        data["BrokerOrderSeq"] = json!(r.BrokerOrderSeq);
        data["UpdateTime"] = json!(text(&r.UpdateTime));
        data["ActiveTime"] = json!(text(&r.ActiveTime));
    }
    data
}
fn trade_data(r: &CThostFtdcTradeField) -> Value {
    let mut data = json!({"account_alias":"A","InstrumentID":text(&r.InstrumentID),"ExchangeID":text(&r.ExchangeID),
        "TradingDay":text(&r.TradingDay),"TradeID":text(&r.TradeID),"OrderRef":text(&r.OrderRef),"OrderSysID":text(&r.OrderSysID),
        "Direction":flag(r.Direction),"OffsetFlag":flag(r.OffsetFlag),"HedgeFlag":flag(r.HedgeFlag),
        "Volume":r.Volume,"Price":r.Price.to_string(),"TradeDate":text(&r.TradeDate),"TradeTime":text(&r.TradeTime),
        "commission_source":"ABSENT_FROM_CTP_TRADE"});
    capture_order_reference(&mut data, &r.OrderRef);

    if native_diagnostics() {
        data["TradeIDBytes"] = json!(native_id_bytes(&r.TradeID));
        data["OrderSysIDBytes"] = json!(native_id_bytes(&r.OrderSysID));
        data["OrderLocalIDBytes"] = json!(native_id_bytes(&r.OrderLocalID));
        data["SequenceNo"] = json!(r.SequenceNo);
        data["BrokerOrderSeq"] = json!(r.BrokerOrderSeq);
        data["TradeSource"] = json!(flag(r.TradeSource));
        data["InvestUnitID"] = json!(text(&r.InvestUnitID));
    }
    data
}
