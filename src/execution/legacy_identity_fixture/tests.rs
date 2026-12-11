use super::*;
use crate::execution::intent::tests::{command, prepare};

fn scope() -> AccountScope {
    AccountScope {
        namespace: "controlled-fixture".into(), broker_id: "0000".into(),
        investor_id: "investor".into(), funds_account_id: "funds".into(),
        account_id: AccountId::from("CTP-TEST"), client_id: ClientId::from("CTP"),
        trader_id: TraderId::from("TESTER-001"),
    }
}

fn intent() -> NativeOrderIdentity {
    NativeOrderIdentity {
        trading_day: "20261201".into(),
        local: LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "27".into() },
        client_order_id: command().client_order_id,
    }
}

fn facts() -> SubmitIntent {
    prepare(&command()).unwrap()
}

fn core_cache(client: ClientId, account: AccountId, include_order: bool) -> Cache {
    let ids = [intent().client_order_id];
    cache_with_orders(client, account, if include_order { &ids } else { &[] })
}

fn cache_with_orders(client: ClientId, account: AccountId, orders: &[ClientOrderId]) -> Cache {
    use nautilus_core::UUID4;
    use nautilus_model::{events::{OrderEventAny, OrderSubmitted}, orders::OrderAny};
    let mut cache = Cache::default();
    cache.add_instrument(crate::execution::intent::tests::contract()).unwrap();
    for &id in orders {
        let mut cmd = command();
        cmd.client_order_id = id;
        cmd.order_init.client_order_id = id;
        let submitted = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id,
            cmd.instrument_id, cmd.client_order_id, account, UUID4::new(), 0.into(), 0.into());
        let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init),
            OrderEventAny::Submitted(submitted)]).unwrap();
        cache.add_order(order, None, Some(client), false).unwrap();
    }
    cache.build_index();
    cache
}

// Standalone Core tests must supply the real Portfolio endpoint, not a
// no-op handler or filtered logs. Match the venue-reported margin account
// used by the adapter; do not synthesize locally calculated account cash.
fn bind(store: &mut IntentStore, coverage: &ExecutionCoverage) -> Result<Option<VenueOrderId>> {
    store.bind_from_coverage(intent().client_order_id, coverage, &core_cache(scope().client_id, scope().account_id, true),
        &[crate::common::enums::CtpExchange::Shfe])
}

