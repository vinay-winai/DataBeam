use super::*;

#[derive(Debug, Clone)]
pub(super) struct CrocTransferWatch {
    pub(super) fast_fail_enabled: bool,
    pub(super) payload_started: bool,
    pub(super) is_receive: bool,
    pub(super) route: Option<CrocRoute>,
    pub(super) tailcat_active: bool,
    pub(super) verifying_or_saving: bool,
    pub(super) gate_depth: usize,
    pub(super) last_done: Option<u64>,
    pub(super) last_progress_at: Option<Instant>,
    pub(super) last_epoch: u64,
    pub(super) pending_change_at: Option<Instant>,
    pub(super) last_probe_at: Option<Instant>,
}

impl CrocTransferWatch {
    pub(super) fn new(fast_fail_enabled: bool, initial_epoch: u64) -> Self {
        Self {
            fast_fail_enabled,
            payload_started: false,
            is_receive: false,
            route: None,
            tailcat_active: false,
            verifying_or_saving: false,
            gate_depth: 0,
            last_done: None,
            last_progress_at: None,
            last_epoch: initial_epoch,
            pending_change_at: None,
            last_probe_at: None,
        }
    }

    #[cfg(test)]
    pub(super) fn observe_line(&mut self, line: &str, now: Instant) -> bool {
        self.observe_line_with_progress(line, now, None)
    }

    pub(super) fn observe_line_with_progress(
        &mut self,
        line: &str,
        now: Instant,
        preparsed_progress: Option<Option<&CrocProgress>>,
    ) -> bool {
        let cleaned = strip_ansi(line);
        let trimmed = cleaned.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(route) = parse_croc_route_event(trimmed) {
            self.route = Some(route);
            if route == CrocRoute::Derp {
                self.tailcat_active = true;
            }
        } else if let Some(route) = parse_croc_direction(trimmed) {
            if !self.tailcat_active && self.route.is_none() {
                self.route = Some(route);
            }
            if lower.contains("%tailscale") || lower.contains("tailcat") {
                self.tailcat_active = true;
            }
            if lower.starts_with("receiving ") {
                self.is_receive = true;
            }
            if !self.payload_started {
                self.payload_started = true;
                self.last_progress_at.get_or_insert(now);
            }
        } else if trimmed == "DATABEAM_VERIFY_V1"
            || lower.contains("verifying files")
            || lower.contains("saving files")
        {
            self.verifying_or_saving = true;
        } else if trimmed.starts_with("DATABEAM_TRANSFER_V1 ") {
            let owned;
            let progress = match preparsed_progress {
                Some(parsed) => parsed,
                None => {
                    owned = parse_croc_transfer_event(trimmed);
                    owned.as_ref()
                }
            };
            if let Some(progress) = progress {
                self.payload_started = true;
                let completed_receive = self.is_receive
                    && progress.total > 0
                    && progress.done == progress.total
                    && progress.files_done >= progress.files_total;
                if self.last_done.is_none_or(|prev| progress.done > prev) {
                    self.last_done = Some(progress.done);
                    self.last_progress_at = Some(now);
                    self.verifying_or_saving = completed_receive;
                    // Ignore a brief buffered TCP write flush (<2s) right after a network/VPN change
                    // so we do not erase the 5s stall watchdog; sustained progress >=2s later clears it.
                    if self
                        .pending_change_at
                        .is_some_and(|changed_at| now.saturating_duration_since(changed_at) >= Duration::from_secs(2))
                    {
                        self.pending_change_at = None;
                    }
                } else if completed_receive {
                    self.verifying_or_saving = true;
                }
            }
        }
        lower.contains("retrying securely") || lower.contains("transfer interruption")
    }

    pub(super) fn enter_gate(&mut self) {
        self.gate_depth = self.gate_depth.saturating_add(1);
    }

    pub(super) fn exit_gate(&mut self) {
        self.gate_depth = self.gate_depth.saturating_sub(1);
    }

