//! Ephemeral `iroh 1.6.0` control transport for Paired Devices.
//!
//! - LAN listener: single ephemeral `SecretKey::generate()` per session (`presets::Minimal`).
//! - WAN listeners: per-pair, daily UTC rotating `iroh` keys (`HKDF(pair_psk, role, day)`),
//!   capped at 10 peers via Pin + MRU, overlapping adjacent days only near UTC midnight.
//! - Pairing modal: one-time ephemeral endpoint destroyed immediately after finish/cancel/expiry.
//! - Offers: bounded (<= 64 KB), AEAD-encrypted under `HKDF(pair_psk, tls_exporter)` when paired.

use crate::pairing::identity::{
    derive_wan_secret_key, encode_lan_tag_txt_entries, generate_psk, generate_random_id_hex,
    hex_decode, hex_encode, match_lan_peer_by_tags, select_wan_listener_peers, unix_now_millis,
    unix_now_secs, wan_adjacent_bucket, wan_bucket, DiscoveryMode, PairRole, PairedPeer,
    PeerPolicy, MAX_WAN_LISTENER_SLOTS,
};
use crate::pairing::protocol::{
    build_offer_payload, compute_offer_peer_tag, decode_pairing_qr, encode_pairing_qr,
    export_offer_tls_secret, export_pair_tls_secret, open_paired_offer, pair_challenge_proof,
    pair_confirm_code, pair_decision_proof, pair_request_proof, read_bounded_frame,
    read_bounded_frame_with_timeout, sanitize_display_text, seal_paired_offer, sign_offer_ack,
    validate_offer_payload, verify_hex_mac, verify_offer_ack, write_bounded_frame,
    DecodedPairingQr, EVERYONE_ON_LAN_TTL_SECS, MAX_CONTROL_MSG_BYTES, MAX_NAME_BYTES,
    MAX_NAME_CHARS, OFFER_ALPN, PAIRING_TTL_SECS, PAIR_ALPN, PROTOCOL_VERSION,
};
use crate::pairing::protocol::{
    LocalLanInfo, LocalWifiInfo, OfferAck, OfferEngine, OfferPayload, PairingChallenge, PairingDecision,
    PairingRequest, ReplayGuard, UnpairedRateLimiter, WireControlEnvelope,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use base64::Engine;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{presets, Connection, ConnectionError};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const MAX_LAN_PEERS: usize = 128;
const LAN_PEER_TTL_SECS: u64 = 1_800;
const PAIR_CONFIRM_WAIT: Duration = Duration::from_secs(60);
const PAIR_JOIN_CONFIRM_WAIT: Duration = Duration::from_secs(65);
const CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);
const AUTO_ACCEPT_ACK_WAIT: Duration = Duration::from_secs(2);

type WakeCb = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone)]
pub struct LanAdvertisedInfo {
    pub mode: DiscoveryMode,
    pub endpoint_id_hex: String,
    pub port: u16,
    pub lan_ips: Vec<IpAddr>,
    pub tag_entries: Vec<(String, String)>,
    /// Populated ONLY when `mode == EveryoneOnLan`.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_wifi: Option<LocalWifiInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_lan: Option<LocalLanInfo>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_wifi: Option<LocalWifiInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_lan: Option<LocalLanInfo>,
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

impl ActivePairHost {
    fn teardown(&mut self, decline: bool) -> Option<Router> {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(());
        }
        if decline {
            if let Some(tx) = self.confirm_tx.take() {
                let _ = tx.send(false);
            }
        }
        self.router.take()
    }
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
    join_session: Option<(u64, oneshot::Sender<()>)>,
    next_join_id: u64,
    replay_guard: ReplayGuard,
    rate_limiter: UnpairedRateLimiter,
    events: Vec<PairingEvent>,
    wake_cb: Option<WakeCb>,
    mdns_wake_cb: Option<WakeCb>,
    reconcile_in_flight: bool,
    reconcile_dirty: bool,
    paused: bool,
    stopped: bool,
    pending_auto_acks: HashMap<String, oneshot::Sender<bool>>,
}

impl PairingInner {
    fn push_event(&mut self, ev: PairingEvent) -> Option<WakeCb> {
        if self.events.len() >= 128 {
            self.events.remove(0);
        }
        self.events.push(ev);
        self.wake_cb.clone()
    }

    fn effective_mode(&mut self, now_secs: u64) -> (DiscoveryMode, Option<WakeCb>) {
        let mut wake = None;
        if self.discovery_mode == DiscoveryMode::EveryoneOnLan
            && self.everyone_until_secs.is_none_or(|until| now_secs >= until)
        {
            self.discovery_mode = DiscoveryMode::PairedOnly;
            self.everyone_until_secs = None;
            wake = self.push_event(PairingEvent::DiscoveryAutoReverted);
            self.reconcile_dirty = true;
        }
        (self.discovery_mode, wake)
    }

    fn remove_lookup_if_unused(&self, eid: EndpointId) {
        if !self.lan_peers.values().any(|e| e.endpoint_id == eid) {
            self.lan_lookup.remove_endpoint_info(eid);
        }
    }

    fn prune_stale_lan_peers(&mut self, now_secs: u64) {
        let mut removed_eids = Vec::new();
        self.lan_peers.retain(|_, entry| {
            let keep = now_secs.saturating_sub(entry.last_seen_secs) <= LAN_PEER_TTL_SECS;
            if !keep {
                removed_eids.push(entry.endpoint_id);
            }
            keep
        });
        for eid in removed_eids {
            self.remove_lookup_if_unused(eid);
        }
    }
}

fn call_wake(wake: Option<WakeCb>) {
    if let Some(cb) = wake {
        cb();
    }
}

fn normalize_everyone_until(mode: DiscoveryMode, until: Option<u64>, now: u64) -> (DiscoveryMode, Option<u64>, bool) {
    if mode != DiscoveryMode::EveryoneOnLan {
        return (mode, None, false);
    }
    match until.filter(|&u| u > now) {
        Some(valid) => (DiscoveryMode::EveryoneOnLan, Some(valid.min(now.saturating_add(EVERYONE_ON_LAN_TTL_SECS))), false),
        None => (DiscoveryMode::PairedOnly, None, true),
    }
}

fn endpoint_addr(id: EndpointId, addrs: &[SocketAddr]) -> EndpointAddr {
    EndpointAddr {
        id,
        addrs: addrs.iter().copied().map(TransportAddr::Ip).collect(),
    }
}

async fn bind_ephemeral_endpoint(use_wan: bool, lookup: Option<MemoryLookup>) -> Result<Endpoint, iroh::endpoint::BindError> {
    if use_wan {
        let b = Endpoint::builder(presets::N0).secret_key(SecretKey::generate());
        match lookup {
            Some(l) => b.address_lookup(l).bind().await,
            None => b.bind().await,
        }
    } else {
        let b = Endpoint::builder(presets::Minimal).secret_key(SecretKey::generate());
        match lookup {
            Some(l) => b.address_lookup(l).bind().await,
            None => b.bind().await,
        }
    }
}