fn coverage(system_id: &str) -> ExecutionCoverage {
    use crate::{common::enums::CtpExchange, ctp_api::{CtpOrderSide, Offset, OrderSnapshot, OrderState, TraderHealth}};
    use rust_decimal::Decimal;
    ExecutionCoverage::for_test("20261201".into(), vec![], vec![OrderSnapshot {
        local: intent().local,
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
    let parent = tempfile::tempdir()?;
    let mut store = IntentStore::initialize(&parent.path().join("account"), scope())?;
    store.prepare(intent(), &facts())?;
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
async fn native_fixture_command_lifecycle() -> Result<()> {
    use std::time::Duration;
    use nautilus_model::{enums::OrderStatus, orders::Order};
    use crate::{common::enums::CtpExchange,
        config::{CtpAuthentication, CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, NativeFrontSlot, Offset, ReplyEvidence, TraderSession}};
    use rust_decimal::Decimal;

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
        let parent = tempfile::tempdir()?;
        let directory = parent.path().join("account");
        let mut store = IntentStore::initialize(&directory, scope())?;
        let facts = facts();
        let prepared = session.prepare_fixture_insert(&coverage, facts.instrument_id, CtpOrderSide::Buy,
            Offset::Open, facts.quantity, facts.limit_price.as_decimal())?;
        let identity = NativeOrderIdentity { trading_day: prepared.trading_day().to_owned(),
            local: prepared.local().clone(), client_order_id: facts.client_order_id };
        assert_eq!(identity.local.order_ref, "101");
        // Allocation is monotonic even if the preparation is abandoned.
        // Do not consume a second native send from the same query cut.
        let unused = session.prepare_fixture_insert(&coverage, facts.instrument_id, CtpOrderSide::Buy,
            Offset::Open, facts.quantity, facts.limit_price.as_decimal())?;
        assert_eq!(unused.local().order_ref, "102");
        // The actual durable identity exists before the first SDK call.
        store.prepare(identity.clone(), &facts)?;
        drop(store);
        let mut store = IntentStore::open(&directory, scope())?;
        assert_eq!(store.identity(facts.client_order_id), Some(&identity));
        let cache = core_cache(scope().client_id, scope().account_id, true);
        assert_eq!(cache.order(&facts.client_order_id).unwrap().status(), OrderStatus::Submitted);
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
            assert!(store.bound_venue_id(facts.client_order_id)?.is_none());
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
            let (received, order) = batch.order_at(usize::from(has_reply)).context("Missing native order acceptance")?;
            batch.ensure_current(&health)?;
            let venue = store.bind_private_order(order, received, &health, &cache, &[CtpExchange::Shfe])?;
            batch.ensure_current(&health)?;
            assert_eq!(store.bound_venue_id(facts.client_order_id)?, Some(venue));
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
        assert_eq!(cache.order(&facts.client_order_id).unwrap().status(), OrderStatus::Submitted);
        assert_eq!(cache.order(&facts.client_order_id).unwrap().filled_qty().as_decimal(), Decimal::ZERO);
        drop(store);
        let mut reopened = IntentStore::open(&directory, scope())?;
        assert_eq!(reopened.identity(facts.client_order_id), Some(&identity));
        if matches!(scenario.as_str(), "success" | "insert-unknown-accepted" | "cancel-unknown" | "cancel-error"
            | "insert-accepted-no-response") {
            assert!(reopened.bound_venue_id(facts.client_order_id)?.is_some());
        } else {
            assert!(reopened.bound_venue_id(facts.client_order_id)?.is_none());
        }
        assert!(reopened.prepare(identity, &facts).is_err(), "Existing intent must never be resent");
        Ok(())
    }.await;
    session.close().await?;
    result?;
    println!("native fixture command lifecycle: {scenario} PASS");
    Ok(())
}

#[test]
fn binding_is_durable_idempotent_and_never_releases_intent() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    store.prepare(intent(), &facts()).unwrap();
    assert!(bind(&mut store, &coverage("")).unwrap().is_none());
    let id = bind(&mut store, &coverage("123")).unwrap().unwrap();
    assert_eq!(id, order_id(facts().instrument_id, "20261201", "123").unwrap());
    let bytes = fs::read(path.join(intent().filename("binding").unwrap())).unwrap();
    assert_eq!(bind(&mut store, &coverage("123")).unwrap(), Some(id));
    assert!(bind(&mut store, &coverage("124")).is_err());
    assert!(!store.is_empty_and_healthy());
    drop(store);
    let mut restored = IntentStore::open(&path, scope()).unwrap();
    assert_eq!(restored.bound_venue_id(intent().client_order_id).unwrap(), Some(id));
    assert!(!restored.is_empty_and_healthy());
    assert!(restored.prepare(intent(), &facts()).is_err());
    assert_eq!(fs::read(path.join(intent().filename("binding").unwrap())).unwrap(), bytes);
}

#[test]
fn conflicts_and_absence_never_establish_binding() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    store.prepare(intent(), &facts()).unwrap();
    let mut batch = coverage("123");
    batch.orders[0].local.session_id = -43;
    assert!(bind(&mut store, &batch).unwrap().is_none());
    let mut batch = coverage("123");
    batch.orders[0].local.order_ref = "027".into();
    assert!(bind(&mut store, &batch).is_err());
    let mut batch = coverage("123");
    batch.orders[0].quantity = 2;
    assert!(bind(&mut store, &batch).is_err());
    let mut batch = coverage("123");
    batch.orders.extend(coverage("124").orders);
    assert!(bind(&mut store, &batch).is_err());
    let mut batch = coverage("123");
    let mut other = coverage("123");
    other.orders[0].local.order_ref = "28".into();
    batch.orders.extend(other.orders);
    assert!(bind(&mut store, &batch).is_err());
    let mut batch = coverage("123");
    batch.login_trading_day = "20261202".into();
    assert!(bind(&mut store, &batch).is_err());
    assert!(!path.join(intent().filename("binding").unwrap()).exists());
    assert!(!store.is_empty_and_healthy());
}

#[test]
fn binding_requires_current_native_account_evidence() {
    use crate::ctp_api::TraderHealth;
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    store.prepare(intent(), &facts()).unwrap();
    for (broker, investor, funds) in [
        ("other", "investor", "funds"),
        ("0000", "other", "funds"),
        ("0000", "investor", "other"),
    ] {
        let batch = coverage("123").with_account_for_test(broker, investor, funds);
        assert!(bind(&mut store, &batch).is_err());
    }
    let missing = ExecutionCoverage::for_test("20261201".into(), vec![], vec![], vec![],
        TraderHealth::for_test());
    assert!(bind(&mut store, &missing).is_err());
    let health = TraderHealth::for_test();
    let mut expired = ExecutionCoverage::for_test("20261201".into(), vec![], coverage("123").orders.into_iter().map(|row| row.order().clone()).collect(),
        vec![], health.clone()).with_account_for_test("0000", "investor", "funds");
    health.invalidate_for_test();
    assert!(bind(&mut store, &expired).is_err());
    expired.orders.clear();
    assert!(bind(&mut store, &expired).is_err());
    let health = TraderHealth::for_test();
    let changed = ExecutionCoverage::for_test("20261201".into(), vec![], coverage("123").orders.into_iter().map(|row| row.order().clone()).collect(),
        vec![], health.clone()).with_account_for_test("0000", "investor", "funds");
    health.mark_private_update_for_test();
    assert!(bind(&mut store, &changed).is_err());
    assert!(!path.join(intent().filename("binding").unwrap()).exists());
    assert!(!store.is_empty_and_healthy());
    assert!(bind(&mut store, &coverage("123")).unwrap().is_some());
}

#[test]
fn interrupted_or_orphaned_binding_blocks_reopen() {
    for interrupted in [true, false] {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        bind(&mut store, &coverage("123")).unwrap();
        drop(store);
        if interrupted {
            fs::rename(path.join(intent().filename("binding").unwrap()), path.join(BINDING_PENDING)).unwrap();
        } else {
            fs::remove_file(path.join(intent().filename("intent").unwrap())).unwrap();
        }
        assert!(IntentStore::open(&path, scope()).is_err());
    }
}

#[test]
fn legacy_evidence_is_not_deleted_or_silently_ignored() {
    for filename in ["history.20261201.json", "fee.legacy.json", "history.pending", "fee.pending"] {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        drop(IntentStore::initialize(&path, scope()).unwrap());
        let file = path.join(filename);
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)
            .unwrap().write_all(b"legacy").unwrap();
        assert!(IntentStore::open(&path, scope()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"legacy");
    }
}

#[test]
fn single_owner_and_committed_intent_survive_reopen_without_resend() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    assert!(IntentStore::open(&path, scope()).is_err());
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    assert!(IntentStore::open(&path, scope()).is_err());
    assert!(IntentStore::initialize(&path, scope()).is_err());
    assert!(store.is_empty_and_healthy());
    store.prepare(intent(), &facts()).unwrap();
    assert!(!store.is_empty_and_healthy());
    let bytes = fs::read(path.join(intent().filename("intent").unwrap())).unwrap();
    assert!(store.prepare(intent(), &facts()).is_err());
    drop(store);
    let mut wrong = scope();
    wrong.namespace = "other".into();
    assert!(IntentStore::open(&path, wrong).is_err());
    let mut restored = IntentStore::open(&path, scope()).unwrap();
    assert_eq!(restored.identity(intent().client_order_id), Some(&intent()));
    assert!(!restored.is_empty_and_healthy());
    assert!(restored.prepare(intent(), &facts()).is_err());
    assert_eq!(fs::read(path.join(intent().filename("intent").unwrap())).unwrap(), bytes);
}

