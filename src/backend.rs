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
    remove_dir_sync_with_retries, same_storage_volume,
    start_share as native_sendme_start_share,
    cleanup_sendme_receive_artifacts_for_ticket as native_cleanup_sendme_receive_artifacts_for_ticket,
    AddrInfoOptions as NativeAddrInfoOptions, AppHandle as NativeSendmeAppHandle,
    EventEmitter as NativeSendmeEventEmitter, ReceiveOptions as NativeReceiveOptions,
    RelayModeOption as NativeRelayModeOption, SendOptions as NativeSendOptions,
    StorageCheck as NativeStorageCheck, StoragePreflightError as NativeStoragePreflightError,
};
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

fn croc_config_dir() -> PathBuf {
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

pub(crate) struct WorkerJoinHandle<T> {
    rx: mpsc::Receiver<std::thread::Result<T>>,
}

impl<T> WorkerJoinHandle<T> {
    pub(crate) fn join(self) -> std::thread::Result<T> {
        self.rx
            .recv()
            .unwrap_or_else(|_| Err(Box::new("worker channel disconnected")))
    }
}

/// Runs a closure on the persistent worker pool and returns a joinable handle.
pub(crate) fn spawn_worker_join<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> WorkerJoinHandle<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    spawn_worker(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
        let _ = tx.send(outcome);
    });
    WorkerJoinHandle { rx }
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

fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn restore_bundled_croc_to(output: &Path, gzip: &[u8], expected_sha256: &str) -> Result<PathBuf, String> {
    if gzip.is_empty() {
        return Err("This development build has no patched Croc payload. Run scripts/prepare_croc.py and rebuild DataBeam.".to_string());
    }
    if file_sha256(output).ok().is_some_and(|digest| digest == expected_sha256) {
        set_executable_permissions(output);
        return Ok(output.to_path_buf());
    }
    let parent = output.parent().ok_or("Croc cache path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| format!("Create Croc cache: {e}"))?;
    let mut staged = tempfile::Builder::new().prefix("croc-bundle-")
        .suffix(if cfg!(windows) { ".exe" } else { "" }).tempfile_in(parent)
        .map_err(|e| format!("Stage bundled Croc: {e}"))?;
    let mut bytes = Vec::new();
    GzDecoder::new(gzip).read_to_end(&mut bytes).map_err(|e| format!("Decode bundled Croc: {e}"))?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if digest != expected_sha256 {
        return Err("Bundled Croc SHA-256 mismatch".to_string());
    }
    staged.write_all(&bytes).map_err(|e| format!("Write bundled Croc: {e}"))?;
    set_executable_permissions(staged.path());
    staged.persist(output).map_err(|e| format!("Restore bundled Croc: {}", e.error))?;
    Ok(output.to_path_buf())
}

fn restore_bundled_croc() -> Result<PathBuf, String> {
    let path = restore_bundled_croc_to(&managed_binary_path(&Tool::Croc), CROC_GZ, CROC_BINARY_SHA256)?;
    prune_stale_croc_cache(&bundled_bin_dir(), &active_croc_cache_dir_name());
    Ok(path)
}

// ── Tool Detection ─────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Tool {
    Croc,
    Sendme,
}

impl Tool {
    pub fn name(&self) -> &str {
        match self {
            Tool::Croc => "croc",
            Tool::Sendme => "sendme",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolStatus {
    pub tool: Tool,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
    digest: Option<String>,
}

fn verify_asset_digest(bytes: &[u8], digest: Option<&str>) -> Result<(), String> {
    let Some(expected) = digest.and_then(|d| d.strip_prefix("sha256:")) else {
        return Ok(());
    };
    let actual: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err("download checksum mismatch".to_string())
    }
}

/// Hard caps for managed-binary downloads/extractions (B4): real croc/sendme
/// assets are ~10-25 MB; 256 MiB leaves generous headroom while bounding
/// memory/disk exposure from a hostile or compromised asset.
const MAX_MANAGED_ASSET_BYTES: u64 = 256 << 20;

fn sendme_cargo_value(section: &str, target_key: &str) -> Option<&'static str> {
    let mut in_section = false;
    for line in include_str!("../third_party/sendme/Cargo.toml").lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == section;
            continue;
        }
        if !in_section || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != target_key {
            continue;
        }
        let version = value.trim().trim_matches('"');
        if !version.is_empty() {
            return Some(version);
        }
    }
    None
}

fn native_sendme_version() -> Option<&'static str> {
    sendme_cargo_value("[package]", "version")
}

fn native_iroh_version() -> &'static str {
    sendme_cargo_value("[dependencies]", "iroh").unwrap_or("1.6.0")
}

fn detect_native_sendme() -> ToolStatus {
    let iroh = native_iroh_version();
    let version = native_sendme_version()
        .map(|version| format!("iroh {iroh} (sendme {version})"))
        .or_else(|| Some(format!("iroh {iroh} (native)")));

    ToolStatus {
        tool: Tool::Sendme,
        available: true,
        path: None,
        version,
    }
}

fn managed_binary_name(tool: &Tool) -> String {
    if cfg!(windows) {
        format!("{}.exe", tool.name())
    } else {
        tool.name().to_string()
    }
}

fn managed_binary_path(tool: &Tool) -> PathBuf {
    let base = if matches!(tool, Tool::Croc) {
        bundled_bin_dir().join(active_croc_cache_dir_name())
    } else {
        bundled_bin_dir()
    };
    base.join(managed_binary_name(tool))
}

/// True when `path` is our own managed croc binary (not a system install).
/// Legacy migration must only ever replace the managed copy — re-downloading
/// every 6h because a *system* croc predates `update` would be pure waste.
pub fn is_managed_croc_binary(path: &str) -> bool {
    managed_binary_path(&Tool::Croc).to_string_lossy() == path
}

fn set_executable_permissions(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(_path, fs::Permissions::from_mode(0o755));
    }
}

fn github_repo(tool: &Tool) -> &'static str {
    match tool {
        Tool::Croc => "schollz/croc",
        Tool::Sendme => "n0-computer/sendme",
    }
}

fn fetch_release(tool: &Tool) -> Result<GitHubRelease, String> {
    let release = if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        format!("tags/{SUPPORTED_CROC_VERSION}")
    } else {
        "latest".to_string()
    };
    let url = format!(
        "https://api.github.com/repos/{}/releases/{release}", github_repo(tool)
    );
    let json = download_bytes(&url)?;
    serde_json::from_slice::<GitHubRelease>(&json)
        .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))
}

fn find_asset_by_markers<'a>(
    release: &'a GitHubRelease,
    prefix: &str,
    markers: &[&str],
) -> Option<&'a GitHubAsset> {
    for marker in markers {
        if let Some(asset) = release.assets.iter().find(|asset| {
            asset.name.starts_with(prefix)
                && asset.name.contains(marker)
                && (asset.name.ends_with(".tar.gz") || asset.name.ends_with(".zip"))
        }) {
            return Some(asset);
        }
    }
    None
}

fn sendme_asset_markers() -> Option<&'static [&'static str]> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(&["-darwin-aarch64"]),
        ("macos", "x86_64") => Some(&["-darwin-x86_64"]),
        ("linux", "aarch64") => Some(&["-linux-aarch64"]),
        ("linux", "x86_64") => Some(&["-linux-x86_64"]),
        ("windows", "x86_64") => Some(&["-windows-x86_64"]),
        // Sendme currently ships Windows x86_64 only. On ARM64 Windows, prefer native if it
        // appears in a future release and otherwise fall back to x86_64.
        ("windows", "aarch64") => Some(&["-windows-aarch64", "-windows-x86_64"]),
        _ => None,
    }
}

fn croc_asset_markers() -> Option<&'static [&'static str]> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(&["macOS-ARM64", "macOS-64bit"]),
        ("macos", "x86_64") => Some(&["macOS-64bit"]),
        ("linux", "aarch64") => Some(&["Linux-ARM64"]),
        ("linux", "x86_64") => Some(&["Linux-64bit"]),
        ("linux", "arm") => Some(&["Linux-ARM"]),
        ("windows", "aarch64") => Some(&["Windows-ARM64", "Windows-64bit"]),
        ("windows", "x86_64") => Some(&["Windows-64bit"]),
        ("windows", "arm") => Some(&["Windows-ARM", "Windows-64bit"]),
        _ => None,
    }
}

fn find_release_asset<'a>(tool: &Tool, release: &'a GitHubRelease) -> Option<&'a GitHubAsset> {
    match tool {
        Tool::Sendme => find_asset_by_markers(release, "sendme-", sendme_asset_markers()?),
        Tool::Croc => find_asset_by_markers(release, "croc_", croc_asset_markers()?),
    }
}

#[cfg(not(target_os = "windows"))]
fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let output = new_hidden_command("curl")
        .args(["-fsSL", "--connect-timeout", "20", "--max-time", "180", "--max-filesize", &MAX_MANAGED_ASSET_BYTES.to_string(), "-A", "databeam", url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to execute curl: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "curl download failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    Ok(output.stdout)
}

#[cfg(target_os = "windows")]
fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    fn escape_ps_single_quote(value: &str) -> String {
        value.replace('\'', "''")
    }

    let tmp =
        tempfile::NamedTempFile::new().map_err(|e| format!("Failed to allocate temp file: {e}"))?;
    let tmp_path = tmp.into_temp_path(); // Close file handle, keep temp path
    let tmp_path_str = tmp_path.to_string_lossy().to_string();

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -UseBasicParsing -TimeoutSec 180 -Headers @{{'User-Agent'='Mozilla/5.0 (Windows NT 10.0; Win64; x64) DataBeam/{}'; 'Accept'='application/vnd.github+json, application/octet-stream'}} -Uri '{}' -OutFile '{}'",
        env!("CARGO_PKG_VERSION"),
        escape_ps_single_quote(url),
        escape_ps_single_quote(&tmp_path_str)
    );

    let output = new_hidden_command("powershell")
        .args(["-NoProfile", "-Command", &script])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to execute PowerShell download: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "PowerShell download failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let downloaded_len = fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
    if downloaded_len > MAX_MANAGED_ASSET_BYTES {
        return Err(format!("Downloaded asset exceeds size limit: {downloaded_len} bytes"));
    }
    fs::read(&tmp_path).map_err(|e| format!("Failed to read downloaded file: {e}"))
}

fn copy_capped(reader: &mut impl Read, out: &mut fs::File) -> Result<(), String> {
    use std::io::Write;
    let mut remaining = MAX_MANAGED_ASSET_BYTES;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let to_read = buf.len().min((remaining + 1) as usize);
        let read = reader.read(&mut buf[..to_read]).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(());
        }
        if (read as u64) > remaining {
            return Err("Extracted binary exceeds size limit".to_string());
        }
        remaining -= read as u64;
        out.write_all(&buf[..read]).map_err(|e| e.to_string())?;
    }
}

fn extract_binary_from_tar_gz(
    archive_bytes: &[u8],
    expected_name: &str,
    output_path: &Path,
) -> Result<(), String> {
    let cursor = Cursor::new(archive_bytes);
    let decoder = GzDecoder::new(cursor);
    let mut archive = tar::Archive::new(decoder);

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let entry_name = entry
            .path()
            .map_err(|e| e.to_string())?
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if entry_name.eq_ignore_ascii_case(expected_name) {
            let mut out = fs::File::create(output_path).map_err(|e| e.to_string())?;
            copy_capped(&mut entry, &mut out)?;
            set_executable_permissions(output_path);
            return Ok(());
        }
    }

    Err(format!(
        "Archive did not contain expected binary '{}'",
        expected_name
    ))
}

fn extract_binary_from_zip(
    archive_bytes: &[u8],
    expected_name: &str,
    output_path: &Path,
) -> Result<(), String> {
    let cursor = Cursor::new(archive_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|e| e.to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.name().ends_with('/') {
            continue;
        }
        let entry_name = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if entry_name.eq_ignore_ascii_case(expected_name) {
            let mut out = fs::File::create(output_path).map_err(|e| e.to_string())?;
            copy_capped(&mut entry, &mut out)?;
            set_executable_permissions(output_path);
            return Ok(());
        }
    }

    Err(format!(
        "Archive did not contain expected binary '{}'",
        expected_name
    ))
}

/// Non-empty cached managed binary, if present. Never touches the network.
/// This path never launches subprocesses; version/quarantine work runs later.
fn cached_managed_binary(tool: &Tool) -> Option<PathBuf> {
    let path = managed_binary_path(tool);
    if path.exists() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
        Some(path)
    } else {
        None
    }
}

/// macOS tags files downloaded by an app with com.apple.quarantine; the
/// first exec then stalls in Gatekeeper verification (on the calling
/// thread). Managed binaries are built from verified upstream source, so
/// clearing the flag best-effort is safe.
#[cfg(target_os = "macos")]
fn strip_quarantine(path: &Path) {
    let _ = std::process::Command::new("xattr")
        .args(["-d", "com.apple.quarantine"])
        .arg(path)
        .output();
}

pub fn install_managed_binary(tool: &Tool) -> Option<PathBuf> {
    if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        return restore_bundled_croc().map_err(|e| eprintln!("Croc install failed: {e}")).ok();
    }
    if let Some(cached) = cached_managed_binary(tool) {
        return Some(cached);
    }
    download_managed_binary(tool).map_err(|e| {
        eprintln!("{} install failed: {e}", tool.name());
    }).ok()
}

fn download_managed_binary(tool: &Tool) -> Result<PathBuf, String> {
    if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        return restore_bundled_croc();
    }
    let output_path = managed_binary_path(tool);
    fs::create_dir_all(output_path.parent().ok_or("Binary path has no parent")?)
        .map_err(|e| format!("Create binary cache: {e}"))?;
    let release = fetch_release(tool)?;
    let asset = find_release_asset(tool, &release).ok_or_else(|| format!(
        "{} has no release asset for {}-{} in {}",
        tool.name(), std::env::consts::OS, std::env::consts::ARCH, release.tag_name
    ))?;
    if asset.size.is_some_and(|size| size > MAX_MANAGED_ASSET_BYTES) {
        return Err(format!("{} asset exceeds size limit: {} bytes", tool.name(), asset.size.unwrap()));
    }
    let bytes = download_bytes(&asset.browser_download_url)?;
    if bytes.len() as u64 > MAX_MANAGED_ASSET_BYTES {
        return Err(format!("{} download exceeds size limit", tool.name()));
    }
    if let Some(size) = asset.size {
        if bytes.len() as u64 != size {
            return Err(format!("{} download size mismatch: expected {size} bytes, got {}", tool.name(), bytes.len()));
        }
    }
    // Verify the GitHub-published SHA-256 digest (when the API provides one)
    // BEFORE extraction or any execution of the staged binary (B4).
    verify_asset_digest(&bytes, asset.digest.as_deref())
        .map_err(|error| format!("{} {error}", tool.name()))?;
    stage_managed_binary(tool, &asset.name, &bytes, &release.tag_name, &output_path)?;
    Ok(output_path)
}

/// Stage beside the destination so replacement is atomic and a failed
/// download, extraction or version probe leaves the working copy intact.
fn stage_managed_binary(
    tool: &Tool, asset_name: &str, bytes: &[u8], release_tag: &str, output_path: &Path,
) -> Result<(), String> {
    let parent = output_path.parent().ok_or("Binary path has no parent")?;
    let staged = tempfile::Builder::new().prefix("croc-stage-")
        .suffix(if cfg!(windows) { ".exe" } else { "" }).tempfile_in(parent)
        .map_err(|e| format!("Stage binary: {e}"))?.into_temp_path();
    if asset_name.ends_with(".tar.gz") {
        extract_binary_from_tar_gz(bytes, &managed_binary_name(tool), &staged)?;
    } else if asset_name.ends_with(".zip") {
        extract_binary_from_zip(bytes, &managed_binary_name(tool), &staged)?;
    } else {
        return Err(format!("Unsupported archive format: {asset_name}"));
    }
    if fs::metadata(&staged).map_err(|e| e.to_string())?.len() == 0 {
        return Err("Downloaded binary is empty".to_string());
    }
    set_executable_permissions(&staged);
    #[cfg(target_os = "macos")]
    strip_quarantine(&staged);
    if matches!(tool, Tool::Croc) {
        let reported = croc_version_string(&staged.to_string_lossy())
            .ok_or("Downloaded croc could not report its version")?;
        verify_croc_version(&reported, release_tag)?;
    }
    staged.persist(output_path).map_err(|e| format!("Replace cached binary: {}", e.error))?;
    Ok(())
}

// ── Croc Self-Update (`croc update`) ─────────────────────────────────
// Managed croc is compatibility-pinned. The self-update machinery remains
// available for a future verified release, but cannot replace the pin:
//
//   1. `croc update --check`  → detect whether an update is available.
//   2. `croc update --yes`    → apply it non-interactively.
//
// Restoring a managed copy extracts the bundled patch while pinned.

/// Result of `croc update --check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrocUpdateCheck {
    Pinned { version: String },
    UpToDate {
        version: String,
        raw: String,
    },
    Available {
        current: String,
        latest: String,
        raw: String,
    },
    /// Binary is package-managed / non-writable: croc prints upgrade guidance
    /// instead of self-updating. Never attempt to overwrite it.
    NotWritable {
        raw: String,
    },
    /// Binary predates the `update` subcommand (or otherwise doesn't support
    /// it). Caller should migrate via managed re-download instead.
    Unsupported {
        raw: String,
    },
    Unknown {
        raw: String,
    },
}

/// Outcome of `croc update --yes` (or interactive `croc update` + `y`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrocUpdateApplyOutcome {
    pub updated: bool,
    pub already_up_to_date: bool,
    pub not_writable: bool,
    /// croc refused to self-update for environment reasons (verified live:
    /// Windows always refuses with "cannot safely replace the running
    /// executable in place"; Unix refuses unless the binary carries the
    /// official-installer registration). Caller should fall back to a
    /// managed re-download (managed copy only) instead of retrying.
    pub needs_redownload: bool,
    pub new_version: Option<String>,
    pub raw: String,
}

/// Extract `(current, latest)` from an availability line.
/// Expected: "croc v11.5.0 is available (current: v11.2.5)."
/// Operates on the lowercased line throughout so non-ASCII input can never
/// misalign byte indices (version tokens are ASCII by construction).
fn extract_croc_versions_from_available_line(lower: &str) -> Option<(String, String)> {
    let avail_idx = lower.find("is available")?;
    let current_idx = lower.find("(current:")?;
    let before = lower[..avail_idx].trim();
    let latest = before
        .split_whitespace()
        .last()?
        .trim()
        .trim_matches(['.', ',', ';', ')', '('])
        .to_string();
    let after = &lower[current_idx + "(current:".len()..];
    let current = after
        .split_whitespace()
        .next()?
        .trim()
        .trim_matches(['.', ',', ';', ')', '(', ':'])
        .to_string();
    if latest.is_empty() || current.is_empty() {
        return None;
    }
    Some((current, latest))
}

fn contains_package_manager_guidance(lower: &str) -> bool {
    lower.contains("upgrade with")
        || lower.contains("package-manager")
        || lower.contains("package manager")
        || lower.contains("will not be overwritten")
        || lower.contains("not be overwritten")
        || lower.contains("use your package manager")
        || lower.contains("install a stable croc release")
        || lower.contains("cannot update development build")
}

fn looks_like_legacy_receive_prompt(output: &str) -> bool {
    let lower = output.to_lowercase();
    lower.contains("enter receive code") || lower.contains("could not read receive code")
}

/// True when croc declined to self-update for environment reasons rather
/// than failing. Verified against 11.5.x source (`registeredWritableTarget`)
/// and live on Windows: unconditional refusal there, registration/writability
/// probes elsewhere. None of these are fixed by retrying or piping `y`.
fn is_self_update_refusal(lower: &str) -> bool {
    lower.contains("cannot safely replace the running executable")
        || lower.contains("not registered as an official standalone install")
        || lower.contains("registration does not match the running executable")
        || lower.contains("not a replaceable regular file")
        || lower.contains("not writable without privilege escalation")
        || lower.contains("directory is not writable without privilege escalation")
}

/// Pure parser for `croc update --check` output. Unit-tested below.
pub fn parse_croc_update_check_output(output: &str) -> CrocUpdateCheck {
    let raw = output.to_string();
    let lower = output.to_lowercase();
    if looks_like_legacy_receive_prompt(output)
        || lower.contains("unknown command")
        || (lower.contains("incorrect usage") && lower.contains("update"))
    {
        return CrocUpdateCheck::Unsupported { raw };
    }
    if lower.contains("is up to date") {
        let version = lower
            .split_whitespace()
            .find(|t| {
                let c = t.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != 'v');
                (c.starts_with('v') || c.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
                    && c.contains('.')
            })
            .unwrap_or("")
            .trim()
            .trim_matches(['.', ',', ';', ')', '('])
            .to_string();
        return CrocUpdateCheck::UpToDate { version, raw };
    }
    if lower.contains("is available") {
        if contains_package_manager_guidance(&lower) {
            return CrocUpdateCheck::NotWritable { raw };
        }
        if let Some((current, latest)) = extract_croc_versions_from_available_line(&lower) {
            return CrocUpdateCheck::Available {
                current,
                latest,
                raw,
            };
        }
        return CrocUpdateCheck::Unknown { raw };
    }
    if contains_package_manager_guidance(&lower) {
        return CrocUpdateCheck::NotWritable { raw };
    }
    CrocUpdateCheck::Unknown { raw }
}

/// Pure parser for `croc update` apply output. Unit-tested below.
pub fn parse_croc_update_apply_output(output: &str) -> CrocUpdateApplyOutcome {
    let lower = output.to_lowercase();
    if looks_like_legacy_receive_prompt(output) {
        return CrocUpdateApplyOutcome {
            updated: false,
            already_up_to_date: false,
            not_writable: false,
            needs_redownload: false,
            new_version: None,
            raw: output.to_string(),
        };
    }
    let already_up_to_date = lower.contains("is up to date");
    let needs_redownload = !already_up_to_date && is_self_update_refusal(&lower);
    // A refused standalone update also prints "Upgrade with ..." guidance.
    // Keep the refusal distinct so our managed copy reaches the fallback.
    let not_writable = !needs_redownload && contains_package_manager_guidance(&lower);
    let mut updated = lower.contains("updated croc from");
    let mut new_version: Option<String> = None;
    // "Updated croc from v11.2.5 to v11.5.0."
    if let Some(idx) = lower.find("updated croc from") {
        let tail = &lower[idx + "updated croc from".len()..];
        let parts: Vec<&str> = tail.split_whitespace().collect();
        if parts.len() >= 3 {
            let to = parts[2].trim().trim_matches(['.', ',', ';', ')', '(']).to_string();
            if !to.is_empty() {
                new_version = Some(to);
            }
        }
    }
    if already_up_to_date || not_writable || needs_redownload {
        updated = false;
    }
    CrocUpdateApplyOutcome {
        updated,
        already_up_to_date,
        not_writable,
        needs_redownload,
        new_version,
        raw: output.to_string(),
    }
}

fn run_croc_command(binary: &str, args: &[&str], stdin_input: Option<&[u8]>) -> Result<String, String> {
    use std::io::{Read, Write};
    let mut cmd = new_hidden_command(binary);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin_input.is_some() { Stdio::piped() } else { Stdio::null() });
    let config_dir = croc_config_dir();
    let _ = fs::create_dir_all(&config_dir);
    cmd.env("CROC_CONFIG_DIR", config_dir);
    cmd.current_dir(std::env::temp_dir());
    let mut child = cmd.spawn().map_err(|e| format!("Failed to start croc: {e}"))?;
    if let Some(input) = stdin_input {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out_reader = spawn_worker_join(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_reader = spawn_worker_join(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let limit = if args == ["--version"] { 10 } else { 210 };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(limit);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("croc {} timed out after {limit}s", args.join(" ")));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("Failed to wait for croc: {e}"));
            }
        }
    };
    let out = out_reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    let mut combined = String::from_utf8_lossy(&out).to_string();
    if !err.is_empty() {
        if !combined.is_empty() { combined.push('\n'); }
        combined.push_str(&String::from_utf8_lossy(&err));
    }
    let status = status?;
    // Old croc versions reject `update` with a nonzero status; callers need
    // that output for migration. Actual network/process errors must surface.
    if !status.success()
        && !matches!(parse_croc_update_check_output(&combined), CrocUpdateCheck::Unsupported { .. } | CrocUpdateCheck::NotWritable { .. })
        && !is_self_update_refusal(&combined.to_lowercase())
    {
        return Err(format!("croc exited with {status}: {}", combined.trim()));
    }
    Ok(combined)
}

/// Run `croc update --check` and parse the result.
pub fn croc_update_check(binary: &str) -> Result<CrocUpdateCheck, String> {
    if CROC_COMPATIBILITY_PINNED {
        return Ok(CrocUpdateCheck::Pinned { version: SUPPORTED_CROC_VERSION.to_string() });
    }
    let output = run_croc_command(binary, &["update", "--check"], None)?;
    Ok(parse_croc_update_check_output(&output))
}

/// Run the update itself. Prefers non-interactive `--yes`; falls back to
/// piping `y` into `croc update` exactly as a user answering the
/// `Update croc from vX to vY? (y/N)` prompt would. Runs at most two croc
/// invocations: a decline/cancel surfaces as `updated == false`, which the
/// caller treats as a no-op.
pub fn croc_update_apply(binary: &str) -> Result<CrocUpdateApplyOutcome, String> {
    if CROC_COMPATIBILITY_PINNED {
        return Err(format!("croc {SUPPORTED_CROC_VERSION} is pinned for relay compatibility"));
    }
    // Fast path: `--yes` skips the prompt when self-update is safe.
    let output = run_croc_command(binary, &["update", "--yes"], None)?;
    let mut outcome = parse_croc_update_apply_output(&output);
    if outcome.updated || outcome.already_up_to_date || outcome.not_writable || outcome.needs_redownload {
        return verify_croc_update_result(binary, outcome);
    }
    // If --yes was rejected (very old/new flag variants) or the prompt is
    // still pending, answer `y` explicitly.
    if output.to_lowercase().contains("update croc from")
        || output.to_lowercase().contains("(y/n)")
        || output.to_lowercase().contains("requires an interactive terminal")
        || (!outcome.updated && output.trim().is_empty())
    {
        let fallback = run_croc_command(binary, &["update"], Some(b"y\n"))?;
        outcome = parse_croc_update_apply_output(&fallback);
    }
    verify_croc_update_result(binary, outcome)
}

fn verify_croc_update_result(binary: &str, outcome: CrocUpdateApplyOutcome) -> Result<CrocUpdateApplyOutcome, String> {
    if outcome.updated {
        let expected = outcome.new_version.as_deref().ok_or("croc reported success without a version")?;
        let reported = croc_version_string(binary).ok_or("Updated croc could not report its installed version")?;
        verify_croc_version(&reported, expected)?;
    }
    Ok(outcome)
}

fn verify_croc_version(reported: &str, expected: &str) -> Result<(), String> {
    let expected = format!("croc version {}", expected.trim_start_matches('v'));
    if reported.trim() != expected {
        return Err(format!("croc reports {reported:?}; expected {expected:?}"));
    }
    Ok(())
}

/// Best-effort `croc --version` string (without managed/system suffix).
pub fn croc_version_string(binary: &str) -> Option<String> {
    let output = run_croc_command(binary, &["--version"], None).ok()?;
    let version = output.trim();
    (!version.is_empty()).then(|| version.to_string())
}

/// Restore the bundled patched engine (download latest only when unpinned).
pub fn refresh_managed_croc_to_latest() -> Result<PathBuf, String> {
    download_managed_binary(&Tool::Croc)
}

/// Re-run version detection for croc after an update so the home page
/// `tool_card` shows the new version immediately.
pub fn redetect_croc_status(bundled_croc: Option<&PathBuf>) -> ToolStatus {
    detect_tool_with_bundled(&Tool::Croc, bundled_croc)
}

/// Startup extraction and cached reuse; never touches the network or executes
/// Croc. Version probes and quarantine handling run on a worker.
pub fn init_bundled_binaries_fast() -> (Option<PathBuf>, Option<PathBuf>) {
    let mut croc_path = if CROC_GZ.is_empty() { None } else { restore_bundled_croc().ok() };

    // Prefer managed Croc binaries on every platform for consistent behavior.
    // Only a version-verified system copy may stand in during background install.
    if croc_path.is_none() && CROC_GZ.is_empty() {
        croc_path = cached_managed_binary(&Tool::Croc);
    }

    // Sendme is linked as a native Rust library (third_party/sendme), so no external
    // sendme binary is required for transfers.
    let sendme_path = None;

    (croc_path, sendme_path)
}

/// Detect a tool — first check managed path, then fall back to system PATH.
fn detect_tool_with_bundled(tool: &Tool, bundled_path: Option<&PathBuf>) -> ToolStatus {
    // Try managed binary first
    if let Some(bp) = bundled_path {
        if bp.exists() {
            #[cfg(target_os = "macos")]
            strip_quarantine(bp);
            let version = croc_version_string(&bp.to_string_lossy())
                .map(|version| format!("{version} (managed)"));

            return ToolStatus {
                tool: tool.clone(),
                available: true,
                path: Some(bp.to_string_lossy().to_string()),
                version,
            };
        }
    }

    // Fall back to system PATH
    let name = tool.name();
    let sys_path = which::which(name).ok();
    let path_str = sys_path.as_ref().map(|p| p.to_string_lossy().to_string());
    let reported = if let Some(path) = sys_path {
        croc_version_string(&path.to_string_lossy())
    } else {
        None
    };
    let available = path_str.is_some() && (!matches!(tool, Tool::Croc)
        || reported.as_deref().is_some_and(|version| verify_croc_version(version, SUPPORTED_CROC_VERSION).is_ok()));
    let version = reported.map(|version| format!("{version} (system)"));

    ToolStatus {
        tool: tool.clone(),
        available,
        path: path_str,
        version,
    }
}

/// Initial status without executing croc: safe before first paint.
pub fn detect_tool_paths(bundled_croc: Option<&PathBuf>) -> Vec<ToolStatus> {
    // A system copy is only eligible after background version verification.
    let path = bundled_croc.filter(|path| path.exists()).cloned();
    vec![ToolStatus {
        tool: Tool::Croc,
        available: path.is_some(),
        path: path.map(|path| path.to_string_lossy().to_string()),
        version: None,
    }, detect_native_sendme()]
}

pub fn detect_all_tools(
    bundled_croc: Option<&PathBuf>,
    _bundled_sendme: Option<&PathBuf>,
) -> Vec<ToolStatus> {
    vec![
        detect_tool_with_bundled(&Tool::Croc, bundled_croc),
        detect_native_sendme(),
    ]
}

/// Resolve the binary path for a tool — prefer bundled, fall back to system
pub fn resolve_tool_path(tool: &Tool, statuses: &[ToolStatus]) -> Option<String> {
    statuses
        .iter()
        .find(|s| s.tool == *tool && s.available)
        .and_then(|s| s.path.clone())
}

// ── Transfer Messages ──────────────────────────────────────────────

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
    Auto,
    PreferDirect,
    #[default]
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
        "Network or VPN changed mid-transfer — the live Croc connection was interrupted. Saved partial data (if any) is kept in Transfer history to Continue previous, or start a new transfer."
    }
}

#[derive(Debug, Clone)]
struct CrocTransferWatch {
    fast_fail_enabled: bool,
    payload_started: bool,
    is_receive: bool,
    route: Option<CrocRoute>,
    tailcat_active: bool,
    verifying_or_saving: bool,
    gate_depth: usize,
    last_done: Option<u64>,
    last_progress_at: Option<Instant>,
    last_epoch: u64,
    pending_change_at: Option<Instant>,
    last_probe_at: Option<Instant>,
}

