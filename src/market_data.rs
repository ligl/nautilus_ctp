//! Public CTP market-data records for Nautilus custom-data subscriptions.

mod bar;
pub use bar::CtpBar;
mod history;
pub use history::{CtpBarHistory, CtpHistoryRow, CtpHistorySeries};
use std::{any::Any, sync::Arc};

use nautilus_core::{Params, UnixNanos};
use nautilus_model::{
    data::{DataType, HasTsInit, custom::CustomDataTrait},
    identifiers::InstrumentId,
};
use serde::{Deserialize, Serialize};

/// Number of price levels carried in the SDK's depth market data structure.
pub const CTP_BOOK_LEVELS: usize = 5;

/// SDK price and displayed size at one depth level.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CtpMarketDataLevel {
    pub price: Option<f64>,
    pub volume: i32,
}

/// One CTP depth market-data callback with the original SDK floating-point values.
/// Volume and turnover are cumulative across the trading day.
///
/// Finite SDK sentinels (such as `f64::MAX`) are preserved. Non-finite values are
/// represented as missing to allow JSON serialization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CtpTick {
    pub instrument_id: InstrumentId,
    pub sdk_instrument_id: String,
    pub exchange_id: String,
    pub exchange_instrument_id: String,
    pub trading_day: String,
    pub action_day: String,
    pub update_time: String,
    pub update_millis: i32,
    pub last_price: Option<f64>,
    pub prev_settlement_price: Option<f64>,
    pub prev_close_price: Option<f64>,
    pub prev_open_interest: Option<f64>,
    pub open_price: Option<f64>,
    pub highest_price: Option<f64>,
    pub lowest_price: Option<f64>,
    pub volume: i32,
    pub turnover: Option<f64>,
    pub open_interest: Option<f64>,
    pub close_price: Option<f64>,
    pub settlement_price: Option<f64>,
    pub upper_limit_price: Option<f64>,
    pub lower_limit_price: Option<f64>,
    pub prev_delta: Option<f64>,
    pub curr_delta: Option<f64>,
    pub bids: [CtpMarketDataLevel; CTP_BOOK_LEVELS],
    pub asks: [CtpMarketDataLevel; CTP_BOOK_LEVELS],
    pub average_price: Option<f64>,
    pub banding_upper_price: Option<f64>,
    pub banding_lower_price: Option<f64>,
    /// Parsed exchange time, when the SDK's day and clock fields form a valid timestamp.
    pub exchange_timestamp: Option<UnixNanos>,
    pub ts_init: UnixNanos,
}

// The pinned CTP and OpenCTP SDKs use char[81] for instrument identifiers
// and char[9] for exchange/date/time fields. Preserve arbitrary replay text
// and lossy native decoding without allocating for ordinary wire fields.
#[cfg(any(feature = "openctp", feature = "ctp"))]
#[derive(Clone, Debug)]
pub(crate) enum WireText<const N: usize> {
    Inline { bytes: [u8; N], len: usize },
    Owned(String),
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
impl<const N: usize> WireText<N> {
    pub(crate) fn from_sdk(field: &[i8; N]) -> Self {
        let mut bytes = [0; N];
        let len = field.iter().position(|&byte| byte == 0).unwrap_or(N);
        for (dst, &src) in bytes[..len].iter_mut().zip(&field[..len]) {
            *dst = src as u8;
        }
        match std::str::from_utf8(&bytes[..len]) {
            Ok(text) => Self::Inline { len: text.trim_end().len(), bytes },
            Err(_) => Self::from(String::from_utf8_lossy(&bytes[..len]).trim_end().to_owned()),
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Inline { bytes, len } => std::str::from_utf8(&bytes[..*len])
                .expect("WireText inline constructor preserves UTF-8"),
            Self::Owned(text) => text,
        }
    }