#[test]
fn interrupted_and_corrupt_records_are_not_reinitialized() {
    for filename in [PENDING.to_owned(), intent().filename("intent").unwrap()] {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        drop(IntentStore::initialize(&path, scope()).unwrap());
        let file = path.join(&filename);
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file)
            .unwrap().write_all(b"{").unwrap();
        assert!(IntentStore::open(&path, scope()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"{");
    }
}

#[test]
fn failed_publication_poison_owner_and_preserves_pending_evidence() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    fs::write(path.join(PENDING), b"interrupted").unwrap();
    assert!(store.prepare(intent(), &facts()).is_err());
    assert!(!store.is_empty_and_healthy());
    assert_eq!(fs::read(path.join(PENDING)).unwrap(), b"interrupted");
    assert!(!path.join(intent().filename("intent").unwrap()).exists());
}

#[test]
fn identity_record_excludes_economic_facts_and_recovery_requires_core() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let mut wrong = intent();
    wrong.client_order_id = ClientOrderId::from("OTHER");
    assert!(store.prepare(wrong, &facts()).is_err());
    store.prepare(intent(), &facts()).unwrap();
    let record: serde_json::Value = serde_json::from_slice(&fs::read(path.join(intent().filename("intent").unwrap())).unwrap()).unwrap();
    let keys = record["intent"].as_object().unwrap();
    assert_eq!(keys.len(), 3);
    assert!(keys.contains_key("client_order_id") && keys.contains_key("local") && keys.contains_key("trading_day"));
    for cache in [
        core_cache(scope().client_id, scope().account_id, false),
        core_cache(ClientId::from("OTHER"), scope().account_id, true),
        core_cache(scope().client_id, AccountId::from("CTP-OTHER"), true),
    ] {
        assert!(store.bind_from_coverage(intent().client_order_id, &coverage("123"), &cache,
            &[crate::common::enums::CtpExchange::Shfe]).is_err());
        assert!(!path.join(intent().filename("binding").unwrap()).exists());
    }
    assert!(bind(&mut store, &coverage("123")).unwrap().is_some());
}

