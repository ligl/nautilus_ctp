//! Startup reconciliation from a completed CTP Trader query batch.

use std::{collections::HashSet, sync::atomic::Ordering};

use anyhow::{Context, Result, ensure};
use jiff::civil::{Date, DateTime};
use nautilus_common::cache::{Cache, CacheView};
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
    time::get_atomic_clock_realtime,
};
use nautilus_model::{
    enums::{OrderSide, OrderStatus, OrderType, TimeInForce},
    identifiers::{AccountId, ClientId, InstrumentId, Symbol, Venue, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::{ExecutionMassStatus, OrderStatusReport},
    types::{Price, Quantity},
};

use crate::ctp_api::{CtpOrderSide, ExecutionCoverage, OrderSnapshot};

pub(super) fn build_mass_status(
    coverage: ExecutionCoverage,
    cache: &CacheView,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
) -> Result<ExecutionMassStatus> {
    ensure_order_only(&coverage)?;
    let cache = cache
        .try_borrow()
        .context("Nautilus execution cache is unavailable")?;
    ensure_cache_flat(&cache, venue)?;
    let observed = get_atomic_clock_realtime().get_time_ns();
    let mut system_ids = HashSet::new();
    let mut reports = Vec::with_capacity(coverage.orders.len());
    for row in coverage.orders {
        let report = resting_order_report(row, account, observed, &cache)?;
        ensure!(
            system_ids.insert(report.venue_order_id),
            "CTP returned a duplicate order identity"
        );
        reports.push(report);
    }
    ensure!(
        coverage.session_valid.load(Ordering::Acquire),
        "CTP Trader disconnected before reconciliation"
    );
    ensure!(
        !coverage.private_update.load(Ordering::Acquire),
        "CTP private execution state changed before reconciliation"
    );
    let mut mass = ExecutionMassStatus::new(client_id, account, venue, observed, None);
    mass.add_order_reports(reports);
    Ok(mass)
}

pub(super) fn ensure_cache_flat(cache: &Cache, venue: Venue) -> Result<()> {
    ensure!(
        cache
            .orders_open(Some(&venue), None, None, None, None)
            .is_empty()
            && cache
                .orders_inflight(Some(&venue), None, None, None, None)
                .is_empty()
            && cache
                .positions_open(Some(&venue), None, None, None, None)
                .is_empty(),
        "CTP read-only reconciliation cannot restore cached open execution state"
    );
    Ok(())
}

pub(super) fn ensure_order_only(coverage: &ExecutionCoverage) -> Result<()> {
    ensure!(
        coverage.session_valid.load(Ordering::Acquire),
        "CTP Trader disconnected before reconciliation"
    );
    let private_update = coverage.private_update.load(Ordering::Acquire);
    ensure!(
        coverage.positions == 0 && coverage.trades == 0 && !private_update,
        "CTP execution data requires reconciliation support: positions={}, orders={}, trades={}, private_update={}",
        coverage.positions,
        coverage.orders.len(),
        coverage.trades,
        private_update
    );
    Ok(())
}

fn resting_order_report(
    row: OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    cache: &Cache,
) -> Result<OrderStatusReport> {
    let venue = Venue::from(row.exchange?);
    ensure!(
        venue == account.get_issuer(),
        "CTP order falls outside the account route"
    );
    ensure!(
        row.is_accepted_and_resting
            && row.is_speculative_limit_day_open
            && row.traded == 0
            && row.quantity > 0
            && row.remaining == row.quantity,
        "CTP can only reconcile accepted, unfilled speculative opening limit Day orders"
    );
    ensure!(
        !row.system_id.is_empty() && !row.system_id.contains(':'),
        "Invalid CTP OrderSysID"
    );
    let instrument_id = InstrumentId::new(Symbol::new_checked(&row.instrument)?, venue);
    let instrument = cache
        .instrument(&instrument_id)
        .context("Missing CTP order instrument")?;
    ensure!(
        matches!(instrument, InstrumentAny::FuturesContract(_)),
        "CTP startup order reconciliation requires a futures contract"
    );
    Date::strptime("%Y%m%d", &row.trading_day).context("Invalid CTP order trading day")?;
    let venue_order_id = VenueOrderId::new_checked(format!(
        "{instrument_id}:{}:{}",
        row.trading_day, row.system_id
    ))?;
    let accepted = DateTime::strptime(
        "%Y%m%d %H:%M:%S",
        format!("{} {}", row.insert_date, row.insert_time),
    )?
    .to_zoned(get_timezone("Asia/Shanghai")?)?;
    let accepted = try_datetime_to_unix_nanos(accepted.timestamp())?;
    ensure!(
        accepted <= observed,
        "CTP order insertion is later than observation"
    );
    let side = match row.side.context("Unknown CTP order direction")? {
        CtpOrderSide::Buy => OrderSide::Buy,
        CtpOrderSide::Sell => OrderSide::Sell,
    };
    let price = row.price.context("Invalid CTP LimitPrice")?;
    let tick = instrument.price_increment().as_decimal();
    ensure!(
        price > rust_decimal::Decimal::ZERO && price % tick == rust_decimal::Decimal::ZERO,
        "CTP order price does not match the instrument tick"
    );
    Ok(OrderStatusReport::new(
        account,
        instrument_id,
        None,
        venue_order_id,
        Some(side),
        OrderType::Limit,
        TimeInForce::Day,
        OrderStatus::Accepted,
        Quantity::from(row.quantity as u64),
        Quantity::from(0),
        accepted,
        accepted,
        observed,
        None,
    )
    .with_price(Price::from_decimal_dp(price, instrument.price_precision())?))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use std::sync::{Arc, atomic::AtomicBool};

    use super::*;

    #[rstest]
    #[case(0, 0, false, true)]
    #[case(1, 0, false, false)]
    #[case(0, 1, false, false)]
    #[case(0, 0, true, false)]
    fn positions_trades_and_concurrent_events_block_order_only_reconciliation(
        #[case] positions: usize,
        #[case] trades: usize,
        #[case] private_update: bool,
        #[case] accepted: bool,
    ) {
        assert_eq!(
            ensure_order_only(&ExecutionCoverage {
                positions,
                orders: Vec::new(),
                trades,
                private_update: Arc::new(AtomicBool::new(private_update)),
                session_valid: Arc::new(AtomicBool::new(true)),
            })
            .is_ok(),
            accepted
        );
    }

    #[rstest]
    fn a_completed_query_cannot_be_applied_after_its_session_is_invalidated() {
        let session_valid = Arc::new(AtomicBool::new(true));
        let coverage = ExecutionCoverage {
            positions: 0,
            orders: Vec::new(),
            trades: 0,
            private_update: Arc::new(AtomicBool::new(false)),
            session_valid: Arc::clone(&session_valid),
        };
        assert!(ensure_order_only(&coverage).is_ok());
        session_valid.store(false, Ordering::Release);
        assert!(ensure_order_only(&coverage).is_err());
    }
}
