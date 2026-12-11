//! Historical offline identity fixture. Not compiled into production.
//! Retained temporarily to preserve existing native command failure and no-resend evidence.
//! Replace with standard ExecutionClient integration tests before removing.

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
use super::reconciliation::{resolve_instrument, nautilus_side, order_id};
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
pub(super) fn ensure_order_facts(row: &OrderSnapshot, facts: &SubmitIntent, cache: &Cache) -> Result<()> {

    ensure!(
        resolve_instrument(cache, &row.instrument, &row.exchange)? == facts.instrument_id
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
fn match_system_id<'a>(intent: &NativeOrderIdentity, facts: &SubmitIntent, coverage: &'a ExecutionCoverage, cache: &Cache,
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
        ensure_order_facts(row, facts, cache)?;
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
                let other_id = order_id(resolve_instrument(cache, &other.instrument, &other.exchange)?,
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
        let Some(system_id) = match_system_id(intent, &facts, coverage, cache)? else {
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

    pub(super) fn bind_observed_order(
        &mut self,
        facts: &SubmitIntent,
        row: &OrderSnapshot,
        cache: &Cache,
    ) -> Result<VenueOrderId> {
        ensure_order_facts(row, facts, cache)?;
        let intent = self.identities.get(&facts.client_order_id).context("Missing CTP native identity")?.clone();
        ensure!(intent.trading_day == row.trading_day && intent.local == row.local,
            "CTP private order conflicts with the durable identity");
        self.persist_binding(BindingRecord {
            version: VERSION,
            scope: self.scope.clone(),
            intent,
            instrument_id: facts.instrument_id,
            system_id: row.system_id.clone(),
        })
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
        ensure_order_facts(row, &facts, cache)?;
        ensure!(observation.raw_system_id().is_some_and(|raw| raw.trim() == row.system_id),
            "CTP raw and normalized venue identity disagree");
        let instrument = super::reconciliation::contract(cache, facts.instrument_id)?;
        let report = super::reconciliation::order_report(row, self.scope.account_id, received, instrument)?;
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
mod tests;
