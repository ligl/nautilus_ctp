//! Immutable native order identities, durably recorded before any future SDK send.
//! This slice deliberately has no send, retry, resolution or deletion method.
//! A committed or interrupted intent requires reconciliation, never resubmission.
//! The trusted local filesystem directory is account-scoped and owner-private.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_common::cache::Cache;
#[cfg(test)]
use nautilus_core::UnixNanos;
use nautilus_model::identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, TraderId, VenueOrderId};
use serde::{Deserialize, Serialize};

use super::intent::SubmitIntent;
use super::reconciliation::{instrument_id, nautilus_side, order_id};
use crate::ctp_api::{ExecutionCoverage, LocalOrderIdentity, OrderSnapshot};
#[cfg(test)]
use crate::ctp_api::{InvestorRow, TraderHealth};

// V1 stored full intent, V2 stored one identity. Never reinterpret either.
const VERSION: u32 = 3;
const SCOPE: &str = "scope.json";
const LOCK: &str = "owner.lock";
const PENDING: &str = "intent.pending";
const BINDING_PENDING: &str = "binding.pending";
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

type NativeKey = (String, i32, i32, u64);

impl NativeOrderIdentity {
    fn key(&self) -> Result<NativeKey> {
        self.validate()?;
        Ok((self.trading_day.clone(), self.local.front_id, self.local.session_id,
            self.local.order_ref.parse()?))
    }

