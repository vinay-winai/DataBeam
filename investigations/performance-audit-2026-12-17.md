# DataBeam Performance Audit — 2026-12-17 (all code: desktop + Android)

Scope: static audit of all shipped code — Part I: desktop app in `src/*.rs`
(~33k lines). Part II: Android app `android/app/src/main` (Kotlin, ~11k lines
in 30 files), JNI Rust `android/native/src/lib.rs`, vendored engine
`third_party/sendme/src/core/*.rs`, plus build config (`build.rs`,
`android/app/build.gradle.kts`, `scripts/*` — superficial only: build-time or
one-off code). No runtime profiling was done; every finding was verified by
reading the referenced code and tracing callers. Test code excluded.
`android/.tools/` (vendored iroh-blobs sources, caches) and `web/node_modules`
excluded as non-shipped artifacts. Supersedes the Android/engine sections of
`performance-and-duplication-audit.md` (2026-12-02); Dec-2 verdicts for Android
are rechecked in Part II.

**Overall verdict:** this codebase is already unusually performance-conscious
(repaint throttling, progress coalescing, worker offloading, bounded caches).
There is no per-byte inefficiency in the app's own data plane — croc and the
native sendme library move the bytes. The remaining problems are: one latent
100%-CPU spin, one UI-thread blocking probe, an unbounded thread pool, an
O(L²) hot text reader, and a cluster of small synchronous-write / repeat-parse
costs. Ranked below.

## Fixes applied (2026-12-19)

Implemented in the working tree on top of `8f5e0de`; every finding below now

carries a **Fix applied** note stating what changed, or that it was only
partially fixed / not fixed. Verification: desktop `cargo test --locked`
310 passed / 0 failed / 12 ignored; vendored sendme lib 52 passed / 0 failed /
2 ignored; Android `SecureStorageTest` + `RelayRecoveryTest` 42 passed /
0 failed. Bug-side counterparts are cross-referenced to
`bug-hunt-2026-12-18.md` (B1–B15).

---

## Ranked findings

### 1. HIGH (bug) — Sendme sender busy-spins at 100% CPU after event-stream disconnect

**Fix applied (2026-12-19): Fixed.** The sender's disconnected+waiting branch
now sleeps 200 ms on every pass (the loop-head cancel check stays
responsive); the receiver loop and `sendme_check_local` sleep 100 ms on
`Disconnected` instead of tight-looping on `is_finished()`. `src/backend.rs`.
See also bug-hunt B1.

- `src/backend.rs:5082-5102`, loop head at `4842-4851`.
- In broadcast (non-one-shot) mode, `RecvTimeoutError::Disconnected` sets
  `waiting_for_new_connection = true`, sleeps 200 ms once (5099) and continues.
  The next iteration calls `evt_rx.recv_timeout(150ms)` on a disconnected
  channel, which returns `Err(Disconnected)` *immediately*, hits
  `if waiting_for_new_connection { continue; }` (5089-5090) — bypassing the
  sleep — and loops forever. The `ActiveConnectionCount(0)` event that would
  clear the flag can never arrive on a dead channel. Only the cancel check at
  4843 exits.
- **Fix:** in the disconnected+waiting branch, park (sleep until cancel) or
  fail the transfer; never `continue` an immediate-error recv without blocking.
- Related smaller versions of the same pattern: receiver loop
  `backend.rs:5343-5349, 5262` and `sendme_check_local` (`5476-5509`) swallow
  `Disconnected` and only exit via `task.is_finished()` — spin bounded by task
  lifetime if the native task outlives its emitter.

### 2. HIGH — "Am I online?" probe blocks the UI thread for up to 2.5 s

**Fix applied (2026-12-19): Fixed (probe).** New
`app_update::has_internet_route_cached()`: 5 s TTL cache plus single-flight
background refresh on `spawn_worker`; the desktop `online_check` is wired to
it, so UI checks never block on the 2.5 s WAN probe. Residual:
`refresh_vpn_status()` still runs one synchronous `netdev` enumeration at
send/receive click time (tens of ms, not seconds).

- `src/app_update.rs:47-102` (`WAN_PROBE_TIMEOUT = 2_500ms`,
  `any_tcp_reachable` blocks the caller in `rx.recv_timeout`), wired as the
  synchronous `online_check` at `src/main.rs:1209` and invoked on the egui
  thread at `main.rs:5593` (send), `5855` (receive), `7170`
  (`ensure_online_for_transfer`), `7178` (`ensure_online_for_action`). The
  EazySendMe auto-retry path (`main.rs:7497-7503`) re-enters this every ~5 s.
  Just before it, `refresh_vpn_status()` (`main.rs:5591`) also runs a full
  `netdev` interface enumeration synchronously on the UI thread.
- **Impact:** up to ~2.5 s frozen UI per send/receive attempt when a route
  exists but WAN/VPN black-holes SYNs (true no-route offline is fast via the
  route short-circuit at `app_update.rs:91-96`).
- **Fix:** run the probe on a worker, cache `{online, checked_at}` (short TTL),
  read the cache in the UI checks and kick a refresh. (The same probe is used
  correctly off-thread inside `AppUpdater::check/install`.)

### 3. HIGH (hot, all Croc transfers) — byte-at-a-time reader with O(L²) rescan

**Fix applied (2026-12-19): Fixed.** `read_lines_cr_aware` rewritten on
`BufReader::with_capacity(64 KiB)` + `fill_buf()` with a scan for `\r`/`\n`;
the `(y/n)` prefilter only runs when a segment ends in `)` (suffix test, no
per-byte full-line rescan); EOF flushes any pending bare-CR line (also fixes
bug-hunt B11). `src/backend.rs`.

- `src/backend.rs:2128-2163` (`read_lines_cr_aware`).
- Reads one byte per `read()` call (`byte = [0u8; 1]`), loads an atomic cancel
  flag per byte, and once the line is ≥9 bytes, on *every* appended byte runs
  `buf.windows(5).any(|w| w.eq_ignore_ascii_case(b"(y/n)"))` — a full rescan of
  the accumulated line per byte. Every croc stdout/stderr progress line pays
  this for the whole transfer.
- **Fix:** `BufReader::with_capacity(64<<10, …)` + `fill_buf()`/`memchr` scan
  for `\r`/`\n`; for the `(y/n)` prefilter check only the last ≤5 bytes (suffix
  test), not the whole buffer.

### 4. MEDIUM-HIGH (hot) — each Croc output line is stripped/lowercased/parsed 6–9×

**Fix applied (2026-12-19): Partially fixed.** The `to_lowercase()` copies are
gone from the hot paths: backend stderr chain (`output.observe`,
`croc_line_means_*`, `is_sas_failure_line`) and the UI side (`poll_transfer`
Output arm, `update_transfer_metrics_from_log`, `croc_phase_detail`,
`is_relay_dns_failure_line`, `is_cli_progress_line`,
`is_probable_croc_text_payload_line`) now use allocation-free
`contains_ascii_case_insensitive` plus a new
`starts_with_ascii_case_insensitive` (`src/backend.rs`, `src/main.rs`).
Residual: `DATABEAM_TRANSFER_V1` JSON is still parsed twice (`observe_line`
+ `parse_croc_output`); no single-clean `Cow<str>` pipeline;
`explain_croc_failure` still lowercases (error path only).

- Stderr callback chain `src/backend.rs:3666-3782`: `croc_line_means_peer_joined`
  (strip_ansi + `to_ascii_lowercase` alloc), `croc_line_means_waiting_for_sender`
  (strip + alloc), `parse_croc_route_event`, `parse_croc_sas_event`,
  `parse_croc_sas_resume_token`, `output.observe` (strip + lowercase alloc +
  ~20 `contains` scans), `preparation_ready` (strip again),
  `transfer_watch.observe_line` (strip + unconditional lowercase alloc, even for
  JSON lines), `parse_croc_output` (strip, 3 case-insensitive window scans,
  re-extracts the code already extracted in `observe`).
  `DATABEAM_TRANSFER_V1` JSON is `serde_json::from_str`-parsed twice
  (`observe_line` at 1356 and `parse_croc_output` at 5613).
- Mirror problem on the UI side: `poll_transfer`'s `Output` arm
  (`src/main.rs:4503`) makes a `to_lowercase()` copy, then ~32 `lower.contains`
  scans over lines 4503–5503 (counted), while the helpers it calls make their
  own copies: `croc_phase_detail` (`main.rs:3172`), `update_transfer_metrics_from_log`
  (`main.rs:3606`) — i.e. ≥3 allocations + dozens of substring scans per line.
