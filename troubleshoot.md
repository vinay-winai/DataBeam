# News
## Google Play closed testing invite
**Please join this group to participate in Google Play closed testing.**
https://groups.google.com/g/databeam-closed-test

## DataBeam 1.2.0 released

`v1.2.0` (Desktop & Android `versionCode` 824, superseding `1.1.1`) splits local and peer VPN badges (header vs transfer card), adds WireSock VPN detection, fixes poisoned Sendme receive caches and pending peer-VPN wait hints, isolates Settings relay checks with a 5s staggered probe policy, updates custom relay UI & `croc-relays.json` to 8 relays, reduces release binary size (`opt-level = "s"`), and cleans up guides/UI wording.

## DataBeam 1.1.0 released

`v1.1.0` (Desktop & Android `versionCode` 822) adds selectable password-protected custom Croc relays, dedicated EasySendMe relay support, link-first Send-to-Browser UX, Android's live update-available badge, and Android Send-tab / receive-isolation fixes.

## DataBeam 1.0.4 released

`v1.0.4` (Desktop & Android `versionCode` 821) hardens VPN/DNS resilience, Peer VPN badges, Android QR scanning & Croc resume choices, and desktop updater DoH fallback.

## DataBeam 1.0.3 released

`v1.0.3` (Desktop and Android `versionCode` 820) expands the public Croc relay pool to **6 relays** (`relay.crocapp.dev:9009`, `compat_pool_sizes [4, 5, 6]`) with live `relays.getcroc.com` DoH TXT discovery and Cloudflare backup, fixes **VPN, high-latency, DNS, and IPv6 stalls** across Go `croc`, Sendme, Desktop, and Android (concurrent `2.5s`-grace DoH `A`/`AAAA` fallback, `45s` bounded Go writes, `25ms` header peeks, `1500ms` parallel local dials, `candidate-0` rotation, dynamic reconnect handshakes, `SENDME_RECEIVE_LOCK` wait exclusion, post-connect `>= 30s` Sendme metadata stage split, and adaptive `Auto` `7s → 30s` slow-path promotion), enables EasySendMe Phase 1 transient auto-retry, separates Croc/EasySendMe recent custom codes, blocks custom codes in **Send to browser**, warns on unsupported `&pake=pq` links, and adds Send-to-browser QR/link troubleshooting guidance.

## DataBeam for Android

The native Android app supports **Android 8.0+ on ARM64** phones and tablets.