    pub(super) fn should_probe_now(&mut self, now: Instant, force: bool) -> bool {
        if !self.fast_fail_enabled || !self.payload_started || self.tailcat_active {
            return false;
        }
        if force {
            self.last_probe_at = Some(now);
            return true;
        }
        let stalled_at_least_1s = self
            .last_progress_at
            .is_some_and(|at| now.saturating_duration_since(at) >= Duration::from_secs(1));
        let cooled_down = self
            .last_probe_at
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1));
        if stalled_at_least_1s && cooled_down {
            self.last_probe_at = Some(now);
            return true;
        }
        false
    }

    pub(super) fn poll_epoch(&mut self, current_epoch: u64, now: Instant) -> bool {
        if current_epoch != self.last_epoch {
            self.last_epoch = current_epoch;
            if self.payload_started && !self.tailcat_active && self.route != Some(CrocRoute::Derp) {
                self.pending_change_at = Some(now);
            }
        } else if !self.payload_started {
            self.pending_change_at = None;
        }
        should_fast_fail_croc_on_network_change(
            self.fast_fail_enabled,
            self.payload_started,
            self.route,
            self.tailcat_active,
            self.verifying_or_saving,
            self.gate_depth > 0,
            self.pending_change_at,
            self.last_progress_at,
            now,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn should_fast_fail_croc_on_network_change(
    enabled: bool,
    payload_started: bool,
    route: Option<CrocRoute>,
    tailcat_active: bool,
    verifying_or_saving: bool,
    gate_active: bool,
    pending_change_at: Option<Instant>,
    last_progress_at: Option<Instant>,
    now: Instant,
) -> bool {
    if !enabled
        || !payload_started
        || tailcat_active
        || verifying_or_saving
        || gate_active
        || route == Some(CrocRoute::Derp)
    {
        return false;
    }
    let Some(changed_at) = pending_change_at else {
        return false;
    };
    let anchor = last_progress_at.map_or(changed_at, |progress_at| progress_at.max(changed_at));
    now.saturating_duration_since(anchor) >= CROC_NETWORK_CHANGE_STALL_TIMEOUT
}


const MAX_CROC_LINE_BYTES: usize = 256 * 1024;

pub(super) fn read_lines_cr_aware(
    reader: impl Read + Send + 'static,
    tx: mpsc::Sender<TransferMsg>,
    parser: impl Fn(&str, bool, &mpsc::Sender<TransferMsg>, &Arc<AtomicBool>),
    cancel: Arc<AtomicBool>,
) {
    let mut reader = BufReader::with_capacity(64 << 10, reader);
    let mut buf = Vec::with_capacity(512);
    let mut pending_cr = false;

    // Flush the accumulated line through the parser.
    let flush = |buf: &mut Vec<u8>, newline: bool, tx: &mpsc::Sender<TransferMsg>| {
        if !buf.is_empty() {
            let line = String::from_utf8_lossy(buf).to_string();
            parser(&line, newline, tx, &cancel);
            buf.clear();
        }
    };

    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let chunk = match reader.fill_buf() {
            Ok(chunk) if chunk.is_empty() => break, // EOF
            Ok(chunk) => chunk,
            Err(_) => break,
        };
        let mut pos = 0usize;
        while pos < chunk.len() {
            // Preserve CRLF as a real newline while treating bare CR as a
            // progress redraw. Otherwise Windows summaries look unfinished.
            if pending_cr {
                if chunk[pos] == b'\n' {
                    flush(&mut buf, true, &tx);
                    pending_cr = false;
                    pos += 1;
                    continue;
                }
                flush(&mut buf, false, &tx);
                pending_cr = false;
            }
            match chunk[pos..].iter().position(|b| *b == b'\r' || *b == b'\n') {
                Some(rel) => {
                    let idx = pos + rel;
                    let room = MAX_CROC_LINE_BYTES.saturating_sub(buf.len());
                    if room > 0 {
                        buf.extend_from_slice(&chunk[pos..pos + (idx - pos).min(room)]);
                    }
                    if chunk[idx] == b'\r' {
                        pending_cr = true;
                    } else {
                        flush(&mut buf, true, &tx);
                    }
                    pos = idx + 1;
                }
                None => {
                    let prev_len = buf.len();
                    let room = MAX_CROC_LINE_BYTES.saturating_sub(prev_len);
                    if room > 0 {
                        buf.extend_from_slice(&chunk[pos..pos + (chunk.len() - pos).min(room)]);
                    }
                    let appended = &buf[prev_len..];
                    pos = chunk.len();
                    // Prompts don't end in a newline (e.g. "Overwrite? (y/N)" or
                    // "Overwrite a? (y/N) (use --overwrite to omit) "). Scan
                    // only the newly appended bytes for ')' so normal progress
                    // lines avoid a full rescan per chunk.
                    if buf.len() >= 9 && appended.contains(&b')') {
                        let partial = String::from_utf8_lossy(&buf);
                        let lower = strip_ansi(&partial).to_lowercase();
                        if lower.contains("(y/n)")
                            && (lower.starts_with("overwrite ") || lower.starts_with("resume "))
                        {
                            parser(&partial, false, &tx, &cancel);
                            buf.clear();
                        }
                    }
                }
            }
        }
        let consumed = pos;
        reader.consume(consumed);
    }
    // EOF: flush any pending line, including one terminated by a bare CR.
    flush(&mut buf, false, &tx);
}

// ── Croc transfers ─────────────────────────────────────────────────

pub(crate) fn starts_with_ascii_case_insensitive(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

pub(super) fn croc_line_means_waiting_for_sender(line: &str) -> bool {
    let cleaned = strip_ansi(line);
    let trimmed = cleaned.trim();
    starts_with_ascii_case_insensitive(trimmed, "waiting for sender")
        || starts_with_ascii_case_insensitive(trimmed, "looking for sender")
}

pub(crate) fn croc_line_means_peer_joined(line: &str) -> bool {
    let cleaned = strip_ansi(line);
    let trimmed = cleaned.trim();
    if trimmed.starts_with("DATABEAM_SAS_")
        || trimmed.starts_with("DATABEAM_OFFER_")
        || trimmed.starts_with("DATABEAM_REVIEW_")
        || trimmed.starts_with("DATABEAM_TRANSFER_")
        || trimmed.starts_with("DATABEAM_PEER_VPN_")
        || trimmed == "DATABEAM_VERIFY_V1"
    {
        return true;
    }
    starts_with_ascii_case_insensitive(trimmed, "authenticating code")
        || starts_with_ascii_case_insensitive(trimmed, "opening transfer channels")
        || starts_with_ascii_case_insensitive(trimmed, "waiting for file list")
        || starts_with_ascii_case_insensitive(trimmed, "receiving (")
        || starts_with_ascii_case_insensitive(trimmed, "sending (")
        || contains_ascii_case_insensitive(trimmed, b"retrying securely")
}

#[derive(Default)]
pub(super) struct CrocAttemptOutput {
    pub(super) code: Option<String>,
    pub(super) preparation_events: bool,
    pub(super) error: Option<String>,
    pub(super) error_from_stdout: bool,
    pub(super) payload_started: bool,
    pub(super) receiving_text: bool,
    pub(super) stdout_read_error: Option<String>,
}

impl CrocAttemptOutput {
    pub(super) fn observe(&mut self, line: &str, is_stdout: bool) {
        let cleaned = strip_ansi(line);
        let line = cleaned.trim();
        if line.starts_with("DATABEAM_PREPARE_V1 ") {
            self.preparation_events = true;
        }
        if let Some(code) = extract_croc_code(line) {
            self.code = Some(code);
        }
        self.payload_started |= parse_croc_direction(line).is_some();
        if !is_stdout && line.starts_with("Receiving text message (") {
            self.receiving_text = true;
        }
        if line.starts_with("DATABEAM_") {
            return;
        }
        // Allocation-free case-insensitive matching (was to_lowercase() +
        // ~20 substring scans of the copy, per output line).
        let contains = |needle: &[u8]| contains_ascii_case_insensitive(line, needle);
        let starts = |prefix: &str| starts_with_ascii_case_insensitive(line, prefix);
        if contains(b"could not connect")
            || starts("could not ")
            || contains(b"relay connection failed")
            || contains(b"decompress")
            || contains(b"corrupt input")
            || contains(b"error:")
            || contains(b"failed:")
            || contains(b"room not found")
            || contains(b"room is full")
            || contains(b"connection reset")
            || contains(b"connection refused")
            || contains(b"no public relay")
            || contains(b"relay closed")
            || starts("the sender is sharing different files")
            || starts("text was sent")
            || starts("cannot verify this sender")
            || starts("no saved file list")
            || starts("verification failed for")
            || contains(b"the saved partial transfer was kept")
            || is_sas_failure_line(line)
            || line.eq_ignore_ascii_case("eof")
        {
            // croc prints its returned error on stdout at exit. A stderr
            // reader draining older warnings later must not replace it.
            if starts("close decompressor:") && self.error_from_stdout {
                return; // Preserve the primary decoding error, not its duplicate close error.
            }
            if is_stdout || !self.error_from_stdout {
                self.error = Some(line.to_owned());
                self.error_from_stdout = is_stdout;
            }
        }
    }

    pub(super) fn preparation_ready(&self, line: &str, newline: bool) -> bool {
        strip_ansi(line).trim() == "DATABEAM_PREPARED_V1"
            || (!self.preparation_events && newline && croc_preparation_summary(line))
    }

    pub(super) fn dns_relay(&self) -> Option<String> {
        if self.payload_started {
            return None;
        }
        relay_dns_endpoint(self.error.as_deref()?)
    }
}


#[derive(Default)]
pub(super) struct CrocCommandConfig<'a> {
    pub(super) code: Option<&'a str>,
    pub(super) relay: Option<&'a str>,
    pub(super) relay_password: Option<&'a str>,
    pub(super) confirm_sas: bool,
    pub(super) sas_resume_token: Option<&'a str>,
    pub(super) reconnect_timeout: Option<Duration>,
    pub(super) local_vpn: bool,
    pub(super) allow_peer_vpn_wait: bool,
    pub(super) local_only: bool,
}

#[cfg(test)]
pub(super) fn test_croc_cmd(binary: &str, code: Option<&str>, relay: Option<&str>) -> Command {
    croc_transfer_command(binary, CrocCommandConfig { code, relay, ..Default::default() })
}

pub(super) fn croc_transfer_command(binary: &str, cfg: CrocCommandConfig<'_>) -> Command {
    let mut cmd = new_hidden_command(binary);
    // A GUI must not let croc treat an inherited pipe as the payload instead
    // of the selected files or --text. All these flags are global.
    cmd.args(["--yes", "--ignore-stdin"]);
    if cfg.local_only {
        cmd.arg("--local");
    }
    if cfg.confirm_sas {
        cmd.arg("--confirm");
    }
    cmd.env("DATABEAM_CROC_PROGRESS", "1");
    cmd.env("DATABEAM_CROC_SAS_GATE", "1");
    cmd.env("CROC_NO_UPDATE_CHECK", "1");
    if cfg.local_vpn {
        cmd.env("DATABEAM_LOCAL_VPN", "1");
    } else {
        cmd.env_remove("DATABEAM_LOCAL_VPN");
    }
    if cfg.allow_peer_vpn_wait {
        cmd.env("DATABEAM_ALLOW_PEER_VPN_WAIT", "1");
    } else {
        cmd.env_remove("DATABEAM_ALLOW_PEER_VPN_WAIT");
    }
    if let Some(wait) = cfg.reconnect_timeout {
        let ms = wait.as_millis().max(1);
        cmd.env("DATABEAM_CROC_RECONNECT_TIMEOUT_MS", ms.to_string());
    } else {
        cmd.env_remove("DATABEAM_CROC_RECONNECT_TIMEOUT_MS");
    }
    let config_dir = croc_config_dir();
    let _ = fs::create_dir_all(&config_dir);
    cmd.env("CROC_CONFIG_DIR", config_dir);
    if let Some(token) = cfg.sas_resume_token.and_then(normalize_sas_resume_token) {
        cmd.env("DATABEAM_CROC_SAS_RESUME_TOKEN", token);
    } else {
        cmd.env_remove("DATABEAM_CROC_SAS_RESUME_TOKEN");
    }
    let custom_relay = ["CROC_RELAY", "CROC_RELAY6"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    let default_relay = if !cfg.local_only && cfg.relay.is_none() && !custom_relay {
        cfg.code.map(|code| {
            let endpoint = croc_relay_for_code(code);
            resolve_croc_relay(&endpoint).unwrap_or(endpoint)
        })
    } else {
        None
    };
    if !cfg.local_only {
        if let Some(target_relay) = cfg.relay.or(default_relay.as_deref()) {
            cmd.arg("--relay").arg(target_relay);
        }
    }
    if let Some(password) = cfg
        .relay_password
        .map(str::trim)
        .filter(|password| !password.is_empty() && !cfg.local_only && cfg.relay.is_some())
    {
        cmd.env("CROC_PASS", password);
    } else {
        cmd.env_remove("CROC_PASS");
    }
    if let Some(code) = cfg.code {
        cmd.env("CROC_SECRET", code);
    } else {
        cmd.env_remove("CROC_SECRET");
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.current_dir(std::env::temp_dir());
    cmd
}

pub(crate) fn is_sas_failure_line(line: &str) -> bool {
    // Allocation-free (was a to_ascii_lowercase copy per output line).
    contains_ascii_case_insensitive(line, b"sas verification refused")
        || contains_ascii_case_insensitive(line, b"peer refused sas verification")
        || contains_ascii_case_insensitive(line, b"sas initialization/reveal timed out")
        || contains_ascii_case_insensitive(line, b"sas commitment mismatch")
        || contains_ascii_case_insensitive(line, b"sas verification requires")
        || contains_ascii_case_insensitive(line, b"--confirm requires sas support")
}

#[derive(Deserialize)]
pub(super) struct CrocSasEvent {
    #[serde(default)]
    pub(super) session: String,
    pub(super) words: [String; 2],
}

pub(super) fn parse_croc_sas_event(line: &str) -> Option<([String; 2], String)> {
    let payload = strip_ansi(line);
    let json = payload.trim().strip_prefix("DATABEAM_SAS_V1 ")?;
    let event: CrocSasEvent = serde_json::from_str(json).ok()?;
    if event.words[0].is_empty() || event.words[1].is_empty() {
        return None;
    }
    Some((event.words, event.session))
}

pub(crate) fn normalize_sas_resume_token(token: &str) -> Option<String> {
    let trimmed = token.trim();
    (trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| trimmed.to_ascii_lowercase())
}

pub(super) fn parse_croc_sas_resume_token(line: &str) -> Option<String> {
    let payload = strip_ansi(line);
    let token = payload.trim().strip_prefix("DATABEAM_SAS_RESUME_TOKEN_V1 ")?;
    normalize_sas_resume_token(token)
}


#[cfg(test)]
pub(super) fn spawn_croc_transfer(
    initial_code: Option<String>,
    announce_code: bool,
    make_command: impl Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_transfer_with_probe(initial_code, announce_code, make_command, resolve_relay, probe_public_croc_relays)
}

#[cfg(test)]
pub(super) fn spawn_croc_transfer_with_probe(
    initial_code: Option<String>,
    announce_code: bool,
    make_command: impl Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_prepared_croc_transfer(
        CrocSpawnConfig {
            initial_code,
            announce_code,
            ..Default::default()
        },
        move |_, _| Ok(make_command),
        resolve_relay,
        probe_relays,
        None,
    )
}

pub(crate) type CrocOfferGate = Option<
    Arc<dyn Fn(&Path, &AtomicBool, &AtomicBool) -> Result<CrocOfferAction, String> + Send + Sync>,
>;

pub(super) fn croc_gate_path_arg(path: &Path) -> Result<String, String> {
    let raw = path.to_str().ok_or("Croc working folder path is not valid UTF-8")?;
    let trimmed = if cfg!(windows) && !raw.starts_with(r"\\?\UNC\") {
        raw.strip_prefix(r"\\?\").unwrap_or(raw)
    } else {
        raw
    };
    if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
        return Err("Invalid partial Croc working folder path".into());
    }
    Ok(trimmed.to_owned())
}

pub(super) type CodePicker = Box<dyn FnOnce(&mpsc::Sender<TransferMsg>, &Arc<AtomicBool>) -> Option<String> + Send>;
pub(super) type EarlyRefreshCandidatesFn = Box<dyn Fn(&str) -> Option<Vec<String>> + Send>;

pub(super) struct EsmFallbackProbeConfig {
    pub(super) binary: String,
    pub(super) confirm_sas: bool,
    pub(super) local_vpn: bool,
    pub(super) allow_peer_vpn_wait: bool,
}

enum EsmFallbackOutcome {
    Miss,
    Found { esm_code: String, ticket: String, peer_vpn: bool },
    SasRejected(String),
}

const ESM_FALLBACK_PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
const ESM_FALLBACK_PROBE_WAIT_TIMEOUT: Duration = Duration::from_millis(1200);
const ESM_FALLBACK_PROBE_MAX_BYTES: usize = 64 * 1024;
const ESM_FALLBACK_PROBE_PEER_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn can_probe_esm_fallback(code: &str, esm_relays: &[String]) -> bool {
    if esm_relays.is_empty() {
        return false;
    }
    let trimmed = code.trim();
    trimmed.chars().count() >= 7
        && !trimmed.chars().any(char::is_whitespace)
        && !trimmed.contains("://")
        && !crate::backend::has_easy_sendme_wire_suffix(trimmed)
}

pub(super) fn extract_sendme_ticket_from_esm_probe(stdout: &str) -> Option<String> {
    for token in stdout.split_whitespace() {
        let candidate = token
            .trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';')
            .trim();
        if candidate.starts_with("blob")
            && candidate.len() > 20
            && candidate
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn create_ticket_receive_temp_dir(prefix: &str) -> Result<tempfile::TempDir, String> {
    let parent = isolated_cache_dir()
        .map(|cache| cache.join("ticket-receive"))
        .unwrap_or_else(|| {
            dirs::cache_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("databeam")
                .join("ticket-receive")
        });
    fs::create_dir_all(&parent)
        .map_err(|error| format!("Create ticket cache folder: {error}"))?;
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(parent)
        .map_err(|error| format!("Create ticket receive folder: {error}"))
}

fn probe_esm_fallback_ticket(
    code: &str,
    esm_relays: &[String],
    cfg: &EsmFallbackProbeConfig,
    tx: &mpsc::Sender<TransferMsg>,
    cancel: &Arc<AtomicBool>,
    croc_peer_joined: &Arc<AtomicBool>,
    resolve_relay: impl Fn(&str) -> Option<String>,
) -> EsmFallbackOutcome {
    if !can_probe_esm_fallback(code, esm_relays)
        || cancel.load(Ordering::Relaxed)
        || croc_peer_joined.load(Ordering::Acquire)
    {
        return EsmFallbackOutcome::Miss;
    }
    let Ok(temp_dir) = create_ticket_receive_temp_dir("databeam-esm-probe-") else {
        return EsmFallbackOutcome::Miss;
    };
    let esm_code = format!("{}-esm", code.trim());
    let start_idx = crate::croc_relays::CrocRelayPool::sha256_mod(&esm_code, esm_relays.len());
    for offset in 0..esm_relays.len() {
        if cancel.load(Ordering::Relaxed) || croc_peer_joined.load(Ordering::Acquire) {
            return EsmFallbackOutcome::Miss;
        }
        let endpoint = &esm_relays[(start_idx + offset) % esm_relays.len()];
        let resolved = resolve_relay(endpoint)
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| endpoint.clone());
        let mut cmd = croc_transfer_command(
            &cfg.binary,
            CrocCommandConfig {
                code: Some(&esm_code),
                relay: Some(&resolved),
                relay_password: None,
                confirm_sas: cfg.confirm_sas,
                sas_resume_token: None,
                reconnect_timeout: Some(ESM_FALLBACK_PROBE_PEER_TIMEOUT),
                local_vpn: cfg.local_vpn,
                allow_peer_vpn_wait: cfg.allow_peer_vpn_wait,
                local_only: false,
            },
        );
        cmd.arg("--no-local");
        cmd.current_dir(temp_dir.path());
        configure_child_death_signal(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(_) => continue,
        };
        assign_child_to_kill_job(&child);
        let child_stdin = child.stdin.take().map(|s| Arc::new(std::sync::Mutex::new(s)));
        let child_exited = Arc::new(AtomicBool::new(false));
        let probe_peer_joined = Arc::new(AtomicBool::new(false));
        let probe_waiting_for_sender = Arc::new(AtomicBool::new(false));
        let probe_in_sas = Arc::new(AtomicBool::new(false));
        let probe_sas_reset_timer = Arc::new(AtomicBool::new(false));
        let probe_sas_rejected = Arc::new(AtomicBool::new(false));
        let probe_non_text = Arc::new(AtomicBool::new(false));
        let probe_peer_vpn = Arc::new(AtomicBool::new(false));
        let probe_output = Arc::new(std::sync::Mutex::new(CrocAttemptOutput::default()));
        let stdout_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let stdout_overflow = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::new();
        if let Some(mut stdout) = child.stdout.take() {
            let buf_ref = Arc::clone(&stdout_buf);
            let overflow_ref = Arc::clone(&stdout_overflow);
            let cancel_ref = Arc::clone(cancel);
            readers.push(thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    if cancel_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut dst = buf_ref.lock().unwrap_or_else(|e| e.into_inner());
                            if dst.len().saturating_add(n) > ESM_FALLBACK_PROBE_MAX_BYTES {
                                overflow_ref.store(true, Ordering::Release);
                                break;
                            }
                            dst.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let tx_err = tx.clone();
            let cancel_err = Arc::clone(cancel);
            let peer_err = Arc::clone(&probe_peer_joined);
            let wait_err = Arc::clone(&probe_waiting_for_sender);
            let sas_active_err = Arc::clone(&probe_in_sas);
            let sas_reset_err = Arc::clone(&probe_sas_reset_timer);
            let sas_rej_err = Arc::clone(&probe_sas_rejected);
            let non_text_err = Arc::clone(&probe_non_text);
            let peer_vpn_err = Arc::clone(&probe_peer_vpn);
            let exited_err = Arc::clone(&child_exited);
            let main_peer_err = Arc::clone(croc_peer_joined);
            let output_err = Arc::clone(&probe_output);
            let stdin_err = child_stdin.clone();
            readers.push(thread::spawn(move || {
                read_lines_cr_aware(
                    stderr,
                    tx_err,
                    move |line, _newline, tx, cancel| {
                        let cleaned = strip_ansi(line);
                        let trimmed = cleaned.trim();
                        if let Some(flag) = trimmed.strip_prefix("DATABEAM_PEER_VPN_V1 ") {
                            match flag.trim() {
                                "1" => peer_vpn_err.store(true, Ordering::Release),
                                "0" => peer_vpn_err.store(false, Ordering::Release),
                                _ => {}
                            }
                            return;
                        }
                        if trimmed.starts_with("DATABEAM_OFFER_V1 ")
                            || (trimmed.starts_with("Receiving ")
                                && !trimmed.starts_with("Receiving (")
                                && !trimmed.starts_with("Receiving text message ("))
                        {
                            non_text_err.store(true, Ordering::Release);
                            return;
                        }
                        if !peer_err.load(Ordering::Relaxed) {
                            if croc_line_means_peer_joined(line) {
                                peer_err.store(true, Ordering::Release);
                                wait_err.store(false, Ordering::Release);
                            } else if croc_line_means_waiting_for_sender(line) {
                                wait_err.store(true, Ordering::Release);
                            }
                        }
                        if let Some((words, session)) = parse_croc_sas_event(line) {
                            if main_peer_err.load(Ordering::Acquire) {
                                return;
                            }
                            sas_active_err.store(true, Ordering::Release);
                            let (resp_tx, resp_rx) = mpsc::channel();
                            let prompt_session = session.clone();
                            let _ = tx.send(TransferMsg::CrocSasPrompt {
                                words,
                                session,
                                responder: Arc::new(std::sync::Mutex::new(Some(resp_tx))),
                                is_probe: true,
                            });
                            let mut aborted_by_main_peer = false;
                            let approved = loop {
                                if cancel.load(Ordering::Relaxed)
                                    || exited_err.load(Ordering::Relaxed)
                                    || main_peer_err.load(Ordering::Acquire)
                                {
                                    aborted_by_main_peer = main_peer_err.load(Ordering::Acquire);
                                    break false;
                                }
                                match resp_rx.recv_timeout(Duration::from_millis(100)) {
                                    Ok(decision) => break decision,
                                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                                        aborted_by_main_peer = true;
                                        break false;
                                    }
                                }
                            };
                            sas_reset_err.store(true, Ordering::Release);
                            sas_active_err.store(false, Ordering::Release);
                            if aborted_by_main_peer
                                || main_peer_err.load(Ordering::Acquire)
                                || cancel.load(Ordering::Relaxed)
                                || exited_err.load(Ordering::Relaxed)
                            {
                                let _ = tx.send(TransferMsg::CrocSasWithdraw {
                                    session: prompt_session,
                                });
                                return;
                            }
                            if !approved {
                                sas_rej_err.store(true, Ordering::Release);
                            }
                            if let Some(stdin) = &stdin_err {
                                if let Ok(mut guard) = stdin.lock() {
                                    let reply = if approved { b"y\n" } else { b"n\n" };
                                    let _ = guard.write_all(reply);
                                    let _ = guard.flush();
                                }
                            }
                            return;
                        }
                        if let Ok(mut out) = output_err.lock() {
                            out.observe(line, false);
                        }
                    },
                    cancel_err,
                );
            }));
        }
        let spawned_at = Instant::now();
        let mut waiting_since: Option<Instant> = None;
        let mut peer_joined_at: Option<Instant> = None;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if cancel.load(Ordering::Relaxed)
                        || stdout_overflow.load(Ordering::Acquire)
                        || probe_non_text.load(Ordering::Acquire)
                        || croc_peer_joined.load(Ordering::Acquire)
                    {
                        let _ = child.kill();
                        break child.wait().ok();
                    }
                    let now = Instant::now();
                    if probe_sas_reset_timer.swap(false, Ordering::AcqRel) {
                        peer_joined_at = Some(now);
                    }
                    if probe_peer_joined.load(Ordering::Acquire) {
                        let joined_at = *peer_joined_at.get_or_insert(now);
                        if !probe_in_sas.load(Ordering::Acquire)
                            && now.saturating_duration_since(joined_at)
                                >= ESM_FALLBACK_PROBE_PEER_TIMEOUT
                        {
                            let _ = child.kill();
                            break child.wait().ok();
                        }
                    } else if probe_waiting_for_sender.load(Ordering::Acquire) {
                        let start = *waiting_since.get_or_insert(now);
                        if now.saturating_duration_since(start) >= ESM_FALLBACK_PROBE_WAIT_TIMEOUT {
                            let _ = child.kill();
                            break child.wait().ok();
                        }
                    } else if now.saturating_duration_since(spawned_at)
                        >= ESM_FALLBACK_PROBE_CONNECT_TIMEOUT
                    {
                        let _ = child.kill();
                        break child.wait().ok();
                    }
                    thread::sleep(Duration::from_millis(30));
                }
                Err(_) => {
                    let _ = child.kill();
                    break child.wait().ok();
                }
            }
        };
        child_exited.store(true, Ordering::Release);
        for reader in readers {
            let _ = reader.join();
        }
        if cancel.load(Ordering::Relaxed) || croc_peer_joined.load(Ordering::Acquire) {
            return EsmFallbackOutcome::Miss;
        }
        let output = probe_output.lock().unwrap_or_else(|e| e.into_inner());
        if probe_sas_rejected.load(Ordering::Acquire)
            || output.error.as_deref().is_some_and(is_sas_failure_line)
        {
            let msg = output
                .error
                .clone()
                .unwrap_or_else(|| "SAS verification refused".to_owned());
            return EsmFallbackOutcome::SasRejected(msg);
        }
        if status.is_some_and(|s| s.success())
            && output.receiving_text
            && !probe_non_text.load(Ordering::Acquire)
            && !stdout_overflow.load(Ordering::Acquire)
            && !croc_peer_joined.load(Ordering::Acquire)
        {
            let bytes = stdout_buf.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(text) = std::str::from_utf8(&bytes) {
                if let Some(ticket) = extract_sendme_ticket_from_esm_probe(text) {
                    return EsmFallbackOutcome::Found {
                        esm_code,
                        ticket,
                        peer_vpn: probe_peer_vpn.load(Ordering::Acquire),
                    };
                }
            }
        }
    }
    EsmFallbackOutcome::Miss
}

