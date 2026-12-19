//! CTP callback evidence collector with a separately gated TTS one-lot test.
//! Owned callback records feed one receiver; SDK threads never touch Nautilus state.
#[cfg(not(any(feature = "tts", feature = "simnow", feature = "localctp")))]
compile_error!("Enable a single SDK feature");
#[cfg(any(
    all(feature = "tts", feature = "simnow"),
    all(feature = "localctp", any(feature = "simnow", feature = "tts"))
))]
compile_error!("Build each SDK separately");

#[cfg(feature = "localctp")]
pub mod localctp;
#[cfg(not(feature = "localctp"))]
mod one_lot;
#[cfg(feature = "simnow")]
pub mod simnow;
#[cfg(feature = "simnow")]
mod fee_survey;

use std::sync::atomic::AtomicU64;

use std::{
    env, fs,
    io::{BufWriter, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
#[cfg(not(feature = "localctp"))]
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(not(feature = "localctp"))]
use std::{collections::HashSet, os::unix::fs::DirBuilderExt, path::PathBuf};

const REVISION: &str = "c116be6813aded017e155e36daf77d3dda84b33a";

#[cfg(feature = "simnow")]
fn native_diagnostics() -> bool {
    env::var("CTP_CAPTURE_NATIVE_DIAGNOSTICS").as_deref() == Ok("1")
}

#[cfg(feature = "simnow")]
fn native_id_bytes(raw: &[i8]) -> Vec<u8> {
    raw.iter().take_while(|b| **b != 0).map(|b| *b as u8).collect()
}

#[cfg(feature = "simnow")]
fn is_6713_version(version: &str) -> bool {
    version.strip_prefix("v6.7.13").is_some_and(|suffix|
        suffix.is_empty() || suffix.starts_with('_') || suffix.starts_with(' '))
}

#[cfg(feature = "tts")]
#[derive(Deserialize)]
struct Profile {
    schema_version: u32,
    binding: Binding,
    #[serde(flatten)]
    transport: TransportProfile,
    credentials: Credentials,
    execution: Execution,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct TransportProfile {
    environment_id: String,
    sdk: Sdk,
    connection: Connection,
    state: State,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct Binding {
    revision: String,
    default_features: bool,
    features: Vec<String>,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct Sdk {
    version: String,
    md_library: PathBuf,
    md_sha256: String,
    trader_library: PathBuf,
    trader_sha256: String,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct Connection {
    md_front: String,
    trader_front: String,
    #[cfg(feature = "tts")]
    broker_id_published: String,
    production_mode: bool,
}
#[cfg(feature = "tts")]
#[derive(Deserialize)]
struct Credentials {
    user_id_env: String,
    password_env: String,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct State {
    root: PathBuf,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
struct Execution {
    login_enabled: bool,
    orders_enabled: bool,
}

#[cfg(not(feature = "localctp"))]
struct Login {
    broker: String,
    user: String,
    password: String,
    #[cfg(feature = "simnow")]
    authentication: Option<(String, String)>,
}

#[cfg(feature = "simnow")]
fn authenticate(api: &TraderApi, collector: &mut Collector, login: &Login, id: i32) -> Result<()> {
    let Some((app_id, auth_code)) = &login.authentication else {
        return Ok(());
    };
    let mut request = CThostFtdcReqAuthenticateField::default();
    put(&mut request.BrokerID, &login.broker, "BrokerID")?;
    put(&mut request.UserID, &login.user, "UserID")?;
    put(&mut request.AppID, app_id, "AppID")?;
    put(&mut request.AuthCode, auth_code, "AuthCode")?;
    let status = api.req_authenticate(&mut request, id);
    request.AuthCode.fill(0);
    ensure!(
        status == 0,
        "Trader authentication request returned {status}"
    );
    collector.wait("Trader authentication", |e| {
        e["domain"] == "Trader"
            && e["kind"] == "authenticate"
            && e["request_id"] == id
            && e["is_last"] == true
            && (e["error_id"] == 0 || !e["data"].is_null())
    })
}

fn put(dst: &mut [i8], value: &str, field: &str) -> Result<()> {
    ensure!(
        value.is_ascii() && !value.as_bytes().contains(&0),
        "{field} must be ASCII without NUL"
    );
    ensure!(value.len() < dst.len(), "{field} exceeds SDK field length");
    dst.fill(0);
    for (to, from) in dst.iter_mut().zip(value.bytes()) {
        *to = from as i8;
    }
    Ok(())
}
fn text(value: &[i8]) -> String {
    // Identifiers/time fields are kept as ASCII; unexpected bytes are escaped, not replaced.
    value
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| {
            let c = c as u8;
            if c.is_ascii_graphic() || c == b' ' {
                (c as char).to_string()
            } else {
                format!("\\x{c:02x}")
            }
        })
        .collect()
}
fn flag(value: i8) -> String {
    text(&[value])
}
fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
#[cfg(feature = "tts")]
fn secret(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| {
            format!("Set {name} in the launching environment; do not pass credentials as arguments")
        })
}
fn verify_file(path: &Path, expected: &str) -> Result<()> {
    let bytes = fs::read(path).with_context(|| format!("Read library {}", path.display()))?;
    ensure!(
        format!("{:x}", Sha256::digest(bytes)) == expected,
        "Library SHA-256 mismatch: {}",
        path.display()
    );
    Ok(())
}

#[derive(Clone)]
struct Sink {
    domain: &'static str,
    connection: &'static str,
    tx: SyncSender<Value>,
    failed: Arc<AtomicBool>,
    execution_ingress: Option<Arc<AtomicU64>>,
    expected_identity: Option<Arc<(String, String)>>,
}

// Compare inside the callback; never emit raw account or investor identifiers.
fn identity_relation(raw: &[i8], expected: Option<&str>) -> &'static str {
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

static SETTLEMENT_BODY: std::sync::OnceLock<std::sync::Mutex<fs::File>> =
    std::sync::OnceLock::new();
impl Sink {
    fn identity(&self, broker: &[i8], subject: &[i8]) -> Value {
        let expected = self.expected_identity.as_deref();
        json!({
            "broker": identity_relation(broker, expected.map(|e| e.0.as_str())),
            "subject_vs_login_user": identity_relation(subject, expected.map(|e| e.1.as_str()))
        })
    }

    fn emit(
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
#[cfg(not(feature = "localctp"))]
struct MdCallbacks(Sink);
#[cfg(not(feature = "localctp"))]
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
        self.0.emit("login", Some(id), Some(last), info, login.map(|r| {
            let mut data = login_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.UserID);
            data
        }));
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
        self.0.emit("quote_snapshot", None, None, None, tick.map(depth_data));
    }
}

#[cfg(not(feature = "localctp"))]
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

fn login_completed(event: &Value, domain: &str, request_id: i32) -> bool {
    // SimNow 6.7.13 returned zero for MD login despite request ID 2.
    // The collector has only one MD login in flight on its fresh API instance.
    let matches_request = event["request_id"] == request_id
        || (cfg!(feature = "simnow") && domain == "MD" && event["request_id"] == 0);
    event["domain"] == domain
        && event["kind"] == "login"
        && matches_request
        && event["is_last"] == true
        && !event["data"].is_null()
}

struct TraderCallbacks(Sink);
impl TraderSpi for TraderCallbacks {
    #[cfg(feature = "simnow")]
    fn on_rtn_private_seq_no(&mut self, seq_no: i32) {
        if native_diagnostics() {
            // This is a pre-processing notification, not a delivery/commit ACK.
            self.0.emit("private_sequence", None, None, None,
                Some(json!({"SequenceNo":seq_no,"boundary":"BEFORE_PRIVATE_PROCESSING"})));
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
        self.0.emit("login", Some(id), Some(last), info, login.map(|r| {
            let mut data = login_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.UserID);
            data
        }));
    }
    #[cfg(any(feature = "simnow", feature = "localctp"))]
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
        self.0.emit("order", Some(id), Some(last), info, row.map(|r| {
            let mut data = order_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
            data["identity_subject"] = json!("InvestorID");
            data
        }));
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
        self.0.emit("trade", Some(id), Some(last), info, row.map(|r| {
            let mut data = trade_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
            data["identity_subject"] = json!("InvestorID");
            data
        }));
    }
    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        self.0.emit("order_update", None, None, None, row.map(|r| {
            let mut data = order_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
            data["identity_subject"] = json!("InvestorID");
            data
        }));
    }
    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        self.0.emit("trade_update", None, None, None, row.map(|r| {
            let mut data = trade_data(r);
            data["identity_evidence"] = self.0.identity(&r.BrokerID, &r.InvestorID);
            data["identity_subject"] = json!("InvestorID");
            data
        }));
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
                #[cfg(feature = "simnow")]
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
                #[cfg(feature = "simnow")]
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
    #[cfg(feature="simnow")]
    fn on_rsp_qry_depth_market_data(&mut self, row: Option<&CThostFtdcDepthMarketDataField>,
        info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.0.emit("survey_depth", Some(id), Some(last), info, row.map(depth_data));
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
    #[cfg(feature = "simnow")]
    fn on_rsp_qry_settlement_info_confirm(
        &mut self,
        row: Option<&CThostFtdcSettlementInfoConfirmField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.0.emit("settlement_confirmation_status", Some(id), Some(last), info,
            row.map(|r| json!({
                "identity_evidence":self.0.identity(&r.BrokerID, &r.InvestorID),
                "account_vs_login_user":identity_relation(&r.AccountID,
                    self.0.expected_identity.as_deref().map(|e| e.1.as_str())),
                "CurrencyID":text(&r.CurrencyID),
                "ConfirmDate":text(&r.ConfirmDate),
                "ConfirmTime":text(&r.ConfirmTime),
                "SettlementID":r.SettlementID,
            })));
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

    #[cfg(feature = "simnow")]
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
#[cfg(feature = "simnow")]
fn capture_memo(data: &mut Value, memo: &[i8]) {
    if env::var("CTP_CAPTURE_ORDER_MEMO").as_deref() == Ok("1") {
        // Exact bytes up to the first NUL, without lossy text decoding.
        let bytes: Vec<u8> = memo.iter().take_while(|b| **b != 0).map(|b| *b as u8).collect();
        data["OrderMemoBytes"] = json!(bytes);
    }
}
fn capture_order_reference(data: &mut Value, reference: &[i8]) {
    if env::var("CTP_CAPTURE_ORDER_IDENTITY").as_deref() == Ok("1") {
        let bytes: Vec<u8> = reference.iter().take_while(|b| **b != 0).map(|b| *b as u8).collect();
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
    #[cfg(feature = "simnow")]
    capture_memo(&mut data, &r.OrderMemo);
    capture_order_request(&mut data, &r.OrderRef, r.RequestID);
    #[cfg(feature = "simnow")]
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
    #[cfg(feature = "simnow")]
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

// SimNow 6.7.13 Release before Init is not safe on the measured host.
// Keep API + caller SPI together; only a returned Init permits Release.
// If setup fails before Init, retain the incomplete native generation
// until this one-shot process exits and fail the capture.
#[cfg(not(feature = "localctp"))]
struct MdConnection {
    #[cfg(not(feature = "simnow"))]
    api: MdApi,
    #[cfg(feature = "simnow")]
    api: std::mem::ManuallyDrop<MdApi>,
    #[cfg(not(feature = "simnow"))]
    _callbacks: Box<dyn MdSpi>,
    #[cfg(feature = "simnow")]
    _callbacks: std::mem::ManuallyDrop<Box<dyn MdSpi>>,
    #[cfg(feature = "simnow")]
    library_path: PathBuf,
    #[cfg(feature = "simnow")]
    initialized: std::cell::Cell<bool>,
    #[cfg(feature = "simnow")]
    failed: Arc<AtomicBool>,
}
struct TraderConnection {
    #[cfg(not(feature = "simnow"))]
    api: TraderApi,
    #[cfg(feature = "simnow")]
    api: std::mem::ManuallyDrop<TraderApi>,
    #[cfg(not(feature = "simnow"))]
    _callbacks: Box<dyn TraderSpi>,
    #[cfg(feature = "simnow")]
    _callbacks: std::mem::ManuallyDrop<Box<dyn TraderSpi>>,
    #[cfg(feature = "simnow")]
    library_path: PathBuf,
    #[cfg(feature = "simnow")]
    initialized: std::cell::Cell<bool>,
    #[cfg(feature = "simnow")]
    failed: Arc<AtomicBool>,
}

#[cfg(not(feature = "localctp"))]
impl MdConnection {
    fn init(&self) {
        #[cfg(feature = "simnow")]
        assert!(!self.initialized.get(), "MD Init cannot repeat");
        self.api.init();
        #[cfg(feature = "simnow")]
        self.initialized.set(true);
    }
}

impl TraderConnection {
    #[cfg(not(feature = "localctp"))]
    fn init(&self) {
        #[cfg(feature = "simnow")]
        assert!(!self.initialized.get(), "Trader Init cannot repeat");
        self.api.init();
        #[cfg(feature = "simnow")]
        self.initialized.set(true);
    }
}

// Match the production Adapter's original SDK lifetime contract: keep the
// native code mapped for the process lifetime, not just the API generation.
#[cfg(feature = "simnow")]
fn keep_simnow_sdk_loaded(path: &Path, library: Option<libloading::Library>) {
    use std::{collections::BTreeMap, sync::{Mutex, OnceLock}};
    static LIBRARIES: OnceLock<Mutex<BTreeMap<PathBuf, libloading::Library>>> = OnceLock::new();
    if let Some(library) = library {
        LIBRARIES.get_or_init(Mutex::default)
            .lock().unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(path.to_path_buf()).or_insert(library);
    }
}

#[cfg(feature = "simnow")]
impl Drop for MdConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!("SimNow SDK MD: BLOCKED incomplete native generation; no Release before Init");
            return;
        }
        eprintln!("SimNow SDK MD: Release begin");
        self.api.release();
        eprintln!("SimNow SDK MD: Release returned");
        // SAFETY: Init and native Release both returned; the pinned binding's
        // Drop only destroys its SPI wrapper now. The caller's trait object
        // remains alive until after that wrapper is destroyed.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.api);
            std::mem::ManuallyDrop::drop(&mut self._callbacks);
        }
    }
}

#[cfg(feature = "simnow")]
impl Drop for TraderConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!("SimNow SDK Trader: BLOCKED incomplete native generation; no Release before Init");
            return;
        }
        eprintln!("SimNow SDK Trader: Release begin");
        self.api.release();
        eprintln!("SimNow SDK Trader: Release returned");
        // SAFETY: Init and native Release both returned; the pinned binding's
        // Drop only destroys its SPI wrapper now. The caller's trait object
        // remains alive until after that wrapper is destroyed.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.api);
            std::mem::ManuallyDrop::drop(&mut self._callbacks);
        }
    }
}

