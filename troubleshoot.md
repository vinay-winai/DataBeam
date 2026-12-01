# News

## Databeam 0.9.5 released

## DataBeam for Android

The native Android app supports **Android 8.0+ on ARM64** phones and tablets.

[Android APK downloads](https://github.com/vinay-winai/DataBeam/releases)

Android shares the desktop transfer engines and adds Share Sheet support, camera QR scanning, and background transfer notifications.

- Send and receive with Croc, Sendme and EasySendMe; generate and scan transfer QR codes.
- Share files or text to DataBeam from other Android apps, with background transfer notifications.
- Follow the latest Direct/Relay path, payload progress and elapsed time; open the saved folder after receiving.
- Public relay checks, Croc relay recovery and a Resend action to restart an interrupted send when its original files are still accessible.

The Linux AArch64 AppImage also runs through DroidDeck on Android; it is separate from the native APK.

[Download DataBeam](https://wisesloth.pages.dev/DataBeam/)

# Troubleshooting DataBeam

## Updating older versions

**v0.6.8 and earlier:** [download the latest DataBeam from the website](https://wisesloth.pages.dev/DataBeam/) and install it manually once. The v0.6.7/v0.6.8 updater cannot find the new version-free download filenames. **v0.7.6 and later** can update through the app's Update button.

## Sendme / EasySendMe shows Relay on the same Wi-Fi

The connection can start as Direct and later fall back to Relay if its UDP path stops working. The relay is a valid transfer path, so the transfer can still finish, although speed may be lower. Croc public relay 3 availability is a separate issue.

[Iroh issue #4555](https://github.com/n0-computer/iroh/issues/4555) documents failed UDP segmentation offload batches causing established connections to time out. Its discussion includes Samsung Android 16 with Iroh 1.4.1. [Upstream fix #4645](https://github.com/n0-computer/iroh/pull/4645) was still open when checked on 2026-11-14. Sendme also has an older [offload failure report #45](https://github.com/n0-computer/sendme/issues/45). This is a strong match for the phone-to-PC behavior reproduced during DataBeam testing.

Desktop DataBeam retains upstream's normal transport settings and automatic Direct/Relay selection. The Android app temporarily disables UDP GSO for Sendme and EasySendMe while tracking the upstream fix. Check the transfer's actual route indicator. Let a relayed transfer continue if its speed is acceptable, or use Croc for a different transfer engine.

## Transfer issues

- If transfers are failing check if vpn or dns is causing this.

## Mobile hotspot & cellular transfers

- **Brief speed drops mid-transfer:** Mobile hotspots and cellular links periodically hit carrier radio scheduling pauses or packet-loss bursts (`~2–12 s`). Speed can dip briefly and recover automatically.
- **Slower phone-to-PC cellular uploads:** Mobile SIM upload speeds are typically much lower than download speeds (often around `0.3–1 MB/s` vs. `8–15 MB/s` down), which limits phone-sending speed on both `Direct` and `Relay`.
- **`Sendme` / `EasySendMe` starting slowly (`~120 KB/s`) for `15–25 s`:** `Sendme` begins transferring over a public relay immediately while trying UDP NAT hole punching every few seconds. Once the `Direct` path connects on cellular CGNAT, speed ramps up (`10–15 MB/s`).
- **`Croc` falling back to `Relay` (`~1 MB/s`) or pausing near the end of large files:** Over mobile hotspots, `Croc` waits briefly (`~5 s`) for a direct `Tailcat` connection and switches to the shared public Croc relay if carrier NAT delays UDP hole punching past that window. On multi-file folders, tiny files add a brief per-file handshake pause, and large files can dip briefly near completion while the last stream drains.

## Croc / EazySendme Transfer Issues
- If transfer does not start and logs show any errors like (including not limited to) room not found or room unavailable/room full/peer left, sender should **retry with a different Code Phrase**. Avoid using simple codes like 1234567 or aaaaaaa.

## Common UI Issues

- Linux system tray support requires a desktop AppIndicator/StatusNotifier host. Enable the relevant desktop extension if the tray setting reports it is unavailable.
- On Linux Wayland, if file drag-and-drop does not work, launch DataBeam with `env -u WAYLAND_DISPLAY databeam` to use XWayland. This workaround has been confirmed working. You can also use the file / folder buttons.
- If app width is small , UI persentation may not be desirable. In that case , please resize the app window.

## Suggestions

- EazySendme/Sendme recommended for sensitive data transfers.
- If your device is low on storage space or you want fewer disk writes, use **Croc**, as it has lower peak storage requirements (most times ~1x the payload size) whereas **Sendme** and **EasySendMe** need a minimum of 2x space at peak.
- **Croc**
Prefers a direct connection. If Croc selects a relay, it keeps that route for the rest of the transfer while the connection stays up. Supports resumable file transfers, text, and browser sharing.

- **Sendme**
Always prefers a direct connection and can switch from relay to direct mid-transfer when a suitable route becomes available. Transfers can continue across network changes and resume from saved data. Broadcast keeps sharing available for multiple receivers.

- **EasySendMe**
Sendme engine but with short Croc code. Croc delivers the sendme ticket, then Sendme transfers the files.
