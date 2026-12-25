# Local Wi-Fi Handoff & Pairing Discovery Explorations

Parked post-UI-overhaul explorations so they do not delay the layout/styling work.

## 1. Cross-Platform Direct Wi-Fi Handoff (`LocalOnlyHotspot`)

**Status:** MVP implemented (`2151f0d`, hardened after CodeRabbit review); pending live 2-device E2E testing and visual verification of the active hotspot controls.

**Problem:** Two devices are physically close on separate slow networks (e.g., phone on slow 4G/5G, PC on slow Wi-Fi / guest VLAN / VPN), so mDNS LAN discovery does not match them and transfers crawl over WAN.

**Proposed Approach:**
- Android hosts a temporary AP via `WifiManager.startLocalOnlyHotspot()` (standard WPA2/WPA3 SoftAP; works cross-platform with Android, Windows, Linux, macOS, and iOS; same hardware throughput as Wi-Fi Direct without stuck persistent groups).
- Exchange the generated SSID/password over the **existing paired offer (`databeam-offer/1`)** or QR code.
- **Extra user steps:**
  - Android host: one-time `NEARBY_WIFI_DEVICES` (Android 13+) or `ACCESS_FINE_LOCATION` + Location toggle (Android 12 and below); 0 taps per transfer after grant. `TransferService` holds `LocalOnlyHotspotReservation` and closes it on finish.
  - Android 10+ client: 1 system tap per transfer (`WifiNetworkSpecifier` prompt); auto-disconnects when finished.
  - PC client (Windows / Linux / macOS): 0 taps if auto-switching via `netsh wlan` / `nmcli` / `networksetup` and restoring the previous Wi-Fi afterward (single-radio PCs pause regular internet during transfer), or 1 manual Wi-Fi click if disabled/blocked.
- **UI hook:** Leave a clean optional slot on slow-transfer / pairing cards for a future `"Use direct Wi-Fi"` pill.

## 2. `p2panda` / `iroh-gossip` vs Custom Pairing & Discovery

Compare our current custom pairing/discovery stack (`src/pairing/`, `PairingStore.kt`, `LanDiscovery.kt`, per-pair rotating `iroh` keys over `databeam-offer/1` + mDNS `_databeam._udp.local.`) against:
- **[p2panda](https://p2panda.org/):** evaluate local-first replication, group auth/key management, binary size/Android build impact, and whether it simplifies paired device state sync vs overkill for small offer/pair records.
- **`iroh-gossip`:** evaluate topic-based discovery/presence (e.g., online/offline presence and offer fanout across NATs) while preserving privacy (no global persistent `EndpointId` leak, per-pair rotating identities).

**Goal when revisited:** Keep changes minimal — adopt a crate only if it removes more complexity than it adds without hurting Android APK size, battery, or privacy guarantees.
