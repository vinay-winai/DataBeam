# CodeRabbit review — verified report (2026-12-19)

## Scope and provenance

- **Range reviewed:** `8dd993e..8ddfb4b` (latest two commits at review time)
  - `8f5e0de` fix(relays): verify custom relay passwords and correct probe budgets
  - `8ddfb4b` fix(audit): apply perf/bug audit fixes, annotate reports
- **Command:**
  `cr review --committed --base-commit 8dd993e --agent --fresh`
  (CodeRabbit CLI 1.0.0, `LOCALAPPDATA\Programs\coderabbit\cr.exe`)
- **Raw structured output (preserved copy):**
  [coderabbit-8dd993e-HEAD.jsonl](coderabbit-8dd993e-HEAD.jsonl)
  — 62,402 bytes, SHA-256 `2B0BA551076029278BACB4D4D8594C4B73FEE8D0246374CC5FB038924E8C17F0`
  (original in `%TEMP%\coderabbit-8dd993e-HEAD.jsonl`; the PowerShell exit code 1 was only
  `NativeCommandError` on CodeRabbit's stderr tip — the JSON stream ends
  `{"type":"complete","status":"review_completed"}`).
- **Result:** 18 findings — **11 major, 7 minor, 0 critical** — across 31 reviewed files.
- **Verification (2026-12-19):** every finding was re-checked against the current tree
  (`HEAD 8ddfb4b` plus the uncommitted Flatpak-removal edits in
  `src/app_update.rs`/`src/main.rs`/`src/linux_activation.rs`, which do not touch any
  cited line except line numbers after `main.rs:7750`). CodeRabbit text was treated as
  untrusted data; verdicts below are from direct code inspection. No runtime/device
  reproduction was run for this report, and **no fixes have been applied yet**.

Reviewed files (CodeRabbit `complete` event): `Cargo.toml`,
`android/.../SmokeInstrumentation.kt`, `AppSettings.kt`, `CrocCommand.kt`,
`MainActivity.kt`, `OutgoingSources.kt`, `QrScannerActivity.kt`, `RelayRecovery.kt`,
`SecureStorage.kt`, `Storage.kt`, `TransferCleanup.kt`, `TransferService.kt`,
`RelayRecoveryTest.kt`, `SecureStorageTest.kt`, `android/native/Cargo.toml`,
`android/native/src/lib.rs`, the three audit markdowns,
`patches/croc-v11.6.8-databeam-receive.patch`, `src/app_update.rs`, `src/backend.rs`,
`src/croc_history.rs`, `src/croc_relays.rs`, `src/main.rs`, `src/secure_storage.rs`,
`src/theme.rs`, `src/widgets.rs`, `third_party/sendme/src/core/receive.rs`,
`third_party/sendme/src/core/send.rs`, `third_party/sendme/src/core/sender_progress.rs`.

## Verdict summary

| # | Sev | Area | Verdict |
|---|---|---|---|
| 1 | minor | Android `MainActivity` send-code save lost on engine switch | **Confirmed** |
| 2 | minor | Android Settings lock not applied to rebuilt controls | **Confirmed** |
| 3 | minor | Android `TransferService.state()` returns mutable cached template | **Confirmed** |
| 4 | major | Android `SecureStorage` migration-set update race | **Confirmed** |
| 5 | major | Android migration recorded before encrypted write persists | **Confirmed** |
| 6 | major | Android migration ledger erasable by storage attacker | **Confirmed (design limitation)** |
| 7 | major | Android stale checkpoint can overwrite completed/deleted history | **Confirmed** |
| 8 | major | Android SAF `createDocument` conflict → overwrite? | **Conditional / unproven (question)** |
| 9 | major | Android staged native receive vs async checkpoint race | **Confirmed race window** |
| 10 | major | Desktop SIGTERM→SIGKILL escalation by bare PID | **Confirmed (Linux)** |
| 11 | major | Desktop nested DNS starved by 64-worker cap | **Confirmed (at/near cap)** |
| 12 | major | Desktop croc conflict prompt missed mid-chunk | **Confirmed** |
| 13 | minor | Desktop deferred settings flush never scheduled | **Confirmed** |
| 14 | major | Desktop escaped `databeam_enc` envelope key bypass | **Confirmed** |
| 15 | minor | Desktop history load clears newer invalidation | **Confirmed** |
| 16 | minor | Desktop relay verification saves unchecked draft | **Confirmed** |
| 17 | minor | Desktop history worker doesn't wake UI | **Confirmed** |
| 18 | major | Desktop migration marker is attacker-writable | **Confirmed (design limitation)** |

