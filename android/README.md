# DataBeam for Android

Native Android app (`com.vinaywinai.databeam`, Android 8.0+ · ARM64). Open this directory in Android Studio.

Transfer behavior and required regression coverage are maintained in [TRANSFER_RULES.md](TRANSFER_RULES.md).

## Build on this PC

`local.properties` is local and ignored (for example when using custom local Android Studio / SDK paths).

```powershell
.\scripts\build-apk.ps1
```

Requires Java 17 (or Android Studio JBR), Rust with `aarch64-linux-android`, Go (the build recipe selects the pinned toolchain automatically), Android SDK (API 36), and NDK `28.2.13676358`. `.\scripts\build-apk.ps1` runs `scripts/build.py` to build native libraries and then runs `.\gradlew.bat assembleDebug lintDebug`. Android Croc builds the upstream source and patch stack configured in `croc-engine.json` (shared telemetry, receive, Downloads, batch-revision, and Tailcat patches plus Android source, local-route, and descriptor-FD adapters). The Gradle `verifyEngines` check refuses to package an APK if `libdatabeam_android.so` or `libcroc.so` is missing. Native libraries and tool downloads are ignored by Git. Gradle and Android tooling may require accepting SDK licenses in SDK Manager.

## Implemented

- Native Kotlin Android UI; no WebView.
- Top Quick actions dialog (`☰  Quick actions`) offers **Croc relay** (when hidden), **Send text**, **EasySendMe**, **Broadcast**, and **Send to browser** (`getcroc.com`) on the Send tab, and **Sendme**, **EasySendMe**, and **Croc** on the Receive tab. Actions prepare the form without starting a transfer.
- Top header troubleshoot button (`?`) checks [troubleshoot.md](../troubleshoot.md) on GitHub (refreshing on foreground resume) and displays an unread badge when guide updates or release news change; opening the guide clears it, while offline failures retain unread state.
- Orange arrow branding and an OLED-black theme. Settings displays the installed version at the bottom; the footer holds the primary action button and 5-tab navigation bar.
- Named file/folder selections with individual removal. Croc has separate Files and Text choices; only the selected input is shown.
- Settings can skip byte-identical files selected individually when sending. Selected folders keep their contents.
- Transfer configuration is locked while starting, running, or stopping. Progress, copy/QR, pause, and stop remain available as applicable.
- Automatic Croc codes and relay-recovery replacements use three random words from the bundled Google English no-swears word list (`assets/wordlists/google-english-no-swears.txt`) shared with desktop, preferring codes compatible across the configured/legacy relay pool sizes.
- Optional mutual two-factor SAS verification (**Verify 2 code words before transfer (2FA)**) in Croc and EasySendMe, with automatic SAS resume-token reuse on trusted Croc retries/resumes.
- Interrupted receives offer Resume. Stopped or failed sends retain filenames, progress, and the reason. Resend starts a new session when all original files are accessible, or asks the sender to pick any unavailable items again. Croc text can also be resent.
- On app restart, Resend reopens the original references without keeping staging copies. Sendme issues a fresh ticket for the same collection when its contents are unchanged, allowing the receiver to reuse its cache. Successful sends clear the selection. Completion cards show names, elapsed time, and the last Direct/Relay path. Receive completion offers Open folder.
- Errors appear directly in transfer status. No visible log pane; received Croc text has a separate selectable view and encrypted text receive history (up to `8 MiB` UTF-8 per entry).
- Manual transfer Pause/Resume and Retry only (no general automatic transfer retry loop or tray UI; public-relay recovery remains enabled on Croc sends/receives). Remote restart of stopped senders is deferred.
- Croc, Sendme, and EasySendMe can read seekable, whole-file Android sources using the descriptor granted by the picker, including files whose paths they cannot reopen. This also applies to Share-sheet and folder selections. Pipes, bounded assets, and selections beyond the descriptor limit still use private copies. Folder selections preserve their names and empty directories. See [the source-reference investigation](../investigations/android-source-references.md).
- Embedded Rust Sendme engine built from [`third_party/sendme`](../third_party/sendme) via JNI (`libdatabeam_android.so`).
- Pinned, SHA-256-verified patched Croc binary built as an Android PIE executable, packaged under `jniLibs/arm64-v8a/libcroc.so` and executed from Android's read-only native library directory (never extracted into a writable directory).
- Bundled Android Croc includes Tailcat with Android network-probe fallback. Settings offers **Auto**, **Prefer Direct**, **Prefer Relay (keep LAN)**, and **Always Relay** for outgoing Croc files: **Auto** uses the 128 MiB Tailcat threshold for remote files, **Prefer Direct** tries Tailcat at any size and can fall back to relay, **Prefer Relay (keep LAN)** keeps LAN Direct and uses the configured TCP relay remotely, and **Always Relay** skips Direct attempts.
- Croc files/text, Sendme sharing/receiving, and EasySendMe ticket handoff.
- CameraX + offline ZXing receiver scanner (full portrait camera frames, rotation/lifecycle handling, tap focus, pinch zoom, and torch) plus sender QR generation for codes/tickets, closing stale QR dialogs on relay recovery. Scanning fills the code field (and auto-selects mode) without automatically starting a transfer; camera permission is requested only when scanning.
- EasySendMe shared wire codes append **`-esm`** (with a hyphen); pasting/normalizing or QR-scanning a `-esm` code selects EasySendMe automatically. Croc receive history also offers **Scan QR** when entering a replacement Croc code and shows completion time, elapsed time, and connection type when recorded.
- System file and folder pickers, “Send with DataBeam” in Android's share sheet and selected-text menu, background source preparation, and automatic publication to `Downloads/DataBeam` (or a chosen folder) after receipt. Sharing files keeps attachments rather than treating captions as transfer text. Croc file receives preserve original files and directory trees (unwrapped by default, or inside a Sendme-style `*_databeam` folder when **Always unwrap payload after download** is turned off).
- Ongoing `dataSync` foreground transfer notification with phase, progress, live rate, Stop, and tap-to-return, removed after completion/stop. Preparation and payload progress are separate; all modes show selection-wide byte totals and ETA when known. Croc includes completed-file counts and explicit verification reporting. Cooperative Sendme cancellation retains partial caches; the partial wake lock is bounded to six hours.
- Elapsed time appears in the transfer card and ongoing notification. It starts at the first advancing payload-byte report, excludes preparation/initial waiting, pauses, reconnection waits, and app downtime, and freezes when stopped/completed. Cached baselines alone do not start the timer, and native event timestamps prevent polling delays from inflating active time. Completion averages reflect newly transferred payload bytes over active payload-through-saving time; cached exports show no download average.
- Public Croc relay pool & recovery: syncs from `croc-relays.json` at most once every 6 hours with offline fallback, falls back to DoH (`1.1.1.1` / `8.8.8.8`) when local relay DNS times out, rotates across compat-pool candidates on receive, issues replacement sender codes when needed on send, and suggests Sendme when no public relay is reachable.
- **EasySendMe** is the default engine: the **`Casual`** settings profile (default) exposes only **EasySendMe** on the home screen and defaults Croc routing to **Prefer Relay (keep LAN)**; **`Pro`** exposes **Croc**, **Sendme**, and **EasySendMe** and sets Croc routing to **Prefer Direct**. Active transfers keep a progress card.
- Settings exposes profile selection, individual engine visibility toggles (keeping at least one enabled; EasySendMe requires both Croc and Sendme engines), default engine picker, Croc relay/routing configuration, persistent save-folder picker, and manual Croc/Sendme public-relay checks (probing all endpoints in the synced Croc relay pool and establishing an Iroh relay check).
- Notification permission and Settings link to Android notification controls. When notifications are disabled on Android 13+, a full-screen notification gate prompts **Allow notifications** before showing the main tabs; the idle transfer card is hidden.
- Live payload-path indicator (**Direct** / **Relay**). Native Sendme/EasySendMe paths update as Iroh switches routes; Croc uses engine direction evidence; EasySendMe's Croc ticket lookup does not determine its payload-path label.
- Encrypted local preferences, active transfer state, history, and Croc text history sidecars (`AES-256-GCM` backed by Android Keystore, failing closed on tampering, with Android backup/extraction disabled).
- Persistent custom sharing codes, Clear actions, and five recent successful short codes per engine/direction with tap-to-fill and separate history clearing.
- Saved transfer state with Pause/Resume and replacement-code/ticket controls. A replacement Sendme/EasySendMe ticket must keep the original collection hash; Croc resumes accept replacement codes matching the sender manifest or offering file-diff review. Multiple partial downloads can be resumed independently.
- On Android 10+ with the default Downloads destination, Croc writes directly to pending `Downloads/DataBeam` files and publishes them without a second copy (`~1x` space). Custom folders, older Android versions, and unsupported storage providers use verified export, and **Move files out** moves completed default Downloads transfers through MediaStore while preserving conflicting names.
- Sendme/EasySendMe inspect private receive stores by content hash before downloading and automatically reuse matching partial or complete data without confirmation, while verifying exported output bytes and preserving destination overwrite protection.
- Storage cleanup verifies saved output bytes before removing private working copies (`Auto-clear` defaults to `After 1 week` when idle, configurable to `Off`, `After 1 week`, or `After 1 month`, plus manual cleanup). Active transfers, verified data awaiting export, and saved files are protected. Discarding a partial direct Croc receive removes only its app-owned pending MediaStore rows.
- Normal Sendme and EasySendMe senders close automatically after confirmed success unless **Broadcast** is enabled. EasySendMe performs one Croc ticket handoff per session; a restarted session requires a new share or **New code** lookup from card Resume.

