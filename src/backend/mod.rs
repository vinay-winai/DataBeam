use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use rand::seq::IndexedRandom;
use sendme_native::{
    check_and_export_local_in_with_check as native_check_and_export_local_in_with_check,
    cleanup_sendme_receive_artifacts_for_ticket_in as native_cleanup_sendme_receive_artifacts_for_ticket_in,
    download as native_sendme_download, existing_storage_ancestor,
    local_ticket_size_on_disk as native_local_ticket_size_on_disk,
    local_ticket_size_on_disk_in as native_local_ticket_size_on_disk_in,
    preview_collection_diff as native_preview_collection_diff,
    rekey_recv_store as native_rekey_recv_store,
    remove_dir_sync_with_retries,
    start_share as native_sendme_start_share,
    cleanup_sendme_receive_artifacts_for_ticket as native_cleanup_sendme_receive_artifacts_for_ticket,
    AddrInfoOptions as NativeAddrInfoOptions, AppHandle as NativeSendmeAppHandle,
    EventEmitter as NativeSendmeEventEmitter, ReceiveOptions as NativeReceiveOptions,
    SendOptions as NativeSendOptions,
    StorageCheck as NativeStorageCheck, StoragePreflightError as NativeStoragePreflightError,
};
pub(crate) use sendme_native::CollectionDiff as NativeCollectionDiff;
pub(crate) use sendme_native::RelayModeOption as NativeRelayModeOption;
pub use sendme_native::is_direct_lan_ticket as native_is_direct_lan_ticket;
pub use sendme_native::is_local_relay_host as is_local_sendme_relay_host;
pub use sendme_native::ticket_to_hex_hash as native_ticket_to_hex_hash;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

// ── Embedded Binaries ──────────────────────────────────────────────
// Release builds embed the reproducibly built, patched engine. build.rs
// generates its identity and hashes from patches/croc-engine.json.
include!(concat!(env!("OUT_DIR"), "/croc_payload.rs"));
pub const CROC_COMPATIBILITY_PINNED: bool = true;

/// Get the cache directory for extracted binaries
fn bundled_bin_dir() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("databeam").join("bin")
}

fn active_croc_cache_dir_name() -> String {
    format!("croc-{SUPPORTED_CROC_VERSION}-{}", std::env::consts::ARCH)
}

pub(crate) fn isolated_cache_dir() -> Option<PathBuf> {
    let custom = std::env::var_os("DATABEAM_SETTINGS_FILE")?;
    let path = PathBuf::from(custom);
    if path.as_os_str().is_empty() {
        return None;
    }
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::env::current_dir().ok()?,
    };
    Some(dir.join("cache"))
}

fn croc_config_dir() -> PathBuf {
    if let Some(cache) = isolated_cache_dir() {
        return cache.join("croc-config");
    }
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join("databeam").join("croc-config")
}

fn prune_stale_croc_cache(bin_dir: &Path, keep_dir_name: &str) {
    let Ok(entries) = fs::read_dir(bin_dir) else {
        return;
    };
    let legacy_name = managed_binary_name(&Tool::Croc);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == keep_dir_name {
            continue;
        }
        let path = entry.path();
        if name_str.starts_with("croc-") && path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if name_str == legacy_name && path.is_file() {
            let _ = fs::remove_file(&path);
        }
    }
}

pub(crate) fn new_hidden_command(program: impl AsRef<OsStr>) -> Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new(program);
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new(program)
    }
}

fn shared_tokio_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    static RUNTIME: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::OnceLock::new();
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            // Keep blocking threads (e.g. WMI/COM network probes) parked
            // briefly rather than churning OS threads every 10s inside an
            // OpenGL GUI process, but retire them after a minute idle.
            .thread_keep_alive(Duration::from_secs(60))
            .enable_all()
            .build()
            .map_err(|error| format!("Failed to create native sendme runtime: {error}"))
    }) {
        Ok(rt) => Ok(rt),
        Err(err) => Err(err.clone()),
    }
}

