# News
## Google Play closed testing Invite
**Please join this group to participate in google play closed testing**
https://groups.google.com/g/databeam-closed-test

## DataBeam 1.0.3 released

`v1.0.3` (Desktop and Android `versionCode` 820) expands the public Croc relay pool to **6 relays** (`relay.crocapp.dev:9009`, `compat_pool_sizes [4, 5, 6]`) with live `relays.getcroc.com` DoH TXT discovery and Cloudflare backup, fixes **VPN, high-latency, DNS, and IPv6 stalls** across Go `croc`, Sendme, Desktop, and Android (concurrent `2.5s`-grace DoH `A`/`AAAA` fallback, `45s` bounded Go writes, `25ms` header peeks, `1500ms` parallel local dials, `candidate-0` rotation, dynamic reconnect handshakes, `SENDME_RECEIVE_LOCK` wait exclusion, post-connect `>= 30s` Sendme metadata stage split, and adaptive `Auto` `7s → 30s` slow-path promotion), enables EasySendMe Phase 1 transient auto-retry, separates Croc/EasySendMe recent custom codes, blocks custom codes in **Send to browser**, warns on unsupported `&pake=pq` links, and adds Send-to-browser QR/link troubleshooting guidance.

## DataBeam 1.0.2 released

`v1.0.2` (Desktop and Android `versionCode` 819) upgrades the bundled **Croc engine to `v11.6.9` (`11.6.9-databeam`)** with `pake/v3 v3.2.2`, expands the default public Croc pool to **5 relays** (adding `croc.fyrastack.com:9009`), adds **6-hour cached Cloudflare relay-pool updates** (`croc-relays.json`) with **cross-pool compatible random send codes** and **automatic alternate-relay fallback** when receiving from older `4`-relay peers (`v1.0.1`, `croc v11.6.8`, `getcroc.com`), isolates Croc logger output to `stderr` so offline diagnostics never mix into received text, isolates Desktop `CROC_CONFIG_DIR` (`#34`), and aligns the Android navigation arrow.

## DataBeam 1.0.1 released

`v1.0.1` (Desktop and Android `versionCode` 818) adds encrypted **Croc text receive history** on Desktop and Android (`View`, `Copy`, and `Clear` in Receive History alongside file transfers, stored in AES-256-GCM sidecars up to 8 MiB UTF-8 outside history JSON indexes), updates Linux AppImage `.desktop` metadata, and upgrades Android `androidx.fragment` / `appcompat` dependencies.

This builds on **`v1.0.0`**, which upgraded Croc to `v11.6.8` (`11.6.8-databeam`, 7,223-word list) and Sendme / EasySendMe to `iroh` `1.6.0` / `iroh-blobs` `0.105.0`, added mutual two-factor SAS verification (`Verify SAS`), tab-safe transfer tracking, and encrypted local settings & history storage (clearing incompatible legacy pre-1.0.0 state once on upgrade).

## DataBeam for Android

The native Android app supports **Android 8.0+ on ARM64** phones and tablets.

[Android APK downloads](https://github.com/vinay-winai/DataBeam/releases)

Android shares the desktop transfer engines and adds Share Sheet support, camera QR scanning, and background transfer notifications.

- Send and receive files or text with Croc, Sendme, and EasySendMe; generate and scan transfer QR codes; optionally confirm two-factor SAS code words before transfer.
- Share files or text to DataBeam from other Android apps, with background transfer notifications.
- Follow the latest Direct/Relay path, payload progress, and elapsed time; view or copy received Croc text and open saved folders from Receive History.
- Public relay checks, Croc relay recovery and a Resend action to restart an interrupted send when its original files are still accessible.

The AArch64 AppImage also runs through DroidDeck on Android; it is separate from the native APK.

[Download DataBeam](https://wisesloth.pages.dev/DataBeam/)

# Troubleshooting DataBeam

## Updating older versions

**v0.6.8 and earlier:** [download the latest DataBeam from the website](https://wisesloth.pages.dev/DataBeam/) and install it manually once. The v0.6.7/v0.6.8 updater cannot find the new version-free download filenames. **v0.7.6 and later** can update through the app's Update button.

## Updating on macOS (Keychain prompt)

- After every update on macOS, Keychain may prompt for your device login password so the updated app binary can access DataBeam's saved storage encryption key. Enter your device login password and click **Always Allow** so DataBeam can unlock your saved settings and transfer history.

## Transfer issues

- If transfers are failing even when there is no issue with the sender, receiver, or relays, check your network and see if a VPN or DNS is causing this.

## For Mobile hotspot & cellular transfers

Always prefer this order:
- **EasySendMe / Sendme Direct**
- If Sendme is falling back to a slow relay and you have a high-speed connection (`5 MiB/s` or more), prefer **Croc Relay**.
- If you prefer not to use a relay, try **Croc Direct (Tailcat)**. On such networks, this performs similarly to Croc Relay at speeds of `5 MiB/s` or lower, and Croc transfers will see temporary dips in speed during completion of each file.

## Croc / EasySendMe Transfer Issues

- If transfer does not start and logs show any errors like (including not limited to) room not found or room unavailable/room full/peer left, sender should **retry with a different Code Phrase**. Avoid using simple codes like `1234567` or `aaaaaaa`.
- **Send to browser (`getcroc.com`):** Prefer scanning the **QR code** or opening the **Copy Link** URL instead of manually typing the code on `getcroc.com`. Manual typing has a higher failure rate (especially on slower connections or VPNs) because `getcroc.com` aborts unpinned relay checks after 3 seconds, whereas the QR/link pins the exact relay.

## Common UI Issues

- On Linux Wayland, if file drag-and-drop does not work, launch DataBeam with `env -u WAYLAND_DISPLAY databeam` to use XWayland. This workaround has been confirmed working. You can also use the file / folder buttons.
- If app width is small, UI presentation may not be desirable. In that case, please resize the app window.

## Suggestions

- EasySendMe / Sendme recommended for sensitive data transfers.
- If your device is low on storage space or you want fewer disk writes, use **Croc** on **Android** (or if Desktop Sendme falls back to cross-drive copy mode), as Croc uses ~1x peak space whereas Sendme/EasySendMe need ~2x at peak there. On **Desktop**, Sendme and EasySendMe stage in your save folder by default and move files into place (~1x peak space on supported drives).
- **Android settings profiles:** **Casual** (default) shows only **EasySendMe** in the home view and sets the Croc path preference to **Prefer Relay (keep LAN)**. **Pro** makes all engines selectable in the home view and sets the Croc path preference to **Prefer Direct**.

- **Croc**
Prefers a direct connection. If Croc selects a relay, it keeps that route for the rest of the transfer while the connection stays up. Supports resumable file transfers, text, and browser sharing.

- **Sendme**
Always prefers a direct connection and can switch from relay to direct mid-transfer when a suitable route becomes available. Transfers can continue across network changes and resume from saved data. Broadcast keeps sharing available for multiple receivers.

- **EasySendMe**
Sendme engine but with short Croc code. Croc delivers the sendme ticket, then Sendme transfers the files.
