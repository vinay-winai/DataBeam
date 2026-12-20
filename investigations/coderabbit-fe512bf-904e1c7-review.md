# CodeRabbit review fe512bf..904e1c7 — verified 2026-12-20

Raw output: `coderabbit-fe512bf-904e1c7.jsonl` (committed-only review,
`--base-commit fe512bf…`, exit 0). This range covers the only commits since
1.1.0 not covered by the three earlier reviews (8809a8f..9643e19,
9643e19..8dd993e, 8dd993e..8ddfb4b): `fe512bf` (Flatpak removal + saved
reviews) and `904e1c7` (relay notices / turn-off / audit fixes).

Findings: 4 (1 major, 3 minor). Verified against current code:

## F1 minor — Guard Settings renderer (MainActivity.kt:1783) — VALID, fixed
`renderCustomRelaysList` is assigned only inside `showSettings()`
(MainActivity.kt:1463), which runs lazily on first opening Settings.
Pressing “Turn off custom relay” before that threw
`UninitializedPropertyAccessException` (caught by the button helper’s
runCatching → error dialog), skipping `updatePanels()` and leaving the
badge stale (selection itself was already cleared).
Fix: `if (::renderCustomRelaysList.isInitialized) renderCustomRelaysList()`,
`updatePanels()` always runs.

## F2 major — Cancelled relay standby vs Tailcat install (patch:1640) — REFUTED
Ownership guard exists: `installRelayDataConnection` (client_state.go:101)
checks `selectedDataTransport == Tailcat` under `connectionsMu`, closes the
late connection and returns false; `installTailcatBundle` stores the
Tailcat selection **before** `replaceDataConnections`
(tailcat_negotiation.go:431-432), so a standby worker registering after
cancellation is either rejected by the guard or closed by the replacement.
`startReceiveData` additionally gates on `attempt.dataClosed` under
`dataMu`. No change.

## F3 minor — Classify relay from attempt, not Settings (main.rs:4589) — VALID, fixed
Receive-link input can supply a private relay (`parsed.relay`,
main.rs:6140-6144) with no saved selection, and Settings are reachable
mid-transfer; both flipped the wording to “public relay”. Fix: backend now
carries attempt-local `relay_override.is_some()` in
`CrocRelayJoined(String, bool)`; handler uses the flag. Automatic public
attempts keep the public wording regardless of Settings. (Android was
already attempt-local via captured `customRelayInput`.)

## F4 minor — Clear notice on reconnect reset (main.rs:4572) — VALID, fixed
Relay rotation sends `CrocRoute(None)` (backend.rs:4338) while
`croc_route` may already be `None`, so the old relay’s notice lingered
during the next attempt’s connect. Fix: clear `croc_custom_relay_notice`
on `CrocRoute(None)` outside the route-change guard. Test extended
(None-clear while already None, rejoin, Direct-clear).

Verified: desktop targeted tests (glyph, joined, turn-off, route) and
Android TransferLabelsTest/RelayRecoveryTest — see commit `fix(coderabbit)`
recorded in git log. Uncommitted at review time; local commit only, nothing
pushed.
