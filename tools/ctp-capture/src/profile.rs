//! Profile schemas, credential input and verified SDK paths.

use super::*;

#[cfg(feature = "tts")]
#[derive(Deserialize)]
pub(super) struct Profile {
    pub(super) schema_version: u32,
    pub(super) binding: Binding,
    #[serde(flatten)]
    pub(super) transport: TransportProfile,
    pub(super) credentials: Credentials,
    pub(super) execution: Execution,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct TransportProfile {
    pub(super) environment_id: String,
    pub(super) sdk: Sdk,
    pub(super) connection: Connection,
    pub(super) state: State,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct Binding {
    pub(super) revision: String,
    pub(super) default_features: bool,
    pub(super) features: Vec<String>,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct Sdk {
    pub(super) version: String,
    pub(super) md_library: PathBuf,
    pub(super) md_sha256: String,
    pub(super) trader_library: PathBuf,
    pub(super) trader_sha256: String,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct Connection {
    pub(super) md_front: String,
    pub(super) trader_front: String,
    #[cfg(feature = "tts")]
    pub(super) broker_id_published: String,
    pub(super) production_mode: bool,
}
#[cfg(feature = "tts")]
#[derive(Deserialize)]
pub(super) struct Credentials {
    pub(super) user_id_env: String,
    pub(super) password_env: String,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct State {
    pub(super) root: PathBuf,
}
#[cfg(not(feature = "localctp"))]
#[derive(Deserialize)]
pub(super) struct Execution {
    pub(super) login_enabled: bool,
    pub(super) orders_enabled: bool,
}

#[cfg(not(feature = "localctp"))]
pub(super) struct Login {
    pub(super) broker: String,
    pub(super) user: String,
    pub(super) password: String,
    #[cfg(feature = "simnow")]
    pub(super) authentication: Option<(String, String)>,
}

#[cfg(feature = "tts")]
pub(super) fn secret(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| {
            format!("Set {name} in the launching environment; do not pass credentials as arguments")
        })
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

#[cfg(feature = "tts")]
pub(super) fn load_profile_for(path: &str, order_test: bool) -> Result<Profile> {
    let profile: Profile = toml::from_str(&fs::read_to_string(path)?)?;
    ensure!(
        profile.schema_version == 1 && profile.transport.environment_id == "tts-7x24",
        "Only the TTS 7x24 profile is supported"
    );
    ensure!(
        profile.binding.revision == REVISION && !profile.binding.default_features,
        "Binding baseline mismatch"
    );
    let expected: HashSet<_> = ["v1alpha1", "openctp", "ctp_v6_7_2"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    ensure!(
        profile
            .binding
            .features
            .iter()
            .cloned()
            .collect::<HashSet<_>>()
            == expected
            && profile.transport.sdk.version == "6.7.2",
        "Only the isolated 6.7.2 build is supported"
    );
    ensure!(
        profile.execution.orders_enabled == order_test,
        "Profile order permission must match the selected mode"
    );
    Ok(profile)
}

#[cfg(feature = "tts")]
pub(super) fn load_profile(path: &str) -> Result<Profile> {
    load_profile_for(path, false)
}

#[cfg(not(feature = "localctp"))]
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
