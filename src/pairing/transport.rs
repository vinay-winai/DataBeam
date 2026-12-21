//! Ephemeral `iroh 1.6.0` control transport for Paired Devices.
//!
//! - LAN listener: single ephemeral `SecretKey::generate()` per session with `presets::Minimal`
//!   (no Pkarr publishing, no DNS lookups, no external relay connections).
//! - WAN listeners: per-pair, daily UTC rotating `iroh` rendezvous keys (`HKDF(pair_psk, role, day)`),
//!   capped at 10 peers via Pin + MRU, with adjacent-day overlap only within +/-10 min of UTC midnight.
//! - Pairing modal: one-time ephemeral endpoint destroyed immediately after completion, cancel, or expiry.
//! - Offers: bounded (~64 KB max), AEAD-encrypted under `HKDF(pair_psk, tls_exporter)` for paired peers.

use crate::pairing::identity::{
    derive_wan_secret_key, encode_lan_tag_txt_entries, generate_psk, generate_random_id_hex,
    hex_decode, hex_encode, match_lan_peer_by_tags, select_wan_listener_peers, unix_now_millis,
    unix_now_secs, wan_adjacent_bucket, wan_bucket, DiscoveryMode, PairRole, PairedPeer,
    PeerPolicy, MAX_WAN_LISTENER_SLOTS,
};
use crate::pairing::protocol::{
    build_offer_payload, decode_pairing_qr, encode_pairing_qr, export_offer_tls_secret,
    export_pair_tls_secret, open_paired_offer, pair_challenge_proof, pair_confirm_code,
    pair_decision_proof, pair_request_proof, read_bounded_frame, seal_paired_offer, sign_offer_ack,
    validate_offer_payload, verify_hex_mac, verify_offer_ack, write_bounded_frame,
    EVERYONE_ON_LAN_TTL_SECS, MAX_CONTROL_MSG_BYTES, OFFER_ALPN, PAIRING_TTL_SECS, PAIR_ALPN,
    PROTOCOL_VERSION,
};
use crate::pairing::protocol::{
    OfferAck, OfferEngine, OfferPayload, PairingChallenge, PairingDecision, PairingRequest,
    ReplayGuard, UnpairedRateLimiter, WireControlEnvelope,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use base64::Engine;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{presets, Connection};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

#[derive(Debug, Clone)]
pub struct LanAdvertisedInfo {
    pub mode: DiscoveryMode,
    pub endpoint_id_hex: String,
    pub port: u16,
    pub lan_ips: Vec<IpAddr>,
    pub tag_entries: Vec<(String, String)>,
    /// Populated ONLY when mode == EveryoneOnLan.
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredLanPeer {
    pub key: String,
    pub paired_peer_id: Option<String>,
    pub display_name: String,
    pub endpoint_id_hex: String,
    pub addrs: Vec<String>,
    pub unpaired_accepting: bool,
    pub last_seen_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfferDraft {
    pub offer_id: String,
    pub engine: OfferEngine,
    pub is_text: bool,
    pub secret_value: String,
    pub summary: String,
    pub total_bytes: u64,
    pub item_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_offer_id: Option<String>,
    #[serde(default)]
    pub peer_vpn: bool,
    #[serde(default)]
    pub uses_custom_relay: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PairingEvent {
    IncomingOffer {
        offer_id: String,
        peer_id: Option<String>,
        peer_name: String,
        paired: bool,
        auto_accept: bool,
        engine: OfferEngine,
        is_text: bool,
        secret_value: String,
        summary: String,
        total_bytes: u64,
        item_count: u32,
        content_hash: Option<String>,
        replaces_offer_id: Option<String>,
        peer_vpn: bool,
        uses_custom_relay: bool,
    },
    PairingHostCodeReady {
        session_id: String,
        qr_code: String,
        expires_at_secs: u64,
    },
    PairingIncomingConfirm {
        session_id: String,
        peer_name: String,
        confirm_code: String,
    },
    PairingJoinConfirmCode {
        peer_name: String,
        confirm_code: String,
    },
    PairingCompleted {
        peer: PairedPeer,
    },
    PairingCancelled {
        reason: String,
    },
    PeerRevoked {
        peer_id: String,
    },
    WanPeerPromoted {
        peer_id: String,
        last_wan_used_secs: u64,
    },
    PeerRxCounterUpdated {
        peer_id: String,
        last_rx_counter: u64,
    },
    PeerTxCounterUpdated {
        peer_id: String,
        last_tx_counter: u64,
    },
    OfferSendResult {
        req_id: String,
        target_label: String,
        ok: bool,
        ack_status: String,
        used_wan: bool,
        error: Option<String>,
    },
    DiscoveryAutoReverted,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingSnapshot {
    pub discovery_mode: DiscoveryMode,
    pub everyone_remaining_secs: u64,
    pub wan_enabled: bool,
    pub lan_ready: bool,
    pub lan_port: u16,
    pub active_wan_peer_ids: Vec<String>,
    pub active_wan_endpoint_count: usize,
    pub lan_peers: Vec<DiscoveredLanPeer>,
}

struct LanPeerEntry {
    endpoint_id: EndpointId,
    addrs: Vec<SocketAddr>,
    tags: Vec<String>,
    unpaired_name: Option<String>,
    unpaired_accepting: bool,
    last_seen_secs: u64,
}

struct ActivePairHost {
    session_id: String,
    psk: Zeroizing<[u8; 32]>,
    token: [u8; 16],
    expires_at_secs: u64,
    consumed: bool,
    confirm_tx: Option<oneshot::Sender<bool>>,
    router: Option<Router>,
    cancel_tx: Option<oneshot::Sender<()>>,
}

struct WanListenerHandle {
    peer_id: String,
    bucket: u64,
    router: Router,
}

struct PairingInner {
    device_name: String,
    discovery_mode: DiscoveryMode,
    everyone_until_secs: Option<u64>,
    wan_enabled: bool,
    peers: Vec<PairedPeer>,
    lan_peers: HashMap<String, LanPeerEntry>,
    lan_lookup: MemoryLookup,
    lan_router: Option<Router>,
    lan_endpoint_id: Option<EndpointId>,
    lan_port: u16,
    wan_listeners: Vec<WanListenerHandle>,
    active_pair_host: Option<ActivePairHost>,
    join_cancel_tx: Option<oneshot::Sender<()>>,
    replay_guard: ReplayGuard,
    rate_limiter: UnpairedRateLimiter,
    events: Vec<PairingEvent>,
    wake_cb: Option<Arc<dyn Fn() + Send + Sync>>,
    reconcile_in_flight: bool,
    reconcile_dirty: bool,
    stopped: bool,
    // Monotonic generation bumped on mode/Off/reset so stale tasks bail out.
    generation: u64,
}

impl PairingInner {
    fn push_event(&mut self, ev: PairingEvent) {
        if self.events.len() >= 128 {
            self.events.remove(0);
        }
        self.events.push(ev);
        if let Some(cb) = self.wake_cb.clone() {
            cb();
        }
    }

    fn effective_mode(&mut self, now_secs: u64) -> DiscoveryMode {
        if self.discovery_mode == DiscoveryMode::EveryoneOnLan {
            if let Some(until) = self.everyone_until_secs {
                if now_secs >= until {
                    self.discovery_mode = DiscoveryMode::PairedOnly;
                    self.everyone_until_secs = None;
                    self.push_event(PairingEvent::DiscoveryAutoReverted);
                    self.reconcile_dirty = true;
                }
            }
        }
        self.discovery_mode
    }
}

pub struct PairingManager {
    runtime: Arc<tokio::runtime::Runtime>,
    inner: Mutex<PairingInner>,
    maint_started: Mutex<bool>,
}

impl std::fmt::Debug for PairingManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingManager").finish_non_exhaustive()
    }
}

impl PairingManager {
    pub fn new(
        device_name: String,
        discovery_mode: DiscoveryMode,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("databeam-pairing")
            .build()
            .map_err(|e| format!("Failed to start pairing runtime: {e}"))?;
        Ok(Self::with_runtime(
            Arc::new(runtime),
            device_name,
            discovery_mode,
            wan_enabled,
            peers,
        ))
    }

    pub fn with_runtime(
        runtime: Arc<tokio::runtime::Runtime>,
        device_name: String,
        discovery_mode: DiscoveryMode,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) -> Arc<Self> {
        let mut replay_guard = ReplayGuard::default();
        for p in &peers {
            replay_guard.seed_peer_counter(&p.id, p.last_rx_counter);
        }
        let everyone_until_secs = (discovery_mode == DiscoveryMode::EveryoneOnLan)
            .then(|| unix_now_secs().saturating_add(EVERYONE_ON_LAN_TTL_SECS));
        let mgr = Arc::new(Self {
            runtime,
            inner: Mutex::new(PairingInner {
                device_name: crate::pairing::protocol::sanitize_display_text(&device_name, 48),
                discovery_mode,
                everyone_until_secs,
                wan_enabled,
                peers,
                lan_peers: HashMap::new(),
                lan_lookup: MemoryLookup::new(),
                lan_router: None,
                lan_endpoint_id: None,
                lan_port: 0,
                wan_listeners: Vec::new(),
                active_pair_host: None,
                join_cancel_tx: None,
                replay_guard,
                rate_limiter: UnpairedRateLimiter::default(),
                events: Vec::new(),
                wake_cb: None,
                reconcile_in_flight: false,
                reconcile_dirty: false,
                stopped: false,
                generation: 1,
            }),
            maint_started: Mutex::new(false),
        });
        mgr.ensure_maintenance_loop();
        mgr.trigger_reconcile();
        mgr
    }

    pub fn set_wake_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).wake_cb = Some(cb);
    }

    pub fn drain_events(&self) -> Vec<PairingEvent> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now_secs();
        let _ = inner.effective_mode(now);
        std::mem::take(&mut inner.events)
    }

    pub fn configure(
        self: &Arc<Self>,
        device_name: String,
        discovery_mode: DiscoveryMode,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) {
        let mut removed_ids = Vec::new();
        let to_shutdown: Vec<Router>;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let new_ids: HashSet<String> = peers.iter().map(|p| p.id.clone()).collect();
            for old in &inner.peers {
                if !new_ids.contains(&old.id) {
                    removed_ids.push(old.id.clone());
                }
            }
            for id in &removed_ids {
                inner.replay_guard.revoke_peer(id);
            }
            for p in &peers {
                inner.replay_guard.seed_peer_counter(&p.id, p.last_rx_counter);
            }
            if inner.discovery_mode != discovery_mode {
                inner.everyone_until_secs = (discovery_mode == DiscoveryMode::EveryoneOnLan)
                    .then(|| unix_now_secs().saturating_add(EVERYONE_ON_LAN_TTL_SECS));
            }
            inner.device_name = crate::pairing::protocol::sanitize_display_text(&device_name, 48);
            inner.discovery_mode = discovery_mode;
            inner.wan_enabled = wan_enabled;
            inner.peers = peers;
            inner.generation = inner.generation.wrapping_add(1);
            if discovery_mode == DiscoveryMode::Off {
                inner.lan_peers.clear();
                let mut routers = Vec::new();
                if let Some(r) = inner.lan_router.take() {
                    routers.push(r);
                }
                inner.lan_endpoint_id = None;
                inner.lan_port = 0;
                for w in inner.wan_listeners.drain(..) {
                    routers.push(w.router);
                }
                to_shutdown = routers;
            } else {
                // Immediately drop WAN listeners for revoked peers.
                let mut drop_routers = Vec::new();
                let mut keep = Vec::new();
                for w in inner.wan_listeners.drain(..) {
                    if removed_ids.contains(&w.peer_id) || !wan_enabled {
                        drop_routers.push(w.router);
                    } else {
                        keep.push(w);
                    }
                }
                inner.wan_listeners = keep;
                to_shutdown = drop_routers;
            }
            for id in &removed_ids {
                inner.push_event(PairingEvent::PeerRevoked { peer_id: id.clone() });
            }
        }
        if !to_shutdown.is_empty() {
            self.runtime.spawn(async move {
                for r in to_shutdown {
                    let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
                }
            });
        }
        self.trigger_reconcile();
    }

    pub fn revoke_peer(self: &Arc<Self>, peer_id: &str) {
        let drop_routers: Vec<Router>;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.peers.retain(|p| p.id != peer_id);
            inner.replay_guard.revoke_peer(peer_id);
            let mut dropped = Vec::new();
            let mut keep = Vec::new();
            for w in inner.wan_listeners.drain(..) {
                if w.peer_id == peer_id {
                    dropped.push(w.router);
                } else {
                    keep.push(w);
                }
            }
            inner.wan_listeners = keep;
            drop_routers = dropped;
            inner.push_event(PairingEvent::PeerRevoked {
                peer_id: peer_id.to_string(),
            });
        }
        if !drop_routers.is_empty() {
            self.runtime.spawn(async move {
                for r in drop_routers {
                    let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
                }
            });
        }
        self.trigger_reconcile();
    }

    pub fn reset_all_pairings(self: &Arc<Self>) {
        let drop_routers: Vec<Router>;
        let prev_ids: Vec<String>;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            prev_ids = inner.peers.iter().map(|p| p.id.clone()).collect();
            inner.peers.clear();
            inner.replay_guard.clear_all();
            drop_routers = inner.wan_listeners.drain(..).map(|w| w.router).collect();
            if let Some(mut host) = inner.active_pair_host.take() {
                if let Some(tx) = host.cancel_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(tx) = host.confirm_tx.take() {
                    let _ = tx.send(false);
                }
                if let Some(r) = host.router.take() {
                    self.runtime.spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
                    });
                }
            }
            for id in prev_ids {
                inner.push_event(PairingEvent::PeerRevoked { peer_id: id });
            }
        }
        if !drop_routers.is_empty() {
            self.runtime.spawn(async move {
                for r in drop_routers {
                    let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
                }
            });
        }
        self.trigger_reconcile();
    }

    pub fn snapshot(&self) -> PairingSnapshot {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = unix_now_secs();
        let mode = inner.effective_mode(now);
        // Prune stale LAN entries (> 180s without refresh).
        inner.lan_peers.retain(|_, entry| now.saturating_sub(entry.last_seen_secs) <= 180);
        let everyone_remaining_secs = if mode == DiscoveryMode::EveryoneOnLan {
            inner
                .everyone_until_secs
                .map(|until| until.saturating_sub(now))
                .unwrap_or(0)
        } else {
            0
        };
        let active_wan_peer_ids: Vec<String> = {
            let mut seen = BTreeSet::new();
            for w in &inner.wan_listeners {
                seen.insert(w.peer_id.clone());
            }
            seen.into_iter().collect()
        };
        let mut lan_peers = Vec::new();
        for (key, entry) in &inner.lan_peers {
            let matched = match_lan_peer_by_tags(&inner.peers, &entry.tags, now);
            if let Some(peer) = matched {
                lan_peers.push(DiscoveredLanPeer {
                    key: key.clone(),
                    paired_peer_id: Some(peer.id.clone()),
                    display_name: peer.name.clone(),
                    endpoint_id_hex: hex_encode(entry.endpoint_id.as_bytes()),
                    addrs: entry.addrs.iter().map(|a| a.to_string()).collect(),
                    unpaired_accepting: false,
                    last_seen_secs: entry.last_seen_secs,
                });
            } else if mode == DiscoveryMode::EveryoneOnLan && entry.unpaired_accepting {
                let name = entry
                    .unpaired_name
                    .clone()
                    .unwrap_or_else(|| "Nearby device".to_string());
                lan_peers.push(DiscoveredLanPeer {
                    key: key.clone(),
                    paired_peer_id: None,
                    display_name: name,
                    endpoint_id_hex: hex_encode(entry.endpoint_id.as_bytes()),
                    addrs: entry.addrs.iter().map(|a| a.to_string()).collect(),
                    unpaired_accepting: true,
                    last_seen_secs: entry.last_seen_secs,
                });
            }
        }
        lan_peers.sort_by(|a, b| {
            b.paired_peer_id
                .is_some()
                .cmp(&a.paired_peer_id.is_some())
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        PairingSnapshot {
            discovery_mode: mode,
            everyone_remaining_secs,
            wan_enabled: inner.wan_enabled,
            lan_ready: inner.lan_endpoint_id.is_some() && inner.lan_port > 0,
            lan_port: inner.lan_port,
            active_wan_peer_ids,
            active_wan_endpoint_count: inner.wan_listeners.len(),
            lan_peers,
        }
    }

    pub fn lan_advertised_info(&self, now_secs: u64) -> Option<LanAdvertisedInfo> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mode = inner.effective_mode(now_secs);
        if mode == DiscoveryMode::Off {
            return None;
        }
        let eid = inner.lan_endpoint_id?;
        if inner.lan_port == 0 {
            return None;
        }
        let tag_entries = encode_lan_tag_txt_entries(&inner.peers, now_secs);
        let display_name = (mode == DiscoveryMode::EveryoneOnLan).then(|| inner.device_name.clone());
        Some(LanAdvertisedInfo {
            mode,
            endpoint_id_hex: hex_encode(eid.as_bytes()),
            port: inner.lan_port,
            lan_ips: local_lan_ips(),
            tag_entries,
            display_name,
        })
    }

    pub fn update_lan_peer_from_txt(
        &self,
        key: &str,
        ips: &[IpAddr],
        port: u16,
        txt: &HashMap<String, String>,
    ) {
        if port == 0 || ips.is_empty() {
            return;
        }
        if txt.get("v").map(String::as_str) != Some("1") {
            return;
        }
        let Some(eid_hex) = txt.get("e") else {
            return;
        };
        let Some(eid_bytes) = hex_decode(eid_hex) else {
            return;
        };
        let Ok(eid_arr) = <[u8; 32]>::try_from(eid_bytes.as_slice()) else {
            return;
        };
        let Ok(endpoint_id) = EndpointId::from_bytes(&eid_arr) else {
            return;
        };
        let mut tags = Vec::new();
        for k in ["t0", "t1", "t2", "t"] {
            if let Some(val) = txt.get(k) {
                for part in val.split(',') {
                    let clean = part.trim();
                    if clean.len() == 16 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
                        tags.push(clean.to_ascii_lowercase());
                    }
                }
            }
        }
        let unpaired_accepting = txt.get("m").map(String::as_str) == Some("e");
        let unpaired_name = unpaired_accepting
            .then(|| txt.get("n"))
            .flatten()
            .map(|n| crate::pairing::protocol::sanitize_display_text(n, 48))
            .filter(|n| !n.is_empty());
        let addrs: Vec<SocketAddr> = ips
            .iter()
            .copied()
            .filter(|ip| is_usable_lan_ip(*ip))
            .take(8)
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        if addrs.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.discovery_mode == DiscoveryMode::Off {
            return;
        }
        if inner.lan_endpoint_id == Some(endpoint_id) {
            return;
        }
        let mut addr_set = BTreeSet::new();
        for a in &addrs {
            addr_set.insert(TransportAddr::Ip(*a));
        }
        inner.lan_lookup.set_endpoint_info(EndpointAddr {
            id: endpoint_id,
            addrs: addr_set,
        });
        inner.lan_peers.insert(
            key.to_string(),
            LanPeerEntry {
                endpoint_id,
                addrs,
                tags,
                unpaired_name,
                unpaired_accepting,
                last_seen_secs: unix_now_secs(),
            },
        );
        if let Some(cb) = inner.wake_cb.clone() {
            cb();
        }
    }

    pub fn remove_lan_peer(&self, key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(removed) = inner.lan_peers.remove(key) {
            inner.lan_lookup.remove_endpoint_info(removed.endpoint_id);
            if let Some(cb) = inner.wake_cb.clone() {
                cb();
            }
        }
    }

    pub fn clear_lan_peers(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let old: Vec<_> = inner.lan_peers.drain().collect();
        for (_, entry) in old {
            inner.lan_lookup.remove_endpoint_info(entry.endpoint_id);
        }
    }

    pub fn shutdown(&self) {
        let routers: Vec<Router>;
        let host_router: Option<Router>;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopped = true;
            inner.generation = inner.generation.wrapping_add(1);
            let mut all = Vec::new();
            if let Some(r) = inner.lan_router.take() {
                all.push(r);
            }
            for w in inner.wan_listeners.drain(..) {
                all.push(w.router);
            }
            host_router = inner.active_pair_host.take().and_then(|mut h| {
                if let Some(tx) = h.cancel_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(tx) = h.confirm_tx.take() {
                    let _ = tx.send(false);
                }
                h.router.take()
            });
            if let Some(tx) = inner.join_cancel_tx.take() {
                let _ = tx.send(());
            }
            routers = all;
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            for r in routers.into_iter().chain(host_router) {
                let _ = tokio::time::timeout(Duration::from_secs(2), r.shutdown()).await;
            }
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(Duration::from_secs(3));
    }

    fn ensure_maintenance_loop(self: &Arc<Self>) {
        let mut started = self.maint_started.lock().unwrap_or_else(|e| e.into_inner());
        if *started {
            return;
        }
        *started = true;
        let weak = Arc::downgrade(self);
        self.runtime.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(mgr) = weak.upgrade() else {
                    break;
                };
                if mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).stopped {
                    break;
                }
                let now = unix_now_secs();
                {
                    let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = inner.effective_mode(now);
                    inner.lan_peers.retain(|_, e| now.saturating_sub(e.last_seen_secs) <= 180);
                }
                mgr.trigger_reconcile();
            }
        });
    }

    pub fn trigger_reconcile(self: &Arc<Self>) {
        let should_spawn = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.stopped {
                return;
            }
            if inner.reconcile_in_flight {
                inner.reconcile_dirty = true;
                false
            } else {
                inner.reconcile_in_flight = true;
                inner.reconcile_dirty = false;
                true
            }
        };
        if should_spawn {
            let mgr = Arc::clone(self);
            self.runtime.spawn(async move {
                loop {
                    mgr.reconcile_once().await;
                    let rerun = {
                        let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if inner.stopped || !inner.reconcile_dirty {
                            inner.reconcile_in_flight = false;
                            false
                        } else {
                            inner.reconcile_dirty = false;
                            true
                        }
                    };
                    if !rerun {
                        break;
                    }
                }
            });
        }
    }

    async fn reconcile_once(self: &Arc<Self>) {
        let now = unix_now_secs();
        let (mode, wan_enabled, need_lan, lan_lookup, desired_wan, to_drop_wan, drop_lan) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mode = inner.effective_mode(now);
            if mode == DiscoveryMode::Off {
                let drop_lan = inner.lan_router.take();
                inner.lan_endpoint_id = None;
                inner.lan_port = 0;
                let drop_wan: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
                (mode, false, false, inner.lan_lookup.clone(), Vec::new(), drop_wan, drop_lan)
            } else {
                let need_lan = inner.lan_router.is_none();
                let mut desired: Vec<(PairedPeer, u64)> = Vec::new();
                if inner.wan_enabled {
                    let selected = select_wan_listener_peers(&inner.peers, MAX_WAN_LISTENER_SLOTS);
                    let cur_bucket = wan_bucket(now);
                    let adj_bucket = wan_adjacent_bucket(now);
                    for peer in selected {
                        desired.push((peer.clone(), cur_bucket));
                        if let Some(adj) = adj_bucket {
                            desired.push((peer, adj));
                        }
                    }
                }
                let desired_keys: HashSet<(String, u64)> =
                    desired.iter().map(|(p, b)| (p.id.clone(), *b)).collect();
                let mut keep = Vec::new();
                let mut drop_wan = Vec::new();
                for w in inner.wan_listeners.drain(..) {
                    if desired_keys.contains(&(w.peer_id.clone(), w.bucket)) {
                        keep.push(w);
                    } else {
                        drop_wan.push(w.router);
                    }
                }
                let existing_keys: HashSet<(String, u64)> =
                    keep.iter().map(|w| (w.peer_id.clone(), w.bucket)).collect();
                inner.wan_listeners = keep;
                let missing: Vec<(PairedPeer, u64)> = desired
                    .into_iter()
                    .filter(|(p, b)| !existing_keys.contains(&(p.id.clone(), *b)))
                    .collect();
                (mode, inner.wan_enabled, need_lan, inner.lan_lookup.clone(), missing, drop_wan, None)
            }
        };

        if let Some(r) = drop_lan {
            let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
        }
        for r in to_drop_wan {
            let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
        }
        if mode == DiscoveryMode::Off {
            return;
        }

        if need_lan {
            let handler = OfferProtocolHandler {
                manager: Arc::clone(self),
                scoped_peer_id: None,
            };
            let ep_res = Endpoint::builder(presets::Minimal)
                .secret_key(SecretKey::generate())
                .address_lookup(lan_lookup)
                .bind()
                .await;
            match ep_res {
                Ok(ep) => {
                    let eid = ep.id();
                    let port = ep.bound_sockets().into_iter().next().map(|s| s.port()).unwrap_or(0);
                    let router = Router::builder(ep).accept(OFFER_ALPN, handler).spawn();
                    let stale = {
                        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if inner.stopped || inner.discovery_mode == DiscoveryMode::Off || inner.lan_router.is_some() {
                            Some(router)
                        } else {
                            inner.lan_endpoint_id = Some(eid);
                            inner.lan_port = port;
                            inner.lan_router = Some(router);
                            None
                        }
                    };
                    if let Some(r) = stale {
                        let _ = r.shutdown().await;
                    }
                }
                Err(err) => {
                    self.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                        PairingEvent::Error {
                            message: format!("Could not start LAN pairing listener: {err}"),
                        },
                    );
                }
            }
        }

        if !wan_enabled {
            return;
        }

        for (peer, bucket) in desired_wan {
            let still_wanted = {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                !inner.stopped
                    && inner.discovery_mode != DiscoveryMode::Off
                    && inner.wan_enabled
                    && inner.peers.iter().any(|p| p.id == peer.id)
                    && !inner
                        .wan_listeners
                        .iter()
                        .any(|w| w.peer_id == peer.id && w.bucket == bucket)
            };
            if !still_wanted {
                continue;
            }
            let seed = derive_wan_secret_key(&peer.pair_psk, peer.role, bucket);
            let sk = SecretKey::from_bytes(&*seed);
            let handler = OfferProtocolHandler {
                manager: Arc::clone(self),
                scoped_peer_id: Some(peer.id.clone()),
            };
            match Endpoint::builder(presets::N0).secret_key(sk).bind().await {
                Ok(ep) => {
                    let router = Router::builder(ep).accept(OFFER_ALPN, handler).spawn();
                    let stale = {
                        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let valid = !inner.stopped
                            && inner.discovery_mode != DiscoveryMode::Off
                            && inner.wan_enabled
                            && inner.peers.iter().any(|p| p.id == peer.id)
                            && !inner
                                .wan_listeners
                                .iter()
                                .any(|w| w.peer_id == peer.id && w.bucket == bucket);
                        if valid {
                            inner.wan_listeners.push(WanListenerHandle {
                                peer_id: peer.id.clone(),
                                bucket,
                                router,
                            });
                            None
                        } else {
                            Some(router)
                        }
                    };
                    if let Some(r) = stale {
                        let _ = r.shutdown().await;
                    }
                }
                Err(err) => {
                    self.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                        PairingEvent::Error {
                            message: format!("Could not start WAN rendezvous listener: {err}"),
                        },
                    );
                }
            }
        }
    }

    // ── Pairing Host (QR generator) ─────────────────────────────────

    pub fn start_pairing_host(self: &Arc<Self>) -> Result<String, String> {
        let session_id = generate_random_id_hex();
        let (device_name, allow_wan, prev_host) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.device_name.clone(),
                inner.wan_enabled,
                inner.active_pair_host.take(),
            )
        };
        if let Some(mut old) = prev_host {
            if let Some(tx) = old.cancel_tx.take() {
                let _ = tx.send(());
            }
            if let Some(tx) = old.confirm_tx.take() {
                let _ = tx.send(false);
            }
            if let Some(r) = old.router.take() {
                self.runtime.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(2), r.shutdown()).await;
                });
            }
        }

        let psk = generate_psk();
        let token: [u8; 16] = rand::random();
        let expires_at_secs = unix_now_secs().saturating_add(PAIRING_TTL_SECS);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active_pair_host = Some(ActivePairHost {
                session_id: session_id.clone(),
                psk: psk.clone(),
                token,
                expires_at_secs,
                consumed: false,
                confirm_tx: None,
                router: None,
                cancel_tx: Some(cancel_tx),
            });
        }

        let mgr = Arc::clone(self);
        let sid = session_id.clone();
        self.runtime.spawn(async move {
            let sk = SecretKey::generate();
            let ep_res = if allow_wan {
                Endpoint::builder(presets::N0).secret_key(sk).bind().await
            } else {
                Endpoint::builder(presets::Minimal).secret_key(sk).bind().await
            };
            let ep = match ep_res {
                Ok(ep) => ep,
                Err(err) => {
                    mgr.finish_host_session(&sid, Some(format!("Could not start pairing listener: {err}")));
                    return;
                }
            };
            let port = ep.bound_sockets().into_iter().next().map(|s| s.port()).unwrap_or(0);
            let lan_addrs: Vec<SocketAddr> = local_lan_ips()
                .into_iter()
                .filter(|_| port > 0)
                .map(|ip| SocketAddr::new(ip, port))
                .collect();
            let eid_bytes = *ep.id().as_bytes();
            let qr_code = match encode_pairing_qr(
                &psk,
                &token,
                expires_at_secs,
                &device_name,
                &eid_bytes,
                &lan_addrs,
                allow_wan,
            ) {
                Ok(qr) => qr,
                Err(err) => {
                    let _ = ep.close().await;
                    mgr.finish_host_session(&sid, Some(err));
                    return;
                }
            };
            let handler = PairHostProtocolHandler {
                manager: Arc::clone(&mgr),
                session_id: sid.clone(),
            };
            let router = Router::builder(ep).accept(PAIR_ALPN, handler).spawn();
            let attached = {
                let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(host) = inner.active_pair_host.as_mut().filter(|h| h.session_id == sid) {
                    host.router = Some(router);
                    inner.push_event(PairingEvent::PairingHostCodeReady {
                        session_id: sid.clone(),
                        qr_code,
                        expires_at_secs,
                    });
                    None
                } else {
                    Some(router)
                }
            };
            if let Some(stale_router) = attached {
                let _ = stale_router.shutdown().await;
                return;
            }
            tokio::select! {
                _ = cancel_rx => {}
                _ = tokio::time::sleep(Duration::from_secs(PAIRING_TTL_SECS)) => {
                    mgr.finish_host_session(&sid, Some("Pairing QR expired.".into()));
                }
            }
        });

        Ok(session_id)
    }

    pub fn respond_pairing_confirm(self: &Arc<Self>, session_id: &str, approved: bool) {
        let tx = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner
                .active_pair_host
                .as_mut()
                .filter(|h| h.session_id == session_id)
                .and_then(|h| h.confirm_tx.take())
        };
        if let Some(tx) = tx {
            let _ = tx.send(approved);
        }
    }

    pub fn cancel_pairing(self: &Arc<Self>) {
        let (host, join_cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.active_pair_host.take(), inner.join_cancel_tx.take())
        };
        if let Some(tx) = join_cancel {
            let _ = tx.send(());
        }
        if let Some(mut h) = host {
            if let Some(tx) = h.cancel_tx.take() {
                let _ = tx.send(());
            }
            if let Some(tx) = h.confirm_tx.take() {
                let _ = tx.send(false);
            }
            if let Some(r) = h.router.take() {
                self.runtime.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(2), r.shutdown()).await;
                });
            }
        }
    }

    fn finish_host_session(&self, session_id: &str, cancel_reason: Option<String>) {
        let router = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner
                .active_pair_host
                .as_ref()
                .is_some_and(|h| h.session_id == session_id)
            {
                let mut h = inner.active_pair_host.take().unwrap();
                if let Some(tx) = h.cancel_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(reason) = cancel_reason {
                    inner.push_event(PairingEvent::PairingCancelled { reason });
                }
                h.router.take()
            } else {
                None
            }
        };
        if let Some(r) = router {
            self.runtime.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(2), r.shutdown()).await;
            });
        }
    }

    // ── Pairing Joiner (QR scanner / paste) ─────────────────────────

    pub fn join_pairing(self: &Arc<Self>, qr_raw: String) -> Result<(), String> {
        let decoded = decode_pairing_qr(&qr_raw, unix_now_secs())?;
        let (my_name, wan_enabled, prev_cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (tx, _rx) = oneshot::channel();
            let prev = inner.join_cancel_tx.replace(tx);
            (inner.device_name.clone(), inner.wan_enabled, prev)
        };
        if let Some(tx) = prev_cancel {
            let _ = tx.send(());
        }
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.join_cancel_tx = Some(cancel_tx);
        }
        let mgr = Arc::clone(self);
        self.runtime.spawn(async move {
            let res = tokio::select! {
                _ = &mut cancel_rx => Err("Pairing cancelled.".to_string()),
                r = run_pairing_join(&decoded, &my_name, wan_enabled, &mgr) => r,
            };
            mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).join_cancel_tx = None;
            match res {
                Ok(peer) => {
                    mgr.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_event(PairingEvent::PairingCompleted { peer });
                }
                Err(reason) => {
                    mgr.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_event(PairingEvent::PairingCancelled { reason });
                }
            }
        });
        Ok(())
    }

    // ── Send offer (paired LAN -> WAN fallback, or unpaired LAN) ────

    pub fn send_offer_to_peer(
        self: &Arc<Self>,
        peer_id: String,
        draft: OfferDraft,
    ) -> Result<String, String> {
        let req_id = generate_random_id_hex();
        let (peer, counter, sender_name, wan_enabled, lan_target) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now_ms = unix_now_millis();
            let now_secs = now_ms / 1000;
            let idx = inner
                .peers
                .iter()
                .position(|p| p.id == peer_id)
                .ok_or_else(|| "Paired device not found.".to_string())?;
            let counter = inner.peers[idx].next_tx_counter(now_ms);
            let peer = inner.peers[idx].clone();
            let sender_name = inner.device_name.clone();
            let wan_enabled = inner.wan_enabled;
            let lan_target = inner.lan_peers.values().find_map(|entry| {
                if now_secs.saturating_sub(entry.last_seen_secs) > 180 {
                    return None;
                }
                match_lan_peer_by_tags(std::slice::from_ref(&peer), &entry.tags, now_secs)?;
                Some((entry.endpoint_id, entry.addrs.clone()))
            });
            inner.push_event(PairingEvent::PeerTxCounterUpdated {
                peer_id: peer.id.clone(),
                last_tx_counter: counter,
            });
            (peer, counter, sender_name, wan_enabled, lan_target)
        };

        let mgr = Arc::clone(self);
        let rid = req_id.clone();
        self.runtime.spawn(async move {
            let mut offer = build_offer_payload(
                draft.offer_id,
                &sender_name,
                draft.engine,
                draft.is_text,
                draft.secret_value,
                &draft.summary,
                draft.total_bytes,
                draft.item_count,
                draft.content_hash,
                draft.replaces_offer_id,
                draft.peer_vpn,
                draft.uses_custom_relay,
                counter,
            );
            if let Err(err) = validate_offer_payload(&mut offer) {
                mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                    PairingEvent::OfferSendResult {
                        req_id: rid,
                        target_label: peer.name,
                        ok: false,
                        ack_status: String::new(),
                        used_wan: false,
                        error: Some(err),
                    },
                );
                return;
            }
            let mut last_err = None;
            if let Some((eid, addrs)) = lan_target {
                match send_paired_offer_lan(&peer.pair_psk, eid, &addrs, &offer).await {
                    Ok(ack) => {
                        mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                            PairingEvent::OfferSendResult {
                                req_id: rid,
                                target_label: peer.name,
                                ok: ack.accepted,
                                ack_status: ack.reason,
                                used_wan: false,
                                error: (!ack.accepted).then(|| "Peer declined or rejected offer.".into()),
                            },
                        );
                        return;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if wan_enabled {
                match send_paired_offer_wan(&peer, &offer).await {
                    Ok(ack) => {
                        let now_secs = unix_now_secs();
                        {
                            let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(p) = inner.peers.iter_mut().find(|p| p.id == peer.id) {
                                p.last_wan_used_secs = now_secs;
                            }
                            inner.push_event(PairingEvent::WanPeerPromoted {
                                peer_id: peer.id.clone(),
                                last_wan_used_secs: now_secs,
                            });
                            inner.push_event(PairingEvent::OfferSendResult {
                                req_id: rid,
                                target_label: peer.name,
                                ok: ack.accepted,
                                ack_status: ack.reason,
                                used_wan: true,
                                error: (!ack.accepted).then(|| "Peer declined or rejected offer.".into()),
                            });
                        }
                        mgr.trigger_reconcile();
                        return;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                PairingEvent::OfferSendResult {
                    req_id: rid,
                    target_label: peer.name,
                    ok: false,
                    ack_status: String::new(),
                    used_wan: wan_enabled,
                    error: Some(last_err.unwrap_or_else(|| {
                        if wan_enabled {
                            "Device appears offline. Share the code or QR instead.".into()
                        } else {
                            "Device not found on LAN (WAN discovery is off).".into()
                        }
                    })),
                },
            );
        });

        Ok(req_id)
    }

    pub fn send_offer_to_lan_peer(
        self: &Arc<Self>,
        lan_key: String,
        draft: OfferDraft,
    ) -> Result<String, String> {
        let req_id = generate_random_id_hex();
        let (target_name, eid, addrs, sender_name) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = unix_now_secs();
            let mode = inner.effective_mode(now);
            let entry = inner
                .lan_peers
                .get(&lan_key)
                .ok_or_else(|| "Nearby device is no longer visible.".to_string())?;
            if let Some(peer) = match_lan_peer_by_tags(&inner.peers, &entry.tags, now) {
                let peer_id = peer.id.clone();
                drop(inner);
                return self.send_offer_to_peer(peer_id, draft);
            }
            if mode != DiscoveryMode::EveryoneOnLan {
                return Err("Switch discovery mode to Everyone on LAN to send to unpaired devices.".into());
            }
            (
                entry.unpaired_name.clone().unwrap_or_else(|| "Nearby device".into()),
                entry.endpoint_id,
                entry.addrs.clone(),
                inner.device_name.clone(),
            )
        };
        let mgr = Arc::clone(self);
        let rid = req_id.clone();
        self.runtime.spawn(async move {
            let mut offer = build_offer_payload(
                draft.offer_id,
                &sender_name,
                draft.engine,
                draft.is_text,
                draft.secret_value,
                &draft.summary,
                draft.total_bytes,
                draft.item_count,
                draft.content_hash,
                draft.replaces_offer_id,
                draft.peer_vpn,
                draft.uses_custom_relay,
                0,
            );
            if let Err(err) = validate_offer_payload(&mut offer) {
                mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                    PairingEvent::OfferSendResult {
                        req_id: rid,
                        target_label: target_name,
                        ok: false,
                        ack_status: String::new(),
                        used_wan: false,
                        error: Some(err),
                    },
                );
                return;
            }
            match send_unpaired_offer_lan(eid, &addrs, &offer).await {
                Ok(ack) => {
                    mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                        PairingEvent::OfferSendResult {
                            req_id: rid,
                            target_label: target_name,
                            ok: ack.accepted,
                            ack_status: ack.reason,
                            used_wan: false,
                            error: (!ack.accepted).then(|| "Device rejected the offer.".into()),
                        },
                    );
                }
                Err(err) => {
                    mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
                        PairingEvent::OfferSendResult {
                            req_id: rid,
                            target_label: target_name,
                            ok: false,
                            ack_status: String::new(),
                            used_wan: false,
                            error: Some(err),
                        },
                    );
                }
            }
        });
        Ok(req_id)
    }

    // ── Direct test helpers (unit tests) ────────────────────────────

    #[cfg(test)]
    pub fn lan_endpoint_addr(&self) -> Option<EndpointAddr> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let eid = inner.lan_endpoint_id?;
        let mut addrs = BTreeSet::new();
        if let Some(router) = &inner.lan_router {
            for s in router.endpoint().bound_sockets() {
                if s.ip().is_unspecified() {
                    addrs.insert(TransportAddr::Ip(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::LOCALHOST),
                        s.port(),
                    )));
                } else {
                    addrs.insert(TransportAddr::Ip(s));
                }
            }
        }
        Some(EndpointAddr { id: eid, addrs })
    }
}

