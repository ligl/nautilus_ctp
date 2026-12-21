//! Atomic publication of a corrected Bar partition in the canonical Catalog.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::{
    data::{Bar, BarType},
    types::{Price, Quantity},
};
use serde::{Deserialize, Serialize};

#[cfg(any(feature = "ctp", feature = "openctp"))]
use nautilus_model::data::NautilusDataType;
#[cfg(any(feature = "ctp", feature = "openctp"))]
use nautilus_persistence::backend::parquet::{
    catalog::ParquetDataCatalog, paths::parse_filename_timestamps,
};
#[cfg(any(feature = "ctp", feature = "openctp"))]
use std::collections::BTreeMap;

#[cfg(any(feature = "ctp", feature = "openctp"))]
use crate::Store;

const DIRECTORY: &str = "reconciliation";

/// Locks for writers and readers are separate so preparing files can happen
/// while the store is answering requests.
pub(crate) fn write_lock(root: &Path) -> Result<File> {
    let file = lock_file(root, "bar-write.lock")?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn read_lock(root: &Path) -> Result<File> {
    let file = match File::open(root.join("publication.lock")) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            lock_file(root, "publication.lock")?
        }
        Err(error) => return Err(error.into()),
    };
    file.lock_shared()?;
    Ok(file)
}

pub(crate) fn publication_lock(root: &Path) -> Result<File> {
    let file = lock_file(root, "publication.lock")?;
    file.lock()?;
    Ok(file)
}

fn lock_file(root: &Path, name: &str) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(name))?)
}

