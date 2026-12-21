# Paired Devices Design & Codebase Findings

Design spec capturing every architectural decision, security guardrail, OS constraint, and codebase finding agreed before implementation.

## 1. Goals & Scope

- Add one unified **Paired Devices** feature across Desktop and Android without modifying the transfer engines (`croc`, `sendme`, `iroh-blobs`), without adding Location permissions, and without running any new backend/push server.
- **Phase 1 + Phase 2 over ephemeral `iroh 1.6.0` control transport (app-open first, no global persistent `EndpointId`):**
  - **One-time pairing** via QR code (or copyable pairing code) storing peer display name, a unique 32-byte pairwise shared secret (`pair_psk`), and per-device policy (`Ask` vs `Auto-accept`).
  - **LAN discovery:** Desktop `mdns-sd` (new crate dependency needed) + Android `NsdManager` — zero Location permissions, advertising a rotating HMAC tag in `Paired only` mode.
  - **WAN discovery/offers:** Reuse the exact same bounded encrypted offer format over per-pair, time-rotating `iroh` rendezvous keys (`HKDF(pair_psk, time_bucket)`) whenever both apps are open — or stay LAN-only if zero relay metadata is preferred.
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

## 3. Identity & Persistence Rules (`iroh` — Avoiding a Persistent Global Node ID)

**Design constraint:** Unlike DashBeam (`tonyantony300/dashbeam`), which persists a single global Ed25519 `iroh` `SecretKey`/`NodeId` for paired devices, DataBeam should **avoid persisting a global `iroh` `SecretKey` / `EndpointId`**.

| Item | Persisted? | Details |
| --- | --- | --- |
| Pairwise shared secret (`pair_psk`, 32 random bytes per paired device) | **Yes (encrypted)** | Generated once during QR pairing; stored via `secure_storage.rs` / `SecureStorage.kt`. Unique per paired peer (unpairing/compromise of one peer never affects others). |
| Global control-channel `iroh` `SecretKey` / `EndpointId` | **No** | Never persisted to disk and never published globally to Pkarr or relays. |
| Control-channel `EndpointAddr` / `NodeAddr` (IPs, ports, relay URLs) | **No** | Resolved dynamically via mDNS/NSD on LAN or rotating rendezvous on WAN; never persisted as fixed addresses. |
| Transfer `Sendme` / `EasySendMe` `SecretKey` & `EndpointId` | **No** | Fresh ephemeral identity per transfer ticket, unchanged from today, so public transfers stay unlinkable. |

How LAN and WAN work **without** a persistent global `iroh` node ID:
- **LAN (`mDNS` / `NSD`):**
  - Use a **fresh ephemeral `iroh` `SecretKey` per app session** for the control transport.
  - Advertise a **rotating HMAC tag** derived from `pair_psk` + time bucket (e.g., 5-minute window) rather than any stable device ID.
  - Only a peer holding the matching `pair_psk` can recognize the tag; authenticate the session inside `iroh` using an HMAC/AEAD handshake bound to both TLS exporters (or `pair_psk`) + ephemeral peer keys so a MITM or spoofed local mDNS record cannot hijack it.
