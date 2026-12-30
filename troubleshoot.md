# News
## Google Play closed testing invite
**Please join this group to participate in Google Play closed testing.**
https://groups.google.com/g/databeam-closed-test

## DataBeam 1.5.0 released

`v1.5.0` (Desktop & Android `versionCode` 827, superseding `1.4.1`) adds unified **`Basic` & `Advanced` app modes** (with Android first-launch onboarding, uniform orange Basic accent, and full guide at [Basic vs Advanced](https://wisesloth.pages.dev/DataBeam/basic-vs-advanced.html)), **offline LAN transfers** with an Android 11+ `netlinkrib` discovery bypass (`DATABEAM_ANDROID_LOCAL_IFACES`, widened `--local` discovery, `MulticastLock`, and offline Sendme LAN IPs), the **Send-page Direct Wi-Fi hotspot switch** across Croc, EasySendMe, and non-broadcast Sendme (with ephemeral local relay passwords when hosting so direct Wi-Fi works regardless of relay selection, while matching custom-relay LAN sends stay Direct), **VPN unvalidated-network detection** with a styled offline LAN bottom sheet, a styled **Transfer engine** picker sheet, **`Direct · Hotspot` / `Direct · Offline LAN` route labels** with active elapsed time & speed, a redesigned Android History **`Tap for more`** sheet, the **Windows Inno Setup installer** with **"Send with DataBeam"** right-click menu, **child process death guards** (Windows Job Objects / Linux `PR_SET_PDEATHSIG`), **public `getcroc.com` `relay=` link handling** with pre-Receive notice, Desktop `ReceiveEntry` relay pins, a **`12 s` Croc relay control handshake timeout**, and fixes for public-relay LAN direct auth, Windows IPv4 zone display (`%Tailscale`), and Basic waiting-status dedup. No OCI relay server update is required.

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

## macOS Permissions & Updating

- **Files and Folders:** Keep `DataBeam.app` in **`/Applications`** (running in-app updates from `~/Desktop`, `~/Documents`, or `~/Downloads` can fail with `Operation not permitted` due to macOS privacy/TCC restrictions on the update helper). Sending or saving files in `Desktop`, `Documents`, or `Downloads` may still ask for **Files and Folders** access once.
- **Keychain (`Always Allow`):** After every update on macOS (while builds are ad-hoc signed), Keychain may prompt for your device login password so the updated app binary can access DataBeam's saved storage encryption key. Enter your device login password and click **Always Allow** so DataBeam can unlock your saved settings and transfer history.
- **Incoming & Local Network (`croc` / `databeam`):** When macOS asks to allow **`croc`** (or `DataBeam`) to **accept incoming network connections** (Firewall) or find devices on your **Local Network** (macOS 15+/26+), click **Allow** — otherwise direct LAN transfers, Paired Devices discovery, and direct Wi-Fi hotspot transfers may fail or fall back to relays. Because builds are ad-hoc signed, Firewall/Local Network prompts may reappear after updates.

## Transfer issues

- If transfers are failing even when there is no issue with the sender, receiver, or relays, check your network and see if a VPN or DNS is causing this.
- **Paired Devices & `Everyone on LAN`:** Set discovery to **`Paired only`** (default) for paired devices anytime (`LAN` or remote, up to `10` active remote slots using `Pin + MRU-10` — pinning is independent of live `LAN`/`Remote` status). **`Everyone on LAN`** lets unpaired nearby devices appear in **Send to device**, always requires manual **Accept/Decline**, and **auto-reverts after 15 minutes**; use it only around trusted people and avoid it on public Wi-Fi.
- **Direct Wi-Fi hotspot (`LocalOnlyHotspot`):** Toggle the **`Direct Wi-Fi hotspot`** switch inside **Send to device** on Android before picking a proximate device (works for paired devices in any mode, and unpaired devices when both sides are in `Everyone on LAN`). Joining temporarily pauses regular Wi-Fi on the receiver and prompts Android's OS confirmation (on OnePlus/ColorOS, the system briefly opens the regular Wi-Fi list, filters down to only the `AndroidShare_…` network after ~2 s, and asks you to tap it); **Auto-accept** pauses on unjoined hotspot offers so receivers can tap **Join direct Wi-Fi** instead of skipping it. On updated DataBeam apps, direct Wi-Fi works regardless of which relay (public or custom) either device has selected. Strict non-bypassable VPNs (such as Proton VPN on Android without split tunneling) block direct Wi-Fi hotspot binding — pause the VPN, exclude DataBeam via split tunneling, or tap **Accept without hotspot**. On older single-radio phones without STA+AP concurrency (Android 11+ `isStaApConcurrencySupported`), enabling the hotspot may disconnect regular Wi-Fi before delivering an unpaired offer.
- **Local LAN discovery & Croc text:** On routers that drop Wi-Fi multicast, Android pairs exchange unicast UDP `41729` heartbeats on the same subnet to keep `LAN` status steady. DataBeam's Croc local-route probe waits up to `2 s` control + `2 s` data ports (`4 s` cap) and probes before dialing the real room so phone-to-phone text and small files connect `Direct` over LAN instead of falling back to relay or waiting on Tailcat.
- **Dual-VPN transfers (`Sendme` / `EasySendMe` vs `Croc`):** If both sender and receiver are connected through VPNs (especially free or high-latency VPNs across different regions), `Sendme` or `EasySendMe` pause/resume or long transfers may stall or drop due to public Iroh relay throttling (`connection lost`). Partial data remains saved locally — tap **Resume** on the receiver (or **Resend** on the sender to start a fresh stream), or switch to **Croc** (preferably with a custom Croc relay configured in Settings, or **Prefer Direct**) for better dual-VPN stability.
- **Custom Croc relays:** Custom relays configured in **Settings → Relays** apply strictly to non-browser **Croc** transfers (non-public/non-loopback relays require the same relay password on both peers; **Send to browser** always uses public relays, and **EasySendMe** uses public/ESM relays except for loopback custom relays). Only **direct Wi-Fi hotspot** sends use an ephemeral password for the local relay, so normal same-LAN sends between peers using the same custom relay stay `Direct` (in Advanced mode, toggling hotspot on from an active transfer card notes that the receiver must match your custom relay).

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
- **App modes (`Basic` vs `Advanced`):** **Basic** (default) shows **EasySendMe** for files (and switches automatically to **Croc** for text), uses plain labels, and sets Croc routing to **Prefer Relay (keep LAN)**. **Advanced** makes all engines selectable and unlocks routing, custom Croc relays, 2FA, Broadcast, Send to browser, filters, and diagnostics. Switching **Advanced → Basic** applies Basic defaults without wiping saved custom Croc relays, 2FA preferences, paired devices, saved files, or history. Full breakdown: [Basic vs Advanced guide](https://wisesloth.pages.dev/DataBeam/basic-vs-advanced.html).

- **Croc**
Defaults to **Prefer Relay (keep LAN)** (or **Prefer Direct** on Android **Advanced** / when changed in Settings). If Croc selects a relay, it keeps that route for the rest of the transfer while the connection stays up. Supports resumable file transfers, text, and browser sharing.

- **Sendme**
Always prefers a direct connection and can switch from relay to direct mid-transfer when a suitable route becomes available. Transfers can continue across network changes and resume from saved data. Broadcast keeps sharing available for multiple receivers.

- **EasySendMe**
Sendme engine but with short Croc code. Croc delivers the sendme ticket, then Sendme transfers the files.
