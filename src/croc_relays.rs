use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const RELAYS_MANIFEST_URL: &str = "https://wisesloth.pages.dev/DataBeam/croc-relays.json";
pub const DEFAULT_CROC_PUBLIC_RELAYS: [&str; 5] = [
    "1.getcroc.com:9009",
    "2.getcroc.com:9009",
    "3.getcroc.com:9009",
    "4.getcroc.com:9009",
    "croc.fyrastack.com:9009",
];
const DEFAULT_COMPAT_POOL_SIZES: [usize; 2] = [4, 5];
const DEFAULT_MANIFEST_REVISION: u64 = 1;
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
const MAX_RELAYS: usize = 16;
const MAX_MANIFEST_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrocRelayPool {
    pub version: u32,
    #[serde(default = "default_revision")]
    pub revision: u64,
    pub relays: Vec<String>,
    #[serde(default)]
    pub compat_pool_sizes: Vec<usize>,
}

fn default_revision() -> u64 {
    DEFAULT_MANIFEST_REVISION
}

impl Default for CrocRelayPool {
    fn default() -> Self {
        Self {
            version: 1,
            revision: DEFAULT_MANIFEST_REVISION,
            relays: DEFAULT_CROC_PUBLIC_RELAYS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            compat_pool_sizes: DEFAULT_COMPAT_POOL_SIZES.to_vec(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawRelayManifest {
    version: u32,
    #[serde(default = "default_revision")]
    revision: u64,
    relays: Vec<String>,
    #[serde(default)]
    compat_pool_sizes: Vec<usize>,
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || (a == 100 && (64..=127).contains(&b))
}

pub fn validate_relay_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let (host, port_str) = trimmed
        .rsplit_once(':')
        .ok_or_else(|| format!("Relay endpoint missing port: {raw}"))?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("Invalid relay port: {port_str}"))?;
    if port == 0 || port.to_string() != port_str {
        return Err(format!("Invalid relay port: {port_str}"));
    }
    if host.is_empty()
        || host.len() > 253
        || !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(format!("Invalid relay host: {host}"));
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host
            .parse::<Ipv4Addr>()
            .is_ok_and(is_disallowed_ipv4)
    {
        return Err(format!("Local/private relay host disallowed: {host}"));
    }
    Ok(format!("{host}:{port}"))
}

pub fn parse_manifest(raw: &str) -> Result<CrocRelayPool, String> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err("Croc relay manifest exceeds size limit".to_string());
    }
    let parsed: RawRelayManifest =
        serde_json::from_str(raw).map_err(|e| format!("Invalid Croc relay manifest: {e}"))?;
    if parsed.version != 1 {
        return Err(format!("Unsupported Croc relay manifest version: {}", parsed.version));
    }
    if parsed.relays.is_empty() || parsed.relays.len() > MAX_RELAYS {
        return Err("Croc relay manifest pool size out of range".to_string());
    }
    let mut relays = Vec::with_capacity(parsed.relays.len());
    let mut seen = HashSet::with_capacity(parsed.relays.len());
    for entry in &parsed.relays {
        let valid = validate_relay_endpoint(entry)?;
        if !seen.insert(valid.clone()) {
            return Err(format!("Duplicate Croc relay endpoint: {valid}"));
        }
        relays.push(valid);
    }
    let mut compat: Vec<usize> = parsed
        .compat_pool_sizes
        .into_iter()
        .filter(|&n| n >= 1 && n <= relays.len())
        .collect();
    compat.sort_unstable();
    compat.dedup();
    if compat.is_empty() {
        let legacy = 4.min(relays.len());
        compat.push(legacy);
        if relays.len() != legacy {
            compat.push(relays.len());
        }
    }
    Ok(CrocRelayPool {
        version: parsed.version,
        revision: parsed.revision,
        relays,
        compat_pool_sizes: compat,
    })
}

impl CrocRelayPool {
    /// Upstream `croc` `codephrase.RelayIndex`: full big-endian SHA-256 modulo pool size.
    pub fn sha256_mod(code: &str, modulo: usize) -> usize {
        let digest = Sha256::digest(code.as_bytes());
        digest
            .iter()
            .fold(0usize, |acc, &b| (acc * 256 + b as usize) % modulo)
    }

