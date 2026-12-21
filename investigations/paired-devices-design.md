# Paired Devices Design & Codebase Findings

Design spec capturing every architectural decision, security guardrail, OS constraint, and codebase finding agreed before implementation.

## 1. Goals & Scope

- Add one unified **Paired Devices** feature across Desktop and Android without modifying the transfer engines (`croc`, `sendme`, `iroh-blobs`), without adding Location permissions, and without running any new backend/push server.
- **Phase 1 + Phase 2 unified over one `iroh 1.6.0` control endpoint (app-open first):**
  - **One-time pairing** via QR code (or copyable pairing code) storing peer display name, `EndpointId`, and per-device policy (`Ask` vs `Auto-accept`).
  - **LAN discovery:** Desktop `mdns-sd` (new crate dependency needed) + Android `NsdManager` — zero Location permissions.
  - **WAN discovery/offers:** Reuse the exact same encrypted control offer format over `iroh` public-key addressing (already provides NAT hole-punching + relays) whenever both apps are open.
  - Actual file/text bytes continue to move exclusively over the existing **Sendme / EasySendMe / Croc** engines; the control channel only exchanges bounded encrypted offers (ticket/code + summary metadata).
- **Explicitly deferred / skipped:**
  - **Trusted Wi-Fi SSID/BSSID auto-switching** (skipped: requires `ACCESS_FINE_LOCATION` on Android, Location Services on macOS Sonoma/Sequoia and Windows 11 24H2+, and SSID alone is spoofable).
  - **Custom FCM / UnifiedPush wakeup server** (only revisit if waking a fully closed Android app over WAN becomes a top request).
  - **Public Croc relays as an inbox/presence server** (do not abuse public Croc relays for always-on signaling; keep them strictly for transfers).
  - **24/7 Android background listener** (deferred; see Android 15 `dataSync` finding below). An opt-in "Stay reachable in background" foreground toggle can be considered later once core pairing works.

## 2. Key Codebase Findings (Verified)

- **Existing dependencies & crypto:**
  - `Cargo.lock` already includes `iroh = 1.6.0`, `iroh-relay = 1.6.0`, and `ed25519 = 3.0.0`.
  - `android/native/Cargo.toml` already depends on `iroh = "1.6.0"` and `tokio`.
  - `iroh 1.6.0` does **not** bundle mDNS directly anymore; LAN discovery must be wired externally (`mdns-sd` on Desktop, `NsdManager` on Android) to feed transient LAN hints to the `iroh` endpoint.
  - `iroh 1.6.0` provides TLS 1.3 mutual authentication by Ed25519 public key (`EndpointId`), connection screening (`incoming-filter` / `screening-connection` examples in `iroh-1.6.0`), NAT traversal, and relay fallback — no custom crypto protocol is needed.
- **Android permissions already declared (`android/app/src/main/AndroidManifest.xml`):**
  - Already has `INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_MULTICAST_STATE`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`, `WAKE_LOCK`, `CAMERA`.
  - Does **not** declare any Location permission (`ACCESS_FINE_LOCATION` / `ACCESS_COARSE_LOCATION`). Keep it that way.
- **Existing encrypted storage:**
  - Desktop: `src/secure_storage.rs` (AES-256-GCM envelope backed by DPAPI / OS keyring).
  - Android: `android/app/src/main/java/com/vinaywinai/databeam/SecureStorage.kt` (AES-256-GCM envelope backed by Android Keystore KEK).
- **Existing Android transfer rules (`android/TRANSFER_RULES.md`):**
  - Preserve all sender/receiver completion, cache-reuse, pause/resume, and cleanup invariants.
  - `TransferService.kt` handles active transfer foreground service lifecycle and `NativeBridge.kt` bridges JNI calls to `android/native/src/lib.rs`.
- **Android 15+ background service finding (verified):**
  - `FOREGROUND_SERVICE_DATA_SYNC` is capped by Android 15 (API 35+) at a **cumulative 6 hours per 24-hour period** in the background (shared across all `dataSync` services in the app), throwing `ForegroundServiceDidNotStopInTimeException` if `stopSelf()` is not called in `onTimeout(startId, flags)`.
  - Setting battery optimization to **"Unrestricted"** (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`) **does NOT bypass or reset** this 6-hour limit — only bringing the app back to the foreground resets it.
