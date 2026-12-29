use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const RELAYS_MANIFEST_URL: &str = "https://wisesloth.pages.dev/DataBeam/croc-relays.json";
const DOH_TXT_URLS: [&str; 3] = [
    "https://1.1.1.1/dns-query?name=relays.getcroc.com&type=TXT",
    "https://8.8.8.8/resolve?name=relays.getcroc.com&type=TXT",
    "https://dns.google/resolve?name=relays.getcroc.com&type=TXT",
];
pub const DEFAULT_CROC_PUBLIC_RELAYS: [&str; 9] = [
    "1.getcroc.com:9009",
    "2.getcroc.com:9009",
    "3.getcroc.com:9009",
    "4.getcroc.com:9009",
    "croc.fyrastack.com:9009",
    "relay.crocapp.dev:9009",
    "croc1.neveda.com.br:9009",
    "croc.hashpwn.net:9009",
    "croc2.hashpwn.net:9009",
];
pub const DEFAULT_CROC_ESM_RELAYS: [&str; 1] = ["129.225.84.238:9009"];
const DEFAULT_COMPAT_POOL_SIZES: [usize; 2] = [8, 9];
const DEFAULT_MANIFEST_REVISION: u64 = 8;
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
pub(crate) const EARLY_REFRESH_COOLDOWN: Duration = Duration::from_secs(5 * 60);
const MAX_RELAYS: usize = 64;
const MAX_ESM_RELAYS: usize = 8;
const MAX_MANIFEST_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrocRelayPool {
    pub version: u32,
    #[serde(default = "default_revision")]
    pub revision: u64,
    pub relays: Vec<String>,
    #[serde(default)]
    pub compat_pool_sizes: Vec<usize>,
    #[serde(default)]
    pub override_public_relays: bool,
    #[serde(default)]
    pub min_compat_pool_size: Option<usize>,
    #[serde(default)]
    pub prev_pool_size: Option<usize>,
    #[serde(default)]
    pub esm_relays: Vec<String>,
    #[serde(default = "default_revision")]
    pub esm_revision: u64,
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
            override_public_relays: false,
            min_compat_pool_size: None,
            prev_pool_size: None,
            esm_relays: DEFAULT_CROC_ESM_RELAYS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            esm_revision: DEFAULT_MANIFEST_REVISION,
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
    #[serde(default)]
    override_public_relays: bool,
    #[serde(default)]
    min_compat_pool_size: Option<usize>,
    #[serde(default)]
    prev_pool_size: Option<usize>,
    #[serde(default)]
    esm_relays: Vec<String>,
    #[serde(default)]
    esm_revision: Option<u64>,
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

fn split_host_and_optional_port(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) || trimmed.contains('/') {
        return Err("Relay address cannot contain spaces or slashes.".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, suffix)) = rest.split_once(']') else {
            return Err("Invalid IPv6 relay address (missing ']').".to_string());
        };
        if host.is_empty() {
            return Err("Relay host cannot be empty.".to_string());
        }
        if suffix.is_empty() {
            return Ok((host.to_ascii_lowercase(), None));
        }
        let Some(port_str) = suffix.strip_prefix(':') else {
            return Err("Invalid port separator after IPv6 address.".to_string());
        };
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("Invalid relay port: {port_str}"))?;
        if port == 0 || port.to_string() != port_str {
            return Err(format!("Invalid relay port: {port_str}"));
        }
        return Ok((host.to_ascii_lowercase(), Some(port_str.to_string())));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if !host.contains(':') {
            let port: u16 = port_str
                .parse()
                .map_err(|_| format!("Invalid relay port: {port_str}"))?;
            if port == 0 || port.to_string() != port_str {
                return Err(format!("Invalid relay port: {port_str}"));
            }
            if host.is_empty() {
                return Err("Relay host cannot be empty.".to_string());
            }
            return Ok((host.to_ascii_lowercase(), Some(port_str.to_string())));
        }
    }
    Ok((trimmed.to_ascii_lowercase(), None))
}

