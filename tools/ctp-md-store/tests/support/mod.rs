use nautilus_ctp::{
    calendar::TradingCalendar,
    instruments::{CtpInstrument, parse_shfe_future},
    market_data::{CtpMarketDataLevel, CtpTick},
};
use nautilus_model::{
    data::{Bar, BarType},
    instruments::FuturesContract,
    types::{Price, Quantity},
};
use std::{path::Path, sync::Arc};

pub(super) const SECOND: u64 = 1_000_000_000;
// 2026-10-09 21:00:00 Asia/Shanghai, the night preceding the Oct 12 trading day.
pub(super) const NIGHT: u64 = 1_791_550_800 * SECOND;

pub(super) fn calendar() -> Arc<TradingCalendar> {
    Arc::new(
        TradingCalendar::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_data/trading-calendar"),
        )
        .unwrap(),
    )
}

fn instrument(product: &str, symbol: &str) -> FuturesContract {
    parse_shfe_future(
        CtpInstrument {
            instrument_id: symbol,
            exchange_id: "SHFE",
            product_id: product,
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260116",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: "1".parse().unwrap(),
        },
        (NIGHT - SECOND * 120).into(),
        (NIGHT - SECOND * 120).into(),
    )
    .unwrap()
}

pub(super) fn instruments() -> (FuturesContract, FuturesContract) {
    (instrument("rb", "rb2701"), instrument("hc", "hc2701"))
}

pub(super) fn snapshot(instrument: &FuturesContract, at: u64, time: &str, volume: i32) -> CtpTick {
    let absent = CtpMarketDataLevel {
        price: None,
        volume: 0,
    };
    CtpTick {
        instrument_id: instrument.id,
        sdk_instrument_id: instrument.raw_symbol.to_string(),
        exchange_id: "SHFE".into(),
        exchange_instrument_id: instrument.raw_symbol.to_string(),
        trading_day: "20261012".into(),
        action_day: "20261009".into(),
        update_time: time.into(),
        update_millis: 0,
        last_price: Some(3100.0),
        prev_settlement_price: None,
        prev_close_price: None,
        prev_open_interest: None,
        open_price: None,
        highest_price: Some(f64::MAX),
        lowest_price: None,
        volume,
        turnover: Some(f64::from(volume) * 31_000.0),
        open_interest: Some(1000.0),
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
        exchange_timestamp: Some(at.into()),
        ts_init: at.into(),
    }
}

pub(super) fn kind(instrument: &FuturesContract) -> BarType {
    format!("{}-1-MINUTE-LAST-EXTERNAL", instrument.id)
        .parse()
        .unwrap()
}

pub(super) fn bar(instrument: &FuturesContract, end: u64, init: u64) -> Bar {
    let price = Price::from("3100");
    Bar::new(
        kind(instrument),
        price,
        price,
        price,
        price,
        Quantity::from(1),
        end.into(),
        init.into(),
    )
}