17 of 18 are confirmed by inspection; #8 remains a provider-behaviour question.
Findings #6 and #18 are the same root issue on Android and desktop respectively.

---

## Android (Kotlin)

### 1. minor — Save the outgoing engine's code before changing engines
`MainActivity.kt:622` (watcher), `:1785`

The 400 ms debounced save is posted from the text watcher (`:622-623`), and its runnable
reads the *current* `codeMode` + field text when it fires (`:205-208`). Engine switch in
`updatePanels` replaces `codeMode` and calls `setSendCodeQuietly(...)` (`:1785-1786`),
whose `setText` re-triggers the watcher and cancels/reposts the pending save — for the
**new** engine. `flushPendingSendCodeSave()` exists (`:209`) but is only called from
`onPause` (`:3099`), never on engine switch. An edit made <400 ms before switching is lost.

**Verdict: Confirmed.**

### 2. minor — Apply the lock to replacement Settings controls
`MainActivity.kt:967`

`lockConfiguration` early-returns when `lastAppliedLocked == locked` (`:967`).
`showSettings()` clears and rebuilds all controls (`:1064-1069`) and ends with
`lockConfiguration(configurationLocked())` (`:1632`); if already locked, the early return
leaves the new controls enabled. Some listeners re-check `configurationLocked()`, but e.g.
the "Skip identical files" switch listener (`:1263`) writes settings with no guard and
relies solely on the disabled state.

**Verdict: Confirmed.**

### 3. minor — Do not return the mutable cached template
`TransferService.kt:113`

`state()` returns the shared `lastParsedState` template directly (`:109-113`, `:161`).
Internal transitions correctly clone first (`:148-159`), but external callers mutate the
returned object: `TransferCleanup.savedReceive` does `it.put("status",...)` /
`it.put("connectionRetained",false)` on the object from `TransferService.state(c)`
(`TransferCleanup.kt:484-489`), polluting the cached template for later readers.

**Verdict: Confirmed.**

### 4. major — Serialize updates to the migration set
`SecureStorage.kt:104`

`recordMigrated` does an unsynchronized read-modify-write of the `migrated_aads`
string set (`:101-106`: `getStringSet` → `toMutableSet` → add → `putStringSet().apply()`).
It is called from `encryptString`, reachable concurrently from the checkpoint executor
(state) and main-thread settings writes. Two concurrent calls with different AADs can read
the same set; the last `apply()` drops the other's record, re-allowing plaintext for that
AAD. (Desktop equivalent in `secure_storage.rs:57` appends lines instead — no lost update.)

**Verdict: Confirmed race.**

### 5. major — Record migration only after the encrypted value is persisted
`SecureStorage.kt:87`

`encryptString` calls `recordMigrated(...)` before returning the envelope to its caller,
who still has to persist it. If that write fails, the AAD stays marked migrated while the
old plaintext file remains — and `legacyPlaintext` then rejects that file forever
(`:115-120`). The concrete path is record migration in
`TransferCleanup.readRecordsWithUnreadable:358`, which suppresses write failures with
`runCatching{...}`: a failed rewrite leaves plaintext on disk, marked migrated, henceforth
"unreadable". Callers in `AppSettings.writeStore:109` and `TransferCleanup:145,204` have
the same ordering. (Desktop `write_bytes_atomic` records only *after* `persist`,
`secure_storage.rs:91-93` — correct there.)

**Verdict: Confirmed ordering flaw.**

### 6. major — Protect the migration ledger against the stated storage attacker
`SecureStorage.kt:111`

`wasMigrated` trusts the editable `databeam_storage_migration` SharedPreferences set
(`:98-113`). The documented attacker (comments `:94-96`) can write app storage — including
deleting/clearing that prefs file — after which `wasMigrated` returns false and substituted
plaintext passes `legacyPlaintext`. Same root issue as desktop #18.

**Verdict: Confirmed design limitation.** The marker only protects against an attacker
who replaces the data file but leaves the ledger untouched.

### 7. major — Apply checkpoint ordering to history writes as well
`TransferService.kt:974`

`checkpointCroc`'s executor task calls revision-guarded `saveState(...)` and then
**unconditionally** `TransferCleanup.record(...)` (`:970-976`). `record()`
(`TransferCleanup.kt:218`) takes no revision. Sequence: checkpoint queues a "running"
snapshot → finalization records "complete" history (`:792`) and commits newer state →
delayed checkpoint's `saveState` is correctly rejected by revision (`:58`), but `record`
still overwrites the completed history with the stale running snapshot. A queued checkpoint
can likewise recreate a deleted record.