- **Repository state after module split (`b1785fd`..`a515f7e`):**
  - `src/backend.rs` (9,749 lines) is already split into `src/backend/{mod,tools,relays,croc,sendme,tests}.rs`.
  - `src/main.rs` (17,227 lines) is already split into `src/main.rs` (~1,734 lines) + `src/app_{state,transfer,settings_ui,history_ui,views,parsers,tests}.rs`.
  - `MainActivity.kt` (3,125 lines) is already split into `MainActivity.kt` (~1,900 lines) + `MainActivity{Settings,History,Prompts}.kt`.
  - Current UI palette on both Desktop (new `Dark` slate `#0D0F14/#13161D/#181C24`, plus `Original (black)` `#080808/#0C0C0C/#121212` and `Light`) and Android (`#0D0F14/#13161D/#161A22`, `rippleRounded`, `cardSurface`, compact painted-icon `Quick actions` pill) is in place.
  - Keep `src/theme.rs` rules from `AGENTS.md`: no unverified Unicode/geometric glyphs in Desktop egui strings; avoid double-AA `StrokeKind::Inside` over small solid rounded accent buttons (`BUTTON_ROUNDING = 8`, `7` for height `<= 26`).

## 3. Identity & Persistence Rules (`iroh`)

| Item | Persisted? | Details |
| --- | --- | --- |
| Control-channel `SecretKey` (Ed25519 private key) | **Yes (encrypted)** | Stored via `secure_storage.rs` / `SecureStorage.kt`. Never leaves the device. |
| Control-channel `EndpointId` / `NodeId` (public key) | **Yes (paired list)** | Pinned by paired peers so they authenticate each other without re-scanning QR codes. |
| Control-channel `EndpointAddr` / `NodeAddr` (IPs, ports, relay URLs) | **No** | Resolved dynamically via mDNS/NSD on LAN or `iroh` relay/lookup on WAN; never persisted as fixed addresses. |
| Transfer `Sendme` / `EasySendMe` `SecretKey` & `EndpointId` | **No** | Fresh ephemeral identity per transfer ticket, unchanged from today, so public transfers stay unlinkable. |

Additional identity privacy guardrails:
- Never include the pairing `EndpointId` inside Croc/Sendme transfer tickets or leak it to unpaired peers.
- In **`Paired only`** mode, mDNS/NSD should advertise a rotating/salted tag rather than the raw `EndpointId` so bystanders on public Wi-Fi cannot track the device across networks.
- Provide a **"Reset pairing identity"** action that deletes the stored control `SecretKey`, drops all paired devices, and generates a new key immediately.

## 4. Discovery Modes & User Experience

Three simple modes (no Location permission):
1. **`Off`** — control listener and LAN advertisement disabled.
2. **`Paired only` *(default)*** — reject unknown `EndpointId`s in `iroh`'s incoming screening hook before reading any payload.
3. **`Everyone on LAN (Accept/Decline)`** — optionally with a timed auto-revert (e.g., 15 minutes). Never auto-accepts unpaired devices.