    pub fn primary_relay<'a>(&'a self, code: &str) -> &'a str {
        let idx = Self::sha256_mod(code, self.relays.len());
        &self.relays[idx]
    }

    pub fn receive_candidates(&self, code: &str) -> Vec<String> {
        let mut out = Vec::with_capacity(self.compat_pool_sizes.len() + 1);
        out.push(self.primary_relay(code).to_owned());
        for &n in self.compat_pool_sizes.iter().rev() {
            if n >= 1 && n <= self.relays.len() {
                let candidate = &self.relays[Self::sha256_mod(code, n)];
                if !out.iter().any(|existing| existing == candidate) {
                    out.push(candidate.clone());
                }
            }
        }
        out
    }

    pub fn is_compat_intersection_code(&self, code: &str) -> bool {
        let primary = self.primary_relay(code);
        self.compat_pool_sizes
            .iter()
            .filter(|&&n| n >= 1 && n <= self.relays.len())
            .all(|&n| self.relays[Self::sha256_mod(code, n)] == primary)
    }

    pub fn can_satisfy_all_compat(&self, endpoint: &str) -> bool {
        let min_compat = self
            .compat_pool_sizes
            .iter()
            .copied()
            .filter(|&n| n >= 1 && n <= self.relays.len())
            .min()
            .unwrap_or(self.relays.len());
        self.relays
            .iter()
            .take(min_compat)
            .any(|entry| entry == endpoint)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedRelayState {
    checked_at_epoch_s: u64,
    pool: CrocRelayPool,
}

fn cache_path() -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join("databeam").join("croc-relays.json")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn load_cached_state(path: &Path) -> Option<CachedRelayState> {
    let raw = fs::read_to_string(path).ok()?;
    if let Ok(state) = serde_json::from_str::<CachedRelayState>(&raw) {
        let pool_json = serde_json::to_string(&state.pool).ok()?;
        let validated = parse_manifest(&pool_json).ok()?;
        if validated.revision >= DEFAULT_MANIFEST_REVISION {
            return Some(CachedRelayState {
                checked_at_epoch_s: state.checked_at_epoch_s,
                pool: validated,
            });
        }
        return None;
    }
    let pool = parse_manifest(&raw).ok()?;
    if pool.revision < DEFAULT_MANIFEST_REVISION {
        return None;
    }
    Some(CachedRelayState {
        checked_at_epoch_s: 0,
        pool,
    })
}

fn load_cached_pool(path: &Path) -> Option<CrocRelayPool> {
    load_cached_state(path).map(|state| state.pool)
}

fn save_cached_state(path: &Path, pool: &CrocRelayPool, checked_at_epoch_s: u64) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let state = CachedRelayState {
        checked_at_epoch_s,
        pool: pool.clone(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&state) {
        let _ = fs::write(path, json);
    }
}

fn remaining_initial_delay(checked_at_epoch_s: u64, now_secs: u64) -> Duration {
    let elapsed = now_secs.saturating_sub(checked_at_epoch_s);
    CHECK_INTERVAL.saturating_sub(Duration::from_secs(elapsed))
}

static ACTIVE_POOL: OnceLock<RwLock<CrocRelayPool>> = OnceLock::new();

fn active_pool_lock() -> &'static RwLock<CrocRelayPool> {
    ACTIVE_POOL.get_or_init(|| {
        let initial = if cfg!(test) {
            CrocRelayPool::default()
        } else {
            load_cached_pool(&cache_path()).unwrap_or_default()
        };
        RwLock::new(initial)
    })
}

pub fn current_pool() -> CrocRelayPool {
    active_pool_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn apply_pool_update(pool: CrocRelayPool, cache_file: Option<&Path>) -> bool {
    if pool.revision < DEFAULT_MANIFEST_REVISION {
        return false;
    }
    let mut guard = active_pool_lock()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    if pool.revision < guard.revision {
        return false;
    }
    let changed = *guard != pool;
    *guard = pool.clone();
    drop(guard);
    if let Some(path) = cache_file {
        save_cached_state(path, &pool, now_epoch_secs());
    }
    changed
}

pub struct CrocRelayMonitor {
    pending: Option<mpsc::Receiver<Result<CrocRelayPool, String>>>,
    next_check: Option<Instant>,
}

impl Default for CrocRelayMonitor {
    fn default() -> Self {
        let next_check = if cfg!(test) {
            None
        } else {
            load_cached_state(&cache_path())
                .map(|state| Instant::now() + remaining_initial_delay(state.checked_at_epoch_s, now_epoch_secs()))
        };
        Self {
            pending: None,
            next_check,
        }
    }
}

impl CrocRelayMonitor {
    /// Non-blocking poll; network check runs at most once per 6 hours on a worker thread.
    /// Returns `Some(delay)` when the UI should schedule a wake-up repaint after `delay`.
    pub fn poll_with_wake(&mut self, wake: impl FnOnce() + Send + 'static) -> Option<Duration> {
        let now = Instant::now();
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(Ok(pool)) => {
                    apply_pool_update(pool, Some(&cache_path()));
                    self.next_check = Some(now + CHECK_INTERVAL);
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.next_check = Some(now + RETRY_INTERVAL);
                }
                Err(mpsc::TryRecvError::Empty) => self.pending = Some(rx),
            }
        }
        if self.pending.is_none() {
            let delay = self
                .next_check
                .map(|next| next.saturating_duration_since(now))
                .unwrap_or_default();
            if delay.is_zero() {
                let (tx, rx) = mpsc::channel();
                self.pending = Some(rx);
                std::thread::spawn(move || {
                    let result = fetch_manifest();
                    let _ = tx.send(result);
                    wake();
                });
                return None;
            }
            return Some(delay);
        }
        None
    }
}

