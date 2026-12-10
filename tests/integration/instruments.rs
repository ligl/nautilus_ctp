use nautilus_core::UnixNanos;
use nautilus_ctp::{
    exchange::CtpExchange,
    instruments::{CtpInstrument, parse_future, parse_shfe_future},
};
use nautilus_model::{
    enums::AssetClass,
    identifiers::Venue,
    types::{Currency, Price, Quantity},
};
use rstest::rstest;
use serde_json::Value;

fn captured_row() -> Value {
    serde_json::from_str(include_str!("../../test_data/shfe_rb2701.json")).unwrap()
}

fn instrument(row: &Value) -> CtpInstrument<'_> {
    let text = |key: &str| row[key].as_str().unwrap();
    CtpInstrument {
        instrument_id: text("InstrumentID"),
        exchange_id: text("ExchangeID"),
        product_id: text("ProductID"),
        product_class: text("ProductClass"),
        // This historical captured rb2701 fixture predates delivery fields.
        delivery_year: 2027,
        delivery_month: 1,
        open_date: text("OpenDate"),
        expire_date: text("ExpireDate"),
        volume_multiple: i32::try_from(row["VolumeMultiple"].as_i64().unwrap()).unwrap(),
        price_tick: text("PriceTick").parse().unwrap(),
    }
}

#[rstest]
fn maps_captured_shfe_future() {
    let captured = captured_row();
    let received = UnixNanos::from(
        captured["received_ns"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
    );
    let initialized = UnixNanos::from(received.as_u64() + 1);
    let contract = parse_shfe_future(instrument(&captured["data"]), received, initialized).unwrap();

    assert_eq!(contract.id.to_string(), "rb2701-XSGE.CTP");
    assert_eq!(contract.raw_symbol.as_str(), "rb2701");
    assert_eq!(contract.exchange.unwrap().as_str(), "XSGE");
    assert_eq!(contract.underlying.as_str(), "rb");
    assert_eq!(contract.asset_class, AssetClass::Commodity);
    assert_eq!(contract.currency, Currency::CNY());
    assert_eq!(contract.price_precision, 0);
    assert_eq!(contract.price_increment, Price::from("1"));
    assert_eq!(contract.size_precision, 0);
    assert_eq!(contract.size_increment, Quantity::from(1));
    assert_eq!(contract.lot_size, Quantity::from(1));
    assert_eq!(contract.multiplier, Quantity::from(10));
    assert_eq!(contract.activation_ns.as_u64(), 1_768_492_800_000_000_000);
    assert_eq!(contract.expiration_ns.as_u64(), 1_800_028_799_999_000_000);
    assert_eq!(contract.ts_event, received);
    assert_eq!(contract.ts_init, initialized);
}

#[rstest]
#[case("ExchangeID", "DCE")]
#[case("ProductClass", "2")]
#[case("InstrumentID", "")]
#[case("ProductID", "")]
#[case("OpenDate", "20260132")]
#[case("OpenDate", "20260116 ")]
#[case("OpenDate", "19690116")]
#[case("ExpireDate", "20260115")]
#[case("ExpireDate", "29990115")]
#[case("PriceTick", "0")]
fn rejects_invalid_or_unsupported_instrument(#[case] key: &str, #[case] value: &str) {
    let mut captured = captured_row();
    captured["data"][key] = Value::from(value);
    assert!(parse_shfe_future(instrument(&captured["data"]), 0.into(), 0.into()).is_err());
}

#[rstest]
fn rejects_nonpositive_multiplier() {
    let captured = captured_row();
    let mut row = instrument(&captured["data"]);
    row.volume_multiple = 0;
    assert!(parse_shfe_future(row, 0.into(), 0.into()).is_err());
}

#[rstest]
#[case(CtpExchange::Shfe, "SHFE", "rb2701", "rb", "1", AssetClass::Commodity)]
#[case(CtpExchange::Ine, "INE", "ec2701", "ec", "0.1", AssetClass::Index)]
#[case(CtpExchange::Dce, "DCE", "m2701", "m", "1", AssetClass::Commodity)]
#[case(CtpExchange::Czce, "CZCE", "SR701", "SR", "1", AssetClass::Commodity)]
#[case(CtpExchange::Cffex, "CFFEX", "IF2612", "IF", "0.2", AssetClass::Index)]
#[case(CtpExchange::Cffex, "CFFEX", "T2703", "T", "0.005", AssetClass::Debt)]
#[case(CtpExchange::Gfex, "GFEX", "si2701", "si", "5", AssetClass::Commodity)]
fn maps_the_exchange_and_contract_class(
    #[case] exchange: CtpExchange,
    #[case] code: &str,
    #[case] symbol: &str,
    #[case] product: &str,
    #[case] tick: &str,
    #[case] class: AssetClass,
) {
    let captured = captured_row();
    let row = CtpInstrument {
        instrument_id: symbol,
        exchange_id: code,
        product_id: product,
        delivery_year: if symbol == "IF2612" { 2026 } else { 2027 },
        delivery_month: match symbol { "IF2612" => 12, "T2703" => 3, _ => 1 },
        price_tick: tick.parse().unwrap(),
        ..instrument(&captured["data"])
    };
    let contract = parse_future(row, 0.into(), 0.into()).unwrap();

    assert_eq!(code.parse::<CtpExchange>().unwrap(), exchange);
    assert_eq!(contract.id.venue, Venue::from("CTP"));
    let expected_contract = match symbol { "SR701" => "SR2701", _ => symbol };
    assert_eq!(contract.id.to_string(), format!("{expected_contract}-{}.CTP", exchange.mic()));
    assert_eq!(contract.raw_symbol.as_str(), symbol);
    assert_eq!(contract.exchange.unwrap().as_str(), exchange.mic());
    assert_eq!(contract.asset_class, class);
    assert_eq!(contract.price_increment, Price::from(tick));
}

#[rstest]
#[case("SSE", "rb")]
#[case("", "rb")]
#[case("CFFEX", "unknown")]
fn rejects_unrecognized_exchange_or_financial_product(
    #[case] exchange: &str,
    #[case] product: &str,
) {
    let captured = captured_row();
    let row = CtpInstrument {
        exchange_id: exchange,
        product_id: product,
        ..instrument(&captured["data"])
    };
    assert!(parse_future(row, 0.into(), 0.into()).is_err());
}
