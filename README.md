# DataBeam

The ultimate desktop GUI app combining the convenience of Croc with the high speeds and resilience (across the network changes) features of Sendme. Send files/data anywhere instantly across wifi/network changes, resume downloads after network drops and power failure shutdowns.

It gives you:
- the EasySendMe mode that combines,
- the convenience of Croc PAKE's small secret code
- the modern transfer model (iroh blobs, blake3, hole-punching) of Sendme


You can:
- use EasySendMe, where Sendme handles the transfer but user shares a short croc code (can even create 7 length custom code) instead of the super long sendme ticket
- use Croc directly
- there is also a sendme broadcast mode which acts as a file server.

## Features

- EasySendMe mode: Croc-style convenience with the modern improvements of Sendme
- auto-retry system when network disconnections.
- public Croc relay troubleshooting with replacement sender codes and Sendme fallback guidance when all relays are unreachable
- Send to browser quick action with receiver instructions for getcroc.com
- automatic safe file overwrite confilct resolution system.
- portable executables with the patched Croc engine included
- standalone `croc` mode and `sendme` modes are still available if you want to use them for specific situations
- sending text in Croc mode
- support for custom code as short as 7 characters in croc and easysendme modes

- support for transferring multiple files/folders at once
- CLI Sendme collections without an enclosing folder are received inside a `_databeam` folder; existing sender folders are preserved
- QR code generation for transfer codes/tickets
- modern native desktop UI with no browser runtime
- visible transfer logs inside the app
- live Direct/Relay transfer mode on Sendme and EasySendMe receivers
- scrollable, selectable Croc received-text panel with Copy text and an expanded view; long messages preserve their original line breaks and whitespace
- Troubleshoot button shows an unread badge when the online guide changes; opening the guide clears it, and read status is remembered across restarts
- Update button checks for stable DataBeam releases at launch and every three hours, shows a badge for newer versions, and downloads, verifies, installs, and restarts the app when clicked. Portable Windows EXEs, installed macOS app bundles in writable folders, and Linux AppImages update in place. Linux downloads use AppImage only.

The embedded Sendme engine includes the official 0.37.1 security fixes and
receiver route reporting. See the [upstream synchronization notes](investigations/sendme-upstream-sync.md).

## VirusTotal Report (Windows EXE)