## Resume behavior

Sendme/EasySendMe Pause retains and flushes partial blob data. On Resume, choose **New ticket** / **New code** after the sender has ended or restarted sharing the exact same files; if the sender is still sharing (for example in Broadcast mode), DataBeam reuses the original ticket. Croc pauses its live child process via `SIGSTOP`/`SIGCONT` and resumes the retained connection while alive; after app/process termination, it reconnects using Croc receive history. Sendme blob caches and staged Croc receives use app-private storage (`~2x` peak space on Android), while default Android 10+ Croc receives keep payloads in app-owned pending Downloads rows (`~1x`). Never uninstall or clear app data before resuming. Publication records individual output URIs so retries do not duplicate files, conflicts keep distinct names, empty directories and zero-byte files are preserved, and existing files are never overwritten.

For Sendme/EasySendMe, Receive and Resume automatically reuse verified cached ranges and start progress at the cached amount. Complete caches can be verified and exported offline without re-downloading. Card Resume operates independently of the main screen inputs; no receiver action remotely restarts a stopped sender.

Croc receive history lets you restart interrupted Croc receives with the sender's current code and review file-level `Replace`, `Add`, and `Remove` changes when a batch manifest changes while keeping matching partial bytes. Verified complete transfers drop their resume manifest.

## Empty directories in Sendme modes