fn replay_command_rejection(read_only_restart: bool, event: &Value) -> bool {
    read_only_restart
        && event["domain"] == "Trader"
        && event["connection"] == "primary"
        && matches!(event["kind"].as_str(),
            Some("insert_response" | "insert_error" | "cancel_response" | "cancel_error"))
        && event["error_id"].as_i64().is_some_and(|code| code != 0)
}

struct Collector {
    rx: Receiver<Value>,
    failed: Arc<AtomicBool>,
    log: BufWriter<fs::File>,
    events: usize,
    execution_ingress: Arc<AtomicU64>,
    bridge: bool,
    observed_rejection: Option<(i32, String)>,
    read_only_restart: bool,
}
impl Collector {
    fn record(&mut self, e: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.log, e)?;
        writeln!(self.log)?;
        self.log.flush()?;
        self.events += 1;
        if self.bridge
            && (e["kind"] == "account" && e["request_id"] == 44
                || (e["kind"] == "order"
                    && e["request_id"] == 82
                    && env::var("CTP_BRIDGE_QUERY_ACK").as_deref() == Ok("1"))
                || matches!(
                    e["kind"].as_str(),
                    Some(
                        "command_required"
                            | "test_insert"
                            | "test_cancel"
                            | "order_update"
                            | "trade_update"
                    )
                ))
        {
            let mut stdout = std::io::stdout().lock();
            let written = writeln!(stdout, "CTP_BRIDGE {}", e).and_then(|()| stdout.flush());
            if let Err(error) = written {
                if error.kind() == std::io::ErrorKind::BrokenPipe {
                    self.bridge = false;
                } else {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    fn execution_epoch(&self) -> u64 {
        self.execution_ingress.load(Ordering::Acquire)
    }

    fn can_publish_execution(&self, epoch: u64) -> bool {
        !self.failed.load(Ordering::Acquire) && self.execution_epoch() == epoch
    }

    fn wait(&mut self, phase: &str, done: impl FnMut(&Value) -> bool) -> Result<()> {
        self.wait_for(phase, Duration::from_secs(25), done)
    }

    fn wait_for(
        &mut self,
        phase: &str,
        timeout: Duration,
        mut done: impl FnMut(&Value) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(
                !self.failed.load(Ordering::Acquire),
                "Callback queue failed during {phase}; collected evidence is incomplete"
            );
            ensure!(Instant::now() < deadline, "Timeout during {phase}");
            let e = match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("Callback channel closed during {phase}"),
            };
            self.record(&e)?;
            ensure!(
                e["kind"] != "front_disconnected",
                "Front disconnected during {phase}"
            );
            if replay_command_rejection(self.read_only_restart, &e) {
                // This process has no order command path. Preserve the typed
                // rejection and its phase without treating it as the response
                // to our current login/query. Its historical identity and
                // server replay coverage are NOT established by this fact.
                self.record(&json!({"kind":"read_only_replayed_command_error_observed",
                    "received_ns":now_ns().to_string(),"request_id":e["request_id"],
                    "data":{"phase":phase,"callback_kind":e["kind"],"error_id":e["error_id"],
                        "historical_identity":"UNPROVEN"}}))?;
                continue;
            }
            if let Some(code) = e["error_id"].as_i64() {
                ensure!(
                    code == 0
                        || self
                            .observed_rejection
                            .as_ref()
                            .is_some_and(|(id, reference)| {
                                e["domain"] == "Trader"
                                    && e["request_id"] == *id
                                    && matches!(
                                        e["kind"].as_str(),
                                        Some("insert_response" | "insert_error")
                                    )
                                    && (e["data"].is_null()
                                        || e["data"]["OrderRef"].as_str().map(str::trim)
                                            == Some(reference))
                            }),
                    "SDK reported error {code} during {phase} (domain={}, kind={}, request_id={}); raw error text suppressed",
                    e["domain"], e["kind"], e["request_id"]
                );
            }
            if done(&e) {
                return Ok(());
            }
        }
    }
    #[cfg(not(feature = "localctp"))]
    fn query(&mut self, kind: &str, id: i32, return_code: i32) -> Result<()> {
        ensure!(return_code == 0, "{kind} request returned {return_code}");
        self.wait(kind, |e| {
            e["domain"] == "Trader"
                && e["kind"] == kind
                && e["request_id"] == id
                && e["is_last"] == true
        })
    }
}

#[cfg(feature = "tts")]
fn load_profile_for(path: &str, order_test: bool) -> Result<Profile> {
    let profile: Profile = toml::from_str(&fs::read_to_string(path)?)?;
    ensure!(
        profile.schema_version == 1 && profile.transport.environment_id == "tts-7x24",
        "Only the TTS 7x24 profile is supported"
    );
    ensure!(
        profile.binding.revision == REVISION && !profile.binding.default_features,
        "Binding baseline mismatch"
    );
    let expected: HashSet<_> = ["v1alpha1", "openctp", "ctp_v6_7_2"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    ensure!(
        profile
            .binding
            .features
            .iter()
            .cloned()
            .collect::<HashSet<_>>()
            == expected
            && profile.transport.sdk.version == "6.7.2",
        "Only the isolated 6.7.2 build is supported"
    );
    ensure!(
        profile.execution.orders_enabled == order_test,
        "Profile order permission must match the selected mode"
    );
    Ok(profile)
}

#[cfg(feature = "tts")]
fn load_profile(path: &str) -> Result<Profile> {
    load_profile_for(path, false)
}

#[cfg(not(feature = "localctp"))]
fn make_connections(
    profile: &TransportProfile,
    run_dir: &Path,
    tx: SyncSender<Value>,
    failed: Arc<AtomicBool>,
    execution_ingress: Option<Arc<AtomicU64>>,
    expected_identity: Option<Arc<(String, String)>>,
) -> Result<(MdConnection, TraderConnection)> {
    let sink = |domain| Sink {
        domain,
        connection: "primary",
        tx: tx.clone(),
        failed: failed.clone(),
        execution_ingress: execution_ingress.clone(),
        expected_identity: expected_identity.clone(),
    };
    let md = make_md(profile, &run_dir.join("md-flow"), sink("MD"))?;
    let trader = make_trader(profile, &run_dir.join("trader-flow"), sink("Trader"))?;
    Ok((md, trader))
}

#[cfg(not(feature = "localctp"))]
fn make_md(profile: &TransportProfile, flow_dir: &Path, sink: Sink) -> Result<MdConnection> {
    #[cfg(feature = "simnow")]
    let library_path = profile.sdk.md_library.canonicalize()?;
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: Create begin");
    let md_api = MdApiBuilder::new()
        .with_dynlib(&profile.sdk.md_library)
        .flow_path(format!("{}/", flow_dir.display()))
        .production_mode(profile.connection.production_mode)
        .build()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        !md_api.api_ptr.is_null(),
        "MD API constructor returned null"
    );
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: Create returned, RegisterSpi begin");
    #[cfg(feature = "simnow")]
    let failed = sink.failed.clone();
    let callbacks = Box::new(MdCallbacks(sink)) as Box<dyn MdSpi>;
    let mut connection = MdConnection {
        #[cfg(not(feature = "simnow"))]
        api: md_api,
        #[cfg(feature = "simnow")]
        api: std::mem::ManuallyDrop::new(md_api),
        #[cfg(not(feature = "simnow"))]
        _callbacks: callbacks,
        #[cfg(feature = "simnow")]
        _callbacks: std::mem::ManuallyDrop::new(callbacks),
        #[cfg(feature = "simnow")]
        library_path,
        #[cfg(feature = "simnow")]
        initialized: std::cell::Cell::new(false),
        #[cfg(feature = "simnow")]
        failed,
    };
    connection.api.register_spi(std::ptr::from_mut(connection._callbacks.as_mut()));
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: RegisterSpi returned");
    Ok(connection)
}

#[cfg(not(feature = "localctp"))]
fn make_trader(
    profile: &TransportProfile,
    flow_dir: &Path,
    sink: Sink,
) -> Result<TraderConnection> {
    #[cfg(feature = "simnow")]
    let library_path = profile.sdk.trader_library.canonicalize()?;
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: Create begin");
    let trader_api = TraderApiBuilder::new()
        .with_dynlib(&profile.sdk.trader_library)
        .flow_path(format!("{}/", flow_dir.display()))
        .production_mode(profile.connection.production_mode)
        .build()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        !trader_api.api_ptr.is_null(),
        "Trader API constructor returned null"
    );
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: Create returned, RegisterSpi begin");
    #[cfg(feature = "simnow")]
    let failed = sink.failed.clone();
    let callbacks = Box::new(TraderCallbacks(sink)) as Box<dyn TraderSpi>;
    let mut trader = TraderConnection {
        #[cfg(not(feature = "simnow"))]
        api: trader_api,
        #[cfg(feature = "simnow")]
        api: std::mem::ManuallyDrop::new(trader_api),
        #[cfg(not(feature = "simnow"))]
        _callbacks: callbacks,
        #[cfg(feature = "simnow")]
        _callbacks: std::mem::ManuallyDrop::new(callbacks),
        #[cfg(feature = "simnow")]
        library_path,
        #[cfg(feature = "simnow")]
        initialized: std::cell::Cell::new(false),
        #[cfg(feature = "simnow")]
        failed,
    };
    trader.api.register_spi(std::ptr::from_mut(trader._callbacks.as_mut()));
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: RegisterSpi returned");
    Ok(trader)
}