pub(super) struct CrocSpawnConfig {
    pub(super) initial_code: Option<String>,
    pub(super) announce_code: bool,
    pub(super) configured_relay: Option<String>,
    pub(super) offer_gate: CrocOfferGate,
    pub(super) pick_code: Option<CodePicker>,
    pub(super) alternate_relay_wait: Duration,
    pub(super) receive_wait_budget: Option<Duration>,
    pub(super) network_watch: Option<CrocNetworkWatch>,
    pub(super) easy_sendme: bool,
    pub(super) local_only: bool,
    pub(super) esm_fallback_probe: Option<EsmFallbackProbeConfig>,
}

impl Default for CrocSpawnConfig {
    fn default() -> Self {
        Self {
            initial_code: None,
            announce_code: false,
            configured_relay: None,
            offer_gate: None,
            pick_code: None,
            alternate_relay_wait: Duration::from_secs(6),
            receive_wait_budget: None,
            network_watch: None,
            easy_sendme: false,
            local_only: false,
            esm_fallback_probe: None,
        }
    }
}

pub(super) fn spawn_prepared_croc_transfer<Build>(
    cfg: CrocSpawnConfig,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    early_refresh_candidates: Option<EarlyRefreshCandidatesFn>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    let CrocSpawnConfig {
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        pick_code,
        alternate_relay_wait,
        receive_wait_budget,
        network_watch,
        easy_sendme,
        local_only,
        esm_fallback_probe,
    } = cfg;
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));
    let pid_handle = child_pid.clone();

    spawn_worker(move || {
        let mut code = initial_code;
        let mut relay_override = configured_relay;
        let mut rotation_relay: Option<String> = None;
        let mut dns_retried = false;
        let mut health_checked = false;
        let mut early_refresh_attempted = false;
        let env_custom_relay = ["CROC_RELAY", "CROC_RELAY6"]
            .iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()));
        let custom_relay = local_only || relay_override.is_some() || env_custom_relay;
        let initial_custom_relay = !local_only
            && (env_custom_relay
                || relay_override
                    .as_deref()
                    .is_some_and(|ep| !crate::croc_relays::is_known_public_croc_relay(ep)));
        let resolve_or_raw = |ep: &String| {
            resolve_relay(ep)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| ep.clone())
        };
        let pool_snapshot = crate::croc_relays::current_pool();
        let mut receive_candidates = if !local_only && !announce_code && !custom_relay {
            code.as_deref()
                .map(|c| {
                    if easy_sendme {
                        pool_snapshot.easy_sendme_receive_candidates(c)
                    } else {
                        pool_snapshot.receive_candidates(c)
                    }
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let esm_send_candidates = if !local_only && announce_code && easy_sendme && !custom_relay {
            code.as_deref()
                .map(|c| pool_snapshot.easy_sendme_send_candidates(c))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut esm_send_index = 0usize;
        let mut candidate_index = 0usize;
        if easy_sendme && !custom_relay && !local_only {
            let esm_probe_deadline = Instant::now() + ESM_QUICK_PROBE_TIMEOUT;
            if !announce_code {
                while candidate_index + 1 < receive_candidates.len()
                    && pool_snapshot
                        .esm_relays
                        .iter()
                        .any(|ep| ep == &receive_candidates[candidate_index])
                {
                    if cancel2.load(Ordering::Relaxed) {
                        let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                        return;
                    }
                    if Instant::now() >= esm_probe_deadline {
                        break;
                    }
                    if quick_probe_esm_relay(&receive_candidates[candidate_index], &cancel2, esm_probe_deadline) {
                        break;
                    }
                    let prev = &receive_candidates[candidate_index];
                    candidate_index += 1;
                    let next = &receive_candidates[candidate_index];
                    let _ = tx.send(TransferMsg::Output(format!(
                        "EasySendMe relay {prev} did not respond quickly; checking {next}…"
                    )));
                }
                if let (Some(first), Some(c)) = (receive_candidates.get(candidate_index), code.as_deref()) {
                    if *first != croc_relay_for_code(c) {
                        rotation_relay = Some(resolve_or_raw(first));
                    }
                }
            } else if esm_send_candidates.len() > 1 {
                while esm_send_index + 1 < esm_send_candidates.len()
                    && pool_snapshot
                        .esm_relays
                        .iter()
                        .any(|ep| ep == &esm_send_candidates[esm_send_index])
                {
                    if cancel2.load(Ordering::Relaxed) {
                        let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                        return;
                    }
                    if Instant::now() >= esm_probe_deadline {
                        break;
                    }
                    if quick_probe_esm_relay(&esm_send_candidates[esm_send_index], &cancel2, esm_probe_deadline) {
                        break;
                    }
                    let prev = &esm_send_candidates[esm_send_index];
                    esm_send_index += 1;
                    let next = &esm_send_candidates[esm_send_index];
                    let _ = tx.send(TransferMsg::Output(format!(
                        "EasySendMe relay {prev} did not respond quickly; trying {next}…"
                    )));
                }
                rotation_relay = Some(resolve_or_raw(&esm_send_candidates[esm_send_index]));
            }
        }
        let mut rotation_hops = 0u32;
        let mut candidates_failed = 0usize;
        let mut tried_resolved_relays = std::collections::HashSet::<String>::new();
        let mut failed_resolved_relays = std::collections::HashSet::<String>::new();
        let mut last_resolved_relay: Option<String> = None;
        let pick_next_candidate = |candidates: &[String],
                                   current_index: usize,
                                   tried: &std::collections::HashSet<String>,
                                   failed: &std::collections::HashSet<String>,
                                   last: Option<&str>|
         -> Option<(usize, String)> {
            let last = last.map(str::trim).unwrap_or("");
            let mut healthy_fallback: Option<(usize, String)> = None;
            for offset in 1..candidates.len() {
                let idx = (current_index + offset) % candidates.len();
                let candidate = &candidates[idx];
                let resolved = resolve_or_raw(candidate);
                if (!last.is_empty() && resolved == last) || failed.contains(&resolved) {
                    continue;
                }
                if !tried.contains(&resolved) {
                    return Some((idx, resolved));
                }
                if healthy_fallback.is_none() {
                    healthy_fallback = Some((idx, resolved));
                }
            }
            healthy_fallback
        };
        let seed_current_relay = |candidates: &[String],
                                  idx: usize,
                                  tried: &mut std::collections::HashSet<String>,
                                  last: &mut Option<String>| {
            if last.is_none() && !candidates.is_empty() {
                let resolved = resolve_or_raw(&candidates[idx]);
                tried.insert(resolved.clone());
                *last = Some(resolved);
            }
        };
        let mut esm_probe_attempted = false;
        let esm_probe_eligible = !local_only
            && !announce_code
            && !custom_relay
            && !easy_sendme
            && relay_override.is_none()
            && esm_fallback_probe.is_some()
            && code
                .as_deref()
                .is_some_and(|c| can_probe_esm_fallback(c, &pool_snapshot.esm_relays));
        const MAX_ROTATION_HOPS: u32 = 12;
        const MIN_FINAL_RELAY_HOP: Duration = Duration::from_secs(2);
        let mut receive_deadline = (!local_only && !announce_code && !custom_relay && receive_candidates.len() > 1)
            .then(|| {
                Instant::now()
                    + receive_rotation_budget(
                        receive_wait_budget,
                        alternate_relay_wait,
                        receive_candidates.len(),
                    )
            });
        let mut announced_rotation = false;
        let _ = tx.send(TransferMsg::Started);
        if code.is_none() {
            if let Some(picker) = pick_code {
                let picked = picker(&tx, &cancel2);
                if cancel2.load(Ordering::Relaxed) {
                    let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                    return;
                }
                code = picked;
            }
        }
        let make_command = match prepare(&tx, &cancel2) {
            Ok(make_command) => make_command,
            Err(error) => {
                let _ = tx.send(TransferMsg::Error(error.to_string()));
                return;
            }
        };
        // One code replacement plus the existing probe/DNS fallbacks, before
        // payload transfer only. Alternate-relay rotations do not consume error retries.
        let mut retry_attempts = 0u8;
        let mut eof_retries = 0u8;
        while retry_attempts < 4 {
            if cancel2.load(Ordering::Relaxed) {
                break;
            }
            if !announce_code && !custom_relay && relay_override.is_none() {
                if let Some(active_resolved) = &rotation_relay {
                    last_resolved_relay = Some(active_resolved.clone());
                    if !tried_resolved_relays.insert(active_resolved.clone()) {
                        tried_resolved_relays.clear();
                        tried_resolved_relays.extend(failed_resolved_relays.iter().cloned());
                        tried_resolved_relays.insert(active_resolved.clone());
                    }
                }
            }
            let effective_relay = relay_override.as_deref().or(rotation_relay.as_deref());
            // Only report a relay notice for non-local-only transfers.
            let _ = local_only;
            // keep the old silent behavior (their relay choice is internal).
            // Use `custom_relay` (immutable initial classification) rather than
            // `relay_override.is_some()`, because DNS retry can store a resolved
            // public relay IP in `relay_override`.
            let joined_custom_relay = initial_custom_relay;
            let joined_relay = effective_relay.map(str::to_owned).or_else(|| {
                if custom_relay || easy_sendme {
                    None
                } else {
                    code.as_deref().map(croc_relay_for_code)
                }
            });
            let mut cmd = make_command(code.as_deref(), effective_relay);
            configure_child_death_signal(&mut cmd);
            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(error) => {
                    let _ = tx.send(TransferMsg::Error(format!("Failed to start croc: {error}")));
                    return;
                }
            };
            assign_child_to_kill_job(&child);
            if let Ok(mut pid) = pid_handle.lock() {
                *pid = Some(child.id());
                // Cover cancellation between the pre-spawn check and publishing
                // the PID so a cancelled recovery cannot leave a child behind.
                if cancel2.load(Ordering::Relaxed) {
                    let _ = child.kill();
                }
            }
            track_child_pid(child.id());
            // The secret is known immediately, but expose it only after the
            // engine's preparation-ready event (or a legacy final summary).
            let code_announced = Arc::new(AtomicBool::new(false));
            let child_exited = Arc::new(AtomicBool::new(false));
            let sas_rejected = Arc::new(AtomicBool::new(false));
            let waiting_for_sender = Arc::new(AtomicBool::new(false));
            let peer_joined = Arc::new(AtomicBool::new(false));
            // 0 = undecided, 1 = main attempt owns receive, 2 = -esm fallback probe won.
            let attempt_winner = Arc::new(std::sync::atomic::AtomicU8::new(0));
            let gate_abort = Arc::new(std::sync::Mutex::new(None));
            let initial_epoch = network_watch
                .as_ref()
                .map_or(0, |watch| watch.epoch.load(Ordering::Acquire));
            let transfer_watch = Arc::new(std::sync::Mutex::new(CrocTransferWatch::new(
                network_watch
                    .as_ref()
                    .is_some_and(|watch| watch.fast_fail_on_network_change),
                initial_epoch,
            )));
            let child_stdin = Arc::new(std::sync::Mutex::new(child.stdin.take()));
            let output = Arc::new(std::sync::Mutex::new(CrocAttemptOutput::default()));
            let received_stdout = Arc::new(std::sync::Mutex::new(Vec::new()));
            let readers: Vec<_> = [
                child
                    .stdout
                    .take()
                    .map(|r| (true, Box::new(r) as Box<dyn Read + Send>)),
                child
                    .stderr
                    .take()
                    .map(|r| (false, Box::new(r) as Box<dyn Read + Send>)),
            ]
            .into_iter()
            .flatten()
            .map(|(is_stdout, reader)| {
                let tx = tx.clone();
                let cancel = cancel2.clone();
                let child_exited = child_exited.clone();
                let sas_rejected = sas_rejected.clone();
                let waiting_for_sender = waiting_for_sender.clone();
                let peer_joined = peer_joined.clone();
                let attempt_winner = attempt_winner.clone();
                let gate_abort = gate_abort.clone();
                let child_stdin = child_stdin.clone();
                let offer_gate = offer_gate.clone();
                let output = output.clone();
                let received_stdout = received_stdout.clone();
                let sender_code = code.clone();
                let code_announced = code_announced.clone();
                let transfer_watch = transfer_watch.clone();
                let network_watch = network_watch.clone();
                let joined_relay = joined_relay.clone();
                let joined_custom_relay = joined_custom_relay;
                std::thread::spawn(move || {
                    if is_stdout && !announce_code {
                        // Croc writes the exact text payload to stdout, while
                        // transfer status/prompts use stderr. Do not split,
                        // trim, strip ANSI, or interpret message text as logs.
                        const MAX_CROC_TEXT_BYTES: u64 = 8 * 1024 * 1024;
                        let mut bytes = Vec::new();
                        if let Err(error) = reader.take(MAX_CROC_TEXT_BYTES + 1).read_to_end(&mut bytes) {
                            output.lock().unwrap_or_else(|e| e.into_inner()).stdout_read_error =
                                Some(format!("Read Croc text: {error}"));
                        } else if bytes.len() as u64 > MAX_CROC_TEXT_BYTES {
                            bytes.truncate(MAX_CROC_TEXT_BYTES as usize);
                            output.lock().unwrap_or_else(|e| e.into_inner()).stdout_read_error =
                                Some("Text exceeds the 8 MiB display limit. Send it as a text file instead.".to_string());
                        }
                        *received_stdout.lock().unwrap_or_else(|e| e.into_inner()) = bytes;
                        return;
                    }
                    read_lines_cr_aware(
                        reader,
                        tx,
                        move |line, newline, tx, cancel| {
                            if !is_stdout {
                                if !peer_joined.load(Ordering::Relaxed) {
                                    if croc_line_means_peer_joined(line) {
                                        let claim = attempt_winner.compare_exchange(
                                            0,
                                            1,
                                            Ordering::AcqRel,
                                            Ordering::Acquire,
                                        );
                                        if claim.is_ok() || claim == Err(1) {
                                            peer_joined.store(true, Ordering::Release);
                                            waiting_for_sender.store(false, Ordering::Release);
                                        }
                                    } else if croc_line_means_waiting_for_sender(line) {
                                        waiting_for_sender.store(true, Ordering::Release);
                                    }
                                }
                                if let Some(route) = parse_croc_route_event(line) {
                                    let _ = tx.send(TransferMsg::CrocRoute(Some(route)));
                                    return;
                                }
                                if line.contains("DATABEAM_RELAY_JOINED_V1")
                                    && strip_ansi(line).trim() == "DATABEAM_RELAY_JOINED_V1"
                                {
                                    if let Some(endpoint) = &joined_relay {
                                        let _ = tx.send(TransferMsg::CrocRelayJoined(
                                            endpoint.clone(),
                                            joined_custom_relay,
                                        ));
                                    }
                                    return;
                                }
                                if let Some((words, session)) = parse_croc_sas_event(line) {
                                    // Claim main-Croc ownership so the background -esm probe cannot
                                    // win CAS(0->2) and kill main while the user answers SAS.
                                    let _ = attempt_winner.compare_exchange(
                                        0,
                                        1,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                    if attempt_winner.load(Ordering::Acquire) == 2
                                        || cancel.load(Ordering::Relaxed)
                                    {
                                        return;
                                    }
                                    transfer_watch.lock().unwrap_or_else(|e| e.into_inner()).enter_gate();
                                    let (resp_tx, resp_rx) = mpsc::channel();
                                    let prompt_session = session.clone();
                                    let _ = tx.send(TransferMsg::CrocSasPrompt {
                                        words,
                                        session,
                                        responder: Arc::new(std::sync::Mutex::new(Some(resp_tx))),
                                        is_probe: false,
                                    });
                                    let approved = loop {
                                        if cancel.load(Ordering::Relaxed)
                                            || child_exited.load(Ordering::Relaxed)
                                            || attempt_winner.load(Ordering::Acquire) == 2
                                        {
                                            let _ = tx.send(TransferMsg::CrocSasWithdraw {
                                                session: prompt_session,
                                            });
                                            break false;
                                        }
                                        match resp_rx.recv_timeout(Duration::from_millis(50)) {
                                            Ok(choice) => break choice,
                                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                                            Err(mpsc::RecvTimeoutError::Disconnected) => break false,
                                        }
                                    };
                                    transfer_watch.lock().unwrap_or_else(|e| e.into_inner()).exit_gate();
                                    if !approved {
                                        sas_rejected.store(true, Ordering::Relaxed);
                                    }
                                    let mut stdin = child_stdin.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(pipe) = stdin.as_mut() {
                                        let reply = if approved { b"y\n" } else { b"n\n" };
                                        let _ = pipe.write_all(reply).and_then(|()| pipe.flush());
                                    }
                                    if !approved {
                                        stdin.take();
                                    }
                                    return;
                                }
                                if let Some(token) = parse_croc_sas_resume_token(line) {
                                    let _ = tx.send(TransferMsg::CrocSasResumeToken(token));
                                    return;
                                }
                                if let Some(offer_arg) = line
                                    .contains("DATABEAM_OFFER_V1 ")
                                    .then(|| strip_ansi(line))
                                    .and_then(|clean| clean.trim().strip_prefix("DATABEAM_OFFER_V1 ").map(str::to_owned))
                                {
                                    if let Some(gate) = offer_gate.as_ref() {
                                        transfer_watch.lock().unwrap_or_else(|e| e.into_inner()).enter_gate();
                                        let reply = match gate(Path::new(offer_arg.trim()), cancel, &child_exited) {
                                            Ok(CrocOfferAction::Ready) => Ok(Some("ready\n".to_owned())),
                                            Ok(CrocOfferAction::Switch(target)) => {
                                                croc_gate_path_arg(&target).map(|dir| Some(format!("switch {dir}\n")))
                                            }
                                            Ok(CrocOfferAction::AbortSilent) => Ok(None),
                                            Err(message) => Err(message),
                                        };
                                        transfer_watch.lock().unwrap_or_else(|e| e.into_inner()).exit_gate();
                                        if child_exited.load(Ordering::Relaxed) && matches!(&reply, Ok(Some(_))) {
                                            return;
                                        }
                                        let mut stdin = child_stdin.lock().unwrap_or_else(|e| e.into_inner());
                                        if let Ok(Some(reply)) = reply {
                                            let written = stdin.as_mut().ok_or_else(|| "Croc input pipe is closed".to_owned())
                                                .and_then(|pipe| pipe.write_all(reply.as_bytes()).and_then(|()| pipe.flush())
                                                    .map_err(|error| format!("Send Croc receive decision: {error}")));
                                            if let Err(message) = written {
                                                stdin.take();
                                                *gate_abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(message));
                                                return;
                                            }
                                        } else {
                                            if let Some(mut pipe) = stdin.take() {
                                                let _ = pipe.write_all(b"abort\n");
                                                let _ = pipe.flush();
                                            }
                                            *gate_abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(reply.map(|_| ()));
                                            return;
                                        }
                                    }
                                }
                            }
                            let prepared = if let Ok(mut output) = output.lock() {
                                output.observe(line, is_stdout);
                                output.preparation_ready(line, newline)
                            } else {
                                false
                            };
                            if announce_code
                                && prepared
                                && !cancel.load(Ordering::Relaxed)
                                && !code_announced.swap(true, Ordering::Relaxed)
                            {
                                let prepared_code = sender_code.clone().or_else(|| {
                                    output.lock().ok().and_then(|output| output.code.clone())
                                });
                                if let Some(code) = prepared_code {
                                    let _ = tx.send(TransferMsg::Code(code));
                                }
                            }
                            // Parse DATABEAM_TRANSFER_V1 JSON once per line and share it
                            // between the stall watchdog and the UI emitter.
                            let parsed_progress = line
                                .contains("DATABEAM_TRANSFER_V1 ")
                                .then(|| parse_croc_transfer_event(strip_ansi(line).trim()));
                            if !is_stdout {
                                let should_probe = {
                                    let now = Instant::now();
                                    let mut watch = transfer_watch.lock().unwrap_or_else(|e| e.into_inner());
                                    let interrupted = watch.observe_line_with_progress(
                                        line,
                                        now,
                                        parsed_progress.as_ref().map(|p| p.as_ref()),
                                    );
                                    interrupted && watch.should_probe_now(now, true)
                                };
                                if should_probe {
                                    if let Some(probe) = network_watch.as_ref().and_then(|w| w.probe.as_ref()) {
                                        probe();
                                    }
                                }
                            }
                            parse_croc_output_with_progress(
                                line,
                                tx,
                                cancel,
                                !announce_code,
                                parsed_progress,
                            );
                        },
                        cancel,
                    )
                })
            })
            .collect();
            let mut rotated_this_attempt = false;
            let mut pending_next_rotation: Option<(usize, String)> = None;
            let mut checked_no_distinct_relay = false;
            let mut fast_failed_reason: Option<&'static str> = None;
            let mut esm_fallback_outcome: Option<EsmFallbackOutcome> = None;
            let should_rotate_candidates = receive_candidates.len() > 1
                && rotation_hops < MAX_ROTATION_HOPS
                && relay_override.is_none();
            let should_probe_esm = esm_probe_eligible
                && !esm_probe_attempted
                && candidate_index == 0
                && relay_override.is_none();
            let watch_fast_fail = network_watch
                .as_ref()
                .is_some_and(|watch| watch.fast_fail_on_network_change);
            let status = if should_rotate_candidates || should_probe_esm || watch_fast_fail {
                let mut waiting_since: Option<Instant> = None;
                loop {
                    if cancel2.load(Ordering::Relaxed) {
                        untrack_child_pid(child.id());
                        if let Ok(mut pid) = pid_handle.lock() {
                            *pid = None;
                        }
                        let _ = child.kill();
                        break child.wait();
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => break Ok(status),
                        Ok(None) => {
                            if let Some(watch_cfg) = &network_watch {
                                let now = Instant::now();
                                let should_probe = transfer_watch
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .should_probe_now(now, false);
                                if should_probe {
                                    if let Some(probe) = &watch_cfg.probe {
                                        probe();
                                    }
                                }
                                let epoch_now = watch_cfg.epoch.load(Ordering::Acquire);
                                let fast_fail = transfer_watch
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .poll_epoch(epoch_now, now);
                                if fast_fail {
                                    fast_failed_reason =
                                        Some(croc_network_change_message(announce_code));
                                    untrack_child_pid(child.id());
                                    if let Ok(mut pid) = pid_handle.lock() {
                                        *pid = None;
                                    }
                                    let _ = child.kill();
                                    break child.wait();
                                }
                            }
                            if should_rotate_candidates || should_probe_esm {
                                if peer_joined.load(Ordering::Acquire) {
                                    waiting_since = None;
                                } else if waiting_for_sender.load(Ordering::Acquire) {
                                    let now = Instant::now();
                                    if should_rotate_candidates
                                        && !checked_no_distinct_relay
                                        && receive_deadline.is_some_and(|deadline| now >= deadline)
                                    {
                                        fast_failed_reason =
                                            Some("Timed out waiting for the sender to join.");
                                        untrack_child_pid(child.id());
                                        if let Ok(mut pid) = pid_handle.lock() {
                                            *pid = None;
                                        }
                                        let _ = child.kill();
                                        break child.wait();
                                    }
                                    let start = waiting_since.get_or_insert(now);
                                    if should_probe_esm
                                        && !esm_probe_attempted
                                        && start.elapsed() >= alternate_relay_wait
                                        && !peer_joined.load(Ordering::Acquire)
                                    {
                                        esm_probe_attempted = true;
                                        if let (Some(probe_cfg), Some(probe_code)) =
                                            (esm_fallback_probe.as_ref(), code.as_deref())
                                        {
                                            let probe_started = Instant::now();
                                            let outcome = probe_esm_fallback_ticket(
                                                probe_code,
                                                &pool_snapshot.esm_relays,
                                                probe_cfg,
                                                &tx,
                                                &cancel2,
                                                &peer_joined,
                                                &resolve_relay,
                                            );
                                            match outcome {
                                                EsmFallbackOutcome::Found { .. }
                                                | EsmFallbackOutcome::SasRejected(_)
                                                    if attempt_winner
                                                        .compare_exchange(
                                                            0,
                                                            2,
                                                            Ordering::AcqRel,
                                                            Ordering::Acquire,
                                                        )
                                                        .is_ok() =>
                                                {
                                                    esm_fallback_outcome = Some(outcome);
                                                    untrack_child_pid(child.id());
                                                    if let Ok(mut pid) = pid_handle.lock() {
                                                        *pid = None;
                                                    }
                                                    let _ = child.kill();
                                                    break child.wait();
                                                }
                                                EsmFallbackOutcome::Found { .. }
                                                | EsmFallbackOutcome::SasRejected(_) => {}
                                                EsmFallbackOutcome::Miss => {
                                                    if let Some(deadline) = &mut receive_deadline {
                                                        *deadline += probe_started.elapsed();
                                                    }
                                                }
                                            }
                                            if cancel2.load(Ordering::Relaxed) {
                                                untrack_child_pid(child.id());
                                                if let Ok(mut pid) = pid_handle.lock() {
                                                    *pid = None;
                                                }
                                                let _ = child.kill();
                                                break child.wait();
                                            }
                                        }
                                    }
                                    if should_rotate_candidates && !checked_no_distinct_relay {
                                        let now_after_probe = Instant::now();
                                        let min_remaining_for_hop =
                                            alternate_relay_wait / 2 + MIN_FINAL_RELAY_HOP;
                                        let can_rotate_within_deadline =
                                            receive_deadline.is_none_or(|deadline| {
                                                deadline.saturating_duration_since(now_after_probe)
                                                    >= min_remaining_for_hop
                                            });
                                        if can_rotate_within_deadline
                                            && start.elapsed() >= alternate_relay_wait
                                            && !peer_joined.load(Ordering::Acquire)
                                        {
                                            seed_current_relay(
                                                &receive_candidates,
                                                candidate_index,
                                                &mut tried_resolved_relays,
                                                &mut last_resolved_relay,
                                            );
                                            if let Some(target) = pick_next_candidate(
                                                &receive_candidates,
                                                candidate_index,
                                                &tried_resolved_relays,
                                                &failed_resolved_relays,
                                                last_resolved_relay.as_deref(),
                                            ) {
                                                pending_next_rotation = Some(target);
                                                rotated_this_attempt = true;
                                                untrack_child_pid(child.id());
                                                if let Ok(mut pid) = pid_handle.lock() {
                                                    *pid = None;
                                                }
                                                let _ = child.kill();
                                                break child.wait();
                                            } else {
                                                checked_no_distinct_relay = true;
                                            }
                                        }
                                    }
                                }
                            }
                            thread::sleep(Duration::from_millis(40));
                        }
                        Err(error) => break Err(error),
                    }
                }
            } else {
                // Keep SIGKILL escalation bound to the owning Child handle (never
                // a detached bare-PID thread) so a reaped PID cannot be reused
                // and killed by mistake.
                let mut cancel_started: Option<Instant> = None;
                loop {
                    if cancel2.load(Ordering::Relaxed) {
                        let start = cancel_started.get_or_insert_with(Instant::now);
                        if start.elapsed() >= Duration::from_secs(1) {
                            untrack_child_pid(child.id());
                            if let Ok(mut pid) = pid_handle.lock() {
                                *pid = None;
                            }
                            let _ = child.kill();
                            break child.wait();
                        }
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => break Ok(status),
                        Ok(None) => thread::sleep(Duration::from_millis(50)),
                        Err(error) => break Err(error),
                    }
                }
            };
            child_exited.store(true, Ordering::Relaxed);
            untrack_child_pid(child.id());
            if let Ok(mut pid) = pid_handle.lock() {
                *pid = None;
            }
            for reader in readers {
                let _ = reader.join();
            }
            if let Some(result) = gate_abort.lock().unwrap_or_else(|e| e.into_inner()).take() {
                if let Err(message) = result {
                    let _ = tx.send(TransferMsg::Error(message));
                }
                return;
            }
            if cancel2.load(Ordering::Relaxed) {
                break;
            }
            if let Some(outcome) = esm_fallback_outcome {
                match outcome {
                    EsmFallbackOutcome::Found { esm_code, ticket, peer_vpn } => {
                        let _ = tx.send(TransferMsg::EasySendMeFallback { esm_code, ticket, peer_vpn });
                        return;
                    }
                    EsmFallbackOutcome::SasRejected(msg) => {
                        let _ = tx.send(TransferMsg::Error(msg));
                        return;
                    }
                    EsmFallbackOutcome::Miss => {}
                }
            }
            if let Some(reason) = fast_failed_reason {
                let _ = tx.send(TransferMsg::Error(reason.to_owned()));
                return;
            }
            let status = match status {
                Ok(status) => status,
                Err(error) => {
                    let _ = tx.send(TransferMsg::Error(format!("Process error: {error}")));
                    return;
                }
            };
            if rotated_this_attempt && !status.success() && !peer_joined.load(Ordering::Acquire) {
                if let Some((next_index, next_resolved)) = pending_next_rotation {
                    let prev = &receive_candidates[candidate_index];
                    candidate_index = next_index;
                    let next = &receive_candidates[candidate_index];
                    rotation_hops += 1;
                    rotation_relay = Some(next_resolved);
                    if !announced_rotation {
                        announced_rotation = true;
                        let _ = tx.send(TransferMsg::Output(format!(
                            "No sender waiting on {prev} yet; checking compatible relay {next}…"
                        )));
                    }
                    let _ = tx.send(TransferMsg::CrocRoute(None));
                    continue;
                }
            }
            if !announce_code {
                if let Some(error) = output.lock().unwrap_or_else(|e| e.into_inner()).stdout_read_error.clone() {
                    let _ = tx.send(TransferMsg::Error(error));
                    return;
                }
                let bytes = std::mem::take(&mut *received_stdout.lock().unwrap_or_else(|e| e.into_inner()));
                let is_text = output.lock().unwrap_or_else(|e| e.into_inner()).receiving_text;
                if status.success() && is_text {
                    match String::from_utf8(bytes) {
                        Ok(text) => { let _ = tx.send(TransferMsg::ReceivedText(text)); }
                        Err(_) => {
                            let _ = tx.send(TransferMsg::Error("Received text is not valid UTF-8".into()));
                            return;
                        }
                    }
                } else {
                    // Returned CLI errors still need classification for the
                    // existing DNS recovery path, after the process finishes.
                    for line in String::from_utf8_lossy(&bytes).lines() {
                        output
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .observe(line, true);
                        parse_croc_output(line, &tx, &cancel2, true);
                    }
                }
            }
            if status.success() {
                let _ = tx.send(TransferMsg::Completed);
                return;
            }
            let output = output.lock().unwrap_or_else(|error| error.into_inner());
            if sas_rejected.load(Ordering::Relaxed)
                || output.error.as_deref().is_some_and(is_sas_failure_line)
            {
                let error = if sas_rejected.load(Ordering::Relaxed) {
                    output
                        .error
                        .clone()
                        .unwrap_or_else(|| "SAS verification refused".to_string())
                } else {
                    output
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("Process exited with code: {status}"))
                };
                let _ = tx.send(TransferMsg::Error(error));
                return;
            }
            if code.is_none() {
                code = output.code.clone();
            }
            if !output.payload_started
                && code.is_none()
                && output
                    .error
                    .as_deref()
                    .is_some_and(|error| error.to_lowercase().contains("no public relay available"))
            {
                // Newer croc releases give their public-relay probe race only
                // one second. A custom secret bypasses that race and lets croc
                // use its normal connection timeout and code-to-relay routing.
                retry_attempts += 1;
                code = Some(random_croc_code());
                let _ = tx.send(TransferMsg::Output(
                    "Public relay probes failed; retrying with a fresh random code and croc's normal connection timeout.".to_string()
                ));
                let _ = tx.send(TransferMsg::CrocRoute(None));
                continue;
            }
            if !output.payload_started
                && esm_probe_eligible
                && !esm_probe_attempted
                && candidate_index == 0
                && !peer_joined.load(Ordering::Acquire)
                && output
                    .error
                    .as_deref()
                    .is_some_and(|err| public_relay_connection_error(err) || output.dns_relay().is_some())
            {
                esm_probe_attempted = true;
                if let (Some(probe_cfg), Some(probe_code)) =
                    (esm_fallback_probe.as_ref(), code.as_deref())
                {
                    let probe_started = Instant::now();
                    match probe_esm_fallback_ticket(
                        probe_code,
                        &pool_snapshot.esm_relays,
                        probe_cfg,
                        &tx,
                        &cancel2,
                        &peer_joined,
                        &resolve_relay,
                    ) {
                        EsmFallbackOutcome::Found { esm_code, ticket, peer_vpn } => {
                            let _ = tx.send(TransferMsg::EasySendMeFallback { esm_code, ticket, peer_vpn });
                            return;
                        }
                        EsmFallbackOutcome::SasRejected(msg) => {
                            let _ = tx.send(TransferMsg::Error(msg));
                            return;
                        }
                        EsmFallbackOutcome::Miss => {
                            if let Some(deadline) = &mut receive_deadline {
                                *deadline += probe_started.elapsed();
                            }
                        }
                    }
                    if cancel2.load(Ordering::Relaxed) {
                        break;
                    }
                }
            }
            if !output.payload_started
                && !announce_code
                && !custom_relay
                && relay_override.is_none()
                && receive_candidates.len() > 1
                && candidates_failed + 1 < receive_candidates.len()
                && rotation_hops < MAX_ROTATION_HOPS
                && !peer_joined.load(Ordering::Acquire)
                && output
                    .error
                    .as_deref()
                    .is_some_and(|err| public_relay_connection_error(err) || output.dns_relay().is_some())
            {
                seed_current_relay(
                    &receive_candidates,
                    candidate_index,
                    &mut tried_resolved_relays,
                    &mut last_resolved_relay,
                );
                if let Some(dead) = last_resolved_relay.as_ref() {
                    if failed_resolved_relays.insert(dead.clone()) {
                        candidates_failed += 1;
                    }
                }
                if let Some((next_index, next_resolved)) = pick_next_candidate(
                    &receive_candidates,
                    candidate_index,
                    &tried_resolved_relays,
                    &failed_resolved_relays,
                    last_resolved_relay.as_deref(),
                ) {
                    let prev = &receive_candidates[candidate_index];
                    candidate_index = next_index;
                    let next = &receive_candidates[candidate_index];
                    rotation_hops += 1;
                    rotation_relay = Some(next_resolved);
                    let _ = tx.send(TransferMsg::Output(format!(
                        "Could not reach {prev}; checking compatible relay {next}…"
                    )));
                    let _ = tx.send(TransferMsg::CrocRoute(None));
                    continue;
                }
            }
            if announce_code
                && easy_sendme
                && !custom_relay
                && !output.payload_started
                && !peer_joined.load(Ordering::Acquire)
                && esm_send_index + 1 < esm_send_candidates.len()
                && (dns_retried || output.dns_relay().is_none())
                && (output.error.as_deref().is_some_and(public_relay_connection_error)
                    || output.dns_relay().is_some())
            {
                let prev = &esm_send_candidates[esm_send_index];
                esm_send_index += 1;
                let next = &esm_send_candidates[esm_send_index];
                rotation_relay = Some(resolve_or_raw(next));
                let _ = tx.send(TransferMsg::Output(format!(
                    "EasySendMe relay {prev} unavailable; trying alternate relay {next}…"
                )));
                let _ = tx.send(TransferMsg::CrocRoute(None));
                continue;
            }
            if !health_checked && !custom_relay && !output.payload_started
                && output.error.as_deref().is_some_and(public_relay_connection_error) {
                health_checked = true;
                let _ = tx.send(TransferMsg::CrocRelayStatus { message: "Auto troubleshooting Croc public relays…".into(), replacement: None, suggest_sendme: false });
                let healthy = probe_relays(&cancel2);
                if cancel2.load(Ordering::Relaxed) { break; }
                if healthy.is_empty() {
                    let message = "Croc public relays could not be reached from this device. Use Sendme instead and share its ticket with the receiver.".to_string();
                    let _ = tx.send(TransferMsg::CrocRelayStatus { message: message.clone(), replacement: None, suggest_sendme: true });
                    let _ = tx.send(TransferMsg::Error(message)); return;
                }
                if !announce_code {
                    let message = "Croc public relay for this code is temporarily failing. Other relays are reachable. Ask the sender to generate and share a replacement code, or use Sendme.".to_string();
                    let _ = tx.send(TransferMsg::CrocRelayStatus { message: message.clone(), replacement: None, suggest_sendme: false });
                    let _ = tx.send(TransferMsg::Error(message)); return;
                }
                if let Some(old) = code.as_deref() {
                    let primary = croc_relay_for_code(old);
                    let alternate = healthy
                        .iter()
                        .map(|item| item.as_ref())
                        .find(|relay| *relay != primary);
                    if alternate.is_none()
                        && output
                            .error
                            .as_deref()
                            .is_some_and(|err| err.to_lowercase().contains("relay admission rejected"))
                    {
                        let message = format!(
                            "Croc public relay {primary} rejected new connections (relay admission rejected), and no alternate public relay responded. Retry shortly or use Sendme."
                        );
                        let _ = tx.send(TransferMsg::CrocRelayStatus {
                            message: message.clone(),
                            replacement: None,
                            suggest_sendme: true,
                        });
                        let _ = tx.send(TransferMsg::Error(message));
                        return;
                    }
                    let relay = alternate.unwrap_or_else(|| healthy[0].as_ref());
                    if let Some(new_code) = replacement_croc_code(old, relay) {
                        let message = format!("Earlier code {old} is temporarily failing due to a Croc public relay connection problem. Generated a replacement for {relay}. Share the new code with the receiver.");
                        let _ = tx.send(TransferMsg::CrocRelayStatus { message, replacement: Some(new_code.clone()), suggest_sendme: false });
                        let _ = tx.send(TransferMsg::CrocRoute(None));
                        retry_attempts += 1;
                        code = Some(new_code); relay_override = None; rotation_relay = None; continue;
                    }
                }
            }
            if !dns_retried && !custom_relay {
                if let Some(endpoint) = output.dns_relay() {
                    dns_retried = true;
                    let resolved = if code.is_some() { resolve_relay(&endpoint) } else { None };
                    if receive_candidates.len() > 1 || rotation_relay.is_some() {
                        if let Some(target) = &resolved {
                            rotation_relay = Some(target.clone());
                        }
                    } else {
                        relay_override = resolved.clone();
                    }
                    let detail = if resolved.is_some() {
                        "retrying the same relay with the resolved address"
                    } else {
                        "retrying croc once"
                    };
                    let _ = tx.send(TransferMsg::Output(format!(
                        "Relay DNS lookup failed; {detail}."
                    )));
                    let _ = tx.send(TransferMsg::CrocRoute(None));
                    retry_attempts += 1;
                    continue;
                }
            }
            let error = output
                .error
                .clone()
                .unwrap_or_else(|| format!("Process exited with code: {status}"));
            if announce_code
                && !custom_relay
                && !output.payload_started
                && !peer_joined.load(Ordering::Acquire)
                && eof_retries < 2
                && error.trim().eq_ignore_ascii_case("EOF")
            {
                eof_retries += 1;
                retry_attempts += 1;
                let _ = tx.send(TransferMsg::Output(
                    "Peer disconnected before handshake; reopening room…".to_string(),
                ));
                let _ = tx.send(TransferMsg::CrocRoute(None));
                continue;
            }
            if !announce_code
                && !custom_relay
                && !output.payload_started
                && !early_refresh_attempted
                && crate::croc_relays::is_receive_mismatch_or_not_found_error(&error)
            {
                if let Some(active_code) = code.as_deref() {
                    early_refresh_attempted = true;
                    let updated_candidates = match early_refresh_candidates.as_deref() {
                        Some(refresh) => refresh(active_code),
                        None if crate::croc_relays::refresh_pool_early_on_failure() => {
                            let pool = crate::croc_relays::current_pool();
                            Some(if easy_sendme {
                                pool.easy_sendme_receive_candidates(active_code)
                            } else {
                                pool.receive_candidates(active_code)
                            })
                        }
                        None => None,
                    };
                    if let Some(updated_candidates) = updated_candidates {
                        seed_current_relay(
                            &receive_candidates,
                            candidate_index,
                            &mut tried_resolved_relays,
                            &mut last_resolved_relay,
                        );
                        let first_new_index = receive_candidates.len();
                        for candidate in updated_candidates {
                            if !receive_candidates.iter().any(|existing| existing == &candidate) {
                                receive_candidates.push(candidate);
                            }
                        }
                        if let Some((next_index, next_resolved)) =
                            (first_new_index..receive_candidates.len()).find_map(|idx| {
                                let resolved = resolve_or_raw(&receive_candidates[idx]);
                                (last_resolved_relay.as_deref() != Some(resolved.as_str())
                                    && !tried_resolved_relays.contains(&resolved))
                                .then_some((idx, resolved))
                            })
                        {
                            candidate_index = next_index;
                            candidates_failed = first_new_index;
                            rotation_relay = Some(next_resolved);
                            relay_override = None;
                            let next = &receive_candidates[candidate_index];
                            let _ = tx.send(TransferMsg::Output(format!(
                                "Updated public relay directory; checking relay {next}…"
                            )));
                            let _ = tx.send(TransferMsg::CrocRoute(None));
                            continue;
                        }
                    }
                }
            }
            let _ = tx.send(TransferMsg::Error(error));
            return;
        }
        let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
    });
    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: None })
}

