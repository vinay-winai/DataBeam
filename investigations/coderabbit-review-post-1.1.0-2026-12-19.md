# CodeRabbit reviews — post-v1.1.0 commits, verified report (2026-12-19)

## Scope and provenance

Two additional CodeRabbit reviews covering the commits since the v1.1.0 release that
were **not** in the earlier review (`8dd993e..8ddfb4b`, see
[coderabbit-review-2026-12-19.md](coderabbit-review-2026-12-19.md)).
Together with that review, post-v1.1.0 history is now fully covered:
`8809a8f` (v1.1.0) → `9643e19` → `8dd993e` → `8ddfb4b` (HEAD).
The uncommitted Flatpak-removal edits were excluded (`--committed` only).
Nothing has been pushed.

| Review | Range | Commits | Raw output |
|---|---|---|---|
| A | `8809a8f..9643e19` | `5495637` chore(relays) sync rev 5 · `7806bc5` ci skip/cache · `0917412` align DoH merge, override/min-compat, cap 64 · `eab76e3` hide share-code while receiving · `0d19bce` desktop Settings probe policy · `9643e19` android Settings probe policy | [coderabbit-8809a8f-9643e19.jsonl](coderabbit-8809a8f-9643e19.jsonl) |
| B | `9643e19..8dd993e` | `2eba886` Release v1.1.1 · `2ad7c00` VPN badge header-only (desktop) · `818c508` VPN badge header-only (android) · `f1769e1` docs · `a63d54c` android transfer deadline batching · `8dd993e` desktop transfer deadline | [coderabbit-9643e19-8dd993e.jsonl](coderabbit-9643e19-8dd993e.jsonl) |

- **Command shape:** `cr review --committed --base-commit <range-start> --agent --fresh`
  run in a detached worktree at the range-end commit (CodeRabbit CLI 1.0.0 has no
  `--head` flag), worktrees at `%TEMP%\cr-review-a-9643e19` / `%TEMP%\cr-review-b-8dd993e`.
- **Verification:** every finding re-checked by direct code inspection against the
  reviewed snapshot, then cross-checked against current HEAD (`8ddfb4b` + working tree)
  to mark findings already fixed/superseded by the later, already-reviewed commits.
  No runtime/device reproduction was run; **no fixes applied by these reviews**.

---

# Review A — `8809a8f..9643e19` (6 findings: 3 major, 3 minor)

Files: `.github/workflows/{ci,release}.yml`, `SmokeInstrumentation.kt`,
`MainActivity.kt`, `RelayRecovery.kt`, `RelayRecoveryTest.kt`,
`docs/croc-relays.json`, `src/backend.rs`, `src/croc_relays.rs`, `src/main.rs`
(10 files, +799/−94).

| # | Sev | Finding | Verdict at snapshot | Status in current tree |
|---|---|---|---|---|
| A1 | minor | First resolved address can consume the whole connect budget (`backend.rs:2890`) | **Confirmed** | Fixed later (raced addresses) |
| A2 | minor | Android check batch budget omits DNS/stagger time (`RelayRecovery.kt:55`) | **Confirmed** | Fixed later (7.2s→15s/batch, cap 30s→60s) |
| A3 | minor | Scheduler-dependent minimum-gap test assertions (Android + desktop) | **Confirmed** | Still present |
| A4 | major | Android public-policy freshness conflated with ESM revision | **Confirmed** | Still present |
| A5 | major (question) | 24-relay pool can stall compat-code generation? | **Stall refuted; compat degradation confirmed** | Still present (bounded fallback) |
| A6 | major | Desktop public-manifest freshness conflated with ESM revision | **Confirmed** | Still present |

### A1. minor — Reserve connection time for later resolved addresses
`src/backend.rs:2890` (snapshot)

`relay_check_probe_endpoint_with` shares one 5 s deadline across resolved addresses and
hands the *entire remaining* budget to `connect` for the first address (`:2878-2890`).
If address 1 black-holes (dropped SYN), it burns the whole budget and address 2 is never
tried — reported `Unreachable` despite being reachable. (The comment at `:2876` shows the
shared budget was deliberate to avoid 5 s × 2, but it starves fallbacks.)

**Verdict: Confirmed at snapshot. Fixed in current tree:** later commits race addresses
via `connect_first_reachable_with` under the same endpoint deadline
(current `src/backend.rs:3093-3096`).

### A2. minor — Include DNS time in each worker batch budget
`RelayRecovery.kt:55` (snapshot)

Snapshot `CHECK_BATCH_MS = 7_200` while one probe can take stagger sleep (≤2 s) + 8 s DNS
fallback + 5 s connect, serially (`tcpProbe` resolves then connects, `:369-381`). The
comment claimed "5s connect after an 8s DNS fallback" but budgeted 7.2 s/batch. E.g. 33 relays →
3 batches → 21.6 s deadline; batch-2 probes needing ~7 s DNS + ~4 s connect + stagger cannot
finish, and `healthy()` returns only completed tasks (`:1055-1057`), so they display as
`Unreachable`.

