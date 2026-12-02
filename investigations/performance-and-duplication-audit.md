# DataBeam Performance, Efficiency, and Duplication Audit

Audited across the Desktop Rust app, embedded `sendme` engine, build/packaging scripts, self-updater, Android Kotlin app, and Rust JNI bridge on 2026-12-02 against commit `e2562cf`.

---

## 1. Critical / High-Impact Findings

### 1.1 Android: Dead 18 KB `"log"` payload + synchronous `.commit()` fsync storm
- **Locations:**
  - `android/app/src/main/java/com/vinaywinai/databeam/TransferService.kt:74-140, 284, 545, 573, 748-944, 1023-1035`
  - `android/app/src/main/java/com/vinaywinai/databeam/MainActivity.kt:670, 1120, 1748, 1936, 1967-2032`
- **Issue:**
  - `TransferService.log(line)` (`1023-1025`) appends every line to `state["log"]` (up to `18,000` characters) and calls `persist()` (`1031`), which runs synchronous `SharedPreferences.edit().putString("state", ...).commit()` (disk flush + fsync).
  - `TransferService.poll` (`74-140`), running every `300 ms` on the main thread, calls `log("$kind $payload")` (`118`) for every native event, while `TransferService.crocAttempt()` -> `observe(line)` (`748-944`) calls `persist()` or `log(line)` (`921, 925, 929, 931, 933, 936, 940, 943`) on Croc stderr lines while holding `TransferService`'s monitor lock (`@Synchronized` / `synchronized(this)`).
  - `state["log"]` is never displayed anywhere in the app (`MainActivity.kt:1936` strips it via `c.remove("log")`, `TransferCleanup.record()` ignores it, and tests strip it). Yet every `1 s` (`121-137`), `notification()` deep-clones the entire `state` JSON via `JSONObject(state.toString())` (`1035`), `NativeBridge.run()` passes the `18 KB` field across JNI (`545, 573`), `TransferService.state()` (`26-39`) parses it every `500 ms` tick in `MainActivity.render()`, `MainActivity.render()` re-serializes it via `s.toString()` (`1972`), and `configurationLocked()` (`2032` -> `670`) calls `TransferService.state()` a second time in the same tick.
  - `TransferService.poll` also invokes JNI `NativeBridge.poll()` (`77, 284`) every `300 ms` even during Croc transfers (parsing `JSONArray("[]")` on the main thread).
- **Recommended fix:** Remove `state["log"]` (or keep logs strictly in memory if ever needed), use `.apply()` for high-frequency tick persistence (keeping durable commits/records for terminal/checkpoint state transitions), and skip `NativeBridge.poll()` during Croc transfers.

### 1.2 Desktop & Android: Per-frame History & Blob-Directory Disk Scans on the UI Thread
- **Desktop Locations:**
  - `src/main.rs:4960-4978` (`render_cleanup_popup`)
  - `src/main.rs:5190, 5328-5331, 6017-6053, 6105` (`show_croc_history`)
  - `src/main.rs:5840, 5867, 5921` (`show_history_page`) & `src/croc_history.rs:244-270, 316-330, 369-390, 465-499`
  - `src/main.rs:7147-7164`, `src/backend.rs:3324-3329`, `third_party/sendme/src/core/receive.rs:1019-1060` (`get_sendme_blob_directory_size` / `calculate_dir_size`)
- **Desktop Issue:**
  - Every rendered frame on **History** (`show_history_page`) calls `croc_history::entries(&directory)` (`5840`) and `croc_history::send_entries(&send_directory)` (`5921`), plus `entry.title(&directory)` (`5867` -> `read_offer()`). That scans directories (`fs::read_dir`), opens and JSON-parses every `<32-hex>.json` and `.offer` file, and checks `native_ticket_to_hex_hash` + `.is_dir()` synchronously on the UI thread on every frame.
  - Every frame on **EasySendMe Receive** with an active/cached ticket (`7147-7164`) calls `backend::get_sendme_blob_directory_size` -> `native_local_ticket_size_on_disk_in` -> `calculate_dir_size`, walking `.sendme-recv-<hash>` with recursive `fs::read_dir` + `entry.metadata()` synchronously on the UI thread (`10 Hz` while running + on every hover/keystroke).
  - `render_cleanup_popup` (`4960-4978`) re-scans receive history and does `O(N*M)` `self.cleanup_targets.contains(&path)` lookups every frame while open.
  - `show_croc_history` runs at line `5190` *before* the `tray_ui_hidden` early return (`5328-5331`), and resuming a Croc entry sets `self.history_review_entry = Some(...)` (`6105`) without clearing it after `answer_review` or when no review occurs — polling `300 ms` repaints and parsing `<id>.offer.review` + `.offer.decision` from disk throughout the transfer even when hidden in the tray. While `history_resume` is open, `entry.can_change_code(&directory)` (`6053`) parses `<id>.offer` every frame.