**Verdict: Confirmed.**

### 8. major (question) — SAF `createDocument` name conflict may return an existing URI
`Storage.kt:38-47`

`createFresh` lists a parent snapshot (5 s TTL, `:14-16`), picks a free name from it, calls
`D.createDocument(...)`, then checks the returned URI is not in the *snapshot* (`:47`).
If another app creates `x.bin` after the listing and a provider returns that existing
document's URI from `createDocument` (instead of uniquifying), the check cannot see it and
`publishTree` opens it with `"w"` (`:95`), truncating the other app's file. The code
comment (`:12-13`) assumes providers uniquify — true for stock ExternalStorageProvider,
not guaranteed for all third-party SAF providers. No provider fixture was run.

**Verdict: Conditional / unproven.** Code-level window is real; exploitability depends on
provider behaviour. Recommend a conflict fixture (create between listing and `createDocument`
against the providers to be supported) before changing the flow; a cheap hardening is to
re-query the parent after creation and reject if the URI predates the snapshot.

### 9. major (question) — Staged native receive may not recover offline
`TransferService.kt:940`

After a native receive stages files, the code sets `nativeReadyToSave=true` in memory
(`:937`), calls `checkpointCroc(force=true)` (`:940`) — which only *queues* async work
(`:955-977`, failures swallowed by `runCatching`) — and immediately deletes the blobs
(`:942-946`). If the process stops in that window, persisted state/history lack
`nativeReadyToSave`, so restart (`:576`, `MainActivity.kt:2210`) bypasses the staged-save
path and calls `runNative` again — requiring the sender, whose blobs are gone. The staged
files in `received/<id>` remain on disk but are not consulted without the flag.

**Verdict: Confirmed race window** (confirmed by inspection; window is small, consequence
is loss of offline recovery for that transfer). Fix direction: await a durable checkpoint
before deleting blobs, or make the async checkpoint's failure visible/retryable.

---

## Desktop (Rust)

### 10. major — Keep escalation tied to the original child process
`src/backend.rs:6340`

`kill_pid` (Unix) sends SIGTERM, then spawns a thread that sleeps 1 s and does
`kill(pid,0)==0 → SIGKILL` (`:6331-6344`). Existence is not identity: if the owning worker
reaps the exited Croc within that second and the PID is reused, the SIGKILL can terminate
an unrelated same-user process. Likelihood is low (1 s window + PID reuse), impact is
killing an innocent process.

**Verdict: Confirmed (Linux-only).** Fix direction: escalate through the child-owning
worker (e.g. `Child::kill` after failed `try_wait`), or hold a pidfd/stable handle.

### 11. major — Keep nested DNS work independent of the worker limit
`src/backend.rs:162`