- **Fix:** clean the line once (`Cow<str>`) in the reader callback and pass it
  down; parse the JSON progress struct once and share it; replace
  `to_lowercase()` + `contains` with the existing allocation-free
  `contains_ascii_case_insensitive` (`backend.rs:5681`).

### 5. MEDIUM-HIGH — unbounded channels; receiver-side progress is unthrottled

**Fix applied (2026-12-19): Fixed (coalescing).** Receiver
`ReceiveProgress` and `ReceiveExportProgress` now coalesce sender-style at
90 ms (first event, completion, and 90 ms cadence always emitted) in
`spawn_sendme_receiver`, `src/backend.rs`. Residual: transfer channels
remain unbounded `mpsc` — no bounded `sync_channel`/drop-on-full.

- All transfer channels are unbounded `mpsc::channel()` (`backend.rs:3482`
  Croc, `4725` sender, `5205` receiver, `5424` check-local, plus the native
  event channels at `4765/5233/5445`). The receiver forwards **two** messages
  per `ReceiveProgress` event (`Progress` at 5286 + `SendmeReceiveProgress` at
  5288) with no coalescing, and formats a fresh `Output` string per
  `ReceiveExportProgress` (5322-5326) — also unthrottled (`sendme_check_local`
  same at 5488). The sender side shows the intended pattern (90 ms progress
  coalescing at 4900, 200 ms log throttle at 4911, 90 ms request lines at 4979).
  Because the UI drains at most 600–800 msgs/frame (`main.rs:4389-4399`), a
  fast native emitter grows the queue without backpressure.
- **Fix:** apply sender-style 90–200 ms coalescing to receiver progress/export
  events; consider bounded `sync_channel` with drop/coalesce-on-full for
  progress-type messages.

### 6. MEDIUM — `spawn_worker` pool is unbounded and threads never retire

**Fix applied (2026-12-19): Fixed.** `MAX_WORKER_THREADS = 64` cap (tasks
queue past the cap instead of spawning unbounded threads; covered by new
`worker_pool_caps_total_threads_and_queues_excess` test) and idle retirement
via `cv.wait_timeout(60s)` down to `MIN_WORKER_THREADS = 4`; shared tokio
`thread_keep_alive` reduced 365 days → 60 s. `src/backend.rs`. See also
bug-hunt B10. Residual: nested relay-refresh spawning not flattened (the cap
bounds it).

- `src/backend.rs:113-188`. Queue is an unbounded `VecDeque` (114); when no
  worker is sleeping, `spawn` creates a new OS thread (153-158);
  `worker_loop` parks on a condvar forever (172-188); `total_workers` only ever
  increments. Thread count therefore ratchets up to peak concurrency
  (including nested spawns: relay refresh = worker → DNS worker → 3 curl
  workers, `croc_relays.rs:778-989`; WAN probe = 6 workers per check,
  `app_update.rs:57-63`; one worker per relay probe, up to 64,
  `backend.rs:3101-3168`). Each parked thread holds a stack reservation for
  the life of the process. The no-exit intent (avoid Windows driver/TLS churn,
  comment at 191-193) is reasonable; the absence of any cap is not.
- **Fix:** cap concurrent workers and retire idle excess threads
  (`cv.wait_timeout` exit); flatten nested relay-refresh spawning.

### 7. MEDIUM — Croc receive progress: full fsync'd rewrite 1×/s for the whole transfer

**Fix applied (2026-12-19): Fixed (Croc path).** Periodic `CrocProgress`
ticks now persist via `entry.save_progress()` (`sync=false`); sync `save()`
remains for terminal transitions; `entry.code` is only cloned when it
changed. `src/croc_history.rs`. Residual: the native-receive 1 Hz
`save_progress()` still runs on the UI thread (already `sync=false` and
counters-changed-gated in `update_native_receive_entry`).

- `src/croc_history.rs:1670-1672` saves on every ≥1 s `CrocProgress` tick using
  `ReceiveEntry::save()` with `sync=true` (`croc_history.rs:520`) →
  `sync_all()` in `secure_storage.rs:56-58`, plus temp-file create + rename and
  a full serialize→AES-GCM→base64→envelope rewrite of the entry each time
  (up to 3,600 fsyncs/hour; the worker stalls inside `save()` before forwarding
  the progress event at 1674). Also `entry.code = Some(code.clone())` per event
  at 1669. The cheaper `save_progress()` (`sync=false`, used correctly by the
  native path at `main.rs:3592`, ≤1/s and counters-changed-gated at 3578)
  already exists.
- **Fix:** periodic progress → `save_progress()`; keep sync `save()` for
  terminal transitions only. Optionally 5–10 s throttle or byte-delta gate.
  Note the native path has the same 1 Hz write but on the **UI thread**
  (`main.rs:7446` → `3572-3602`, sync=false) — moving that save to a worker (or
  coalescing with the history-cache refresh) would remove a 1 Hz UI-thread
  file+encrypt+rename.

### 8. MEDIUM — settings save is a sync fsync on the UI thread; the 400 ms debounce is dead code

**Fix applied (2026-12-19): Fixed (debounce + pretty).** New
`mark_settings_dirty()` sets `settings_dirty_at` so the existing 400 ms
debounce and `Drop` flush are live; ~50 former `persist_user_settings()`
call sites converted (under `cfg(test)` it still persists immediately,
preserving synchronous test semantics); encrypted output is no longer
pretty-printed (`pretty=false`). Residual: the flush itself is still a
sync write on the UI thread; SAS-token clearing batching unchanged. See
also bug-hunt B15.

- `src/main.rs:1974-2040` (`persist_user_settings`): builds a cloned
  `UserSettings`, then `write_encrypted_json_atomic(…, sync=true, pretty=true)`
  (2036-2037) — pretty-printing an opaque encrypted file is pure waste.
  `settings_dirty_at` is checked for a 400 ms debounce at `main.rs:7351-7353`
  and flushed in `Drop`, but is **never set to `Some`** anywhere (only cleared
  at 1975; ~45 call sites write immediately). Most sites are `changed()`-guarded
  clicks, so this is per-click hitch, not a storm — but completion sequences can
  fire 2–3 persists in one frame, and the SAS checkbox first runs
  decrypt-all + per-entry sync writes (`croc_history.rs:775-808`).
- **Fix:** wire the debounce (set `settings_dirty_at` instead of writing
  directly; flush sites already exist), drop `pretty`, consider `sync=false`
  for intermediate writes with a sync flush on drop/quit; batch SAS-token
  clearing with `sync=false` off-thread.

### 9. MEDIUM — history loads decrypt *everything* on the UI thread

**Fix applied (2026-12-19): Fixed (load path).** `ensure_history_cache`
now loads receive+send entries on `spawn_worker` and delivers them over an
mpsc channel (`history_load_rx`/`history_load_in_flight`); an in-flight load
keeps rendering the stale cache, and a result for a since-changed directory
is dropped. `src/main.rs` (synchronous path retained under `cfg(test)`).
Residual: `entry.title()` still re-parses `.offer` JSON per load;
`remember_native`/`cap_*` single-entry APIs unchanged.

- `src/main.rs:2155-2172` (`ensure_history_cache`) `read_dir`s + decrypts +
  parses every receive and send JSON via `croc_history.rs:342-386`
  (`load_json_entries`), then `entry.title(directory)` per receive entry —
  for partial entries `title()` re-reads and re-parses the `.offer` JSON on
  every reload (`croc_history.rs:549-552`). Called from render paths
  (`main.rs:8229` History view, `6645` cleanup popup); while a transfer runs
  with History open it reloads ≤1/s. `remember_native` (`croc_history.rs:576`)
  decrypts all entries to find one; `cap_sends/cap_receives` decrypt both dirs
  just to evict; hourly `clear_aged_transfers` (`main.rs:2194-2231`) can run
  ~5 full scans in one frame. Default cap is 20/direction (fine), but uncapped
  if the user disables the cap.
- **Fix:** load history on `spawn_worker` (pattern already used for blob scan,
  `main.rs:2145-2149`) with channel + repaint; load only the visible tab;
  store the title with the entry instead of re-parsing offers; add
  single-entry APIs for cap/remember.

### 10. MEDIUM — DNS resolution is uncached and repeated (sometimes serially)

**Fix applied (2026-12-19): Fixed (cache).** `resolve_endpoint_addrs` now
memoizes successful results for 30 s (`DNS_ADDR_CACHE`, cleared past 256
entries); failures are not cached and still retry fresh. `src/backend.rs`.
Residual: relay-candidate resolution remains serial; DoH losers still run
to completion.