- **Android Locations:**
  - `android/app/src/main/java/com/vinaywinai/databeam/MainActivity.kt:1537-1565, 1966-1974`
  - `android/app/src/main/java/com/vinaywinai/databeam/TransferCleanup.kt:161, 185-188, 211`
  - `android/app/src/main/java/com/vinaywinai/databeam/ReceiveCache.kt:8-16`
- **Android Issue:**
  - `MainActivity.render()` runs every `500 ms` (`158`) and invokes `refreshHistoryPanel(false)` (`1971`) *before* `if (value == previous ...) return` (`1973`). Inside `refreshHistoryPanel`, `TransferCleanup.sendHistory` / `receiveHistory` (`1544`) reads and parses all `transfer-records/*.json` files *before* `signature == renderedHistorySignature` (`1559`). For every incomplete Sendme/EasySendMe entry, `ReceiveCache.hasSavedData()` compiles `Regex("[0-9a-f]{64}")`, invokes JNI `NativeBridge.hash()`, calls `canonicalFile`, and lists `blobs` subdirectories every `500 ms` on the main thread (and reallocates button `GradientDrawable` backgrounds at `1539-1542`).
- **Recommended fix:** Cache history snapshots and `.sendme-recv-*` sizes in memory and invalidate on mutations (save, resume, completion, cleanup); only run `refreshHistoryPanel(false)` when state/tab/filter changes or a mutation dirty flag is set; clear `history_review_entry` once resolved and move `show_croc_history` after/aware of tray-hidden gating.

### 1.3 Android: SAF N+1 / `O(N^2)` Binder Queries, 3x Full-File Copies, and Double SHA-256 Verification
- **Locations:**
  - `android/app/src/main/java/com/vinaywinai/databeam/OutgoingSources.kt:77-103, 110, 130-136`
  - `android/app/src/main/java/com/vinaywinai/databeam/Storage.kt:26-49, 140-196`
  - `android/app/src/main/java/com/vinaywinai/databeam/TransferService.kt:420-429, 595-596`
  - `android/app/src/main/java/com/vinaywinai/databeam/TransferCleanup.kt:33-45, 221, 245, 412-485`
  - `android/app/src/main/java/com/vinaywinai/databeam/CrocDownloads.kt:67-84, 187-203`
- **Issue:**
  - `OutgoingSources.stageFolder()` (`85-103`) queries `buildChildDocumentsUriUsingTree` with only `COLUMN_DOCUMENT_ID` and then runs a separate `contentResolver.query` (`document()`, `77-83`) per child (`N+1` Binder IPC roundtrips).
  - `Storage.publishDownloads()` walks `contentRoot` twice (`140, 162`), and `Storage.publishTree()` (`33-49`) does not cache created directory URIs (`createFresh()` calls `children()` again per file/directory -> `O(N^2)` document rows queried over Binder IPC for folders with `N` files).
  - Sendme/EasySendMe receives write verified blobs to `filesDir/blobs/` (BLAKE3 hashed), copy to `filesDir/received/` (`ExportMode::Copy`), copy again via `Storage.publishDownloads()` to `MediaStore`/SAF, and then `TransferCleanup.saved()` -> `verify()` -> `matches()` (`412-442`) reads **both** staging and exported files end-to-end from flash to compute two full SHA-256 hashes per file.
  - `TransferCleanup.scan()` (`474-478`) calls `protected(c, extra)` (which re-reads all `transfer-records/*.json`, parses `TransferService.state`, and lists `blobs/`) **inside** the per-directory loop, in addition to 4 separate `records(c)` calls in `scan()`. `remove()` (`33-45`) walks the entire subtree in `size()` (with redundant stat/symlink checks) and walks it a second time to delete. `matchingPartialCroc()` (`221, 245`) calls `receiveHistory(c)` before filtering `mode == "Croc"`, triggering `ReceiveCache.hasSavedData()` on Sendme entries.
  - `OutgoingSources` (`110, 130-136`) falls back to full-file copies after `256` file descriptors. `CrocDownloads.prepare()` runs `lookup` + `insert` + `openFileDescriptor` + `lookup` + `Os.open/close` + `store()` (`.commit()` + atomic JSON file write) per file. Legacy `Storage.kt` paths (`94, 108, 120, 192`) use default `8 KiB` `copyTo` buffers instead of `256 KiB`.
