//! Native SDK protocol diagnostics, independent of Core economic state.
//! Core persistence and order lifecycle are covered by standard_execution.
//! No adapter-owned identity store is involved.

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;

use crate::ctp_api::{ExecutionCoverage, InvestorRow, LocalOrderIdentity, TraderHealth};
use crate::execution::intent::tests::{command, prepare};

fn coverage(system_id: &str) -> ExecutionCoverage {
    use crate::{common::enums::CtpExchange, ctp_api::{CtpOrderSide, Offset, OrderSnapshot, OrderState, TraderHealth}};
    use rust_decimal::Decimal;
    ExecutionCoverage::for_test("20261201".into(), vec![], vec![OrderSnapshot {
        local: LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "27".into() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: system_id.into(), side: Some(CtpOrderSide::Buy),
        state: Some(OrderState::Resting), offset: Some(Offset::Open),
        is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
        insert_time: "09:00:00".into(), cancel_time: String::new(),
        trading_day: "20261201".into(),
    }], vec![], TraderHealth::for_test())
        .with_account_for_test("0000", "investor", "funds")
}

#[test]
fn order_progression_checks_all_native_rows() -> Result<()> {
    use crate::ctp_api::{OrderState, PrivateBatch};
    let health = TraderHealth::for_test();
    let now: UnixNanos = 1_800_000_000_000_000_000_u64.into();
    let make = |canceled: bool, system: &str| {
        let mut row = coverage(system).orders.remove(0).order().clone();
        if canceled {
            row.state = Some(OrderState::Canceled);
            row.order_status = b'5' as i8;
            row.cancel_time = "09:01:00".into();
        }
        InvestorRow::order_for_test(row, "0000", "investor", "funds", system)
    };
    let batch = PrivateBatch::for_orders_test(health.clone(), vec![
        (now, make(false, "123")), (now, make(true, "123"))]);
    let (_, row) = batch.order_progression()?;
    assert_eq!(row.order().state, Some(OrderState::Canceled));
    let bad = PrivateBatch::for_orders_test(health.clone(), vec![
        (now, make(false, "123")), (now, make(true, "124"))]);
    assert!(bad.order_progression().is_err());
    let reverse = PrivateBatch::for_orders_test(health, vec![
        (now, make(true, "123")), (now, make(false, "123"))]);
    assert!(reverse.order_progression().is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_fixture_protocol() -> Result<()> {
    use std::time::Duration;
    use crate::{config::{CtpAuthentication, CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, NativeFrontSlot, Offset, ReplyEvidence, TraderSession}};

    let library = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "This test requires the compiled local fixture library");
    let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
    ensure!(matches!(scenario.as_str(), "success" | "insert-error" | "insert-unknown-no-reply"
        | "insert-unknown-accepted" | "cancel-unknown" | "insert-rejected" | "cancel-error"
        | "insert-conflicting-reply" | "insert-accepted-no-response"), "Unknown fixture scenario");
    let config = CtpTraderConfig {
        front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false },
        credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(),
            password: "fixture".into() },
        authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
    };
    let timeout = Duration::from_secs(15);
    let slot = NativeFrontSlot::default();
    let mut session = TraderSession::connect(&config, timeout, &slot).await?;
    let result: Result<()> = async {
        session.bind_account("investor", "funds", timeout).await?;
        let coverage = session.execution_coverage(timeout).await?;
        coverage.ensure_current()?;
        assert!(coverage.orders.is_empty() && coverage.trades.is_empty() && coverage.positions.is_empty());
        let facts = prepare(&command())?;
        let prepared = session.prepare_fixture_insert(&coverage, facts.instrument_id, CtpOrderSide::Buy,
            Offset::Open, facts.quantity, facts.limit_price.as_decimal())?;
        assert_eq!(prepared.trading_day(), "20261201");
        assert_eq!(prepared.local().order_ref, "101");
        // Allocation is monotonic even if the preparation is abandoned.
        // Do not consume a second native send from the same query cut.
        let unused = session.prepare_fixture_insert(&coverage, facts.instrument_id, CtpOrderSide::Buy,
            Offset::Open, facts.quantity, facts.limit_price.as_decimal())?;
        assert_eq!(unused.local().order_ref, "102");
        let receipt = session.send_fixture_insert(prepared)?;
        assert_eq!(session.fixture_command_attempt_count(), 1);
        assert!(!session.health().is_current());
        assert!(coverage.ensure_current().is_err());
        assert!(session.send_fixture_insert(unused).is_err());
        assert_eq!(session.fixture_command_attempt_count(), 1);
        if scenario.starts_with("insert-unknown") {
            assert_eq!(receipt.code, -1);
        } else {
            assert_eq!(receipt.code, 0);
        }
        // Immediate return, including success, is never a Core terminal event.
        if scenario == "insert-unknown-no-reply" {
            assert_eq!(session.private_batch()?.len(), 0);
            assert_eq!(session.fixture_command_attempt_count(), 1);
            assert!(!session.health().is_current());
            assert_eq!(session.fixture_command_attempt_count(), 1);
        } else if scenario == "insert-error" {
            let batch = session.fixture_private_batch(1, timeout).await?;
            assert_eq!(receipt.reply(&batch, 0)?, ReplyEvidence::ReportedError(31));
            assert!(batch.order_trade_progression().is_err());
            assert!(session.retire_private_order(&batch).is_err());
        } else if scenario == "insert-conflicting-reply" {
            let batch = session.fixture_private_batch(2, timeout).await?;
            assert!(receipt.reply(&batch, 0).is_err());
            let (_, row) = batch.order_trade_progression()?;
            assert!(batch.commands_resolved(row).is_err());
            assert!(session.retire_private_order(&batch).is_err());
            assert_eq!(session.private_batch()?.len(), 2);
        } else if scenario == "insert-rejected" {
            let batch = session.fixture_private_batch(2, timeout).await?;
            assert_eq!(receipt.reply(&batch, 0)?, ReplyEvidence::ResponseOk);
            let health = session.health();
            let (_, row) = batch.order_at(1).context("Missing native rejected order")?;
            batch.ensure_current(&health)?;
            assert!(row.order().system_id.is_empty());
            assert_eq!(row.order().order_submit_status, b'4' as i8);
            assert_eq!(row.order().order_status, b'5' as i8);
            assert_eq!(row.order().traded, 0);
            assert!(batch.commands_resolved(batch.order_trade_progression()?.1)?);
            session.retire_private_order(&batch)?;
            assert_eq!(session.private_batch()?.len(), 0);
        } else {
            let has_reply = scenario != "insert-accepted-no-response";
            let batch = session.fixture_private_batch(if has_reply { 2 } else { 1 }, timeout).await?;
            if has_reply {
                assert_eq!(receipt.reply(&batch, 0)?, ReplyEvidence::ResponseOk);
            }
            let health = session.health();
            assert!(!health.is_current() && health.is_transport_valid());
            let (_, order) = batch.order_at(usize::from(has_reply)).context("Missing native order acceptance")?;
            batch.ensure_current(&health)?;
            assert!(!order.order().system_id.trim().is_empty());
            assert_eq!(order.order().state, Some(crate::ctp_api::OrderState::Resting));
            assert_eq!(order.order().traded, 0);
            assert!(batch.commands_resolved(batch.order_trade_progression()?.1)?);
            session.retire_private_order(&batch)?;
            assert_eq!(session.private_batch()?.len(), 0);
            assert!(batch.ensure_current(&health).is_err());
            assert_eq!(session.fixture_command_attempt_count(), 0);
            if matches!(scenario.as_str(), "insert-accepted-no-response" | "insert-unknown-accepted") {
                // No refreshed cut can re-enable submission. Native query rows
                // remain observable but cannot certify economic recovery.
                let observed = session.execution_coverage(timeout).await?;
                assert!(observed.ensure_current().is_err());
                assert!(!health.is_current());
            }
            if !matches!(scenario.as_str(), "insert-unknown-accepted" | "insert-accepted-no-response") {
                let cancel = session.send_fixture_cancel(order, facts.instrument_id)?;
                if scenario == "cancel-unknown" {
                    assert_eq!(cancel.code, -1);
                    assert_eq!(session.private_batch()?.len(), 0);
                    assert_eq!(session.fixture_command_attempt_count(), 1);
                } else if scenario == "cancel-error" {
                    assert_eq!(cancel.code, 0);
                    let after = session.fixture_private_batch(1, timeout).await?;
                    after.ensure_current(&health)?;
                    assert_eq!(cancel.reply(&after, 0)?, ReplyEvidence::ReportedError(32));
                    assert!(session.retire_private_order(&after).is_err());
                } else {
                    assert_eq!(cancel.code, 0);
                    let after = session.fixture_private_batch(2, timeout).await?;
                    assert!(batch.ensure_current(&health).is_err());
                    assert_eq!(cancel.reply(&after, 0)?, ReplyEvidence::ResponseOk);
                    let (_, row) = after.order_at(1).context("Missing native cancellation")?;
                    after.ensure_current(&health)?;
                    assert_eq!(row.order().state, Some(crate::ctp_api::OrderState::Canceled));
                    assert_eq!(row.order().traded, 0);
                    assert!(after.commands_resolved(after.order_trade_progression()?.1)?);
                    session.retire_private_order(&after)?;
                    assert_eq!(session.private_batch()?.len(), 0);
                    assert_eq!(session.fixture_command_attempt_count(), 0);
                }
            }
        }
        Ok(())
    }.await;
    session.close().await?;
    result?;
    println!("native fixture protocol: {scenario} PASS");
    Ok(())
}