pub(super) fn croc_send_command(
    binary: &str,
    opts: &CrocSendOptions,
    paths: &[PathBuf],
    code: Option<&str>,
    relay: Option<&str>,
    text_file: Option<&Path>,
) -> Command {
    let has_relay_password = !opts.local_only
        && relay.is_some()
        && opts
            .relay_password
            .as_deref()
            .is_some_and(|password| !password.trim().is_empty());
    let mut cmd = croc_transfer_command(
        binary,
        CrocCommandConfig {
            code,
            relay: if opts.local_only { None } else { relay },
            relay_password: if opts.local_only { None } else { opts.relay_password.as_deref() },
            confirm_sas: opts.confirm_sas,
            sas_resume_token: opts.sas_resume_token.as_deref(),
            reconnect_timeout: opts.reconnect_timeout,
            local_vpn: opts.local_vpn,
            allow_peer_vpn_wait: opts.allow_peer_vpn_wait,
            local_only: opts.local_only,
        },
    );
    if opts.disable_clipboard || has_relay_password {
        cmd.arg("--disable-clipboard");
    }
    cmd.arg("send");
    if !opts.easy_sendme && !opts.browser_send && !opts.local_only {
        cmd.args(opts.route_preference.file_arguments());
    }
    if opts.text_mode {
        if let Some(path) = text_file {
            cmd.arg("--text").arg("-");
            cmd.env("DATABEAM_CROC_TEXT_FILE", path);
        }
    } else {
        cmd.env("DATABEAM_CROC_FILE_DIGEST", "1");
        // Stop option parsing so a filename beginning with '-' is a path.
        cmd.arg("--").args(paths);
    }
    cmd
}

