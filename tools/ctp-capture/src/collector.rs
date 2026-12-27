//! Evidence log ownership, receiver and bounded phase completion.

use super::*;

pub(super) fn replay_command_rejection(read_only_restart: bool, event: &Value) -> bool {
    read_only_restart
        && event["domain"] == "Trader"
        && event["connection"] == "primary"
        && matches!(
            event["kind"].as_str(),
            Some("insert_response" | "insert_error" | "cancel_response" | "cancel_error")
        )
        && event["error_id"].as_i64().is_some_and(|code| code != 0)
}

pub(super) struct Collector {
    pub(super) rx: Receiver<Value>,
    pub(super) failed: Arc<AtomicBool>,
    pub(super) log: BufWriter<fs::File>,
    pub(super) events: usize,
    pub(super) execution_ingress: Arc<AtomicU64>,
    pub(super) bridge: bool,
    pub(super) observed_rejection: Option<(i32, String)>,
    pub(super) read_only_restart: bool,
}
impl Collector {
    pub(super) fn record(&mut self, e: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.log, e)?;
        writeln!(self.log)?;
        self.log.flush()?;
        self.events += 1;
        if self.bridge
            && (e["kind"] == "account" && e["request_id"] == 44
                || (e["kind"] == "order"
                    && e["request_id"] == 82
                    && env::var("CTP_BRIDGE_QUERY_ACK").as_deref() == Ok("1"))
                || matches!(
                    e["kind"].as_str(),
                    Some(
                        "command_required"
                            | "test_insert"
                            | "test_cancel"
                            | "order_update"
                            | "trade_update"
                    )
                ))
        {
            let mut stdout = std::io::stdout().lock();
            let written = writeln!(stdout, "CTP_BRIDGE {}", e).and_then(|()| stdout.flush());
            if let Err(error) = written {
                if error.kind() == std::io::ErrorKind::BrokenPipe {
                    self.bridge = false;
                } else {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn execution_epoch(&self) -> u64 {
        self.execution_ingress.load(Ordering::Acquire)
    }

    pub(super) fn can_publish_execution(&self, epoch: u64) -> bool {
        !self.failed.load(Ordering::Acquire) && self.execution_epoch() == epoch
    }

    pub(super) fn wait(&mut self, phase: &str, done: impl FnMut(&Value) -> bool) -> Result<()> {
        self.wait_for(phase, Duration::from_secs(25), done)
    }

    pub(super) fn wait_for(
        &mut self,
        phase: &str,
        timeout: Duration,
        mut done: impl FnMut(&Value) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(
                !self.failed.load(Ordering::Acquire),
                "Callback queue failed during {phase}; collected evidence is incomplete"
            );
            ensure!(Instant::now() < deadline, "Timeout during {phase}");
            let e = match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => bail!("Callback channel closed during {phase}"),
            };
            self.record(&e)?;
            ensure!(
                e["kind"] != "front_disconnected",
                "Front disconnected during {phase}"
            );
            if replay_command_rejection(self.read_only_restart, &e) {
                // This process has no order command path. Preserve the typed
                // rejection and its phase without treating it as the response
                // to our current login/query. Its historical identity and
                // server replay coverage are NOT established by this fact.
                self.record(&json!({"kind":"read_only_replayed_command_error_observed",
                    "received_ns":now_ns().to_string(),"request_id":e["request_id"],
                    "data":{"phase":phase,"callback_kind":e["kind"],"error_id":e["error_id"],
                        "historical_identity":"UNPROVEN"}}))?;
                continue;
            }
            if let Some(code) = e["error_id"].as_i64() {
                ensure!(
                    code == 0
                        || self
                            .observed_rejection
                            .as_ref()
                            .is_some_and(|(id, reference)| {
                                e["domain"] == "Trader"
                                    && e["request_id"] == *id
                                    && matches!(
                                        e["kind"].as_str(),
                                        Some("insert_response" | "insert_error")
                                    )
                                    && (e["data"].is_null()
                                        || e["data"]["OrderRef"].as_str().map(str::trim)
                                            == Some(reference))
                            }),
                    "SDK reported error {code} during {phase} (domain={}, kind={}, request_id={}); raw error text suppressed",
                    e["domain"],
                    e["kind"],
                    e["request_id"]
                );
            }
            if done(&e) {
                return Ok(());
            }
        }
    }

    pub(super) fn query(&mut self, kind: &str, id: i32, return_code: i32) -> Result<()> {
        ensure!(return_code == 0, "{kind} request returned {return_code}");
        self.wait(kind, |e| {
            e["domain"] == "Trader"
                && e["kind"] == kind
                && e["request_id"] == id
                && e["is_last"] == true
        })
    }
}
