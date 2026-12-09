//! One unresolved native order identity, durably recorded before any future SDK send.
//! This slice deliberately has no send, retry, resolution or deletion method.
//! A committed or interrupted intent requires reconciliation, never resubmission.
//! The trusted local filesystem directory is account-scoped and owner-private.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_common::cache::Cache;
use nautilus_model::identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, TraderId, VenueOrderId};
use serde::{Deserialize, Serialize};

use super::intent::SubmitIntent;
use super::reconciliation::{instrument_id, nautilus_side, order_id};
use crate::ctp_api::{ExecutionCoverage, LocalOrderIdentity};

// V1 stored full intent; never silently reinterpret or discard it.
const VERSION: u32 = 2;
const SCOPE: &str = "scope.json";
const LOCK: &str = "owner.lock";
const PENDING: &str = "intent.pending";
const COMMITTED: &str = "intent.json";
const BINDING_PENDING: &str = "binding.pending";
const BINDING: &str = "binding.json";

/// Namespace is explicitly assigned by deployment; an endpoint or SDK family
/// alone cannot establish whether two connections refer to the same account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AccountScope {
    pub namespace: String,
    pub broker_id: String,
    pub investor_id: String,
    pub funds_account_id: String,
    pub account_id: AccountId,
    pub client_id: ClientId,
    pub trader_id: TraderId,
}

impl AccountScope {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            [&self.namespace, &self.broker_id, &self.investor_id, &self.funds_account_id]
                .iter().all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic()))
                && self.account_id.get_issuer().as_str() == "CTP",
            "Invalid CTP intent store scope"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    scope: AccountScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NativeOrderIdentity {
    pub trading_day: String,
    pub local: LocalOrderIdentity,
    pub client_order_id: ClientOrderId,
}

impl NativeOrderIdentity {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.trading_day.len() == 8
                && self.trading_day.bytes().all(|b| b.is_ascii_digit())
                && Date::strptime("%Y%m%d", &self.trading_day).is_ok()
                && self.local.is_complete()
                && self.local.order_ref.len() <= 12
                && self.local.order_ref.bytes().all(|b| b.is_ascii_digit())
                && self.local.order_ref.parse::<u64>().is_ok_and(|value| value > 0),
            "Invalid CTP native intent identity"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    scope: AccountScope,
    intent: NativeOrderIdentity,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingRecord {
    version: u32,
    scope: AccountScope,
    intent: NativeOrderIdentity,
    instrument_id: InstrumentId,
    system_id: String,
}

impl BindingRecord {
    fn venue_id(&self) -> Result<VenueOrderId> {
        order_id(self.instrument_id, &self.intent.trading_day, &self.system_id)
    }
}

/// Correlation only: no conclusion about order lifecycle, fills or funds.
fn match_system_id<'a>(intent: &NativeOrderIdentity, facts: &SubmitIntent, coverage: &'a ExecutionCoverage) -> Result<Option<&'a str>> {
    coverage.ensure_current()?;
    ensure!(coverage.login_trading_day == intent.trading_day,
        "CTP intent requires historical recovery across trading days");
    let mut matched = None;
    for row in &coverage.orders {
        ensure!(row.trading_day == intent.trading_day, "CTP order coverage trading day mismatch");
        if row.local.front_id != intent.local.front_id || row.local.session_id != intent.local.session_id {
            continue;
        }
        if row.local.order_ref != intent.local.order_ref {
            // Numeric aliases must not become independent correlation identities.
            if row.local.order_ref.bytes().all(|b| b.is_ascii_digit())
                && row.local.order_ref.parse::<u64>().ok() == intent.local.order_ref.parse::<u64>().ok()
            {
                anyhow::bail!("CTP OrderRef spelling conflict");
            }
            continue;
        }
        ensure!(matched.is_none(), "Duplicate CTP intent local order identity");
        ensure!(
            instrument_id(&row.instrument, &row.exchange)? == facts.instrument_id
                && row.side.map(nautilus_side) == Some(facts.side)
                && row.offset == Some(facts.offset)
                && row.is_speculative_limit_day
                && row.quantity == facts.quantity
                && row.price == Some(facts.limit_price.as_decimal()),
            "CTP order facts conflict with persisted intent"
        );
        matched = Some(row);
    }
    let result = if let Some(row) = matched {
        if row.system_id.is_empty() {
            // A local echo alone does not establish an exchange identity.
            None
        } else {
            let id = order_id(facts.instrument_id, &intent.trading_day, &row.system_id)?;
            for other in &coverage.orders {
                if std::ptr::eq(other, row) || other.system_id.is_empty() {
                    continue;
                }
                let other_id = order_id(instrument_id(&other.instrument, &other.exchange)?,
                    &other.trading_day, &other.system_id)?;
                ensure!(other_id != id, "CTP venue order identity maps to multiple local orders");
            }
            Some(row.system_id.as_str())
        }
    } else {
        None
    };
    coverage.ensure_current()?;
    Ok(result)
}