pub(super) fn croc_send_uses_fastest_relay(
    browser_send: bool,
    easy_sendme: bool,
    custom_code: Option<&str>,
    effective_relay: Option<&str>,
    env_custom_relay: bool,
) -> bool {
    if browser_send {
        return true;
    }
    !easy_sendme
        && custom_code.is_none_or(|code| code.trim().is_empty())
        && effective_relay.is_none()
        && !env_custom_relay
}

pub fn croc_send(
    mut opts: CrocSendOptions,
    binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let binary = binary_path.to_owned();
    let browser_send = opts.browser_send;
    let skip_duplicates = opts.skip_duplicates;
    let network_watch = opts.network_watch.take();
    let relay = opts.relay.take();
    let env_custom_relay = ["CROC_RELAY", "CROC_RELAY6"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    let make_fastest_picker = || -> CodePicker {
        Box::new(|tx, cancel| {
            let _ = tx.send(TransferMsg::Output("Selecting fastest Croc relay…".to_string()));
            Some(fastest_browser_croc_code(cancel))
        })
    };
    let (initial_code, pick_code, configured_relay): (Option<String>, Option<CodePicker>, Option<String>) =
        if opts.local_only {
            opts.browser_send = false;
            opts.easy_sendme = false;
            opts.relay_password = None;
            (
                Some(opts.custom_code.clone().unwrap_or_else(random_croc_code)),
                None,
                None,
            )
        } else if browser_send {
            opts.easy_sendme = false;
            opts.relay_password = None;
            (None, Some(make_fastest_picker()), None)
        } else {
            let effective_relay = if opts.easy_sendme {
                relay.filter(|ep| crate::croc_relays::is_loopback_relay_endpoint(ep))
            } else {
                relay
            };
            if opts.easy_sendme {
                opts.relay_password = None;
            }
            if croc_send_uses_fastest_relay(
                false,
                opts.easy_sendme,
                opts.custom_code.as_deref(),
                effective_relay.as_deref(),
                env_custom_relay,
            ) {
                (None, Some(make_fastest_picker()), None)
            } else {
                (
                    Some(opts.custom_code.clone().unwrap_or_else(random_croc_code)),
                    None,
                    effective_relay,
                )
            }
        };
    let easy_sendme = opts.easy_sendme && !browser_send && !opts.local_only;
    let local_only = opts.local_only;
    spawn_prepared_croc_transfer(
        CrocSpawnConfig {
            initial_code,
            announce_code: true,
            configured_relay,
            pick_code,
            network_watch: if local_only { None } else { network_watch },
            easy_sendme,
            local_only,
            ..Default::default()
        },
        move |tx, cancel| {
            let raw_paths = std::mem::take(&mut opts.paths);
            let paths = if skip_duplicates && !opts.text_mode {
                without_duplicate_send_files(raw_paths, tx, cancel)?
            } else {
                raw_paths
            };
            let text_file = if opts.text_mode {
                if let Some(text) = &opts.text_value {
                    let mut file = tempfile::NamedTempFile::new()?;
                    file.write_all(text.as_bytes())?;
                    file.flush()?;
                    Some(Arc::new(file))
                } else {
                    None
                }
            } else {
                None
            };
            Ok(move |code: Option<&str>, relay: Option<&str>| {
                croc_send_command(
                    &binary,
                    &opts,
                    &paths,
                    code,
                    relay,
                    text_file.as_ref().map(|file| file.path()),
                )
            })
        },
        resolve_croc_relay,
        probe_public_croc_relays,
        None,
    )
}

pub(super) fn without_duplicate_send_files(
    paths: Vec<PathBuf>, tx: &mpsc::Sender<TransferMsg>, cancel: &AtomicBool,
) -> std::io::Result<Vec<PathBuf>> {
    use std::io::{Error, ErrorKind};

    let mut counts = HashMap::new();
    let mut sizes = Vec::with_capacity(paths.len());
    for path in &paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::new(ErrorKind::Interrupted, "Transfer cancelled"));
        }
        let info = fs::metadata(path)?;
        let size = info.is_file().then_some(info.len());
        if let Some(size) = size {
            *counts.entry(size).or_insert(0usize) += 1;
        }
        sizes.push(size);
    }
    if counts.values().all(|&count| count == 1) {
        return Ok(paths);
    }

    let _ = tx.send(TransferMsg::Output("Checking for duplicate files…".into()));
    let selected_count = paths.len();
    let mut seen = HashSet::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut keep = Vec::with_capacity(selected_count);
    for (path, size) in paths.into_iter().zip(sizes) {
        if let Some(size) = size.filter(|size| counts[size] > 1) {
            let mut file = fs::File::open(&path)?;
            let modified = file.metadata()?.modified().ok();
            let mut digest = Sha256::new();
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(Error::new(ErrorKind::Interrupted, "Transfer cancelled"));
                }
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                digest.update(&buffer[..count]);
            }
            let after = fs::metadata(&path)?;
            if after.len() != size || after.modified().ok() != modified {
                return Err(Error::other("File changed while checking duplicates. Select it again."));
            }
            if !seen.insert(digest.finalize()) {
                continue;
            }
        }
        keep.push(path);
    }
    let skipped = selected_count - keep.len();
    if skipped > 0 {
        let message = if skipped == 1 { "Skipped 1 identical file".into() }
            else { format!("Skipped {skipped} identical files") };
        let _ = tx.send(TransferMsg::Output(message));
    }
    Ok(keep)
}

