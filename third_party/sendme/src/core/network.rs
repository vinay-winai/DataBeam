//! Platform adapters can notify active endpoints without restarting a transfer,
//! and build DNS resolvers resilient to slow VPN recursive nameservers.
use std::{
    collections::HashMap,
    fmt,
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// Longer than `iroh::dns::DNS_TIMEOUT` so callers control their own deadline while
/// Eager public nameservers and OS resolution race without premature inner truncation.
const PRIMARY_LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);

/// Cap how long we still wait on the OS `getaddrinfo` fallback after `primary`
/// already failed or returned empty so blackholed VPN DNS cannot stall indefinitely.
const SYSTEM_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Bound concurrent un-cancellable OS `getaddrinfo` calls so prolonged DNS stalls
/// cannot exhaust Tokio's blocking pool (filesystem I/O shares it).
const MAX_CONCURRENT_SYSTEM_LOOKUPS: usize = 8;

/// When the OS resolver already resolved the host for another address family (for instance,
/// returning IPv4-only on an IPv4-only VPN), cap how long we still wait on a stalled primary
/// resolver for this family so callers using `join!(v4, v6)` do not stall for the full timeout.
const OTHER_FAMILY_GRACE: Duration = Duration::from_millis(150);

pub(super) fn peer_connection_lost(error: &iroh::endpoint::ConnectionError) -> bool {
    use iroh::endpoint::ConnectionError;
    matches!(
        error,
        ConnectionError::ConnectionClosed(_)
            | ConnectionError::ApplicationClosed(_)
            | ConnectionError::Reset
            | ConnectionError::TimedOut
    )
}

fn changes() -> &'static watch::Sender<u64> {
    static CHANGES: OnceLock<watch::Sender<u64>> = OnceLock::new();
    CHANGES.get_or_init(|| watch::channel(0).0)
}

pub fn notify_network_change() {
    changes().send_modify(|revision| *revision = revision.wrapping_add(1));
}

pub(super) fn watch_endpoint(endpoint: iroh::Endpoint) -> n0_future::task::AbortOnDropHandle<()> {
    let mut changes = changes().subscribe();
    n0_future::task::AbortOnDropHandle::new(tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            endpoint.network_change().await;
        }
    }))
}

pub(super) fn path_topology_key(paths: &iroh::endpoint::PathList<'_>) -> Vec<(String, bool, bool)> {
    paths
        .iter()
        .map(|path| (path.remote_addr().to_string(), path.is_selected(), path.is_relay()))
        .collect()
}

pub(super) fn describe_paths(paths: &iroh::endpoint::PathList<'_>) -> serde_json::Value {
    serde_json::Value::Array(paths.iter().map(|path| serde_json::json!({
        "remote": path.remote_addr().to_string(),
        "selected": path.is_selected(),
        "route": if path.is_relay() { "relay" } else { "direct" },
        "rtt_ms": path.rtt().as_millis(),
    })).collect())
}

type ResolverBoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

trait SystemDnsLookup: fmt::Debug + Send + Sync + 'static {
    fn lookup_addrs(&self, host: String) -> ResolverBoxFuture<std::io::Result<Vec<IpAddr>>>;
}

#[derive(Debug)]
struct OsSystemDnsLookup;

impl SystemDnsLookup for OsSystemDnsLookup {
    fn lookup_addrs(&self, host: String) -> ResolverBoxFuture<std::io::Result<Vec<IpAddr>>> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0)).await?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        })
    }
}

type SystemLookupResult = Result<Vec<IpAddr>, Arc<std::io::Error>>;

#[derive(Clone, Debug)]
struct InflightLookup {
    id: u64,
    net_rev: u64,
    started_at: Instant,
    rx: watch::Receiver<Option<SystemLookupResult>>,
}

type InflightLookupMap = Arc<Mutex<HashMap<String, InflightLookup>>>;