- **Recommended fix:** Project `COLUMN_DISPLAY_NAME` & `COLUMN_MIME_TYPE` directly in `stageFolder()`, cache directory URIs in `publishTree()`, pass preloaded `known`/`protected` sets into `scan()`, avoid double SHA-256 re-reads by hashing during export stream copy (comparing source digest vs written size or single pass), and filter `mode == "Croc"` before checking Sendme caches.

### 1.4 Desktop: `read_lines_cr_aware` $O(L^2)$ Byte-by-Byte Parsing + Unthrottled Sendme Progress Storm
- **Locations:**
  - `src/backend.rs:1566-1626, 1821, 2067-2126, 2446, 3332-3427, 3524`
  - `src/main.rs:2129, 2428-2771, 3218, 3282-3386`
  - `third_party/sendme/src/core/send.rs:58, 102, 459, 908, 1321-1374`
  - `third_party/sendme/src/core/sender_progress.rs:36-113`
  - `third_party/sendme/src/core/sender_protocol.rs:85, 98, 111, 127`
  - `third_party/sendme/src/core/receive.rs:92, 307, 451, 930`
  - `src/backend.rs:1189-1278, 2632-2745, 3057-3069`
- **Issue:**
  - `read_lines_cr_aware` reads child output 1 byte at a time (`[0u8; 1]`) and, for every byte once `buf.len() >= 9`, runs `String::from_utf8_lossy(&buf)` -> `strip_ansi(&partial)` -> `.to_lowercase()` (`1606-1616`), producing $2(L-8)$ heap allocations and $O(L^2)$ work per line even when Croc runs with `--yes --ignore-stdin` (`1821`) and `--overwrite` (`2446`). Once emitted, lines undergo multiple redundant `strip_ansi` and `.to_lowercase()` passes across `backend.rs` and `main.rs`.
  - In `send.rs:1321-1374`, `RequestUpdate::Progress` is unthrottled (unlike `receive.rs:372` at `100 ms`), locks `progress_tracker_task` per chunk, sums `peer.done` across all files (`O(num_files)`), JSON-serializes payloads (`102`) that `NativeSendmeEmitter` (`backend.rs:1223-1243`) immediately `serde_json::from_str`-deserializes in-process, and triggers `spawn_sendme_sender` (`backend.rs:2650-2658`) to emit `SendmeSenderProgress` on every `f32` increment with no time throttle.
  - `sendme` formats/JSON-serializes `"send-route"`, `"send-paths"`, `"receive-paths"`, `"receive-file-names"`, and `"sendme-import-progress"` even though Desktop `backend.rs` drops all of them in `_ => return Ok(())`. Meanwhile `backend.rs:2660-2743, 3057-3069` constructs synthetic CLI strings (`"[3/4] Downloading..."`, `"[3/4] Uploading..."`, `"n native r ..."`, `format_sender_request_line`) as `TransferMsg::Output`, which `main.rs` re-parses and discards (`3370-3377`).
- **Recommended fix:** Buffer pipe reads, only check `(y/n)` on non-automated runs/short ASCII prefixes without per-byte `strip_ansi` + `to_lowercase`, normalize each line once, throttle `send.rs` progress emissions to `~100 ms`, emit typed Rust events directly to Desktop instead of JSON ping-pong + synthetic CLI lines, and gate unused `sendme` events behind Android or feature flags.

### 1.5 Desktop Startup, UI Frame Spins & Settings/Cleanup Disk Writes
- **Locations:**
  - `src/main.rs:749-781` (`DataBeamApp::new`), `src/backend.rs:63-88, 809-825` (`restore_bundled_croc_to`)
  - `src/tray.rs:48-72, 314-317` (`linux_has_tray_host`)
  - `src/main.rs:4622-4664` (`render_toast`), `src/main.rs:5300-5331` (`tray_ui_hidden` + `request_repaint_after`)
  - `src/main.rs:2398-2426` (`update_native_receive_entry`) + `src/croc_history.rs:225-232`
  - `src/main.rs:1140-1185, 1662, 2002-2012, 2079, 4845-4849, 6321-6325` (`persist_user_settings`)
  - `src/main.rs:1289-1325, 5250-5283` (`clear_aged_transfers`, `start_blob_cleanup_scan`)
  - `src/backend.rs:42, 738-744` (`CROC_COMPATIBILITY_PINNED`) + `src/main.rs:3169-3206, 5300`
  - `src/main.rs:1228, 1353, 6013, 7228, 7909-7926`
