# Upstream `schollz/croc` PR Tracker

Tracks general Croc bug fixes submitted upstream from DataBeam's `11.7.5-databeam` patch stack (`patches/croc-v11.6.8-*.patch`, `patches/croc-v11.7.5-local-relay-pass.patch`) and decisions on remaining candidates. Wait until `schollz/croc` cuts its next tagged release (past `v11.7.5`) before rebasing `patches/`, rebuilding Desktop + Android `libcroc.so`, and updating the OCI relays (ESM + personal) so everything is done in one pass.

## Batch 1 — Merged Upstream (2026-12-26)

All 4 PRs are merged on upstream `schollz/croc` `main` (drop these hunks from `patches/` on the next tagged release bump; `#1556` changes server-side behavior, so update OCI relays too):

- **#1556** — `fix(tcp): half-close write and drain pipelined room on bad password` — **Merged** `2026-12-26T05:27:58Z` (`e1b9762`)
  - https://github.com/schollz/croc/pull/1556
- **#1557** — `fix(comm): preserve caller write deadline in readWithDeadlineInto` — **Merged** `2026-12-26T05:26:38Z` (`c5d063e`)
  - https://github.com/schollz/croc/pull/1557
- **#1558** — `fix(comm,tcp): avoid consuming partial frame headers on early room read timeout` — **Merged** `2026-12-26T05:27:54Z` (`11ada3f`)
  - https://github.com/schollz/croc/pull/1558
- **#1559** — `fix(utils): treat Windows ERROR_INVALID_NAME as non-existent in Exists` — **Merged** `2026-12-26T05:26:24Z` (`473c929`)
  - https://github.com/schollz/croc/pull/1559

*Also on upstream `main` to check during rebase:* `#1563` (relay timeouts & handshake shutdowns), `#1562` (connection deadline tests), `#1552` (`--overwrite` with `--zip`), `#1550` (remembered custom relay vs default relay), `#1561`/`#1565` (wildcard send handling), and the `U+202F` Unicode space filename fix (macOS screenshots).

## Batch 2 — Review Round Completed (2026-12-27)

- **#1566** — `fix(tailcat): avoid panic when netmon InterfaceState is nil` — **Closed** `2026-12-26T11:41:42Z`
  - https://github.com/schollz/croc/pull/1566
  - Came from an older `tailscale.com v1.104.x` pin where `netmon.NewStatic()` left `ifState` nil on netlink denial. Both upstream `v1.106.8` and DataBeam's current `v11.7.5` (`v1.106.7`) already initialize `ifState: &State{}` and never replace it with `nil`. Drop this dead guard from `croc-v11.6.8-android-tailcat.patch` on the next bump.
- **#1567** — `fix(croc): return immediately when ready sender route fails` — **Merged** `2026-12-26T17:02:33Z` (`9770bf2`)
  - https://github.com/schollz/croc/pull/1567
  - Extracted shared `runReadySenderRoute() senderRouteResult` helper called in both `transferOverLocalRelay` and `Send` (`3fca9c8`).
- **#1568** — `fix(tailcat): wait for server DERP readiness and retry meow ping` — **Merged** `2026-12-27T15:59:54Z` (`dde28e3`)
  - https://github.com/schollz/croc/pull/1568
  - Updated `TestClientPingRetriesUntilPeerReady` (`b093f1e`), guarded `Server.DrainTCP` and `Client.DialTCP` under `lb.mu` (`2956ee5`), and added `Client.closed` under `c.startMu` so `Client.ensureStarted()` returns `net.ErrClosed` after `Client.Close()` (`18b1461`, covered by `TestClientDialAfterCanceledDiscoveryAndClose`, `UPSTREAM.md` hash `2d457fb8…`).
- **#1569** — `fix(tailcat): add Android netmon interface fallback when netlink fails` — **Merged** `2026-12-26T17:02:43Z` (`ad48e81`)
  - https://github.com/schollz/croc/pull/1569
  - Reuses `tailscale.com/feature/androidbin`'s `netmon.HookInterfacesFallback` explicitly under `RegisterInterfaceGetter` (`c7028c9`).

## Audited & Not Worth PRing Upstream (Audited vs `main` `3c14e8c` & `tailscale.com@v1.106.8`)

