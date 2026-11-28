# Mobile hotspot & cellular transfer behavior — 2026-11-28–29

Observed between Windows desktop on home fiber Ethernet (`192.168.1.64`) and an ARM64 Android 16 phone (`SM-M336BU`, `10.158.99.69/24`) on a mobile hotspot (`58–267 ms` cellular RTT vs. `13 ms` wired/`16 ms` LAN), using the `600.8 MB` multi-file `sreekanth` fixture (`9` files: three `~197.8 MB` PDFs plus smaller `.pdf`/`.xlsx` files) and `15.4–24.0 MiB` reverse transfers.

## 1. Brief cellular radio speed dips (~2–12 s)

- Even on healthy `0%`-ping-loss hotspot sessions, cellular tower resource scheduling and brief RF packet-loss bursts periodically stall or throttle throughput for a few seconds (`~2–12 s`) before throughput rebounds.
- Both **Sendme (`iroh` QUIC)** and **Croc/Tailcat (`gVisor` TCP over WireGuard)** sit beneath the mobile link, so app code cannot eliminate carrier-side dips; transport tuning only governs how fast throughput recovers afterwards.
- **SIM upload vs. download asymmetry:** Cellular hotspot uploads (`Phone -> PC`) measured **`~0.34–0.97 MB/s`** across both engines (versus **`8.6–15.7 MB/s`** downloads on `PC -> Phone`). At SIM upload limits, Direct and Relay routes yield similar upload throughput.

## 2. Sendme / Iroh initial low-KB/s relay phase (~15–25 s)

- During `PC -> Phone` hotspot tests (`iroh 1.4.1`, `BiasedRttPathSelector` backup relay + `HEARTBEAT_INTERVAL = 5 s`):
  - If UDP hole punching succeeds immediately (`~2 s`), `Sendme` finishes `600.8 MB` in **`59.9 s`** (`7.4–13.7 MB/s` direct).
  - If cellular CGNAT requires multiple `5 s` heartbeat retry rounds to establish a direct UDP path, `Sendme` transfers right away over the shared `n0.computer` relay at **`~0.12 MB/s` (`~120 KB/s`) for ~18–26 s** (including a `~6 s` stall as `route` switches `relay -> direct`), then jumps to **`10.3–15.7 MB/s`** for the rest of the payload (`87.2 s` total).
- Reverse hotspot upload (`15.4 MiB`, `Phone -> PC`) completed in `21.36 s` at `0.82–0.97 MB/s`.
- **Decision:** Kept `iroh` defaults (besides the Android-only GSO workaround tracked in `sendme-android-direct-relay.md`). Waiting for direct UDP before starting would stall small files at `0%` on CGNAT networks that block direct UDP, while polling faster than `5 s` increases idle battery and relay chatter.

## 3. Croc (`Tailcat` vs. public Croc TCP relay) behavior

- **Baseline `gVisor` TCP collapse (fixed in `croc-v11.5.5-android-tailcat.patch`):** Default `gVisor` `RACK + CUBIC` at `1280` MTU spiraled into spurious RTO storms under `50–150 ms` cellular RTT jitter (`316` timeouts / `3,855` retransmissions in `44 s` on baseline; `175` timeouts even with `MTU 1150` alone). Disabling `RACK` (`TCPRecovery(0)`), selecting `"reno"`, clamping TCP payload MTU/MSS to `1150` while keeping TUN MTU at `1280`, and capping `TCPSendBufferSizeRangeOption` (`Default: 512 KiB, Max: 2 MiB`) eliminated prolonged collapses and shrank large-file tail drains.
- **Large-file per-file tail drains vs. tiny files:** On multi-file folders, tiny files (`~20 KB`) cause only a `~1 s` per-file handshake pause (`~0.03 MB/s` during that interval). Multi-second dips at file boundaries came from Croc waiting for the slowest of its `8` parallel `gVisor` TCP streams to drain its send buffer before `close-sender`: capping per-stream send buffers from `6 MiB` down to `2 MiB` reduced post-worker `197.8 MB` tail waits (`4 s / 17 s / 36 s` down to `~2–6 s`, cutting `600.8 MB` hotspot runs from `156.0 s` to `119.1–143.4 s`). A `2 MiB` fixed default was chosen over adding a low-level Settings UI toggle.
- **`TransportAuto` `350 ms` early relay cutoff (fixed in `staged_transport.go`):** Upstream `stagedRelayDelay = 350 ms` opened public `getcroc.com` relay sockets and aborted Tailcat in `~0.5–1.6 s` before cellular Tailcat setup (`~2–3 s`) could finish, pinning UI sends onto `~1 MB/s` public TCP relay (`oatmilk` `PC -> Phone` and initial `Phone -> PC` reverse tests). Raising `stagedRelayDelay` to `5 s` (`stagedSelectionTimeout = 12 s`) and polling `derpBackup` for `direct` upgrades lets both `PC -> Phone` and pre-warmed `Phone -> PC` cellular UI sends select `Tailcat` directly (falling back to public Croc relay only if CGNAT hole punching exceeds `~5–6 s`).
- **UI `Direct` route tracking (fixed):** `tailcatPathEvent` / `emitTailcatRoute` now emit `DATABEAM_ROUTE_V1 direct|relay` so Android updates `Relay -> Direct` once `path=direct` settles instead of keeping the initial pre-transfer `->` / `<-` parse.
- **LAN parity check:** Pre-`2 MiB`-cap LAN recheck (`MTU 1150 + Reno + TCPRecovery(0)`, `--no-local --transport derp`) finished `600.8 MB` in `29.3 s` (vs. `27.0–27.9 s` baseline) and UI LAN reverse (`188.7 MiB`) finished in `5.1 s` (`~36.5 MB/s`); post-`2 MiB` LAN recheck remains un-run.