/// Races `iroh::dns::FallbackMode::Eager` (system DNS + public UDP/DoH) against
/// OS `getaddrinfo` (`tokio::net::lookup_host`, e.g. Android `netd`) for A/AAAA lookups.
#[derive(Clone, Debug)]
struct ResilientDnsResolver {
    primary: iroh::dns::DnsResolver,
    system: Arc<dyn SystemDnsLookup>,
    inflight: InflightLookupMap,
    permits: Arc<tokio::sync::Semaphore>,
}

/// Builds an `iroh::dns::DnsResolver` that stays responsive when a VPN's recursive
/// nameserver is congested or slower than `iroh`'s 3-second relay dial DNS timeout.
pub fn build_resilient_dns_resolver() -> iroh::dns::DnsResolver {
    let primary = iroh::dns::DnsResolver::builder()
        .with_system_defaults()
        .with_fallback_mode(iroh::dns::FallbackMode::Eager)
        .build();
    iroh::dns::DnsResolver::custom(ResilientDnsResolver {
        primary,
        system: Arc::new(OsSystemDnsLookup),
        inflight: Arc::default(),
        permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SYSTEM_LOOKUPS)),
    })
}

enum SystemFamilyOutcome<T> {
    Matched(Vec<T>),
    OtherFamilyOnly,
    Empty,
}

async fn race_ip_lookup<T: Copy + Send + 'static>(
    host: String,
    family: &'static str,
    primary: impl Future<Output = Result<Vec<T>, iroh::dns::DnsError>>,
    system: impl Future<Output = std::io::Result<SystemFamilyOutcome<T>>>,
) -> Result<iroh::dns::BoxIter<T>, iroh::dns::DnsError> {
    tokio::pin!(primary);
    tokio::pin!(system);

    enum FirstOutcome<T> {
        PrimaryOk(Vec<T>),
        PrimaryErr(iroh::dns::DnsError),
        System(std::io::Result<SystemFamilyOutcome<T>>),
    }

    let first = tokio::select! {
        res = &mut primary => match res {
            Ok(addrs) => FirstOutcome::PrimaryOk(addrs),
            Err(err) => FirstOutcome::PrimaryErr(err),
        },
        res = &mut system => FirstOutcome::System(res),
    };

    let addrs = match first {
        FirstOutcome::PrimaryOk(addrs) if !addrs.is_empty() => addrs,
        FirstOutcome::PrimaryOk(empty) => {
            match tokio::time::timeout(SYSTEM_LOOKUP_TIMEOUT, system).await {
                Ok(Ok(SystemFamilyOutcome::Matched(addrs))) if !addrs.is_empty() => addrs,
                _ => empty,
            }
        }
        FirstOutcome::PrimaryErr(err) => {
            match tokio::time::timeout(SYSTEM_LOOKUP_TIMEOUT, system).await {
                Ok(Ok(SystemFamilyOutcome::Matched(addrs))) if !addrs.is_empty() => {
                    tracing::debug!(
                        %host,
                        family,
                        error = %err,
                        "Recovered DNS resolution via OS resolver after iroh DNS failure"
                    );
                    addrs
                }
                _ => return Err(err),
            }
        }
        FirstOutcome::System(Ok(SystemFamilyOutcome::Matched(addrs))) => addrs,
        FirstOutcome::System(Ok(SystemFamilyOutcome::OtherFamilyOnly)) => {
            match tokio::time::timeout(OTHER_FAMILY_GRACE, primary).await {
                Ok(Ok(addrs)) => addrs,
                // OS already resolved this host for the other family; avoid stalling
                // callers on a slow primary resolver that may have no A/AAAA records here.
                Ok(Err(_)) | Err(_) => Vec::new(),
            }
        }
        FirstOutcome::System(Ok(SystemFamilyOutcome::Empty) | Err(_)) => primary.await?,
    };

    Ok(Box::new(addrs.into_iter()))
}