- **Issue:**
  - **Main-thread startup binary hash:** `DataBeamApp::new` (`757`) -> `init_bundled_binaries_fast()` -> `restore_bundled_croc_to` (`backend.rs:70`) synchronously reads the entire cached Croc executable (`~10–15 MB`) into memory and hashes it with SHA-256 before first paint on every launch. On Linux, `tray::init_tray` synchronously runs `gdbus` in a `10 ms` sleep loop up to `750 ms` (`src/tray.rs:48-72`).
  - **Redundant theme/font rebuilds:** `DataBeamApp::new` calls `apply_theme` (`build_style` x3) before `load_user_settings()`, then `apply_theme_mode` (`build_style` x3 again).
  - **Toast VSync spin:** `render_toast` (`4662`) calls `ctx.request_repaint()` unconditionally for all `3 s`, spinning at monitor refresh rate during the first `2 s` when opacity is `255`.
  - **Broken tray-hidden backoff:** `src/main.rs:5320-5322` calls `request_repaint_after(100ms)` whenever `transfer_state == Running || eazy_next_retry_time.is_some()`, overriding the `window_in_tray` long retry delay on line `5314` and waking hidden tray transfers 10 times/sec instead of having worker threads wake the UI via `ctx.request_repaint()`.
  - **UI-thread `fsync` (`sync_all`):** `update_native_receive_entry` (`2398-2426`) calls `entry.save(&history)` -> `write_json_atomic` (`sync_all`) synchronously on the UI thread once per second while byte counts advance during Sendme/EasySendMe receives.
  - **No-op 6h Croc probe:** `CROC_COMPATIBILITY_PINNED = true` (`src/backend.rs:42`) causes `croc_update_check` (`738-744`) to immediately return `Pinned`, yet `maybe_trigger_croc_update_check` (`src/main.rs:5300`) still runs on Windows startup and every 6 hours, spawning a thread and probing `has_internet_route()`.
  - **Excessive `settings.json` writes & cleanup scans:** `croc_custom_relay` writes `settings.json` on every keystroke (`4845-4849`); `switch_tool()` writes `settings.json` even though `selected_tool` is not serialized (`1662`); `"Sendme Broadcast"` writes twice (`6321-6325`); `poll_tray_startup` writes on every startup (`2002-2012, 2079`); `eazysendme_code_ticket_map` never enforces its commented 20-entry limit (`1133-1135`). Frame 1 runs `clear_aged_transfers` synchronously (reading receive history 3x + send history 2x + synchronous `blob_cleanup::clear_expired`) and immediately spawns `start_blob_cleanup_scan` (`5251`) over the same roots; `update()` (`5283`) also triggers `start_blob_cleanup_scan` after Croc transfers and re-runs `apply_transfer_history_cap()` (`5276-5278`) right after `update_send_history` / `update_native_receive_entry` already capped it.
  - **Per-frame `QrCode::new` & OS user-dir queries:** `render_qr_blocks` (`7910`) runs `QrCode::new` before checking the texture cache (and runs it twice on cache miss at `7889`); `show_receive` (`7228`) calls `dirs::download_dir()`, `sendme_blob_dir_summary` (`1353`) calls `current_dir()`, and `show_croc_history` (`6013`) calls `dirs::config_dir()` every frame.

---

## 2. Medium-Impact Issues & Build / Dependency Bloat

### 2.1 Android Main-Thread Binder Queries, QR Encoding, and Token Splitting
- **Locations:** `android/app/src/main/java/com/vinaywinai/databeam/MainActivity.kt:691-703, 1374-1379, 1420, 1436-1490, 2051, 2070-2088`, `QrScannerActivity.kt:50`
- **Issue:** `refreshSelection`, `launch("send")`, `restoreSendPayload`, and `openDownloadFolder` perform synchronous `contentResolver.query` / `openAssetFileDescriptor` calls on the main thread (up to 3 queries per URI on restore/resend). `render()` (`2051`) compiles `Regex("\\s+")` and scans up to 8 MiB text payloads on the main thread. `showQr()` generates `640x640` QR bitmaps on the main thread without caching per ticket/code. `QrScannerActivity` allocates `QRCodeReader()` per camera frame (`50`).