1. **`receiveControlFrameWithTimeouts` (`src/croc/croc.go`) — Skip upstream; bound it in DataBeam**
   - Upstream follows strict absolute deadlines everywhere (`TestReceiveWithDeadlineRemainsAbsoluteAcrossMessages`, `receiveControlFrameWithBudget`, and `3 s` `context.WithTimeout` in `connectReceiverPublicRelayControl`), never resetting on `[]byte{1}` keepalives.
   - *DataBeam action on next bump:* Fix our unbounded keepalive refresh (either adopt upstream's absolute-deadline pattern or add a hard outer cap via `ctx`) so a stalled/malicious peer or relay cannot hang local-probe reads indefinitely.
2. **`isPostAuthReset` client retry (`src/tcp/tcp.go`) — Skip upstream; keep temporarily in DataBeam**
   - `#1556` already fixed the server side upstream. Client-side non-pipelined retry only helps against older unpatched relays while adding a second dial/handshake on real post-auth `EOF`/`RST`.
   - *DataBeam action on next bump:* Keep only while unpatched third-party/self-hosted relays matter, and tighten the broad `"eof"` substring match. Once relays upgrade past `#1556`, drop it.
3. **`clampTailcatConnMTU` + `configureTailcatNetstack` (`internal/tailcat/tailcat.go`) — Do not PR upstream**
   - `tcpip.TCPRecovery(0)` (RACK disabled) is already Tailscale `v1.106.7+`'s default (`wgengine/netstack/netstack.go:415`) — drop the redundant line in DataBeam on the next bump.
   - Tailscale intentionally switched congestion control from `"reno"` to `"cubic"` (`gvisor#11632` fixed + RFC 9438 clamping); forcing `"reno"` globally would face pushback. Re-benchmark `"cubic"` vs `"reno"` on cellular hotspots before keeping `"reno"` long-term.
   - `gonet.TCPConn.ep` is unexported with no public MTU API, so `clampTailcatConnMTU` requires `reflect` + `unsafe.Pointer` into gVisor internals (fragile across gVisor bumps).

## Merged Upstream (2026-12-27) — Local Data-Port Probe & External Tailcat Fix

- **#1573** — `[Bug]: Local relay candidates aren't checked for reachable data ports before committing` — **Closed** `2026-12-27T21:45:15Z` (fixed by `#1578`)
  - https://github.com/schollz/croc/issues/1573
  - *Correction vs earlier notes:* On `origin/main` (`ad48e81`), closing a real-room attempt before `handshakeRequest` exits `transferOverLocalRelay` (losing the local route for that send, or aborting the send only under `--local`). Both sides fail regardless of `--local` when `9009` succeeds, `handshakeRequest` is sent, and a data port (`9010+`) is blocked.
- **#1578** — `fix(croc): verify local relay data ports before joining room` — **Merged** `2026-12-27T21:45:14Z` (`c59d797`, `Fixes #1573`)
  - https://github.com/schollz/croc/pull/1578
  - Adds `HandshakeTCPServerBeforeRoom` (`src/tcp/tcp.go`, keeping the pipelined path unchanged), `connectLocalRelayControlContext` and `probeRelayDataPorts` (`src/croc/relay_dial.go`; up to 8 ports, `1 s` dial, `1.5 s` data-port probe, `3 s` shared budget, `50 ms` stagger, probing private/loopback/link-local candidates only and calling `join(room)` on the winning socket only), wires `connectReceiverRelayControl` and `src/croc/croc.go`, and adds 9 tests (`src/tcp/before_room_test.go`, `src/croc/local_relay_probe_test.go`).
- **#1580** *(external, `Dking08`)* — `fix(tailcat): force home DERP and retry initial meow handshake` — **Merged** `2026-12-27T21:43:52Z` (`bdf36bd`, rebased `6593dc79`)
  - https://github.com/schollz/croc/pull/1580
  - PR body is stale from before rebase (old description overlapped with merged `#1568` and `#1569`). Actual diff is just `mc.ForceSetNearestDERP(derpRegion)` right after `mc.SetNetworkUp(true)` in `locoBackend.Start()` (`internal/tailcat/tailcat.go`, `+1 -0`) plus the `UPSTREAM.md` hash update. Verified against `tailscale.com@v1.106.8`: starts DERP TCP/TLS immediately instead of waiting on STUN/`netcheck`, keeps `ReSTUN`/direct P2P working, and is idempotent/race-safe. Not currently in DataBeam's patches — will be picked up automatically on the next bump.

## Post-`v11.7.5` Commits Seen on Upstream `main` (Re-checked vs `ba5bb7c`, 51 commits ahead)

- **#1579** (`297f450`, `Dking08`) — `fix(croc): give first relay candidate a 6s authentication budget` (preserved in `#1581` as `firstRelayCandidateTimeout = localProbeReadTimeout + time.Second` = `5s + 1s = 6s`; fallbacks remain `3s`).
- **#1581** (`e9fd1f8` / `fae3995`, `schollz`) — `refactor(croc): bound relay selection and consolidate data port handling` (caps concurrent local relay probes at `8`, serializes room admission, changes `setRelayPorts` to return `error`, restricts probes to local unicast, splits failure debug logs; refactors `src/croc/relay_dial.go` around `relayRace` / `connectLocalRelayControlContext`). Commit explicitly notes: *"Physical Android and VPN testing remains outstanding."*
- Other fixes/changes seen on `main` past `v11.7.5`: `#1544` (`--rename` leading dot), `#1548` / `2008063` / `#1552` / `#1583` / `3ccca46` / `#1592` (`c20f130`) (`--zip` fixes), `#1550` (`3bf4fa0`, remembered custom relay), `#1570` (`1c44a8e`, `CROC_SECRET` + remembered code on receive), `#1593` (`30555cc`, `--relay6` in receive command), `#1561` / `3c14e8c` (wildcard sends), `#1551` / `b91f9a5` (`--stdout` error reporting & cleanup), `#1574` (`316ff41`, receiver refusal), `#1591` (`99d8c9b`, sender refusal exit code), `#1576` (`ad57826`, zero-chunk overwrite loop), `#1571` (`30b5c32`, nested `.gitignore`), `c555701` / `69261fc` (symlinked cwd), `#1582` (`57f5cd2`, filename validation), `#1585` / `2569b52` (read-only resume/overwrite), `#1589` (`50be992`, empty-folder `--overwrite`/`--rename`), `28d0c95` (lower memory), `b2911fd` (deps), `c0fb205` (retry counting, Tailcat cleanup, unified file filtering), `55f6fd7` (atomic relay health PID files), `615b291` (publish message), `#1554` (Windows CI fail-fast).

## Batch 3 — New Candidates to Upstream (2026-12-30, from `croc-v11.7.5-local-relay-pass.patch`)

General fixes added after `2026-12-28` that are not DataBeam-specific. All verified unfixed on upstream `schollz/croc` `main` (`ba5bb7c`).

1. **PR-ready (easiest) — Strip Windows IPv4 interface zones in `displayIP` (`src/croc/terminal_display.go`, `src/croc/terminal_display_test.go`, `78f4389`)**
   - **Problem:** Windows can attach an interface zone (e.g., `169.254.83.107%Tailscale:55822`) to IPv4 link-local endpoints. `netip.ParseAddrPort` / `ParseAddr` reject IPv4 zones, so Croc prints `unknown` for direct peer addresses.
   - **Upstream patch shape:** Strip `%zone` for IPv4 endpoints before `ParseAddrPort` / `ParseAddr` (~16 lines) + 2 test cases in `terminal_display_test.go`. Zero overlap with `#1581`.
   - **Server impact:** Client-only.

2. **PR-ready — Relay control handshake deadline (`src/croc/relay_dial.go`, `2cac66b`)**
   - **Problem:** After TCP connect succeeds, `tcp.HandshakeTCPServerCapability` (`authenticateTCPServer`) has no client-side deadline. Receiver's `RelayCandidates` loop already carries `#1579`/`#1581`'s `6 s` / `3 s` deadlines (`connectReceiverPublicRelayControl`), but Sender (and single-relay receive with no `RelayCandidates`) passes `c.stop.ctx` (no deadline) and hangs indefinitely if WAN blackholes (no RST/FIN) during the PAKE relay handshake.
   - **Upstream patch shape:** Rebase onto `#1581`'s `connectRelayControlContext` (`race.run` + `route.connection`). Wrap `tcp.HandshakeTCPServerCapability` in `context.WithTimeout(ctx, relayControlHandshakeTimeout)` (`12 s`) **only when `!hasDeadline`** (leaves `#1579`/`#1581`'s `6 s`/`3 s` budgets completely untouched), returning `fmt.Errorf("relay handshake failed: i/o timeout: %w", handshakeErr)` on `context.DeadlineExceeded`. Include `TestRelayControlTimesOutPendingHandshake` (`src/croc/relay_dial_test.go`).
   - **Server impact:** Client-only.