impl CrocTransferWatch {
    fn new(fast_fail_enabled: bool, initial_epoch: u64) -> Self {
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
    fn observe_line(&mut self, line: &str, now: Instant) -> bool {
        self.observe_line_with_progress(line, now, None)
    }

    fn observe_line_with_progress(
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

    fn enter_gate(&mut self) {
        self.gate_depth = self.gate_depth.saturating_add(1);
    }

    fn exit_gate(&mut self) {
        self.gate_depth = self.gate_depth.saturating_sub(1);
    }

    fn should_probe_now(&mut self, now: Instant, force: bool) -> bool {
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

    fn poll_epoch(&mut self, current_epoch: u64, now: Instant) -> bool {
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
fn should_fast_fail_croc_on_network_change(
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
}

#[derive(Debug, Clone, Default)]
pub struct CrocReceiveOptions {
    pub code: String,
    pub output_dir: Option<PathBuf>,
    pub confirm_sas: bool,
    pub sas_resume_token: Option<String>,
    pub local_vpn: bool,
    pub allow_peer_vpn_wait: bool,
    pub relay_password: Option<String>,
    pub easy_sendme: bool,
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

// Finishing a cancelled receive flushes its partial ranges. A retry can be
// queued before that shutdown finishes, so serialize desktop cache access.
static SENDME_RECEIVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn sender_blob_base_dir(base_dir: Option<&Path>) -> Option<PathBuf> {
    base_dir.map(|dir| dir.join("databeam_sender_stuff"))
}

fn derive_payload_root_name(paths: &[PathBuf], cancel: &AtomicBool) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Transfer cancelled".into());
    }
    if paths.is_empty() {
        return Err("No paths provided".to_string());
    }

    let mut largest_item = &paths[0];
    if paths.len() > 1 {
        let mut largest_size = 0u64;
        // Finding 11: this walk only picks a cosmetic slug name. Cap the
        // total entries visited across all top-level paths so a huge tree
        // does not stall share setup; sizes past the cap are partial but
        // the ordering between top-level items is preserved well enough.
        let mut walk_budget: u64 = 50_000;
        for p in paths {
            if cancel.load(Ordering::Relaxed) {
                return Err("Transfer cancelled".into());
            }
            let size = match fs::symlink_metadata(p) {
                Ok(meta) if meta.is_dir() => get_dir_size_capped(p, cancel, &mut walk_budget)?,
                Ok(meta) => meta.len(),
                Err(_) => 0,
            };
            if size > largest_size {
                largest_size = size;
                largest_item = p;
            }
        }
    }

    let base_name = largest_item
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("files");

    let mut name_slug: String = base_name.chars().take(20).collect();
    if paths.len() > 1 {
        name_slug.push_str("_and_more");
    }
    name_slug.push_str("_databeam");
    Ok(name_slug)
}

#[derive(Debug, Clone, Deserialize)]
struct NativeSenderRequestStarted {
    endpoint_id: String,
    connection_id: u64,
    request_id: u64,
    item_index: u64,
    hash_short: String,
    total_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct NativeSenderRequestProgress {
    connection_id: u64,
    request_id: u64,
    done_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct NativeSenderRequestCompleted {
    connection_id: u64,
    request_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeSenderRouteValue {
    Direct,
    Relay,
    Unknown,
    Closed,
}

#[derive(Debug, Clone)]
struct NativeSenderRouteEvent {
    connection: String,
    route: NativeSenderRouteValue,
}

#[derive(Debug, Clone)]
enum NativeSendmeEvent {
    ReceiveReadingMetadata,
    PreparationProgress(PreparationProgress),
    TransferStarted,
    TransferProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    SendRoute(NativeSenderRouteEvent),
    SenderRequestStarted(NativeSenderRequestStarted),
    SenderRequestProgress(NativeSenderRequestProgress),
    SenderRequestCompleted(NativeSenderRequestCompleted),
    TransferCompleted,
    TransferFailed,
    TransferInterrupted,
    ActiveConnectionCount(usize),
    ReceiveStarted,
    ReceiveRoute(Option<SendmeRoute>),
    ReceiveProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    ReceiveExportStarted,
    ReceiveExportProgress {
        done: u64,
        total: u64,
    },
    ReceiveCompleted,
    ReceiveOutput { path: PathBuf, wrapped: bool },
    PeerVpn(bool),
}

#[derive(Clone)]
struct NativeSendmeEmitter {
    tx: mpsc::Sender<NativeSendmeEvent>,
}

impl NativeSendmeEmitter {
    fn new(tx: mpsc::Sender<NativeSendmeEvent>) -> Self {
        Self { tx }
    }
}

impl NativeSendmeEventEmitter for NativeSendmeEmitter {
    fn emit_event(&self, event_name: &str) -> Result<(), String> {
        let evt = match event_name {
            "transfer-started" => NativeSendmeEvent::TransferStarted,
            "transfer-completed" => NativeSendmeEvent::TransferCompleted,
            "transfer-failed" => NativeSendmeEvent::TransferFailed,
            "transfer-interrupted" => NativeSendmeEvent::TransferInterrupted,
            "receive-started" => NativeSendmeEvent::ReceiveStarted,
            "receive-reading-metadata" => NativeSendmeEvent::ReceiveReadingMetadata,
            "receive-completed" => NativeSendmeEvent::ReceiveCompleted,
            _ => return Ok(()),
        };
        self.tx
            .send(evt)
            .map_err(|e| format!("native event channel closed: {e}"))
    }

    fn emit_event_with_payload(&self, event_name: &str, payload: &str) -> Result<(), String> {
        let evt = match event_name {
            "receive-output" => {
                #[derive(Deserialize)]
                struct Output { path: PathBuf, wrapped: bool }
                let Ok(output) = serde_json::from_str::<Output>(payload) else { return Ok(()); };
                NativeSendmeEvent::ReceiveOutput { path: output.path, wrapped: output.wrapped }
            }
            "peer-vpn" => match payload {
                "true" => NativeSendmeEvent::PeerVpn(true),
                "false" => NativeSendmeEvent::PeerVpn(false),
                _ => return Ok(()),
            },
            "preparation-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::PreparationProgress(PreparationProgress {
                    done,
                    total,
                    speed_bps,
                })
            }
            "receive-route" => NativeSendmeEvent::ReceiveRoute(match payload {
                "direct" => Some(SendmeRoute::Direct),
                "relay" => Some(SendmeRoute::Relay),
                "unknown" => None,
                _ => return Ok(()),
            }),
            "send-route" => {
                #[derive(Deserialize)]
                struct Payload {
                    connection: String,
                    route: String,
                }
                let Ok(parsed) = serde_json::from_str::<Payload>(payload) else {
                    return Ok(());
                };
                let route = match parsed.route.as_str() {
                    "direct" => NativeSenderRouteValue::Direct,
                    "relay" => NativeSenderRouteValue::Relay,
                    "unknown" => NativeSenderRouteValue::Unknown,
                    "closed" => NativeSenderRouteValue::Closed,
                    _ => return Ok(()),
                };
                NativeSendmeEvent::SendRoute(NativeSenderRouteEvent {
                    connection: parsed.connection,
                    route,
                })
            }
            "transfer-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::TransferProgress {
                    done,
                    total,
                    speed_bps,
                }
            }
            "sender-request-started" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestStarted>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestStarted(payload)
            }
            "sender-request-progress" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestProgress>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestProgress(payload)
            }
            "sender-request-completed" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestCompleted>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestCompleted(payload)
            }
            "receive-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::ReceiveProgress {
                    done,
                    total,
                    speed_bps,
                }
            }
            "active-connection-count" => {
                let count = payload.trim().parse::<usize>().unwrap_or(0);
                NativeSendmeEvent::ActiveConnectionCount(count)
            }
            "receive-export-started" => NativeSendmeEvent::ReceiveExportStarted,
            "receive-export-progress" => {
                let mut parts = payload.split(':');
                if let (Some(d_str), Some(t_str)) = (parts.next(), parts.next()) {
                    if let (Ok(done), Ok(total)) =
                        (d_str.trim().parse::<u64>(), t_str.trim().parse::<u64>())
                    {
                        NativeSendmeEvent::ReceiveExportProgress { done, total }
                    } else {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
            }
            _ => return Ok(()),
        };
        self.tx
            .send(evt)
            .map_err(|e| format!("native event channel closed: {e}"))
    }
}

fn parse_native_progress_payload(payload: &str) -> Option<(u64, u64, f64)> {
    let mut parts = payload.split(':');
    let done = parts.next()?.trim().parse::<u64>().ok()?;
    let total = parts.next()?.trim().parse::<u64>().ok()?;
    let speed_scaled = parts.next()?.trim().parse::<i64>().ok()?;
    let speed_bps = (speed_scaled as f64) / 1000.0;
    Some((done, total, speed_bps))
}

#[derive(Debug, Clone)]
struct SenderRequestRenderState {
    _endpoint_id: String,
    _connection_id: u64,
    _request_id: u64,
    _item_index: u64,
    hash_short: String,
    total_bytes: u64,
    done_bytes: u64,
    started_at: Instant,
}

#[derive(Default)]
struct SenderCycleState {
    activity_emitted: bool,
    last_progress_emit: Option<Instant>,
    progress_max: f32,
    last_logged_done: u64,
    last_seen_total: u64,
    last_seen_speed_bps: f64,
    requests: HashMap<(u64, u64), SenderRequestRenderState>,
}

impl SenderCycleState {
    fn reset(&mut self) {
        self.activity_emitted = false;
        // Clear the throttle timer so the resumed/next cycle's cached baseline emits immediately.
        self.last_progress_emit = None;
        self.progress_max = 0.0;
        self.last_logged_done = 0;
        self.last_seen_total = 0;
        self.last_seen_speed_bps = 0.0;
        self.requests.clear();
    }

    fn should_emit_progress(&self, progress: f32) -> bool {
        let elapsed_ok = self
            .last_progress_emit
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(90));
        (progress > self.progress_max && elapsed_ok) || progress >= 0.999
    }
}

#[derive(Default)]
struct SenderRouteTracker {
    active: HashMap<String, Option<SendmeRoute>>,
    last_known: HashMap<String, SendmeRoute>,
    last_emitted: Option<SendmeRoute>,
}

impl SenderRouteTracker {
    fn reset(&mut self) {
        self.active.clear();
        self.last_known.clear();
        self.last_emitted = None;
    }

    fn update(&mut self, event: NativeSenderRouteEvent) -> Option<SendmeRoute> {
        match event.route {
            NativeSenderRouteValue::Direct => {
                self.active
                    .insert(event.connection.clone(), Some(SendmeRoute::Direct));
                self.last_known
                    .insert(event.connection, SendmeRoute::Direct);
            }
            NativeSenderRouteValue::Relay => {
                self.active
                    .insert(event.connection.clone(), Some(SendmeRoute::Relay));
                self.last_known
                    .insert(event.connection, SendmeRoute::Relay);
            }
            NativeSenderRouteValue::Unknown => {
                self.active.entry(event.connection).or_insert(None);
            }
            NativeSenderRouteValue::Closed => {
                self.active.remove(&event.connection);
                if self.active.is_empty() {
                    // Keep the resolved route visible for completion/history across teardown.
                    return None;
                }
            }
        }

        let mut has_direct = false;
        let mut has_relay = false;
        for (conn, route) in &self.active {
            match route.or_else(|| self.last_known.get(conn).copied()) {
                Some(SendmeRoute::Direct) => has_direct = true,
                Some(SendmeRoute::Relay) => has_relay = true,
                Some(SendmeRoute::DirectAndRelay) => {
                    has_direct = true;
                    has_relay = true;
                }
                None => {}
            }
        }

        let aggregate = match (has_direct, has_relay) {
            (true, true) => SendmeRoute::DirectAndRelay,
            (true, false) => SendmeRoute::Direct,
            (false, true) => SendmeRoute::Relay,
            (false, false) => return None,
        };

        if self.last_emitted != Some(aggregate) {
            self.last_emitted = Some(aggregate);
            Some(aggregate)
        } else {
            None
        }
    }
}

#[cfg(windows)]
pub(crate) fn available_disk_space(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available_to_caller: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let target = existing_storage_ancestor(path)?;
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(unix)]
pub(crate) fn available_disk_space(path: &Path) -> std::io::Result<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let target = existing_storage_ancestor(path)?;
    let c_path = CString::new(target.as_os_str().as_bytes())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Ok((stat.f_bavail as u64).saturating_mul(block_size))
}

pub(crate) fn evaluate_sendme_storage(
    same_volume: bool,
    zero_copy_move: bool,
    blob_free: u64,
    output_free: u64,
    payload_size: u64,
    local_bytes: u64,
) -> Result<(), NativeStoragePreflightError> {
    if payload_size == 0 {
        return Ok(());
    }
    let remaining_blob = payload_size.saturating_sub(local_bytes);
    if same_volume {
        let needed = if zero_copy_move {
            remaining_blob
        } else {
            remaining_blob.saturating_add(payload_size)
        };
        if output_free < needed {
            let recommend_croc = !zero_copy_move && output_free >= payload_size;
            let message = if recommend_croc {
                format!(
                    "Not enough free space for Sendme (needs {}; {} available). Switch to Croc instead, which only needs {}.",
                    format_size_unit(needed),
                    format_size_unit(output_free),
                    format_size_unit(payload_size),
                )
            } else {
                format!(
                    "Not enough free space to receive (needs {}; {} available). Free up space and try again.",
                    format_size_unit(needed),
                    format_size_unit(output_free),
                )
            };
            return Err(NativeStoragePreflightError {
                message,
                recommend_croc,
            });
        }
        return Ok(());
    }

    if blob_free < remaining_blob {
        let recommend_croc = output_free >= payload_size;
        let message = if recommend_croc {
            format!(
                "Not enough temporary space for Sendme (needs {}; {} available). Switch to Croc instead, which writes directly to your save folder where {} is available.",
                format_size_unit(remaining_blob),
                format_size_unit(blob_free),
                format_size_unit(output_free),
            )
        } else {
            format!(
                "Not enough temporary space to receive (needs {}; {} available). Free up space and try again.",
                format_size_unit(remaining_blob),
                format_size_unit(blob_free),
            )
        };
        return Err(NativeStoragePreflightError {
            message,
            recommend_croc,
        });
    }

    if output_free < payload_size {
        return Err(NativeStoragePreflightError {
            message: format!(
                "Not enough free space in your save folder (needs {}; {} available). Free up space and try again.",
                format_size_unit(payload_size),
                format_size_unit(output_free),
            ),
            recommend_croc: false,
        });
    }

    Ok(())
}

fn desktop_sendme_storage_check(output_dir: Option<PathBuf>) -> NativeStorageCheck {
    let resolved_output = output_dir.unwrap_or_else(|| {
        dirs::download_dir().unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
    });
    NativeStorageCheck(Some(Arc::new(move |info| {
        let Ok(out_free) = available_disk_space(&resolved_output) else {
            return Ok(());
        };
        let same_vol = same_storage_volume(&info.blob_dir, &resolved_output);
        let blob_free = if same_vol {
            out_free
        } else {
            available_disk_space(&info.blob_dir).unwrap_or(out_free)
        };
        evaluate_sendme_storage(
            same_vol,
            same_vol && info.zero_copy_move,
            blob_free,
            out_free,
            info.payload_size,
            info.local_bytes,
        )
    })))
}

pub fn format_size_unit(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.2} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn format_speed_unit(speed_bps: f64) -> String {
    if speed_bps <= 0.0 {
        return "0 B/s".to_string();
    }
    let speed = speed_bps.round().max(0.0) as u64;
    format!("{}/s", format_size_unit(speed))
}

fn format_elapsed_precise(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

fn format_sender_request_bar(done: u64, total: u64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let total = total.max(1);
    let done = done.min(total);
    if done >= total {
        return "#".repeat(width);
    }
    let filled = ((done as f64 / total as f64) * width as f64).floor() as usize;
    let mut bar = String::with_capacity(width);
    for idx in 0..width {
        if idx < filled {
            bar.push('#');
        } else if idx == filled {
            bar.push('>');
        } else {
            bar.push('-');
        }
    }
    bar
}

fn format_sender_request_line(state: &SenderRequestRenderState) -> String {
    let _spinner = match (state.done_bytes / (256 * 1024)).wrapping_rem(4) {
        0 => '-',
        1 => '\\',
        2 => '|',
        _ => '/',
    };
    format!(
        "{} [{}]  [{}] {}/{}",
        state.hash_short,
        format_elapsed_precise(state.started_at.elapsed()),
        format_sender_request_bar(state.done_bytes, state.total_bytes, 36),
        format_size_unit(state.done_bytes),
        format_size_unit(state.total_bytes),
    )
}

// ── Byte-level reader for \r-delimited progress ────────────────────

fn read_lines_cr_aware(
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
                    buf.extend_from_slice(&chunk[pos..idx]);
                    if chunk[idx] == b'\r' {
                        pending_cr = true;
                    } else {
                        flush(&mut buf, true, &tx);
                    }
                    pos = idx + 1;
                }
                None => {
                    let prev_len = buf.len();
                    buf.extend_from_slice(&chunk[pos..]);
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

fn croc_line_means_waiting_for_sender(line: &str) -> bool {
    let cleaned = strip_ansi(line);
    let trimmed = cleaned.trim();
    starts_with_ascii_case_insensitive(trimmed, "waiting for sender")
        || starts_with_ascii_case_insensitive(trimmed, "looking for sender")
}

fn croc_line_means_peer_joined(line: &str) -> bool {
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
        || starts_with_ascii_case_insensitive(trimmed, "receiving ")
        || starts_with_ascii_case_insensitive(trimmed, "sending ")
        || starts_with_ascii_case_insensitive(trimmed, "receiving (")
        || starts_with_ascii_case_insensitive(trimmed, "sending (")
        || contains_ascii_case_insensitive(trimmed, b"retrying securely")
}

#[derive(Default)]
struct CrocAttemptOutput {
    code: Option<String>,
    preparation_events: bool,
    error: Option<String>,
    error_from_stdout: bool,
    payload_started: bool,
    receiving_text: bool,
    stdout_read_error: Option<String>,
}

impl CrocAttemptOutput {
    fn observe(&mut self, line: &str, is_stdout: bool) {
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

    fn preparation_ready(&self, line: &str, newline: bool) -> bool {
        strip_ansi(line).trim() == "DATABEAM_PREPARED_V1"
            || (!self.preparation_events && newline && croc_preparation_summary(line))
    }

    fn dns_relay(&self) -> Option<String> {
        if self.payload_started {
            return None;
        }
        relay_dns_endpoint(self.error.as_deref()?)
    }
}

/// Only retry the exact public relay named in a terminal DNS error. Croc's
/// code-to-relay routing must not be changed, or the peers join different rooms.
fn relay_dns_endpoint(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    let (_, lookup) = lower.split_once("lookup ")?;
    let (host, cause) = lookup.split_once(':')?;
    let host = host.trim();
    if ![
        "i/o timeout",
        "no such host",
        "server misbehaving",
        "temporary failure",
    ]
    .iter()
    .any(|cause_text| cause.contains(cause_text))
    {
        return None;
    }
    if !matches!(
        host,
        "1.getcroc.com"
            | "2.getcroc.com"
            | "3.getcroc.com"
            | "4.getcroc.com"
            | "croc.fyrastack.com"
            | "relay.crocapp.dev"
            | "croc.schollz.com"
            | "croc6.schollz.com"
            | "ipv4.getcroc.com"
            | "ipv6.getcroc.com"
    ) {
        return None;
    }
    // Keep the original port, including non-default deployments. Do not infer
    // an endpoint from just an unrelated mention of a DNS failure in a log.
    let (_, destination) = lower.split_once("could not connect to ")?;
    let endpoint = destination.split(": ").next()?;
    let (endpoint_host, port) = endpoint.rsplit_once(':')?;
    if endpoint_host != host || port.parse::<u16>().ok()? == 0 {
        return None;
    }
    Some(endpoint.to_owned())
}

fn parse_endpoint_host_port(endpoint: &str) -> Option<(String, u16)> {
    let trimmed = endpoint.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let port = rest[end + 1..].strip_prefix(':')?.parse::<u16>().ok()?;
        return (!host.is_empty() && port > 0).then(|| (host.to_owned(), port));
    }
    let (host, port_str) = trimmed.rsplit_once(':')?;
    let port = port_str.parse::<u16>().ok()?;
    (!host.is_empty() && port > 0).then(|| (host.to_owned(), port))
}

fn format_socket_endpoint(ip: IpAddr, port: u16) -> String {
    SocketAddr::new(ip, port).to_string()
}

fn parse_doh_ip_answers(body: &str, record_type: u64) -> Vec<IpAddr> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(answers) = value.get("Answer").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut ips = Vec::new();
    for entry in answers {
        if entry.get("type").and_then(|t| t.as_u64()) != Some(record_type) {
            continue;
        }
        let Some(data) = entry.get("data").and_then(|d| d.as_str()) else {
            continue;
        };
        let clean = data.trim().trim_matches(|c| c == '[' || c == ']');
        let parsed = if record_type == 1 {
            clean.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
        } else {
            clean.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
        };
        if let Some(ip) = parsed {
            ips.push(ip);
        }
    }
    ips
}

fn url_encode_query_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn doh_lookup_host_with<F>(host: &str, budget: Duration, query: F) -> Vec<IpAddr>
where
    F: Fn(&str, u64) -> Vec<IpAddr> + Send + Sync + 'static,
{
    let encoded = url_encode_query_component(host);
    let endpoints = [
        "https://1.1.1.1/dns-query",
        "https://8.8.8.8/resolve",
        "https://dns.google/resolve",
    ];
    let query = Arc::new(query);
    let (tx, rx) = mpsc::channel::<(u64, Vec<IpAddr>)>();
    let mut query_count = 0usize;
    for base in endpoints {
        for record_type in [1u64, 28u64] {
            let record_name = if record_type == 1 { "A" } else { "AAAA" };
            let url = format!("{base}?name={encoded}&type={record_name}");
            let tx = tx.clone();
            let query = Arc::clone(&query);
            query_count += 1;
            spawn_worker(move || {
                let ips = query(&url, record_type);
                let _ = tx.send((record_type, ips));
            });
        }
    }
    drop(tx);
    let deadline = Instant::now() + budget;
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    let mut v6_grace_deadline: Option<Instant> = None;
    for _ in 0..query_count {
        let now = Instant::now();
        let wait_until = v6_grace_deadline.map_or(deadline, |g| g.min(deadline));
        let Some(remaining) = wait_until.checked_duration_since(now) else {
            break;
        };
        match rx.recv_timeout(remaining) {
            Ok((1, ips)) => {
                for ip in ips {
                    if !v4.contains(&ip) {
                        v4.push(ip);
                    }
                }
                if !v4.is_empty() {
                    break;
                }
            }
            Ok((_, ips)) => {
                for ip in ips {
                    if !v6.contains(&ip) {
                        v6.push(ip);
                    }
                }
                if !v6.is_empty() && v6_grace_deadline.is_none() {
                    v6_grace_deadline = Some(deadline.min(Instant::now() + Duration::from_millis(250)));
                }
            }
            Err(_) => break,
        }
    }
    v4.extend(v6);
    v4
}

fn sort_addrs_prefer_ipv4(mut addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    addresses.sort_by_key(|addr| if addr.is_ipv4() { 0u8 } else { 1u8 });
    addresses
}

fn resolve_endpoint_addrs_with<S, D>(
    endpoint: &str,
    system_grace: Duration,
    total_budget: Duration,
    system_lookup: S,
    doh_lookup: D,
) -> Vec<SocketAddr>
where
    S: FnOnce(String, u16) -> Vec<SocketAddr> + Send + 'static,
    D: FnOnce(String) -> Vec<IpAddr> + Send + 'static,
{
    let Some((host, port)) = parse_endpoint_host_port(endpoint) else {
        return Vec::new();
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    enum LookupOutcome {
        System(Vec<SocketAddr>),
        Doh(Vec<IpAddr>),
    }
    let started = Instant::now();
    let deadline = started + total_budget;
    let grace_deadline = started + system_grace.min(total_budget);
    let (tx, rx) = mpsc::channel();
    let sys_host = host.clone();
    let sys_tx = tx.clone();
    // Run DNS lookups outside the shared WorkerPool so probe waves occupying
    // the pool can never starve nested DNS resolutions.
    let sys_spawned = thread::Builder::new()
        .name("databeam-dns".to_string())
        .spawn(move || {
            let _ = sys_tx.send(LookupOutcome::System(system_lookup(sys_host, port)));
        })
        .is_ok();
    let mut system_finished = !sys_spawned;
    if sys_spawned {
        loop {
            let Some(remaining) = grace_deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match rx.recv_timeout(remaining) {
                Ok(LookupOutcome::System(addrs)) => {
                    system_finished = true;
                    if !addrs.is_empty() {
                        return sort_addrs_prefer_ipv4(addrs);
                    }
                    break;
                }
                Ok(LookupOutcome::Doh(_)) => {}
                Err(_) => break,
            }
        }
    }
    let doh_host = host.clone();
    let doh_tx = tx.clone();
    let doh_spawned = thread::Builder::new()
        .name("databeam-dns".to_string())
        .spawn(move || {
            let _ = doh_tx.send(LookupOutcome::Doh(doh_lookup(doh_host)));
        })
        .is_ok();
    drop(tx);
    let mut pending = usize::from(doh_spawned) + usize::from(!system_finished);
    while pending > 0 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        match rx.recv_timeout(remaining) {
            Ok(LookupOutcome::System(addrs)) => {
                pending -= 1;
                if !addrs.is_empty() {
                    return sort_addrs_prefer_ipv4(addrs);
                }
            }
            Ok(LookupOutcome::Doh(ips)) => {
                pending -= 1;
                if !ips.is_empty() {
                    let addrs = ips.into_iter().map(|ip| SocketAddr::new(ip, port)).collect();
                    return sort_addrs_prefer_ipv4(addrs);
                }
            }
            Err(_) => break,
        }
    }
    Vec::new()
}

// Short-TTL DNS memo (finding 10): resolution was re-run on every command
// build/retry and serially across relay candidates. Only successful results
// are cached (30 s), so failures still retry fresh each time.
static DNS_ADDR_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (Vec<SocketAddr>, Instant)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn dns_cache_get(endpoint: &str) -> Option<Vec<SocketAddr>> {
    let cache = DNS_ADDR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.get(endpoint).and_then(|(addrs, at)| {
        (at.elapsed() < Duration::from_secs(30)).then(|| addrs.clone())
    })
}

fn dns_cache_put(endpoint: &str, addrs: &[SocketAddr]) {
    if addrs.is_empty() {
        return;
    }
    let mut cache = DNS_ADDR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 256 {
        cache.clear();
    }
    cache.insert(endpoint.to_string(), (addrs.to_vec(), Instant::now()));
}

fn resolve_endpoint_addrs(endpoint: &str) -> Vec<SocketAddr> {
    if let Some(cached) = dns_cache_get(endpoint) {
        return cached;
    }
    let resolved = resolve_endpoint_addrs_with(
        endpoint,
        Duration::from_millis(2500),
        Duration::from_secs(8),
        |host, port| {
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|iter| iter.collect())
                .unwrap_or_default()
        },
        |host| {
            let ips = doh_lookup_host_with(&host, Duration::from_millis(4500), |url, record_type| {
                crate::croc_relays::curl_https_get(url, Some("application/dns-json"))
                    .map(|body| parse_doh_ip_answers(&body, record_type))
                    .unwrap_or_default()
            });
            if !ips.is_empty() {
                record_slow_network_link();
            }
            ips
        },
    );
    dns_cache_put(endpoint, &resolved);
    resolved
}

fn resolve_croc_relay(endpoint: &str) -> Option<String> {
    // Prefer fast OS resolution with bounded wait and DoH (A + AAAA) fallback when
    // local/VPN DNS stalls. Never hardcode relay IPs.
    resolve_endpoint_addrs(endpoint)
        .into_iter()
        .next()
        .map(|addr| format_socket_endpoint(addr.ip(), addr.port()))
}

static CROC_CODE_WORDS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    include_str!("../assets/wordlists/google-english-no-swears.txt")
        .lines()
        .filter(|word| !word.is_empty())
        .collect()
});

static CROC_CODE_WORD_SET: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
    std::sync::LazyLock::new(|| CROC_CODE_WORDS.iter().copied().collect());

fn is_croc_word_phrase(value: &str, count: usize) -> bool {
    if count == 1 {
        return CROC_CODE_WORD_SET.contains(value);
    }
    value.match_indices('-').any(|(index, _)| {
        CROC_CODE_WORD_SET.contains(&value[..index])
            && is_croc_word_phrase(&value[index + 1..], count - 1)
    })
}

/// Returns true when `code` matches DataBeam/croc's three-word random code
/// format (including an optional `-esm` EasySendMe suffix).
pub(crate) fn is_generated_random_code(code: &str) -> bool {
    let clean = code.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    let base = if has_easy_sendme_wire_suffix(&clean) {
        &clean[..clean.len() - 4]
    } else {
        clean.as_str()
    };
    is_croc_word_phrase(base, 3)
}

fn raw_random_croc_code() -> String {
    // Match croc's current default: three independent, uniformly selected words
    // from Google English (7,223 words). Generate locally so relay selection
    // can use system DNS without croc's one-second probe race. rand::rng() is
    // seeded from operating-system entropy.
    let mut rng = rand::rng();
    let words: [&str; 3] = std::array::from_fn(|_| {
        CROC_CODE_WORDS
            .choose(&mut rng)
            .copied()
            .expect("croc word list is non-empty")
    });
    words.join("-")
}

pub(crate) fn random_croc_code() -> String {
    let pool = crate::croc_relays::current_pool();
    let mut fallback = None;
    for _ in 0..4096 {
        let code = raw_random_croc_code();
        if pool.is_compat_intersection_code(&code) {
            return code;
        }
        fallback = Some(code);
    }
    fallback.unwrap_or_else(raw_random_croc_code)
}

/// Maps `code` to the active public relay pool using full big-endian SHA-256
/// modulo `pool.relays.len()` so DataBeam matches upstream `croc`.
fn croc_relay_for_code(code: &str) -> String {
    crate::croc_relays::current_pool()
        .primary_relay(code)
        .to_owned()
}

#[cfg(test)]
fn croc_transfer_command(binary: &str, code: Option<&str>, relay: Option<&str>) -> Command {
    croc_transfer_command_with_sas(binary, code, relay, false, None)
}

fn croc_transfer_command_with_sas(
    binary: &str,
    code: Option<&str>,
    relay: Option<&str>,
    confirm_sas: bool,
    sas_resume_token: Option<&str>,
) -> Command {
    croc_transfer_command_with_options(binary, code, relay, confirm_sas, sas_resume_token, None, false, false)
}

fn croc_transfer_command_with_options(
    binary: &str,
    code: Option<&str>,
    relay: Option<&str>,
    confirm_sas: bool,
    sas_resume_token: Option<&str>,
    reconnect_timeout: Option<Duration>,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
) -> Command {
    croc_transfer_command_with_relay_password(
        binary,
        code,
        relay,
        None,
        confirm_sas,
        sas_resume_token,
        reconnect_timeout,
        local_vpn,
        allow_peer_vpn_wait,
    )
}

#[allow(clippy::too_many_arguments)]
fn croc_transfer_command_with_relay_password(
    binary: &str,
    code: Option<&str>,
    relay: Option<&str>,
    relay_password: Option<&str>,
    confirm_sas: bool,
    sas_resume_token: Option<&str>,
    reconnect_timeout: Option<Duration>,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
) -> Command {
    let mut cmd = new_hidden_command(binary);
    // A GUI must not let croc treat an inherited pipe as the payload instead
    // of the selected files or --text. All these flags are global.
    cmd.args(["--yes", "--ignore-stdin"]);
    if confirm_sas {
        cmd.arg("--confirm");
    }
    cmd.env("DATABEAM_CROC_PROGRESS", "1");
    cmd.env("DATABEAM_CROC_SAS_GATE", "1");
    cmd.env("CROC_NO_UPDATE_CHECK", "1");
    if local_vpn {
        cmd.env("DATABEAM_LOCAL_VPN", "1");
    } else {
        cmd.env_remove("DATABEAM_LOCAL_VPN");
    }
    if allow_peer_vpn_wait {
        cmd.env("DATABEAM_ALLOW_PEER_VPN_WAIT", "1");
    } else {
        cmd.env_remove("DATABEAM_ALLOW_PEER_VPN_WAIT");
    }
    if let Some(wait) = reconnect_timeout {
        let ms = wait.as_millis().max(1);
        cmd.env("DATABEAM_CROC_RECONNECT_TIMEOUT_MS", ms.to_string());
    } else {
        cmd.env_remove("DATABEAM_CROC_RECONNECT_TIMEOUT_MS");
    }
    let config_dir = croc_config_dir();
    let _ = fs::create_dir_all(&config_dir);
    cmd.env("CROC_CONFIG_DIR", config_dir);
    if let Some(token) = sas_resume_token.and_then(normalize_sas_resume_token) {
        cmd.env("DATABEAM_CROC_SAS_RESUME_TOKEN", token);
    } else {
        cmd.env_remove("DATABEAM_CROC_SAS_RESUME_TOKEN");
    }
    let custom_relay = ["CROC_RELAY", "CROC_RELAY6"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    let default_relay = if relay.is_none() && !custom_relay {
        code.map(|code| {
            let endpoint = croc_relay_for_code(code);
            resolve_croc_relay(&endpoint).unwrap_or(endpoint)
        })
    } else {
        None
    };
    if let Some(target_relay) = relay.or(default_relay.as_deref()) {
        cmd.arg("--relay").arg(target_relay);
    }
    if let Some(password) = relay_password
        .map(str::trim)
        .filter(|password| !password.is_empty() && relay.is_some())
    {
        cmd.env("CROC_PASS", password);
    } else {
        cmd.env_remove("CROC_PASS");
    }
    if let Some(code) = code {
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
struct CrocSasEvent {
    #[serde(default)]
    session: String,
    words: [String; 2],
}

fn parse_croc_sas_event(line: &str) -> Option<([String; 2], String)> {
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

fn parse_croc_sas_resume_token(line: &str) -> Option<String> {
    let payload = strip_ansi(line);
    let token = payload.trim().strip_prefix("DATABEAM_SAS_RESUME_TOKEN_V1 ")?;
    normalize_sas_resume_token(token)
}

fn public_relay_connection_error(error: &str) -> bool {
    let lower = error.to_lowercase();
    !lower.contains("lookup ") && !lower.contains("room ") &&
    (lower.contains("relay admission rejected")
        || ((lower.contains("could not connect to ") || lower.contains("relay connection failed")) &&
            ["i/o timeout", "connection refused", "connection reset", "network is unreachable", "no route to host", "relay closed"].iter().any(|cause| lower.contains(cause))))
}

// Bounded connectivity checks on worker threads; cancellation never waits for DNS.
pub fn public_croc_relays() -> Vec<String> {
    crate::croc_relays::current_pool().relays
}

#[derive(Debug, Clone)]
pub struct PublicRelayStatus {
    pub endpoint: String,
    pub reachable: bool,
    pub is_esm: bool,
}

// ── Settings relay diagnostics ─────────────────────────────────────
// The "Check" buttons run on their own probe policy so that a click can never
// change transfer timing, relay selection, or the slow-link observation.
// Transfer paths keep using `probe_public_croc_relays`,
// `fastest_public_compat_relay`, `tcp_connect_first_reachable_timed`, and
// `resolve_endpoint_addrs` exactly as before.
const RELAY_CHECK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RELAY_CHECK_STAGGER: Duration = Duration::from_millis(80);
const RELAY_CHECK_STAGGER_CAP: Duration = Duration::from_secs(2);
const RELAY_CHECK_POOL_DEADLINE: Duration = Duration::from_secs(20);

/// Several public relays resolve to the same address, so starting every probe in
/// the same instant drops the SYNs the check then reports as Unreachable.
fn relay_check_stagger_delay(index: usize) -> Duration {
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    RELAY_CHECK_STAGGER.saturating_mul(index).min(RELAY_CHECK_STAGGER_CAP)
}

/// Same lookup budgets as `resolve_endpoint_addrs` but without recording a slow
/// network link: a diagnostic must not steer later transfers.
fn resolve_endpoint_addrs_for_check(endpoint: &str) -> Vec<SocketAddr> {
    resolve_endpoint_addrs_with(
        endpoint,
        Duration::from_millis(2500),
        Duration::from_secs(8),
        |host, port| {
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|iter| iter.collect())
                .unwrap_or_default()
        },
        |host| {
            doh_lookup_host_with(&host, Duration::from_millis(4500), |url, record_type| {
                crate::croc_relays::curl_https_get(url, Some("application/dns-json"))
                    .map(|body| parse_doh_ip_answers(&body, record_type))
                    .unwrap_or_default()
            })
        },
    )
}

/// Race every resolved address inside one shared connect deadline (happy
/// eyeballs): the first success wins, so a blackholed first address (typically
/// the IPv4 record, sorted first) cannot starve a working later address the
/// way sequential attempts inside a shared budget could. Attempts are
/// short-lived threads bounded by `timeout`; when this returns early on
/// success or cancellation their sends go to a dropped receiver and are
/// ignored. The single-address path stays on the calling thread.
fn connect_first_reachable_with<C>(
    addrs: Vec<SocketAddr>,
    cancel: &AtomicBool,
    timeout: Duration,
    connect: C,
) -> bool
where
    C: Fn(&SocketAddr, Duration) -> bool + Send + Sync + 'static,
{
    let deadline = Instant::now() + timeout;
    let mut addrs = addrs.into_iter();
    let first = match addrs.next() {
        Some(addr) => addr,
        None => return false,
    };
    if addrs.as_slice().is_empty() {
        // Common case: one address, no threads needed.
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        return !remaining.is_zero() && connect(&first, remaining);
    }
    let connect = Arc::new(connect);
    let (tx, rx) = mpsc::channel::<bool>();
    let mut pending = 0usize;
    for addr in std::iter::once(first).chain(addrs) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        let tx = tx.clone();
        let connect = Arc::clone(&connect);
        if thread::Builder::new()
            .spawn(move || {
                let _ = tx.send(connect(&addr, remaining));
            })
            .is_ok()
        {
            pending += 1;
        }
    }
    drop(tx);
    while pending > 0 {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(true) => return true,
            Ok(false) => pending -= 1,
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    false
}

fn relay_check_probe_endpoint_with<R, C>(
    endpoint: &str,
    cancel: &AtomicBool,
    connect_timeout: Duration,
    resolve: R,
    connect: C,
) -> (bool, Duration)
where
    R: FnOnce(&str) -> Vec<SocketAddr>,
    C: Fn(&SocketAddr, Duration) -> bool + Send + Sync + 'static,
{
    let started = Instant::now();
    let addrs = resolve(endpoint);
    // One budget for the whole endpoint, raced across its addresses: a host
    // with A and AAAA records must not get 5s twice, and a hanging first
    // address must not starve a working later one.
    let reachable = connect_first_reachable_with(addrs, cancel, connect_timeout, connect);
    (reachable, started.elapsed())
}

fn relay_check_probe_endpoint(endpoint: &str, cancel: &AtomicBool) -> (bool, Duration) {
    relay_check_probe_endpoint_with(
        endpoint,
        cancel,
        RELAY_CHECK_CONNECT_TIMEOUT,
        resolve_endpoint_addrs_for_check,
        |addr, timeout| std::net::TcpStream::connect_timeout(addr, timeout).is_ok(),
    )
}

fn relay_check_probe_pool_with<P>(
    endpoints: &[String],
    cancel: &Arc<AtomicBool>,
    probe: P,
) -> Vec<String>
where
    P: Fn(&str, &AtomicBool) -> (bool, Duration) + Send + Sync + Clone + 'static,
{
    const MAX_RELAY_CHECK_CONCURRENCY: usize = 32;
    let total = endpoints.len();
    if total == 0 {
        return Vec::new();
    }
    let (tx, rx) = mpsc::channel();
    let next_index = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let endpoints = Arc::new(endpoints.to_vec());
    let worker_count = total.min(MAX_RELAY_CHECK_CONCURRENCY);
    for _ in 0..worker_count {
        let tx = tx.clone();
        let cancel = Arc::clone(cancel);
        let probe = probe.clone();
        let next_index = Arc::clone(&next_index);
        let endpoints = Arc::clone(&endpoints);
        spawn_worker(move || {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let index = next_index.fetch_add(1, Ordering::Relaxed);
                let Some(endpoint) = endpoints.get(index) else {
                    return;
                };
                if index < worker_count {
                    let mut remaining = relay_check_stagger_delay(index);
                    while !remaining.is_zero() {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let step = remaining.min(Duration::from_millis(10));
                        std::thread::sleep(step);
                        remaining -= step;
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                }
                let (reachable, _) = probe(endpoint, &cancel);
                let _ = tx.send((endpoint.clone(), reachable));
            }
        });
    }
    drop(tx);
    let deadline = Instant::now() + RELAY_CHECK_POOL_DEADLINE;
    let mut healthy = Vec::new();
    let mut replies = 0;
    while replies < total && Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok((endpoint, true)) => {
                replies += 1;
                healthy.push(endpoint);
            }
            Ok((_, false)) => replies += 1,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    healthy.sort_unstable();
    healthy
}

fn relay_check_probe_pool(endpoints: &[String], cancel: &Arc<AtomicBool>) -> Vec<String> {
    relay_check_probe_pool_with(endpoints, cancel, |endpoint, cancel| {
        relay_check_probe_endpoint(endpoint, cancel)
    })
}

pub fn check_public_croc_relays() -> mpsc::Receiver<Vec<PublicRelayStatus>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let pool = crate::croc_relays::current_pool();
        let relays = pool.relays;
        let esm_relays: Vec<String> = pool
            .esm_relays
            .into_iter()
            .filter(|ep| !relays.iter().any(|pub_ep| pub_ep.eq_ignore_ascii_case(ep)))
            .collect();
        let mut endpoints = relays.clone();
        endpoints.extend(esm_relays.iter().cloned());
        let healthy = relay_check_probe_pool(&endpoints, &Arc::new(AtomicBool::new(false)));
        let mut results: Vec<PublicRelayStatus> = relays
            .into_iter()
            .map(|endpoint| PublicRelayStatus {
                reachable: healthy.contains(&endpoint),
                endpoint,
                is_esm: false,
            })
            .collect();
        for endpoint in esm_relays {
            results.push(PublicRelayStatus {
                reachable: healthy.contains(&endpoint),
                endpoint,
                is_esm: true,
            });
        }
        let _ = tx.send(results);
    });
    rx
}

