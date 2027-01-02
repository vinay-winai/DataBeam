# Deferred Patch Notes

Minor low-impact observations from the 2026-12-20 `patches/` audit that were intentionally left unchanged in `c63afa4`.

## 1. Redundant `try_clone()` during iroh-blobs Android hashing
- **Patch:** `patches/iroh-blobs-v0.105.0-android-sources.patch` (`src/store/fs/options.rs`, `src/store/fs/import.rs`)
- **Detail:** `Options::open_source_file` calls `file.try_clone()` on every lookup for session-local Android descriptors. During hashing, `SourceFileReader` reads via positional `read_at` and does not need an independent seek cursor, though `finish_import_impl` and `open_external` still expect an owned `File`.
- **Impact:** One extra `dup()` syscall per file import on Android.

## 2. Cold-path extra dial before local disposable-room probe *(resolved)*
- **Patch:** `patches/croc-v11.6.8-android-local-route.patch` (`src/croc/relay_dial.go`, `src/croc/databeam_android_local_route.go`)
- **Resolution:** `connectRelayControlContextWithLocalProbe` now probes candidates in parallel via `dataBeamConnectUsableCandidate` before dialing the real control room, eliminating the idle socket, and raises the probe budgets to `2 s` control + `2 s` data ports (`4 s` overall) so phone-to-phone Wi-Fi bursts do not reject healthy LAN routes.

## 3. Blocked `os.Stdin` reader goroutine on aborted offer gate
- **Patch:** `patches/croc-v11.6.8-databeam-revisions.patch` (`src/croc/databeam_revision.go`, `readOfferGateReply`)
- **Detail:** `readOfferGateReply` spawns a goroutine blocked on `input.ReadString('\n')` (`bufio.NewReader(os.Stdin)`). If `waitWithKeepalive` returns early on disconnect, error, cancel, or timeout before stdin sends a newline or EOF, that goroutine stays blocked until stdin closes or the process exits.
- **Impact:** Negligible in DataBeam's one-shot Croc subprocess model; would only matter if `Client` were reused in a long-lived Go process.

## Intentional Invariants (Do Not Remove)
- `os.Lstat` in `src/receivefs/root.go` (`managedPath`): required by `os.SameFile(lstatInfo, fstatInfo)` in `openPhysicalRegularNoFollow`.
- SHA-256 verification on bundle members in `src/croc/databeam_managed_receive.go` (`verifyManagedReceive`): `verifyAndCommitBundle` only verifies `xxhash`.
- Desktop stderr text-receive heuristic fallback: do not remove or change until verified across every patched Croc version that stdout `ReceivedText` is emitted in all cases.

## Deferred Audit Items (Remaining Areas, 2026-12-20)
Low-severity items intentionally deferred after fixing all High, Medium, and dead/slop findings (`359cdfd`, `66a8a8f`, `b1a9d57`, `197e76a`, `a7c4675`, `7981864`).

- **Upstream `third_party/iroh-blobs/`:** deferred unless an issue arises (only DataBeam's 2 patches and export/shutdown interactions were inspected).
- **`ci-capacity-retry.yml`:** re-enabled (`active`); `scripts/retry_ci_capacity.py` mixed-failure guard is fixed locally in `b1a9d57` (takes effect once pushed).
- **`android/native/`:** `Instant::now() + Duration` `checked_add` (`src/lib.rs:529`), JNI `exception_check` before `new_string`, error-text substring coupling (`src/lib.rs:226`), unchecked indexing in `examples/peer.rs`.
- **`third_party/sendme/`:** `tokio::signal::ctrl_c()` inside library (`send.rs`, `receive.rs`), unbounded `endpoint.close().await` (`send.rs`, `diagnostics.rs`), pre-`select!` cancel latency (`receive.rs`), `local.local_bytes()` including root metadata (`receive.rs`), `connect_with_relay_fallback` error asymmetry (`receive.rs`), stale `types.rs` `verification_deadline` doc comment, bare `.lock().unwrap()`.
- **Build & packaging:** `build.rs` host-OS `#[cfg(target_os = "windows")]` (cross-compile only), `android/scripts/build.py` macOS NDK tag (`darwin-x86_64`) & UTF-8 args, `scripts/set_release_version.py` `count=1` & partial-write ordering, `scripts/bundle_appimage_runtime.py` symlink-safe copy / ELF header hardening / `update_info is not None` / Debian-only license paths / exact `unsquashfs` match, `scripts/prepare_croc.py` UTF-8 args & `--target` dedup.
- **Workflows & relay deploy:** `timeout-minutes` on `ci.yml` / `release.yml`, per-arch macOS Go cache key & `platform-tools` in Android SDK cache & `validate=True`/`umask(0o077)` in `release.yml`; `deploy/oci-croc-relays/setup.sh` binary SHA-256 verification, `icmp-host-prohibited`-absent warning, and rerun password update.
- **Site (`docs/`):** iOS/iPadOS detected as macOS in `detectOS()`, Android version-badge overwrite, `userAgentData` query on Android, `.dmg` suffix check, `fetch` timeout in `docs/script.js`; 5 `target="_blank"` links missing `rel="noopener noreferrer"`; no `docs/_headers` CSP.
- **Desktop tray Exit blank flash (Windows, noted 2026-12-31, resolved locally for `v1.6.2`):** In `src/tray.rs`, `MenuEvent` now skips `wake_from_handler()` (`sw_show(hwnd)`) on `TrayAction::Quit`; `sw_hide_for_exit(hwnd)` transitions open windows via `SW_HIDE` → `WS_EX_TOOLWINDOW` → `SW_SHOWMINNOACTIVE` so shutdown completes without flashing blank or stalling `eframe`'s repaint-driven close. Window size persists in `settings.json` (`window_inner_size`, healthy non-iconic frames only) with `persist_window: false`, `centered: true`, and a dedicated `eframe-state.ron` so `eframe 0.31.1`'s unconditional `load_window_settings()` ignores stale legacy `app.ron` entries.
- **EasySendMe Phase 1 `--no-local` on sends (noted 2027-01-02, intentionally kept `--local`):** Without `--no-local`, a same-LAN plain `Croc` receiver that omits `-esm` latches onto the sender's local `9009` listener (`waiting for sender...` with no `DATABEAM_RELAY_JOINED_V1`), and ~`17–28 ms` after the sequential `-esm` probe retrieves the `222 B` ticket over `129.225.84.238:9009` and the sender closes that listener, the main Croc process exits with `Network connection dropped mid-transfer.` (reproduced 4/4 in real-app testing). Intentionally kept `--local` so strict online Wi-Fi networks that block outbound TCP `9009` can still exchange the `222 B` ticket over LAN multicast; Android's `letProbeFinish` guard lets any already-joined probe (`probePeerJoined == true`) complete cleanly even when `p` resets, including against older `v1.6.1` senders. (Offline LAN and hotspot switch to `Croc` with `localOnly = true` and are unaffected either way.)
