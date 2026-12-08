//! Test-only bootstrap from a successful native instrument query recording.
use std::{fs::File, io::{BufRead, BufReader}, path::Path};

use anyhow::{Context, Result, ensure};
use nautilus_ctp::instruments::{CtpInstrument, parse_future};
use nautilus_model::{identifiers::InstrumentId, instruments::FuturesContract};
use serde_json::Value;

fn field<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key].as_str().with_context(|| format!("Missing instrument field {key}"))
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
        let matched: Vec<_> = rows.iter().filter(|event| {
            event["data"]["InstrumentID"].as_str() == Some(id.symbol.as_str())
                && event["data"]["ExchangeID"].as_str() == Some(id.venue.as_str())
        }).collect();
        let [event] = matched.as_slice() else {
            anyhow::bail!("Expected exactly one recorded instrument definition for {id}");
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
        let definition = parse_future(CtpInstrument {
            instrument_id: field(raw, "InstrumentID")?,
            exchange_id: field(raw, "ExchangeID")?,
            product_id: field(raw, "ProductID")?,
            product_class: field(raw, "ProductClass")?,
            open_date: field(raw, "OpenDate")?,
            expire_date: field(raw, "ExpireDate")?,
            volume_multiple: raw["VolumeMultiple"].as_i64().context("Missing VolumeMultiple")?.try_into()?,
            price_tick: field(raw, "PriceTick")?.parse()?,
        }, received.into(), received.into())?;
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
                       "ProductClass":"1","OpenDate":"20260116","ExpireDate":"20270115",
                       "VolumeMultiple":10,"PriceTick":"1"}})
    }

    fn read(rows: &[Value]) -> Result<Vec<FuturesContract>> {
        let text = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        parse(text.as_bytes(), &["rb2701.SHFE".parse().unwrap()])
    }

    #[test]
    fn accepts_completed_query() {
        let definition = read(&[sample()]).unwrap().pop().unwrap();
        assert_eq!(definition.id.to_string(), "rb2701.SHFE");
        assert_eq!(definition.ts_init.as_u64(), 1796717273230805297);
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
    }
}