#[test]
fn old_schema_is_not_reinterpreted_or_reinitialized() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    drop(IntentStore::initialize(&path, scope()).unwrap());
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(path.join(SCOPE)).unwrap()).unwrap();
    manifest["version"] = serde_json::json!(1);
    let bytes = serde_json::to_vec(&manifest).unwrap();
    fs::write(path.join(SCOPE), &bytes).unwrap();
    assert!(IntentStore::open(&path, scope()).is_err());
    assert_eq!(fs::read(path.join(SCOPE)).unwrap(), bytes);
}

fn second_identity() -> (NativeOrderIdentity, SubmitIntent) {
    let mut second = intent();
    second.client_order_id = ClientOrderId::from("CTP-ORDER-2");
    second.local.order_ref = "28".into();
    let mut facts = facts();
    facts.client_order_id = second.client_order_id;
    (second, facts)
}

#[test]
fn multiple_same_economics_orders_reopen_and_bind_in_reverse_query_order() {
    use crate::common::enums::CtpExchange;
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let first = intent();
    let (mut second, second_facts) = second_identity();
    // Equal ref values are valid in distinct sessions.
    second.local.order_ref = first.local.order_ref.clone();
    second.local.session_id -= 1;
    store.prepare(first.clone(), &facts()).unwrap();
    store.prepare(second.clone(), &second_facts).unwrap();
    drop(store);
    let mut store = IntentStore::open(&path, scope()).unwrap();
    assert_eq!(store.identity(first.client_order_id), Some(&first));
    assert_eq!(store.identity(second.client_order_id), Some(&second));
    assert!(!store.is_empty_and_healthy());
    let cache = cache_with_orders(scope().client_id, scope().account_id,
        &[first.client_order_id, second.client_order_id]);
    let mut batch = coverage("124");
    batch.orders[0].local = second.local.clone();
    batch.orders.extend(coverage("123").orders);
    for (identity, system) in [(&second, "124"), (&first, "123")] {
        let id = store.bind_from_coverage(identity.client_order_id, &batch, &cache, &[CtpExchange::Shfe]).unwrap();
        assert_eq!(id, Some(order_id(facts().instrument_id, "20261201", system).unwrap()));
    }
    drop(store);
    let store = IntentStore::open(&path, scope()).unwrap();
    for (identity, system) in [(&first, "123"), (&second, "124")] {
        assert_eq!(store.bound_venue_id(identity.client_order_id).unwrap(),
            Some(order_id(facts().instrument_id, "20261201", system).unwrap()));
    }
}

