# DataBeam

The ultimate native desktop GUI and Android app supporting both **Croc** and **Iroh Sendme**. Send and receive files, folders, or text anywhere instantly across Wi-Fi and network changes, and resume downloads after network drops or power-failure shutdowns.

- **Website & Downloads:** [wisesloth.pages.dev/DataBeam](https://wisesloth.pages.dev/DataBeam/)
- **How to Use Guide:** [Online Guide](https://wisesloth.pages.dev/DataBeam/how-to-use.html) · [docs/how-to-use.html](docs/how-to-use.html)
- **Troubleshooting & Release News:** [troubleshoot.md](troubleshoot.md)
- **Privacy Policy:** [Online Policy](https://wisesloth.pages.dev/DataBeam/privacy.html) · [docs/privacy.html](docs/privacy.html)
- **Releases & Release Notes:** [GitHub Releases](https://github.com/vinay-winai/DataBeam/releases/latest) · [release-notes/](release-notes/)
- **License:** [AGPL-3.0](LICENSE)

## Transfer Modes

All three modes provide end-to-end encrypted transfers and support sending multiple files and folders at once.

| Mode | How It Works | Best For | Compatibility |
| --- | --- | --- | --- |
| **EasySendMe** *(Desktop & Android default)* | Exchanges a Sendme ticket inside a short Croc code (3 random words or a custom `7+` char code with `-esm` appended), then transfers payload over Iroh QUIC/BLAKE3 | Everyday and large transfers combining short codes (+ optional 2FA) with Sendme's direct P2P speed and resume resilience across IP/Wi-Fi changes | DataBeam Desktop & Android (`-esm` codes automatically select EasySendMe when entered/scanned on receive) |
| **Croc** *(Selectable via `Pro`, Settings, or Quick actions on Android)* | Transfers files, folders, or UTF-8 text via DataBeam's bundled Croc engine over LAN/Direct (including Tailcat) or Croc public/custom relays (route stays fixed per session) | UTF-8 text transfers, browser receivers ([getcroc.com](https://getcroc.com)), edited-batch resumes with file-diff review, low storage (`~1x` space on Android), faster free public relays (`5 MiB/s+` remote transfers if Iroh hits a slow relay), or Croc CLI peers | DataBeam, standard `croc` CLI, and [getcroc.com](https://getcroc.com) (web receiver) |
| **Sendme** *(Selectable via `Pro`, Settings, or Quick actions on Android)* | Transfers with a native long Sendme/Iroh ticket over QUIC/BLAKE3 — no Croc relay handoff required | Peak direct P2P speed, roaming across Wi-Fi/cellular switches, serving multiple receivers (**Broadcast mode**), transfers without Croc relays, and strongest default security without 2FA (`Ed25519` + `BLAKE3`) | DataBeam, `sendme`, and DashBeam (AltSendme / [app.dashbeam.net](https://app.dashbeam.net)) |

On the [DataBeam website](https://wisesloth.pages.dev/DataBeam/), you can also compare **DataBeam vs DashBeam**, pick your platform installer, and open the full guide.

## Downloads

| Platform | Package / Requirements | Direct Latest Link | Platform Notes |
| --- | --- | --- | --- |
| **Windows** | Portable EXE (`x64`) | [databeam_windows-x64.exe](https://github.com/vinay-winai/DataBeam/releases/latest/download/databeam_windows-x64.exe) | Portable executable; updates in place |
| **macOS** | Apple Silicon / Universal DMG | [databeam_macos-aarch64.dmg](https://github.com/vinay-winai/DataBeam/releases/latest/download/databeam_macos-aarch64.dmg) · [databeam_macos-universal.dmg](https://github.com/vinay-winai/DataBeam/releases/latest/download/databeam_macos-universal.dmg) | Updates in place when installed as a `.app` in a writable folder; enter your device login password and click **Always Allow** on the Keychain prompt after updates ([troubleshoot.md](troubleshoot.md)) |
| **Linux (`x86_64`)** | AppImage (`x86_64`) | [DataBeam-x86_64.AppImage](https://github.com/vinay-winai/DataBeam/releases/latest/download/DataBeam-x86_64.AppImage) | AppImage only; updates in place |
| **Linux (`aarch64`)** | AppImage (`ARM64`) | [DataBeam-aarch64.AppImage](https://github.com/vinay-winai/DataBeam/releases/latest/download/DataBeam-aarch64.AppImage) | AppImage only; updates in place |
| **Android** | Signed APK (`Android 8.0+ · ARM64`) | [DataBeam_android-arm64.apk](https://github.com/vinay-winai/DataBeam/releases/latest/download/DataBeam_android-arm64.apk) | Also available via the [Google Play closed testing group](https://groups.google.com/g/databeam-closed-test) |
| **iOS** | Not yet available | [crocapp.dev](https://crocapp.dev/) | Recommended Croc client for iOS transfers |

Every GitHub Release attaches `SHA256SUMS.txt` checksums for its binaries. See [troubleshoot.md](troubleshoot.md) for platform tips and release news.

## Features

### Across Desktop & Android
- **Native Performance, No WebView or Tauri:** Built with native Rust (`eframe` / `egui`) on Desktop and native Kotlin UI on Android.
- **Multi-File, Folders, & Text:** Send multiple files and entire folders at once, or send/receive UTF-8 text in Croc mode (saved text history stores up to `8 MiB` UTF-8 per entry; Android caps received text display at `8 Mi`-characters — send larger content as a file).
- **Short & Custom Codes + QR Handoff:** Generate memorable 3-word phrases or enter custom codes (`7+` characters in Croc and EasySendMe; Croc custom codes cannot end in `esm`), and share transfer codes or Sendme tickets via scannable QR codes.
- **Broadcast Mode (Sendme):** Keep serving the same files or folder to multiple receivers until stopped.
- **Two-Factor SAS Verification (`Croc` & `EasySendMe`):** Optional **Verify 2 code words before transfer (2FA)** confirms matching 2-word Short Authentication Strings on both peers and persists across retries and trusted resumes (plain Sendme authenticates keys via its cryptographic ticket; avoid predictable custom codes when 2FA is off).
- **Smart Resume, File-Diff Review, & Overwrite Safety:** Resume interrupted Croc receives with file-level `Replace`, `Add`, and `Remove` diffs while preserving matching partial bytes, or resume Sendme / EasySendMe transfers automatically from local verified blob data. Incoming transfers preserve existing files/folders with conflict-safe names (**Always unwrap payload after download** is on by default), and can skip byte-identical individually selected files when sending.
- **Empty Directory Preservation & Wrapper Safety:** Received bundles preserve files and folder structure (unwrapped into the destination folder by default, or inside `*_databeam` wrapper folders when **Always unwrap payload after download** is turned off); CLI Sendme collections without an enclosing folder are placed in a `*_databeam` folder while existing sender folders are kept intact. Empty directories in Sendme/EasySendMe are preserved between DataBeam peers via a bounded `.databeam-directories-v1.json` metadata blob.
- **Croc Routing, Relay Pool, & Custom Relays:** Supports four Croc file routing modes (`Auto`, `Prefer Direct` with Tailcat P2P/DERP, `Prefer Relay (keep LAN)`, and `Always Relay`) plus a selectable list of saved custom Croc relays (`None` for auto public relays, per-item health checks, and required relay passwords for non-public/non-loopback relays; non-loopback custom relays are strictly isolated to non-browser Croc transfers, while loopback relays can also be used by EasySendMe handoffs). Uses DataBeam's public Croc relay pool and dedicated EasySendMe relay list synced from `relays.getcroc.com` TXT over DoH (`1.1.1.1` / `8.8.8.8` / `dns.google`) and backup [croc-relays.json](https://wisesloth.pages.dev/DataBeam/croc-relays.json) (checked at most once every 6 hours, with offline fallback), shows live `Direct` / `DERP relay` / `Relay` routes, offers manual Croc/Sendme relay reachability tests in Settings, and provides replacement sender codes + Sendme fallback guidance when public relays are unreachable.
- **Send to browser:** Quick action prepares a public-relay Croc file transfer (with sender 2FA off for one-tap browser handoff; live [getcroc.com](https://getcroc.com) transfers also support 2FA when enabled) with receiver instructions for [getcroc.com](https://getcroc.com). Receive links also honor `pake=pq` / `pake=spake2` (defaulting to `auto`).
- **Paired Devices & Nearby Discovery:** Pair Desktop and Android peers via QR with a 2-device confirmation code, with no global device ID: LAN uses **5-minute rotating HMAC tags** (plus paired-peer same-subnet UDP `41729` heartbeats on Android for routers that drop multicast), and remote discovery uses **per-pair daily rotating keys** (`Pin + MRU-10` active slots; `pinned` stays intact across `LAN` / `Remote` / `Offline` flips). Discovery modes cover `Off`, `Paired only` (default), and `Everyone on LAN` (**Accept/Decline always required; auto-reverts after 15 minutes** — use only around trusted people). Paired devices support an **Auto-accept** switch and one-tap **Send to device** delivery.
- **Direct Wi-Fi Hotspot Handoff (Android Host → Android / Desktop Join):** Toggle the **`Direct Wi-Fi hotspot`** switch card inside **Send to device** to start a temporary, no-internet Android `LocalOnlyHotspot` (supports both paired and `Everyone on LAN` proximate devices, with an API 30+ `isStaApConcurrencySupported` hint on single-radio phones). Receivers see **`Join direct Wi-Fi`** / **`Accept without hotspot`** / **`Decline`**, and `auto_accept` pauses on unjoined hotspot offers so receivers never silently skip the faster link. Croc hotspot receives bridge directly to the host's loopback relay.
- **Themes & UI Polish:** Choose **Follow system**, **Light**, **Dark**, or **Original (black)** on Desktop and Android, with vector icons, a right-edge Quick Actions drawer, non-obstructing top toasts on Android, and saved **sent Croc text history** (`View` / `Copy`).
- **Encrypted Local State & Storage Cleanup:** Saved settings, paired peer records, transfer history secrets, and Croc text history sidecars are encrypted with `AES-256-GCM` (backed by DPAPI on Windows, macOS Keychain / Linux Secret Service with a guarded owner-only fallback keyfile when unavailable, and Android Keystore) and fail closed on tampering. Temporary hotspot passphrases are never persisted. Both Desktop and Android default to auto-clearing old history and inactive partial caches after 1 week (`Off` / `After 1 week` / `After 1 month` in Settings), without deleting saved files.
- **Troubleshoot Unread Badge:** Checks [troubleshoot.md](troubleshoot.md) on GitHub every 30 minutes and badges the Troubleshoot button whenever guide updates or release news change; opening the guide clears the unread marker.

### Desktop (`Windows`, `macOS`, `Linux AppImage`)
- **EasySendMe Auto-Retry on Failure:** Automatically schedules up to 3 retries on connection failures in EasySendMe mode (immediate on sender; `30s`–`120s` backoff on receiver; enabled by default and toggleable per transfer).
- **Save-Folder Staging:** Sendme and EasySendMe keep the **Blob Cache** in the chosen download folder by default on Desktop (`~1x` peak space on supported drives; `~2x` only when Blob Cache is set to OS temp or a custom folder on another drive, or falls back across drives).
- **In-App Logs & Text Panel:** Visible transfer logs inside the app plus a scrollable, selectable Croc received-text panel with **Copy text** and an expanded whitespace-preserving view.
- **Release Update Notifications & In-Place Desktop Updates:** Checks GitHub Releases (`releases/latest`) every 3 hours on Desktop and Android. Android shows a tappable update badge in the header when a newer stable version is published; Desktop verifies packages against `SHA256SUMS.txt`, updates portable Windows EXEs, macOS `.app` bundles in writable folders (verified via `Info.plist` and `lipo`), and Linux AppImages in place, and cleans up orphaned `.databeam-update-*` sibling workspaces left by earlier failed updates on a subsequent successful update.
- **System Tray Support:** Supported across Windows, macOS (menu bar icon), and Linux (KSNI indicator on X11/XWayland when a tray host is available); close-to-tray is enabled by default on Windows and configurable under **Window and tray** in Settings.

### Android (`Android 8.0+ · ARM64`)
- **Casual & Pro Profiles:** `Casual` (default) exposes **EasySendMe** alone on the home screen and sets Croc routing to **Prefer Relay (keep LAN)**; `Pro` enables choosing between **EasySendMe**, **Croc**, and **Sendme** on the home screen and sets Croc routing to **Prefer Direct**. Individual engines can also be toggled in Settings (keeping at least one enabled), while Quick actions, QR codes, and saved transfers continue to work with hidden engines.
- **Built-in Camera QR Scanner:** Uses CameraX + offline ZXing (with tap focus and automatic center focus sweep) to fill transfer codes or replacement resume codes.
- **Share Sheet, Picker, & Foreground Transfers:** Supports "Send with DataBeam" from system Share and selected-text menus, seekable descriptor-based source reads, and foreground `dataSync` notifications with live progress, rate, Stop, and tap-to-return (uses manual Pause/Resume & Retry; includes DoH `1.1.1.1`/`8.8.8.8`/`dns.google` relay DNS fallback if local DNS times out).
- **Storage Management (`~1x` vs `~2x`):** Default Croc receives on Android 10+ write directly into pending `Downloads/DataBeam` files using `~1x` free space, while Sendme and EasySendMe verify a private blob cache before exporting (`~2x` peak space on Android).

## Privacy & Security

DataBeam connects peers directly or over public/custom Croc or Iroh relays with end-to-end encryption and runs **no developer servers, analytics, or telemetry**. Paired-device discovery avoids persistent global device IDs by using 5-minute rotating HMAC tags on LAN and per-pair daily rotating keys for remote discovery (`Everyone on LAN` broadcasts a display name only while active and auto-reverts to `Paired only` after 15 minutes). Apart from user-initiated transfers, the app only checks [troubleshoot.md](troubleshoot.md) on GitHub (every 30 minutes), syncs the public Croc relay pool via DoH TXT (`relays.getcroc.com` over `1.1.1.1`/`8.8.8.8`/`dns.google`) and [croc-relays.json](https://wisesloth.pages.dev/DataBeam/croc-relays.json) (at most once every 6 hours), and checks stable GitHub Releases (`releases/latest`, at most once every 3 hours; Desktop updater also uses DoH fallback if needed) for update notifications. On Android, permissions are limited to network/Wi-Fi state (including `CHANGE_WIFI_MULTICAST_STATE` for LAN discovery and `NEARBY_WIFI_DEVICES` with `neverForLocation` on Android 13+, or `maxSdkVersion="32"` location permission on Android 8–12 strictly for `LocalOnlyHotspot` handoff), optional Camera access for QR scanning, and notifications/`dataSync` foreground service during active transfers. See [docs/privacy.html](docs/privacy.html) for the full Privacy Policy (contact: `goodslothplay@gmail.com`).

## VirusTotal Report (Windows EXE)

- **Windows EXE scan (`v1.0.4`):** [View VirusTotal Report](https://www.virustotal.com/gui/file/e712a99857b73b15100dc5d8038c695f3dc39796df2b6dad74b3e3dbd79294f3) (`SHA-256: e712a99857b73b15100dc5d8038c695f3dc39796df2b6dad74b3e3dbd79294f3`). All release binaries also include per-file `SHA256SUMS.txt` checksums directly on [GitHub Releases](https://github.com/vinay-winai/DataBeam/releases/latest).

## Screenshot Gallery

Fresh **v1.4.0** captures (Dark theme by default; Light theme shown in Desktop slot 10) across **Desktop (Windows, isolated config)** and **Mobile (Android phone & tablet)** — free of private IPs or personal files. Click any screenshot to view full size, or browse the earlier [feature gallery](https://wisesloth.pages.dev/DataBeam/gallery.html) ([docs/gallery.html](docs/gallery.html)).

### Desktop (`v1.4.0`)

| Home & Discovery Pill | `Everyone on LAN` (Radar Warning) |
| --- | --- |
| <a href="docs/screenshots/v1.4.0/desktop/01_home.jpg"><img src="docs/screenshots/v1.4.0/desktop/01_home.jpg" alt="Desktop Home and Discovery Pill" width="380"></a><br>Home view with `Croc`, `Sendme`, `EasySendMe`, `Ticket`, Quick Actions, and the matching `Discovery: Paired only` pill. | <a href="docs/screenshots/v1.4.0/desktop/02_home_everyone_on_lan.jpg"><img src="docs/screenshots/v1.4.0/desktop/02_home_everyone_on_lan.jpg" alt="Desktop Everyone on LAN Warning" width="380"></a><br>Amber sector-radar pill with inline safety warning, manual Accept/Decline notice, and 15-minute auto-revert timer. |

| Send Queue (EasySendMe) | Croc Text Compose |
| --- | --- |
| <a href="docs/screenshots/v1.4.0/desktop/03_send_easysendme.jpg"><img src="docs/screenshots/v1.4.0/desktop/03_send_easysendme.jpg" alt="Desktop EasySendMe Send View" width="380"></a><br>Short-code EasySendMe setup with `-esm` custom code, optional 2FA, and `Auto-retry on failure`. | <a href="docs/screenshots/v1.4.0/desktop/04_send_croc_text.jpg"><img src="docs/screenshots/v1.4.0/desktop/04_send_croc_text.jpg" alt="Desktop Croc Text Compose" width="380"></a><br>Direct UTF-8 text transfer compose view with optional 2-word verification. |

| Send to Browser | Receive |
| --- | --- |
| <a href="docs/screenshots/v1.4.0/desktop/05_send_to_browser.jpg"><img src="docs/screenshots/v1.4.0/desktop/05_send_to_browser.jpg" alt="Desktop Send to Browser" width="380"></a><br>Public-relay `getcroc.com` sharing setup for browser receivers. | <a href="docs/screenshots/v1.4.0/desktop/06_receive.jpg"><img src="docs/screenshots/v1.4.0/desktop/06_receive.jpg" alt="Desktop Receive View" width="380"></a><br>EasySendMe/Ticket receive screen with code input, 2FA toggle, save folder, and `Auto-retry`. |

| Transfer History | Settings (Pairing, Storage & Tray) |
| --- | --- |
| <a href="docs/screenshots/v1.4.0/desktop/07_history.jpg"><img src="docs/screenshots/v1.4.0/desktop/07_history.jpg" alt="Desktop Transfer History" width="380"></a><br>Receive/Send filters, partial vs complete views, and per-engine filtering. | <a href="docs/screenshots/v1.4.0/desktop/08_settings.jpg"><img src="docs/screenshots/v1.4.0/desktop/08_settings.jpg" alt="Desktop Settings" width="380"></a><br>Themes, Paired devices (no global ID, remote slots), `~1x` Blob Cache staging, auto-clear, and tray options. |

| Pair Device QR | Light Theme |
| --- | --- |
| <a href="docs/screenshots/v1.4.0/desktop/11_pairing_qr.jpg"><img src="docs/screenshots/v1.4.0/desktop/11_pairing_qr.jpg" alt="Desktop Pair Device QR Modal" width="380"></a><br>Single-use expiring QR code and pairing code modal (Dark theme). | <a href="docs/screenshots/v1.4.0/desktop/09_home_light_theme.jpg"><img src="docs/screenshots/v1.4.0/desktop/09_home_light_theme.jpg" alt="Desktop Light Theme Home" width="380"></a><br>One of 4 built-in themes (`Follow system`, `Light`, `Dark`, and `Original`). |

### Mobile (`Android`, phone & tablet)

| Send (`Casual`) | Send (`Pro`) | Quick Actions | `Everyone on LAN` |
| --- | --- | --- | --- |
| <a href="docs/screenshots/v1.4.0/mobile/01-send-casual-dark.png"><img src="docs/screenshots/v1.4.0/mobile/01-send-casual-dark.png" alt="Android Casual Send" width="200"></a><br>Clean default `EasySendMe` send screen. | <a href="docs/screenshots/v1.4.0/mobile/04-send-pro-dark.png"><img src="docs/screenshots/v1.4.0/mobile/04-send-pro-dark.png" alt="Android Pro Send" width="200"></a><br>`Pro` mode unlocks the transfer engine picker. | <a href="docs/screenshots/v1.4.0/mobile/02-quick-actions.png"><img src="docs/screenshots/v1.4.0/mobile/02-quick-actions.png" alt="Android Quick Actions" width="200"></a><br>One-tap Send and Devices drawer with `Discovery mode`. | <a href="docs/screenshots/v1.4.0/mobile/03-quick-actions-everyone.png"><img src="docs/screenshots/v1.4.0/mobile/03-quick-actions-everyone.png" alt="Android Everyone on LAN Radar Warning" width="200"></a><br>Amber sector-radar icon, safety warning, and 15-min countdown. |

| Send Text (Croc) | Receive & QR Scan | Transfer History | Direct Wi-Fi Offer |
| --- | --- | --- | --- |
| <a href="docs/screenshots/v1.4.0/mobile/06-send-text.png"><img src="docs/screenshots/v1.4.0/mobile/06-send-text.png" alt="Android Croc Text Compose" width="200"></a><br>Croc text sharing with custom code and 2FA. | <a href="docs/screenshots/v1.4.0/mobile/07-receive.png"><img src="docs/screenshots/v1.4.0/mobile/07-receive.png" alt="Android Receive Screen" width="200"></a><br>Paste code/link or launch offline `Scan QR`. | <a href="docs/screenshots/v1.4.0/mobile/08-history.png"><img src="docs/screenshots/v1.4.0/mobile/08-history.png" alt="Android Transfer History" width="200"></a><br>Incoming/Outgoing tabs with engine and status filters. | <a href="docs/screenshots/v1.4.0/mobile/14-incoming-hotspot-offer.png"><img src="docs/screenshots/v1.4.0/mobile/14-incoming-hotspot-offer.png" alt="Android Direct Wi-Fi Hotspot Offer" width="200"></a><br>Centered `Join direct Wi-Fi` action prioritizing hotspot handoff. |

| Settings | Transfers & Routing | Relays & Diagnostics | Tablet Layout |
| --- | --- | --- | --- |
| <a href="docs/screenshots/v1.4.0/mobile/09-settings-top.png"><img src="docs/screenshots/v1.4.0/mobile/09-settings-top.png" alt="Android Settings" width="200"></a><br>`Casual`/`Pro` switch, Appearance, Paired devices, Storage, and Background. | <a href="docs/screenshots/v1.4.0/mobile/12-settings-transfers.png"><img src="docs/screenshots/v1.4.0/mobile/12-settings-transfers.png" alt="Android Transfers and Routing Settings" width="200"></a><br>Engine visibility toggles, Croc routing, VPN wait auto-scaling, and duplicate skipping. | <a href="docs/screenshots/v1.4.0/mobile/11-settings-relays.png"><img src="docs/screenshots/v1.4.0/mobile/11-settings-relays.png" alt="Android Relays Settings" width="200"></a><br>Public relay mode, custom Croc relay list, and manual reachability checks. | <a href="docs/screenshots/v1.4.0/mobile/15-tablet-quick-actions.png"><img src="docs/screenshots/v1.4.0/mobile/15-tablet-quick-actions.png" alt="Android Tablet Quick Actions" width="200"></a><br>Landscape tablet view with `VPN detected · 30s wait` pill and radar warning. |

## Architecture, Building, & Contributing

- **Bundled Croc Engine:** Both Desktop and Android bundle DataBeam's patched Croc engine (configured via [patches/croc-engine.json](patches/croc-engine.json) and [android/croc-engine.json](android/croc-engine.json)) with GUI telemetry, isolated diagnostic logging, and `croc-relays.json` pool syncing. Desktop isolates Croc config/ticket temp state in app directories and restores its cached binary if damaged; Android packages `libcroc.so` in `jniLibs` and executes it from Android's read-only native library directory using app-private working storage.
- **Embedded Sendme Engine:** Vendored under [`third_party/sendme`](third_party/sendme) (built around Iroh QUIC/BLAKE3 blobs with rolling transfer telemetry, route reporting, and empty-directory preservation). See [android/README.md](android/README.md) for Android networking notes.
- **Building from Source & Contributing:**
  - Desktop setup, checks, and build steps: [CONTRIBUTING.md#desktop-setup--checks](CONTRIBUTING.md#desktop-setup--checks)
  - Android setup, checks, and build steps: [CONTRIBUTING.md#android-setup--checks](CONTRIBUTING.md#android-setup--checks) · [android/README.md](android/README.md)