#[derive(Debug, Clone)]
struct OfferProtocolHandler {
    manager: Arc<PairingManager>,
    /// `Some(peer_id)` when mounted on a per-pair WAN rendezvous listener.
    scoped_peer_id: Option<String>,
}

impl ProtocolHandler for OfferProtocolHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let result = handle_incoming_offer(&self.manager, self.scoped_peer_id.as_deref(), &conn).await;
        if let Err(err) = result {
            conn.close(403u32.into(), err.as_bytes().get(..64).unwrap_or(b"rejected"));
        } else {
            // Wait for the client to finish reading the ack and close, so CONNECTION_CLOSE
            // never truncates the queued ack frame.
            let _ = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;
            conn.close(0u32.into(), b"ok");
        }
        Ok(())
    }
}

fn remote_ip_of(conn: &Connection) -> Option<IpAddr> {
    let paths = conn.paths();
    for path in paths.iter() {
        if let TransportAddr::Ip(sock) = path.remote_addr() {
            return Some(sock.ip());
        }
    }
    None
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
                || v6.to_ipv4_mapped().is_some_and(|v4| {
                    v4.is_private() || v4.is_loopback() || v4.is_link_local()
                })
        }
    }
}

async fn handle_incoming_offer(
    manager: &Arc<PairingManager>,
    scoped_peer_id: Option<&str>,
    conn: &Connection,
) -> Result<(), String> {
    let (mut send, mut recv) = conn
        .accept_bi()
        .await
        .map_err(|e| format!("Stream accept failed: {e}"))?;
    let raw = read_bounded_frame(&mut recv, MAX_CONTROL_MSG_BYTES).await?;
    let tls_exporter = export_offer_tls_secret(conn)?;

    let env: WireControlEnvelope =
        serde_json::from_slice(&raw).map_err(|_| "Malformed control message.".to_string())?;

    let now_secs = unix_now_secs();
    match env {
        WireControlEnvelope::Paired {
            peer_tag,
            nonce,
            ciphertext,
        } => {
            // Look up matching peer BEFORE decrypting or parsing any offer JSON.
            let candidate_peer = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.effective_mode(now_secs) == DiscoveryMode::Off {
                    return Err("Discovery disabled.".into());
                }
                let pool: Vec<&PairedPeer> = if let Some(scoped) = scoped_peer_id {
                    inner.peers.iter().filter(|p| p.id == scoped).collect()
                } else {
                    inner.peers.iter().collect()
                };
                pool.into_iter()
                    .find(|p| {
                        let exp = crate::pairing::protocol::compute_offer_peer_tag(
                            &p.pair_psk,
                            &tls_exporter,
                        );
                        verify_hex_mac(&peer_tag, &exp)
                    })
                    .cloned()
            };
            let Some(peer) = candidate_peer else {
                let _ = write_ack(&mut send, false, "unauthorized", None).await;
                return Err("Unpaired peer rejected.".into());
            };
            let offer = match open_paired_offer(
                &peer.pair_psk,
                &tls_exporter,
                &peer_tag,
                &nonce,
                &ciphertext,
            ) {
                Ok(o) => o,
                Err(err) => {
                    let _ = write_ack(&mut send, false, "invalid_offer", None).await;
                    return Err(err);
                }
            };
            // Verify replay guard and still-paired status atomically.
            let (auto_accept, counter_val) = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.effective_mode(now_secs) == DiscoveryMode::Off
                    || !inner.peers.iter().any(|p| p.id == peer.id)
                {
                    return Err("Peer revoked.".into());
                }
                inner.replay_guard.check_and_record_paired(
                    &peer.id,
                    offer.timestamp_secs,
                    offer.counter,
                    &offer.nonce,
                    now_secs,
                )?;
                if let Some(p) = inner.peers.iter_mut().find(|p| p.id == peer.id) {
                    p.last_rx_counter = offer.counter;
                }
                let auto = peer.policy == PeerPolicy::AutoAccept
                    && !(offer.engine == OfferEngine::Croc && offer.uses_custom_relay);
                (auto, offer.counter)
            };
            let reason = if auto_accept { "auto_accepted" } else { "queued" };
            let mac = sign_offer_ack(&peer.pair_psk, &tls_exporter, &offer.nonce, true, reason);
            let _ = write_ack(&mut send, true, reason, Some(mac)).await;
            let _ = send.finish();

            {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.push_event(PairingEvent::PeerRxCounterUpdated {
                    peer_id: peer.id.clone(),
                    last_rx_counter: counter_val,
                });
                inner.push_event(PairingEvent::IncomingOffer {
                    offer_id: offer.offer_id,
                    peer_id: Some(peer.id),
                    peer_name: peer.name,
                    paired: true,
                    auto_accept,
                    engine: offer.engine,
                    is_text: offer.is_text,
                    secret_value: offer.secret_value,
                    summary: offer.summary,
                    total_bytes: offer.total_bytes,
                    item_count: offer.item_count,
                    content_hash: offer.content_hash,
                    replaces_offer_id: offer.replaces_offer_id,
                    peer_vpn: offer.peer_vpn,
                    uses_custom_relay: offer.uses_custom_relay,
                });
            }
            Ok(())
        }
        WireControlEnvelope::Unpaired { mut offer } => {
            if scoped_peer_id.is_some() {
                let _ = write_ack(&mut send, false, "unauthorized", None).await;
                return Err("Unpaired offers rejected on WAN listener.".into());
            }
            let remote_ip = remote_ip_of(conn);
            if !remote_ip.is_some_and(is_lan_ip) {
                let _ = write_ack(&mut send, false, "lan_only", None).await;
                return Err("Unpaired offers allowed only on LAN.".into());
            }
            let ip = remote_ip.unwrap();
            let reject = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.effective_mode(now_secs) != DiscoveryMode::EveryoneOnLan {
                    Some(("paired_only", "Paired only mode rejects unpaired peers."))
                } else if !inner.rate_limiter.allow(ip, Instant::now()) {
                    Some(("rate_limited", "Rate limited."))
                } else {
                    None
                }
            };
            if let Some((reason, msg)) = reject {
                let _ = write_ack(&mut send, false, reason, None).await;
                return Err(msg.into());
            }
            validate_offer_payload(&mut offer)?;
            {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner
                    .replay_guard
                    .check_and_record_unpaired(offer.timestamp_secs, &offer.nonce, now_secs)?;
                // Unpaired peers NEVER auto-accept.
                inner.push_event(PairingEvent::IncomingOffer {
                    offer_id: offer.offer_id,
                    peer_id: None,
                    peer_name: offer.sender_name,
                    paired: false,
                    auto_accept: false,
                    engine: offer.engine,
                    is_text: offer.is_text,
                    secret_value: offer.secret_value,
                    summary: offer.summary,
                    total_bytes: offer.total_bytes,
                    item_count: offer.item_count,
                    content_hash: offer.content_hash,
                    replaces_offer_id: None,
                    peer_vpn: offer.peer_vpn,
                    uses_custom_relay: offer.uses_custom_relay,
                });
            }
            let _ = write_ack(&mut send, true, "queued", None).await;
            let _ = send.finish();
            Ok(())
        }
    }
}

