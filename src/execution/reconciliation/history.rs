//! Verifies caller-supplied settled history before using it as an SHFE opening balance.

use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    identifiers::{AccountId, Venue},
    reports::{FillReport, OrderStatusReport},
    types::{Currency, Quantity},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use super::{Inventory, PositionKey, checked_price, contract, position_id, trading_date, valid_native_id, inventory::InventoryJournal};
use crate::{
    common::enums::CtpExchange,
    config::CtpSettledExecutionHistory,
    ctp_api::{CtpPositionSide, PositionBucket},
};

#[derive(Default)]
pub(super) struct Archive {
    pub orders: Vec<OrderStatusReport>,
    pub fills: Vec<FillReport>,
    pub carried: Inventory,
}

pub(super) fn read(
    history: &CtpSettledExecutionHistory,
    cache: &Cache,
    account: AccountId,
    venue: Venue,
    day: &str,
    observed: UnixNanos,
) -> Result<Archive> {
    let report = &history.report;
    ensure!(
        venue == Venue::from("CTP")
            && report.venue == venue
            && report.account_id == account,
        "Settled history is outside the configured CTP account"
    );
    ensure!(
        report.reports_complete() && report.lookback_start().is_none()
            && report.option_deliveries().is_empty(),
        "CTP settled history is incomplete or contains unsupported deliveries"
    );
    ensure!(
        day == history.for_trading_day,
        "CTP history does not cover the current trading day"
    );
    let day = trading_date(day)?;
    let orders = report.order_reports();
    let fills = report.fill_reports();
    let mut seen = HashSet::new();
    let mut journal = InventoryJournal::<PositionKey>::new(Default::default());
    for (id, rows) in &fills {
        let order = orders
            .get(id)
            .context("Historical CTP trade has no order")?;
        let side = order
            .order_side
            .context("Historical CTP order has no side")?;
        let position = match (side, order.reduce_only) {
            (OrderSide::Buy, false) | (OrderSide::Sell, true) => CtpPositionSide::Long,
            _ => CtpPositionSide::Short,
        };
        let instrument = contract(cache, order.instrument_id)?;
        let limit = checked_price(order.price.map(|p| p.as_decimal()), instrument)?;
        let key = (order.instrument_id, position);
        let position_id = position_id(account, key)?;
        let mut filled = 0_i64;
        for fill in rows {
            let prefix = id
                .as_str()
                .rsplit_once(':')
                .context("Invalid historical CTP order identity")?
                .0;
            let native_id = fill
                .trade_id
                .as_str()
                .strip_prefix(prefix)
                .and_then(|id| id.strip_prefix(':'))
                .context("Historical trade and order are from different trading days")?;
            valid_native_id(native_id, "TradeID")?;
            ensure!(
                fill.account_id == account
                    && fill.instrument_id == order.instrument_id
                    && fill.venue_order_id == *id
                    && fill.order_side == side
                    && fill.venue_position_id == Some(position_id)
                    && order.venue_position_id == Some(position_id)
                    && fill.commission.currency == Currency::CNY()
                    && fill.commission.as_decimal() >= Decimal::ZERO
                    && fill.ts_event >= order.ts_accepted
                    && fill.ts_event <= order.ts_last
                    && fill.ts_event <= observed,
                "Historical CTP trade does not match its order, account or position"
            );
            ensure!(seen.insert(fill.trade_id), "Duplicate historical CTP trade");
            let price = checked_price(Some(fill.last_px.as_decimal()), instrument)?;
            ensure!(match side { OrderSide::Buy => price <= limit, OrderSide::Sell => price >= limit },
                "Historical CTP fill violates its order limit");
            let qty = lots(fill.last_qty)?;
            ensure!(qty > 0, "Historical CTP trade has zero quantity");
            filled = filled.checked_add(qty).context("CTP historical fill quantity overflow")?;
            journal.record(fill.ts_event, key, if order.reduce_only { -qty } else { qty })?;
        }
        ensure!(
            filled == lots(order.filled_qty)?,
            "Historical CTP order and fill quantities disagree"
        );
    }
    for (id, order) in &orders {
        let instrument = contract(cache, order.instrument_id)?;
        checked_price(order.price.map(|p| p.as_decimal()), instrument)?;
        let quantity = lots(order.quantity)?;
        let filled = lots(order.filled_qty)?;
        ensure!(quantity > 0 && filled >= 0 && match order.order_status {
            OrderStatus::Filled => filled == quantity,
            OrderStatus::Canceled => filled < quantity,
            _ => false,
        }, "Historical CTP terminal order quantity is inconsistent");
        ensure!(order.order_type == OrderType::Limit && order.time_in_force == TimeInForce::Day
            && order.order_side.is_some(), "Unsupported historical CTP order conditions");
        let (route, native) = id
            .as_str()
            .rsplit_once(':')
            .context("Invalid historical CTP order identity")?;
        let (symbol, date) = route
            .rsplit_once(':')
            .context("Invalid historical CTP order identity")?;
        valid_native_id(native, "OrderSysID")?;
        ensure!(
            order.venue_order_id == *id
                && order.account_id == account
                && order.instrument_id.venue == Venue::from(CtpExchange::Shfe)
                && symbol == order.instrument_id.to_string()
                && trading_date(date)? < day
                && order.ts_accepted <= order.ts_last
                && order.ts_last <= observed
                && matches!(
                    order.order_status,
                    OrderStatus::Filled | OrderStatus::Canceled
                )
                && (order.filled_qty.is_zero() || fills.contains_key(id)),
            "CTP history must contain complete terminal SHFE orders from prior trading days"
        );
    }

    // Historical reports no longer contain exact native close buckets.
    // Prove only the aggregate side's nonnegative prefix, not the old
    // day's exact bucket allocation or same-second execution ordering.
    let mut reconstructed = journal.finish()?;
    reconstructed.retain(|_, quantity| *quantity > 0);
    let mut carried = Inventory::new();
    for (instrument, rows) in report.position_reports() {
        for row in rows {
            ensure!(row.instrument_id == instrument && row.account_id == account
                && row.ts_last <= observed && row.ts_init <= observed,
                "Historical CTP position report scope or time mismatch");
            if row.quantity.is_zero() {
                ensure!(row.signed_decimal_qty.is_zero(), "Historical zero position has nonzero signed quantity");
                continue;
            }
            let side = match row.position_side {
                PositionSide::Long => CtpPositionSide::Long,
                PositionSide::Short => CtpPositionSide::Short,
                PositionSide::Flat => anyhow::bail!("Historical CTP position has no direction"),
            };
            let key = (row.instrument_id, side);
            let qty = lots(row.quantity)?;
            ensure!(
                row.account_id == account
                    && row.instrument_id.venue == Venue::from(CtpExchange::Shfe)
                    && row.venue_position_id == Some(position_id(account, key)?)
                    && row.signed_decimal_qty == match side {
                        CtpPositionSide::Long => row.quantity.as_decimal(),
                        CtpPositionSide::Short => -row.quantity.as_decimal(),
                    }
                    && reconstructed.remove(&key) == Some(qty),
                "Historical CTP position is inconsistent with verified fills"
            );
            carried.insert((key, PositionBucket::Yesterday), qty);
        }
    }
    ensure!(
        reconstructed.is_empty(),
        "Historical CTP report omitted an open position"
    );
    Ok(Archive {
        orders: orders.into_values().collect(),
        fills: fills.into_values().flatten().collect(),
        carried,
    })
}

fn lots(quantity: Quantity) -> Result<i64> {
    let value = quantity.as_decimal();
    ensure!(value.fract().is_zero(), "CTP history has fractional lots");
    value
        .to_i64()
        .context("CTP historical quantity is out of bounds")
}
