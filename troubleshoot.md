# News

## DataBeam 0.9.11 preview

`v0.9.11` (pre-release for Desktop and Android `versionCode` 816) reduces peak storage usage and duplicate disk writes in Sendme and EasySendMe with same-filesystem reference export, updates Android storage preflight and custom-folder Settings warnings, adds Desktop `Direct` / `Relay` / `Direct + Relay` send route tracking, and updates Android `iroh-blobs` to `0.104.1` while keeping the Android `GSO`-disabled reliability fix.

## DataBeam for Android

The native Android app supports **Android 8.0+ on ARM64** phones and tablets.

[Android APK downloads](https://github.com/vinay-winai/DataBeam/releases)

Android shares the desktop transfer engines and adds Share Sheet support, camera QR scanning, and background transfer notifications.

- Send and receive with Croc, Sendme and EasySendMe; generate and scan transfer QR codes.
- Share files or text to DataBeam from other Android apps, with background transfer notifications.
- Follow the latest Direct/Relay path, payload progress and elapsed time; open the saved folder after receiving.
- Public relay checks, Croc relay recovery and a Resend action to restart an interrupted send when its original files are still accessible.

The AArch64 AppImage also runs through DroidDeck on Android; it is separate from the native APK.

[Download DataBeam](https://wisesloth.pages.dev/DataBeam/)

# Troubleshooting DataBeam

## Updating older versions

**v0.6.8 and earlier:** [download the latest DataBeam from the website](https://wisesloth.pages.dev/DataBeam/) and install it manually once. The v0.6.7/v0.6.8 updater cannot find the new version-free download filenames. **v0.7.6 and later** can update through the app's Update button.

## Transfer issues

- If transfers are failing even when there is no issue with the sender, receiver, or relays, check your network and see if a VPN or DNS is causing this.

## For Mobile hotspot & cellular transfers

Always prefer this order:
- **EasySendMe / Sendme Direct**
- If Sendme is falling back to a slow relay and you have a high-speed connection (`5 MiB/s` or more), prefer **Croc Relay**.
- If you prefer not to use a relay, try **Croc Direct (Tailcat)**. On such networks, this performs similarly to Croc Relay at speeds of `5 MiB/s` or lower, and Croc transfers will see temporary dips in speed during completion of each file.

## Croc / EasySendMe Transfer Issues

- If transfer does not start and logs show any errors like (including not limited to) room not found or room unavailable/room full/peer left, sender should **retry with a different Code Phrase**. Avoid using simple codes like `1234567` or `aaaaaaa`.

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