impl ResilientDnsResolver {
    async fn lookup_system_shared(
        system: Arc<dyn SystemDnsLookup>,
        inflight: InflightLookupMap,
        permits: Arc<tokio::sync::Semaphore>,
        host: String,
    ) -> SystemLookupResult {
        static LOOKUP_SEQ: AtomicU64 = AtomicU64::new(1);
        struct InflightGuard {
            inflight: InflightLookupMap,
            host: String,
            id: u64,
        }
        impl Drop for InflightGuard {
            fn drop(&mut self) {
                let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if map.get(&self.host).is_some_and(|entry| entry.id == self.id) {
                    map.remove(&self.host);
                }
            }
        }
        let net_rev = *changes().borrow();
        let mut rx = {
            let mut map = inflight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = map.get(&host).filter(|entry| {
                entry.net_rev == net_rev && entry.started_at.elapsed() < SYSTEM_LOOKUP_TIMEOUT
            }) {
                existing.rx.clone()
            } else if let Ok(permit) = permits.try_acquire_owned() {
                let id = LOOKUP_SEQ.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                map.insert(
                    host.clone(),
                    InflightLookup {
                        id,
                        net_rev,
                        started_at: Instant::now(),
                        rx: rx.clone(),
                    },
                );
                let inflight_done = inflight.clone();
                let host_done = host.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _guard = InflightGuard {
                        inflight: inflight_done,
                        host: host_done.clone(),
                        id,
                    };
                    let res = system.lookup_addrs(host_done).await.map_err(Arc::new);
                    let _ = tx.send(Some(res));
                });
                rx
            } else if let Some(existing) = map.get(&host).filter(|entry| entry.net_rev == net_rev) {
                // All OS resolver slots are busy; reuse only a same-revision
                // pending lookup instead of spawning unbounded blocking threads.
                existing.rx.clone()
            } else {
                return Err(Arc::new(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "OS DNS lookup concurrency limit reached",
                )));
            }
        };
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res;
            }
            if rx.changed().await.is_err() {
                return Err(Arc::new(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "shared DNS lookup cancelled",
                )));
            }
        }
    }

    fn lookup_family<T: Copy + Send + 'static, F, Fut>(
        &self,
        host: String,
        family: &'static str,
        primary_fn: F,
        extract: fn(IpAddr) -> Option<T>,
    ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<T>, iroh::dns::DnsError>>
    where
        F: FnOnce(iroh::dns::DnsResolver, String) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Vec<T>, iroh::dns::DnsError>> + Send + 'static,
    {
        let primary = self.primary.clone();
        let system = self.system.clone();
        let inflight = self.inflight.clone();
        let permits = self.permits.clone();
        Box::pin(async move {
            let primary_fut = primary_fn(primary, host.clone());
            let system_host = host.clone();
            let system_fut = async move {
                let all_addrs = Self::lookup_system_shared(system, inflight, permits, system_host)
                    .await
                    .map_err(|e| std::io::Error::new(e.kind(), e.to_string()))?;
                if all_addrs.is_empty() {
                    return Ok(SystemFamilyOutcome::Empty);
                }
                let matched: Vec<T> = all_addrs.into_iter().filter_map(extract).collect();
                if matched.is_empty() {
                    Ok(SystemFamilyOutcome::OtherFamilyOnly)
                } else {
                    Ok(SystemFamilyOutcome::Matched(matched))
                }
            };
            race_ip_lookup(host, family, primary_fut, system_fut).await
        })
    }
}

