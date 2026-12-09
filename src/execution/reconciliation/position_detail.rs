//! Independent opening-lot proof for the currently supported SHFE recovery scope.
//! No lot allocation, strategy ownership or fee is inferred from a detail row.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use nautilus_model::{
    identifiers::{TradeId, Venue},
    reports::{FillReport, OrderStatusReport},
};

use super::{Inventory, instrument_id, nautilus_side, position_side, trading_date, valid_native_id};
use crate::{common::enums::CtpExchange, ctp_api::{ExecutionCoverage, Offset, PositionBucket}};

pub(super) fn verify(
    coverage: &ExecutionCoverage,
    inventory: &Inventory,
    orders: &[OrderStatusReport],
    fills: &[FillReport],
    archived_orders: &[OrderStatusReport],
    archived_fills: &[FillReport],
) -> Result<()> {
    let day = trading_date(&coverage.login_trading_day)?;
    // The reports entering this check have already been verified against
    // native query rows or the complete, account-scoped settled archive.
    let by_order: HashMap<_, _> = orders.iter().chain(archived_orders).map(|row| (row.venue_order_id, row)).collect();
    let mut opening = HashMap::new();
    for fill in fills.iter().chain(archived_fills) {
        let order = by_order.get(&fill.venue_order_id).context("Missing CTP opening order")?;
        if !order.reduce_only {
            ensure!(opening.insert(fill.trade_id, fill).is_none(), "Duplicate CTP opening fill");
        }
    }

    let mut lots = HashSet::new();
    let mut quantities = Inventory::new();
    for row in &coverage.position_details {
        ensure!(row.remaining >= 0 && row.closed >= 0, "Invalid CTP position detail quantity");
        // Closed historical rows do not establish current exposure.
        if row.remaining == 0 {
            continue;
        }
        let instrument = instrument_id(&row.instrument, &row.exchange)?;
        ensure!(
            instrument.venue == Venue::from(CtpExchange::Shfe)
                && row.speculative && row.trade_type == b'0' as i8
                && row.combination.is_empty(),
            "Unsupported CTP position detail"
        );
        ensure!(row.trading_day == coverage.login_trading_day, "CTP position detail trading day mismatch");
        let open_day = trading_date(&row.open_date)?;
        ensure!(open_day <= day, "CTP position detail opens in the future");
        valid_native_id(&row.trade_id, "position detail TradeID")?;
        let trade_id = TradeId::new_checked(format!("{instrument}:{}:{}", row.open_date, row.trade_id))?;
        ensure!(lots.insert(trade_id), "Duplicate CTP active position detail");
        let fill = opening.get(&trade_id).context("CTP position detail has no verified opening fill")?;
        let side = row.side.context("Missing CTP position detail direction")?;
        // A blank SpecPosiType was observed in TTS. Allow it only with
        // an otherwise exact, ordinary speculative opening-fill match.
        ensure!(
            matches!(row.spec_posi_type, 0 | 35)
                && fill.instrument_id == instrument
                && fill.order_side == nautilus_side(side)
                && row.open_price == Some(fill.last_px.as_decimal())
                && rust_decimal::Decimal::from(row.remaining) <= fill.last_qty.as_decimal(),
            "CTP position detail disagrees with verified opening fill"
        );
        let bucket = if open_day == day { PositionBucket::Today } else { PositionBucket::Yesterday };
        let qty = quantities.entry(((instrument, position_side(side, Offset::Open)), bucket)).or_default();
        *qty = qty.checked_add(i64::from(row.remaining)).context("CTP position detail quantity overflow")?;
    }
    for (key, qty) in inventory {
        ensure!(*qty == quantities.get(key).copied().unwrap_or_default(), "CTP position detail quantity mismatch");
    }
    for (key, qty) in quantities {
        ensure!(qty == inventory.get(&key).copied().unwrap_or_default(), "CTP position detail quantity mismatch");
    }
    Ok(())
}
