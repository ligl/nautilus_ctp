//! Recorded source input. This module only converts facts and records the
//! production bars delivered by the normal DataEngine/Actor path.

use std::{fs::File, io::{BufRead, BufReader, BufWriter, Write}, path::Path};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    config::CtpBarAttribution,
    instruments::{CtpInstrument, parse_future},
    market_data::{CtpMarketDataLevel, CtpTick, CTP_BOOK_LEVELS},
    replay::CtpReplayInput,
};
use nautilus_model::{data::BarType, instruments::FuturesContract};
use serde_json::Value;
use std::sync::Arc;

fn text<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key].as_str().with_context(|| format!("Missing string {key}"))
}

fn number(row: &Value, key: &str) -> Result<Option<f64>> {
    let value = &row[key];
    if value.is_null() { return Ok(None); }
    let n = match value.as_f64() {
        Some(n) => n,
        None => text(row, key)?.parse()?,
    };
    ensure!(n.is_finite(), "Nonfinite {key}");
    Ok(Some(n))
}

fn integer(row: &Value, key: &str) -> Result<i32> {
    Ok(row[key].as_i64().with_context(|| format!("Missing integer {key}"))?.try_into()?)
}

fn definition(path: &Path, symbol: &str) -> Result<FuturesContract> {
    let mut rows = Vec::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let event: Value = serde_json::from_str(&line?)?;
        if event["kind"] == "instrument" && event["domain"] == "Trader" {
            rows.push(event);
        }
    }
    let matches: Vec<_> = rows.iter().filter(|event| event["data"]["InstrumentID"] == symbol).collect();
    let [event] = matches.as_slice() else { anyhow::bail!("Expected exactly one instrument definition for {symbol}"); };
    let request = event["request_id"].as_i64().context("Missing instrument request ID")?;
    // Match the originating query and connection, not an unrelated terminal response.
    let same_request = |row: &&Value| row["request_id"].as_i64() == Some(request)
        && row["connection"] == event["connection"];
    let responses: Vec<_> = rows.iter().filter(same_request).collect();
    ensure!(responses.last().is_some_and(|row| row["is_last"] == true)
        && responses.iter().all(|row| row["error_id"].is_null() || row["error_id"].as_i64() == Some(0)),
        "No successful completed instrument query for {symbol}");
    let raw = &event["data"];
    ensure!(text(raw, "ExchangeID")? == "SHFE", "Unsupported replay exchange");
    parse_future(CtpInstrument {
        instrument_id: text(raw, "InstrumentID")?,
        exchange_id: text(raw, "ExchangeID")?,
        product_id: text(raw, "ProductID")?,
        product_class: text(raw, "ProductClass")?,
        open_date: text(raw, "OpenDate")?,
        expire_date: text(raw, "ExpireDate")?,
        volume_multiple: integer(raw, "VolumeMultiple")?,
        price_tick: text(raw, "PriceTick")?.parse()?,
    }, 0.into(), 0.into())
}

fn level(raw: &Value, price: &str, volume: &str) -> Result<CtpMarketDataLevel> {
    let price = number(raw, price)?;
    let volume = if raw[volume].is_null() { 0 } else { integer(raw, volume)? };
    ensure!(volume >= 0, "Negative book volume");
    Ok(CtpMarketDataLevel { price, volume })
}

