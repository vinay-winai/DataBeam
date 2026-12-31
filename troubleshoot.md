# News
## Google Play closed testing invite
**Please join this group to participate in Google Play closed testing.**
https://groups.google.com/g/databeam-closed-test

## DataBeam 1.6.0 released

`v1.6.0` (Desktop & Android `versionCode` 828, superseding `1.5.0`) adds **Sendme & EasySendMe modified-batch diff review** (`Replace`/`Add`/`Remove` preview keeping unchanged files' progress) with **upfront `1×`/`2×` free-space checks** using sparse-safe allocated-byte sizing, **`Delete old & start fresh`** (only when deleting the old partial frees enough space, with live recheck and safety guards) and **`Free up space`** recovery right inside the review dialog, **Advanced custom Iroh relay support** with fail-fast save-time verification, **per-relay TCP RTT (`ms`) diagnostics** and **EasySendMe relay pre-check/fallback**, a dismissible **Desktop cleanup result dialog** and Android Basic-mode cleanup/history-cap parity, **Windows installer-first website downloads** with the public **EasySendMe relay status page** (`https://stats.uptimerobot.com/XZFMcrsrOr`), aligned Desktop Croc Basic review buttons (`Keep current` / `Update and continue`), and refreshed documentation. No OCI relay server update is required.

## DataBeam for Android

The native Android app supports **Android 8.0+ on ARM64** phones and tablets.

[Android APK downloads](https://github.com/vinay-winai/DataBeam/releases)

Android shares the desktop transfer engines and adds Share Sheet support, camera QR scanning, and background transfer notifications.

- Send and receive files or text with Croc, Sendme, and EasySendMe; generate and scan transfer QR codes; optionally confirm two-factor SAS code words before transfer.
- Share files or text to DataBeam from other Android apps, with background transfer notifications.
- Follow the latest Direct/Relay path, payload progress, and elapsed time; view or copy received Croc text and open saved folders from History → Incoming.
- Public & custom relay checks (with latency), optional custom Iroh relay (Advanced), modified-batch diff review across Croc, Sendme, and EasySendMe, safe `Free up space` cleanup, Croc relay recovery, and a Resend action to restart an interrupted send when its original files are still accessible.

The AArch64 AppImage also runs through DroidDeck on Android; it is separate from the native APK.

[Download DataBeam](https://wisesloth.pages.dev/DataBeam/)

# Troubleshooting DataBeam

## macOS Permissions & Updating

- **Files and Folders:** Keep `DataBeam.app` in **`/Applications`** (running in-app updates from `~/Desktop`, `~/Documents`, or `~/Downloads` can fail with `Operation not permitted` due to macOS privacy/TCC restrictions on the update helper). Sending or saving files in `Desktop`, `Documents`, or `Downloads` may still ask for **Files and Folders** access once.
- **Keychain (`Always Allow`):** After every update on macOS (while builds are ad-hoc signed), Keychain may prompt for your device login password so the updated app binary can access DataBeam's saved storage encryption key. Enter your device login password and click **Always Allow** so DataBeam can unlock your saved settings and transfer history.
- **Incoming & Local Network (`croc` / `databeam`):** When macOS asks to allow **`croc`** (or `DataBeam`) to **accept incoming network connections** (Firewall) or find devices on your **Local Network** (macOS 15+/26+), click **Allow** — otherwise direct LAN transfers, Paired Devices discovery, and direct Wi-Fi hotspot transfers may fail or fall back to relays. Because builds are ad-hoc signed, Firewall/Local Network prompts may reappear after updates.

## Transfer issues

- If transfers are failing even when there is no issue with the sender, receiver, or relays, check your network and see if a VPN or DNS is causing this.
- **Paired Devices & `Everyone on LAN`:** Set discovery to **`Paired only`** (default) for paired devices anytime (`LAN` or remote, up to `10` active remote slots using `Pin + MRU-10` — pinning is independent of live `LAN`/`Remote` status). **`Everyone on LAN`** lets unpaired nearby devices appear in **Send to device**, always requires manual **Accept/Decline**, and **auto-reverts after 15 minutes**; use it only around trusted people and avoid it on public Wi-Fi.
- **Direct Wi-Fi hotspot (`LocalOnlyHotspot`):** Toggle the **`Direct Wi-Fi hotspot`** switch inside **Send to device** on Android before picking a proximate device (works for paired devices in any mode, and unpaired devices when both sides are in `Everyone on LAN`). Joining temporarily pauses regular Wi-Fi on the receiver and prompts Android's OS confirmation (on OnePlus/ColorOS, the system briefly opens the regular Wi-Fi list, filters down to only the `AndroidShare_…` network after ~2 s, and asks you to tap it); **Auto-accept** pauses on unjoined hotspot offers so receivers can tap **Join direct Wi-Fi** instead of skipping it. On updated DataBeam apps, direct Wi-Fi works regardless of which relay (public or custom) either device has selected. Strict non-bypassable VPNs (such as Proton VPN on Android without split tunneling) block direct Wi-Fi hotspot binding — pause the VPN, exclude DataBeam via split tunneling, or tap **Accept without hotspot**. On older single-radio phones without STA+AP concurrency (Android 11+ `isStaApConcurrencySupported`), enabling the hotspot may disconnect regular Wi-Fi before delivering an unpaired offer.
- **Local LAN discovery & Croc text:** On routers that drop Wi-Fi multicast, Android pairs exchange unicast UDP `41729` heartbeats on the same subnet to keep `LAN` status steady. DataBeam's Croc local-route probe waits up to `2 s` control + `2 s` data ports (`4 s` cap) and probes before dialing the real room so phone-to-phone text and small files connect `Direct` over LAN instead of falling back to relay or waiting on Tailcat.
- **Dual-VPN transfers (`Sendme` / `EasySendMe` vs `Croc`):** If both sender and receiver are connected through VPNs (especially free or high-latency VPNs across different regions), `Sendme` or `EasySendMe` pause/resume or long transfers may stall or drop due to public Iroh relay throttling (`connection lost`). Partial data remains saved locally — tap **Resume** on the receiver (or **Resend** on the sender to start a fresh stream), configure a self-hosted **Custom Iroh relay** in **Settings → Relays** (Advanced) for Sendme/EasySendMe payload transfers, or switch to **Croc** (preferably with a custom Croc relay configured in Settings, or **Prefer Direct**) for better dual-VPN stability.
- **Custom Croc relays:** Custom relays configured in **Settings → Relays** apply strictly to non-browser **Croc** transfers (non-public/non-loopback relays require the same relay password on both peers; **Send to browser** always uses public relays, and **EasySendMe** uses public/ESM relays except for loopback custom relays). Only **direct Wi-Fi hotspot** sends use an ephemeral password for the local relay, so normal same-LAN sends between peers using the same custom relay stay `Direct` (in Advanced mode, toggling hotspot on from an active transfer card notes that the receiver must match your custom relay).
- **Custom Iroh relay (Sendme, Advanced):** Optionally configure a single `https://` URL (`http://` allowed only for loopback/LAN; no credentials, query, or fragment) under **Settings → Relays** with a non-destructive `None (Default public Iroh relays)` off toggle, `Check` (`Reachable · <ms>ms`), `Edit`, and `Delete`. Save runs a mandatory fail-fast direct `iroh_relay` check (`15 s` deadline); cancelling, toggling off, or deleting aborts in-flight checks and resets controls. It acts as a strict privacy pin (no public n0 DNS/pkarr — rejects ID-only tickets and mismatched relay URLs), applies to Sendme transfers and EasySendMe **payload only** (pairing and Croc handoff are unaffected), and is preserved when switching **Advanced → Basic**.

## For Mobile hotspot & cellular transfers

Always prefer this order:
- **EasySendMe / Sendme Direct**
- If Sendme is falling back to a slow relay and you have a high-speed connection (`5 MiB/s` or more), prefer **Croc** with **Prefer Relay (keep LAN)** or **Always Relay**.
- If you prefer not to use a relay, try **Croc** with **Prefer Direct** (Tailcat). On such networks, this performs similarly to Croc relays at speeds of `5 MiB/s` or lower, and Croc transfers will see temporary dips in speed during completion of each file.

## Croc / EasySendMe Transfer Issues

- If a transfer does not start and status or logs show errors such as room not found, room unavailable, room full, or peer left, the sender should **retry with a different Code Phrase**. Avoid using simple codes like `1234567` or `aaaaaaa`.
- **Send to browser (`getcroc.com`):** Prefer scanning the **QR code** or opening the **Copy Link / Copy link** URL instead of manually typing the code on `getcroc.com`. Manual typing has a higher failure rate (especially on slower connections or VPNs) because `getcroc.com` aborts unpinned relay checks after 3 seconds, whereas the QR/link pins the exact relay.
- **Public relay status & fallbacks:** Check the public EasySendMe relay uptime at [UptimeRobot Status](https://stats.uptimerobot.com/XZFMcrsrOr). Settings → Relays checks report **`Reachable · <ms>ms`** latency (unreachable omits `ms`; Sendme public checks race default n0 relays in parallel with a `2 s` Ping/Pong RTT budget). EasySendMe automatically runs a **`2 s` quick TCP pre-check** on both sender and receiver (public relays only) to skip dead or blackholed relays, and Croc public-relay fallback tracks dead resolved IPs to avoid cycling back while senders retry up to `2` times on pre-handshake `EOF`.

## Common UI Issues

- On Linux Wayland, if file drag-and-drop does not work, launch DataBeam with `env -u WAYLAND_DISPLAY ./DataBeam-x86_64.AppImage` (or your AppImage/binary path) to use XWayland. This workaround has been confirmed working. You can also use the file / folder buttons.
- If app width is small, UI presentation may not be desirable. In that case, please resize the app window.

## Suggestions

- EasySendMe / Sendme recommended for sensitive data transfers.
- If your device is low on storage space or you want fewer disk writes, use **Croc** on **Android 10+** with the default `Downloads/DataBeam` folder (direct ~1× peak space; Android 8–9, custom folders, or staged fallback use ~2× like Sendme/EasySendMe). On **Desktop**, Sendme and EasySendMe stage **receives** in your save folder by default (~1× peak space on supported drives; **sends** use OS temp unless a Custom Blob Cache folder is chosen, and cross-drive fallback uses ~2×).
- **Safe storage cleanup (`Free up space`):** Both Desktop and Android include **`Settings → Storage → Free up space`** in Basic mode (and inline on low-storage failure cards; automatic launch prompt triggers at **`>= 1 GiB`** unused data) and **`Review and clean storage`** in Advanced mode (manual scans on Android hide the automatic freed line). Saved files and paused downloads are protected (re-checked at delete time), and both platforms show a dismissible **`OK`** freed-bytes result dialog.
- **App modes (`Basic` vs `Advanced`):** **Basic** (default) shows **EasySendMe** for files (and switches automatically to **Croc** for text), uses plain labels, and sets Croc routing to **Prefer Relay (keep LAN)**. **Advanced** makes all engines selectable and unlocks routing, custom Croc & Iroh relays, 2FA, Broadcast, Send to browser, filters, and diagnostics. Switching **Advanced → Basic** applies Basic defaults without wiping saved custom Croc or Iroh relays, 2FA preferences, paired devices, saved files, or history. While in Basic mode, 7-day auto-clear and the 20/20 history cap are enforced (your customized Advanced values return when you switch back). Full breakdown: [Basic vs Advanced guide](https://wisesloth.pages.dev/DataBeam/basic-vs-advanced.html).

- **Croc**
Defaults to **Prefer Relay (keep LAN)** (Android **Advanced** sets **Prefer Direct** on first switch when unset). If Croc selects a relay, it keeps that route for the rest of the transfer while the connection stays up. Supports resumable file transfers (including file-diff reviews), text, and browser sharing.

- **Sendme**
Always prefers a direct connection and can switch from relay to direct mid-transfer when a suitable route becomes available. Transfers can continue across network changes and resume from saved data, including modified-batch diff review (`Unchanged`, `Replace`, `Add`, `Remove`) for overlapping multi-file batches (removed blobs are excluded on export and freed when staging is removed). Supports Broadcast for multiple receivers and an optional **Custom Iroh relay** pin (Advanced).

- **EasySendMe**
Sendme engine with a short Croc code (Croc delivers the Sendme ticket, then Sendme transfers the files). Includes modified-batch diff review for overlapping multi-file batches (rejecting unrelated tickets to keep your old partial) and a `2 s` quick TCP pre-check on both sender and receiver for public relays. A **Custom Iroh relay** (Advanced) applies to the payload only; the Croc handoff uses public/ESM relays (or a loopback custom Croc relay).