async fn write_ack(
    send: &mut iroh::endpoint::SendStream,
    accepted: bool,
    reason: &str,
    mac: Option<String>,
) -> Result<(), String> {
    let ack = OfferAck {
        v: PROTOCOL_VERSION,
        accepted,
        reason: reason.to_string(),
        mac,
    };
    let bytes = serde_json::to_vec(&ack).map_err(|e| e.to_string())?;
    write_bounded_frame(send, &bytes).await
}

#[derive(Debug, Clone)]
struct PairHostProtocolHandler {
    manager: Arc<PairingManager>,
    session_id: String,
}

impl ProtocolHandler for PairHostProtocolHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let _ = handle_pair_host(&self.manager, &self.session_id, &conn).await;
        conn.close(0u32.into(), b"done");
        Ok(())
    }
}

async fn handle_pair_host(
    manager: &Arc<PairingManager>,
    session_id: &str,
    conn: &Connection,
) -> Result<(), String> {
    let (mut send, mut recv) = conn
        .accept_bi()
        .await
        .map_err(|e| format!("Pairing stream failed: {e}"))?;
    let raw = read_bounded_frame(&mut recv, 4096).await?;
    let req: PairingRequest =
        serde_json::from_slice(&raw).map_err(|_| "Malformed pairing request.".to_string())?;
    if req.v != PROTOCOL_VERSION {
        return Err("Unsupported pairing version.".into());
    }
    let tls_exporter = export_pair_tls_secret(conn)?;
    let peer_name = {
        let s = crate::pairing::protocol::sanitize_display_text(&req.peer_name, 48);
        if s.is_empty() { "DataBeam device".into() } else { s }
    };
    let (psk, token, host_name, confirm_rx) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        let host_name = inner.device_name.clone();
        let Some(host) = inner
            .active_pair_host
            .as_mut()
            .filter(|h| h.session_id == session_id)
        else {
            return Err("Pairing session no longer active.".into());
        };
        if unix_now_secs() > host.expires_at_secs || host.consumed {
            return Err("Pairing QR expired or already used.".into());
        }
        let tok_bytes = B64URL
            .decode(req.token.trim())
            .map_err(|_| "Invalid pairing token.".to_string())?;
        if !crate::pairing::identity::ct_eq(&tok_bytes, &host.token) {
            return Err("Pairing token mismatch.".into());
        }
        let expected_proof = pair_request_proof(&host.psk, &host.token, &tls_exporter, &req.peer_name);
        if !verify_hex_mac(&req.proof_hmac, &expected_proof) {
            return Err("Pairing proof verification failed.".into());
        }
        // Single-use token consumed immediately so a second scan/replay cannot race.
        host.consumed = true;
        let (tx, rx) = oneshot::channel();
        host.confirm_tx = Some(tx);
        (host.psk.clone(), host.token, host_name, rx)
    };

    let challenge = PairingChallenge {
        v: PROTOCOL_VERSION,
        host_name: host_name.clone(),
        proof_hmac: pair_challenge_proof(&psk, &token, &tls_exporter, &host_name),
    };
    let chal_bytes = serde_json::to_vec(&challenge).map_err(|e| e.to_string())?;
    write_bounded_frame(&mut send, &chal_bytes).await?;

    let confirm_code = pair_confirm_code(&psk, &token, &tls_exporter);
    manager.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
        PairingEvent::PairingIncomingConfirm {
            session_id: session_id.to_string(),
            peer_name: peer_name.clone(),
            confirm_code,
        },
    );

    let accepted = tokio::time::timeout(Duration::from_secs(60), confirm_rx)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or(false);

    let decision = PairingDecision {
        v: PROTOCOL_VERSION,
        accepted,
        proof_hmac: pair_decision_proof(&psk, &token, &tls_exporter, accepted),
    };
    let dec_bytes = serde_json::to_vec(&decision).map_err(|e| e.to_string())?;
    let _ = write_bounded_frame(&mut send, &dec_bytes).await;
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;

    if accepted {
        let now = unix_now_secs();
        let peer = PairedPeer {
            id: generate_random_id_hex(),
            name: peer_name,
            pair_psk: psk,
            role: PairRole::Initiator,
            policy: PeerPolicy::Ask,
            pinned: false,
            paired_at_secs: now,
            last_wan_used_secs: now,
            last_rx_counter: 0,
            last_tx_counter: 0,
        };
        manager
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_event(PairingEvent::PairingCompleted { peer });
        manager.finish_host_session(session_id, None);
    } else {
        manager.finish_host_session(session_id, Some("Pairing declined or timed out.".into()));
    }
    Ok(())
}

