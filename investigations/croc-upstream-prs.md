# Upstream `schollz/croc` PR Tracker

Tracks general Croc bug fixes submitted upstream from DataBeam's `11.7.5-databeam` patch stack (`patches/croc-v11.6.8-*.patch`) and decisions on remaining candidates. Wait until `schollz/croc` cuts its next tagged release (past `v11.7.5`) before rebasing `patches/`, rebuilding Desktop + Android `libcroc.so`, and updating the OCI relays (ESM + personal) so everything is done in one pass.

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

## Post-`v11.7.5` Commits Seen on Upstream `main` (Re-check at Bump)

- **#1579** (`297f450`) — `fix(croc): give first relay candidate a 6s authentication budget` (subsequently tightened in `#1581` to `localProbeReadTimeout + 1s`).
- **#1581** (`e9fd1f8` / `fae3995`) — `refactor(croc): bound relay selection and consolidate data port handling` (caps concurrent local relay probes at 8, serializes room admission, changes `setRelayPorts` to return `error`, restricts probes to local unicast, splits failure debug logs; refactors `src/croc/relay_dial.go`).
- Other fixes/changes seen on `main` past `v11.7.5`: `#1574` (`316ff41`, report receiver refusal clearly), `#1576` (`ad57826`, zero-chunk overwrite loop), `#1571` (`30b5c32`, nested `.gitignore`), `c0fb205` (retry counting, Tailcat cleanup, unified file filtering), `b91f9a5` (sender stalls & stdout cleanup), `55f6fd7` (atomic relay health PID files), `9c058ab` (`#1551`), and `615b291` (script-only `publish message` `.sh` → `.py`).

## Next Engine Bump Checklist (After Next Tagged `schollz/croc` Release)

- **Re-analyze ALL commits on `schollz/croc` between `v11.7.5` and the new release tag before rebasing and purging `patches/`.** Review every new commit, PR, and refactor against our patch stack (not just the PRs listed above) so any upstream fix that supersedes a DataBeam workaround is dropped and `patches/` is trimmed to the minimum.
- Drop merged `#1556`–`#1559`, `#1567`, `#1568`, `#1569`, `croc-v11.6.8-android-local-route.patch`'s disposable-room probe (replaced by merged `#1578`), dead `pickregion.go` nil guard (`#1566`), and redundant `tcpip.TCPRecovery(0)`.
- Confirm `#1580` (`ForceSetNearestDERP(derpRegion)`), `#1579`/`#1581` (checking any `src/croc/relay_dial.go` refactor conflicts), and the `U+202F` filename fix are included in the tagged release.
- Bound `receiveControlFrameWithTimeouts` (or adopt upstream's absolute deadline) and tighten `isPostAuthReset`'s `"eof"` match.
- Rebuild Desktop (`prepare_croc.py --target host`) and Android (`android/scripts/build.py --sdk <path> --croc-only`), and update OCI relays (ESM + personal) for `#1556`'s server-side change.

## DataBeam-Only Patches (Do Not PR Upstream)

- `croc-v11.6.8-android-tailcat.patch` (except merged `#1568`/`#1569` hunks) and the DataBeam-only parts of `croc-v11.6.8-databeam.patch` (relay compatibility, Android/Desktop integration, and UX hooks).

- `DATABEAM_*` telemetry, SAS gate/resume token, and VPN wait env hooks (`databeam_preparation.go`, `databeam_transfer.go`, `sas.go`, `databeam_vpn.go`)
- `croc-v11.6.8-android-sources.patch` & `croc-v11.6.8-android-source-fds.patch` (`databeam-fd:` broker)
- `croc-v11.6.8-databeam-receive.patch`, `croc-v11.6.8-databeam-downloads.patch`, `croc-v11.6.8-databeam-revisions.patch`
- `iroh-blobs-v0.105.0-*.patch` (Sendme / `iroh-blobs`, separate upstream repo)