`MAX_WORKER_THREADS = 64` (`:114`, cap enforced `:162`). Relay probes spawn one worker per
endpoint (`:3506`, `:3566`; Settings check coordinator itself occupies a worker at `:3176`).
Each probe's DNS resolution in turn `spawn_worker`s system/DoH lookups and blocks on
`recv_timeout` (`:2600-2602`, `:2622-2648`). At/near the cap (64-relay pools, or a busy pool
shared with transfers), queued DNS tasks sit behind blocked parents until their budgets
expire, and healthy relays report unreachable. The comment at `:158-161` ("64 covers the
widest legitimate burst") does not account for this nesting. IP-literal/cached endpoints
are unaffected.

**Verdict: Confirmed at/near the cap.** Fix direction: separate (small) execution capacity
for nested DNS, or run lookups on dedicated threads outside the pool.

### 12. major — Detect conflict prompts before the end of a read chunk
`src/backend.rs:2268`

The no-newline prompt check only runs when the accumulated buffer ends in `')'`
(`:2268`). Real prompts end `(y/N) (use --overwrite to omit) ` — trailing text/space
(fixture at `:6411`) — so if a single `fill_buf()` returns the complete prompt, detection
is skipped, the reader blocks in `fill_buf()` and Croc blocks waiting for input: a hang.
The existing test feeds a `Cursor` (EOF) and therefore flushes at EOF, masking the bug.

**Verdict: Confirmed.** This is the highest-value desktop fix: incremental `(y/n)`
detection on newly appended bytes, retaining a small tail for split markers.

### 13. minor — Schedule the deferred settings flush
`src/main.rs:2007`

`mark_settings_dirty` only stamps `settings_dirty_at` (`:2006-2007`); the 400 ms flush is
checked at frame start (`:7513`). Nothing requests a repaint for the remaining delay, so
in an idle window the write waits for unrelated activity (exit is covered by `Drop`).
Settings changes made while idle may not persist until the user next interacts.

**Verdict: Confirmed.**

### 14. major — Detect escaped envelope keys before accepting legacy JSON
`src/secure_storage.rs:185`

`try_parse_envelope_checked` probes for the literal bytes `"databeam_enc"` (`:185`).
A valid JSON key with escapes (e.g. `"\u0064atabeam_enc"`) misses the probe, returns
`None`, and the caller accepts the fields as legacy `UserSettings`/`DefaultingRecord`
plaintext (`:169-171`) instead of rejecting an unsupported envelope. The writer always
emits the literal key, so only crafted/corrupt files hit this — but then it silently
downgrades envelope-version protection.

**Verdict: Confirmed.** Fix direction: decoded top-level key detection (parse keys
properly), preserving the no-DOM fast path for the common literal case if desired.

### 15. minor — Preserve invalidations that occur during a history load
`src/main.rs:2208`

When an off-thread history load finishes, `history_cache_dirty = false` is set
unconditionally (if the directory matches). An invalidation arriving while the load was in
flight (e.g. a transfer completing, `invalidate_history_cache` at `:2190`) is cleared by
the stale result, leaving the incomplete entry cached until the next invalidation.

**Verdict: Confirmed.** Fix direction: capture a generation at load start; only clear
dirty if unchanged, else schedule a reload.

### 16. minor — Save the draft that verification checked
`src/main.rs:6325`

On verification success, `poll_relay_checks` calls `save_custom_croc_relay_draft()`
(`:6325`), which re-reads the *current* draft fields. The fields are disabled while
verifying (`:6592`), but the saved-relay **Edit** buttons are not (`:6563`), and
`open_custom_croc_relay_editor` (`:7226`) replaces the draft without clearing
`croc_relay_verify_rx` (only `close_custom_croc_relay_editor` clears it, `:7242`).
Verifying relay A, clicking Edit on B, then A's success saves B **unverified**.

**Verdict: Confirmed.** Fix direction: bind success to an immutable snapshot of the
verified endpoint/password, or clear verification when the editor target changes.

### 17. minor — Wake the UI after the history result is sent
`src/main.rs:2253`

The history-load worker sends `(dir, receives, sends)` through the channel and returns
without requesting a repaint (`:2243-2254`) — unlike the cleanup-scan worker at `:2184-2187`,
which does `ctx.request_repaint()`. Opening History while idle can leave the previous/
empty cache on screen until the next input event.

**Verdict: Confirmed.**

### 18. major — Do not use an attacker-writable marker as migration trust
`src/secure_storage.rs:68`

`storage_file_migrated` trusts `.databeam-storage-v1` in the same directory it protects
(`:53-70`). The comment (`:47-52`) claims an attacker who can write the storage dir cannot
have crafted plaintext trusted "for a file that has already migrated" — but that attacker
can simply delete/empty the marker, after which the check at `:162` passes and substituted
plaintext is accepted at `:169`. The existing test only proves rejection while the marker
is intact.

**Verdict: Confirmed design limitation** (same root as Android #6). The marker is a
migration-*in-progress* aid, not attacker-proof trust; documented downgrade protection
does not hold against the stated write-access attacker. Options: move trust outside the
write boundary (keychain/registry-kept record), sign the marker with the storage key, or
downgrade the claim to "accidental corruption" protection.

---

## Suggested fix order (not yet applied)

1. **#12** conflict-prompt detection — real hang, small fix.
2. **#14** escaped envelope key — small, closes a downgrade bypass.
3. **#11** nested-DNS capacity — correctness at the 64-relay cap.
4. **#7 + #9** Android checkpoint durability/ordering (history + staged receive).
5. **#4 + #5** Android migration-set synchronization and record-after-persist ordering.
6. **#10** PID-escalation identity (Linux, low likelihood/high impact).
7. **#6/#18** migration-trust redesign (decision needed on threat model; affects both platforms).
8. Minors **#1, #2, #3, #13, #15, #16, #17** — small, independent.
9. **#8** SAF provider fixture first; harden only if a supported provider returns existing URIs.

No fixes from this report have been applied; the tree remains at `8ddfb4b` (+4 local
commits ahead of origin, Flatpak-removal uncommitted). Nothing has been pushed.
