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
        ctp_api::{CtpOrderSide, NativeFrontSlot, Offset, NativeOrder, OrderState}};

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
        let code = session.dispatch_insert(NativeOrder {
            instrument: facts.instrument_id, side: CtpOrderSide::Buy, offset: Offset::Open,
            quantity: facts.quantity, price: facts.price.map(|p| p.as_decimal()), market_depth: facts.market_depth, time_in_force: facts.time_in_force,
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

/// CTP-header fixture migration of the old LocalCTP physical close-bucket
/// matrix. Inputs are independent synthetic day cuts, not a live settlement
/// or a broker's matching/position engine.
#[tokio::test]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_dated_inventory_projection() -> Result<()> {
    use std::{path::PathBuf, time::Duration};

    use nautilus_model::{enums::PositionSide, identifiers::InstrumentId, types::Quantity};

    use crate::{
        common::enums::CtpExchange,
        config::{CtpAuthentication, CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, NativeFrontSlot, Offset},
        execution::inventory::{PhysicalInventory, project_close_rows},
    };

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(
        library.is_absolute()
            && library
                .file_name()
                .is_some_and(|name| name == "fixture-trader.so"),
        "This test requires the compiled local fixture library"
    );
    let phase = std::env::var("CTP_FIXTURE_DATED_INVENTORY")?;
    let day = match phase.as_str() {
        "before" => "20261201",
        "after" => "20261202",
        _ => anyhow::bail!("Unknown dated inventory phase"),
    };
    let config = CtpTraderConfig {
        front: CtpFrontConfig {
            library,
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: CtpCredentials {
            broker_id: "0000".into(),
            user_id: "fixture".into(),
            password: "fixture".into(),
        },
        authentication: Some(CtpAuthentication {
            app_id: "fixture".into(),
            auth_code: "fixture".into(),
        }),
    };
    let timeout = Duration::from_secs(15);
    let slot = NativeFrontSlot::default();
    let mut session = TraderSession::connect(&config, timeout, &slot).await?;
    let result: Result<()> = async {
        session.bind_account("investor", "funds", timeout).await?;
        let coverage = session.execution_coverage(timeout).await?;
        coverage.ensure_account("0000", "investor", "funds")?;
        assert_eq!(coverage.login_trading_day, day);
        assert!(
            coverage.trades.is_empty(),
            "Do not reconstruct opening lots"
        );
        let project = |positions: &[crate::ctp_api::PositionSnapshot], orders: &[_]| {
            project_close_rows(day, positions, orders, |symbol, exchange| {
                ensure!(
                    exchange.as_ref().ok() == Some(&CtpExchange::Shfe),
                    "Expected SHFE"
                );
                format!("{symbol}-XSGE.CTP")
                    .parse()
                    .context("Invalid dated fixture instrument identity")
            })
        };
        let projected = project(&coverage.positions, &coverage.orders)?;
        let mut book = PhysicalInventory::from_baseline(&projected)?;
        let buckets = [
            (
                PositionSide::Long,
                CtpOrderSide::Sell,
                Offset::CloseYesterday,
            ),
            (
                PositionSide::Short,
                CtpOrderSide::Buy,
                Offset::CloseYesterday,
            ),
            (PositionSide::Long, CtpOrderSide::Sell, Offset::CloseToday),
            (PositionSide::Short, CtpOrderSide::Buy, Offset::CloseToday),
        ];
        let check = |book: &PhysicalInventory,
                     id: InstrumentId,
                     amounts: [u32; 4],
                     commitments: [u32; 4]|
         -> Result<()> {
            for (index, &(side, _, offset)) in buckets.iter().enumerate() {
                let bucket = book.bucket(id, side, offset)?;
                assert_eq!(
                    bucket.quantity,
                    Quantity::from(amounts[index]),
                    "{id} {side:?} {offset:?}"
                );
                assert_eq!(
                    bucket.reserved,
                    Quantity::from(commitments[index]),
                    "{id} {side:?} {offset:?}"
                );
                assert_eq!(
                    bucket.available()?,
                    Quantity::from(amounts[index] - commitments[index])
                );
            }
            Ok(())
        };

        let rb: InstrumentId = "rb2901-XSGE.CTP".parse()?;
        let hc: InstrumentId = "hc2701-XSGE.CTP".parse()?;
        if phase == "before" {
            assert_eq!(coverage.positions.len(), 2);
            assert!(coverage.orders.is_empty());
            assert_eq!(book.instruments().count(), 2);
            check(&book, rb, [0, 0, 2, 0], [0; 4])?;
            check(&book, hc, [0, 0, 0, 2], [0; 4])?;
            return Ok(());
        }

        assert_eq!(coverage.positions.len(), 37);
        assert_eq!(coverage.orders.len(), 2);
        assert_eq!(book.instruments().count(), 18);
        for mask in 0_u32..16 {
            let id: InstrumentId =
                format!("rb{:02}{:02}-XSGE.CTP", 27 + mask / 12, 1 + mask % 12).parse()?;
            let mut amounts = std::array::from_fn(|index| {
                if mask & (1 << index) == 0 {
                    0
                } else if index < 2 {
                    2
                } else {
                    1
                }
            });
            check(&book, id, amounts, [0; 4])?;

            // Each absent/oversized or unspecific date close must fail
            // without changing the snapshot. Exact reserved/fill operations
            // can consume only their own side and date.
            for (index, &(_, side, offset)) in buckets.iter().enumerate() {
                let amount = amounts[index];
                let snapshot = book.observation(id)?;
                assert!(
                    book.reserve(id, side, offset, i64::from(amount) + 1)
                        .is_err()
                );
                assert!(book.reserve(id, side, Offset::Close, 1).is_err());
                assert_eq!(book.observation(id)?, snapshot);
                if amount != 0 {
                    book.reserve(id, side, offset, i64::from(amount))?;
                    let mut reserved = [0; 4];
                    reserved[index] = amount;
                    check(&book, id, amounts, reserved)?;
                    book.fill(id, side, offset, i64::from(amount))?;
                    amounts[index] = 0;
                    check(&book, id, amounts, [0; 4])?;
                }
            }
            check(&book, id, [0; 4], [0; 4])?;
        }

        // Today's opening quantities and rolled yesterday lots remain
        // independent; recover the exact two working close commitments.
        check(&book, rb, [2, 0, 1, 0], [1, 0, 0, 0])?;
        check(&book, hc, [0, 2, 0, 1], [0, 0, 0, 1])?;
        assert!(
            book.reserve(rb, CtpOrderSide::Sell, Offset::CloseYesterday, 2)
                .is_err()
        );
        assert!(
            book.reserve(hc, CtpOrderSide::Buy, Offset::CloseToday, 1)
                .is_err()
        );
        check(&book, rb, [2, 0, 1, 0], [1, 0, 0, 0])?;
        check(&book, hc, [0, 2, 0, 1], [0, 0, 0, 1])?;
        book.release(rb, CtpOrderSide::Sell, Offset::CloseYesterday, 1)?;
        check(&book, rb, [2, 0, 1, 0], [0; 4])?;
        check(&book, hc, [0, 2, 0, 1], [0, 0, 0, 1])?;
        book.reserve(rb, CtpOrderSide::Sell, Offset::CloseYesterday, 2)?;
        book.fill(rb, CtpOrderSide::Sell, Offset::CloseYesterday, 2)?;
        book.fill(hc, CtpOrderSide::Buy, Offset::CloseToday, 1)?;
        check(&book, rb, [0, 0, 1, 0], [0; 4])?;
        check(&book, hc, [0, 2, 0, 0], [0; 4])?;

        // A mixed snapshot may not substitute a previous trading-day row
        // or lose either of the covered native working orders.
        let mut stale = coverage.positions.clone();
        stale[0].trading_day = "20261201".into();
        assert!(project(&stale, &coverage.orders).is_err());
        assert!(project(&coverage.positions, &coverage.orders[..1]).is_err());
        assert!(project(&coverage.positions, &coverage.orders[1..]).is_err());
        Ok(())
    }
    .await;
    session.close().await?;
    result?;
    println!("native dated inventory {phase}: PASS");
    Ok(())
}