    fn into_string(self) -> String {
        match self {
            Self::Inline { bytes, len } => std::str::from_utf8(&bytes[..len])
                .expect("WireText inline constructor preserves UTF-8").to_owned(),
            Self::Owned(text) => text,
        }
    }
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
impl<const N: usize> Default for WireText<N> {
    fn default() -> Self {
        Self::Inline { bytes: [0; N], len: 0 }
    }
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
impl<const N: usize> From<String> for WireText<N> {
    fn from(text: String) -> Self {
        if text.len() > N {
            return Self::Owned(text);
        }
        Self::from(text.as_str())
    }
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
impl<const N: usize> From<&str> for WireText<N> {
    fn from(text: &str) -> Self {
        if text.len() > N {
            return Self::Owned(text.to_owned());
        }
        let mut bytes = [0; N];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Self::Inline { bytes, len: text.len() }
    }
}

/// Owned MD callback fields before the Data worker resolves instrument identity.
/// No SDK handle, subscription policy or normalized market state is retained.
#[cfg(any(feature = "openctp", feature = "ctp"))]
#[derive(Debug)]
pub(crate) struct RawMarketData<Receipt = std::time::Instant> {
    pub sdk_instrument_id: WireText<81>,
    pub exchange_id: WireText<9>,
    pub exchange_instrument_id: WireText<81>,
    pub trading_day: WireText<9>,
    pub action_day: WireText<9>,
    pub update_time: WireText<9>,
    pub update_millis: i32,
    pub last_price: Option<f64>,
    pub prev_settlement_price: Option<f64>,
    pub prev_close_price: Option<f64>,
    pub prev_open_interest: Option<f64>,
    pub open_price: Option<f64>,
    pub highest_price: Option<f64>,
    pub lowest_price: Option<f64>,
    pub volume: i32,
    pub turnover: Option<f64>,
    pub open_interest: Option<f64>,
    pub close_price: Option<f64>,
    pub settlement_price: Option<f64>,
    pub upper_limit_price: Option<f64>,
    pub lower_limit_price: Option<f64>,
    pub prev_delta: Option<f64>,
    pub curr_delta: Option<f64>,
    pub bids: [CtpMarketDataLevel; CTP_BOOK_LEVELS],
    pub asks: [CtpMarketDataLevel; CTP_BOOK_LEVELS],
    pub average_price: Option<f64>,
    pub banding_upper_price: Option<f64>,
    pub banding_lower_price: Option<f64>,
    pub ts_init: UnixNanos,
    // Runtime admission coordinate, not part of the source snapshot.
    pub received_at: Receipt,
}

#[cfg(any(feature = "openctp", feature = "ctp"))]
impl<Receipt> RawMarketData<Receipt> {
    // Replay re-validates raw SDK fields through the same production path;
    // the previously parsed exchange timestamp is not authoritative.
    pub(crate) fn from_tick(tick: CtpTick, received_at: Receipt) -> Self {
        Self {
            sdk_instrument_id: tick.sdk_instrument_id.into(),
            exchange_id: tick.exchange_id.into(),
            exchange_instrument_id: tick.exchange_instrument_id.into(),
            trading_day: tick.trading_day.into(),
            action_day: tick.action_day.into(),
            update_time: tick.update_time.into(),
            update_millis: tick.update_millis,
            last_price: tick.last_price,
            prev_settlement_price: tick.prev_settlement_price,
            prev_close_price: tick.prev_close_price,
            prev_open_interest: tick.prev_open_interest,
            open_price: tick.open_price,
            highest_price: tick.highest_price,
            lowest_price: tick.lowest_price,
            volume: tick.volume,
            turnover: tick.turnover,
            open_interest: tick.open_interest,
            close_price: tick.close_price,
            settlement_price: tick.settlement_price,
            upper_limit_price: tick.upper_limit_price,
            lower_limit_price: tick.lower_limit_price,
            prev_delta: tick.prev_delta,
            curr_delta: tick.curr_delta,
            bids: tick.bids,
            asks: tick.asks,
            average_price: tick.average_price,
            banding_upper_price: tick.banding_upper_price,
            banding_lower_price: tick.banding_lower_price,
            ts_init: tick.ts_init,
            received_at,
        }
    }

    pub(crate) fn exchange(
        &self,
    ) -> Result<Option<crate::common::enums::CtpExchange>, crate::common::enums::UnknownCtpExchange> {
        if self.exchange_id.as_str().is_empty() {
            Ok(None)
        } else {
            self.exchange_id.as_str().parse().map(Some)
        }
    }