3. **PR-ready — `--local` peer discovery budget, early return on Croc reply, and 1x retry (`src/croc/croc.go`, `src/croc/relay_dial.go`, `e08bb61`)**
   - **Problem:** `discoverReceivePeers` uses `200 ms`/`500 ms` even with `--local`, and non-Croc multicast traffic on `239.255.255.250:9999` (e.g., SSDP from routers/TVs) can end discovery before the Croc peer replies. On flaky Wi-Fi/hotspot links, a single local probe wave also misses healthy local relays.
   - **Upstream patch shape:** Keep non-`--local` at `200 ms`/`500 ms`; give `--local` `3 s` timeLimit / `3.5 s` timeout and return early only when `len(discoveredRelayAddresses(discoveries)) > 0`. Include `TestDiscoverReceivePeersOnlyLocalIgnoresNonCrocAndReturnsEarly`. Optionally send the `OnlyLocal` 1x retry (`250 ms` backoff) in a separate small hunk after checking `#1578`/`#1581`'s refactored `relay_dial.go`.
   - **Server impact:** Client-only.

4. **Needs design check (issue/PR) — Android 11+ `netlinkrib` local discovery fallback (`src/croc/databeam_android_discovery.go`, `1e99bc5`)**
   - **Problem:** SELinux blocks Go's `net.Interfaces()` (`netlinkrib`) for regular Android 11+ apps (`u0_a*`), breaking `peerdiscovery.Discover` / `--local` LAN discovery (while `adb shell` succeeds).
   - **Upstream patch shape:** Do **not** PR the `DATABEAM_ANDROID_LOCAL_IFACES` env var name. Check whether `tailscale.com/feature/androidbin` (already wired via merged `#1569`) or an optional interface-provider callback in `schollz/peerdiscovery`/`schollz/croc` can supply Android IPv4 multicast interfaces cleanly without env-var plumbing, and note IPv6 (`s.IPVersion == peerdiscovery.IPv6`) still needs a `netlinkrib`-free path if supported on Android 11+. Keep the non-`croc`/non-`ok` SSDP payload filter so `Limit=1` doesn't exit early on router/TV noise.
   - **Server impact:** Client-only (Android).