fn spawn_shutdown_routers(runtime: &tokio::runtime::Runtime, routers: Vec<Router>, per_router: Duration) {
    if routers.is_empty() {
        return;
    }
    runtime.spawn(async move {
        let mut tasks = Vec::with_capacity(routers.len());
        for r in routers {
            tasks.push(tokio::spawn(async move {
                let _ = tokio::time::timeout(per_router, r.shutdown()).await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
    });
}

fn make_offer_result(
    req_id: String,
    target_label: String,
    ok: bool,
    ack_status: String,
    used_wan: bool,
    error: Option<String>,
) -> PairingEvent {
    PairingEvent::OfferSendResult {
        req_id,
        target_label,
        ok,
        ack_status,
        used_wan,
        error,
    }
}

fn make_incoming_offer(
    offer: OfferPayload,
    peer_id: Option<String>,
    peer_name: String,
    paired: bool,
    auto_accept: bool,
) -> PairingEvent {
    PairingEvent::IncomingOffer {
        offer_id: offer.offer_id,
        peer_id,
        peer_name,
        paired,
        auto_accept,
        engine: offer.engine,
        is_text: offer.is_text,
        secret_value: offer.secret_value,
        summary: offer.summary,
        total_bytes: offer.total_bytes,
        item_count: offer.item_count,
        content_hash: offer.content_hash,
        replaces_offer_id: if paired { offer.replaces_offer_id } else { None },
        peer_vpn: offer.peer_vpn,
        uses_custom_relay: offer.uses_custom_relay,
        local_wifi: offer.local_wifi,
        local_lan: offer.local_lan,
    }
}

fn draft_to_offer(draft: OfferDraft, sender_name: &str, counter: u64) -> Result<OfferPayload, String> {
    let mut offer = build_offer_payload(
        draft.offer_id,
        sender_name,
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
    offer.local_wifi = draft.local_wifi;
    offer.local_lan = draft.local_lan;
    validate_offer_payload(&mut offer)?;
    Ok(offer)
}

pub struct PairingManager {
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    inner: Mutex<PairingInner>,
    maint_started: Mutex<bool>,
}

impl Drop for PairingManager {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                std::thread::spawn(move || drop(rt));
            }
        }
    }
}

impl PairingManager {
    #[inline]
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.runtime.as_deref().expect("pairing runtime alive until drop")
    }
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
        everyone_until_secs: Option<u64>,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("databeam-pairing")
            .build()
            .map_err(|e| format!("Failed to start pairing runtime: {e}"))?;
        Ok(Self::with_runtime(
            Arc::new(runtime),
            device_name,
            discovery_mode,
            everyone_until_secs,
            wan_enabled,
            peers,
        ))
    }

    pub fn with_runtime(
        runtime: Arc<tokio::runtime::Runtime>,
        device_name: String,
        discovery_mode: DiscoveryMode,
        everyone_until_secs: Option<u64>,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) -> Arc<Self> {
        let mut replay_guard = ReplayGuard::default();
        for p in &peers {
            replay_guard.seed_peer_counter(&p.id, p.last_rx_counter);
        }
        let (mode, until, reverted) = normalize_everyone_until(discovery_mode, everyone_until_secs, unix_now_secs());
        let mut events = Vec::new();
        if reverted {
            events.push(PairingEvent::DiscoveryAutoReverted);
        }
        let mgr = Arc::new(Self {
            runtime: Some(runtime),
            inner: Mutex::new(PairingInner {
                device_name: sanitize_display_text(&device_name, MAX_NAME_CHARS),
                discovery_mode: mode,
                everyone_until_secs: until,
                wan_enabled,
                peers,
                lan_peers: HashMap::new(),
                lan_lookup: MemoryLookup::new(),
                lan_router: None,
                lan_endpoint_id: None,
                lan_port: 0,
                wan_listeners: Vec::new(),
                active_pair_host: None,
                join_session: None,
                next_join_id: 1,
                replay_guard,
                rate_limiter: UnpairedRateLimiter::default(),
                events,
                wake_cb: None,
                mdns_wake_cb: None,
                reconcile_in_flight: false,
                reconcile_dirty: false,
                paused: false,
                stopped: false,
                pending_auto_acks: HashMap::new(),
            }),
            maint_started: Mutex::new(false),
        });
        mgr.ensure_maintenance_loop();
        mgr.trigger_reconcile();
        mgr
    }

    pub fn set_wake_callback(&self, cb: WakeCb) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).wake_cb = Some(cb);
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn set_mdns_wake_callback(&self, cb: WakeCb) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).mdns_wake_cb = Some(cb);
    }

    /// Confirms whether the UI actually auto-accepted an incoming offer so the sender ACK is truthful.
    pub fn resolve_auto_accept(&self, offer_id: &str, accepted: bool) {
        let tx = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_auto_acks
            .remove(offer_id);
        if let Some(tx) = tx {
            let _ = tx.send(accepted);
        }
    }

    /// Pauses/resumes idle LAN + WAN `iroh` listeners without cancelling an active QR pairing session.
    pub fn set_listeners_paused(self: &Arc<Self>, paused: bool) {
        let drop_routers = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.paused == paused {
                return;
            }
            inner.paused = paused;
            if paused {
                inner.lan_peers.clear();
                let mut all: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
                if let Some(r) = inner.lan_router.take() {
                    all.push(r);
                }
                inner.lan_endpoint_id = None;
                inner.lan_port = 0;
                all
            } else {
                Vec::new()
            }
        };
        if paused {
            spawn_shutdown_routers(self.rt(), drop_routers, CLOSE_DRAIN_TIMEOUT);
        } else {
            self.trigger_reconcile();
        }
    }

    fn emit(&self, ev: PairingEvent) {
        let wake = self.inner.lock().unwrap_or_else(|e| e.into_inner()).push_event(ev);
        call_wake(wake);
    }

    pub fn drain_events(&self) -> Vec<PairingEvent> {
        let (events, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (_, wake) = inner.effective_mode(unix_now_secs());
            (std::mem::take(&mut inner.events), wake)
        };
        call_wake(wake);
        events
    }

    pub fn configure(
        self: &Arc<Self>,
        device_name: String,
        discovery_mode: DiscoveryMode,
        everyone_until_secs: Option<u64>,
        wan_enabled: bool,
        peers: Vec<PairedPeer>,
    ) {
        let now = unix_now_secs();
        let (mode, until, reverted) = normalize_everyone_until(discovery_mode, everyone_until_secs, now);
        let (to_shutdown, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let new_ids: HashSet<String> = peers.iter().map(|p| p.id.clone()).collect();
            let removed_ids: Vec<String> = inner
                .peers
                .iter()
                .filter(|old| !new_ids.contains(&old.id))
                .map(|old| old.id.clone())
                .collect();
            for id in &removed_ids {
                inner.replay_guard.revoke_peer(id);
            }
            for p in &peers {
                inner.replay_guard.seed_peer_counter(&p.id, p.last_rx_counter);
            }
            inner.device_name = sanitize_display_text(&device_name, MAX_NAME_CHARS);
            inner.discovery_mode = mode;
            inner.everyone_until_secs = until;
            inner.wan_enabled = wan_enabled;
            inner.peers = peers;
            let mut wake = None;
            if reverted {
                wake = inner.push_event(PairingEvent::DiscoveryAutoReverted).or(wake);
            }
            let drop_routers = if mode == DiscoveryMode::Off {
                inner.lan_peers.clear();
                let mut all: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
                if let Some(r) = inner.lan_router.take() {
                    all.push(r);
                }
                inner.lan_endpoint_id = None;
                inner.lan_port = 0;
                all
            } else {
                let mut drop = Vec::new();
                let mut keep = Vec::new();
                for w in inner.wan_listeners.drain(..) {
                    if removed_ids.contains(&w.peer_id) || !wan_enabled {
                        drop.push(w.router);
                    } else {
                        keep.push(w);
                    }
                }
                inner.wan_listeners = keep;
                drop
            };
            for id in removed_ids {
                wake = inner.push_event(PairingEvent::PeerRevoked { peer_id: id }).or(wake);
            }
            (drop_routers, wake)
        };
        call_wake(wake);
        spawn_shutdown_routers(self.rt(), to_shutdown, CLOSE_DRAIN_TIMEOUT);
        self.trigger_reconcile();
    }

    pub fn revoke_peer(self: &Arc<Self>, peer_id: &str) {
        let (drop_routers, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.peers.retain(|p| p.id != peer_id);
            inner.replay_guard.revoke_peer(peer_id);
            let mut drop = Vec::new();
            let mut keep = Vec::new();
            for w in inner.wan_listeners.drain(..) {
                if w.peer_id == peer_id {
                    drop.push(w.router);
                } else {
                    keep.push(w);
                }
            }
            inner.wan_listeners = keep;
            let wake = inner.push_event(PairingEvent::PeerRevoked {
                peer_id: peer_id.to_string(),
            });
            (drop, wake)
        };
        call_wake(wake);
        spawn_shutdown_routers(self.rt(), drop_routers, CLOSE_DRAIN_TIMEOUT);
        self.trigger_reconcile();
    }

    pub fn reset_all_pairings(self: &Arc<Self>) {
        let (drop_routers, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prev_ids: Vec<String> = inner.peers.iter().map(|p| p.id.clone()).collect();
            inner.peers.clear();
            inner.replay_guard.clear_all();
            let mut drop: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
            if let Some(mut host) = inner.active_pair_host.take() {
                if let Some(r) = host.teardown(true) {
                    drop.push(r);
                }
            }
            let mut wake = None;
            for id in prev_ids {
                wake = inner.push_event(PairingEvent::PeerRevoked { peer_id: id }).or(wake);
            }
            (drop, wake)
        };
        call_wake(wake);
        spawn_shutdown_routers(self.rt(), drop_routers, CLOSE_DRAIN_TIMEOUT);
        self.trigger_reconcile();
    }

    pub fn discovery_mode(&self) -> DiscoveryMode {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.discovery_mode
    }

    pub fn snapshot(&self) -> PairingSnapshot {
        let (snap, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = unix_now_secs();
            let (mode, wake) = inner.effective_mode(now);
            inner.prune_stale_lan_peers(now);
            let everyone_remaining_secs = (mode == DiscoveryMode::EveryoneOnLan)
                .then(|| inner.everyone_until_secs.map(|u| u.saturating_sub(now)).unwrap_or(0))
                .unwrap_or(0);
            let active_wan_peer_ids: Vec<String> = inner
                .wan_listeners
                .iter()
                .map(|w| w.peer_id.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mut paired_lan_by_id: HashMap<String, DiscoveredLanPeer> = HashMap::new();
            let mut unpaired_lan_by_eid: HashMap<String, DiscoveredLanPeer> = HashMap::new();
            for (key, entry) in &inner.lan_peers {
                let matched = match_lan_peer_by_tags(&inner.peers, &entry.tags, now);
                if let Some(peer) = matched {
                    let candidate = DiscoveredLanPeer {
                        key: key.clone(),
                        paired_peer_id: Some(peer.id.clone()),
                        display_name: peer.display_name().to_owned(),
                        endpoint_id_hex: hex_encode(entry.endpoint_id.as_bytes()),
                        addrs: entry.addrs.iter().map(|a| a.to_string()).collect(),
                        unpaired_accepting: false,
                        last_seen_secs: entry.last_seen_secs,
                    };
                    let replace = paired_lan_by_id
                        .get(&peer.id)
                        .is_none_or(|prev| {
                            (candidate.last_seen_secs, candidate.key.as_str())
                                >= (prev.last_seen_secs, prev.key.as_str())
                        });
                    if replace {
                        paired_lan_by_id.insert(peer.id.clone(), candidate);
                    }
                } else if mode == DiscoveryMode::EveryoneOnLan && entry.unpaired_accepting {
                    let eid_hex = hex_encode(entry.endpoint_id.as_bytes());
                    let candidate = DiscoveredLanPeer {
                        key: key.clone(),
                        paired_peer_id: None,
                        display_name: entry.unpaired_name.clone().unwrap_or_else(|| "Nearby device".into()),
                        endpoint_id_hex: eid_hex.clone(),
                        addrs: entry.addrs.iter().map(|a| a.to_string()).collect(),
                        unpaired_accepting: true,
                        last_seen_secs: entry.last_seen_secs,
                    };
                    let replace = unpaired_lan_by_eid
                        .get(&eid_hex)
                        .is_none_or(|prev| {
                            (candidate.last_seen_secs, candidate.key.as_str())
                                >= (prev.last_seen_secs, prev.key.as_str())
                        });
                    if replace {
                        unpaired_lan_by_eid.insert(eid_hex, candidate);
                    }
                }
            }
            let mut lan_peers: Vec<DiscoveredLanPeer> = paired_lan_by_id
                .into_values()
                .chain(unpaired_lan_by_eid.into_values())
                .collect();
            lan_peers.sort_by(|a, b| {
                b.paired_peer_id
                    .is_some()
                    .cmp(&a.paired_peer_id.is_some())
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
            });
            (
                PairingSnapshot {
                    discovery_mode: mode,
                    everyone_remaining_secs,
                    wan_enabled: inner.wan_enabled,
                    lan_ready: inner.lan_endpoint_id.is_some() && inner.lan_port > 0,
                    lan_port: inner.lan_port,
                    active_wan_peer_ids,
                    active_wan_endpoint_count: inner.wan_listeners.len(),
                    lan_peers,
                },
                wake,
            )
        };
        call_wake(wake);
        snap
    }

    pub fn lan_advertised_info(&self, now_secs: u64) -> Option<LanAdvertisedInfo> {
        let (ad, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (mode, wake) = inner.effective_mode(now_secs);
            if mode == DiscoveryMode::Off || inner.paused {
                (None, wake)
            } else {
                let info = inner.lan_endpoint_id.filter(|_| inner.lan_port > 0).map(|eid| LanAdvertisedInfo {
                    mode,
                    endpoint_id_hex: hex_encode(eid.as_bytes()),
                    port: inner.lan_port,
                    lan_ips: local_lan_ips(),
                    tag_entries: encode_lan_tag_txt_entries(&inner.peers, now_secs),
                    display_name: (mode == DiscoveryMode::EveryoneOnLan).then(|| inner.device_name.clone()),
                });
                (info, wake)
            }
        };
        call_wake(wake);
        ad
    }

    pub fn update_lan_peer_from_txt(
        &self,
        key: &str,
        ips: &[IpAddr],
        port: u16,
        txt: &HashMap<String, String>,
    ) {
        if port == 0 || ips.is_empty() || txt.get("v").map(String::as_str) != Some("1") {
            return;
        }
        let Some(eid_arr) = txt
            .get("e")
            .and_then(|h| hex_decode(h))
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        else {
            return;
        };
        let Ok(endpoint_id) = EndpointId::from_bytes(&eid_arr) else {
            return;
        };
        let mut tags = Vec::new();
        for k in ["t0", "t1", "t2", "t"] {
            if let Some(val) = txt.get(k) {
                for part in val.split(',').map(str::trim) {
                    if part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit()) {
                        tags.push(part.to_ascii_lowercase());
                    }
                }
            }
        }
        let unpaired_accepting = txt.get("m").map(String::as_str) == Some("e");
        let unpaired_name = unpaired_accepting
            .then(|| txt.get("n"))
            .flatten()
            .map(|n| sanitize_display_text(n, MAX_NAME_CHARS))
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
        let wake = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.discovery_mode == DiscoveryMode::Off || inner.lan_endpoint_id == Some(endpoint_id) {
                return;
            }
            let now = unix_now_secs();
            if !inner.lan_peers.contains_key(key) && inner.lan_peers.len() >= MAX_LAN_PEERS {
                inner.prune_stale_lan_peers(now);
                if inner.lan_peers.len() >= MAX_LAN_PEERS {
                    let evict_key = inner
                        .lan_peers
                        .iter()
                        .filter(|(_, e)| match_lan_peer_by_tags(&inner.peers, &e.tags, now).is_none())
                        .min_by_key(|(_, e)| e.last_seen_secs)
                        .or_else(|| {
                            inner
                                .lan_peers
                                .iter()
                                .min_by_key(|(_, e)| e.last_seen_secs)
                        })
                        .map(|(k, _)| k.clone());
                    if let Some(oldest_key) = evict_key {
                        if let Some(evicted) = inner.lan_peers.remove(&oldest_key) {
                            inner.remove_lookup_if_unused(evicted.endpoint_id);
                        }
                    }
                }
            }
            let old_eid = inner.lan_peers.insert(
                key.to_string(),
                LanPeerEntry {
                    endpoint_id,
                    addrs: addrs.clone(),
                    tags,
                    unpaired_name,
                    unpaired_accepting,
                    last_seen_secs: now,
                },
            ).map(|e| e.endpoint_id);
            if let Some(prev) = old_eid.filter(|&p| p != endpoint_id) {
                inner.remove_lookup_if_unused(prev);
            }
            inner.lan_lookup.set_endpoint_info(endpoint_addr(endpoint_id, &addrs));
            inner.wake_cb.clone()
        };
        call_wake(wake);
    }

    pub fn remove_lan_peer(&self, key: &str) {
        let wake = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(removed) = inner.lan_peers.remove(key) {
                inner.remove_lookup_if_unused(removed.endpoint_id);
                inner.wake_cb.clone()
            } else {
                None
            }
        };
        call_wake(wake);
    }

    pub fn clear_lan_peers(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let old: Vec<_> = inner.lan_peers.drain().collect();
        for (_, entry) in old {
            inner.lan_lookup.remove_endpoint_info(entry.endpoint_id);
        }
    }

    pub fn shutdown(&self) {
        let routers = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.stopped = true;
            for (_, tx) in inner.pending_auto_acks.drain() {
                let _ = tx.send(false);
            }
            let mut all: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
            if let Some(r) = inner.lan_router.take() {
                all.push(r);
            }
            if let Some(mut h) = inner.active_pair_host.take() {
                if let Some(r) = h.teardown(true) {
                    all.push(r);
                }
            }
            if let Some((_, tx)) = inner.join_session.take() {
                let _ = tx.send(());
            }
            all
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        self.rt().spawn(async move {
            for r in routers {
                let _ = tokio::time::timeout(Duration::from_secs(2), r.shutdown()).await;
            }
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(CLOSE_DRAIN_TIMEOUT);
    }

    fn ensure_maintenance_loop(self: &Arc<Self>) {
        let mut started = self.maint_started.lock().unwrap_or_else(|e| e.into_inner());
        if *started {
            return;
        }
        *started = true;
        let weak = Arc::downgrade(self);
        self.rt().spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            tick.tick().await;
            loop {
                tick.tick().await;
                let Some(mgr) = weak.upgrade() else {
                    break;
                };
                let (should_reconcile, wake) = {
                    let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if inner.stopped {
                        break;
                    }
                    let now = unix_now_secs();
                    let (mode, wake) = inner.effective_mode(now);
                    inner.prune_stale_lan_peers(now);
                    let active = !inner.paused
                        && (mode != DiscoveryMode::Off
                            || inner.lan_router.is_some()
                            || !inner.wan_listeners.is_empty());
                    (active, wake)
                };
                call_wake(wake);
                if should_reconcile {
                    mgr.trigger_reconcile();
                }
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
            self.rt().spawn(async move {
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
        let (mode, paused, wan_enabled, need_lan, lan_lookup, desired_wan, to_drop, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let (mode, wake) = inner.effective_mode(now);
            if mode == DiscoveryMode::Off || inner.paused {
                let mut drop: Vec<Router> = inner.wan_listeners.drain(..).map(|w| w.router).collect();
                if let Some(r) = inner.lan_router.take() {
                    drop.push(r);
                }
                inner.lan_endpoint_id = None;
                inner.lan_port = 0;
                (mode, inner.paused, false, false, inner.lan_lookup.clone(), Vec::new(), drop, wake)
            } else {
                let need_lan = inner.lan_router.is_none();
                let mut desired = Vec::new();
                if inner.wan_enabled {
                    let cur = wan_bucket(now);
                    let adj = wan_adjacent_bucket(now);
                    for peer in select_wan_listener_peers(&inner.peers, MAX_WAN_LISTENER_SLOTS) {
                        desired.push((peer.clone(), cur));
                        if let Some(a) = adj {
                            desired.push((peer, a));
                        }
                    }
                }
                let desired_keys: HashSet<(String, u64)> =
                    desired.iter().map(|(p, b)| (p.id.clone(), *b)).collect();
                let mut keep = Vec::new();
                let mut drop = Vec::new();
                for w in inner.wan_listeners.drain(..) {
                    if desired_keys.contains(&(w.peer_id.clone(), w.bucket)) {
                        keep.push(w);
                    } else {
                        drop.push(w.router);
                    }
                }
                let existing: HashSet<(String, u64)> =
                    keep.iter().map(|w| (w.peer_id.clone(), w.bucket)).collect();
                inner.wan_listeners = keep;
                let missing = desired
                    .into_iter()
                    .filter(|(p, b)| !existing.contains(&(p.id.clone(), *b)))
                    .collect();
                (mode, false, inner.wan_enabled, need_lan, inner.lan_lookup.clone(), missing, drop, wake)
            }
        };
        call_wake(wake);
        spawn_shutdown_routers(self.rt(), to_drop, CLOSE_DRAIN_TIMEOUT);
        if mode == DiscoveryMode::Off || paused {
            return;
        }

        if need_lan {
            let handler = OfferProtocolHandler { manager: Arc::clone(self), scoped_peer_id: None };
            match bind_ephemeral_endpoint(false, Some(lan_lookup)).await {
                Ok(ep) => {
                    let eid = ep.id();
                    let port = ep.bound_sockets().into_iter().next().map(|s| s.port()).unwrap_or(0);
                    let router = Router::builder(ep).accept(OFFER_ALPN, handler).spawn();
                    let (stale, mdns_wake) = {
                        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if inner.stopped || inner.paused || inner.discovery_mode == DiscoveryMode::Off || inner.lan_router.is_some() {
                            (Some(router), None)
                        } else {
                            inner.lan_endpoint_id = Some(eid);
                            inner.lan_port = port;
                            inner.lan_router = Some(router);
                            (None, inner.mdns_wake_cb.clone())
                        }
                    };
                    if let Some(r) = stale {
                        let _ = r.shutdown().await;
                    }
                    call_wake(mdns_wake);
                }
                Err(err) => self.emit(PairingEvent::Error {
                    message: format!("Could not start LAN pairing listener: {err}"),
                }),
            }
        }

        if !wan_enabled || desired_wan.is_empty() {
            return;
        }
        let mut joins = Vec::with_capacity(desired_wan.len());
        for (peer, bucket) in desired_wan {
            let mgr = Arc::clone(self);
            joins.push(tokio::spawn(async move {
                let wanted = {
                    let inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                    !inner.stopped
                        && !inner.paused
                        && inner.discovery_mode != DiscoveryMode::Off
                        && inner.wan_enabled
                        && inner.peers.iter().any(|p| p.id == peer.id)
                        && !inner.wan_listeners.iter().any(|w| w.peer_id == peer.id && w.bucket == bucket)
                };
                if !wanted {
                    return;
                }
                let seed = derive_wan_secret_key(&peer.pair_psk, peer.role, bucket);
                let handler = OfferProtocolHandler {
                    manager: Arc::clone(&mgr),
                    scoped_peer_id: Some(peer.id.clone()),
                };
                match Endpoint::builder(presets::N0)
                    .secret_key(SecretKey::from_bytes(&*seed))
                    .bind()
                    .await
                {
                    Ok(ep) => {
                        let router = Router::builder(ep).accept(OFFER_ALPN, handler).spawn();
                        let stale = {
                            let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                            let valid = !inner.stopped
                                && !inner.paused
                                && inner.discovery_mode != DiscoveryMode::Off
                                && inner.wan_enabled
                                && inner.peers.iter().any(|p| p.id == peer.id)
                                && !inner.wan_listeners.iter().any(|w| w.peer_id == peer.id && w.bucket == bucket);
                            if valid {
                                inner.wan_listeners.push(WanListenerHandle { peer_id: peer.id, bucket, router });
                                None
                            } else {
                                Some(router)
                            }
                        };
                        if let Some(r) = stale {
                            let _ = r.shutdown().await;
                        }
                    }
                    Err(err) => mgr.emit(PairingEvent::Error {
                        message: format!("Could not start WAN rendezvous listener: {err}"),
                    }),
                }
            }));
        }
        for j in joins {
            let _ = j.await;
        }
    }

    // ── Pairing Host (QR generator) ─────────────────────────────────

    pub fn start_pairing_host(self: &Arc<Self>) -> Result<String, String> {
        let session_id = generate_random_id_hex();
        let psk = generate_psk();
        let token: [u8; 16] = rand::random();
        let expires_at_secs = unix_now_secs().saturating_add(PAIRING_TTL_SECS);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let (device_name, allow_wan, old_router) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let old_router = inner.active_pair_host.take().and_then(|mut h| h.teardown(true));
            let name = inner.device_name.clone();
            let wan = inner.wan_enabled;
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
            (name, wan, old_router)
        };
        if let Some(r) = old_router {
            spawn_shutdown_routers(self.rt(), vec![r], Duration::from_secs(2));
        }

        let mgr = Arc::clone(self);
        let sid = session_id.clone();
        self.rt().spawn(async move {
            let ep = match bind_ephemeral_endpoint(allow_wan, None).await {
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
            let qr_code = match encode_pairing_qr(
                &psk,
                &token,
                expires_at_secs,
                &device_name,
                ep.id().as_bytes(),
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
            let router = Router::builder(ep)
                .accept(PAIR_ALPN, PairHostProtocolHandler { manager: Arc::clone(&mgr), session_id: sid.clone() })
                .spawn();
            let (stale, wake) = {
                let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(host) = inner.active_pair_host.as_mut().filter(|h| h.session_id == sid) {
                    host.router = Some(router);
                    let w = inner.push_event(PairingEvent::PairingHostCodeReady {
                        session_id: sid.clone(),
                        qr_code,
                        expires_at_secs,
                    });
                    (None, w)
                } else {
                    (Some(router), None)
                }
            };
            call_wake(wake);
            if let Some(r) = stale {
                let _ = r.shutdown().await;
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
        let tx = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_pair_host
            .as_mut()
            .filter(|h| h.session_id == session_id)
            .and_then(|h| h.confirm_tx.take());
        if let Some(tx) = tx {
            let _ = tx.send(approved);
        }
    }

    pub fn cancel_pairing(self: &Arc<Self>) {
        let (old_router, join_cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.active_pair_host.take().and_then(|mut h| h.teardown(true)),
                inner.join_session.take().map(|(_, tx)| tx),
            )
        };
        if let Some(tx) = join_cancel {
            let _ = tx.send(());
        }
        if let Some(r) = old_router {
            spawn_shutdown_routers(self.rt(), vec![r], Duration::from_secs(2));
        }
    }

    fn finish_host_session(&self, session_id: &str, cancel_reason: Option<String>) {
        let (router, wake) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.active_pair_host.as_ref().is_some_and(|h| h.session_id == session_id) {
                let mut h = inner.active_pair_host.take().unwrap();
                let r = h.teardown(false);
                let wake = cancel_reason.and_then(|reason| {
                    inner.push_event(PairingEvent::PairingCancelled { reason })
                });
                (r, wake)
            } else {
                (None, None)
            }
        };
        call_wake(wake);
        if let Some(r) = router {
            spawn_shutdown_routers(self.rt(), vec![r], Duration::from_secs(2));
        }
    }

    // ── Pairing Joiner (QR scanner / paste) ─────────────────────────

    pub fn join_pairing(self: &Arc<Self>, qr_raw: String) -> Result<(), String> {
        let decoded = decode_pairing_qr(&qr_raw, unix_now_secs())?;
        let (cancel_tx, mut cancel_rx) = oneshot::channel();
        let (my_id, my_name, wan_enabled, prev_cancel) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let id = inner.next_join_id;
            inner.next_join_id = inner.next_join_id.wrapping_add(1);
            let prev = inner.join_session.replace((id, cancel_tx)).map(|(_, tx)| tx);
            (id, inner.device_name.clone(), inner.wan_enabled, prev)
        };
        if let Some(tx) = prev_cancel {
            let _ = tx.send(());
        }
        let mgr = Arc::clone(self);
        self.rt().spawn(async move {
            let res = run_pairing_join(&decoded, &my_name, wan_enabled, &mgr, &mut cancel_rx).await;
            let wake = {
                let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.join_session.as_ref().is_some_and(|(id, _)| *id == my_id) {
                    inner.join_session = None;
                }
                match res {
                    Ok(peer) => inner.push_event(PairingEvent::PairingCompleted { peer }),
                    Err(reason) => inner.push_event(PairingEvent::PairingCancelled { reason }),
                }
            };
            call_wake(wake);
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
        let (peer, counter, sender_name, wan_enabled, lan_target, lan_ep, wake) = {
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
            let lan_target = inner
                .lan_peers
                .values()
                .filter_map(|entry| {
                    if now_secs.saturating_sub(entry.last_seen_secs) > LAN_PEER_TTL_SECS {
                        return None;
                    }
                    match_lan_peer_by_tags(std::slice::from_ref(&peer), &entry.tags, now_secs)?;
                    Some((entry.last_seen_secs, entry.endpoint_id, entry.addrs.clone()))
                })
                .max_by_key(|(seen, _, _)| *seen)
                .map(|(_, eid, addrs)| (eid, addrs));
            let lan_ep = inner.lan_router.as_ref().map(|r| r.endpoint().clone());
            let wake = inner.push_event(PairingEvent::PeerTxCounterUpdated {
                peer_id: peer.id.clone(),
                last_tx_counter: counter,
            });
            (peer, counter, sender_name, wan_enabled, lan_target, lan_ep, wake)
        };
        call_wake(wake);

        let mgr = Arc::clone(self);
        let rid = req_id.clone();
        self.rt().spawn(async move {
            let offer = match draft_to_offer(draft, &sender_name, counter) {
                Ok(o) => o,
                Err(err) => {
                    mgr.emit(make_offer_result(rid, peer.display_name().to_owned(), false, String::new(), false, Some(err)));
                    return;
                }
            };
            let mut last_err = None;
            if let Some((eid, addrs)) = lan_target {
                let mut lan_offer = offer.clone();
                if lan_offer.local_lan.is_some() {
                    if let Some(ip) = preferred_local_lan_ip_for_peer(&addrs) {
                        lan_offer.local_lan = Some(LocalLanInfo { host_ip: ip.to_string() });
                    }
                }
                match send_paired_offer_lan(lan_ep.as_ref(), &peer.pair_psk, eid, &addrs, &lan_offer).await {
                    Ok(ack) => {
                        mgr.emit(make_offer_result(
                            rid,
                            peer.display_name().to_owned(),
                            ack.accepted,
                            ack.reason.clone(),
                            false,
                            (!ack.accepted).then(|| rejected_offer_message(&ack.reason)),
                        ));
                        return;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if wan_enabled {
                let mut wan_offer = offer.clone();
                wan_offer.local_lan = None;
                match send_paired_offer_wan(&peer, &wan_offer).await {
                    Ok(ack) => {
                        let wake = if ack.accepted {
                            let now_secs = unix_now_secs();
                            let mut inner = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(p) = inner.peers.iter_mut().find(|p| p.id == peer.id) {
                                p.last_wan_used_secs = now_secs;
                            }
                            let w = inner.push_event(PairingEvent::WanPeerPromoted {
                                peer_id: peer.id.clone(),
                                last_wan_used_secs: now_secs,
                            });
                            inner
                                .push_event(make_offer_result(rid, peer.display_name().to_owned(), true, ack.reason, true, None))
                                .or(w)
                        } else {
                            mgr.inner
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push_event(make_offer_result(
                                    rid,
                                    peer.display_name().to_owned(),
                                    false,
                                    ack.reason.clone(),
                                    true,
                                    Some(rejected_offer_message(&ack.reason)),
                                ))
                        };
                        call_wake(wake);
                        if ack.accepted {
                            mgr.trigger_reconcile();
                        }
                        return;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            let fallback = if wan_enabled {
                "Device appears offline. Share the code or QR instead."
            } else {
                "Device not found on LAN (WAN discovery is off)."
            };
            mgr.emit(make_offer_result(
                rid,
                peer.display_name().to_owned(),
                false,
                String::new(),
                wan_enabled,
                Some(last_err.unwrap_or_else(|| fallback.into())),
            ));
        });
        Ok(req_id)
    }

    pub fn send_offer_to_lan_peer(
        self: &Arc<Self>,
        lan_key: String,
        draft: OfferDraft,
    ) -> Result<String, String> {
        let req_id = generate_random_id_hex();
        let (target_name, eid, addrs, sender_name, lan_ep) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = unix_now_secs();
            let (mode, wake) = inner.effective_mode(now);
            if wake.is_some() {
                drop(inner);
                call_wake(wake);
                inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            }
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
                inner.lan_router.as_ref().map(|r| r.endpoint().clone()),
            )
        };
        let mgr = Arc::clone(self);
        let rid = req_id.clone();
        self.rt().spawn(async move {
            let mut offer = match draft_to_offer(draft, &sender_name, 0) {
                Ok(o) => o,
                Err(err) => {
                    mgr.emit(make_offer_result(rid, target_name, false, String::new(), false, Some(err)));
                    return;
                }
            };
            if offer.local_lan.is_some() {
                if let Some(ip) = preferred_local_lan_ip_for_peer(&addrs) {
                    offer.local_lan = Some(LocalLanInfo { host_ip: ip.to_string() });
                }
            }
            match send_unpaired_offer_lan(lan_ep.as_ref(), eid, &addrs, &offer).await {
                Ok(ack) => mgr.emit(make_offer_result(
                    rid,
                    target_name,
                    ack.accepted,
                    ack.reason,
                    false,
                    (!ack.accepted).then(|| "Device rejected the offer.".into()),
                )),
                Err(err) => mgr.emit(make_offer_result(rid, target_name, false, String::new(), false, Some(err))),
            }
        });
        Ok(req_id)
    }

    #[cfg(test)]
    pub fn lan_endpoint_addr(&self) -> Option<EndpointAddr> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let eid = inner.lan_endpoint_id?;
        let addrs = inner
            .lan_router
            .as_ref()
            .map(|r| {
                r.endpoint()
                    .bound_sockets()
                    .into_iter()
                    .map(|s| {
                        let ip = if s.ip().is_unspecified() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { s.ip() };
                        TransportAddr::Ip(SocketAddr::new(ip, s.port()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(EndpointAddr { id: eid, addrs })
    }
}

#[derive(Debug, Clone)]
struct OfferProtocolHandler {
    manager: Arc<PairingManager>,
    scoped_peer_id: Option<String>,
}

impl ProtocolHandler for OfferProtocolHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        match handle_incoming_offer(&self.manager, self.scoped_peer_id.as_deref(), &conn).await {
            Ok(()) => {
                let _ = tokio::time::timeout(CLOSE_DRAIN_TIMEOUT, conn.closed()).await;
                conn.close(0u32.into(), b"ok");
            }
            Err(err) => {
                let msg = &err.as_bytes()[..err.len().min(64)];
                conn.close(403u32.into(), msg);
            }
        }
        Ok(())
    }
}

fn remote_ip_of(conn: &Connection) -> Option<IpAddr> {
    conn.paths().iter().find_map(|p| match p.remote_addr() {
        TransportAddr::Ip(sock) => Some(sock.ip()),
        _ => None,
    })
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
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
    let now_secs = unix_now_secs();
    let (mode, wake) = manager.inner.lock().unwrap_or_else(|e| e.into_inner()).effective_mode(now_secs);
    call_wake(wake);
    if mode == DiscoveryMode::Off {
        return Err("Discovery disabled.".into());
    }
    let (mut send, mut recv) = conn.accept_bi().await.map_err(|e| format!("Stream accept failed: {e}"))?;
    let raw = read_bounded_frame(&mut recv, MAX_CONTROL_MSG_BYTES).await?;
    let tls_exporter = export_offer_tls_secret(conn)?;
    let env: WireControlEnvelope =
        serde_json::from_slice(&raw).map_err(|_| "Malformed control message.".to_string())?;

    match env {
        WireControlEnvelope::Paired { peer_tag, nonce, ciphertext } => {
            // Snapshot candidate peers under lock, then run HMAC matching outside the mutex.
            let candidates: Vec<PairedPeer> = {
                let inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner
                    .peers
                    .iter()
                    .filter(|p| scoped_peer_id.is_none_or(|s| p.id == s))
                    .cloned()
                    .collect()
            };
            let Some(peer) = candidates.into_iter().find(|p| {
                verify_hex_mac(&peer_tag, &compute_offer_peer_tag(&p.pair_psk, &tls_exporter))
            }) else {
                let _ = write_ack(&mut send, false, "unauthorized", None).await;
                return Err("Unpaired peer rejected.".into());
            };
            let offer = match open_paired_offer(&peer.pair_psk, &tls_exporter, &peer_tag, &nonce, &ciphertext) {
                Ok(o) => o,
                Err(err) => {
                    let _ = write_ack(&mut send, false, "invalid_offer", None).await;
                    return Err(err);
                }
            };
            let (auto_accept, counter_val, wake) = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                let (cur_mode, wake) = inner.effective_mode(now_secs);
                if cur_mode == DiscoveryMode::Off || !inner.peers.iter().any(|p| p.id == peer.id) {
                    drop(inner);
                    call_wake(wake);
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
                (auto, offer.counter, wake)
            };
            call_wake(wake);
            let offer_id = offer.offer_id.clone();
            let offer_nonce = offer.nonce.clone();
            let peer_display = peer.display_name().to_owned();
            let auto_rx = if auto_accept {
                let (tx, rx) = oneshot::channel();
                let wake = {
                    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.pending_auto_acks.insert(offer_id.clone(), tx);
                    let w1 = inner.push_event(PairingEvent::PeerRxCounterUpdated {
                        peer_id: peer.id.clone(),
                        last_rx_counter: counter_val,
                    });
                    let w2 = inner.push_event(make_incoming_offer(offer, Some(peer.id), peer_display, true, true));
                    w1.or(w2)
                };
                call_wake(wake);
                Some(rx)
            } else {
                let wake = {
                    let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let w1 = inner.push_event(PairingEvent::PeerRxCounterUpdated {
                        peer_id: peer.id.clone(),
                        last_rx_counter: counter_val,
                    });
                    let w2 = inner.push_event(make_incoming_offer(offer, Some(peer.id), peer_display, true, false));
                    w1.or(w2)
                };
                call_wake(wake);
                None
            };
            let actually_auto = match auto_rx {
                Some(rx) => match tokio::time::timeout(AUTO_ACCEPT_ACK_WAIT, rx).await {
                    Ok(Ok(accepted)) => accepted,
                    _ => {
                        manager.inner.lock().unwrap_or_else(|e| e.into_inner()).pending_auto_acks.remove(&offer_id);
                        false
                    }
                },
                None => false,
            };
            let reason = if actually_auto { "auto_accepted" } else { "queued" };
            let mac = sign_offer_ack(&peer.pair_psk, &tls_exporter, &offer_nonce, true, reason);
            let _ = write_ack(&mut send, true, reason, Some(mac)).await;
            let _ = send.finish();
            Ok(())
        }
        WireControlEnvelope::Unpaired { mut offer } => {
            if scoped_peer_id.is_some() {
                let _ = write_ack(&mut send, false, "unauthorized", None).await;
                return Err("Unpaired offers rejected on WAN listener.".into());
            }
            let Some(ip) = remote_ip_of(conn).filter(|&ip| is_lan_ip(ip)) else {
                let _ = write_ack(&mut send, false, "lan_only", None).await;
                return Err("Unpaired offers allowed only on LAN.".into());
            };
            let (reject, wake) = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                let (cur_mode, wake) = inner.effective_mode(now_secs);
                let reject = if cur_mode != DiscoveryMode::EveryoneOnLan {
                    Some(("paired_only", "Paired only mode rejects unpaired peers."))
                } else if !inner.rate_limiter.allow(ip, Instant::now()) {
                    Some(("rate_limited", "Rate limited."))
                } else {
                    None
                };
                (reject, wake)
            };
            call_wake(wake);
            if let Some((reason, msg)) = reject {
                let _ = write_ack(&mut send, false, reason, None).await;
                return Err(msg.into());
            }
            validate_offer_payload(&mut offer)?;
            let wake = {
                let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.replay_guard.check_and_record_unpaired(offer.timestamp_secs, &offer.nonce, now_secs)?;
                let name = offer.sender_name.clone();
                inner.push_event(make_incoming_offer(offer, None, name, false, false))
            };
            call_wake(wake);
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
    let bytes = serde_json::to_vec(&OfferAck { v: PROTOCOL_VERSION, accepted, reason: reason.into(), mac })
        .map_err(|e| e.to_string())?;
    write_bounded_frame(send, &bytes).await
}

#[derive(Debug, Clone)]
struct PairHostProtocolHandler {
    manager: Arc<PairingManager>,
    session_id: String,
}

impl ProtocolHandler for PairHostProtocolHandler {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        if let Err(err) = handle_pair_host(&self.manager, &self.session_id, &conn).await {
            let msg = &err.as_bytes()[..err.len().min(64)];
            conn.close(403u32.into(), msg);
        } else {
            conn.close(0u32.into(), b"done");
        }
        Ok(())
    }
}

async fn handle_pair_host(
    manager: &Arc<PairingManager>,
    session_id: &str,
    conn: &Connection,
) -> Result<(), String> {
    let (mut send, mut recv) = conn.accept_bi().await.map_err(|e| format!("Pairing stream failed: {e}"))?;
    let raw = read_bounded_frame(&mut recv, 4096).await?;
    let req: PairingRequest =
        serde_json::from_slice(&raw).map_err(|_| "Malformed pairing request.".to_string())?;
    if req.v != PROTOCOL_VERSION || req.peer_name.len() > MAX_NAME_BYTES {
        return Err("Unsupported pairing request.".into());
    }
    let tls_exporter = export_pair_tls_secret(conn)?;
    let clean_name = sanitize_display_text(&req.peer_name, MAX_NAME_CHARS);
    let peer_name = if clean_name.is_empty() { "DataBeam device".into() } else { clean_name };
    let (psk, token, host_name, confirm_rx) = {
        let mut inner = manager.inner.lock().unwrap_or_else(|e| e.into_inner());
        let host_name = inner.device_name.clone();
        let Some(host) = inner.active_pair_host.as_mut().filter(|h| h.session_id == session_id) else {
            return Err("Pairing session no longer active.".into());
        };
        if unix_now_secs() > host.expires_at_secs || host.consumed {
            return Err("Pairing QR expired or already used.".into());
        }
        let tok_bytes = B64URL.decode(req.token.trim()).map_err(|_| "Invalid pairing token.".to_string())?;
        if !crate::pairing::identity::ct_eq(&tok_bytes, &host.token) {
            return Err("Pairing token mismatch.".into());
        }
        let expected = pair_request_proof(&host.psk, &host.token, &tls_exporter, &req.peer_name);
        if !verify_hex_mac(&req.proof_hmac, &expected) {
            return Err("Pairing proof verification failed.".into());
        }
        host.consumed = true;
        let (tx, rx) = oneshot::channel();
        host.confirm_tx = Some(tx);
        (host.psk.clone(), host.token, host_name, rx)
    };

    let chal_bytes = serde_json::to_vec(&PairingChallenge {
        v: PROTOCOL_VERSION,
        host_name: host_name.clone(),
        proof_hmac: pair_challenge_proof(&psk, &token, &tls_exporter, &host_name),
    })
    .map_err(|e| e.to_string())?;
    write_bounded_frame(&mut send, &chal_bytes).await?;

    let confirm_code = pair_confirm_code(&psk, &token, &tls_exporter);
    manager.emit(PairingEvent::PairingIncomingConfirm {
        session_id: session_id.to_string(),
        peer_name: peer_name.clone(),
        confirm_code,
    });

    let (accepted, peer_closed_early) = tokio::select! {
        res = tokio::time::timeout(PAIR_CONFIRM_WAIT, confirm_rx) => {
            (res.ok().and_then(|r| r.ok()).unwrap_or(false), false)
        }
        _ = conn.closed() => (false, true),
    };

    let (write_ok, joiner_confirmed) = if peer_closed_early {
        (false, false)
    } else {
        let dec_bytes = serde_json::to_vec(&PairingDecision {
            v: PROTOCOL_VERSION,
            accepted,
            proof_hmac: pair_decision_proof(&psk, &token, &tls_exporter, accepted),
        })
        .map_err(|e| e.to_string())?;
        let write_ok = write_bounded_frame(&mut send, &dec_bytes).await.is_ok();
        let _ = send.finish();
        let joiner_confirmed = if accepted && write_ok {
            matches!(
                tokio::time::timeout(CLOSE_DRAIN_TIMEOUT, conn.closed()).await,
                Ok(ConnectionError::ApplicationClosed(frame)) if frame.reason.as_ref() == b"paired"
            )
        } else {
            let _ = tokio::time::timeout(CLOSE_DRAIN_TIMEOUT, conn.closed()).await;
            false
        };
        (write_ok, joiner_confirmed)
    };

    if accepted && write_ok && joiner_confirmed {
        let now = unix_now_secs();
        manager.emit(PairingEvent::PairingCompleted {
            peer: PairedPeer {
                id: generate_random_id_hex(),
                name: peer_name,
                nickname: None,
                pair_psk: psk,
                role: PairRole::Initiator,
                policy: PeerPolicy::Ask,
                pinned: false,
                paired_at_secs: now,
                last_wan_used_secs: now,
                last_rx_counter: 0,
                last_tx_counter: 0,
            },
        });
        manager.finish_host_session(session_id, None);
    } else {
        let reason = if peer_closed_early {
            "Other device cancelled pairing."
        } else if !accepted {
            "Pairing declined or timed out."
        } else {
            "Other device disconnected before confirming pairing."
        };
        manager.finish_host_session(session_id, Some(reason.into()));
    }
    Ok(())
}

async fn run_pairing_join(
    decoded: &DecodedPairingQr,
    my_name: &str,
    local_wan_enabled: bool,
    mgr: &Arc<PairingManager>,
    cancel_rx: &mut oneshot::Receiver<()>,
) -> Result<PairedPeer, String> {
    let target_id = EndpointId::from_bytes(&decoded.pairing_endpoint_id)
        .map_err(|_| "Invalid pairing endpoint ID.".to_string())?;
    let lookup = MemoryLookup::new();
    if !decoded.lan_addrs.is_empty() {
        lookup.set_endpoint_info(endpoint_addr(target_id, &decoded.lan_addrs));
    }
    let ep = tokio::select! {
        _ = &mut *cancel_rx => return Err("Pairing cancelled.".to_string()),
        r = bind_ephemeral_endpoint(decoded.allow_wan && local_wan_enabled, Some(lookup)) => r
            .map_err(|e| format!("Could not start pairing client: {e}"))?,
    };

    let res = async {
        let conn = tokio::select! {
            _ = &mut *cancel_rx => return Err("Pairing cancelled.".to_string()),
            r = tokio::time::timeout(Duration::from_secs(15), ep.connect(target_id, PAIR_ALPN)) => r
                .map_err(|_| "Timed out connecting to the other device.".to_string())?
                .map_err(|e| format!("Could not connect to the other device: {e}"))?,
        };
        let (mut send, mut recv) = tokio::select! {
            _ = &mut *cancel_rx => {
                conn.close(0u32.into(), b"cancelled");
                return Err("Pairing cancelled.".to_string());
            }
            r = conn.open_bi() => r.map_err(|e| format!("Pairing stream error: {e}"))?,
        };
        let tls_exporter = export_pair_tls_secret(&conn)?;
        let req_bytes = serde_json::to_vec(&PairingRequest {
            v: PROTOCOL_VERSION,
            token: B64URL.encode(decoded.token),
            peer_name: my_name.to_string(),
            proof_hmac: pair_request_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, my_name),
        })
        .map_err(|e| e.to_string())?;
        tokio::select! {
            _ = &mut *cancel_rx => {
                conn.close(0u32.into(), b"cancelled");
                return Err("Pairing cancelled.".to_string());
            }
            r = write_bounded_frame(&mut send, &req_bytes) => r?,
        }
        let _ = send.finish();

        let chal_raw = tokio::select! {
            _ = &mut *cancel_rx => {
                conn.close(0u32.into(), b"cancelled");
                return Err("Pairing cancelled.".to_string());
            }
            r = read_bounded_frame(&mut recv, 4096) => r?,
        };
        let chal: PairingChallenge = serde_json::from_slice(&chal_raw)
            .map_err(|_| "Malformed pairing challenge.".to_string())?;
        if !verify_hex_mac(
            &chal.proof_hmac,
            &pair_challenge_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, &chal.host_name),
        ) {
            return Err("Pairing authentication failed.".into());
        }
        let clean = sanitize_display_text(&chal.host_name, MAX_NAME_CHARS);
        let host_name = if clean.is_empty() { decoded.host_name.clone() } else { clean };
        mgr.emit(PairingEvent::PairingJoinConfirmCode {
            peer_name: host_name.clone(),
            confirm_code: pair_confirm_code(&decoded.pair_psk, &decoded.token, &tls_exporter),
        });

        let dec_raw = tokio::select! {
            _ = &mut *cancel_rx => {
                conn.close(0u32.into(), b"cancelled");
                return Err("Pairing cancelled.".to_string());
            }
            r = read_bounded_frame_with_timeout(&mut recv, 4096, PAIR_JOIN_CONFIRM_WAIT) => r
                .map_err(|_| "Timed out waiting for confirmation on the other device.".to_string())?,
        };
        let dec: PairingDecision =
            serde_json::from_slice(&dec_raw).map_err(|_| "Malformed pairing decision.".to_string())?;
        if !verify_hex_mac(
            &dec.proof_hmac,
            &pair_decision_proof(&decoded.pair_psk, &decoded.token, &tls_exporter, dec.accepted),
        ) {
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
            nickname: None,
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

async fn with_lan_endpoint<F, Fut>(existing: Option<&Endpoint>, target: EndpointAddr, f: F) -> Result<OfferAck, String>
where
    F: FnOnce(Endpoint, EndpointAddr) -> Fut,
    Fut: std::future::Future<Output = Result<OfferAck, String>>,
{
    if let Some(ep) = existing {
        return f(ep.clone(), target).await;
    }
    let ep = bind_ephemeral_endpoint(false, None)
        .await
        .map_err(|e| format!("LAN send bind failed: {e}"))?;
    let res = f(ep.clone(), target).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
    res
}

fn rejected_offer_message(reason: &str) -> String {
    if reason == "unauthorized" {
        "Offer rejected - this device may have been unpaired on the other side. Remove and re-pair if needed.".into()
    } else {
        "Peer declined or rejected offer.".into()
    }
}

async fn send_offer_over(
    ep: &Endpoint,
    target: EndpointAddr,
    psk: Option<&[u8; 32]>,
    offer: &OfferPayload,
    connect_timeout: Duration,
) -> Result<OfferAck, String> {
    let conn = tokio::time::timeout(connect_timeout, ep.connect(target, OFFER_ALPN))
        .await
        .map_err(|_| "Timed out reaching device.".to_string())?
        .map_err(|e| format!("Could not reach device: {e}"))?;
    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| format!("Stream open failed: {e}"))?;
    let tls_exporter = export_offer_tls_secret(&conn)?;
    let env = match psk {
        Some(k) => seal_paired_offer(k, &tls_exporter, offer)?.0,
        None => WireControlEnvelope::Unpaired { offer: offer.clone() },
    };
    let bytes = serde_json::to_vec(&env).map_err(|e| e.to_string())?;
    write_bounded_frame(&mut send, &bytes).await?;
    let _ = send.finish();

    let ack: OfferAck = serde_json::from_slice(&read_bounded_frame(&mut recv, 4096).await?)
        .map_err(|_| "Malformed offer acknowledgement.".to_string())?;
    if ack.accepted {
        if let Some(k) = psk {
            if !verify_offer_ack(k, &tls_exporter, &offer.nonce, &ack) {
                return Err("Unauthenticated offer acknowledgement rejected.".into());
            }
        }
    }
    conn.close(0u32.into(), b"ok");
    Ok(ack)
}

async fn send_paired_offer_lan(
    existing_ep: Option<&Endpoint>,
    psk: &[u8; 32],
    target_id: EndpointId,
    addrs: &[SocketAddr],
    offer: &OfferPayload,
) -> Result<OfferAck, String> {
    let lan_addrs: Vec<SocketAddr> = addrs
        .iter()
        .copied()
        .filter(|addr| is_lan_ip(addr.ip()))
        .collect();
    if lan_addrs.is_empty() {
        return Err("No LAN addresses available for this device.".into());
    }
    with_lan_endpoint(existing_ep, endpoint_addr(target_id, &lan_addrs), |ep, addr| async move {
        send_offer_over(&ep, addr, Some(psk), offer, Duration::from_secs(4)).await
    })
    .await
}

async fn send_unpaired_offer_lan(
    existing_ep: Option<&Endpoint>,
    target_id: EndpointId,
    addrs: &[SocketAddr],
    offer: &OfferPayload,
) -> Result<OfferAck, String> {
    let lan_addrs: Vec<SocketAddr> = addrs
        .iter()
        .copied()
        .filter(|addr| is_lan_ip(addr.ip()))
        .collect();
    if lan_addrs.is_empty() {
        return Err("No LAN addresses available for this device.".into());
    }
    with_lan_endpoint(existing_ep, endpoint_addr(target_id, &lan_addrs), |ep, addr| async move {
        send_offer_over(&ep, addr, None, offer, Duration::from_secs(5)).await
    })
    .await
}

async fn send_paired_offer_wan(peer: &PairedPeer, offer: &OfferPayload) -> Result<OfferAck, String> {
    let now = unix_now_secs();
    let mut buckets = vec![wan_bucket(now)];
    if let Some(adj) = wan_adjacent_bucket(now) {
        buckets.push(adj);
    }
    let ep = bind_ephemeral_endpoint(true, None)
        .await
        .map_err(|e| format!("WAN send bind failed: {e}"))?;
    let mut last_err = String::from("Device is offline.");
    for bucket in buckets {
        let seed = derive_wan_secret_key(&peer.pair_psk, peer.role.peer_role(), bucket);
        let target_id = SecretKey::from_bytes(&*seed).public();
        match send_offer_over(&ep, EndpointAddr::new(target_id), Some(&peer.pair_psk), offer, Duration::from_secs(10)).await {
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

pub fn is_usable_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_unique_local()
                || v6.to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_private() || v4.is_link_local())
        }
    }
}

/// Discovers local LAN IPs (preferring RFC1918/ULA routes so VPN default routes don't hijack).
fn preferred_local_lan_ip_for_peer(addrs: &[SocketAddr]) -> Option<IpAddr> {
    let bind_v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    for target in addrs {
        if !target.is_ipv4() || !is_usable_lan_ip(target.ip()) {
            continue;
        }
        if let Ok(sock) = std::net::UdpSocket::bind(bind_v4) {
            if sock.connect(target).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    if let IpAddr::V4(v4) = local.ip() {
                        if v4.is_private() || v4.is_link_local() {
                            return Some(IpAddr::V4(v4));
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn local_lan_ips() -> Vec<IpAddr> {
    let mut ips = Vec::new();
    let probe = |bind: SocketAddr, target: &str, out: &mut Vec<IpAddr>| {
        if let Ok(sock) = std::net::UdpSocket::bind(bind) {
            if sock.connect(target).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    let ip = local.ip();
                    if is_usable_lan_ip(ip) && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    };
    let v4_any = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    for target in ["10.255.255.1:80", "172.16.0.1:80", "192.168.1.1:80"] {
        probe(v4_any, target, &mut ips);
    }
    if ips.is_empty() {
        probe(v4_any, "192.0.2.1:80", &mut ips);
    }
    probe(SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0), "[fd00::1]:80", &mut ips);
    ips
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_peer(id: &str, psk: [u8; 32], role: PairRole, policy: PeerPolicy) -> PairedPeer {
        let now = unix_now_secs();
        PairedPeer {
            id: id.into(),
            name: id.into(),
            nickname: None,
            pair_psk: Zeroizing::new(psk),
            role,
            policy,
            pinned: false,
            paired_at_secs: now,
            last_wan_used_secs: now,
            last_rx_counter: 0,
            last_tx_counter: 0,
        }
    }

    async fn wait_for<T>(mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..80 {
            if let Some(v) = f() {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for condition");
    }

    fn test_rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn paired_only_rejects_unpaired_revoked_and_oversized_and_accepts_paired_lan() {
        let rt = test_rt();
        let psk = [0x55u8; 32];
        let rx_mgr = PairingManager::new(
            "Receiver".into(),
            DiscoveryMode::PairedOnly,
            None,
            false,
            vec![mk_peer("peer-a-on-b", psk, PairRole::Responder, PeerPolicy::AutoAccept)],
        )
        .unwrap();

        rt.block_on(async {
            let rx_addr = wait_for(|| rx_mgr.lan_endpoint_addr()).await;
            let addrs: Vec<SocketAddr> = rx_addr
                .addrs
                .iter()
                .filter_map(|a| match a { TransportAddr::Ip(s) => Some(*s), _ => None })
                .collect();
            let mut offer = build_offer_payload(
                "off1".into(), "Device A", OfferEngine::Sendme, false, "blobabcdefghijk".into(),
                "hello.txt", 42, 1, Some("a".repeat(64)), None, false, false, unix_now_millis(),
            );
            offer.local_wifi = Some(LocalWifiInfo {
                ssid: "AndroidShare_9001".into(),
                password: "passphrase-test-99".into(),
                host_ip: "192.168.49.1".into(),
                relay_pass: Some("ephemeral-local-123".into()),
            });
            let u = send_unpaired_offer_lan(None, rx_addr.id, &addrs, &offer).await;
            assert!(u.is_err() || !u.unwrap().accepted);
            let w = send_paired_offer_lan(None, &[0x99u8; 32], rx_addr.id, &addrs, &offer).await;
            assert!(w.is_err() || !w.unwrap().accepted);

            let send_mgr = Arc::clone(&rx_mgr);
            let send_offer = offer.clone();
            let send_addrs = addrs.clone();
            let ok_task = tokio::spawn(async move {
                send_paired_offer_lan(None, &psk, rx_addr.id, &send_addrs, &send_offer).await
            });
            wait_for(|| {
                rx_mgr.drain_events().into_iter().find_map(|ev| match ev {
                    PairingEvent::IncomingOffer { offer_id, paired: true, auto_accept: true, summary, local_wifi, .. }
                        if summary == "hello.txt" && local_wifi.as_ref().is_some_and(|w| w.ssid == "AndroidShare_9001") => Some(offer_id),
                    _ => None,
                })
            }).await;
            rx_mgr.resolve_auto_accept("off1", true);
            let ok = ok_task.await.unwrap().unwrap();
            assert!(ok.accepted && ok.reason == "auto_accepted");
            assert!(send_paired_offer_lan(None, &psk, rx_addr.id, &addrs, &offer).await.is_err());

            // Pause/resume tears down idle LAN listener and rebinds with a new ephemeral EndpointId.
            let old_id = rx_addr.id;
            send_mgr.set_listeners_paused(true);
            wait_for(|| send_mgr.lan_endpoint_addr().is_none().then_some(())).await;
            send_mgr.set_listeners_paused(false);
            let rx_addr = wait_for(|| send_mgr.lan_endpoint_addr()).await;
            assert_ne!(rx_addr.id, old_id);
            let addrs: Vec<SocketAddr> = rx_addr
                .addrs
                .iter()
                .filter_map(|a| match a { TransportAddr::Ip(s) => Some(*s), _ => None })
                .collect();

            // Declined auto-accept reports truthful "queued" ACK (never misleading "auto_accepted").
            let q_offer = build_offer_payload(
                "off_q".into(), "Device A", OfferEngine::Sendme, false, "blobabcdefghijk".into(),
                "busy.txt", 42, 1, Some("b".repeat(64)), None, false, false, unix_now_millis() + 5,
            );
            let q_addrs = addrs.clone();
            let q_task = tokio::spawn(async move {
                send_paired_offer_lan(None, &psk, rx_addr.id, &q_addrs, &q_offer).await
            });
            wait_for(|| {
                rx_mgr.drain_events().into_iter().find_map(|ev| match ev {
                    PairingEvent::IncomingOffer { offer_id, summary, .. } if summary == "busy.txt" => Some(offer_id),
                    _ => None,
                })
            }).await;
            rx_mgr.resolve_auto_accept("off_q", false);
            let q_ack = q_task.await.unwrap().unwrap();
            assert!(q_ack.accepted && q_ack.reason == "queued");

            rx_mgr.revoke_peer("peer-a-on-b");
            let o2 = build_offer_payload(
                "off2".into(), "Device A", OfferEngine::Sendme, false, "blobabcdefghijk".into(),
                "hello.txt", 42, 1, Some("a".repeat(64)), Some("off1".into()), false, false, unix_now_millis() + 10,
            );
            let r = send_paired_offer_lan(None, &psk, rx_addr.id, &addrs, &o2).await;
            assert!(r.is_err() || !r.unwrap().accepted);

            let client = bind_ephemeral_endpoint(false, None).await.unwrap();
            let conn = client.connect(rx_addr.clone(), OFFER_ALPN).await.unwrap();
            let (mut send, _recv) = conn.open_bi().await.unwrap();
            let _ = send.write_all(&((MAX_CONTROL_MSG_BYTES + 1024) as u32).to_be_bytes()).await;
            let _ = send.finish();
            let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
            let _ = client.close().await;
            assert!(rx_mgr.lan_endpoint_addr().is_some());
        });
        rx_mgr.shutdown();
    }

    #[test]
    fn unpaired_offer_allows_valid_local_wifi_without_auto_accept() {
        let rt = test_rt();
        let deadline = unix_now_secs() + 600;
        let rx_mgr = PairingManager::new("Receiver".into(), DiscoveryMode::EveryoneOnLan, Some(deadline), false, Vec::new()).unwrap();
        rt.block_on(async {
            let rx_addr = wait_for(|| rx_mgr.lan_endpoint_addr()).await;
            let addrs: Vec<SocketAddr> = rx_addr
                .addrs
                .iter()
                .filter_map(|a| match a { TransportAddr::Ip(s) => Some(*s), _ => None })
                .collect();
            let mut valid = build_offer_payload(
                "off_u1".into(), "Guest Phone", OfferEngine::Sendme, false, "blobabcdefghijk".into(),
                "note.txt", 12, 1, Some("b".repeat(64)), None, false, false, unix_now_millis(),
            );
            valid.local_wifi = Some(LocalWifiInfo {
                ssid: "DIRECT-DB-1234".into(),
                password: "passphrase-test-99".into(),
                host_ip: "192.168.49.1".into(),
                relay_pass: None,
            });
            let ack = send_unpaired_offer_lan(None, rx_addr.id, &addrs, &valid).await.unwrap();
            assert!(ack.accepted && ack.reason == "queued");
            let seen = wait_for(|| {
                rx_mgr.drain_events().into_iter().find_map(|ev| match ev {
                    PairingEvent::IncomingOffer { offer_id, peer_name, paired, auto_accept, local_wifi, .. }
                        if offer_id == "off_u1" => Some((peer_name, paired, auto_accept, local_wifi)),
                    _ => None,
                })
            }).await;
            assert_eq!(seen.0, "Guest Phone");
            assert!(!seen.1);
            assert!(!seen.2);
            assert_eq!(seen.3.as_ref().map(|w| w.ssid.as_str()), Some("DIRECT-DB-1234"));

            let mut invalid = valid.clone();
            invalid.offer_id = "off_u2".into();
            invalid.nonce = "nonce-invalid-wifi".into();
            invalid.local_wifi.as_mut().unwrap().host_ip = "203.0.113.5".into();
            let bad = send_unpaired_offer_lan(None, rx_addr.id, &addrs, &invalid).await;
            assert!(bad.is_err() || !bad.unwrap().accepted);
        });
        rx_mgr.shutdown();
    }

    #[test]
    fn pairing_host_and_join_complete_and_expired_everyone_reverts() {
        // Expired or missing EveryoneOnLan deadline must immediately revert to PairedOnly.
        let mgr_exp = PairingManager::new("X".into(), DiscoveryMode::EveryoneOnLan, None, false, Vec::new()).unwrap();
        assert_eq!(mgr_exp.snapshot().discovery_mode, DiscoveryMode::PairedOnly);
        assert!(mgr_exp.drain_events().iter().any(|e| matches!(e, PairingEvent::DiscoveryAutoReverted)));
        mgr_exp.shutdown();

        let rt = test_rt();
        let host = PairingManager::new("Host PC".into(), DiscoveryMode::PairedOnly, None, false, Vec::new()).unwrap();
        let joiner = PairingManager::new("Joiner".into(), DiscoveryMode::PairedOnly, None, false, Vec::new()).unwrap();

        rt.block_on(async {
            let _sid = host.start_pairing_host().unwrap();
            let mut qr = wait_for(|| {
                host.drain_events().into_iter().find_map(|ev| match ev {
                    PairingEvent::PairingHostCodeReady { qr_code, .. } => Some(qr_code),
                    _ => None,
                })
            }).await;
            let port = host.inner.lock().unwrap().active_pair_host.as_ref()
                .and_then(|h| h.router.as_ref())
                .and_then(|r| r.endpoint().bound_sockets().into_iter().next().map(|s| s.port())).unwrap();
            let dec = decode_pairing_qr(&qr, unix_now_secs()).unwrap();
            qr = encode_pairing_qr(
                &dec.pair_psk, &dec.token, dec.expires_at_secs, &dec.host_name,
                &dec.pairing_endpoint_id, &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)], false,
            ).unwrap();

            joiner.join_pairing(qr).unwrap();
            let (mut hc, mut jc, mut hsid) = (None, None, String::new());
            wait_for(|| {
                for ev in host.drain_events() {
                    if let PairingEvent::PairingIncomingConfirm { session_id, confirm_code, .. } = ev {
                        hsid = session_id;
                        hc = Some(confirm_code);
                    }
                }
                for ev in joiner.drain_events() {
                    if let PairingEvent::PairingJoinConfirmCode { confirm_code, .. } = ev {
                        jc = Some(confirm_code);
                    }
                }
                (hc.is_some() && jc.is_some()).then_some(())
            }).await;
            assert_eq!(hc, jc);
            host.respond_pairing_confirm(&hsid, true);

            let (mut hp, mut jp) = (None, None);
            wait_for(|| {
                for ev in host.drain_events() {
                    if let PairingEvent::PairingCompleted { peer } = ev { hp = Some(peer); }
                }
                for ev in joiner.drain_events() {
                    if let PairingEvent::PairingCompleted { peer } = ev { jp = Some(peer); }
                }
                (hp.is_some() && jp.is_some()).then_some(())
            }).await;
            let (hp, jp) = (hp.unwrap(), jp.unwrap());
            assert_eq!(*hp.pair_psk, *jp.pair_psk);
            assert_eq!((hp.role, jp.role), (PairRole::Initiator, PairRole::Responder));
        });
        host.shutdown();
        joiner.shutdown();
    }

    #[test]
    fn lan_peer_cap_and_lookup_cleanup() {
        let mgr = PairingManager::new("Node".into(), DiscoveryMode::PairedOnly, None, false, Vec::new()).unwrap();
        let ip = [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))];
        let make_txt = |sk: &SecretKey| {
            let mut m = HashMap::new();
            m.insert("v".into(), "1".into());
            m.insert("e".into(), hex_encode(sk.public().as_bytes()));
            m
        };
        let s1 = SecretKey::generate();
        let s2 = SecretKey::generate();
        mgr.update_lan_peer_from_txt("k1", &ip, 1234, &make_txt(&s1));
        mgr.update_lan_peer_from_txt("k1", &ip, 1234, &make_txt(&s2));
        {
            let inner = mgr.inner.lock().unwrap();
            assert_eq!(inner.lan_peers.len(), 1);
            assert_eq!(inner.lan_peers["k1"].endpoint_id, s2.public());
        }
        for i in 0..(MAX_LAN_PEERS + 10) {
            mgr.update_lan_peer_from_txt(&format!("spam-{i}"), &ip, 1234, &make_txt(&SecretKey::generate()));
        }
        assert_eq!(mgr.inner.lock().unwrap().lan_peers.len(), MAX_LAN_PEERS);
        mgr.shutdown();
    }

    #[test]
    fn snapshot_deduplicates_paired_lan_peers_and_keeps_newest() {
        let psk = [0x5Au8; 32];
        let peer = mk_peer("peer-dup", psk, PairRole::Initiator, PeerPolicy::Ask);
        let mgr = PairingManager::new("Node".into(), DiscoveryMode::PairedOnly, None, false, vec![peer]).unwrap();
        let ip = [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 25))];
        let tag = crate::pairing::identity::lan_tag_hex(&psk, crate::pairing::identity::lan_bucket(unix_now_secs()));
        let make_txt = |sk: &SecretKey| {
            let mut m = HashMap::new();
            m.insert("v".into(), "1".into());
            m.insert("e".into(), hex_encode(sk.public().as_bytes()));
            m.insert("t0".into(), tag.clone());
            m
        };
        let old_sk = SecretKey::generate();
        let new_sk = SecretKey::generate();
        mgr.update_lan_peer_from_txt("db-old", &ip, 1111, &make_txt(&old_sk));
        mgr.update_lan_peer_from_txt("db-new", &ip, 2222, &make_txt(&new_sk));
        {
            let mut inner = mgr.inner.lock().unwrap();
            let now = unix_now_secs();
            inner.lan_peers.get_mut("db-old").unwrap().last_seen_secs = now.saturating_sub(20);
            inner.lan_peers.get_mut("db-new").unwrap().last_seen_secs = now;
        }
        let snap = mgr.snapshot();
        assert_eq!(snap.lan_peers.len(), 1);
        assert_eq!(snap.lan_peers[0].paired_peer_id.as_deref(), Some("peer-dup"));
        assert_eq!(snap.lan_peers[0].key, "db-new");
        assert_eq!(snap.lan_peers[0].endpoint_id_hex, hex_encode(new_sk.public().as_bytes()));
        mgr.shutdown();
    }

    #[test]
    fn snapshot_deduplicates_unpaired_lan_peers_and_keeps_newest() {
        let now = unix_now_secs();
        let mgr = PairingManager::new(
            "Node".into(),
            DiscoveryMode::EveryoneOnLan,
            Some(now + 600),
            false,
            vec![],
        )
        .unwrap();
        let ip = [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 30))];
        let sk = SecretKey::generate();
        let mut txt = HashMap::new();
        txt.insert("v".into(), "1".into());
        txt.insert("m".into(), "e".into());
        txt.insert("n".into(), "SM-M336BU".into());
        txt.insert("e".into(), hex_encode(sk.public().as_bytes()));
        mgr.update_lan_peer_from_txt("nsd:old", &ip, 1111, &txt);
        mgr.update_lan_peer_from_txt("udp:new", &ip, 2222, &txt);
        {
            let mut inner = mgr.inner.lock().unwrap();
            inner.lan_peers.get_mut("nsd:old").unwrap().last_seen_secs = now.saturating_sub(15);
            inner.lan_peers.get_mut("udp:new").unwrap().last_seen_secs = now;
        }
        let snap = mgr.snapshot();
        assert_eq!(snap.lan_peers.len(), 1);
        assert_eq!(snap.lan_peers[0].paired_peer_id, None);
        assert_eq!(snap.lan_peers[0].key, "udp:new");
        assert_eq!(snap.lan_peers[0].display_name, "SM-M336BU");
        mgr.shutdown();
    }

    #[test]
    fn usable_lan_ip_rejects_public_and_loopback() {
        assert!(is_usable_lan_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))));
        assert!(is_usable_lan_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_usable_lan_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 2))));
        assert!(is_usable_lan_ip("fd00::1".parse().unwrap()));
        assert!(!is_usable_lan_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(!is_usable_lan_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(!is_usable_lan_ip("2001:db8::1".parse().unwrap()));
        assert!(!is_usable_lan_ip("fe80::1".parse().unwrap()));
    }

    #[test]
    fn lan_peer_cap_evicts_unpaired_before_paired() {
        let now = unix_now_secs();
        let psk = [7u8; 32];
        let peer = mk_peer("peer-keep", psk, PairRole::Responder, PeerPolicy::Ask);
        let mgr = PairingManager::new(
            "Node".into(),
            DiscoveryMode::EveryoneOnLan,
            Some(now + 600),
            false,
            vec![peer],
        )
        .unwrap();
        let ip = [IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40))];
        let tag = crate::pairing::identity::lan_tag_hex(&psk, crate::pairing::identity::lan_bucket(now));
        let mut paired_txt = HashMap::new();
        paired_txt.insert("v".into(), "1".into());
        paired_txt.insert("e".into(), hex_encode(SecretKey::generate().public().as_bytes()));
        paired_txt.insert("t0".into(), tag);
        mgr.update_lan_peer_from_txt("paired-old", &ip, 1234, &paired_txt);
        mgr.inner.lock().unwrap().lan_peers.get_mut("paired-old").unwrap().last_seen_secs = now.saturating_sub(10);
        for i in 0..MAX_LAN_PEERS {
            let mut txt = HashMap::new();
            txt.insert("v".into(), "1".into());
            txt.insert("m".into(), "e".into());
            txt.insert("n".into(), format!("Spam-{i}"));
            txt.insert("e".into(), hex_encode(SecretKey::generate().public().as_bytes()));
            mgr.update_lan_peer_from_txt(&format!("unpaired-{i}"), &ip, 2000 + i as u16, &txt);
        }
        assert!(mgr.inner.lock().unwrap().lan_peers.contains_key("paired-old"));
        mgr.shutdown();
    }
}
