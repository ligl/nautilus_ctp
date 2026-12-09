//! One unresolved native intent, durably recorded before any future SDK send.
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
use nautilus_model::identifiers::{AccountId, ClientId, TraderId};
use serde::{Deserialize, Serialize};

use super::intent::SubmitIntent;
use crate::ctp_api::LocalOrderIdentity;

const VERSION: u32 = 1;
const SCOPE: &str = "scope.json";
const LOCK: &str = "owner.lock";
const PENDING: &str = "intent.pending";
const COMMITTED: &str = "intent.json";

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
    fn validate(&self) -> Result<()> {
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
pub(super) struct NativeIntent {
    pub trading_day: String,
    pub local: LocalOrderIdentity,
    pub order: SubmitIntent,
}

impl NativeIntent {
    fn validate(&self, scope: &AccountScope) -> Result<()> {
        self.order.validate()?;
        ensure!(
            self.order.trader_id == scope.trader_id
                && self.trading_day.len() == 8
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
    intent: NativeIntent,
}

pub(super) struct IntentStore {
    directory: PathBuf,
    scope: AccountScope,
    _lock: File,
    unresolved: Option<NativeIntent>,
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
        Ok(Self { directory: directory.to_owned(), scope, _lock: lock, unresolved: None, poisoned: false })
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
            record.intent.validate(&scope)?;
            Some(record.intent)
        } else { None };
        Ok(Self { directory: directory.to_owned(), scope, _lock: lock, unresolved, poisoned: false })
    }

    /// True only for a clean empty local intent store. This is a necessary,
    /// never sufficient, condition for account command admission.
    pub(super) fn has_no_pending_intent(&self) -> bool {
        !self.poisoned && self.unresolved.is_none()
    }

    pub(super) fn unresolved(&self) -> Option<&NativeIntent> {
        self.unresolved.as_ref()
    }

    /// Commit before a future SDK call. Even success is NOT proof of send.
    /// Any write error poisons this owner; pending evidence is preserved.
    pub(super) fn prepare(&mut self, intent: NativeIntent) -> Result<()> {
        ensure!(self.has_no_pending_intent(), "CTP unresolved intent blocks another command");
        intent.validate(&self.scope)?;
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

    fn intent() -> NativeIntent {
        NativeIntent {
            trading_day: "20261201".into(),
            local: LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "27".into() },
            order: prepare(&command()).unwrap(),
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
        store.prepare(intent()).unwrap();
        assert!(!store.has_no_pending_intent());
        let bytes = fs::read(path.join(COMMITTED)).unwrap();
        assert!(store.prepare(intent()).is_err());
        drop(store);
        let mut wrong = scope();
        wrong.namespace = "other".into();
        assert!(IntentStore::open(&path, wrong).is_err());
        let mut restored = IntentStore::open(&path, scope()).unwrap();
        assert_eq!(restored.unresolved(), Some(&intent()));
        assert!(!restored.has_no_pending_intent());
        assert!(restored.prepare(intent()).is_err());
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
        assert!(store.prepare(intent()).is_err());
        assert!(!store.has_no_pending_intent());
        assert_eq!(fs::read(path.join(PENDING)).unwrap(), b"interrupted");
        assert!(!path.join(COMMITTED).exists());
    }

    #[test]
    fn invalid_native_identity_never_creates_intent() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("account");
        let mut store = IntentStore::initialize(&path, scope()).unwrap();
        let mut row = intent();
        row.local.order_ref = "1000000000000".into();
        assert!(store.prepare(row).is_err());
        assert!(store.has_no_pending_intent());
        assert!(!path.join(PENDING).exists());
    }
}
