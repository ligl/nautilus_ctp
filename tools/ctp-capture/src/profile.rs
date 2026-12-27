//! Profile schemas, credential input and verified SDK paths.

use super::*;

#[derive(Deserialize)]
pub(super) struct TransportProfile {
    pub(super) environment_id: String,
    pub(super) sdk: Sdk,
    pub(super) connection: Connection,
    pub(super) state: State,
}

#[derive(Deserialize)]
pub(super) struct Binding {
    pub(super) revision: String,
    pub(super) default_features: bool,
    pub(super) features: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct Sdk {
    pub(super) version: String,
    pub(super) md_library: PathBuf,
    pub(super) md_sha256: String,
    pub(super) trader_library: PathBuf,
    pub(super) trader_sha256: String,
}

#[derive(Deserialize)]
pub(super) struct Connection {
    pub(super) md_front: String,
    pub(super) trader_front: String,
    pub(super) production_mode: bool,
}

#[derive(Deserialize)]
pub(super) struct State {
    pub(super) root: PathBuf,
}

#[derive(Deserialize)]
pub(super) struct Execution {
    pub(super) login_enabled: bool,
    pub(super) orders_enabled: bool,
}

pub(super) struct Login {
    pub(super) broker: String,
    pub(super) user: String,
    pub(super) password: String,

    pub(super) authentication: Option<(String, String)>,
}

pub(super) fn verify_file(path: &Path, expected: &str) -> Result<()> {
    let bytes = fs::read(path).with_context(|| format!("Read library {}", path.display()))?;
    ensure!(
        format!("{:x}", Sha256::digest(bytes)) == expected,
        "Library SHA-256 mismatch: {}",
        path.display()
    );
    Ok(())
}

pub(super) fn prepare_run(profile: &TransportProfile) -> Result<PathBuf> {
    verify_file(&profile.sdk.md_library, &profile.sdk.md_sha256)?;
    verify_file(&profile.sdk.trader_library, &profile.sdk.trader_sha256)?;
    let run_dir = profile
        .state
        .root
        .join(format!("run-{}-{}", now_ns(), std::process::id()));
    fs::create_dir_all(&profile.state.root)?;
    fs::DirBuilder::new().mode(0o700).create(&run_dir)?;
    fs::create_dir(run_dir.join("md-flow"))?;
    fs::create_dir(run_dir.join("trader-flow"))?;
    Ok(run_dir)
}