pub(crate) fn epoch(root: &Path) -> Result<Option<String>> {
    match fs::read_to_string(root.join(DIRECTORY).join("epoch")) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn now() -> Result<UnixNanos> {
    Ok(u64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos(),
    )?
    .into())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Change {
    Insert(Bar),
    Remove(Bar),
    Modify { window: UnixNanos, fields: Fields },
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Fields {
    #[serde(skip_serializing_if = "Option::is_none")]
    open: Option<[Price; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    high: Option<[Price; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    low: Option<[Price; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close: Option<[Price; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<[Quantity; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ts_init: Option<[UnixNanos; 2]>,
}

impl Change {
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn between(before: Bar, after: Bar) -> Option<Self> {
        let price_change = |a, b| (a != b).then_some([a, b]);
        let fields = Fields {
            open: price_change(before.open, after.open),
            high: price_change(before.high, after.high),
            low: price_change(before.low, after.low),
            close: price_change(before.close, after.close),
            volume: (before.volume != after.volume).then_some([before.volume, after.volume]),
            ts_init: (before.ts_init != after.ts_init).then_some([before.ts_init, after.ts_init]),
        };
        (fields.open.is_some()
            || fields.high.is_some()
            || fields.low.is_some()
            || fields.close.is_some()
            || fields.volume.is_some())
        .then_some(Self::Modify {
            window: before.ts_event,
            fields,
        })
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    fn window(self) -> UnixNanos {
        match self {
            Self::Insert(bar) | Self::Remove(bar) => bar.ts_event,
            Self::Modify { window, .. } => window,
        }
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    fn apply(self, row: Bar) -> Option<Bar> {
        match self {
            Self::Insert(bar) => Some(bar),
            Self::Remove(_) => None,
            Self::Modify { fields, .. } => {
                let mut bar = row;
                bar.open = fields.open.map_or(bar.open, |values| values[1]);
                bar.high = fields.high.map_or(bar.high, |values| values[1]);
                bar.low = fields.low.map_or(bar.low, |values| values[1]);
                bar.close = fields.close.map_or(bar.close, |values| values[1]);
                bar.volume = fields.volume.map_or(bar.volume, |values| values[1]);
                bar.ts_init = fields.ts_init.map_or(bar.ts_init, |values| values[1]);
                Some(bar)
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Batch {
    at: UnixNanos,
    kind: BarType,
    report: serde_json::Value,
    changes: Vec<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<UUID4>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<FileAction>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FileAction {
    relative: PathBuf,
    replace: bool,
}

fn read_batch(path: &Path) -> Result<Batch> {
    Ok(serde_json::from_reader(BufReader::new(File::open(
        path.join("batch.json"),
    )?))?)
}

fn sync_dir(path: &Path) -> Result<()> {
    Ok(File::open(path)?.sync_all()?)
}

/// Caller holds the Bar writer lock. Paths in the pending directory and
/// Catalog share a filesystem and have been prepared by the Nautilus writer.
pub(crate) fn recover(root: &Path) -> Result<()> {
    let pending = root.join(DIRECTORY).join("pending");
    if !pending.try_exists()? {
        return Ok(());
    }
    let _publication = publication_lock(root)?;
    install(root, &pending)
}

/// Remove temporary copies from attempts that stopped before publication.
pub(crate) fn clean_staging(root: &Path) -> Result<()> {
    let base = root.join(DIRECTORY);
    let entries = match fs::read_dir(&base) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name().to_string_lossy().starts_with(".stage-")
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn install(root: &Path, pending: &Path) -> Result<()> {
    let batch = read_batch(pending)?;
    let base = root.join(DIRECTORY);
    let partition = Path::new("data/bars").join(batch.kind.to_string());
    if let Some(revision) = batch.revision {
        install_partition(root, pending, &partition, revision)?;
    } else {
        install_legacy_files(root, pending, &partition, &batch.files)?;
    }
    let mut epoch_file = tempfile::NamedTempFile::new_in(&base)?;
    writeln!(
        epoch_file,
        "{}:{}:{:?}",
        batch.kind, batch.at, batch.revision
    )?;
    epoch_file.as_file().sync_all()?;
    epoch_file.persist(base.join("epoch"))?;
    sync_dir(&base)?;
    let staging = pending.join("catalog");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
        sync_dir(pending)?;
    }
    archive(&base, pending, &batch)
}

fn install_partition(root: &Path, pending: &Path, relative: &Path, revision: UUID4) -> Result<()> {
    let current = root.join("catalog").join(relative);
    let prepared = pending.join("catalog").join(relative);
    let marker = format!(".ctp-revision-{revision}");
    if !current.join(&marker).is_file() {
        ensure!(
            prepared.join(&marker).is_file(),
            "Missing prepared Bar partition"
        );
        fs::create_dir_all(current.parent().context("Missing Bar partition parent")?)?;
        if current.exists() {
            exchange_partitions(&current, &prepared)?;
        } else {
            fs::rename(&prepared, &current)?;
        }
    }
    for parent in current.ancestors().skip(1).take(3) {
        sync_dir(parent)?;
    }
    if let Some(parent) = prepared.parent().filter(|dir| dir.is_dir()) {
        sync_dir(parent)?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn exchange_partitions(current: &Path, prepared: &Path) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, current, CWD, prepared, RenameFlags::EXCHANGE)
        .context("Atomically replacing the CTP Bar partition")
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn exchange_partitions(_current: &Path, _prepared: &Path) -> Result<()> {
    anyhow::bail!("Replacing an existing CTP Bar partition requires atomic directory exchange")
}

fn archive(base: &Path, stage: &Path, batch: &Batch) -> Result<()> {
    let journal = base.join("journal").join(batch.kind.to_string());
    fs::create_dir_all(&journal)?;
    let name = match batch.revision {
        Some(revision) => format!("{:020}-{revision}", batch.at.as_u64()),
        None => format!("{:020}", batch.at.as_u64()),
    };
    fs::rename(stage, journal.join(name))?;
    sync_dir(&journal)?;
    sync_dir(&base.join("journal"))?;
    sync_dir(base)
}

fn install_legacy_files(
    root: &Path,
    pending: &Path,
    partition: &Path,
    files: &[FileAction],
) -> Result<()> {
    ensure!(
        files
            .iter()
            .all(|action| action.relative.parent() == Some(partition)
                && action
                    .relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                && action
                    .relative
                    .extension()
                    .is_some_and(|ext| ext == "parquet")),
        "Invalid reconciliation partition in pending manifest"
    );
    let catalog = root.join("catalog");
    for action in files {
        let destination = catalog.join(&action.relative);
        if action.replace {
            let staged = pending.join("catalog").join(&action.relative);
            if staged.is_file() {
                fs::create_dir_all(
                    destination
                        .parent()
                        .context("Missing partition directory")?,
                )?;
                fs::rename(&staged, &destination)?;
            } else {
                ensure!(
                    destination.is_file(),
                    "Missing staged and installed CTP Parquet file"
                );
            }
        } else if let Err(error) = fs::remove_file(&destination)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        sync_dir(
            destination
                .parent()
                .context("Missing partition directory")?,
        )?;
    }
    Ok(())
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub(crate) fn publish(
    store: &mut Store,
    kind: BarType,
    previous: &[Bar],
    changes: Vec<Change>,
    report: serde_json::Value,
) -> Result<()> {
    let root = store.root.clone();
    let base = root.join(DIRECTORY);
    fs::create_dir_all(&base)?;
    sync_dir(&root)?;
    let stage = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(&base)?;
    let revision = UUID4::new();
    let batch = Batch {
        at: now()?,
        kind,
        report,
        changes,
        revision: Some(revision),
        files: Vec::new(),
    };
    if !batch.changes.is_empty() {
        prepare_partition(store, stage.path(), &batch, previous, revision)?;
    }
    let mut manifest = File::create(stage.path().join("batch.json"))?;
    serde_json::to_writer(&mut manifest, &batch)?;
    manifest.sync_all()?;
    sync_dir(stage.path())?;
    if batch.changes.is_empty() {
        return archive(&base, stage.path(), &batch);
    }

    let _publication = publication_lock(&root)?;
    let pending = base.join("pending");
    ensure!(
        !pending.try_exists()?,
        "Recover pending CTP reconciliation before publishing"
    );
    fs::rename(stage.path(), &pending)?;
    sync_dir(&base)?;
    install(&root, &pending)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn prepare_partition(
    store: &mut Store,
    stage: &Path,
    batch: &Batch,
    previous: &[Bar],
    revision: UUID4,
) -> Result<()> {
    let identifier = batch.kind.to_string();
    let relative = Path::new("data/bars").join(&identifier);
    let current_root = store.root.join("catalog");
    let stage_root = stage.join("catalog");
    let partition = stage_root.join(&relative);
    fs::create_dir_all(&partition)?;
    let staged = ParquetDataCatalog::builder()
        .uri(stage_root.to_str().context("Staging path must be UTF-8")?)
        .build()?;
    let mut remaining = BTreeMap::new();
    let mut inserted = BTreeMap::<UnixNanos, Vec<Bar>>::new();
    let previous = previous
        .iter()
        .map(|bar| (bar.ts_event, *bar))
        .collect::<BTreeMap<_, _>>();
    let mut touched = std::collections::BTreeSet::new();
    for &change in &batch.changes {
        if let Change::Insert(bar) = change {
            inserted.entry(bar.ts_init).or_default().push(bar);
            continue;
        }
        let before = previous
            .get(&change.window())
            .context("Missing original Bar for correction")?;
        touched.insert(before.ts_init);
        let change = if let Some(after) = change.apply(*before)
            && after.ts_init != before.ts_init
        {
            inserted.entry(after.ts_init).or_default().push(after);
            Change::Remove(*before)
        } else {
            change
        };
        ensure!(
            remaining.insert(change.window(), change).is_none(),
            "Duplicate Bar correction"
        );
    }
    let files = store.catalog.query_files(
        &NautilusDataType::Bar.into(),
        Some(vec![identifier]),
        None,
        None,
    )?;
    for file in files {
        let (start, end) =
            parse_filename_timestamps(&file).context("Unexpected CTP Parquet filename")?;
        let bounds = UnixNanos::from(start)..=UnixNanos::from(end);
        if touched.range(bounds.clone()).next().is_none()
            && inserted.range(bounds.clone()).next().is_none()
        {
            let name = Path::new(&file)
                .file_name()
                .context("Missing Bar filename")?;
            fs::hard_link(current_root.join(&file), partition.join(name))?;
            continue;
        }
        let rows = store
            .catalog
            .query::<Bar>()
            .files(vec![file])
            .optimize_file_loading(false)
            .execute()?;
        let mut output = Vec::with_capacity(rows.len());
        for bar in rows {
            match remaining.remove(&bar.ts_event) {
                Some(change) => output.extend(change.apply(bar)),
                None => output.push(bar),
            }
        }
        let times = inserted
            .range(bounds)
            .map(|(at, _)| *at)
            .collect::<Vec<_>>();
        for at in times {
            output.extend(inserted.remove(&at).expect("selected Bar insertions"));
        }
        if !output.is_empty() {
            output.sort_by_key(|bar| (bar.ts_init, bar.ts_event));
            let file =
                staged.write_to_parquet(&output, Some(start.into()), Some(end.into()), None)?;
            File::open(stage_root.join(file))?.sync_all()?;
        }
    }
    ensure!(
        remaining.is_empty(),
        "Reconciliation could not locate existing Bar rows"
    );
    for mut bars in inserted.into_values() {
        bars.sort_by_key(|bar| bar.ts_event);
        let file = staged.write_to_parquet(&bars, None, None, None)?;
        File::open(stage_root.join(file))?.sync_all()?;
    }
    File::create(partition.join(format!(".ctp-revision-{revision}")))?.sync_all()?;
    for directory in partition.ancestors().take_while(|parent| *parent != stage) {
        sync_dir(directory)?;
    }
    Ok(())
}