fn subscribe_quick(api: &TraderApi) {
    let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
    #[cfg(not(feature = "simnow"))]
    api.subscribe_private_topic(quick);
    // 6.7.13 adds a sequence argument. QUICK ignores it.
    #[cfg(feature = "simnow")]
    api.subscribe_private_topic(quick, 1);
    api.subscribe_public_topic(quick);
}

/// Reusable native transport. It does not authenticate or declare business readiness.
/// Keep this object on the Core thread; callbacks only copy owned records into the queue.
#[cfg(feature = "tts")]
pub struct FrontSession {
    md: Option<MdConnection>,
    trader: Option<TraderConnection>,
    rx: Receiver<Value>,
    failed: Arc<AtomicBool>,
    profile: TransportProfile,
    pub run_dir: PathBuf,
    md_initialized: bool,
    trader_initialized: bool,
}
#[cfg(feature = "tts")]
impl FrontSession {
    pub fn open(path: &str) -> Result<Self> {
        let profile = load_profile(path)?.transport;
        verify_file(&profile.sdk.md_library, &profile.sdk.md_sha256)?;
        verify_file(&profile.sdk.trader_library, &profile.sdk.trader_sha256)?;
        let run_dir = profile
            .state
            .root
            .join(format!("node-{}-{}", now_ns(), std::process::id()));
        fs::create_dir_all(run_dir.join("md-flow"))?;
        fs::create_dir_all(run_dir.join("trader-flow"))?;
        let (tx, rx) = mpsc::sync_channel(4096);
        let failed = Arc::new(AtomicBool::new(false));
        let (md, trader) = make_connections(&profile, &run_dir, tx, failed.clone(), None, None)?;
        Ok(Self {
            md: Some(md),
            trader: Some(trader),
            rx,
            failed,
            profile,
            run_dir,
            md_initialized: false,
            trader_initialized: false,
        })
    }
    pub fn init_md(&mut self) -> Result<()> {
        ensure!(!self.md_initialized, "MD initialization cannot repeat");
        let md = self.md.as_ref().context("MD API already released")?;
        md.api.register_front(&self.profile.connection.md_front);
        self.md_initialized = true;
        md.init();
        Ok(())
    }
    pub fn init_trader(&mut self) -> Result<()> {
        ensure!(
            !self.trader_initialized,
            "Trader initialization cannot repeat"
        );
        let td = self
            .trader
            .as_ref()
            .context("Trader API already released")?;
        td.api.register_front(&self.profile.connection.trader_front);
        subscribe_quick(&td.api);
        self.trader_initialized = true;
        td.init();
        Ok(())
    }
    pub fn poll(&self) -> Result<Option<Value>> {
        ensure!(
            !self.failed.load(Ordering::Acquire),
            "Native callback queue failed; recovery required"
        );
        match self.rx.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => Ok(None),
        }
    }
    pub fn close_md(&mut self) -> bool {
        let api = self.md.take();
        let released = api.is_some();
        drop(api);
        released
    }
    pub fn close_trader(&mut self) -> bool {
        let api = self.trader.take();
        let released = api.is_some();
        drop(api);
        released
    }
}