#[test]
fn duplicate_client_native_and_numeric_alias_are_rejected() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let first = intent();
    store.prepare(first.clone(), &facts()).unwrap();
    assert!(store.prepare(first.clone(), &facts()).is_err());
    let mut changed = first.clone();
    changed.local.order_ref = "29".into();
    assert!(store.prepare(changed, &facts()).is_err());
    let (mut second, second_facts) = second_identity();
    second.local = first.local.clone();
    assert!(store.prepare(second.clone(), &second_facts).is_err());
    second.local.order_ref = "027".into();
    assert!(store.prepare(second.clone(), &second_facts).is_err());
    second.local.order_ref = "28".into();
    store.prepare(second, &second_facts).unwrap();
    assert_eq!(store.identities.len(), 2);
}

#[test]
fn second_write_failure_preserves_first_and_poison_blocks_further_writes() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let first = intent();
    store.prepare(first.clone(), &facts()).unwrap();
    let first_path = path.join(first.filename("intent").unwrap());
    let bytes = fs::read(&first_path).unwrap();
    let (second, second_facts) = second_identity();
    fs::write(path.join(PENDING), b"interrupted second").unwrap();
    assert!(store.prepare(second.clone(), &second_facts).is_err());
    assert!(store.poisoned);
    assert!(store.prepare(second.clone(), &second_facts).is_err());
    assert_eq!(fs::read(&first_path).unwrap(), bytes);
    assert!(!path.join(second.filename("intent").unwrap()).exists());
    drop(store);
    assert!(IntentStore::open(&path, scope()).is_err());
    assert_eq!(fs::read(&first_path).unwrap(), bytes);
}

#[test]
fn venue_binding_conflict_across_separate_batches_is_rejected() {
    use crate::common::enums::CtpExchange;
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let first = intent();
    let (second, second_facts) = second_identity();
    store.prepare(first.clone(), &facts()).unwrap();
    store.prepare(second.clone(), &second_facts).unwrap();
    bind(&mut store, &coverage("123")).unwrap().unwrap();
    let cache = cache_with_orders(scope().client_id, scope().account_id,
        &[first.client_order_id, second.client_order_id]);
    let mut batch = coverage("123");
    batch.orders[0].local = second.local.clone();
    assert!(store.bind_from_coverage(second.client_order_id, &batch, &cache, &[CtpExchange::Shfe]).is_err());
    assert_eq!(store.bound_venue_id(second.client_order_id).unwrap(), None);
}

#[test]
fn damaged_or_misnamed_second_record_blocks_reopen() {
    for corrupt in [true, false] {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let (second, second_facts) = second_identity();
        store.prepare(intent(), &facts()).unwrap();
        store.prepare(second.clone(), &second_facts).unwrap();
        drop(store);
        let second_path = path.join(second.filename("intent").unwrap());
        if corrupt {
            fs::write(&second_path, b"{").unwrap();
        } else {
            fs::rename(&second_path, path.join("intent.duplicate.json")).unwrap();
        }
        assert!(IntentStore::open(&path, scope()).is_err());
    }
}

#[test]
fn invalid_native_identity_never_creates_intent() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("account");
    let mut store = IntentStore::initialize(&path, scope()).unwrap();
    let mut row = intent();
    row.local.order_ref = "1000000000000".into();
    assert!(store.prepare(row, &facts()).is_err());
    assert!(store.is_empty_and_healthy());
    assert!(!path.join(PENDING).exists());
}
