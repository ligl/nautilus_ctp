//! Bounded session calendar and aggregation candidate, using authored schedules.
use anyhow::{Context, Result, ensure};
use jiff::{SignedDuration, Timestamp};
use nautilus_common::clock::VirtualClock;
use nautilus_core::{UnixNanos, datetime::get_timezone};
use nautilus_data::aggregation::{BarAggregator, TimeBarAggregator};
use nautilus_model::{
    data::{Bar, BarSpecification, BarType},
    enums::{AggregationSource, BarAggregation, BarIntervalType, PriceType},
    identifiers::InstrumentId,
    types::{Price, Quantity},
};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
const SECOND: u64 = 1_000_000_000;
pub fn instrument() -> InstrumentId {
    InstrumentId::from("I.CTPBAR")
}
pub fn timestamp(v: &str) -> Result<u64> {
    Ok(UnixNanos::from(v.parse::<Timestamp>()?).as_u64())
}
pub fn raw_time(raw: &Value) -> Result<u64> {
    let day = raw["ActionDay"].as_str().context("Missing ActionDay")?;
    ensure!(
        day.len() == 8 && day.is_ascii(),
        "Invalid synthetic ActionDay"
    );
    let input = format!(
        "{}-{}-{}T{}.{:03}+08:00",
        &day[0..4],
        &day[4..6],
        &day[6..8],
        raw["UpdateTime"].as_str().context("Missing time")?,
        raw["UpdateMillisec"].as_u64().context("Missing millis")?
    );
    timestamp(&input)
}
pub fn bar_type(case: &Value, source: AggregationSource) -> Result<BarType> {
    let aggregation = match case["aggregation"].as_str() {
        Some("MINUTE") => BarAggregation::Minute,
        Some("HOUR") => BarAggregation::Hour,
        Some("DAY") => BarAggregation::Day,
        _ => anyhow::bail!("Unsupported aggregation"),
    };
    Ok(BarType::new(
        instrument(),
        BarSpecification::new(
            case["step"].as_u64().context("Missing step")? as usize,
            aggregation,
            PriceType::Last,
        ),
        source,
    ))
}
#[derive(Clone, Debug)]
struct Session {
    start: u64,
    end: u64,
    day: String,
}
#[derive(Clone, Debug)]
struct Window {
    start: u64,
    end: u64,
    day: String,
    partial: bool,
    active_ns: u64,
}
#[derive(Clone, Debug)]
struct Ohlcv {
    open: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: u64,
}
#[derive(Clone, Debug)]
pub struct Emission {
    pub bar: Bar,
    pub context: Value,
}
#[derive(Debug)]
pub struct Candidate {
    sessions: Vec<Session>,
    windows: Vec<Window>,
    next: usize,
    active: BTreeMap<usize, Ohlcv>,
    last_volume: BTreeMap<String, u64>,
    seed: u64,
    last_ts: Option<u64>,
    watermark: u64,
    bar_type: BarType,
    policy: String,
    trade_ohlc_only: bool,
    reconnect: Option<Reconnect>,
    pub normalized: Vec<Value>,
}

#[derive(Debug, Default)]
struct Reconnect {
    last_snapshot: Option<Value>,
    invalid_window: Option<usize>,
    disconnected: bool,
    disconnects: usize,
    duplicate: usize,
    late: usize,
    baselines: usize,
}

pub fn input_time(input: &Value) -> Result<u64> {
    input["receive_ns"]
        .as_u64()
        .map_or_else(|| raw_time(input), Ok)
}

