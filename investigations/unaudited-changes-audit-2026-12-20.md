# Unaudited changes audit — 2026-12-20

Scope: working tree vs `fe512bf` (the last audited/committed state covered by
the Dec-17/18/19 reports in this folder). 7 tracked files, +317/−25, plus
untracked notes (`desktop-profiling-2026-12-19.md`, `profiling/`,
`relay-notices-2026-12-20.md` — documentation only, not audited as code).

Files: `src/backend.rs`, `src/main.rs`,
`android/.../MainActivity.kt`, `TransferLabels.kt`, `TransferService.kt`,
`TransferLabelsTest.kt`, `patches/croc-v11.6.8-android-tailcat.patch`.

Method: full-diff read + call-site verification in current code. No runtime
profiling (changes are event/UI-level; perf notes are static).

**Verdict: no blocking bugs. No medium/high findings.** Three low/info
items below; everything else verified clean.

## Bugs / correctness

### B1 (low) — Desktop custom-vs-public classification relies on exact string equality
`src/main.rs:4584` decides “custom” by
`custom_croc_relay() == Some(endpoint)`. This holds today because the
backend endpoint is `validate_custom_relay_endpoint(entry.endpoint)` and
stored endpoints are already validate() output (idempotent; case and port
format preserved), and the legacy-migrated entry keeps the raw trimmed
string, which validate also preserves. It is nevertheless fragile: any
future normalization divergence (e.g. lowercasing in validate) silently
downgrades the custom message to the public wording. Robust fix: compare
`normalize_relay_for_match` on both sides. Cosmetic impact only.

### B2 (low) — Joined flags/notice can go stale after a LAN/local switch
- Sender side (both platforms): the engine emits the joined marker when the
  *external* control connection succeeds, even if the LAN/local route
  ultimately carries the transfer. “Sending via … relay” can therefore
  appear while data flows locally. (Pre-existing for the custom notice;
  extended to public by this change.)
- Receiver-first: receiver joins the external room (marker fires), then the
  local-probe switch moves to the sender’s local relay
  (`croc.go:2538`). Desktop `croc_custom_relay_notice` is not cleared on
  route switch (display is phase-gated, so impact is log/stale-state only);
  Android `publicRelayJoined`/`customRelayJoined` similarly remain set
  until the next attempt or state clear.
Impact: potentially misleading wording in waiting phases/log; no routing
effect. Optional fix: clear joined state when a local/direct route event
arrives.

### B3 (info) — Desktop ESM marker line now consumed silently
For ESM attempts the per-attempt `joined_relay` can be `Some` (rotation
candidate), so the marker is consumed by the reader instead of falling
through to output logging as before. The UI handler still ignores it
(Croc-only gate), matching the code comment’s intent. No functional loss;
noted for completeness.

## Performance

### P1 (low) — `strip_ansi` now evaluated on every croc output line
`src/backend.rs:4094`: previously the joined check short-circuited on
`custom_relay` (bool); it now runs `strip_ansi(line).trim()` per line for
all attempts. `strip_ansi` is a borrowed byte scan (no allocation when
clean), and neighbouring per-line work (route parse, output parse) already
costs more, so impact is negligible — but a cheap
`line.contains("DATABEAM_RELAY_JOINED_V1")` prefilter before the strip
would restore the old fast path. Optional one-liner.

### Verified negligible (no action)
- Per-attempt allocations: endpoint `to_owned` + 2 reader clones + one
  `endpoint.clone()` per joined event. Event-rate, not per-chunk.
- `croc_relay_for_code` → `current_pool()` only on attempts without an
  explicit relay; once per attempt.
- Android: `isBusy()` is an `AtomicBoolean.get()` (2× per `updatePanels`
  tick); hint lookups are per-render string checks; `renderCustomRelaysList()`
  rebuild runs only on button click.
- Desktop badge blocks allocate the trimmed endpoint string per frame —
  pre-existing pattern, unchanged by these diffs (buttons add no per-frame
  allocation beyond the widget itself).

## Verified clean

- **Engine patch** (`patches/croc-v11.6.8-android-tailcat.patch`): helper
  gated on `DATABEAM_CROC_PROGRESS=1`; sender emits after
  `connectRelayControl` succeeds (room joined, peer pending); receiver
  emits only when `!usingLocal`. Hunk header line-count adjustments are
  consistent (+8 shift). Patch was bundle-rebuilt and Go-tested when
  introduced; no changes since.
- **Endpoint resolution:** custom override → rotation candidate →
  code-derived public; ESM excluded from code-derivation; env-only custom
  relay (`CROC_RELAY`) yields no event — consistent with no configured
  custom relay in the UI.
- **Marker consumption:** consumed (`return`) in both readers paths after
  the route-event check; duplicate joined events across reconnect attempts
  deduped by message equality in the desktop handler (log push only on
  change).
- **Android state lifecycle:** `publicRelay*`/`customRelay*` set per
  attempt (reset to joined=false), cleared on non-Croc attempts and in the
  restart/clear path (`TransferService.kt:528`); rotation re-entry
  recomputes `relay` per attempt.
- **Turn-off semantics:** desktop clears selection + legacy field, keeps the
  saved entry, debounced-persist via existing dirty marking; Android
  `selectCustomRelay(null)` clears active id + legacy key. Running
  transfers unaffected (endpoint snapshot at start); buttons disabled
  while running/busy (handler re-checks `isBusy` on Android).
- **Android `renderCustomRelaysList` promotion:** class property assigned
  in onCreate before any possible click; all prior local call sites
  resolve to the property. No initialization-order hazard in practice.
- **Tests:** new desktop tests cover both directions + public case and
  turn-off (saved + legacy). Android tests cover joined/not-joined and
  both directions for custom and public hints, incl. the
  Finding-sender-phase exclusion.

## Suggested follow-ups (optional, in order)

1. P1 prefilter (`contains` before `strip_ansi`) — one line.
2. B1 normalize both sides of the `is_custom` comparison.
3. B2 clear joined state on local/direct route switch (both platforms).
