//! Native Catalog/Redis proof for CTP session bars, metadata, and partial-bar state.
mod auto_hooks;
#[allow(dead_code)]
#[path = "../../semantic-probe/src/session_bar_live.rs"]
mod live;
#[allow(dead_code)]
#[path = "../../semantic-probe/src/session_bars.rs"]
mod model;
use ahash::AHashMap;
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use nautilus_common::{
    cache::{
        CacheConfig,
        database::{CacheDatabaseAdapter, CacheDatabaseFactory},
    },
    live::get_runtime,
};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_infrastructure::redis::cache::RedisCacheConfig;
use nautilus_model::{
    custom_data,
    data::{Bar, BarType, CustomData, Data, DataType},
    identifiers::{ActorId, InstrumentId, TraderId},
};
use nautilus_persistence::backend::parquet::catalog::ParquetDataCatalog;
use nautilus_serialization::{arrow_custom_data, ensure_custom_data_registered};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    net::TcpListener,
    path::Path,
    process::{Child, Command},
    sync::Arc,
    time::Duration,
};
#[arrow_custom_data]
#[custom_data]
pub struct CtpSessionBarContext {
    pub instrument_id: InstrumentId,
    pub bar_type: BarType,
    pub trading_day: String,
    pub window_start: UnixNanos,
    pub active_duration_ns: u64,
    pub emitted_at_ns: u64,
    pub partial: bool,
    pub policy: String,
    pub calendar: String,
    pub schema_version: u32,
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
}
fn register() {
    ensure_custom_data_registered::<CtpSessionBarContext>();
}
fn read(path: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write(path: impl AsRef<Path>, v: &Value) -> Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(&serde_json::to_vec_pretty(v)?)?;
    f.sync_all()?;
    Ok(())
}
fn data_type(id: &str) -> DataType {
    DataType::new("CtpSessionBarContext", None, Some(format!("{id}:I.CTPBAR")))
}
fn wrap(id: &str, e: &model::Emission) -> Result<CustomData> {
    let c = &e.context;
    let payload = CtpSessionBarContext {
        instrument_id: e.bar.bar_type.instrument_id(),
        bar_type: e.bar.bar_type,
        trading_day: c["trading_day"].as_str().unwrap().into(),
        window_start: UnixNanos::from(c["window_start"].as_u64().unwrap()),
        active_duration_ns: c["active_duration_ns"].as_u64().unwrap(),
        emitted_at_ns: c["emitted_at_ns"].as_u64().unwrap(),
        partial: c["partial"].as_bool().unwrap(),
        policy: c["policy"].as_str().unwrap().into(),
        calendar: c["calendar"].as_str().unwrap().into(),
        schema_version: 1,
        ts_event: e.bar.ts_event,
        ts_init: e.bar.ts_init,
    };
    Ok(CustomData::new(Arc::new(payload), data_type(id)))
}
fn catalog(root: &Path) -> ParquetDataCatalog {
    ParquetDataCatalog::new(root, None, None, None, None)
}
fn persist(
    root: &Path,
    id: &str,
    rows: &[model::Emission],
    drop_last_context: bool,
) -> Result<Value> {
    fs::create_dir_all(root)?;
    let cat = catalog(root);
    let bars: Vec<_> = rows.iter().map(|r| r.bar).collect();
    cat.write_to_parquet(&bars, None, None, None)?;
    let mut contexts = rows
        .iter()
        .map(|r| wrap(id, r))
        .collect::<Result<Vec<_>>>()?;
    if drop_last_context {
        contexts.pop();
    }
    cat.write_custom_data_batch(contexts.clone(), None, None, Some(true))?;
    Ok(json!({"bars":bars,"contexts":contexts}))
}
fn load(root: &Path, id: &str) -> Result<(Vec<Bar>, Vec<CustomData>)> {
    let mut cat = catalog(root);
    let bars = cat.bars(Some(vec!["I.CTPBAR".into()]), None, None)?;
    let rows = cat.query_custom_data_dynamic(
        "CtpSessionBarContext",
        Some(&[format!("{id}:I.CTPBAR")]),
        None,
        None,
        None,
        None,
        true,
    )?;
    let custom = rows
        .into_iter()
        .map(|d| match d {
            Data::Custom(c) => Ok(c),
            _ => anyhow::bail!("Expected custom data"),
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((bars, custom))
}
fn pair(bars: Vec<Bar>, contexts: Vec<CustomData>) -> Result<Vec<(Bar, CustomData)>> {
    let mut map = BTreeMap::new();
    for c in contexts {
        let p = c
            .data
            .as_any()
            .downcast_ref::<CtpSessionBarContext>()
            .context("Wrong decoded native type")?;
        ensure!(p.schema_version == 1, "CONTEXT_VERSION");
        let key = (p.bar_type.to_string(), p.ts_event.as_u64());
        ensure!(map.insert(key, c).is_none(), "DUPLICATE_CONTEXT");
    }
    let mut rows = vec![];
    for b in bars {
        let key = (b.bar_type.to_string(), b.ts_event.as_u64());
        let c = map.remove(&key).context("MISSING_BAR_CONTEXT")?;
        rows.push((b, c));
    }
    ensure!(map.is_empty(), "EXTRA_CONTEXT");
    rows.sort_by_key(|r| r.0.ts_event);
    Ok(rows)
}
fn replay(case: Value, rows: Vec<(Bar, CustomData)>) -> Result<Value> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(live::replay(case, rows))
}
fn open(root: &Path) -> Result<Box<dyn CacheDatabaseAdapter>> {
    let server = read(root.join("redis.json"))?;
    let cfg = RedisCacheConfig {
        host: Some("127.0.0.1".into()),
        port: Some(server["port"].as_u64().unwrap() as u16),
        number_of_retries: 0,
        ..Default::default()
    };
    let cache = CacheConfig {
        use_trader_prefix: true,
        use_instance_id: false,
        buffer_interval_ms: Some(0),
        ..Default::default()
    };
    get_runtime().block_on(cfg.create(TraderId::from("CTPBAR-001"), UUID4::new(), cache))
}
fn actor(name: &str) -> ActorId {
    ActorId::from(name)
}
fn save_state(db: &dyn CacheDatabaseAdapter, name: &str, v: &Value) -> Result<()> {
    let mut data = AHashMap::new();
    data.insert(
        "checkpoint".to_string(),
        Bytes::from(serde_json::to_vec(v)?),
    );
    db.update_actor(&actor(name), &data)
}
fn load_state(db: &dyn CacheDatabaseAdapter, name: &str) -> Result<Value> {
    let state = db.load_actor(&actor(name))?;
    Ok(serde_json::from_slice(
        state.get("checkpoint").context("CHECKPOINT_MISSING")?,
    )?)
}
fn spec(root: &Path) -> Result<Value> {
    read(root.join("spec.json"))
}
fn case(root: &Path, id: &str) -> Result<Value> {
    Ok(spec(root)?["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .context("Unknown case")?
        .clone())
}
fn stage(id: &str, root: &Path) -> Result<Value> {
    if id.starts_with("auto_") {
        // State loading blocks the node thread while Redis I/O runs on Nautilus workers.
        return get_runtime().block_on(auto_hooks::run(root, id));
    }
    if id == "catalog_write" {
        register();
        let mut records = vec![];
        for c in spec(root)?["cases"].as_array().unwrap() {
            let name = c["id"].as_str().unwrap();
            let (rows, _) = model::candidate(c)?;
            let written = persist(&root.join("catalogs").join(name), name, &rows, false)?;
            records.push(json!({"id":name,"written":written}));
        }
        let c = case(root, "hour_recess")?;
        let (rows, _) = model::candidate(&c)?;
        persist(&root.join("catalog-gap"), "hour_recess", &rows, true)?;
        return Ok(json!({"records":records,"gap_catalog_written":true}));
    }
    if let Some(name) = id.strip_prefix("catalog_read/") {
        let path = root.join("catalogs").join(name);
        let before = load(&path, name)
            .err()
            .context("Unregistered custom decode should fail")?
            .to_string();
        register();
        let (bars, contexts) = load(&path, name)?;
        let actual = json!({"bars":bars,"contexts":contexts});
        let written = read(root.join("catalog_write.json"))?["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == name)
            .unwrap()["written"]
            .clone();
        let equal = actual == written;
        let node = replay(case(root, name)?, pair(bars, contexts)?)?;
        return Ok(
            json!({"unregistered_read_error":before,"native_roundtrip_equal":equal,"node":node,"matched":equal&&node["matched"]==true}),
        );
    }
    if id == "catalog_gap" {
        register();
        let (bars, contexts) = load(&root.join("catalog-gap"), "hour_recess")?;
        let reason = pair(bars, contexts)
            .err()
            .context("Expected missing context")?
            .to_string();
        return Ok(json!({"reason":reason,"matched":reason=="MISSING_BAR_CONTEXT"}));
    }
    if id == "redis_write" {
        register();
        let mut db = open(root)?;
        let mut written = vec![];
        let (e, _) = model::candidate(&case(root, "weekday_trading_day")?)?;
        let bar_error = db
            .add_bar(&e[0].bar)
            .err()
            .context("Redis bar must remain unsupported")?
            .to_string();
        let load_error = db
            .load_bars(&model::instrument())
            .err()
            .context("Redis bar load must remain unsupported")?
            .to_string();
        for c in spec(root)?["cases"].as_array().unwrap() {
            let name = c["id"].as_str().unwrap();
            let (rows, _) = model::candidate(c)?;
            let contexts = rows
                .iter()
                .map(|e| wrap(name, e))
                .collect::<Result<Vec<_>>>()?;
            for c in &contexts {
                db.add_custom_data(c)?;
            }
            written.push(json!({"id":name,"contexts":contexts}));
        }
        db.close()?;
        return Ok(
            json!({"written":written,"bar_save_error":bar_error,"bar_load_error":load_error,"matched":true}),
        );
    }
    if id == "redis_read" {
        let mut db = open(root)?;
        let (before, unusable) = match db.load_custom_data(&data_type("weekday_trading_day")) {
            Ok(rows) => (
                json!({"api_result":"OK","count":rows.len(),"coverage_accepted":false}),
                rows.is_empty(),
            ),
            Err(error) => (
                json!({"api_result":"ERROR","error":error.to_string(),"coverage_accepted":false}),
                true,
            ),
        };
        let saved = read(root.join("redis_write.json"))?;
        let direct_error =
            CustomData::from_json_bytes(&serde_json::to_vec(&saved["written"][0]["contexts"][0])?)
                .err()
                .context("Unregistered JSON must not decode")?
                .to_string();
        register();
        let mut records = vec![];
        for row in read(root.join("redis_write.json"))?["written"]
            .as_array()
            .unwrap()
        {
            let id = row["id"].as_str().unwrap();
            let restored = db.load_custom_data(&data_type(id))?;
            records.push(
                json!({"id":id,"matched":json!(restored)==row["contexts"],"count":restored.len()}),
            );
        }
        db.close()?;
        return Ok(
            json!({"unregistered_read":before,"unregistered_direct_json_error":direct_error,
                "missing_coverage_blocks_recovery":unusable,"matched":unusable&&records.iter().all(|r|r["matched"]==true),"records":records}),
        );
    }
    if id == "checkpoint_source" {
        let c = case(root, "two_trading_days")?;
        let mut agg = model::Candidate::new(&c)?;
        let mut output = vec![];
        for raw in c["snapshots"].as_array().unwrap().iter().take(5) {
            output.extend(agg.snapshot(raw)?);
        }
        ensure!(output.is_empty(), "Source must stop mid first daily bar");
        let envelope = json!({"schema":1,"cursor":5,"model":agg.checkpoint()});
        let mut db = open(root)?;
        save_state(db.as_ref(), "CTP-BAR-STATE", &envelope)?;
        db.close()?;
        return Ok(
            json!({"envelope":envelope,"prefix_snapshots":5,"bar_emissions":0,"matched":true}),
        );
    }
    if id == "checkpoint_resume" || id == "checkpoint_again" {
        register();
        let c = case(root, "two_trading_days")?;
        let mut db = open(root)?;
        let loaded = load_state(db.as_ref(), "CTP-BAR-STATE")?;
        ensure!(loaded["schema"] == 1, "Bad envelope schema");
        let cursor = loaded["cursor"].as_u64().context("Missing cursor")? as usize;
        ensure!(
            cursor <= c["snapshots"].as_array().unwrap().len(),
            "Invalid input cursor"
        );
        let mut agg = model::Candidate::restore(&c, &loaded["model"])?;
        let mut rows = vec![];
        for raw in c["snapshots"].as_array().unwrap().iter().skip(cursor) {
            rows.extend(agg.snapshot(raw)?);
        }
        rows.extend(agg.advance(c["finish_ns"].as_u64().unwrap()));
        let actual: Vec<_> = rows.iter().map(model::canonical_emission).collect();
        let matched = if id == "checkpoint_resume" {
            json!(actual) == c["expected"]
        } else {
            rows.is_empty() && cursor == c["snapshots"].as_array().unwrap().len()
        };
        if id == "checkpoint_resume" {
            persist(
                &root.join("recovered-catalog"),
                "two_trading_days",
                &rows,
                false,
            )?;
        }
        let completed = json!({"schema":1,"cursor":c["snapshots"].as_array().unwrap().len(),"model":agg.checkpoint()});
        save_state(db.as_ref(), "CTP-BAR-STATE", &completed)?;
        db.close()?;
        return Ok(
            json!({"loaded":loaded,"processed_suffix":agg.normalized,"emitted":actual,"completed":completed,"matched":matched}),
        );
    }
    if id == "recovered_read" {
        register();
        let (bars, contexts) = load(&root.join("recovered-catalog"), "two_trading_days")?;
        let node = replay(case(root, "two_trading_days")?, pair(bars, contexts)?)?;
        return Ok(json!({"matched":node["matched"],"node":node}));
    }
    if id == "checkpoint_controls" {
        let original = read(root.join("checkpoint_source.json"))?["envelope"].clone();
        let c = case(root, "two_trading_days")?;
        let mut records = vec![];
        let mut db = open(root)?;
        let missing = load_state(db.as_ref(), "CTP-ABSENT")
            .unwrap_err()
            .to_string();
        db.close()?;
        records
            .push(json!({"id":"missing","reason":missing,"matched":missing=="CHECKPOINT_MISSING"}));
        for mode in ["corrupt", "active_lost", "calendar_changed"] {
            let mut state = original.clone();
            if mode == "active_lost" {
                state["model"]["active"] = json!([]);
            }
            if mode == "calendar_changed" {
                state["model"]["configuration"]["sessions"][0]["day"] = json!("20261110");
            }
            let name = format!("CTP-CONTROL-{mode}");
            let mut db = open(root)?;
            if mode == "corrupt" {
                let mut map = AHashMap::new();
                map.insert("checkpoint".into(), Bytes::from_static(b"{broken"));
                db.update_actor(&actor(&name), &map)?;
            } else {
                save_state(db.as_ref(), &name, &state)?;
            }
            db.close()?;
            let mut db = open(root)?;
            let restored = load_state(db.as_ref(), &name)
                .and_then(|s| model::Candidate::restore(&c, &s["model"]).map(|_| ()));
            db.close()?;
            let reason = restored
                .err()
                .context("Expected recovery protection")?
                .to_string();
            let matched = match mode {
                "active_lost" => reason == "CHECKPOINT_ACTIVE_MISSING",
                "calendar_changed" => reason == "CHECKPOINT_CALENDAR_MISMATCH",
                _ => reason.contains("key must be a string"),
            };
            records.push(json!({"id":mode,"reason":reason,"matched":matched}));
        }
        return Ok(json!({"matched":records.iter().all(|r|r["matched"]==true),"records":records}));
    }
    anyhow::bail!("Unknown stage {id}")
}
struct RedisServer(Child);
impl Drop for RedisServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--stage") {
        ensure!(args.len() == 4, "--stage id root output");
        let mut result = stage(&args[1], Path::new(&args[2]))?;
        result["process_id"] = json!(std::process::id());
        return write(&args[3], &result);
    }
    ensure!(
        args.len() == 3,
        "persistence-probe <session-spec> <new-directory> <output>"
    );
    let root = Path::new(&args[1]);
    ensure!(!root.exists(), "Use a new directory");
    fs::create_dir_all(root)?;
    let spec = read(&args[0])?;
    ensure!(
        spec["id"] == "CTP-SESSION-BAR-009",
        "Expected session profile"
    );
    write(root.join("spec.json"), &spec)?;
    let listener =
        TcpListener::bind("127.0.0.1:0").context("Local Redis needs loopback TCP permission")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let redis_dir = root.join("redis");
    fs::create_dir(&redis_dir)?;
    let redis_dir = fs::canonicalize(redis_dir)?;
    let log = fs::File::create(redis_dir.join("server.log"))?;
    let server = RedisServer(
        Command::new("redis-server")
            .args([
                "--bind",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--save",
                "",
                "--appendonly",
                "no",
                "--protected-mode",
                "yes",
                "--dir",
            ])
            .arg(&redis_dir)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?,
    );
    let mut ready = false;
    for _ in 0..100 {
        let ping = Command::new("redis-cli")
            .args(["-h", "127.0.0.1", "-p", &port.to_string(), "PING"])
            .output()?;
        if ping.status.success() && String::from_utf8_lossy(&ping.stdout).trim() == "PONG" {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    ensure!(ready, "Owned temporary Redis failed to start");
    write(
        root.join("redis.json"),
        &json!({"port":port,"host":"127.0.0.1","owned_temporary_instance":true,"aof":false,"rdb":false}),
    )?;
    let exe = std::env::current_exe()?;
    let mut records = vec![];
    let run = |id: &str, records: &mut Vec<Value>| -> Result<()> {
        let name = id.replace('/', "-");
        let output = root.join(format!("{name}.json"));
        let log = fs::File::create(root.join(format!("{name}.log")))?;
        let status = Command::new(&exe)
            .args(["--stage", id])
            .arg(root)
            .arg(&output)
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        ensure!(
            status.success(),
            "Stage {id} failed; inspect {}",
            root.join(format!("{name}.log")).display()
        );
        let result = read(output)?;
        records.push(json!({"id":id,"result":result}));
        Ok(())
    };
    run("catalog_write", &mut records)?;
    for c in spec["cases"].as_array().unwrap() {
        run(
            &format!("catalog_read/{}", c["id"].as_str().unwrap()),
            &mut records,
        )?;
    }
    for id in [
        "catalog_gap",
        "redis_write",
        "redis_read",
        "checkpoint_source",
        "checkpoint_resume",
        "checkpoint_again",
        "recovered_read",
        "checkpoint_controls",
        "auto_source",
        "auto_resume",
        "auto_again",
    ] {
        run(id, &mut records)?;
    }
    drop(server);
    let matched = records.iter().all(|r| {
        r["result"]["matched"]
            .as_bool()
            .unwrap_or(r["id"] == "catalog_write")
    });
    write(
        &args[2],
        &json!({"id":"CTP-PERSISTENCE-010","spec":spec,"experiment_completed":true,"expectations_matched":matched,
        "owned_redis_stopped":true,"ctp_full_compatibility":"UNVERIFIED","results":records}),
    )?;
    ensure!(
        matched,
        "Persistence expectations unmet; inspect saved result"
    );
    println!("Native Catalog/Redis and partial-session state evidence recorded");
    Ok(())
}