5. **Optional (open issue first) — Separate local relay password from remote custom relay `--pass` (`src/croc/local_relay.go`, `src/croc/croc.go`, `d959e93`, `230b1c1`)**
   - **Problem:** When a sender runs with a custom remote relay password (`--pass`), the embedded local relay reuses that same secret across control, data channels, and reconnects, requiring receivers on LAN/direct Wi-Fi to share the remote relay secret (or risking leaking it).
   - **Upstream patch shape:** Do **not** PR `DATABEAM_CROC_LOCAL_RELAY_PASS` directly. Only propose upstream if framed as an upstream-friendly feature/security improvement (e.g., flag or optional ephemeral local relay secret exchanged separately). Otherwise keep DataBeam-only.

*Separate repo (not `schollz/croc`):* `patches/iroh-blobs-v0.105.0-*.patch` belong to `n0-computer/iroh-blobs` and are Android/integration-specific.

## Next Engine Bump Checklist (After Next Tagged `schollz/croc` Release)

- **Runtime risks to verify (low; no app breakage expected — `v1.5.0` stays pinned to `v11.7.5`):**
  - **`#1581` (`fae3995`) local-relay probe changes:** Restricts probes to local unicast, caps concurrency at `8`, and changes `setRelayPorts` to return an error. Because `schollz` explicitly noted physical Android + VPN testing is still outstanding, re-run `lan_direct_smoke`, `pairing_lan_e2e`, and `croc_matrix_e2e` on real Android + VPN/Tailscale.
  - **`#1579` / `#1581` (`6 s` primary candidate budget):** Receiver candidate #0 now waits up to `6 s` instead of `3 s` before falling back (slower failover when candidate #0 is unreachable, e.g., `croc1.neveda.com.br` on a manual code); confirm `croc_matrix_e2e` and our `7 s` no-join message stay comfortable.
  - **`#1556` (server-side change):** Update OCI relays (ESM + personal) during the bump.
  - **Low-risk checks (unlikely to affect DataBeam):** `#1550`/`#1570` change *remembered* relay/code CLI state (DataBeam always passes explicit `--relay` + `CROC_SECRET`); `#1574`/`#1591` change refusal error/exit handling (DataBeam passes `--yes` and checks SAS refusals explicitly — quick check that error strings still match); `#1593` only adds `--relay6` to printed receive commands; `#1580` (`ForceSetNearestDERP`) speeds up Tailcat startup.