[Android APK downloads](https://github.com/vinay-winai/DataBeam/releases)

Android shares the desktop transfer engines and adds Share Sheet support, camera QR scanning, and background transfer notifications.

- Send and receive files or text with Croc, Sendme, and EasySendMe; generate and scan transfer QR codes; optionally confirm two-factor SAS code words before transfer.
- Share files or text to DataBeam from other Android apps, with background transfer notifications.
- Follow the latest Direct/Relay path, payload progress, and elapsed time; view or copy received Croc text and open saved folders from History → Incoming.
- Public relay checks, Croc relay recovery and a Resend action to restart an interrupted send when its original files are still accessible.

The AArch64 AppImage also runs through DroidDeck on Android; it is separate from the native APK.

[Download DataBeam](https://wisesloth.pages.dev/DataBeam/)

# Troubleshooting DataBeam

## Updating older versions

**v0.6.8 and earlier:** [Download the latest DataBeam from the website](https://wisesloth.pages.dev/DataBeam/) and install it manually once. The v0.6.7/v0.6.8 updater cannot find the new version-free download filenames. **v0.7.6 and later** can update through the app's Update button.

## Updating on macOS (Keychain prompt)

- After every update on macOS, Keychain may prompt for your device login password so the updated app binary can access DataBeam's saved storage encryption key. Enter your device login password and click **Always Allow** so DataBeam can unlock your saved settings and transfer history.

## Transfer issues

- If transfers are failing even when there is no issue with the sender, receiver, or relays, check your network and see if a VPN or DNS is causing this.
- **Dual-VPN transfers (`Sendme` / `EasySendMe` vs `Croc`):** If both sender and receiver are connected through VPNs (especially free or high-latency VPNs across different regions), `Sendme` or `EasySendMe` pause/resume or long transfers may stall or drop due to public Iroh relay throttling (`connection lost`). Partial data remains saved locally — tap **Resume** on the receiver (or **Resend** on the sender to start a fresh stream), or switch to **Croc** (preferably with a custom Croc relay configured in Settings, or **Prefer Direct**) for better dual-VPN stability.
- **Custom Croc relays:** Custom relays configured in **Settings → Relays** apply strictly to non-browser **Croc** transfers (non-public/non-loopback relays require the same relay password on both peers; **Send to browser** always uses public relays, and **EasySendMe** uses public/ESM relays except for loopback custom relays).

## For Mobile hotspot & cellular transfers

Always prefer this order:
- **EasySendMe / Sendme Direct**
- If Sendme is falling back to a slow relay and you have a high-speed connection (`5 MiB/s` or more), prefer **Croc** with **Prefer Relay (keep LAN)** or **Always Relay**.
- If you prefer not to use a relay, try **Croc** with **Prefer Direct** (Tailcat). On such networks, this performs similarly to Croc relays at speeds of `5 MiB/s` or lower, and Croc transfers will see temporary dips in speed during completion of each file.

## Croc / EasySendMe Transfer Issues

- If a transfer does not start and status or logs show errors such as room not found, room unavailable, room full, or peer left, the sender should **retry with a different Code Phrase**. Avoid using simple codes like `1234567` or `aaaaaaa`.
- **Send to browser (`getcroc.com`):** Prefer scanning the **QR code** or opening the **Copy Link / Copy link** URL instead of manually typing the code on `getcroc.com`. Manual typing has a higher failure rate (especially on slower connections or VPNs) because `getcroc.com` aborts unpinned relay checks after 3 seconds, whereas the QR/link pins the exact relay.

## Common UI Issues

- On Linux Wayland, if file drag-and-drop does not work, launch DataBeam with `env -u WAYLAND_DISPLAY ./DataBeam-x86_64.AppImage` (or your AppImage/binary path) to use XWayland. This workaround has been confirmed working. You can also use the file / folder buttons.
- If app width is small, UI presentation may not be desirable. In that case, please resize the app window.

## Suggestions

- EasySendMe / Sendme recommended for sensitive data transfers.
- If your device is low on storage space or you want fewer disk writes, use **Croc** on **Android 10+** with the default `Downloads/DataBeam` folder (direct ~1× peak space; Android 8–9, custom folders, or staged fallback use ~2× like Sendme/EasySendMe). On **Desktop**, Sendme and EasySendMe stage **receives** in your save folder by default (~1× peak space on supported drives; **sends** use OS temp unless a Custom Blob Cache folder is chosen, and cross-drive fallback uses ~2×).
- **Android settings profiles:** **Casual** (default) shows only **EasySendMe** in the home view and sets Croc routing to **Prefer Relay (keep LAN)**. **Pro** makes all engines selectable in the home view and sets Croc routing to **Prefer Direct**. Switching **Pro → Casual** resets transfer defaults and deletes saved custom Croc relays and passwords (your saved files and history are kept).

- **Croc**
Defaults to **Prefer Relay (keep LAN)** (or **Prefer Direct** on Android **Pro** / when changed in Settings). If Croc selects a relay, it keeps that route for the rest of the transfer while the connection stays up. Supports resumable file transfers, text, and browser sharing.

- **Sendme**
Always prefers a direct connection and can switch from relay to direct mid-transfer when a suitable route becomes available. Transfers can continue across network changes and resume from saved data. Broadcast keeps sharing available for multiple receivers.

- **EasySendMe**
Sendme engine but with short Croc code. Croc delivers the sendme ticket, then Sendme transfers the files.
