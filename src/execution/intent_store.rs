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
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, TraderId, VenueOrderId};
use serde::{Deserialize, Serialize};

use super::intent::SubmitIntent;
use super::reconciliation::{instrument_id, nautilus_side, order_id};
use crate::ctp_api::{ExecutionCoverage, InvestorRow, LocalOrderIdentity, OrderSnapshot, TraderHealth};

// V1 stored full intent, V2 stored one identity. Never reinterpret either.
const VERSION: u32 = 3;
const SCOPE: &str = "scope.json";
const LOCK: &str = "owner.lock";
const PENDING: &str = "intent.pending";
const BINDING_PENDING: &str = "binding.pending";
const HISTORY_PENDING: &str = "history.pending";
const HISTORY_VERSION: u32 = 1;
const FEE_PENDING: &str = "fee.pending";
const FEE_VERSION: u32 = 1;

type FeeKey = (InstrumentId, String, String);

fn fee_key(fee: &crate::config::CtpSettledTradeFee) -> FeeKey {
    (fee.instrument_id, fee.trading_day.clone(), fee.trade_id.clone())
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeeRecord {
    version: u32,
    scope: AccountScope,
    source: String,
    fee: crate::config::CtpSettledTradeFee,
}

impl FeeRecord {
    fn filename(&self) -> Result<String> {
        use nautilus_model::{identifiers::{TradeId, Venue}, types::{Currency, Money}};
        use rust_decimal::Decimal;
        let fee = &self.fee;
        let _ = history_filename(&fee.trading_day)?;
        ensure!(self.version == FEE_VERSION && !self.source.trim().is_empty()
            && self.source.len() <= 256 && !self.source.chars().any(char::is_control)
            && fee.instrument_id.venue == Venue::from("SHFE")
            && fee.quantity > 0 && fee.quantity <= i32::MAX as u32 && fee.price > Decimal::ZERO
            && fee.commission_cny >= Decimal::ZERO
            && !fee.trade_id.is_empty()
            && fee.trade_id.bytes().all(|b| b.is_ascii_graphic() && b != b':'),
            "Invalid CTP settled fee evidence");
        let _ = order_id(fee.instrument_id, &fee.trading_day, &fee.order_system_id)?;
        let id = TradeId::new_checked(format!("{}:{}:{}", fee.instrument_id, fee.trading_day, fee.trade_id))?;
        let _ = Money::from_decimal_exact(fee.commission_cny, Currency::CNY())?;
        // Encode the exact native identity, never put untrusted symbols or
        // IDs directly into filesystem paths.
        ensure!(id.as_str().len() <= 120, "CTP fee identity exceeds private file key bounds");
        let encoded: String = id.as_str().bytes().map(|b| format!("{b:02x}")).collect();
        Ok(format!("fee.{encoded}.json"))
    }
}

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

/// Explicitly imported settled report, not a second runtime inventory.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryRecord {
    version: u32,
    scope: AccountScope,
    for_trading_day: String,
    report: nautilus_model::reports::ExecutionMassStatus,
}

fn history_filename(day: &str) -> Result<String> {
    ensure!(day.len() == 8 && day.bytes().all(|b| b.is_ascii_digit())
        && Date::strptime("%Y%m%d", day).is_ok(), "Invalid CTP settled history trading day");
    Ok(format!("history.{day}.json"))
}

impl BindingRecord {
    fn venue_id(&self) -> Result<VenueOrderId> {
        order_id(self.instrument_id, &self.intent.trading_day, &self.system_id)
    }
}

/// Both live and query paths validate the same original order attributes.
fn ensure_order_facts(row: &OrderSnapshot, facts: &SubmitIntent) -> Result<()> {
    ensure_order_facts_with_offset(row, facts, row.offset)
}

fn ensure_order_facts_with_offset(row: &OrderSnapshot, facts: &SubmitIntent,
    offset: Option<crate::ctp_api::Offset>) -> Result<()> {
    ensure!(
        instrument_id(&row.instrument, &row.exchange)? == facts.instrument_id
            && row.side.map(nautilus_side) == Some(facts.side)
            && offset == Some(facts.offset)
            && row.is_speculative_limit_day
            && row.quantity == facts.quantity
            && row.price == Some(facts.limit_price.as_decimal()),
        "CTP order facts conflict with persisted intent"
    );
    Ok(())
}

/// Correlation only: no conclusion about order lifecycle, fills or funds.
fn match_system_id<'a>(intent: &NativeOrderIdentity, facts: &SubmitIntent, coverage: &'a ExecutionCoverage,
    allow_settled_close_resolution: bool,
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
        if row.offset == Some(crate::ctp_api::Offset::Close) && allow_settled_close_resolution {
            let offset = super::reconciliation::resolve_terminal_close_yesterday(coverage, row)?;
            ensure_order_facts_with_offset(row, facts, Some(offset))?;
        } else {
            ensure_order_facts(row, facts)?;
        }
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

/// One proposed Core event, or a reason why none can yet be produced.
/// A proposal is not an application receipt; re-read Core before the next
/// step. No persistent order state machine is kept by the adapter.
pub(super) enum OrderProjection {
    Event(nautilus_model::events::OrderEventAny),
    AwaitingIdentity,
    AwaitingTrades,
    AwaitingFees,
    AwaitingCommand,
    Unchanged,
}