- **Windows EXE scan:** [View VirusTotal Report](https://www.virustotal.com/gui/file/a51afef87b657046ed4d5f9f767ec36b3144b864f8f7631b13c01c05f232e873) (`v0.9.10`, 2026-12-03, `SHA-256: a51afef87b657046ed4d5f9f767ec36b3144b864f8f7631b13c01c05f232e873`)

## Screenshot gallery

Captures of **DataBeam** across **Desktop (Windows `v0.9.9`)** and **Mobile (Android)** showing home & quick actions, engine selection, active transfers, transfer history, Croc resume & file-diff review, and settings. Click any screenshot to open the full-resolution image.

### Desktop (Windows `v0.9.9`)

| Home & Engines | Send Queue (EasySendMe) |
| --- | --- |
| <a href="docs/screenshots/v0.9.9/desktop/01_home.jpeg"><img src="docs/screenshots/v0.9.9/desktop/01_home.jpeg" alt="Desktop Home and Engines" width="380"></a><br>Home view with `Croc`, `Sendme`, `EasySendMe`, `Ticket`, and Quick Actions. | <a href="docs/screenshots/v0.9.9/desktop/02_send-three-files.jpeg"><img src="docs/screenshots/v0.9.9/desktop/02_send-three-files.jpeg" alt="Desktop Send Queue" width="380"></a><br>Three items queued with `Random code`, `Blob Cache`, and `Auto-retry on failure`. |

| Active Receive Progress | Transfer History |
| --- | --- |
| <a href="docs/screenshots/v0.9.9/desktop/03_active-transfer.jpeg"><img src="docs/screenshots/v0.9.9/desktop/03_active-transfer.jpeg" alt="Desktop Active Receive Progress" width="380"></a><br>Live transfer progress, speed, ETA, shareable code, QR sharing, and transfer controls. | <a href="docs/screenshots/v0.9.9/desktop/04_transfer-history.jpeg"><img src="docs/screenshots/v0.9.9/desktop/04_transfer-history.jpeg" alt="Desktop Transfer History" width="380"></a><br>Interrupted and completed receives with `Resume`, `Discard partial files`, and `Open folder`. |

| Receive Complete | Resume Croc Receive Prompt |
| --- | --- |
| <a href="docs/screenshots/v0.9.9/desktop/05_receive-complete.jpeg"><img src="docs/screenshots/v0.9.9/desktop/05_receive-complete.jpeg" alt="Desktop Receive Complete" width="380"></a><br>Completed `384.0 MB` receive summary with average speed, redacted transfer log, `New Transfer`, and `Open Folder`. | <a href="docs/screenshots/v0.9.9/desktop/06_resume-prompt.jpeg"><img src="docs/screenshots/v0.9.9/desktop/06_resume-prompt.jpeg" alt="Desktop Resume Croc Receive Prompt" width="380"></a><br>Prompt to enter the sender's current code before checking updated files. |

| Review Updated Croc Files | Settings & Public Relay Checks |
| --- | --- |
| <a href="docs/screenshots/v0.9.9/desktop/07_review-updated-files.jpeg"><img src="docs/screenshots/v0.9.9/desktop/07_review-updated-files.jpeg" alt="Desktop Review Updated Croc Files" width="380"></a><br>File-diff review showing replaced, added, and removed files with `Keep partial files` or `Apply changes and resume`. | <a href="docs/screenshots/v0.9.9/desktop/08_settings.jpeg"><img src="docs/screenshots/v0.9.9/desktop/08_settings.jpeg" alt="Desktop Settings and Relay Checks" width="380"></a><br>Routing, tray behavior, custom relay config, and live Croc/Sendme public relay reachability checks. |

### Mobile (Android)

| Send Files | Quick Actions | Engine Selector | Active Transfer |
| --- | --- | --- | --- |
| <a href="docs/screenshots/v0.9.5/mobile/01-send-files.png"><img src="docs/screenshots/v0.9.5/mobile/01-send-files.png" alt="Android Send Files" width="210"></a><br>`EasySendMe` send queue with files, folder picker, and custom code input. | <a href="docs/screenshots/v0.9.5/mobile/02-quick-actions.png"><img src="docs/screenshots/v0.9.5/mobile/02-quick-actions.png" alt="Android Quick Actions" width="210"></a><br>Quick actions for `Croc relay`, `Send text`, `EasySendMe`, `Broadcast`, and `Send to browser`. | <a href="docs/screenshots/v0.9.5/mobile/03-engine-selector.png"><img src="docs/screenshots/v0.9.5/mobile/03-engine-selector.png" alt="Android Transfer Engine Selector" width="210"></a><br>Switch between `Croc`, `Sendme`, and `EasySendMe`. | <a href="docs/screenshots/v0.9.5/mobile/04-transfer-progress.png"><img src="docs/screenshots/v0.9.5/mobile/04-transfer-progress.png" alt="Android Active Receive Progress" width="210"></a><br>Multi-file receive progress, relay route status, speed, ETA, and `Pause`. |

| Transfer History | Resume Prompt | Review Updated Files | Settings |
| --- | --- | --- | --- |
| <a href="docs/screenshots/v0.9.5/mobile/05-transfer-history.png"><img src="docs/screenshots/v0.9.5/mobile/05-transfer-history.png" alt="Android Transfer History" width="210"></a><br>Completed and paused transfers with `Clear completed` and `Tap for more`. | <a href="docs/screenshots/v0.9.5/mobile/06-resume-prompt.png"><img src="docs/screenshots/v0.9.5/mobile/06-resume-prompt.png" alt="Android Resume Croc Receive Prompt" width="210"></a><br>Code-phrase input with `Scan QR` support to resume an interrupted receive. | <a href="docs/screenshots/v0.9.5/mobile/07-review-prompt.png"><img src="docs/screenshots/v0.9.5/mobile/07-review-prompt.png" alt="Android Review Updated Croc Files" width="210"></a><br>`Replace`, `Add`, and `Remove` summary before resuming. | <a href="docs/screenshots/v0.9.5/mobile/08-settings.png"><img src="docs/screenshots/v0.9.5/mobile/08-settings.png" alt="Android Settings" width="210"></a><br>`Casual`/`Pro` profile toggle, storage unwrapping, auto-clear, and relays. |

DataBeam bundles **Croc 11.5.5-databeam**, built from verified official 11.5.5 source with the same validated GUI telemetry patch used by Android. Selection-wide progress, preparation and verification phases remain available. Desktop retains the normal transport build; Android uses its separate build tags. The engine uses a versioned cache and restores the bundled copy if damaged. Automatic engine replacement remains pinned, and the update button is hidden while pinned. Public relay names use operating-system DNS; LAN discovery, direct transfers and custom `CROC_RELAY` settings remain supported. EasySendMe receives its ticket in a private temporary folder that is removed when Croc exits; payload files use the selected save location. The [11.6.5 evaluation](investigations/croc-11.6.5-upgrade.md) is deferred. See the [build instructions](CONTRIBUTING.md#patched-croc-engine).

System tray support is Windows-only. On macOS and Linux, closing the window exits the app, and automatic Croc update checks are disabled. Saved tray settings cannot enable tray behavior on those platforms.

