use super::*;

/// Only retry the exact public relay named in a terminal DNS error. Croc's
/// code-to-relay routing must not be changed, or the peers join different rooms.
pub(super) fn relay_dns_endpoint(line: &str) -> Option<String> {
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
    let in_pool = {
        let pool = crate::croc_relays::current_pool();
        pool.relays.iter().chain(pool.esm_relays.iter()).any(|ep| {
            parse_endpoint_host_port(ep).is_some_and(|(h, _)| h.eq_ignore_ascii_case(host))
        })
    };
    if !in_pool && !matches!(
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

pub(super) fn parse_endpoint_host_port(endpoint: &str) -> Option<(String, u16)> {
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

pub(super) fn format_socket_endpoint(ip: IpAddr, port: u16) -> String {
    SocketAddr::new(ip, port).to_string()
}

pub(super) fn parse_doh_ip_answers(body: &str, record_type: u64) -> Vec<IpAddr> {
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

pub(super) fn url_encode_query_component(value: &str) -> String {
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

pub(super) fn doh_lookup_host_with<F>(host: &str, budget: Duration, query: F) -> Vec<IpAddr>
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
            let tx_send = tx.clone();
            let spawned = thread::Builder::new()
                .name("databeam-doh".to_string())
                .spawn(move || {
                    let ips = query(&url, record_type);
                    let _ = tx_send.send((record_type, ips));
                })
                .is_ok();
            if !spawned {
                let _ = tx.send((record_type, Vec::new()));
            }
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

pub(super) fn sort_addrs_prefer_ipv4(mut addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    addresses.sort_by_key(|addr| if addr.is_ipv4() { 0u8 } else { 1u8 });
    addresses
}

pub(super) fn resolve_endpoint_addrs_with<S, D>(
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
pub(super) static DNS_ADDR_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (Vec<SocketAddr>, Instant)>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub(super) fn dns_cache_get(endpoint: &str) -> Option<Vec<SocketAddr>> {
    let cache = DNS_ADDR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.get(endpoint).and_then(|(addrs, at)| {
        (at.elapsed() < Duration::from_secs(30)).then(|| addrs.clone())
    })
}

pub(super) fn dns_cache_put(endpoint: &str, addrs: &[SocketAddr]) {
    if addrs.is_empty() {
        return;
    }
    let mut cache = DNS_ADDR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 256 {
        cache.clear();
    }
    cache.insert(endpoint.to_string(), (addrs.to_vec(), Instant::now()));
}

pub(super) fn resolve_endpoint_addrs_mode(endpoint: &str, cache_and_track_slow: bool) -> Vec<SocketAddr> {
    if cache_and_track_slow {
        if let Some(cached) = dns_cache_get(endpoint) {
            return cached;
        }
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
        move |host| {
            let ips = doh_lookup_host_with(&host, Duration::from_millis(4500), |url, record_type| {
                crate::croc_relays::curl_https_get(url, Some("application/dns-json"))
                    .map(|body| parse_doh_ip_answers(&body, record_type))
                    .unwrap_or_default()
            });
            if cache_and_track_slow && !ips.is_empty() {
                record_slow_network_link();
            }
            ips
        },
    );
    if cache_and_track_slow {
        dns_cache_put(endpoint, &resolved);
    }
    resolved
}

pub(super) fn resolve_endpoint_addrs(endpoint: &str) -> Vec<SocketAddr> {
    resolve_endpoint_addrs_mode(endpoint, true)
}

pub(super) fn resolve_croc_relay(endpoint: &str) -> Option<String> {
    // Prefer fast OS resolution with bounded wait and DoH (A + AAAA) fallback when
    // local/VPN DNS stalls. Never hardcode relay IPs.
    resolve_endpoint_addrs(endpoint)
        .into_iter()
        .next()
        .map(|addr| format_socket_endpoint(addr.ip(), addr.port()))
}

pub(super) static CROC_CODE_WORDS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    include_str!("../../assets/wordlists/google-english-no-swears.txt")
        .lines()
        .filter(|word| !word.is_empty())
        .collect()
});

pub(super) static CROC_CODE_WORD_SET: std::sync::LazyLock<std::collections::HashSet<&'static str>> =
    std::sync::LazyLock::new(|| CROC_CODE_WORDS.iter().copied().collect());

pub(super) fn is_croc_word_phrase(value: &str, count: usize) -> bool {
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

pub(super) fn raw_random_croc_code() -> String {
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
pub(super) fn croc_relay_for_code(code: &str) -> String {
    crate::croc_relays::current_pool()
        .primary_relay(code)
        .to_owned()
}


pub(super) fn public_relay_connection_error(error: &str) -> bool {
    let lower = error.to_lowercase();
    !lower.contains("lookup ") && !lower.contains("room ") &&
    (lower.contains("relay admission rejected")
        || ((lower.contains("could not connect to ") || lower.contains("relay connection failed")) &&
            ["i/o timeout", "timed out", "connection refused", "actively refused", "connection reset", "network is unreachable", "no route to host", "relay closed"].iter().any(|cause| lower.contains(cause))))
}

// Bounded connectivity checks on worker threads; cancellation never waits for DNS.
pub fn public_croc_relays() -> Vec<String> {
    crate::croc_relays::current_pool().relays
}

#[derive(Debug, Clone)]
pub struct PublicRelayStatus {
    pub endpoint: String,
    pub reachable: bool,
    pub elapsed_ms: Option<u64>,
    pub is_esm: bool,
}

// ── Settings relay diagnostics ─────────────────────────────────────
// The "Check" buttons run on their own probe policy so that a click can never
// change transfer timing, relay selection, or the slow-link observation.
// Transfer paths keep using `probe_public_croc_relays`,
// `fastest_public_compat_relay`, `tcp_connect_first_reachable_timed`, and
// `resolve_endpoint_addrs` exactly as before.
pub(super) const RELAY_CHECK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const ESM_QUICK_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const RELAY_CHECK_STAGGER: Duration = Duration::from_millis(80);

/// Fast, slow-path-silent TCP pre-check for leading EasySendMe relay candidates.
/// Caps DNS + TCP connect together under `deadline` so a dead or blackholed ESM
/// relay is skipped in at most 2 seconds.
pub(super) fn quick_probe_esm_relay(endpoint: &str, cancel: &AtomicBool, deadline: Instant) -> bool {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    if remaining.is_zero() || cancel.load(Ordering::Relaxed) {
        return false;
    }
    let endpoint_owned = endpoint.to_owned();
    let (tx, rx) = mpsc::channel();
    if thread::Builder::new()
        .name("esm-quick-probe".to_string())
        .spawn(move || {
            let _ = tx.send(resolve_endpoint_addrs_for_check(&endpoint_owned));
        })
        .is_err()
    {
        return false;
    }
    let addrs = match rx.recv_timeout(remaining) {
        Ok(addrs) => addrs,
        Err(_) => return false,
    };
    if cancel.load(Ordering::Relaxed) {
        return false;
    }
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    if remaining.is_zero() {
        return false;
    }
    connect_first_reachable_with(
        addrs,
        cancel,
        remaining,
        |addr, timeout| std::net::TcpStream::connect_timeout(addr, timeout).is_ok(),
    )
}
pub(super) const RELAY_CHECK_STAGGER_CAP: Duration = Duration::from_secs(2);
pub(super) const RELAY_CHECK_POOL_DEADLINE: Duration = Duration::from_secs(20);

/// Several public relays resolve to the same address, so starting every probe in
/// the same instant drops the SYNs the check then reports as Unreachable.
pub(super) fn relay_check_stagger_delay(index: usize) -> Duration {
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    RELAY_CHECK_STAGGER.saturating_mul(index).min(RELAY_CHECK_STAGGER_CAP)
}

/// Same lookup budgets as `resolve_endpoint_addrs` but without recording a slow
/// network link: a diagnostic must not steer later transfers.
pub(super) fn resolve_endpoint_addrs_for_check(endpoint: &str) -> Vec<SocketAddr> {
    resolve_endpoint_addrs_mode(endpoint, false)
}

/// Race every resolved address inside one shared connect deadline (happy
/// eyeballs): the first success wins, so a blackholed first address (typically
/// the IPv4 record, sorted first) cannot starve a working later address the
/// way sequential attempts inside a shared budget could. Attempts are
/// short-lived threads bounded by `timeout`; when this returns early on
/// success or cancellation their sends go to a dropped receiver and are
/// ignored. The single-address path stays on the calling thread.
pub(super) fn connect_first_reachable_with<C>(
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

/// One shared connect budget raced across all resolved addresses for `endpoint`.
pub(super) fn probe_endpoint_with<R, C>(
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
    let reachable = connect_first_reachable_with(addrs, cancel, timeout, connect);
    (reachable, started.elapsed())
}

pub(super) fn relay_check_probe_endpoint(endpoint: &str, cancel: &AtomicBool) -> (bool, Duration) {
    let addrs = resolve_endpoint_addrs_for_check(endpoint);
    let started = Instant::now();
    let reachable = connect_first_reachable_with(
        addrs,
        cancel,
        RELAY_CHECK_CONNECT_TIMEOUT,
        |addr, timeout| std::net::TcpStream::connect_timeout(addr, timeout).is_ok(),
    );
    (reachable, started.elapsed())
}

pub(super) fn relay_check_probe_pool_timed_with<P>(
    endpoints: &[String],
    cancel: &Arc<AtomicBool>,
    probe: P,
) -> std::collections::HashMap<String, u64>
where
    P: Fn(&str, &AtomicBool) -> (bool, Duration) + Send + Sync + Clone + 'static,
{
    const MAX_RELAY_CHECK_CONCURRENCY: usize = 32;
    let total = endpoints.len();
    if total == 0 {
        return std::collections::HashMap::new();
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
                let (reachable, elapsed) = probe(endpoint, &cancel);
                let ms = elapsed.as_millis().min(u64::MAX as u128) as u64;
                let _ = tx.send((endpoint.clone(), reachable, ms));
            }
        });
    }
    drop(tx);
    let deadline = Instant::now() + RELAY_CHECK_POOL_DEADLINE;
    let mut healthy = std::collections::HashMap::new();
    let mut replies = 0;
    while replies < total && Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok((endpoint, true, ms)) => {
                replies += 1;
                healthy.insert(endpoint, ms);
            }
            Ok((_, false, _)) => replies += 1,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    healthy
}

#[cfg(test)]
pub(super) fn relay_check_probe_pool_with<P>(
    endpoints: &[String],
    cancel: &Arc<AtomicBool>,
    probe: P,
) -> Vec<String>
where
    P: Fn(&str, &AtomicBool) -> (bool, Duration) + Send + Sync + Clone + 'static,
{
    let mut healthy: Vec<String> = relay_check_probe_pool_timed_with(endpoints, cancel, probe)
        .into_keys()
        .collect();
    healthy.sort_unstable();
    healthy
}

pub(super) fn relay_check_probe_pool_timed(
    endpoints: &[String],
    cancel: &Arc<AtomicBool>,
) -> std::collections::HashMap<String, u64> {
    relay_check_probe_pool_timed_with(endpoints, cancel, |endpoint, cancel| {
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
        let healthy = relay_check_probe_pool_timed(&endpoints, &Arc::new(AtomicBool::new(false)));
        let mut results: Vec<PublicRelayStatus> = relays
            .into_iter()
            .map(|endpoint| {
                let elapsed_ms = healthy.get(&endpoint).copied();
                PublicRelayStatus {
                    reachable: elapsed_ms.is_some(),
                    elapsed_ms,
                    endpoint,
                    is_esm: false,
                }
            })
            .collect();
        for endpoint in esm_relays {
            let elapsed_ms = healthy.get(&endpoint).copied();
            results.push(PublicRelayStatus {
                reachable: elapsed_ms.is_some(),
                elapsed_ms,
                endpoint,
                is_esm: true,
            });
        }
        let _ = tx.send(results);
    });
    rx
}

pub fn check_custom_croc_relay(endpoint: String) -> mpsc::Receiver<Result<Option<u64>, String>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let result = match crate::croc_relays::validate_custom_relay_endpoint(&endpoint) {
            Ok(normalized) => {
                let (reachable, elapsed) =
                    relay_check_probe_endpoint(&normalized, &AtomicBool::new(false));
                Ok(reachable.then(|| elapsed.as_millis().min(u64::MAX as u128) as u64))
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

pub(super) fn classify_custom_relay_password_probe(lines: &[String], exited: bool, password: &str) -> Result<(), String> {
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
                    line = line.replace(password, "***");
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

pub(super) const RELAY_PASSWORD_VERIFY_MAX_OUTPUT_BYTES: usize = 64 * 1024;

pub(super) fn append_bounded_probe_output(text: &mut String, chunk: &str, max_bytes: usize) {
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
pub(super) fn verify_custom_croc_relay_password_blocking(endpoint: &str, password: &str, binary: &str) -> Result<(), String> {
    verify_custom_croc_relay_password_blocking_with_cancel(
        endpoint,
        password,
        binary,
        &AtomicBool::new(false),
    )
}

pub(super) fn verify_custom_croc_relay_password_blocking_with_cancel(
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

pub(super) fn verify_custom_relay_password_with_dir(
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
    let mut cmd = croc_transfer_command(
        binary,
        CrocCommandConfig {
            code: Some(&code),
            relay: Some(endpoint),
            relay_password: (!password.is_empty()).then_some(password),
            ..Default::default()
        },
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
    super::configure_child_death_signal(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Could not verify the relay password: {error}"))?;
    super::assign_child_to_kill_job(&child);
    let child_pid = child.id();
    super::track_child_pid(child_pid);
    struct TrackedProbePid(u32);
    impl Drop for TrackedProbePid {
        fn drop(&mut self) {
            super::untrack_child_pid(self.0);
        }
    }
    let _tracked_pid = TrackedProbePid(child_pid);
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

pub fn parse_custom_iroh_relay_url(raw: &str) -> Result<String, String> {
    sendme_native::parse_custom_relay_url(raw)
        .map(|url| url.to_string())
        .map_err(|error| error.to_string())
}

pub(crate) fn resolve_sendme_relay_mode(
    local_only: bool,
    custom_relay_url: Option<&str>,
) -> Result<NativeRelayModeOption, String> {
    if local_only {
        return Ok(NativeRelayModeOption::Disabled);
    }
    let Some(raw) = custom_relay_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(NativeRelayModeOption::Default);
    };
    let parsed = sendme_native::parse_custom_relay_url(raw).map_err(|error| error.to_string())?;
    Ok(NativeRelayModeOption::Custom(parsed))
}

pub fn check_public_sendme_relay() -> mpsc::Receiver<Result<(Vec<String>, Option<u64>), String>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let result = shared_tokio_runtime()
            .and_then(|runtime| runtime.block_on(sendme_native::check_public_relay()).map_err(|error| error.to_string()));
        let _ = tx.send(result);
    });
    rx
}

pub fn check_custom_sendme_relay(url: String) -> mpsc::Receiver<Result<(String, Option<u64>), String>> {
    let (tx, rx) = mpsc::channel();
    spawn_worker(move || {
        let result = shared_tokio_runtime()
            .and_then(|runtime| runtime.block_on(sendme_native::check_custom_relay(&url)).map_err(|error| error.to_string()));
        let _ = tx.send(result);
    });
    rx
}

// Transfer probes launch one worker per relay, so the whole capped 64-relay
// pool runs in a single wave. Keep one wave's budget above the slowest probe:
// the 8s DNS fallback plus a 3s connect window. Settings checks retain their
// separate staggered policy above.
pub(super) const CROC_TRANSFER_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const CROC_TRANSFER_POOL_DEADLINE: Duration = Duration::from_millis(11_500);

pub(super) fn tcp_connect_first_reachable_timed(
    endpoint: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> (bool, Duration) {
    probe_endpoint_with(
        endpoint,
        cancel,
        timeout,
        resolve_endpoint_addrs,
        |addr, remaining| std::net::TcpStream::connect_timeout(addr, remaining).is_ok(),
    )
}

pub(super) fn spawn_relay_probes<P>(
    relays: Vec<String>,
    cancel: &Arc<AtomicBool>,
    connect_timeout: Duration,
    probe: P,
) -> (usize, mpsc::Receiver<(String, bool, Duration)>)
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
    (total, rx)
}

pub(super) fn probe_public_croc_relays_with<P>(
    relays: Vec<String>,
    cancel: &Arc<AtomicBool>,
    connect_timeout: Duration,
    pool_deadline: Duration,
    probe: P,
) -> Vec<String>
where
    P: Fn(&str, &AtomicBool, Duration) -> (bool, Duration) + Send + Sync + 'static,
{
    let (total, rx) = spawn_relay_probes(relays, cancel, connect_timeout, probe);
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

pub(super) fn probe_public_croc_relays(cancel: &Arc<AtomicBool>) -> Vec<String> {
    probe_public_croc_relays_with(
        public_croc_relays(),
        cancel,
        CROC_TRANSFER_CONNECT_TIMEOUT,
        CROC_TRANSFER_POOL_DEADLINE,
        tcp_connect_first_reachable_timed,
    )
}

pub(super) fn fastest_public_compat_relay_with<P>(
    candidates: Vec<String>,
    cancel: &Arc<AtomicBool>,
    connect_timeout: Duration,
    pool_deadline: Duration,
    probe: P,
) -> Option<String>
where
    P: Fn(&str, &AtomicBool, Duration) -> (bool, Duration) + Send + Sync + 'static,
{
    if candidates.is_empty() || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (total, rx) = spawn_relay_probes(candidates, cancel, connect_timeout, probe);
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

pub(super) fn fastest_public_compat_relay(cancel: &Arc<AtomicBool>) -> Option<String> {
    fastest_public_compat_relay_with(
        crate::croc_relays::current_pool().compat_intersection_relays().to_vec(),
        cancel,
        CROC_TRANSFER_CONNECT_TIMEOUT,
        CROC_TRANSFER_POOL_DEADLINE,
        tcp_connect_first_reachable_timed,
    )
}

pub(super) fn fastest_browser_croc_code_with_probe(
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

pub(super) fn replacement_croc_code(old: &str, relay: &str) -> Option<String> {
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

