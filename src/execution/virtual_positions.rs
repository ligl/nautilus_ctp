//! Independent Core logical-position proofs. CTP physical inventory remains
//! authoritative for account quantities and date buckets. Neither helper
//! mutates Core, allocates lots, reserves inventory or authorizes an SDK call.

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_model::{
    enums::{OmsType, OrderSide, PositionSide},
    identifiers::{AccountId, ClientId, InstrumentId, Venue},
    reports::ExecutionMassStatus,
};
use rust_decimal::Decimal;

use super::intent::SubmitIntent;
use crate::{common::enums::CtpExchange, ctp_api::Offset};

/// For an already attributed close with a retained Core position assignment.
/// Quantity is the candidate close quantity, not a new availability estimate.
/// Other in-flight reservations, native bucket availability and funding are
/// intentionally outside this proof. A closed target is not accepted here.
pub(super) fn verify_close_target(
    cache: &Cache,
    intent: &SubmitIntent,
    account: AccountId,
    client: ClientId,
) -> Result<()> {
    intent.validate()?;
    ensure!(matches!(intent.offset, Offset::CloseToday | Offset::CloseYesterday),
        "CTP close target requires explicit close offset");
    let id = intent.position_id.context("Missing CTP Core close position")?;
    ensure!(cache.client_id(&intent.client_order_id) == Some(&client)
        && cache.position_id(&intent.client_order_id) == Some(&id),
        "CTP close order route or position index mismatch");
    let position = cache.position(&id).context("Missing CTP Core close position")?;
    ensure!(position.id == id && position.account_id == account
        && position.trader_id == intent.trader_id
        && position.strategy_id == intent.strategy_id
        && position.instrument_id == intent.instrument_id
        && !position.strategy_id.is_external(),
        "CTP close target ownership mismatch");
    ensure!(position.is_open() && cache.oms_type(&id) == Some(OmsType::Hedging),
        "CTP close target must be an open Core hedging position");
    let expected = match intent.side {
        OrderSide::Sell => PositionSide::Long,
        OrderSide::Buy => PositionSide::Short,
        _ => anyhow::bail!("Invalid CTP close direction"),
    };
    ensure!(position.side == expected, "CTP close direction conflicts with Core position");
    ensure!(position.quantity.as_decimal() >= Decimal::from(intent.quantity),
        "CTP close quantity exceeds Core position");
    Ok(())
}

type DirectionalQuantities = HashMap<(InstrumentId, PositionSide), Decimal>;

fn signed(side: PositionSide, quantity: Decimal) -> Result<Decimal> {
    ensure!(quantity > Decimal::ZERO && quantity.fract().is_zero(),
        "CTP directional inventory requires positive integer lots");
    match side {
        PositionSide::Long => Ok(quantity),
        PositionSide::Short => Ok(-quantity),
        PositionSide::Flat => anyhow::bail!("CTP directional inventory has flat exposure"),
    }
}

/// Compare Core after applying known executions with an independently verified
/// physical account report. This is a quantity proof, not proof of individual
/// ownership, fee accounting, freshness or a complete recovery. Never derive
/// a strategy PositionId from the venue-side aggregate identifier.
pub(super) fn verify_directional_inventory(
    cache: &Cache,
    physical: &ExecutionMassStatus,
) -> Result<()> {
    let account = physical.account_id;
    let mut broker = DirectionalQuantities::new();
    for (instrument, rows) in physical.position_reports() {
        ensure!(instrument.venue == Venue::from(CtpExchange::Shfe),
            "Unsupported CTP directional inventory instrument");
        for row in rows {
            ensure!(row.account_id == account && row.instrument_id == instrument,
                "CTP directional inventory report scope mismatch");
            let quantity = row.quantity.as_decimal();
            ensure!(row.signed_decimal_qty == signed(row.position_side, quantity)?,
                "CTP directional inventory report quantity mismatch");
            ensure!(broker.insert((instrument, row.position_side), quantity).is_none(),
                "Duplicate CTP directional inventory report");
        }
    }
    let mut logical = DirectionalQuantities::new();
    for position in cache.positions_open_refs(None, None, None, Some(&account), None) {
        ensure!(position.account_id == account
            && position.instrument_id.venue == Venue::from(CtpExchange::Shfe),
            "Unsupported Core position in CTP directional inventory");
        let quantity = position.quantity.as_decimal();
        ensure!(position.signed_decimal_qty() == signed(position.side, quantity)?,
            "Core directional inventory quantity mismatch");
        let total = logical.entry((position.instrument_id, position.side)).or_default();
        *total = total.checked_add(quantity).context("CTP logical inventory overflow")?;
    }
    ensure!(logical == broker, "CTP and Core directional inventory mismatch");
    Ok(())
}
