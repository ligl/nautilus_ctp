//! Recorded source input. This module only converts facts and records the
//! production bars delivered by the normal DataEngine/Actor path.

use std::{collections::{BTreeMap, BTreeSet}, fs::File, io::{BufRead, BufReader, BufWriter, Write}, path::Path};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    exchange::split_future_id,
    instruments::{CtpInstrument, CtpOrderQuantityLimits, parse_future},
    market_data::{CtpMarketDataLevel, CtpTick, CTP_BOOK_LEVELS},
    replay::{CtpBarClosePolicy, CtpReplayInput},
};
use nautilus_model::{data::BarType, instruments::FuturesContract};
use serde_json::Value;
use std::sync::Arc;

use super::BarOutputs;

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
    if key == "OpenInterest" && !n.is_finite() { return Ok(None); }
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
    let mut instrument = parse_future(CtpInstrument {
        instrument_id: text(raw, "InstrumentID")?,
        exchange_id: text(raw, "ExchangeID")?,
        product_id: text(raw, "ProductID")?,
        product_class: text(raw, "ProductClass")?,
        delivery_year: integer(raw, "DeliveryYear")?,
        delivery_month: integer(raw, "DeliveryMonth")?,
        open_date: text(raw, "OpenDate")?,
        expire_date: text(raw, "ExpireDate")?,
        volume_multiple: integer(raw, "VolumeMultiple")?,
        price_tick: text(raw, "PriceTick")?.parse()?,
    }, 0.into(), 0.into())?;
    CtpOrderQuantityLimits::from_capture(raw)?.apply_to(&mut instrument)?;
    Ok(instrument)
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
    let exchange = text(raw, "ExchangeID")?;
    let (_, market) = split_future_id(&id)?;
    ensure!(event["kind"] == "quote_snapshot"
        && text(raw, "InstrumentID")? == instrument.raw_symbol.as_str()
        && (exchange.is_empty() || exchange == market.as_str()), "Unexpected snapshot identity");
    let at = UnixNanos::from(text(event, "received_ns")?.parse::<u64>()?);
    let absent = CtpMarketDataLevel { price: None, volume: 0 };
    let mut bids = [absent; CTP_BOOK_LEVELS];
    let mut asks = bids;
    bids[0] = level(raw, "BidPrice1", "BidVolume1")?;
    asks[0] = level(raw, "AskPrice1", "AskVolume1")?;
    Ok(CtpReplayInput(CtpTick {
        instrument_id: id,
        sdk_instrument_id: instrument.raw_symbol.to_string(),
        exchange_id: exchange.to_owned(),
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

fn connection(event: &Value) -> &str {
    event["connection"].as_str().filter(|value| !value.is_empty()).unwrap_or("<legacy>")
}

fn market_event(event: &Value) -> bool {
    event["domain"].is_null() || event["domain"] == "MD"
}

fn selected_quote(event: &Value, symbol: &str) -> bool {
    market_event(event) && event["kind"] == "quote_snapshot"
        && event["data"]["InstrumentID"] == symbol
}

pub fn run(args: &[String]) -> Result<()> {
    let [mode, capture, metadata, symbol, output, options @ ..] = args else {
        anyhow::bail!("usage: market-replay recorded <capture.jsonl> <instrument-query.jsonl> <symbol> <bars.csv> [--connection NAME] [--through-ns NS] [--ordinary-ms N] [--phase-end-ms N] [--daily] [--open-interest | --open-interest-only]");
    };
    ensure!(mode == "recorded", "Unknown replay mode");
    let mut requested = None;
    let mut through: Option<u64> = None;
    let mut ordinary_ms: Option<u64> = None;
    let mut phase_end_ms: Option<u64> = None;
    let mut daily = false;
    let mut outputs = BarOutputs::Standard;
    let mut options = options.iter();
    while let Some(option) = options.next() {
        if option == "--daily" {
            ensure!(!daily, "Repeated --daily");
            daily = true;
            continue;
        }
        if matches!(option.as_str(), "--open-interest" | "--open-interest-only") {
            ensure!(outputs == BarOutputs::Standard, "Select one open-interest output mode");
            outputs = if option == "--open-interest-only" { BarOutputs::Extended } else { BarOutputs::Both };
            continue;
        }
        let value = options.next().context("Missing replay option value")?;
        match option.as_str() {
            "--connection" if requested.is_none() => requested = Some(value.as_str()),
            "--through-ns" if through.is_none() => through = Some(value.parse()?),
            "--ordinary-ms" if ordinary_ms.is_none() => ordinary_ms = Some(value.parse()?),
            "--phase-end-ms" if phase_end_ms.is_none() => phase_end_ms = Some(value.parse()?),
            _ => anyhow::bail!("Unknown or repeated replay option {option}"),
        }
    }
    // Select exactly one native connection. Never merge counters from
    // multiple fronts, or silently bridge a recorded disconnection.
    let mut candidates = BTreeSet::new();
    for line in BufReader::new(File::open(capture)?).lines() {
        let event: Value = serde_json::from_str(&line?)?;
        if selected_quote(&event, symbol) {
            candidates.insert(connection(&event).to_owned());
        }
    }
    let selected = match requested {
        Some(name) if candidates.contains(name) => name.to_owned(),
        Some(name) => anyhow::bail!("No snapshots for {symbol} on {name}; candidates: {candidates:?}"),
        None if candidates.len() == 1 => candidates.into_iter().next().unwrap(),
        None => anyhow::bail!("Select exactly one connection for {symbol}: {candidates:?}"),
    };
    let instrument = definition(Path::new(metadata), symbol)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let calendar = Arc::new(TradingCalendar::load(&root.join("config/calendar"))?);
    let mut inputs = Vec::new();
    let mut first = None;
    let mut last = None;
    let mut connected = false;
    let mut subscription_ack = false;
    let mut subscription_complete = false;
    let mut all_quotes_acknowledged = true;
    for line in BufReader::new(File::open(capture)?).lines() {
        let event: Value = serde_json::from_str(&line?)?;
        if !market_event(&event) || connection(&event) != selected {
            continue;
        }
        ensure!(event["error_id"].is_null() || event["error_id"].as_i64() == Some(0),
            "Selected MD connection contains an error");
        match event["kind"].as_str() {
            Some("front_disconnected" | "error") => anyhow::bail!("Selected MD connection is interrupted"),
            Some("front_connected") => {
                ensure!(!connected && inputs.is_empty(), "Selected MD capture contains multiple generations");
                connected = true;
            }
            Some("subscribe") => {
                if event["data"]["InstrumentID"] == *symbol {
                    subscription_ack = true;
                }
                if event["is_last"] == true {
                    subscription_complete = true;
                }
            }
            Some("unsubscribe") if event["data"]["InstrumentID"] == *symbol => {
                anyhow::bail!("Selected MD capture contains a subscription interruption");
            }
            _ => {}
        }
        if !selected_quote(&event, symbol) {
            continue;
        }
        all_quotes_acknowledged &= connected && subscription_ack && subscription_complete;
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
    let default_end = last.as_u64().checked_add(2_000_000_000).context("Replay end overflow")?;
    let end = UnixNanos::from(through.unwrap_or(default_end));
    ensure!(end >= last, "Replay end precedes last input receipt");
    eprintln!("Replay connection={selected}, snapshots={}, observed subscription acknowledgement for every snapshot={all_quotes_acknowledged}", inputs.len());
    if !all_quotes_acknowledged {
        eprintln!("WARNING: snapshot-only or incomplete subscription evidence; replay does not certify native coverage");
    }
    let mut periods = vec![(1, "1-MINUTE"), (5, "5-MINUTE"), (15, "15-MINUTE"),
                   (30, "30-MINUTE"), (60, "1-HOUR")];
    if daily {
        periods.push((1440, "1-DAY"));
    }
    let kinds: Vec<BarType> = periods.iter()
        .map(|(_, period)| format!("{}-{period}-LAST-EXTERNAL", instrument.id).parse())
        .collect::<std::result::Result<_, _>>()?;
    let policy = CtpBarClosePolicy::from_millis(ordinary_ms.unwrap_or(2000), phase_end_ms.unwrap_or(2000))?;
    eprintln!("Replay close policy: {policy:?}");
    let (bars, extensions) = super::run(instrument, calendar, kinds.clone(), inputs, start, end,
        (policy, outputs))?;
    let interest: BTreeMap<_, _> = extensions.iter().map(|bar| ((bar.bar_type, bar.ts_event), bar.open_interest)).collect();
    ensure!(interest.len() == extensions.len(), "Duplicated CtpBar replay window");
    let mut file = BufWriter::new(std::fs::OpenOptions::new().write(true).create_new(true).open(output)?);
    write!(file, "period_minutes,end_ns,open,high,low,close,volume,ts_init_ns")?;
    if outputs != BarOutputs::Standard { write!(file, ",open_interest")?; }
    writeln!(file)?;
    for bar in bars {
        let index = kinds.iter().position(|kind| *kind == bar.bar_type).context("Unexpected bar type")?;
        write!(file, "{},{},{},{},{},{},{},{}", periods[index].0, bar.ts_event.as_u64(),
            bar.open, bar.high, bar.low, bar.close, bar.volume, bar.ts_init.as_u64())?;
        if outputs != BarOutputs::Standard {
            write!(file, ",")?;
            if let Some(oi) = interest.get(&(bar.bar_type, bar.ts_event)) { write!(file, "{oi}")?; }
        }
        writeln!(file)?;
    }
    file.flush()?;
    Ok(())
}
