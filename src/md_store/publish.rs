//! Atomic publication of a corrected Bar partition in the canonical Catalog.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Write},
    path::Path,
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::data::BarType;
use serde::{Deserialize, Serialize};

#[cfg(any(feature = "ctp", feature = "openctp"))]
use crate::market_data::CtpBar;
#[cfg(any(feature = "ctp", feature = "openctp"))]
use nautilus_persistence::backend::parquet::{
    catalog::ParquetDataCatalog, paths::parse_filename_timestamps,
};
#[cfg(any(feature = "ctp", feature = "openctp"))]
use std::collections::{BTreeMap, BTreeSet};

use super::{Store, bar_files};

const DIRECTORY: &str = "bar-publication";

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
    fs::create_dir_all(root)?;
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

#[derive(Debug, Serialize, Deserialize)]
struct Batch {
    kind: BarType,
    revision: UUID4,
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
pub(crate) fn recover(store: &Store) -> Result<()> {
    let base = store.state.join(DIRECTORY);
    let pending = base.join("pending");
    if pending.try_exists()? {
        let _publication = publication_lock(&store.state)?;
        install(store, &base, &pending)?;
    }
    Ok(())
}

/// Remove temporary copies from attempts that stopped before publication.
pub(crate) fn clean_staging(root: &Path) -> Result<()> {
    let entries = match fs::read_dir(root.join(DIRECTORY)) {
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

fn install(store: &Store, base: &Path, pending: &Path) -> Result<()> {
    let batch = read_batch(pending)?;
    let partition = bar_files::partition(batch.kind);
    install_partition(&store.root, pending, &partition, batch.revision)?;
    let mut epoch_file = tempfile::NamedTempFile::new_in(base)?;
    writeln!(epoch_file, "{}", batch.revision)?;
    epoch_file.as_file().sync_all()?;
    epoch_file.persist(base.join("epoch"))?;
    sync_dir(base)?;
    let retired = base.join(format!(".stage-installed-{}", UUID4::new()));
    fs::rename(pending, &retired)?;
    sync_dir(base)?;
    fs::remove_dir_all(retired)?;
    sync_dir(base)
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
    for parent in current
        .ancestors()
        .skip(1)
        .take_while(|parent| *parent != root)
    {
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

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub(crate) fn publish(
    store: &mut Store,
    kind: BarType,
    previous: &BTreeMap<UnixNanos, CtpBar>,
    changes: &[CtpBar],
) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let base = store.state.join(DIRECTORY);
    fs::create_dir_all(&base)?;
    sync_dir(&store.state)?;
    sync_dir(&store.root)?;
    let stage = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(&base)?;
    let revision = UUID4::new();
    let batch = Batch { kind, revision };
    prepare_partition(store, stage.path(), kind, changes, previous, revision)?;
    let mut manifest = File::create(stage.path().join("batch.json"))?;
    serde_json::to_writer(&mut manifest, &batch)?;
    manifest.sync_all()?;
    sync_dir(stage.path())?;
    let _publication = publication_lock(&store.state)?;
    let pending = base.join("pending");
    ensure!(
        !pending.try_exists()?,
        "Recover the pending Bar publication before publishing"
    );
    fs::rename(stage.path(), &pending)?;
    sync_dir(&base)?;
    install(store, &base, &pending)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn prepare_partition(
    store: &mut Store,
    stage: &Path,
    kind: BarType,
    changes: &[CtpBar],
    previous: &BTreeMap<UnixNanos, CtpBar>,
    revision: UUID4,
) -> Result<()> {
    let relative = bar_files::partition(kind);
    let current_root = store.root.join("catalog");
    let stage_root = stage.join("catalog");
    let partition = stage_root.join(relative);
    fs::create_dir_all(&partition)?;
    let staged = ParquetDataCatalog::builder()
        .uri(stage_root.to_str().context("Staging path must be UTF-8")?)
        .build()?;
    let mut replaced = BTreeSet::new();
    let mut touched = BTreeSet::new();
    let mut inserted = BTreeMap::<UnixNanos, Vec<CtpBar>>::new();
    for &bar in changes {
        if let Some(before) = previous.get(&bar.ts_event) {
            replaced.insert(bar.ts_event);
            touched.insert(before.ts_init);
        }
        inserted.entry(bar.ts_init).or_default().push(bar);
    }
    for file in bar_files::files(store, kind, None, None)? {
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
        let mut rows = bar_files::read_extended(store, &file, kind)?;
        rows.retain(|bar| !replaced.remove(&bar.ts_event));
        let times: Vec<_> = inserted.range(bounds).map(|(&at, _)| at).collect();
        for at in times {
            rows.extend(inserted.remove(&at).expect("selected Bar insertions"));
        }
        if !rows.is_empty() {
            rows.sort_by_key(|bar| (bar.ts_init, bar.ts_event));
            let file = bar_files::write(&staged, &rows, Some(start.into()), Some(end.into()))?;
            File::open(stage_root.join(file))?.sync_all()?;
        }
    }
    ensure!(
        replaced.is_empty(),
        "Could not locate replaced CTP Bar rows"
    );
    for mut rows in inserted.into_values() {
        rows.sort_by_key(|bar| bar.ts_event);
        let file = bar_files::write(&staged, &rows, None, None)?;
        File::open(stage_root.join(file))?.sync_all()?;
    }
    File::create(partition.join(format!(".ctp-revision-{revision}")))?.sync_all()?;
    for directory in partition.ancestors().take_while(|parent| *parent != stage) {
        sync_dir(directory)?;
    }
    Ok(())
}
