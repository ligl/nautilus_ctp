//! Recoverable, file-level publication for the canonical Catalog.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufReader, Write},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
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
use std::collections::BTreeSet;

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

fn publication_lock(root: &Path) -> Result<File> {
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

    fn window(self) -> UnixNanos {
        match self {
            Self::Insert(bar) | Self::Remove(bar) => bar.ts_event,
            Self::Modify { window, .. } => window,
        }
    }

    fn apply(self, row: Option<Bar>, forward: bool) -> Option<Bar> {
        match self {
            Self::Insert(bar) => forward.then_some(bar),
            Self::Remove(bar) => (!forward).then_some(bar),
            Self::Modify { fields, .. } => row.map(|mut bar| {
                let index = usize::from(forward);
                bar.open = fields.open.map_or(bar.open, |values| values[index]);
                bar.high = fields.high.map_or(bar.high, |values| values[index]);
                bar.low = fields.low.map_or(bar.low, |values| values[index]);
                bar.close = fields.close.map_or(bar.close, |values| values[index]);
                bar.volume = fields.volume.map_or(bar.volume, |values| values[index]);
                bar
            }),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Batch {
    at: UnixNanos,
    kind: BarType,
    report: serde_json::Value,
    changes: Vec<Change>,
    files: Vec<FileAction>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FileAction {
    relative: PathBuf,
    replace: bool,
}

pub(crate) struct Overlay {
    changes: BTreeMap<UnixNanos, Vec<(Change, bool)>>,
    cutoff: UnixNanos,
}

impl Overlay {
    fn add(&mut self, batch: Batch, forward: bool, start: Option<UnixNanos>, end: UnixNanos) {
        for change in batch.changes {
            let at = change.window();
            if start.is_none_or(|start| start <= at) && at <= end {
                self.changes.entry(at).or_default().push((change, forward));
            }
        }
    }

    fn apply(&self, at: UnixNanos, row: Option<Bar>) -> Option<Bar> {
        let row = match self.changes.get(&at) {
            Some(changes) => changes
                .iter()
                .fold(row, |row, (change, forward)| change.apply(row, *forward)),
            None => row,
        };
        row.filter(|bar| bar.ts_init <= self.cutoff)
    }

    pub(crate) fn row(&self, bar: Bar) -> Option<Bar> {
        self.apply(bar.ts_event, Some(bar))
    }

    pub(crate) fn restored(&self) -> impl Iterator<Item = Bar> + '_ {
        self.changes.keys().filter_map(|at| self.apply(*at, None))
    }
}

/// A durable pending manifest is already committed. Applying it in memory
/// makes reads independent of how many files a killed writer had installed.
pub(crate) fn overlay(
    root: &Path,
    kind: BarType,
    start: Option<UnixNanos>,
    end: UnixNanos,
    cutoff: UnixNanos,
) -> Result<Overlay> {
    let path = root.join(DIRECTORY);
    let mut overlay = Overlay {
        changes: BTreeMap::new(),
        cutoff,
    };
    let pending = path.join("pending");
    if pending.try_exists()? {
        let batch = read_batch(&pending)?;
        if batch.kind == kind {
            let forward = batch.at <= cutoff;
            overlay.add(batch, forward, start, end);
        }
    }
    let series = path.join("journal").join(kind.to_string());
    let Some(mut later) = entries(&series)? else {
        return Ok(overlay);
    };
    later.retain(|(_, at)| *at > cutoff.as_u64());
    later.sort_unstable_by_key(|(_, at)| std::cmp::Reverse(*at));
    for (path, _) in later {
        overlay.add(read_batch(&path)?, false, start, end);
    }
    Ok(overlay)
}

fn entries(dir: &Path) -> Result<Option<Vec<(PathBuf, u64)>>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(
        entries
            .map(|entry| {
                let entry = entry?;
                let at = entry
                    .file_name()
                    .to_str()
                    .context("Invalid CTP journal name")?
                    .parse::<u64>()?;
                Ok((entry.path(), at))
            })
            .collect::<Result<_>>()?,
    ))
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
    ensure!(
        batch.files.iter().all(
            |action| action.relative.parent() == Some(partition.as_path())
                && action
                    .relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
                && action
                    .relative
                    .extension()
                    .is_some_and(|ext| ext == "parquet")
        ),
        "Invalid reconciliation partition in pending manifest"
    );
    if !batch.files.is_empty() {
        let mut epoch_file = tempfile::NamedTempFile::new_in(&base)?;
        writeln!(epoch_file, "{}:{}", batch.kind, batch.at)?;
        epoch_file.as_file().sync_all()?;
        epoch_file.persist(base.join("epoch"))?;
        sync_dir(&base)?;
    }

    let catalog = root.join("catalog");
    for action in &batch.files {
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
    let journal = base.join("journal").join(batch.kind.to_string());
    fs::create_dir_all(&journal)?;
    if pending.join("catalog").exists() {
        fs::remove_dir_all(pending.join("catalog"))?;
        sync_dir(pending)?;
    }
    fs::rename(pending, journal.join(format!("{:020}", batch.at.as_u64())))?;
    sync_dir(&journal)?;
    sync_dir(&base.join("journal"))?;
    sync_dir(&base)?;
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
    let mut batch = Batch {
        at: UnixNanos::default(),
        kind,
        report,
        changes,
        files: Vec::new(),
    };
    if !batch.changes.is_empty() {
        prepare_files(store, stage.path(), previous, &mut batch)?;
    }
    let _publication = publication_lock(&root)?;
    let pending = base.join("pending");
    ensure!(
        !pending.exists(),
        "Recover pending CTP reconciliation before publishing"
    );
    batch.at = now()?;
    let series = base.join("journal").join(kind.to_string());
    ensure!(
        entries(&series)?
            .into_iter()
            .flatten()
            .all(|(_, at)| at < batch.at.as_u64()),
        "Clock has moved behind CTP reconciliation history"
    );
    prepare_insertions(store, stage.path(), &mut batch)?;
    let mut manifest = File::create(stage.path().join("batch.json"))?;
    serde_json::to_writer(&mut manifest, &batch)?;
    manifest.sync_all()?;
    sync_dir(stage.path())?;

    fs::rename(stage.path(), &pending)?;
    sync_dir(&base)?;
    install(&root, &pending)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn prepare_files(
    store: &mut Store,
    stage: &Path,
    previous: &[Bar],
    batch: &mut Batch,
) -> Result<()> {
    let catalog_root = store.root.join("catalog").canonicalize()?;
    let stage_root = stage.join("catalog");
    fs::create_dir(&stage_root)?;
    let stage_root = stage_root.canonicalize()?;
    let catalog = ParquetDataCatalog::builder()
        .uri(stage_root.to_str().context("Staging path must be UTF-8")?)
        .build()?;
    let changes: BTreeMap<_, _> = batch
        .changes
        .iter()
        .map(|change| (change.window(), *change))
        .collect();
    let touched_init: BTreeSet<_> = previous
        .iter()
        .filter(|bar| changes.contains_key(&bar.ts_event))
        .map(|bar| bar.ts_init.as_u64())
        .collect();
    let files = store.catalog.query_files(
        &NautilusDataType::Bar.into(),
        Some(vec![batch.kind.to_string()]),
        None,
        None,
    )?;
    let mut modified = BTreeSet::new();
    for file in files {
        let (start, end) =
            parse_filename_timestamps(&file).context("Unexpected CTP Parquet filename")?;
        if touched_init.range(start..=end).next().is_none() {
            continue;
        }
        let absolute = catalog_root
            .join(&file)
            .canonicalize()
            .with_context(|| format!("Locating Catalog file {file}"))?;
        let relative = absolute.strip_prefix(&catalog_root)?.to_owned();
        let rows = store
            .catalog
            .query::<Bar>()
            .files(vec![file])
            .optimize_file_loading(false)
            .execute()?;
        let mut output = Vec::with_capacity(rows.len());
        for bar in rows {
            if let Some(change) = changes.get(&bar.ts_event) {
                ensure!(
                    modified.insert(bar.ts_event),
                    "Duplicate Bar window when preparing reconciliation"
                );
                if let Some(after) = change.apply(Some(bar), true) {
                    output.push(after);
                }
            } else {
                output.push(bar);
            }
        }
        let replace = !output.is_empty();
        if replace {
            let staged =
                catalog.write_to_parquet(&output, Some(start.into()), Some(end.into()), None)?;
            ensure!(
                stage_root
                    .join(&staged)
                    .canonicalize()
                    .with_context(|| format!("Locating staged replacement {}", staged.display()))?
                    .strip_prefix(&stage_root)?
                    == relative,
                "Nautilus produced an unexpected replacement path"
            );
        }
        batch.files.push(FileAction { relative, replace });
    }
    let inserts = batch
        .changes
        .iter()
        .filter(|change| matches!(change, Change::Insert(_)))
        .count();
    ensure!(
        modified.len() + inserts == batch.changes.len(),
        "Reconciliation could not locate existing Bar rows"
    );
    sync_prepared(stage, batch)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn prepare_insertions(store: &Store, stage: &Path, batch: &mut Batch) -> Result<()> {
    let mut bars: Vec<_> = batch
        .changes
        .iter_mut()
        .filter_map(|change| {
            let Change::Insert(bar) = change else {
                return None;
            };
            bar.ts_init = batch.at;
            Some(*bar)
        })
        .collect();
    if bars.is_empty() {
        return Ok(());
    }
    ensure!(
        store
            .catalog
            .query_last_timestamp(&NautilusDataType::Bar.into(), Some(&batch.kind.to_string()))?
            .is_none_or(|last| last < batch.at.as_u64()),
        "Reconciliation publication precedes recorded data"
    );
    bars.sort_unstable_by_key(|bar| bar.ts_event);
    let stage_root = stage.join("catalog").canonicalize()?;
    let catalog = ParquetDataCatalog::builder()
        .uri(stage_root.to_str().context("Staging path must be UTF-8")?)
        .build()?;
    let staged = catalog.write_to_parquet(&bars, None, None, None)?;
    let staged = stage_root
        .join(&staged)
        .canonicalize()
        .with_context(|| format!("Locating staged insert {}", staged.display()))?;
    let relative = staged.strip_prefix(&stage_root)?.to_owned();
    batch.files.push(FileAction {
        relative,
        replace: true,
    });
    sync_prepared(stage, batch)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn sync_prepared(stage: &Path, batch: &Batch) -> Result<()> {
    for action in &batch.files {
        if action.replace {
            let path = stage.join("catalog").join(&action.relative);
            File::open(&path)?.sync_all()?;
            for parent in path.ancestors().skip(1) {
                if parent == stage {
                    break;
                }
                sync_dir(parent)?;
            }
        }
    }
    Ok(())
}