pub fn check_custom_croc_relay(endpoint: String) -> mpsc::Receiver<Result<bool, String>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let result = match crate::croc_relays::validate_custom_relay_endpoint(&endpoint) {
            Ok(normalized) => {
                let (reachable, _) =
                    relay_check_probe_endpoint(&normalized, &AtomicBool::new(false));
                Ok(reachable)
            }
            Err(error) => Err(error),
        };
        let _ = tx.send(result);
    });
    rx
}

/// Save-time password verification for custom Croc relays. A TCP check cannot
/// distinguish a wrong relay password, so this runs the bundled Croc engine in
/// receive mode against a throwaway room: a wrong password makes the relay
/// answer `bad password` and the process exits, while a correct one joins the
/// room and reaches `waiting for sender...`, which we take as the verdict and
/// stop the probe. The 20s deadline only bounds unreachable/inconclusive relays.
pub const RELAY_PASSWORD_VERIFY_TIMEOUT: Duration = Duration::from_secs(20);

fn classify_custom_relay_password_probe(lines: &[String], exited: bool, password: &str) -> Result<(), String> {
    let lower: Vec<String> = lines.iter().map(|line| line.to_lowercase()).collect();
    if lower.iter().any(|line| line.contains("bad password")) {
        return Err("Relay rejected this password. Check the relay password and try again.".to_string());
    }
    // Control-vs-data port: with DATABEAM_CROC_PROBE_BANNER=1 the engine emits
    // the control handshake banner. A control port answers with its numeric
    // data-port list (e.g. "9010,9011,9012"); a data port answers "ok" because
    // only the first relay port carries the banner. Both complete the password
    // handshake, so without this check a data port would verify and then fail
    // every transfer ("dial tcp: lookup tcp/ok: unknown port").
    if let Some(banner) = lines
        .iter()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed.strip_prefix("DATABEAM_RELAY_BANNER").and_then(|rest| {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    Some(rest)
                } else {
                    None
                }
            })
        })
        .last()
    {
        let banner = banner.trim();
        let is_port_list = !banner.is_empty()
            && banner.split(',').all(|port| {
                let port = port.trim();
                port.parse::<u32>().is_ok_and(|value| (1..=65535).contains(&value))
            });
        if !is_port_list {
            return Err(
                "This appears to be a relay data port, not the control port. Enter the relay control port (the first relay port, e.g. :9009), not a data port."
                    .to_string(),
            );
        }
    }
    // `waiting for sender...` is only printed after the relay control
    // connection (password handshake + room join) has succeeded, so it proves
    // acceptance immediately. The probe always passes `--no-local`, which
    // disables the LAN-discovery goroutine that prints the optimistic
    // `looking for sender...` line in parallel with dialing, before any
    // verdict exists — that line is never accepted as proof.
    if !exited && lower.iter().any(|line| line.contains("waiting for sender")) {
        return Ok(());
    }
    if exited {
        let tail = lines
            .iter()
            .rev()
            .map(|line| line.trim().to_string())
            .find(|line| !line.is_empty())
            .map(|mut line| {
                if !password.is_empty() {
                    line = line.replace(password, "•••");
                }
                if line.chars().count() > 140 {
                    line.chars().take(140).collect()
                } else {
                    line
                }
            })
            .unwrap_or_default();
        if tail.is_empty() {
            Err("Could not verify the relay password: the relay closed the connection. Check the address and network, then try again.".to_string())
        } else {
            Err(format!("Could not verify the relay password. Last relay response: {tail}"))
        }
    } else {
        Err("Could not verify the relay password within 20 seconds. Check the address and network, then try again.".to_string())
    }
}

const RELAY_PASSWORD_VERIFY_MAX_OUTPUT_BYTES: usize = 64 * 1024;

fn append_bounded_probe_output(text: &mut String, chunk: &str, max_bytes: usize) {
    let remaining = max_bytes.saturating_sub(text.len());
    if remaining == 0 {
        return;
    }
    if chunk.len() <= remaining {
        text.push_str(chunk);
    } else {
        let mut end = remaining;
        while end > 0 && !chunk.is_char_boundary(end) {
            end -= 1;
        }
        text.push_str(&chunk[..end]);
    }
}

pub fn verify_custom_croc_relay_password(
    endpoint: String,
    password: String,
    binary: String,
) -> (mpsc::Receiver<Result<(), String>>, Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    spawn_worker(move || {
        let result = verify_custom_croc_relay_password_blocking_with_cancel(
            &endpoint,
            &password,
            &binary,
            &cancel_worker,
        );
        let _ = tx.send(result);
    });
    (rx, cancel)
}

#[cfg(test)]
fn verify_custom_croc_relay_password_blocking(endpoint: &str, password: &str, binary: &str) -> Result<(), String> {
    verify_custom_croc_relay_password_blocking_with_cancel(
        endpoint,
        password,
        binary,
        &AtomicBool::new(false),
    )
}

fn verify_custom_croc_relay_password_blocking_with_cancel(
    endpoint: &str,
    password: &str,
    binary: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Verification cancelled.".to_string());
    }
    let endpoint = crate::croc_relays::validate_custom_relay_endpoint(endpoint)?;
    let password = password.trim();
    if binary.trim().is_empty() {
        return Err("Croc engine is unavailable, so the relay password cannot be verified.".to_string());
    }
    let out_dir = std::env::temp_dir().join(format!("databeam-relay-verify-{:x}", rand::random::<u64>()));
    fs::create_dir_all(&out_dir).map_err(|error| format!("Could not verify the relay password: {error}"))?;
    let result = verify_custom_relay_password_with_dir(&endpoint, password, binary, &out_dir, cancel);
    let _ = fs::remove_dir_all(&out_dir);
    result
}

fn verify_custom_relay_password_with_dir(
    endpoint: &str,
    password: &str,
    binary: &str,
    out_dir: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let code = format!("verifyprobe-{:x}", rand::random::<u32>());
    // Reuse the transfer command builder (flags, progress mode, CROC_PASS /
    // CROC_SECRET handling) instead of duplicating its contract here. Progress
    // mode matters: without it croc writes status lines with `\r` and no
    // newline, which readers never see while the process is alive.
    let mut cmd = croc_transfer_command_with_relay_password(
        binary,
        Some(&code),
        Some(endpoint),
        if password.is_empty() { None } else { Some(password) },
        false,
        None,
        None,
        false,
        false,
    );
    if !password.is_empty() {
        cmd.arg("--disable-clipboard");
    }
    // `--no-local` (receive-side, patched engine) skips LAN discovery and the
    // local-probe stage for every endpoint form, single-label hosts included,
    // so `waiting for sender...` is reached only after the password handshake
    // and room join succeed.
    cmd.arg("--no-local");
    // Ask the engine to report the handshake banner so the classifier can
    // reject data ports (banner "ok") even when the password is correct.
    cmd.env("DATABEAM_CROC_PROBE_BANNER", "1");
    cmd.arg("--out").arg(out_dir).stdin(Stdio::null()).current_dir(out_dir);
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Could not verify the relay password: {error}"))?;
    let (chunk_tx, chunk_rx) = mpsc::channel::<String>();
    let mut streams: Vec<Box<dyn Read + Send>> = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        streams.push(Box::new(stdout));
    }
    if let Some(stderr) = child.stderr.take() {
        streams.push(Box::new(stderr));
    }
    for stream in streams {
        let tx = chunk_tx.clone();
        thread::spawn(move || {
            let mut stream = BufReader::new(stream);
            let mut buffer = [0u8; 4096];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => {
                        let _ = tx.send(String::from_utf8_lossy(&buffer[..count]).into_owned());
                    }
                }
            }
        });
    }
    drop(chunk_tx);
    let deadline = Instant::now() + RELAY_PASSWORD_VERIFY_TIMEOUT;
    let mut text = String::new();
    let classify_now = |text: &str, exited: bool| {
        let lines: Vec<String> = text.split(|ch| ch == '\r' || ch == '\n').map(str::to_string).collect();
        classify_custom_relay_password_probe(&lines, exited, password)
    };
    let mut exited = false;
    let mut cancelled = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if contains_ascii_case_insensitive(&text, b"bad password") {
            break;
        }
        if contains_ascii_case_insensitive(&text, b"waiting for sender")
            && matches!(child.try_wait(), Ok(None))
        {
            break;
        }
        match child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) => {}
            Err(_) => {
                exited = true;
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        match chunk_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => append_bounded_probe_output(
                &mut text,
                &chunk,
                RELAY_PASSWORD_VERIFY_MAX_OUTPUT_BYTES,
            ),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    if cancelled {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Verification cancelled.".to_string());
    }
    // Drain output the engine already emitted before classifying: stdout and
    // stderr arrive on separate reader threads, so the handshake banner line
    // can still be in flight when `waiting for sender...` (or process exit)
    // ends the loop. One quiet 100ms window is enough for the banner, which
    // the engine writes before the waiting status, to land in `text`.
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Verification cancelled.".to_string());
        }
        match chunk_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => append_bounded_probe_output(
                &mut text,
                &chunk,
                RELAY_PASSWORD_VERIFY_MAX_OUTPUT_BYTES,
            ),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let probe_result = classify_now(&text, exited);
    let _ = child.kill();
    let _ = child.wait();
    probe_result
}

pub fn check_public_sendme_relay() -> mpsc::Receiver<Result<Vec<String>, String>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let result = shared_tokio_runtime()
            .and_then(|runtime| runtime.block_on(sendme_native::check_public_relay()).map_err(|error| error.to_string()));
        let _ = tx.send(result);
    });
    rx
}

// Transfer probes launch one worker per relay, so the whole capped 64-relay
// pool runs in a single wave. Keep one wave's budget above the slowest probe:
// the 8s DNS fallback plus a 3s connect window. Settings checks retain their
// separate staggered policy above.
const CROC_TRANSFER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CROC_TRANSFER_POOL_DEADLINE: Duration = Duration::from_millis(11_500);

fn tcp_connect_first_reachable_with<R, C>(
    endpoint: &str,
    cancel: &AtomicBool,
    timeout: Duration,
    resolve: R,
    connect: C,
) -> (bool, Duration)
where
    R: FnOnce(&str) -> Vec<SocketAddr>,
    C: Fn(&SocketAddr, Duration) -> bool + Send + Sync + 'static,
{
    let started = Instant::now();
    let addrs = resolve(endpoint);
    // One connect budget for the whole endpoint, raced across its addresses: a
    // relay publishing both A and AAAA records must still fit its 3s connect
    // window so an 8s DNS fallback + connect lands inside the 11.5s pool
    // deadline, and a blackholed IPv4 must not starve a working IPv6.
    let reachable = connect_first_reachable_with(addrs, cancel, timeout, connect);
    (reachable, started.elapsed())
}