### 2.2 Per-Operation Tokio Runtime Churn & Repeated Directory Walks on Send
- **Locations:** `src/backend.rs:1069-1103, 1881, 2311-2370, 2504-2517, 2894-2910, 2985, 3195`; `src/main.rs:1740-1766, 3973, 4592, 8855`; `third_party/sendme/src/core/directories.rs:18-48`; `send.rs:387-405, 510-576`; `receive.rs:232-247, 892`; `android/native/src/lib.rs:78, 89, 301`
- **Issue:**
  - Desktop and Android JNI construct and tear down fresh multi-thread `tokio::runtime::Runtime` instances per relay check, cache check, send, and receive (e.g., two runtimes + two `FsStore::load` calls back-to-back on cached EasySendMe receive).
  - Sending folders on Desktop walks trees 4–5 times (`dir_size_capped`, `derive_payload_root_name` -> `get_dir_size`, `directories::collect`, `build_virtual_data_sources`, `metadata().len()`), and `add_path` (`src/main.rs:1740-1766`) uses an $O(N^2)$ linear duplicate check on `send_items` plus `3` stat syscalls per file on the UI thread.
  - When `skip_duplicate_files` is enabled, `without_duplicate_send_files` hashes same-size files with SHA-256 right before Sendme (BLAKE3) or Croc (xxhash/SHA-256) reads and hashes them again.