const MAX_WORKER_THREADS: usize = 64;
const MIN_WORKER_THREADS: usize = 4;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

struct WorkerPoolState {
    queue: std::collections::VecDeque<Box<dyn FnOnce() + Send + 'static>>,
    sleeping: usize,
    notified: usize,
    total_workers: usize,
}

struct WorkerPool {
    state: std::sync::Mutex<WorkerPoolState>,
    cv: std::sync::Condvar,
}

impl WorkerPool {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            state: std::sync::Mutex::new(WorkerPoolState {
                queue: std::collections::VecDeque::new(),
                sleeping: 0,
                notified: 0,
                total_workers: 0,
            }),
            cv: std::sync::Condvar::new(),
        })
    }

    fn global() -> &'static std::sync::Arc<Self> {
        static POOL: std::sync::OnceLock<std::sync::Arc<WorkerPool>> = std::sync::OnceLock::new();
        POOL.get_or_init(Self::new)
    }

    fn spawn(self: &std::sync::Arc<Self>, task: impl FnOnce() + Send + 'static) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.queue.push_back(Box::new(task));
        // Reserve one sleeping worker per notification so tight bursts spawn additional
        // workers instead of piling multiple tasks behind a single waking thread.
        if guard.sleeping > guard.notified {
            guard.notified += 1;
            self.cv.notify_one();
            return;
        }
        // Cap total threads: bursts beyond the cap stay queued and are picked
        // up by busy workers finishing their current task. 64 covers the
        // widest legitimate burst (one worker per relay in a 64-relay probe)
        // without letting nested spawns ratchet the count without bound.
        if guard.total_workers >= MAX_WORKER_THREADS {
            return;
        }
        guard.total_workers += 1;
        drop(guard);
        let pool_ref = std::sync::Arc::clone(self);
        if thread::Builder::new()
            .name("databeam-worker".to_string())
            .spawn(move || pool_ref.worker_loop())
            .is_err()
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.total_workers = guard.total_workers.saturating_sub(1);
        }
    }

    #[cfg(test)]
    fn total_workers(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).total_workers
    }

    #[cfg(test)]
    fn idle_workers(&self) -> usize {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.sleeping.saturating_sub(guard.notified)
    }

    fn worker_loop(&self) {
        loop {
            let task = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(task) = guard.queue.pop_front() {
                        break task;
                    }
                    guard.sleeping += 1;
                    let (g, timeout) = self
                        .cv
                        .wait_timeout(guard, WORKER_IDLE_TIMEOUT)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = g;
                    guard.sleeping = guard.sleeping.saturating_sub(1);
                    guard.notified = guard.notified.saturating_sub(1);
                    // Retire idle excess so peak concurrency does not leak
                    // parked threads (each holding a stack) for process life.
                    if timeout.timed_out()
                        && guard.queue.is_empty()
                        && guard.total_workers > MIN_WORKER_THREADS
                    {
                        guard.total_workers = guard.total_workers.saturating_sub(1);
                        return;
                    }
                }
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
        }
    }
}

/// Runs a short-lived or blocking task on a persistent, non-exiting worker thread pool.
/// Keeping OS threads alive across tasks avoids per-thread driver/TLS allocations
/// inside Windows OpenGL drivers over long sessions.
pub(crate) fn spawn_worker(task: impl FnOnce() + Send + 'static) {
    WorkerPool::global().spawn(task);
}

pub(crate) const SENDME_METADATA_STATUS: &str = "Sender reached. Reading the file list";
pub(crate) const SLOW_LINK_PROBE_THRESHOLD: Duration = Duration::from_millis(1_000);
pub(crate) const SLOW_LINK_OBSERVATION_TTL: Duration = Duration::from_secs(180);