#[cfg(test)]
pub fn croc_receive(
    opts: CrocReceiveOptions,
    binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive(opts, binary_path, None, None)
}

/// Returns the next candidate index and resolved endpoint that does not share
/// an IP:port with the immediately preceding attempt (`last_resolved`).
#[cfg(test)]
pub(crate) fn next_distinct_relay_candidate(
    candidates: &[String],
    current_index: usize,
    tried_resolved: &std::collections::HashSet<String>,
    last_resolved: Option<&str>,
    resolve: impl Fn(&str) -> Option<String>,
) -> Option<(usize, String)> {
    if candidates.len() <= 1 {
        return None;
    }
    let last = last_resolved.map(str::trim).unwrap_or("");
    let mut fallback: Option<(usize, String)> = None;
    for offset in 1..candidates.len() {
        let idx = (current_index + offset) % candidates.len();
        let candidate = &candidates[idx];
        let resolved = resolve(candidate)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| candidate.clone());
        if !last.is_empty() && resolved == last {
            continue;
        }
        if !tried_resolved.contains(&resolved) {
            return Some((idx, resolved));
        }
        if fallback.is_none() {
            fallback = Some((idx, resolved));
        }
    }
    fallback
}

pub(super) fn receive_rotation_budget(
    wait_budget: Option<Duration>,
    alternate_relay_wait: Duration,
    candidate_count: usize,
) -> Duration {
    let base = wait_budget.unwrap_or(Duration::from_secs(7));
    if base >= Duration::from_secs(30) {
        return base;
    }
    let hops = candidate_count.clamp(2, 4) as u32;
    let needed = alternate_relay_wait.saturating_mul(hops) + Duration::from_secs(2);
    base.max(needed).min(Duration::from_secs(30))
}