### 2.3 Self-Updater Triple Hashing & Repeated macOS Verification
- **Locations:** `src/app_update/install.rs:109-120, 180-182, 406-414`
- **Issue:** `install::prepare` calls `download_verified` (`file_digest` SHA-256 #1), immediately calls `file_digest` again (`117`), and `install::apply` hashes it a 3rd time (`406`). On macOS, `codesign --verify --deep --strict`, `PlistBuddy`, and `lipo` run 3 times across the DMG mount, copied bundle, and `apply`.

### 2.4 Binary Size, Build Scripts & Unused Dependencies
- **Android Rust profile & deps (`android/native/Cargo.toml:8-22`, `android/app/build.gradle.kts:77`):**
  - `[profile.release]` only specifies `strip = true` — omitting `opt-level = "z"`, `lto = true`, `codegen-units = 1`, and `panic = "abort"` (Cargo ignores `[profile.release]` inside `third_party/sendme/Cargo.toml`), inflating `libdatabeam_android.so` (`18.8 MB`).
  - Links both `jni = "0.21"` and `jni22 = "0.22.4"`.
  - Android `build.gradle.kts:77` keeps unused `androidx.appcompat:appcompat:1.6.1`.
- **Desktop & Sendme Cargo deps (`Cargo.toml:29`, `third_party/sendme/Cargo.toml:24-48`, `Cargo.lock`):**
  - `Cargo.toml:29` includes unused `portable-pty = "0.9"`.
  - `third_party/sendme/Cargo.toml:37` pulls `tokio = ["full"]` plus CLI-only dependencies (`clap`, `console`, `indicatif`, `futures-buffered`, `tracing-subscriber`) used solely by uncompiled `src/main_reference.rs`.
  - `Cargo.lock` resolves `76` duplicated crate names out of `682` packages (including 6 `windows-sys` versions, 3 `rand` / `nix`, 2 `dirs` / `digest` / `hashbrown` / `console` / `n0-future`).
- **Build & CI scripts:**
  - `scripts/bundle_appimage_runtime.py:75, 92` calls `image.read_bytes()[:20]` and `path.read_bytes()[18:20]`, reading whole AppImages and `.so` binaries into memory just to inspect 20/2 header bytes.
  - `scripts/prepare_croc.py:47-48, 102-106` re-reads freshly written archives and re-hashes patch files inside the per-target loop.
  - `build.rs:78-94` reads, hashes, and re-writes `croc.gz` into `OUT_DIR`.

---

## 3. Significant Code Duplication & Dead Code

1. **Kotlin vs Rust Core Logic Duplication:** Payload wrapper naming (`PayloadNaming.kt` vs `backend::derive_payload_root_name` vs `sendme::receive::wrap_unwrapped_collection`), duplicate-file SHA-256 filtering (`OutgoingSources.kt` vs `backend::without_duplicate_send_files`), Croc wordlist / SHA-256 relay routing / error recovery / DNS probing (`RelayRecovery.kt` / `RelayDns.kt` vs `src/backend.rs:1704-1940`), private-relay detection (`NetworkStatus.kt` vs `src/main.rs:491-516`), history filtering/pruning (`HistoryFilter.kt` / `TransferCleanup.kt` / `CrocBatchReview.kt` vs `src/croc_history.rs`), and `GuideNews.kt`/`TroubleshootNews.kt` vs `src/troubleshoot.rs` are maintained in parallel instead of reusing `libdatabeam_android`.
2. **Verbatim & Near-Duplicate Rust Helpers:**
   - `truncate_middle` (`src/main.rs:7949-7968`) and `truncate_middle_for_ui` (`src/widgets.rs:562-581`) are identical.
   - 4 recursive directory-size walkers: `blob_cleanup::dir_size`, `backend::get_dir_size`, `main::dir_size_capped`, `sendme::receive::calculate_dir_size`.
   - 4 copy-pasted "Recent codes" UI blocks in `src/main.rs` (`6455-6479, 6670-6686, 6722-6748, 7116-7144`).
   - 4 mirrored Send vs Receive functions in `src/croc_history.rs` (`send_entries` vs `read_entries`, `clear_completed_send` vs `clear_completed_receive`, `clear_expired_sends` vs `clear_expired`, `cap_sends` vs `cap_receives`).
   - `SendDraft::store` (`src/main.rs:166-174`) duplicates `croc_history::write_json_atomic`.
   - `troubleshoot::fetch_revision` duplicates `app_update::curl` and `file_digest` hex formatting.
   - Smart filename incrementing + `databeam_hash.txt` handling is duplicated in `third_party/sendme/src/core/receive.rs` (`439-515` vs `923-999`).
3. **Dead / Disabled Code:**
   - Pinned-Croc self-updater & tar/zip downloader (`src/backend.rs:208-800`, disabled when `CROC_COMPATIBILITY_PINNED = true`).
   - Unused `third_party/sendme/src/core/cache.rs::inspect` in desktop `src/`.
   - Unused `Storage.stage()`, `Storage.stageDocument()`, `Storage.export()` (`Storage.kt:87-121`) and `request == 12` (`MainActivity.kt:2080-2082`).
   - Double parsing of `eff-short-wordlist-1.txt` (`MainActivity.kt:280` and `TransferService.kt:48`) and duplicated notification/UI progress formatting (`MainActivity.render` vs `TransferService.notification`).

---

## 4. Verified Already Clean / Well-Designed

- **Desktop Theme, QR Raster/Textures & Tray Icons:** `Palette` uses zero-allocation `Copy` constants (`src/theme.rs`), fonts/styles only build on startup/change, `desktop_qr_image` rasterization + GPU `load_texture` are cached by `(code, scale)` (`src/main.rs:7913-7923`), tray icons decode once on `init_tray`, hover/move events are ignored cleanly (`src/tray.rs`), `transfer_log` (`500` lines) and `widgets::log_area` (`200` lines) are bounded, and `received_text_card` borrows `&str` without cloning.
- **Desktop Background Update Monitors & Instance Helpers:** `GuideMonitor::poll`, `AppUpdater::poll`, `activation.rs`, `linux_activation.rs`, `linux_desktop.rs`, `linux_instance.rs`, and `macos_desktop.rs` run cleanly without idle polling loops.
- **Desktop Updater Download Hashing:** `src/app_update.rs::file_digest` streams in `64 KiB` buffers cleanly without loading full installers into RAM.
- **Android Sendme Core, Zero-Copy FDs, Direct MediaStore & QR Scanner:** `third_party/sendme/src/core/receive.rs` throttles receive/export events cleanly, closes `FsStore`, and uses `ExportMode::Copy` streaming; `LiveRate` uses a bounded `VecDeque`; `OutgoingSources.kt` passes zero-copy descriptors up to 256 FDs; `CrocDownloads.kt` writes directly into Android 10+ pending MediaStore rows without copy duplication; `QrScannerActivity.kt` reuses `lumaScratch` and applies `STRATEGY_KEEP_ONLY_LATEST` backpressure cleanly.