impl iroh::dns::Resolver for ResilientDnsResolver {
    fn lookup_ipv4(
        &self,
        host: String,
    ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<Ipv4Addr>, iroh::dns::DnsError>> {
        self.lookup_family(
            host,
            "ipv4",
            |primary, host| async move {
                let iter = primary.lookup_ipv4(host, PRIMARY_LOOKUP_TIMEOUT).await?;
                Ok(iter
                    .filter_map(|ip| match ip {
                        IpAddr::V4(v4) => Some(v4),
                        IpAddr::V6(_) => None,
                    })
                    .collect())
            },
            |ip| match ip {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            },
        )
    }

    fn lookup_ipv6(
        &self,
        host: String,
    ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<Ipv6Addr>, iroh::dns::DnsError>> {
        self.lookup_family(
            host,
            "ipv6",
            |primary, host| async move {
                let iter = primary.lookup_ipv6(host, PRIMARY_LOOKUP_TIMEOUT).await?;
                Ok(iter
                    .filter_map(|ip| match ip {
                        IpAddr::V6(v6) => Some(v6),
                        IpAddr::V4(_) => None,
                    })
                    .collect())
            },
            |ip| match ip {
                IpAddr::V6(v6) => Some(v6),
                IpAddr::V4(_) => None,
            },
        )
    }

    fn lookup_txt(
        &self,
        host: String,
    ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<iroh::dns::TxtRecordData>, iroh::dns::DnsError>>
    {
        let primary = self.primary.clone();
        Box::pin(async move {
            let records = primary.lookup_txt(host, PRIMARY_LOOKUP_TIMEOUT).await?;
            Ok(Box::new(records.collect::<Vec<_>>().into_iter()) as iroh::dns::BoxIter<_>)
        })
    }

    fn clear_cache(&self) {
        self.primary.clear_cache();
    }

    fn reset(&self) -> Box<dyn iroh::dns::Resolver> {
        self.primary.reset();
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use n0_future::StreamExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::Instant;

    #[derive(Debug)]
    struct StubPrimary {
        v4_delay: Duration,
        v4_addrs: Vec<Ipv4Addr>,
        v4_fail: bool,
        v6_delay: Duration,
        v6_addrs: Vec<Ipv6Addr>,
        txt_values: Vec<String>,
        clears: Arc<AtomicUsize>,
        resets: Arc<AtomicUsize>,
    }

    impl Default for StubPrimary {
        fn default() -> Self {
            Self {
                v4_delay: Duration::ZERO,
                v4_addrs: Vec::new(),
                v4_fail: false,
                v6_delay: Duration::ZERO,
                v6_addrs: Vec::new(),
                txt_values: Vec::new(),
                clears: Arc::new(AtomicUsize::new(0)),
                resets: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl iroh::dns::Resolver for StubPrimary {
        fn lookup_ipv4(
            &self,
            _host: String,
        ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<Ipv4Addr>, iroh::dns::DnsError>> {
            let delay = self.v4_delay;
            let addrs = self.v4_addrs.clone();
            let fail = self.v4_fail;
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if fail {
                    return Err(iroh::dns::DnsResolver::builder()
                        .disable_fallback()
                        .build()
                        .lookup_ipv4("invalid.example.", Duration::from_millis(1))
                        .await
                        .err()
                        .expect("empty resolver must fail"));
                }
                Ok(Box::new(addrs.into_iter()) as iroh::dns::BoxIter<_>)
            })
        }

        fn lookup_ipv6(
            &self,
            _host: String,
        ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<Ipv6Addr>, iroh::dns::DnsError>> {
            let delay = self.v6_delay;
            let addrs = self.v6_addrs.clone();
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                Ok(Box::new(addrs.into_iter()) as iroh::dns::BoxIter<_>)
            })
        }

        fn lookup_txt(
            &self,
            _host: String,
        ) -> ResolverBoxFuture<Result<iroh::dns::BoxIter<iroh::dns::TxtRecordData>, iroh::dns::DnsError>>
        {
            let values = self.txt_values.clone();
            Box::pin(async move {
                Ok(Box::new(vec![iroh::dns::TxtRecordData::from(values)].into_iter())
                    as iroh::dns::BoxIter<_>)
            })
        }

        fn clear_cache(&self) {
            self.clears.fetch_add(1, Ordering::SeqCst);
        }

        fn reset(&self) -> Box<dyn iroh::dns::Resolver> {
            self.resets.fetch_add(1, Ordering::SeqCst);
            Box::new(Self {
                v4_delay: self.v4_delay,
                v4_addrs: self.v4_addrs.clone(),
                v4_fail: self.v4_fail,
                v6_delay: self.v6_delay,
                v6_addrs: self.v6_addrs.clone(),
                txt_values: self.txt_values.clone(),
                clears: self.clears.clone(),
                resets: self.resets.clone(),
            })
        }
    }

    #[derive(Debug)]
    struct StubSystem {
        delay: Duration,
        result: Result<Vec<IpAddr>, std::io::ErrorKind>,
    }

    impl SystemDnsLookup for StubSystem {
        fn lookup_addrs(&self, _host: String) -> ResolverBoxFuture<std::io::Result<Vec<IpAddr>>> {
            let delay = self.delay;
            let result = self.result.clone();
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                result.map_err(|kind| std::io::Error::new(kind, "stub system dns error"))
            })
        }
    }

    fn custom_resilient(primary: StubPrimary, system: StubSystem) -> iroh::dns::DnsResolver {
        iroh::dns::DnsResolver::custom(ResilientDnsResolver {
            primary: iroh::dns::DnsResolver::custom(primary),
            system: Arc::new(system),
            inflight: Arc::default(),
            permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SYSTEM_LOOKUPS)),
        })
    }

    #[tokio::test]
    async fn resilient_dns_recovers_via_system_when_primary_stalls() {
        let resolver = custom_resilient(
            StubPrimary {
                v4_delay: Duration::from_secs(10),
                v6_delay: Duration::from_secs(10),
                ..Default::default()
            },
            StubSystem {
                delay: Duration::from_millis(10),
                result: Ok(vec![IpAddr::V4(Ipv4Addr::new(5, 223, 65, 62))]),
            },
        );
        let url: iroh::RelayUrl = "https://aps1-1.relay.n0.iroh.link./".parse().unwrap();
        let started = Instant::now();
        let resolved: Vec<_> = resolver
            .resolve_host_all(&url, Duration::from_secs(3))
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(resolved, vec![IpAddr::V4(Ipv4Addr::new(5, 223, 65, 62))]);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn resilient_dns_waits_for_primary_when_system_lacks_family() {
        let resolver = custom_resilient(
            StubPrimary {
                v6_delay: Duration::from_millis(40),
                v6_addrs: vec!["2a01:4ff:2f0:29c1::1".parse().unwrap()],
                ..Default::default()
            },
            StubSystem {
                delay: Duration::ZERO,
                result: Ok(vec![IpAddr::V4(Ipv4Addr::new(5, 223, 65, 62))]),
            },
        );
        let resolved: Vec<_> = resolver
            .lookup_ipv6("aps1-1.relay.n0.iroh.link.", Duration::from_secs(2))
            .await
            .unwrap()
            .collect();
        assert_eq!(resolved, vec![IpAddr::V6("2a01:4ff:2f0:29c1::1".parse().unwrap())]);
    }

    #[tokio::test]
    async fn resilient_dns_returns_primary_error_when_both_fail() {
        let resolver = custom_resilient(
            StubPrimary {
                v4_fail: true,
                ..Default::default()
            },
            StubSystem {
                delay: Duration::ZERO,
                result: Err(std::io::ErrorKind::TimedOut),
            },
        );
        let err = resolver
            .lookup_ipv4("aps1-1.relay.n0.iroh.link.", Duration::from_secs(2))
            .await
            .err()
            .expect("lookup should fail when both resolvers fail");
        assert!(!err.to_string().is_empty());
    }

    #[tokio::test]
    async fn resilient_dns_propagates_clear_cache_reset_and_txt() {
        let clears = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        let resolver = custom_resilient(
            StubPrimary {
                txt_values: vec!["node=ok".to_string()],
                clears: clears.clone(),
                resets: resets.clone(),
                ..Default::default()
            },
            StubSystem {
                delay: Duration::ZERO,
                result: Err(std::io::ErrorKind::NotFound),
            },
        );
        let txt: Vec<_> = resolver
            .lookup_txt("_iroh.example.invalid.", Duration::from_secs(2))
            .await
            .unwrap()
            .map(|item| item.to_string())
            .collect();
        assert_eq!(txt, vec!["node=ok"]);
        resolver.clear_cache();
        resolver.reset();
        assert_eq!(clears.load(Ordering::SeqCst), 1);
        assert_eq!(resets.load(Ordering::SeqCst), 1);
    }
}