static SLOW_LINK_EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static LAST_SLOW_LINK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn slow_link_now_ms() -> u64 {
    let start = SLOW_LINK_EPOCH.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

pub(crate) fn record_slow_network_link() {
    LAST_SLOW_LINK_MS.store(slow_link_now_ms(), Ordering::Relaxed);
}

pub(crate) fn clear_slow_network_link() {
    LAST_SLOW_LINK_MS.store(0, Ordering::Relaxed);
}

pub(crate) fn is_slow_network_link_recent_at(
    last_ms: u64,
    now_ms: u64,
    ttl: Duration,
) -> bool {
    if last_ms == 0 || now_ms < last_ms {
        return false;
    }
    let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
    (now_ms - last_ms) < ttl_ms
}

pub(crate) fn is_slow_network_link_recent() -> bool {
    is_slow_network_link_recent_at(
        LAST_SLOW_LINK_MS.load(Ordering::Relaxed),
        slow_link_now_ms(),
        SLOW_LINK_OBSERVATION_TTL,
    )
}


mod croc;
mod relays;
mod sendme;
mod tools;
#[cfg(test)]
mod tests;

use self::croc::*;
use self::relays::*;
#[cfg(test)]
use self::sendme::*;
use self::tools::*;
pub(crate) use self::croc::{
    contains_ascii_case_insensitive, croc_line_means_peer_joined, is_sas_failure_line,
    normalize_sas_resume_token, starts_with_ascii_case_insensitive, strip_ansi, CrocOfferGate,
};
#[cfg(test)]
pub(crate) use self::croc::next_distinct_relay_candidate;
pub use self::sendme::sendme_receive_with_relay_mode;
pub(crate) use self::relays::{
    fastest_browser_croc_code, has_easy_sendme_wire_suffix, is_generated_random_code,
    random_croc_code,
};
pub(crate) use self::sendme::{available_disk_space, evaluate_sendme_storage, spawn_sendme_sender};
pub(crate) use sendme_native::same_storage_volume;
pub use self::croc::parse_croc_direction;
pub use self::croc::CrocRoute;
pub(crate) use self::relays::resolve_sendme_relay_mode;
pub use self::relays::{
    check_custom_croc_relay, check_custom_sendme_relay, check_public_croc_relays,
    check_public_sendme_relay, parse_custom_iroh_relay_url,
    verify_custom_croc_relay_password, PublicRelayStatus,
};
#[cfg(test)]
pub use self::relays::public_croc_relays;
pub use self::sendme::{
    cleanup_sendme_receive_artifacts_for_ticket, format_size_unit,
    get_sendme_blob_directory_size, sendme_check_local, sendme_receive,
};
pub(crate) use self::sendme::{delete_verified_sendme_store, preview_sendme_diff, rekey_sendme_store};
pub use self::tools::{
    croc_update_apply, croc_update_check, croc_version_string, detect_all_tools,
    detect_tool_paths, init_bundled_binaries_fast, install_managed_binary,
    is_managed_croc_binary, redetect_croc_status, refresh_managed_croc_to_latest,
    resolve_tool_path, CrocUpdateApplyOutcome, CrocUpdateCheck, Tool, ToolStatus,
};
#[cfg(test)]
pub use self::tools::{parse_croc_update_apply_output, parse_croc_update_check_output};
pub use self::croc::{
    croc_alternate_relay_wait, croc_receive_ticket, croc_receive_working, croc_send,
};
#[cfg(test)]
pub use self::croc::croc_receive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrocPartialDecision {
    ContinuePrevious,
    StartNew,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrocOfferAction {
    Ready,
    Switch(PathBuf),
    AbortSilent,
}

#[derive(Debug, Clone)]
pub enum TransferMsg {
    SendmeReceiveVerified,
    SendmeTicketStatus(&'static str),
    PreparationProgress(PreparationProgress),
    CrocRate(f64),
    CrocProgress(CrocProgress),
    CrocVerifying,
    CrocSasPrompt {
        words: [String; 2],
        session: String,
        responder: Arc<std::sync::Mutex<Option<mpsc::Sender<bool>>>>,
        is_probe: bool,
    },
    /// Withdraws an abandoned SAS prompt matching `session` (e.g. when a
    /// fallback probe loses a race to the main transfer).
    CrocSasWithdraw {
        session: String,
    },
    CrocSasResumeToken(String),
    CrocPartialPrompt {
        summary: String,
        total_bytes: u64,
        saved_bytes: u64,
        ready_to_save: bool,
        created_at_epoch_secs: u64,
        responder: Arc<std::sync::Mutex<Option<mpsc::Sender<CrocPartialDecision>>>>,
    },
    SendmeSenderProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    SendmeReceiveProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    Output(String),
    ReceivedText(String),
    CrocRelayStatus { message: String, replacement: Option<String>, suggest_sendme: bool },
    Progress(f32),
    Code(String),
    Completed,
    ReceiveOutput { path: PathBuf, wrapped: bool },
    Error(String),
    SendmeRecommendCroc(String),
    SendmeSenderUnavailable(String),
    Started,
    PeerDisconnected,
    ReceiverDisconnected,
    WaitingForReceiver,
    SenderTransferActivity,
    ActiveTransfers(usize),
    SendmeRoute(Option<SendmeRoute>),
    CrocRoute(Option<CrocRoute>),
    /// Croc joined the room on an external relay (control connection ready).
    /// Carries the relay endpoint this attempt is using (custom override,
    /// rotation candidate, or the code-derived public relay) plus whether
    /// this attempt was configured with an explicit relay (attempt-local,
    /// immune to later Settings changes).
    CrocRelayJoined(String, bool),
    /// Sequential fallback probe found an EasySendMe ticket under `<code>-esm`.
    EasySendMeFallback {
        esm_code: String,
        ticket: String,
        peer_vpn: bool,
    },
    PeerVpn(bool),
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PreparationProgress {
    pub done: u64,
    pub total: u64,
    pub speed_bps: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct CrocProgress {
    pub done: u64,
    pub total: u64,
    pub speed_bps: f64,
    pub files_done: u64,
    pub files_total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendmeRoute {
    Direct,
    Relay,
    DirectAndRelay,
}

impl SendmeRoute {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Relay => "Relay",
            Self::DirectAndRelay => "Direct + Relay",
        }
    }
}

// ── Transfer Options ───────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrocRoutePreference {
    #[default]
    Auto,
    PreferDirect,
    PreferRelayKeepLan,
    #[serde(alias = "prefer_relay")]
    AlwaysRelay,
}

impl CrocRoutePreference {
    pub const ALL: [Self; 4] = [
        Self::Auto,
        Self::PreferDirect,
        Self::PreferRelayKeepLan,
        Self::AlwaysRelay,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::PreferDirect => "Prefer Direct",
            Self::PreferRelayKeepLan => "Prefer Relay (keep LAN)",
            Self::AlwaysRelay => "Always Relay",
        }
    }

    pub const fn file_arguments(self) -> &'static [&'static str] {
        match self {
            Self::Auto => &[],
            Self::PreferDirect => &["--transport", "auto", "--prefer-direct"],
            Self::PreferRelayKeepLan => &["--transport", "relay"],
            Self::AlwaysRelay => &["--transport", "relay", "--no-local"],
        }
    }
}

#[derive(Clone)]
pub struct CrocNetworkWatch {
    pub epoch: Arc<AtomicU64>,
    pub probe: Option<Arc<dyn Fn() + Send + Sync>>,
    pub fast_fail_on_network_change: bool,
}

impl std::fmt::Debug for CrocNetworkWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrocNetworkWatch")
            .field("epoch", &self.epoch.load(Ordering::Relaxed))
            .field("has_probe", &self.probe.is_some())
            .field("fast_fail_on_network_change", &self.fast_fail_on_network_change)
            .finish()
    }
}

