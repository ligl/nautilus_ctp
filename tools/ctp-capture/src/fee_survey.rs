//! Read-only, serialized requests. An empty symbol list requests the exchange
//! directory. Never issue a commission query with an empty selector.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Survey {
    exchange: String,
    symbols: Vec<String>,
    rates: bool,
    orders: bool,
    #[serde(default)]
    depth: bool,
    #[serde(default)]
    margins: bool,
}

impl Survey {
    pub(super) fn parse(input: &str) -> Result<Self> {
        let plan: Self = serde_json::from_str(input)?;
        ensure!(
            matches!(
                plan.exchange.as_str(),
                "SHFE" | "INE" | "DCE" | "CZCE" | "CFFEX" | "GFEX"
            ) && plan.symbols.len() <= 8
                && (!plan.depth || plan.symbols.is_empty())
                && !(plan.margins && (plan.rates || plan.orders))
                && plan.symbols.is_empty() == !(plan.rates || plan.orders || plan.margins)
                && plan.symbols.iter().collect::<HashSet<_>>().len() == plan.symbols.len()
                && plan.symbols.iter().all(|s| !s.is_empty()
                    && s.len() <= 30
                    && s.bytes().all(|b| b.is_ascii_alphanumeric())),
            "Invalid SimNow survey selectors"
        );
        Ok(plan)
    }

    pub(super) fn collect(
        &self,
        td: &TraderConnection,
        login: &Login,
        out: &mut Collector,
    ) -> Result<()> {
        // Same flow control as the existing exact queries. Wait for a terminal
        // callback before pacing the next request. No retry after a failure.
        macro_rules! query {
            ($kind:literal, $id:expr, $selector:expr, $send:expr) => {{
                let id = $id;
                std::thread::sleep(Duration::from_millis(1100));
                out.record(&json!({"kind":concat!($kind,"_filter"),"request_id":id,
                    "received_ns":now_ns().to_string(),"data":$selector}))?;
                let code = $send;
                out.record(&json!({"kind":concat!($kind,"_submission"),"request_id":id,
                    "received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                if self.symbols.is_empty() {
                    // Exchange-wide replies include thousands of options. The
                    // 25s single-selector deadline expired mid-stream on SHFE.
                    // Keep a hard bound below the runner's 210s process limit.
                    ensure!(code == 0, "{} request returned {code}", $kind);
                    out.wait_for($kind, Duration::from_secs(165), |e| {
                        e["domain"] == "Trader"
                            && e["connection"] == "primary"
                            && e["kind"] == $kind
                            && e["request_id"] == id
                            && e["is_last"] == true
                    })?;
                } else {
                    out.query($kind, id, code)?;
                }
            }};
        }
        if self.depth {
            let mut req = CThostFtdcQryDepthMarketDataField::default();
            put(&mut req.ExchangeID, &self.exchange, "ExchangeID")?;
            req.ProductClass = b'1' as i8;
            query!(
                "survey_depth",
                1000,
                json!({"ExchangeID":self.exchange,"ProductClass":"1"}),
                td.api.req_qry_depth_market_data(&mut req, 1000)
            );
            return Ok(());
        }
        for (i, symbol) in self
            .symbols
            .iter()
            .map(String::as_str)
            .chain(self.symbols.is_empty().then_some(""))
            .enumerate()
        {
            let base = 1000 + 3 * i as i32;
            let selector = json!({"InstrumentID":symbol,"ExchangeID":self.exchange});
            let mut req = CThostFtdcQryInstrumentField::default();
            put(&mut req.ExchangeID, &self.exchange, "ExchangeID")?;
            put(&mut req.InstrumentID, symbol, "InstrumentID")?;
            query!(
                "instrument",
                base,
                selector,
                td.api.req_qry_instrument(&mut req, base)
            );
            if self.margins {
                let mut req = CThostFtdcQryInstrumentMarginRateField::default();
                put(&mut req.BrokerID, &login.broker, "BrokerID")?;
                put(&mut req.InvestorID, &login.user, "InvestorID")?;
                put(&mut req.ExchangeID, &self.exchange, "ExchangeID")?;
                put(&mut req.InstrumentID, symbol, "InstrumentID")?;
                req.HedgeFlag = b'1' as i8;
                query!(
                    "margin_rate",
                    base + 1,
                    json!({"InstrumentID":symbol,"ExchangeID":self.exchange,"HedgeFlag":"1"}),
                    td.api.req_qry_instrument_margin_rate(&mut req, base + 1)
                );
            }
            if self.rates {
                let mut req = CThostFtdcQryInstrumentCommissionRateField::default();
                put(&mut req.BrokerID, &login.broker, "BrokerID")?;
                put(&mut req.InvestorID, &login.user, "InvestorID")?;
                put(&mut req.ExchangeID, &self.exchange, "ExchangeID")?;
                put(&mut req.InstrumentID, symbol, "InstrumentID")?;
                query!(
                    "commission_rate",
                    base + 1,
                    selector,
                    td.api
                        .req_qry_instrument_commission_rate(&mut req, base + 1)
                );
            }
            if self.orders {
                let mut req = CThostFtdcQryInstrumentOrderCommRateField::default();
                put(&mut req.BrokerID, &login.broker, "BrokerID")?;
                put(&mut req.InvestorID, &login.user, "InvestorID")?;
                put(&mut req.InstrumentID, symbol, "InstrumentID")?;
                query!(
                    "order_commission_rate",
                    base + 2,
                    json!({"InstrumentID":symbol}),
                    td.api
                        .req_qry_instrument_order_comm_rate(&mut req, base + 2)
                );
            }
        }
        Ok(())
    }
}

#[test]
fn survey_rejects_empty_rate_selector_and_ambiguous_batches() {
    let mut margin = json!({"exchange":"DCE","symbols":["m2705"],"rates":false,"orders":false,"margins":true});
    assert!(Survey::parse(&margin.to_string()).is_ok());
    margin["rates"] = json!(true);
    assert!(Survey::parse(&margin.to_string()).is_err());
    for (symbols, rates, orders, valid) in [
        (vec![], false, false, true),
        (vec![], true, false, false),
        (vec![""], false, true, false),
        (vec!["m2701"], false, true, true),
        (vec!["m2701", "m2701"], true, true, false),
        (vec!["m2701", "m2705"], true, true, true),
        (vec!["m2701"], false, false, false),
        (vec!["m*"], true, false, false),
    ] {
        let plan = json!({"exchange":"DCE","symbols":symbols,"rates":rates,"orders":orders});
        assert_eq!(Survey::parse(&plan.to_string()).is_ok(), valid);
    }
}