#[cfg(feature = "tts")]
pub fn run(args: Vec<String>) -> Result<()> {
    ensure!(
        args.len() == 2 && matches!(args[1].as_str(), "--connect-only" | "--read-only")
            || args.len() == 2 && order_experiment(&args[1]),
        "Usage: nautilus-ctp-tts-probe <profile.toml> <--connect-only|--read-only|--one-lot-test|--order-memo-test|--order-identity-test|--working-close-recovery|--working-close-query-retry|--working-close-fill-retry|--strategy-bridge-test|--strategy-bridge-restart|--partial-close-test|--ownership-ordering-test|--yesterday-offset-control|--rollover-open|--rollover-resume|--multi-rollover-open|--multi-rollover-resume>"
    );
    let order_test = order_experiment(&args[1]);
    let profile = load_profile_for(&args[0], order_test)?;
    if order_test {
        let connection = &profile.transport.connection;
        ensure!(
            !connection.production_mode
                && connection.md_front == "tcp://trading.openctp.cn:30011"
                && connection.trader_front == "tcp://trading.openctp.cn:30001",
            "One-lot test requires the OpenCTP TTS 7x24 simulation fronts"
        );
    }
    let read_only = args[1] == "--read-only";
    let credentials = if read_only || order_test {
        ensure!(
            profile.execution.login_enabled,
            "Login is disabled in this profile"
        );
        Some(Login {
            broker: profile.transport.connection.broker_id_published.clone(),
            user: secret(&profile.credentials.user_id_env)?,
            password: secret(&profile.credentials.password_env)?,
        })
    } else {
        None
    };
    let instrument = env::var("CTP_TTS_INSTRUMENT").ok();
    let test_symbol = if args[1] == "--ownership-ordering-test" {
        "rb2705"
    } else if args[1] == "--partial-close-test" {
        match instrument.as_deref() {
            Some("rb2704") => "rb2704",
            Some("rb2709") => "rb2709",
            _ => "rb2701",
        }
    } else {
        "rb2701"
    };
    ensure!(
        !order_test || instrument.as_deref() == Some(test_symbol),
        "Order test requires {test_symbol}"
    );
    let quote_count = match env::var("CTP_TTS_QUOTE_COUNT") {
        Ok(count) if read_only => count
            .parse::<std::num::NonZeroUsize>()
            .context("CTP_TTS_QUOTE_COUNT must be a positive integer")?
            .get(),
        _ => 1,
    };
    ensure!(
        quote_count == 1 || instrument.is_some(),
        "CTP_TTS_QUOTE_COUNT requires CTP_TTS_INSTRUMENT"
    );
    run_collector(
        profile.transport,
        credentials,
        instrument,
        quote_count,
        &args[1],
    )
}

#[cfg(not(feature = "localctp"))]
fn prepare_run(profile: &TransportProfile) -> Result<PathBuf> {
    verify_file(&profile.sdk.md_library, &profile.sdk.md_sha256)?;
    verify_file(&profile.sdk.trader_library, &profile.sdk.trader_sha256)?;
    let run_dir = profile
        .state
        .root
        .join(format!("run-{}-{}", now_ns(), std::process::id()));
    fs::create_dir_all(&profile.state.root)?;
    fs::DirBuilder::new().mode(0o700).create(&run_dir)?;
    fs::create_dir(run_dir.join("md-flow"))?;
    fs::create_dir(run_dir.join("trader-flow"))?;
    Ok(run_dir)
}

#[cfg(not(feature = "localctp"))]
fn order_experiment(mode: &str) -> bool {
    (cfg!(feature = "simnow") && matches!(mode, "--commission-test" | "--m3-commission-test"
        | "--m3-mixed-seed" | "--m3-mixed-resume" | "--m3-freeze-test"
        | "--m3-sample" | "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish")) || matches!(
        mode,
        "--strategy-bridge-test"
            | "--strategy-bridge-restart"
            | "--one-lot-test"
            | "--working-close-recovery"
            | "--order-memo-test"
            | "--order-identity-test"
            | "--working-close-query-retry"
            | "--working-close-fill-retry"
            | "--partial-close-test"
            | "--ownership-ordering-test"
            | "--yesterday-offset-control"
            | "--rollover-open"
            | "--rollover-resume"
            | "--multi-rollover-open"
            | "--multi-rollover-resume"
            | "--multi-reserve-open"
    )
}

