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

## Batch 2 — Review Round Completed (2026-12-26)

- **#1566** — `fix(tailcat): avoid panic when netmon InterfaceState is nil` — **Closed** `2026-12-26T11:41:42Z`
  - https://github.com/schollz/croc/pull/1566
  - Came from an older `tailscale.com v1.104.x` pin where `netmon.NewStatic()` left `ifState` nil on netlink denial. Both upstream `v1.106.8` and DataBeam's current `v11.7.5` (`v1.106.7`) already initialize `ifState: &State{}` and never replace it with `nil`. Drop this dead guard from `croc-v11.6.8-android-tailcat.patch` on the next bump.
- **#1567** — `fix(croc): return immediately when ready sender route fails` — **Open** (`3fca9c8`)
  - https://github.com/schollz/croc/pull/1567
  - Extracted shared `runReadySenderRoute() senderRouteResult` helper called in both `transferOverLocalRelay` and `Send`. Reply posted.
  - *CI note:* `windows-2025`, `macos-15`, and `Security race tests` pass; `Go unit tests` hit unrelated flakes (`TestCrocLocal` port flake on `276b7a3`, `TestSASTailcatMultiStreamTransfer` 20s timeout at `"opening transfer channels..."` on `3fca9c8` with `DisableLocal: true`). Waiting on `schollz` to rerun/review.
- **#1568** — `fix(tailcat): wait for server DERP readiness and retry meow ping` — **Open** (`b093f1e`)
  - https://github.com/schollz/croc/pull/1568
  - Test-only update: `TestClientPingRetriesUntilPeerReady` now waits for the server to log rejecting that client's first meow before calling `srv.AddAllowedClient`, and fails if `Ping` succeeds earlier (`tailcat.go` and `UPSTREAM.md` hash unchanged). CI green; reply posted.
- **#1569** — `fix(tailcat): add Android netmon interface fallback when netlink fails` — **Open** (`c7028c9`)
  - https://github.com/schollz/croc/pull/1569
  - Reuses `tailscale.com/feature/androidbin`'s `netmon.HookInterfacesFallback` explicitly under `RegisterInterfaceGetter` (returning an empty slice only when offline or the hook is absent so `netmon.New` still starts; `androiddns` activates only on `android && !cgo`, and `cacerts.go` is excluded on `GOOS=android`). CI green; reply posted.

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

## Optional Future Candidate (After `#1567`–`#1569` Land)

- **`croc-v11.6.8-android-local-route.patch` (LAN data-port probe) — No overlap with `receiver_probe.go`**
  - `receiver_probe.go` only runs the post-admission PAKE local-IP exchange (`requestLocalIPs`).
  - Upstream `relay_dial.go` (`connectReceiverRelayControl`) already races LAN candidates in parallel (`raceRelayTCP`, `50 ms` stagger), **but** never verifies that the advertised data ports from `banner` are reachable before joining the real room.
  - Upstream `croc.go` (`ips = ips[1:]`) still probes candidates sequentially (`500 ms` each) directly into the real room, also without checking data ports.
  - *Tradeoff:* Disposable-room probing (`croc-probe-<nonce>`) prevents aborting the sender's real room on failed dials, at the cost of 1 extra control handshake per private/loopback/link-local candidate (potential rate-limit impact on relays with many NICs).
  - Keep in DataBeam; only pitch upstream later as a small issue or minimal PR aligned with `raceRelayTCP` / `context.AfterFunc` (renamed from `databeam-probe-` to `croc-probe-`).

## Next Engine Bump Checklist (After Next Tagged `schollz/croc` Release)

- Drop merged `#1556`–`#1559`, any merged `#1567`–`#1569`, dead `pickregion.go` nil guard (`#1566`), and redundant `tcpip.TCPRecovery(0)`.
- Switch `netmon_android.go` to reuse `tailscale.com/feature/androidbin` (if `#1569` isn't merged as-is).
- Verify `U+202F` filename fix is included.
- Bound `receiveControlFrameWithTimeouts` (or adopt upstream's absolute deadline), tighten `isPostAuthReset`'s `"eof"` match, and verify `croc-v11.6.8-android-local-route.patch` against `relay_dial.go` / `croc.go`.
- Rebuild Desktop (`prepare_croc.py --target host`) and Android (`android/scripts/build.py --sdk <path> --croc-only`), and update OCI relays (ESM + personal) for `#1556`'s server-side change.

## DataBeam-Only Patches (Do Not PR Upstream)

- `DATABEAM_*` telemetry, SAS gate/resume token, and VPN wait env hooks (`databeam_preparation.go`, `databeam_transfer.go`, `sas.go`, `databeam_vpn.go`)
- `croc-v11.6.8-android-sources.patch` & `croc-v11.6.8-android-source-fds.patch` (`databeam-fd:` broker)
- `croc-v11.6.8-databeam-receive.patch`, `croc-v11.6.8-databeam-downloads.patch`, `croc-v11.6.8-databeam-revisions.patch`
- `iroh-blobs-v0.105.0-*.patch` (Sendme / `iroh-blobs`, separate upstream repo)