    pub(crate) fn into_tick(
        self,
        instrument_id: InstrumentId,
        exchange_timestamp: Option<UnixNanos>,
    ) -> CtpTick {
        CtpTick {
            instrument_id,
            exchange_timestamp,
            sdk_instrument_id: self.sdk_instrument_id.into_string(),
            exchange_id: self.exchange_id.into_string(),
            exchange_instrument_id: self.exchange_instrument_id.into_string(),
            trading_day: self.trading_day.into_string(),
            action_day: self.action_day.into_string(),
            update_time: self.update_time.into_string(),
            update_millis: self.update_millis,
            last_price: self.last_price,
            prev_settlement_price: self.prev_settlement_price,
            prev_close_price: self.prev_close_price,
            prev_open_interest: self.prev_open_interest,
            open_price: self.open_price,
            highest_price: self.highest_price,
            lowest_price: self.lowest_price,
            volume: self.volume,
            turnover: self.turnover,
            open_interest: self.open_interest,
            close_price: self.close_price,
            settlement_price: self.settlement_price,
            upper_limit_price: self.upper_limit_price,
            lower_limit_price: self.lower_limit_price,
            prev_delta: self.prev_delta,
            curr_delta: self.curr_delta,
            bids: self.bids,
            asks: self.asks,
            average_price: self.average_price,
            banding_upper_price: self.banding_upper_price,
            banding_lower_price: self.banding_lower_price,
            ts_init: self.ts_init,
        }
    }
}

#[cfg(all(test, any(feature = "openctp", feature = "ctp")))]
#[test]
fn wire_text_preserves_sdk_lossy_trimming_and_replay_text() {
    for field in [
        [0, 0, 0, 0, 0, 0, 0, 0, 0],
        [32, 97, 32, 0, 98, 0, 0, 0, 0],
        [97, 98, 99, 100, 101, 102, 103, 104, 105],
        [-1, -1, -1, -1, -1, -1, -1, -1, -1],
        [-30, -128, -125, 0, 0, 0, 0, 0, 0],
    ] {
        let bytes: Vec<u8> = field.iter().take_while(|&&b| b != 0).map(|&b| b as u8).collect();
        let expected = String::from_utf8_lossy(&bytes).trim_end().to_owned();
        let text = WireText::<9>::from_sdk(&field);
        assert_eq!(text.as_str(), expected);
        assert_eq!(text.into_string(), expected);
    }
    assert!(matches!(WireText::<9>::from("20261214"), WireText::Inline { .. }));
    let replay = "an overlong replay field \0 with trailing space ".to_owned();
    let text = WireText::<9>::from(replay.clone());
    assert!(matches!(&text, WireText::Owned(_)));
    assert_eq!(text.into_string(), replay);
}

impl CtpTick {
    /// Returns the subscription key for one configured CTP instrument.
    #[must_use]
    pub fn data_type(instrument_id: InstrumentId) -> DataType {
        DataType::new(
            Self::type_name_static(),
            Some(Params::new(
                [("instrument_id".to_owned(), instrument_id.to_string().into())]
                    .into_iter()
                    .collect(),
            )),
            None,
        )
    }
}

impl HasTsInit for CtpTick {
    fn ts_init(&self) -> UnixNanos {
        self.ts_init
    }
}

impl CustomDataTrait for CtpTick {
    fn type_name_static() -> &'static str {
        "CtpTick"
    }

    fn type_name(&self) -> &'static str {
        Self::type_name_static()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn ts_event(&self) -> UnixNanos {
        self.exchange_timestamp.unwrap_or(self.ts_init)
    }

    fn to_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    fn from_json(value: serde_json::Value) -> anyhow::Result<Arc<dyn CustomDataTrait>> {
        Ok(Arc::new(serde_json::from_value::<Self>(value)?))
    }

    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }

    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

#[cfg(all(test, any(feature = "ctp", feature = "openctp")))]
mod tests {
    use super::*;

    #[test]
    fn raw_tick_round_trip_preserves_every_wire_field() {
        let instrument_id: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let tick = CtpTick {
            instrument_id,
            sdk_instrument_id: "rb2701".into(),
            exchange_id: "SHFE".into(),
            exchange_instrument_id: "wire-instrument".into(),
            trading_day: "20261202".into(),
            action_day: "20261201".into(),
            update_time: "21:00:00".into(),
            update_millis: 500,
            last_price: Some(3101.0),
            prev_settlement_price: Some(3102.0),
            prev_close_price: Some(3103.0),
            prev_open_interest: Some(3104.0),
            open_price: Some(3105.0),
            highest_price: Some(3106.0),
            lowest_price: Some(3107.0),
            volume: 3108,
            turnover: Some(3109.0),
            open_interest: Some(3110.0),
            close_price: Some(3111.0),
            settlement_price: Some(3112.0),
            upper_limit_price: Some(3113.0),
            lower_limit_price: Some(3114.0),
            prev_delta: Some(3115.0),
            curr_delta: Some(3116.0),
            bids: std::array::from_fn(|i| CtpMarketDataLevel {
                price: Some(3100.0 - i as f64), volume: i as i32 + 1,
            }),
            asks: std::array::from_fn(|i| CtpMarketDataLevel {
                price: Some(3102.0 + i as f64), volume: i as i32 + 6,
            }),
            average_price: Some(f64::MAX),
            banding_upper_price: Some(3118.0),
            banding_lower_price: None,
            exchange_timestamp: Some(123_u64.into()),
            ts_init: 456_u64.into(),
        };
        let raw = RawMarketData::from_tick(tick.clone(), 17_u64);
        assert_eq!(raw.received_at, 17);
        assert_eq!(raw.exchange().unwrap(), Some(crate::exchange::CtpExchange::Shfe));
        // The caller supplies the identity and newly resolved exchange time.
        // Replay must not inherit the previously parsed timestamp.
        let mut expected = tick;
        expected.exchange_timestamp = None;
        assert_eq!(raw.into_tick(instrument_id, None), expected);
    }
}