- **Expected patch rebase conflicts (manual cleanup — mostly dropping merged/superseded hunks):**
  - **Heavy:** `src/croc/relay_dial.go` (drop `croc-v11.6.8-android-local-route.patch`'s disposable-room probe + `51b32d8`, rebase `2cac66b` onto `relayRace`), `src/croc/croc.go`, `src/tcp/tcp.go`, `src/comm/comm.go`, `internal/tailcat/tailcat.go` + `netmon_*.go` (drop `#1568`/`#1569` + dead `#1566`).
  - **Light/moderate:** `src/cli/cli.go`, `src/croc/staged_transport.go`, `src/croc/bundle.go`, `src/utils/utils.go`.
- **Re-analyze ALL commits on `schollz/croc` between `v11.7.5` and the new release tag before rebasing and purging `patches/`.** Review every new commit, PR, and refactor against our patch stack (not just the PRs listed above) so any upstream fix that supersedes a DataBeam workaround is dropped and `patches/` is trimmed to the minimum.
- Drop merged `#1556`–`#1559`, `#1567`, `#1568`, `#1569`, `croc-v11.6.8-android-local-route.patch`'s disposable-room probe (replaced by merged `#1578`), `51b32d8`, dead `pickregion.go` nil guard (`#1566`), and redundant `tcpip.TCPRecovery(0)`.
- Confirm `#1580` (`ForceSetNearestDERP(derpRegion)`), `#1579`/`#1581`, and the `U+202F` filename fix are included in the tagged release.
- Bound `receiveControlFrameWithTimeouts` (or adopt upstream's absolute deadline) and tighten `isPostAuthReset`'s `"eof"` match.
- Check whether any Batch 3 items (`78f4389`, `2cac66b`, `e08bb61`, `1e99bc5`, `d959e93`/`230b1c1`) merged upstream or were superseded by later commits; drop merged hunks and keep unmerged ones (plus DataBeam env wiring `DATABEAM_CROC_LOCAL_RELAY_PASS`, `DATABEAM_ANDROID_LOCAL_IFACES`) until upstream merges them.
- Rebuild Desktop (`prepare_croc.py --target host`) and Android (`android/scripts/build.py --sdk <path> --croc-only`), and update OCI relays (ESM + personal) for `#1556`'s server-side change.

## DataBeam-Only Patches (Do Not PR Upstream)

- `DATABEAM_CROC_LOCAL_RELAY_PASS` and `DATABEAM_ANDROID_LOCAL_IFACES` env-var wiring in `croc-v11.7.5-local-relay-pass.patch` (upstream equivalents should use native APIs/flags, not DataBeam env names).
- `croc-v11.6.8-android-tailcat.patch` (except merged `#1568`/`#1569` hunks) and the DataBeam-only parts of `croc-v11.6.8-databeam.patch` (relay compatibility, Android/Desktop integration, and UX hooks).

- `DATABEAM_*` telemetry, SAS gate/resume token, and VPN wait env hooks (`databeam_preparation.go`, `databeam_transfer.go`, `sas.go`, `databeam_vpn.go`)
- `croc-v11.6.8-android-sources.patch` & `croc-v11.6.8-android-source-fds.patch` (`databeam-fd:` broker)
- `croc-v11.6.8-databeam-receive.patch`, `croc-v11.6.8-databeam-downloads.patch`, `croc-v11.6.8-databeam-revisions.patch`
- `iroh-blobs-v0.105.0-*.patch` (Sendme / `iroh-blobs`, separate upstream repo)

## Confirmed DataBeam Copy for `schollz/croc` README

Confirmed wording (from Dec 29):

> **DataBeam** (`Windows, macOS, Linux, Android`): Native open-source Rust & Kotlin client combining `croc` and Iroh `sendme` for durable, resumable transfers across changing networks, file-diff partial resume, conflict-safe saves, paired devices, and cross-OS direct Wi-Fi hotspot sharing ([Website & Downloads](https://wisesloth.pages.dev/DataBeam/) · [Releases](https://github.com/vinay-winai/DataBeam/releases/latest)).

Original table row drafted for `#1590`:

```markdown
| [DataBeam](https://github.com/vinay-winai/DataBeam) | **Windows, macOS, Linux, Android** | Native open-source Rust & Kotlin client combining `croc` and Iroh `sendme` for durable, resumable transfers across changing networks, file-diff partial resume, conflict-safe saves, paired devices, and cross-OS direct Wi-Fi hotspot sharing ([Website & Downloads](https://wisesloth.pages.dev/DataBeam/) · [Releases](https://github.com/vinay-winai/DataBeam/releases/latest)). |
```

Notes from `#1590` (closed `2026-12-30` by `schollz`):
- Use a concise **bullet list** under the existing **Android** and **Desktop** sections (matching `CrocApp`) instead of a 3-column table for mobile readability.
- Clarify briefly that `EasySendMe` is the `Basic` default while **`Advanced` → `Croc`** (and QR / `getcroc.com` links) speaks pure `croc`.
- Keep the embedded `croc` engine closely tracking upstream releases (`schollz` removed `croc-app` when it fell 9 releases / ~2 months behind).
