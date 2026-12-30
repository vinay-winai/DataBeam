# Plan: Consolidate Croc & Relay DNS onto `iroh::dns::DnsResolver`

## Current state (duplicated DNS/DoH paths)
DataBeam currently maintains four separate DNS/DoH implementations:
1. **Sendme / Iroh (`third_party/sendme/src/core/network.rs`):** `build_resilient_dns_resolver()` wraps `iroh::dns::DnsResolver` (`FallbackMode::Eager`) raced against OS `getaddrinfo` (`tokio::net::lookup_host`) with a 5 s fallback cap and concurrency bound (`MAX_CONCURRENT_SYSTEM_LOOKUPS = 8`). Already supports `A`, `AAAA`, and `TXT`, and is already compiled into both Desktop and Android (`libdatabeam_android.so`).
2. **Desktop Croc relay pool (`src/croc_relays.rs`):** Custom HTTPS JSON DoH `TXT` queries (`1.1.1.1`, `8.8.8.8`, `dns.google`) for `relays.getcroc.com`.
3. **Android Croc relay pool & hostname resolution (`RelayRecovery.kt`, `RelayDns.kt`):** Custom `HttpURLConnection` JSON DoH `TXT` and `A`/`AAAA` parsing, manual IPv4/IPv6 literal validation, and local-hostname skip (`localhost`, `.local`, `.lan`, `.internal`, `.home.arpa`).
4. **Desktop app updater (`src/app_update.rs`):** `curl --doh-url https://1.1.1.1/dns-query` fallback when system DNS fails during GitHub release checks.

## Can `iroh::dns::DnsResolver` replace custom DNS cleanly?
**Yes for Croc relay `TXT`/`A`/`AAAA` lookups**, **with 3 required caveats** (so not zero-change drop-in):

1. **Keep local/private hostname isolation:** Never send single-label names, `localhost`, `.local`, `.lan`, `.internal`, or `.home.arpa` through `FallbackMode::Eager` public resolvers — use OS-only lookup when `allow_public_fallback == false` so private LAN custom relay names do not leak or fail against public DNS.
2. **Verify TCP-443 DoH behavior on restrictive networks:** Before removing the existing JSON DoH fallback (`1.1.1.1` / `8.8.8.8` / `dns.google`), confirm whether our pinned `iroh::dns` `FallbackMode::Eager` resolver succeeds when UDP port 53 is blocked and only HTTPS TCP 443 is allowed (e.g. restrictive corporate/campus Wi-Fi or hotspot DNS stalls). If it only retries UDP 53, keep a thin DoH fallback or configure `iroh::dns` with HTTPS DoH explicitly.
3. **Leave `src/app_update.rs` `curl --doh-url` alone:** `curl` resolves `api.github.com` / `github.com` itself for release downloads; removing `--doh-url` there adds risk for almost zero code savings.

## Proposed migration steps (when prioritized)
1. **Verify `iroh::dns` `FallbackMode::Eager` transport** in `third_party/` (UDP vs DoH over TCP 443) and add a unit test confirming `TXT` + `A`/`AAAA` resolution works on both Desktop and Android targets.
2. **Expose a small shared resolver API in `third_party/sendme/src/core/network.rs`:**
   - `resolve_txt(name: &str, timeout: Duration) -> anyhow::Result<Vec<String>>`
   - `resolve_ip_addrs(host: &str, allow_public_fallback: bool, timeout: Duration) -> anyhow::Result<Vec<IpAddr>>`
   - Reuse the existing `build_resilient_dns_resolver()` singleton and OS-only path when `!allow_public_fallback`.
3. **Switch Desktop `src/croc_relays.rs`** to `resolve_txt` for `relays.getcroc.com` (and remove the duplicated DoH JSON response parser if unused after step 2's TCP-443 check passes).
4. **Expose one JNI helper in `android/native/src/lib.rs`:** `resolveDns(host, recordType, allowPublicFallback, timeoutMs)`.
   - Replace `RelayRecovery.kt`'s `parseDohTxtResponse` / `DOH_TXT_URLS` HTTP calls with `resolveDns("relays.getcroc.com", "TXT", true, ...)`.
   - Replace `RelayDns.kt`'s `HttpURLConnection` DoH `A`/`AAAA` loop + custom IPv6 regex with `resolveDns(host, "A"/"AAAA", allowDoh, ...)` while preserving `isLikelyLocalHostname` and status callbacks (`"Resolving relay DNS"`).
5. **Test matrix:**
   - Normal Wi-Fi/cellular (`relays.getcroc.com` TXT + hostname custom Croc relay `A`/`AAAA`).
   - Local/LAN hostname (`.local` / single-label) stays OS-only (zero public fallback).
   - Stalled/unreachable local DNS (simulated timeout) resolves via fallback within the existing deadline.
   - CodeRabbit + `sendme`, Desktop, and Android unit/E2E tests.