pub(super) struct IntentStore {
    directory: PathBuf,
    scope: AccountScope,
    _lock: File,
    identities: HashMap<ClientOrderId, NativeOrderIdentity>,
    native_keys: HashMap<NativeKey, ClientOrderId>,
    bindings: HashMap<ClientOrderId, BindingRecord>,
    venue_keys: HashMap<VenueOrderId, ClientOrderId>,
    fees: HashMap<FeeKey, FeeRecord>,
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
        ensure!(!exists(&directory.join(HISTORY_PENDING))?, "Interrupted CTP settled history write requires recovery");
        ensure!(!exists(&directory.join(FEE_PENDING))?, "Interrupted CTP settled fee write requires recovery");
        let mut store = Self::empty(directory, scope, lock);
        let mut binding_paths = Vec::new();
        let mut has_history = false;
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
            } else if filename.starts_with("fee.") && filename.ends_with(".json") {
                let record: FeeRecord = serde_json::from_slice(&fs::read(&path)?)?;
                ensure!(record.scope == store.scope && record.filename()? == filename,
                    "CTP settled fee schema, scope or filename mismatch");
                ensure!(store.fees.insert(fee_key(&record.fee), record).is_none(),
                    "Duplicate committed CTP settled fee");
            } else if let Some(day) = filename.strip_prefix("history.").and_then(|name| name.strip_suffix(".json")) {
                // Validate naming and private-file requirements at open.
                // Read only the exact day requested by the native login.
                ensure!(history_filename(day)? == filename, "Invalid CTP settled history filename");
                has_history = true;
            } else {
                anyhow::bail!("Unexpected CTP identity store entry");
            }
        }
        ensure!(!has_history || !store.identities.is_empty(),
            "CTP settled archive without retained identities requires recovery");
        {
            let days: std::collections::HashSet<_> = store.identities.values()
                .map(|identity| identity.trading_day.as_str()).collect();
            ensure!(store.fees.values().all(|record| days.contains(record.fee.trading_day.as_str())),
                "CTP settled fee without retained trading day identities requires recovery");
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
            bindings: HashMap::new(), venue_keys: HashMap::new(), fees: HashMap::new(), poisoned: false }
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
        exchanges: &[crate::common::enums::CtpExchange], allow_settled_close_resolution: bool,
    ) -> Result<Option<BindingRecord>> {
        ensure!(!self.poisoned, "CTP intent store owner is poisoned");
        coverage.ensure_account(&self.scope.broker_id, &self.scope.investor_id,
            &self.scope.funds_account_id)?;
        let intent = self.identities.get(&client).context("No recorded CTP identity to bind")?;
        let facts = SubmitIntent::from_recovered_order(cache, intent.client_order_id,
            self.scope.trader_id, self.scope.client_id, self.scope.account_id, exchanges)?;
        let Some(system_id) = match_system_id(intent, &facts, coverage, allow_settled_close_resolution)? else {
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

    /// Candidate synchronous projection on the Core thread. The caller
    /// must prove the observation belongs to this Trader generation and
    /// resolve conflicts among retained observations before dispatch.
    /// Current account coverage need not be fresh merely to interpret an
    /// actual private observation. This does not authorize a new command.
    pub(super) fn project_private_order(
        &self, observation: &InvestorRow<OrderSnapshot>, received: UnixNanos,
        health: &TraderHealth, cache: &Cache, exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<OrderProjection> {
        use nautilus_model::{
            enums::OrderStatus, events::{OrderAccepted, OrderCanceled, OrderRejected, OrderEventAny}, orders::Order,
        };
        use rust_decimal::Decimal;
        self.ensure_healthy()?;
        ensure!(health.is_transport_valid(), "CTP private order generation is not valid");
        observation.ensure_scope(&self.scope.broker_id, &self.scope.investor_id,
            &self.scope.funds_account_id)?;
        let row = observation.order();
        let key = (row.trading_day.clone(), row.local.front_id, row.local.session_id,
            row.local.order_ref.parse::<u64>().context("Invalid CTP private OrderRef")?);
        let client = *self.native_keys.get(&key).context("Unattributed CTP private order")?;
        let identity = self.identities.get(&client).context("Missing CTP persisted identity")?;
        ensure!(identity.local == row.local && identity.trading_day == row.trading_day,
            "CTP private order local identity spelling conflict");
        let facts = SubmitIntent::from_live_order(cache, client, self.scope.trader_id,
            self.scope.client_id, self.scope.account_id, exchanges)?;
        ensure_order_facts(row, &facts)?;
        let order = cache.order(&client).context("Missing CTP Core order")?;
        let core_status = order.status();
        // Explicit insert-rejected + canceled, without venue identity or
        // fills, is the narrow native terminal shape supported here. A mere
        // error response or negative SDK return is not this observation.
        let insert_rejected = row.order_status == b'5' as i8 && row.order_submit_status == b'4' as i8;
        let result = if row.system_id.is_empty() {
            ensure!(matches!(core_status, OrderStatus::Submitted | OrderStatus::Rejected)
                && self.bound_venue_id(client)?.is_none()
                && observation.raw_system_id().is_some_and(|raw| raw.trim().is_empty())
                && order.filled_qty().as_decimal() == Decimal::ZERO && row.traded == 0,
                "CTP private order without venue identity conflicts with Core");
            if insert_rejected {
                ensure!(row.remaining == 0 || row.remaining == row.quantity,
                    "CTP rejected order has inconsistent remaining quantity");
                if core_status == OrderStatus::Rejected {
                    OrderProjection::Unchanged
                } else {
                    // Rejection time is the actual local observation time,
                    // not an invented exchange acceptance/cancel timestamp.
                    OrderProjection::Event(OrderEventAny::Rejected(OrderRejected::new(
                        facts.trader_id, facts.strategy_id, facts.instrument_id, client,
                        self.scope.account_id, "CTP native insert rejected".into(), UUID4::new(),
                        received, received, false, false,
                    )))
                }
            } else {
                ensure!(core_status == OrderStatus::Submitted, "CTP rejected order conflicts with new native observation");
                OrderProjection::AwaitingIdentity
            }
        } else {
            ensure!(core_status != OrderStatus::Rejected && !insert_rejected,
                "CTP rejected order conflicts with exchange identity");
            let raw = observation.raw_system_id().context("Missing original CTP OrderSysID")?;
            ensure!(raw.trim() == row.system_id, "CTP raw and normalized venue identity disagree");
            // Reuse status/quantity/price/time validation; never dispatch
            // this recovery report or its aggregate position ID.
            let report = super::reconciliation::order_report(row, self.scope.account_id, received, cache)?;
            let venue = report.venue_order_id;
            ensure!(self.bound_venue_id(client)?.is_none_or(|id| id == venue)
                && self.venue_keys.get(&venue).is_none_or(|owner| *owner == client)
                && order.venue_order_id().is_none_or(|id| id == venue)
                && cache.client_order_id(&venue).is_none_or(|owner| *owner == client)
                && cache.venue_order_id(&client).is_none_or(|id| *id == venue),
                "CTP private order venue identity conflict");
            let native_filled = report.filled_qty.as_decimal();
            let core_filled = order.filled_qty().as_decimal();
            ensure!(native_filled >= core_filled, "CTP private order cumulative quantity regresses Core");
            if matches!(core_status, OrderStatus::Filled | OrderStatus::Canceled) {
                ensure!(report.order_status == core_status && native_filled == core_filled,
                    "CTP private order conflicts with Core terminal facts");
                OrderProjection::Unchanged
            } else if core_status == OrderStatus::Submitted {
                // One event at a time: establish venue identity before
                // downstream authoritative trades or a cancellation.
                OrderProjection::Event(OrderEventAny::Accepted(OrderAccepted::new(
                    facts.trader_id, facts.strategy_id, facts.instrument_id, client, venue,
                    self.scope.account_id, UUID4::new(), report.ts_accepted, received, false,
                )))
            } else if native_filled > core_filled {
                // Cumulative volume is a cross-check, never an execution.
                OrderProjection::AwaitingTrades
            } else if report.order_status == OrderStatus::Canceled {
                OrderProjection::Event(OrderEventAny::Canceled(OrderCanceled::new(
                    facts.trader_id, facts.strategy_id, facts.instrument_id, client,
                    UUID4::new(), report.ts_last, received, false, Some(venue),
                    Some(self.scope.account_id), None,
                )))
            } else {
                ensure!(report.order_status != OrderStatus::Filled,
                    "CTP filled order lacks matching Core terminal execution");
                // Do not emit another Accepted: Core would regress
                // PartiallyFilled/PendingCancel on an acceptance replay.
                OrderProjection::Unchanged
            }
        };
        ensure!(health.is_transport_valid(), "CTP private order generation changed during projection");
        Ok(result)
    }

    /// Resolve attributed private trades. All observed economics must agree
    /// with the latest native cumulative quantity and authoritative fees.
    /// An executed close is not a new command: prove the logical target,
    /// never infer physical availability or refresh account evidence.
    /// Core histories are the deduplication source, not a new OMS.
    pub(super) fn project_private_trades(
        &self, batch: &crate::ctp_api::PrivateBatch, observation: &InvestorRow<OrderSnapshot>,
        received: UnixNanos, cache: &Cache, fees: &[crate::config::CtpSettledTradeFee],
        order_projection: OrderProjection,
    ) -> Result<OrderProjection> {
        use nautilus_model::{
            enums::{LiquiditySide, OmsType, OrderStatus, OrderType},
            events::{OrderEventAny, OrderFilled},
            orders::Order, types::Currency,
        };
        use rust_decimal::{Decimal, prelude::ToPrimitive};
        use super::reconciliation::{order_report, trade_economics};

        let row = observation.order();
        let mut trades = HashMap::new();
        let mut ordered = Vec::new();
        for index in 0..batch.len() {
            let Some((at, fact)) = batch.trade_at(index) else { continue };
            let trade = fact.trade();
            if let Some(previous) = trades.insert(trade.trade_id.as_str(), fact) {
                ensure!(previous == fact, "CTP private trade identity has conflicting observations");
            } else {
                ordered.push((at, fact));
            }
        }
        if ordered.is_empty() {
            return Ok(order_projection);
        }
        // The surrounding order_trade_progression and project_private_order
        // checks established the exact native identities and scope.
        let offset = row.offset.context("Missing CTP private trade offset")?;
        ensure!(matches!(offset, crate::ctp_api::Offset::Open | crate::ctp_api::Offset::CloseToday
            | crate::ctp_api::Offset::CloseYesterday), "Unsupported CTP private trade offset");
        let key = (row.trading_day.clone(), row.local.front_id, row.local.session_id,
            row.local.order_ref.parse::<u64>()?);
        let client = *self.native_keys.get(&key).context("Unattributed CTP private trade")?;
        let order = cache.order(&client).context("Missing CTP Core trade order")?;
        ensure!(cache.resolve_oms_type_with_fallback(order.strategy_id(), || OmsType::Hedging)
            == OmsType::Hedging, "CTP live fills require hedging OMS");
        let mut report = order_report(row, self.scope.account_id, received, cache)?;
        report.client_order_id = Some(client);

        let mut seen = HashMap::new();
        let mut recorded = Decimal::ZERO;
        for event in order.events() {
            match event {
                OrderEventAny::Filled(fill) => {
                    ensure!(seen.insert(fill.trade_id, fill).is_none(),
                        "Duplicate trade in CTP Core order history");
                    recorded = recorded.checked_add(fill.last_qty.as_decimal()).context("CTP fill sum overflow")?;
                    super::application::verify_fill_history(cache, fill)?;
                }
                OrderEventAny::FillVoided(_) => anyhow::bail!("CTP fill corrections require recovery"),
                _ => {}
            }
        }
        ensure!(recorded == order.filled_qty().as_decimal(), "CTP Core fill accounting mismatch");

        let mut fills = Vec::new();
        let mut candidate_ids = std::collections::HashSet::new();
        let mut missing_fee = false;
        for (at, fact) in ordered {
            let trade = fact.trade();
            let fill = trade_economics(trade, row, &report, cache, at)?;
            ensure!(candidate_ids.insert(fill.trade_id), "CTP private trade ID alias conflict");
            let mut matching = fees.iter().filter(|fee| fee.instrument_id == report.instrument_id
                && fee.trading_day == trade.trading_day && fee.trade_id == trade.trade_id);
            let commission = matching.next().map(|fee| fill.settled_commission(trade, fee)).transpose()?;
            ensure!(matching.next().is_none(), "Duplicate CTP settlement trade fee");
            missing_fee |= commission.is_none();
            if let Some(previous) = seen.get(&fill.trade_id) {
                ensure!(fill.matches_applied(previous, client)
                    && previous.strategy_id == order.strategy_id() && previous.trader_id == order.trader_id(),
                    "CTP private trade conflicts with applied Core fill");
                if let Some(commission) = commission {
                    ensure!(previous.commission == Some(commission),
                        "CTP settled fee differs from applied Core fill; authoritative correction required");
                }
            } else {
                fills.push((fill, commission));
            }
        }
        // A trade ID may not be attributed to another Core order in this
        // account/instrument. Scan once, never maintain a duplicate OMS index.
        for other in cache.orders_refs(None, Some(&report.instrument_id), None, Some(&self.scope.account_id), None) {
            if other.client_order_id() != client {
                ensure!(!other.events().iter().any(|event| matches!(event,
                    OrderEventAny::Filled(fill) if candidate_ids.contains(&fill.trade_id))),
                    "CTP trade identity belongs to another Core order");
            }
        }
        let total = fills.iter().try_fold(recorded, |sum, (fill, _)|
            sum.checked_add(fill.last_qty.as_decimal()).context("CTP fill sum overflow"))?;
        ensure!(total <= order.quantity().as_decimal(), "CTP private trades exceed original order quantity");
        if total != report.filled_qty.as_decimal() {
            // Trade and order callbacks can arrive in either order. Neither
            // is overwritten or converted into a fabricated economic fill.
            return Ok(OrderProjection::AwaitingTrades);
        }
        if !fills.is_empty() && offset != crate::ctp_api::Offset::Open {
            let mut intent = SubmitIntent::from_live_order(cache, client, self.scope.trader_id,
                self.scope.client_id, self.scope.account_id, &[crate::common::enums::CtpExchange::Shfe])?;
            // Check ALL unapplied fills before emitting the first one, not
            // the original order quantity or already applied fills.
            intent.quantity = (total - recorded).to_i32().context("Invalid CTP unapplied close quantity")?;
            super::virtual_positions::verify_close_target(cache, &intent, self.scope.account_id,
                self.scope.client_id)?;
        }
        // Missing fees do not waive validation of any economic fact,
        // duplicate identity, complete quantity or logical close target.
        if missing_fee {
            return Ok(OrderProjection::AwaitingFees);
        }
        if fills.is_empty() || order.status() == OrderStatus::Submitted {
            // A duplicate terminal close can target an already closed
            // position. Its exact applied history was checked above.
            return Ok(order_projection);
        }
        // The pinned Nautilus FSM preserves PendingCancel across partial
        // fills and makes a full fill terminal, clearing pending commands.
        // An authoritative trade is independent of cancellation success.
        ensure!(matches!(order.status(), OrderStatus::Accepted | OrderStatus::PartiallyFilled | OrderStatus::PendingCancel)
            && order.venue_order_id() == Some(report.venue_order_id),
            "CTP private fill conflicts with Core lifecycle");
        fills.sort_by_key(|(fill, _)| (fill.ts_event, fill.trade_id));
        let (fill, commission) = &fills[0];
        let commission = commission.context("Missing authoritative CTP commission")?;
        Ok(OrderProjection::Event(OrderEventAny::Filled(OrderFilled::new(
            order.trader_id(), order.strategy_id(), fill.instrument_id, client,
            fill.venue_order_id, fill.account_id, fill.trade_id, fill.order_side,
            OrderType::Limit, fill.last_qty, fill.last_px, Currency::CNY(),
            LiquiditySide::NoLiquiditySide, UUID4::new(), fill.ts_event, fill.ts_init, false,
            cache.position_id(&client).copied(), Some(commission), None,
        ))))
    }

    /// Every retained record must match the current broker batch or a
    /// verified prior-day terminal history. No purged Core order, unresolved
    /// prior-day submission, or synthesized rollover position is admitted.
    #[cfg(test)]
    pub(super) fn verified_orders(&self, coverage: &ExecutionCoverage, cache: &Cache,
        client: ClientId, account: AccountId, exchanges: &[crate::common::enums::CtpExchange])
        -> Result<HashMap<VenueOrderId, ClientOrderId>> {
        self.verified_orders_with_history(coverage, cache, client, account, exchanges, None, None)
    }

    // All normal recovery callers use None. The controlled pre-send caller
    // must independently establish the one exact newly persisted intent.
    pub(super) fn verified_orders_with_history(&self, coverage: &ExecutionCoverage, cache: &Cache,
        client: ClientId, account: AccountId, exchanges: &[crate::common::enums::CtpExchange],
        history: Option<&nautilus_model::reports::ExecutionMassStatus>, prepared: Option<ClientOrderId>,
    ) -> Result<HashMap<VenueOrderId, ClientOrderId>> {
        ensure!(!self.poisoned && self.scope.client_id == client && self.scope.account_id == account,
            "CTP identity recovery scope or owner mismatch");
        coverage.ensure_account(&self.scope.broker_id, &self.scope.investor_id, &self.scope.funds_account_id)?;
        let day = Date::strptime("%Y%m%d", &coverage.login_trading_day)?;
        let historical_orders = history.map(|report| {
            ensure!(report.client_id == client && report.account_id == account
                && report.venue == nautilus_model::identifiers::Venue::from("CTP"),
                "CTP historical identity recovery scope mismatch");
            Ok::<_, anyhow::Error>(report.order_reports())
        }).transpose()?;
        let mut matches = HashMap::with_capacity(self.identities.len());
        for id in self.identities.keys().copied().filter(|id| Some(*id) != prepared) {
            let identity = self.identities.get(&id).context("Missing CTP recorded identity")?;
            let identity_day = Date::strptime("%Y%m%d", &identity.trading_day)?;
            let venue = if identity_day == day {
                self.verify_binding(id, coverage, cache, exchanges, history.is_some())?
                    .context("CTP recorded submission has no current verified venue identity")?.venue_id()?
            } else {
                ensure!(identity_day < day, "CTP recorded submission is from a future trading day");
                let rows = historical_orders.as_ref().context("CTP prior-day intent lacks complete settled order history")?;
                self.verify_prior_order(cache, identity, exchanges, |venue| rows.get(venue))?
            };
            ensure!(matches.insert(venue, id).is_none(), "CTP duplicate recovered venue identity");
        }
        coverage.ensure_current()?;
        Ok(matches)
    }

    fn verify_prior_order<'a>(&self, cache: &Cache, identity: &NativeOrderIdentity,
        exchanges: &[crate::common::enums::CtpExchange],
        find: impl FnOnce(&VenueOrderId) -> Option<&'a nautilus_model::reports::OrderStatusReport>,
    ) -> Result<VenueOrderId> {
        use nautilus_model::{enums::{OrderStatus, OrderType, TimeInForce}, orders::Order};
        let id = identity.client_order_id;
        let client = self.scope.client_id;
        let account = self.scope.account_id;
        let binding = self.bindings.get(&id).context("CTP prior-day intent lacks durable venue binding")?;
        let venue = binding.venue_id()?;
        let historical = find(&venue)
            .context("CTP prior-day intent lacks complete settled order history")?;
        let facts = SubmitIntent::from_recovered_order(cache, id, self.scope.trader_id, client, account, exchanges)?;
        let order = cache.order(&id).context("Missing prior-day CTP Core order")?;
        ensure!(binding.intent == *identity && binding.instrument_id == facts.instrument_id
            && self.venue_keys.get(&venue) == Some(&id)
            && historical.venue_order_id == venue && historical.account_id == account
            && historical.client_order_id.is_none_or(|owner| owner == id)
            && historical.instrument_id == facts.instrument_id && historical.order_side == Some(facts.side)
            && historical.order_type == OrderType::Limit && historical.time_in_force == TimeInForce::Day
            && historical.reduce_only == (facts.offset != crate::ctp_api::Offset::Open)
            && historical.quantity == order.quantity() && historical.price == Some(facts.limit_price)
            && matches!(historical.order_status, OrderStatus::Filled | OrderStatus::Canceled)
            && order.status() == historical.order_status && order.filled_qty() == historical.filled_qty
            && order.venue_order_id() == Some(venue),
            "CTP prior-day terminal identity or Core order conflicts with settled history");
        Ok(venue)
    }

    /// Called only after the full query and actual Core state have been
    /// independently verified. Persist original identities, never a new
    /// venue or logical position. A normalized close is allowed only when
    /// that same verified report already resolved it.
    #[cfg(test)]
    pub(super) fn persist_archive_bindings(&mut self, coverage: &ExecutionCoverage, cache: &Cache,
        exchanges: &[crate::common::enums::CtpExchange],
        physical: &nautilus_model::reports::ExecutionMassStatus,
    ) -> Result<()> {
        coverage.ensure_admission()?;
        let current: Vec<_> = self.identities.values()
            .filter(|identity| identity.trading_day == coverage.login_trading_day)
            .map(|identity| identity.client_order_id).collect();
        let orders = physical.order_reports();
        for id in current {
            coverage.ensure_current()?;
            let record = self.verify_binding(id, coverage, cache, exchanges, true)?
                .context("CTP archive candidate lacks verified current-day binding")?;
            let venue = record.venue_id()?;
            ensure!(orders.get(&venue).is_some_and(|row| row.client_order_id == Some(id)),
                "CTP archive binding is absent from the verified report");
            self.persist_binding(record)?;
        }
        coverage.ensure_current()
    }

    /// At explicit import the Core must still contain the complete terminal
    /// state represented by the archive. No newer intent may be ignored.
    pub(super) fn verify_archive_identities(&self, cache: &Cache,
        history: &crate::config::CtpSettledExecutionHistory,
        exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<()> {
        self.ensure_healthy()?;
        let _ = history_filename(&history.for_trading_day)?;
        let day = Date::strptime("%Y%m%d", &history.for_trading_day)?;
        let report = &history.report;
        ensure!(report.client_id == self.scope.client_id && report.account_id == self.scope.account_id
            && report.venue == nautilus_model::identifiers::Venue::from("CTP"),
            "CTP settled archive scope mismatch");
        let orders = report.order_reports();
        ensure!(orders.len() == self.identities.len(), "CTP settled archive identity set incomplete");
        for identity in self.identities.values() {
            ensure!(Date::strptime("%Y%m%d", &identity.trading_day)? < day,
                "CTP settled archive overlaps a newer or unresolved trading day");
            let venue = self.verify_prior_order(cache, identity, exchanges, |venue| orders.get(venue))?;
            ensure!(orders[&venue].client_order_id == Some(identity.client_order_id),
                "CTP settled archive must contain exact Core owner");
        }
        for (venue, fills) in report.fill_reports() {
            let owner = orders.get(&venue).context("CTP settled fill lacks order")?.client_order_id;
            ensure!(owner.is_some() && fills.iter().all(|fill| fill.client_order_id == owner),
                "CTP settled archive fill ownership mismatch");
        }
        Ok(())
    }

    /// Import an externally verified fee, not a rate-derived estimate.
    /// The source reference is provenance, not authentication of a broker.
    /// Consumption independently matches the complete native trade.
    pub(super) fn import_settled_fee(&mut self, fee: &crate::config::CtpSettledTradeFee,
        source: &str, configured: &[crate::config::CtpSettledTradeFee],
    ) -> Result<()> {
        self.ensure_healthy()?;
        ensure!(self.identities.values().any(|identity| identity.trading_day == fee.trading_day),
            "CTP settled fee has no retained trading day identity");
        let record = FeeRecord { version: FEE_VERSION, scope: self.scope.clone(),
            source: source.to_owned(), fee: fee.clone() };
        let filename = record.filename()?;
        let key = fee_key(fee);
        let mut matching = configured.iter().filter(|row| fee_key(row) == key);
        if let Some(row) = matching.next() {
            ensure!(row == fee && matching.next().is_none(), "CTP configured settled fee conflicts with import");
        }
        if let Some(previous) = self.fees.get(&key) {
            ensure!(previous.fee == *fee, "CTP immutable settled fee differs");
            return Ok(());
        }
        let pending = self.directory.join(FEE_PENDING);
        let committed = self.directory.join(filename);
        self.poisoned = true;
        sync_document(&pending, &record)?;
        let written: FeeRecord = serde_json::from_slice(&fs::read(&pending)?)?;
        ensure!(written == record, "CTP settled fee serialization changed verified evidence");
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.fees.insert(key, record);
        self.poisoned = false;
        Ok(())
    }

    /// Use exact-day fee evidence, preserving compatibility with legacy
    /// configured rows. Equal cross-source duplicates collapse; conflicting
    /// rows fail closed, never choose the most recent value.
    pub(super) fn settled_fees(&self, day: &str, configured: &[crate::config::CtpSettledTradeFee])
        -> Result<Vec<crate::config::CtpSettledTradeFee>> {
        self.ensure_healthy()?;
        let _ = history_filename(day)?;
        let mut rows = HashMap::new();
        for fee in configured.iter().filter(|fee| fee.trading_day == day) {
            ensure!(rows.insert(fee_key(fee), fee).is_none(), "Duplicate configured CTP settled fee");
        }
        for (key, record) in self.fees.iter().filter(|(_, record)| record.fee.trading_day == day) {
            if let Some(previous) = rows.insert(key.clone(), &record.fee) {
                ensure!(*previous == record.fee, "CTP configured and committed settled fees conflict");
            }
        }
        Ok(rows.into_values().cloned().collect())
    }

    /// Every committed fee in a complete report's day scope must match
    /// exactly one original execution. No correction or second ledger.
    pub(super) fn verify_report_fees(&self, report: &nautilus_model::reports::ExecutionMassStatus,
        through_day: &str, include_day: bool,
    ) -> Result<()> {
        use nautilus_model::{identifiers::TradeId, types::{Currency, Money}};
        self.ensure_healthy()?;
        let day = Date::strptime("%Y%m%d", through_day)?;
        let fills = report.fill_reports();
        for record in self.fees.values() {
            let fee = &record.fee;
            let fee_day = Date::strptime("%Y%m%d", &fee.trading_day)?;
            if fee_day > day || (!include_day && fee_day == day) { continue; }
            let venue = order_id(fee.instrument_id, &fee.trading_day, &fee.order_system_id)?;
            let id = TradeId::new_checked(format!("{}:{}:{}", fee.instrument_id, fee.trading_day, fee.trade_id))?;
            let mut matched = fills.get(&venue).into_iter().flatten().filter(|fill| fill.trade_id == id);
            let fill = matched.next().context("CTP complete report omitted committed fee trade")?;
            ensure!(matched.next().is_none() && fill.instrument_id == fee.instrument_id
                && fill.account_id == self.scope.account_id && fill.venue_order_id == venue
                && fill.last_qty.as_decimal() == rust_decimal::Decimal::from(fee.quantity)
                && fill.last_px.as_decimal() == fee.price
                && fill.commission == Money::from_decimal_exact(fee.commission_cny, Currency::CNY())?,
                "CTP committed fee conflicts with complete report");
        }
        Ok(())
    }

    /// Explicitly supplied settled evidence. The caller is responsible for
    /// proving day-finality from the broker; a terminal query cut alone
    /// cannot prove that. The existing account lock protects this import.
    pub(super) fn import_settled_history(&mut self, cache: &Cache,
        history: &crate::config::CtpSettledExecutionHistory,
        exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<()> {
        ensure!(!self.identities.is_empty(), "CTP empty identity store does not require settled history");
        super::reconciliation::virtual_recovery::verify_archive(cache, self, history, exchanges)?;
        let filename = history_filename(&history.for_trading_day)?;
        if let Some(previous) = self.load_settled_history(&history.for_trading_day)? {
            ensure!(previous.report == history.report, "CTP immutable settled archive differs");
            return Ok(());
        }
        let pending = self.directory.join(HISTORY_PENDING);
        let committed = self.directory.join(filename);
        self.poisoned = true;
        sync_document(&pending, &HistoryRecord {
            version: HISTORY_VERSION, scope: self.scope.clone(),
            for_trading_day: history.for_trading_day.clone(), report: history.report.clone(),
        })?;
        // Validate lossless persistence before publishing the immutable name.
        // Any serialization/IO failure leaves the account owner poisoned.
        let written: HistoryRecord = serde_json::from_slice(&fs::read(&pending)?)?;
        ensure!(written.version == HISTORY_VERSION && written.scope == self.scope
            && written.for_trading_day == history.for_trading_day && written.report == history.report,
            "CTP settled archive serialization changed verified evidence");
        fs::hard_link(&pending, &committed)?;
        fs::remove_file(&pending)?;
        File::open(&self.directory)?.sync_all()?;
        self.poisoned = false;
        Ok(())
    }

    pub(super) fn load_settled_history(&self, day: &str) -> Result<Option<crate::config::CtpSettledExecutionHistory>> {
        self.ensure_healthy()?;
        let path = self.directory.join(history_filename(day)?);
        if !exists(&path)? { return Ok(None); }
        private_file(&path)?;
        let record: HistoryRecord = serde_json::from_slice(&fs::read(&path)?)
            .context("Invalid CTP committed settled archive")?;
        ensure!(record.version == HISTORY_VERSION && record.scope == self.scope
            && record.for_trading_day == day
            && record.report.account_id == self.scope.account_id && record.report.client_id == self.scope.client_id
            && record.report.venue == nautilus_model::identifiers::Venue::from("CTP"),
            "CTP settled archive schema, scope or day mismatch");
        Ok(Some(crate::config::CtpSettledExecutionHistory {
            for_trading_day: record.for_trading_day, report: record.report,
        }))
    }

    /// Optional durable binding candidate; the report path itself requires
    /// fresh proof and does not require a second disk write.
    pub(super) fn bind_from_coverage(&mut self, client: ClientOrderId, coverage: &ExecutionCoverage, cache: &Cache, exchanges: &[crate::common::enums::CtpExchange]) -> Result<Option<VenueOrderId>> {
        coverage.ensure_admission()?;
        let Some(record) = self.verify_binding(client, coverage, cache, exchanges, false)? else {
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
    pub(super) fn bind_private_order(&mut self, observation: &InvestorRow<OrderSnapshot>,
        received: UnixNanos, health: &TraderHealth, cache: &Cache,
        exchanges: &[crate::common::enums::CtpExchange],
    ) -> Result<VenueOrderId> {
        self.project_private_order(observation, received, health, cache, exchanges)?;
        let row = observation.order();
        ensure!(!row.system_id.is_empty(), "CTP private order has no venue identity");
        let key = (row.trading_day.clone(), row.local.front_id, row.local.session_id,
            row.local.order_ref.parse::<u64>()?);
        let client = *self.native_keys.get(&key).context("Unattributed CTP private order")?;
        let intent = self.identities.get(&client).context("Missing CTP persisted identity")?.clone();
        let order = cache.order(&client).context("Missing CTP Core order")?;
        use nautilus_model::orders::Order;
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
    fn test_portfolio(
        clock: std::rc::Rc<std::cell::RefCell<dyn nautilus_common::clock::Clock>>,
        cache: std::rc::Rc<std::cell::RefCell<Cache>>,
    ) -> nautilus_portfolio::portfolio::Portfolio {
        use nautilus_core::{UUID4, UnixNanos};
        use nautilus_model::{
            accounts::{AccountAny, MarginAccount}, enums::AccountType, events::AccountState,
            types::{AccountBalance, Currency, Money},
        };
        use rust_decimal::Decimal;
        {
            let mut cache = cache.borrow_mut();
            if cache.account(&scope().account_id).is_none() {
                let currency = Currency::CNY();
                let balance = Money::from_decimal_exact(Decimal::from(100000), currency).unwrap();
                let state = AccountState::new(scope().account_id, AccountType::Margin,
                    vec![AccountBalance::new(balance, Money::zero(currency), balance)], vec![], true,
                    UUID4::new(), UnixNanos::default(), UnixNanos::default(), Some(currency));
                cache.add_account(AccountAny::Margin(MarginAccount::new(state, false))).unwrap();
            }
        }
        nautilus_portfolio::portfolio::Portfolio::new(clock, cache, None)
    }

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

    #[rstest::rstest]
    #[case(false)]
    #[case(true)]
    fn private_order_projection_uses_real_core_engine_and_is_idempotent(#[case] filled: bool) {
        use std::{cell::RefCell, rc::Rc};
        use nautilus_common::clock::{Clock, VirtualClock};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_model::{enums::{OmsType, OrderStatus}, events::OrderEventAny,
            identifiers::Venue, orders::Order};
        use crate::{common::enums::CtpExchange, ctp_api::OrderState};

        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, true)));
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let mut engine = ExecutionEngine::new(clock.clone(), cache.clone(), None);
        let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        let submitted = stub.submitted_order_ids();
        engine.register_client(Box::new(stub)).unwrap();
        let health = TraderHealth::for_test();
        health.mark_private_update_for_test();
        assert!(!health.is_current());
        let received: UnixNanos = 1_800_000_000_000_000_000_u64.into();
        let project = |row: &InvestorRow<OrderSnapshot>| store.project_private_order(
            row, received, &health, &cache.borrow(), &[CtpExchange::Shfe]);
        let obs = |system_id: &str, raw: &str, state: OrderState, traded: i32| {
            let mut row = coverage(system_id).orders.remove(0);
            row.state = Some(state);
            row.traded = traded;
            row.remaining = row.quantity - traded;
            if state == OrderState::Canceled {
                row.order_status = b'5' as i8;
                row.cancel_time = "09:01:00".into();
            } else if state == OrderState::Filled {
                row.order_status = b'0' as i8;
            }
            InvestorRow::order_for_test(row, "0000", "investor", "funds", raw)
        };
        let no_id = obs("", "", OrderState::Resting, 0);
        assert!(matches!(project(&no_id).unwrap(), OrderProjection::AwaitingIdentity));
        let resting = obs("123", "  123", OrderState::Resting, 0);
        let conflict = obs("124", "  124", OrderState::Resting, 0);
        let wrong_scope = InvestorRow::order_for_test(coverage("123").orders.remove(0),
            "0000", "foreign", "funds", "123");
        assert!(project(&wrong_scope).is_err());
        let wrong_raw = obs("123", "  124", OrderState::Resting, 0);
        assert!(project(&wrong_raw).is_err());
        let OrderProjection::Event(accepted) = project(&resting).unwrap()
            else { panic!("expected acceptance") };
        assert!(matches!(&accepted, OrderEventAny::Accepted(_)));
        engine.process(&accepted);
        assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Accepted);
        assert!(matches!(project(&resting).unwrap(), OrderProjection::Unchanged));
        assert!(project(&conflict).is_err());
        if filled {
            let terminal = obs("123", "  123", OrderState::Filled, 1);
            assert!(matches!(project(&terminal).unwrap(), OrderProjection::AwaitingTrades));
            assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().filled_qty().as_decimal(),
                rust_decimal::Decimal::ZERO);
            assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Accepted);
        } else {
            let canceled = obs("123", "  123", OrderState::Canceled, 0);
            let OrderProjection::Event(event) = project(&canceled).unwrap()
                else { panic!("expected cancellation") };
            assert!(matches!(&event, OrderEventAny::Canceled(_)));
            engine.process(&event);
            assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Canceled);
            assert!(matches!(project(&canceled).unwrap(), OrderProjection::Unchanged));
            assert!(project(&obs("123", "  123", OrderState::Filled, 1)).is_err());
            assert!(project(&resting).is_err());
        }
        assert!(submitted.borrow().is_empty());
        health.invalidate_for_test();
        assert!(project(&resting).is_err());
    }

    #[test]
    fn order_progression_checks_all_rows_before_projecting_terminal_fact() -> Result<()> {
        use crate::{common::enums::CtpExchange, ctp_api::{OrderState, PrivateBatch}};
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
        let (received, row) = batch.order_progression()?;
        let cache = core_cache(scope().client_id, scope().account_id, true);
        assert!(matches!(store.project_private_order(row, received, &health, &cache, &[CtpExchange::Shfe])?,
            OrderProjection::Event(nautilus_model::events::OrderEventAny::Accepted(_))));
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
    async fn native_fixture_private_worker_handoff() -> Result<()> {
        use std::{cell::RefCell, rc::Rc, time::Duration};
        use nautilus_common::{cache::CacheView, clients::ExecutionClient, clock::{Clock, VirtualClock}};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::runner::{AsyncRunner, AsyncRunnerChannels};
        use nautilus_model::{enums::{OmsType, OrderStatus}, identifiers::Venue, orders::Order};
        use crate::{common::enums::CtpExchange, config::{CtpAuthentication, CtpCredentials,
            CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig, CtpIntentStoreConfig},
            execution::{CtpExecutionClient, PrivateOrderOutcome}};

        async fn drive(future: impl std::future::Future<Output = Result<PrivateOrderOutcome>>,
            channels: &mut AsyncRunnerChannels) -> Result<PrivateOrderOutcome> {
            tokio::pin!(future);
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    tokio::select! {
                        biased;
                        result = &mut future => return result,
                        message = channels.exec_evt_rx.recv() => {
                            AsyncRunner::dispatch_exec_event(message.context("Core execution channel closed")?);
                        }
                    }
                }
            }).await.context("Native private worker handoff timed out")?
        }

        let library = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
        ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
            "This test requires the compiled local fixture library");
        let accepted_trigger = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_PRIVATE_ORDER_FILE")?);
        let canceled_trigger = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_PRIVATE_CANCEL_FILE")?);
        let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
        let mixed_fill = scenario == "private-worker-fill";
        let multi_order = scenario == "private-worker-multi-order";
        let dispatched_conflict = scenario == "private-worker-close-dispatched-conflict";
        let close_conflict = scenario == "private-worker-close-core-conflict" || dispatched_conflict;
        let close_handoff = scenario == "private-worker-close" || close_conflict;
        let second = ClientOrderId::from("O-SECOND");
        let parent = tempfile::tempdir()?;
        let directory = parent.path().join("account");
        let mut store = IntentStore::initialize(&directory, scope())?;
        let mut seed = command();
        if close_handoff { seed.order_init.quantity = nautilus_model::types::Quantity::from(2); }
        store.prepare(intent(), &prepare(&seed)?)?;
        if multi_order {
            let mut identity = intent();
            identity.local.order_ref = "28".into();
            identity.client_order_id = second;
            let mut cmd = command();
            cmd.client_order_id = second;
            cmd.order_init.client_order_id = second;
            store.prepare(identity, &prepare(&cmd)?)?;
        }
        drop(store);
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(),
                    password: "fixture".into() },
                authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
            },
            exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(15), rate_instruments: vec![],
            settled_trade_fees: if close_handoff {
                [("73", "123", 2)].into_iter().map(|(trade, order, quantity)|
                    crate::config::CtpSettledTradeFee {
                        instrument_id: facts().instrument_id, trading_day: "20261201".into(), trade_id: trade.into(),
                        order_system_id: order.into(), quantity, price: rust_decimal::Decimal::from(3100),
                        commission_cny: rust_decimal::Decimal::new(318, 2),
                    }).collect()
            } else if mixed_fill || multi_order { vec![crate::config::CtpSettledTradeFee {
                instrument_id: facts().instrument_id, trading_day: "20261201".into(),
                trade_id: "73".into(), order_system_id: "123".into(), quantity: 1,
                price: rust_decimal::Decimal::from(3100),
                commission_cny: rust_decimal::Decimal::new(318, 2),
            }] } else { vec![] },
            settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: directory.clone() }),
        };
        let mut ids = vec![intent().client_order_id];
        if multi_order { ids.push(second); }
        let cache = Rc::new(RefCell::new(if close_handoff {
            use nautilus_model::{events::{OrderEventAny, OrderSubmitted}, orders::OrderAny};
            let mut cache = core_cache(scope().client_id, scope().account_id, false);
            let submitted = OrderSubmitted::new(seed.trader_id, seed.strategy_id, seed.instrument_id,
                seed.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
            let order = OrderAny::from_events(vec![OrderEventAny::Initialized(seed.order_init),
                OrderEventAny::Submitted(submitted)])?;
            cache.add_order(order, None, Some(scope().client_id), false)?;
            cache
        } else { cache_with_orders(scope().client_id, scope().account_id, &ids) }));
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = Rc::new(RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None)));
        ExecutionEngine::register_msgbus_handlers(&engine);
        let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        let submitted = stub.submitted_order_ids();
        engine.borrow_mut().register_client(Box::new(stub))?;
        let runner = AsyncRunner::new();
        runner.bind_senders();
        let mut channels = runner.take_channels();
        let mut client = CtpExecutionClient::new(scope().trader_id, scope().client_id,
            CacheView::new(cache.clone()), config)?;
        client.connect().await?;
        let result: Result<()> = async {
            let account = tokio::time::timeout(Duration::from_secs(5), channels.exec_evt_rx.recv())
                .await?.context("Missing native account event")?;
            AsyncRunner::dispatch_exec_event(account);
            let status = || cache.borrow().order(&intent().client_order_id).unwrap().status();
            let events = || cache.borrow().order(&intent().client_order_id).unwrap().events().len();
            assert_eq!(status(), OrderStatus::Submitted);
            let original_events = events();
            if close_handoff {
                use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
                use nautilus_model::{events::OrderEventAny, orders::OrderAny, types::Quantity};
                let mut manager = ExecutionManager::new(clock.clone(), cache.clone(), ExecutionManagerConfig {
                    trader_id: scope().trader_id, generate_missing_orders: false,
                    filter_unclaimed_external: true, ..Default::default()
                })?;
                assert!(client.generate_mass_status(None).await?.is_some());
                client.apply_current_recovery(|report| {
                    manager.reconcile_execution_mass_status(&report, &engine);
                })?;
                client.verify_current_recovery()?;
                let pid = *cache.borrow().position_id(&intent().client_order_id).context("Missing seed position")?;
                assert_eq!(cache.borrow().position(&pid).unwrap().quantity, Quantity::from(2));
                for (index, label) in ["CTP-WORKER-CLOSE-1", "CTP-WORKER-CLOSE-2"].into_iter().enumerate() {
                    let mut cmd = command();
                    cmd.client_order_id = ClientOrderId::from(label);
                    cmd.order_init.client_order_id = cmd.client_order_id;
                    cmd.order_init.order_side = nautilus_model::enums::OrderSide::Sell;
                    cmd.order_init.reduce_only = true;
                    cmd.order_init.tags = Some(vec!["ctp.offset=CLOSE_TODAY".into()]);
                    cmd.position_id = Some(pid);
                    let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init.clone())])?;
                    cache.borrow_mut().add_order(order, Some(pid), Some(scope().client_id), false)?;
                    if close_conflict {
                        // The real Submitted publication occurs, but another
                        // unattributed Core order appears inside the callback.
                        let Err(error) = client.fixture_submit_close(&cmd, |event| {
                            use nautilus_model::events::OrderSubmitted;
                            engine.borrow_mut().process(&event);
                            let mut other = command();
                            other.client_order_id = ClientOrderId::from("CTP-UNATTRIBUTED");
                            other.order_init.client_order_id = other.client_order_id;
                            let mut events = vec![OrderEventAny::Initialized(other.order_init)];
                            if !dispatched_conflict {
                                events.push(OrderEventAny::Submitted(OrderSubmitted::new(other.trader_id, other.strategy_id,
                                    other.instrument_id, other.client_order_id, scope().account_id,
                                    UUID4::new(), 0.into(), 0.into())));
                            }
                            let order = OrderAny::from_events(events).unwrap();
                            let mut cache = cache.borrow_mut();
                            cache.add_order(order, None, Some(scope().client_id), false).unwrap();
                            if dispatched_conflict {
                                cache.mark_orders_dispatched([other.client_order_id]);
                            }
                        }).await else { panic!("Unattributed Core order admitted a native close"); };
                        assert!(error.to_string().contains("outside complete CTP day recovery"), "{error:#}");
                        assert!(client.pending_recovery.borrow().is_none());
                        assert!(client.intent_owner.as_ref().unwrap().identity(cmd.client_order_id).is_some());
                        assert_eq!(cache.borrow().position(&pid).unwrap().quantity, Quantity::from(2));
                        assert_eq!(client.request_private_batch().await?.1.len(), 0);
                        assert!(client.fixture_refresh_recovery().await.is_err());
                        return Ok(());
                    }
                    // The second close uses a new query cut in the SAME
                    // native generation, never a reset of initial health.
                    let code = client.fixture_submit_close(&cmd, |event| engine.borrow_mut().process(&event)).await?;
                    assert_eq!(code, -1); // native execution despite unknown immediate code
                    assert!(client.pending_recovery.borrow().is_none());
                    assert_eq!(cache.borrow().order(&cmd.client_order_id).unwrap().status(), OrderStatus::Submitted);
                    assert!(client.fixture_submit_close(&cmd, |_| panic!("duplicate close dispatched")).await.is_err());
                    assert_eq!(drive(client.consume_isolated_private_order(), &mut channels).await?, PrivateOrderOutcome::AwaitingFees);
                    let (epoch, batch) = client.request_private_batch().await?;
                    assert_eq!(batch.len(), 2);
                    // A stable observation may query the actual broker state
                    // without resolving the retained command or economic facts.
                    assert!(client.fixture_refresh_recovery().await.is_err());
                    let observed = client.fixture_observe(epoch, &batch).await?;
                    observed.inspect(&batch, |coverage| {
                        coverage.ensure_current()?;
                        assert!(coverage.ensure_admission().is_err());
                        assert!(super::super::reconciliation::ensure_order_only(coverage).is_err());
                        Ok(())
                    })?;
                    assert!(client.fixture_verify_observation(epoch, &batch, &observed).is_err()); // missing fee
                    assert_eq!(cache.borrow().order(&cmd.client_order_id).unwrap().status(), OrderStatus::Submitted);
                    assert_eq!(cache.borrow().position(&pid).unwrap().quantity, Quantity::from((2 - index) as u64));
                    let fee = crate::config::CtpSettledTradeFee {
                        instrument_id: cmd.instrument_id, trading_day: "20261201".into(),
                        trade_id: (75 + index).to_string(), order_system_id: (42 + index).to_string(),
                        quantity: 1, price: rust_decimal::Decimal::from(3100),
                        commission_cny: rust_decimal::Decimal::new(318, 2),
                    };
                    let mut wrong = fee.clone();
                    wrong.quantity = 2;
                    assert!(client.fixture_import_private_fee(epoch, &batch, &wrong, "fixture-bad").is_err());
                    wrong = fee.clone();
                    wrong.trade_id = "999".into();
                    assert!(client.fixture_import_private_fee(epoch, &batch, &wrong, "fixture-bad").is_err());
                    client.fixture_import_private_fee(epoch, &batch, &fee, "fixture-authoritative-commission")?;
                    client.fixture_import_private_fee(epoch, &batch, &fee, "fixture-authoritative-commission")?;
                    wrong = fee.clone();
                    wrong.commission_cny += rust_decimal::Decimal::ONE;
                    assert!(client.fixture_import_private_fee(epoch, &batch, &wrong, "fixture-conflict").is_err());
                    let (_, retained) = client.request_private_batch().await?;
                    assert_eq!(retained.revision(), batch.revision());
                    client.fixture_verify_observation(epoch, &retained, &observed)?;
                    assert!(client.pending_recovery.borrow().is_none());
                    assert_eq!(cache.borrow().position(&pid).unwrap().quantity, Quantity::from((2 - index) as u64));
                    assert_eq!(drive(client.consume_private_batch(epoch, retained), &mut channels).await?, PrivateOrderOutcome::Applied);
                    assert!(observed.verify_group(&batch).is_err()); // retirement invalidates observation
                    assert_eq!(cache.borrow().order(&cmd.client_order_id).unwrap().status(), OrderStatus::Filled);
                    assert_eq!(cache.borrow().position_id(&cmd.client_order_id), Some(&pid));
                    assert_eq!(cache.borrow().position(&pid).unwrap().quantity, Quantity::from((1 - index) as u64));
                    assert_eq!(client.request_private_batch().await?.1.len(), 0);
                    client.fixture_refresh_recovery().await?;
                    client.verify_current_recovery()?;
                    assert!(client.is_connected() && !client.has_current_account_evidence());
                }
                assert!(cache.borrow().position(&pid).unwrap().is_closed());
                assert_eq!(cache.borrow().position(&pid).unwrap().events.len(), 3);
                assert!(submitted.borrow().is_empty());
                assert!(client.submit_order(command()).is_err());
                return Ok(());
            }
            if multi_order {
                // First order reports Filled but lacks its authoritative
                // trade; the second order is independently accepted.
                std::fs::write(&accepted_trigger, "")?;
                let (epoch, mut batch) = client.request_private_batch_mode(true, None).await?;
                if batch.len() == 1 {
                    let (next_epoch, next) = client.request_private_batch_mode(true, Some((epoch, batch.revision()))).await?;
                    assert_eq!(next_epoch, epoch);
                    batch = next;
                }
                assert_eq!(batch.len(), 2);
                assert_eq!(batch.order_groups()?.len(), 2);
                assert_eq!(drive(client.consume_private_batch(epoch, batch), &mut channels).await?, PrivateOrderOutcome::Applied);
                assert_eq!(status(), OrderStatus::Accepted);
                assert_eq!(cache.borrow().order(&second).unwrap().status(), OrderStatus::Accepted);
                assert_eq!(events(), original_events + 1);
                let (_, remaining) = client.request_private_batch().await?;
                assert_eq!(remaining.len(), 1);
                assert_eq!(remaining.order_at(0).unwrap().1.order().local.order_ref, "27");
                let trade_trigger = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_PRIVATE_TRADE_FILE")?);
                std::fs::write(trade_trigger, "")?;
                let (next_epoch, batch) = client.request_private_batch_mode(true, Some((epoch, remaining.revision()))).await?;
                assert_eq!(next_epoch, epoch);
                assert_eq!(batch.len(), 2);
                assert_eq!(drive(client.consume_private_batch(epoch, batch), &mut channels).await?, PrivateOrderOutcome::Applied);
                assert_eq!(status(), OrderStatus::Filled);
                assert_eq!(cache.borrow().order(&second).unwrap().status(), OrderStatus::Accepted);
                assert_eq!(events(), original_events + 2);
                assert_eq!(client.request_private_batch().await?.1.len(), 0);
                assert!(!client.has_current_account_evidence() && client.is_connected());
                assert!(client.pending_order_application.is_none());
                assert!(submitted.borrow().is_empty());
                assert!(client.submit_order(command()).is_err());
                return Ok(());
            }
            if mixed_fill {
                // Deliberately receive the trade first, and only then the
                // order observation. Wait on a newer revision, not a delay.
                let trade_trigger = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_PRIVATE_TRADE_FILE")?);
                std::fs::write(trade_trigger, "")?;
                let (epoch, trade_only) = client.request_private_batch_mode(true, None).await?;
                assert_eq!(trade_only.len(), 1);
                assert!(trade_only.trade_at(0).is_some());
                assert_eq!(client.enqueue_private_order_batch(epoch, &trade_only).await?, PrivateOrderOutcome::AwaitingIdentity);
                assert_eq!(status(), OrderStatus::Submitted);
                assert!(!client.has_current_account_evidence());
                let revision = trade_only.revision();
                std::fs::write(&accepted_trigger, "")?;
                let (next_epoch, batch) = client.request_private_batch_mode(true, Some((epoch, revision))).await?;
                assert_eq!(next_epoch, epoch);
                assert_eq!(batch.len(), 2);
                assert_eq!(drive(client.consume_private_batch(epoch, batch), &mut channels).await?, PrivateOrderOutcome::Applied);
                assert_eq!(status(), OrderStatus::Filled);
                assert_eq!(events(), original_events + 2);
                {
                    let cache = cache.borrow();
                    let order = cache.order(&intent().client_order_id).unwrap();
                    assert_eq!(order.filled_qty().as_decimal(), rust_decimal::Decimal::ONE);
                    let position = cache.position(cache.position_id(&intent().client_order_id).unwrap()).unwrap();
                    assert_eq!(position.quantity.as_decimal(), rust_decimal::Decimal::ONE);
                    assert_eq!(position.events.len(), 1);
                    assert_eq!(position.events[0].commission.unwrap().as_decimal(), rust_decimal::Decimal::new(318, 2));
                }
                assert_eq!(client.request_private_batch().await?.1.len(), 0);
                assert!(client.is_connected() && !client.has_current_account_evidence());
                assert!(client.pending_order_application.is_none());
                assert!(submitted.borrow().is_empty());
                assert!(client.submit_order(command()).is_err());
                return Ok(());
            }
            // Real TraderWorker -> native retained observation -> host
            // projection -> actual runner -> Core -> receipt -> worker ack.
            if std::env::var("CTP_FIXTURE_SEND_SCENARIO").as_deref() == Ok("private-worker-first-canceled") {
                std::fs::write(&canceled_trigger, "")?;
                assert_eq!(drive(client.consume_isolated_private_order(), &mut channels).await?, PrivateOrderOutcome::Applied);
                assert_eq!(status(), OrderStatus::Canceled);
                assert_eq!(events(), original_events + 2);
                assert_eq!(client.request_private_batch().await?.1.len(), 0);
                assert!(client.is_connected() && !client.has_current_account_evidence());
                assert!(client.pending_order_application.is_none());
                assert!(submitted.borrow().is_empty());
                assert!(client.submit_order(command()).is_err());
                return Ok(());
            }
            std::fs::write(&accepted_trigger, "")?;
            assert_eq!(drive(client.consume_isolated_private_order(), &mut channels).await?, PrivateOrderOutcome::Applied);
            assert_eq!(status(), OrderStatus::Accepted);
            assert_eq!(events(), original_events + 1);
            assert_eq!(client.request_private_batch().await?.1.len(), 0);
            assert!(client.is_connected() && !client.has_current_account_evidence());
            std::fs::write(&accepted_trigger, "")?;
            assert_eq!(drive(client.consume_isolated_private_order(), &mut channels).await?, PrivateOrderOutcome::Unchanged);
            assert_eq!(events(), original_events + 1);
            assert_eq!(client.request_private_batch().await?.1.len(), 0);
            std::fs::write(&canceled_trigger, "")?;
            assert_eq!(drive(client.consume_isolated_private_order(), &mut channels).await?, PrivateOrderOutcome::Applied);
            assert_eq!(status(), OrderStatus::Canceled);
            assert_eq!(events(), original_events + 2);
            assert_eq!(client.request_private_batch().await?.1.len(), 0);
            assert!(client.is_connected() && !client.has_current_account_evidence());
            assert!(client.pending_order_application.is_none());
            assert!(submitted.borrow().is_empty());
            assert!(client.submit_order(command()).is_err());
            Ok(())
        }.await;
        client.disconnect().await?;
        result?;
        let store = IntentStore::open(&directory, scope())?;
        if close_handoff {
            // The seed recovery was query based; only the two real private
            // close applications require durable binding in this fixture.
            let first = ClientOrderId::from("CTP-WORKER-CLOSE-1");
            let second_close = ClientOrderId::from("CTP-WORKER-CLOSE-2");
            assert_eq!(store.identity(first).unwrap().local.order_ref, "101");
            assert_eq!(store.bound_venue_id(first)?.is_some(), !close_conflict);
            if close_conflict {
                assert!(store.identity(second_close).is_none());
            } else {
                assert_eq!(store.identity(second_close).unwrap().local.order_ref, "102");
                assert!(store.bound_venue_id(second_close)?.is_some());
                let fees = store.settled_fees("20261201", &[])?;
                assert_eq!(fees.len(), 2);
                assert!(fees.iter().all(|fee| fee.commission_cny == rust_decimal::Decimal::new(318, 2)));
                assert!(store.settled_fees("20261202", &[])?.is_empty());
            }
        } else {
            assert!(store.bound_venue_id(intent().client_order_id)?.is_some());
        }
        if multi_order {
            assert!(store.bound_venue_id(second)?.is_some());
            assert_ne!(store.bound_venue_id(second)?, store.bound_venue_id(intent().client_order_id)?);
        }
        println!("native fixture private worker handoff PASS");
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
    async fn native_fixture_command_lifecycle() -> Result<()> {
        use std::{cell::RefCell, rc::Rc, time::Duration};
        use nautilus_common::clock::{Clock, VirtualClock};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_model::{enums::{OmsType, OrderStatus}, identifiers::Venue, orders::Order};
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
            let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, true)));
            let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
            let _portfolio = test_portfolio(clock.clone(), cache.clone());
            let mut engine = ExecutionEngine::new(clock.clone(), cache.clone(), None);
            let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
                Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
            let submitted = stub.submitted_order_ids();
            engine.register_client(Box::new(stub))?;
            let status = || cache.borrow().order(&facts.client_order_id).unwrap().status();
            assert_eq!(status(), OrderStatus::Submitted);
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
            assert_eq!(status(), OrderStatus::Submitted);
            if scenario == "insert-unknown-no-reply" {
                assert_eq!(session.private_batch()?.len(), 0);
                assert_eq!(session.fixture_command_attempt_count(), 1);
                assert!(session.refresh_fixture_coverage(timeout).await.is_err());
                assert!(session.observe_fixture_coverage(timeout).await.is_err());
                assert_eq!(session.fixture_command_attempt_count(), 1);
            } else if scenario == "insert-error" {
                let batch = session.fixture_private_batch(1, timeout).await?;
                assert_eq!(receipt.reply(&batch, 0)?, ReplyEvidence::ReportedError(31));
                assert_eq!(status(), OrderStatus::Submitted);
                assert!(batch.order_trade_progression().is_err());
                assert!(session.retire_private_order(&batch).is_err());
            } else if scenario == "insert-conflicting-reply" {
                let batch = session.fixture_private_batch(2, timeout).await?;
                assert!(receipt.reply(&batch, 0).is_err());
                let (_, row) = batch.order_trade_progression()?;
                assert!(batch.commands_resolved(row).is_err());
                assert!(session.retire_private_order(&batch).is_err());
                assert_eq!(session.private_batch()?.len(), 2);
                assert_eq!(status(), OrderStatus::Submitted);
                assert!(store.bound_venue_id(facts.client_order_id)?.is_none());
            } else if scenario == "insert-rejected" {
                let batch = session.fixture_private_batch(2, timeout).await?;
                assert_eq!(receipt.reply(&batch, 0)?, ReplyEvidence::ResponseOk);
                let health = session.health();
                let (received, row) = batch.order_at(1).context("Missing native rejected order")?;
                batch.ensure_current(&health)?;
                let project = || store.project_private_order(row, received, &health, &cache.borrow(), &[CtpExchange::Shfe]);
                let OrderProjection::Event(event) = project()? else { anyhow::bail!("Missing explicit rejection event") };
                assert!(matches!(&event, nautilus_model::events::OrderEventAny::Rejected(_)));
                engine.process(&event);
                assert_eq!(status(), OrderStatus::Rejected);
                assert!(matches!(project()?, OrderProjection::Unchanged));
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
                let venue = store.bind_private_order(order, received, &health, &cache.borrow(), &[CtpExchange::Shfe])?;
                batch.ensure_current(&health)?;
                assert_eq!(store.bound_venue_id(facts.client_order_id)?, Some(venue));
                let project = || store.project_private_order(order, received, &health, &cache.borrow(), &[CtpExchange::Shfe]);
                batch.ensure_current(&health)?;
                let OrderProjection::Event(event) = project()? else { anyhow::bail!("Missing acceptance event") };
                let mut witness = super::super::application::OrderApplication::watch(&event);
                engine.process(&event);
                witness.ensure_published()?;
                assert_eq!(status(), OrderStatus::Accepted);
                assert!(matches!(project()?, OrderProjection::Unchanged));
                assert!(batch.commands_resolved(batch.order_trade_progression()?.1)?);
                session.retire_private_order(&batch)?;
                assert_eq!(session.private_batch()?.len(), 0);
                assert!(batch.ensure_current(&health).is_err());
                assert_eq!(session.fixture_command_attempt_count(), 0);
                if scenario == "insert-accepted-no-response" {
                    // The existing SDK fixture returns an empty query order
                    // set even after acceptance. A quiet cut is necessary
                    // but not sufficient for complete identity recovery.
                    let refreshed = session.refresh_fixture_coverage(timeout).await?;
                    refreshed.ensure_current()?;
                    assert!(coverage.ensure_current().is_err());
                    assert!(!health.is_current());
                    assert!(store.verified_orders(&refreshed, &cache.borrow(), scope().client_id,
                        scope().account_id, &[CtpExchange::Shfe]).is_err());
                }
                if scenario == "insert-unknown-accepted" {
                    use crate::execution::reconciliation::virtual_recovery;
                    // The negative immediate SDK code did not mean no order.
                    // Only the actual Core application and exact ack allowed
                    // the new queries, which now cover the original order.
                    let refreshed = session.refresh_fixture_coverage(timeout).await?;
                    assert_eq!(refreshed.orders.len(), 1);
                    let proof = virtual_recovery::build(refreshed, &cache.borrow(), scope().client_id,
                        scope().account_id, &[], &store, &[CtpExchange::Shfe])?;
                    proof.verify_applied(&cache.borrow())?;
                    assert!(coverage.ensure_current().is_err());
                    assert!(!health.is_current());

                    // The second query injects a duplicate private observation
                    // during ReqQryOrder, without changing economic state.
                    let Err(error) = session.refresh_fixture_coverage(timeout).await else {
                        panic!("Concurrent private callback admitted a query cut");
                    };
                    assert!(error.to_string().contains("coverage refresh"), "{error:#}");
                    assert!(session.health().is_transport_valid());
                    assert!(proof.report().is_err());
                    let duplicate = session.private_batch()?;
                    assert_eq!(duplicate.len(), 1);
                    // The third query inserts a duplicate again, now during
                    // observation rather than admission refresh. It must not
                    // be ignored just because the latest order is identical.
                    let Err(error) = session.observe_fixture_coverage(timeout).await else {
                        panic!("Concurrent callback admitted observation coverage");
                    };
                    assert!(error.to_string().contains("retained facts changed"), "{error:#}");
                    assert!(session.health().is_transport_valid());
                    assert!(duplicate.ensure_current(&health).is_err());
                    let duplicate = session.private_batch()?;
                    assert_eq!(duplicate.len(), 2);
                    let observed = session.observe_fixture_coverage(timeout).await?;
                    observed.verify_group(&duplicate)?;
                    observed.inspect(&duplicate, |coverage| {
                        assert!(coverage.ensure_admission().is_err());
                        assert!(session.prepare_fixture_insert(coverage, facts.instrument_id,
                            CtpOrderSide::Buy, Offset::Open, 1, Decimal::from(3100)).is_err());
                        Ok(())
                    })?;
                    let (received, row) = duplicate.order_at(0).context("Missing retained refresh callback")?;
                    assert!(matches!(store.project_private_order(row, received, &health, &cache.borrow(),
                        &[CtpExchange::Shfe])?, OrderProjection::Unchanged));
                    session.retire_private_order(&duplicate)?;
                    assert!(observed.verify_group(&duplicate).is_err());
                    assert_eq!(session.private_batch()?.len(), 0);
                    let renewed = session.refresh_fixture_coverage(timeout).await?;
                    let proof = virtual_recovery::build(renewed, &cache.borrow(), scope().client_id,
                        scope().account_id, &[], &store, &[CtpExchange::Shfe])?;
                    proof.verify_applied(&cache.borrow())?;
                    assert!(coverage.ensure_current().is_err());
                    assert!(!health.is_current());
                }
                if !matches!(scenario.as_str(), "insert-unknown-accepted" | "insert-accepted-no-response") {
                    use nautilus_model::events::{OrderEventAny, OrderPendingCancel, OrderCancelRejected};
                    let venue = cache.borrow().order(&facts.client_order_id).unwrap().venue_order_id().unwrap();
                    let now = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
                    // Exercise the real Core pending-cancel transition first.
                    // The fixture is a synchronous host, not a second FSM.
                    engine.process(&OrderEventAny::PendingCancel(OrderPendingCancel::new(
                        facts.trader_id, facts.strategy_id, facts.instrument_id, facts.client_order_id,
                        Some(scope().account_id), UUID4::new(), now, now, false, Some(venue),
                    )));
                    assert_eq!(status(), OrderStatus::PendingCancel);
                    assert!(matches!(project()?, OrderProjection::Unchanged));
                    let cancel = session.send_fixture_cancel(order, facts.instrument_id)?;
                    assert_eq!(status(), OrderStatus::PendingCancel);
                    if scenario == "cancel-unknown" {
                        assert_eq!(cancel.code, -1);
                        assert_eq!(session.private_batch()?.len(), 0);
                        assert_eq!(session.fixture_command_attempt_count(), 1);
                        assert_eq!(status(), OrderStatus::PendingCancel);
                    } else if scenario == "cancel-error" {
                        assert_eq!(cancel.code, 0);
                        let after = session.fixture_private_batch(1, timeout).await?;
                        after.ensure_current(&health)?;
                        assert_eq!(cancel.reply(&after, 0)?, ReplyEvidence::ReportedError(32));
                        assert!(session.retire_private_order(&after).is_err());
                        assert_eq!(status(), OrderStatus::PendingCancel);
                        // This fixture guarantees one matched action and no
                        // competing fill or cancellation. Production must
                        // establish those conditions before projecting.
                        let now = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
                        engine.process(&OrderEventAny::CancelRejected(OrderCancelRejected::new(
                            facts.trader_id, facts.strategy_id, facts.instrument_id, facts.client_order_id,
                            "CTP fixture cancel error 32".into(), UUID4::new(), now, now, false,
                            Some(venue), Some(scope().account_id),
                        )));
                        assert_eq!(status(), OrderStatus::Accepted);
                    } else {
                        assert_eq!(cancel.code, 0);
                        let after = session.fixture_private_batch(2, timeout).await?;
                        assert!(batch.ensure_current(&health).is_err());
                        assert_eq!(cancel.reply(&after, 0)?, ReplyEvidence::ResponseOk);
                        let (received, row) = after.order_at(1).context("Missing native cancellation")?;
                        after.ensure_current(&health)?;
                        let project = || store.project_private_order(row, received, &health, &cache.borrow(), &[CtpExchange::Shfe]);
                        let OrderProjection::Event(event) = project()? else { anyhow::bail!("Missing cancellation event") };
                        engine.process(&event);
                        assert_eq!(status(), OrderStatus::Canceled);
                        assert!(matches!(project()?, OrderProjection::Unchanged));
                        assert!(after.commands_resolved(after.order_trade_progression()?.1)?);
                        session.retire_private_order(&after)?;
                        assert_eq!(session.private_batch()?.len(), 0);
                        assert_eq!(session.fixture_command_attempt_count(), 0);
                    }
                }
            }
            assert_eq!(cache.borrow().order(&facts.client_order_id).unwrap().filled_qty().as_decimal(), Decimal::ZERO);
            assert!(submitted.borrow().is_empty());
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
    fn offline_fee_import_is_scoped_immutable_and_reconciled_against_original_trade() {
        use crate::{common::enums::CtpExchange, config::{
            CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig, CtpIntentStoreConfig,
            CtpSettledTradeFee, CtpTraderConfig,
        }};
        use nautilus_model::{enums::{LiquiditySide, OrderSide}, identifiers::{TradeId, Venue},
            reports::{ExecutionMassStatus, FillReport}, types::{Currency, Money, Price, Quantity}};
        use rust_decimal::Decimal;
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "investor".into(), password: "test".into() },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: std::time::Duration::from_secs(2), rate_instruments: vec![],
            settled_trade_fees: vec![], settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: path.clone() }),
        };
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let fee = CtpSettledTradeFee {
            instrument_id: facts().instrument_id, trading_day: intent().trading_day,
            trade_id: "73".into(), order_system_id: "123".into(),
            quantity: 1, price: Decimal::from(3100), commission_cny: Decimal::new(318, 2),
        };
        assert!(store.import_settled_fee(&fee, "settlement-fixture", &[]).is_err());
        store.prepare(intent(), &facts()).unwrap();
        assert!(config.import_settled_trade_fee(scope().trader_id, scope().client_id, &fee, "settlement-fixture").is_err());
        let mut invalid = fee.clone();
        invalid.trading_day = "20261202".into();
        assert!(store.import_settled_fee(&invalid, "settlement-fixture", &[]).is_err());
        invalid = fee.clone();
        invalid.commission_cny = -Decimal::ONE;
        assert!(store.import_settled_fee(&invalid, "settlement-fixture", &[]).is_err());
        assert!(store.import_settled_fee(&fee, "", &[]).is_err());
        drop(store);
        config.import_settled_trade_fee(scope().trader_id, scope().client_id, &fee, "settlement-fixture").unwrap();
        config.import_settled_trade_fee(scope().trader_id, scope().client_id, &fee, "settlement-fixture").unwrap();
        let mut store = IntentStore::open(&path, scope()).unwrap();
        assert_eq!(store.settled_fees(&fee.trading_day, &[]).unwrap(), vec![fee.clone()]);
        assert_eq!(store.settled_fees(&fee.trading_day, std::slice::from_ref(&fee)).unwrap(), vec![fee.clone()]);
        let mut wrong = fee.clone();
        wrong.commission_cny += Decimal::ONE;
        assert!(store.settled_fees(&fee.trading_day, &[wrong.clone()]).is_err());
        assert!(store.import_settled_fee(&wrong, "conflicting", &[]).is_err());
        assert!(store.settled_fees(&fee.trading_day, &[fee.clone(), fee.clone()]).is_err());
        let mut report = ExecutionMassStatus::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), 0.into(), None);
        assert!(store.verify_report_fees(&report, &fee.trading_day, false).is_ok());
        assert!(store.verify_report_fees(&report, &fee.trading_day, true).is_err());
        let fill = FillReport::new(scope().account_id, fee.instrument_id,
            order_id(fee.instrument_id, &fee.trading_day, &fee.order_system_id).unwrap(),
            TradeId::new_checked(format!("{}:{}:{}", fee.instrument_id, fee.trading_day, fee.trade_id)).unwrap(),
            OrderSide::Buy, Quantity::from(1), Price::from("3100"),
            Money::from_decimal_exact(wrong.commission_cny, Currency::CNY()).unwrap(),
            LiquiditySide::NoLiquiditySide, Some(intent().client_order_id), None, 0.into(), 0.into(), None);
        report.add_fill_reports(vec![fill.clone()]);
        assert!(store.verify_report_fees(&report, &fee.trading_day, true).is_err());
        let mut report = ExecutionMassStatus::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), 0.into(), None);
        let mut fill = fill;
        fill.commission = Money::from_decimal_exact(fee.commission_cny, Currency::CNY()).unwrap();
        report.add_fill_reports(vec![fill]);
        assert!(store.verify_report_fees(&report, &fee.trading_day, true).is_ok());
        assert!(store.verify_report_fees(&report, "20261202", false).is_ok());
        let record = store.fees.get(&fee_key(&fee)).unwrap();
        let filename = record.filename().unwrap();
        drop(store);
        // A missing identity must not downgrade a fee-bearing owner to
        // empty recovery; a partial write must never become committed.
        let identity_path = path.join(intent().filename("intent").unwrap());
        let bytes = fs::read(&identity_path).unwrap();
        fs::remove_file(&identity_path).unwrap();
        assert!(IntentStore::open(&path, scope()).is_err());
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&identity_path).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        drop(file);
        fs::rename(path.join(filename), path.join(FEE_PENDING)).unwrap();
        assert!(IntentStore::open(&path, scope()).is_err());
    }

    #[test]
    fn archive_without_retained_identity_cannot_enter_legacy_empty_recovery() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let history = crate::config::CtpSettledExecutionHistory {
            for_trading_day: "20261202".into(),
            report: nautilus_model::reports::ExecutionMassStatus::new(scope().client_id, scope().account_id,
                nautilus_model::identifiers::Venue::from("CTP"), 0.into(), None),
        };
        let cache = cache_with_orders(scope().client_id, scope().account_id, &[]);
        assert!(store.import_settled_history(&cache, &history, &[crate::common::enums::CtpExchange::Shfe]).is_err());
        drop(store);
        // Even an apparently valid historical envelope cannot make a
        // damaged owner with missing identity records appear empty.
        sync_document(&path.join(history_filename("20261202").unwrap()), &HistoryRecord {
            version: HISTORY_VERSION, scope: scope(), for_trading_day: history.for_trading_day, report: history.report,
        }).unwrap();
        assert!(IntentStore::open(&path, scope()).is_err());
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
    fn recovered_reports_bind_multiple_submissions_without_cache_mutation_or_second_write() {
        use crate::common::enums::CtpExchange;
        use nautilus_model::{enums::OrderStatus, identifiers::Venue, orders::Order};
        use super::super::reconciliation::{build_mass_status, build_recovered_mass_status, ensure_cache_covered};
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let first = intent();
        let (second, second_facts) = second_identity();
        store.prepare(first.clone(), &facts()).unwrap();
        store.prepare(second.clone(), &second_facts).unwrap();
        drop(store);
        let store = IntentStore::open(&path, scope()).unwrap();
        let cache = cache_with_orders(scope().client_id, scope().account_id, &[first.client_order_id, second.client_order_id]);
        let batch = || {
            let mut batch = coverage("124");
            batch.orders[0].local = second.local.clone();
            batch.orders.extend(coverage("123").orders);
            // A third, unrelated working order must remain unattributed.
            let mut foreign = coverage("125");
            foreign.orders[0].local.order_ref = "29".into();
            batch.orders.extend(foreign.orders);
            batch
        };
        let unbound = build_mass_status(batch(), &cache, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None).unwrap();
        assert!(ensure_cache_covered(&cache, &unbound).is_err());
        let recovered = build_recovered_mass_status(batch(), &cache, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None, &store, &[CtpExchange::Shfe]).unwrap();
        let reports = recovered.order_reports();
        for (identity, system) in [(&first, "123"), (&second, "124")] {
            let id = order_id(facts().instrument_id, "20261201", system).unwrap();
            assert_eq!(reports[&id].client_order_id, Some(identity.client_order_id));
            assert_eq!(reports[&id].order_status, OrderStatus::Accepted);
            let order = cache.order(&identity.client_order_id).unwrap();
            assert_eq!(order.status(), OrderStatus::Submitted);
            assert!(order.venue_order_id().is_none());
            assert!(store.bound_venue_id(identity.client_order_id).unwrap().is_none());
        }
        assert_eq!(reports[&order_id(facts().instrument_id, "20261201", "125").unwrap()].client_order_id, None);
        assert!(ensure_cache_covered(&cache, &recovered).is_err(), "Untrusted report IDs alone are not proof");
        let mut incomplete = batch();
        incomplete.orders.remove(0);
        assert!(build_recovered_mass_status(incomplete, &cache, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None, &store, &[CtpExchange::Shfe]).is_err());
        let incomplete_core = core_cache(scope().client_id, scope().account_id, true);
        assert!(build_recovered_mass_status(batch(), &incomplete_core, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None, &store, &[CtpExchange::Shfe]).is_err());
        let mut missing_fee = batch();
        missing_fee.orders[0].state = Some(crate::ctp_api::OrderState::Filled);
        missing_fee.orders[0].traded = 1;
        missing_fee.orders[0].remaining = 0;
        assert!(build_recovered_mass_status(missing_fee, &cache, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None, &store, &[CtpExchange::Shfe]).is_err());
    }

    #[test]
    fn recovered_working_orders_are_applied_by_actual_core_manager_once() {
        use std::{cell::RefCell, rc::Rc};
        use nautilus_common::clock::{Clock, VirtualClock};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
        use nautilus_model::{enums::{OmsType, OrderStatus}, events::OrderEventAny,
            identifiers::{StrategyId, Venue}, orders::Order};
        use crate::common::enums::CtpExchange;
        use super::super::reconciliation::{build_recovered_mass_status, ensure_cache_covered};

        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let first = intent();
        let (second, mut second_facts) = second_identity();
        second_facts.strategy_id = StrategyId::from("OTHER-002");
        store.prepare(first.clone(), &facts()).unwrap();
        store.prepare(second.clone(), &second_facts).unwrap();
        drop(store);
        let store = IntentStore::open(&path, scope()).unwrap();

        let mut cache = cache_with_orders(scope().client_id, scope().account_id, &[first.client_order_id]);
        let mut cmd = command();
        cmd.client_order_id = second.client_order_id;
        cmd.order_init.client_order_id = second.client_order_id;
        cmd.strategy_id = second_facts.strategy_id;
        cmd.order_init.strategy_id = second_facts.strategy_id;
        let submitted = nautilus_model::events::OrderSubmitted::new(cmd.trader_id, cmd.strategy_id,
            cmd.instrument_id, cmd.client_order_id, scope().account_id, nautilus_core::UUID4::new(), 0.into(), 0.into());
        let order = nautilus_model::orders::OrderAny::from_events(vec![
            OrderEventAny::Initialized(cmd.order_init), OrderEventAny::Submitted(submitted)]).unwrap();
        cache.add_order(order, None, Some(scope().client_id), false).unwrap();
        cache.build_index();

        let mut batch = coverage("124");
        batch.orders[0].local = second.local.clone();
        batch.orders.extend(coverage("123").orders);
        let mut foreign = coverage("125");
        foreign.orders[0].local.order_ref = "29".into();
        batch.orders.extend(foreign.orders);
        let report = build_recovered_mass_status(batch, &cache, scope().client_id, scope().account_id,
            Venue::from("CTP"), &[], None, &store, &[CtpExchange::Shfe]).unwrap();

        // Real upstream manager and engine; stub transport only, no SDK or
        // live commands. Deliberately disable synthetic position recovery and
        // unclaimed external materialization for this bounded working-order test.
        let cache = Rc::new(RefCell::new(cache));
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None));
        let client = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        let submitted_ids = client.submitted_order_ids();
        engine.borrow_mut().register_client(Box::new(client)).unwrap();
        let config = ExecutionManagerConfig {
            trader_id: scope().trader_id,
            generate_missing_orders: false,
            filter_unclaimed_external: true,
            ..Default::default()
        };
        let mut manager = ExecutionManager::new(clock.clone(), cache.clone(), config.clone()).unwrap();
        let result = manager.reconcile_execution_mass_status(&report, &engine);
        assert_eq!(result.events.iter().filter(|event| matches!(event, OrderEventAny::Accepted(_))).count(), 2);
        assert!(result.external_orders.is_empty());
        let verify = || {
            let cache = cache.borrow();
            for (identity, system, strategy) in [
                (&first, "123", facts().strategy_id), (&second, "124", second_facts.strategy_id)
            ] {
                let venue = order_id(facts().instrument_id, "20261201", system).unwrap();
                let order = cache.order(&identity.client_order_id).unwrap();
                assert_eq!(order.status(), OrderStatus::Accepted);
                assert_eq!(order.venue_order_id(), Some(venue));
                assert_eq!(order.strategy_id(), strategy);
                assert_eq!(order.event_count(), 3);
                assert_eq!(cache.client_order_id(&venue), Some(&identity.client_order_id));
                assert_eq!(cache.client_id(&identity.client_order_id), Some(&scope().client_id));
            }
            assert_eq!(cache.client_order_ids(None, None, None, Some(&scope().account_id)).len(), 2);
            assert!(ensure_cache_covered(&cache, &report).is_ok());
        };
        verify();
        // Fresh manager loses its in-memory de-dup state. The Core order
        // events/index, not the old manager, must prevent repeated acceptance.
        let mut fresh_manager = ExecutionManager::new(clock, cache.clone(), config).unwrap();
        let replay = fresh_manager.reconcile_execution_mass_status(&report, &engine);
        assert!(replay.events.is_empty());
        assert!(replay.external_orders.is_empty());
        verify();
        // Build again from retained identities and now Accepted Core orders.
        let mut current = coverage("124");
        current.orders[0].local = second.local.clone();
        current.orders.extend(coverage("123").orders);
        let fresh_report = build_recovered_mass_status(current, &cache.borrow(),
            scope().client_id, scope().account_id, Venue::from("CTP"), &[], None,
            &store, &[CtpExchange::Shfe]).unwrap();
        assert_eq!(fresh_report.order_reports().len(), 2);
        assert!(fresh_manager.reconcile_execution_mass_status(&fresh_report, &engine).events.is_empty());
        let mut changed = coverage("999");
        changed.orders[0].local = second.local.clone();
        changed.orders.extend(coverage("123").orders);
        assert!(store.verified_orders(&changed, &cache.borrow(), scope().client_id,
            scope().account_id, &[CtpExchange::Shfe]).is_err());
        assert!(submitted_ids.borrow().is_empty());
    }

    #[rstest::rstest]
    #[case::startup_full_target_close(1, false, false, false, false, false)]
    #[case::startup_partial_target_close(2, false, false, false, false, false)]
    #[case::runtime_full_target_close(1, true, false, false, false, false)]
    #[case::runtime_partial_target_close(2, true, false, false, false, false)]
    #[case::ctp_startup_full_target_close(1, false, true, false, false, false)]
    #[case::ctp_startup_partial_target_close(2, false, true, false, false, false)]
    #[case::ctp_runtime_full_target_close(1, true, true, false, false, false)]
    #[case::ctp_runtime_partial_target_close(2, true, true, false, false, false)]
    #[case::overbook_logical_close(1, false, false, true, false, false)]
    #[case::exact_logical_close_capacity(2, false, false, true, false, false)]
    #[case::rollover_full_close(1, false, true, false, true, false)]
    #[case::rollover_partial_close(2, true, true, false, true, false)]
    #[case::rollover_normalized_full_close(1, false, true, false, true, true)]
    #[case::rollover_normalized_partial_close(2, true, true, false, true, true)]
    #[tokio::test]
    async fn core_virtual_positions_preserve_two_strategy_open_fills(
        #[case] first_lots: u32, #[case] runtime: bool, #[case] actual_client: bool, #[case] reservation_check: bool,
        #[case] rollover: bool, #[case] normalized: bool,
    ) {
        use std::{cell::RefCell, rc::Rc};
        use nautilus_common::clock::{Clock, VirtualClock};
        use nautilus_core::{UUID4, UnixNanos};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
        use nautilus_model::{
            accounts::{AccountAny, MarginAccount},
            enums::{AccountType, OmsType, OrderSide, OrderStatus, PositionSide},
            events::{AccountState, OrderEventAny, OrderSubmitted},
            identifiers::{StrategyId, TradeId, Venue},
            orders::{Order, OrderAny},
            reports::{ExecutionMassStatus, PositionStatusReport},
            types::{AccountBalance, Currency, Money, Price, Quantity},
        };
        use rust_decimal::Decimal;
        use crate::{
            common::enums::CtpExchange,
            config::CtpSettledTradeFee,
            ctp_api::{CtpOrderSide, CtpPositionSide, Offset, OrderState, PositionBucket,
                PositionDetailSnapshot, PositionSnapshot, TradeSnapshot},
        };
        use super::super::{reconciliation::{virtual_recovery, ensure_cache_covered},
            virtual_positions::{verify_close_target, verify_directional_inventory}};

        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let first = intent();
        let (second, mut second_facts) = second_identity();
        second_facts.strategy_id = StrategyId::from("OTHER-002");
        let mut first_cmd = command();
        first_cmd.order_init.quantity = Quantity::from(first_lots as u64);
        let first_facts = prepare(&first_cmd).unwrap();
        store.prepare(first.clone(), &first_facts).unwrap();
        store.prepare(second.clone(), &second_facts).unwrap();
        drop(store);
        let mut store = IntentStore::open(&path, scope()).unwrap();

        let mut cache = cache_with_orders(scope().client_id, scope().account_id, &[]);
        let submitted = OrderSubmitted::new(first_cmd.trader_id, first_cmd.strategy_id, first_cmd.instrument_id,
            first_cmd.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
        let order = OrderAny::from_events(vec![OrderEventAny::Initialized(first_cmd.order_init),
            OrderEventAny::Submitted(submitted)]).unwrap();
        cache.add_order(order, None, Some(scope().client_id), false).unwrap();
        let mut cmd = command();
        cmd.client_order_id = second.client_order_id;
        cmd.order_init.client_order_id = second.client_order_id;
        cmd.strategy_id = second_facts.strategy_id;
        cmd.order_init.strategy_id = second_facts.strategy_id;
        let submitted = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id, cmd.instrument_id,
            cmd.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
        let order = OrderAny::from_events(vec![
            OrderEventAny::Initialized(cmd.order_init), OrderEventAny::Submitted(submitted)]).unwrap();
        cache.add_order(order, None, Some(scope().client_id), false).unwrap();
        let currency = Currency::CNY();
        let balance = Money::from_decimal_exact(Decimal::from(100000), currency).unwrap();
        let account = AccountState::new(scope().account_id, AccountType::Margin,
            vec![AccountBalance::new(balance, Money::zero(currency), balance)], vec![], true,
            UUID4::new(), UnixNanos::default(), UnixNanos::default(), Some(currency));
        cache.add_account(AccountAny::Margin(MarginAccount::new(account, false))).unwrap();
        cache.build_index();

        let instrument = facts().instrument_id;
        let open_batch = || {
        let mut batch = coverage("124");
        batch.orders[0].local = second.local.clone();
        batch.orders.extend(coverage("123").orders);
        let mut fees = Vec::new();
        for (row, trade) in batch.orders.iter_mut().zip(["74", "73"]) {
            row.state = Some(OrderState::Filled);
            row.order_status = b'0' as i8;
            let lots = if trade == "73" { first_lots } else { 1 };
            row.quantity = lots as i32;
            row.traded = lots as i32;
            row.remaining = 0;
            batch.trades.push(TradeSnapshot {
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                system_id: row.system_id.clone(), trade_id: trade.into(),
                order_ref: row.local.order_ref.clone(), side: Some(CtpOrderSide::Buy),
                offset: Some(Offset::Open), speculative: true, quantity: lots as i32,
                price: Some(Decimal::from(3100)), date: "20261201".into(),
                time: "09:00:01".into(), trading_day: "20261201".into(),
            });
            batch.position_details.push(PositionDetailSnapshot {
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                side: Some(CtpOrderSide::Buy), speculative: true, trade_type: b'0' as i8,
                spec_posi_type: b'#' as i8, combination: String::new(), trade_id: trade.into(),
                open_date: "20261201".into(), trading_day: "20261201".into(),
                remaining: lots as i32, closed: 0, open_price: Some(Decimal::from(3100)),
            });
            fees.push(CtpSettledTradeFee {
                instrument_id: instrument, trading_day: "20261201".into(), trade_id: trade.into(),
                order_system_id: row.system_id.clone(), quantity: lots, price: Decimal::from(3100),
                commission_cny: Decimal::new(318, 2),
            });
        }
        batch.positions.push(PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(CtpPositionSide::Long), bucket: Some(PositionBucket::Today),
            speculative: true, quantity: first_lots as i32 + 1, today: first_lots as i32 + 1, long_frozen: 0, short_frozen: 0,
            trading_day: "20261201".into(),
        });

        (batch, fees)
        };
        let (batch, fees) = open_batch();

        let recovery = virtual_recovery::build(batch, &cache, scope().client_id,
            scope().account_id, &fees, &store, &[CtpExchange::Shfe]).unwrap();
        let native = recovery.physical();
        let positions = native.position_reports();
        assert_eq!(positions[&instrument].len(), 1);
        let aggregate = &positions[&instrument][0];
        assert_eq!(aggregate.signed_decimal_qty, Decimal::from(first_lots + 1));
        let aggregate_id = aggregate.venue_position_id.unwrap();
        assert!(recovery.verify_applied(&cache).is_err());
        let projected = recovery.report().unwrap();

        let cache = Rc::new(RefCell::new(cache));
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = Rc::new(RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None)));
        ExecutionEngine::register_msgbus_handlers(&engine);
        let dispatch_runtime = |report: &ExecutionMassStatus| {
            use nautilus_common::messages::{ExecutionEvent, ExecutionReport};
            nautilus_live::runner::AsyncRunner::handle_exec_event(ExecutionEvent::Report(
                ExecutionReport::MassStatus(Box::new(report.clone()))));
        };
        let submitted_ids = if actual_client {
            use nautilus_common::{cache::CacheView, clients::ExecutionClient};
            use crate::{
                config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig},
                execution::CtpExecutionClient,
            };
            let client = CtpExecutionClient::new(scope().trader_id, scope().client_id,
                CacheView::new(cache.clone()), CtpExecutionClientConfig {
                    trader: CtpTraderConfig {
                        front: CtpFrontConfig { library: "unused".into(),
                            addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                        credentials: CtpCredentials { broker_id: "0000".into(),
                            user_id: "investor".into(), password: "test".into() },
                        authentication: None,
                    },
                    exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
                    investor_id: "investor".into(), native_account_id: "funds".into(),
                    connect_timeout: std::time::Duration::from_secs(1), rate_instruments: vec![],
                    settled_trade_fees: vec![], settled_execution_history: None, intent_store: None,
                }).unwrap();
            assert!(client.requires_authoritative_fills());
            assert!(client.retain_unresolved_submissions());
            assert!(!client.provides_bulk_position_coverage(instrument));
            assert!(client.handles_order_venue(instrument.venue));
            assert!(client.submit_order(command()).is_err());
            // No native connection. Register actual capability declarations,
            // not a mock of the authoritative-fill policy.
            engine.borrow_mut().register_client(Box::new(client)).unwrap();
            None
        } else {
            let client = StubExecutionClient::new(scope().client_id, scope().account_id,
                Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
            let submitted_ids = client.submitted_order_ids();
            engine.borrow_mut().register_client(Box::new(client)).unwrap();
            Some(submitted_ids)
        };
        let config = ExecutionManagerConfig {
            trader_id: scope().trader_id, generate_missing_orders: false,
            filter_unclaimed_external: true, ..Default::default()
        };
        let mut manager = ExecutionManager::new(clock.clone(), cache.clone(), config.clone()).unwrap();
        if runtime && actual_client {
            // Negative control bypasses the adapter's full-report builder
            // intentionally: test the upstream runtime authoritative policy.
            let mut incomplete = ExecutionMassStatus::new(scope().client_id,
                scope().account_id, Venue::from("CTP"), projected.ts_init, None);
            incomplete.add_order_reports(projected.order_reports().into_values().collect());
            dispatch_runtime(&incomplete);
            {
                let cache = cache.borrow();
                for identity in [&first, &second] {
                    let order = cache.order(&identity.client_order_id).unwrap();
                    assert_eq!(order.status(), OrderStatus::Accepted);
                    assert!(order.filled_qty().as_decimal().is_zero());
                    assert!(order.trade_ids().is_empty());
                    assert!(cache.position_id(&identity.client_order_id).is_none());
                }
            }
            assert!(portfolio.net_position(&instrument).is_zero());
            assert!(recovery.verify_applied(&cache.borrow()).is_err());
        }
        if runtime {
            dispatch_runtime(projected);
        } else {
            let result = manager.reconcile_execution_mass_status(projected, &engine);
            assert!(result.external_orders.is_empty());
            assert_eq!(result.events.iter().filter(|e| matches!(e, OrderEventAny::Filled(_))).count(), 2);
        }

        let verify = || {
            let cache = cache.borrow();
            let mut ids = Vec::new();
            for (identity, strategy, trade) in [(&first, facts().strategy_id, "73"),
                (&second, second_facts.strategy_id, "74")] {
                let order = cache.order(&identity.client_order_id).unwrap();
                let trade_id = TradeId::new_checked(format!("{instrument}:20261201:{trade}")).unwrap();
                assert_eq!(order.status(), OrderStatus::Filled);
                assert_eq!(order.strategy_id(), strategy);
                let lots = if trade == "73" { first_lots } else { 1 };
                assert_eq!(order.filled_qty(), Quantity::from(lots as u64));
                assert_eq!(order.trade_ids(), vec![&trade_id]);
                let id = *cache.position_id(&identity.client_order_id).unwrap();
                assert_ne!(id, aggregate_id);
                let position = cache.position(&id).unwrap();
                assert_eq!(position.strategy_id, strategy);
                assert_eq!(position.account_id, scope().account_id);
                assert_eq!(position.opening_order_id, identity.client_order_id);
                assert_eq!(position.quantity, Quantity::from(lots as u64));
                assert_eq!(position.side, PositionSide::Long);
                assert_eq!(position.events.len(), 1);
                assert_eq!(position.events[0].trade_id, trade_id);
                assert_eq!(position.events[0].commission,
                    Some(Money::from_decimal_exact(Decimal::new(318, 2), currency).unwrap()));
                ids.push(id);
            }
            assert_ne!(ids[0], ids[1]);
            let open = cache.positions_open_refs(None, Some(&instrument), None,
                Some(&scope().account_id), None);
            assert_eq!(open.len(), 2);
            assert_eq!(open.iter().map(|p| p.signed_decimal_qty()).sum::<Decimal>(),
                aggregate.signed_decimal_qty);
            ids
        };
        let ids = verify();
        assert_eq!(portfolio.net_position(&instrument), Decimal::from(first_lots + 1));
        recovery.verify_applied(&cache.borrow()).unwrap();
        assert!(verify_directional_inventory(&cache.borrow(), native).is_ok());
        // Equal net quantity is not equal physical inventory: add one long
        // and one short to the broker side, leaving net exposure unchanged.
        let mut net_equal = ExecutionMassStatus::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), native.ts_init, None);
        net_equal.add_position_reports(vec![
            PositionStatusReport::new(scope().account_id, instrument, PositionSide::Long,
                Quantity::from(first_lots as u64 + 2), native.ts_init, native.ts_init, None, None, None),
            PositionStatusReport::new(scope().account_id, instrument, PositionSide::Short,
                Quantity::from(1), native.ts_init, native.ts_init, None, None, None),
        ]);
        assert!(verify_directional_inventory(&cache.borrow(), &net_equal).is_err());
        let absent = ExecutionMassStatus::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), native.ts_init, None);
        assert!(verify_directional_inventory(&cache.borrow(), &absent).is_err());
        let mut fresh = ExecutionManager::new(clock.clone(), cache.clone(), config.clone()).unwrap();
        if runtime {
            dispatch_runtime(projected);
        } else {
            let replay = fresh.reconcile_execution_mass_status(projected, &engine);
            assert!(replay.events.is_empty());
            assert!(replay.external_orders.is_empty());
        }
        assert_eq!(verify(), ids);
        assert_eq!(portfolio.net_position(&instrument), Decimal::from(first_lots + 1));
        assert!(submitted_ids.as_ref().is_none_or(|ids| ids.borrow().is_empty()));

        let day = if rollover { "20261202" } else { "20261201" };
        let offset = if rollover { Offset::CloseYesterday } else { Offset::CloseToday };
        let raw_offset = if normalized { Offset::Close } else { offset };
        let archive = if rollover {
            use crate::config::CtpSettledExecutionHistory;
            let archive = CtpSettledExecutionHistory { for_trading_day: day.into(), report: native.clone() };
            let carried = || {
                let (mut batch, _) = open_batch();
                batch.login_trading_day = day.into();
                batch.orders.clear();
                batch.trades.clear();
                batch.positions[0].trading_day = day.into();
                batch.positions[0].bucket = Some(PositionBucket::Yesterday);
                batch.positions[0].today = 0;
                for row in &mut batch.position_details { row.trading_day = day.into(); }
                batch
            };
            let check = |batch, store: &IntentStore, history| virtual_recovery::build_with_history(
                batch, &cache.borrow(), scope().client_id, scope().account_id, &[], store,
                &[CtpExchange::Shfe], history);
            // A prior-day Core order is not sufficient proof of its native
            // association. Verify and persist the original day binding.
            assert!(check(carried(), &store, Some(&archive)).is_err());
            assert!(store.import_settled_history(&cache.borrow(), &archive, &[CtpExchange::Shfe]).is_err());
            assert!(store.load_settled_history(day).unwrap().is_none());
            assert!(recovery.archive_candidate(&cache.borrow(), &mut store, &[CtpExchange::Shfe], "20261201").is_err());
            let archive = recovery.archive_candidate(&cache.borrow(), &mut store, &[CtpExchange::Shfe], day).unwrap();
            // Candidate production does not commit settlement. A distinct
            // explicitly confirmed import is the trust boundary.
            assert!(store.load_settled_history(day).unwrap().is_none());
            assert_eq!(archive.report, *native);
            let mut bounded = archive.clone();
            bounded.report.set_report_window(Some(0.into()), true);
            assert!(store.import_settled_history(&cache.borrow(), &bounded, &[CtpExchange::Shfe]).is_err());
            store.import_settled_history(&cache.borrow(), &archive, &[CtpExchange::Shfe]).unwrap();
            store.import_settled_history(&cache.borrow(), &archive, &[CtpExchange::Shfe]).unwrap();
            let mut different = archive.clone();
            different.report.report_id = UUID4::new();
            assert!(store.import_settled_history(&cache.borrow(), &different, &[CtpExchange::Shfe]).is_err());
            assert!(store.load_settled_history("20261203").unwrap().is_none());
            assert!(store.load_settled_history("../invalid").is_err());
            assert!(IntentStore::open(&path, scope()).is_err()); // same account lock
            drop(store);
            store = IntentStore::open(&path, scope()).unwrap();
            let loaded = store.load_settled_history(day).unwrap().unwrap();
            assert_eq!(loaded.report, archive.report);
            assert!(crate::execution::select_settled_history(Some(&loaded), Some(&different)).is_err());
            assert_eq!(crate::execution::select_settled_history(Some(&loaded), Some(&archive)).unwrap().unwrap().report, archive.report);
            let archive = loaded;
            assert!(check(carried(), &store, None).is_err());
            let mut wrong_bucket = carried();
            wrong_bucket.positions[0].bucket = Some(PositionBucket::Today);
            wrong_bucket.positions[0].today = wrong_bucket.positions[0].quantity;
            assert!(check(wrong_bucket, &store, Some(&archive)).is_err());
            let mut wrong_owner = archive.clone();
            let mut orders: Vec<_> = native.order_reports().into_values().collect();
            orders[0].client_order_id = Some(ClientOrderId::from("UNATTRIBUTED"));
            wrong_owner.report = ExecutionMassStatus::new(scope().client_id, scope().account_id,
                Venue::from("CTP"), native.ts_init, None);
            wrong_owner.report.add_order_reports(orders);
            wrong_owner.report.add_fill_reports(native.fill_reports().into_values().flatten().collect());
            wrong_owner.report.add_position_reports(native.position_reports().into_values().flatten().collect());
            assert!(check(carried(), &store, Some(&wrong_owner)).is_err());
            let carried = check(carried(), &store, Some(&archive)).unwrap();
            carried.verify_identities(&cache.borrow(), &store, &[CtpExchange::Shfe]).unwrap();
            carried.verify_applied(&cache.borrow()).unwrap();
            assert_eq!(carried.observed_close_capacity(instrument, CtpPositionSide::Long, PositionBucket::Today).unwrap(), 0);
            assert_eq!(carried.observed_close_capacity(instrument, CtpPositionSide::Long, PositionBucket::Yesterday).unwrap(),
                i64::from(first_lots + 1));
            assert_eq!(verify(), ids);
            Some(archive)
        } else { None };

        // A real Core position index, not the broker aggregate ID, assigns
        // this close. Deliberately make the physical close consume B's lot.
        let mut close = intent();
        close.client_order_id = ClientOrderId::from("CTP-CLOSE-3");
        close.local.order_ref = "29".into();
        close.trading_day = day.into();
        let mut cmd = command();
        cmd.client_order_id = close.client_order_id;
        cmd.order_init.client_order_id = close.client_order_id;
        cmd.order_init.order_side = OrderSide::Sell;
        cmd.order_init.reduce_only = true;
        cmd.order_init.tags = Some(vec![if rollover { "ctp.offset=CLOSE_YESTERDAY".into() }
            else { "ctp.offset=CLOSE_TODAY".into() }]);
        cmd.order_init.price = Some(Price::from("3101"));
        cmd.position_id = Some(ids[0]);
        let close_facts = prepare(&cmd).unwrap();
        store.prepare(close.clone(), &close_facts).unwrap();
        drop(store);
        let mut store = IntentStore::open(&path, scope()).unwrap();
        let submitted = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id, cmd.instrument_id,
            cmd.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
        let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init),
            OrderEventAny::Submitted(submitted)]).unwrap();
        cache.borrow_mut().add_order(order, Some(ids[0]), Some(scope().client_id), false).unwrap();

        {
            let cache = cache.borrow();
            assert!(verify_close_target(&cache, &close_facts, scope().account_id, scope().client_id).is_ok());
            assert!(verify_close_target(&cache, &close_facts, AccountId::from("CTP-OTHER"), scope().client_id).is_err());
            assert!(verify_close_target(&cache, &close_facts, scope().account_id, ClientId::from("OTHER")).is_err());
            let mut wrong = close_facts.clone();
            wrong.strategy_id = second_facts.strategy_id;
            assert!(verify_close_target(&cache, &wrong, scope().account_id, scope().client_id).is_err());
            let mut wrong = close_facts.clone();
            wrong.position_id = Some(ids[1]);
            assert!(verify_close_target(&cache, &wrong, scope().account_id, scope().client_id).is_err());
            let mut wrong = close_facts.clone();
            wrong.side = OrderSide::Buy;
            assert!(verify_close_target(&cache, &wrong, scope().account_id, scope().client_id).is_err());
            let mut wrong = close_facts.clone();
            wrong.quantity = first_lots as i32 + 1;
            assert!(verify_close_target(&cache, &wrong, scope().account_id, scope().client_id).is_err());
        }
        if reservation_check {
            // Two independent active close orders, one lot each, target A.
            // The physical account can cover both, including B's lot, but
            // B's logical quantity cannot authorize an extra close of A.
            let mut store = store;
            let mut other = close.clone();
            other.client_order_id = ClientOrderId::from("CTP-CLOSE-4");
            other.local.order_ref = "30".into();
            let mut cmd = command();
            cmd.client_order_id = other.client_order_id;
            cmd.order_init.client_order_id = other.client_order_id;
            cmd.order_init.order_side = OrderSide::Sell;
            cmd.order_init.reduce_only = true;
            cmd.order_init.tags = Some(vec!["ctp.offset=CLOSE_TODAY".into()]);
            cmd.order_init.price = Some(Price::from("3101"));
            cmd.position_id = Some(ids[0]);
            store.prepare(other.clone(), &prepare(&cmd).unwrap()).unwrap();
            let submitted = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id, cmd.instrument_id,
                cmd.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
            let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init),
                OrderEventAny::Submitted(submitted)]).unwrap();
            cache.borrow_mut().add_order(order, Some(ids[0]), Some(scope().client_id), false).unwrap();
            let (mut batch, fees) = open_batch();
            batch.positions[0].short_frozen = 2;
            for (identity, sys) in [(&close, "125"), (&other, "126")] {
                let mut row = coverage(sys).orders.remove(0);
                row.local = identity.local.clone();
                row.side = Some(CtpOrderSide::Sell);
                row.offset = Some(Offset::CloseToday);
                row.price = Some(Decimal::from(3101));
                batch.orders.push(row);
            }
            let result = virtual_recovery::build(batch, &cache.borrow(), scope().client_id,
                scope().account_id, &fees, &store, &[CtpExchange::Shfe]);
            if first_lots == 1 {
                assert!(matches!(result, Err(err) if err.to_string().contains(
                    "CTP aggregate close demand exceeds Core target")));
            } else {
                let recovery = result.unwrap();
                assert!(recovery.verify_before_apply(&cache.borrow(), &store, &[CtpExchange::Shfe]).is_ok());
                assert_eq!(recovery.observed_close_capacity(instrument, CtpPositionSide::Long,
                    PositionBucket::Today).unwrap(), 1);
                assert_eq!(recovery.observed_close_capacity(instrument, CtpPositionSide::Long,
                    PositionBucket::Yesterday).unwrap(), 0);
                // Capacity before Core applies the native working orders is
                // not yet a candidate for another submission.
                manager.reconcile_execution_mass_status(recovery.report().unwrap(), &engine);
                recovery.verify_applied(&cache.borrow()).unwrap();
                let candidate = |label: &str, target, strategy, yesterday: bool, qty: u64| {
                    let mut cmd = command();
                    cmd.client_order_id = ClientOrderId::from(label);
                    cmd.order_init.client_order_id = cmd.client_order_id;
                    cmd.strategy_id = strategy;
                    cmd.order_init.strategy_id = strategy;
                    cmd.position_id = Some(target);
                    cmd.order_init.order_side = OrderSide::Sell;
                    cmd.order_init.reduce_only = true;
                    cmd.order_init.quantity = Quantity::from(qty);
                    cmd.order_init.tags = Some(vec![if yesterday { "ctp.offset=CLOSE_YESTERDAY".into() }
                        else { "ctp.offset=CLOSE_TODAY".into() }]);
                    let order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init.clone())]).unwrap();
                    cache.borrow_mut().add_order(order, Some(target), Some(scope().client_id), false).unwrap();
                    cmd
                };
                let a = candidate("CTP-NEXT-A", ids[0], facts().strategy_id, false, 1);
                let b = candidate("CTP-NEXT-B", ids[1], second_facts.strategy_id, false, 1);
                let wrong_bucket = candidate("CTP-NEXT-YD", ids[1], second_facts.strategy_id, true, 1);
                let check = |cmd| recovery.verify_new_close(&cache.borrow(), &store, cmd, scope().trader_id, &[CtpExchange::Shfe]);
                assert!(matches!(check(&a), Err(err) if err.to_string().contains("unreserved Core target")));
                assert!(check(&b).is_ok());
                // Core may have dispatched an Initialized order while
                // Submitted is still queued. Never re-use it as a new command.
                cache.borrow_mut().mark_orders_dispatched([b.client_order_id]);
                assert!(matches!(check(&b), Err(err) if err.to_string().contains("undispatched Core initialization")));
                cache.borrow_mut().clear_order_dispatch(&b.client_order_id);
                assert!(check(&b).is_ok());
                assert!(matches!(check(&wrong_bucket), Err(err) if err.to_string().contains("date-bucket capacity")));
                // A durable identity for B invalidates this cut, even before
                // any native send. No second candidate may reuse the proof.
                let mut identity = intent();
                identity.client_order_id = b.client_order_id;
                identity.local.order_ref = "31".into();
                store.prepare(identity, &prepare(&b).unwrap()).unwrap();
                assert!(recovery.verify_new_close(&cache.borrow(), &store, &b,
                    scope().trader_id, &[CtpExchange::Shfe]).is_err());
                assert!(recovery.verify_new_close(&cache.borrow(), &store, &wrong_bucket,
                    scope().trader_id, &[CtpExchange::Shfe]).is_err());
            }
            return;
        }
        let (mut batch, mut fees) = open_batch();
        if rollover {
            batch.login_trading_day = day.into();
            batch.orders.clear();
            batch.trades.clear();
            fees.clear();
            batch.positions[0].trading_day = day.into();
            batch.positions[0].bucket = Some(PositionBucket::Yesterday);
            batch.positions[0].today = 0;
            for row in &mut batch.position_details { row.trading_day = day.into(); }
        }
        let mut closing = coverage("125").orders.remove(0);
        closing.trading_day = day.into();
        closing.insert_date = day.into();
        closing.local = close.local.clone();
        closing.side = Some(CtpOrderSide::Sell);
        closing.offset = Some(raw_offset);
        closing.state = Some(OrderState::Filled);
        closing.order_status = b'0' as i8;
        closing.traded = 1;
        closing.remaining = 0;
        closing.price = Some(Decimal::from(3101));
        closing.insert_time = "09:01:00".into();
        batch.orders.push(closing);
        batch.trades.push(TradeSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "125".into(), trade_id: "75".into(),
            order_ref: close.local.order_ref.clone(), side: Some(CtpOrderSide::Sell),
            offset: Some(raw_offset), speculative: true, quantity: 1,
            price: Some(Decimal::from(3101)), date: day.into(),
            time: "09:01:01".into(), trading_day: day.into(),
        });
        fees.push(CtpSettledTradeFee {
            instrument_id: instrument, trading_day: day.into(), trade_id: "75".into(),
            order_system_id: "125".into(), quantity: 1, price: Decimal::from(3101),
            commission_cny: Decimal::new(318, 2),
        });
        batch.positions[0].quantity -= 1;
        if !rollover { batch.positions[0].today -= 1; }
        let physical_closed = batch.position_details.iter_mut().find(|row| row.trade_id == "74").unwrap();
        physical_closed.remaining = 0;
        physical_closed.closed = 1;
        assert_eq!(batch.position_details.iter().find(|row| row.trade_id == "73").unwrap().remaining,
            first_lots as i32);

        if normalized {
            use super::super::reconciliation::{resolve_terminal_close_yesterday, trade_report, order_report};
            let check = |batch: &ExecutionCoverage| store.verified_orders_with_history(
                batch, &cache.borrow(), scope().client_id, scope().account_id,
                &[CtpExchange::Shfe], archive.as_ref().map(|h| &h.report), None);
            assert!(check(&batch).is_ok());
            assert!(store.verified_orders(&batch, &cache.borrow(), scope().client_id,
                scope().account_id, &[CtpExchange::Shfe]).is_err());
            // A same-day opening that was subsequently closed can be hidden
            // by the final position. Complete history, not current Today=0,
            // is what excludes the competing economic interpretation.
            let (mut opening, _) = open_batch();
            let mut extra = opening.trades.pop().unwrap();
            extra.trading_day = day.into();
            extra.date = day.into();
            batch.trades.push(extra);
            assert!(check(&batch).is_err());
            batch.trades.pop();
            batch.positions[0].bucket = Some(PositionBucket::Today);
            batch.positions[0].today = batch.positions[0].quantity;
            assert!(check(&batch).is_err());
            batch.positions[0].bucket = Some(PositionBucket::Yesterday);
            batch.positions[0].today = 0;
            batch.orders[0].state = Some(OrderState::Partial);
            assert!(resolve_terminal_close_yesterday(&batch, &batch.orders[0]).is_err());
            batch.orders[0].state = Some(OrderState::Filled);
            let observed = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
            let report = order_report(&batch.orders[0], scope().account_id, observed, &cache.borrow()).unwrap();
            assert!(trade_report(&batch.trades[0], &batch.orders[0], &report, &fees[0], &cache.borrow(), observed).is_err());
            assert_eq!(batch.orders[0].offset, Some(Offset::Close));
            assert_eq!(batch.trades[0].offset, Some(Offset::Close));

            // Observe exactly the raw normalized terminal group while it
            // remains unacknowledged. Reuse the original archive, logical
            // positions and independent inventory proof. No admission or
            // raw callback rewrite follows from the successful inspection.
            use crate::ctp_api::{ObservationCoverage, PrivateBatch};
            let health = TraderHealth::for_test();
            let retained = PrivateBatch::for_order_trades_test(health.clone(),
                vec![(observed, InvestorRow::order_for_test(batch.orders[0].clone(),
                    "0000", "investor", "funds", "125"))],
                vec![(observed, InvestorRow::trade_for_test(batch.trades[0].clone(),
                    "0000", "investor"))]);
            let make_coverage = || {
                let mut coverage = ExecutionCoverage::for_test(day.into(), batch.positions.clone(),
                    batch.orders.clone(), batch.trades.clone(), health.clone())
                    .with_account_for_test("0000", "investor", "funds");
                coverage.position_details = batch.position_details.clone();
                coverage
            };
            let mut omitted = make_coverage();
            omitted.trades.clear();
            assert!(ObservationCoverage::from_retained_for_test(omitted, &retained).is_err());
            let mut mismatch = make_coverage();
            mismatch.orders[0].price = Some(Decimal::from(3102));
            assert!(ObservationCoverage::from_retained_for_test(mismatch, &retained).is_err());
            let mut duplicate = make_coverage();
            duplicate.trades.push(duplicate.trades[0].clone());
            assert!(ObservationCoverage::from_retained_for_test(duplicate, &retained).is_err());
            let verify = |coverage: &ExecutionCoverage| {
                assert!(coverage.ensure_admission().is_err());
                virtual_recovery::verify_observation(coverage, &cache.borrow(), scope().client_id,
                    scope().account_id, &fees, &store, &[CtpExchange::Shfe], archive.as_ref())
            };
            let mut wrong_bucket = make_coverage();
            wrong_bucket.positions[0].bucket = Some(PositionBucket::Today);
            wrong_bucket.positions[0].today = wrong_bucket.positions[0].quantity;
            let bad = ObservationCoverage::from_retained_for_test(wrong_bucket, &retained).unwrap();
            assert!(bad.inspect(&retained, verify).is_err());
            let observation = ObservationCoverage::from_retained_for_test(make_coverage(), &retained).unwrap();
            observation.inspect(&retained, verify).unwrap();
            observation.inspect(&retained, |coverage| {
                assert!(store.bind_from_coverage(close.client_order_id, coverage, &cache.borrow(),
                    &[CtpExchange::Shfe]).is_err());
                Ok(())
            }).unwrap();
            let (at, row) = retained.order_trade_progression().unwrap();
            assert!(store.project_private_order(row, at, &health, &cache.borrow(), &[CtpExchange::Shfe]).is_err());
            assert_eq!(row.order().offset, Some(Offset::Close));
            assert_eq!(cache.borrow().order(&close.client_order_id).unwrap().status(), OrderStatus::Submitted);
            assert!(store.bound_venue_id(close.client_order_id).unwrap().is_none());
            health.mark_private_update_for_test();
            assert!(observation.verify_group(&retained).is_err());
        }
        // Rebuild a full report, including already applied openings and
        // the newly attributed close. The previous manual selection is gone.
        let recovery = virtual_recovery::build_with_history(batch, &cache.borrow(), scope().client_id,
            scope().account_id, &fees, &store, &[CtpExchange::Shfe], archive.as_ref()).unwrap();
        let native = recovery.physical();
        let venue_id = order_id(instrument, day, "125").unwrap();
        assert!(ensure_cache_covered(&cache.borrow(), native).is_err());
        assert!(recovery.verify_applied(&cache.borrow()).is_err());
        let native_positions = native.position_reports();
        let aggregate = &native_positions[&instrument][0];
        assert_eq!(aggregate.signed_decimal_qty, Decimal::from(first_lots));
        let projected = recovery.report().unwrap();
        assert_eq!(projected.order_reports().len(), 3);
        assert_eq!(projected.fill_reports().values().flatten().count(), 3);

        if runtime {
            dispatch_runtime(projected);
        } else {
            let result = fresh.reconcile_execution_mass_status(projected, &engine);
            assert!(result.external_orders.is_empty());
            assert_eq!(result.events.iter().filter(|e| matches!(e, OrderEventAny::Filled(_))).count(), 1);
        }
        let verify_close = || {
            let cache = cache.borrow();
            let order = cache.order(&close.client_order_id).unwrap();
            let trade_id = TradeId::new_checked(format!("{instrument}:{day}:75")).unwrap();
            assert_eq!(order.status(), OrderStatus::Filled);
            assert_eq!(order.strategy_id(), first_facts.strategy_id);
            assert_eq!(order.venue_order_id(), Some(venue_id));
            assert_eq!(order.trade_ids(), vec![&trade_id]);
            assert_eq!(cache.position_id(&close.client_order_id), Some(&ids[0]));
            let target = cache.position(&ids[0]).unwrap();
            let untouched = cache.position(&ids[1]).unwrap();
            assert_eq!(target.strategy_id, first_facts.strategy_id);
            assert_eq!(target.quantity, Quantity::from((first_lots - 1) as u64));
            assert_eq!(target.is_closed(), first_lots == 1);
            assert_eq!(target.events.len(), 2);
            assert_eq!(target.events[1].trade_id, trade_id);
            assert_eq!(target.events[1].commission,
                Some(Money::from_decimal_exact(Decimal::new(318, 2), currency).unwrap()));
            assert_eq!(untouched.strategy_id, second_facts.strategy_id);
            assert_eq!(untouched.quantity, Quantity::from(1));
            assert_eq!(untouched.events.len(), 1);
            assert_eq!(untouched.events[0].trade_id, TradeId::new_checked(format!("{instrument}:20261201:74")).unwrap());
            let open = cache.positions_open_refs(None, Some(&instrument), None, Some(&scope().account_id), None);
            assert_eq!(open.len(), if first_lots == 1 { 1 } else { 2 });
            assert_eq!(open.iter().map(|p| p.signed_decimal_qty()).sum::<Decimal>(),
                aggregate.signed_decimal_qty);
        };
        verify_close();
        assert_eq!(portfolio.net_position(&instrument), Decimal::from(first_lots));
        recovery.verify_applied(&cache.borrow()).unwrap();
        assert!(verify_directional_inventory(&cache.borrow(), native).is_ok());
        if first_lots == 1 {
            assert!(verify_close_target(&cache.borrow(), &close_facts, scope().account_id, scope().client_id).is_err());
        }
        let mut fresh = ExecutionManager::new(clock, cache.clone(), config).unwrap();
        if runtime {
            dispatch_runtime(projected);
        } else {
            let replay = fresh.reconcile_execution_mass_status(projected, &engine);
            assert!(replay.events.is_empty());
            assert!(replay.external_orders.is_empty());
        }
        verify_close();
        assert_eq!(portfolio.net_position(&instrument), Decimal::from(first_lots));
        recovery.verify_applied(&cache.borrow()).unwrap();
        assert!(verify_directional_inventory(&cache.borrow(), native).is_ok());
        if rollover {
            let next = recovery.archive_candidate(&cache.borrow(), &mut store, &[CtpExchange::Shfe], "20261203").unwrap();
            assert_eq!(next.report.order_reports().len(), 3);
            assert_eq!(next.report.fill_reports().values().flatten().count(), 3);
            assert_eq!(store.bound_venue_id(close.client_order_id).unwrap(), Some(venue_id));
            assert!(store.load_settled_history("20261203").unwrap().is_none());
            // A previously accepted archive cannot be re-imported over
            // later activity, even if the earlier content is identical.
            assert!(store.import_settled_history(&cache.borrow(), archive.as_ref().unwrap(), &[CtpExchange::Shfe]).is_err());
            // Exercise the actual explicit offline import API, not just the
            // internal persistence helper. The account lock is released.
            use crate::config::{CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig,
                CtpIntentStoreConfig, CtpTraderConfig};
            use crate::execution::CtpExecutionClient;
            use nautilus_common::{cache::CacheView, clients::ExecutionClient};
            use std::{sync::atomic::Ordering, time::Duration};
            let config = CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig { library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                    credentials: CtpCredentials { broker_id: "0000".into(), user_id: "investor".into(), password: "test".into() },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
                investor_id: "investor".into(), native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(2), rate_instruments: vec![],
                settled_trade_fees: vec![], settled_execution_history: None,
                intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: path.clone() }),
            };
            assert!(config.import_settled_execution_history(scope().trader_id, scope().client_id,
                &cache.borrow(), &next).is_err()); // lock still held
            drop(store);
            config.import_settled_execution_history(scope().trader_id, scope().client_id, &cache.borrow(), &next).unwrap();
            let store = IntentStore::open(&path, scope()).unwrap();
            let next = store.load_settled_history("20261203").unwrap().unwrap();
            let (mut following, _) = open_batch();
            following.login_trading_day = "20261203".into();
            following.orders.clear();
            following.trades.clear();
            following.positions[0].trading_day = "20261203".into();
            following.positions[0].bucket = Some(PositionBucket::Yesterday);
            following.positions[0].today = 0;
            following.positions[0].quantity = first_lots as i32;
            for detail in &mut following.position_details {
                detail.trading_day = "20261203".into();
                if detail.trade_id == "74" { detail.remaining = 0; detail.closed = 1; }
            }
            assert_eq!(next.report.order_reports().len(), 3);
            drop(store);
            // The actual CtpExecutionClient must load the archive from the
            // owner directory on native TradingDay; static config is empty.
            // Only the native query channel is simulated here.
            let mut client = CtpExecutionClient::new(scope().trader_id, scope().client_id,
                CacheView::new(cache.clone()), config).unwrap();
            client.acquire_intent_owner().unwrap();
            let (queries, mut requests) = tokio::sync::mpsc::channel(1);
            client.worker_requests = Some(queries);
            client.generation.store(1, Ordering::Release);
            let health = TraderHealth::for_test();
            *client.health.lock().unwrap() = Some(health.clone());
            let mut coverage = ExecutionCoverage::for_test("20261203".into(), following.positions,
                following.orders, following.trades, health).with_account_for_test("0000", "investor", "funds");
            coverage.position_details = following.position_details;
            let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
                let super::super::session::WorkerRequest::Coverage(request) = requests.recv().await.unwrap()
                    else { panic!("unexpected archive recovery request") };
                assert_eq!(request.generation, 1);
                assert!(request.response.send(Ok(coverage)).is_ok());
            });
            let report = report.unwrap().unwrap();
            assert_eq!(report.order_reports().len(), 3);
            assert_eq!(report.fill_reports().values().flatten().count(), 3);
            assert!(report.position_reports().is_empty()); // no synthetic Core positions
            client.verify_current_recovery().unwrap();
            verify_close();
            assert!(client.submit_order(command()).is_err());
            client.disconnect().await.unwrap();
            // An interrupted archive write is not a committed report and
            // must never be ignored on reopening the account owner.
            sync_document(&path.join(HISTORY_PENDING), &serde_json::json!({"incomplete":true})).unwrap();
            assert!(IntentStore::open(&path, scope()).is_err());
        }
        assert!(submitted_ids.as_ref().is_none_or(|ids| ids.borrow().is_empty()));
    }

    #[test]
    fn virtual_recovery_rejects_stale_coverage_even_after_successful_core_apply() {
        use std::{cell::RefCell, rc::Rc};
        use nautilus_common::clock::{Clock, VirtualClock};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
        use nautilus_model::{enums::OmsType, identifiers::Venue};
        use crate::{common::enums::CtpExchange, ctp_api::TraderHealth};
        use super::super::reconciliation::virtual_recovery;

        for disconnect in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let path = parent.path().join("account");
            let mut store = IntentStore::initialize(&path, scope()).unwrap();
            store.prepare(intent(), &facts()).unwrap();
            let health = TraderHealth::for_test();
            let batch = || ExecutionCoverage::for_test("20261201".into(), vec![],
                coverage("123").orders, vec![], health.clone())
                .with_account_for_test("0000", "investor", "funds");
            let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, true)));
            let recovery = virtual_recovery::build(batch(), &cache.borrow(), scope().client_id,
                scope().account_id, &[], &store, &[CtpExchange::Shfe]).unwrap();
            assert!(recovery.verify_applied(&cache.borrow()).is_err());
            recovery.verify_before_apply(&cache.borrow(), &store, &[CtpExchange::Shfe]).unwrap();
            // Even with unchanged native evidence, current Core strategy
            // routing may no longer support the proposed virtual projection.
            cache.borrow_mut().set_strategy_oms_type(facts().strategy_id, OmsType::Netting);
            assert!(recovery.verify_before_apply(&cache.borrow(), &store, &[CtpExchange::Shfe]).is_err());
            cache.borrow_mut().set_strategy_oms_type(facts().strategy_id, OmsType::Hedging);
            recovery.verify_before_apply(&cache.borrow(), &store, &[CtpExchange::Shfe]).unwrap();
            let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
            let _portfolio = test_portfolio(clock.clone(), cache.clone());
            let engine = RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None));
            let client = StubExecutionClient::new(scope().client_id, scope().account_id,
                Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
            let submitted = client.submitted_order_ids();
            engine.borrow_mut().register_client(Box::new(client)).unwrap();
            let config = ExecutionManagerConfig {
                trader_id: scope().trader_id, filter_unclaimed_external: true,
                generate_missing_orders: false, ..Default::default()
            };
            let mut manager = ExecutionManager::new(clock, cache.clone(), config).unwrap();
            manager.reconcile_execution_mass_status(recovery.report().unwrap(), &engine);
            recovery.verify_applied(&cache.borrow()).unwrap();
            // Same unchanged Core, but private callback or disconnection
            // invalidates the native evidence. No recovery receipt is valid.
            if disconnect { health.invalidate_for_test(); }
            else { health.mark_private_update_for_test(); }
            assert!(recovery.report().is_err());
            assert!(recovery.verify_applied(&cache.borrow()).is_err());
            assert!(virtual_recovery::build(batch(), &cache.borrow(), scope().client_id,
                scope().account_id, &[], &store, &[CtpExchange::Shfe]).is_err());
            assert!(submitted.borrow().is_empty());
        }
    }

    #[test]
    fn virtual_recovery_refuses_unattributed_native_order() {
        use crate::common::enums::CtpExchange;
        use super::super::reconciliation::virtual_recovery;
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        let cache = core_cache(scope().client_id, scope().account_id, true);
        let mut batch = coverage("123");
        let mut foreign = coverage("124");
        foreign.orders[0].local.order_ref = "28".into();
        batch.orders.extend(foreign.orders);
        let error = virtual_recovery::build(batch, &cache, scope().client_id,
            scope().account_id, &[], &store, &[CtpExchange::Shfe]).err().unwrap();
        assert!(error.to_string().contains("Unattributed CTP order"));
    }

    #[rstest::rstest]
    #[case(false, false, false)]
    #[case(true, false, false)]
    #[case(false, true, false)]
    #[case(true, true, false)]
    #[case(false, true, true)]
    #[tokio::test]
    async fn private_snapshot_handoff_requires_real_core_application(
        #[case] invalidate_during_apply: bool, #[case] queued: bool, #[case] timeout: bool,
    ) {
        use std::{cell::RefCell, rc::Rc, time::Duration, sync::atomic::Ordering};
        use nautilus_common::{cache::CacheView, clients::ExecutionClient, clock::{Clock, VirtualClock}};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_model::{enums::{OmsType, OrderStatus}, identifiers::Venue, orders::Order};
        use crate::{common::enums::CtpExchange,
            config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig, CtpIntentStoreConfig},
            ctp_api::PrivateBatch,
            execution::{CtpExecutionClient, PrivateOrderOutcome, session::WorkerRequest}};

        let parent = tempfile::tempdir().unwrap();
        let directory = parent.path().join("account");
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library: "unused".into(), addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "0000".into(), user_id: "investor".into(), password: "test".into(),
                },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe],
            account_id: scope().account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
            settled_trade_fees: vec![], settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: directory.clone() }),
        };
        let mut store = IntentStore::initialize(&directory, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        drop(store);
        let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, true)));
        let runner = nautilus_live::runner::AsyncRunner::new();
        runner.bind_senders();
        let mut channels = runner.take_channels();
        let mut client = CtpExecutionClient::new(scope().trader_id, scope().client_id,
            CacheView::new(cache.clone()), config).unwrap();
        client.acquire_intent_owner().unwrap();
        let health = TraderHealth::for_test();
        *client.health.lock().unwrap() = Some(health.clone());
        client.generation.store(1, Ordering::Release);
        let (sender, mut requests) = tokio::sync::mpsc::channel(1);
        client.worker_requests = Some(sender);
        let row = InvestorRow::order_for_test(coverage("123").orders.remove(0),
            "0000", "investor", "funds", "   123");
        let batch = PrivateBatch::for_order_test(health.clone(),
            1_800_000_000_000_000_000_u64.into(), row);

        // The SDK/TraderEvents path has its own callback-ingress tests.
        // Substitute only the bounded request responder here; actual Core
        // lifecycle processing, cache and Portfolio are used below.
        let (result, ()) = tokio::join!(client.request_private_batch(), async {
            let WorkerRequest::PrivateSnapshot { generation, wait_for_activity, after_revision, response } = requests.recv().await.unwrap()
                else { panic!("unexpected coverage request") };
            assert!(!wait_for_activity && after_revision.is_none());
            assert_eq!(generation, 1);
            assert!(response.send(Ok(batch)).is_ok());
        });
        let (epoch, batch) = result.unwrap();
        assert!(client.is_connected());
        assert!(!client.has_current_account_evidence());
        assert!(client.apply_private_order_batch(2, &batch, |_| panic!("wrong epoch dispatched")).is_err());
        // Dispatch success with no application must not become a receipt.
        assert!(client.apply_private_order_batch(epoch, &batch, |_| {}).is_err());
        assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Submitted);
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = Rc::new(RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None)));
        ExecutionEngine::register_msgbus_handlers(&engine);
        let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        let submitted = stub.submitted_order_ids();
        engine.borrow_mut().register_client(Box::new(stub)).unwrap();
        if timeout {
            let result = client.enqueue_private_order_batch(epoch, &batch).await;
            assert!(result.is_err());
            assert!(client.pending_order_application.is_some());
            assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Submitted);
            // The original queued event still exists. A timeout is not
            // permission to enqueue another event with a new ID.
            assert!(client.enqueue_private_order_batch(epoch, &batch).await.is_err());
            let message = channels.exec_evt_rx.try_recv().expect("late order event");
            nautilus_live::runner::AsyncRunner::dispatch_exec_event(message);
            assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Accepted);
            assert!(client.pending_order_application.is_some());
            assert!(matches!(channels.exec_evt_rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
            client.disconnect().await.unwrap();
            return;
        }
        let applied = if queued {
            // Drive the actual upstream execution queue on the Core thread.
            // The event may have been enqueued but has not been applied yet.
            let (result, ()) = tokio::join!(
                client.enqueue_private_order_batch(epoch, &batch),
                async {
                    let message = channels.exec_evt_rx.recv().await.expect("queued order event");
                    assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Submitted);
                    nautilus_live::runner::AsyncRunner::dispatch_exec_event(message);
                    assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Accepted);
                    if invalidate_during_apply {
                        health.mark_private_update_for_test();
                    }
                }
            );
            result
        } else {
            client.apply_private_order_batch(epoch, &batch, |event| {
                engine.borrow_mut().process(&event);
                if invalidate_during_apply {
                    health.mark_private_update_for_test();
                }
            })
        };
        assert_eq!(cache.borrow().order(&intent().client_order_id).unwrap().status(), OrderStatus::Accepted);
        if invalidate_during_apply {
            assert!(applied.is_err());
            // New native facts make the batch stale, not the confirmed event.
            assert!(client.pending_order_application.is_none());
            assert!(client.apply_private_order_batch(epoch, &batch, |_| panic!("stale batch dispatched")).is_err());
        } else {
            assert_eq!(applied.unwrap(), PrivateOrderOutcome::Applied);
            assert_eq!(client.apply_private_order_batch(epoch, &batch, |_| panic!("duplicate event dispatched")).unwrap(),
                PrivateOrderOutcome::Unchanged);
        }
        assert!(submitted.borrow().is_empty());
        assert!(client.submit_order(command()).is_err());
        assert!(!client.has_current_account_evidence());
        health.invalidate_for_test();
        assert!(client.apply_private_order_batch(epoch, &batch, |_| panic!("invalid generation dispatched")).is_err());
        client.disconnect().await.unwrap();
    }

    #[rstest::rstest]
    #[case::exact_fee(true, false, false, false, 0, false, "")]
    #[case::missing_fee(false, false, false, false, 0, false, "")]
    #[case::conflicting_duplicate(true, true, false, false, 0, false, "")]
    #[case::full_fill_overtakes_cancel(true, false, true, false, 0, false, "")]
    #[case::partial_fill_before_cancel(true, false, true, true, 0, false, "")]
    #[case::close_today_full(true, false, false, false, 1, false, "")]
    #[case::close_yesterday_full(true, false, false, false, 1, true, "")]
    #[case::close_fill_overtakes_cancel(true, false, true, false, 1, false, "")]
    #[case::close_partial_before_cancel(true, false, true, true, 2, false, "")]
    #[case::close_missing_fee(false, false, false, false, 1, false, "")]
    #[case::close_wrong_target_side(true, false, false, false, -1, false, "")]
    #[case::missing_fee_wrong_price(false, false, false, false, 0, false, "price")]
    #[case::missing_fee_wrong_quantity(false, false, false, false, 0, false, "quantity")]
    #[case::missing_fee_wrong_time(false, false, false, false, 0, false, "time")]
    #[case::missing_fee_wrong_close_target(false, false, false, false, -1, false, "")]
    #[case::unknown_open_then_authoritative_fee(false, false, false, false, 0, false, "none-first")]
    #[case::unknown_close_then_authoritative_fee(false, false, false, false, 1, false, "none-first")]
    #[tokio::test]
    async fn mixed_private_fill_uses_actual_core_order_and_position(
        #[case] has_fee: bool, #[case] conflict: bool,
        #[case] pending_cancel: bool, #[case] partial_cancel: bool,
        #[case] seed_lots: i32, #[case] yesterday: bool, #[case] fee_fault: &str,
    ) -> Result<()> {
        use std::{cell::RefCell, rc::Rc, time::Duration, sync::atomic::Ordering};
        use nautilus_common::{cache::CacheView, clients::ExecutionClient, clock::{Clock, VirtualClock}};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::runner::AsyncRunner;
        use nautilus_model::{enums::{LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType},
            events::{OrderAccepted, OrderEventAny, OrderFilled, OrderPendingCancel, OrderSubmitted},
            identifiers::{TradeId, Venue}, orders::{Order, OrderAny}, types::{Currency, Money, Price, Quantity}};
        use rust_decimal::Decimal;
        use crate::{common::enums::CtpExchange,
            config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig,
                CtpIntentStoreConfig, CtpSettledTradeFee},
            ctp_api::{CtpOrderSide, Offset, OrderState, PrivateBatch, TradeSnapshot},
            execution::{CtpExecutionClient, PrivateOrderOutcome}};
        let parent = tempfile::tempdir()?;
        let directory = parent.path().join("account");
        let mut store = IntentStore::initialize(&directory, scope())?;
        let mut cmd = command();
        if partial_cancel { cmd.order_init.quantity = Quantity::from(2_u64); }
        let closing = seed_lots != 0;
        let offset = if !closing { Offset::Open } else if yesterday { Offset::CloseYesterday }
            else { Offset::CloseToday };
        if closing {
            cmd.order_init.order_side = OrderSide::Sell;
            cmd.order_init.reduce_only = true;
            cmd.order_init.tags = Some(vec![if yesterday { "ctp.offset=CLOSE_YESTERDAY".into() }
                else { "ctp.offset=CLOSE_TODAY".into() }]);
        }
        let fee = CtpSettledTradeFee {
            instrument_id: facts().instrument_id, trading_day: "20261201".into(),
            trade_id: "73".into(), order_system_id: "123".into(),
            quantity: 1, price: Decimal::from(3100), commission_cny: Decimal::new(318, 2),
        };
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library: "unused".into(), addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "investor".into(), password: "test".into() },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(2), rate_instruments: vec![],
            settled_trade_fees: if has_fee { vec![fee.clone()] } else { vec![] }, settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory }),
        };
        let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, false)));
        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = Rc::new(RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None)));
        ExecutionEngine::register_msgbus_handlers(&engine);
        let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        let submitted = stub.submitted_order_ids();
        engine.borrow_mut().register_client(Box::new(stub))?;
        if closing {
            // Establish the original strategy position through actual Core
            // events. No synthetic physical bucket or account freshness.
            let mut seed = command();
            seed.client_order_id = ClientOrderId::from("CTP-SEED-OPEN");
            seed.order_init.client_order_id = seed.client_order_id;
            seed.order_init.quantity = Quantity::from(seed_lots.unsigned_abs() as u64);
            if seed_lots < 0 { seed.order_init.order_side = OrderSide::Sell; }
            let side = seed.order_init.order_side;
            let qty = seed.order_init.quantity;
            let accepted_at: UnixNanos = 1.into();
            let filled_at: UnixNanos = 2.into();
            let venue = order_id(seed.instrument_id, "20261201", "122")?;
            let seed_order = OrderAny::from_events(vec![
                OrderEventAny::Initialized(seed.order_init),
                OrderEventAny::Submitted(OrderSubmitted::new(seed.trader_id, seed.strategy_id,
                    seed.instrument_id, seed.client_order_id, scope().account_id,
                    UUID4::new(), 0.into(), 0.into()))])?;
            cache.borrow_mut().add_order(seed_order, None, Some(scope().client_id), false)?;
            engine.borrow_mut().process(&OrderEventAny::Accepted(OrderAccepted::new(
                seed.trader_id, seed.strategy_id, seed.instrument_id, seed.client_order_id,
                venue, scope().account_id, UUID4::new(), accepted_at, accepted_at, false)));
            engine.borrow_mut().process(&OrderEventAny::Filled(OrderFilled::new(
                seed.trader_id, seed.strategy_id, seed.instrument_id, seed.client_order_id,
                venue, scope().account_id, TradeId::from("CTP-SEED-TRADE"), side,
                OrderType::Limit, qty, Price::from("3100"), Currency::CNY(),
                LiquiditySide::NoLiquiditySide, UUID4::new(), filled_at, filled_at, false,
                None, Some(Money::zero(Currency::CNY())), None)));
            cmd.position_id = Some(*cache.borrow().position_id(&seed.client_order_id)
                .context("Missing seed Core position")?);
        }
        store.prepare(intent(), &prepare(&cmd)?)?;
        drop(store);
        let target = cmd.position_id;
        let submitted_event = OrderSubmitted::new(cmd.trader_id, cmd.strategy_id, cmd.instrument_id,
            cmd.client_order_id, scope().account_id, UUID4::new(), 0.into(), 0.into());
        let original = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init),
            OrderEventAny::Submitted(submitted_event)])?;
        cache.borrow_mut().add_order(original, target, Some(scope().client_id), false)?;
        let runner = AsyncRunner::new();
        runner.bind_senders();
        let mut channels = runner.take_channels();
        let mut client = CtpExecutionClient::new(scope().trader_id, scope().client_id, CacheView::new(cache.clone()), config)?;
        client.acquire_intent_owner()?;
        let health = TraderHealth::for_test();
        *client.health.lock().unwrap() = Some(health.clone());
        client.generation.store(1, Ordering::Release);
        let now: UnixNanos = 1_800_000_000_000_000_000_u64.into();
        let mut native = coverage("123").orders.remove(0);
        native.state = Some(if partial_cancel { OrderState::Canceled } else { OrderState::Filled });
        native.order_status = if partial_cancel { b'5' as i8 } else { b'0' as i8 };
        native.quantity = if partial_cancel { 2 } else { 1 };
        native.traded = 1;
        native.side = Some(if closing { CtpOrderSide::Sell } else { CtpOrderSide::Buy });
        native.offset = Some(offset);
        native.remaining = if partial_cancel { 1 } else { 0 };
        if partial_cancel { native.cancel_time = "09:01:00".into(); }
        let order = InvestorRow::order_for_test(native, "0000", "investor", "funds", "   123");
        let trade = |price| InvestorRow::trade_for_test(TradeSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "123".into(),
            trade_id: "73".into(), order_ref: intent().local.order_ref,
            side: Some(if closing { CtpOrderSide::Sell } else { CtpOrderSide::Buy }),
            offset: Some(offset), speculative: true, quantity: if fee_fault == "quantity" { 2 } else { 1 }, price: Some(price),
            date: "20261201".into(), time: if fee_fault == "time" { "08:59:59".into() } else { "09:00:01".into() },
            trading_day: "20261201".into(),
        }, "0000", "investor");
        let trade_price = if fee_fault == "price" { 3101 } else { 3100 };
        let batch = PrivateBatch::for_order_trades_test(health.clone(), vec![(now, order)],
            vec![(now, trade(Decimal::from(trade_price))),
                (now, trade(Decimal::from(if conflict { 3099 } else { trade_price })))]);
        let status = || cache.borrow().order(&intent().client_order_id).unwrap().status();
        assert_eq!(status(), OrderStatus::Submitted);
        if conflict || !has_fee || seed_lots < 0 {
            let result = client.enqueue_private_order_batch(1, &batch).await;
            if conflict || seed_lots < 0 || matches!(fee_fault, "price" | "quantity" | "time") {
                assert!(result.is_err());
            } else {
                assert_eq!(result?, PrivateOrderOutcome::AwaitingFees);
            }
            assert_eq!(status(), OrderStatus::Submitted);
            assert!(matches!(channels.exec_evt_rx.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
            if fee_fault == "none-first" {
                // Explicit controlled comparison, not the strict production
                // policy. Use the validated actual economics and public Core
                // events to test the currently pinned upstream behavior.
                use super::super::reconciliation::{order_report, trade_economics};
                let (received, row) = batch.order_trade_progression()?;
                let owner = client.intent_owner.as_mut().context("Missing intent owner")?;
                let proposal = owner.project_private_order(row, received, &health, &cache.borrow(), &[CtpExchange::Shfe])?;
                let OrderProjection::Event(event @ OrderEventAny::Accepted(_)) = proposal else {
                    anyhow::bail!("Missing private acceptance for unknown-fee comparison");
                };
                owner.bind_private_order(row, received, &health, &cache.borrow(), &[CtpExchange::Shfe])?;
                engine.borrow_mut().process(&event);
                let (at, fact) = batch.trade_at(1).context("Missing actual private trade")?;
                let report = order_report(row.order(), scope().account_id, received, &cache.borrow())?;
                let fill = trade_economics(fact.trade(), row.order(), &report, &cache.borrow(), at)?;
                let event = OrderFilled::new(facts().trader_id, facts().strategy_id, fill.instrument_id,
                    intent().client_order_id, fill.venue_order_id, fill.account_id, fill.trade_id, fill.order_side,
                    OrderType::Limit, fill.last_qty, fill.last_px, Currency::CNY(), LiquiditySide::NoLiquiditySide,
                    UUID4::new(), fill.ts_event, fill.ts_init, false, target, None, None);
                engine.borrow_mut().process(&OrderEventAny::Filled(event.clone()));
                assert_eq!(status(), OrderStatus::Filled);
                super::super::application::verify_fill_history(&cache.borrow(), &event)?;
                let position_id = *cache.borrow().position_id(&intent().client_order_id).context("Missing Core fill position")?;
                let verify = || {
                    let cache = cache.borrow();
                    let order = cache.order(&intent().client_order_id).unwrap();
                    assert_eq!(order.filled_qty(), Quantity::from(1));
                    assert_eq!(order.events().iter().filter(|event| matches!(event, OrderEventAny::Filled(_))).count(), 1);
                    let position = cache.position(&position_id).unwrap();
                    assert_eq!(position.quantity, Quantity::from(if closing { 0 } else { 1 }));
                    assert_eq!(position.events.len(), if closing { 2 } else { 1 });
                    assert_eq!(position.events.last().unwrap().commission, None);
                };
                verify();
                if closing { assert_eq!(Some(position_id), target); }
                // A newly authoritative fee cannot be silently interpreted
                // as a replay of the earlier fee-less fill.
                let projection = owner.project_private_order(row, received, &health, &cache.borrow(), &[CtpExchange::Shfe])?;
                let result = owner.project_private_trades(&batch, row, received, &cache.borrow(), &[fee.clone()], projection);
                assert!(matches!(result, Err(error) if error.to_string().contains("authoritative correction required")));
                let mut late = event;
                late.event_id = UUID4::new();
                late.position_id = Some(position_id);
                late.commission = Some(Money::from_decimal_exact(fee.commission_cny, Currency::CNY())?);
                // Deliberately exercise the actual duplicate-fill Core
                // boundary; this is never a production correction route.
                engine.borrow_mut().process(&OrderEventAny::Filled(late));
                verify();
            }
        } else {
            let expected_states = if partial_cancel {
                vec![OrderStatus::Accepted, OrderStatus::PendingCancel, OrderStatus::Canceled]
            } else {
                vec![OrderStatus::Accepted, OrderStatus::Filled]
            };
            for expected in expected_states {
                let (result, processed) = tokio::join!(client.enqueue_private_order_batch(1, &batch), async {
                    let event = tokio::time::timeout(Duration::from_secs(2), channels.exec_evt_rx.recv())
                        .await?.context("Missing queued private event")?;
                    AsyncRunner::dispatch_exec_event(event);
                    Ok::<(), anyhow::Error>(())
                });
                processed?;
                assert_eq!(result?, PrivateOrderOutcome::Applied);
                assert_eq!(status(), expected);
                if pending_cancel && expected == OrderStatus::Accepted {
                    let venue = cache.borrow().order(&intent().client_order_id).unwrap().venue_order_id().unwrap();
                    engine.borrow_mut().process(&OrderEventAny::PendingCancel(OrderPendingCancel::new(
                        facts().trader_id, facts().strategy_id, facts().instrument_id, intent().client_order_id,
                        Some(scope().account_id), UUID4::new(), now, now, false, Some(venue),
                    )));
                    assert_eq!(status(), OrderStatus::PendingCancel);
                }
            }
            assert_eq!(client.enqueue_private_order_batch(1, &batch).await?, PrivateOrderOutcome::Unchanged);
            let cache = cache.borrow();
            let order = cache.order(&intent().client_order_id).unwrap();
            assert_eq!(order.filled_qty().as_decimal(), Decimal::ONE);
            let position = cache.position(cache.position_id(&intent().client_order_id).unwrap()).unwrap();
            if closing {
                assert_eq!(Some(position.id), target);
                assert_eq!(position.quantity.as_decimal(), Decimal::from(seed_lots - 1));
                assert_eq!(position.events.len(), 2);
                assert_eq!(position.is_closed(), seed_lots == 1);
            } else {
                assert_eq!(position.quantity.as_decimal(), Decimal::ONE);
                assert_eq!(position.events.len(), 1);
            }
            assert_eq!(position.events.last().unwrap().commission.unwrap().as_decimal(), Decimal::new(318, 2));
        }
        assert!(submitted.borrow().is_empty());
        assert!(!client.has_current_account_evidence());
        assert!(client.submit_order(command()).is_err());
        client.disconnect().await?;
        Ok(())
    }

    #[rstest::rstest]
    #[case::generation_and_dispatch(false)]
    #[case::unreflected_durable_intent(true)]
    #[tokio::test]
    async fn nonempty_owner_runtime_report_requires_observed_core_apply(#[case] new_intent: bool) {
        use std::{cell::RefCell, rc::Rc, time::Duration, sync::atomic::Ordering};
        use nautilus_common::{cache::CacheView, clients::ExecutionClient, clock::{Clock, VirtualClock}};
        use nautilus_execution::engine::{ExecutionEngine, stubs::StubExecutionClient};
        use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
        use nautilus_model::{enums::OmsType, identifiers::Venue};
        use crate::{common::enums::CtpExchange,
            config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig, CtpIntentStoreConfig},
            ctp_api::TraderHealth, execution::CtpExecutionClient};

        let parent = tempfile::tempdir().unwrap();
        let directory = parent.path().join("account");
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library: "unused".into(), addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "0000".into(), user_id: "investor".into(), password: "test".into(),
                },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe],
            account_id: scope().account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
            settled_trade_fees: vec![], settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: directory.clone() }),
        };
        let mut store = IntentStore::initialize(&directory, scope()).unwrap();
        store.prepare(intent(), &facts()).unwrap();
        drop(store);
        let cache = Rc::new(RefCell::new(core_cache(scope().client_id, scope().account_id, true)));
        let mut client = CtpExecutionClient::new(scope().trader_id, scope().client_id,
            CacheView::new(cache.clone()), config).unwrap();
        client.acquire_intent_owner().unwrap();
        assert!(client.needs_identity_recovery());
        assert!(client.verify_current_recovery().is_err());
        // Simulate the native query channel, not connect/login or SDK.
        let (queries, mut requests) = tokio::sync::mpsc::channel(1);
        client.worker_requests = Some(queries);
        client.generation.store(1, Ordering::Release);
        let health = TraderHealth::for_test();
        *client.health.lock().unwrap() = Some(health.clone());
        assert!(client.is_connected());
        let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
            let super::super::session::WorkerRequest::Coverage(request) = requests.recv().await.unwrap()
                else { panic!("unexpected private snapshot request") };
            assert_eq!(request.generation, 1);
            assert!(request.response.send(Ok(ExecutionCoverage::for_test("20261201".into(),
                vec![], coverage("123").orders, vec![], health.clone())
                .with_account_for_test("0000", "investor", "funds"))).is_ok());
        });
        let report = report.unwrap().unwrap();
        assert!(client.recovery_baseline.lock().unwrap().is_none());
        assert!(client.verify_current_recovery().is_err());
        assert!(client.submit_order(command()).is_err());

        let clock: Rc<RefCell<dyn Clock>> = Rc::new(RefCell::new(VirtualClock::new()));
        let _portfolio = test_portfolio(clock.clone(), cache.clone());
        let engine = RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None));
        let stub = StubExecutionClient::new(scope().client_id, scope().account_id,
            Venue::from("CTP"), OmsType::Hedging, Some(clock.clone()));
        engine.borrow_mut().register_client(Box::new(stub)).unwrap();
        let mut manager = ExecutionManager::new(clock, cache, ExecutionManagerConfig {
            trader_id: scope().trader_id, generate_missing_orders: false,
            filter_unclaimed_external: true, ..Default::default()
        }).unwrap();
        manager.reconcile_execution_mass_status(&report, &engine);
        client.verify_current_recovery().unwrap();
        assert!(client.submit_order(command()).is_err());
        // Invalidate generation 1, then simulate the worker publishing a
        // queryable generation 2. Core is already Accepted but that alone
        // cannot certify a different native session.
        health.invalidate_for_test();
        client.generation.store(0, Ordering::Release);
        assert!(client.verify_current_recovery().is_err());
        assert!(client.generate_mass_status(None).await.is_err());
        let fresh_health = TraderHealth::for_test();
        *client.health.lock().unwrap() = Some(fresh_health.clone());
        client.generation.store(2, Ordering::Release);
        assert!(client.is_connected());
        assert!(client.verify_current_recovery().is_err());
        assert!(client.submit_order(command()).is_err());
        let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
            let super::super::session::WorkerRequest::Coverage(request) = requests.recv().await.unwrap()
                else { panic!("unexpected private snapshot request") };
            assert_eq!(request.generation, 2);
            assert!(request.response.send(Ok(ExecutionCoverage::for_test("20261201".into(),
                vec![], coverage("123").orders, vec![], fresh_health.clone())
                .with_account_for_test("0000", "investor", "funds"))).is_ok());
        });
        assert!(report.unwrap().is_some());
        client.apply_current_recovery(|report| {
            assert!(manager.reconcile_execution_mass_status(&report, &engine).events.is_empty());
        }).unwrap();
        client.verify_current_recovery().unwrap();
        assert!(client.recovery_baseline.lock().unwrap().is_none());

        if new_intent {
            // The persisted preparation precedes any native call. No Core
            // order or callback yet exists for this identity, but the old
            // complete query proof must no longer be accepted.
            let (identity, facts) = second_identity();
            client.intent_owner.as_mut().unwrap().prepare(identity, &facts).unwrap();
            assert!(client.has_current_account_evidence());
            assert!(client.verify_current_recovery().is_err());
            assert!(client.apply_current_recovery(|_| panic!("incomplete identity set dispatched")).is_err());
            assert!(client.pending_recovery.borrow().is_none());
            assert!(client.submit_order(command()).is_err());
            client.disconnect().await.unwrap();
            return;
        }

        // A report was already prepared, but native evidence expires before
        // actual dispatch. The consumer must not be invoked.
        fresh_health.mark_private_update_for_test();
        assert!(client.apply_current_recovery(|_| panic!("stale recovery dispatched")).is_err());
        assert!(client.pending_recovery.borrow().is_none());
        assert!(client.verify_current_recovery().is_err());
        assert!(client.submit_order(command()).is_err());

        // A new generation with valid facts can be consumed, but a native
        // update during synchronous application must prevent confirmation.
        fresh_health.invalidate_for_test();
        let third_health = TraderHealth::for_test();
        *client.health.lock().unwrap() = Some(third_health.clone());
        client.generation.store(3, Ordering::Release);
        let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
            let super::super::session::WorkerRequest::Coverage(request) = requests.recv().await.unwrap()
                else { panic!("unexpected private snapshot request") };
            assert_eq!(request.generation, 3);
            assert!(request.response.send(Ok(ExecutionCoverage::for_test("20261201".into(),
                vec![], coverage("123").orders, vec![], third_health.clone())
                .with_account_for_test("0000", "investor", "funds"))).is_ok());
        });
        assert!(report.unwrap().is_some());
        let mut dispatched = false;
        assert!(client.apply_current_recovery(|report| {
            dispatched = true;
            assert!(manager.reconcile_execution_mass_status(&report, &engine).events.is_empty());
            third_health.mark_private_update_for_test();
        }).is_err());
        assert!(dispatched);
        assert!(client.pending_recovery.borrow().is_none());
        assert!(client.verify_current_recovery().is_err());
        assert!(client.submit_order(command()).is_err());
        client.begin_shutdown();
        assert!(client.pending_recovery.borrow().is_none());
        assert!(client.intent_owner.is_some());
        client.disconnect().await.unwrap();
        assert!(client.intent_owner.is_none());
    }

    // Test-only transport substitution. The actual CTP client constructs the
    // report, retains the proof and owns shutdown. LiveNode drives the trait.
    #[tokio::test]
    async fn live_node_identity_recovery_startup_boundary() {
        use std::{cell::{Cell, RefCell}, rc::Rc, time::Duration, sync::atomic::Ordering};
        use nautilus_common::{
            cache::CacheView, clients::ExecutionClient, clock::Clock, enums::Environment,
            factories::{ClientConfig, ExecutionClientFactory}, messages::execution::SubmitOrder,
        };
        use nautilus_core::{Params, UnixNanos};
        use nautilus_live::node::{LiveNodeBuilder, config::LiveNodeConfig};
        use nautilus_model::{
            accounts::AccountAny, enums::{OmsType, OrderStatus}, identifiers::{InstrumentId, Venue},
            orders::Order, reports::ExecutionMassStatus, types::{AccountBalance, Currency, MarginBalance, Money},
        };
        use rust_decimal::Decimal;
        use crate::{common::enums::CtpExchange,
            config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig, CtpExecutionClientConfig, CtpIntentStoreConfig},
            ctp_api::TraderHealth, execution::CtpExecutionClient};

        #[derive(Default)]
        struct Fixture {
            client: RefCell<Option<Rc<RefCell<CtpExecutionClient>>>>,
            queries: Cell<usize>,
        }
        struct Factory(Rc<Fixture>);
        impl std::fmt::Debug for Factory {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("IdentityRecoveryFixture")
            }
        }
        struct Transport {
            inner: Rc<RefCell<CtpExecutionClient>>,
            fixture: Rc<Fixture>,
        }
        impl ExecutionClientFactory for Factory {
            fn create(&self, trader: TraderId, name: &str, config: &dyn ClientConfig,
                cache: CacheView, _: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn ExecutionClient>> {
                let config = config.as_any().downcast_ref::<CtpExecutionClientConfig>()
                    .context("Fixture CTP config missing")?;
                let inner = Rc::new(RefCell::new(CtpExecutionClient::new(trader,
                    ClientId::new_checked(name)?, cache, config.clone())?));
                *self.0.client.borrow_mut() = Some(inner.clone());
                Ok(Box::new(Transport { inner, fixture: self.0.clone() }))
            }
            fn name(&self) -> &str { "CTP" }
            fn config_type(&self) -> &str { "CtpExecutionClientConfig" }
        }

        #[async_trait::async_trait(?Send)]
        impl ExecutionClient for Transport {
            fn is_connected(&self) -> bool { self.inner.borrow().is_connected() }
            fn client_id(&self) -> ClientId { self.inner.borrow().client_id() }
            fn account_id(&self) -> AccountId { self.inner.borrow().account_id() }
            fn venue(&self) -> Venue { self.inner.borrow().venue() }
            fn oms_type(&self) -> OmsType { self.inner.borrow().oms_type() }
            fn get_account(&self) -> Option<AccountAny> { self.inner.borrow().get_account() }
            fn requires_authoritative_fills(&self) -> bool { self.inner.borrow().requires_authoritative_fills() }
            fn retain_unresolved_submissions(&self) -> bool { self.inner.borrow().retain_unresolved_submissions() }
            fn supports_order_status_query(&self, id: InstrumentId) -> bool {
                self.inner.borrow().supports_order_status_query(id)
            }
            fn handles_order_venue(&self, venue: Venue) -> bool {
                self.inner.borrow().handles_order_venue(venue)
            }
            fn provides_bulk_position_coverage(&self, id: InstrumentId) -> bool {
                self.inner.borrow().provides_bulk_position_coverage(id)
            }
            fn generate_account_state(&self, balances: Vec<AccountBalance>, margins: Vec<MarginBalance>,
                reported: bool, ts: UnixNanos, info: Option<Params>) -> Result<()> {
                self.inner.borrow().generate_account_state(balances, margins, reported, ts, info)
            }
            fn start(&mut self) -> Result<()> { self.inner.borrow_mut().start() }
            fn stop(&mut self) -> Result<()> { self.inner.borrow_mut().stop() }
            fn reset(&mut self) -> Result<()> { self.inner.borrow_mut().reset() }
            fn dispose(&mut self) -> Result<()> { self.inner.borrow_mut().dispose() }
            fn submit_order(&self, cmd: SubmitOrder) -> Result<()> { self.inner.borrow().submit_order(cmd) }
            async fn disconnect(&mut self) -> Result<()> { self.inner.borrow_mut().disconnect().await }
            async fn connect(&mut self) -> Result<()> {
                let mut inner = self.inner.borrow_mut();
                inner.acquire_intent_owner()?;
                let health = TraderHealth::for_test();
                let (sender, mut requests) = tokio::sync::mpsc::channel::<super::super::session::WorkerRequest>(1);
                let witness = health.clone();
                let cancellation = inner.tasks.cancellation_token();
                inner.tasks.spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = cancellation.cancelled() => break,
                            request = requests.recv() => {
                                let Some(super::super::session::WorkerRequest::Coverage(request)) = request else { break };
                                let batch = ExecutionCoverage::for_test("20261201".into(), vec![],
                                    coverage("123").orders, vec![], witness.clone())
                                    .with_account_for_test("0000", "investor", "funds");
                                let _ = request.response.send(Ok(batch));
                            }
                        }
                    }
                })?;
                inner.worker_requests = Some(sender);
                *inner.health.lock().unwrap() = Some(health);
                inner.generation.store(1, Ordering::Release);
                let currency = Currency::CNY();
                let total = Money::from_decimal_exact(Decimal::from(100000), currency)?;
                inner.generate_account_state(vec![AccountBalance::new(total, Money::zero(currency), total)],
                    vec![], true, nautilus_core::time::get_atomic_clock_realtime().get_time_ns(), None)?;
                Ok(())
            }
            async fn generate_mass_status(&self, lookback: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
                self.fixture.queries.set(self.fixture.queries.get() + 1);
                self.inner.borrow().generate_mass_status(lookback).await
            }
        }

        // Run sequentially: LiveNode owns process-wide runtime registration.
        for reconciliation in [true, false] {
            let parent = tempfile::tempdir().unwrap();
            let directory = parent.path().join("account");
            let mut store = IntentStore::initialize(&directory, scope()).unwrap();
            store.prepare(intent(), &facts()).unwrap();
            drop(store);
            let config = CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig { library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                    credentials: CtpCredentials { broker_id: "0000".into(), user_id: "investor".into(), password: "test".into() },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Shfe], account_id: scope().account_id,
                investor_id: "investor".into(), native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(2), rate_instruments: vec![],
                settled_trade_fees: vec![], settled_execution_history: None,
                intent_store: Some(CtpIntentStoreConfig { namespace: scope().namespace, directory: directory.clone() }),
            };
            let fixture = Rc::new(Fixture::default());
            let mut cfg = LiveNodeConfig {
                trader_id: scope().trader_id, environment: Environment::Sandbox,
                delay_post_stop: Duration::ZERO, timeout_connection: Duration::from_secs(3),
                timeout_reconciliation: Duration::from_secs(3), timeout_portfolio: Duration::from_secs(3),
                timeout_disconnection: Duration::from_secs(3), ..Default::default()
            };
            cfg.exec_engine.reconciliation = reconciliation;
            cfg.exec_engine.reconciliation_lookback_mins = None;
            cfg.exec_engine.generate_missing_orders = false;
            let mut node = LiveNodeBuilder::from_config(cfg).unwrap()
                .with_name("CTPIdentityRecoveryFixture")
                .add_exec_client(Some(scope().client_id.to_string()), Box::new(Factory(fixture.clone())),
                    Box::new(config)).unwrap().build().unwrap();
            let cache = node.kernel().cache();
            {
                let mut cache = cache.borrow_mut();
                cache.add_instrument(crate::execution::intent::tests::contract()).unwrap();
                let cmd = command();
                let submitted = nautilus_model::events::OrderSubmitted::new(cmd.trader_id, cmd.strategy_id,
                    cmd.instrument_id, cmd.client_order_id, scope().account_id, nautilus_core::UUID4::new(), 0.into(), 0.into());
                let order = nautilus_model::orders::OrderAny::from_events(vec![
                    nautilus_model::events::OrderEventAny::Initialized(cmd.order_init),
                    nautilus_model::events::OrderEventAny::Submitted(submitted)]).unwrap();
                cache.add_order(order, None, Some(scope().client_id), false).unwrap();
                cache.build_index();
            }
            tokio::time::timeout(Duration::from_secs(10), node.start()).await.unwrap().unwrap();
            assert!(node.is_running());
            assert_eq!(fixture.queries.get(), usize::from(reconciliation));
            let inner = fixture.client.borrow().as_ref().unwrap().clone();
            {
                let client = inner.borrow();
                assert!(client.is_connected());
                assert_eq!(client.verify_current_recovery().is_ok(), reconciliation);
                assert!(client.submit_order(command()).is_err());
                assert!(client.recovery_baseline.lock().unwrap().is_none());
                assert!(IntentStore::open(&directory, scope()).is_err());
                let cache = cache.borrow();
                let order = cache.order(&intent().client_order_id).unwrap();
                assert_eq!(order.status(), if reconciliation { OrderStatus::Accepted } else { OrderStatus::Submitted });
                assert_eq!(order.event_count(), if reconciliation { 3 } else { 2 });
                assert_eq!(order.venue_order_id(), reconciliation.then(|| order_id(facts().instrument_id, "20261201", "123").unwrap()));
            }
            // With reconciliation disabled the retained Submitted order may
            // make Core report an unresolved-shutdown error; teardown must
            // still complete and release the file owner.
            let stopped = tokio::time::timeout(Duration::from_secs(10), node.stop()).await.unwrap();
            if reconciliation { stopped.unwrap(); }
            assert!(!node.is_running());
            assert!(!inner.borrow().is_connected());
            assert!(inner.borrow().verify_current_recovery().is_err());
            assert!(inner.borrow().intent_owner.is_none());
            assert!(IntentStore::open(&directory, scope()).is_ok());
            node.dispose();
            drop(node);
            fixture.client.borrow_mut().take();
            drop(inner);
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