#[cfg(not(feature = "localctp"))]
fn run_collector(
    profile: TransportProfile,
    credentials: Option<Login>,
    instrument: Option<String>,
    quote_count: usize,
    mode: &str,
) -> Result<()> {
    let query_only = env::var("CTP_CAPTURE_QUERY_ONLY").as_deref() == Ok("1");
    ensure!(!query_only || mode == "--read-only", "Query-only capture requires --read-only");
    #[cfg(feature = "simnow")]
    let survey = env::var("CTP_CAPTURE_FEE_SURVEY").ok()
        .map(|input| fee_survey::Survey::parse(&input)).transpose()?;
    #[cfg(feature = "simnow")]
    ensure!(survey.is_none() || (query_only && credentials.is_some() && instrument.is_none()
        && native_diagnostics() && env::var_os("CTP_CAPTURE_SETTLEMENT_DAY").is_none()
        && env::var_os("CTP_CAPTURE_SETTLEMENT_STATUS").is_none()),
        "Survey requires dedicated SimNow read-only query-only mode");
    // Diagnostic only: the SimNow probe's identity profile uses the same
    // user for login, investor and funds selectors. Do not generalize it
    // to production accounts with independent investor/account IDs.
    let settlement_status = env::var("CTP_CAPTURE_SETTLEMENT_STATUS").as_deref() == Ok("1");
    ensure!(!settlement_status || (cfg!(feature = "simnow") && query_only
        && mode == "--read-only" && credentials.is_some()),
        "Settlement status evidence requires SimNow 6.7.13 read-only query-only capture");
    // Explicit opt-in to compare a contract query against a product query.
    // The product selector is supplied separately, never guessed from a
    // contract's digits. Raw instrument metadata also records ProductID.
    let fee_product = env::var("CTP_CAPTURE_FEE_PRODUCT").ok();
    if let Some(product) = fee_product.as_ref() {
        ensure!(cfg!(feature = "simnow") && query_only && mode == "--read-only"
            && credentials.is_some() && instrument.as_ref().is_some_and(|s| s != product)
            && !product.is_empty() && product.bytes().all(|b| b.is_ascii_alphanumeric())
            && env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1")
            && env::var("CTP_CAPTURE_FEE_EXCHANGE").is_ok_and(|s| !s.is_empty()),
            "Fee product comparison requires SimNow read-only query-only, a contract, distinct product, fee-rate and exchange selectors");
    }
    let order_fee = env::var("CTP_CAPTURE_ORDER_FEE_RATE").as_deref() == Ok("1");
    ensure!(!order_fee || (cfg!(feature = "simnow") && query_only && mode == "--read-only"
        && credentials.is_some()
        && instrument.as_ref().is_some_and(|s| !s.is_empty() && s.len() <= 30
            && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        && env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1")
        && env::var("CTP_CAPTURE_FEE_EXCHANGE").is_ok_and(|s|
            matches!(s.as_str(), "SHFE" | "INE" | "DCE" | "CZCE" | "CFFEX" | "GFEX"))),
        "Order fee evidence requires an exact contract and explicit exchange in read-only SimNow query");
    let fee_empty = env::var("CTP_CAPTURE_FEE_EMPTY").as_deref() == Ok("1");
    ensure!(!fee_empty || fee_product.is_some(),
        "Empty fee selector requires the explicit read-only product comparison");
    let quota_evidence = env::var("CTP_CAPTURE_QUOTA_EVIDENCE").as_deref() == Ok("1");
    #[cfg(feature = "simnow")]
    let quota_supported = query_only && native_diagnostics()
        && credentials.is_some() && mode == "--read-only";
    #[cfg(feature = "tts")]
    let quota_supported = false;
    ensure!(!quota_evidence || quota_supported,
        "Quota evidence requires SimNow 6.7.13 read-only query-only capture with native diagnostics");
    if mode == "--order-identity-test" {
        ensure!(env::var("CTP_CAPTURE_ORDER_IDENTITY").as_deref() == Ok("1"),
            "Order identity test requires explicit CTP_CAPTURE_ORDER_IDENTITY=1");
    }
    if mode == "--order-memo-test" {
        ensure!(cfg!(feature = "simnow"),
            "OrderMemo is only available in the SimNow CTP 6.7.13 fixture");
        ensure!(env::var("CTP_CAPTURE_ORDER_MEMO").as_deref() == Ok("1"),
            "OrderMemo test requires explicit CTP_CAPTURE_ORDER_MEMO=1");
    }
    let run_dir = prepare_run(&profile)?;
    #[cfg(feature = "simnow")]
    if survey.is_some() {
        println!("Survey directory: {}", run_dir.display());
    }
    let explicit_body = env::var_os("CTP_SETTLEMENT_BODY_PATH");
    let run_body = env::var("CTP_CAPTURE_SETTLEMENT_BODY").as_deref() == Ok("1");
    ensure!(
        !(explicit_body.is_some() && run_body),
        "Choose either CTP_SETTLEMENT_BODY_PATH or CTP_CAPTURE_SETTLEMENT_BODY"
    );
    let body_path = explicit_body.map(PathBuf::from).or_else(|| {
        run_body.then(|| run_dir.join("settlement.body"))
    });
    if let Some(path) = body_path {
        ensure!(
            mode == "--read-only" && env::var_os("CTP_CAPTURE_SETTLEMENT_DAY").is_some(),
            "Private settlement capture requires a read-only settlement query"
        );
        let mut output = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            output.mode(0o600);
        }
        let file = output.write(true).create_new(true).open(path)?;
        SETTLEMENT_BODY
            .set(std::sync::Mutex::new(file))
            .map_err(|_| anyhow::anyhow!("Private settlement capture already initialized"))?;
    }
    if mode == "--ownership-ordering-test" && env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1")
    {
        let directory =
            env::var_os("CTP_CARRY_DIR").context("Missing ownership checkpoint directory")?;
        fs::write(
            Path::new(&directory).join("native-dir"),
            run_dir.to_string_lossy().as_bytes(),
        )?;
    }
    let crash_dir = if cfg!(feature = "tts") && mode == "--strategy-bridge-test" {
        env::var_os("CTP_BRIDGE_CRASH_DIR").map(PathBuf::from)
    } else {
        None
    };
    if let Some(dir) = &crash_dir {
        fs::write(dir.join("native-dir"), run_dir.to_string_lossy().as_bytes())?;
    }
    if mode == "--strategy-bridge-restart" {
        let dir = env::var_os("CTP_BRIDGE_RESTART_DIR").context("Missing restart directory")?;
        fs::write(
            Path::new(&dir).join("fresh-native-dir"),
            run_dir.to_string_lossy().as_bytes(),
        )?;
    }
    let (tx, rx) = mpsc::sync_channel(4096);
    let failed = Arc::new(AtomicBool::new(false));
    let execution_ingress = Arc::new(AtomicU64::new(0));
    let expected_identity = credentials.as_ref().map(|c| Arc::new((c.broker.clone(), c.user.clone())));
    let recovery_sink = (crash_dir.is_some()
        || matches!(
            mode,
            "--working-close-recovery"
                | "--order-memo-test"
                | "--order-identity-test"
                | "--working-close-query-retry"
                | "--working-close-fill-retry"
                | "--partial-close-test"
                | "--ownership-ordering-test"
        ))
    .then(|| Sink {
        domain: "Trader",
        connection: "replacement",
        tx: tx.clone(),
        failed: failed.clone(),
        execution_ingress: Some(execution_ingress.clone()),
        expected_identity: expected_identity.clone(),
    });
    let (md, trader) = make_connections(
        &profile,
        &run_dir,
        tx,
        failed.clone(),
        Some(execution_ingress.clone()),
        expected_identity,
    )?;
    // Both configured library hashes were verified by prepare_run.
    // Record runtime-reported versions rather than copying profile labels.
    let md_api_version = md.api.get_api_version();
    let trader_api_version = trader.api.get_api_version();
    #[cfg(feature = "simnow")]
    ensure!(is_6713_version(&md_api_version) && is_6713_version(&trader_api_version),
        "SimNow probe requires original 6.7.13 version strings");
    let mut trader = Some(trader);
    let recovered = if let Some(sink) = recovery_sink {
        let flow = run_dir.join("trader-flow-recovery");
        fs::create_dir(&flow)?;
        let connection = make_trader(&profile, &flow, sink)?;
        connection
            .api
            .register_front(&profile.connection.trader_front);
        subscribe_quick(&connection.api);
        Some(connection)
    } else {
        None
    };
    let mut collector = Collector {
        rx,
        failed,
        log: BufWriter::new(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(run_dir.join("events.jsonl"))?,
        ),
        events: 0,
        execution_ingress,
        bridge: matches!(mode, "--strategy-bridge-test" | "--strategy-bridge-restart")
            || (mode == "--ownership-ordering-test"
                && env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1")),
        observed_rejection: None,
        read_only_restart: cfg!(feature="simnow") && query_only && mode == "--read-only"
            && env::var("CTP_PRIVATE_REPLAY").as_deref() == Ok("1"),
    };
    let mut quotes_collected = 0;
    #[allow(unused_mut)]
    let mut orders_submitted = 0;
    let mut settlement_confirmed = false;
    let result = (|| -> Result<()> {
        let td = trader.as_ref().context("Missing original Trader API")?;
        md.api.register_front(&profile.connection.md_front);
        td.api.register_front(&profile.connection.trader_front);
        let restart_private = mode == "--read-only" && env::var("CTP_PRIVATE_REPLAY").as_deref() == Ok("1");
        collector.record(&json!({"kind":"test_private_flow_configuration",
            "received_ns":now_ns().to_string(),
            "data":{"connection":"primary","private_mode":if restart_private {"RESTART"}else{"QUICK"},
                "public_mode":"QUICK","flow_directory":"FRESH_PER_RUN",
                "private_sequence_argument":if cfg!(feature="simnow"){Some(1)}else{None::<i32>}}}))?;
        if restart_private {
            let replay = THOST_TE_RESUME_TYPE::THOST_TERT_RESTART;
            #[cfg(feature = "tts")]
            td.api.subscribe_private_topic(replay);
            #[cfg(feature = "simnow")]
            td.api.subscribe_private_topic(replay, 1);
            td.api
                .subscribe_public_topic(THOST_TE_RESUME_TYPE::THOST_TERT_QUICK);
        } else {
            subscribe_quick(&td.api);
        }
        md.init();
        td.init();
        let mut connected = HashSet::new();
        collector.wait("connect", |e| {
            if e["kind"] == "front_connected" {
                connected.insert(e["domain"].as_str().unwrap_or_default().to_owned());
            }
            connected.len() == 2
        })?;
        println!("Both {} fronts connected", profile.environment_id);
        if let Some(credentials) = credentials {
            #[cfg(feature = "simnow")]
            authenticate(&td.api, &mut collector, &credentials, 3)?;
            let mut login = CThostFtdcReqUserLoginField::default();
            put(&mut login.BrokerID, &credentials.broker, "BrokerID")?;
            put(&mut login.UserID, &credentials.user, "UserID")?;
            put(&mut login.Password, &credentials.password, "Password")?;
            ensure!(
                td.api.req_user_login(&mut login, 1) == 0,
                "Trader login request failed"
            );
            let mut trader_login = Value::Null;
            collector.wait("Trader login", |e| {
                let completed = login_completed(e, "Trader", 1);
                if completed && order_experiment(mode) {
                    trader_login = e["data"].clone();
                }
                completed
            })?;
            #[cfg(feature = "tts")]
            if let Some(expected_day) = env::var_os("CTP_TTS_ROLLOVER_EXPECT_DAY") {
                let expected_day = expected_day.to_str().context("Invalid expected TTS Trader day")?;
                ensure!(
                    matches!(mode, "--multi-rollover-open" | "--multi-rollover-resume")
                        && expected_day.len() == 8 && expected_day.bytes().all(|b| b.is_ascii_digit())
                        && trader_login["TradingDay"].as_str() == Some(expected_day),
                    "TTS rollover Trader day differs from authorized read-only preflight"
                );
            }
            #[cfg(feature = "simnow")]
            if mode == "--read-only" && native_diagnostics() {
                let mut front = CThostFtdcFrontInfoField::default();
                td.api.get_front_info(&mut front);
                collector.record(&json!({
                    "domain":"Trader","connection":"primary","kind":"front_info",
                    "received_ns":now_ns().to_string(),"request_id":null,"is_last":null,"error_id":null,
                    "data":{"FrontAddrPresent":!text(&front.FrontAddr).is_empty(),
                        "QryFreq":front.QryFreq,"FTDPkgFreq":front.FTDPkgFreq,
                        "boundary":"AFTER_LOGIN","units":"UNVERIFIED"}
                }))?;
            }
            ensure!(
                md.api.req_user_login(&mut login, 2) == 0,
                "MD login request failed"
            );
            login.Password.fill(0);
            collector.wait("MD login", |e| login_completed(e, "MD", 2))?;
            let commission_experiment = matches!(mode, "--commission-test" | "--m3-commission-test"
                | "--m3-mixed-seed" | "--m3-mixed-resume" | "--m3-freeze-test"
                | "--m3-sample" | "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish");
            let commission_confirm = commission_experiment
                && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref() == Ok("1");
            if cfg!(feature = "simnow") && order_experiment(mode)
                && (!commission_experiment || commission_confirm)
            {
                // This mode has already verified the fixed SimNow test endpoints.
                // Commission research requires a separate explicit operator opt-in.
                if commission_confirm {
                    collector.record(&json!({
                        "kind":"commission_settlement_confirmation_authorized","request_id":19,
                        "received_ns":now_ns().to_string(),
                        "data":{"environment":"simnow","mode":mode,
                            "authorization":"EXPLICIT_OPERATOR_OPT_IN"}
                    }))?;
                    println!("SimNow commission trial: explicitly authorized settlement confirmation");
                }
                let mut confirm = CThostFtdcSettlementInfoConfirmField::default();
                put(&mut confirm.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut confirm.InvestorID, &credentials.user, "InvestorID")?;
                ensure!(
                    td.api.req_settlement_info_confirm(&mut confirm, 19) == 0,
                    "SimNow settlement confirmation request failed"
                );
                collector.wait("SimNow settlement confirmation", |e| {
                    e["domain"] == "Trader"
                        && e["connection"] == "primary"
                        && e["kind"] == "settlement_confirmation"
                        && e["request_id"] == 19
                        && e["is_last"] == true
                        && e["data"].is_object()
                })?;
                settlement_confirmed = true;
                if commission_confirm {
                    println!("SimNow commission trial: settlement confirmation response accepted");
                }
            }
            if order_experiment(mode) {
                return one_lot::run(
                    &md.api,
                    trader.take().context("Missing Trader API for order test")?,
                    &mut collector,
                    &credentials,
                    trader_login,
                    &mut orders_submitted,
                    recovered,
                    mode,
                    crash_dir.as_deref(),
                );
            }
            #[cfg(feature = "simnow")]
            if let Some(plan) = survey {
                return plan.collect(td, &credentials, &mut collector);
            }
            macro_rules! query {
                ($ty:ty, $method:ident, $kind:literal, $id:expr) => {{
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = <$ty>::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    collector.query($kind, $id, td.api.$method(&mut req, $id))?;
                    println!(
                        "{} query stream completed (global snapshot consistency unproven)",
                        $kind
                    );
                }};
            }
            query!(
                CThostFtdcQryTradingAccountField,
                req_qry_trading_account,
                "account",
                10
            );
            // Record local ingress at the two ends of each complete
            // account-wide query round, before any request pacing or send.
            // Neither marker is a remote snapshot or replay-complete ACK.
            let rounds = if quota_evidence { 2 } else { 1 };
            for round in 0..rounds {
                let base = 11 + round * 100;
                if quota_evidence {
                    collector.record(&json!({"kind":"quota_query_round_begin","domain":"Trader",
                        "connection":"primary","received_ns":now_ns().to_string(),
                        "data":{"round":round,"execution_ingress":collector.execution_epoch()}}))?;
                }
                query!(CThostFtdcQryInvestorPositionField, req_qry_investor_position, "position", base);
                query!(CThostFtdcQryOrderField, req_qry_order, "order", base + 1);
                query!(CThostFtdcQryTradeField, req_qry_trade, "trade", base + 2);
                if quota_evidence {
                    collector.record(&json!({"kind":"quota_query_round_end","domain":"Trader",
                        "connection":"primary","received_ns":now_ns().to_string(),
                        "data":{"round":round,"execution_ingress":collector.execution_epoch()}}))?;
                }
            }
            if env::var("CTP_CAPTURE_POSITION_DETAIL").as_deref() == Ok("1") {
                query!(
                    CThostFtdcQryInvestorPositionDetailField,
                    req_qry_investor_position_detail,
                    "position_detail",
                    15
                );
            }
            #[cfg(feature = "simnow")]
            if settlement_status {
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQrySettlementInfoConfirmField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(&mut req.AccountID, &credentials.user, "AccountID")?;
                put(&mut req.CurrencyID, "CNY", "CurrencyID")?;
                collector.record(&json!({
                    "kind":"settlement_confirmation_status_query","domain":"Trader",
                    "connection":"primary","request_id":27,"received_ns":now_ns().to_string(),
                    "data":{"scope":"SIMNOW_LOGIN_USER_AS_INVESTOR_AND_ACCOUNT","CurrencyID":"CNY"},
                }))?;
                collector.query("settlement_confirmation_status", 27,
                    td.api.req_qry_settlement_info_confirm(&mut req, 27))?;
            }
            if let Ok(day) = env::var("CTP_CAPTURE_SETTLEMENT_DAY") {
                let latest = day == "LATEST";
                ensure!(
                    latest || day.len() == 8 && day.bytes().all(|byte| byte.is_ascii_digit()),
                    "CTP_CAPTURE_SETTLEMENT_DAY must be YYYYMMDD or LATEST"
                );
                let account_cny = env::var("CTP_CAPTURE_SETTLEMENT_ACCOUNT_CNY").as_deref() == Ok("1");
                #[cfg(not(feature = "simnow"))]
                ensure!(!account_cny, "Explicit settlement account is SimNow-only");
                #[cfg(feature = "simnow")]
                ensure!(!account_cny || (query_only && !latest && native_diagnostics()),
                    "Explicit settlement account requires a dated SimNow query-only request");
                let currency = if account_cny || env::var("CTP_CAPTURE_SETTLEMENT_CNY").as_deref() == Ok("1") {
                    "CNY"
                } else {
                    ""
                };
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQrySettlementInfoField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(
                    &mut req.TradingDay,
                    if latest { "" } else { &day },
                    "TradingDay",
                )?;
                put(&mut req.CurrencyID, currency, "CurrencyID")?;
                if account_cny {
                    put(&mut req.AccountID, &credentials.user, "AccountID")?;
                }
                collector.record(&json!({
                    "kind":"settlement_query","request_id":17,"received_ns":now_ns().to_string(),
                    "data":{"TradingDay":if latest {""}else{day.as_str()},"CurrencyID":currency,
                        "account_selector":if account_cny {"LOGIN_USER"} else {"EMPTY"}},
                }))?;
                collector.query(
                    "settlement_statement",
                    17,
                    td.api.req_qry_settlement_info(&mut req, 17),
                )?;
            }
            if env::var("CTP_CAPTURE_TRADING_PARAMS").as_deref() == Ok("1") {
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQryBrokerTradingParamsField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(&mut req.CurrencyID, "CNY", "CurrencyID")?;
                collector.query(
                    "broker_trading_params",
                    20,
                    td.api.req_qry_broker_trading_params(&mut req, 20),
                )?;
            }
            if let Some(instrument) = instrument {
                let mut req = CThostFtdcQryInstrumentField::default();
                put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                std::thread::sleep(Duration::from_millis(1100));
                collector.query("instrument", 14, td.api.req_qry_instrument(&mut req, 14))?;
                if env::var("CTP_CAPTURE_MARGIN_RATE").as_deref() == Ok("1") {
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = CThostFtdcQryInstrumentMarginRateField::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                    req.HedgeFlag = b'1' as i8;
                    collector.query(
                        "margin_rate",
                        18,
                        td.api.req_qry_instrument_margin_rate(&mut req, 18),
                    )?;
                }
                if env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1") {
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut rate = CThostFtdcQryInstrumentCommissionRateField::default();
                    put(&mut rate.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut rate.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut rate.InstrumentID, &instrument, "InstrumentID")?;
                    let exchange = env::var("CTP_CAPTURE_FEE_EXCHANGE").unwrap_or_default();
                    put(&mut rate.ExchangeID, &exchange, "ExchangeID")?;
                    collector.record(&json!({
                        "kind":"commission_rate_filter","request_id":16,
                        "received_ns":now_ns().to_string(),
                        "data":{"InstrumentID":instrument,"ExchangeID":exchange},
                    }))?;
                    let code = td.api.req_qry_instrument_commission_rate(&mut rate, 16);
                    collector.record(&json!({"kind":"commission_rate_submission",
                        "request_id":16,"received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                    collector.query("commission_rate", 16, code)?;
                }
                if let Some(product) = fee_product.as_ref() {
                    let exchange = env::var("CTP_CAPTURE_FEE_EXCHANGE")?;
                    // IDs 16, 116, 216 distinguish the first contract
                    // observation, product response and repeat contract.
                    // No new command/settlement operation is introduced.
                    let mut selectors = vec![
                        (product.as_str(), exchange.as_str(), 116, "PRODUCT"),
                        (instrument.as_str(), exchange.as_str(), 216, "CONTRACT_REPEAT"),
                    ];
                    if fee_empty {
                        selectors.push(("", "", 316, "EMPTY"));
                    }
                    for (selector, exchange, request_id, scope) in selectors {
                        std::thread::sleep(Duration::from_millis(1100));
                        let mut req = CThostFtdcQryInstrumentCommissionRateField::default();
                        put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                        put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                        put(&mut req.InstrumentID, selector, "InstrumentID")?;
                        put(&mut req.ExchangeID, exchange, "ExchangeID")?;
                        collector.record(&json!({"kind":"commission_rate_filter",
                            "request_id":request_id,"received_ns":now_ns().to_string(),
                            "data":{"InstrumentID":selector,"ExchangeID":exchange,"scope":scope}}))?;
                        let code = td.api.req_qry_instrument_commission_rate(&mut req, request_id);
                        collector.record(&json!({"kind":"commission_rate_submission",
                            "request_id":request_id,"received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                        collector.query("commission_rate", request_id, code)?;
                    }
                }
                #[cfg(feature = "simnow")]
                if order_fee {
                    // The native request has no ExchangeID or HedgeFlag selector.
                    // Preserve all returned rows, including distinct hedge scopes.
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = CThostFtdcQryInstrumentOrderCommRateField::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                    collector.record(&json!({"kind":"order_commission_rate_filter","request_id":26,
                        "received_ns":now_ns().to_string(),"data":{"InstrumentID":instrument}}))?;
                    let code = td.api.req_qry_instrument_order_comm_rate(&mut req, 26);
                    collector.record(&json!({"kind":"order_commission_rate_submission","request_id":26,
                        "received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                    collector.query("order_commission_rate", 26, code)?;
                }
                if query_only {
                    // Completed instrument/rate queries do not require a market tick.
                    // The normal read-only tail drain and summary still run.
                    return Ok(());
                }
                ensure!(
                    md.api
                        .subscribe_market_data(std::slice::from_ref(&instrument))
                        == 0,
                    "Market subscription request failed"
                );
                // Playback can be slower than the market timestamps suggest.
                let capture_seconds = match env::var("CTP_CAPTURE_QUOTE_SECONDS") {
                    Ok(raw) => raw
                        .parse::<u64>()
                        .context("Invalid CTP_CAPTURE_QUOTE_SECONDS")?,
                    Err(env::VarError::NotPresent) => {
                        if quote_count == 1 {
                            25
                        } else {
                            60
                        }
                    }
                    Err(error) => return Err(error.into()),
                };
                ensure!(
                    (1..=97_200).contains(&capture_seconds),
                    "Quote capture duration must be 1–97200 seconds"
                );
                let capture_timeout = Duration::from_secs(capture_seconds);
                collector.wait_for("quote capture", capture_timeout, |e| {
                    if e["domain"] == "MD"
                        && e["kind"] == "quote_snapshot"
                        && e["data"]["InstrumentID"] == instrument
                    {
                        quotes_collected += 1;
                    }
                    quotes_collected == quote_count
                })?;
            }
        }
        Ok(())
    })();
    drop(md);
    drop(trader);
    let result = result.and_then(|()| {
        if mode == "--read-only" {
            // The last query/quote predicate does not imply the callback queue
            // is empty. Preserve already queued tail evidence after API drop.
            // This is a local capture cutoff, not a broker replay-complete marker.
            let mut tail = 0usize;
            loop {
                match collector.rx.try_recv() {
                    Ok(event) => {
                        collector.record(&event)?;
                        tail += 1;
                    }
                    Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
                }
            }
            collector.record(&json!({"kind":"test_private_flow_capture_end",
                "received_ns":now_ns().to_string(),"data":{"tail_events":tail,
                    "boundary":"AFTER_API_DROP_QUEUE_DRAIN","server_replay_complete":false}}))?;
        }
        ensure!(
            !collector.failed.load(Ordering::Acquire),
            "Callback queue failed; run is incomplete"
        );
        Ok(())
    });
    fs::write(
        run_dir.join("summary.json"),
        serde_json::to_vec_pretty(&json!({
            "environment":profile.environment_id,"sdk_version":profile.sdk.version,"binding_revision":REVISION,
            "md_api_version":md_api_version,"trader_api_version":trader_api_version,
            "md_library_sha256":profile.sdk.md_sha256,"trader_library_sha256":profile.sdk.trader_sha256,
            "mode":mode,"status":if result.is_ok(){"PASS"}else{"FAIL"},"event_count":collector.events,
            "quote_snapshots_collected":quotes_collected,"query_only":query_only,"quota_evidence":quota_evidence,
            "nautilus_engine_involved":false,"ctp_business_compatibility":"UNVERIFIED",
            "settlement_status_query":settlement_status,
            "settlement_confirmed":settlement_confirmed,"orders_submitted":orders_submitted,"credentials_recorded":false
        }))?,
    )?;
    if crash_dir.is_none() {
        println!("Evidence directory: {}", run_dir.display());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "simnow")]
    #[test]
    fn settlement_status_callback_preserves_scope_and_empty_terminal() -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(4);
        let failed = Arc::new(AtomicBool::new(false));
        let mut callbacks = TraderCallbacks(Sink {
            domain: "Trader", connection: "primary", tx, failed: failed.clone(),
            execution_ingress: None,
            expected_identity: Some(Arc::new(("9999".into(), "test-user".into()))),
        });
        let mut row = CThostFtdcSettlementInfoConfirmField::default();
        put(&mut row.BrokerID, "9999", "BrokerID")?;
        put(&mut row.InvestorID, "test-user", "InvestorID")?;
        put(&mut row.AccountID, "test-user", "AccountID")?;
        put(&mut row.CurrencyID, "CNY", "CurrencyID")?;
        put(&mut row.ConfirmDate, "20261211", "ConfirmDate")?;
        put(&mut row.ConfirmTime, "20:30:00", "ConfirmTime")?;
        callbacks.on_rsp_qry_settlement_info_confirm(Some(&row), None, 27, false);
        put(&mut row.AccountID, "other-acct", "AccountID")?;
        callbacks.on_rsp_qry_settlement_info_confirm(Some(&row), None, 27, false);
        callbacks.on_rsp_qry_settlement_info_confirm(None, None, 27, true);
        let matched = rx.try_recv()?;
        assert_eq!(matched["data"]["identity_evidence"]["broker"], "MATCH");
        assert_eq!(matched["data"]["identity_evidence"]["subject_vs_login_user"], "MATCH");
        assert_eq!(matched["data"]["account_vs_login_user"], "MATCH");
        assert_eq!(matched["data"]["ConfirmDate"], "20261211");
        assert!(!matched.to_string().contains("test-user"));
        let foreign = rx.try_recv()?;
        assert_eq!(foreign["data"]["account_vs_login_user"], "DIFFERENT");
        assert!(!foreign.to_string().contains("other-acct"));
        let terminal = rx.try_recv()?;
        assert_eq!(terminal["request_id"], 27);
        assert_eq!(terminal["is_last"], true);
        assert!(terminal["data"].is_null());
        assert!(!failed.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn replay_rejection_is_not_current_query_or_login_error() {
        let e = json!({"domain":"Trader","connection":"primary","kind":"insert_error",
            "request_id":200,"error_id":42});
        assert!(replay_command_rejection(true,&e));
        assert!(!replay_command_rejection(false,&e));
        for kind in ["login","error","position","authenticate","front_disconnected"] {
            let mut other=e.clone();
            other["kind"]=json!(kind);
            assert!(!replay_command_rejection(true,&other));
        }
        let mut md=e.clone();
        md["domain"]=json!("MD");
        assert!(!replay_command_rejection(true,&md));
        let mut other=e.clone();
        other["connection"]=json!("other");
        assert!(!replay_command_rejection(true,&other));
        let mut ok=e;
        ok["error_id"]=json!(0);
        assert!(!replay_command_rejection(true,&ok));
    }
    #[test]
    fn capture_revision_matches_manifest_pin() {
        assert!(include_str!("../Cargo.toml").contains(&format!("rev = \"{REVISION}\"")));
    }
    #[cfg(feature = "simnow")]
    #[test]
    fn original_version_and_native_id_bytes_are_not_guessed() {
        assert!(is_6713_version("v6.7.13_20260225 14:16:30.12079"));
        assert!(!is_6713_version("v6.7.130"));
        assert!(!is_6713_version("v6.7.11"));
        assert_eq!(native_id_bytes(&[32, 32, 49, 0, 50]), vec![32, 32, 49]);
    }
    #[test]
    fn login_completion_matches_domain_and_final_payload() {
        let mut event = json!({
            "domain":"MD","kind":"login","request_id":2,"is_last":true,
            "data":{"TradingDay":"20261126"}
        });
        assert!(login_completed(&event, "MD", 2));
        event["request_id"] = json!(0);
        assert_eq!(login_completed(&event, "MD", 2), cfg!(feature = "simnow"));
        event["domain"] = json!("Trader");
        assert!(!login_completed(&event, "Trader", 1));
        event["request_id"] = json!(1);
        assert!(login_completed(&event, "Trader", 1));
        event["is_last"] = json!(false);
        assert!(!login_completed(&event, "Trader", 1));
        event["is_last"] = json!(true);
        event["data"] = Value::Null;
        assert!(!login_completed(&event, "Trader", 1));
    }

    #[test]
    fn identity_evidence_distinguishes_absence_and_mismatch() {
        let mut raw = [0; 16];
        assert_eq!(identity_relation(&raw, Some("expected")), "EMPTY");
        put(&mut raw, "expected", "test").unwrap();
        assert_eq!(identity_relation(&raw, Some("expected")), "MATCH");
        assert_eq!(identity_relation(&raw, Some("other")), "DIFFERENT");
        assert_eq!(identity_relation(&raw, None), "UNVERIFIED");
    }

    #[test]
    fn fixed_fields_reject_truncation_and_nul() {
        let mut field = [0; 4];
        assert!(put(&mut field, "abcd", "test").is_err());
        assert!(put(&mut field, "a\0", "test").is_err());
        put(&mut field, "abc", "test").unwrap();
        assert_eq!(text(&field), "abc");
    }
    #[test]
    fn null_terminal_and_queue_failure_are_distinct() {
        let (tx, rx) = mpsc::sync_channel(1);
        let failed = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            domain: "Trader",
            connection: "primary",
            tx,
            failed: failed.clone(),
            execution_ingress: None,
            expected_identity: None,
        };
        sink.emit("position", Some(7), Some(true), None, None);
        sink.emit("position", Some(8), Some(true), None, None);
        assert!(failed.load(Ordering::Acquire));
        let event = rx.recv().unwrap();
        assert!(event["data"].is_null() && event["error_id"].is_null());
        assert_eq!(event["request_id"], 7);
        assert_eq!(event["connection"], "primary");
        assert_eq!(event["is_last"], true);
    }

    #[cfg(feature = "tts")]
    #[test]
    fn execution_ingress_marks_a_query_dirty_before_the_consumer_drains_it() {
        let (tx, rx) = mpsc::sync_channel(4);
        let epoch = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let trader = Sink {
            domain: "Trader",
            connection: "primary",
            tx,
            failed: failed.clone(),
            execution_ingress: Some(epoch.clone()),
            expected_identity: None,
        };
        let md = Sink {
            domain: "MD",
            ..trader.clone()
        };
        let before_queries = epoch.load(Ordering::Acquire);
        trader.emit("account", Some(144), Some(true), None, None);
        md.emit("quote_snapshot", None, None, None, None);
        assert_eq!(epoch.load(Ordering::Acquire), before_queries);
        std::thread::scope(|scope| {
            scope.spawn(|| trader.emit("trade_update", None, None, None, None));
        });
        assert_eq!(epoch.load(Ordering::Acquire), before_queries + 1);
        assert_eq!(rx.try_recv().unwrap()["kind"], "account");
        assert_eq!(rx.try_recv().unwrap()["kind"], "quote_snapshot");
        assert_eq!(rx.try_recv().unwrap()["kind"], "trade_update");
        assert!(!failed.load(Ordering::Acquire));
        trader.emit("front_disconnected", None, None, None, None);
        assert_eq!(epoch.load(Ordering::Acquire), before_queries + 2);
    }
}