pub fn croc_alternate_relay_wait(easy_sendme: bool, wait_duration: Duration) -> Duration {
    if wait_duration >= Duration::from_secs(30) {
        Duration::from_secs(10)
    } else if easy_sendme {
        Duration::from_millis(3500)
    } else {
        Duration::from_secs(6)
    }
}

pub fn croc_receive_working(
    opts: CrocReceiveOptions,
    binary_path: &str,
    managed: CrocManagedReceive,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive(opts, binary_path, None, Some(managed))
}

/// EasySendMe exchanges its ticket as Croc text. Croc still opens a receive
/// root for text, so keep a private directory alive until that child exits.
/// The system temp root itself need not grant directory-read access on Windows.
pub fn croc_receive_ticket(
    mut opts: CrocReceiveOptions,
    binary_path: &str,
) -> Result<(mpsc::Receiver<TransferMsg>, ProcessHandle), String> {
    let directory = create_ticket_receive_temp_dir("databeam-ticket-")?;
    opts.output_dir = None;
    opts.sas_resume_token = None;
    opts.relay_password = None;
    opts.easy_sendme = true;
    opts.allow_esm_probe = false;
    opts.network_watch = None;
    Ok(spawn_croc_receive(opts, binary_path, Some(directory), None))
}

pub(super) fn spawn_croc_receive(
    mut opts: CrocReceiveOptions,
    binary_path: &str,
    ticket_directory: Option<tempfile::TempDir>,
    managed: Option<CrocManagedReceive>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let binary = binary_path.to_owned();
    let app_directory = std::env::current_dir().ok();
    let (managed_meta, offer_gate) = match managed {
        Some(m) => (Some((m.offer, m.replacement_code, m.review_changes)), m.offer_gate),
        None => (None, None),
    };
    let has_gate = offer_gate.is_some();
    let local_only = opts.local_only;
    let easy_sendme = opts.easy_sendme && !local_only;
    let configured_relay = if local_only { None } else { opts.relay.take() };
    let effective_relay = if easy_sendme {
        configured_relay.filter(|ep| crate::croc_relays::is_loopback_relay_endpoint(ep))
    } else {
        configured_relay
    };
    let relay_password = if easy_sendme || local_only {
        None
    } else {
        opts.relay_password.clone()
    };
    let alternate_relay_wait = opts
        .alternate_relay_wait
        .unwrap_or_else(|| Duration::from_secs(6));
    let network_watch = if local_only { None } else { opts.network_watch.take() };
    let reconnect_timeout = opts.reconnect_timeout;
    let esm_fallback_probe = (opts.allow_esm_probe
        && !easy_sendme
        && !local_only
        && effective_relay.is_none()
        && relay_password.is_none())
    .then(|| EsmFallbackProbeConfig {
        binary: binary.clone(),
        confirm_sas: opts.confirm_sas,
        local_vpn: opts.local_vpn,
        allow_peer_vpn_wait: opts.allow_peer_vpn_wait,
    });
    spawn_prepared_croc_transfer(
        CrocSpawnConfig {
            initial_code: Some(opts.code),
            announce_code: false,
            configured_relay: effective_relay,
            offer_gate,
            pick_code: None,
            alternate_relay_wait,
            receive_wait_budget: reconnect_timeout,
            network_watch,
            easy_sendme,
            local_only,
            esm_fallback_probe,
        },
        move |_, _| Ok(move |code: Option<&str>, relay: Option<&str>| {
            let mut cmd = croc_transfer_command(
                &binary,
                CrocCommandConfig {
                    code,
                    relay,
                    relay_password: relay_password.as_deref(),
                    confirm_sas: opts.confirm_sas,
                    sas_resume_token: opts.sas_resume_token.as_deref(),
                    reconnect_timeout,
                    local_vpn: opts.local_vpn,
                    allow_peer_vpn_wait: opts.allow_peer_vpn_wait,
                    local_only,
                },
            );
            if opts.no_local && !local_only {
                cmd.arg("--no-local");
            }
            if let Some(mode) = opts.pake_mode.as_deref() {
                if matches!(mode, "pq" | "spake2") {
                    cmd.args(["--pake", mode]);
                }
            }
            if let Some(directory) = ticket_directory.as_ref() {
                cmd.current_dir(directory.path());
            } else if let Some(directory) = &app_directory {
                // Match the default location displayed by the desktop UI and
                // resolve relative --out paths against the app's directory.
                cmd.current_dir(directory);
            }
            if let Some(dir) = &opts.output_dir {
                cmd.arg("--out").arg(dir);
            }
            if let Some((offer, replacement_code, review_changes)) = &managed_meta {
                cmd.arg("--overwrite").env("DATABEAM_CROC_RECEIPT", offer);
                if has_gate {
                    cmd.env("DATABEAM_CROC_OFFER_GATE", "1");
                    cmd.stdin(Stdio::piped());
                }
                if *replacement_code {
                    cmd.env("DATABEAM_CROC_REPLACEMENT_CODE", "1");
                }
                if *review_changes {
                    cmd.env("DATABEAM_CROC_REVIEW", "1");
                }
            }
            cmd
        }),
        resolve_croc_relay,
        probe_public_croc_relays,
        None,
    )
}

// ── Sendme Send ────────────────────────────────────────────────────