Sendme collections contain files, so DataBeam adds a bounded `.databeam-directories-v1.json` collection blob only when empty directories exist. DataBeam receivers validate its paths, restore the empty directories, and omit the metadata file from the saved folder without writing into the sender's original directory. Other Sendme clients receive the normal files plus this metadata file. Croc uses its own directory protocol without this extension.

## Verification

- Historical early alpha validation notes are archived in [VALIDATION.md](VALIDATION.md).
- Current instrumentation tests (`SmokeInstrumentation`) live in [`app/src/androidTest/`](app/src/androidTest) and PC <-> Android end-to-end harnesses live in [`scripts/`](scripts) (always run against `.preview` via `-Ppreview=true` as described in [../CONTRIBUTING.md#compulsory-live--real-device-tests-when-applicable](../CONTRIBUTING.md#compulsory-live--real-device-tests-when-applicable)).

## Licenses

DataBeam and the vendored Sendme engine are `AGPL-3.0`. Croc is `MIT`. See repository root [LICENSE](../LICENSE), [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md), and [LICENSES/](../LICENSES). Copies of these notices are also packaged under `app/src/main/assets/licenses/`.

## Iroh Android networking notes

- Android native code initializes Iroh's Android JNI DNS context and platform certificate verifier (`iroh::dns::install_android_jni_context` and `rustls_platform_verifier::android::init_with_env` in [`native/src/lib.rs`](native/src/lib.rs)).
- Iroh uses its normal transport defaults and falls back to an Iroh relay if a Direct UDP path stalls or drops. (An earlier temporary `enable_segmentation_offload(false)` workaround was removed when upgrading Iroh; see [the direct-relay investigation](../investigations/sendme-android-direct-relay.md).)

## Implementation details & public builds

- **Quick actions & form state:** File payloads provide Clear all, text provides Clear text, and receiver code provides Clear. Relay checks use green for reachable and yellow for unreachable.
- **Notification permission:** Android 13+ requires notification permission via a full-screen gate before showing the main UI (keeping foreground service notifications visible), and Settings links back to system notification controls.
- **Croc text safety & limits:** Outgoing text is passed via a private cache file (`DATABEAM_CROC_TEXT_FILE` with `--text -`) rather than command arguments so `stdin` stays dedicated to `DATABEAM_CROC_SAS_GATE`. Received stdout preserves CRLF, leading/trailing newlines, and Unicode verbatim, and enforces an `8 Mi`-character receive display limit rather than silently truncating (`8 MiB` UTF-8 per entry in saved history). Large service start configs use private temporary files under `cacheDir/start-config/` rather than large Binder extras.
- **Engine builds & release packaging:** Stage native libraries with `python scripts/build.py --sdk <SDK path>` inside `android/` (pass `--no-tailcat` only for classic non-Tailcat test builds, and restage the default engine before building a release) before running `gradlew.bat assembleRelease bundleRelease` (or `gradlew.bat assembleTailcatTest` for the `.tailcattest` variant). `assembleRelease` signs with the git-ignored `.tools/signing/databeam-release.jks` and `.tools/signing/release.properties` using the `versionName` and `versionCode` in [`app/build.gradle.kts`](app/build.gradle.kts) and runs `verifyEngines` before packaging. Development USB builds use the debug/preview key; install matching updates over the same package/signing key to keep local data.
