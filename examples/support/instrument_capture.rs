//! Test-only bootstrap from a successful native instrument query recording.
use std::{fs::File, io::{BufRead, BufReader}, path::Path};

use anyhow::{Context, Result, ensure};
use nautilus_ctp::{
    exchange::future_id,
    instruments::{CtpInstrument, CtpOrderQuantityLimits, parse_future},
};
use nautilus_model::{identifiers::InstrumentId, instruments::FuturesContract};
use serde_json::Value;

fn field<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key].as_str().with_context(|| format!("Missing instrument field {key}"))
}

fn integer(row: &Value, key: &str) -> Result<i32> {
    row[key]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .with_context(|| format!("Missing or invalid instrument field {key}"))
}

fn capture_id(row: &Value) -> Result<InstrumentId> {
    future_id(
        field(row, "ExchangeID")?.parse()?,
        field(row, "ProductID")?,
        integer(row, "DeliveryYear")?,
        integer(row, "DeliveryMonth")?,
    )
}

pub(super) fn load(path: &Path, ids: &[InstrumentId]) -> Result<Vec<FuturesContract>> {
    parse(BufReader::new(File::open(path)?), ids)
        .with_context(|| format!("Invalid instrument query capture {}", path.display()))
}

fn parse(reader: impl BufRead, ids: &[InstrumentId]) -> Result<Vec<FuturesContract>> {
    let mut rows = Vec::new();
    for line in reader.lines() {
        let event: Value = serde_json::from_str(&line?)?;
        if event["kind"] == "instrument" && event["domain"] == "Trader" {
            rows.push(event);
        }
    }
    ids.iter().map(|id| {
        let matched: Vec<_> = rows.iter()
            .filter(|event| capture_id(&event["data"]).is_ok_and(|candidate| candidate == *id))
            .collect();
        let [event] = matched.as_slice() else {
            anyhow::bail!("Expected exactly one recorded instrument definition with delivery year and month for {id}");
        };
        let request = event["request_id"].as_i64().context("Missing instrument request ID")?;
        let responses: Vec<_> = rows.iter().filter(|row| {
            row["request_id"].as_i64() == Some(request) && row["connection"] == event["connection"]
        }).collect();
        ensure!(
            responses.last().is_some_and(|row| row["is_last"] == true)
                && responses.iter().filter(|row| row["is_last"] == true).count() == 1
                && responses.iter().all(|row| row["error_id"].is_null() || row["error_id"].as_i64() == Some(0)),
            "No successful completed instrument query for {id}"
        );
        let raw = &event["data"];
        let received: u64 = field(event, "received_ns")?.parse()?;
        ensure!(received > 0, "Invalid instrument receipt timestamp");
        let mut definition = parse_future(CtpInstrument {
            instrument_id: field(raw, "InstrumentID")?,
            exchange_id: field(raw, "ExchangeID")?,
            product_id: field(raw, "ProductID")?,
            product_class: field(raw, "ProductClass")?,
            delivery_year: integer(raw, "DeliveryYear")?,
            delivery_month: integer(raw, "DeliveryMonth")?,
            open_date: field(raw, "OpenDate")?,
            expire_date: field(raw, "ExpireDate")?,
            volume_multiple: integer(raw, "VolumeMultiple")?,
            price_tick: field(raw, "PriceTick")?.parse()?,
        }, received.into(), received.into())?;
        CtpOrderQuantityLimits::from_capture(raw)?.apply_to(&mut definition)?;
        ensure!(definition.id == *id, "Captured instrument identity mismatch");
        Ok(definition)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({"kind":"instrument","domain":"Trader","connection":"primary",
               "request_id":7,"is_last":true,"error_id":0,"received_ns":"1796717273230805297",
               "data":{"InstrumentID":"rb2701","ExchangeID":"SHFE","ProductID":"rb",
                       "ProductClass":"1","DeliveryYear":2027,"DeliveryMonth":1,
                       "OpenDate":"20260116","ExpireDate":"20270115",
                       "VolumeMultiple":10,"PriceTick":"1"}})
    }

    fn read(rows: &[Value]) -> Result<Vec<FuturesContract>> {
        let text = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        parse(text.as_bytes(), &["rb2701-XSGE.CTP".parse().unwrap()])
    }

    #[test]
    fn accepts_completed_query() {
        let definition = read(&[sample()]).unwrap().pop().unwrap();
        assert_eq!(definition.id.to_string(), "rb2701-XSGE.CTP");
        assert_eq!(definition.raw_symbol.as_str(), "rb2701");
        assert_eq!(definition.ts_init.as_u64(), 1796717273230805297);
    }

    #[test]
    fn capture_preserves_native_quantity_facts_without_fabricating_missing_values() {
        let old = read(&[sample()]).unwrap().pop().unwrap();
        assert!(CtpOrderQuantityLimits::from_contract(&old).unwrap().is_none());
        assert_eq!(old.min_quantity, Some(nautilus_model::types::Quantity::from(1)));
        assert_eq!(old.max_quantity, None);
        let mut recorded = sample();
        recorded["data"]["MinLimitOrderVolume"] = json!(2);
        recorded["data"]["MinMarketOrderVolume"] = json!(2);
        recorded["data"]["MaxLimitOrderVolume"] = json!(100);
        recorded["data"]["MaxMarketOrderVolume"] = json!(100);
        let definition = read(&[recorded]).unwrap().pop().unwrap();
        // Native order-size constraints are market evidence, not the
        // instrument's generic quantity/position bounds in Core.
        assert_eq!(definition.min_quantity, old.min_quantity);
        assert_eq!(definition.max_quantity, old.max_quantity);
        let limits = CtpOrderQuantityLimits::from_contract(&definition).unwrap().unwrap();
        assert_eq!(limits, CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2),
            max_limit_order_volume: Some(100),
            min_market_order_volume: Some(2),
            max_market_order_volume: Some(100),
        });
        assert!(limits.check_limit_quantity(1).is_err());
        assert!(limits.check_limit_quantity(2).is_ok());
        assert!(limits.check_limit_quantity(100).is_ok());
        assert!(limits.check_limit_quantity(101).is_err());

        let mut partial = sample();
        partial["data"]["MinLimitOrderVolume"] = json!(0);
        partial["data"]["MaxLimitOrderVolume"] = json!(100);
        let definition = read(&[partial]).unwrap().pop().unwrap();
        assert_eq!(definition.min_quantity, old.min_quantity);
        assert_eq!(definition.max_quantity, old.max_quantity);
        assert_eq!(CtpOrderQuantityLimits::from_contract(&definition).unwrap(), Some(CtpOrderQuantityLimits {
            min_limit_order_volume: Some(0),
            max_limit_order_volume: Some(100),
            min_market_order_volume: None,
            max_market_order_volume: None,
        }));
    }

    #[test]
    fn rejects_incomplete_failed_duplicate_or_wrong_identity() {
        let mut incomplete = sample();
        incomplete["is_last"] = json!(false);
        let mut foreign_terminal = sample();
        foreign_terminal["connection"] = json!("backup");
        foreign_terminal["data"] = Value::Null;
        assert!(read(&[incomplete.clone(), foreign_terminal]).is_err());
        assert!(read(&[incomplete]).is_err());
        let mut failed = sample();
        failed["error_id"] = json!(3);
        assert!(read(&[failed]).is_err());
        assert!(read(&[sample(), sample()]).is_err());
        let mut foreign = sample();
        foreign["data"]["ExchangeID"] = json!("DCE");
        assert!(read(&[foreign]).is_err());
        let mut missing_delivery = sample();
        missing_delivery["data"]["DeliveryYear"] = Value::Null;
        assert!(read(&[missing_delivery]).is_err());
    }
}