- `backend.rs:2540-2562` (`resolve_endpoint_addrs`: 2.5 s system grace, up to
  8 s budget incl. DoH fallback) has no memoization. It is re-invoked on every
  command build/retry (`default_relay` 2732-2735, `make_command` per attempt),
  inside `next_distinct_relay_candidate` which resolves candidates
  **sequentially in a loop** (4423-4429), and ad hoc at 4003/4042/4104/4140/4152.
  DoH spawns all 6 queries up front and lets losers run to completion (2408-2438).
- **Fix:** TTL cache `HashMap<String,(SocketAddr,Instant)>` (stale-on-error is
  fine given existing fallbacks); resolve candidate lists in parallel.

### 11. MEDIUM (pre-transfer) — full-tree walk for a cosmetic slug; full SHA-256 of large same-size files

**Fix applied (2026-12-19): Partially fixed.** The cosmetic slug walk is now
capped: `get_dir_size_capped` shares a 50,000-entry budget across all
top-level paths in `derive_payload_root_name`. Residual:
`without_duplicate_send_files` still fully SHA-256s every size-colliding
file sequentially before sharing (no pre-hash/parallel hashing added).

- `derive_payload_root_name` (`backend.rs:1519-1557`) calls recursive
  `get_dir_size` (5127-5147) for **every** top-level path when more than one is
  selected, solely to pick the largest item's name for the payload slug.
  `without_duplicate_send_files` (4341-4399) fully SHA-256s every size-colliding
  file sequentially before the code is announced — two 10 GB same-size files =
  20 GB read before sharing starts. The size gate (4369) and 256 KiB streaming
  buffer are already good.
- **Fix:** slug from top-level metadata only, or cap the walk; dedup via cheap
  pre-hash (size+mtime+first/last block) and full-hash only survivors, or
  parallelize on the worker pool.

### 12. MEDIUM-LOW — long waits poll instead of blocking

**Fix applied (2026-12-19): Partially fixed.** The disconnect spins are gone
(finding 1 parks), but the general poll loops remain: blocking `recv()`
with a cancel wake-up channel was not implemented, and
`SENDME_RECEIVE_LOCK` still holds a pool worker for the whole receive.

- Croc wait/rotate: `try_wait()` + `sleep(40ms)` (`backend.rs:3800-3865`, with
  two `transfer_watch` lock acquisitions per iteration) for what can be an
  indefinite "waiting for sender" (it does use blocking `wait()` when rotation
  is off, 3870-3872). Sendme sender `recv_timeout(150ms)` forever in
  broadcast-idle (4851); receiver 100 ms timeout + `is_finished()` poll for the
  whole transfer (5262, 5347); preparation 50 ms (4788). Individually cheap,
  but they prevent idle sleep for hours-long waits.
- **Fix:** blocking `recv()` with a cancel wake-up channel.
- Related: `SENDME_RECEIVE_LOCK` (`backend.rs:1513`) is held for the entire
  receive (5216→end); a second receive blocks a never-exiting pool worker in
  `lock()` before it can even send `Started` (5223). Serialize via a queued
  status instead of occupying a pool thread.

### 13. MEDIUM-LOW — per-frame UI work: blob-dir walk every 2 s; review files read every frame

**Fix applied (2026-12-19): Partially fixed.** `pending_review` is now
probed at ≤1 Hz via a 1 s `pending_review_cache` (was every frame) in the
tray-restore check. Residual: the EasySendMe blob-directory size walk is
still synchronous on the UI thread (2 s cache granularity unchanged).

- EasySendMe receive widget synchronously walks the blob directory on the UI
  thread every 2 s (`main.rs:9682-9688`, cached only to 2 s granularity);
  `get_sendme_blob_directory_size` is a recursive `read_dir`+`metadata` walk
  whose cost grows with chunk count.
- While a Croc review is pending, `main.rs:7521-7525` calls
  `croc_history::pending_review` **every frame** (10 Hz while running), which
  opens/parses the `.offer.review` JSON and reads the `.offer.decision` file
  (`croc_history.rs:459-473`). Same in `show_croc_history` at 8480.
- **Fix:** compute blob size on a worker with the existing 2 s cadence; poll
  `pending_review` at ≤1 Hz or watch mtimes.

### 14. LOW — allocation churn in log rendering and relay checks

**Fix applied (2026-12-19): Partially fixed.** `log_area` color selection is
allocation-free case-insensitive matching on the borrowed line
(`src/widgets.rs`); `is_known_public_relay` borrows the pool under the read
lock instead of deep-cloning both pools per call (`src/croc_relays.rs`).
Residual: all 200 log labels are still laid out (`show_viewport` not
adopted), and per-relay normalization in `is_known_public_relay_in_pool`
still allocates.

- `widgets.rs:455-488` (`log_area`): per frame, for up to 200 lines it allocates
  a `to_lowercase()` copy of each line (471) just to pick a color, and lays out
  all 200 labels although ~6 fit the 120 px viewport (plain `ScrollArea::show`,
  not `show_viewport`). At 10 fps while running that's ~2,000 allocations/s.
  Fix: case-insensitive contains on the borrowed string; `show_viewport` or
  last-N-visible rendering.
- `croc_relays.rs:604-609`: `current_pool()` deep-clones both pools (≤72
  strings) per call; Settings calls `is_known_public_relay` per saved relay per
  frame (`main.rs:6411`), each also allocating a normalized `String` per known
  relay (`croc_relays.rs:241-244`). Fix: borrow API under the read lock /
  revision-keyed normalized `HashSet`.
- `transfer_log` eviction `drain(0..100)` (`main.rs:4613, 5418`) memmoves up to
  400 `String`s every 100 lines — negligible, noted for completeness. The cap
  itself (500) is good.

### 15. LOW — `secure_storage`: syscalls before the cache, lock held across keychain, double JSON parse

**Fix applied (2026-12-19): Fixed.** Cache fast-path runs before any
create/permissions/canonicalize syscall; per-directory load locks
(`KEY_LOAD_LOCKS`) replace holding the global cache mutex across platform
key loading (double-checked insert); `try_parse_envelope_checked` now
byte-scans for `"databeam_enc"` and parses the envelope directly with
`from_slice` — no `serde_json::Value` DOM. Residual: failed key loads are
still not negative-cached. See also bug-hunt B7/B8/B13.

- `master_key_for_dir` (`secure_storage.rs:197-216`) runs `create_dir_all` +
  unix `set_permissions` and a `fs::canonicalize` **before** the cache lookup
  on every call (and canonicalizes twice on a miss); `write_bytes_atomic`
  (46-66) repeats `create_dir_all`/`set_permissions` per write. Fast-path the
  cache before any syscall.
- The `KEY_CACHE` mutex is held across `load_or_create_platform_key` (207-215):
  DPAPI, macOS Keychain IPC, or Linux D-Bus secret-service with a 10 s timeout
  (`554-570`). Failures are never cached, so a locked keyring is retried in
  full on every subsequent call (combined with finding 7: once per second).
  Fix: drop lock before load + double-checked insert; negative-cache with TTL.