async fn run_pairing_join(
    decoded: &crate::pairing::protocol::DecodedPairingQr,
    my_name: &str,
    local_wan_enabled: bool,
    mgr: &Arc<PairingManager>,
) -> Result<PairedPeer, String> {
    let target_id = EndpointId::from_bytes(&decoded.pairing_endpoint_id)
        .map_err(|_| "Invalid pairing endpoint ID.".to_string())?;
    let lookup = MemoryLookup::new();
    if !decoded.lan_addrs.is_empty() {
        let mut addrs = BTreeSet::new();
        for a in &decoded.lan_addrs {
            addrs.insert(TransportAddr::Ip(*a));
        }
        lookup.set_endpoint_info(EndpointAddr {
            id: target_id,
            addrs,
        });
    }
    let use_wan = decoded.allow_wan && local_wan_enabled;
    let ep = if use_wan {
        Endpoint::builder(presets::N0)
            .secret_key(SecretKey::generate())
            .address_lookup(lookup)
            .bind()
            .await
    } else {
        Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .address_lookup(lookup)
            .bind()
            .await
    }
    .map_err(|e| format!("Could not start pairing client: {e}"))?;

    let res = async {
        let conn = tokio::time::timeout(Duration::from_secs(15), ep.connect(target_id, PAIR_ALPN))
            .await
            .map_err(|_| "Timed out connecting to the other device.".to_string())?
            .map_err(|e| format!("Could not connect to the other device: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("Pairing stream error: {e}"))?;
        let tls_exporter = export_pair_tls_secret(&conn)?;
        let req = PairingRequest {
            v: PROTOCOL_VERSION,
            token: B64URL.encode(decoded.token),
            peer_name: my_name.to_string(),
            proof_hmac: pair_request_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, my_name),
        };
        let req_bytes = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        write_bounded_frame(&mut send, &req_bytes).await?;
        let _ = send.finish();

        let chal_raw = read_bounded_frame(&mut recv, 4096).await?;
        let chal: PairingChallenge =
            serde_json::from_slice(&chal_raw).map_err(|_| "Malformed pairing challenge.".to_string())?;
        let exp_chal = pair_challenge_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, &chal.host_name);
        if !verify_hex_mac(&chal.proof_hmac, &exp_chal) {
            return Err("Pairing authentication failed.".into());
        }
        let host_name = {
            let s = crate::pairing::protocol::sanitize_display_text(&chal.host_name, 48);
            if s.is_empty() { decoded.host_name.clone() } else { s }
        };
        let confirm_code = pair_confirm_code(&decoded.pair_psk, &decoded.token, &tls_exporter);
        mgr.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(
            PairingEvent::PairingJoinConfirmCode {
                peer_name: host_name.clone(),
                confirm_code,
            },
        );

        let dec_raw = tokio::time::timeout(Duration::from_secs(65), read_bounded_frame(&mut recv, 4096))
            .await
            .map_err(|_| "Timed out waiting for confirmation on the other device.".to_string())??;
        let dec: PairingDecision =
            serde_json::from_slice(&dec_raw).map_err(|_| "Malformed pairing decision.".to_string())?;
        let exp_dec = pair_decision_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, dec.accepted);
        if !verify_hex_mac(&dec.proof_hmac, &exp_dec) {
            return Err("Invalid pairing decision signature.".into());
        }
        if !dec.accepted {
            return Err("Pairing was declined on the other device.".into());
        }
        conn.close(0u32.into(), b"paired");
        let now = unix_now_secs();
        Ok(PairedPeer {
            id: generate_random_id_hex(),
            name: host_name,
            pair_psk: Zeroizing::new(decoded.pair_psk),
            role: PairRole::Responder,
            policy: PeerPolicy::Ask,
            pinned: false,
            paired_at_secs: now,
            last_wan_used_secs: now,
            last_rx_counter: 0,
            last_tx_counter: 0,
        })
    }
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(2), ep.close()).await;
    res
}