**Verdict: Confirmed at snapshot. Fixed in current tree:** `CHECK_BATCH_MS` raised to
15,000 with the exact worst-case breakdown, deadline max raised 30 s → 60 s
(current `RelayRecovery.kt:63-78`; 64 relays = 4 × 15 s fits the cap).

### A3. minor — Remove scheduler-dependent minimum-gap assertions
`RelayRecoveryTest.kt:392-393`, `src/backend.rs:8646-8650` (snapshot)

Both tests assert ≥50 ms (Android) / ≥55 ms (desktop) between sorted probe-start times,
while each worker sleeps **independently** before recording its start. If worker 0 is
scheduled late, gaps can compress below the asserted minimum even with correct 80 ms
delays — a flake source, especially on loaded CI (the Android release job runs
`testDebugUnitTest`). A calculation-level test (injected clock) or serialized admission
would be deterministic.

**Verdict: Confirmed. Still present in current tree** (`RelayRecoveryTest.kt:432-433`,
`backend.rs` stagger test ~`:9215`).

### A4. major — Track public-policy freshness separately from ESM freshness (Android)
`RelayRecovery.kt:644-645` (snapshot)

`mergePoolSources` sets `freshManifest = manifestPool.revision >= currentRev` where
`currentRev` is the merged `revision` — which `nextRev` inflates with the **ESM** revision
(`:659-662`). Manifest with `revision=5, esm_revision=100` → cached revision 100; a later
public emergency override at `revision=6` then fails `freshManifest` and is ignored.
Same conflation in the manifest-only branch (`useManifestPublic = manifest.revision >=
current.revision`, `:719`). Public-policy and ESM revisions are independent counters in
the same manifest, so ESM-only bumps can indefinitely block public overrides/removals.

**Verdict: Confirmed. Still present in current tree** (same pattern at
current `RelayRecovery.kt:857,878`).

### A5. major (question) — Can a 24-relay DNS pool stall random-code generation?
`src/croc_relays.rs:30` (finding anchor), logic at `:389-392`, `:457-462` (snapshot)

Without a configured `min_compat_pool_size`, `parse_dns_txt_pool` on a 24-relay pool yields
compat sizes `4..=24` (`default_compat_pool_sizes`). `is_compat_intersection_code` then
requires `hash mod n == hash mod 24` for every n in 4..=24, i.e. a common residue
r ∈ {0,1,2,3} modulo lcm(4..24) ≈ 5.35×10⁹ — probability ≈ 7.5×10⁻¹⁰ per random code.
The math in the question is correct. **But the stall is refuted by the callers:**
`random_croc_code` (`backend.rs:2624-2635`, snapshot) tries at most 4096 codes and returns
the last fallback code; `replacement_croc_code` similarly bounds at 4096 + 256
(`:3128-3146`). No unbounded loop on either platform (Android `replacement` mirrors this).

What *is* confirmed is silent degradation: at a 24-relay DNS pool the compat-intersection
guarantee is effectively never satisfied within budget, so generated codes always take the
fallback (primary-relay routing for same-pool peers still works; older/smaller-pool
receivers lose the intersection guarantee). A `min_compat_pool_size` floor narrows the
size set but even 16..=24 remains vanishingly rare — the real fix, if the guarantee
matters at large pools, is constructive generation (CRT-style) rather than rejection
sampling, or accepting the fallback explicitly.

**Verdict: Question answered — stall refuted (bounded + fallback); compat-intersection
degradation at large pools confirmed. Still present in current tree**
(`backend.rs:2768` 4096-attempt fallback; `default_compat_pool_sizes` floor 4).

### A6. major — Track the public manifest revision separately from the ESM revision (Desktop)
`src/croc_relays.rs:861` (+ `:934`) (snapshot)

Desktop mirror of A4: `fresh_manifest = manifest.revision >= current.revision` (`:861`,
`:934`) while `next_rev` folds in `esm_revision` (`:895-899`). Manifest `revision=5,
esm_revision=10` → merged revision 10; a later public manifest at revision 6 (emergency
override, its removal, or a new compat minimum) fails both freshness checks and is
discarded in both the DNS+manifest and manifest-only branches.

**Verdict: Confirmed. Still present in current tree** (current `src/croc_relays.rs:866,900,939`).

---

# Review B — `9643e19..8dd993e` (3 findings: 2 major, 1 minor)