pub const CROC_NETWORK_CHANGE_STALL_TIMEOUT: Duration = Duration::from_secs(5);

pub fn croc_network_change_message(is_send: bool) -> &'static str {
    if is_send {
        "Network or VPN changed mid-transfer — the live Croc connection was interrupted. Click Retry (or New) to start a fresh transfer."
    } else {
        "Network or VPN changed mid-transfer — the live Croc connection was interrupted. Saved partial data (if any) is kept in Transfer history to Resume, or start a new transfer."
    }
}

#[derive(Debug, Clone, Default)]
pub struct CrocSendOptions {
    pub paths: Vec<PathBuf>,
    pub custom_code: Option<String>,
    pub text_mode: bool,
    pub text_value: Option<String>,
    pub route_preference: CrocRoutePreference,
    pub confirm_sas: bool,
    pub sas_resume_token: Option<String>,
    pub local_vpn: bool,
    pub allow_peer_vpn_wait: bool,
    pub disable_clipboard: bool,
    pub relay_password: Option<String>,
    pub easy_sendme: bool,
    pub skip_duplicates: bool,
    pub relay: Option<String>,
    pub browser_send: bool,
    pub local_only: bool,
    pub reconnect_timeout: Option<Duration>,
    pub network_watch: Option<CrocNetworkWatch>,
}