pub(super) fn croc_preparation_summary(line: &str) -> bool {
    let cleaned = strip_ansi(line);
    let line = cleaned.trim();
    if !line.starts_with("Sending ") || line.contains('|') {
        return false;
    }
    let Some((_, size)) = line.rsplit_once('(') else {
        return false;
    };
    let Some(size) = size.strip_suffix(')') else {
        return false;
    };
    let mut parts = size.split_whitespace();
    matches!((parts.next(), parts.next(), parts.next()), (Some(value), Some(unit), None)
        if value.parse::<f64>().is_ok_and(|value| value.is_finite() && value >= 0.0)
        && matches!(unit, "B" | "kB" | "KB" | "MB" | "GB" | "TB" | "PB" | "EB"))
}

pub(super) fn parse_croc_transfer_event(trimmed: &str) -> Option<CrocProgress> {
    let json = trimmed.strip_prefix("DATABEAM_TRANSFER_V1 ")?;
    let progress = serde_json::from_str::<CrocProgress>(json).ok()?;
    (progress.done <= progress.total
        && progress.files_done <= progress.files_total
        && progress.speed_bps.is_finite()
        && progress.speed_bps >= 0.0)
        .then_some(progress)
}

pub(super) fn parse_croc_output(
    line: &str,
    tx: &mpsc::Sender<TransferMsg>,
    cancel: &Arc<AtomicBool>,
    publish_code: bool,
) {
    parse_croc_output_with_progress(line, tx, cancel, publish_code, None);
}

pub(super) fn parse_croc_output_with_progress(
    line: &str,
    tx: &mpsc::Sender<TransferMsg>,
    cancel: &Arc<AtomicBool>,
    publish_code: bool,
    preparsed_progress: Option<Option<CrocProgress>>,
) {
    let cleaned = strip_ansi(line);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed == "DATABEAM_PREPARED_V1" { return; }
    if let Some(flag) = trimmed.strip_prefix("DATABEAM_PEER_VPN_V1 ") {
        match flag.trim() {
            "1" => {
                let _ = tx.send(TransferMsg::PeerVpn(true));
            }
            "0" => {
                let _ = tx.send(TransferMsg::PeerVpn(false));
            }
            _ => {}
        }
        return;
    }
    if trimmed == "DATABEAM_VERIFY_V1" { let _ = tx.send(TransferMsg::CrocVerifying); return; }
    if trimmed.starts_with("DATABEAM_TRANSFER_V1 ") {
        let progress = match preparsed_progress {
            Some(parsed) => parsed,
            None => parse_croc_transfer_event(trimmed),
        };
        if let Some(progress) = progress {
            let _ = tx.send(TransferMsg::CrocProgress(progress));
        }
        return;
    }

    if let Some(json) = trimmed.strip_prefix("DATABEAM_PREPARE_V1 ") {
        if let Ok(progress) = serde_json::from_str::<PreparationProgress>(json) {
            if progress.done <= progress.total && progress.speed_bps.is_finite() && progress.speed_bps >= 0.0 {
                let _ = tx.send(TransferMsg::PreparationProgress(progress));
            }
        }
        return;
    }
    if let Some(json) = trimmed.strip_prefix("DATABEAM_RATE_V1 ") {
        #[derive(Deserialize)]
        struct Rate { speed_bps: f64 }
        if let Ok(rate) = serde_json::from_str::<Rate>(json) {
            if rate.speed_bps.is_finite() && rate.speed_bps >= 0.0 {
                let _ = tx.send(TransferMsg::CrocRate(rate.speed_bps));
            }
        }
        return;
    }

    let is_conflict_prompt = (trimmed.len() >= 10
        && (trimmed.as_bytes()[..10].eq_ignore_ascii_case(b"overwrite ")
            || (trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"resume ")))
        && contains_ascii_case_insensitive(trimmed, b"(y/n)"))
        || (trimmed.len() >= 10
            && trimmed.as_bytes()[..10].eq_ignore_ascii_case(b"overwrite?")
            && contains_ascii_case_insensitive(trimmed, b"(y/n)"))
        || contains_ascii_case_insensitive(trimmed, b"(use --overwrite): ");
    if is_conflict_prompt {
        let detail = trimmed.split_once(' ').and_then(|(action, rest)| {
            if action.eq_ignore_ascii_case("overwrite") || action.eq_ignore_ascii_case("resume") {
                if let Some(quoted) = rest.strip_prefix('\'') {
                    quoted.rsplit_once('\'').map(|(name, _)| name.to_string())
                } else {
                    serde_json::Deserializer::from_str(rest).into_iter::<String>().next()?.ok()
                }
            } else {
                None
            }
        }).or_else(|| trimmed.split_once("(use --overwrite): ").map(|(_, path)| path.to_string()));
        let message = detail.map_or_else(
            || "conflict-detected".to_string(),
            |name| format!("conflict-detected: {name}"),
        );
        let _ = tx.send(TransferMsg::Error(message));
        cancel.store(true, Ordering::Relaxed);
        return;
    }

    if let Some(code) = extract_croc_code(trimmed) {
        if publish_code {
            let _ = tx.send(TransferMsg::Code(code));
        } else {
            return; // Do not expose the early command/clipboard secret in the log either.
        }
    }
    if !publish_code && trimmed.starts_with("https://getcroc.com/?code=") {
        return;
    }

    let _ = tx.send(TransferMsg::Output(redact_croc_pass_flag(trimmed)));
}

pub(super) fn redact_croc_pass_flag(line: &str) -> String {
    if !line.contains("--pass") {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        let at_word_start = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_word_start && bytes[i..].starts_with(b"--pass") {
            let after_flag = i + 6;
            if after_flag < bytes.len() && (bytes[after_flag] == b'=' || bytes[after_flag].is_ascii_whitespace()) {
                out.push_str("--pass");
                let mut j = after_flag;
                if bytes[j] == b'=' {
                    out.push('=');
                    j += 1;
                } else {
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        out.push(bytes[j] as char);
                        j += 1;
                    }
                }
                if j < bytes.len() {
                    if bytes[j] == b'\'' {
                        j += 1;
                        while j < bytes.len() && bytes[j] != b'\'' {
                            j += 1;
                        }
                        if j < bytes.len() {
                            j += 1;
                        }
                    } else if bytes[j] == b'"' {
                        j += 1;
                        while j < bytes.len() {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() {
                                j += 2;
                                continue;
                            }
                            if bytes[j] == b'"' {
                                j += 1;
                                break;
                            }
                            j += 1;
                        }
                    } else {
                        while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                    }
                    out.push_str("[redacted]");
                }
                i = j;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn find_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .filter(|&idx| haystack.is_char_boundary(idx))
}

pub(crate) fn contains_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> bool {
    find_ascii_case_insensitive(haystack, needle).is_some()
}

pub(super) fn extract_croc_code(trimmed: &str) -> Option<String> {
    if let Some(idx) = find_ascii_case_insensitive(trimmed, b"code is") {
        let suffix = trimmed.get(idx..)?.trim();
        if let Some((_, rest)) = suffix.split_once(':') {
            let code = rest.trim();
            if !code.is_empty() {
                return Some(code.to_string());
            }
        }
    }

    if let Some(idx) = find_ascii_case_insensitive(trimmed, b"croc_secret=") {
        let suffix = trimmed.get(idx + "croc_secret=".len()..)?.trim();
        if let Some(stripped) = suffix.strip_prefix('"') {
            if let Some(end) = stripped.find('"') {
                let code = &stripped[..end];
                if !code.is_empty() {
                    return Some(code.to_string());
                }
            }
        } else if let Some(token) = suffix.split_whitespace().next() {
            let token = token.trim_matches('"');
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }

    // Sender shapes include `croc <code> (code copied to clipboard)` and
    // `croc --relay <address> <code> (code copied to clipboard)`. The paren
    // requirement distinguishes the code line from subcommand echoes
    // (`croc send …`, `croc relay`, …) which never carry `(…)` directly.
    {
        let mut text = trimmed;
        // Tolerate a log-level tag such as `[Croc] ` if a caller passes one.
        if let Some(tag) = text.get(..6) {
            if tag.eq_ignore_ascii_case("[croc]") {
                text = text[6..].trim_start();
            }
        }
        let is_croc_prefix = text
            .get(..5)
            .is_some_and(|head| head.eq_ignore_ascii_case("croc "));
        if is_croc_prefix {
            let mut tokens = text[5..].split_whitespace();
            let mut token = tokens.next()?;
            while matches!(token, "--relay" | "--relay6") {
                tokens.next()?; // relay address, not the secret
                token = tokens.next()?;
            }
            let token = token.trim_matches('"');
            if let Some(tail) = tokens.next() {
                if tail.starts_with('(')
                    && !token.is_empty()
                    && !token.starts_with('-')
                    && !matches!(token, "send" | "relay" | "update" | "upgrade" | "store" | "ssh" | "help")
                    && !token.contains(['/', '\\', ':', '?', '#'])
                {
                    return Some(token.to_string());
                }
            }
        }
    }

    None
}

/// Which data path a croc transfer uses, read off croc 11.5.0's
/// `Sending (...)` / `Receiving (...)` direction line
/// (`transferDirection()` in upstream `terminal_display.go`):
/// - `Sending (->peer)` / `Receiving (<-peer)` (arrow first): relayed path.
/// - `Sending (local->peer)` / `Receiving (local<-peer)` (two addresses):
///   direct peer link (LAN or Tailcat-direct — the format deliberately does
///   not split those, so neither do we).
/// Anything else (file announcements like `Sending 'f' (1 MB)`, progress,
/// errors) yields `None`: unknown shapes stay silent, never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrocRoute {
    Relay,
    Derp,
    Direct,
}

impl CrocRoute {
    pub fn label(self) -> &'static str {
        match self {
            CrocRoute::Relay => "via relay",
            CrocRoute::Derp => "via DERP relay",
            CrocRoute::Direct => "direct peer link",
        }
    }
}

pub(super) fn parse_croc_route_event(line: &str) -> Option<CrocRoute> {
    match strip_ansi(line).trim().strip_prefix("DATABEAM_ROUTE_V1 ")?.trim() {
        "direct" => Some(CrocRoute::Direct),
        "derp" => Some(CrocRoute::Derp),
        "relay" => Some(CrocRoute::Relay),
        _ => None,
    }
}

pub fn parse_croc_direction(line: &str) -> Option<CrocRoute> {
    let rest = if line.len() >= 9 && line.as_bytes()[..9].eq_ignore_ascii_case(b"sending (") {
        &line[9..]
    } else if line.len() >= 11 && line.as_bytes()[..11].eq_ignore_ascii_case(b"receiving (") {
        &line[11..]
    } else {
        return None;
    };
    let rest = rest.trim_start();
    // Arrow first means the relay shape (`->peer` / `<-peer`).
    if rest.starts_with("->") || rest.starts_with("<-") {
        return Some(CrocRoute::Relay);
    }
    // File announcements (`Sending 'payload.bin' (1.0 MB)`) share the
    // prefix but always quote the name; direction lines never quote.
    if rest.contains('\'') {
        return None;
    }
    // Otherwise a `local->peer` / `local<-peer` pair means a direct link,
    // with a non-empty local endpoint before the arrow.
    let arrow = rest.find("->").or_else(|| rest.find("<-"))?;
    if rest[..arrow].trim().is_empty() {
        return None;
    }
    Some(CrocRoute::Direct)
}

/// Strip ANSI escape sequences from a string without allocating on clean lines.
pub(crate) fn strip_ansi(s: &str) -> std::borrow::Cow<'_, str> {
    if !s
        .as_bytes()
        .iter()
        .any(|&b| b == 0x1b || (b < 0x20 && b != b'\t' && b != b'\n'))
    {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip escape sequence
            if let Some(next) = chars.next() {
                if next == '[' {
                    // CSI sequence: skip until a letter is found
                    for c2 in chars.by_ref() {
                        if c2.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                // else skip just the one char after ESC
            }
        } else if c.is_ascii_control() && c != '\t' && c != '\n' {
            // Skip other control characters
        } else {
            result.push(c);
        }
    }
    std::borrow::Cow::Owned(result)
}

// ── Process Handle ─────────────────────────────────────────────────

#[cfg(test)]
mod offline_lan_tests {
    use super::*;

    #[test]
    fn local_only_croc_send_command_omits_relay_transport_and_password() {
        let opts = CrocSendOptions {
            local_only: true,
            relay_password: Some("secret-pass".into()),
            route_preference: CrocRoutePreference::AlwaysRelay,
            ..Default::default()
        };
        let cmd = croc_send_command("croc", &opts, &[PathBuf::from("a.bin")], Some("alpha-beta-gamma"), Some("relay.example.com:9009"), None);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|a| a == "--local"));
        assert!(!args.iter().any(|a| a == "--relay" || a == "--transport" || a == "--no-local" || a == "--disable-clipboard"));
        let has_pass = cmd.get_envs().any(|(k, v)| k == "CROC_PASS" && v.is_some());
        assert!(!has_pass);
    }
}