/// Validates a user-entered Custom Croc relay (`host:port`), allowing private LAN and IPv6 endpoints.
pub fn validate_custom_relay_endpoint(raw: &str) -> Result<String, String> {
    let (host, port) = split_host_and_optional_port(raw)?;
    let port = port.ok_or_else(|| "Enter relay as host:port (for example, 1.2.3.4:9109).".to_string())?;
    let host_ok = host.parse::<std::net::IpAddr>().is_ok()
        || (!host.is_empty()
            && host.len() <= 253
            && !host.starts_with('.')
            && !host.ends_with('.')
            && !host.starts_with('-')
            && !host.ends_with('-')
            && !host.contains("..")
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
    if !host_ok {
        return Err(format!("Invalid relay host: {host}"));
    }
    if host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

pub fn normalize_relay_for_match(raw: &str) -> Option<String> {
    let (host, port) = split_host_and_optional_port(raw).ok()?;
    let port = port.unwrap_or_else(|| "9009".to_string());
    if host.contains(':') {
        Some(format!("[{host}]:{port}"))
    } else {
        Some(format!("{host}:{port}"))
    }
}

pub fn is_loopback_relay_endpoint(raw: &str) -> bool {
    let Ok((host, _)) = split_host_and_optional_port(raw) else {
        return false;
    };
    let clean = host.trim_matches(['[', ']']);
    clean == "localhost"
        || clean.ends_with(".localhost")
        || clean
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub fn is_known_public_croc_relay_in_pool(raw: &str, pool: &CrocRelayPool) -> bool {
    let Some(candidate) = normalize_relay_for_match(raw) else {
        return false;
    };
    pool.relays
        .iter()
        .map(String::as_str)
        .chain(DEFAULT_CROC_PUBLIC_RELAYS.iter().copied())
        .chain(std::iter::once("croc.schollz.com:9009"))
        .filter_map(normalize_relay_for_match)
        .any(|known| known == candidate)
}

pub fn is_known_public_croc_relay(raw: &str) -> bool {
    let pool = active_pool_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    is_known_public_croc_relay_in_pool(raw, &pool)
}

pub fn is_known_public_relay_in_pool(raw: &str, pool: &CrocRelayPool) -> bool {
    if is_known_public_croc_relay_in_pool(raw, pool) {
        return true;
    }
    let Some(candidate) = normalize_relay_for_match(raw) else {
        return false;
    };
    pool.esm_relays
        .iter()
        .map(String::as_str)
        .chain(DEFAULT_CROC_ESM_RELAYS.iter().copied())
        .filter_map(normalize_relay_for_match)
        .any(|known| known == candidate)
}

pub fn is_known_public_relay(raw: &str) -> bool {
    // Borrow under the read lock instead of deep-cloning both pools per call
    // (Settings evaluates this per saved relay per frame).
    let pool = active_pool_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner());
    is_known_public_relay_in_pool(raw, &pool)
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
    if parsed.esm_relays.len() > MAX_ESM_RELAYS {
        return Err("Croc ESM relay pool size out of range".to_string());
    }
    let mut esm_relays = Vec::with_capacity(parsed.esm_relays.len());
    let mut esm_seen = HashSet::with_capacity(parsed.esm_relays.len());
    for entry in &parsed.esm_relays {
        let valid = validate_relay_endpoint(entry)?;
        if !esm_seen.insert(valid.clone()) {
            return Err(format!("Duplicate Croc ESM relay endpoint: {valid}"));
        }
        esm_relays.push(valid);
    }
    if let Some(min_compat) = parsed.min_compat_pool_size {
        if min_compat == 0 || min_compat > MAX_RELAYS {
            return Err("Croc relay min_compat_pool_size out of range".to_string());
        }
    }
    if let Some(prev) = parsed.prev_pool_size {
        if prev == 0 || prev > MAX_RELAYS {
            return Err("Croc relay prev_pool_size out of range".to_string());
        }
    }
    let min_floor = parsed.min_compat_pool_size.unwrap_or(1);
    let mut compat: Vec<usize> = parsed
        .compat_pool_sizes
        .into_iter()
        .filter(|&n| n >= min_floor && n <= relays.len())
        .collect();
    compat.sort_unstable();
    compat.dedup();
    if compat.is_empty() {
        compat = if let Some(min_compat) = parsed.min_compat_pool_size {
            compat_pool_sizes_with_min(relays.len(), Some(min_compat))
        } else if let Some(prev) = parsed.prev_pool_size {
            compat_pool_sizes_for_prev(relays.len(), prev)
        } else {
            default_compat_pool_sizes(relays.len())
        };
    }
    Ok(CrocRelayPool {
        version: parsed.version,
        revision: parsed.revision,
        relays,
        compat_pool_sizes: compat,
        override_public_relays: parsed.override_public_relays,
        min_compat_pool_size: parsed.min_compat_pool_size,
        prev_pool_size: parsed.prev_pool_size,
        esm_relays,
        esm_revision: parsed.esm_revision.unwrap_or(parsed.revision),
    })
}

fn default_compat_pool_sizes(pool_len: usize) -> Vec<usize> {
    if pool_len <= 8 {
        compat_pool_sizes_with_min(pool_len, None)
    } else {
        vec![pool_len - 1, pool_len]
    }
}

fn compat_pool_sizes_for_prev(pool_len: usize, prev: usize) -> Vec<usize> {
    if prev >= 1 && prev < pool_len {
        vec![prev, pool_len]
    } else {
        vec![pool_len]
    }
}

fn resolve_doh_compat(
    current: &CrocRelayPool,
    dns: &CrocRelayPool,
    fresh_min_compat: Option<usize>,
    fresh_prev_pool: Option<usize>,
    leaving_override: bool,
) -> (Vec<usize>, Option<usize>) {
    let dns_len = dns.relays.len();
    if let Some(min_compat) = fresh_min_compat {
        return (
            compat_pool_sizes_with_min(dns_len, Some(min_compat)),
            fresh_prev_pool.or(current.prev_pool_size),
        );
    }
    let prev = if let Some(p) = fresh_prev_pool {
        Some(p)
    } else if !leaving_override && current.relays.len() != dns_len {
        Some(current.relays.len())
    } else if leaving_override {
        None
    } else {
        current.prev_pool_size
    };
    let compat = match prev {
        Some(p) => compat_pool_sizes_for_prev(dns_len, p),
        None => dns.compat_pool_sizes.clone(),
    };
    (compat, prev)
}

fn compat_pool_sizes_with_min(pool_len: usize, min_compat: Option<usize>) -> Vec<usize> {
    let floor = min_compat.unwrap_or(4).max(1);
    if pool_len >= floor {
        (floor..=pool_len).collect()
    } else {
        vec![pool_len]
    }
}

fn unquote_dns_txt(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with('"') {
        return trimmed.to_string();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in trimmed.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' && in_quotes {
            escaped = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else if in_quotes {
            out.push(ch);
        }
    }
    out
}

pub fn parse_dns_txt_pool(txt_record: &str, min_revision: u64) -> Result<CrocRelayPool, String> {
    let clean = unquote_dns_txt(txt_record);
    let mut version = None;
    let mut raw_relays = None;
    for part in clean.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "v" => version = Some(value.trim()),
            "relays" => raw_relays = Some(value.trim()),
            _ => {}
        }
    }
    if version != Some("croc1") {
        return Err(format!("Unsupported Croc DNS directory version: {:?}", version));
    }
    let raw_relays = raw_relays.ok_or_else(|| "Croc DNS directory missing relays".to_string())?;
    let mut relays = Vec::new();
    let mut seen = HashSet::new();
    for entry in raw_relays.split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if relays.len() >= MAX_RELAYS {
            return Err("Croc DNS directory pool size out of range".to_string());
        }
        let valid = validate_relay_endpoint(trimmed)?;
        if !seen.insert(valid.clone()) {
            return Err(format!("Duplicate Croc relay endpoint: {valid}"));
        }
        relays.push(valid);
    }
    if relays.is_empty() {
        return Err("Croc DNS directory pool is empty".to_string());
    }
    Ok(CrocRelayPool {
        version: 1,
        revision: min_revision.max(DEFAULT_MANIFEST_REVISION),
        compat_pool_sizes: default_compat_pool_sizes(relays.len()),
        override_public_relays: false,
        min_compat_pool_size: None,
        prev_pool_size: None,
        relays,
        esm_relays: Vec::new(),
        esm_revision: DEFAULT_MANIFEST_REVISION,
    })
}