#[derive(Debug, Clone, Default)]
pub struct CrocReceiveOptions {
    pub code: String,
    pub output_dir: Option<PathBuf>,
    pub confirm_sas: bool,
    pub sas_resume_token: Option<String>,
    pub local_vpn: bool,
    pub allow_peer_vpn_wait: bool,
    pub allow_esm_probe: bool,
    pub relay_password: Option<String>,
    pub easy_sendme: bool,
    pub relay: Option<String>,
    pub no_local: bool,
    pub local_only: bool,
    pub pake_mode: Option<String>,
    pub alternate_relay_wait: Option<Duration>,
    pub reconnect_timeout: Option<Duration>,
    pub network_watch: Option<CrocNetworkWatch>,
}

pub struct CrocManagedReceive {
    pub offer: PathBuf,
    pub replacement_code: bool,
    pub review_changes: bool,
    pub offer_gate: CrocOfferGate,
}

#[derive(Debug, Clone, Default)]
pub struct SendmeSendOptions {
    pub paths: Vec<PathBuf>,
    pub one_shot: bool,
    pub blob_dir: Option<PathBuf>,
    pub local_vpn: bool,
    pub local_vpn_flag: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone, Default)]
pub struct SendmeReceiveOptions {
    pub ticket: String,
    pub output_dir: Option<PathBuf>,
    pub blob_dir: Option<PathBuf>,
    pub overwrite: bool,
    pub verification_deadline: Option<Instant>,
    pub local_vpn: bool,
}

pub struct ProcessHandle {
    pub cancel: Arc<AtomicBool>,
    pub child_pid: Arc<std::sync::Mutex<Option<u32>>>,
    pub(crate) receive_shutdown: Option<mpsc::Receiver<()>>,
}

impl ProcessHandle {
    pub fn cancel_on_exit(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Terminate synchronously on exit so Windows cannot abort a detached
        // `databeam-kill-pid` worker when the main thread returns.
        if let Ok(guard) = self.child_pid.lock() {
            if let Some(pid) = *guard {
                kill_pid(pid);
            }
        }
        if let Some(shutdown) = &self.receive_shutdown {
            let _ = shutdown.recv_timeout(Duration::from_secs(3));
        }
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Hold the PID mutex while signaling so the child owner cannot reap/untrack
        // and allow Windows to reuse the PID before `taskkill` completes.
        #[cfg(windows)]
        {
            let child_pid = self.child_pid.clone();
            if std::thread::Builder::new()
                .name("databeam-kill-pid".to_string())
                .spawn(move || {
                    if let Ok(guard) = child_pid.lock() {
                        if let Some(pid) = *guard {
                            kill_pid(pid);
                        }
                    }
                })
                .is_err()
            {
                if let Ok(guard) = self.child_pid.lock() {
                    if let Some(pid) = *guard {
                        kill_pid(pid);
                    }
                }
            }
        }
        #[cfg(not(windows))]
        if let Ok(guard) = self.child_pid.lock() {
            if let Some(pid) = *guard {
                kill_pid(pid);
            }
        }
    }
}