- `try_parse_envelope_checked` (122-148) parses the whole file into a
  `serde_json::Value` DOM, then `from_value` re-clones the strings, then the
  plaintext is parsed again — 2–3 parses per read (for the up-to-8 MiB received
  -text files that's an ~11 MB base64 DOM per view). Fix: probe with a minimal
  struct (serde skips unknown fields without DOM) or byte-scan for
  `"databeam_enc"` (already the fallback at 417-419), then parse the envelope
  directly.

### 16. LOW — monitor/background nits (all verified, all small)

**Fix applied (2026-12-19): Partially fixed.** Flatpak support was then
removed entirely (the earlier `OnceLock` caching of `managed_by_flatpak()`
is superseded): the function, its updater guards in `check`/`install`/`poll`,
the footer "Flatpak" label, and the separate Flatpak single-instance/
activation names are deleted — Linux is AppImage-only (since v0.7.3), so a
stranded old Flatpak install can no longer be detected or special-cased.
The Linux theme host query is bounded by a 2 s deadline with
kill-on-timeout (`src/theme.rs`).
Residual (unchanged): 3 s VPN full-interface enumeration and re-lowercasing
in `vpn.rs`, per-frame clone/lock in `poll_vpn_check`, Linux tray startup
sleep-poll, `%TEMP%` scan on sender completion, relay-refresh
fan-out/`sha256_mod` rehashing.

- **VPN probe every 3 s** (`vpn.rs:279-285`, `main.rs:318`): full
  `netdev::get_interfaces()` + per-interface lowercased Strings/sorted IP vecs,
  then `is_vpn_candidate`/`detect_network_snapshot` **re-lowercase and
  `format!`** strings that were already lowercased (vpn.rs:183-188, 244-254).
  ~1,200 enumerations/hour of visible idle. `poll_vpn_check` also locks a mutex
  and clones 3 `Arc`s + the egui `Context` every frame (`main.rs:818-824`).
  Fix: reuse already-lowercased fields as `&str`; 10–30 s idle interval;
  atomic dirty flag.
- **`managed_by_flatpak()` stats the filesystem every frame on Linux**
  (`app_update.rs:104-107`, called from `poll` every frame and the footer at
  `main.rs:7581`). Cache in a `OnceLock<bool>` (no-op cost on Windows/macOS due
  to `cfg!` short-circuit).
- **Linux theme probe has no timeout** (`theme.rs:386` `Command::output()`;
  busctl→gdbus→gsettings chain, 396-461) and `ensure_started` blocks the UI
  thread up to 80 ms once (`theme.rs:644`). Bound each query like
  `tray.rs:48-72` already does; drop the 80 ms wait (worker already repaints).
- **Tray startup probe**: 10 ms `sleep` poll for up to 750 ms on the main
  thread, Linux-only one-shot (`tray.rs:48-72`). `debug_log` (188-207) opens/
  appends per call with no rotation — opt-in and release-disabled, fine.
- **`dir_size_capped` depth 64, no entry cap** (`main.rs:11593-11609`), one
  pool task per dropped directory (`2676-2679`); `add_paths` clones all existing
  paths into a `HashSet` per call (2657-2658, trivial at UI scale).
- **Sender completion scans all of `%TEMP%`** (`backend.rs:5168-5190`) on every
  finish. Track created artifact dirs instead.
- **Relay refresh fan-out**: 3 racing DoH curls + manifest per refresh; losers
  run to their 15 s timeout (`croc_relays.rs:802-847`); repeats every 5 min
  during outages. `sha256_mod` re-hashes per compat size — up to ~250k short
  digests worst-case per code generation (`croc_relays.rs:431-463`,
  worker-side only). Both bounded and infrequent.

---

## Already done well (keep)

- **Repaint discipline**: `active_ui_repaint_delay` (`main.rs:6793-6815`) —
  100 ms while transferring, 300 ms waiting-for-peer, 500 ms hidden, none idle;
  hidden/minimized UI returns before widget rendering (`7561-7564`). Background
  workers use send-then-`request_repaint` exactly once.
- **Progress throttling where it was applied**: sender 90 ms coalesce +
  monotonic max, 200 ms upload logs, 90 ms request lines, receiver log lines
  200 ms (`backend.rs:1821-1826, 4900-4921, 4979, 5295`). UI consumer caps
  drain at 600–800 msgs/frame.
- **Monitors are properly backoff**ed: relay pool 6 h/5 min retry with
  persisted `checked_at`, updater 3 h with `next_check` set before spawning,
  troubleshoot 30 min with 5 s/15 s/1 MiB-bounded curl, VPN thread parked on a
  condvar with zero polling when hidden-and-idle, theme monitor coalesced via
  `sync_channel(1)` and repaint-on-change only, blob scans on workers.
- **Bounded everything user-facing**: `transfer_log` capped at 500, log render
  capped at 200 lines, relay pools capped (64/8, 16 KiB manifest), history
  capped at 20/direction by default, received text capped at 8 MiB in its own
  file (not re-encrypted per progress tick).
- **Streaming where it matters**: `file_sha256` 64 KiB (backend.rs:264-275),
  dedup hashing 256 KiB gated by size collision, updater download hash 64 KiB,
  QR texture cached by (code, scale) (`main.rs:10616-10653`), `strip_ansi`
  returns borrowed `Cow` on clean lines, master key cached (DPAPI/Keychain not
  per-op), shared 4-thread Tokio runtime via `OnceLock`.
- Release profile is sane: `opt-level=3`, LTO, `codegen-units=1`, strip
  (`Cargo.toml:61-66`).
- Explicit non-findings: per-byte hex `format!` at `backend.rs:275,293` is 32
  allocations once per cold startup check — negligible. `sender` temp-scan and
  `install.rs` re-hashes are one-off, off-thread, security-motivated.

## Fixed since the 2026-12-02 audit (spot-check)

History page no longer decrypts per frame (dirty-flag cache + 1 s throttle,
`main.rs:2155`); blob-dir size has a 2 s cache (9687 — still on UI thread, see
finding 13); `can_change_code` result is cached per entry (`main.rs:8517-8524`);
hidden UI skips widget rendering. The remaining items from that audit in this
area are findings 9 and 13 above (off-thread + cadence, not caching).

## Suggested fix order

1. Spin fix (finding 1) — a few lines, removes a 100%-CPU hang.
2. Async cached online/VPN checks (2) — removes the only multi-second UI freeze.
3. Reader rewrite `fill_buf` + suffix prefilter (3), single-clean/single-parse
   pipeline (4).
4. Receiver progress coalescing (5); worker-pool cap + retirement (6).
5. `save()`→`save_progress()` for periodic writes (7); wire settings debounce,
   drop pretty (8).
6. History load off-thread (9); then the LOW cluster (14–16) opportunistically.

---

# Part II — Android + vendored sendme engine

Scope: `android/app/src/main` Kotlin (30 files, ~11k lines; largest:
`MainActivity.kt` 3005, `TransferService.kt` 1780, `RelayRecovery.kt` 1115,
`TransferCleanup.kt` 817, `AppSettings.kt` 504), JNI Rust
`android/native/src/lib.rs` (746), vendored `third_party/sendme/src/core/*`
(receive/send/storage/network/sender_progress). Tests excluded.

## Dec-2 Android verdicts (rechecked 2026-12-17)

| Dec-2 problem | Status |
|---|---|
| Dead `state["log"]` (~18 KB) persisted per line with `commit()` | **Partially fixed.** Cap now 4096 chars, `apply()` not `commit()` — but still no reader anywhere in `app/src/main`, still persisted per line, now paying full serialize + AES-GCM encrypt + Base64 per line, and inflating every other state persist/parse/clone by up to 4 KB. See A5. |
| `NativeBridge.poll()` every 300 ms during Croc transfers | **Fixed.** Guarded by mode (`TransferService.kt:216`). Residual: the 300 ms runnable still ticks during Croc for the 1 Hz checkpoint; EasySendMe still polls JNI during its Croc ticket phase. |
| History/blob disk scans on UI thread per frame | **Partially fixed.** History has a signature guard and blob size a cache, but the history *load* still precedes the signature check (A1), and render still re-parses state 3–4×/tick (A2). Desktop equivalents fixed — see Part I. |
| SAF N+1/O(N²), 3× full-file copies, double SHA-256 | **Mixed.** Copies mostly fixed (2× writes typical Sendme/Easy receive, 0 copies Croc-direct MediaStore, 3× only on TryReference→Copy fallback). SAF per-file parent listing still O(N²) at file creation (A11). Double SHA-256 still present: 2 hash-reads/file happy path, 4 on retry, up to 6 in legacy scan (A10). |

Tick architecture (verified): `MainActivity` Handler ticker re-posts every
500 ms while resumed (`MainActivity.kt:193,2993,3003`); `TransferService`
poll Runnable on the **main looper** re-posts every 300 ms while busy
(`TransferService.kt:186,212,290`); network-watch and retained-resume
watchdogs also run on main at 500 ms. So during a transfer the main thread
is doing JNI poll + JSON parse (300 ms), render (500 ms), and 1 Hz
persist/checkpoint/notification work — see A1–A3, A9.

## Ranked findings (Android)

### A1. HIGH — History tab: full disk load + parse on main thread per changed tick

**Fix applied (2026-12-19): Partially fixed.** A cheap stat signature now
gates the load: `TransferCleanup.historyStamp()` (record names + lengths +
mtimes) is computed first, and an unchanged stamp with the same
direction/filters/busy returns without touching disk
(`MainActivity.refreshHistoryPanel`). Residual: when the stamp does change,
records are still read/decrypted/parsed on the main thread (off-main load
and `hasSavedData` caching not implemented).

- `MainActivity.kt:2205` loads all records before the signature check at
  `:2210-2221` (verified). Load cost in `TransferCleanup.kt:307-348`:
  `listFiles()` (308), `readText()` every `*.json` record (314 — before the
  cache compare at 322), `JSONObject(json)` parse for every record even on
  cache hit (338), plus its own `TransferService.state()` (483). Per-entry
  receive filter reaches `ReceiveCache.hasSavedData` (`TransferCleanup.kt:
  160-164,478-481` → `ReceiveCache.kt:9-17`): JNI `NativeBridge.hash` +
  `canonicalFile` + `listFiles()` of blob root **per entry**.
- Frequency nuance (verified in `render()` 2759-2762): unchanged-state ticks
  early-return before `refreshHistoryPanel`, so this bites on *changed*
  ticks — which during a transfer is effectively every 500 ms–1 s tick, and
  every forced refresh. When it does run, signature includes `done`/
  `updatedAt`/`busy`, so the guard also fails during transfers →
  `historyList.removeAllViews()` + full card rebuild each tick (2223ff).
  Scales with record count; cap defaults 20+20 but can be set Off.
- **Fix:** mtime/length-keyed parse cache (skip `readText` when unchanged);
  compute signature from mtimes/version counter before loading; load on a
  `Thread{}` (pattern exists at `MainActivity.kt:2318,2425`); cache
  `hasSavedData` results.

### A2. HIGH — `state()` JSON re-parse ×3–4 + full serialize per 500 ms tick

**Fix applied (2026-12-19): Fixed.** `state()` caches the *parsed* template
JSONObject keyed by the stored ciphertext (`lastParsedStateRaw`/
`lastParsedState`); callers treat it read-only and the getter's transitions
clone before mutating. `lockConfiguration()`/`updateValidationAndPrimary()`
now thread the already-fetched snapshot through instead of re-parsing, so a
changed tick hits the template rather than re-parsing 3–4×.
`TransferService.kt`, `MainActivity.kt`.

- `TransferService.kt:59-70`: decrypt result is cached (66-67) but every
  call still executes `JSONObject(cached)` (70) — full re-parse of state
  incl. 4 KB log + per-file maps. `render()` then re-serializes with
  `s.toString()` for equality (2759). Changed tick parses at least 3×:
  render 2742, `updateVpnBadges()` 2942, and `lockConfiguration()→
  updateValidationAndPrimary()→configurationLocked()` no-arg default param
  (2829→948→907→919; 34 no-arg call sites in file); 4th on History tab via
  `TransferCleanup.kt:483`. Unchanged tick still pays 2 parses + serialize.
- **Fix:** cache the *parsed* snapshot in `state()` (invalidate on save);
  thread the already-fetched `s` through `updateVpnBadges(s)` /
  `updateValidationAndPrimary(s)`; use a revision/`updatedAt` field for
  change detection instead of serialize+compare.

### A3. HIGH — 1 Hz Croc checkpoint on main thread: `commit()` + encrypt + record `fd.sync()`, under the service monitor

**Fix applied (2026-12-19): Fixed.** `checkpointCroc()` now snapshots state
string + revision under the lock, then runs encrypt + `commit()` +
`TransferCleanup.record()` on a single-thread daemon `checkpointExecutor` —
never on the main/stderr thread — throttled to 500 ms (`force=true` kept for
the staged-export transition). `TransferService.kt`.

- Poll (main) every ≥1000 ms while busy enters `synchronized(this)` (275);
  Croc receive with payload names calls `checkpointCroc()` (283-284) =
  `synchronized{ persist(); TransferCleanup.record() }` (878-880).
  `persist()` defaults `sync=true` → `saveState` → `editor.commit()` (42),
  and `record()` → encrypt + temp-file write + `fos.fd.sync()` + rename
  (`TransferCleanup.kt:189-209`). Pre-offer path is `persist(sync=false)`
  1 Hz instead (285).
- **Impact:** multi-ms–tens-of-ms main stalls/second for the whole receive;
  also extends monitor hold, blocking stderr progress thread (1471),
  network callback, and pause/resume/stop intents. Watchdogs share the
  looper, so deadlines slip too.
- **Fix:** checkpoint from job thread / latest-wins persist executor, never
  main; snapshot under lock, encrypt+IO outside (A6); throttle `record()`
  to transitions + ~5 s; `apply()` for frequent path, `commit()`/sync only
  for discrete durable transitions.

### A4. HIGH — Per-file checkpoints in prepare/publish: O(N²) serialize+encrypt, 2 fsyncs/file

**Fix applied (2026-12-19): Fixed (throttled).** All `checkpointCroc()` call
sites (prepare rows, publish callbacks, resetRevision) now funnel through
the 500 ms-throttled off-thread checkpoint from A3, so per-file bursts
coalesce and superseded snapshots are dropped by the revision guard.
Residual: callbacks still clone whole published/pending maps before the
checkpoint, no append-only row journal, and staging `copying()` still
persists synchronously per provider file.

- `CrocDownloads.prepare` calls `store()` after **every** MediaStore row
  (`CrocDownloads.kt:74-75`) → callback `checkpointCroc()` per file
  (`TransferService.kt:1441-1444`, on Croc **stderr thread** during offer
  gate); `resetRevision` per deleted file (149-150 → 1334-1337); publish
  callbacks `checkpointCroc()`/`persist()` (sync) per file *and* per
  directory (634-640, job thread); staging `copying()` → sync `persist()`
  per provider file (775 → `OutgoingSources.kt:139`). 20 `checkpointCroc()`
  call sites total (grep-verified). Each copies the whole published/crocPending
  map (`JSONObject(published.toString())` 637-640 etc.) — maps grow O(N), so
  total bytes rewritten is O(N²) with ~2 fsyncs/file. Illustrative: 1000 files
  → order 50–100 MB rewritten, ~2000 fsyncs, plus stderr pipe backpressure
  during the offer gate.
- Counter-pattern already in tree: `CrocDownloads.moveOut` persists once
  before its loop (186), `publish` has no per-file store (89-114).
- **Fix:** batch checkpoints (every 25–50 files or 250–500 ms, + phase end);
  append-only row journal for prepare durability; delta-only callback
  payloads instead of whole-map clones.

### A5. HIGH — `log()` re-encrypts entire persisted state per log line; payload is dead

**Fix applied (2026-12-19): Fixed.** `log()` is Logcat-only — it no longer
appends to `state["log"]` or persists per line — and `saveState()` strips
any legacy `"log"` key from snapshots before serialize, so the dead payload
also stops inflating every other persist/parse. `TransferService.kt`.

- `@Synchronized log()` (1718-1720): appends to `state["log"]` (cap 4096,
  3 string copies/call) + `persist(sync=false)` → `saveState` (36-46):
  `state.toString()` + `SecureStorage.encryptString` (~5 full-state copies:
  UTF-8, Cipher, IV, doFinal, Base64, envelope JSON) + `apply()` under
  `stateCacheLock`. Callers: every non-progress native event in poll
  (264-268, **main thread**, batched per 300 ms poll — Rust emits WARN for
  all targets + INFO for sendme/iroh, bursty during relay probing:
  `android/native/src/lib.rs:55-99`) and every unrecognized Croc stderr line
  (1530, stderr thread). No reader of `state["log"]` exists in `app/src/main`
  (only writer 1720, removals at 811 and `MainActivity.kt:2711`).
- **Fix:** remove `log` from persisted state (in-memory ring buffer/Logcat
  only); if a trail is needed, flush buffered lines in the 1 Hz checkpoint
  and strip before serialization.

### A6. HIGH — Service monitor held across encrypt + commit + record fsync + notification build

**Fix applied (2026-12-19): Partially fixed.** `update()` now snapshots the
state string under the lock and performs `TransferCleanup.record()` +
notification outside the service monitor. Residual: `persist()`'s
serialize + encrypt + commit still execute inside the `@Synchronized`
`persist()` (also invoked under the lock by `update()`); a full
snapshot-outside-lock persist pipeline was not implemented. The B5 revision
guard additionally makes out-of-order commits safe.

- `persist()`/`log()`/`update()` are `@Synchronized` (1718-1728). `update()`
  inside the monitor: `persist()` (encrypt+`commit()`), `TransferCleanup.
  record(JSONObject(state.toString()))` (1724 — clone + encrypt + `fd.sync()`),
  `notification()` (clone + binder notify, 1733). `update()` is called from
  main-thread intent paths (pause/resume/stop 344,360,396). `saveState` also
  holds `stateCacheLock` across `commit()` (40-46), blocking `state()` cache
  hits. Correct pattern exists nearby: SAS/partial latches await outside the
  monitor (1283-1295), `waitFor()`/JNI `run()` outside (843,1552), encrypt
  outside `stateCacheLock` (37-40).
- **Fix:** snapshot under lock (string/field copies), release, then
  encrypt/commit/record/notify outside; replace `@Synchronized` methods
  with short locked sections + out-of-lock persist pipeline.

### A7. MEDIUM-HIGH — Croc `observe()`: per-line persist (unthrottled) + multi-pass reparse

**Fix applied (2026-12-19): Fixed (persist throttle).** The six
telemetry/route/phase/percent early-return persists in `observe()` now go
through `persistObserveThrottled()` (250 ms gate); in-memory state still
updates under the lock every line, and the 1 Hz poll/checkpoint flushes the
latest snapshot. The offer-gate persist before writing the gate command
stays synchronous. Residual: the multi-pass parsing (`crocPhase`/`croc`/
route/percent re-parses per line) is unchanged.

- Early-return branches call `persist(sync=false)` per telemetry/route/
  phase/percent/VPN line (1259,1501,1509-1520) — full encrypt per line on
  stderr thread, made redundant by the 1 Hz checkpoint. Per line parsing:
  `ProgressEvents.crocPhase` (1185; ANSI regex replace + trim + lowercase +
  nested `TransferRoute.croc`, `ProgressEvents.kt:62-72`), then
  `ProgressEvents.croc` full `JSONObject` parse (1470, again 1503),
  `TransferRoute.crocEvent`+`croc` (1508,1511), `crocPhase` again
  (1513/1515), percent regex (1519), fresh timing JSONObject per line (1498).
- **Fix:** update memory under brief lock, persist only via throttled
  checkpoint (dirty-flag + ≥250–1000 ms gate); single-dispatch parse
  (`startsWith("DATABEAM_")` first, compute phase/route/telemetry once).

### A8. MEDIUM — `lockConfiguration()` tree walk + revalidation every changed tick

**Fix applied (2026-12-19): Fixed.** `lockConfiguration()` early-outs when
the locked state is unchanged (`lastAppliedLocked`): the panel tree walk is
skipped while a transfer holds `locked` constant, validation still runs,
and the already-fetched snapshot is threaded through
(`updateValidationAndPrimary(state)`). `MainActivity.kt`.

- `render()` 2828-2829 → 944-955: recursively assigns `isEnabled`/`alpha`
  over engine/send/receive panels (920-923) + all `settingsConfiguration`
  views (949), unconditionally; calls `updateValidationAndPrimary()` (948)
  re-reading/trimming/`codePointCount`-scanning both EditTexts (+EasySendMe
  code normalization 867-894) and the extra `state()` parse (A2). During a
  running transfer `locked` is constantly true → pure churn at 2 Hz.
- **Fix:** early-return when `locked == lastLocked`; pass `s` through; cache
  validation keyed by (mode, code fields).

### A9. MEDIUM — `notification()` deep-clone + PendingIntent rebuild + binder notify at 1 Hz, unconditional

**Fix applied (2026-12-19): Fixed (notify dedup).** New `notifyTransfer()`
keys on title|sub-text|text (`lastNotifiedContent`) and skips the binder
`notify()` entirely when unchanged; the 1 Hz poll path uses it. Residual:
`notification()` still deep-clones state and rebuilds both PendingIntents
per call (now only paid when content actually changes).

- `notification()` (1730-1746): `JSONObject(state.toString())` clone (1733),
  two `PendingIntent` recreations (1731-1732), allocation lists/formats
  (1736-1740). Poll calls it every ≥1000 ms while busy with no
  unchanged-check (272-287) — identical notifications re-notified 1×/s even
  idle-waiting. Outside state lock in poll (good); inside monitor via
  `update()` (bad, A6).
- **Fix:** cache last content summary, skip `notify()` when unchanged; read
  fields under lock instead of cloning whole JSONObject; hoist PendingIntents.

### A10. MEDIUM — SHA-256 verify duplication: 2 hash-reads/file happy, 4 retry, up to 6 legacy scan

**Fix applied (2026-12-19): Not fixed.** Publish still hashes local +
exported copies (2 reads happy path, more on retry/legacy), the copy loop
still hashes nothing, and `saved()` still re-verifies. Deferred: the
hash-during-copy + stored-digest redesign needs on-device publish-path
verification. (The record writes it performs did get the cross-platform
atomic-move fix — see A13/B13 in the bug report.)

- Verify hashes local file **and** exported URI (`TransferCleanup.kt:
  705-730` via `saved()` 731-734); copy loop itself hashes nothing
  (`Storage.kt:74-83,202-205`). Retry/resume: `publishDownloads.matches()`
  hashes already-published files (188) then `saved()` re-verifies = 4
  hash-reads/file. Legacy: `migratePublished` hash (751) + `scan` verify
  (781) + `saved()` verify (782→733) = up to 6, plus per-file MediaStore
  query (750). `saved()` also encrypts+writes record twice (734,739).
- **Fix:** hash during publish copy, store digest in record, verify by
  size+digest without re-read; pass verified-flag scan→saved.

### A11. MEDIUM — SAF `createFresh` lists whole parent folder per file (O(N²)); resume scan is O(history×files)

**Fix applied (2026-12-19): Partially fixed.** `Storage.createFresh` now
uses a per-parent listing snapshot with a 5 s TTL; names created through it
are appended to the snapshot, so a publish burst shares one parent query
instead of one per file (SAF providers uniquify on `createDocument`
conflicts, so a briefly stale snapshot cannot overwrite an existing file),
and the result-URI collision check runs against the snapshot. Residual:
`matchingPartialCroc`'s O(history × offer-files) resume scan unchanged.

- `Storage.createFresh` → `children()` full parent query + name-set build
  per file (26-32); `publishTree` per file (72). ~1000 files ≈ 1000 queries,
  ~500k rows materialized. Directory traversal is cached (50-55), wrapper
  naming already snapshots once (95-127) — file creation just doesn't use
  that pattern. SAF/custom-folder only (MediaStore inserts directly, 200).
- `matchingPartialCroc` (`TransferCleanup.kt:533-552`, called 1356): per
  history entry receipt `readText`+parse (539) + per-file MediaStore query
  + stat/lstat (`StorageSpace.kt:58-83`) — O(history × offer files) before
  resume can start, on transfer thread.
- **Fix:** snapshot parent listing once per publish (reuse 95-111 pattern),
  add names to snapshot; batch/stat-once resume checks; mtime-cache receipts.

### A12. MEDIUM — Per-keystroke encrypted settings write; AppSettings copies map before cache check

**Fix applied (2026-12-19): Fixed.** Send-code persistence is debounced
400 ms (`sendCodeSaveRunnable`, flushed in `onPause` via
`flushPendingSendCodeSave()`) instead of encrypt+write per keystroke on
main; `AppSettings.readStoreState` checks the ciphertext cache before
touching `p.all` (legacy-key scan now runs only on a cache miss).
`MainActivity.kt`, `AppSettings.kt`.

- Send-code watcher calls `AppSettings.setCode()` per character
  (`MainActivity.kt:604`) → `@Synchronized readStoreState` incl. `p.all`
  full-map copy (`AppSettings.kt:69`, evaluated *before* cache-hit check at
  66-99), `JSONObject(store.toString())` clone (119), second clone in
  `writeStore` (105), `encryptString` whole store (106), prefs rewrite —
  on main, per keystroke. Any-field text change also triggers `state()`
  re-parse via watchers→`updateValidationAndPrimary→configurationLocked()`
  (608,655,838). Several getters/tick also pay `p.all` copy
  (`recent()` ×2 at 2810-2811). Writes stringify twice (104-122).
- **Fix:** debounce persistence 300–500 ms or persist on pause/launch
  (launch already reads field at 2017); cache-check before touching `p.all`
  (legacy migration once).

### A13. MEDIUM — Per-tick unconditional `setText`, unbounded payload join, received-text rescan+hash

**Fix applied (2026-12-19): Fixed.** Detail text truncates payload names
to 6 + "… and N more"; `setTextIfChanged()` guards detail/ticket/
receivedText/transferDirection assignments; the received-text token scan +
JNI `hash()` only re-runs when the text changed
(`lastScannedReceivedText`); the browser-send URL is cached keyed by
(value|mode|browserSend|relay|vpn). `MainActivity.kt`.

- Every changed tick: joins **all** `payloadNames` (2821) into one unbounded
  `TextView` `detail` (692, no truncation — contrast `sendHistoryTitle`
  "+N more" at 2190), rebuilds detail via list/filter/join (2823-2824);
  assigns `ticket` (2838-2842), `receivedText` full text (2852),
  `transferDirection` (2806), `clearTransferNote` (2836) unconditionally.
- `detectedTextTicket` (2854): splits entire received text, trim-alloc per
  token, JNI `NativeBridge.hash()` per `blob*` candidate — every changed
  tick even if text unchanged. No caching.
- Browser-send URL rebuilt per tick: SHA-256 + per-byte `String.format`
  (`QrSharing.kt:26,31-36` via 2839→1963-1968) + extra VPN Binder call.
- **Fix:** truncate names in detail; compare-before-assign; cache scanned
  text hash; cache URL keyed by (code, relay, vpn) — `codeRevision` tracking
  exists at 2850.

### A14. MEDIUM — No RecyclerView: unbounded LinearLayout lists fully rebuilt

**Fix applied (2026-12-19): Not fixed.** History/selection lists still
rebuild fully (`removeAllViews()` + fresh drawables/formatters per entry);
no RecyclerView/diffing, drawable memoization, or shared `DateFormat`
added. Deferred as a large UI refactor needing on-device regression
testing. (The A1 stamp gate does stop the rebuild on unchanged ticks.)

- History `historyList` (762-765) and selection `selectionList` (539) in a
  single ScrollView; rebuilds `removeAllViews()` + 5–8 views/entry, fresh
  `GradientDrawable` per `rounded()` call (265; 32 call sites), fresh
  `DateFormat.getDateTimeInstance()` per timestamped entry (2272, 2410) —
  all measured/drawn off-screen. `refreshSelection()` (964-976) rebuilds
  3 views/source per add/remove/accent change; display names via
  `contentResolver.query` (`Storage.kt:134`) on main (cached via
  `restartedNames.getOrPut` 956, invalidated on add/remove/complete 2891,
  2781, 2112). `updatePanels()` (1697-1760) allocates new drawables ×5 tabs
  + switch buttons on every call regardless of change, and `recent()` can
  block on wordlist latch via `isRandomCode→awaitWordsLoaded()`
  (`AppSettings.kt:488-492` → `RelayRecovery.kt:194-195`) — latent startup
  main stall.
- **Fix:** RecyclerView+diffing; shared DateFormat; memoized drawables;
  non-blocking word check on UI path; cache `recent()` lists.

### A15. MEDIUM — Interaction-time main-thread IO/SAF cluster; poll/watchdog cadence in indefinite waits

**Fix applied (2026-12-19): Partially fixed.** The TransferService poll now
backs off 300 ms → 1000 ms while the phase is `Waiting…` (300 ms retained
while actively transferring), so indefinite waiting-for-peer phases no
longer tick at 3.3 Hz per runnable. Residual: click-time main-thread IO
(resend source checks, persistable-permission/canonicalFile work, StatFs
destination inspect, resume-receipt reads, SAF folder listing, sync
`ensureCompatEpoch` in `onCreate`) still runs on main; network-watch
cadence unchanged.

- One-off hitches on main at click time: resend source checks
  `canRead`/query/`openAssetFileDescriptor` per source (2070-2104);
  `takePersistableUriPermission` per URI + up to 4× `canonicalFile`/URI
  (2892,2920,2895-2905); `StorageSpace.inspectDestination` StatFs/fstatvfs
  (1025-1026, `StorageSpace.kt:22-56`, inspected twice at 101);
  `showCrocResume` receipt `readText`+parse + `JSONObject(entry.toString())`
  clones (2495-2538); `start()` `writeText` for text >8192 (2715-2716);
  `openDownloadFolder` SAF `children()` listing (2873-2875);
  `onCreate` sync `ensureCompatEpoch` (363; compat-break path = recursive
  deletes + full records scan 424-449 — one-time upgrade ANR risk).
  Move to existing `Thread{}` pattern (752,2318,2425…).
- Cadence: poll 300 ms main (212-292: mode read, JNI poll + `JSONArray`
  parse even when empty in non-Croc 216, 1 Hz branch does prefs read +
  checkpoint + persist + notify regardless of change, 272-288);
  `networkWatchRunnable` 500 ms main during Croc attempts (1137-1174);
  retained-resume watchdog 500 ms (306-343, state-bounded, fine).
  Indefinite waiting-for-peer phases (EasySendMe send serves until
  cancelled) tick at 3.3+2 Hz forever, preventing deep idle. Job-thread
  `sleep(100)` ticket poll (516-528) and `sleep(50)` ≤1.5 s cooldown
  (1081-1083) are brief/acceptable.
- **Fix:** back off poll when idle/no events (300 ms → 1–2 s), dirty-gate
  1 Hz branch, fold network-watch into poll tick; off-thread the click IO.

### A16. MEDIUM-LOW — State growth, record re-reads, relay DNS, duplicate walks

**Fix applied (2026-12-19): Partially fixed.** `sha256Mod` re-digestion is
gone: one `sha256Digest(code)` per code, folded for every modulus
(`modFromDigest`), with codegen loops reusing a single digest per candidate
(`RelayRecovery.kt`). Residual (unchanged): transient state fields retained
and whole-state clones in publish/prepare callbacks, `readText()` before
the record-cache compare, thread-per-resolve RelayDns with no host cache
and fresh DoH pools, and the duplicate tree walks.

- State retains `payloadNames`/`uris`/`published*`/`crocPending` maps and
  full send `text` (418,506); `JSONObject(state.toString())` clones at
  489,566,591,601-602,642,715,809-810,1724,1733 — several per-file in
  publish/prepare callbacks. O(N) state × O(N) clones = A4's quadratic term,
  and inflates every A2/A3/A5 cost. Strip transient fields before persist.
- `TransferCleanup.readRecordsWithUnreadable`: `readText()` before cache
  check (314) saves decrypt only, not IO; JSON re-parse regardless (338).
  One scan loads records ~4× (283,253→304,765,671-673/812); `discardReceive`
  loads all to find one id (590).
- `RelayDns.resolveHost`: thread-per-resolve + 25 ms sleep-poll of
  `AtomicReference` (152-191); DoH fallback fresh 6-thread pool per lookup
  (104-135); no host cache — every `healthy()` sweep (new pool + 50 ms
  sleep-poll, `RelayRecovery.kt:1041-1081`) and relay hop re-resolves
  (2.5 s grace + DoH race each). `sha256Mod` re-digests per compat size
  (428-431; up to 61×/code, plus 4096-loop codegen 241,1100-1111) — digest
  once, fold moduli.
- Duplicate walks: `publishDownloads` walks tree twice + `list()` per dir
  extra (168,184); `PayloadNaming.root` stats every file Kotlin-side then
  Rust importer re-walks (B2); `TransferCleanup.size()` stat walk (41-44)
  then `remove()` re-walks with lstat (48-57).

### A17. MEDIUM (scanner) — QrScannerActivity: decoder saturated, double invert copy

**Fix applied (2026-12-19): Fixed (gate + invert).** Decode attempts are
timestamp-gated to ≥100 ms apart in `analyse()` so the single decode thread
no longer saturates a core back-to-back, and case-3 frames compute
`source.invert()` once (`val inverted`) instead of twice.
`QrScannerActivity.kt`. Residual: `downsample2x` still allocates per
case-1 frame (no scratch buffer).

- Well-built overall: decode off-main on single-thread executor (165,303),
  `KEEP_ONLY_LATEST` + CAS frame-drop (292,319), reused luma scratch (163,
  326), ThreadLocal reader (65), static hints (40-46), PERFORMANCE preview
  capped 960×720 (200,289), 8×8 dark-frame gate (67-84), TRY_HARDER rotation
  1-in-4 (118). Issues: every kept frame gets ≥1 full HybridBinarizer decode
  back-to-back indefinitely (350→117) — 1 thread at 100% while scanning,
  battery/thermal. Case-3 frames call `source.invert()` **twice** (137,138,
  full 960×720 copy each) + `cropped.invert()` (140). `downsample2x` allocates
  ~173 KB per case-1 frame (91).
- **Fix:** timestamp-gate decode attempts/sec; `val inverted = source.invert()`
  reuse; scratch buffer for downsample.

### A18. LOW — miscellany (verified, small)

**Fix applied (2026-12-19): Not fixed (deferred cluster).** None of the
A18 items changed: `TroubleshootNews.check(force=true)` on resume,
per-call `Regex` compiles (`relayResultColors` hoist not done),
`updateVpnBadges()` Binder/`readStore` per tick, unbounded wake/WiFi lock
holding (dead `multicast` field still present), duplicate MediaStore
lookups in `CrocDownloads`, `QrSharing` per-char decode/formatting,
sync `commit()` seeding in `TroubleshootNews.load`, and per-tick
`String.format` allocations. All verified small; left for an opportunistic
cleanup pass.

- `TroubleshootNews.check(force=true)` every `onResume` (2994) bypasses its
  30-min throttle — cache-busted ≤1 MB/≤15 s fetch per resume (bg thread,
  in-flight deduped). Drop `force`.
- `relayResultColors` compiles `Regex` per call (2864) — hoist to val
  (whitespaceRegex at 194 already correct). Failure-path regex compiles in
  `RelayRecovery.kt:947-1022`.
- `updateVpnBadges()` per changed tick: Binder capabilities query (2938)
  despite `onCapabilitiesChanged` already receiving `caps` (90-92); two
  sync `readStore` (2941,2949); unconditional text assign (2967).
- Wake/WiFi locks: partial wake `acquire(6h)` (474) can silently expire
  mid->6 h transfer; WiFi lock no-timeout (475-481) held indefinitely while
  waiting and through retained-Croc pause (357-362, neither released);
  `multicast` field (194) never acquired — dead. Release/time-bound on
  pause; refresh pattern for long transfers.
- `CrocDownloads`: double MediaStore lookup in prepare (67,79) + lookup
  again after `moveOut` update (193,204), `canonicalFile` per file (28-33)
  — binder IPC per file, inherent to design minus the duplicates.
- `QrSharing`: `percentDecode` per-char String+ByteArray (61, ≤8192 chars),
  `queryParam` re-split per param (68-73), fresh writer+hints per `matrix()`
  (75, mitigated by MainActivity bitmap cache 1972-1975). QR dialog 640×640
  pixel loop on main per open (1974) — one-off, cached.
- `TroubleshootNews.load` sync `commit()` on caller thread when seeding
  (22,26-27) — potentially main at badge refresh.
- ~6 `String.format` Formatter allocs/tick (`ProgressEvents.kt:50-60`,
  `TransferTiming.kt:49-50`) — textbook tick waste, trivial each.
- Threads are otherwise disciplined: 1 job + 1 stderr + ≤1 candidate +
  1 FD-broker per transfer, no thread-per-line/chunk; Rust queue capped 256
  with progress coalescing (`lib.rs:119-151`), shared Tokio runtime
  (`lib.rs:183-192`), async 100 ms send-idle sleep (483-485) — good.

### Already good (Android, keep)

256 KB buffers for all payload copy/hash paths (no 8 KB/1 KB defaults);
Croc-direct zero-copy publish (pending MediaStore row → metadata rename);
snapshot name allocation (95-127) and directory cache (50-55); decrypt-avoiding
caches in `state()`/records/DEK; heavy work already on the `Thread{}` pattern
(storage scan/delete, relay checks, history clear/export, cleanup) with
single-flight guards; Rust event queue cap+coalescing; native progress
persist/notify throttled to 1 Hz (the checkpoint *content* is A3's issue, not
the cadence); `OutgoingSources` zero-copy fd-alias staging + same-size-only
hashing with 256 KB buffers; SAS latch waits correctly off-monitor.

## Vendored sendme engine (`third_party/sendme/src/core/`)

Note: chunking/hashing (BLAKE3)/redb live upstream in iroh-blobs 0.105.0, not
auditable in this tree; below is the wrapper's own hot-path cost.

- **B1. Sender progress tracker lock + range scan per provider update.**
  **Fix applied (2026-12-19): Partially fixed.** Per-file wanted bytes are
  precomputed in `begin()` (`Request.wanted`, `sender_progress.rs`) so
  `advance()` no longer re-scans range boundaries twice per update for that
  constant. Residual: the tracker mutex is still locked per provider update
  (atomic counters not implemented).
  80 ms throttle gates *emission* only (`send.rs:1363-1364`); every update
  locks `progress_tracker` mutex (1366-1397) and `SenderProgress::advance`
  does 2 HashMap lookups + 2 `requested_bytes()` range-boundary scans
  (`sender_progress.rs:80-88,115-130`, 1 KiB chunk units) + `LiveRate::
  observe`. ~1M lock acquisitions per GiB if upstream emits per chunk.
  Fix: atomic counters per chunk, lock only on emit; precompute range
  totals in `begin()` (51-56).
- **B2. Blocking tree walk inside async `import()`** (`send.rs:388-389,
  498-601`): synchronous WalkDir on a tokio worker, extra `read_dir().next()`
  empty-check per dir (556) on top of WalkDir listing, `entry.metadata()`
  per file (577) then upstream re-stats/hashes. Blocks a worker for the
  whole walk on 100k-file trees. Fix: `spawn_blocking`, track empty dirs
  during walk, reuse walkdir metadata. (Kotlin already walked it — A16.)
  **Fix applied (2026-12-19): Fixed.** `collect_sources_and_empty_dirs` now
  runs via `tokio::task::spawn_blocking` (cancel handle cloned as `Arc`),
  so a huge tree can no longer stall a tokio worker for the whole walk.
  Residual: the extra per-directory `read_dir().next()` empty-check and
  walkdir-metadata reuse are unchanged.
- **B3. Unthrottled `receive-paths` events**: `describe_paths(...).to_string()`
  on every `paths_stream` update (`receive.rs:534-537`; builds
  `Vec<Value>`+string, `network.rs:51-58`). Route changes deduped
  (542-553), paths payload not. Each costs Kotlin JNI + JSONArray parse +
  log-persist on the poll thread. Fix: coalesce ~100 ms, emit on change only.
  **Fix applied (2026-12-19): Fixed (change-only emit).** The receiver now
  dedups on the serialized payload (`last_paths_json`): `receive-paths` is
  emitted only when the `describe_paths` JSON actually changed, eliminating
  the JNI + parse + persist cost for unchanged updates. Residual: the JSON
  is still built per update to compare (no 100 ms coalescing timer).
- **B4. 25 ms cancel busy-polls** for whole transfers (`receive.rs:455-462`,
  `send.rs:336-343`) — 40 wakeups/s. Fix: `tokio::sync::watch`/`Notify`
  (already used correctly for network changes, `network.rs:42-49`).
  **Fix applied (2026-12-19): Partially fixed.** Both cancel polls slowed
  25 ms → 100 ms (40 → 10 wakeups/s for a whole transfer; cancel latency is
  irrelevant at transfer timescales). Residual: still sleep-polling — no
  `tokio::sync::watch`/`Notify`.
- **B5. Low**: resume-complete does 2 sequential `db.status` passes/file
  (849-882); `calculate_dir_size` recursive metadata over all candidates
  (1374-1415); import progress `Mutex` held across emit incl. format+JNI
  (354-368 via 436-442, ≤num_cpus workers stall); per-request
  `ChunkRangesSeq` clone (sender_progress.rs:61).
  **Fix applied (2026-12-19): Not fixed.** All four B5 items unchanged
  (deferred as low-impact; engine lib tests still pass 52/52).
- **Good**: emission throttles everywhere (receive 100 ms 609-618, send
  80 ms, preparation 100 ms, export >1 MB steps 983); bounded LiveRate
  history (≤12); zero-copy `TryReference` export/import by default
  (rename on same volume; copy only fallback 1046-1055); event-driven
  network watcher; DNS race via `select!` + 150 ms grace (105-159); no
  `sync_all` in wrapper (durability delegated upstream — no per-chunk flush
  pathology); shared FsStore runtime (storage.rs:108-137, though
  `thread_keep_alive(365d)` at :115 keeps workers resident permanently).

## Build config (superficial)

- Desktop `build.rs`: reads whole `croc.gz` into memory + SHA-256 +
  re-writes to OUT_DIR per build-script run (79-95) — build-time only,
  correctly gated by `rerun-if-changed` (18-19,47-48); negligible.
- Android release: minify + shrinkResources on, arm64-only ABI filter
  (`app/build.gradle.kts`) — good. `packaging.jniLibs.useLegacyPackaging=true`
  — extraction-copy at install, trade-off for mmap-executable .so; install-time
  only, not runtime.
- `scripts/*` (7 small Python/CJS build/release helpers): build-time only,
  no shipped runtime code; not line-audited.

## Suggested fix order (combined)

Desktop: Part I order (spin → online probe async → croc reader/single-parse →
receiver coalescing + pool cap → save_progress/settings debounce → history
off-thread).

Android:
1. Kill dead `log` from persisted state (A5) + snapshot-outside-lock persist
   pipeline (A6) — removes per-line/per-event crypto everywhere.
2. Move 1 Hz checkpoint off main + batch per-file checkpoints (A3, A4).
3. Parsed-state cache + thread one snapshot through render (A2); mtime-cache
   history load, off-main (A1).
4. Hash-during-copy, kill verify duplication (A10); SAF listing snapshot (A11).
5. Tick hygiene: lockConfiguration early-out (A8), notification unchanged-skip
   (A9), compare-before-setText (A13), keystroke debounce (A12), poll backoff
   when idle-waiting (A15).
6. Engine: sender tracker atomics (B1), spawn_blocking import walk (B2),
   receive-paths coalescing (B3), watch-channel cancel (B4).