pub(super) struct IntentStore {
    directory: PathBuf,
    scope: AccountScope,
    _lock: File,
    unresolved: Option<NativeOrderIdentity>,
    binding: Option<BindingRecord>,
    poisoned: bool,
}

fn private_file(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file() && meta.permissions().mode() & 0o077 == 0,
        "CTP intent store file is not private and regular");
    Ok(())
}

fn sync_document(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl IntentStore {
    /// Explicit creation only. An absent or damaged existing store is never
    /// silently reinitialized. Parent directory must already exist.
    pub(super) fn initialize(directory: &Path, scope: AccountScope) -> Result<Self> {
        scope.validate()?;
        fs::DirBuilder::new().mode(0o700).create(directory)?;
        let lock = OpenOptions::new().read(true).write(true).create_new(true).mode(0o600)
            .open(directory.join(LOCK))?;
        lock.try_lock().context("CTP intent store already owned")?;
        lock.sync_all()?;
        sync_document(&directory.join(SCOPE), &Manifest { version: VERSION, scope: scope.clone() })?;
        File::open(directory)?.sync_all()?;
        let parent = directory.parent().filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)?.sync_all()?;
        Ok(Self { directory: directory.to_owned(), scope, _lock: lock, unresolved: None, binding: None, poisoned: false })
    }

    pub(super) fn open(directory: &Path, scope: AccountScope) -> Result<Self> {
        scope.validate()?;
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
            "CTP intent directory is not private");
        private_file(&directory.join(LOCK))?;
        let lock = OpenOptions::new().read(true).write(true).open(directory.join(LOCK))?;
        lock.try_lock().context("CTP intent store already owned")?;
        private_file(&directory.join(SCOPE))?;
        let manifest: Manifest = serde_json::from_slice(&fs::read(directory.join(SCOPE))?)?;
        ensure!(manifest.version == VERSION && manifest.scope == scope,
            "CTP intent store schema or account scope mismatch");
        ensure!(!exists(&directory.join(PENDING))?, "Interrupted CTP intent write requires recovery");
        let path = directory.join(COMMITTED);
        let unresolved = if exists(&path)? {
            private_file(&path)?;
            let record: Record = serde_json::from_slice(&fs::read(&path)?)
                .context("Invalid committed CTP intent")?;
            ensure!(record.version == VERSION && record.scope == scope,
                "CTP committed intent schema or scope mismatch");
            record.intent.validate()?;
            Some(record.intent)
        } else { None };
        ensure!(!exists(&directory.join(BINDING_PENDING))?, "Interrupted CTP identity binding requires recovery");
        let path = directory.join(BINDING);
        let binding = if exists(&path)? {
            private_file(&path)?;
            let record: BindingRecord = serde_json::from_slice(&fs::read(&path)?)?;
            ensure!(record.version == VERSION && record.scope == scope
                && unresolved.as_ref() == Some(&record.intent),
                "CTP identity binding schema, scope or intent mismatch");
            record.venue_id()?;
            Some(record)
        } else { None };
        Ok(Self { directory: directory.to_owned(), scope, _lock: lock, unresolved, binding, poisoned: false })
    }

    /// True only for a clean empty local intent store. This is a necessary,
    /// never sufficient, condition for account command admission.
    pub(super) fn has_no_pending_intent(&self) -> bool {
        !self.poisoned && self.unresolved.is_none()
    }

    pub(super) fn unresolved(&self) -> Option<&NativeOrderIdentity> {
        self.unresolved.as_ref()
    }

    pub(super) fn bound_venue_id(&self) -> Result<Option<VenueOrderId>> {
        self.binding.as_ref().map(BindingRecord::venue_id).transpose()
    }

    /// Native account and session health are checked against the stored scope.
    /// The runtime owner must additionally establish the deployment namespace,
    /// Core route and current generation. A match is correlation evidence only.
    /// No Core event, retry or release of the command gate occurs.
    pub(super) fn bind_from_coverage(&mut self, coverage: &ExecutionCoverage, cache: &Cache, exchanges: &[crate::common::enums::CtpExchange]) -> Result<Option<VenueOrderId>> {
        ensure!(!self.poisoned, "CTP intent store owner is poisoned");
        coverage.ensure_account(&self.scope.broker_id, &self.scope.investor_id,
            &self.scope.funds_account_id)?;
        let intent = self.unresolved.as_ref().context("No unresolved CTP intent to bind")?;
        let facts = SubmitIntent::from_recovered_order(cache, intent.client_order_id,
            self.scope.trader_id, self.scope.client_id, self.scope.account_id, exchanges)?;
        let Some(system_id) = match_system_id(intent, &facts, coverage)? else {
            return Ok(None);
        };
        let record = BindingRecord {
            version: VERSION, scope: self.scope.clone(), intent: intent.clone(),
            instrument_id: facts.instrument_id,
            system_id: system_id.to_owned(),
        };
        let id = record.venue_id()?;
        if let Some(previous) = &self.binding {
            ensure!(previous.instrument_id == record.instrument_id && previous.system_id == record.system_id, "CTP persisted identity binding conflict");
            return Ok(Some(id));
        }
        self.poisoned = true;
        let pending = self.directory.join(BINDING_PENDING);
        let committed = self.directory.join(BINDING);
        ensure!(!exists(&committed)?, "CTP identity binding already exists");
        sync_document(&pending, &record)?;
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.binding = Some(record);
        self.poisoned = false;
        Ok(Some(id))
    }

    /// Commit before a future SDK call. Even success is NOT proof of send.
    /// Any write error poisons this owner; pending evidence is preserved.
    pub(super) fn prepare(&mut self, intent: NativeOrderIdentity, facts: &SubmitIntent) -> Result<()> {
        ensure!(self.has_no_pending_intent(), "CTP unresolved intent blocks another command");
        intent.validate()?;
        facts.validate()?;
        ensure!(facts.trader_id == self.scope.trader_id && facts.client_order_id == intent.client_order_id,
            "CTP native identity and command disagree");
        self.poisoned = true;
        let record = Record { version: VERSION, scope: self.scope.clone(), intent };
        let pending = self.directory.join(PENDING);
        let committed = self.directory.join(COMMITTED);
        ensure!(!exists(&committed)?, "CTP committed intent already exists");
        sync_document(&pending, &record)?;
        // Single cooperative owner holds the lock throughout. No overwrite
        // of an existing record, no automatic cleanup on an uncertain error.
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.unresolved = Some(record.intent);
        self.poisoned = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
        use nautilus_core::UUID4;
        use nautilus_model::{events::{OrderEventAny, OrderSubmitted}, orders::OrderAny};
        let mut cache = Cache::default();
        let cmd = command();
        cache.add_instrument(crate::execution::intent::tests::contract()).unwrap();
        if include_order {
            let submitted = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id,
                cmd.instrument_id, cmd.client_order_id, account, UUID4::new(), 0.into(), 0.into());
            let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init),
                OrderEventAny::Submitted(submitted)]).unwrap();
            cache.add_order(order, None, Some(client), false).unwrap();
            cache.build_index();
        }
        cache
    }

    fn bind(store: &mut IntentStore, coverage: &ExecutionCoverage) -> Result<Option<VenueOrderId>> {
        store.bind_from_coverage(coverage, &core_cache(scope().client_id, scope().account_id, true),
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
    fn binding_is_durable_idempotent_and_never_releases_intent() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        assert!(bind(&mut store, &coverage("")).unwrap().is_none());
        let id = bind(&mut store, &coverage("123")).unwrap().unwrap();
        assert_eq!(id, order_id(facts().instrument_id, "20261201", "123").unwrap());
        let bytes = fs::read(path.join(BINDING)).unwrap();
        assert_eq!(bind(&mut store, &coverage("123")).unwrap(), Some(id));
        assert!(bind(&mut store, &coverage("124")).is_err());
        assert!(!store.has_no_pending_intent());
        drop(store);
        let mut restored = IntentStore::open(&path, scope()).unwrap();
        assert_eq!(restored.bound_venue_id().unwrap(), Some(id));
        assert!(!restored.has_no_pending_intent());
        assert!(restored.prepare(intent(), &facts()).is_err());
        assert_eq!(fs::read(path.join(BINDING)).unwrap(), bytes);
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
        assert!(!path.join(BINDING).exists());
        assert!(!store.has_no_pending_intent());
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
        let mut expired = ExecutionCoverage::for_test("20261201".into(), vec![], coverage("123").orders,
            vec![], health.clone()).with_account_for_test("0000", "investor", "funds");
        health.invalidate_for_test();
        assert!(bind(&mut store, &expired).is_err());
        expired.orders.clear();
        assert!(bind(&mut store, &expired).is_err());
        let health = TraderHealth::for_test();
        let changed = ExecutionCoverage::for_test("20261201".into(), vec![], coverage("123").orders,
            vec![], health.clone()).with_account_for_test("0000", "investor", "funds");
        health.mark_private_update_for_test();
        assert!(bind(&mut store, &changed).is_err());
        assert!(!path.join(BINDING).exists());
        assert!(!store.has_no_pending_intent());
        assert!(bind(&mut store, &coverage("123")).unwrap().is_some());
    }

    #[test]
    fn interrupted_or_orphaned_binding_blocks_reopen() {
        for name in [BINDING_PENDING, BINDING] {
            let parent = tempfile::tempdir().unwrap();
            let path = parent.path().join("account");
            let mut store = IntentStore::initialize(&path, scope()).unwrap();
            store.prepare(intent(), &facts()).unwrap();
            bind(&mut store, &coverage("123")).unwrap();
            drop(store);
            if name == BINDING_PENDING {
                fs::rename(path.join(BINDING), path.join(BINDING_PENDING)).unwrap();
            } else {
                fs::remove_file(path.join(COMMITTED)).unwrap();
            }
            assert!(IntentStore::open(&path, scope()).is_err());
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
        assert!(store.has_no_pending_intent());
        store.prepare(intent(), &facts()).unwrap();
        assert!(!store.has_no_pending_intent());
        let bytes = fs::read(path.join(COMMITTED)).unwrap();
        assert!(store.prepare(intent(), &facts()).is_err());
        drop(store);
        let mut wrong = scope();
        wrong.namespace = "other".into();
        assert!(IntentStore::open(&path, wrong).is_err());
        let mut restored = IntentStore::open(&path, scope()).unwrap();
        assert_eq!(restored.unresolved(), Some(&intent()));
        assert!(!restored.has_no_pending_intent());
        assert!(restored.prepare(intent(), &facts()).is_err());
        assert_eq!(fs::read(path.join(COMMITTED)).unwrap(), bytes);
    }

    #[test]
    fn interrupted_and_corrupt_records_are_not_reinitialized() {
        for filename in [PENDING, COMMITTED] {
            let parent = tempfile::tempdir().unwrap();
            let path = parent.path().join("account");
            drop(IntentStore::initialize(&path, scope()).unwrap());
            let file = path.join(filename);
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
        assert!(!store.has_no_pending_intent());
        assert_eq!(fs::read(path.join(PENDING)).unwrap(), b"interrupted");
        assert!(!path.join(COMMITTED).exists());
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
        let record: serde_json::Value = serde_json::from_slice(&fs::read(path.join(COMMITTED)).unwrap()).unwrap();
        let keys = record["intent"].as_object().unwrap();
        assert_eq!(keys.len(), 3);
        assert!(keys.contains_key("client_order_id") && keys.contains_key("local") && keys.contains_key("trading_day"));
        for cache in [
            core_cache(scope().client_id, scope().account_id, false),
            core_cache(ClientId::from("OTHER"), scope().account_id, true),
            core_cache(scope().client_id, AccountId::from("CTP-OTHER"), true),
        ] {
            assert!(store.bind_from_coverage(&coverage("123"), &cache,
                &[crate::common::enums::CtpExchange::Shfe]).is_err());
            assert!(!path.join(BINDING).exists());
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

    #[test]
    fn invalid_native_identity_never_creates_intent() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let mut row = intent();
        row.local.order_ref = "1000000000000".into();
        assert!(store.prepare(row, &facts()).is_err());
        assert!(store.has_no_pending_intent());
        assert!(!path.join(PENDING).exists());
    }
}