#[cfg(test)]
pub(crate) struct CancelOnDrop(pub(crate) ProcessHandle);

#[cfg(test)]
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.request_cancel();
    }
}

/// Kill one process id best-effort (shared by cancel and instant-quit).
/// On Unix, only send SIGTERM here; callers holding the owning `Child` handle
/// escalate to `child.kill()` after 1 s so a reaped PID can never be reused
/// and SIGKILLed from a detached thread.
pub(super) fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
    }
    #[cfg(not(unix))]
    {
        let mut cmd = new_hidden_command("taskkill");

        let _ = cmd.args(["/PID", &pid.to_string(), "/F", "/T"]).output();
    }
}

/// Immediate force-kill for the instant-quit path, where the process is
/// about to exit and no escalation thread would get to run.
#[cfg(not(test))]
pub(super) fn kill_pid_force(pid: u32) {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        kill_pid(pid);
    }
}

// ── Managed child-process registry ───────────────────────────────
// Long-lived croc children tracked here so tray instant-quit can kill them
// without app state (`process::exit` skips `Drop`, which is what normally
// cancels them). PIDs are removed when the child is reaped.
pub(super) static MANAGED_CHILD_PIDS: std::sync::LazyLock<std::sync::Mutex<HashSet<u32>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

pub(crate) fn track_child_pid(pid: u32) {
    if let Ok(mut set) = MANAGED_CHILD_PIDS.lock() {
        set.insert(pid);
    }
}

pub(crate) fn untrack_child_pid(pid: u32) {
    if let Ok(mut set) = MANAGED_CHILD_PIDS.lock() {
        set.remove(&pid);
    }
}

/// Best-effort kill of every tracked child (tray instant-quit path).
#[cfg(not(test))]
pub(crate) fn kill_all_tracked_children() {
    let pids: Vec<u32> = MANAGED_CHILD_PIDS
        .lock()
        .map(|mut set| set.drain().collect())
        .unwrap_or_default();
    for pid in pids {
        kill_pid_force(pid);
    }
}

/// Under parallel `cargo test`, draining the process-global PID registry from
/// `TrayAction::Quit` kills unrelated sibling tests' child processes (which
/// made `receive_rotates_on_candidate_zero_connect_error_without_sticky_override`
/// fail on Windows with `exit code: 1`).
#[cfg(test)]
pub(crate) fn kill_all_tracked_children() {}

/// Bind a spawned child to a process-lifetime Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so Windows kills orphaned children even
/// on crashes, Ctrl+C, or Task Manager termination.
#[cfg(windows)]
pub(super) fn assign_child_to_kill_job(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 {
            CloseHandle(handle);
            return 0;
        }
        handle as usize
    });
    if job != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE);
        }
    }
}

#[cfg(not(windows))]
pub(super) fn assign_child_to_kill_job(_child: &std::process::Child) {}

/// Ask Linux to deliver SIGTERM to a spawned child if its spawning parent
/// process/thread dies abruptly (e.g. SIGKILL, crash, or terminal close).
#[cfg(target_os = "linux")]
pub(super) fn configure_child_death_signal(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent_pid = unsafe { libc::getpid() };
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                libc::_exit(1);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn configure_child_death_signal(_cmd: &mut Command) {}

