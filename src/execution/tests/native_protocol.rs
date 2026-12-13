//! Native SDK protocol diagnostics using the production wire and ingress path.
//! Core persistence and order lifecycle are covered by standard_execution.

use anyhow::{Context, Result, ensure};
use crate::ctp_api::{TraderPrivateEvent, TraderSession, ReplyEvidence};
use crate::execution::commands::tests::{command, prepare};

async fn receive(session: &mut TraderSession, count: usize,
    timeout: std::time::Duration) -> Result<Vec<TraderPrivateEvent>> {
    nautilus_common::live::dst::time::timeout(timeout, async {
        let mut events = Vec::new();
        loop {
            session.consume_private_events(|event| { events.push(event); Ok(()) })?;
            ensure!(events.len() <= count, "Unexpected extra fixture callbacks");
            if events.len() == count { return Ok(events); }
            session.wait_for_private_activity().await?;
        }
    }).await.context("Fixture private callback delivery timed out")?
}

#[tokio::test]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_fixture_protocol() -> Result<()> {
    use std::time::Duration;
    use crate::{config::{CtpAuthentication, CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, NativeFrontSlot, Offset, NativeLimitOrder, OrderState}};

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
        session.seed_order_refs(&coverage)?;
        let facts = prepare(&command())?;
        let mut attempt = None;
        let code = session.dispatch_insert(NativeLimitOrder {
            instrument: facts.instrument_id, side: CtpOrderSide::Buy, offset: Offset::Open,
            quantity: facts.quantity, price: facts.limit_price.as_decimal(),
        }, "rb2701", |sent| { attempt = Some(sent); Ok(()) })?;
        let attempt = attempt.context("Missing production insert handoff")?;
        assert_eq!(session.login_trading_day()?, "20261201");
        assert_eq!(attempt.local().order_ref, "101");
        assert!(!session.session_evidence().initial_evidence_unchanged());
        assert!(coverage.ensure_current().is_err());
        assert!(session.seed_order_refs(&coverage).is_err());
        assert_eq!(code, if scenario.starts_with("insert-unknown") { -1 } else { 0 });

        if scenario == "insert-unknown-no-reply" {
            session.consume_private_events(|_| anyhow::bail!("Unexpected retained reply"))?;
            return Ok(());
        }
        let has_reply = scenario != "insert-accepted-no-response";
        let count = if scenario == "insert-error" || !has_reply { 1 } else { 2 };
        let events = receive(&mut session, count, timeout).await?;
        if has_reply {
            let TraderPrivateEvent::Command(_, row) = &events[0] else {
                anyhow::bail!("Missing insert command reply");
            };
            if scenario == "insert-conflicting-reply" {
                assert!(attempt.verify(row).is_err());
            } else {
                assert_eq!(attempt.verify(row)?, if scenario == "insert-error" {
                    ReplyEvidence::ReportedError(31)
                } else { ReplyEvidence::ResponseOk });
            }
        }
        if scenario == "insert-error" { return Ok(()); }
        let TraderPrivateEvent::Order(_, order) = &events[usize::from(has_reply)] else {
            anyhow::bail!("Missing native order");
        };
        assert_eq!(&order.order().local, attempt.local());
        assert_eq!(order.order().traded, 0);
        if scenario == "insert-conflicting-reply" { return Ok(()); }
        if scenario == "insert-rejected" {
            assert!(order.order().system_id.is_empty());
            assert_eq!(order.order().order_submit_status, b'4' as i8);
            assert_eq!(order.order().order_status, b'5' as i8);
            return Ok(());
        }
        assert!(!order.order().system_id.trim().is_empty());
        assert_eq!(order.order().state, Some(OrderState::Resting));
        let session_evidence = session.session_evidence();
        assert!(!session_evidence.initial_evidence_unchanged() && session_evidence.is_transport_valid());
        if matches!(scenario.as_str(), "insert-unknown-accepted" | "insert-accepted-no-response") {
            let observed = session.execution_coverage(timeout).await?;
            assert!(observed.ensure_current().is_err());
            assert!(!session_evidence.initial_evidence_unchanged());
            return Ok(());
        }
        let mut cancel = None;
        let code = session.dispatch_cancel(order, facts.instrument_id, "rb2701",
            |sent| cancel = Some(sent))?;
        let cancel = cancel.context("Missing production cancel handoff")?;
        if scenario == "cancel-unknown" {
            assert_eq!(code, -1);
            session.consume_private_events(|_| anyhow::bail!("Unexpected retained cancellation"))?;
            return Ok(());
        }
        assert_eq!(code, 0);
        let after = receive(&mut session, if scenario == "cancel-error" { 1 } else { 2 }, timeout).await?;
        let TraderPrivateEvent::Command(_, reply) = &after[0] else {
            anyhow::bail!("Missing cancel command reply");
        };
        if scenario == "cancel-error" {
            assert_eq!(cancel.verify(reply)?, ReplyEvidence::ReportedError(32));
        } else {
            assert_eq!(cancel.verify(reply)?, ReplyEvidence::ResponseOk);
            let TraderPrivateEvent::Order(_, row) = &after[1] else {
                anyhow::bail!("Missing canceled order");
            };
            assert_eq!(row.order().state, Some(OrderState::Canceled));
            assert_eq!(row.order().traded, 0);
        }
        Ok(())
    }.await;
    session.close().await?;
    result?;
    println!("native fixture protocol: {scenario} PASS");
    Ok(())
}
