//! Tick data shared by the independent reconciliation and aggregation jobs.

use crate::market_data::{CtpMarketDataLevel, CtpTick};
use anyhow::Result;
use jiff::{Timestamp, civil::Date, tz};
use nautilus_core::UnixNanos;
use nautilus_model::instruments::FuturesContract;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct TickFile {
    pub instrument: FuturesContract,
    pub trading_day: Date,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub ticks: Vec<Tick>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tick {
    Recorded(Box<CtpTick>),
    Recovered(RecoveredTick),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct RecoveredTick {
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
    pub volume: i32,
    pub open_interest: u64,
    pub last_price: Option<f64>,
    pub turnover: Option<f64>,
}

impl RecoveredTick {
    /// Supplies only the evidenced fields to the Adapter's Bar projection.
    pub(crate) fn into_bar_input(self, future: &FuturesContract, day: &str) -> Result<CtpTick> {
        let timestamp = Timestamp::from_nanosecond(i128::from(self.ts_event.as_u64()))?;
        let local = timestamp.to_zoned(tz::db().get("Asia/Shanghai")?);
        let absent = CtpMarketDataLevel {
            price: None,
            volume: 0,
        };
        Ok(CtpTick {
            instrument_id: future.id,
            sdk_instrument_id: future.raw_symbol.to_string(),
            exchange_id: String::new(),
            exchange_instrument_id: String::new(),
            trading_day: day.to_owned(),
            action_day: local.date().strftime("%Y%m%d").to_string(),
            update_time: local.time().strftime("%H:%M:%S").to_string(),
            update_millis: timestamp.subsec_nanosecond() / 1_000_000,
            last_price: self.last_price,
            prev_settlement_price: None,
            prev_close_price: None,
            prev_open_interest: None,
            open_price: None,
            highest_price: None,
            lowest_price: None,
            volume: self.volume,
            turnover: self.turnover,
            open_interest: Some(self.open_interest as f64),
            close_price: None,
            settlement_price: None,
            upper_limit_price: None,
            lower_limit_price: None,
            prev_delta: None,
            curr_delta: None,
            bids: [absent; 5],
            asks: [absent; 5],
            average_price: None,
            banding_upper_price: None,
            banding_lower_price: None,
            exchange_timestamp: Some(self.ts_event),
            ts_init: self.ts_init,
        })
    }
}