    fn filename(&self, prefix: &str) -> Result<String> {
        let (day, front, session, reference) = self.key()?;
        Ok(format!("{prefix}.{day}.{front}.{session}.{reference}.json"))
    }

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

/// Both live and query paths validate the same original order attributes.
fn ensure_order_facts(row: &OrderSnapshot, facts: &SubmitIntent) -> Result<()> {

    ensure!(
        instrument_id(&row.instrument, &row.exchange)? == facts.instrument_id
            && row.side.map(nautilus_side) == Some(facts.side)
            && row.offset == Some(facts.offset)
            && row.is_speculative_limit_day
            && row.quantity == facts.quantity
            && row.price == Some(facts.limit_price.as_decimal()),
        "CTP order facts conflict with persisted intent"
    );
    Ok(())
}

/// Correlation only: no conclusion about order lifecycle, fills or funds.
fn match_system_id<'a>(intent: &NativeOrderIdentity, facts: &SubmitIntent, coverage: &'a ExecutionCoverage,
) -> Result<Option<&'a str>> {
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
        ensure_order_facts(row, facts)?;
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
    identities: HashMap<ClientOrderId, NativeOrderIdentity>,
    native_keys: HashMap<NativeKey, ClientOrderId>,
    bindings: HashMap<ClientOrderId, BindingRecord>,
    venue_keys: HashMap<VenueOrderId, ClientOrderId>,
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
        Ok(Self::empty(directory, scope, lock))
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
        ensure!(!exists(&directory.join(BINDING_PENDING))?, "Interrupted CTP identity binding requires recovery");
        let mut store = Self::empty(directory, scope, lock);
        let mut binding_paths = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let filename = entry.file_name();
            let filename = filename.to_str().context("Invalid CTP identity filename")?;
            match filename {
                SCOPE | LOCK => continue,
                _ => {}
            }
            let path = entry.path();
            private_file(&path)?;
            if filename.starts_with("intent.") && filename.ends_with(".json") {
                let record: Record = serde_json::from_slice(&fs::read(&path)?)
                    .context("Invalid committed CTP identity")?;
                ensure!(record.version == VERSION && record.scope == store.scope
                    && filename == record.intent.filename("intent")?,
                    "CTP identity schema, scope or filename mismatch");
                let key = store.new_key(&record.intent)?;
                store.native_keys.insert(key, record.intent.client_order_id);
                store.identities.insert(record.intent.client_order_id, record.intent);
            } else if filename.starts_with("binding.") && filename.ends_with(".json") {
                binding_paths.push(path);
            } else if filename.starts_with("fee.") || filename.starts_with("history.") {
                anyhow::bail!("Legacy CTP fee/history evidence requires explicit migration; files are preserved");
            } else {
                anyhow::bail!("Unexpected CTP identity store entry");
            }
        }
        for path in binding_paths {
            let record: BindingRecord = serde_json::from_slice(&fs::read(&path)?)?;
            let client = record.intent.client_order_id;
            ensure!(record.version == VERSION && record.scope == store.scope
                && store.identities.get(&client) == Some(&record.intent)
                && path.file_name().and_then(|name| name.to_str()) == Some(record.intent.filename("binding")?.as_str()),
                "CTP identity binding schema, scope or intent mismatch");
            let venue = record.venue_id()?;
            ensure!(!store.bindings.contains_key(&client) && !store.venue_keys.contains_key(&venue),
                "Duplicate CTP persisted venue binding");
            store.venue_keys.insert(venue, client);
            store.bindings.insert(client, record);
        }
        Ok(store)
    }

    fn empty(directory: &Path, scope: AccountScope, lock: File) -> Self {
        Self { directory: directory.to_owned(), scope, _lock: lock,
            identities: HashMap::new(), native_keys: HashMap::new(),
            bindings: HashMap::new(), venue_keys: HashMap::new(), poisoned: false }
    }

    fn new_key(&self, identity: &NativeOrderIdentity) -> Result<NativeKey> {
        let key = identity.key()?;
        ensure!(!self.identities.contains_key(&identity.client_order_id),
            "CTP ClientOrderId already recorded");
        ensure!(!self.native_keys.contains_key(&key),
            "CTP native order identity already recorded");
        Ok(key)
    }

    /// The existing connection gate is deliberately conservative until a
    /// recovery consumer exists. Nonempty does not mean all orders are unresolved.
    pub(super) fn is_empty_and_healthy(&self) -> bool {
        !self.poisoned && self.identities.is_empty()
    }

    pub(super) fn ensure_healthy(&self) -> Result<()> {
        ensure!(!self.poisoned, "CTP identity store owner is poisoned");
        Ok(())
    }

    pub(super) fn identity(&self, client: ClientOrderId) -> Option<&NativeOrderIdentity> {
        self.identities.get(&client)
    }

    pub(super) fn bound_venue_id(&self, client: ClientOrderId) -> Result<Option<VenueOrderId>> {
        self.bindings.get(&client).map(BindingRecord::venue_id).transpose()
    }

    /// Current broker evidence, original Core facts and stored identity must
    /// agree. No write, Core event, retry or release of command admission.
    fn verify_binding(&self, client: ClientOrderId, coverage: &ExecutionCoverage, cache: &Cache,
        exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<Option<BindingRecord>> {
        ensure!(!self.poisoned, "CTP intent store owner is poisoned");
        coverage.ensure_account(&self.scope.broker_id, &self.scope.investor_id,
            &self.scope.funds_account_id)?;
        let intent = self.identities.get(&client).context("No recorded CTP identity to bind")?;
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
        let order = cache.order(&client).context("Missing CTP Core order")?;
        ensure!(order.venue_order_id().is_none_or(|venue| venue == id),
            "CTP current venue identity differs from Core order");
        let row = coverage.orders.iter().find(|row| row.local == intent.local)
            .context("Missing verified CTP order row")?;
        use nautilus_model::{enums::OrderStatus, orders::Order};
        let native_filled = rust_decimal::Decimal::from(row.traded);
        let core_filled = order.filled_qty().as_decimal();
        ensure!(native_filled >= core_filled, "CTP native filled quantity regresses Core");
        match order.status() {
            OrderStatus::Filled => ensure!(row.state == Some(crate::ctp_api::OrderState::Filled)
                && native_filled == core_filled, "CTP confirmed Filled order conflicts with native terminal facts"),
            OrderStatus::Canceled => ensure!(row.state == Some(crate::ctp_api::OrderState::Canceled)
                && native_filled == core_filled, "CTP confirmed Canceled order conflicts with native terminal facts"),
            _ => {}
        }
        ensure!(cache.client_order_id(&id).is_none_or(|owner| *owner == client)
            && cache.venue_order_id(&client).is_none_or(|venue| *venue == id),
            "CTP identity conflicts with Core venue index");
        if let Some(previous) = self.bindings.get(&client) {
            ensure!(previous.instrument_id == record.instrument_id && previous.system_id == record.system_id, "CTP persisted identity binding conflict");
        }
        ensure!(self.venue_keys.get(&id).is_none_or(|owner| *owner == client),
            "CTP venue identity already bound to another client order");
        coverage.ensure_current()?;
        Ok(Some(record))
    }

    pub(super) fn bind_from_coverage(&mut self, client: ClientOrderId, coverage: &ExecutionCoverage, cache: &Cache, exchanges: &[crate::common::enums::CtpExchange]) -> Result<Option<VenueOrderId>> {
        coverage.ensure_current()?;
        let Some(record) = self.verify_binding(client, coverage, cache, exchanges)? else {
            return Ok(None);
        };
        Ok(Some(self.persist_binding(record)?))
    }

    /// Persist only the verified binding. Same file format and lock as the
    /// query path; never add a parallel identity store or release an intent.
    fn persist_binding(&mut self, record: BindingRecord) -> Result<VenueOrderId> {
        self.ensure_healthy()?;
        let client = record.intent.client_order_id;
        let id = record.venue_id()?;
        ensure!(self.identities.get(&client) == Some(&record.intent),
            "CTP binding has no matching durable intent");
        if let Some(previous) = self.bindings.get(&client) {
            ensure!(previous.venue_id()? == id && previous.system_id == record.system_id
                && previous.instrument_id == record.instrument_id,
                "CTP persisted identity binding conflict");
            return Ok(id);
        }
        ensure!(self.venue_keys.get(&id).is_none_or(|owner| *owner == client),
            "CTP venue identity already bound to another client order");
        self.poisoned = true;
        let pending = self.directory.join(BINDING_PENDING);
        let committed = self.directory.join(record.intent.filename("binding")?);
        ensure!(!exists(&committed)?, "CTP identity binding already exists");
        sync_document(&pending, &record)?;
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.venue_keys.insert(id, client);
        self.bindings.insert(client, record);
        self.poisoned = false;
        Ok(id)
    }

    /// Same-generation order observation and already-validated Core intent.
    /// The full batch consumer must resolve competing facts first. Persist
    /// before emitting Accepted, not after; a failed Core application then
    /// remains an unresolved but attributed native order.
    #[cfg(test)]
    pub(super) fn bind_private_order(&mut self, observation: &InvestorRow<OrderSnapshot>,
        received: UnixNanos, health: &TraderHealth, cache: &Cache,
        exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<VenueOrderId> {
        self.ensure_healthy()?;
        ensure!(health.is_transport_valid(), "CTP private order generation is not valid");
        observation.ensure_scope(&self.scope.broker_id, &self.scope.investor_id,
            &self.scope.funds_account_id)?;
        let row = observation.order();
        ensure!(!row.system_id.is_empty(), "CTP private order has no venue identity");
        let key = (row.trading_day.clone(), row.local.front_id, row.local.session_id,
            row.local.order_ref.parse::<u64>()?);
        let client = *self.native_keys.get(&key).context("Unattributed CTP private order")?;
        let intent = self.identities.get(&client).context("Missing CTP persisted identity")?.clone();
        ensure!(intent.local == row.local && intent.trading_day == row.trading_day,
            "CTP private order local identity spelling conflict");
        let facts = SubmitIntent::from_live_order(cache, client, self.scope.trader_id,
            self.scope.client_id, self.scope.account_id, exchanges)?;
        ensure_order_facts(row, &facts)?;
        ensure!(observation.raw_system_id().is_some_and(|raw| raw.trim() == row.system_id),
            "CTP raw and normalized venue identity disagree");
        let report = super::reconciliation::order_report(row, self.scope.account_id, received, cache)?;
        let venue = report.venue_order_id;
        let order = cache.order(&client).context("Missing CTP Core order")?;
        use nautilus_model::orders::Order;
        ensure!(order.venue_order_id().is_none_or(|id| id == venue)
            && cache.client_order_id(&venue).is_none_or(|owner| *owner == client)
            && cache.venue_order_id(&client).is_none_or(|id| *id == venue),
            "CTP private order venue identity conflict");
        let record = BindingRecord {
            version: VERSION, scope: self.scope.clone(), intent,
            instrument_id: order.instrument_id(), system_id: row.system_id.clone(),
        };
        ensure!(health.is_transport_valid(), "CTP private order generation changed before binding");
        let id = self.persist_binding(record)?;
        // A durable write cannot be undone if the transport changes during
        // fsync. Retain it, block application and recover independently.
        ensure!(health.is_transport_valid(), "CTP private order generation changed during binding");
        Ok(id)
    }

    /// Commit before a future SDK call. Even success is NOT proof of send.
    /// Any write error poisons this owner; pending evidence is preserved.
    pub(super) fn prepare(&mut self, intent: NativeOrderIdentity, facts: &SubmitIntent) -> Result<()> {
        ensure!(!self.poisoned, "CTP identity store owner is poisoned");
        let key = self.new_key(&intent)?;
        facts.validate()?;
        ensure!(facts.trader_id == self.scope.trader_id && facts.client_order_id == intent.client_order_id,
            "CTP native identity and command disagree");
        self.poisoned = true;
        let record = Record { version: VERSION, scope: self.scope.clone(), intent };
        let pending = self.directory.join(PENDING);
        let committed = self.directory.join(record.intent.filename("intent")?);
        ensure!(!exists(&committed)?, "CTP committed intent already exists");
        sync_document(&pending, &record)?;
        // Single cooperative owner holds the lock throughout. No overwrite
        // of an existing record, no automatic cleanup on an uncertain error.
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.native_keys.insert(key, record.intent.client_order_id);
        self.identities.insert(record.intent.client_order_id, record.intent);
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
            let mut row = coverage(system).orders.remove(0);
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
}