fn tcp_connect_first_reachable_timed(
    endpoint: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> (bool, Duration) {
    tcp_connect_first_reachable_with(
        endpoint,
        cancel,
        timeout,
        resolve_endpoint_addrs,
        |addr, remaining| std::net::TcpStream::connect_timeout(addr, remaining).is_ok(),
    )
}

fn probe_public_croc_relays_with<P>(
    relays: Vec<String>,
    cancel: &Arc<AtomicBool>,
    connect_timeout: Duration,
    pool_deadline: Duration,
    probe: P,
) -> Vec<String>
where
    P: Fn(&str, &AtomicBool, Duration) -> (bool, Duration) + Send + Sync + 'static,
{
    let total = relays.len();
    let (tx, rx) = mpsc::channel();
    let probe = Arc::new(probe);
    for endpoint in relays {
        let tx = tx.clone();
        let cancel = cancel.clone();
        let probe = Arc::clone(&probe);
        spawn_worker(move || {
            let (reachable, elapsed) = probe(&endpoint, &cancel, connect_timeout);
            let _ = tx.send((endpoint, reachable, elapsed));
        });
    }
    drop(tx);
    let deadline = Instant::now() + pool_deadline;
    let mut healthy = Vec::new();
    let mut min_healthy_elapsed = None::<Duration>;
    let mut replies = 0;
    while replies < total && Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok((relay, reachable, elapsed)) => {
                replies += 1;
                if reachable {
                    healthy.push(relay);
                    min_healthy_elapsed = Some(min_healthy_elapsed.map_or(elapsed, |best| best.min(elapsed)));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    if !healthy.is_empty() && min_healthy_elapsed.is_some_and(|best| best >= SLOW_LINK_PROBE_THRESHOLD) {
        record_slow_network_link();
    }
    healthy.sort_unstable();
    healthy
}

fn probe_public_croc_relays(cancel: &Arc<AtomicBool>) -> Vec<String> {
    probe_public_croc_relays_with(
        public_croc_relays(),
        cancel,
        CROC_TRANSFER_CONNECT_TIMEOUT,
        CROC_TRANSFER_POOL_DEADLINE,
        tcp_connect_first_reachable_timed,
    )
}

fn fastest_public_compat_relay_with<P>(
    candidates: Vec<String>,
    cancel: &Arc<AtomicBool>,
    connect_timeout: Duration,
    pool_deadline: Duration,
    probe: P,
) -> Option<String>
where
    P: Fn(&str, &AtomicBool, Duration) -> (bool, Duration) + Send + Sync + 'static,
{
    let total = candidates.len();
    if total == 0 || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let probe = Arc::new(probe);
    for endpoint in candidates {
        let tx = tx.clone();
        let cancel = cancel.clone();
        let probe = Arc::clone(&probe);
        spawn_worker(move || {
            let (reachable, elapsed) = probe(&endpoint, &cancel, connect_timeout);
            let _ = tx.send((endpoint, reachable, elapsed));
        });
    }
    drop(tx);
    let deadline = Instant::now() + pool_deadline;
    let mut replies = 0;
    while replies < total && Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok((relay, true, elapsed)) => {
                if elapsed >= SLOW_LINK_PROBE_THRESHOLD {
                    record_slow_network_link();
                }
                return Some(relay);
            }
            Ok((_, false, _)) => replies += 1,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

fn fastest_public_compat_relay(cancel: &Arc<AtomicBool>) -> Option<String> {
    fastest_public_compat_relay_with(
        crate::croc_relays::current_pool().compat_intersection_relays().to_vec(),
        cancel,
        CROC_TRANSFER_CONNECT_TIMEOUT,
        CROC_TRANSFER_POOL_DEADLINE,
        tcp_connect_first_reachable_timed,
    )
}

fn fastest_browser_croc_code_with_probe(
    cancel: &Arc<AtomicBool>,
    pick_fastest: impl FnOnce(&Arc<AtomicBool>) -> Option<String>,
) -> String {
    if let Some(fastest) = pick_fastest(cancel) {
        if let Some(code) = replacement_croc_code("", &fastest) {
            return code;
        }
    }
    random_croc_code()
}

pub(crate) fn fastest_browser_croc_code(cancel: &Arc<AtomicBool>) -> String {
    fastest_browser_croc_code_with_probe(cancel, fastest_public_compat_relay)
}

fn replacement_croc_code(old: &str, relay: &str) -> Option<String> {
    let suffix = if has_easy_sendme_wire_suffix(old) { "-esm" } else { "" };
    let pool = crate::croc_relays::current_pool();
    if pool.can_satisfy_all_compat(relay) {
        if let Some(code) = (0..4096)
            .map(|_| format!("{}{suffix}", raw_random_croc_code()))
            .find(|code| {
                code != old
                    && pool.primary_relay(code) == relay
                    && pool.is_compat_intersection_code(code)
            })
        {
            return Some(code);
        }
    }
    (0..256)
        .map(|_| format!("{}{suffix}", raw_random_croc_code()))
        .find(|code| code != old && pool.primary_relay(code) == relay)
}

pub(crate) fn has_easy_sendme_wire_suffix(code: &str) -> bool {
    code.len().checked_sub(4).and_then(|start| code.get(start..))
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case("-esm"))
}

#[cfg(test)]
fn spawn_croc_transfer(
    initial_code: Option<String>,
    announce_code: bool,
    make_command: impl Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_transfer_with_probe(initial_code, announce_code, make_command, resolve_relay, probe_public_croc_relays)
}

#[cfg(test)]
fn spawn_croc_transfer_with_probe(
    initial_code: Option<String>, announce_code: bool,
    make_command: impl Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_prepared_croc_transfer(
        initial_code, announce_code, None, None, move |_, _| Ok(make_command), resolve_relay, probe_relays,
    )
}

pub(crate) type CrocOfferGate = Option<
    Arc<dyn Fn(&Path, &AtomicBool, &AtomicBool) -> Result<CrocOfferAction, String> + Send + Sync>,
>;

fn croc_gate_path_arg(path: &Path) -> Result<String, String> {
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

fn spawn_prepared_croc_transfer<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_with_wait(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        prepare,
        resolve_relay,
        probe_relays,
        Duration::from_secs(6),
    )
}

fn spawn_prepared_croc_transfer_with_wait<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    alternate_relay_wait: Duration,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_inner(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        None,
        prepare,
        resolve_relay,
        probe_relays,
        alternate_relay_wait,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_prepared_croc_transfer_with_network_wait_mode<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    alternate_relay_wait: Duration,
    network_watch: Option<CrocNetworkWatch>,
    easy_sendme: bool,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_inner_with_mode(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        None,
        prepare,
        resolve_relay,
        probe_relays,
        alternate_relay_wait,
        network_watch,
        easy_sendme,
    )
}

type CodePicker = Box<dyn FnOnce(&mpsc::Sender<TransferMsg>, &Arc<AtomicBool>) -> Option<String> + Send>;

#[allow(clippy::too_many_arguments)]
fn spawn_prepared_croc_transfer_inner<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    pick_code: Option<CodePicker>,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    alternate_relay_wait: Duration,
    network_watch: Option<CrocNetworkWatch>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_inner_with_mode(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        pick_code,
        prepare,
        resolve_relay,
        probe_relays,
        alternate_relay_wait,
        network_watch,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_prepared_croc_transfer_inner_with_mode<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    pick_code: Option<CodePicker>,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    alternate_relay_wait: Duration,
    network_watch: Option<CrocNetworkWatch>,
    easy_sendme: bool,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_with_early_refresh_mode(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        pick_code,
        prepare,
        resolve_relay,
        probe_relays,
        move |code| {
            if crate::croc_relays::refresh_pool_early_on_failure() {
                let pool = crate::croc_relays::current_pool();
                Some(if easy_sendme {
                    pool.easy_sendme_receive_candidates(code)
                } else {
                    pool.receive_candidates(code)
                })
            } else {
                None
            }
        },
        alternate_relay_wait,
        network_watch,
        easy_sendme,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_prepared_croc_transfer_with_early_refresh<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    pick_code: Option<CodePicker>,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    early_refresh_candidates: impl Fn(&str) -> Option<Vec<String>> + Send + 'static,
    alternate_relay_wait: Duration,
    network_watch: Option<CrocNetworkWatch>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
    spawn_prepared_croc_transfer_with_early_refresh_mode(
        initial_code,
        announce_code,
        configured_relay,
        offer_gate,
        pick_code,
        prepare,
        resolve_relay,
        probe_relays,
        early_refresh_candidates,
        alternate_relay_wait,
        network_watch,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_prepared_croc_transfer_with_early_refresh_mode<Build>(
    initial_code: Option<String>, announce_code: bool,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    pick_code: Option<CodePicker>,
    prepare: impl FnOnce(&mpsc::Sender<TransferMsg>, &AtomicBool) -> std::io::Result<Build> + Send + 'static,
    resolve_relay: impl Fn(&str) -> Option<String> + Send + 'static,
    probe_relays: impl Fn(&Arc<AtomicBool>) -> Vec<String> + Send + 'static,
    early_refresh_candidates: impl Fn(&str) -> Option<Vec<String>> + Send + 'static,
    alternate_relay_wait: Duration,
    network_watch: Option<CrocNetworkWatch>,
    easy_sendme: bool,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle)
where
    Build: Fn(Option<&str>, Option<&str>) -> Command + Send + 'static,
{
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
        let initial_custom_relay = relay_override.is_some() || env_custom_relay;
        let custom_relay = initial_custom_relay;
        let pool_snapshot = crate::croc_relays::current_pool();
        let mut receive_candidates = if !announce_code && !custom_relay {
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
        let esm_send_candidates = if announce_code && easy_sendme && !custom_relay {
            code.as_deref()
                .map(|c| pool_snapshot.easy_sendme_send_candidates(c))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut esm_send_index = 0usize;
        if easy_sendme && !custom_relay {
            if !announce_code {
                if let (Some(first), Some(c)) = (receive_candidates.first(), code.as_deref()) {
                    if *first != croc_relay_for_code(c) {
                        rotation_relay = Some(
                            resolve_relay(first)
                                .filter(|v| !v.trim().is_empty())
                                .unwrap_or_else(|| first.clone()),
                        );
                    }
                }
            } else if esm_send_candidates.len() > 1 {
                let first = &esm_send_candidates[0];
                rotation_relay = Some(
                    resolve_relay(first)
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| first.clone()),
                );
            }
        }
        let mut candidate_index = 0usize;
        let mut rotation_hops = 0u32;
        let mut candidates_failed = 0usize;
        let mut tried_resolved_relays = std::collections::HashSet::<String>::new();
        let mut last_resolved_relay: Option<String> = None;
        const MAX_ROTATION_HOPS: u32 = 30;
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
        while retry_attempts < 4 {
            if cancel2.load(Ordering::Relaxed) {
                break;
            }
            if !announce_code && !custom_relay && relay_override.is_none() {
                if let Some(active_resolved) = &rotation_relay {
                    last_resolved_relay = Some(active_resolved.clone());
                    if !tried_resolved_relays.insert(active_resolved.clone()) {
                        tried_resolved_relays.clear();
                        tried_resolved_relays.insert(active_resolved.clone());
                    }
                }
            }
            let effective_relay = relay_override.as_deref().or(rotation_relay.as_deref());
            // Endpoint reported once the relay room is joined. ESM attempts
            // keep the old silent behavior (their relay choice is internal).
            // Use `custom_relay` (immutable initial classification) rather than
            // `relay_override.is_some()`, because DNS retry can store a resolved
            // public relay IP in `relay_override`.
            let joined_custom_relay = custom_relay;
            let joined_relay = effective_relay.map(str::to_owned).or_else(|| {
                if custom_relay || easy_sendme {
                    None
                } else {
                    code.as_deref().map(croc_relay_for_code)
                }
            });
            let mut cmd = make_command(code.as_deref(), effective_relay);
            let mut child = match cmd.spawn() {
                Ok(child) => child,
                Err(error) => {
                    let _ = tx.send(TransferMsg::Error(format!("Failed to start croc: {error}")));
                    return;
                }
            };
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
                spawn_worker_join(move || {
                    if is_stdout && !announce_code {
                        // Croc writes the exact text payload to stdout, while
                        // transfer status/prompts use stderr. Do not split,
                        // trim, strip ANSI, or interpret message text as logs.
                        let mut reader = reader;
                        let mut bytes = Vec::new();
                        if let Err(error) = reader.read_to_end(&mut bytes) {
                            output.lock().unwrap_or_else(|e| e.into_inner()).stdout_read_error =
                                Some(format!("Read Croc text: {error}"));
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
                                        peer_joined.store(true, Ordering::Release);
                                        waiting_for_sender.store(false, Ordering::Release);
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
                                    transfer_watch.lock().unwrap_or_else(|e| e.into_inner()).enter_gate();
                                    let (resp_tx, resp_rx) = mpsc::channel();
                                    let _ = tx.send(TransferMsg::CrocSasPrompt {
                                        words,
                                        session,
                                        responder: Arc::new(std::sync::Mutex::new(Some(resp_tx))),
                                    });
                                    let approved = loop {
                                        if cancel.load(Ordering::Relaxed) || child_exited.load(Ordering::Relaxed) {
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
                                if let Some(offer_arg) = line.trim().strip_prefix("DATABEAM_OFFER_V1 ") {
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
            let should_rotate_candidates = receive_candidates.len() > 1
                && rotation_hops < MAX_ROTATION_HOPS
                && relay_override.is_none();
            let watch_fast_fail = network_watch
                .as_ref()
                .is_some_and(|watch| watch.fast_fail_on_network_change);
            let status = if should_rotate_candidates || watch_fast_fail {
                let mut waiting_since: Option<Instant> = None;
                loop {
                    if cancel2.load(Ordering::Relaxed) {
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
                                    let _ = child.kill();
                                    break child.wait();
                                }
                            }
                            if should_rotate_candidates {
                                if peer_joined.load(Ordering::Acquire) {
                                    waiting_since = None;
                                } else if !checked_no_distinct_relay && waiting_for_sender.load(Ordering::Acquire) {
                                    let start = waiting_since.get_or_insert_with(Instant::now);
                                    if start.elapsed() >= alternate_relay_wait
                                        && !peer_joined.load(Ordering::Acquire)
                                    {
                                        if last_resolved_relay.is_none() {
                                            let current = &receive_candidates[candidate_index];
                                            let current_resolved = resolve_relay(current)
                                                .filter(|v| !v.trim().is_empty())
                                                .unwrap_or_else(|| current.clone());
                                            tried_resolved_relays.insert(current_resolved.clone());
                                            last_resolved_relay = Some(current_resolved);
                                        }
                                        if let Some(target) = next_distinct_relay_candidate(
                                            &receive_candidates,
                                            candidate_index,
                                            &tried_resolved_relays,
                                            last_resolved_relay.as_deref(),
                                            &resolve_relay,
                                        ) {
                                            pending_next_rotation = Some(target);
                                            rotated_this_attempt = true;
                                            let _ = child.kill();
                                            break child.wait();
                                        } else {
                                            checked_no_distinct_relay = true;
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
                if last_resolved_relay.is_none() {
                    let current = &receive_candidates[candidate_index];
                    let current_resolved = resolve_relay(current)
                        .filter(|v| !v.trim().is_empty())
                        .unwrap_or_else(|| current.clone());
                    tried_resolved_relays.insert(current_resolved.clone());
                    last_resolved_relay = Some(current_resolved);
                }
                if let Some((next_index, next_resolved)) = next_distinct_relay_candidate(
                    &receive_candidates,
                    candidate_index,
                    &tried_resolved_relays,
                    last_resolved_relay.as_deref(),
                    &resolve_relay,
                ) {
                    let prev = &receive_candidates[candidate_index];
                    candidate_index = next_index;
                    let next = &receive_candidates[candidate_index];
                    candidates_failed += 1;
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
                let next_resolved = resolve_relay(next)
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or_else(|| next.clone());
                rotation_relay = Some(next_resolved);
                let _ = tx.send(TransferMsg::Output(format!(
                    "Dedicated EasySendMe relay {prev} unavailable; falling back to public Croc relay {next}…"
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
            if !announce_code
                && !initial_custom_relay
                && !output.payload_started
                && !early_refresh_attempted
                && crate::croc_relays::is_receive_mismatch_or_not_found_error(&error)
            {
                if let Some(active_code) = code.as_deref() {
                    early_refresh_attempted = true;
                    if let Some(updated_candidates) = early_refresh_candidates(active_code) {
                        if last_resolved_relay.is_none() && !receive_candidates.is_empty() {
                            let current = &receive_candidates[candidate_index];
                            let current_resolved = resolve_relay(current)
                                .filter(|v| !v.trim().is_empty())
                                .unwrap_or_else(|| current.clone());
                            tried_resolved_relays.insert(current_resolved.clone());
                            last_resolved_relay = Some(current_resolved);
                        }
                        let first_new_index = receive_candidates.len();
                        for candidate in updated_candidates {
                            if !receive_candidates.iter().any(|existing| existing == &candidate) {
                                receive_candidates.push(candidate);
                            }
                        }
                        if let Some((next_index, next_resolved)) =
                            (first_new_index..receive_candidates.len()).find_map(|idx| {
                                let ep = &receive_candidates[idx];
                                let resolved = resolve_relay(ep)
                                    .filter(|v| !v.trim().is_empty())
                                    .unwrap_or_else(|| ep.clone());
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

#[cfg(test)]
pub fn croc_send(
    opts: CrocSendOptions,
    binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    croc_send_with_duplicate_filter(opts, binary_path, false, None)
}

pub fn croc_send_with_duplicate_filter(
    opts: CrocSendOptions, binary_path: &str, skip_duplicates: bool,
    relay: Option<String>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    croc_send_with_mode(opts, binary_path, skip_duplicates, relay, false)
}

pub fn croc_send_with_mode(
    opts: CrocSendOptions, binary_path: &str, skip_duplicates: bool,
    relay: Option<String>, browser_send: bool,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    croc_send_with_mode_and_wait(opts, binary_path, skip_duplicates, relay, browser_send, None)
}

pub fn croc_send_with_mode_and_wait(
    opts: CrocSendOptions, binary_path: &str, skip_duplicates: bool,
    relay: Option<String>, browser_send: bool, reconnect_timeout: Option<Duration>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    croc_send_with_mode_and_network_wait(
        opts,
        binary_path,
        skip_duplicates,
        relay,
        browser_send,
        reconnect_timeout,
        None,
    )
}

fn croc_send_command(
    binary: &str,
    opts: &CrocSendOptions,
    paths: &[PathBuf],
    code: Option<&str>,
    relay: Option<&str>,
    reconnect_timeout: Option<Duration>,
    text_file: Option<&Path>,
) -> Command {
    let has_relay_password = relay.is_some()
        && opts
            .relay_password
            .as_deref()
            .is_some_and(|password| !password.trim().is_empty());
    let mut cmd = croc_transfer_command_with_relay_password(
        binary,
        code,
        relay,
        opts.relay_password.as_deref(),
        opts.confirm_sas,
        opts.sas_resume_token.as_deref(),
        reconnect_timeout,
        opts.local_vpn,
        opts.allow_peer_vpn_wait,
    );
    if opts.disable_clipboard || has_relay_password {
        cmd.arg("--disable-clipboard");
    }
    cmd.arg("send");
    if opts.text_mode {
        if let Some(path) = text_file {
            cmd.arg("--text").arg("-");
            cmd.env("DATABEAM_CROC_TEXT_FILE", path);
        }
    } else {
        cmd.args(opts.route_preference.file_arguments());
        cmd.env("DATABEAM_CROC_FILE_DIGEST", "1");
        // Stop option parsing so a filename beginning with '-' is a path.
        cmd.arg("--").args(paths);
    }
    cmd
}

pub fn croc_send_with_mode_and_network_wait(
    mut opts: CrocSendOptions, binary_path: &str, skip_duplicates: bool,
    relay: Option<String>, browser_send: bool, reconnect_timeout: Option<Duration>,
    network_watch: Option<CrocNetworkWatch>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let binary = binary_path.to_owned();
    let (initial_code, pick_code, configured_relay): (Option<String>, Option<CodePicker>, Option<String>) =
        if browser_send {
            opts.easy_sendme = false;
            opts.relay_password = None;
            let picker: CodePicker = Box::new(|tx, cancel| {
                let _ = tx.send(TransferMsg::Output("Selecting fastest Croc relay…".to_string()));
                Some(fastest_browser_croc_code(cancel))
            });
            (None, Some(picker), None)
        } else {
            let effective_relay = if opts.easy_sendme {
                relay.filter(|ep| crate::croc_relays::is_loopback_relay_endpoint(ep))
            } else {
                relay
            };
            if opts.easy_sendme {
                opts.relay_password = None;
            }
            (
                Some(opts.custom_code.clone().unwrap_or_else(random_croc_code)),
                None,
                effective_relay,
            )
        };
    let easy_sendme = opts.easy_sendme && !browser_send;
    spawn_prepared_croc_transfer_inner_with_mode(
        initial_code,
        true,
        configured_relay,
        None,
        pick_code,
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
                    reconnect_timeout,
                    text_file.as_ref().map(|file| file.path()),
                )
            })
        },
        resolve_croc_relay,
        probe_public_croc_relays,
        Duration::from_secs(6),
        network_watch,
        easy_sendme,
    )
}

fn without_duplicate_send_files(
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

pub fn croc_receive(
    opts: CrocReceiveOptions,
    binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive(opts, binary_path, None, None, None, None)
}

/// Returns the next candidate index and resolved endpoint that does not share
/// an IP:port with the immediately preceding attempt (`last_resolved`).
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

pub fn croc_alternate_relay_wait(easy_sendme: bool, wait_duration: Duration) -> Duration {
    if wait_duration >= Duration::from_secs(30) {
        Duration::from_secs(10)
    } else if easy_sendme {
        Duration::from_millis(3500)
    } else {
        Duration::from_secs(6)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn croc_receive_working_with_timeouts(
    opts: CrocReceiveOptions,
    binary_path: &str,
    offer: PathBuf,
    replacement_code: bool,
    review_changes: bool,
    relay: Option<String>,
    offer_gate: CrocOfferGate,
    alternate_relay_wait: Duration,
    reconnect_timeout: Option<Duration>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    croc_receive_working_with_network_timeouts(
        opts,
        binary_path,
        offer,
        replacement_code,
        review_changes,
        relay,
        offer_gate,
        alternate_relay_wait,
        reconnect_timeout,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn croc_receive_working_with_network_timeouts(
    opts: CrocReceiveOptions,
    binary_path: &str,
    offer: PathBuf,
    replacement_code: bool,
    review_changes: bool,
    relay: Option<String>,
    offer_gate: CrocOfferGate,
    alternate_relay_wait: Duration,
    reconnect_timeout: Option<Duration>,
    network_watch: Option<CrocNetworkWatch>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive_with_timeouts(
        opts,
        binary_path,
        None,
        Some((offer, replacement_code, review_changes)),
        relay,
        offer_gate,
        alternate_relay_wait,
        reconnect_timeout,
        network_watch,
    )
}

/// EasySendMe exchanges its ticket as Croc text. Croc still opens a receive
/// root for text, so keep a private directory alive until that child exits.
/// The system temp root itself need not grant directory-read access on Windows.
pub fn croc_receive_ticket(
    code: String,
    binary_path: &str,
    relay: Option<String>,
    confirm_sas: bool,
) -> Result<(mpsc::Receiver<TransferMsg>, ProcessHandle), String> {
    croc_receive_ticket_with_wait(code, binary_path, relay, confirm_sas, Duration::from_secs(6))
}

pub fn croc_receive_ticket_with_wait(
    code: String,
    binary_path: &str,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: Duration,
) -> Result<(mpsc::Receiver<TransferMsg>, ProcessHandle), String> {
    croc_receive_ticket_with_timeouts(code, binary_path, relay, confirm_sas, alternate_relay_wait, None)
}

pub fn croc_receive_ticket_with_timeouts(
    code: String,
    binary_path: &str,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: Duration,
    reconnect_timeout: Option<Duration>,
) -> Result<(mpsc::Receiver<TransferMsg>, ProcessHandle), String> {
    croc_receive_ticket_with_vpn_timeouts(
        code,
        binary_path,
        relay,
        confirm_sas,
        alternate_relay_wait,
        reconnect_timeout,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn croc_receive_ticket_with_vpn_timeouts(
    code: String,
    binary_path: &str,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: Duration,
    reconnect_timeout: Option<Duration>,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
) -> Result<(mpsc::Receiver<TransferMsg>, ProcessHandle), String> {
    let parent = dirs::cache_dir().unwrap_or_else(std::env::temp_dir)
        .join("databeam").join("ticket-receive");
    fs::create_dir_all(&parent)
        .map_err(|error| format!("Create ticket cache folder: {error}"))?;
    let directory = tempfile::Builder::new()
        .prefix("databeam-ticket-")
        .tempdir_in(parent)
        .map_err(|error| format!("Create ticket receive folder: {error}"))?;
    Ok(spawn_croc_receive_with_timeouts(
        CrocReceiveOptions {
            code,
            output_dir: None,
            confirm_sas,
            sas_resume_token: None,
            local_vpn,
            allow_peer_vpn_wait,
            relay_password: None,
            easy_sendme: true,
        },
        binary_path,
        Some(directory),
        None,
        relay.filter(|ep| crate::croc_relays::is_loopback_relay_endpoint(ep)),
        None,
        alternate_relay_wait,
        reconnect_timeout,
        None,
    ))
}

fn spawn_croc_receive(
    opts: CrocReceiveOptions,
    binary_path: &str,
    ticket_directory: Option<tempfile::TempDir>,
    managed: Option<(PathBuf, bool, bool)>,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive_with_wait(
        opts,
        binary_path,
        ticket_directory,
        managed,
        configured_relay,
        offer_gate,
        Duration::from_secs(6),
    )
}

fn spawn_croc_receive_with_wait(
    opts: CrocReceiveOptions,
    binary_path: &str,
    ticket_directory: Option<tempfile::TempDir>,
    managed: Option<(PathBuf, bool, bool)>,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    alternate_relay_wait: Duration,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_croc_receive_with_timeouts(
        opts,
        binary_path,
        ticket_directory,
        managed,
        configured_relay,
        offer_gate,
        alternate_relay_wait,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_croc_receive_with_timeouts(
    opts: CrocReceiveOptions,
    binary_path: &str,
    ticket_directory: Option<tempfile::TempDir>,
    managed: Option<(PathBuf, bool, bool)>,
    configured_relay: Option<String>,
    offer_gate: CrocOfferGate,
    alternate_relay_wait: Duration,
    reconnect_timeout: Option<Duration>,
    network_watch: Option<CrocNetworkWatch>,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let binary = binary_path.to_owned();
    let app_directory = std::env::current_dir().ok();
    let has_gate = offer_gate.is_some();
    let easy_sendme = opts.easy_sendme;
    let effective_relay = if easy_sendme {
        configured_relay.filter(|ep| crate::croc_relays::is_loopback_relay_endpoint(ep))
    } else {
        configured_relay
    };
    let relay_password = if easy_sendme {
        None
    } else {
        opts.relay_password.clone()
    };
    spawn_prepared_croc_transfer_with_network_wait_mode(
        Some(opts.code),
        false,
        effective_relay,
        offer_gate,
        move |_, _| Ok(move |code: Option<&str>, relay: Option<&str>| {
            let mut cmd = croc_transfer_command_with_relay_password(
                &binary,
                code,
                relay,
                relay_password.as_deref(),
                opts.confirm_sas,
                opts.sas_resume_token.as_deref(),
                reconnect_timeout,
                opts.local_vpn,
                opts.allow_peer_vpn_wait,
            );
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
            if let Some((offer, replacement_code, review_changes)) = &managed {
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
        alternate_relay_wait,
        network_watch,
        easy_sendme,
    )
}

// ── Sendme Send ────────────────────────────────────────────────────

pub fn sendme_send(
    opts: SendmeSendOptions,
    binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    sendme_send_with_duplicate_filter(opts, binary_path, false)
}

pub fn sendme_send_with_duplicate_filter(
    opts: SendmeSendOptions, _binary_path: &str, skip_duplicates: bool,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_sendme_sender(opts, skip_duplicates, NativeRelayModeOption::Default)
}

fn spawn_sendme_sender(
    opts: SendmeSendOptions,
    skip_duplicates: bool,
    relay_mode: NativeRelayModeOption,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));

    spawn_worker(move || {
        let _ = tx.send(TransferMsg::Started);
        let paths = if skip_duplicates {
            match without_duplicate_send_files(opts.paths, &tx, &cancel2) {
                Ok(paths) => paths,
                Err(error) => {
                    let _ = tx.send(TransferMsg::Error(error.to_string()));
                    return;
                }
            }
        } else {
            opts.paths
        };
        let sender_blob_dir = sender_blob_base_dir(opts.blob_dir.as_deref());
        let payload_root_name = match derive_payload_root_name(&paths, &cancel2) {
            Ok(name) => name,
            Err(e) => {
                let message = if cancel2.load(Ordering::Relaxed) {
                    "Transfer cancelled".into()
                } else {
                    format!("Failed to prepare payload: {e}")
                };
                let _ = tx.send(TransferMsg::Error(message));
                return;
            }
        };

        let runtime = match shared_tokio_runtime() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(e));
                return;
            }
        };

        let (evt_tx, evt_rx) = mpsc::channel::<NativeSendmeEvent>();
        let app_handle: NativeSendmeAppHandle = Some(Arc::new(NativeSendmeEmitter::new(evt_tx)));
        let preparation = runtime.spawn(native_sendme_start_share(
            paths,
            payload_root_name,
            NativeSendOptions {
                relay_mode,
                ticket_type: NativeAddrInfoOptions::RelayAndAddresses,
                magic_ipv4_addr: None,
                magic_ipv6_addr: None,
                blob_dir: sender_blob_dir.clone(),
                jobs: None,
                cancel: Some(cancel2.clone()),
                complete_on_first_receiver: opts.one_shot,
                local_vpn: opts.local_vpn,
                local_vpn_flag: opts.local_vpn_flag,
            },
            app_handle,
        ));

        // Forward hashing events while start_share is running, not after it returns.
        let mut early_events = std::collections::VecDeque::new();
        while !preparation.is_finished() {
            match evt_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(NativeSendmeEvent::PreparationProgress(progress)) => {
                    let _ = tx.send(TransferMsg::PreparationProgress(progress));
                }
                Ok(event) => early_events.push_back(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        while let Ok(event) = evt_rx.try_recv() {
            match event {
                NativeSendmeEvent::PreparationProgress(progress) => {
                    let _ = tx.send(TransferMsg::PreparationProgress(progress));
                }
                event => early_events.push_back(event),
            }
        }
        let share = runtime
            .block_on(preparation)
            .map_err(|error| format!("Preparation task stopped: {error}"))
            .and_then(|result| result.map_err(|error| format!("{error:#}")));
        let share = match share {
            Ok(result) => result,
            Err(e) => {
                let message = if cancel2.load(Ordering::Relaxed) {
                    "Transfer cancelled".into()
                } else {
                    format!("Failed to start sendme: {e}")
                };
                let _ = tx.send(TransferMsg::Error(message));
                return;
            }
        };

        if !cancel2.load(Ordering::Relaxed) {
            let _ = tx.send(TransferMsg::Code(share.ticket.clone()));
            let _ = tx.send(TransferMsg::Output(format!(
                "imported {} native, {}",
                share.entry_type,
                format_size_unit(share.size)
            )));
            let _ = tx.send(TransferMsg::Output(format!(
                "sendme receive {}",
                share.ticket
            )));
            let _ = tx.send(TransferMsg::WaitingForReceiver);
        }
        let mut last_progress_emit = Instant::now();
        let mut last_request_emit = Instant::now();
        let mut waiting_for_new_connection = false;
        let mut waiting_seen_zero_connections = false;
        let mut cycle = SenderCycleState::default();
        let mut route_tracker = SenderRouteTracker::default();

        loop {
            if cancel2.load(Ordering::Relaxed) {
                let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                break;
            }

            match early_events
                .pop_front()
                .map(Ok)
                .unwrap_or_else(|| evt_rx.recv_timeout(Duration::from_millis(150)))
            {
                Ok(NativeSendmeEvent::PreparationProgress(_)) => {}
                Ok(NativeSendmeEvent::SendRoute(route_evt)) => {
                    if !opts.one_shot
                        && waiting_for_new_connection
                        && matches!(
                            route_evt.route,
                            NativeSenderRouteValue::Unknown | NativeSenderRouteValue::Closed
                        )
                    {
                        continue;
                    }
                    if let Some(route) = route_tracker.update(route_evt) {
                        let _ = tx.send(TransferMsg::SendmeRoute(Some(route)));
                    }
                }
                Ok(NativeSendmeEvent::PeerVpn(vpn)) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                Ok(NativeSendmeEvent::TransferStarted) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    if !cycle.activity_emitted {
                        let _ = tx.send(TransferMsg::SenderTransferActivity);
                        cycle.activity_emitted = true;
                        let _ = tx.send(TransferMsg::Progress(0.0));
                    }
                }
                Ok(NativeSendmeEvent::TransferProgress {
                    done,
                    total,
                    speed_bps,
                }) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    if !cycle.activity_emitted {
                        let _ = tx.send(TransferMsg::SenderTransferActivity);
                        cycle.activity_emitted = true;
                    }

                    let current_total = total.max(1);
                    let aggregate_done = done.min(current_total);
                    cycle.last_seen_total = current_total;
                    cycle.last_seen_speed_bps = speed_bps;

                    let progress = (aggregate_done as f32 / current_total as f32).clamp(0.0, 1.0);
                    if cycle.should_emit_progress(progress) {
                        cycle.progress_max = cycle.progress_max.max(progress);
                        cycle.last_progress_emit = Some(std::time::Instant::now());
                        let _ = tx.send(TransferMsg::SendmeSenderProgress {
                            done: aggregate_done,
                            total: current_total,
                            speed_bps,
                        });
                    }

                    let should_log = aggregate_done > cycle.last_logged_done || aggregate_done == 0;
                    if should_log && last_progress_emit.elapsed() >= Duration::from_millis(200) {
                        let line = format!(
                            "[3/4] Uploading ... {} / {} {}",
                            format_size_unit(aggregate_done),
                            format_size_unit(current_total),
                            format_speed_unit(speed_bps)
                        );
                        let _ = tx.send(TransferMsg::Output(line));
                        cycle.last_logged_done = aggregate_done;
                        last_progress_emit = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::SenderRequestStarted(started)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    if !cycle.activity_emitted {
                        let _ = tx.send(TransferMsg::SenderTransferActivity);
                        cycle.activity_emitted = true;
                    }

                    let key = (started.connection_id, started.request_id);
                    if let Some(mut prev) = cycle.requests.remove(&key) {
                        prev.done_bytes = prev.total_bytes;
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(&prev)));
                    }
                    let state = SenderRequestRenderState {
                        _endpoint_id: started.endpoint_id,
                        _connection_id: started.connection_id,
                        _request_id: started.request_id,
                        _item_index: started.item_index,
                        hash_short: started.hash_short,
                        total_bytes: started.total_bytes.max(1),
                        done_bytes: 0,
                        started_at: Instant::now(),
                    };
                    let line = format_sender_request_line(&state);
                    cycle.requests.insert(key, state);
                    let _ = tx.send(TransferMsg::Output(line));
                }
                Ok(NativeSendmeEvent::SenderRequestProgress(progress_evt)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    if !cycle.activity_emitted {
                        let _ = tx.send(TransferMsg::SenderTransferActivity);
                        cycle.activity_emitted = true;
                    }

                    let key = (progress_evt.connection_id, progress_evt.request_id);
                    let state = cycle
                        .requests
                        .entry(key)
                        .or_insert_with(|| SenderRequestRenderState {
                            _endpoint_id: "?".to_string(),
                            _connection_id: progress_evt.connection_id,
                            _request_id: progress_evt.request_id,
                            _item_index: 0,
                            hash_short: "?".to_string(),
                            total_bytes: progress_evt.done_bytes.max(1),
                            done_bytes: 0,
                            started_at: Instant::now(),
                        });
                    let next_done = progress_evt.done_bytes.min(state.total_bytes);
                    state.done_bytes = state.done_bytes.max(next_done);

                    if state.done_bytes == state.total_bytes
                        || state.done_bytes == 0
                        || last_request_emit.elapsed() >= Duration::from_millis(90)
                    {
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(state)));
                        last_request_emit = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::SenderRequestCompleted(completed_evt)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    let key = (completed_evt.connection_id, completed_evt.request_id);
                    if let Some(mut state) = cycle.requests.remove(&key) {
                        state.done_bytes = state.total_bytes;
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(&state)));
                    }
                }
                Ok(NativeSendmeEvent::ActiveConnectionCount(count)) => {
                    let _ = tx.send(TransferMsg::ActiveTransfers(count));
                    if !opts.one_shot && waiting_for_new_connection {
                        if count == 0 {
                            waiting_seen_zero_connections = true;
                        } else if waiting_seen_zero_connections {
                            waiting_for_new_connection = false;
                            waiting_seen_zero_connections = false;
                            if !cycle.activity_emitted {
                                let _ = tx.send(TransferMsg::SenderTransferActivity);
                                cycle.activity_emitted = true;
                            }
                        }
                        continue;
                    }
                    if count > 0 {
                        if !cycle.activity_emitted {
                            let _ = tx.send(TransferMsg::SenderTransferActivity);
                            cycle.activity_emitted = true;
                        }
                    }
                }
                Ok(NativeSendmeEvent::TransferCompleted) => {
                    if cycle.last_seen_total > 0 {
                        let final_line = format!(
                            "[3/4] Uploading ... {} / {} {}",
                            format_size_unit(cycle.last_seen_total),
                            format_size_unit(cycle.last_seen_total),
                            format_speed_unit(cycle.last_seen_speed_bps)
                        );
                        let _ = tx.send(TransferMsg::Output(final_line));
                    }
                    let _ = tx.send(TransferMsg::Progress(1.0));
                    let _ = tx.send(TransferMsg::Output(
                        "finished sending to client".to_string(),
                    ));
                    if opts.one_shot {
                        let _ = tx.send(TransferMsg::PeerDisconnected);
                        break;
                    } else {
                        let _ = tx.send(TransferMsg::WaitingForReceiver);
                        waiting_for_new_connection = true;
                        // The native sender has already drained this cycle. The next
                        // receiver can start directly with a payload request.
                        waiting_seen_zero_connections = true;
                        cycle.reset();
                        route_tracker.reset();
                    }
                }
                Ok(NativeSendmeEvent::TransferInterrupted) if opts.one_shot => {
                    cycle.reset();
                    route_tracker.reset();
                    let _ = tx.send(TransferMsg::ReceiverDisconnected);
                }
                Ok(NativeSendmeEvent::TransferFailed | NativeSendmeEvent::TransferInterrupted) => {
                    if opts.one_shot {
                        // Written/queued byte counts are not proof of delivery.
                        // Never turn an explicit provider failure into a peer
                        // disconnect that the UI may interpret as success.
                        let _ = tx.send(TransferMsg::Error(
                            "Sendme transfer failed on sender side".to_string(),
                        ));
                        break;
                    } else {
                        if waiting_for_new_connection {
                            continue;
                        }
                        let _ = tx.send(TransferMsg::Output(
                            "sender cycle ended unexpectedly; waiting for receiver".to_string(),
                        ));
                        let _ = tx.send(TransferMsg::WaitingForReceiver);
                        waiting_for_new_connection = true;
                        waiting_seen_zero_connections = false;
                        cycle.reset();
                        route_tracker.reset();
                        continue;
                    }
                }
                Ok(NativeSendmeEvent::ReceiveStarted)
                | Ok(NativeSendmeEvent::ReceiveReadingMetadata)
                | Ok(NativeSendmeEvent::ReceiveRoute(_))
                | Ok(NativeSendmeEvent::ReceiveProgress { .. })
                | Ok(NativeSendmeEvent::ReceiveCompleted)
                | Ok(NativeSendmeEvent::ReceiveOutput { .. })
                | Ok(NativeSendmeEvent::ReceiveExportStarted)
                | Ok(NativeSendmeEvent::ReceiveExportProgress { .. }) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if opts.one_shot {
                        let _ = tx.send(TransferMsg::Error(
                            "Sender event stream ended before delivery was confirmed".to_string(),
                        ));
                        break;
                    } else {
                        if waiting_for_new_connection {
                            // Dead channel: recv_timeout returns Disconnected
                            // immediately forever, and no event can clear this
                            // flag. Park briefly each pass so the loop head's
                            // cancel check stays responsive without spinning.
                            thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                        let _ = tx.send(TransferMsg::Output(
                            "sender event stream ended; waiting for receiver".to_string(),
                        ));
                        let _ = tx.send(TransferMsg::WaitingForReceiver);
                        waiting_for_new_connection = true;
                        waiting_seen_zero_connections = false;
                        cycle.reset();
                        thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                }
            }
        }

        // Join the endpoint and store before releasing the cache's file handles.
        runtime.block_on(async {
            let _ = share.router.shutdown().await;
        });
        let share_dir = share.blobs_data_dir.clone();
        drop(share);
        remove_dir_sync_with_retries(&share_dir);
        // A cancelled transfer must never clean a different sender's new cache.
        if !cancel2.load(Ordering::Relaxed) {
            if let Some(blob_base) = sender_blob_dir.as_ref() {
                cleanup_sendme_send_dirs(blob_base);
                cleanup_sendme_temp_artifacts(blob_base);
            }
            cleanup_sendme_send_dirs(&std::env::temp_dir());
            cleanup_sendme_temp_artifacts(&std::env::temp_dir());
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: None })
}
/// Create a deterministic staging directory with all items copied/linked into it for sendme
fn get_dir_size(path: &Path, cancel: &AtomicBool) -> Result<u64, String> {
    let mut budget = u64::MAX;
    get_dir_size_capped(path, cancel, &mut budget)
}

fn get_dir_size_capped(path: &Path, cancel: &AtomicBool, budget: &mut u64) -> Result<u64, String> {
    let mut total = 0;
    if *budget == 0 {
        return Ok(0);
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Transfer cancelled".into());
            }
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                total += get_dir_size_capped(&entry.path(), cancel, budget)?;
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total += m.len();
                }
            }
        }
    }
    Ok(total)
}

fn cleanup_sendme_send_dirs(base_dir: &Path) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(".sendme-send-") {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn cleanup_sendme_temp_artifacts(temp_base: &Path) {
    let Ok(entries) = fs::read_dir(&temp_base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let managed = name.starts_with(".sendme-send-")
            || name.starts_with("databeam_sendme_")
            || name.starts_with("databeam_sendme_recv_");
        if !managed {
            continue;
        }
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(temp_base);
}

// ── Sendme Receive ─────────────────────────────────────────────────

pub fn sendme_receive(
    opts: SendmeReceiveOptions,
    _binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_sendme_receiver(opts, NativeRelayModeOption::Default)
}

fn spawn_sendme_receiver(
    opts: SendmeReceiveOptions,
    relay_mode: NativeRelayModeOption,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));
    let (shutdown, receive_shutdown) = mpsc::channel();

    spawn_worker(move || {
        // Keep this alive until the runtime and store have shut down.
        let _shutdown = shutdown;
        let tx = tx;
        let lock_wait_started = Instant::now();
        let _cache = SENDME_RECEIVE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let lock_waited = lock_wait_started.elapsed();
        let verification_deadline = opts.verification_deadline.map(|deadline| deadline + lock_waited);
        if cancel2.load(Ordering::Relaxed) {
            let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
            return;
        }
        let _ = tx.send(TransferMsg::Started);

        let runtime = match shared_tokio_runtime() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(e));
                return;
            }
        };

        let (evt_tx, evt_rx) = mpsc::channel::<NativeSendmeEvent>();
        let app_handle: NativeSendmeAppHandle = Some(Arc::new(NativeSendmeEmitter::new(evt_tx)));
        let storage_check = desktop_sendme_storage_check(opts.output_dir.clone());
        let task = runtime.spawn(native_sendme_download(
            opts.ticket.clone(),
            NativeReceiveOptions {
                output_dir: opts.output_dir.clone(),
                relay_mode,
                magic_ipv4_addr: None,
                magic_ipv6_addr: None,
                blob_dir: opts.blob_dir.clone(),
                overwrite: opts.overwrite,
                verification_deadline,
                cancel: Some(cancel2.clone()),
                storage_check,
                local_vpn: opts.local_vpn,
            },
            app_handle,
        ));

        let mut last_progress_log = Instant::now();
        let mut last_progress_emit = Instant::now() - Duration::from_millis(90);
        let mut last_export_emit = Instant::now() - Duration::from_millis(90);
        let mut verified = false;
        loop {
            if cancel2.load(Ordering::Relaxed) {
                // The native task observes this flag and flushes the partial
                // store. Aborting it would skip that persistence step.
                break;
            }

            match evt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(NativeSendmeEvent::ReceiveStarted) => {
                    let _ = tx.send(TransferMsg::SendmeTicketStatus("Finding the sender"));
                }
                Ok(NativeSendmeEvent::ReceiveReadingMetadata) => {
                    let _ = tx.send(TransferMsg::SendmeTicketStatus(SENDME_METADATA_STATUS));
                }
                Ok(NativeSendmeEvent::ReceiveRoute(route)) => {
                    let _ = tx.send(TransferMsg::SendmeRoute(route));
                }
                Ok(NativeSendmeEvent::PeerVpn(vpn)) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                Ok(NativeSendmeEvent::ReceiveProgress {
                    done,
                    total,
                    speed_bps,
                }) => {
                    if !verified {
                        verified = true;
                        let _ = tx.send(TransferMsg::SendmeReceiveVerified);
                    }
                    // Coalesce to 90 ms like the sender loop: the native
                    // emitter can fire per chunk, and the UI channel is
                    // unbounded, so forwarding every event floods it faster
                    // than the UI drains (600-800 msgs/frame).
                    if done == 0 || done >= total || last_progress_emit.elapsed() >= Duration::from_millis(90) {
                        last_progress_emit = Instant::now();
                        if total > 0 {
                            let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                            let _ = tx.send(TransferMsg::Progress(progress));
                        }
                        let _ = tx.send(TransferMsg::SendmeReceiveProgress {
                            done,
                            total,
                            speed_bps,
                        });
                    }
                    // Progress lines are UI metrics; throttle them so the log
                    // and channel are not flooded by per-chunk events.
                    if last_progress_log.elapsed() >= Duration::from_millis(200) {
                        let _ = tx.send(TransferMsg::Output(format!(
                            "[3/4] Downloading ... {} / {} {}",
                            format_size_unit(done),
                            format_size_unit(total.max(done).max(1)),
                            format_speed_unit(speed_bps)
                        )));
                        let _ = tx.send(TransferMsg::Output(format!(
                            "n native r {}/{} i 0 # recv",
                            done,
                            total.max(done).max(1)
                        )));
                        last_progress_log = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::ReceiveCompleted) => {
                    let _ = tx.send(TransferMsg::Progress(1.0));
                }
                Ok(NativeSendmeEvent::ReceiveOutput { path, wrapped }) => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                Ok(NativeSendmeEvent::ReceiveExportStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[4/4] Writing files to disk...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportProgress { done, total }) => {
                    if done >= total || last_export_emit.elapsed() >= Duration::from_millis(90) {
                        last_export_emit = Instant::now();
                        let _ = tx.send(TransferMsg::Output(format!(
                            "[4/4] Writing... {} / {}",
                            format_size_unit(done),
                            format_size_unit(total.max(done).max(1))
                        )));
                        if total > 0 {
                            let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                            let _ = tx.send(TransferMsg::Progress(progress));
                        }
                    }
                }
                Ok(NativeSendmeEvent::PreparationProgress(_))
                | Ok(NativeSendmeEvent::TransferStarted)
                | Ok(NativeSendmeEvent::TransferProgress { .. })
                | Ok(NativeSendmeEvent::SendRoute(_))
                | Ok(NativeSendmeEvent::SenderRequestStarted(_))
                | Ok(NativeSendmeEvent::SenderRequestProgress(_))
                | Ok(NativeSendmeEvent::SenderRequestCompleted(_))
                | Ok(NativeSendmeEvent::TransferCompleted)
                | Ok(NativeSendmeEvent::TransferFailed)
                | Ok(NativeSendmeEvent::TransferInterrupted)
                | Ok(NativeSendmeEvent::ActiveConnectionCount(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Channel is dead but the native task may still be
                    // running: recv_timeout returns immediately, so park
                    // briefly instead of busy-spinning on is_finished().
                    thread::sleep(Duration::from_millis(100));
                }
            }

            if task.is_finished() {
                break;
            }
        }

        while let Ok(evt) = evt_rx.try_recv() {
            match evt {
                NativeSendmeEvent::ReceiveOutput { path, wrapped } => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                NativeSendmeEvent::ReceiveProgress { done, total, .. } if total > 0 => {
                    let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                    let _ = tx.send(TransferMsg::Progress(progress));
                }
                NativeSendmeEvent::ReceiveRoute(route) => {
                    let _ = tx.send(TransferMsg::SendmeRoute(route));
                }
                NativeSendmeEvent::PeerVpn(vpn) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                _ => {}
            }
        }

        let result = runtime.block_on(async move { task.await });
        if cancel2.load(Ordering::Relaxed) {
            let message = match result {
                Ok(Ok(_)) => "Transfer cancelled".to_string(),
                Ok(Err(error)) if error.to_string() == "Operation cancelled" => "Transfer cancelled".to_string(),
                Ok(Err(error)) => format!("Transfer cancelled; receiver shutdown failed: {error:#}"),
                Err(error) => format!("Transfer cancelled; receiver task stopped unexpectedly: {error}"),
            };
            let _ = tx.send(TransferMsg::Error(message));
            return;
        }
        match result {
            Ok(Ok(receive)) => {
                let _ = tx.send(TransferMsg::Output(receive.message.to_lowercase()));
                let _ = tx.send(TransferMsg::Progress(1.0));
                let _ = tx.send(TransferMsg::Completed);
            }
            Ok(Err(e)) => {
                if let Some(storage) = e.downcast_ref::<NativeStoragePreflightError>() {
                    let msg = if storage.recommend_croc {
                        TransferMsg::SendmeRecommendCroc(storage.message.clone())
                    } else {
                        TransferMsg::Error(storage.message.clone())
                    };
                    let _ = tx.send(msg);
                    return;
                }
                let message = format!("{e:#}");
                let event = if e.is::<sendme_native::core::receive::SenderUnavailable>() {
                    TransferMsg::SendmeSenderUnavailable(message)
                } else {
                    TransferMsg::Error(message)
                };
                let _ = tx.send(event);
            }
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(format!(
                    "Receive task ended unexpectedly: {}",
                    e
                )));
            }
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: Some(receive_shutdown) })
}

/// Tries to complete the receive by exporting blobs that are already fully cached locally.
/// Returns a channel that sends `Completed` if successful or `Error("blobs-incomplete")` if not.
/// Callers should fall back to a full `sendme_receive` if they get `blobs-incomplete`.
pub fn sendme_check_local(
    opts: SendmeReceiveOptions,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));

    spawn_worker(move || {
        let _cache = SENDME_RECEIVE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        if cancel2.load(Ordering::Relaxed) {
            let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
            return;
        }
        let _ = tx.send(TransferMsg::Started);

        let runtime = match shared_tokio_runtime() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(e));
                return;
            }
        };

        let (evt_tx, evt_rx) = mpsc::channel::<NativeSendmeEvent>();
        let app_handle: NativeSendmeAppHandle =
            Some(Arc::new(NativeSendmeEmitter::new(evt_tx)));

        let ticket = opts.ticket.clone();
        let output_dir = opts.output_dir.clone();
        let blob_dir = opts.blob_dir.clone();
        let overwrite = opts.overwrite;
        let storage_check = desktop_sendme_storage_check(output_dir.clone());
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
        let task = runtime.spawn(async move {
            native_check_and_export_local_in_with_check(
                &ticket,
                output_dir,
                app_handle,
                blob_dir,
                overwrite,
                Some(abort_rx),
                storage_check,
            )
            .await
        });

        // Forward events to the transfer channel while task runs
        loop {
            if cancel2.load(Ordering::Relaxed) {
                let _ = abort_tx.send(());
                task.abort();
                let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                return;
            }
            match evt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(NativeSendmeEvent::ReceiveStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[local] Blobs complete locally, exporting...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[4/4] Writing files to disk...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportProgress { done, total }) => {
                    let _ = tx.send(TransferMsg::Output(format!(
                        "[4/4] Writing... {} / {}",
                        format_size_unit(done),
                        format_size_unit(total.max(done).max(1))
                    )));
                    if total > 0 {
                        let _ = tx.send(TransferMsg::Progress(
                            (done as f32 / total as f32).clamp(0.0, 1.0),
                        ));
                    }
                }
                Ok(NativeSendmeEvent::ReceiveCompleted) => {
                    let _ = tx.send(TransferMsg::Progress(1.0));
                }
                Ok(NativeSendmeEvent::ReceiveOutput { path, wrapped }) => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Park instead of spinning: the emitter is gone but the
                    // task may still finish; loop head checks cancel/task.
                    thread::sleep(Duration::from_millis(100));
                }
                _ => {}
            }
            if task.is_finished() {
                break;
            }
        }

        let result = runtime.block_on(async { task.await });
        for event in evt_rx.try_iter() {
            if let NativeSendmeEvent::ReceiveOutput { path, wrapped } = event {
                let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
            }
        }
        match result {
            Ok(Ok(true)) => {
                // Successfully exported from local blobs
                let _ = tx.send(TransferMsg::Progress(1.0));
                let _ = tx.send(TransferMsg::Completed);
            }
            Ok(Ok(false)) => {
                // Blobs not complete locally — caller should do full receive
                let _ = tx.send(TransferMsg::Error("blobs-incomplete".to_string()));
            }
            Ok(Err(e)) => {
                if let Some(storage) = e.downcast_ref::<NativeStoragePreflightError>() {
                    let msg = if storage.recommend_croc {
                        TransferMsg::SendmeRecommendCroc(storage.message.clone())
                    } else {
                        TransferMsg::Error(storage.message.clone())
                    };
                    let _ = tx.send(msg);
                    return;
                }
                let _ = tx.send(TransferMsg::Error(format!("{e}")));
            }
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(format!("Local check task failed: {e}")));
            }
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: None })
}




pub fn cleanup_sendme_receive_artifacts_for_ticket(ticket_str: &str, blob_dir: Option<&Path>) {
    match blob_dir {
        Some(path) => native_cleanup_sendme_receive_artifacts_for_ticket_in(
            ticket_str,
            Some(path.to_path_buf()),
        ),
        None => native_cleanup_sendme_receive_artifacts_for_ticket(ticket_str),
    }
}

pub fn get_sendme_blob_directory_size(ticket_str: &str, blob_dir: Option<&Path>) -> u64 {
    match blob_dir {
        Some(path) => native_local_ticket_size_on_disk_in(ticket_str, Some(path.to_path_buf())),
        None => native_local_ticket_size_on_disk(ticket_str),
    }
}

fn croc_preparation_summary(line: &str) -> bool {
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

fn parse_croc_transfer_event(trimmed: &str) -> Option<CrocProgress> {
    let json = trimmed.strip_prefix("DATABEAM_TRANSFER_V1 ")?;
    let progress = serde_json::from_str::<CrocProgress>(json).ok()?;
    (progress.done <= progress.total
        && progress.files_done <= progress.files_total
        && progress.speed_bps.is_finite()
        && progress.speed_bps >= 0.0)
        .then_some(progress)
}

fn parse_croc_output(
    line: &str,
    tx: &mpsc::Sender<TransferMsg>,
    cancel: &Arc<AtomicBool>,
    publish_code: bool,
) {
    parse_croc_output_with_progress(line, tx, cancel, publish_code, None);
}

fn parse_croc_output_with_progress(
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

    if contains_ascii_case_insensitive(trimmed, b"overwrite")
        || contains_ascii_case_insensitive(trimmed, b"--overwrite")
        || (trimmed.len() >= 7
            && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"resume ")
            && contains_ascii_case_insensitive(trimmed, b"(y/n)"))
    {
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

    let _ = tx.send(TransferMsg::Output(trimmed.to_string()));
}

fn find_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> Option<usize> {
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

fn extract_croc_code(trimmed: &str) -> Option<String> {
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

fn parse_croc_route_event(line: &str) -> Option<CrocRoute> {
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

pub struct ProcessHandle {
    pub cancel: Arc<AtomicBool>,
    pub child_pid: Arc<std::sync::Mutex<Option<u32>>>,
    pub(crate) receive_shutdown: Option<mpsc::Receiver<()>>,
}

impl ProcessHandle {
    pub fn cancel_on_exit(&self) {
        self.request_cancel();
        if let Some(shutdown) = &self.receive_shutdown {
            let _ = shutdown.recv_timeout(Duration::from_secs(3));
        }
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Actually kill the child process
        if let Ok(guard) = self.child_pid.lock() {
            if let Some(pid) = *guard {
                kill_pid(pid);
            }
        }
    }
}

/// Kill one process id best-effort (shared by cancel and instant-quit).
/// On Unix, only send SIGTERM here; callers holding the owning `Child` handle
/// escalate to `child.kill()` after 1 s so a reaped PID can never be reused
/// and SIGKILLed from a detached thread.
fn kill_pid(pid: u32) {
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
fn kill_pid_force(pid: u32) {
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
static MANAGED_CHILD_PIDS: std::sync::LazyLock<std::sync::Mutex<HashSet<u32>>> =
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
pub(crate) fn kill_all_tracked_children() {
    let pids: Vec<u32> = MANAGED_CHILD_PIDS
        .lock()
        .map(|mut set| set.drain().collect())
        .unwrap_or_default();
    for pid in pids {
        kill_pid_force(pid);
    }
}

#[cfg(test)]
mod tests {
    use super::cleanup_sendme_send_dirs;
    use super::{Arc, Ordering, Duration};

    /// Serializes tests that read or write the process-wide slow-link marker.
    static SLOW_LINK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn croc_conflict_prompt_keeps_the_complete_item_name() {
        use super::*;
        for prompt in [
            "\x1b[33mOverwrite\x1b[0m 'folder/John's report.txt'? (y/N) (use --overwrite to omit) ",
            "Resume 'folder/John's report.txt' (50.0%)? (y/N)   (use --overwrite to omit) ",
            "destination already exists (use --overwrite): folder/John's report.txt\n",
        ] {
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            read_lines_cr_aware(std::io::Cursor::new(prompt.as_bytes().to_vec()), tx,
                |line, _, tx, cancel| parse_croc_output(line, tx, cancel, true), cancel.clone());
            let errors: Vec<_> = rx.try_iter().filter_map(|event| match event {
                TransferMsg::Error(message) => Some(message), _ => None,
            }).collect();
            assert_eq!(errors, ["conflict-detected: folder/John's report.txt"]);
            assert!(cancel.load(Ordering::Relaxed));
        }
    }

    const CROC_DNS_ERROR: &str = "could not connect to 1.getcroc.com:9009: 1.getcroc.com:9009: comm.NewConnection failed: dial tcp: lookup 1.getcroc.com: i/o timeout";

    fn assert_croc_word_code(code: &str) {
        let mut remaining = code;
        for index in 0..3 {
            let word = super::CROC_CODE_WORDS.iter().find(|word| {
                remaining == **word || remaining.strip_prefix(**word).is_some_and(|tail| tail.starts_with('-'))
            }).expect("code must use the upstream croc word list");
            remaining = remaining.strip_prefix(*word).unwrap();
            if index < 2 { remaining = remaining.strip_prefix('-').expect("three words are required"); }
        }
        assert!(remaining.is_empty(), "code must contain exactly three words");
    }

    #[test]
    fn croc_random_codes_match_the_cli_word_format() {
        use sha2::Digest;
        assert_eq!(super::CROC_CODE_WORDS.len(), 7223);
        let canonical = super::CROC_CODE_WORDS.join("\n") + "\n";
        let checksum: String = super::Sha256::digest(canonical.as_bytes()).iter()
            .map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(checksum,
            "b407eaf72beeecb8d51a234492c132688fdd562128d9bf2405199e1c50aef2c3");
        let fixed = format!("{}-{}-{}", super::CROC_CODE_WORDS[0], super::CROC_CODE_WORDS[1], super::CROC_CODE_WORDS[2]);
        assert_croc_word_code(&fixed);
        for _ in 0..100 { assert_croc_word_code(&super::random_croc_code()); }
    }

    #[test]
    fn generated_random_code_detector_skips_custom_codes() {
        for _ in 0..50 {
            let random = super::random_croc_code();
            assert!(super::is_generated_random_code(&random), "{random} should be detected as random");
            assert!(
                super::is_generated_random_code(&format!("{random}-esm")),
                "{random}-esm should be detected as random"
            );
            assert!(
                super::is_generated_random_code(&format!("{}-ESM", random.to_ascii_uppercase())),
                "{random}-ESM should be detected case-insensitively"
            );
        }
        for custom in ["my-custom-code", "doggydog", "doggydog-esm", "preserve-this-recent-code", "room-42"] {
            assert!(!super::is_generated_random_code(custom), "{custom} should count as custom");
        }
    }

    #[test]
    fn croc_codes_match_current_web_relay_routing() {
        let pool = crate::croc_relays::CrocRelayPool::default();
        for (code, legacy_endpoint) in [
            ("stew-skate-blog", "4.getcroc.com:9009"),
            ("maker-decal-from", "4.getcroc.com:9009"),
            ("databeam-test-60787ae3cac17f94", "1.getcroc.com:9009"),
        ] {
            let candidates = pool.receive_candidates(code);
            assert!(
                candidates.contains(&legacy_endpoint.to_string()),
                "{code} receive candidates {candidates:?} missed legacy {legacy_endpoint}"
            );
            assert_eq!(
                super::croc_relay_for_code(code),
                pool.primary_relay(code),
            );
        }
        // Auto-generated random codes satisfy 4-, 5-, and 6-relay routing.
        for _ in 0..25 {
            let code = super::random_croc_code();
            assert!(pool.is_compat_intersection_code(&code), "expected cross-pool compat for {code}");
            assert_eq!(pool.receive_candidates(&code).len(), 1);
        }

        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fast_code = super::fastest_browser_croc_code_with_probe(&cancel, |_| Some("2.getcroc.com:9009".to_string()));
        assert_eq!(pool.primary_relay(&fast_code), "2.getcroc.com:9009");
        assert!(pool.is_compat_intersection_code(&fast_code));

        let fallback_code = super::fastest_browser_croc_code_with_probe(&cancel, |_| None);
        assert!(pool.is_compat_intersection_code(&fallback_code));
    }

    #[test]
    fn croc_receive_rotates_to_alternate_compat_relay_when_waiting_for_sender() {
        // Pick a code whose 5-relay primary differs from its 4-relay legacy endpoint.
        for wait_line in ["waiting for sender...", "looking for sender..."] {
            let pool = crate::croc_relays::CrocRelayPool::default();
            let code = (0..200)
                .map(|i| format!("compat-rotate-{i}-test"))
                .find(|c| pool.receive_candidates(c).len() == 2)
                .unwrap();
            let candidates = pool.receive_candidates(&code);
            let calls = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
            let observed = calls.clone();
            let (rx, _) = super::spawn_prepared_croc_transfer_with_wait(
                Some(code),
                false,
                None,
                None,
                move |_, _| {
                    let observed = observed.clone();
                    let wait_line = wait_line.to_string();
                    Ok(move |_: Option<&str>, relay: Option<&str>| {
                        let mut list = observed.lock().unwrap();
                        list.push(relay.map(str::to_owned));
                        if list.len() == 1 {
                            // First relay parks in "waiting/looking for sender..." with no peer.
                            #[cfg(windows)]
                            let mut cmd = {
                                let mut c = crate::backend::new_hidden_command("powershell");
                                c.args([
                                    "-NoProfile",
                                    "-NonInteractive",
                                    "-Command",
                                    &format!(
                                        "[Console]::Error.WriteLine('{wait_line}'); Start-Sleep -Seconds 10"
                                    ),
                                ]);
                                c
                            };
                            #[cfg(not(windows))]
                            let mut cmd = {
                                let mut c = crate::backend::new_hidden_command("sh");
                                c.args(["-c", &format!("echo '{wait_line}' >&2; sleep 10")]);
                                c
                            };
                            cmd.stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::piped())
                                .stderr(std::process::Stdio::piped());
                            cmd
                        } else {
                            // Second attempt finds the sender on the alternate relay.
                            fake_croc(&["authenticating code...", "Receiving (<-203.0.113.7)"], 0)
                        }
                    })
                },
                |endpoint| Some(format!("resolved-{endpoint}")),
                |_| vec!["1.getcroc.com:9009".to_string()],
                Duration::from_millis(80),
            );
            let mut saw_rotation_notice = false;
            let terminal = loop {
                match rx.recv_timeout(Duration::from_secs(15)).expect("croc terminated") {
                    super::TransferMsg::Output(line) => {
                        if line.contains("checking compatible relay") {
                            saw_rotation_notice = true;
                        }
                    }
                    msg @ (super::TransferMsg::Completed | super::TransferMsg::Error(_)) => break msg,
                    _ => {}
                }
            };
            match terminal {
                super::TransferMsg::Completed => {}
                other => panic!(
                    "expected Completed after relay rotation for {wait_line}, got {other:?}"
                ),
            }
            assert!(saw_rotation_notice, "expected relay rotation log notice");
            let recorded = calls.lock().unwrap();
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[0], None);
            assert_eq!(recorded[1], Some(format!("resolved-{}", candidates[1])));
        }
    }

    #[test]
    fn croc_alternate_relay_wait_scales_for_vpn_and_easysendme() {
        assert_eq!(
            super::croc_alternate_relay_wait(false, Duration::from_secs(7)),
            Duration::from_secs(6)
        );
        assert_eq!(
            super::croc_alternate_relay_wait(true, Duration::from_secs(7)),
            Duration::from_millis(3500)
        );
        assert_eq!(
            super::croc_alternate_relay_wait(false, Duration::from_secs(30)),
            Duration::from_secs(10)
        );
        assert_eq!(
            super::croc_alternate_relay_wait(true, Duration::from_secs(30)),
            Duration::from_secs(10)
        );
    }

    #[test]
    fn croc_receive_skips_duplicate_resolved_relay_ips() {
        let mut tried = std::collections::HashSet::from(["144.225.80.238:9009".to_string()]);
        let same_ip = vec![
            "croc.fyrastack.com:9009".to_string(),
            "4.getcroc.com:9009".to_string(),
        ];
        assert_eq!(
            super::next_distinct_relay_candidate(
                &same_ip,
                0,
                &tried,
                Some("144.225.80.238:9009"),
                |_| Some("144.225.80.238:9009".to_string()),
            ),
            None
        );

        let mixed = vec![
            "croc.fyrastack.com:9009".to_string(),
            "4.getcroc.com:9009".to_string(),
            "1.getcroc.com:9009".to_string(),
        ];
        assert_eq!(
            super::next_distinct_relay_candidate(
                &mixed,
                0,
                &tried,
                Some("144.225.80.238:9009"),
                |ep| Some(if ep.starts_with("1.") { "142.132.189.179:9009" } else { "144.225.80.238:9009" }.to_string()),
            ),
            Some((2, "142.132.189.179:9009".to_string()))
        );

        tried.insert("142.132.189.179:9009".to_string());
        assert_eq!(
            super::next_distinct_relay_candidate(
                &mixed,
                2,
                &tried,
                Some("142.132.189.179:9009"),
                |ep| Some(if ep.starts_with("1.") { "142.132.189.179:9009" } else { "144.225.80.238:9009" }.to_string()),
            ),
            Some((0, "144.225.80.238:9009".to_string()))
        );
    }

    #[test]
    fn croc_receive_never_rotates_after_peer_joins() {
        let pool = crate::croc_relays::CrocRelayPool::default();
        let code = (0..200)
            .map(|i| format!("compat-joined-{i}-test"))
            .find(|c| pool.receive_candidates(c).len() == 2)
            .unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let (rx, _) = super::spawn_prepared_croc_transfer_with_wait(
            Some(code),
            false,
            None,
            None,
            move |_, _| {
                let count = count.clone();
                Ok(move |_: Option<&str>, _: Option<&str>| {
                    count.fetch_add(1, Ordering::Relaxed);
                    #[cfg(windows)]
                    let mut cmd = {
                        let mut c = crate::backend::new_hidden_command("powershell");
                        c.args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::Error.WriteLine('waiting for sender...'); [Console]::Error.WriteLine('authenticating code...'); Start-Sleep -Milliseconds 300; exit 0"]);
                        c
                    };
                    #[cfg(not(windows))]
                    let mut cmd = {
                        let mut c = crate::backend::new_hidden_command("sh");
                        c.args(["-c", "echo 'waiting for sender...' >&2; echo 'authenticating code...' >&2; sleep 0.3; exit 0"]);
                        c
                    };
                    cmd.stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped());
                    cmd
                })
            },
            |endpoint| Some(endpoint.to_string()),
            |_| vec!["1.getcroc.com:9009".to_string()],
            Duration::from_millis(80),
        );
        match croc_terminal_message(rx) {
            super::TransferMsg::Completed => {}
            other => panic!("expected Completed without rotation, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn managed_croc_pin_cannot_be_undone_by_self_update() {
        assert_eq!(
            super::croc_update_check("unused").unwrap(),
            super::CrocUpdateCheck::Pinned {
                version: super::SUPPORTED_CROC_VERSION.to_string()
            }
        );
        assert!(super::croc_update_apply("unused")
            .unwrap_err()
            .contains("pinned"));
        assert!(super::managed_binary_path(&super::Tool::Croc)
            .to_string_lossy()
            .contains(&format!("croc-{}", super::SUPPORTED_CROC_VERSION)));
    }

    #[test]
    fn croc_dns_recovery_requires_the_failed_relay_endpoint() {
        assert_eq!(
            super::relay_dns_endpoint(CROC_DNS_ERROR).as_deref(),
            Some("1.getcroc.com:9009")
        );
        assert_eq!(
            super::relay_dns_endpoint(&CROC_DNS_ERROR.replace(":9009", ":9011")).as_deref(),
            Some("1.getcroc.com:9011")
        );
        for line in [
            "dial tcp: lookup 1.getcroc.com: i/o timeout",
            "could not connect to 2.getcroc.com:9009: lookup 1.getcroc.com: i/o timeout",
            "could not connect to custom.example:9009: lookup custom.example: i/o timeout",
            "could not connect to 1.getcroc.com:9009: connection refused",
            "decompress data: flate: corrupt input before offset 6",
        ] {
            assert_eq!(super::relay_dns_endpoint(line), None, "{line}");
        }
    }

    #[test]
    fn croc_final_compression_error_wins_over_earlier_dns_warning() {
        let mut output = super::CrocAttemptOutput::default();
        output.observe(CROC_DNS_ERROR, false);
        assert!(output.dns_relay().is_some());
        let error = "decompress data: flate: corrupt input before offset 6";
        output.observe(error, true);
        // A stderr reader can drain an old warning after the final stdout error.
        output.observe(CROC_DNS_ERROR, false);
        assert_eq!(output.error.as_deref(), Some(error));
        assert_eq!(output.dns_relay(), None);
    }

    fn fake_croc(lines: &[&str], exit_code: i32) -> std::process::Command {
        #[cfg(windows)]
        {
            let script = lines
                .iter()
                .map(|line| format!("Write-Output '{}';", line.replace('\'', "''")))
                .collect::<String>()
                + &format!("exit {exit_code}");
            let mut cmd = super::new_hidden_command("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            cmd
        }
        #[cfg(not(windows))]
        {
            let script = lines
                .iter()
                .map(|line| format!("printf '%s\\n' '{}';", line.replace('\'', "'\\''")))
                .collect::<String>()
                + &format!("exit {exit_code}");
            let mut cmd = super::new_hidden_command("sh");
            cmd.args(["-c", &script]);
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            cmd
        }
    }

    #[test]
    fn croc_offer_gate_can_finish_when_the_child_exits() {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        use std::time::{Duration, Instant};

        let noticed_exit = Arc::new(AtomicBool::new(false));
        let gate_noticed_exit = noticed_exit.clone();
        let gate: super::CrocOfferGate = Some(Arc::new(move |_, _, child_exited| {
            let start = Instant::now();
            while !child_exited.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(4) {
                std::thread::sleep(Duration::from_millis(20));
            }
            gate_noticed_exit.store(child_exited.load(Ordering::Relaxed), Ordering::Relaxed);
            Ok(super::CrocOfferAction::Ready)
        }));
        let (rx, _handle) = super::spawn_prepared_croc_transfer(
            None, false, None, gate,
            |_, _| Ok(|_: Option<&str>, _: Option<&str>| {
                #[cfg(windows)]
                let mut command = {
                    let mut command = super::new_hidden_command("powershell.exe");
                    command.args(["-NoProfile", "-NonInteractive", "-Command",
                        "[Console]::Error.WriteLine('DATABEAM_OFFER_V1 offer'); Start-Sleep -Milliseconds 250; exit 1"]);
                    command
                };
                #[cfg(not(windows))]
                let mut command = {
                    let mut command = super::new_hidden_command("sh");
                    command.args(["-c", "printf 'DATABEAM_OFFER_V1 offer\\n' >&2; sleep 0.25; exit 1"]);
                    command
                };
                command.stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                command
            }),
            |_| None,
            |_| Vec::new(),
        );
        let timeout = Duration::from_secs(10);
        assert!(matches!(rx.recv_timeout(timeout), Ok(super::TransferMsg::Started)));
        assert!(matches!(rx.recv_timeout(timeout), Ok(super::TransferMsg::Error(_))));
        assert!(noticed_exit.load(Ordering::Relaxed));
    }

    #[test]
    fn croc_received_text_preserves_large_multiline_stdout_verbatim() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("message.txt");
        let mut expected = "\n  \"Quoted text\"\r\n\nUnicode: café — नमस्ते 🙂\nerror: failed --overwrite file receiving\n".to_string();
        expected.push_str(&"long-unbroken-text".repeat(700));
        expected.push_str("\n\n");
        expected.push_str(&"Paragraph with indentation.\n  second line\n\n".repeat(1000));
        expected.push_str(&"x".repeat(1024 * 1024 - expected.len() - 8));
        expected.push_str("  END\n\n\n");
        std::fs::write(&path, &expected).unwrap();
        let (rx, handle) = super::spawn_croc_transfer(None, false, move |_, _| {
            #[cfg(windows)]
            let mut cmd = {
                let mut cmd = super::new_hidden_command("powershell.exe");
                let script = format!(
                    "[Console]::Error.WriteLine('Receiving text message (1.0 MiB)'); $payload=[IO.File]::ReadAllBytes('{}'); [Console]::OpenStandardOutput().Write($payload,0,$payload.Length); exit 0",
                    path.to_string_lossy().replace('\'', "''")
                );
                cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
                cmd
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut cmd = super::new_hidden_command("sh");
                cmd.args(["-c", "printf 'Receiving text message (1.0 MiB)\\n' >&2; cat \"$1\"", "sh"])
                    .arg(&path);
                cmd
            };
            cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            cmd
        }, |_| None);
        let mut received = None;
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap() {
                super::TransferMsg::ReceivedText(text) => {
                    assert!(received.is_none(), "payload must arrive as one complete message");
                    received = Some(text);
                }
                super::TransferMsg::Completed => break,
                super::TransferMsg::Error(error) => panic!("payload was mistaken for a log: {error}"),
                _ => {}
            }
        }
        handle.request_cancel();
        let received = received.expect("complete text payload event");
        assert_eq!(received.len(), expected.len(), "payload byte count changed");
        assert!(received == expected, "payload bytes changed");
    }

    fn croc_terminal_message(
        rx: std::sync::mpsc::Receiver<super::TransferMsg>,
    ) -> super::TransferMsg {
        loop {
            let msg = rx
                .recv_timeout(std::time::Duration::from_secs(15))
                .expect("croc terminated");
            if matches!(
                msg,
                super::TransferMsg::Completed | super::TransferMsg::Error(_)
            ) {
                return msg;
            }
        }
    }

    #[test]
    fn croc_sender_announces_its_code_without_cli_code_output() {
        for sender in [true, false] {
            let code = "lip-swab-jab";
            let (rx, _) = super::spawn_croc_transfer(
                Some(code.to_string()),
                sender,
                |_, _| fake_croc(&["Sending 1 files (1 kB)"], 0),
                |_| panic!("successful child must not retry"),
            );
            let next = || rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap();
            assert!(matches!(next(), super::TransferMsg::Started));
            if sender {
                assert!(matches!(next(), super::TransferMsg::Code(actual) if actual == code));
            }
            assert!(
                matches!(next(), super::TransferMsg::Output(line) if line == "Sending 1 files (1 kB)")
            );
            assert!(matches!(next(), super::TransferMsg::Completed));
        }
    }

    #[test]
    fn croc_sender_hides_early_code_and_never_announces_failed_preparation() {
        for prepared in [false, true] {
            let (rx, _) = super::spawn_croc_transfer(
                Some("supa677".into()),
                true,
                move |_, _| {
                    let mut lines = vec![
                        "croc supa677 (code copied to clipboard)",
                        "https://getcroc.com/?code=supa677",
                        "Hashing large.bin  50% |████    | (1/2 GB, 10 MB/s)",
                    ];
                    if prepared {
                        lines.push("Sending 691 files and 15 folders (26.8 GB)");
                    } else {
                        lines.push("error: failed to read source file");
                    }
                    fake_croc(&lines, if prepared { 0 } else { 1 })
                },
                |_| panic!("source errors must not retry"),
            );
            let mut codes = Vec::new();
            let mut saw_hashing = false;
            loop {
                match rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap() {
                    super::TransferMsg::Code(code) => {
                        assert!(saw_hashing, "code was announced before preparation");
                        codes.push(code);
                    }
                    super::TransferMsg::Output(line) => {
                        assert!(!line.contains("supa677"), "early secret leaked to the log");
                        saw_hashing |= line.starts_with("Hashing ");
                    }
                    super::TransferMsg::Completed | super::TransferMsg::Error(_) => break,
                    _ => {}
                }
            }
            assert_eq!(codes, if prepared { vec!["supa677"] } else { vec![] });
        }
    }

    #[test]
    fn croc_exact_preparation_and_current_rate_events_are_not_upload_progress() {
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        super::parse_croc_output("DATABEAM_PREPARE_V1 {\"done\":750000000,\"total\":4000000000,\"speed_bps\":25000000}", &tx, &cancel, false);
        assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::PreparationProgress(progress) if progress.done == 750_000_000 && progress.total == 4_000_000_000));
        super::parse_croc_output("DATABEAM_RATE_V1 {\"speed_bps\":1000}", &tx, &cancel, false);
        assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::CrocRate(1000.0)));
        for line in ["DATABEAM_PREPARE_V1 {\"done\":2,\"total\":1,\"speed_bps\":0}", "DATABEAM_RATE_V1 {\"speed_bps\":-1}", "DATABEAM_PREPARE_V1 invalid"] {
            super::parse_croc_output(line, &tx, &cancel, false);
        }
        assert!(rx.try_recv().is_err());
        super::parse_croc_output("DATABEAM_TRANSFER_V1 {\"done\":250,\"total\":400,\"speed_bps\":50,\"files_done\":1,\"files_total\":3}", &tx, &cancel, false);
        assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::CrocProgress(progress) if progress.done == 250 && progress.total == 400 && progress.files_done == 1));
        super::parse_croc_output("DATABEAM_TRANSFER_V1 {\"done\":401,\"total\":400,\"speed_bps\":50,\"files_done\":1,\"files_total\":3}", &tx, &cancel, false);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn croc_structured_preparation_requires_explicit_ready_event() {
        let mut output = super::CrocAttemptOutput::default();
        output.observe("DATABEAM_PREPARE_V1 {\"done\":0,\"total\":524288,\"speed_bps\":0}", false);
        for line in [
            "Sending 0 files (0 B)",
            "Sending 2 files (524 kB)",
            "DATABEAM_PREPARE_V1 {\"done\":524288,\"total\":524288,\"speed_bps\":1000}",
        ] {
            output.observe(line, false);
            assert!(!output.preparation_ready(line, true));
        }
        assert!(output.preparation_ready("DATABEAM_PREPARED_V1", true));
        let legacy = super::CrocAttemptOutput::default();
        assert!(legacy.preparation_ready("Sending 2 files (524 kB)", true));
        assert!(!legacy.preparation_ready("Sending 2 files (524 kB)", false));
    }

    #[test]
    fn croc_preparation_summary_requires_final_newline_not_count_redraws() {
        use std::sync::{atomic::AtomicBool, Arc, Mutex};
        let (tx, _rx) = std::sync::mpsc::channel();
        let summaries = Arc::new(Mutex::new(Vec::new()));
        let captured = summaries.clone();
        super::read_lines_cr_aware(
            std::io::Cursor::new(b"Sending 688 files (26.8 GB)\rSending 690 files (26.8 GB)\rSending 691 files and 15 folders (26.8 GB)\r\nSending 'one file.bin' (42 B)\n".to_vec()),
            tx, move |line, newline, _, _| {
                if newline && super::croc_preparation_summary(line) {
                    captured.lock().unwrap().push(line.to_string());
                }
            }, Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(
            *summaries.lock().unwrap(),
            [
                "Sending 691 files and 15 folders (26.8 GB)",
                "Sending 'one file.bin' (42 B)"
            ]
        );
        for summary in [
            "Sending 'one file.bin' (42 B)",
            "Sending 0 files and 1 folders (0 B)",
            "Sending text (1.0 kB)",
        ] {
            assert!(super::croc_preparation_summary(summary));
        }
        for status in [
            "Sending (->192.168.1.1:9009)",
            "Hashing big.bin 75% |████  | (3/4 GB)",
            "Sending 1 files (NaN GB)",
        ] {
            assert!(!super::croc_preparation_summary(status));
        }
    }

    const RELAY_CONNECT_ERROR: &str = "could not connect to 3.getcroc.com:9009: dial tcp 165.227.90.189:9009: i/o timeout";

    #[test]
    fn configured_croc_relay_keeps_the_endpoint_and_code_on_failure() {
        let endpoint = "3.getcroc.com:9009";
        let (rx, _) = super::spawn_prepared_croc_transfer(
            Some("original-code".into()),
            true,
            Some(endpoint.into()),
            None,
            move |_, _| Ok(move |code: Option<&str>, relay: Option<&str>| {
                assert_eq!(code, Some("original-code"));
                assert_eq!(relay, Some(endpoint));
                let command = super::croc_transfer_command("croc", code, relay);
                let args: Vec<_> = command.get_args().collect();
                assert!(args.windows(2).any(|pair| pair == ["--relay", endpoint]));
                fake_croc(&[RELAY_CONNECT_ERROR], 1)
            }),
            |_| panic!("must not replace the configured relay"),
            |_| panic!("must not probe the public pool for a configured relay"),
        );
        assert!(matches!(
            croc_terminal_message(rx),
            super::TransferMsg::Error(error) if error.contains("i/o timeout")
        ));
    }

    #[test]
    fn croc_relay_recovery_replaces_sender_code_and_retries_once() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = calls.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(
            Some("custom-failed-code".into()), true,
            move |code, _| {
                let mut calls = observed.lock().unwrap(); calls.push(code.unwrap().to_string());
                if calls.len() == 1 { fake_croc(&[RELAY_CONNECT_ERROR], 1) }
                else { assert_eq!(super::croc_relay_for_code(code.unwrap()), "1.getcroc.com:9009"); fake_croc(&["DATABEAM_PREPARED_V1"], 0) }
            }, |_| None, |_| vec!["1.getcroc.com:9009".to_string()],
        );
        let mut checking = false; let mut replacement = None; let mut announced = None;
        loop {
            match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
                super::TransferMsg::CrocRelayStatus { message, replacement: next, .. } => {
                    checking |= message.contains("Auto troubleshooting"); if next.is_some() { replacement = next; }
                }
                super::TransferMsg::Code(code) => announced = Some(code),
                super::TransferMsg::Completed => break,
                super::TransferMsg::Error(error) => panic!("{error}"), _ => {}
            }
        }
        assert!(checking); assert_eq!(replacement, announced); assert_ne!(replacement.as_deref(), Some("custom-failed-code"));
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn croc_unreachable_relays_prompt_sendme_without_retrying() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = calls.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(Some("failed-code".into()), true,
            move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None, |_| vec![]);
        let mut suggest = false;
        loop { match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            super::TransferMsg::CrocRelayStatus { suggest_sendme, replacement, .. } => { suggest |= suggest_sendme; assert!(replacement.is_none()); }
            super::TransferMsg::Error(error) => { assert!(error.contains("Use Sendme")); break; }
            _ => {}
        }}
        assert!(suggest); assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn croc_receiver_never_invents_a_replacement_secret() {
        let (rx, _) = super::spawn_croc_transfer_with_probe(Some("sender-owned-code".into()), false,
            |code, _| { assert_eq!(code, Some("sender-owned-code")); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None, |_| vec!["1.getcroc.com:9009".to_string()]);
        loop { match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            super::TransferMsg::CrocRelayStatus { replacement, .. } => assert!(replacement.is_none()),
            super::TransferMsg::Code(_) => panic!("receiver changed the secret"),
            super::TransferMsg::Error(error) => { assert!(error.contains("Ask the sender")); break; }, _ => {}
        }}
    }

    #[test]
    fn croc_relay_recovery_does_not_replay_payload_or_authentication_errors() {
        for lines in [vec!["Sending (127.0.0.1->192.0.2.1)", RELAY_CONNECT_ERROR], vec!["error: incorrect passphrase"], vec!["error: room not found"], vec!["decompress data: corrupt input"]] {
            let (rx, _) = super::spawn_croc_transfer_with_probe(Some("original-code".into()), true,
                move |_, _| fake_croc(&lines, 1), |_| None, |_| panic!("must not probe/replay this failure"));
            assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(_)));
        }
    }

    #[test]
    fn croc_relay_replacement_is_bounded_even_if_next_attempt_fails() {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = attempts.clone();
        let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let checks = probes.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(Some("failed-code".into()), true,
            move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None,
            move |_| { checks.fetch_add(1, Ordering::Relaxed); vec!["1.getcroc.com:9009".to_string()] });
        assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(_)));
        assert_eq!(attempts.load(Ordering::Relaxed), 2); assert_eq!(probes.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn croc_relay_admission_rejected_triggers_esm_replacement_and_avoids_retrying_same_relay() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = calls.clone();
        let initial_code = "custom-failed-code-esm".to_string();
        let primary = super::croc_relay_for_code(&initial_code);
        let alternate = super::public_croc_relays()
            .into_iter()
            .find(|relay| *relay != primary)
            .unwrap();
        let alt_for_probe = alternate.clone();
        let alt_for_assert = alternate.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(
            Some(initial_code.clone()),
            true,
            move |code, _| {
                let mut calls = observed.lock().unwrap();
                calls.push(code.unwrap().to_string());
                if calls.len() == 1 {
                    fake_croc(
                        &["relay connection failed: could not connect to relay.crocapp.dev:9009: relay admission rejected"],
                        1,
                    )
                } else {
                    assert!(code.unwrap().ends_with("-esm"));
                    assert_eq!(super::croc_relay_for_code(code.unwrap()), alt_for_assert);
                    fake_croc(&["DATABEAM_PREPARED_V1"], 0)
                }
            },
            |_| None,
            move |_| vec![primary.clone(), alt_for_probe.clone()],
        );
        let mut replacement = None;
        loop {
            match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
                super::TransferMsg::CrocRelayStatus { replacement: next, .. } if next.is_some() => {
                    replacement = next;
                }
                super::TransferMsg::Completed => break,
                super::TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert!(replacement.is_some());
        assert_eq!(calls.lock().unwrap().len(), 2);

        // If only the rejecting relay responds to TCP probes, do not loop back to the same rejecting relay.
        let single_code = "failed-code".to_string();
        let only_primary = super::croc_relay_for_code(&single_code);
        let only_primary_probe = only_primary.clone();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = attempts.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(
            Some(single_code),
            true,
            move |_, _| {
                count.fetch_add(1, Ordering::Relaxed);
                fake_croc(&["relay connection failed: could not connect to 3.getcroc.com:9009: relay admission rejected"], 1)
            },
            |_| None,
            move |_| vec![only_primary_probe.clone()],
        );
        let mut suggested = false;
        loop {
            match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
                super::TransferMsg::CrocRelayStatus { suggest_sendme, replacement, .. } => {
                    suggested |= suggest_sendme;
                    assert!(replacement.is_none());
                }
                super::TransferMsg::Error(error) => {
                    assert!(error.contains("relay admission rejected"));
                    break;
                }
                _ => {}
            }
        }
        assert!(suggested);
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn croc_receive_mismatch_triggers_early_refresh_and_tries_new_relay_once() {
        let code = "early-refresh-code-test".to_string();
        let initial_candidates = crate::croc_relays::current_pool().receive_candidates(&code);
        let calls = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let observed = calls.clone();
        let refresh_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let refreshes = refresh_count.clone();

        let (rx, _) = super::spawn_prepared_croc_transfer_with_early_refresh(
            Some(code),
            false,
            None,
            None,
            None,
            move |_, _| {
                let observed = observed.clone();
                Ok(move |_: Option<&str>, relay: Option<&str>| {
                    let mut list = observed.lock().unwrap();
                    list.push(relay.map(str::to_owned));
                    if list.len() == 1 {
                        fake_croc(&["error: room not found"], 1)
                    } else {
                        fake_croc(&["authenticating code...", "Receiving (<-203.0.113.7)"], 0)
                    }
                })
            },
            |endpoint| Some(format!("resolved-{endpoint}")),
            |_| panic!("mismatch must not trigger health probe"),
            move |_| {
                refreshes.fetch_add(1, Ordering::Relaxed);
                let mut grown = initial_candidates.clone();
                grown.insert(0, "7.example.org:9009".to_string());
                Some(grown)
            },
            Duration::from_secs(6),
            None,
        );
        let mut saw_notice = false;
        let completed;
        loop {
            match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
                super::TransferMsg::Output(line)
                    if line.contains("Updated public relay directory; checking relay 7.example.org:9009") =>
                {
                    saw_notice = true;
                }
                super::TransferMsg::Completed => {
                    completed = true;
                    break;
                }
                super::TransferMsg::Error(error) => panic!("unexpected error: {error}"),
                _ => {}
            }
        }
        assert!(completed && saw_notice);
        assert_eq!(refresh_count.load(Ordering::Relaxed), 1);
        assert_eq!(
            calls.lock().unwrap().as_slice(),
            &[None, Some("resolved-7.example.org:9009".to_string())]
        );

        // Sender or custom relay failures must not invoke early public-pool refresh.
        let custom_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let custom_ref = custom_calls.clone();
        let (rx2, _) = super::spawn_prepared_croc_transfer_with_early_refresh(
            Some("custom-code".to_string()),
            false,
            Some("my.relay:9009".to_string()),
            None,
            None,
            |_, _| Ok(|_: Option<&str>, _: Option<&str>| fake_croc(&["error: room not found"], 1)),
            |_| None,
            |_| Vec::new(),
            move |_| {
                custom_ref.fetch_add(1, Ordering::Relaxed);
                None
            },
            Duration::from_secs(6),
            None,
        );
        assert!(matches!(croc_terminal_message(rx2), super::TransferMsg::Error(e) if e.contains("room not found")));
        assert_eq!(custom_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn croc_cancel_during_relay_checks_never_starts_a_new_attempt() {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = attempts.clone();
        let (rx, _) = super::spawn_croc_transfer_with_probe(Some("original-code".into()), true,
            move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None,
            |cancel| { cancel.store(true, Ordering::Relaxed); vec!["1.getcroc.com:9009".to_string()] });
        assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(error) if error == "Transfer cancelled"));
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn croc_dns_recovery_preserves_generated_code_and_only_retries_once() {
        use std::sync::{Arc, Mutex};
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let (rx, handle) = super::spawn_croc_transfer(
            None,
            true,
            move |code, relay| {
                let mut calls = recorded.lock().unwrap();
                calls.push((code.map(str::to_owned), relay.map(str::to_owned)));
                if calls.len() == 1 {
                    fake_croc(
                        &[
                            "croc birch-coral-otter (code copied to clipboard)",
                            CROC_DNS_ERROR,
                        ],
                        1,
                    )
                } else {
                    fake_croc(&[CROC_DNS_ERROR], 1)
                }
            },
            |endpoint| {
                assert_eq!(endpoint, "1.getcroc.com:9009");
                Some("127.0.0.2:9009".to_string())
            },
        );
        assert!(
            matches!(croc_terminal_message(rx), super::TransferMsg::Error(error) if error == CROC_DNS_ERROR)
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                (None, None),
                (
                    Some("birch-coral-otter".to_string()),
                    Some("127.0.0.2:9009".to_string())
                ),
            ]
        );
        assert!(handle.child_pid.lock().unwrap().is_none());
    }

    #[test]
    fn croc_probe_failure_can_recover_then_use_the_same_code_for_dns_recovery() {
        use std::sync::{Arc, Mutex};
        let codes = Arc::new(Mutex::new(Vec::new()));
        let recorded = codes.clone();
        let (rx, _) = super::spawn_croc_transfer(
            None,
            true,
            move |code, relay| {
                let mut codes = recorded.lock().unwrap();
                codes.push(code.map(str::to_owned));
                match codes.len() {
                    1 => fake_croc(&["no public relay available"], 1),
                    2 => fake_croc(&[CROC_DNS_ERROR], 1),
                    3 => {
                        assert_eq!(relay, Some("127.0.0.2:9009"));
                        fake_croc(&["sent"], 0)
                    }
                    _ => panic!("unbounded retry"),
                }
            },
            |_| Some("127.0.0.2:9009".to_string()),
        );
        assert!(matches!(
            croc_terminal_message(rx),
            super::TransferMsg::Completed
        ));
        let codes = codes.lock().unwrap();
        assert_eq!(codes[0], None);
        assert_croc_word_code(codes[1].as_deref().unwrap());
        assert_eq!(codes[1], codes[2]);
    }

    #[test]
    fn croc_never_replays_compression_errors_or_a_started_payload() {
        for lines in [
            vec!["decompress data: flate: corrupt input before offset 6"],
            vec!["Receiving (<-142.132.189.179)", CROC_DNS_ERROR],
        ] {
            let (rx, _) = super::spawn_croc_transfer(
                Some("test-secret".to_string()),
                false,
                move |_, relay| {
                    assert!(relay.is_none());
                    fake_croc(&lines, 1)
                },
                |_| panic!("must not retry after payload begins or for compression errors"),
            );
            assert!(matches!(
                croc_terminal_message(rx),
                super::TransferMsg::Error(_)
            ));
        }
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY; uses the configured croc relay"]
    fn croc_real_text_and_file_round_trip() {
        use super::{croc_receive, CrocReceiveOptions, CrocSendOptions, TransferMsg};
        use std::time::{Duration, Instant};
        struct CancelOnDrop(super::ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.request_cancel();
            }
        }
        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
        let require_direct = std::env::var_os("DATABEAM_CROC_TEST_REQUIRE_DIRECT").is_some();
        let temp = tempfile::tempdir().unwrap();
        let text = "DataBeam live regression test — hello from croc";
        let random: Vec<u8> = (0..262144).map(|_| rand::random()).collect();
        let repeated = vec![b'x'; 262144];
        for (text_mode, receiver_first) in [(true, false), (true, true), (false, false), (false, true)] {
            let output = temp.path().join(format!("{}-{receiver_first}", if text_mode { "text" } else { "files" }));
            std::fs::create_dir(&output).unwrap();
            let source_a = temp.path().join("random.bin");
            let source_b = temp.path().join("compressed.txt");
            std::fs::write(&source_a, &random).unwrap();
            std::fs::write(&source_b, &repeated).unwrap();
            let code = super::random_croc_code();
            let opts = CrocSendOptions {
                paths: if text_mode {
                    vec![]
                } else {
                    vec![source_a, source_b]
                },
                custom_code: Some(code.clone()),
                text_mode,
                text_value: text_mode.then(|| text.to_string()),
                route_preference: Default::default(),
                ..Default::default()
            };
            let start_receiver = || croc_receive(
                CrocReceiveOptions { code: code.clone(), output_dir: Some(output.clone()), ..Default::default() }, &binary,
            );
            let waiting_receiver = if receiver_first {
                let receiver = start_receiver();
                // Leave time for the relay to deliver keepalives before the
                // sender joins: the timing missed by sender-first smoke tests.
                std::thread::sleep(Duration::from_secs(3));
                Some(receiver)
            } else { None };
            // Normally force relay coverage. Direct mode uses the production
            // sender unchanged and must prove a direct route on both peers.
            let sender_binary = binary.clone();
            let (sender, send_handle) = if require_direct {
                super::croc_send(opts, &binary)
            } else {
                super::spawn_croc_transfer(
                    Some(code.clone()),
                    true,
                    move |code, relay| {
                        let mut cmd = super::croc_transfer_command(&sender_binary, code, relay);
                        // Croc 11.5.5 can also select Tailcat in auto mode;
                        // explicitly select relay for this relay-only trial.
                        cmd.args(["send", "--transport", "relay", "--no-local"]);
                        if let Some(text) = &opts.text_value {
                            cmd.arg("--text").arg(text);
                        } else {
                            cmd.arg("--").args(&opts.paths);
                        }
                        cmd
                    },
                    super::resolve_croc_relay,
                )
            };
            let (receiver, receive_handle) = waiting_receiver.unwrap_or_else(start_receiver);
            let send_handle = CancelOnDrop(send_handle);
            let receive_handle = CancelOnDrop(receive_handle);
            let deadline = Instant::now() + Duration::from_secs(90);
            let mut sent = false;
            let mut received = false;
            let mut received_text = false;
            let mut announced_code = false;
            let mut prepared = 0;
            let expected_preparation = if text_mode { text.len() as u64 } else { (random.len() + repeated.len()) as u64 };
            let mut saw_live_rate = false;
            let mut routes = [None; 2];
            let mut error = None;
            while Instant::now() < deadline && error.is_none() && !(sent && received) {
                for (is_receiver, rx) in [(false, &sender), (true, &receiver)] {
                    while let Ok(msg) = rx.try_recv() {
                        match msg {
                            TransferMsg::PreparationProgress(progress) if !is_receiver => {
                                assert_eq!(progress.total, expected_preparation);
                                assert!(progress.done >= prepared && progress.done <= progress.total);
                                prepared = progress.done;
                            }
                            TransferMsg::CrocRate(_) => saw_live_rate = true,
                            TransferMsg::Code(value) if !is_receiver => {
                                assert_eq!(prepared, expected_preparation, "code appeared before whole-selection preparation finished");
                                assert_eq!(value, code);
                                assert!(!sent, "code must reach the UI before completion");
                                announced_code = true;
                            }
                            TransferMsg::Completed if is_receiver => received = true,
                            TransferMsg::Completed => sent = true,
                            TransferMsg::Error(message) => error = Some(message),
                            TransferMsg::ReceivedText(text_value) if is_receiver => {
                                received_text = text_value == text;
                            }
                            TransferMsg::Output(line) => {
                                if let Some(route) = super::parse_croc_direction(&line) {
                                    routes[is_receiver as usize] = Some(route);
                                }
                                eprintln!(
                                    "{}: {line}",
                                    if is_receiver { "receiver" } else { "sender" }
                                );
                                if is_receiver && line.contains(text) {
                                    received_text = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(saw_live_rate, "Croc did not report live-rate capability");
            send_handle.0.request_cancel();
            receive_handle.0.request_cancel();
            assert!(error.is_none(), "{error:?}");
            assert!(sent && received, "transfer timed out");
            assert!(announced_code, "sender did not publish the share code");
            let expected_route = if require_direct {
                super::CrocRoute::Direct
            } else {
                super::CrocRoute::Relay
            };
            assert_eq!(routes, [Some(expected_route); 2], "both peers must report the actual route");
            if text_mode {
                assert!(received_text, "text bytes did not arrive");
            } else {
                assert_eq!(std::fs::read(output.join("random.bin")).unwrap(), random);
                assert_eq!(
                    std::fs::read(output.join("compressed.txt")).unwrap(),
                    repeated
                );
            }
        }
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY and a configured Croc relay"]
    fn croc_real_overwrite_conflict_keeps_name_and_existing_file() {
        use super::*;
        struct StopOnDrop(ProcessHandle);
        impl Drop for StopOnDrop { fn drop(&mut self) { self.0.request_cancel(); } }
        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
        let temp = tempfile::tempdir().unwrap();
        let name = "John's report copy.txt";
        let source = temp.path().join(name);
        let output = temp.path().join("received");
        fs::create_dir(&output).unwrap();
        fs::write(&source, b"new short payload").unwrap();
        let original = vec![b'o'; 4096];
        fs::write(output.join(name), &original).unwrap();
        let code = random_croc_code();
        let (receive_rx, receive_handle) = croc_receive(CrocReceiveOptions {
            code: code.clone(), output_dir: Some(output.clone()), ..Default::default()
        }, &binary);
        let _receiver = StopOnDrop(receive_handle);
        let (_send_rx, send_handle) = croc_send(CrocSendOptions {
            paths: vec![source], custom_code: Some(code), text_mode: false, text_value: None,
            route_preference: CrocRoutePreference::Auto, ..Default::default()
        }, &binary);
        let _sender = StopOnDrop(send_handle);
        let deadline = Instant::now() + Duration::from_secs(60);
        let error = loop {
            assert!(Instant::now() < deadline, "no real overwrite error");
            match receive_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Error(error)) => break error,
                Ok(TransferMsg::Completed) => panic!("collision was silently overwritten"),
                Ok(TransferMsg::Output(line)) => eprintln!("receiver: {line}"),
                _ => {}
            }
        };
        eprintln!("Real conflict result: {error}");
        assert!(error.starts_with("conflict-detected: "), "{error}");
        assert!(error.contains(name), "missing affected filename: {error}");
        let mut app = crate::DataBeamApp::default();
        app.selected_tool = crate::SelectedTool::Croc;
        app.view = crate::AppView::Receive;
        app.fail_transfer(error);
        assert!(matches!(app.transfer_state, crate::TransferState::Failed(ref message)
            if message.contains(name) && message.contains("Affected item:")));
        assert_eq!(fs::read(output.join(name)).unwrap(), original);
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY and network access for real EasySendMe handoff"]
    fn eazysendme_real_ticket_and_payload_round_trip() {
        use super::*;

        struct CancelOnDrop(ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) { self.0.request_cancel(); }
        }

        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("hybrid.bin");
        let bytes: Vec<u8> = (0..262144).map(|_| rand::random()).collect();
        fs::write(&source, &bytes).unwrap();
        let (share_rx, share_handle) = sendme_send(SendmeSendOptions {
            paths: vec![source],
            one_shot: true,
            blob_dir: Some(temp.path().join("sender-cache")),
            ..Default::default()
        }, "");
        let _share_guard = CancelOnDrop(share_handle);
        let mut prepared_bytes = None;
        let ticket = loop {
            match share_rx
                .recv_timeout(Duration::from_secs(45))
                .expect("native share startup")
            {
                TransferMsg::PreparationProgress(progress) => {
                    assert_eq!(progress.total, bytes.len() as u64);
                    assert!(progress.done >= prepared_bytes.unwrap_or(0));
                    prepared_bytes = Some(progress.done);
                }
                TransferMsg::Code(ticket) => {
                    assert_eq!(
                        prepared_bytes,
                        Some(bytes.len() as u64),
                        "preparation must finish before publishing the ticket"
                    );
                    break ticket;
                }
                TransferMsg::Error(error) => panic!("native share failed: {error}"),
                _ => {}
            }
        };

        // Exercise the same receiver-first Croc text handoff used by the GUI.
        let code = random_croc_code();
        let (receive_rx, receive_handle) = croc_receive_ticket(code.clone(), &binary, None, false).unwrap();
        let _receive_guard = CancelOnDrop(receive_handle);
        thread::sleep(Duration::from_secs(3));
        let (send_rx, send_handle) = croc_send(CrocSendOptions {
            paths: vec![], custom_code: Some(code), text_mode: true,
            text_value: Some(ticket.clone()),
            route_preference: CrocRoutePreference::Auto,
            ..Default::default()
        }, &binary);
        let _send_guard = CancelOnDrop(send_handle);
        let mut received_ticket = None;
        let (mut sent, mut received) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(90);
        while Instant::now() < deadline && !(sent && received) {
            for (receiver, rx) in [(false, &send_rx), (true, &receive_rx)] {
                while let Ok(message) = rx.try_recv() {
                    match message {
                        TransferMsg::Completed if receiver => received = true,
                        TransferMsg::Completed => sent = true,
                        TransferMsg::Error(error) => panic!("Croc ticket handoff failed: {error}"),
                        TransferMsg::ReceivedText(value) if receiver => {
                            received_ticket = Some(value);
                        }
                        TransferMsg::Output(line) if receiver => {
                            if let Some(value) = crate::normalize_sendme_ticket(&line) {
                                received_ticket = Some(value);
                            }
                        }
                        _ => {}
                    }
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(sent && received, "Croc ticket handoff timed out");
        assert_eq!(received_ticket.as_deref(), Some(ticket.as_str()));

        let output = temp.path().join("received");
        let (payload_rx, payload_handle) = sendme_receive(SendmeReceiveOptions {
            ticket: received_ticket.unwrap(), output_dir: Some(output.clone()),
            blob_dir: Some(temp.path().join("receiver-cache")), overwrite: false, verification_deadline: None,
            ..Default::default()
        }, "");
        let _payload_guard = CancelOnDrop(payload_handle);
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut completed = false;
        while Instant::now() < deadline && !completed {
            match payload_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Completed) => completed = true,
                Ok(TransferMsg::Error(error)) => {
                    while let Ok(event) = share_rx.try_recv() { eprintln!("native sender: {event:?}"); }
                    panic!("native receive failed: {error}");
                }
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(completed, "native payload timed out");
        assert_eq!(fs::read(output.join("hybrid.bin_databeam/hybrid.bin")).unwrap(), bytes);
    }

    #[test]
    fn sendme_stop_receiver_then_restart_sender_preserves_resume() {
        check_sendme_resume_after_receiver_stops(false, false);
    }

    #[test]
    fn sendme_one_shot_receiver_can_resume_with_the_same_ticket_after_pause() {
        check_sendme_resume_after_receiver_stops(true, false);
    }

    #[test]
    fn easy_sendme_receiver_can_resume_with_the_same_ticket_after_tray_exit() {
        check_sendme_resume_after_receiver_stops(true, true);
    }

    struct StopSendmeOnDrop(super::ProcessHandle);

    impl Drop for StopSendmeOnDrop {
        fn drop(&mut self) {
            self.0.request_cancel();
        }
    }

    #[test]
    fn sendme_broadcast_remains_available_after_two_completed_downloads() {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("broadcast.bin");
        let bytes = vec![0xb7; 512 * 1024];
        fs::write(&source, &bytes).unwrap();
        let (sender_rx, sender) = spawn_sendme_sender(SendmeSendOptions {
            paths: vec![source],
            one_shot: false,
            blob_dir: Some(temp.path().join("broadcast-sender")),
            ..Default::default()
        }, false, NativeRelayModeOption::Disabled);
        let _sender = StopSendmeOnDrop(sender);
        let ticket = loop {
            match sender_rx.recv_timeout(Duration::from_secs(10)).expect("start broadcast") {
                TransferMsg::Code(ticket) => break ticket,
                TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        };
        while !matches!(sender_rx.recv_timeout(Duration::from_secs(5)).expect("broadcast waiting"), TransferMsg::WaitingForReceiver) {}
        for cycle in 1..=2 {
            let output = temp.path().join(format!("receive-{cycle}"));
            let (receiver_rx, receiver) = spawn_sendme_receiver(SendmeReceiveOptions {
                ticket: ticket.clone(),
                output_dir: Some(output.clone()),
                blob_dir: Some(temp.path().join(format!("receive-cache-{cycle}"))),
                overwrite: true,
                verification_deadline: None,
                ..Default::default()
            }, NativeRelayModeOption::Disabled);
            let _receiver = StopSendmeOnDrop(receiver);
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match receiver_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("broadcast receive") {
                    TransferMsg::Completed => break,
                    TransferMsg::Error(error) | TransferMsg::SendmeSenderUnavailable(error) => panic!("{error}"),
                    _ => {}
                }
            }
            assert_eq!(fs::read(output.join("broadcast.bin_databeam/broadcast.bin")).unwrap(), bytes);
            let mut active = false;
            let mut completed = false;
            loop {
                match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("broadcast sender") {
                    TransferMsg::SenderTransferActivity => active = true,
                    TransferMsg::Output(line) if line == "finished sending to client" => completed = true,
                    TransferMsg::WaitingForReceiver => break,
                    TransferMsg::Error(error) => panic!("{error}"),
                    TransferMsg::PeerDisconnected | TransferMsg::ReceiverDisconnected => panic!("broadcast stopped after download"),
                    _ => {}
                }
            }
            assert!(active, "broadcast cycle {cycle} never became active");
            assert!(completed, "broadcast cycle {cycle} returned to waiting without confirming delivery");
        }
    }

    fn check_sendme_resume_after_receiver_stops(keep_sender: bool, tray_exit: bool) {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("resume.bin");
        let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        let mut file = fs::File::create(&source).unwrap();
        for _ in 0..256 { file.write_all(&chunk).unwrap(); }
        drop(file);
        let sender_options = || SendmeSendOptions {
            paths: vec![source.clone()], one_shot: true,
            blob_dir: Some(temp.path().join("sender-cache")),
            ..Default::default()
        };
        let receive_options = |ticket| SendmeReceiveOptions {
            ticket, output_dir: Some(temp.path().join("received")),
            blob_dir: Some(temp.path().join("receiver-cache")), overwrite: true, verification_deadline: None,
            ..Default::default()
        };
        let next_ticket = |rx: &mpsc::Receiver<TransferMsg>| loop {
            match rx.recv_timeout(Duration::from_secs(45)).expect("sender startup") {
                TransferMsg::Code(ticket) => break ticket,
                TransferMsg::Error(error) => panic!("sender startup: {error}"), _ => {}
            }
        };
        let (sender_rx, sender) = spawn_sendme_sender(sender_options(), false, NativeRelayModeOption::Disabled);
        let sender = StopSendmeOnDrop(sender);
        let first_ticket = next_ticket(&sender_rx);
        let (receiver_rx, receiver) = spawn_sendme_receiver(receive_options(first_ticket.clone()), NativeRelayModeOption::Disabled);
        let mut receiving_app = crate::DataBeamApp::default();
        receiving_app.transfer_handle = Some(receiver);
        receiving_app.transfer_state = crate::TransferState::Running;
        receiving_app.selected_tool = if tray_exit { crate::SelectedTool::EazySendme } else { crate::SelectedTool::Sendme };
        receiving_app.view = crate::AppView::Receive;
        let deadline = Instant::now() + Duration::from_secs(45);
        let stopped_at = loop {
            assert!(Instant::now() < deadline, "no partial receive progress");
            match receiver_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Progress(progress)) if progress > 0.0 && progress < 1.0 => {
                    if tray_exit {
                        receiving_app.apply_tray_action(&egui::Context::default(), crate::tray::TrayAction::Quit);
                    } else {
                        receiving_app.cancel_transfer();
                    }
                    drop(receiving_app);
                    break progress;
                }
                Ok(TransferMsg::Error(error)) => panic!("first receive: {error}"),
                Ok(TransferMsg::Completed) => panic!("test failed to interrupt a partial receive"),
                _ => {}
            }
        };
        loop {
            match receiver_rx.recv_timeout(Duration::from_secs(3)) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(error) => panic!("receiver worker remained active after interruption: {error}"),
                _ => {}
            }
        }
        let cached = get_sendme_blob_directory_size(&first_ticket, Some(&temp.path().join("receiver-cache")));
        eprintln!("Stopped receiver at {stopped_at:.3}; cache contains {cached} bytes");
        assert!(cached > 0, "Stop discarded the partial receiver store");
        let (sender_rx, _sender, second_ticket) = if keep_sender {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(TransferMsg::ReceiverDisconnected) => break,
                    Ok(TransferMsg::Error(error)) => panic!("sender stopped after disconnect: {error}"),
                    Ok(TransferMsg::PeerDisconnected) => panic!("sender reported success after interruption"),
                    Ok(_) => {},
                    Err(error) => panic!("sender did not report receiver interruption: {error}"),
                }
            }
            (sender_rx, sender, first_ticket.clone())
        } else {
            sender.0.request_cancel();
            loop {
                match sender_rx.recv_timeout(Duration::from_secs(5)) {
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(error) => panic!("sender worker did not stop: {error}"),
                    _ => {}
                }
            }
            let (rx, sender) = spawn_sendme_sender(sender_options(), false, NativeRelayModeOption::Disabled);
            let ticket = next_ticket(&rx);
            (rx, StopSendmeOnDrop(sender), ticket)
        };
        assert_eq!(native_ticket_to_hex_hash(&first_ticket), native_ticket_to_hex_hash(&second_ticket), "same payload must keep the collection hash");
        let (receiver_rx, second_receiver) = spawn_sendme_receiver(receive_options(second_ticket), NativeRelayModeOption::Disabled);
        let _second_receiver = StopSendmeOnDrop(second_receiver);
        let mut resumed = None;
        let mut completed = false;
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline && !completed {
            match receiver_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Progress(progress)) => { resumed.get_or_insert(progress); }
                Ok(TransferMsg::Completed) => completed = true,
                Ok(TransferMsg::Error(error)) => panic!("resumed receive: {error}"), _ => {}
            }
        }
        assert!(completed, "resumed transfer did not finish");
        assert!(resumed.unwrap_or(0.0) > 0.0, "receiver restarted at zero despite {cached} cached bytes");
        let sender_baseline = sender_rx.try_iter().find_map(|event| match event {
            TransferMsg::SendmeSenderProgress { done, total, speed_bps } if done > 0 => Some((done, total, speed_bps)),
            _ => None,
        }).expect("no resumed sender progress");
        eprintln!("Resumed receiver at {:.6}; sender at {} / {} bytes, {} B/s", resumed.unwrap(), sender_baseline.0, sender_baseline.1, sender_baseline.2);
        assert!(sender_baseline.0 > 0 && sender_baseline.0 < sender_baseline.1);
        assert_eq!(sender_baseline.2, 0.0, "cached data must not count as new upload speed");
        let received = fs::read(temp.path().join("received/resume.bin_databeam/resume.bin")).unwrap();
        assert_eq!(received.len(), chunk.len() * 256);
        assert!(received.chunks(chunk.len()).all(|part| part == chunk.as_slice()));
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(TransferMsg::PeerDisconnected) => break,
                Ok(TransferMsg::ReceiverDisconnected) => panic!("sender reported a disconnect after successful resume"),
                Ok(TransferMsg::Error(error)) => panic!("sender failed after receiver saved files: {error}"),
                Ok(_) => {},
                Err(error) => panic!("sender did not confirm resumed transfer: {error}"),
            }
        }
    }

    #[test]
    fn sendme_verification_timeout_preserves_partial_cache_and_can_resume_later() {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("timeout-resume.bin");
        let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 241) as u8).collect();
        {
            let mut file = fs::File::create(&source).unwrap();
            for _ in 0..128 {
                file.write_all(&chunk).unwrap();
            }
        }
        let sender_cache = temp.path().join("sender-cache");
        let receiver_cache = temp.path().join("receiver-cache");
        let output = temp.path().join("received");
        let next_ticket = |rx: &mpsc::Receiver<TransferMsg>| loop {
            match rx.recv_timeout(Duration::from_secs(30)).expect("sender startup") {
                TransferMsg::Code(ticket) => break ticket,
                TransferMsg::Error(error) => panic!("sender startup: {error}"),
                _ => {}
            }
        };

        let (sender_rx, sender) = spawn_sendme_sender(
            SendmeSendOptions {
                paths: vec![source.clone()],
                one_shot: true,
                blob_dir: Some(sender_cache.clone()),
                ..Default::default()
            },
            false,
            NativeRelayModeOption::Disabled,
        );
        let sender = StopSendmeOnDrop(sender);
        let first_ticket = next_ticket(&sender_rx);

        let (receiver_rx, receiver) = spawn_sendme_receiver(
            SendmeReceiveOptions {
                ticket: first_ticket.clone(),
                output_dir: Some(output.clone()),
                blob_dir: Some(receiver_cache.clone()),
                overwrite: true,
                verification_deadline: None,
                ..Default::default()
            },
            NativeRelayModeOption::Disabled,
        );
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            match receiver_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Progress(p)) if p > 0.0 && p < 1.0 => {
                    receiver.request_cancel();
                    break;
                }
                Ok(TransferMsg::Error(error)) => panic!("initial receive failed: {error}"),
                Ok(TransferMsg::Completed) => panic!("expected partial receive before cancel"),
                _ => {}
            }
        }
        while !matches!(
            receiver_rx.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {}

        // Stop sender so resume hits the verification deadline against an offline endpoint.
        sender.0.request_cancel();
        while !matches!(
            sender_rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {}
        drop(sender);

        fn partial_payload_bytes(root: &Path) -> u64 {
            fs::read_dir(root)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with(".sendme-recv-"))
                .map(|e| {
                    fs::read_dir(e.path().join("data"))
                        .ok()
                        .into_iter()
                        .flatten()
                        .filter_map(|f| f.ok())
                        .filter_map(|f| f.metadata().ok().map(|m| m.len()))
                        .sum::<u64>()
                })
                .sum()
        }

        let cached_before = get_sendme_blob_directory_size(&first_ticket, Some(&receiver_cache));
        let payload_before = partial_payload_bytes(&receiver_cache);
        assert!(cached_before > 0 && payload_before > 0, "expected partial cache bytes before failed resume");

        let (timeout_rx, timeout_handle) = spawn_sendme_receiver(
            SendmeReceiveOptions {
                ticket: first_ticket.clone(),
                output_dir: Some(output.clone()),
                blob_dir: Some(receiver_cache.clone()),
                overwrite: true,
                verification_deadline: Some(Instant::now() + Duration::from_millis(600)),
                ..Default::default()
            },
            NativeRelayModeOption::Disabled,
        );
        let _timeout_guard = StopSendmeOnDrop(timeout_handle);
        let timeout_deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_error = false;
        while Instant::now() < timeout_deadline {
            match timeout_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(TransferMsg::SendmeSenderUnavailable(_)) | Ok(TransferMsg::Error(_)) => {
                    saw_error = true;
                }
                Ok(TransferMsg::Completed) => panic!("offline resume unexpectedly completed"),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
        }
        drop(_timeout_guard);
        assert!(saw_error, "offline resume did not report a verification timeout or unavailability");
        let cached_after = get_sendme_blob_directory_size(&first_ticket, Some(&receiver_cache));
        let payload_after = partial_payload_bytes(&receiver_cache);
        assert!(
            cached_after > 0 && payload_after >= payload_before,
            "failed resume shrank partial payload cache: payload_before={payload_before} payload_after={payload_after} total_before={cached_before} total_after={cached_after}"
        );

        // Restart sender and verify cached bytes still complete the transfer cleanly.
        let (sender2_rx, sender2) = spawn_sendme_sender(
            SendmeSendOptions {
                paths: vec![source],
                one_shot: true,
                blob_dir: Some(sender_cache),
                ..Default::default()
            },
            false,
            NativeRelayModeOption::Disabled,
        );
        let _sender2 = StopSendmeOnDrop(sender2);
        let second_ticket = next_ticket(&sender2_rx);
        let (resume_rx, resume_handle) = spawn_sendme_receiver(
            SendmeReceiveOptions {
                ticket: second_ticket,
                output_dir: Some(output.clone()),
                blob_dir: Some(receiver_cache),
                overwrite: true,
                verification_deadline: Some(Instant::now() + Duration::from_secs(20)),
                ..Default::default()
            },
            NativeRelayModeOption::Disabled,
        );
        let _resume = StopSendmeOnDrop(resume_handle);
        let mut first_progress = None;
        let mut completed = false;
        let complete_deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < complete_deadline && !completed {
            match resume_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(TransferMsg::Progress(p)) => {
                    first_progress.get_or_insert(p);
                }
                Ok(TransferMsg::Completed) => completed = true,
                Ok(TransferMsg::Error(e)) => panic!("recovery after timeout failed: {e}"),
                _ => {}
            }
        }
        assert!(completed, "recovery transfer did not complete");
        assert!(first_progress.unwrap_or(0.0) > 0.0);
        let received = fs::read(output.join("timeout-resume.bin_databeam/timeout-resume.bin")).unwrap();
        assert_eq!(received.len(), chunk.len() * 128);
    }

    #[test]
    #[ignore = "manual croc web interop: DATABEAM_CROC_TEST_BINARY, DATABEAM_CROC_WEB_CODE, DATABEAM_CROC_WEB_MODE"]
    fn croc_web_text_interop() {
        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
        let code = std::env::var("DATABEAM_CROC_WEB_CODE").unwrap();
        let mode = std::env::var("DATABEAM_CROC_WEB_MODE").unwrap();
        let file = std::env::var_os("DATABEAM_CROC_WEB_FILE").map(std::path::PathBuf::from);
        let text = "DataBeam croc regression test — text 2026-10-23";
        let output = tempfile::tempdir().unwrap();
        let (rx, handle) = if mode == "receive" {
            super::croc_receive(
                super::CrocReceiveOptions {
                    code,
                    output_dir: Some(output.path().to_owned()),
                    ..Default::default()
                },
                &binary,
            )
        } else {
            assert_eq!(mode, "send");
            super::croc_send(
                super::CrocSendOptions {
                    paths: file.clone().into_iter().collect(),
                    custom_code: Some(code),
                    text_mode: file.is_none(),
                    text_value: file.is_none().then(|| text.to_owned()),
                    route_preference: Default::default(),
                    ..Default::default()
                },
                &binary,
            )
        };
        let mut received = false;
        let result = loop {
            match rx.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(super::TransferMsg::Output(line)) => {
                    received |= line.contains(text);
                    eprintln!("{line}");
                }
                Ok(super::TransferMsg::ReceivedText(value)) => {
                    received = value == text;
                }
                Ok(super::TransferMsg::Completed) => break Ok(()),
                Ok(super::TransferMsg::Error(error)) => break Err(error),
                Ok(_) => {}
                Err(error) => break Err(error.to_string()),
            }
        };
        handle.request_cancel();
        result.unwrap();
        if mode == "receive" {
            if let Some(source) = file {
                assert_eq!(std::fs::read(output.path().join(source.file_name().unwrap())).unwrap(),
                    std::fs::read(source).unwrap(), "web file bytes did not match");
            } else {
                assert!(received, "text did not arrive intact");
            }
        }
    }

    #[test]
    fn croc_bundled_engine_extracts_and_reports_patched_version() {
        if super::CROC_GZ.is_empty() { return; } // unbundled development builds
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join(super::managed_binary_name(&super::Tool::Croc));
        super::restore_bundled_croc_to(&binary, super::CROC_GZ, super::CROC_BINARY_SHA256).unwrap();
        assert!(super::verify_croc_version(&super::croc_version_string(&binary.to_string_lossy()).unwrap(),
            super::SUPPORTED_CROC_VERSION).is_ok());
        assert!(super::verify_croc_version("croc version 11.2.5", super::SUPPORTED_CROC_VERSION).is_err());
        assert!(super::verify_croc_version("croc version 11.5.5", super::SUPPORTED_CROC_VERSION).is_err());
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn croc_bundle_repairs_bad_cache_and_preserves_it_on_invalid_payload() {
        use std::io::Write;
        use sha2::{Digest, Sha256};
        let bytes = b"patched Croc fixture";
        let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        let gzip = encoder.finish().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("croc");
        std::fs::write(&binary, b"old unpatched copy").unwrap();
        super::restore_bundled_croc_to(&binary, &gzip, &hash).unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), bytes);
        assert!(super::restore_bundled_croc_to(&binary, &gzip, "wrong hash").is_err());
        assert_eq!(std::fs::read(&binary).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
        assert!(super::restore_bundled_croc_to(&binary, &[], &hash).is_err());
    }

    #[test]
    fn croc_prune_stale_cache_removes_old_versions_and_legacy_binary_only() {
        let temp = tempfile::tempdir().unwrap();
        let bin_dir = temp.path();
        let active_dir_name = super::active_croc_cache_dir_name();
        let active_dir = bin_dir.join(&active_dir_name);
        let old_dir_a = bin_dir.join("croc-11.2.5-x86_64");
        let old_dir_b = bin_dir.join("croc-11.5.5-x86_64");
        let sendme_dir = bin_dir.join("sendme-keep");
        fs::create_dir_all(&active_dir).unwrap();
        fs::create_dir_all(&old_dir_a).unwrap();
        fs::create_dir_all(&old_dir_b).unwrap();
        fs::create_dir_all(&sendme_dir).unwrap();
        let active_bin = active_dir.join(super::managed_binary_name(&super::Tool::Croc));
        let old_bin = old_dir_a.join(super::managed_binary_name(&super::Tool::Croc));
        let legacy_bin = bin_dir.join(super::managed_binary_name(&super::Tool::Croc));
        let unrelated_file = bin_dir.join("sendme.note");
        fs::write(&active_bin, b"current").unwrap();
        fs::write(&old_bin, b"stale").unwrap();
        fs::write(&legacy_bin, b"legacy").unwrap();
        fs::write(&unrelated_file, b"keep").unwrap();

        super::prune_stale_croc_cache(bin_dir, &active_dir_name);

        assert!(active_bin.is_file());
        assert!(!old_dir_a.exists());
        assert!(!old_dir_b.exists());
        assert!(!legacy_bin.exists());
        assert!(sendme_dir.is_dir());
        assert!(unrelated_file.is_file());
    }

    #[test]
    fn croc_transfer_command_isolates_config_dir_from_user_home() {
        let cmd = super::croc_transfer_command_with_sas("croc", Some("code-123"), None, false, None);
        let expected = super::croc_config_dir();
        let configured = cmd
            .get_envs()
            .find_map(|(k, v)| (k == std::ffi::OsStr::new("CROC_CONFIG_DIR")).then_some(v))
            .flatten()
            .expect("CROC_CONFIG_DIR must be explicitly set");
        assert_eq!(std::path::Path::new(configured), expected.as_path());
        assert!(expected.ends_with(std::path::Path::new("databeam").join("croc-config")));
        assert!(expected.is_dir());
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY; uses the configured croc relay"]
    fn croc_real_transfer_ignores_seeded_user_croc_config() {
        use super::{CrocReceiveOptions, CrocSendOptions, TransferMsg};
        use std::time::{Duration, Instant};
        struct CancelOnDrop(super::ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.request_cancel();
            }
        }
        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
        let temp = tempfile::tempdir().unwrap();
        let fake_home = temp.path().join("home");
        let fake_xdg = temp.path().join("xdg");
        for root in [fake_home.join(".config").join("croc"), fake_xdg.join("croc")] {
            fs::create_dir_all(&root).unwrap();
            fs::write(
                root.join("send.json"),
                r#"{"Quiet":true,"Ask":true,"OnlyLocal":true,"Transport":"tcp"}"#,
            )
            .unwrap();
            fs::write(
                root.join("receive.json"),
                r#"{"Stdout":true,"Quiet":true,"Ask":true,"Confirm":true,"OnlyLocal":true}"#,
            )
            .unwrap();
        }
        let source = temp.path().join("seeded-config-check.txt");
        let payload = b"DataBeam CROC_CONFIG_DIR isolation check";
        fs::write(&source, payload).unwrap();
        let output = temp.path().join("received");
        fs::create_dir_all(&output).unwrap();
        let code = super::random_croc_code();

        let sender_bin = binary.clone();
        let send_home = fake_home.clone();
        let send_xdg = fake_xdg.clone();
        let send_opts = CrocSendOptions {
            paths: vec![source.clone()],
            custom_code: Some(code.clone()),
            ..Default::default()
        };
        let (sender, send_handle) = super::spawn_croc_transfer(
            Some(code.clone()),
            true,
            move |code, relay| {
                let mut cmd = super::croc_transfer_command(&sender_bin, code, relay);
                cmd.env("HOME", &send_home)
                    .env("USERPROFILE", &send_home)
                    .env("XDG_CONFIG_HOME", &send_xdg);
                cmd.args(["send", "--transport", "relay", "--no-local", "--"])
                    .args(&send_opts.paths);
                cmd
            },
            super::resolve_croc_relay,
        );

        let recv_bin = binary.clone();
        let recv_home = fake_home;
        let recv_xdg = fake_xdg;
        let recv_out = output.clone();
        let recv_opts = CrocReceiveOptions {
            code: code.clone(),
            output_dir: Some(recv_out.clone()),
            ..Default::default()
        };
        let (receiver, receive_handle) = super::spawn_croc_transfer(
            Some(recv_opts.code.clone()),
            false,
            move |code, relay| {
                let mut cmd = super::croc_transfer_command_with_sas(&recv_bin, code, relay, false, None);
                cmd.env("HOME", &recv_home)
                    .env("USERPROFILE", &recv_home)
                    .env("XDG_CONFIG_HOME", &recv_xdg);
                cmd.arg("--out").arg(&recv_out);
                cmd
            },
            super::resolve_croc_relay,
        );
        let send_handle = CancelOnDrop(send_handle);
        let receive_handle = CancelOnDrop(receive_handle);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut sent = false;
        let mut received = false;
        let mut error = None;
        while Instant::now() < deadline && error.is_none() && !(sent && received) {
            for (is_receiver, rx) in [(false, &sender), (true, &receiver)] {
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        TransferMsg::Completed if is_receiver => received = true,
                        TransferMsg::Completed => sent = true,
                        TransferMsg::Error(message) => error = Some(message),
                        _ => {}
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        send_handle.0.request_cancel();
        receive_handle.0.request_cancel();
        assert!(error.is_none(), "{error:?}");
        assert!(sent && received, "seeded config interfered with transfer");
        assert_eq!(fs::read(output.join("seeded-config-check.txt")).unwrap(), payload);
    }
    use std::fs;

    #[test]
    fn sender_preparation_cancel_does_not_publish_ticket() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("payload");
        fs::create_dir(&source).unwrap();
        for index in 0..100 {
            fs::write(
                source.join(format!("file-{index}")),
                b"cancellation fixture",
            )
            .unwrap();
        }
        let cache = directory.path().join("cache");
        let (rx, handle) = super::sendme_send(
            super::SendmeSendOptions {
                paths: vec![source],
                one_shot: true,
                blob_dir: Some(cache.clone()),
                ..Default::default()
            },
            "",
        );
        assert!(matches!(
            rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap(),
            super::TransferMsg::Started
        ));
        handle.request_cancel();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut cancelled = false;
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(super::TransferMsg::Code(_)) => {
                    panic!("cancelled preparation published a ticket")
                }
                Ok(super::TransferMsg::Error(message)) => {
                    assert_eq!(message, "Transfer cancelled");
                    cancelled = true;
                }
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(error) => {
                    handle.request_cancel();
                    panic!("cancelled preparation worker did not stop: {error}");
                }
            }
        }
        assert!(cancelled);
        let base = super::sender_blob_base_dir(Some(&cache)).unwrap();
        if base.exists() {
            assert_eq!(
                fs::read_dir(base).unwrap().count(),
                0,
                "preparation cache leaked"
            );
        }
    }

    #[test]
    fn sender_preparation_scan_checks_cancel_before_reading_paths() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let error =
            super::derive_payload_root_name(&[std::path::PathBuf::from("missing")], &cancel)
                .unwrap_err();
        assert_eq!(error, "Transfer cancelled");
    }

    #[test]
    fn cleanup_removes_only_sendme_send_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path();

        let sendme_a = base.join(".sendme-send-a");
        let sendme_b = base.join(".sendme-send-b");
        let keep_dir = base.join("keep-dir");
        let keep_file = base.join(".sendme-recv-a");

        fs::create_dir_all(&sendme_a).expect("mkdir sendme a");
        fs::create_dir_all(&sendme_b).expect("mkdir sendme b");
        fs::create_dir_all(&keep_dir).expect("mkdir keep dir");
        fs::write(&keep_file, b"keep").expect("write keep file");

        cleanup_sendme_send_dirs(base);

        assert!(!sendme_a.exists());
        assert!(!sendme_b.exists());
        assert!(keep_dir.exists());
        assert!(keep_file.exists());
    }

    #[test]
    fn managed_croc_path_roundtrip() {
        use super::{is_managed_croc_binary, managed_binary_path, Tool};

        // Whatever the platform cache dir is, the managed path must
        // recognize itself and reject foreign locations.
        let managed = managed_binary_path(&Tool::Croc)
            .to_string_lossy()
            .to_string();
        assert!(is_managed_croc_binary(&managed));
        assert!(!is_managed_croc_binary("/usr/local/bin/croc"));
        assert!(!is_managed_croc_binary(""));
    }

    #[test]
    fn croc_update_check_output_parses() {
        use super::{parse_croc_update_check_output, CrocUpdateCheck};
        assert!(matches!(
            parse_croc_update_check_output("croc v11.5.0 is up to date.\n"),
            CrocUpdateCheck::UpToDate { .. }
        ));
        match parse_croc_update_check_output("croc v11.5.0 is available (current: v11.2.5).\n") {
            CrocUpdateCheck::Available { current, latest, .. } => {
                assert_eq!(current, "v11.2.5");
                assert_eq!(latest, "v11.5.0");
            }
            other => panic!("expected Available, got {other:?}"),
        }
        // Legacy binary without the update subcommand surfaces a receive-code
        // prompt instead of update output.
        assert!(matches!(
            parse_croc_update_check_output("Enter receive code: could not read receive code: EOF"),
            CrocUpdateCheck::Unsupported { .. }
        ));
        // Package-managed installs print guidance instead of self-updating.
        assert!(matches!(
            parse_croc_update_check_output(
                "croc v11.5.0 is available (current: v11.2.5).\nUpgrade with Scoop: scoop update croc"
            ),
            CrocUpdateCheck::NotWritable { .. }
        ));
        // Unrecognized output stays Unknown (retried later, never acted on).
        assert!(matches!(
            parse_croc_update_check_output("something unexpected"),
            CrocUpdateCheck::Unknown { .. }
        ));
    }

    #[test]
    fn croc_update_apply_output_parses() {
        use super::parse_croc_update_apply_output;

        let ok = parse_croc_update_apply_output(
            "croc v11.5.0 is available (current: v11.2.5).\nUpdated croc from v11.2.5 to v11.5.0.\n",
        );
        assert!(ok.updated);
        assert_eq!(ok.new_version.as_deref(), Some("v11.5.0"));

        let cancelled =
            parse_croc_update_apply_output("croc v11.5.0 is available (current: v11.2.5).\nUpdate cancelled.\n");
        assert!(!cancelled.updated);

        let up_to_date = parse_croc_update_apply_output("croc v11.5.0 is up to date.\n");
        assert!(!up_to_date.updated);
        assert!(up_to_date.already_up_to_date);

        // Live Windows refusal: self-update can never apply in place.
        let refused = parse_croc_update_apply_output(
            "croc v11.5.1 is available (current: v11.5.0).\nThis platform cannot safely replace the running executable in place.\n",
        );
        assert!(!refused.updated);
        assert!(!refused.already_up_to_date);
        assert!(refused.needs_redownload);

        // Unix refusal without official-installer registration.
        let unregistered = parse_croc_update_apply_output(
            "This installation is not registered as an official standalone install.\n",
        );
        assert!(!unregistered.updated);
        assert!(unregistered.needs_redownload);
    }

    #[test]
    fn standalone_refusal_with_installer_guidance_reaches_download_fallback() {
        for reason in [
            "This installation is not registered as an official standalone install.",
            "The official installer registration does not match the running executable.",
            "This platform cannot safely replace the running executable in place.",
        ] {
            let output = format!("croc v11.5.1 is available (current: v11.5.0).\n{reason}\nUpgrade with the official installer: curl https://getcroc.com | bash\n");
            let outcome = super::parse_croc_update_apply_output(&output);
            assert!(outcome.needs_redownload, "{output}");
            assert!(!outcome.not_writable, "{output}");
        }
        let package = super::parse_croc_update_apply_output(
            "The running croc command resolves through a symlink and will not be overwritten.\nUpgrade with Homebrew: brew upgrade croc"
        );
        assert!(package.not_writable);
        assert!(!package.needs_redownload);
    }

    #[test]
    fn unchanged_installed_version_cannot_report_update_success() {
        assert!(super::verify_croc_version("croc version 11.5.0", "v11.5.1").is_err());
        assert!(super::verify_croc_version("croc version 11.5.1\n", "v11.5.1").is_ok());
        assert!(super::verify_croc_version("", "v11.5.1").is_err());
    }

    #[test]
    fn managed_asset_digest_verification() {
        use sha2::{Digest, Sha256};
        let bytes = b"asset-bytes";
        let good: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert!(super::verify_asset_digest(bytes, Some(&format!("sha256:{good}"))).is_ok());
        assert!(super::verify_asset_digest(bytes, Some(&format!("sha256:{}", "0".repeat(64)))).is_err());
        assert!(super::verify_asset_digest(bytes, None).is_ok());
        assert!(super::verify_asset_digest(bytes, Some("md5:whatever")).is_ok());
    }

    #[test]
    fn failed_managed_extraction_preserves_working_binary() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join(super::managed_binary_name(&super::Tool::Croc));
        std::fs::write(&binary, b"working binary").unwrap();
        assert!(super::stage_managed_binary(
            &super::Tool::Croc, "croc.zip", b"invalid archive", "v11.5.1", &binary
        ).is_err());
        assert_eq!(std::fs::read(&binary).unwrap(), b"working binary");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn staged_archive_replaces_binary_after_extraction() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let name = super::managed_binary_name(&super::Tool::Sendme);
        let binary = dir.path().join(&name);
        std::fs::write(&binary, b"previous binary").unwrap();
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        archive.start_file(&name, zip::write::FileOptions::default()).unwrap();
        archive.write_all(b"replacement binary").unwrap();
        let archive = archive.finish().unwrap().into_inner();
        super::stage_managed_binary(&super::Tool::Sendme, "sendme.zip", &archive, "v1.0.0", &binary).unwrap();
        assert_eq!(std::fs::read(&binary).unwrap(), b"replacement binary");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn croc_command_surfaces_nonzero_exit_status() {
        let error = super::run_croc_command("cmd.exe", &["/D", "/C", "echo network unavailable & exit /B 7"], None).unwrap_err();
        assert!(error.contains("network unavailable"), "{error}");
        assert!(error.contains("7"), "{error}");
    }

    #[test]
    fn test_extract_croc_code_sender_shapes() {
        use super::extract_croc_code;

        // croc 11.5.0 generated/custom sender line (Eazy + Croc modes).
        assert_eq!(
            extract_croc_code("croc asdfasdf (code copied to clipboard)"),
            Some("asdfasdf".to_string())
        );
        assert_eq!(
            extract_croc_code("croc coach-wasp-quill (code copied to clipboard)"),
            Some("coach-wasp-quill".to_string())
        );
        for line in [
            "croc --relay 142.132.189.179:9009 lip-swab-jab (code copied to clipboard)",
            "croc --relay relay.example:9009 lip-swab-jab (code copied to clipboard)",
            "[Croc] croc --relay6 [::1]:9009 lip-swab-jab (code copied to clipboard)",
            "croc --relay 127.0.0.1:9009 --relay6 [::1]:9009 lip-swab-jab (code copied to clipboard)",
        ] {
            assert_eq!(extract_croc_code(line).as_deref(), Some("lip-swab-jab"), "{line}");
        }
        // Tolerate a log-level tag prefix.
        assert_eq!(
            extract_croc_code("[Croc] croc asdfasdf (code copied to clipboard)"),
            Some("asdfasdf".to_string())
        );
        // Legacy shapes keep working.
        assert_eq!(
            extract_croc_code("Code is: ocean-monkey-42"),
            Some("ocean-monkey-42".to_string())
        );
        assert_eq!(
            extract_croc_code("CROC_SECRET=\"asdfasdf\" croc"),
            Some("asdfasdf".to_string())
        );
        // Must not fire on subcommand echoes, progress, or links.
        assert_eq!(extract_croc_code("croc send file.txt"), None);
        assert_eq!(extract_croc_code("croc relay"), None);
        assert_eq!(extract_croc_code("croc --relay"), None);
        assert_eq!(extract_croc_code("croc --relay relay.example:9009"), None);
        assert_eq!(extract_croc_code("croc --relay relay.example:9009 send file.txt (example)"), None);
        assert_eq!(extract_croc_code("Sending (->192.168.1.60:56052)"), None);
        assert_eq!(
            extract_croc_code("Or open: https://getcroc.com/?code=asdfasdf"),
            None
        );
        assert_eq!(extract_croc_code("Sending 'text' (222 B)"), None);
        assert_eq!(extract_croc_code(""), None);
    }

    #[test]
    fn croc_network_change_watch_fast_fails_only_stalled_relay_or_direct_payloads() {
        use super::{CrocRoute, CrocTransferWatch};
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let mut watch = CrocTransferWatch::new(true, 10);
        watch.observe_line("Sending (->1.getcroc.com:9009)", start);
        watch.observe_line("DATABEAM_ROUTE_V1 relay", start);
        watch.observe_line(
            r#"DATABEAM_TRANSFER_V1 {"done":1024,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
            start,
        );
        // No network change: slow transfer must never fast-fail even after 30s.
        assert!(!watch.poll_epoch(10, start + Duration::from_secs(30)));

        // Network changes at t=31s while progress is stalled.
        let changed = start + Duration::from_secs(31);
        assert!(!watch.poll_epoch(11, changed));
        // A buffered flush 150ms after the network change must NOT clear pending_change_at.
        watch.observe_line(
            r#"DATABEAM_TRANSFER_V1 {"done":1536,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
            changed + Duration::from_millis(150),
        );
        assert!(!watch.poll_epoch(11, changed + Duration::from_secs(4)));
        assert!(!watch.poll_epoch(11, changed + Duration::from_millis(5149)));
        assert!(watch.poll_epoch(11, changed + Duration::from_millis(5150)));

        // Sustained progress resuming >=2s after change clears the pending fast-fail.
        watch.observe_line(
            r#"DATABEAM_TRANSFER_V1 {"done":2048,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
            changed + Duration::from_secs(3),
        );
        assert!(!watch.poll_epoch(11, changed + Duration::from_secs(10)));

        // Receiver at 100% (all files done) enters verifying_or_saving protection before explicit SAVING line.
        let mut completed_rx = CrocTransferWatch::new(true, 1);
        completed_rx.observe_line("Receiving (<-1.getcroc.com:9009)", start);
        completed_rx.observe_line(
            r#"DATABEAM_TRANSFER_V1 {"done":10240,"total":10240,"speed_bps":1024.0,"files_done":1,"files_total":1}"#,
            start + Duration::from_secs(1),
        );
        assert!(!completed_rx.poll_epoch(2, start + Duration::from_secs(2)));
        assert!(!completed_rx.poll_epoch(2, start + Duration::from_secs(15)));

        // Active SAS/offer gate or verify phase suppresses fast-fail.
        assert!(!watch.poll_epoch(12, changed + Duration::from_secs(11)));
        watch.enter_gate();
        assert!(!watch.poll_epoch(12, changed + Duration::from_secs(20)));
        watch.exit_gate();
        watch.observe_line("DATABEAM_VERIFY_V1", changed + Duration::from_secs(21));
        assert!(!watch.poll_epoch(12, changed + Duration::from_secs(30)));

        // Direct LAN route is fast-failed too, whereas Tailcat (derp or %Tailscale direct) is excluded.
        let mut direct_lan = CrocTransferWatch::new(true, 1);
        direct_lan.observe_line("Receiving (192.168.1.50:9009<-192.168.1.10)", start);
        assert_eq!(direct_lan.route, Some(CrocRoute::Direct));
        assert!(!direct_lan.tailcat_active);
        assert!(!direct_lan.poll_epoch(2, start + Duration::from_secs(1)));
        assert!(direct_lan.poll_epoch(2, start + Duration::from_secs(6)));

        let mut tailcat_derp = CrocTransferWatch::new(true, 1);
        tailcat_derp.observe_line("DATABEAM_ROUTE_V1 derp", start);
        tailcat_derp.observe_line("Receiving (->10.0.0.1)", start);
        assert!(!tailcat_derp.poll_epoch(2, start + Duration::from_secs(1)));
        assert!(!tailcat_derp.poll_epoch(2, start + Duration::from_secs(20)));

        let mut tailcat_direct = CrocTransferWatch::new(true, 1);
        tailcat_direct.observe_line("Sending (10.0.0.2->169.254.83.107%Tailscale)", start);
        assert!(!tailcat_direct.poll_epoch(2, start + Duration::from_secs(1)));
        assert!(!tailcat_direct.poll_epoch(2, start + Duration::from_secs(20)));
    }

    #[test]
    fn croc_route_preference_file_arguments_cover_all_four_modes() {
        use super::CrocRoutePreference;
        assert_eq!(CrocRoutePreference::Auto.file_arguments(), &[] as &[&str]);
        assert_eq!(
            CrocRoutePreference::PreferDirect.file_arguments(),
            &["--transport", "auto", "--prefer-direct"]
        );
        assert_eq!(
            CrocRoutePreference::PreferRelayKeepLan.file_arguments(),
            &["--transport", "relay"]
        );
        assert_eq!(
            CrocRoutePreference::AlwaysRelay.file_arguments(),
            &["--transport", "relay", "--no-local"]
        );
    }

    #[test]
    fn croc_route_event_is_separate_from_payload_start() {
        use super::{parse_croc_direction, parse_croc_route_event, CrocRoute};
        let line = "\u{1b}[32mDATABEAM_ROUTE_V1 direct\u{1b}[0m";
        assert_eq!(parse_croc_route_event(line), Some(CrocRoute::Direct));
        assert_eq!(parse_croc_direction(line), None);
        assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 derp"), Some(CrocRoute::Derp));
        assert_eq!(CrocRoute::Derp.label(), "via DERP relay");
        assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 relay"), Some(CrocRoute::Relay));
        assert_eq!(CrocRoute::Relay.label(), "via relay");
        assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 direct relay"), None);
    }

    #[test]
    fn test_parse_croc_direction_shapes() {
        use super::{parse_croc_direction, CrocRoute};

        // Relay shape: arrow first (upstream `!peerToPeer || local == ""`).
        assert_eq!(
            parse_croc_direction("Sending (->203.0.113.7)"),
            Some(CrocRoute::Relay)
        );
        assert_eq!(
            parse_croc_direction("Receiving (<-203.0.113.7)"),
            Some(CrocRoute::Relay)
        );
        // Direct shape: local->peer pair (LAN or Tailcat-direct — the
        // format does not split those, so neither do we).
        assert_eq!(
            parse_croc_direction("Sending (10.0.0.2->169.254.83.107%Tailscale)"),
            Some(CrocRoute::Direct)
        );
        assert_eq!(
            parse_croc_direction("Receiving (10.0.0.2<-169.254.83.107)"),
            Some(CrocRoute::Direct)
        );
        // Case-insensitive, like the rest of the log parsing.
        assert_eq!(
            parse_croc_direction("SENDING (10.0.0.2->169.254.83.107)"),
            Some(CrocRoute::Direct)
        );
        // File announcements share the prefix but quote the name.
        assert_eq!(parse_croc_direction("Sending 'payload.bin' (1.0 MB)"), None);
        assert_eq!(parse_croc_direction("Sending 'text' (222 B)"), None);
        // Inventory lines, progress, errors, and blanks stay silent.
        assert_eq!(parse_croc_direction("Sending 0 files (1.0 MB)"), None);
        assert_eq!(
            parse_croc_direction("Sending (->192.168.1.60:56052)"),
            Some(CrocRoute::Relay)
        );
        assert_eq!(parse_croc_direction("relay connection failed: nope"), None);
        assert_eq!(parse_croc_direction(""), None);
    }

    #[test]
    fn sendme_storage_check_recommends_croc_only_when_1x_fits() {
        use super::evaluate_sendme_storage;

        let size = 100 * 1024 * 1024;
        // Zero-copy same volume needs 1x (100 MB). With 150 MB free -> passes!
        evaluate_sendme_storage(true, true, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 0).unwrap();

        // Zero-copy same volume with < 1x (50 MB): fails without recommending Croc.
        let err = evaluate_sendme_storage(true, true, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 0).unwrap_err();
        assert!(!err.recommend_croc, "{}", err.message);

        // Zero-copy resuming with 60 MB cached only needs 40 MB -> passes with 50 MB free.
        evaluate_sendme_storage(true, true, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 60 * 1024 * 1024).unwrap();

        // Copy mode on same volume needs 2x (200 MB). With 150 MB free, 1x fits -> recommend Croc.
        let err = evaluate_sendme_storage(true, false, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 0).unwrap_err();
        assert!(err.recommend_croc, "{}", err.message);
        assert!(err.message.contains("Croc"), "{}", err.message);

        // Copy mode under 1x (50 MB): neither fits -> do not recommend Croc.
        let err = evaluate_sendme_storage(true, false, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 0).unwrap_err();
        assert!(!err.recommend_croc, "{}", err.message);

        // Copy mode resuming with 60 MB cached needs 40 MB + 100 MB = 140 MB -> passes with 150 MB free.
        evaluate_sendme_storage(true, false, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 60 * 1024 * 1024).unwrap();

        // Separate drives: blob drive short (20 MB < 100 MB) while output drive has 1x (120 MB) -> recommend Croc.
        let err = evaluate_sendme_storage(false, false, 20 * 1024 * 1024, 120 * 1024 * 1024, size, 0).unwrap_err();
        assert!(err.recommend_croc, "{}", err.message);

        let err = evaluate_sendme_storage(false, false, 120 * 1024 * 1024, 20 * 1024 * 1024, size, 0).unwrap_err();
        assert!(!err.recommend_croc, "{}", err.message);
        assert!(err.message.contains("save folder"), "{}", err.message);
    }

    #[test]
    fn sender_cycle_reset_clears_progress_throttle_for_immediate_resumed_baseline() {
        let mut cycle = super::SenderCycleState::default();
        cycle.activity_emitted = true;
        cycle.progress_max = 0.016;
        cycle.last_progress_emit = Some(std::time::Instant::now());
        cycle.last_logged_done = 5_000_000;
        cycle.last_seen_total = 256 * 1024 * 1024;
        cycle.last_seen_speed_bps = 40_000_000.0;

        // Without reset, an immediate update < 90 ms later is throttled.
        assert!(!cycle.should_emit_progress(0.02));

        cycle.reset();
        assert!(!cycle.activity_emitted);
        assert!(cycle.last_progress_emit.is_none());
        assert_eq!(cycle.progress_max, 0.0);
        // Zero baseline still waits for non-zero progress, while non-zero cached baseline emits immediately.
        assert!(!cycle.should_emit_progress(0.0));
        assert!(cycle.should_emit_progress(0.016));
    }

    #[test]
    fn sender_route_tracker_handles_teardown_switches_and_broadcast_mix() {
        use std::sync::mpsc;
        use super::{
            NativeSendmeEmitter, NativeSendmeEvent, NativeSendmeEventEmitter, SendmeRoute,
            SenderRouteTracker,
        };

        let (tx, rx) = mpsc::channel();
        let emitter = NativeSendmeEmitter::new(tx);
        for (conn, route) in [
            ("1", "unknown"),
            ("1", "direct"),
            ("1", "unknown"),
            ("1", "closed"),
            ("2", "relay"),
            ("3", "direct"),
            ("2", "closed"),
            ("3", "closed"),
        ] {
            let payload = serde_json::json!({ "connection": conn, "route": route }).to_string();
            emitter.emit_event_with_payload("send-route", &payload).unwrap();
        }
        drop(emitter);

        let mut tracker = SenderRouteTracker::default();
        let mut observed = Vec::new();
        for event in rx {
            if let NativeSendmeEvent::SendRoute(route_evt) = event {
                if let Some(route) = tracker.update(route_evt) {
                    observed.push(route);
                }
            }
        }
        assert_eq!(
            observed,
            vec![
                SendmeRoute::Direct,
                SendmeRoute::Relay,
                SendmeRoute::DirectAndRelay,
                SendmeRoute::Direct,
            ]
        );

        tracker.reset();
        let next = tracker.update(super::NativeSenderRouteEvent {
            connection: "4".into(),
            route: super::NativeSenderRouteValue::Relay,
        });
        assert_eq!(next, Some(SendmeRoute::Relay));
    }

    #[test]
    fn sendme_sender_reports_direct_route_on_loopback_one_shot() {
        use super::*;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("sender-route.bin");
        let bytes = vec![0x5a; 256 * 1024];
        fs::write(&source, &bytes).unwrap();
        let (sender_rx, sender) = spawn_sendme_sender(
            SendmeSendOptions {
                paths: vec![source],
                one_shot: true,
                blob_dir: Some(temp.path().join("sender-cache")),
                ..Default::default()
            },
            false,
            NativeRelayModeOption::Disabled,
        );
        let _sender = StopSendmeOnDrop(sender);
        let ticket = loop {
            match sender_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("sender ticket")
            {
                TransferMsg::Code(ticket) => break ticket,
                TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        };

        let output = temp.path().join("received");
        let (receiver_rx, receiver) = spawn_sendme_receiver(
            SendmeReceiveOptions {
                ticket,
                output_dir: Some(output.clone()),
                blob_dir: Some(temp.path().join("receiver-cache")),
                overwrite: true,
                verification_deadline: None,
                ..Default::default()
            },
            NativeRelayModeOption::Disabled,
        );
        let _receiver = StopSendmeOnDrop(receiver);

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match receiver_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("loopback receive")
            {
                TransferMsg::Completed => break,
                TransferMsg::Error(error) | TransferMsg::SendmeSenderUnavailable(error) => {
                    panic!("{error}")
                }
                _ => {}
            }
        }
        assert_eq!(
            fs::read(output.join("sender-route.bin_databeam/sender-route.bin")).unwrap(),
            bytes
        );

        let mut sender_route = None;
        loop {
            match sender_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("loopback sender finish")
            {
                TransferMsg::SendmeRoute(route) => sender_route = route,
                TransferMsg::PeerDisconnected => break,
                TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert_eq!(sender_route, Some(SendmeRoute::Direct));
    }

    #[test]
    fn croc_sas_event_and_resume_token_parse_and_refusal_skips_recovery() {
        use super::{
            is_sas_failure_line, parse_croc_sas_event, parse_croc_sas_resume_token,
            spawn_croc_transfer_with_probe, TransferMsg,
        };

        let line = "\u{1b}[32mDATABEAM_SAS_V1 {\"format\":\"eff-2\",\"session\":\"deadbeef\",\"words\":[\"anchor\",\"beacon\"]}\u{1b}[0m";
        assert_eq!(
            parse_croc_sas_event(line),
            Some((["anchor".into(), "beacon".into()], "deadbeef".into()))
        );
        assert_eq!(parse_croc_sas_event("DATABEAM_SAS_V1 {\"words\":[\"\",\"b\"]}"), None);

        let token_hex = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        assert_eq!(
            parse_croc_sas_resume_token(&format!("DATABEAM_SAS_RESUME_TOKEN_V1 {token_hex}")),
            Some(token_hex.to_string())
        );
        assert_eq!(parse_croc_sas_resume_token("DATABEAM_SAS_RESUME_TOKEN_V1 tooshort"), None);

        assert!(is_sas_failure_line("SAS verification refused"));
        assert!(is_sas_failure_line("peer refused SAS verification"));
        assert!(is_sas_failure_line("SAS commitment mismatch"));
        assert!(!is_sas_failure_line("could not connect to 1.getcroc.com:9009"));

        let mut observed = super::CrocAttemptOutput::default();
        observed.observe("SAS commitment mismatch", true);
        assert_eq!(observed.error.as_deref(), Some("SAS commitment mismatch"));

        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_cb = Arc::clone(&attempts);
        let (rx, _handle) = spawn_croc_transfer_with_probe(
            Some("1234-test-sas".into()),
            false,
            move |_, _| {
                attempts_cb.fetch_add(1, Ordering::Relaxed);
                fake_croc(&["SAS verification refused"], 1)
            },
            |_| None,
            |_| vec!["1.getcroc.com:9009".to_string()],
        );
        let events: Vec<_> = rx.iter().collect();
        assert_eq!(attempts.load(Ordering::Relaxed), 1, "SAS refusal must never retry");
        assert!(events.iter().any(|m| matches!(m, TransferMsg::Error(e) if e.contains("SAS verification refused"))));
    }

    #[test]
    fn native_sendme_version_matches_manifest() {
        let status = super::detect_native_sendme();
        let label = status.version.expect("native sendme version");
        assert!(label.contains(&format!("iroh {}", super::native_iroh_version())), "label={label}");
        assert!(!label.contains("1.4.1"), "stale iroh version in {label}");
    }

    #[test]
    fn parse_doh_ip_answers_handles_v4_v6_and_skips_cname() {
        let v4_json = r#"{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":5,"data":"relay.example."},{"name":"relay.example.","type":1,"data":"142.132.189.179"}]}"#;
        assert_eq!(
            super::parse_doh_ip_answers(v4_json, 1),
            vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179))]
        );
        let v6_json = r#"{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":28,"data":"2a01:4f8:1c1e:621a::1"}]}"#;
        assert_eq!(
            super::parse_doh_ip_answers(v6_json, 28),
            vec!["2a01:4f8:1c1e:621a::1".parse::<std::net::IpAddr>().unwrap()]
        );
        assert_eq!(super::parse_endpoint_host_port("[2a01:4f8::1]:9009"), Some(("2a01:4f8::1".into(), 9009)));
        assert_eq!(super::format_socket_endpoint("2a01:4f8::1".parse().unwrap(), 9009), "[2a01:4f8::1]:9009");
    }

    #[test]
    fn doh_lookup_and_resolver_fallback_when_system_dns_stalls_or_ipv6_only() {
        let ips = super::doh_lookup_host_with("1.getcroc.com", Duration::from_secs(2), |url, record_type| {
            if url.contains("1.1.1.1") && record_type == 1 {
                std::thread::sleep(Duration::from_secs(3));
                Vec::new()
            } else if url.contains("8.8.8.8") && record_type == 28 {
                vec!["2a01:4f8::1".parse().unwrap()]
            } else {
                Vec::new()
            }
        });
        assert_eq!(ips, vec!["2a01:4f8::1".parse::<std::net::IpAddr>().unwrap()]);

        let addrs = super::resolve_endpoint_addrs_with(
            "1.getcroc.com:9009",
            Duration::from_millis(80),
            Duration::from_secs(2),
            |_host, _port| {
                std::thread::sleep(Duration::from_millis(400));
                Vec::new()
            },
            |_host| vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179))],
        );
        assert_eq!(
            addrs,
            vec![std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179)), 9009)]
        );
    }

    #[test]
    fn receive_rotates_on_candidate_zero_connect_error_without_sticky_override() {
        let seen_relays = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_cb = std::sync::Arc::clone(&seen_relays);
        let code = "croc-fyr-candidate-rotation-test";
        let candidates = crate::croc_relays::current_pool().receive_candidates("android-compat-1-code");
        let compat_code = (0..500)
            .map(|i| format!("rust-compat-{i}-code"))
            .find(|c| crate::croc_relays::current_pool().receive_candidates(c).len() >= 2)
            .unwrap();
        let expected = crate::croc_relays::current_pool().receive_candidates(&compat_code);
        let _ = code;
        let _ = candidates;

        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_cb = std::sync::Arc::clone(&attempts);
        let (rx, _handle) = super::spawn_croc_transfer_with_probe(
            Some(compat_code),
            false,
            move |_code, relay| {
                let idx = attempts_cb.fetch_add(1, Ordering::Relaxed);
                seen_cb.lock().unwrap().push(relay.unwrap_or("").to_string());
                if idx == 0 {
                    fake_croc(&["could not connect to 1.getcroc.com:9009: dial tcp: i/o timeout"], 1)
                } else {
                    fake_croc(&[], 0)
                }
            },
            |endpoint| Some(endpoint.to_owned()),
            |_| Vec::new(),
        );
        let events: Vec<_> = rx.iter().collect();
        assert!(events.iter().any(|e| matches!(e, super::TransferMsg::Completed)), "events={events:?}");
        let relays = seen_relays.lock().unwrap();
        assert_eq!(relays.len(), 2);
        assert_eq!(relays[1], expected[1]);
    }

    #[test]
    fn slow_network_link_observation_tracks_ttl_and_clears() {
        let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = Duration::from_secs(180);
        assert!(!super::is_slow_network_link_recent_at(0, 10_000, ttl));
        assert!(super::is_slow_network_link_recent_at(1_000, 10_000, ttl));
        assert!(super::is_slow_network_link_recent_at(1_000, 180_999, ttl));
        assert!(!super::is_slow_network_link_recent_at(1_000, 181_000, ttl));
        assert!(!super::is_slow_network_link_recent_at(5_000, 4_000, ttl));

        super::clear_slow_network_link();
        assert!(!super::is_slow_network_link_recent());
        super::record_slow_network_link();
        assert!(super::is_slow_network_link_recent());
        super::clear_slow_network_link();
        assert!(!super::is_slow_network_link_recent());
    }

    #[test]
    fn relay_check_probe_races_addresses_within_one_connect_budget() {
        use super::*;
        let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
        let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
        let record = Arc::clone(&seen);
        let cancel = AtomicBool::new(false);
        let (reachable, elapsed) = relay_check_probe_endpoint_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(600),
            move |_| vec![first, second],
            move |_addr, timeout| {
                record.lock().unwrap().push(timeout);
                std::thread::sleep(Duration::from_millis(450));
                false
            },
        );
        assert!(!reachable);
        let timeouts = seen.lock().unwrap().clone();
        assert_eq!(timeouts.len(), 2, "both resolved addresses must be attempted");
        assert!(
            timeouts.iter().all(|timeout| *timeout <= Duration::from_millis(600) && !timeout.is_zero()),
            "every attempt must stay inside the one shared budget: {timeouts:?}"
        );
        assert!(
            elapsed <= Duration::from_millis(750),
            "raced attempts must finish inside one budget, not one per address: {elapsed:?}"
        );
    }

    #[test]
    fn relay_check_probe_falls_through_to_a_reachable_address() {
        use super::*;
        let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
        let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
        let cancel = AtomicBool::new(false);
        let (reachable, _) = relay_check_probe_endpoint_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(500),
            move |_| vec![first, second],
            move |addr, _| *addr == second,
        );
        assert!(reachable, "a reachable AAAA/A record must make the endpoint reachable");
    }

    #[test]
    fn relay_check_probe_skips_addresses_when_cancelled() {
        use super::*;
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let cancel = AtomicBool::new(true);
        let (reachable, _) = relay_check_probe_endpoint_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(500),
            |_| vec!["203.0.113.10:9009".parse::<SocketAddr>().unwrap()],
            move |_, _| {
                counter.fetch_add(1, Ordering::Relaxed);
                true
            },
        );
        assert!(!reachable);
        assert_eq!(calls.load(Ordering::Relaxed), 0, "cancellation must skip connecting");
    }

    #[test]
    fn relay_check_stagger_scales_then_caps() {
        use super::*;
        assert!(relay_check_stagger_delay(0).is_zero());
        assert_eq!(relay_check_stagger_delay(1), Duration::from_millis(80));
        assert_eq!(relay_check_stagger_delay(5), Duration::from_millis(400));
        assert_eq!(relay_check_stagger_delay(25), RELAY_CHECK_STAGGER_CAP);
        assert_eq!(relay_check_stagger_delay(usize::MAX), RELAY_CHECK_STAGGER_CAP);
    }

    #[test]
    fn relay_check_pool_spaces_probe_starts() {
        use super::*;
        let endpoints: Vec<String> =
            (0..3).map(|index| format!("relay{index}.example:9009")).collect();
        let starts = Arc::new(std::sync::Mutex::new(Vec::<(String, Instant)>::new()));
        let record = Arc::clone(&starts);
        let cancel = Arc::new(AtomicBool::new(false));
        let healthy = relay_check_probe_pool_with(&endpoints, &cancel, move |endpoint, _| {
            record.lock().unwrap().push((endpoint.to_string(), Instant::now()));
            (true, Duration::ZERO)
        });
        assert_eq!(healthy, endpoints, "every reachable endpoint must be reported");
        let mut starts = starts.lock().unwrap().clone();
        starts.sort_by_key(|(_, at)| *at);
        assert_eq!(starts.len(), 3);
        for pair in starts.windows(2) {
            assert!(
                pair[1].1.duration_since(pair[0].1) >= Duration::from_millis(55),
                "probes must be staggered instead of fired together: {starts:?}"
            );
        }
    }

    #[test]
    fn transfer_probe_races_addresses_within_one_connect_budget() {
        use super::*;
        let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
        let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
        let record = Arc::clone(&seen);
        let cancel = AtomicBool::new(false);
        let (reachable, elapsed) = tcp_connect_first_reachable_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(400),
            move |_| vec![first, second],
            move |_addr, timeout| {
                record.lock().unwrap().push(timeout);
                std::thread::sleep(Duration::from_millis(150));
                false
            },
        );
        assert!(!reachable);
        let timeouts = seen.lock().unwrap().clone();
        assert_eq!(timeouts.len(), 2, "both resolved addresses must be attempted");
        assert!(
            timeouts.iter().all(|timeout| *timeout <= Duration::from_millis(400) && !timeout.is_zero()),
            "every attempt must stay inside the one shared budget: {timeouts:?}"
        );
        assert!(
            elapsed <= Duration::from_millis(550),
            "connect budget must not be spent per resolved address: {elapsed:?}"
        );
    }

    #[test]
    fn transfer_probe_keeps_all_addresses_inside_one_shared_deadline() {
        use super::*;
        use std::sync::atomic::AtomicUsize;
        let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
        let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
        let third = "203.0.113.12:9009".parse::<SocketAddr>().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let cancel = AtomicBool::new(false);
        let (reachable, elapsed) = tcp_connect_first_reachable_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(300),
            move |_| vec![first, second, third],
            move |_addr, timeout| {
                counter.fetch_add(1, Ordering::Relaxed);
                // Each raced attempt spends its whole remaining window; none may
                // extend the endpoint past the one shared deadline.
                std::thread::sleep(timeout);
                false
            },
        );
        assert!(!reachable);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            3,
            "every address races inside the same budget instead of queueing behind it"
        );
        assert!(elapsed <= Duration::from_millis(450), "shared budget exceeded: {elapsed:?}");
    }

    #[test]
    fn transfer_probe_succeeds_on_second_address_when_first_hangs() {
        use super::*;
        let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
        let second = "[2001:db8::1]:9009".parse::<SocketAddr>().unwrap();
        let cancel = AtomicBool::new(false);
        let (reachable, elapsed) = tcp_connect_first_reachable_with(
            "relay.example:9009",
            &cancel,
            Duration::from_millis(200),
            move |_| vec![first, second],
            move |addr, _timeout| {
                if *addr == first {
                    // Blackholed IPv4: hangs past the whole connect budget.
                    std::thread::sleep(Duration::from_millis(250));
                    false
                } else {
                    true
                }
            },
        );
        assert!(reachable, "a reachable AAAA record must win while the A record hangs");
        assert!(
            elapsed < Duration::from_millis(150),
            "the probe must not wait for the hanging first address: {elapsed:?}"
        );
    }

    #[test]
    fn transfer_probe_pools_keep_reachable_relays_past_the_old_deadlines() {
        use super::*;
        let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_slow_network_link();
        let cancel = Arc::new(AtomicBool::new(false));
        let slow = "slow.example:9009".to_string();
        let fast = "fast.example:9009".to_string();
        let dead = "dead.example:9009".to_string();
        let probe_delay = Duration::from_millis(10_300);

        let (healthy, fastest) = std::thread::scope(|scope| {
            let healthy_cancel = Arc::clone(&cancel);
            let healthy_slow = slow.clone();
            let healthy_fast = fast.clone();
            let healthy_scope = scope.spawn(move || {
                let relays = vec![healthy_slow.clone(), healthy_fast.clone()];
                let mut expected = relays.clone();
                let healthy = probe_public_croc_relays_with(
                    relays,
                    &healthy_cancel,
                    CROC_TRANSFER_CONNECT_TIMEOUT,
                    CROC_TRANSFER_POOL_DEADLINE,
                    move |endpoint: &str, _: &AtomicBool, _: Duration| {
                        let started = Instant::now();
                        if endpoint == healthy_slow.as_str() {
                            // Longer than the old 10s pool deadline, inside 11.5s.
                            std::thread::sleep(probe_delay);
                        }
                        (true, started.elapsed())
                    },
                );
                expected.sort_unstable();
                (healthy, expected)
            });
            let fastest_cancel = Arc::clone(&cancel);
            let fastest_slow = slow.clone();
            let fastest_dead = dead.clone();
            let fastest_scope = scope.spawn(move || {
                let candidates = vec![fastest_slow.clone(), fastest_dead];
                let expected = fastest_slow.clone();
                let fastest = fastest_public_compat_relay_with(
                    candidates,
                    &fastest_cancel,
                    CROC_TRANSFER_CONNECT_TIMEOUT,
                    CROC_TRANSFER_POOL_DEADLINE,
                    move |endpoint: &str, _: &AtomicBool, _: Duration| {
                        let started = Instant::now();
                        if endpoint == fastest_slow.as_str() {
                            // Past the old 9s/10s deadlines, inside 11.5s.
                            std::thread::sleep(probe_delay);
                            (true, started.elapsed())
                        } else {
                            (false, started.elapsed())
                        }
                    },
                );
                (fastest, expected)
            });
            (healthy_scope.join().unwrap(), fastest_scope.join().unwrap())
        });

        let (healthy, expected) = healthy;
        assert_eq!(
            healthy, expected,
            "a slow reachable relay must survive past the old 10s deadline"
        );
        assert_eq!(
            fastest.0,
            Some(fastest.1),
            "the fastest-relay probe must keep a slow candidate past the old 9s/10s deadline"
        );
        assert!(
            is_slow_network_link_recent(),
            "10.3s probes must record the slow path"
        );
        clear_slow_network_link();
    }

    #[test]
    fn relay_check_pool_does_not_mark_the_network_slow() {
        use super::*;
        let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_slow_network_link();
        let endpoints = vec!["relay0.example:9009".to_string()];
        let cancel = Arc::new(AtomicBool::new(false));
        let healthy = relay_check_probe_pool_with(&endpoints, &cancel, |_, _| {
            std::thread::sleep(Duration::from_millis(1_200));
            (true, Duration::from_millis(1_200))
        });
        assert_eq!(healthy, endpoints);
        assert!(
            !is_slow_network_link_recent(),
            "a Settings relay check must not record a slow network link"
        );
    }

    #[test]
    fn relay_password_probe_classifies_bad_good_and_unreachable() {
        use super::classify_custom_relay_password_probe;
        // Wrong password: relay answers `bad password` and the process exits,
        // even if a `looking for sender` line was printed optimistically.
        let bad = classify_custom_relay_password_probe(
            &["connecting...".into(), "could not connect to relay: bad password".into()],
            true,
            "wrong-secret",
        );
        assert!(bad.unwrap_err().contains("rejected this password"));
        // Correct password with `--no-local`: `waiting for sender...` is only
        // reached after the password handshake and room join succeed —
        // decisive proof without waiting out the deadline.
        assert!(classify_custom_relay_password_probe(
            &["connecting...".into(), "waiting for sender...".into()],
            false,
            "right-secret",
        )
        .is_ok());
        // Control port: banner is the numeric data-port list, still verifies.
        assert!(classify_custom_relay_password_probe(
            &[
                "DATABEAM_RELAY_BANNER 39110,39111,39112".into(),
                "waiting for sender...".into(),
            ],
            false,
            "right-secret",
        )
        .is_ok());
        // Data port: banner is `ok`, so the entry is rejected as not-a-control-
        // port even though the password handshake and room join succeeded.
        let data_port = classify_custom_relay_password_probe(
            &["DATABEAM_RELAY_BANNER ok".into(), "waiting for sender...".into()],
            false,
            "right-secret",
        );
        let data_port_message = data_port.unwrap_err();
        assert!(
            data_port_message.contains("data port") && data_port_message.contains("control port"),
            "data port must be rejected with guidance: {data_port_message}"
        );
        // `looking for sender...` alone is optimistic (LAN discovery races the
        // dial), so it is never accepted as proof.
        assert!(classify_custom_relay_password_probe(
            &["connecting...".into(), "looking for sender...".into()],
            false,
            "right-secret",
        )
        .is_err());
        // Exited without any decisive marker: could-not-verify with the tail line, password redacted.
        let unreachable = classify_custom_relay_password_probe(
            &["could not connect to relay.example:9009: connection refused (hunter2)".into()],
            true,
            "hunter2",
        );
        let message = unreachable.unwrap_err();
        assert!(message.contains("Could not verify") && message.contains("connection refused"));
        assert!(!message.contains("hunter2"), "password must be redacted: {message}");
        // Still running but never joined a room: timeout is inconclusive, not success.
        let timed_out = classify_custom_relay_password_probe(&["connecting...".into()], false, "secret");
        assert!(timed_out.unwrap_err().contains("within 20 seconds"));
    }

    #[test]
    #[ignore = "live local relay probe; run with DATABEAM_CROC_BINARY pointing at a croc binary"]
    fn relay_password_verification_against_local_relay() {
        use super::*;
        let binary = std::env::var("DATABEAM_CROC_BINARY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| cached_managed_binary(&Tool::Croc).map(|path| path.to_string_lossy().into_owned()))
            .expect("set DATABEAM_CROC_BINARY to a croc binary");
        let dir = tempfile::tempdir().unwrap();
        let mut relay = new_hidden_command(&binary);
        relay
            .args(["relay", "--host", "127.0.0.1", "--ports", "39109,39110,39111,39112,39113"])
            .env("CROC_PASS", "verify-secret")
            .env_remove("CROC_SECRET")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(dir.path());
        let mut relay = relay.spawn().expect("spawn local croc relay");
        std::thread::sleep(Duration::from_millis(700));
        let ok = verify_custom_croc_relay_password_blocking("127.0.0.1:39109", "verify-secret", &binary);
        // 39110 is a data port (only 39109, the first port, is control): the
        // password handshake succeeds there too, so verification must reject it
        // on the banner, not accept it.
        let data_port = verify_custom_croc_relay_password_blocking("127.0.0.1:39110", "verify-secret", &binary);
        // Single-label host: `--no-local` must give the same decisive verdict
        // path (previously only the full-window `looking` fallback applied).
        let local_ok = verify_custom_croc_relay_password_blocking("localhost:39109", "verify-secret", &binary);
        let _ = relay.kill();
        let _ = relay.wait();
        assert!(ok.is_ok(), "correct password must verify: {ok:?}");
        assert!(
            data_port.unwrap_err().contains("data port"),
            "data port must be rejected even with the correct password"
        );
        assert!(local_ok.is_ok(), "correct password must verify via localhost: {local_ok:?}");
        let mut relay = new_hidden_command(&binary);
        relay
            .args(["relay", "--host", "127.0.0.1", "--ports", "39109,39110,39111,39112,39113"])
            .env("CROC_PASS", "verify-secret")
            .env_remove("CROC_SECRET")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .current_dir(dir.path());
        let mut relay = relay.spawn().expect("spawn local croc relay");
        std::thread::sleep(Duration::from_millis(700));
        let bad = verify_custom_croc_relay_password_blocking("127.0.0.1:39109", "wrong-secret", &binary);
        let _ = relay.kill();
        let _ = relay.wait();
        assert!(bad.unwrap_err().contains("rejected this password"));
    }

    #[test]
    fn croc_peer_vpn_output_parses_and_suppresses_control_line() {
        use std::sync::atomic::AtomicBool;
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        super::parse_croc_output("DATABEAM_PEER_VPN_V1 1", &tx, &cancel, false);
        super::parse_croc_output("DATABEAM_PEER_VPN_V1 0", &tx, &cancel, false);
        super::parse_croc_output("DATABEAM_PEER_VPN_V1 invalid", &tx, &cancel, false);

        assert!(matches!(rx.try_recv(), Ok(super::TransferMsg::PeerVpn(true))));
        assert!(matches!(rx.try_recv(), Ok(super::TransferMsg::PeerVpn(false))));
        assert!(rx.try_recv().is_err(), "control lines must not leak as output");
        assert!(super::croc_line_means_peer_joined("DATABEAM_PEER_VPN_V1 1"));

        let cmd_on = super::croc_transfer_command_with_options(
            "croc",
            Some("1234-test-vpn"),
            None,
            false,
            None,
            Some(Duration::from_secs(7)),
            true,
            true,
        );
        let envs_on: Vec<_> = cmd_on
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.and_then(|s| s.to_str()).map(str::to_owned))))
            .collect();
        assert!(envs_on.iter().any(|(k, v)| k == "DATABEAM_LOCAL_VPN" && v.as_deref() == Some("1")));
        assert!(envs_on.iter().any(|(k, v)| k == "DATABEAM_ALLOW_PEER_VPN_WAIT" && v.as_deref() == Some("1")));

        let cmd_off = super::croc_transfer_command_with_options(
            "croc",
            Some("1234-test-vpn"),
            None,
            false,
            None,
            Some(Duration::from_secs(7)),
            false,
            false,
        );
        let envs_off: Vec<_> = cmd_off
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.and_then(|s| s.to_str()).map(str::to_owned))))
            .collect();
        assert!(envs_off.iter().any(|(k, v)| k == "DATABEAM_LOCAL_VPN" && v.is_none()));
        assert!(envs_off.iter().any(|(k, v)| k == "DATABEAM_ALLOW_PEER_VPN_WAIT" && v.is_none()));
    }

    #[test]
    fn sendme_loopback_exchanges_peer_vpn_status() {
        use std::time::Instant;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("vpn-exchange.bin");
        let bytes = vec![0x3c; 128 * 1024];
        fs::write(&source, &bytes).unwrap();
        let (sender_rx, sender) = super::spawn_sendme_sender(
            super::SendmeSendOptions {
                paths: vec![source],
                one_shot: true,
                blob_dir: Some(temp.path().join("sender-cache")),
                local_vpn: true,
                local_vpn_flag: None,
            },
            false,
            super::NativeRelayModeOption::Disabled,
        );
        let _sender = StopSendmeOnDrop(sender);
        let ticket = loop {
            match sender_rx.recv_timeout(Duration::from_secs(10)).expect("sender ticket") {
                super::TransferMsg::Code(ticket) => break ticket,
                super::TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        };

        let output = temp.path().join("received");
        let (receiver_rx, receiver) = super::spawn_sendme_receiver(
            super::SendmeReceiveOptions {
                ticket,
                output_dir: Some(output.clone()),
                blob_dir: Some(temp.path().join("receiver-cache")),
                overwrite: true,
                verification_deadline: None,
                local_vpn: false,
            },
            super::NativeRelayModeOption::Disabled,
        );
        let _receiver = StopSendmeOnDrop(receiver);

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut recv_saw_peer_vpn = None;
        loop {
            match receiver_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("receiver complete")
            {
                super::TransferMsg::PeerVpn(v) => recv_saw_peer_vpn = Some(v),
                super::TransferMsg::Completed => break,
                super::TransferMsg::Error(error) | super::TransferMsg::SendmeSenderUnavailable(error) => {
                    panic!("{error}")
                }
                _ => {}
            }
        }
        assert_eq!(recv_saw_peer_vpn, Some(true));

        let mut sender_saw_peer_vpn = None;
        loop {
            match sender_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("sender finish")
            {
                super::TransferMsg::PeerVpn(v) => sender_saw_peer_vpn = Some(v),
                super::TransferMsg::PeerDisconnected => break,
                super::TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert_eq!(sender_saw_peer_vpn, Some(false));
    }

    #[test]
    fn worker_pool_reuses_threads_and_supports_nested_subtasks() {
        use std::{sync::mpsc, time::Instant};
        let pool = super::WorkerPool::new();
        let spawn_join = |pool: &Arc<super::WorkerPool>, f: Box<dyn FnOnce() -> usize + Send>| {
            let (tx, rx) = mpsc::sync_channel(1);
            pool.spawn(move || {
                let _ = tx.send(f());
            });
            rx
        };

        // 16 nested tasks that wait inside the outer task must not deadlock.
        let pool_inner = Arc::clone(&pool);
        let outer = spawn_join(
            &pool,
            Box::new(move || {
                let children: Vec<_> = (0..16)
                    .map(|i| {
                        spawn_join(
                            &pool_inner,
                            Box::new(move || {
                                std::thread::sleep(Duration::from_millis(5));
                                i * 2
                            }),
                        )
                    })
                    .collect();
                children.into_iter().map(|rx| rx.recv().unwrap()).sum::<usize>()
            }),
        );
        assert_eq!(outer.recv().unwrap(), 240);

        let before = pool.total_workers();
        assert!(before >= 1);
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.idle_workers() < before {
            assert!(Instant::now() < deadline, "workers failed to return to idle state");
            std::thread::yield_now();
        }

        // Subsequent bursts within that capacity must reuse existing threads (0 new OS threads).
        let burst: Vec<_> = (0..before)
            .map(|i| spawn_join(&pool, Box::new(move || i + 1)))
            .collect();
        let sum: usize = burst.into_iter().map(|rx| rx.recv().unwrap()).sum();
        assert_eq!(sum, before * (before + 1) / 2);
        assert_eq!(pool.total_workers(), before, "worker pool spawned extra threads instead of reusing parked workers");
    }

    #[test]
    fn worker_pool_spawns_parallel_workers_across_tight_burst_after_park() {
        use std::{sync::{mpsc, Barrier}, time::Instant};
        let pool = super::WorkerPool::new();
        let (tx, rx) = mpsc::sync_channel(1);
        pool.spawn(move || {
            let _ = tx.send(());
        });
        rx.recv().unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.idle_workers() < 1 {
            assert!(Instant::now() < deadline, "initial worker failed to park");
            std::thread::yield_now();
        }

        // Two tasks pushed back-to-back while 1 worker is sleeping must both run concurrently;
        // if spawn() fails to reserve the waking worker, the barrier deadlocks on 1 thread.
        let barrier = Arc::new(Barrier::new(2));
        let (tx1, rx1) = mpsc::sync_channel(1);
        let (tx2, rx2) = mpsc::sync_channel(1);
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);
        pool.spawn(move || {
            b1.wait();
            let _ = tx1.send(1);
        });
        pool.spawn(move || {
            b2.wait();
            let _ = tx2.send(2);
        });

        assert_eq!(rx1.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        assert_eq!(rx2.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
    }

    #[test]
    fn worker_pool_caps_total_threads_and_queues_excess() {
        use std::{sync::{mpsc, Arc, Barrier}, time::Instant};
        let pool = super::WorkerPool::new();
        // Occupy every permitted worker, then submit one more: it must queue
        // (not spawn thread MAX+1) and run once a worker frees up.
        let barrier = Arc::new(Barrier::new(super::MAX_WORKER_THREADS + 1));
        for _ in 0..super::MAX_WORKER_THREADS {
            let b = Arc::clone(&barrier);
            pool.spawn(move || {
                b.wait();
            });
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while pool.total_workers() < super::MAX_WORKER_THREADS {
            assert!(Instant::now() < deadline, "workers failed to reach cap");
            std::thread::yield_now();
        }
        let (tx, rx) = mpsc::channel();
        pool.spawn(move || {
            let _ = tx.send(7);
        });
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(pool.total_workers(), super::MAX_WORKER_THREADS, "pool exceeded its thread cap");
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty), "excess task ran without a free worker");
        barrier.wait();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 7);
    }

    #[test]
    fn croc_send_command_passes_disable_clipboard_only_when_opted_out() {
        let mut opts = super::CrocSendOptions::default();
        let files = vec![std::path::PathBuf::from("sample.bin")];
        let default_args: Vec<String> = super::croc_send_command(
            "croc",
            &opts,
            &files,
            Some("code-123"),
            None,
            None,
            None,
        )
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
        assert!(
            !default_args.iter().any(|arg| arg == "--disable-clipboard"),
            "default send args should preserve Croc clipboard auto-copy: {default_args:?}"
        );

        opts.disable_clipboard = true;
        let disabled_args: Vec<String> = super::croc_send_command(
            "croc",
            &opts,
            &files,
            Some("code-123"),
            None,
            None,
            None,
        )
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
        let disable_pos = disabled_args
            .iter()
            .position(|arg| arg == "--disable-clipboard")
            .expect("expected --disable-clipboard global flag");
        let send_pos = disabled_args
            .iter()
            .position(|arg| arg == "send")
            .expect("expected send subcommand");
        assert!(
            disable_pos < send_pos,
            "--disable-clipboard must appear before `send`: {disabled_args:?}"
        );
    }

    #[test]
    fn croc_send_command_sets_croc_pass_env_and_disables_croc_clipboard_when_password_set() {
        let mut opts = super::CrocSendOptions::default();
        opts.relay_password = Some("s3cr3t-pass".to_string());
        let files = vec![std::path::PathBuf::from("sample.bin")];
        let cmd = super::croc_send_command(
            "croc",
            &opts,
            &files,
            Some("code-123"),
            Some("129.225.84.238:9109"),
            None,
            None,
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter().any(|arg| arg == "--disable-clipboard"),
            "custom relay password must disable croc's clipboard writer so CROC_PASS never leaks: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "--pass" || arg == "s3cr3t-pass"),
            "relay password must never be passed as a CLI flag: {args:?}"
        );
        let has_env = cmd.get_envs().any(|(k, v)| {
            k == std::ffi::OsStr::new("CROC_PASS")
                && v == Some(std::ffi::OsStr::new("s3cr3t-pass"))
        });
        assert!(has_env, "expected CROC_PASS env var on custom relay command");
    }

    #[test]
    fn croc_transfer_command_ignores_relay_password_when_no_explicit_relay() {
        let cmd = super::croc_transfer_command_with_relay_password(
            "croc",
            Some("code-123"),
            None,
            Some("should-not-send"),
            false,
            None,
            None,
            false,
            false,
        );
        let pass_entry = cmd
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("CROC_PASS"));
        assert_eq!(
            pass_entry,
            Some((std::ffi::OsStr::new("CROC_PASS"), None)),
            "default public relay transfers must remove CROC_PASS from child env"
        );
    }

    #[test]
    fn read_lines_cr_aware_emits_conflict_prompt_without_trailing_paren() {
        use std::io;
        use std::sync::{mpsc, Arc};
        use std::sync::atomic::AtomicBool;

        struct ChunkReader {
            chunks: std::collections::VecDeque<Vec<u8>>,
            sent: mpsc::Sender<()>,
            wait_eof: mpsc::Receiver<()>,
        }
        impl io::Read for ChunkReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(chunk) = self.chunks.pop_front() {
                    let n = chunk.len().min(buf.len());
                    buf[..n].copy_from_slice(&chunk[..n]);
                    if self.chunks.is_empty() {
                        let _ = self.sent.send(());
                    }
                    Ok(n)
                } else {
                    let _ = self.wait_eof.recv();
                    Ok(0)
                }
            }
        }

        for chunks in [
            vec![b"Overwrite a.txt? (y/N) (use --overwrite to omit) ".to_vec()],
            vec![
                b"Resume a.txt? (y/N".to_vec(),
                b") (use --overwrite to omit) ".to_vec(),
            ],
        ] {
            let (tx, _rx) = mpsc::channel();
            let (seen_tx, seen_rx) = mpsc::channel();
            let (sent_tx, sent_rx) = mpsc::channel();
            let (eof_tx, eof_rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let reader = ChunkReader {
                chunks: chunks.into_iter().collect(),
                sent: sent_tx,
                wait_eof: eof_rx,
            };
            let handle = std::thread::spawn(move || {
                super::read_lines_cr_aware(
                    reader,
                    tx,
                    move |line, newline, _, _| {
                        let _ = seen_tx.send((line.to_string(), newline));
                    },
                    cancel,
                );
            });
            sent_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let result = seen_rx.recv_timeout(Duration::from_secs(2));
            // Always release EOF and join before asserting so failure cleanup stays bounded.
            let _ = eof_tx.send(());
            handle.join().unwrap();
            let (line, newline) =
                result.expect("prompt must fire before EOF even without trailing ')'");
            assert!(!newline);
            assert!(line.contains("(y/N)"));
        }
    }

    #[test]
    fn relay_password_probe_rejects_empty_banner_and_caps_output() {
        use super::{
            append_bounded_probe_output, classify_custom_relay_password_probe,
            contains_ascii_case_insensitive,
        };
        for banner_line in ["DATABEAM_RELAY_BANNER", "DATABEAM_RELAY_BANNER   "] {
            let err = classify_custom_relay_password_probe(
                &[banner_line.into(), "waiting for sender...".into()],
                false,
                "secret",
            )
            .unwrap_err();
            assert!(
                err.contains("data port"),
                "empty banner '{banner_line}' must be rejected: {err}"
            );
        }
        assert!(classify_custom_relay_password_probe(
            &["DATABEAM_RELAY_BANNERFOO".into(), "waiting for sender...".into()],
            false,
            "secret",
        )
        .is_ok());

        let mut buf = String::new();
        append_bounded_probe_output(&mut buf, "a😀b", 4);
        assert_eq!(buf, "a");
        append_bounded_probe_output(&mut buf, "😀", 10);
        assert_eq!(buf, "a😀");
        assert!(contains_ascii_case_insensitive("Error: BAD Password!", b"bad password"));
        assert!(!contains_ascii_case_insensitive("connecting...", b"bad password"));
    }

    #[test]
    fn relay_check_pool_handles_more_than_concurrency_cap() {
        use super::*;
        let mut endpoints: Vec<String> =
            (0..40).map(|i| format!("relay-{i:02}.example:9009")).collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a = Arc::clone(&active);
        let m = Arc::clone(&max_active);
        let healthy = relay_check_probe_pool_with(&endpoints, &cancel, move |_, _| {
            let now = a.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            a.fetch_sub(1, Ordering::SeqCst);
            (true, Duration::from_millis(20))
        });
        endpoints.sort_unstable();
        assert_eq!(healthy, endpoints);
        assert!(
            max_active.load(Ordering::SeqCst) <= 32,
            "pool exceeded concurrency cap: {}",
            max_active.load(Ordering::SeqCst)
        );
    }
}