impl Candidate {
    pub fn new(case: &Value) -> Result<Self> {
        ensure!(case["step"] == 1, "This experiment only supports step 1");
        let policy = case["bar_policy"]
            .as_str()
            .context("Explicit bar policy required")?;
        ensure!(
            matches!(policy, "SESSION_ANCHORED" | "TRADING_TIME" | "TRADING_DAY"),
            "Unknown policy"
        );
        let mut sessions = vec![];
        for s in case["sessions"].as_array().context("Missing sessions")? {
            let start = s["start_ns"].as_u64().context("Missing start")?;
            let end = s["end_ns"].as_u64().context("Missing end")?;
            ensure!(
                timestamp(&format!(
                    "{}+08:00",
                    s["start_local"].as_str().context("Missing local start")?
                ))? == start,
                "Session timestamp mismatch"
            );
            ensure!(
                timestamp(&format!(
                    "{}+08:00",
                    s["end_local"].as_str().context("Missing local end")?
                ))? == end,
                "Session timestamp mismatch"
            );
            ensure!(start < end, "Empty session");
            sessions.push(Session {
                start,
                end,
                day: s["trading_day"]
                    .as_str()
                    .context("Missing business day")?
                    .into(),
            });
        }
        ensure!(!sessions.is_empty(), "Missing sessions");
        sessions.sort_by_key(|s| s.start);
        ensure!(
            sessions.windows(2).all(|p| p[0].end <= p[1].start),
            "Overlapping sessions"
        );
        let mut windows = vec![];
        match case["aggregation"].as_str() {
            Some("DAY") => {
                ensure!(policy == "TRADING_DAY", "Daily policy mismatch");
                let mut days: BTreeMap<String, (u64, u64)> = BTreeMap::new();
                for s in &sessions {
                    let entry = days.entry(s.day.clone()).or_insert((s.start, s.end));
                    entry.0 = entry.0.min(s.start);
                    entry.1 = entry.1.max(s.end);
                }
                for (day, (start, end)) in days {
                    windows.push(Window {
                        start,
                        end,
                        day: day.clone(),
                        partial: false,
                        active_ns: sessions
                            .iter()
                            .filter(|s| s.day == day)
                            .map(|s| s.end - s.start)
                            .sum(),
                    });
                }
            }
            Some(kind @ ("MINUTE" | "HOUR")) => {
                ensure!(policy != "TRADING_DAY", "Intraday policy mismatch");
                let interval = if kind == "MINUTE" {
                    60 * SECOND
                } else {
                    3600 * SECOND
                };
                if policy == "TRADING_TIME" {
                    let mut days: BTreeMap<String, Vec<&Session>> = BTreeMap::new();
                    for s in &sessions {
                        days.entry(s.day.clone()).or_default().push(s);
                    }
                    for (day, segments) in days {
                        let mut start = None;
                        let mut collected = 0;
                        let mut end = 0;
                        for s in segments {
                            let mut pos = s.start;
                            while pos < s.end {
                                let first = *start.get_or_insert(pos);
                                let take = (interval - collected).min(s.end - pos);
                                pos += take;
                                collected += take;
                                end = pos;
                                if collected == interval {
                                    windows.push(Window {
                                        start: first,
                                        end,
                                        day: day.clone(),
                                        partial: false,
                                        active_ns: collected,
                                    });
                                    start = None;
                                    collected = 0;
                                }
                            }
                        }
                        if let Some(start) = start {
                            windows.push(Window {
                                start,
                                end,
                                day,
                                partial: true,
                                active_ns: collected,
                            });
                        }
                    }
                } else {
                    for s in &sessions {
                        let mut start = s.start;
                        while start < s.end {
                            let end = (start + interval).min(s.end);
                            windows.push(Window {
                                start,
                                end,
                                day: s.day.clone(),
                                partial: end - start < interval,
                                active_ns: end - start,
                            });
                            start = end;
                        }
                    }
                }
            }
            _ => anyhow::bail!("Unknown aggregation"),
        }
        windows.sort_by_key(|w| w.end);
        ensure!(
            windows.windows(2).all(|p| p[0].end <= p[1].start),
            "Interleaved business-day windows unsupported"
        );
        Ok(Self {
            sessions,
            windows,
            next: 0,
            active: BTreeMap::new(),
            last_volume: BTreeMap::new(),
            seed: case["initial_cumulative_volume"]
                .as_u64()
                .context("Explicit cumulative seed required")?,
            last_ts: None,
            watermark: 0,
            bar_type: bar_type(case, AggregationSource::External)?,
            policy: policy.into(),
            trade_ohlc_only: case["trade_ohlc_only"] == true,
            reconnect: (case["reconnect_profile"] == "DISCARD_INCOMPLETE_REBASE_VOLUME")
                .then(Reconnect::default),
            normalized: vec![],
        })
    }
    #[cfg(feature = "session-backtest")]
    pub fn deadlines(&self) -> impl Iterator<Item = u64> + '_ {
        self.windows.iter().map(|window| window.end)
    }

    #[cfg(feature = "session-backtest")]
    pub fn next_deadline(&self) -> Option<u64> {
        self.windows.get(self.next).map(|window| window.end)
    }

    pub fn advance(&mut self, to: u64) -> Vec<Emission> {
        assert!(
            to >= self.watermark,
            "Event-time driver cannot move backwards"
        );
        let mut output = vec![];
        while let Some(deadline) = self
            .windows
            .get(self.next)
            .map(|w| w.end)
            .filter(|end| *end <= to)
        {
            output.extend(self.close_at(deadline));
        }
        self.watermark = to;
        output
    }
    // Deterministic event-time timer driver: close at each scheduled deadline,
    // even if the next snapshot arrives after an overnight or weekend gap.
    fn close_at(&mut self, to: u64) -> Vec<Emission> {
        let mut output = vec![];
        while self.next < self.windows.len() && self.windows[self.next].end <= to {
            let w = &self.windows[self.next];
            if let Some(o) = self.active.remove(&self.next) {
                let ts = UnixNanos::from(w.end);
                let bar = Bar::new(
                    self.bar_type,
                    o.open,
                    o.high,
                    o.low,
                    o.close,
                    Quantity::from(o.volume.to_string().as_str()),
                    ts,
                    ts,
                );
                output.push(Emission{bar,context:json!({"bar_type":self.bar_type.to_string(),"ts_event":w.end,"emitted_at_ns":to,"window_start":w.start,"trading_day":w.day,"partial":w.partial,"active_duration_ns":w.active_ns,"policy":self.policy,"calendar":"AUTHORED_INTERVALS"})});
            }
            self.next += 1;
        }
        output
    }
    pub fn snapshot(&mut self, raw: &Value) -> Result<Vec<Emission>> {
        self.apply_snapshot(raw, false)
    }

    pub fn input(&mut self, input: &Value) -> Result<Vec<Emission>> {
        if self.reconnect.is_some() && input["md_disconnected"] == true {
            let now = input_time(input)?;
            let output = self.advance(now);
            self.active.remove(&self.next);
            let reconnect = self.reconnect.as_mut().unwrap();
            reconnect.disconnected = true;
            reconnect.disconnects += 1;
            return Ok(output);
        }
        let Some(reconnect) = self.reconnect.as_mut() else {
            return self.snapshot(input);
        };
        let raw = input.get("snapshot").context("Missing raw snapshot")?;
        let ts = raw_time(raw)?;
        ensure!(
            ts <= input_time(input)?,
            "Quote arrived before its event time"
        );
        if reconnect.last_snapshot.as_ref() == Some(raw) {
            reconnect.duplicate += 1;
            return Ok(vec![]);
        }
        if ts < self.watermark || self.last_ts.is_some_and(|last| ts < last) {
            reconnect.late += 1;
            return Ok(vec![]);
        }
        let rebase = input["reconnect_baseline"] == true;
        ensure!(
            rebase == reconnect.disconnected,
            "Expected a baseline only after connection loss"
        );
        let output = self.apply_snapshot(raw, rebase)?;
        self.reconnect.as_mut().unwrap().last_snapshot = Some(raw.clone());
        Ok(output)
    }

    pub fn reconnect_stats(&self) -> Value {
        self.reconnect.as_ref().map_or(Value::Null, |state| {
            json!({"duplicates":state.duplicate,"late":state.late,"baselines":state.baselines,
                "disconnects":state.disconnects})
        })
    }

    fn apply_snapshot(&mut self, raw: &Value, rebase: bool) -> Result<Vec<Emission>> {
        let ts = raw_time(raw)?;
        ensure!(ts >= self.watermark, "BEFORE_RECOVERED_WATERMARK");
        ensure!(self.last_ts.is_none_or(|last| ts >= last), "OUT_OF_ORDER");
        let session = self
            .sessions
            .iter()
            .find(|s| s.start <= ts && ts < s.end)
            .context("OFF_SESSION")?;
        let day = raw["TradingDay"].as_str().context("Missing TradingDay")?;
        ensure!(day == session.day, "TRADING_DAY_MISMATCH");
        let cum = raw["Volume"].as_u64().context("Missing Volume")?;
        let last = *self.last_volume.get(day).unwrap_or(&self.seed);
        ensure!(rebase || cum >= last, "CUMULATIVE_VOLUME_DECREASE");
        let size = if rebase { 0 } else { cum - last };
        let price = (!(self.trade_ohlc_only && size == 0))
            .then(|| {
                raw["LastPrice"]
                    .as_str()
                    .context("Missing price")
                    .map(Price::from)
            })
            .transpose()?;
        let output = self.advance(ts);
        let index = self
            .windows
            .iter()
            .position(|w| w.start <= ts && ts < w.end && w.day == day)
            .context("No target window")?;
        ensure!(index >= self.next, "Already closed window");
        if let Some(reconnect) = self.reconnect.as_mut() {
            if rebase {
                reconnect.disconnected = false;
                reconnect.baselines += 1;
                reconnect.invalid_window = Some(index);
                self.active.remove(&index);
            }
            if reconnect.invalid_window == Some(index) {
                self.last_volume.insert(day.into(), cum);
                self.last_ts = Some(ts);
                return Ok(output);
            }
        }
        self.last_volume.insert(day.into(), cum);
        self.last_ts = Some(ts);
        let Some(price) = price else {
            return Ok(output);
        };
        self.active
            .entry(index)
            .and_modify(|o| {
                o.high = o.high.max(price);
                o.low = o.low.min(price);
                o.close = price;
                o.volume += size;
            })
            .or_insert(Ohlcv {
                open: price,
                high: price,
                low: price,
                close: price,
                volume: size,
            });
        self.normalized.push(json!({"ts_event":ts,"trading_day":day,"price":price.to_string(),"size":size,"cumulative":cum}));
        Ok(output)
    }
}
pub fn canonical(bar: &Bar) -> Value {
    json!({"ts_event":bar.ts_event.as_u64(),"open":bar.open.to_string(),"high":bar.high.to_string(),"low":bar.low.to_string(),"close":bar.close.to_string(),"volume":bar.volume.to_string()})
}
pub fn canonical_emission(e: &Emission) -> Value {
    let mut row = canonical(&e.bar);
    row["trading_day"] = e.context["trading_day"].clone();
    row["partial"] = e.context["partial"].clone();
    row
}
pub fn context_policy(v: &Value) -> Value {
    json!({"window_start":v["window_start"],"active_duration_ns":v["active_duration_ns"],"policy":v["policy"]})
}
pub fn candidate(case: &Value) -> Result<(Vec<Emission>, Vec<Value>)> {
    let mut model = Candidate::new(case)?;
    let mut output = vec![];
    for tick in case["snapshots"].as_array().context("Missing snapshots")? {
        output.extend(model.snapshot(tick)?);
    }
    output.extend(model.advance(case["finish_ns"].as_u64().context("Missing finish")?));
    Ok((output, model.normalized))
}
fn drive(clock: &Rc<RefCell<VirtualClock>>, to: u64) {
    loop {
        let next = clock.borrow().next_event_time_ns();
        let Some(next) = next.filter(|next| next.as_u64() <= to) else {
            break;
        };
        let events = clock.borrow_mut().advance_time(next, true);
        let handlers = clock.borrow().match_handlers(events);
        for handler in handlers {
            handler.run();
        }
    }
    let events = clock.borrow_mut().advance_time(UnixNanos::from(to), true);
    assert!(events.is_empty());
}
pub fn native(case: &Value, variant: &Value) -> Result<Value> {
    // Use the candidate only as bounded input normalization; all bar construction below is Core.
    let (_, ticks) = candidate(case)?;
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    clock.borrow_mut().advance_time(
        UnixNanos::from(ticks[0]["ts_event"].as_u64().unwrap() - 1),
        true,
    );
    let rows = Rc::new(RefCell::new(vec![]));
    let sink = rows.clone();
    let native = TimeBarAggregator::new(
        bar_type(case, AggregationSource::Internal)?,
        0,
        0,
        clock.clone(),
        move |b| sink.borrow_mut().push(b),
        variant["empty"].as_bool().context("Empty flag")?,
        true,
        BarIntervalType::LeftOpen,
        Some(SignedDuration::from_hours(
            variant["origin_hours"].as_i64().context("Missing origin")?,
        )),
        get_timezone("Asia/Shanghai")?,
        0,
        false,
    );
    let rc: Rc<RefCell<Box<dyn BarAggregator>>> = Rc::new(RefCell::new(Box::new(native)));
    rc.borrow_mut().start_timer(Some(rc.clone()));
    for tick in ticks {
        let ts = tick["ts_event"].as_u64().unwrap();
        drive(&clock, ts);
        rc.borrow_mut().update(
            Price::from(tick["price"].as_str().unwrap()),
            Quantity::from(tick["size"].as_u64().unwrap().to_string().as_str()),
            UnixNanos::from(ts),
        );
    }
    drive(
        &clock,
        case["finish_ns"].as_u64().context("Missing finish")?,
    );
    rc.borrow_mut().stop();
    let bars: Vec<_> = rows.borrow().iter().map(canonical).collect();
    let golden: Vec<_> = case["expected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            let mut row = v.clone();
            row.as_object_mut().unwrap().remove("trading_day");
            row.as_object_mut().unwrap().remove("partial");
            row
        })
        .collect();
    let matched = bars == golden;
    Ok(
        json!({"configuration":variant,"bars":bars,"matches_session_golden":matched,"verdict_matches_spec":matched==variant["expected_match"].as_bool().unwrap(),
        "timer_before_same_timestamp_snapshot":true,"native_interval_type":"LeftOpen, close timestamp; deterministic timer-first admission"}),
    )
}