async fn send_paired_offer_lan(
    psk: &[u8; 32],
    target_id: EndpointId,
    addrs: &[SocketAddr],
    offer: &OfferPayload,
) -> Result<OfferAck, String> {
    let lookup = MemoryLookup::new();
    let mut set = BTreeSet::new();
    for a in addrs {
        set.insert(TransportAddr::Ip(*a));
    }
    lookup.set_endpoint_info(EndpointAddr {
        id: target_id,
        addrs: set,
    });
    let ep = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .address_lookup(lookup)
        .bind()
        .await
        .map_err(|e| format!("LAN send bind failed: {e}"))?;
    let res = send_paired_offer_over(&ep, target_id, psk, offer, Duration::from_secs(4)).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
    res
}

async fn send_paired_offer_wan(peer: &PairedPeer, offer: &OfferPayload) -> Result<OfferAck, String> {
    let now = unix_now_secs();
    let mut buckets = vec![wan_bucket(now)];
    if let Some(adj) = wan_adjacent_bucket(now) {
        buckets.push(adj);
    }
    let ep = Endpoint::builder(presets::N0)
        .secret_key(SecretKey::generate())
        .bind()
        .await
        .map_err(|e| format!("WAN send bind failed: {e}"))?;
    let mut last_err = String::from("Device is offline.");
    for bucket in buckets {
        let seed = derive_wan_secret_key(&peer.pair_psk, peer.role.peer_role(), bucket);
        let target_id = SecretKey::from_bytes(&*seed).public();
        match send_paired_offer_over(&ep, target_id, &peer.pair_psk, offer, Duration::from_secs(10)).await {
            Ok(ack) => {
                let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
                return Ok(ack);
            }
            Err(e) => last_err = e,
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
    Err(last_err)
}

async fn send_paired_offer_over(
    ep: &Endpoint,
    target_id: EndpointId,
    psk: &[u8; 32],
    offer: &OfferPayload,
    connect_timeout: Duration,
) -> Result<OfferAck, String> {
    let conn = tokio::time::timeout(connect_timeout, ep.connect(target_id, OFFER_ALPN))
        .await
        .map_err(|_| "Timed out reaching paired device.".to_string())?
        .map_err(|e| format!("Could not reach paired device: {e}"))?;
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Stream open failed: {e}"))?;
    let tls_exporter = export_offer_tls_secret(&conn)?;
    let (env, _) = seal_paired_offer(psk, &tls_exporter, offer)?;
    let bytes = serde_json::to_vec(&env).map_err(|e| e.to_string())?;
    write_bounded_frame(&mut send, &bytes).await?;
    let _ = send.finish();

    let ack_raw = read_bounded_frame(&mut recv, 4096).await?;
    let ack: OfferAck =
        serde_json::from_slice(&ack_raw).map_err(|_| "Malformed offer acknowledgement.".to_string())?;
    if ack.accepted && !verify_offer_ack(psk, &tls_exporter, &offer.nonce, &ack) {
        return Err("Unauthenticated offer acknowledgement rejected.".into());
    }
    conn.close(0u32.into(), b"ok");
    Ok(ack)
}

async fn send_unpaired_offer_lan(
    target_id: EndpointId,
    addrs: &[SocketAddr],
    offer: &OfferPayload,
) -> Result<OfferAck, String> {
    let lookup = MemoryLookup::new();
    let mut set = BTreeSet::new();
    for a in addrs {
        set.insert(TransportAddr::Ip(*a));
    }
    lookup.set_endpoint_info(EndpointAddr {
        id: target_id,
        addrs: set,
    });
    let ep = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .address_lookup(lookup)
        .bind()
        .await
        .map_err(|e| format!("LAN send bind failed: {e}"))?;
    let res = async {
        let conn = tokio::time::timeout(Duration::from_secs(5), ep.connect(target_id, OFFER_ALPN))
            .await
            .map_err(|_| "Timed out reaching nearby device.".to_string())?
            .map_err(|e| format!("Could not reach nearby device: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("Stream open failed: {e}"))?;
        let env = WireControlEnvelope::Unpaired { offer: offer.clone() };
        let bytes = serde_json::to_vec(&env).map_err(|e| e.to_string())?;
        write_bounded_frame(&mut send, &bytes).await?;
        let _ = send.finish();
        let ack_raw = read_bounded_frame(&mut recv, 4096).await?;
        let ack: OfferAck =
            serde_json::from_slice(&ack_raw).map_err(|_| "Malformed acknowledgement.".to_string())?;
        conn.close(0u32.into(), b"ok");
        Ok(ack)
    }
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
    res
}

pub fn is_usable_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !v4.is_unspecified() && !v4.is_multicast() && !v4.is_loopback(),
        IpAddr::V6(v6) => {
            !v6.is_unspecified() && !v6.is_multicast() && !v6.is_loopback() && !v6.is_unicast_link_local()
        }
    }
}

/// Discovers local non-loopback LAN IPs without needing Location permissions or external calls.
pub fn local_lan_ips() -> Vec<IpAddr> {
    let mut ips = Vec::new();
    // Standard UDP connect trick finds the active primary LAN interface IP without sending packets.
    for target in ["192.0.2.1:80", "10.255.255.1:80", "192.168.1.1:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
            if sock.connect(target).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    let ip = local.ip();
                    if is_usable_lan_ip(ip) && !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
            }
        }
    }
    ips
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_pair(psk: [u8; 32]) -> (PairedPeer, PairedPeer) {
        let now = unix_now_secs();
        let a = PairedPeer {
            id: "peer-b-on-a".into(),
            name: "Device B".into(),
            pair_psk: Zeroizing::new(psk),
            role: PairRole::Initiator,
            policy: PeerPolicy::Ask,
            pinned: false,
            paired_at_secs: now,
            last_wan_used_secs: now,
            last_rx_counter: 0,
            last_tx_counter: 0,
        };
        let b = PairedPeer {
            id: "peer-a-on-b".into(),
            name: "Device A".into(),
            pair_psk: Zeroizing::new(psk),
            role: PairRole::Responder,
            policy: PeerPolicy::AutoAccept,
            pinned: false,
            paired_at_secs: now,
            last_wan_used_secs: now,
            last_rx_counter: 0,
            last_tx_counter: 0,
        };
        (a, b)
    }

    #[test]
    fn paired_only_rejects_unpaired_and_revoked_and_accepts_paired_lan() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let psk = [0x55u8; 32];
        let (_a_peer, b_peer) = mk_pair(psk);
        let rx_mgr = PairingManager::new(
            "Receiver".into(),
            DiscoveryMode::PairedOnly,
            false,
            vec![b_peer],
        )
        .unwrap();

        rt.block_on(async {
            // Wait briefly for ephemeral LAN listener bind.
            let mut addr_opt = None;
            for _ in 0..40 {
                addr_opt = rx_mgr.lan_endpoint_addr();
                if addr_opt.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let rx_addr = addr_opt.expect("LAN listener should bind");
            let addrs: Vec<SocketAddr> = rx_addr
                .addrs
                .iter()
                .filter_map(|a| match a {
                    TransportAddr::Ip(s) => Some(*s),
                    _ => None,
                })
                .collect();

            let good_offer = build_offer_payload(
                "off1".into(),
                "Device A",
                OfferEngine::Sendme,
                false,
                "blobabcdefghijk".into(),
                "hello.txt",
                42,
                1,
                Some("a".repeat(64)),
                None,
                false,
                false,
                unix_now_millis(),
            );

            // 1. Unpaired offer rejected in PairedOnly mode.
            let unpaired_res = send_unpaired_offer_lan(rx_addr.id, &addrs, &good_offer).await;
            assert!(unpaired_res.is_err() || !unpaired_res.unwrap().accepted);

            // 2. Wrong-PSK paired offer rejected before parsing.
            let wrong_res =
                send_paired_offer_lan(&[0x99u8; 32], rx_addr.id, &addrs, &good_offer).await;
            assert!(wrong_res.is_err() || !wrong_res.unwrap().accepted);

            // 3. Valid paired offer accepted (auto_accept = true on B).
            let ok_ack = send_paired_offer_lan(&psk, rx_addr.id, &addrs, &good_offer)
                .await
                .expect("valid paired offer should succeed");
            assert!(ok_ack.accepted);
            assert_eq!(ok_ack.reason, "auto_accepted");

            let events = rx_mgr.drain_events();
            assert!(events.iter().any(|ev| matches!(
                ev,
                PairingEvent::IncomingOffer { paired: true, auto_accept: true, summary, .. } if summary == "hello.txt"
            )));

            // 4. Replayed offer rejected.
            let replay = send_paired_offer_lan(&psk, rx_addr.id, &addrs, &good_offer).await;
            assert!(replay.is_err());

            // 5. Revoke peer immediately blocks subsequent offers.
            rx_mgr.revoke_peer("peer-a-on-b");
            let after_revoke = build_offer_payload(
                "off2".into(),
                "Device A",
                OfferEngine::Sendme,
                false,
                "blobabcdefghijk".into(),
                "hello.txt",
                42,
                1,
                Some("a".repeat(64)),
                Some("off1".into()),
                false,
                false,
                unix_now_millis() + 10,
            );
            let revoked_res = send_paired_offer_lan(&psk, rx_addr.id, &addrs, &after_revoke).await;
            assert!(revoked_res.is_err() || !revoked_res.unwrap().accepted);

            // 6. Oversized (> 64 KB) frame rejected safely without crashing listener.
            {
                let client = Endpoint::builder(presets::Minimal)
                    .secret_key(SecretKey::generate())
                    .address_lookup(MemoryLookup::from_endpoint_info([rx_addr.clone()]))
                    .bind()
                    .await
                    .unwrap();
                let conn = client.connect(rx_addr.id, OFFER_ALPN).await.unwrap();
                let (mut send, _recv) = conn.open_bi().await.unwrap();
                let huge_len = ((MAX_CONTROL_MSG_BYTES + 1024) as u32).to_be_bytes();
                let _ = send.write_all(&huge_len).await;
                let _ = send.finish();
                let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
                let _ = client.close().await;
            }

            // Server stays healthy after oversized frame.
            assert!(rx_mgr.lan_endpoint_addr().is_some());
        });

        rx_mgr.shutdown();
    }

    #[test]
    fn pairing_host_and_join_complete_with_matching_confirm_code() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let host = PairingManager::new(
            "Host PC".into(),
            DiscoveryMode::PairedOnly,
            false,
            Vec::new(),
        )
        .unwrap();
        let joiner = PairingManager::new(
            "Joiner Phone".into(),
            DiscoveryMode::PairedOnly,
            false,
            Vec::new(),
        )
        .unwrap();

        rt.block_on(async {
            let _sid = host.start_pairing_host().unwrap();
            let mut qr_opt = None;
            for _ in 0..40 {
                for ev in host.drain_events() {
                    if let PairingEvent::PairingHostCodeReady { qr_code, .. } = ev {
                        qr_opt = Some(qr_code);
                    }
                }
                if qr_opt.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let mut qr = qr_opt.expect("host should emit pairing QR");
            if let Some(port) = {
                let inner = host.inner.lock().unwrap();
                inner
                    .active_pair_host
                    .as_ref()
                    .and_then(|h| h.router.as_ref())
                    .and_then(|r| r.endpoint().bound_sockets().into_iter().next().map(|s| s.port()))
            } {
                let dec = decode_pairing_qr(&qr, unix_now_secs()).unwrap();
                let addrs = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
                qr = encode_pairing_qr(
                    &dec.pair_psk,
                    &dec.token,
                    dec.expires_at_secs,
                    &dec.host_name,
                    &dec.pairing_endpoint_id,
                    &addrs,
                    false,
                )
                .unwrap();
            }

            joiner.join_pairing(qr).unwrap();

            let mut host_confirm = None;
            let mut join_confirm = None;
            let mut host_sid = String::new();
            for _ in 0..60 {
                for ev in host.drain_events() {
                    if let PairingEvent::PairingIncomingConfirm {
                        session_id,
                        confirm_code,
                        ..
                    } = ev
                    {
                        host_sid = session_id;
                        host_confirm = Some(confirm_code);
                    }
                }
                for ev in joiner.drain_events() {
                    if let PairingEvent::PairingJoinConfirmCode { confirm_code, .. } = ev {
                        join_confirm = Some(confirm_code);
                    }
                }
                if host_confirm.is_some() && join_confirm.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(host_confirm.is_some(), "host should emit confirm code");
            assert_eq!(host_confirm, join_confirm, "6-digit confirmation codes must match");

            host.respond_pairing_confirm(&host_sid, true);

            let mut host_peer = None;
            let mut join_peer = None;
            for _ in 0..60 {
                for ev in host.drain_events() {
                    if let PairingEvent::PairingCompleted { peer } = ev {
                        host_peer = Some(peer);
                    }
                }
                for ev in joiner.drain_events() {
                    if let PairingEvent::PairingCompleted { peer } = ev {
                        join_peer = Some(peer);
                    }
                }
                if host_peer.is_some() && join_peer.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let hp = host_peer.expect("host should finish pairing");
            let jp = join_peer.expect("joiner should finish pairing");
            assert_eq!(*hp.pair_psk, *jp.pair_psk);
            assert_eq!(hp.role, PairRole::Initiator);
            assert_eq!(jp.role, PairRole::Responder);
        });

        host.shutdown();
        joiner.shutdown();
    }
}