Files: `Cargo.lock`, `Cargo.toml`, `android/app/build.gradle.kts`,
`MainActivity.kt`, `RelayRecovery.kt`, `RelayRecoveryTest.kt`,
`investigations/v1.1.1-validation.md`, `release-notes/v1.1.1.md`,
`src/backend.rs`, `src/croc_relays.rs`, `src/main.rs`
(11 files, +217/−36). Raw output 12,178 bytes, SHA-256
`2352B0D23A1AAFEB7A81FD12805D90A17D79446DB9DE0E1786DE4C82C3985AD4`
(Review A raw: 21,776 bytes, SHA-256 `668A9227852E0BE9699A9BD042DF0F65EE2CFF215633C8BE4969F29B4E4625A9`).

| # | Sev | Finding | Verdict at snapshot | Status in current tree |
|---|---|---|---|---|
| B1 | minor | Release note says transfer measurement "untouched" despite deadline changes in range | **Partially confirmed** (stale vs snapshot code; accurate for tagged v1.1.1 artifact) | Unchanged |
| B2 | major (question) | Does `Cargo.lock` still record databeam 1.1.0 vs `Cargo.toml` 1.1.1? | **Refuted** | Lock matches (1.1.1) |
| B3 | major | 11.5s pool deadline excludes sequential per-address probe completions | **Confirmed** | Fixed later (raced addresses, shared window) |

### B1. minor — Document the transfer deadline changes
`release-notes/v1.1.1.md:6` (snapshot)

The note says the measurement used by transfer start / relay recovery / fastest-relay
selection "is untouched". Within this range, transfer timing *did* change after the note
was written: Android gained the batch-scaled transfer deadline (`a63d54c`,
`transferPoolDeadlineMs`) and desktop probes went 10s/9s → 11.5s (`8dd993e`,
`CROC_TRANSFER_POOL_DEADLINE`). Nuance: those commits landed **after** the v1.1.1 tag
(`f1769e1`), so the statement was accurate for the shipped v1.1.1 artifacts; it is stale
only relative to the snapshot/current code. The diagnostic-isolation claim itself
(Settings checks don't steer transfers) remains true.

**Verdict: Partially confirmed (documentation staleness vs current code; historically
accurate for the tagged release).** Optional: add a line to the note/next release notes
describing the transfer deadline scaling. No code impact.

### B2. major (question) — Does Cargo.lock still record the root package as 1.1.0?
`Cargo.toml:3` (snapshot)

Refuted by inspection: release commit `2eba886` bumped both files together
(`Cargo.lock` databeam entry 1.1.0 → 1.1.1 in the same diff as `Cargo.toml`). At the
snapshot, `Cargo.lock:1173` already reads `version = "1.1.1"`, matching `Cargo.toml:3`.
`cargo --locked` workflows are not broken by a stale lock entry (and later
`cargo build --locked` runs in this tree succeeded).

**Verdict: Refuted — no change needed.**

### B3. major — Account for sequential address attempts in the pool deadline
`src/backend.rs:3036` (snapshot)

Snapshot probe worst case exceeds the new pool deadline:
`resolve_endpoint_addrs` allows an 8s budget (`:2540-2544`), then
`tcp_connect_first_reachable_timed` tries each resolved address **sequentially with a
fresh full 3s** `connect_timeout` (`:3044-3047`). Two addresses ⇒ up to 8+3+3 = 14s, but
both transfer-pool callers (`probe_public_croc_relays`, `fastest_public_compat_relay`)
stop collecting at `CROC_TRANSFER_POOL_DEADLINE` = 11.5s (`:3063-3067`), discarding a
probe that succeeds at e.g. 11.7s. If it was the only reachable relay, recovery fails.

**Verdict: Confirmed at snapshot. Fixed in current tree:** later commits race addresses
under one shared window (`connect_first_reachable_with`, current `backend.rs:3011-3069`;
`tcp_connect_first_reachable_timed` now delegates at `:3475-3487`), so worst-case probe
duration is 8s DNS + 3s connect ≈ 11s < 11.5s pool deadline. (Android is unaffected:
`tcpProbe` resolves to a single target then connects once; its B-range
`TRANSFER_BATCH_MS = 11_500` already budgets 8+3+0.5.)

---

## Suggested fix order (post-1.1.0 findings, not yet applied)

1. **A4/A6** — separate public-policy revision from ESM revision (both platforms; blocks
   future emergency overrides once ESM revision runs ahead). *Still open.*
2. **A5** — decide compat-code policy at ≥24-relay pools (constructive generation or
   documented fallback); at minimum don't rely on rejection sampling there. *Still open.*
3. **A3** — de-flake stagger tests (injected clock / delay calculation assertions). *Still open.*
4. **B1** — optional release-note line for transfer deadline scaling (docs only).
5. Already fixed by the later reviewed commits — no action: **A1, A2, B3** (address racing /
   batch budgets). **B2** refuted — no action.
