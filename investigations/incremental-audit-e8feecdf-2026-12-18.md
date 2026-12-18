# Incremental Audit — changes past `e8feecdf` (2026-12-18)

Range: `e8feecdf40346c8fc7488d0e1bc89951ee757cca` ("Release v1.1.0: custom
Croc relays, ESM OCI routing, Android update badge, and Dual-VPN docs") ..
HEAD `8dd993e565b3c8532fe4286d09967ff9add79cbb` (`.git/refs/heads/main`),
13 commits per reflog (`.git/logs/HEAD:463-475`):

| # | Commit | Subject |
|---|---|---|
| 1 | `8809a8fa` | ci(android): prefer Google Maven Central mirror and scope rustls repo to avoid 429 |
| 2 | `5495637b` | chore(relays): sync docs/croc-relays.json to revision 5 with croc1.neveda.com.br |
| 3 | `7806bc5d` | ci: skip push CI on docs/** and cache Gradle in release builds |
| 4 | `09174123` | relays: align Desktop/Android DoH merge, add override_public_relays/min_compat, raise cap to 64 |
| 5 | `eab76e30` | fix(ui): keep the share-code card hidden while receiving |
| 6 | `0d19bceb` | fix(relays): run Settings relay checks on their own probe policy |
| 7 | `9643e199` | fix(android): give Settings relay checks their own probe policy |
| 8 | `2eba8861` | Release v1.1.1 |
| 9 | `2ad7c00e` | fix(ui): render the VPN badge only in the header |
| 10 | `818c508a` | fix(android): render the VPN badge only in the header |
| 11 | `f1769e1d` | docs: record live on-device relay checks (Wi-Fi + VPN) and sender relay recovery |
| 12 | `a63d54c4` | fix(android): scale transfer relay pool deadline with probe batches |
| 13 | `8dd993e5` | fix(relays): extend Desktop transfer probe deadline for 64-relay cap (HEAD) |

Method/limits: static audit of the current working tree in the areas these
commits touch, cross-checked against the new tests they added. The shell /
DSH execution path was unavailable in this session (same failure as the
Dec-17/18 audits), so there is no `git diff`, build, or test run; the
changed-file set per commit is inferred from subjects + reflog + current
code/tests. Uncommitted working-tree changes cannot be separated from
HEAD. Prior audits: `performance-audit-2026-12-17.md`,
`bug-hunt-2026-12-18.md` — none of their HIGH findings are addressed in
this range (spin at `src/backend.rs:5089` and `panic = "abort"` at
`Cargo.toml:66` / `android/native/Cargo.toml:23` verified still present).

## Findings (new in this range)

### N1. MEDIUM — Android `fastestCompatRelay` keeps a 9s hardcoded deadline the new transfer policy outgrew

- `RelayRecovery.kt:254-293`: deadline `SECONDS.toNanos(9)` (277), and its
  inline default connect duplicates `tcpProbe` with a literal `3000` (261)
  instead of `TRANSFER_CONNECT_TIMEOUT_MS`.
- Worst case per candidate is RelayDns resolve (8s total budget,
  `RelayDns.kt:141`) + 3s connect = 11s > 9s. A compat relay that is
  reachable only via slow DoH fallback + slow connect is cut off, the
  function returns null, and `newFastestCode` (295-304, caller
  `TransferService.kt:956`) falls back to a non-fastest random code.
- This is the exact failure the range fixes elsewhere: desktop transfer
  pool raised to 11.5s (`backend.rs:3036`, commit 13) and Android
  `healthy()` batch-scaled (`RelayRecovery.kt:53-56`, commit 12). This
  sibling path was missed. Fix: use `tcpProbe(..., TRANSFER_CONNECT_TIMEOUT_MS, …)`
  and `transferPoolDeadlineMs(candidates.size)`.

### N2. MEDIUM — ESM pool cap not aligned: Android accepts 64, desktop rejects >8

- Desktop: `MAX_ESM_RELAYS = 8` enforced in `parse_manifest`
  (`src/croc_relays.rs:31,272`).
- Android: `require(rawEsm.length() <= MAX_RELAYS)` i.e. 64
  (`RelayRecovery.kt:520`).
- Commit 4's stated goal was Desktop/Android DoH-merge alignment. With a
  manifest carrying 9–64 `esm_relays`, Android accepts a pool desktop
  rejects wholesale (desktop falls back to DNS/default ESM), so sender and
  receiver can derive different ESM candidate lists for the same code.
  Fix: shared constant (8) on Android.

### N3. MEDIUM-LOW — Android Settings ESM check is sequential; worst case minutes

- `MainActivity.kt:1486-1488`: ESM relays not in the public pool are
  checked one-by-one via `checkCustomRelayForSettings` (resolve ≤8s +
  connect 5s each). At the desktop cap of 8 that is up to ~104s worst
  case; under N2's 64-relay acceptance, ~14 minutes. The work runs on a
  background thread (no UI freeze) and only stops on `isDestroyed`.
- Desktop equivalent probes public+ESM in one parallel pool
  (`backend.rs:2972-3003`). Fix: reuse `healthyForCheck`-style pooled
  probing for ESM endpoints, or at least cap by the shared check deadline.

### N4. LOW-MEDIUM — Android check-pool batch math contradicts its own worst case

- `RelayRecovery.kt:61-73`: `CHECK_BATCH_MS = 7_200` but each probe can
  spend 8s DNS + 5s connect = 13s (comment at 66-68 says exactly this),
  and stagger sleeps occupy pool threads (1059-1064). For 64 relays:
  deadline 28.8s vs worst-case waves ≈ 4×13s + stagger ≈ 54s. Slow-DNS
  relays in later waves are still truncated — the failure mode commits
  7/12 set out to fix for transfers. (Tests at `RelayRecoveryTest.kt:359-365`
  encode the current constants, so they pass while documenting the gap.)
- Desktop's fixed 20s Settings deadline is consistent because its workers
  are unbounded-parallel: worst probe 8+5s + ≤2s stagger = 15s < 20s
  (`backend.rs:2828-2838,2844-2860`). Fix options: raise `CHECK_BATCH_MS`
  to 13_000 and the 30s cap accordingly, or document that pathological-DNS
  truncation at 64 relays is accepted.

### N5. LOW — Desktop share-code card gated by view, not transfer direction

- `src/main.rs:10331-10335`: `show_code` requires `view != AppView::Receive`
  instead of `active_transfer_is_send()` (defined 1620-1623; set
  `Some(true/false)` at transfer start, 5732/5952). The home-screen
  Send/Receive buttons are not lock-gated (8782-8784), so after a receive
  (or by navigating Home → Send mid-receive) the receiver's code renders
  as a shareable "Share this code:" + QR card. Misleading rather than
  harmful; one-line fix to gate on `active_transfer_is_send()`.

### N6. LOW — `override_public_relays` makes manifest lock-in total and permanent

- Merge keeps manifest relays across DNS successes *and* manifest
  failures once override is active (`croc_relays.rs:870-876,912-913`;
  `RelayRecovery.kt:662-666,717`). Freshness is `manifest.revision >=
  current.revision`: a manifest published (unsigned, HTTPS Pages) with a
  huge revision + `override_public_relays: true` can never be superseded
  by a legitimate lower-revision manifest — every later manifest is
  "stale" and stale+override keeps the poisoned pool. Endpoint validation
  (private/loopback rejection, `croc_relays.rs:106-141`) limits this to
  public attacker relays (traffic interception / peer-matching attacks),
  but there is no expiry, revision-jump sanity check, or signature.
  Pre-existing trust in the manifest endpoint; commit 4 amplifies it from
  "manifest wins this refresh" to "manifest wins until it says otherwise."
- Related: `min_compat_pool_size` is not sticky across fresh manifests
  that omit it — the fresh branch takes `manifest.min_compat_pool_size`
  even when `None` (`croc_relays.rs:878-882`), silently restoring the
  default floor of 4 and resurrecting retired compat pool sizes.
- Fix: time-box overrides (e.g. ignore override older than X days unless
  reaffirmed), sanity-cap revision jumps, and carry `min_compat` forward
  when a fresh manifest omits it.

### N7. LOW — CI: `docs/**` push-skip also skips validation of the published relay manifest

- `ci.yml:4-10` ignores `docs/**` on push (PRs unaffected). The same push
  triggers `wisesloth.yml` to publish `docs/croc-relays.json` to clients.
  The only validation of that file is the desktop unit test
  (`croc_relays.rs:999-1007`), which now does not run for direct main
  pushes. Client-side impact is bounded (invalid manifests are rejected
  and cached/default pools retained), but a malformed manifest ships
  silently. Fix: validate the JSON in the wisesloth workflow, or drop
  `docs/croc-relays.json` from the ignore via a dedicated check job.

### N8. LOW (perf nit) — Desktop VPN badge computed twice per frame

- `show_top_bar` calls `vpn_status_badge()` at `main.rs:7734` (height) and
  again at 7882 (render), each allocating a `String` when a badge shows.
  The underlying checks are cheap (atomic slow-link read,
  `backend.rs:256-262`), so this is negligible — hoist to one local for
  cleanliness.

## Verified clean / correct in this range

- Desktop transfer-probe deadline math: 8s resolve budget
  (`backend.rs:2544`) + 3s shared connect budget (3054) = 11s < 11.5s
  pool deadline (3036), now with tests past the old 9s/10s deadlines
  (8831+). Single-wave parallel workers make the fixed deadline
  count-independent up to the 64 cap.
- Android transfer deadline scaling: `batches × 11_500ms` clamped
  [10s, 60s] (`RelayRecovery.kt:53-56`) matches the 8+3+0.5s worst case;
  64 relays → 46s. Tests: `RelayRecoveryTest.kt:403-414`.
- Settings-check separation (both platforms): desktop 5s connect +
  80ms stagger (cap 2s) + 20s pool deadline, DNS via the non-recording
  resolver, no slow-link marking (`backend.rs:2822-2861,2898-2970`);
  Android `healthyForCheck` 5s connect, stagger, `onSlowPath = {}`
  (`RelayRecovery.kt:1087-1096`). Neither diagnostic can steer transfers.
- Relay merge parity is otherwise faithful (override/min_compat/ESM
  revision handling mirror each other, incl. manifest-failure branches);
  both platforms gained matching tests (`croc_relays.rs:1253-1294`,
  `RelayRecoveryTest.kt:331-351`). Cap raised consistently to 64 public
  relays (`croc_relays.rs:30,260`, `RelayRecovery.kt:33,488,589`) with
  boundary tests both sides.
- `docs/croc-relays.json` rev5 is well-formed, endpoint-validated (7
  relays incl. new `croc1.neveda.com.br:9009`, compat [4,5,6,7], 1 ESM).
- VPN badge: desktop renders once in the top bar only (7734-7739,
  7882-7885) with a regression test asserting a single header render and
  no card badge (`main.rs:16370-16421`); Android card badge view is fully
  removed — only `headerVpnBadge`/`headerVpnRow` remain
  (`MainActivity.kt:79-80,439-449,2967-2968`), no stale-view risk.
- Share-code hiding on desktop receive is correct for the tested paths
  (16341-16367) and send-side codes/QR intact (16424-16447); see N5 for
  the view-switch edge.
- CI/build: Google Maven Central mirror first with `mavenCentral()`
  fallback, rustls repo scoped via `exclusiveContent` to `org.rustls`
  (`android/settings.gradle.kts:2-21`); Gradle cache enabled
  (`cache-read-only: false`) before the Android test/assemble steps
  (`release.yml:370-380,435`). Version 1.1.1 consistent:
  `Cargo.toml:3`, `android/app/build.gradle.kts:27-28`.
- Commit 11 is docs-only (investigation notes); no code risk.

## Not addressed by this range (still open from prior audits)

Desktop spin (bug B1), `panic = "abort"` vs `catch_unwind` (B2), vendored
`databeam_hash.txt` recursive delete (B3), unmanaged checksum-less binary
download (B4), Android `saveState` ordering (B5), JNI poll batch loss
(B6), and the perf-audit HIGHs (O(L²) croc reader, UI-thread online probe,
unbounded worker pool) — no commit subjects in `e8feecdf..HEAD` touch
these, and spot-checks confirm the code is unchanged.

## Suggested fix order for this range

1. N1 (9s fastestCompatRelay deadline) — small, completes commit 12/13's intent.
2. N2+N3 (ESM cap parity, then pooled ESM check).
3. N4 (check batch constants vs documented worst case).
4. N5 (one-line direction gate), N6 (override expiry/revision sanity), N7 (manifest validation in publish workflow).