impl Candidate {
    fn configuration(&self) -> Value {
        let mut config = json!({"bar_type":self.bar_type.to_string(),"policy":self.policy,"seed":self.seed,
            "sessions":self.sessions.iter().map(|s|json!({"start":s.start,"end":s.end,"day":s.day})).collect::<Vec<_>>()});
        if self.trade_ohlc_only {
            config["trade_ohlc_only"] = json!(true);
        }
        config
    }
    /// Explicit adapter state; contains no future market input or golden outputs.
    pub fn checkpoint(&self) -> Value {
        json!({"version":1,"configuration":self.configuration(),"watermark":self.watermark,
            "next":self.next,"last_ts":self.last_ts,"last_volume":self.last_volume,
            "active":self.active.iter().map(|(index,o)|json!({"index":index,"open":o.open.to_string(),"high":o.high.to_string(),"low":o.low.to_string(),"close":o.close.to_string(),"volume":o.volume})).collect::<Vec<_>>()})
    }
    pub fn restore(case: &Value, state: &Value) -> Result<Self> {
        ensure!(state["version"] == 1, "CHECKPOINT_VERSION");
        let mut agg = Self::new(case)?;
        ensure!(
            state["configuration"] == agg.configuration(),
            "CHECKPOINT_CALENDAR_MISMATCH"
        );
        agg.watermark = state["watermark"]
            .as_u64()
            .context("CHECKPOINT_WATERMARK")?;
        agg.next = state["next"].as_u64().context("CHECKPOINT_NEXT")? as usize;
        ensure!(
            agg.next
                == agg
                    .windows
                    .iter()
                    .take_while(|w| w.end <= agg.watermark)
                    .count(),
            "CHECKPOINT_WINDOW_CURSOR"
        );
        agg.last_ts = if state["last_ts"].is_null() {
            None
        } else {
            Some(state["last_ts"].as_u64().context("CHECKPOINT_LAST_TS")?)
        };
        ensure!(
            agg.last_ts.is_none_or(|ts| ts <= agg.watermark),
            "CHECKPOINT_TIME"
        );
        agg.last_volume = serde_json::from_value(
            state
                .get("last_volume")
                .context("CHECKPOINT_VOLUME")?
                .clone(),
        )?;
        ensure!(
            agg.last_volume
                .keys()
                .all(|day| agg.sessions.iter().any(|s| s.day == *day)),
            "CHECKPOINT_UNKNOWN_DAY"
        );
        for item in state["active"].as_array().context("CHECKPOINT_ACTIVE")? {
            let index = item["index"].as_u64().context("CHECKPOINT_INDEX")? as usize;
            let w = agg.windows.get(index).context("CHECKPOINT_WINDOW")?;
            ensure!(
                index >= agg.next && w.start <= agg.watermark && agg.watermark < w.end,
                "CHECKPOINT_ACTIVE_WINDOW"
            );
            let price = |k: &str| -> Result<Price> {
                item[k]
                    .as_str()
                    .context("CHECKPOINT_PRICE")?
                    .parse()
                    .map_err(anyhow::Error::msg)
            };
            let o = Ohlcv {
                open: price("open")?,
                high: price("high")?,
                low: price("low")?,
                close: price("close")?,
                volume: item["volume"].as_u64().context("CHECKPOINT_VOLUME")?,
            };
            ensure!(
                o.high >= o.open
                    && o.high >= o.close
                    && o.low <= o.open
                    && o.low <= o.close
                    && o.high >= o.low,
                "CHECKPOINT_OHLC"
            );
            ensure!(
                agg.last_volume.get(&w.day).is_some_and(|v| o.volume <= *v),
                "CHECKPOINT_VOLUME"
            );
            ensure!(
                agg.active.insert(index, o).is_none(),
                "CHECKPOINT_DUPLICATE_WINDOW"
            );
        }
        if let Some(ts) = agg.last_ts {
            let s = agg
                .sessions
                .iter()
                .find(|s| s.start <= ts && ts < s.end)
                .context("CHECKPOINT_LAST_SESSION")?;
            ensure!(
                agg.last_volume.contains_key(&s.day),
                "CHECKPOINT_LAST_VOLUME"
            );
            if let Some((index, _)) = agg
                .windows
                .iter()
                .enumerate()
                .find(|(_, w)| w.start <= ts && ts < w.end && w.end > agg.watermark)
            {
                ensure!(agg.active.contains_key(&index), "CHECKPOINT_ACTIVE_MISSING");
            }
        }
        Ok(agg)
    }
}
