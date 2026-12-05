//! Shared checkpoint publication for validation probes only.
//! Single writer, fresh test directory. Not a production journal or multi-writer lock.
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{fs, path::Path};

pub fn publish_checkpoint(dir: &Path, name: &str, body: &Value) -> Result<()> {
    publish_with_boundary(dir, name, body, |_| Ok(()))
}

pub fn publish_with_boundary(
    dir: &Path,
    name: &str,
    body: &Value,
    mut boundary: impl FnMut(&'static str) -> Result<()>,
) -> Result<()> {
    let pending = dir.join(format!("{name}.pending"));
    let committed = dir.join(name);
    ensure!(!committed.exists(), "Checkpoint already published");
    let mut file = fs::OpenOptions::new().create_new(true).write(true).open(&pending)?;
    serde_json::to_writer(&mut file, body)?;
    boundary("written")?;
    file.sync_all()?;
    boundary("file_synced")?;
    fs::rename(pending, committed)?;
    boundary("renamed")?;
    fs::File::open(dir)?.sync_all()?;
    boundary("directory_synced")?;
    Ok(())
}