- **WAN (fundamental trade-off without a persistent server):**
  - Two devices on different networks cannot find a truly random ephemeral `EndpointId` without a shared rendezvous point.
  - **Recommended approach (no global persistent `EndpointId`):** derive a **per-pair, time-rotating rendezvous `iroh` keypair** from `HKDF(pair_psk, "databeam-pair-wan-v1", time_bucket)` (daily UTC bucket). Each paired relationship gets its own unlinkable rotating `EndpointId` — never a single global device ID shared across peers or across days!
  - **Resource & battery rules (app-open only):**
    - **No hard cap on total paired devices** — all paired devices remain usable on **LAN** (**1** single ephemeral listener) and via normal code/QR on WAN.
    - **Active WAN listeners capped at `10` using hybrid Pin + MRU:**
      - **Pinned** peers (e.g., user's own phone ↔ PC) reserve their WAN slot permanently and are never evicted.
      - Remaining slots (up to `10` total) fill automatically by **most recently paired or used on WAN** (including pairing time so a brand-new paired peer is immediately reachable over WAN without a chicken-and-egg gap; sending to an older unpinned peer promotes it back into the top 10).
    - **Rollover overlap only near bucket boundary:** spin up the adjacent UTC bucket listener only within **±10 minutes** of the UTC day boundary (keeping steady-state at ≤ 10 endpoints, not 20).
    - **No background WAN presence polling:** do not continuously ping all 10 peers to show "Online" dots; LAN shows live presence passively via mDNS/NSD, and WAN dials on tap (or on explicit refresh of the peer picker), falling back cleanly to code/QR if the peer is offline.
  - **Alternative fallback:** keep Pairing LAN-only (zero Pkarr/WAN relay exposure at all) and keep existing one-off Croc/EasySendMe/Sendme codes for WAN.
  - **Note on trade-off:** rotating rendezvous keys mean a small window of metadata visibility to the `iroh` relay for that specific pair during that time bucket (not across days, not linked across different friends), with no new server required.

Additional identity privacy guardrails:
- Never include any pairing key, tag, or rendezvous ID inside Croc/Sendme transfer tickets or leak them to unpaired peers.
- Provide a **"Reset all pairings"** action (wipes all stored `pair_psk` entries immediately) in addition to per-device **Unpair / Revoke**.

## 4. Discovery Modes & User Experience

Three simple modes (no Location permission):
1. **`Off`** — control listener and LAN advertisement disabled.
2. **`Paired only` *(default)*** — reject peers that do not match an active `pair_psk` (LAN HMAC tag or per-pair rotating WAN rendezvous) before reading any offer payload.
3. **`Everyone on LAN (Accept/Decline)`** — optionally with a timed auto-revert (e.g., 15 minutes). Never auto-accepts unpaired devices.

Per-device policy (for paired peers):
- **`Ask` *(default for friends/family & mandatory for unpaired)***: sender picks files and taps peer → receiver taps **Accept** (**1 click/tap**, zero codes/QRs).
- **`Auto-accept` *(optional for user's own devices, e.g., phone ↔ PC)***: **0 taps** on receiver (still enforces free-space checks and never overwrites existing files).

## 5. Security & Local-App Threat Model

- **QR pairing:** include a **one-time expiring token** (invalidated after use or short TTL) plus optional short-code confirmation so a leaked/old QR screenshot cannot silently pair later.
- **Replay & MITM protection:** authenticate control offers using `pair_psk` (per-pair AEAD/HMAC bound to the active `iroh` TLS session via exporter/keying material) with a fresh nonce + monotonic counter or short timestamp window, so replayed or MITM'd offers are rejected even if a LAN/relay packet is observed.
- **Unpaired spam/phishing protection:** in `Everyone on LAN` mode, always require **Accept/Decline**, rate-limit incoming prompts, and strictly length-cap and sanitize peer display names and file summaries.
- **Bounded control messages only:** JSON offers capped at **~64 KB max**. No raw file bytes, no executable paths/URLs, strict validation of transfer engine/code/ticket fields before handing anything to transfer logic.
- **Unpair / Revoke:** deletes that peer's `pair_psk` immediately and drops any active/pending session, rendezvous listener, or prompt from that peer (without affecting other paired devices).
- **Same-device malicious apps:**
  - **Android:** app sandbox protects `shared_prefs`, `files/`, and Keystore. Exported intents (`ShareActivity`) must strictly validate inputs and must never auto-pair or auto-send. Loopback sockets cannot impersonate paired peers because `iroh` requires the pinned Ed25519 key. Public `/sdcard/Download/DataBeam` remains user-accessible as expected. Root/Accessibility malware is outside user-space defense.
  - **Desktop:** same-user malware already has OS user permissions (DPAPI/keychain protects against other users and offline disk theft). `iroh`'s mutual Ed25519 auth still blocks unauthenticated loopback callers; incoming URLs/intents must never auto-pair or auto-accept without user action.
- **No silent custom-relay fallback:** existing `AGENTS.md` privacy-pin rule for custom Croc relays remains unchanged.

## 6. Interaction with Pause/Resume, Stop & App-Close Resume

Pairing sits **above** the existing transfer engines so existing resume/cleanup semantics remain intact:
- **Pause/Resume while sender is live** (Sendme Broadcast or live one-shot): unchanged.
- **Sender stopped / app closed → Resend:** when the paired peer is online, the sender can send a **replacement offer** authenticated under the same `pair_psk` and matching content hash. Receiver resumes in 1 tap (or automatically if `Auto-accept` is enabled) and reuses verified partial data.
- **Receiver stopped / app closed:** partial cache stays on disk as before; resuming against the paired sender reuses it.
- **Hijack protection:** auto-matching a replacement offer **requires both** authentication under the same `pair_psk` **and** a matching content hash.
- **Peer offline fallback:** cleanly falls back to standard Croc code / EasySendMe code / Sendme ticket / QR sharing.

## 7. Planned Module Layout

Keep glue edits in existing files small (~30–80 lines each) and isolate new code into ~8 focused files:
- **Shared Rust pairing core (reused by Desktop & Android JNI):**
  - `identity.rs` — per-pair `pair_psk` generation/load/revoke, rotating LAN HMAC tag, per-pair time-rotating WAN rendezvous key derivation (`HKDF`), paired-device policy records
  - `protocol.rs` — bounded (~64 KB) versioned offer/pairing JSON schema, validation, sanitization, expiring pairing token, replay-checked offer auth
  - `transport.rs` — ephemeral session `iroh 1.6.0` control endpoint (plus optional per-pair rotating rendezvous listeners for WAN), `pair_psk` authentication, send/receive offer streams, rate limiting
  - `discovery.rs` — Desktop `mdns-sd` advertiser/browser (feeding transient LAN address hints into `transport.rs`)
- **Desktop UI:** `src/pairing_ui.rs` (Settings pairing section, discovery mode selector, QR pairing modal, incoming Accept/Decline prompt, peer picker)
- **Android Kotlin:** `PairingStore.kt` (encrypted storage via `SecureStorage.kt`), `LanDiscovery.kt` (`NsdManager`), `PairingUi.kt` (peer picker, QR pairing, Accept/Decline UI, Settings section)

## 8. Suggested Testing & Verification Rules

- **Desktop:** isolate tests via `cargo test` (`TestSettingsEnv` / `SettingsFileGuard`) or `DATABEAM_SETTINGS_FILE=<temp-dir>\settings.json`.
- **Android:** test only against `com.vinaywinai.databeam.preview` (`-Ppreview=true`); never modify/clear `com.vinaywinai.databeam`. Back up/restore `.preview` `shared_prefs` around settings tests and clean up test payloads afterward.
- **Key checks before finishing:**
  - Peers without a matching `pair_psk` rejected before offer parsing in `Paired only` mode.
  - Expired/reused pairing token and replayed/out-of-window offers rejected.
  - Oversized (>64 KB) or malformed offer JSON rejected safely.
  - Unpair immediately deletes `pair_psk` and blocks subsequent offers and replacement offers (without affecting other paired peers).
  - Replacement offer with mismatched content hash never auto-matches an existing partial.
  - No global persistent `iroh` `SecretKey` / `EndpointId` stored on disk; WAN rendezvous IDs differ across pairs and across time buckets.
  - Transfer `Sendme` tickets use distinct ephemeral `EndpointId`s (never equal to any pairing/rendezvous key).
  - No Location permission added to `AndroidManifest.xml`.
  - Rebuild `libdatabeam_android.so` via `python android/scripts/build.py --sdk X:/asproj --rust-only` after changing `android/native/` or shared Rust pairing code.

## 9. Repo Baseline at Handoff

- Branch: `main` at `a515f7e` (7 local commits ahead of `origin/main` at `cc4b52f`, **not pushed**).
- Note: Do **not** overwrite `android/app/build/outputs/bundle/release/app-release.aab` (matches tagged `v1.2.0` at `8c59084`).
- Open item from earlier session: live Android `.preview` ↔ PC E2E smoke test with rebuilt `libcroc.so` + `libdatabeam_android.so` and `af9cb49` fixes has not been run yet.