Per-device policy (for paired peers):
- **`Ask` *(default for friends/family & mandatory for unpaired)***: sender picks files and taps peer → receiver taps **Accept** (**1 click/tap**, zero codes/QRs).
- **`Auto-accept` *(optional for user's own devices, e.g., phone ↔ PC)***: **0 taps** on receiver (still enforces free-space checks and never overwrites existing files).

## 5. Security & Local-App Threat Model

- **QR pairing:** include a **one-time expiring token** (invalidated after use or short TTL) plus optional short-code confirmation so a leaked/old QR screenshot cannot silently pair later.
- **Unpaired spam/phishing protection:** in `Everyone on LAN` mode, always require **Accept/Decline**, rate-limit incoming prompts, and strictly length-cap and sanitize peer display names and file summaries.
- **Bounded control messages only:** JSON offers capped at **~64 KB max**. No raw file bytes, no executable paths/URLs, strict validation of transfer engine/code/ticket fields before handing anything to transfer logic.
- **Unpair / Revoke:** removes the peer's `EndpointId` immediately and drops any active/pending session or prompt from that peer.
- **Same-device malicious apps:**
  - **Android:** app sandbox protects `shared_prefs`, `files/`, and Keystore. Exported intents (`ShareActivity`) must strictly validate inputs and must never auto-pair or auto-send. Loopback sockets cannot impersonate paired peers because `iroh` requires the pinned Ed25519 key. Public `/sdcard/Download/DataBeam` remains user-accessible as expected. Root/Accessibility malware is outside user-space defense.
  - **Desktop:** same-user malware already has OS user permissions (DPAPI/keychain protects against other users and offline disk theft). `iroh`'s mutual Ed25519 auth still blocks unauthenticated loopback callers; incoming URLs/intents must never auto-pair or auto-accept without user action.
- **No silent custom-relay fallback:** existing `AGENTS.md` privacy-pin rule for custom Croc relays remains unchanged.

## 6. Interaction with Pause/Resume, Stop & App-Close Resume

Pairing sits **above** the existing transfer engines so existing resume/cleanup semantics remain intact:
- **Pause/Resume while sender is live** (Sendme Broadcast or live one-shot): unchanged.
- **Sender stopped / app closed → Resend:** when the paired peer is online, the sender can send a **replacement offer** bound to the same authenticated `EndpointId` and matching content hash. Receiver resumes in 1 tap (or automatically if `Auto-accept` is enabled) and reuses verified partial data.
- **Receiver stopped / app closed:** partial cache stays on disk as before; resuming against the paired sender reuses it.
- **Hijack protection:** auto-matching a replacement offer **requires both** a matching paired `EndpointId` **and** a matching content hash.
- **Peer offline fallback:** cleanly falls back to standard Croc code / EasySendMe code / Sendme ticket / QR sharing.

## 7. Planned Module Layout

Keep glue edits in existing files small (~30–80 lines each) and isolate new code into ~8 focused files:
- **Shared Rust pairing core (reused by Desktop & Android JNI):**
  - `identity.rs` — control `SecretKey` generation/load/rotate, rotating mDNS tag, paired-device policy records
  - `protocol.rs` — bounded (~64 KB) versioned offer/pairing JSON schema, validation, sanitization, expiring pairing token
  - `transport.rs` — single `iroh 1.6.0` control endpoint, `EndpointId` incoming screening, send/receive offer streams, rate limiting
  - `discovery.rs` — Desktop `mdns-sd` advertiser/browser (feeding transient LAN address hints into `transport.rs`)
- **Desktop UI:** `src/pairing_ui.rs` (Settings pairing section, discovery mode selector, QR pairing modal, incoming Accept/Decline prompt, peer picker)
- **Android Kotlin:** `PairingStore.kt` (encrypted storage via `SecureStorage.kt`), `LanDiscovery.kt` (`NsdManager`), `PairingUi.kt` (peer picker, QR pairing, Accept/Decline UI, Settings section)

## 8. Suggested Testing & Verification Rules

- **Desktop:** isolate tests via `cargo test` (`TestSettingsEnv` / `SettingsFileGuard`) or `DATABEAM_SETTINGS_FILE=<temp-dir>\settings.json`.
- **Android:** test only against `com.vinaywinai.databeam.preview` (`-Ppreview=true`); never modify/clear `com.vinaywinai.databeam`. Back up/restore `.preview` `shared_prefs` around settings tests and clean up test payloads afterward.
- **Key checks before finishing:**
  - Unknown `EndpointId` rejected before payload read in `Paired only` mode.
  - Expired/reused pairing token rejected.
  - Oversized (>64 KB) or malformed offer JSON rejected safely.
  - Unpair immediately blocks subsequent offers and replacement offers.
  - Replacement offer with mismatched content hash never auto-matches an existing partial.
  - Transfer `Sendme` tickets use distinct ephemeral `EndpointId`s (never equal to pairing `EndpointId`).
  - No Location permission added to `AndroidManifest.xml`.
  - Rebuild `libdatabeam_android.so` via `python android/scripts/build.py --sdk X:/asproj --rust-only` after changing `android/native/` or shared Rust pairing code.

## 9. Repo Baseline at Handoff

- Branch: `main` at `a515f7e` (7 local commits ahead of `origin/main` at `cc4b52f`, **not pushed**).
- Note: Do **not** overwrite `android/app/build/outputs/bundle/release/app-release.aab` (matches tagged `v1.2.0` at `8c59084`).
- Open item from earlier session: live Android `.preview` ↔ PC E2E smoke test with rebuilt `libcroc.so` + `libdatabeam_android.so` and `af9cb49` fixes has not been run yet.
