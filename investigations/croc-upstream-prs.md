# Upstream `schollz/croc` PR Tracker

Tracks general Croc bug fixes submitted upstream from DataBeam's `11.7.5-databeam` patch stack (`patches/croc-v11.6.8-*.patch`) and the remaining parked PR batches. DataBeam already carries all Batch 1 fixes locally, so no engine rebuild is needed just for PR submission.

## Batch 1 — Merged Upstream (2026-12-26)

All 4 PRs were branched from upstream `schollz/croc` `main` (`2008063`) via fork `vinay-winai/croc` and **all 4 are merged** on upstream `main` (latest tagged release is still `v11.7.5` from `2026-12-21`; drop these hunks from `patches/` when rebasing onto the next upstream release):

- **#1556** — `fix(tcp): half-close write and drain pipelined room on bad password` — **Merged** `2026-12-26T05:27:58Z` (`e1b9762`)
  - https://github.com/schollz/croc/pull/1556
- **#1557** — `fix(comm): preserve caller write deadline in readWithDeadlineInto` — **Merged** `2026-12-26T05:26:38Z` (`c5d063e`)
  - https://github.com/schollz/croc/pull/1557
- **#1558** — `fix(comm,tcp): avoid consuming partial frame headers on early room read timeout` — **Merged** `2026-12-26T05:27:54Z` (`11ada3f`)
  - https://github.com/schollz/croc/pull/1558
  - *Overlap note:* shares `comm_test.go` tail (line ~324) with `#1557` and nearby `tcp.go` lines (~523 vs ~532) with `#1556`.
- **#1559** — `fix(utils): treat Windows ERROR_INVALID_NAME as non-existent in Exists` — **Merged** `2026-12-26T05:26:24Z` (`473c929`)
  - https://github.com/schollz/croc/pull/1559
  - *Test note:* Windows targeted tests (`TestExistsReturnsFalseForReceiveURL`, `TestReceiveLinkProxy`, `TestReceiveBrowserLinkInputs`) passed; unrelated pre-existing Windows test failures in `./src/utils` and `./src/cli` were noted honestly in the PR.

*Upstream follow-ups to check before rebasing / submitting Batch 2:* `#1563` (`fix: distinguish relay timeouts and verify clean handshake shutdowns`), `#1562` (connection deadline test grouping), `#1552` (`--overwrite` with `--zip`), `#1550` (remembered custom relay vs default relay), `#1561`/`#1565` (wildcard send handling).

## Parked Batch 2 (`src/croc` / `src/tcp` Reliability)

Audited clean in `7bf8015`; parked until after UI / direct Wi-Fi work:

1. `receiveControlFrameWithTimeouts` — skip relay keepalives (`[]byte{1}`) during local-probe reads (note in PR that resetting `budget`/`deadline` on keepalives is intentional since caller context bounds total wait).
2. `senderReadyRouteError` — fail sender promptly after ready-route error.
3. `isPostAuthReset` client-side retry (`src/tcp/tcp.go`) — retry once without pipelining on post-auth reset for non-default passwords, preserving the original error if redialing fails.

*Check overlap before PRing:* `patches/croc-v11.6.8-android-local-route.patch` (`12 KB`) — inspect interaction with upstream `receiver_probe.go` (added in `v11.7.x`) before proposing the disposable-room probe.

## Parked Batch 3 (`internal/tailcat/*` — shrinks `android-tailcat.patch`)

Audited in `7bf8015`:

1. `pickregion.go` nil `InterfaceState` guard — clean, standalone PR-ready.
2. `netmon_fallback.go` (`androidInterfacesOrFallback`) — Android interface fallback when netlink is restricted (returns non-nil `[]netmon.Interface{}` offline); clean, PR-ready.
3. `waitForDERP` + `ping` retry (`tailcat.go`) — wait for DERP ready on server start and retry client ping; clean, PR-ready.
4. **Separate / flag before PRing:** `clampTailcatConnMTU` (`tailcat.go`) — uses `reflect` + `unsafe.Pointer` to read unexported `ep` on `*gonet.TCPConn`; keep separate from clean Batch 3 PRs in case upstream rejects `unsafe` access to gVisor internals.

## DataBeam-Only Patches (Do Not PR Upstream)

- `DATABEAM_*` telemetry, SAS gate/resume token, and VPN wait env hooks (`databeam_preparation.go`, `databeam_transfer.go`, `sas.go`, `databeam_vpn.go`)
- `croc-v11.6.8-android-sources.patch` & `croc-v11.6.8-android-source-fds.patch` (`databeam-fd:` broker)
- `croc-v11.6.8-databeam-receive.patch`, `croc-v11.6.8-databeam-downloads.patch`, `croc-v11.6.8-databeam-revisions.patch`
- `iroh-blobs-v0.105.0-*.patch` (Sendme / `iroh-blobs`, separate upstream repo)