fn fetch_manifest() -> Result<CrocRelayPool, String> {
    let output = crate::backend::new_hidden_command("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "--max-filesize",
            "16384",
            "--user-agent",
            "DataBeam",
            "--header",
            "Cache-Control: no-cache",
            RELAYS_MANIFEST_URL,
        ])
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let body = String::from_utf8(output.stdout)
        .map_err(|_| "Croc relay manifest is not valid UTF-8".to_string())?;
    parse_manifest(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_croc_relays_json_parses_and_matches_defaults() {
        let bundled = include_str!("../docs/croc-relays.json");
        let pool = parse_manifest(bundled).expect("bundled docs/croc-relays.json must be valid");
        assert_eq!(pool, CrocRelayPool::default());
    }

    #[test]
    fn manifest_rejects_malicious_or_malformed_relays() {
        for bad in [
            r#"{"version":2,"relays":["1.getcroc.com:9009"]}"#,
            r#"{"version":1,"relays":[]}"#,
            r#"{"version":1,"relays":["localhost:9009"]}"#,
            r#"{"version":1,"relays":["127.0.0.1:9009"]}"#,
            r#"{"version":1,"relays":["192.168.1.1:9009"]}"#,
            r#"{"version":1,"relays":["1.getcroc.com:9009","1.getcroc.com:9009"]}"#,
            r#"{"version":1,"relays":["bad host:9009"]}"#,
            r#"{"version":1,"relays":["1.getcroc.com:0"]}"#,
            r#"{"version":1,"relays":["1.getcroc.com"]}"#,
        ] {
            assert!(parse_manifest(bad).is_err(), "expected failure for {bad}");
        }
    }

    #[test]
    fn sha256_mod_matches_full_big_endian_modulo() {
        // Test cases verified against full big-endian SHA-256 modulo 4 & 5.
        let pool = CrocRelayPool::default();
        assert_eq!(pool.relays.len(), 5);
        // Existing 4-relay codes keep 4-relay routing in receive_candidates.
        for code in ["stew-skate-blog", "maker-decal-from"] {
            let candidates = pool.receive_candidates(code);
            assert!(candidates.contains(&"4.getcroc.com:9009".to_string()));
        }
        // Verify index 4 (croc.fyrastack.com:9009) is reachable and distinct from pool 4.
        let found_fyrastack = (0..100)
            .map(|i| format!("code-{i}-relay-check"))
            .any(|c| pool.primary_relay(&c) == "croc.fyrastack.com:9009" && pool.receive_candidates(&c).len() == 2);
        assert!(found_fyrastack);
    }

    #[test]
    fn cached_pool_ignores_older_revision_than_bundled_default() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("croc-relays.json");
        fs::write(&file, r#"{"version":1,"revision":0,"relays":["1.getcroc.com:9009"]}"#).unwrap();
        assert!(load_cached_pool(&file).is_none());

        fs::write(
            &file,
            r#"{"version":1,"revision":2,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","6.example.org:9009"],"compat_pool_sizes":[4,5,6]}"#,
        )
        .unwrap();
        let loaded = load_cached_pool(&file).unwrap();
        assert_eq!(loaded.revision, 2);
        assert_eq!(loaded.relays.len(), 6);
        assert_eq!(loaded.compat_pool_sizes, vec![4, 5, 6]);
    }

    #[test]
    fn persisted_check_timestamp_respects_six_hour_cadence() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("croc-relays.json");
        let pool = CrocRelayPool::default();
        save_cached_state(&file, &pool, 1_000_000);
        let state = load_cached_state(&file).unwrap();
        assert_eq!(state.pool, pool);
        assert_eq!(
            remaining_initial_delay(state.checked_at_epoch_s, 1_000_000 + 3600),
            Duration::from_secs(5 * 60 * 60)
        );
        assert_eq!(
            remaining_initial_delay(state.checked_at_epoch_s, 1_000_000 + 7 * 3600),
            Duration::ZERO
        );
    }
}