fn load_input(event: &Value, instrument: &FuturesContract) -> Result<CtpReplayInput> {
    let raw = &event["data"];
    let id = instrument.id;
    ensure!(event["kind"] == "quote_snapshot"
        && text(raw, "InstrumentID")? == id.symbol.as_str()
        && text(raw, "ExchangeID")? == id.venue.as_str(), "Unexpected snapshot identity");
    let at = UnixNanos::from(text(event, "received_ns")?.parse::<u64>()?);
    let absent = CtpMarketDataLevel { price: None, volume: 0 };
    let mut bids = [absent; CTP_BOOK_LEVELS];
    let mut asks = bids;
    bids[0] = level(raw, "BidPrice1", "BidVolume1")?;
    asks[0] = level(raw, "AskPrice1", "AskVolume1")?;
    Ok(CtpReplayInput(CtpTick {
        instrument_id: id,
        sdk_instrument_id: id.symbol.to_string(),
        exchange_id: id.venue.to_string(),
        exchange_instrument_id: String::new(),
        trading_day: text(raw, "TradingDay")?.into(),
        action_day: text(raw, "ActionDay")?.into(),
        update_time: text(raw, "UpdateTime")?.into(),
        update_millis: integer(raw, "UpdateMillisec")?,
        last_price: number(raw, "LastPrice")?,
        prev_settlement_price: None,
        prev_close_price: None,
        prev_open_interest: None,
        open_price: None,
        highest_price: number(raw, "HighestPrice")?,
        lowest_price: number(raw, "LowestPrice")?,
        volume: integer(raw, "Volume")?,
        turnover: number(raw, "Turnover")?,
        open_interest: number(raw, "OpenInterest")?,
        close_price: None,
        settlement_price: None,
        upper_limit_price: None,
        lower_limit_price: None,
        prev_delta: None,
        curr_delta: None,
        bids, asks,
        average_price: None,
        banding_upper_price: None,
        banding_lower_price: None,
        exchange_timestamp: None,
        ts_init: at,
    }))
}

pub fn run(args: &[String]) -> Result<()> {
    let [mode, capture, metadata, symbol, output, convention] = args else {
        anyhow::bail!("usage: market-replay recorded <snapshot.jsonl> <instrument-query.jsonl> <symbol> <bars.csv> <plain|shfe-half-second>");
    };
    ensure!(mode == "recorded", "Unknown replay mode");
    let attribution = match convention.as_str() {
        "plain" => CtpBarAttribution::Plain,
        "shfe-half-second" => CtpBarAttribution::ShfeHalfSecond,
        _ => anyhow::bail!("Unknown recorded Bar timestamp convention: {convention}"),
    };
    let instrument = definition(Path::new(metadata), symbol)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let calendar = Arc::new(TradingCalendar::load(&root.join("config/calendar"))?);
    let mut inputs = Vec::new();
    let mut first = None;
    let mut last = None;
    for line in BufReader::new(File::open(capture)?).lines() {
        let event: Value = serde_json::from_str(&line?)?;
        let input = load_input(&event, &instrument)?;
        let at = input.0.ts_init;
        ensure!(last.is_none_or(|prev| at >= prev), "Unordered replay receipt");
        first.get_or_insert(at);
        last = Some(at);
        inputs.push(input.into_data());
    }
    let start = first.context("No replay input")?;
    let last = last.context("No replay input")?;
    // Allow publication of pending windows after the last observed snapshot.
    // This does not extend market coverage or inject an extra snapshot.
    let end = UnixNanos::from(last.as_u64().checked_add(2_000_000_000).context("Replay end overflow")?);
    let periods = [(1, "1-MINUTE"), (5, "5-MINUTE"), (15, "15-MINUTE"),
                   (30, "30-MINUTE"), (60, "1-HOUR")];
    let kinds: Vec<BarType> = periods.iter()
        .map(|(_, period)| format!("{}-{period}-LAST-EXTERNAL", instrument.id).parse())
        .collect::<std::result::Result<_, _>>()?;
    let bars = super::run(instrument, calendar, kinds.clone(), inputs, start, end, attribution)?;
    let mut file = BufWriter::new(File::create(output)?);
    writeln!(file, "period_minutes,end_ns,open,high,low,close,volume,ts_init_ns")?;
    for bar in bars {
        let index = kinds.iter().position(|kind| *kind == bar.bar_type).context("Unexpected bar type")?;
        writeln!(file, "{},{},{},{},{},{},{},{}", periods[index].0, bar.ts_event.as_u64(),
            bar.open, bar.high, bar.low, bar.close, bar.volume, bar.ts_init.as_u64())?;
    }
    file.flush()?;
    Ok(())
}