pub fn parse_doh_txt_response(raw_json: &str, min_revision: u64) -> Result<CrocRelayPool, String> {
    if raw_json.len() > MAX_MANIFEST_BYTES {
        return Err("DoH DNS response exceeds size limit".to_string());
    }
    #[derive(Deserialize)]
    struct DohResponse {
        #[serde(rename = "Answer", default)]
        answers: Vec<DohAnswer>,
    }
    #[derive(Deserialize)]
    struct DohAnswer {
        #[serde(rename = "type", default)]
        record_type: u16,
        #[serde(default)]
        data: String,
    }
    let parsed: DohResponse =
        serde_json::from_str(raw_json).map_err(|e| format!("Invalid DoH JSON response: {e}"))?;
    let mut last_err = None;
    for answer in parsed.answers.into_iter().filter(|a| a.record_type == 16) {
        match parse_dns_txt_pool(&answer.data, min_revision) {
            Ok(pool) => return Ok(pool),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| "DoH response contained no valid Croc relay TXT record".to_string()))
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

    pub fn min_compat_pool_size(&self) -> usize {
        self.compat_pool_sizes
            .iter()
            .copied()
            .filter(|&n| n >= 1 && n <= self.relays.len())
            .min()
            .unwrap_or(self.relays.len())
    }

    pub fn compat_intersection_relays(&self) -> &[String] {
        &self.relays[..self.min_compat_pool_size()]
    }

    pub fn can_satisfy_all_compat(&self, endpoint: &str) -> bool {
        self.compat_intersection_relays()
            .iter()
            .any(|entry| entry == endpoint)
    }

    pub fn easy_sendme_send_candidates(&self, code: &str) -> Vec<String> {
        let mut out = Vec::with_capacity(self.esm_relays.len() + 1);
        if !self.esm_relays.is_empty() {
            let start = Self::sha256_mod(code, self.esm_relays.len());
            for offset in 0..self.esm_relays.len() {
                let candidate = &self.esm_relays[(start + offset) % self.esm_relays.len()];
                if !out.iter().any(|existing| existing == candidate) {
                    out.push(candidate.clone());
                }
            }
        }
        let primary = self.primary_relay(code);
        if !out.iter().any(|existing| existing == primary) {
            out.push(primary.to_owned());
        }
        out
    }

    pub fn easy_sendme_receive_candidates(&self, code: &str) -> Vec<String> {
        let public = self.receive_candidates(code);
        let mut out = Vec::with_capacity(self.esm_relays.len() + public.len());
        if !self.esm_relays.is_empty() {
            let start = Self::sha256_mod(code, self.esm_relays.len());
            for offset in 0..self.esm_relays.len() {
                let candidate = &self.esm_relays[(start + offset) % self.esm_relays.len()];
                if !out.iter().any(|existing| existing == candidate) {
                    out.push(candidate.clone());
                }
            }
        }
        for candidate in public {
            if !out.iter().any(|existing| existing == &candidate) {
                out.push(candidate);
            }
        }
        out
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedRelayState {
    checked_at_epoch_s: u64,
    pool: CrocRelayPool,
}

fn cache_path() -> PathBuf {
    if let Some(cache) = crate::backend::isolated_cache_dir() {
        return cache.join("croc-relays.json");
    }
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
static LAST_EARLY_REFRESH: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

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

fn last_early_refresh_lock() -> &'static Mutex<Option<Instant>> {
    LAST_EARLY_REFRESH.get_or_init(|| Mutex::new(None))
}

pub fn current_pool() -> CrocRelayPool {
    active_pool_lock()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub(crate) fn is_receive_mismatch_or_not_found_error(error: &str) -> bool {
    let lower = crate::backend::strip_ansi(error).trim().to_ascii_lowercase();
    if lower.is_empty()
        || crate::backend::is_sas_failure_line(&lower)
        || lower.contains("waiting for peer to rejoin")
        || lower.contains("did not rejoin")
    {
        return false;
    }
    [
        "room not found",
        "not found on the relay",
        "wrong password",
        "incorrect password",
        "wrong passphrase",
        "incorrect passphrase",
        "could not secure channel",
        "pake",
        "code mismatch",
        "encryption check failed",
        "encryption verification failed",
        "did not join",
        "did not reach the sender",
        "sender was not found",
        "no sender waiting",
        "no sender found",
        "context deadline exceeded",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn should_run_early_refresh(last_attempt: Option<Instant>, now: Instant, cooldown: Duration) -> bool {
    last_attempt.is_none_or(|prev| now.saturating_duration_since(prev) >= cooldown)
}

fn apply_pool_update_to(
    pool_lock: &RwLock<CrocRelayPool>,
    pool: CrocRelayPool,
    cache_file: Option<&Path>,
) -> bool {
    if pool.revision < DEFAULT_MANIFEST_REVISION {
        return false;
    }
    let mut guard = pool_lock.write().unwrap_or_else(|e| e.into_inner());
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

pub(crate) fn apply_pool_update(pool: CrocRelayPool, cache_file: Option<&Path>) -> bool {
    apply_pool_update_to(active_pool_lock(), pool, cache_file)
}

fn refresh_pool_early_with<F>(
    pool_lock: &RwLock<CrocRelayPool>,
    last_state: &Mutex<Option<Instant>>,
    now: Instant,
    cooldown: Duration,
    cache_file: Option<&Path>,
    fetcher: F,
) -> bool
where
    F: FnOnce(u64) -> Result<CrocRelayPool, String>,
{
    {
        let mut last = last_state.lock().unwrap_or_else(|e| e.into_inner());
        if !should_run_early_refresh(*last, now, cooldown) {
            return false;
        }
        *last = Some(now);
    }
    let min_revision = pool_lock
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .revision
        .max(DEFAULT_MANIFEST_REVISION);
    match fetcher(min_revision) {
        Ok(pool) => apply_pool_update_to(pool_lock, pool, cache_file),
        Err(_) => false,
    }
}

/// Synchronously refreshes the Croc public relay pool after a public-relay receive failure,
/// enforcing a 5-minute cooldown; returns `true` when the active pool changed.
pub(crate) fn refresh_pool_early_on_failure() -> bool {
    if cfg!(test) {
        return false;
    }
    refresh_pool_early_with(
        active_pool_lock(),
        last_early_refresh_lock(),
        Instant::now(),
        EARLY_REFRESH_COOLDOWN,
        Some(&cache_path()),
        fetch_pool_primary_dns_with_backup,
    )
}

/// Triggers an early cooldown-gated DoH refresh in the background after a receive failure.
pub(crate) fn spawn_early_refresh_on_failure() {
    if cfg!(test) {
        return;
    }
    crate::backend::spawn_worker(|| {
        let _ = refresh_pool_early_on_failure();
    });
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
    #[cfg(test)]
    pub fn defer_check_for_test(&mut self) {
        self.next_check = Some(Instant::now() + CHECK_INTERVAL);
    }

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
                let min_revision = current_pool().revision.max(DEFAULT_MANIFEST_REVISION);
                let (tx, rx) = mpsc::channel();
                self.pending = Some(rx);
                crate::backend::spawn_worker(move || {
                    let result = if crate::app_update::has_internet_route() {
                        fetch_pool_primary_dns_with_backup(min_revision)
                    } else {
                        Err("Offline".to_string())
                    };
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

pub(crate) fn curl_https_get(url: &str, accept_header: Option<&str>) -> Result<String, String> {
    let mut cmd = crate::backend::new_hidden_command("curl");
    cmd.args([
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
    ]);
    #[cfg(windows)]
    cmd.arg("--ssl-revoke-best-effort");
    if let Some(accept) = accept_header {
        cmd.args(["--header", &format!("Accept: {accept}")]);
    }
    let output = cmd
        .arg(url)
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    String::from_utf8(output.stdout).map_err(|_| "Response is not valid UTF-8".to_string())
}

fn fetch_dns_txt_pool(min_revision: u64) -> Result<CrocRelayPool, String> {
    let (tx, rx) = mpsc::channel();
    for url in DOH_TXT_URLS {
        let tx = tx.clone();
        crate::backend::spawn_worker(move || {
            let res = curl_https_get(url, Some("application/dns-json"))
                .and_then(|body| parse_doh_txt_response(&body, min_revision));
            let _ = tx.send(res);
        });
    }
    drop(tx);
    let mut last_err = "Croc DNS TXT lookup failed".to_string();
    for result in rx {
        match result {
            Ok(pool) => return Ok(pool),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn fetch_manifest() -> Result<CrocRelayPool, String> {
    let body = curl_https_get(RELAYS_MANIFEST_URL, None)?;
    parse_manifest(&body)
}

fn select_esm_relays(
    current: &CrocRelayPool,
    manifest: Option<&CrocRelayPool>,
) -> (Vec<String>, u64) {
    match manifest {
        Some(manifest) if manifest.esm_revision >= current.esm_revision => {
            (manifest.esm_relays.clone(), manifest.esm_revision)
        }
        _ => (current.esm_relays.clone(), current.esm_revision),
    }
}

fn merge_pool_sources(
    current: &CrocRelayPool,
    dns_result: Result<CrocRelayPool, String>,
    manifest_result: Result<CrocRelayPool, String>,
) -> Result<CrocRelayPool, String> {
    match (dns_result, manifest_result) {
        (Ok(dns), manifest_result) => {
            let manifest = manifest_result.ok();
            let fresh_manifest = manifest
                .as_ref()
                .filter(|m| m.revision >= current.revision);
            let (override_public_relays, min_compat_pool_size, prev_pool_size, relays, compat_pool_sizes) =
                if let Some(m) = fresh_manifest.filter(|m| m.override_public_relays) {
                    (
                        true,
                        m.min_compat_pool_size,
                        m.prev_pool_size,
                        m.relays.clone(),
                        m.compat_pool_sizes.clone(),
                    )
                } else if fresh_manifest.is_none() && current.override_public_relays {
                    (
                        true,
                        current.min_compat_pool_size,
                        current.prev_pool_size,
                        current.relays.clone(),
                        current.compat_pool_sizes.clone(),
                    )
                } else {
                    let min_compat = fresh_manifest
                        .map_or(current.min_compat_pool_size, |m| m.min_compat_pool_size);
                    let manifest_prev = fresh_manifest.and_then(|m| m.prev_pool_size);
                    let (compat, prev) = resolve_doh_compat(
                        current,
                        &dns,
                        min_compat,
                        manifest_prev,
                        current.override_public_relays,
                    );
                    (false, min_compat, prev, dns.relays, compat)
                };
            // Keep public revision strictly independent from esm_revision (A6).
            let (esm_relays, esm_revision) = select_esm_relays(current, manifest.as_ref());
            let next_rev = fresh_manifest
                .map_or_else(|| dns.revision.max(current.revision), |m| dns.revision.max(m.revision));
            Ok(CrocRelayPool {
                version: dns.version,
                revision: next_rev,
                relays,
                compat_pool_sizes,
                override_public_relays,
                min_compat_pool_size,
                prev_pool_size,
                esm_relays,
                esm_revision,
            })
        }
        (Err(_), Ok(manifest)) => {
            let fresh_manifest = manifest.revision >= current.revision;
            let (relays, compat_pool_sizes, override_public_relays, min_compat_pool_size, prev_pool_size) =
                if fresh_manifest {
                    (
                        manifest.relays.clone(),
                        manifest.compat_pool_sizes.clone(),
                        manifest.override_public_relays,
                        manifest.min_compat_pool_size,
                        manifest.prev_pool_size,
                    )
                } else {
                    (
                        current.relays.clone(),
                        current.compat_pool_sizes.clone(),
                        current.override_public_relays,
                        current.min_compat_pool_size,
                        current.prev_pool_size,
                    )
                };
            // Keep public revision strictly independent from esm_revision (A6).
            let (esm_relays, esm_revision) = select_esm_relays(current, Some(&manifest));
            Ok(CrocRelayPool {
                version: manifest.version,
                revision: manifest.revision.max(current.revision),
                relays,
                compat_pool_sizes,
                override_public_relays,
                min_compat_pool_size,
                prev_pool_size,
                esm_relays,
                esm_revision,
            })
        }
        (Err(dns_err), Err(manifest_err)) => Err(format!(
            "DNS TXT failed ({dns_err}); backup manifest failed ({manifest_err})"
        )),
    }
}

fn fetch_pool_primary_dns_with_backup(min_revision: u64) -> Result<CrocRelayPool, String> {
    let current = current_pool();
    let min_rev = min_revision.max(current.revision).max(DEFAULT_MANIFEST_REVISION);
    let (dns_tx, dns_rx) = mpsc::channel();
    let (man_tx, man_rx) = mpsc::channel();
    crate::backend::spawn_worker(move || {
        let _ = dns_tx.send(fetch_dns_txt_pool(min_rev));
    });
    crate::backend::spawn_worker(move || {
        let _ = man_tx.send(fetch_manifest());
    });
    let dns_result = dns_rx
        .recv()
        .unwrap_or_else(|_| Err("Croc DNS TXT worker cancelled".to_string()));
    let manifest_result = man_rx
        .recv()
        .unwrap_or_else(|_| Err("Croc manifest worker cancelled".to_string()));
    merge_pool_sources(&current, dns_result, manifest_result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_croc_relays_json_parses_and_matches_defaults() {
        let bundled = include_str!("../docs/croc-relays.json");
        let pool = parse_manifest(bundled).expect("bundled docs/croc-relays.json must be valid");
        assert_eq!(pool.version, 1);
        assert!(pool.revision >= DEFAULT_MANIFEST_REVISION);
        assert!(!pool.relays.is_empty());
        assert!(!pool.compat_pool_sizes.is_empty());
        assert!(pool.esm_revision >= DEFAULT_MANIFEST_REVISION);
        let round_trip = serde_json::to_string(&pool).unwrap();
        assert_eq!(parse_manifest(&round_trip).unwrap(), pool);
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
        // Test cases verified against full big-endian SHA-256 modulo 8 & 9 (and legacy 4, 5 & 6).
        let pool = CrocRelayPool::default();
        assert_eq!(pool.relays.len(), 9);
        assert_eq!(pool.primary_relay("goodboy"), "croc2.hashpwn.net:9009");
        let legacy = parse_manifest(
            r#"{"version":1,"revision":4,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009"],"compat_pool_sizes":[4,5,6]}"#,
        )
        .unwrap();
        assert_eq!(legacy.primary_relay("goodboy"), "3.getcroc.com:9009");
        // Existing 4-relay codes keep 4-relay routing in receive_candidates on legacy pool.
        for code in ["stew-skate-blog", "maker-decal-from"] {
            let candidates = legacy.receive_candidates(code);
            assert!(candidates.contains(&"4.getcroc.com:9009".to_string()));
        }
        // Verify index 5 (relay.crocapp.dev:9009) and index 4 (croc.fyrastack.com:9009) are reachable.
        let found_fyrastack = (0..100)
            .map(|i| format!("code-{i}-relay-check"))
            .any(|c| pool.primary_relay(&c) == "croc.fyrastack.com:9009");
        assert!(found_fyrastack);
        let found_crocapp = (0..100)
            .map(|i| format!("code-{i}-relay-check"))
            .any(|c| pool.primary_relay(&c) == "relay.crocapp.dev:9009");
        assert!(found_crocapp);
    }

    #[test]
    fn cached_pool_ignores_older_revision_than_bundled_default() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("croc-relays.json");
        fs::write(
            &file,
            r#"{"version":1,"revision":2,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009"],"compat_pool_sizes":[4,5,6]}"#,
        )
        .unwrap();
        assert!(load_cached_pool(&file).is_none());

        fs::write(
            &file,
            r#"{"version":1,"revision":8,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009","croc1.neveda.com.br:9009","croc.hashpwn.net:9009","croc2.hashpwn.net:9009"],"compat_pool_sizes":[8,9],"min_compat_pool_size":8,"esm_relays":["144.225.80.238:9009"]}"#,
        )
        .unwrap();
        let loaded = load_cached_pool(&file).unwrap();
        assert_eq!(loaded.revision, 8);
        assert_eq!(loaded.relays.len(), 9);
        assert_eq!(loaded.compat_pool_sizes, vec![8, 9]);
        assert_eq!(loaded.esm_relays, vec!["144.225.80.238:9009"]);
    }

    #[test]
    fn doh_txt_discovery_parses_quoted_and_unquoted_and_derives_compat_sizes() {
        let cf_json = r#"{"Status":0,"Answer":[{"name":"relays.getcroc.com","type":16,"TTL":60,"data":"\"v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009,3.getcroc.com:9009,4.getcroc.com:9009,croc.fyrastack.com:9009,relay.crocapp.dev:9009,croc1.neveda.com.br:9009,croc.hashpwn.net:9009,croc2.hashpwn.net:9009\""}]}"#;
        let cf_pool = parse_doh_txt_response(cf_json, DEFAULT_MANIFEST_REVISION).unwrap();
        let mut expected_doh = CrocRelayPool::default();
        expected_doh.esm_relays.clear();
        expected_doh.min_compat_pool_size = None;
        assert_eq!(cf_pool, expected_doh);

        let google_json = r#"{"Status":0,"Answer":[{"name":"relays.getcroc.com.","type":16,"TTL":60,"data":"v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009,3.getcroc.com:9009,4.getcroc.com:9009,croc.fyrastack.com:9009,relay.crocapp.dev:9009,7.example.org:9009"}]}"#;
        let grown = parse_doh_txt_response(google_json, DEFAULT_MANIFEST_REVISION).unwrap();
        assert_eq!(grown.relays.len(), 7);
        assert_eq!(grown.compat_pool_sizes, vec![4, 5, 6, 7]);
        assert_eq!(grown.revision, DEFAULT_MANIFEST_REVISION);

        for bad in [
            r#"{"Status":0,"Answer":[{"type":1,"data":"1.2.3.4"}]}"#,
            r#"{"Status":0,"Answer":[{"type":16,"data":"v=croc2;relays=1.getcroc.com:9009"}]}"#,
            r#"{"Status":0,"Answer":[{"type":16,"data":"v=croc1;relays=localhost:9009"}]}"#,
            r#"{"Status":0,"Answer":[{"type":16,"data":"v=croc1;relays=1.getcroc.com:9009,1.getcroc.com:9009"}]}"#,
        ] {
            assert!(parse_doh_txt_response(bad, 2).is_err(), "expected failure for {bad}");
        }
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

    #[test]
    fn receive_mismatch_classifier_excludes_sas_and_rejoin_timeouts() {
        for failure in [
            "error: room not found",
            "Transfer code was not found on the relay",
            "error: incorrect password",
            "wrong passphrase",
            "could not secure channel",
            "pake handshake mismatch",
            "Sender did not join within 7s",
            "context deadline exceeded",
        ] {
            assert!(
                is_receive_mismatch_or_not_found_error(failure),
                "expected receive mismatch/not-found match for {failure}"
            );
        }
        for non_match in [
            "SAS verification refused",
            "SAS commitment mismatch",
            "timed out after 30s waiting for peer to rejoin",
            "relay admission rejected",
            "connection refused",
        ] {
            assert!(
                !is_receive_mismatch_or_not_found_error(non_match),
                "did not expect early DoH refresh for {non_match}"
            );
        }
    }

    #[test]
    fn early_refresh_enforces_five_minute_cooldown_and_updates_pool() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("croc-relays.json");
        let pool_lock = RwLock::new(CrocRelayPool::default());
        let last_state = Mutex::new(None);
        let t0 = Instant::now();
        let mut calls = 0usize;

        let changed = refresh_pool_early_with(
            &pool_lock,
            &last_state,
            t0,
            EARLY_REFRESH_COOLDOWN,
            Some(&file),
            |min_rev| {
                calls += 1;
                let mut expanded = CrocRelayPool::default();
                expanded.revision = min_rev;
                expanded.relays.push("7.example.org:9009".to_string());
                expanded.compat_pool_sizes = default_compat_pool_sizes(expanded.relays.len());
                Ok(expanded)
            },
        );
        assert!(changed);
        assert_eq!(calls, 1);
        assert_eq!(pool_lock.read().unwrap().relays.len(), 10);
        assert_eq!(load_cached_pool(&file).unwrap().relays.len(), 10);

        // Within the 5-minute cooldown, repeated failures do not query DoH again.
        let skipped = refresh_pool_early_with(
            &pool_lock,
            &last_state,
            t0 + Duration::from_secs(299),
            EARLY_REFRESH_COOLDOWN,
            Some(&file),
            |_| unreachable!("cooldown must block repeated early refresh"),
        );
        assert!(!skipped);
        assert_eq!(calls, 1);

        // Once 5 minutes elapse, early refresh runs again.
        let ran_again = refresh_pool_early_with(
            &pool_lock,
            &last_state,
            t0 + EARLY_REFRESH_COOLDOWN,
            EARLY_REFRESH_COOLDOWN,
            Some(&file),
            |min_rev| {
                calls += 1;
                let mut same = CrocRelayPool::default();
                same.revision = min_rev;
                same.relays.push("7.example.org:9009".to_string());
                same.compat_pool_sizes = default_compat_pool_sizes(same.relays.len());
                Ok(same)
            },
        );
        assert!(!ran_again); // Pool unchanged, cache timestamp refreshed.
        assert_eq!(calls, 2);
    }

    #[test]
    fn esm_relays_validate_merge_and_prioritize_before_public_pool() {
        for bad in [
            r#"{"version":1,"relays":["1.getcroc.com:9009"],"esm_relays":["127.0.0.1:9009"]}"#,
            r#"{"version":1,"relays":["1.getcroc.com:9009"],"esm_relays":["192.168.1.10:9009"]}"#,
            r#"{"version":1,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.80.238:9009","144.225.80.238:9009"]}"#,
        ] {
            assert!(parse_manifest(bad).is_err(), "expected ESM validation failure for {bad}");
        }

        let current = CrocRelayPool::default();
        let manifest = parse_manifest(
            r#"{"version":1,"revision":8,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.80.238:9009"]}"#,
        )
        .unwrap();
        let mut dns_pool = CrocRelayPool::default();
        dns_pool.relays.push("10.example.org:9009".to_string());
        dns_pool.compat_pool_sizes = default_compat_pool_sizes(dns_pool.relays.len());

        let merged = merge_pool_sources(&current, Ok(dns_pool.clone()), Ok(manifest)).unwrap();
        assert_eq!(merged.relays.len(), 10);
        assert_eq!(merged.esm_relays, vec!["144.225.80.238:9009"]);
        assert_eq!(merged.esm_revision, 8);

        // If manifest temporarily fails, DoH updates keep cached esm_relays.
        let doh_only = merge_pool_sources(&merged, Ok(dns_pool), Err("offline".into())).unwrap();
        assert_eq!(doh_only.esm_relays, vec!["144.225.80.238:9009"]);

        // Clearing esm_relays with a higher revision rolls back cleanly to empty.
        let cleared_manifest = parse_manifest(
            r#"{"version":1,"revision":9,"relays":["1.getcroc.com:9009"],"esm_relays":[]}"#,
        )
        .unwrap();
        let rolled_back = merge_pool_sources(&doh_only, Err("doh down".into()), Ok(cleared_manifest)).unwrap();
        assert!(rolled_back.esm_relays.is_empty());
        assert_eq!(rolled_back.esm_revision, 9);

        // EasySendMe candidates place esm_relays first and retain public pool fallback.
        let send_cands = merged.easy_sendme_send_candidates("custom-token-esm");
        assert_eq!(send_cands[0], "144.225.80.238:9009");
        assert_eq!(send_cands.last().unwrap(), merged.primary_relay("custom-token-esm"));
        let recv_cands = merged.easy_sendme_receive_candidates("custom-token-esm");
        assert_eq!(recv_cands[0], "144.225.80.238:9009");
        assert!(recv_cands.contains(&merged.primary_relay("custom-token-esm").to_string()));
    }

    #[test]
    fn public_override_min_compat_and_expanded_pool_limit_work() {
        let current = CrocRelayPool::default();
        let dns_relays: Vec<String> = (1..=24).map(|i| format!("{i}.example.org:9009")).collect();
        let txt_record = format!("v=croc1;relays={}", dns_relays.join(","));
        let dns_large = parse_dns_txt_pool(&txt_record, DEFAULT_MANIFEST_REVISION).unwrap();
        assert_eq!(dns_large.relays.len(), 24);
        // Without prev/min_compat, pools >8 bound default compat to [N-1, N].
        assert_eq!(dns_large.compat_pool_sizes, vec![23, 24]);

        // Jumping 9 -> 24 from `current` records actual observed prev_pool_size = 9.
        let jumped = merge_pool_sources(&current, Ok(dns_large.clone()), Err("offline".into())).unwrap();
        assert_eq!(jumped.prev_pool_size, Some(9));
        assert_eq!(jumped.compat_pool_sizes, vec![9, 24]);

        // Fresh manifest prev_pool_size hint guides even fresh installs without overriding DoH.
        let prev_hint = parse_manifest(
            r#"{"version":1,"revision":9,"prev_pool_size":10,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.84.238:9009"]}"#,
        )
        .unwrap();
        let hinted = merge_pool_sources(&current, Ok(dns_large.clone()), Ok(prev_hint)).unwrap();
        assert_eq!(hinted.relays.len(), 24);
        assert_eq!(hinted.prev_pool_size, Some(10));
        assert_eq!(hinted.compat_pool_sizes, vec![10, 24]);

        // min_compat_pool_size retires older compat sizes without turning off DoH discovery.
        let min_manifest = parse_manifest(
            r#"{"version":1,"revision":9,"relays":["1.getcroc.com:9009"],"min_compat_pool_size":20,"esm_relays":["144.225.84.238:9009"]}"#,
        )
        .unwrap();
        let merged_min = merge_pool_sources(&current, Ok(dns_large.clone()), Ok(min_manifest)).unwrap();
        assert_eq!(merged_min.relays.len(), 24);
        assert!(!merged_min.override_public_relays);
        assert_eq!(merged_min.compat_pool_sizes, vec![20, 21, 22, 23, 24]);

        // Emergency override takes precedence over DoH and persists across a transient manifest failure.
        let override_manifest = parse_manifest(
            r#"{"version":1,"revision":10,"override_public_relays":true,"relays":["1.getcroc.com:9009","2.getcroc.com:9009"],"compat_pool_sizes":[2],"esm_relays":["144.225.80.238:9009"]}"#,
        )
        .unwrap();
        let overridden = merge_pool_sources(&merged_min, Ok(dns_large.clone()), Ok(override_manifest)).unwrap();
        assert!(overridden.override_public_relays);
        assert_eq!(overridden.relays, vec!["1.getcroc.com:9009", "2.getcroc.com:9009"]);
        assert_eq!(overridden.compat_pool_sizes, vec![2]);

        let manifest_blip = merge_pool_sources(&overridden, Ok(dns_large.clone()), Err("cdn timeout".into())).unwrap();
        assert!(manifest_blip.override_public_relays);
        assert_eq!(manifest_blip.relays, vec!["1.getcroc.com:9009", "2.getcroc.com:9009"]);

        // Clearing override_public_relays hands control back to DoH immediately (without keeping override len 2 as prev).
        let clear_manifest = parse_manifest(
            r#"{"version":1,"revision":11,"override_public_relays":false,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.80.238:9009"]}"#,
        )
        .unwrap();
        let restored = merge_pool_sources(&manifest_blip, Ok(dns_large.clone()), Ok(clear_manifest)).unwrap();
        assert!(!restored.override_public_relays);
        assert_eq!(restored.relays.len(), 24);
        assert_eq!(restored.compat_pool_sizes, vec![23, 24]);

        // A6: ESM-only revision bump must NOT inflate public revision and block later public updates.
        let esm_bump = parse_manifest(
            r#"{"version":1,"revision":11,"esm_revision":50,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.84.238:9009"]}"#,
        )
        .unwrap();
        let after_esm = merge_pool_sources(&restored, Ok(dns_large.clone()), Ok(esm_bump)).unwrap();
        assert_eq!(after_esm.revision, 11);
        assert_eq!(after_esm.esm_revision, 50);
        let later_public = parse_manifest(
            r#"{"version":1,"revision":12,"esm_revision":50,"override_public_relays":true,"relays":["1.getcroc.com:9009","2.getcroc.com:9009"],"compat_pool_sizes":[2],"esm_relays":["144.225.84.238:9009"]}"#,
        )
        .unwrap();
        let after_public = merge_pool_sources(&after_esm, Ok(dns_large), Ok(later_public)).unwrap();
        assert!(after_public.override_public_relays);
        assert_eq!(after_public.revision, 12);
        assert_eq!(after_public.esm_revision, 50);
        // Manifest-only path also keeps public revision independent from esm_revision.
        let esm_bump_only = parse_manifest(
            r#"{"version":1,"revision":12,"esm_revision":99,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.80.238:9009"]}"#,
        )
        .unwrap();
        let after_only = merge_pool_sources(&after_public, Err("doh down".into()), Ok(esm_bump_only)).unwrap();
        assert_eq!(after_only.revision, 12);
        assert_eq!(after_only.esm_revision, 99);
        // Explicit prev_pool_size equal to dns_len must be honored instead of inferring current.len().
        let same_size_hint = parse_manifest(
            r#"{"version":1,"revision":9,"prev_pool_size":24,"relays":["1.getcroc.com:9009"]}"#,
        )
        .unwrap();
        let dns_large_again = parse_dns_txt_pool(
            &format!(
                "v=croc1;relays={}",
                (1..=24)
                    .map(|index| format!("{index}.example.org:9009"))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            4,
        )
        .unwrap();
        let current_six = CrocRelayPool::default();
        let exact = merge_pool_sources(&current_six, Ok(dns_large_again), Ok(same_size_hint)).unwrap();
        assert_eq!(exact.prev_pool_size, Some(24));
        assert_eq!(exact.compat_pool_sizes, vec![24]);
    }

    #[test]
    fn public_manifest_accepts_up_to_sixty_four_relays_and_rejects_more() {
        let manifest = |count: usize| {
            let relays = (1..=count)
                .map(|index| format!("\"{index}.example.org:9009\""))
                .collect::<Vec<_>>()
                .join(",");
            format!("{{\"version\":1,\"revision\":8,\"relays\":[{relays}]}}")
        };
        let full = parse_manifest(&manifest(MAX_RELAYS)).expect("64 relays must be accepted");
        assert_eq!(full.relays.len(), 64);
        assert_eq!(full.compat_pool_sizes, vec![63, 64]);
        assert!(parse_manifest(&manifest(MAX_RELAYS + 1)).is_err());
    }

    #[test]
    fn custom_relay_helpers_classify_public_loopback_and_private_endpoints() {
        let mut pool = CrocRelayPool::default();
        pool.esm_relays = vec!["144.225.80.238:9009".to_string()];

        assert!(is_known_public_relay_in_pool("1.getcroc.com:9009", &pool));
        assert!(is_known_public_relay_in_pool("1.getcroc.com", &pool));
        assert!(is_known_public_relay_in_pool("144.225.80.238:9009", &pool));
        assert!(!is_known_public_relay_in_pool("144.225.80.238:9109", &pool));

        assert!(is_loopback_relay_endpoint("127.0.0.1:19009"));
        assert!(is_loopback_relay_endpoint("[::1]:9009"));
        assert!(is_loopback_relay_endpoint("localhost:9009"));
        assert!(!is_loopback_relay_endpoint("192.168.1.50:9009"));

        assert_eq!(
            validate_custom_relay_endpoint(" 192.168.1.50:9109 ").unwrap(),
            "192.168.1.50:9109"
        );
        assert!(validate_custom_relay_endpoint("192.168.1.50").is_err());
        assert!(validate_custom_relay_endpoint("bad host:9109").is_err());
    }
}
