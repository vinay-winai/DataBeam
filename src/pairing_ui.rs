//! Desktop Paired Devices state, encrypted storage (`paired-devices.json`),
//! mDNS lifecycle, and egui UI (Settings section, pairing modal, peer picker,
//! and incoming Accept/Decline prompt).
//!
//! Per AGENTS.md, UI strings here use plain ASCII text and `ui.painter()` shapes
//! rather than unverified Unicode/geometric glyphs.

use crate::pairing::discovery::LanMdnsService;
use crate::pairing::identity::{
    default_device_name, generate_random_id_hex, hex_encode, select_wan_listener_peers,
    unix_now_secs, DiscoveryMode, PairedDevicesStore, PeerPolicy, MAX_WAN_LISTENER_SLOTS,
};
use crate::pairing::protocol::{
    sanitize_display_text, LocalLanInfo, LocalWifiInfo, OfferEngine, EVERYONE_ON_LAN_TTL_SECS,
    MAX_NAME_CHARS,
};
use crate::pairing::transport::{OfferDraft, PairingEvent, PairingManager, PairingSnapshot};
use crate::*;
use eframe::egui;
use egui::{Color32, RichText, Vec2};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAIRED_DEVICES_FILE: &str = "paired-devices.json";
const PAIRED_DEVICES_AAD: &[u8] = b"databeam:paired-devices:v1";
const INCOMING_OFFER_TTL: Duration = Duration::from_secs(180);
const ACCEPTED_OFFER_DEDUP_TTL: Duration = Duration::from_secs(180);
const PENDING_REPLACEMENT_TTL: Duration = Duration::from_secs(60);
const MAX_SENT_PAIRED_OFFERS: usize = 4;
const MAX_ACCEPTED_OFFER_KEYS: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct SentPairedOffer {
    pub(crate) offer_id: String,
    pub(crate) peer_id: String,
    pub(crate) peer_name: String,
    pub(crate) secret_value: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingReplacementOffer {
    pub(crate) prev_offer_id: String,
    pub(crate) peer_id: String,
    pub(crate) peer_name: String,
    pub(crate) created_at: Instant,
}

#[derive(Clone, Debug)]
pub(crate) struct ActivePairedOffer {
    pub(crate) offer_id: String,
    pub(crate) peer_id: String,
    pub(crate) engine: OfferEngine,
    pub(crate) secret_value: String,
    pub(crate) content_hash: Option<String>,
    pub(crate) summary: String,
    pub(crate) total_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfferReplaceAction {
    NotReplacement,
    AutoReplace { same_engine: bool },
    PromptOnly,
}

pub(crate) fn evaluate_offer_replacement(
    active: Option<&ActivePairedOffer>,
    incoming: &IncomingOfferPrompt,
    transfer_running: bool,
    done_bytes: u64,
    total_bytes: u64,
    needs_hotspot_join: bool,
    local_wifi_connecting: bool,
) -> OfferReplaceAction {
    let Some(replaces) = incoming.replaces_offer_id.as_deref().filter(|s| !s.is_empty()) else {
        return OfferReplaceAction::NotReplacement;
    };
    if !incoming.paired {
        return OfferReplaceAction::PromptOnly;
    }
    let Some(peer_id) = incoming.peer_id.as_deref().filter(|s| !s.is_empty()) else {
        return OfferReplaceAction::PromptOnly;
    };
    let Some(active) = active else {
        return OfferReplaceAction::PromptOnly;
    };
    if active.peer_id != peer_id || active.offer_id != replaces {
        return OfferReplaceAction::PromptOnly;
    }
    if !transfer_running {
        return OfferReplaceAction::PromptOnly;
    }
    if incoming.engine == OfferEngine::Croc && incoming.uses_custom_relay {
        return OfferReplaceAction::PromptOnly;
    }
    if needs_hotspot_join || local_wifi_connecting {
        return OfferReplaceAction::PromptOnly;
    }
    let same_engine = incoming.engine == active.engine;
    let norm_hash = |opt: &Option<String>| -> Option<String> {
        opt.as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() == 64)
    };
    if let (Some(a), Some(b)) = (norm_hash(&active.content_hash), norm_hash(&incoming.content_hash)) {
        return if a == b {
            OfferReplaceAction::AutoReplace { same_engine }
        } else {
            OfferReplaceAction::PromptOnly
        };
    }
    if active.total_bytes > 0 && incoming.total_bytes > 0 && active.total_bytes != incoming.total_bytes {
        return OfferReplaceAction::PromptOnly;
    }
    if !active.summary.is_empty() && !incoming.summary.is_empty() && active.summary != incoming.summary {
        return OfferReplaceAction::PromptOnly;
    }
    let effective_total = if total_bytes > 0 { total_bytes } else { active.total_bytes };
    if effective_total > 0 && (done_bytes as f64) / (effective_total as f64) >= 0.5 {
        return OfferReplaceAction::PromptOnly;
    }
    OfferReplaceAction::AutoReplace { same_engine }
}

#[derive(Clone)]
pub(crate) struct IncomingOfferPrompt {
    pub(crate) offer_id: String,
    pub(crate) replaces_offer_id: Option<String>,
    pub(crate) is_replacement_prompt: bool,
    pub(crate) peer_id: Option<String>,
    pub(crate) peer_name: String,
    pub(crate) paired: bool,
    pub(crate) engine: OfferEngine,
    pub(crate) secret_value: String,
    pub(crate) summary: String,
    pub(crate) total_bytes: u64,
    pub(crate) content_hash: Option<String>,
    pub(crate) peer_vpn: bool,
    pub(crate) uses_custom_relay: bool,
    pub(crate) local_wifi: Option<LocalWifiInfo>,
    pub(crate) local_lan: Option<LocalLanInfo>,
    pub(crate) received_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OfferAcceptOutcome {
    Started,
    Deferred,
    Rejected,
}

impl IncomingOfferPrompt {
    fn dedup_key(&self) -> String {
        let peer = self
            .peer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("unpaired:{}", self.peer_name));
        let payload = match self.content_hash.as_deref().filter(|s| !s.is_empty()) {
            Some(h) => format!("h:{h}"),
            None => format!("s:{}|{}", self.total_bytes, self.summary),
        };
        if self.is_replacement_prompt || self.replaces_offer_id.is_some() {
            format!("{peer}|{:?}|{}|{payload}|r:{}", self.engine, self.secret_value, self.offer_id)
        } else {
            format!("{peer}|{:?}|{}|{payload}", self.engine, self.secret_value)
        }
    }
}

#[derive(Clone)]
pub(crate) enum PairingModalState {
    HostWaiting { session_id: String, qr_code: Option<String>, expires_at_secs: u64 },
    HostConfirm { session_id: String, peer_name: String, confirm_code: String },
    JoinEntry { code_input: String, error: Option<String>, connecting: bool },
    JoinConfirm { peer_name: String, confirm_code: String },
    SaveAs {
        peer_id: String,
        original_name: String,
        nickname_input: String,
        error: Option<String>,
        duplicate_hint: bool,
    },
}

#[derive(Clone)]
pub(crate) enum PendingOfferTarget {
    PairedPeer { peer_id: String, name: String },
    UnpairedLan { lan_key: String, name: String },
}

#[derive(Default)]
pub(crate) struct PairingUiState {
    pub(crate) store: PairedDevicesStore,
    pub(crate) load_blocked: bool,
    pub(crate) manager: Option<Arc<PairingManager>>,
    pub(crate) mdns: Option<LanMdnsService>,
    pub(crate) snapshot: Option<PairingSnapshot>,
    pub(crate) last_snapshot_at: Option<Instant>,
    pub(crate) modal: Option<PairingModalState>,
    pub(crate) reset_confirm_open: bool,
    pub(crate) rename_peer_id: Option<String>,
    pub(crate) rename_input: String,
    pub(crate) rename_error: Option<String>,
    pub(crate) incoming_queue: VecDeque<IncomingOfferPrompt>,
    pub(crate) accepted_offer_keys: VecDeque<(String, String, Instant)>,
    pub(crate) pending_offer_target: Option<PendingOfferTarget>,
    pub(crate) dispatched_offer_for_code: Option<String>,
    pub(crate) last_paired_offers: Vec<SentPairedOffer>,
    pub(crate) pending_replacement_targets: Vec<PendingReplacementOffer>,
    pub(crate) active_paired_offer: Option<ActivePairedOffer>,
    pub(crate) pending_active_paired_offer: Option<ActivePairedOffer>,
    pub(crate) preserving_paired_replacements: bool,
    pub(crate) replacing_incoming_offer: bool,
    pub(crate) status_note: Option<String>,
    pub(crate) status_note_is_error: bool,
    pub(crate) active_local_wifi: Option<crate::local_wifi::LocalWifiSession>,
    pub(crate) active_local_wifi_uses_custom_relay: bool,
    pub(crate) active_local_wifi_relay_pass: Option<String>,
    pub(crate) local_wifi_connecting: bool,
    pub(crate) local_wifi_req_id: u64,
    pub(crate) local_wifi_rx: Option<std::sync::mpsc::Receiver<(u64, IncomingOfferPrompt, Result<crate::local_wifi::LocalWifiSession, String>)>>,
}

impl PairingUiState {
    pub(crate) fn clear_sent_paired_offers(&mut self) {
        self.last_paired_offers.clear();
        self.pending_replacement_targets.clear();
    }

    pub(crate) fn record_sent_paired_offer(&mut self, offer: SentPairedOffer) {
        self.last_paired_offers.retain(|o| o.peer_id != offer.peer_id);
        self.last_paired_offers.push(offer);
        while self.last_paired_offers.len() > MAX_SENT_PAIRED_OFFERS {
            self.last_paired_offers.remove(0);
        }
    }

    pub(crate) fn promote_paired_offers_for_replacement(&mut self) {
        let now = Instant::now();
        self.pending_replacement_targets
            .retain(|o| now.saturating_duration_since(o.created_at) <= PENDING_REPLACEMENT_TTL);
        if !self.last_paired_offers.is_empty() {
            let prev = std::mem::take(&mut self.last_paired_offers);
            self.pending_replacement_targets = prev
                .into_iter()
                .map(|o| PendingReplacementOffer {
                    prev_offer_id: o.offer_id,
                    peer_id: o.peer_id,
                    peer_name: o.peer_name,
                    created_at: now,
                })
                .collect();
        }
        self.preserving_paired_replacements = true;
    }

    pub(crate) fn has_pending_prompt(&self) -> bool {
        !self.incoming_queue.is_empty()
            || matches!(self.modal, Some(PairingModalState::HostConfirm { .. }))
    }

    pub(crate) fn cancel_pending_local_wifi(&mut self) {
        self.local_wifi_req_id = self.local_wifi_req_id.wrapping_add(1);
        self.local_wifi_connecting = false;
        self.local_wifi_rx = None;
    }

    pub(crate) fn restore_local_wifi(&mut self) {
        self.active_local_wifi_uses_custom_relay = false;
        self.active_local_wifi_relay_pass = None;
        if let Some(session) = self.active_local_wifi.take() {
            std::thread::spawn(move || {
                crate::local_wifi::restore_previous(&session);
            });
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.cancel_pending_local_wifi();
        self.active_local_wifi_uses_custom_relay = false;
        self.active_local_wifi_relay_pass = None;
        if let Some(session) = self.active_local_wifi.take() {
            // Join bounded on exit so the OS restores the previous Wi-Fi profile
            // before the process terminates.
            let handle = std::thread::spawn(move || {
                crate::local_wifi::restore_previous(&session);
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        self.mdns.take();
        if let Some(mgr) = self.manager.take() {
            mgr.shutdown();
        }
    }
}

pub(crate) fn paired_devices_path() -> Option<PathBuf> {
    Some(DataBeamApp::settings_file_path()?.with_file_name(PAIRED_DEVICES_FILE))
}

fn load_paired_store() -> (PairedDevicesStore, bool) {
    let Some(path) = paired_devices_path() else {
        return (PairedDevicesStore::default(), false);
    };
    let Some(parent) = path.parent() else {
        return (PairedDevicesStore::default(), false);
    };
    match secure_storage::read_encrypted_or_legacy_json::<PairedDevicesStore>(
        parent,
        &path,
        PAIRED_DEVICES_AAD,
    ) {
        Ok((mut store, was_legacy)) => {
            let mut dirty = was_legacy;
            if store.device_name.trim().is_empty() {
                store.device_name = default_device_name();
            }
            let now = unix_now_secs();
            if store.discovery_mode == DiscoveryMode::EveryoneOnLan
                && store.everyone_until_secs.is_none_or(|u| now >= u)
            {
                store.discovery_mode = DiscoveryMode::PairedOnly;
                store.everyone_until_secs = None;
                dirty = true;
            }
            if dirty {
                let _ = save_paired_store(&store);
            }
            (store, false)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (PairedDevicesStore::default(), false),
        Err(_) => (PairedDevicesStore::default(), true),
    }
}

fn save_paired_store(store: &PairedDevicesStore) -> std::io::Result<()> {
    let Some(path) = paired_devices_path() else { return Ok(()); };
    let Some(parent) = path.parent() else { return Ok(()); };
    secure_storage::write_encrypted_json_atomic(parent, parent, &path, store, PAIRED_DEVICES_AAD, true, false)
}

fn active_offer_engine(tool: SelectedTool) -> OfferEngine {
    match tool {
        SelectedTool::Croc => OfferEngine::Croc,
        SelectedTool::Sendme => OfferEngine::Sendme,
        SelectedTool::EazySendme => OfferEngine::EasySendMe,
    }
}

pub(crate) fn engine_to_selected_tool(engine: OfferEngine) -> SelectedTool {
    match engine {
        OfferEngine::Croc => SelectedTool::Croc,
        OfferEngine::Sendme => SelectedTool::Sendme,
        OfferEngine::EasySendMe => SelectedTool::EazySendme,
    }
}

fn paint_status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

fn free_space_ok_for_receive(dest: &Path, total_bytes: u64) -> bool {
    if total_bytes == 0 {
        return true;
    }
    let target = dest
        .ancestors()
        .find(|p| !p.as_os_str().is_empty() && p.exists())
        .unwrap_or(dest);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        extern "system" {
            fn GetDiskFreeSpaceExW(
                lpDirectoryName: *const u16,
                lpFreeBytesAvailableToCaller: *mut u64,
                lpTotalNumberOfBytes: *mut u64,
                lpTotalNumberOfFreeBytes: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut avail = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
        ok == 0 || avail >= total_bytes
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = CString::new(target.as_os_str().as_bytes()) else { return true; };
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0 {
            let block = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
            return (stat.f_bavail as u64).saturating_mul(block) >= total_bytes;
        }
        true
    }
}

fn peer_name_counts(peers: &[crate::pairing::identity::PairedPeer]) -> std::collections::HashMap<String, usize> {
    let mut counts = std::collections::HashMap::new();
    for peer in peers {
        *counts.entry(peer.display_name().trim().to_ascii_lowercase()).or_insert(0) += 1;
    }
    counts
}

fn disambiguated_peer_name(name: &str, id: &str, counts: &std::collections::HashMap<String, usize>) -> String {
    let key = name.trim().to_ascii_lowercase();
    if counts.get(&key).copied().unwrap_or(0) > 1 && id.len() >= 4 {
        format!("{name} ({})", &id[..4])
    } else {
        name.to_string()
    }
}

fn render_peer_buttons(ui: &mut egui::Ui, snapshot: &PairingSnapshot, store: &PairedDevicesStore, enabled: bool, is_basic: bool) -> Option<PendingOfferTarget> {
    let mut clicked = None;
    let mut shown = HashSet::new();
    let counts = peer_name_counts(&store.peers);
    for lp in &snapshot.lan_peers {
        let display = match &lp.paired_peer_id {
            Some(pid) => {
                if !shown.insert(pid.as_str()) {
                    continue;
                }
                let name = disambiguated_peer_name(&lp.display_name, pid, &counts);
                if is_basic { name } else { format!("{name} (LAN)") }
            }
            None => if is_basic { format!("{} (Not paired)", lp.display_name) } else { format!("{} (Unpaired LAN)", lp.display_name) },
        };
        if ui.add_enabled(enabled, egui::Button::new(display).small()).clicked() {
            clicked = Some(match &lp.paired_peer_id {
                Some(pid) => PendingOfferTarget::PairedPeer { peer_id: pid.clone(), name: lp.display_name.clone() },
                None => PendingOfferTarget::UnpairedLan { lan_key: lp.key.clone(), name: lp.display_name.clone() },
            });
        }
    }
    if store.wan_enabled {
        for peer in &store.peers {
            if shown.contains(peer.id.as_str()) {
                continue;
            }
            let name = disambiguated_peer_name(peer.display_name(), &peer.id, &counts);
            let label = if is_basic { name } else { format!("{name} (Remote)") };
            if ui.add_enabled(enabled, egui::Button::new(label).small()).clicked() {
                clicked = Some(PendingOfferTarget::PairedPeer { peer_id: peer.id.clone(), name: peer.display_name().to_owned() });
            }
        }
    }
    clicked
}

impl DataBeamApp {
    pub(crate) fn init_pairing(&mut self, ctx: &egui::Context) {
        let (store, blocked) = load_paired_store();
        self.pairing.store = store.clone();
        self.pairing.load_blocked = blocked;
        if blocked {
            self.show_toast("Could not read saved paired devices; existing file was preserved.".into(), WARNING);
            return;
        }
        match PairingManager::new(
            store.device_name,
            store.discovery_mode,
            store.everyone_until_secs,
            store.wan_enabled,
            store.peers,
        ) {
            Ok(mgr) => {
                let wake = ctx.clone();
                mgr.set_wake_callback(Arc::new(move || wake.request_repaint()));
                self.pairing.mdns = LanMdnsService::start(Arc::clone(&mgr));
                self.pairing.manager = Some(mgr);
                self.refresh_pairing_snapshot();
            }
            Err(err) => {
                self.pairing.status_note = Some(err);
                self.pairing.status_note_is_error = true;
            }
        }
    }

    fn persist_pairing_store(&self) -> Result<(), String> {
        if self.pairing.load_blocked {
            return Err("Paired devices storage could not be decrypted.".to_string());
        }
        save_paired_store(&self.pairing.store).map_err(|e| e.to_string())
    }

    fn sync_pairing_manager(&mut self) {
        if let Some(mgr) = self.pairing.manager.clone() {
            mgr.configure(
                self.pairing.store.device_name.clone(),
                self.pairing.store.discovery_mode,
                self.pairing.store.everyone_until_secs,
                self.pairing.store.wan_enabled,
                self.pairing.store.peers.clone(),
            );
        }
        if let Some(mdns) = &self.pairing.mdns {
            mdns.notify_config_changed();
        }
        self.refresh_pairing_snapshot();
    }

    fn refresh_pairing_snapshot(&mut self) {
        if let Some(mgr) = &self.pairing.manager {
            self.pairing.snapshot = Some(mgr.snapshot());
            self.pairing.last_snapshot_at = Some(Instant::now());
        }
    }

    pub(crate) fn poll_pairing(&mut self, ctx: &egui::Context) {
        self.prune_expired_incoming_offers();
        if let Some(rx) = self.pairing.local_wifi_rx.as_ref() {
            match rx.try_recv() {
                Ok((req_id, item, res)) => {
                    self.pairing.local_wifi_rx = None;
                    self.pairing.local_wifi_connecting = false;
                    let still_valid = req_id == self.pairing.local_wifi_req_id
                        && self
                            .pairing
                            .incoming_queue
                            .iter()
                            .any(|p| p.dedup_key() == item.dedup_key());
                    match res {
                        Ok(session) => {
                            if !still_valid || self.transfer_state == TransferState::Running || self.has_deferred_receive() {
                                std::thread::spawn(move || {
                                    crate::local_wifi::restore_previous(&session);
                                });
                                if still_valid {
                                    self.show_toast("Finish or stop the active transfer before accepting.".into(), WARNING);
                                }
                            } else {
                                self.pairing.active_local_wifi = Some(session);
                                self.pairing.active_local_wifi_uses_custom_relay =
                                    item.engine == OfferEngine::Croc && item.uses_custom_relay;
                                self.pairing.active_local_wifi_relay_pass =
                                    item.local_wifi.as_ref().and_then(|w| w.relay_pass.clone());
                                let outcome = self.accept_incoming_offer(item.clone(), false, false, None);
                                if outcome != OfferAcceptOutcome::Rejected {
                                    self.record_accepted_offer(&item);
                                    self.pairing.incoming_queue.retain(|p| p.dedup_key() != item.dedup_key());
                                } else {
                                    self.pairing.restore_local_wifi();
                                }
                            }
                        }
                        Err(err) => {
                            if still_valid {
                                let fallback_btn = if self.is_basic_mode() { "Use regular internet" } else { "Accept without hotspot" };
                                self.show_toast(format!("{err} You can still click {fallback_btn}."), WARNING);
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pairing.local_wifi_rx = None;
                    self.pairing.local_wifi_connecting = false;
                    let fallback_btn = if self.is_basic_mode() { "Use regular internet" } else { "Accept without hotspot" };
                    self.show_toast(format!("Direct Wi-Fi connection helper stopped unexpectedly. You can still click {fallback_btn}."), WARNING);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                }
            }
        }
        if !matches!(self.transfer_state, TransferState::Running)
            && !self.has_deferred_receive()
            && self.pairing.active_local_wifi.is_some()
        {
            self.pairing.restore_local_wifi();
        }
        if self.transfer_state == TransferState::Completed {
            self.pairing.clear_sent_paired_offers();
            self.pairing.active_paired_offer = None;
        }
        if matches!(self.transfer_state, TransferState::Failed(_)) {
            let failed_code = self.receive_code.clone();
            if !failed_code.is_empty() {
                self.pairing
                    .accepted_offer_keys
                    .retain(|(_, secret, _)| secret != &failed_code);
            }
        }
        let Some(mgr) = self.pairing.manager.as_ref() else { return; };
        let events = mgr.drain_events();
        for ev in events {
            self.handle_pairing_event(ev);
        }
        if self.pairing.last_snapshot_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
            self.refresh_pairing_snapshot();
        }
        if self.pairing.modal.is_some()
            || !self.pairing.incoming_queue.is_empty()
            || self.pairing.store.discovery_mode == DiscoveryMode::EveryoneOnLan
        {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        self.maybe_dispatch_pending_pairing_offer();
        self.maybe_dispatch_pending_replacement_offers();
    }

    fn prune_accepted_offer_keys(&mut self) {
        let now = Instant::now();
        self.pairing.accepted_offer_keys.retain(|(_, _, expires)| now < *expires);
        while self.pairing.accepted_offer_keys.len() > MAX_ACCEPTED_OFFER_KEYS {
            self.pairing.accepted_offer_keys.pop_front();
        }
    }

    fn record_accepted_offer(&mut self, prompt: &IncomingOfferPrompt) {
        let key = prompt.dedup_key();
        self.pairing.accepted_offer_keys.retain(|(k, _, _)| k != &key);
        self.pairing.accepted_offer_keys.push_back((
            key,
            prompt.secret_value.clone(),
            Instant::now() + ACCEPTED_OFFER_DEDUP_TTL,
        ));
        self.prune_accepted_offer_keys();
    }

    fn is_duplicate_or_recently_accepted_offer(&mut self, prompt: &IncomingOfferPrompt) -> bool {
        self.prune_accepted_offer_keys();
        let key = prompt.dedup_key();
        self.pairing.accepted_offer_keys.iter().any(|(k, _, _)| k == &key)
            || self.pairing.incoming_queue.iter().any(|p| p.dedup_key() == key)
    }

    fn prune_expired_incoming_offers(&mut self) {
        let before = self.pairing.incoming_queue.len();
        self.pairing
            .incoming_queue
            .retain(|p| p.received_at.elapsed() < INCOMING_OFFER_TTL);
        if self.pairing.incoming_queue.len() < before {
            self.show_toast("Incoming transfer offer expired.".into(), WARNING);
        }
    }

    fn handle_pairing_event(&mut self, ev: PairingEvent) {
        match ev {
            PairingEvent::PairingHostCodeReady { session_id, qr_code, expires_at_secs } => {
                if matches!(&self.pairing.modal, Some(PairingModalState::HostWaiting { session_id: cur, .. }) if cur == &session_id) {
                    self.pairing.modal = Some(PairingModalState::HostWaiting { session_id, qr_code: Some(qr_code), expires_at_secs });
                }
            }
            PairingEvent::PairingIncomingConfirm { session_id, peer_name, confirm_code } => {
                self.pairing.modal = Some(PairingModalState::HostConfirm { session_id, peer_name, confirm_code });
            }
            PairingEvent::PairingJoinConfirmCode { peer_name, confirm_code } => {
                self.pairing.modal = Some(PairingModalState::JoinConfirm { peer_name, confirm_code });
            }
            PairingEvent::PairingCompleted { peer } => {
                let peer_id = peer.id.clone();
                let original_name = peer.name.clone();
                let duplicate_hint = self.pairing.store.peers.iter().any(|existing| {
                    existing.id != peer_id
                        && existing.display_name().trim().to_lowercase()
                            == original_name.trim().to_lowercase()
                });
                self.pairing.store.peers.retain(|p| p.id != peer.id);
                self.pairing.store.peers.push(peer);
                let _ = self.persist_pairing_store();
                self.sync_pairing_manager();
                self.pairing.modal = Some(PairingModalState::SaveAs {
                    peer_id,
                    original_name,
                    nickname_input: String::new(),
                    error: None,
                    duplicate_hint,
                });
            }
            PairingEvent::PairingCancelled { reason } => {
                if let Some(PairingModalState::JoinEntry { code_input, .. }) = self.pairing.modal.take() {
                    self.pairing.modal = Some(PairingModalState::JoinEntry { code_input, error: Some(reason), connecting: false });
                } else {
                    self.pairing.modal = None;
                    self.show_toast(reason, WARNING);
                }
            }
            PairingEvent::PeerRevoked { peer_id } => {
                self.pairing.incoming_queue.retain(|p| p.peer_id.as_deref() != Some(peer_id.as_str()));
                let prefix = format!("{peer_id}|");
                self.pairing.accepted_offer_keys.retain(|(k, _, _)| !k.starts_with(&prefix));
                self.pairing.last_paired_offers.retain(|o| o.peer_id != peer_id);
                self.pairing.pending_replacement_targets.retain(|o| o.peer_id != peer_id);
                if self.pairing.active_paired_offer.as_ref().is_some_and(|a| a.peer_id == peer_id) {
                    self.pairing.active_paired_offer = None;
                }
                self.refresh_pairing_snapshot();
            }
            PairingEvent::WanPeerPromoted { peer_id, last_wan_used_secs } => {
                if let Some(p) = self.pairing.store.peers.iter_mut().find(|p| p.id == peer_id) {
                    if last_wan_used_secs > p.last_wan_used_secs {
                        p.last_wan_used_secs = last_wan_used_secs;
                        let _ = self.persist_pairing_store();
                    }
                }
                self.refresh_pairing_snapshot();
            }
            PairingEvent::PeerRxCounterUpdated { peer_id, last_rx_counter } => {
                if let Some(p) = self.pairing.store.peers.iter_mut().find(|p| p.id == peer_id) {
                    if last_rx_counter > p.last_rx_counter {
                        p.last_rx_counter = last_rx_counter;
                        let _ = self.persist_pairing_store();
                    }
                }
            }
            PairingEvent::PeerTxCounterUpdated { peer_id, last_tx_counter } => {
                if let Some(p) = self.pairing.store.peers.iter_mut().find(|p| p.id == peer_id) {
                    if last_tx_counter > p.last_tx_counter {
                        p.last_tx_counter = last_tx_counter;
                        let _ = self.persist_pairing_store();
                    }
                }
            }
            PairingEvent::OfferSendResult { target_label, ok, ack_status, used_wan, error, .. } => {
                let (msg, color) = if ok {
                    if self.is_basic_mode() {
                        (format!("Transfer request sent to {target_label}"), SUCCESS)
                    } else {
                        let path_tag = if used_wan { "Remote" } else { "LAN" };
                        let suffix = if ack_status == "auto_accepted" { " - auto-accepted" } else { "" };
                        (format!("Sent offer to {target_label} ({path_tag}){suffix}"), SUCCESS)
                    }
                } else {
                    (error.unwrap_or_else(|| format!("Could not reach {target_label}")), WARNING)
                };
                self.pairing.status_note = Some(msg.clone());
                self.pairing.status_note_is_error = !ok;
                self.show_toast(msg, color);
            }
            PairingEvent::DiscoveryAutoReverted => {
                self.pairing.store.discovery_mode = DiscoveryMode::PairedOnly;
                self.pairing.store.everyone_until_secs = None;
                let _ = self.persist_pairing_store();
                self.sync_pairing_manager();
                let msg = if self.is_basic_mode() {
                    "Nearby visibility reverted to My devices only."
                } else {
                    "LAN discovery reverted to Paired only."
                };
                self.show_toast(msg.into(), WARNING);
            }
            PairingEvent::Error { message } => {
                self.pairing.status_note = Some(message);
                self.pairing.status_note_is_error = true;
            }
            PairingEvent::IncomingOffer {
                offer_id, peer_id, peer_name, paired, auto_accept, engine, secret_value,
                summary, total_bytes, content_hash, replaces_offer_id, peer_vpn, uses_custom_relay, local_wifi, local_lan, ..
            } => {
                let mut prompt = IncomingOfferPrompt {
                    offer_id: offer_id.clone(),
                    replaces_offer_id,
                    is_replacement_prompt: false,
                    peer_id, peer_name, paired, engine, secret_value, summary,
                    total_bytes, content_hash, peer_vpn, uses_custom_relay,
                    local_wifi,
                    local_lan,
                    received_at: Instant::now(),
                };
                let needs_hotspot_join = prompt.local_wifi.as_ref().is_some_and(|w| {
                    self.pairing
                        .active_local_wifi
                        .as_ref()
                        .is_none_or(|s| s.hotspot_ssid != w.ssid || s.host_ip != w.host_ip)
                });
                let replace_transfer_active = !self.active_transfer_is_send()
                    && match &self.transfer_state {
                        TransferState::Running => true,
                        TransferState::Failed(msg) => msg != "Transfer cancelled",
                        _ => false,
                    };
                let replace_action = evaluate_offer_replacement(
                    self.pairing.active_paired_offer.as_ref(),
                    &prompt,
                    replace_transfer_active,
                    self.transfer_done_bytes.unwrap_or(0),
                    self.transfer_total_bytes.unwrap_or(0),
                    needs_hotspot_join,
                    self.pairing.local_wifi_connecting,
                );
                if let OfferReplaceAction::AutoReplace { same_engine } = replace_action {
                    if let Some(old_id) = prompt.replaces_offer_id.as_deref() {
                        self.pairing.incoming_queue.retain(|p| p.offer_id != old_id);
                    }
                    let msg = if same_engine {
                        "Sender restarted. Continuing..."
                    } else {
                        "Sender switched to a faster route. Restarting..."
                    };
                    let outcome = self.accept_incoming_offer(prompt.clone(), true, true, Some(msg));
                    let accepted = outcome != OfferAcceptOutcome::Rejected;
                    if auto_accept {
                        if let Some(mgr) = &self.pairing.manager {
                            mgr.resolve_auto_accept(&offer_id, accepted);
                        }
                    }
                    if accepted {
                        self.record_accepted_offer(&prompt);
                    } else {
                        prompt.is_replacement_prompt = true;
                        if self.pairing.incoming_queue.len() < 8
                            && !self.pairing.incoming_queue.iter().any(|p| p.offer_id == prompt.offer_id)
                        {
                            self.pairing.incoming_queue.push_back(prompt);
                        }
                    }
                    return;
                }
                if replace_action == OfferReplaceAction::PromptOnly && prompt.replaces_offer_id.is_some() {
                    prompt.is_replacement_prompt = true;
                }
                if self.is_duplicate_or_recently_accepted_offer(&prompt) {
                    if auto_accept {
                        if let Some(mgr) = &self.pairing.manager {
                            mgr.resolve_auto_accept(&offer_id, false);
                        }
                    }
                    return;
                }
                let browser_public_override = engine == OfferEngine::Croc
                    && self.custom_croc_relay().is_some()
                    && crate::browser_public_relay_override(&prompt.secret_value).is_some();
                let can_auto = !prompt.is_replacement_prompt
                    && auto_accept
                    && paired
                    && !needs_hotspot_join
                    && !self.pairing.local_wifi_connecting
                    && self.transfer_state != TransferState::Running
                    && !self.has_deferred_receive()
                    && !(engine == OfferEngine::Croc && uses_custom_relay)
                    && !browser_public_override;
                let mut did_auto = false;
                if can_auto {
                    let dest = self.effective_native_receive_folder().unwrap_or_else(|| PathBuf::from("."));
                    if free_space_ok_for_receive(&dest, total_bytes) {
                        did_auto = self.accept_incoming_offer(prompt.clone(), true, false, None) != OfferAcceptOutcome::Rejected;
                    } else {
                        self.show_toast("Auto-accept skipped: insufficient free disk space.".into(), WARNING);
                    }
                }
                if auto_accept {
                    if let Some(mgr) = &self.pairing.manager {
                        mgr.resolve_auto_accept(&offer_id, did_auto);
                    }
                }
                if did_auto {
                    self.record_accepted_offer(&prompt);
                } else if self.pairing.incoming_queue.len() < 8 {
                    self.pairing.incoming_queue.push_back(prompt);
                }
            }
        }
    }

    pub(crate) fn current_offer_draft(&self) -> Option<OfferDraft> {
        if self.transfer_state != TransferState::Running {
            return None;
        }
        let code = self.transfer_code.clone()?;
        if self.selected_tool == SelectedTool::Croc && (self.transfer_phase == TransferPhase::Preparing || self.croc_browser_send) {
            return None;
        }
        if self.selected_tool == SelectedTool::EazySendme && self.eazysendme_ticket.is_none() {
            return None;
        }
        let is_text = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        let summary = if is_text {
            "Text message".into()
        } else {
            let paths: Vec<_> = self.send_items.iter().map(|i| i.path.clone()).collect();
            Self::send_payload_title(&paths, None)
        };
        let content_hash = match self.selected_tool {
            SelectedTool::Sendme => crate::backend::native_ticket_to_hex_hash(&code),
            SelectedTool::EazySendme => self.eazysendme_ticket.as_deref().and_then(crate::backend::native_ticket_to_hex_hash),
            SelectedTool::Croc if is_text => {
                use sha2::{Digest, Sha256};
                Some(hex_encode(&Sha256::digest(self.croc_text_value.trim().as_bytes())))
            }
            SelectedTool::Croc => None,
        };
        Some(OfferDraft {
            offer_id: generate_random_id_hex(),
            engine: active_offer_engine(self.selected_tool),
            is_text,
            secret_value: code,
            summary,
            total_bytes: if is_text {
                self.croc_text_value.trim().len() as u64
            } else {
                self.transfer_total_bytes.unwrap_or_else(|| self.total_size())
            },
            item_count: if is_text { 1 } else { self.send_items.len().min(u32::MAX as usize) as u32 },
            content_hash,
            replaces_offer_id: None,
            peer_vpn: self.vpn_detected,
            uses_custom_relay: self.selected_tool == SelectedTool::Croc
                && !self.active_transfer_local_only
                && !self.croc_browser_send
                && self.custom_croc_relay().is_some(),
            local_wifi: None,
            local_lan: (self.selected_tool == SelectedTool::Croc
                && self.active_transfer_local_only
                && !self.croc_browser_send)
                .then(|| {
                    crate::pairing::transport::local_lan_ips()
                        .into_iter()
                        .find(|ip| ip.is_ipv4())
                        .map(|ip| crate::pairing::protocol::LocalLanInfo {
                            host_ip: ip.to_string(),
                        })
                })
                .flatten(),
        })
    }

    pub(crate) fn maybe_dispatch_pending_pairing_offer(&mut self) {
        if self.transfer_state != TransferState::Running || !self.active_transfer_is_send() {
            if self.transfer_state != TransferState::Running && self.pending_offline_lan.is_none() {
                self.pairing.dispatched_offer_for_code = None;
                self.pairing.pending_offer_target = None;
            }
            return;
        }
        let Some(target) = self.pairing.pending_offer_target.clone() else { return; };
        let Some(draft) = self.current_offer_draft() else { return; };
        if self.pairing.dispatched_offer_for_code.as_deref() == Some(draft.secret_value.as_str()) {
            return;
        }
        self.pairing.dispatched_offer_for_code = Some(draft.secret_value.clone());
        self.pairing.pending_offer_target = None;
        self.dispatch_offer_to_target(target, draft);
    }

    fn maybe_dispatch_pending_replacement_offers(&mut self) {
        if self.pairing.pending_replacement_targets.is_empty() {
            return;
        }
        let now = Instant::now();
        self.pairing
            .pending_replacement_targets
            .retain(|o| now.saturating_duration_since(o.created_at) <= PENDING_REPLACEMENT_TTL);
        if self.pairing.pending_replacement_targets.is_empty() {
            return;
        }
        if self.transfer_state != TransferState::Running || !self.active_transfer_is_send() {
            return;
        }
        let Some(base_draft) = self.current_offer_draft() else { return; };
        if base_draft.engine == OfferEngine::Croc && base_draft.uses_custom_relay {
            self.pairing.pending_replacement_targets.clear();
            return;
        }
        let targets = std::mem::take(&mut self.pairing.pending_replacement_targets);
        for target in targets {
            let mut draft = base_draft.clone();
            draft.offer_id = generate_random_id_hex();
            draft.replaces_offer_id = Some(target.prev_offer_id);
            self.dispatch_offer_to_target(
                PendingOfferTarget::PairedPeer {
                    peer_id: target.peer_id,
                    name: target.peer_name,
                },
                draft,
            );
        }
    }

    fn dispatch_offer_to_target(&mut self, target: PendingOfferTarget, mut draft: OfferDraft) {
        let Some(mgr) = self.pairing.manager.clone() else {
            self.show_toast("Paired devices service is not running.".into(), WARNING);
            return;
        };
        if let PendingOfferTarget::PairedPeer { peer_id, .. } = &target {
            if draft.replaces_offer_id.is_none() {
                if let Some(prev) = self
                    .pairing
                    .last_paired_offers
                    .iter()
                    .find(|o| o.peer_id == *peer_id && o.secret_value == draft.secret_value)
                {
                    draft.offer_id = prev.offer_id.clone();
                }
            }
        }
        let offer_id = draft.offer_id.clone();
        let secret_value = draft.secret_value.clone();
        let paired_target = match &target {
            PendingOfferTarget::PairedPeer { peer_id, name } => Some((peer_id.clone(), name.clone())),
            PendingOfferTarget::UnpairedLan { .. } => None,
        };
        let (res, name) = match target {
            PendingOfferTarget::PairedPeer { peer_id, name } => (mgr.send_offer_to_peer(peer_id, draft), name),
            PendingOfferTarget::UnpairedLan { lan_key, name } => (mgr.send_offer_to_lan_peer(lan_key, draft), name),
        };
        match res {
            Ok(_) => {
                if let Some((peer_id, peer_name)) = paired_target {
                    self.pairing.record_sent_paired_offer(SentPairedOffer {
                        offer_id,
                        peer_id,
                        peer_name,
                        secret_value,
                    });
                }
                self.show_toast(format!("Sending offer to {name}..."), WARNING);
            }
            Err(err) => self.show_toast(err, WARNING),
        }
    }

    pub(crate) fn has_deferred_receive(&self) -> bool {
        matches!(
            self.pending_after_aged_cleanup,
            Some(
                PendingAfterAgedCleanup::StartReceive { .. }
                    | PendingAfterAgedCleanup::StartEasySendMe { .. }
                    | PendingAfterAgedCleanup::ResumeCrocHistory(_)
            )
        )
    }

    fn accept_incoming_offer(
        &mut self,
        prompt: IncomingOfferPrompt,
        auto: bool,
        replacing: bool,
        toast_override: Option<&str>,
    ) -> OfferAcceptOutcome {
        if !replacing && (self.transfer_state == TransferState::Running || self.has_deferred_receive()) {
            self.show_toast("Finish or stop the active transfer first.".into(), WARNING);
            return OfferAcceptOutcome::Rejected;
        }
        let target_tool = engine_to_selected_tool(prompt.engine);
        let is_replacement = replacing || prompt.replaces_offer_id.is_some();
        if replacing {
            let allow_lan_croc = self.allows_offline_lan_croc(target_tool, false)
                || self.allows_offline_hotspot_croc(target_tool, false)
                || (prompt.engine == OfferEngine::Croc && prompt.local_lan.is_some())
                || (prompt.engine == OfferEngine::Sendme
                    && crate::backend::native_is_direct_lan_ticket(&prompt.secret_value));
            let needs_croc = matches!(prompt.engine, OfferEngine::Croc | OfferEngine::EasySendMe);
            if !self.check_not_updating_and_online(false, allow_lan_croc, target_tool, true)
                || !self.ensure_croc_not_updating(needs_croc, true)
            {
                return OfferAcceptOutcome::Rejected;
            }
        }
        if is_replacement && prompt.engine == OfferEngine::EasySendMe {
            let easy_key = new_easy_sendme_code(prompt.secret_value.trim());
            if self.eazysendme_code_ticket_map.remove(&easy_key).is_some() {
                self.mark_settings_dirty();
            }
        }
        let tracked = if prompt.paired {
            prompt
                .peer_id
                .clone()
                .filter(|s| !s.is_empty())
                .map(|peer_id| ActivePairedOffer {
                    offer_id: prompt.offer_id.clone(),
                    peer_id,
                    engine: prompt.engine,
                    secret_value: prompt.secret_value.trim().to_owned(),
                    content_hash: prompt.content_hash.clone(),
                    summary: prompt.summary.clone(),
                    total_bytes: prompt.total_bytes,
                })
        } else {
            None
        };
        self.pairing.replacing_incoming_offer = replacing;
        self.switch_tool(target_tool);
        self.croc_browser_send = false;
        self.reset_transfer();
        self.view = AppView::Receive;
        self.receive_code = prompt.secret_value;
        self.peer_vpn_detected = prompt.peer_vpn;
        self.offline_lan_receive_ip = None;
        self.offline_lan_once = false;
        if prompt.engine == OfferEngine::Croc {
            if let Some(wifi) = prompt.local_wifi.as_ref() {
                if self
                    .pairing
                    .active_local_wifi
                    .as_ref()
                    .is_some_and(|s| s.hotspot_ssid == wifi.ssid && s.host_ip == wifi.host_ip)
                {
                    self.pairing.active_local_wifi_uses_custom_relay = prompt.uses_custom_relay;
                    self.pairing.active_local_wifi_relay_pass = wifi.relay_pass.clone();
                }
            } else if let Some(lan) = prompt.local_lan.as_ref() {
                self.offline_lan_receive_ip = Some(lan.host_ip.clone());
            }
        } else if prompt.engine == OfferEngine::Sendme
            && crate::backend::native_is_direct_lan_ticket(&self.receive_code)
        {
            self.offline_lan_once = true;
        }
        self.pairing.pending_active_paired_offer = tracked.clone();
        self.start_receive_inner(false, None, false, prompt.peer_vpn);
        if self.transfer_state == TransferState::Running {
            self.pairing.pending_active_paired_offer = None;
            if let Some(mut offer) = tracked {
                offer.secret_value = self.receive_code.trim().to_owned();
                self.pairing.active_paired_offer = Some(offer);
            }
            if let Some(msg) = toast_override {
                self.show_toast(msg.to_string(), SUCCESS);
            } else if auto {
                self.show_toast(format!("Auto-accepted {} from {}", prompt.summary, prompt.peer_name), SUCCESS);
            }
            OfferAcceptOutcome::Started
        } else if self.has_deferred_receive() {
            OfferAcceptOutcome::Deferred
        } else {
            self.pairing.pending_active_paired_offer = None;
            OfferAcceptOutcome::Rejected
        }
    }

    pub(crate) fn start_host_modal(&mut self, ctx: &egui::Context) {
        if let Some(mgr) = self.pairing.manager.clone() {
            match mgr.start_pairing_host() {
                Ok(session_id) => {
                    self.pairing.modal = Some(PairingModalState::HostWaiting {
                        session_id,
                        qr_code: None,
                        expires_at_secs: unix_now_secs() + 180,
                    });
                    ctx.request_repaint();
                }
                Err(err) => self.show_toast(err, WARNING),
            }
        }
    }

    pub(crate) fn open_pairing_join_modal(&mut self) {
        self.pairing.modal = Some(PairingModalState::JoinEntry {
            code_input: String::new(),
            error: None,
            connecting: false,
        });
    }

    // ── Settings UI ──────────────────────────────────────────────────

    pub(crate) fn apply_discovery_mode_change(&mut self, prev_mode: DiscoveryMode) {
        if prev_mode != self.pairing.store.discovery_mode {
            self.pairing.store.everyone_until_secs = (self.pairing.store.discovery_mode == DiscoveryMode::EveryoneOnLan)
                .then(|| unix_now_secs().saturating_add(EVERYONE_ON_LAN_TTL_SECS));
            let _ = self.persist_pairing_store();
            self.sync_pairing_manager();
        }
    }

    pub(crate) fn render_discovery_warning(&self, ui: &mut egui::Ui) {
        if self.pairing.load_blocked || self.pairing.store.discovery_mode != DiscoveryMode::EveryoneOnLan {
            return;
        }
        let p = Palette::for_ui(ui);
        let rem = self.pairing.snapshot.as_ref().map(|s| s.everyone_remaining_secs).unwrap_or(0);
        ui.add_space(4.0);
        let target_label = if self.is_basic_mode() { "My devices only" } else { "Paired only" };
        ui.label(
            RichText::new(format!(
                "Unsafe on public Wi-Fi - use only around trusted people. Unpaired devices always require Accept/Decline. Auto-reverts to {target_label} in {}:{:02}.",
                rem / 60, rem % 60
            ))
            .size(10.5)
            .color(p.warning_text),
        );
    }

    pub(crate) fn render_discovery_pill(&mut self, ui: &mut egui::Ui) {
        if self.pairing.load_blocked {
            return;
        }
        let prev_mode = self.pairing.store.discovery_mode;
        let is_everyone = prev_mode == DiscoveryMode::EveryoneOnLan;
        let label = match prev_mode {
            DiscoveryMode::Off => "Discovery: Off".to_owned(),
            DiscoveryMode::PairedOnly => "Discovery: Paired only".to_owned(),
            DiscoveryMode::EveryoneOnLan => {
                let rem = self.pairing.snapshot.as_ref().map(|s| s.everyone_remaining_secs).unwrap_or(0);
                format!("Everyone on LAN ({}:{:02})", rem / 60, rem % 60)
            }
        };
        let icon = if is_everyone { widgets::UiIcon::Radar } else { widgets::UiIcon::Devices };
        let tone = if is_everyone { SemanticTone::Warning } else { SemanticTone::Secondary };
        let popup_id = ui.make_persistent_id("quick_discovery_mode_popup");
        let resp = widgets::dropdown_pill(ui, &label, icon, tone)
            .on_hover_text("Control which nearby LAN devices can discover this PC");
        if resp.clicked() {
            ui.memory_mut(|mem| mem.toggle_popup(popup_id));
        }
        egui::popup::popup_below_widget(
            ui,
            popup_id,
            &resp,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.set_min_width(235.0);
                for mode in DiscoveryMode::ALL {
                    ui.selectable_value(&mut self.pairing.store.discovery_mode, mode, mode.label());
                }
            },
        );
        self.apply_discovery_mode_change(prev_mode);
    }

    pub(crate) fn render_discovery_mode_control(&mut self, ui: &mut egui::Ui) {
        if self.pairing.load_blocked {
            return;
        }
        let p = Palette::for_ui(ui);
        let prev_mode = self.pairing.store.discovery_mode;
        let is_everyone = prev_mode == DiscoveryMode::EveryoneOnLan;
        widgets::horizontal_center_row(ui, 30.0, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(15.0, 15.0), egui::Sense::hover());
            let icon = if is_everyone { widgets::UiIcon::Radar } else { widgets::UiIcon::Devices };
            let icon_color = if is_everyone { p.warning_text } else { p.text_secondary };
            widgets::paint_icon(ui.painter(), rect, icon, icon_color);
            ui.label(
                RichText::new("Discovery mode")
                    .size(12.0)
                    .color(if is_everyone { p.warning_text } else { p.text_primary }),
            );
            egui::ComboBox::from_id_salt("settings_discovery_mode")
                .selected_text(prev_mode.label())
                .show_ui(ui, |ui| {
                    for mode in DiscoveryMode::ALL {
                        ui.selectable_value(&mut self.pairing.store.discovery_mode, mode, mode.label());
                    }
                });
        });
        self.apply_discovery_mode_change(prev_mode);
        self.render_discovery_warning(ui);
    }

    pub(crate) fn show_pairing_settings_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = Palette::for_ui(ui);
        let is_basic = self.is_basic_mode();
        egui::CollapsingHeader::new(if is_basic { "My devices" } else { "Paired devices" }).default_open(false).show(ui, |ui| {
            if self.pairing.load_blocked {
                ui.label(RichText::new("Paired devices storage could not be decrypted. Existing file preserved.").size(11.0).color(p.warning_text));
                return;
            }
            let mut changed = false;
            if !is_basic {
                widgets::horizontal_center_row(ui, 24.0, |ui| {
                    ui.label("Device name");
                    let resp = ui.add(egui::TextEdit::singleline(&mut self.pairing.store.device_name).desired_width(200.0).hint_text("My PC"));
                    if resp.lost_focus() {
                        let clean = sanitize_display_text(&self.pairing.store.device_name, MAX_NAME_CHARS);
                        self.pairing.store.device_name = if clean.is_empty() { default_device_name() } else { clean };
                        changed = true;
                    }
                });

                self.render_discovery_mode_control(ui);

                let prev_wan = self.pairing.store.wan_enabled;
                widgets::checkbox(
                    ui,
                    &mut self.pairing.store.wan_enabled,
                    "Allow remote discovery (up to 10 active slots)",
                    ACCENT_BLUE,
                )
                .on_hover_text("When off, Paired Devices stays strictly LAN-only with zero relay or Pkarr traffic. Uses per-pair daily rotating keys.");
                if prev_wan != self.pairing.store.wan_enabled {
                    changed = true;
                }
                ui.label(RichText::new("Find paired devices over the internet (pinned + most recently used). No global device ID is stored.").size(10.5).color(p.text_muted));
                if changed {
                    let _ = self.persist_pairing_store();
                    self.sync_pairing_manager();
                }
            }

            ui.add_space(6.0);
            let mut open_host = false;
            ui.horizontal_wrapped(|ui| {
                if widgets::tone_button(ui, if is_basic { "Add a device" } else { "Pair new device" }, Some(widgets::UiIcon::Qr), theme::SemanticTone::Info, widgets::ButtonSize::Small).clicked() { open_host = true; }
                if widgets::tone_button(ui, if is_basic { "Enter code" } else { "Enter pairing code" }, Some(widgets::UiIcon::Scan), theme::SemanticTone::Secondary, widgets::ButtonSize::Small).clicked() {
                    self.pairing.modal = Some(PairingModalState::JoinEntry { code_input: String::new(), error: None, connecting: false });
                }
                if !is_basic && !self.pairing.store.peers.is_empty()
                    && widgets::tone_button(ui, "Reset all pairings", Some(widgets::UiIcon::Trash), theme::SemanticTone::Destructive, widgets::ButtonSize::Small).clicked()
                {
                    self.pairing.reset_confirm_open = true;
                }
            });
            if open_host {
                self.start_host_modal(ctx);
            }

            ui.add_space(6.0);
            if self.pairing.store.peers.is_empty() {
                ui.label(RichText::new(if is_basic { "No devices added yet." } else { "No paired devices yet." }).size(11.0).color(p.text_muted));
            } else {
                let wan_slot_ids: HashSet<String> = select_wan_listener_peers(&self.pairing.store.peers, MAX_WAN_LISTENER_SLOTS)
                    .into_iter().map(|peer| peer.id).collect();
                let pinned_count = self.pairing.store.peers.iter().filter(|peer| peer.pinned).count();
                let mut revoke_id = None;
                let mut peer_changed = false;

                let peer_count = self.pairing.store.peers.len();
                if !is_basic && self.pairing.store.wan_enabled && peer_count > 0 {
                    ui.label(RichText::new("Pin keeps a device in the 10 active remote slots.").size(10.5).color(p.text_muted));
                    ui.add_space(2.0);
                }
                let name_counts = peer_name_counts(&self.pairing.store.peers);
                let peer_snapshot_for_validation: Vec<crate::pairing::identity::PairedPeer> = self.pairing.store.peers.clone();
                let mut saved_nickname = None;
                let mut prev_nickname: Option<(String, Option<String>)> = None;
                for peer in &mut self.pairing.store.peers {
                    let on_lan = self.pairing.snapshot.as_ref().is_some_and(|s| {
                        s.lan_peers.iter().any(|lp| lp.paired_peer_id.as_deref() == Some(peer.id.as_str()))
                    });
                    let on_wan_slot = self.pairing.store.wan_enabled && wan_slot_ids.contains(&peer.id);
                    let display_name = disambiguated_peer_name(peer.display_name(), &peer.id, &name_counts);
                    let has_nickname = peer.nickname.as_deref().is_some_and(|n| !n.trim().is_empty() && n != peer.name);
                    let (badge_label, badge_tone) = if on_lan {
                        ("LAN", theme::SemanticTone::Success)
                    } else if on_wan_slot {
                        ("Remote", theme::SemanticTone::Info)
                    } else {
                        ("Paired", theme::SemanticTone::Secondary)
                    };
                    let dot = if on_lan { p.success_text } else if on_wan_slot { SENDME_COLOR } else { p.text_muted };
                    ui.group(|ui| {
                        widgets::horizontal_center_row(ui, 27.0, |ui| {
                            paint_status_dot(ui, dot);
                            ui.add(egui::Label::new(RichText::new(&display_name).strong()).truncate());
                            if !is_basic {
                                let tc = p.tone(badge_tone);
                                egui::Frame::NONE
                                    .fill(tc.fill)
                                    .stroke(egui::Stroke::new(1.0_f32, tc.border))
                                    .corner_radius(PILL_ROUNDING)
                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(badge_label).size(10.0).strong().color(tc.text));
                                    });
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if widgets::tone_button(ui, if is_basic { "Remove" } else { "Unpair" }, Some(widgets::UiIcon::Trash), theme::SemanticTone::Destructive, widgets::ButtonSize::Small).clicked() {
                                    revoke_id = Some(peer.id.clone());
                                }
                                if widgets::tone_button(ui, "Rename", None, theme::SemanticTone::Ghost, widgets::ButtonSize::Small).clicked() {
                                    if self.pairing.rename_peer_id.as_deref() == Some(peer.id.as_str()) {
                                        self.pairing.rename_peer_id = None;
                                        self.pairing.rename_error = None;
                                    } else {
                                        self.pairing.rename_peer_id = Some(peer.id.clone());
                                        self.pairing.rename_input = peer.nickname.clone().unwrap_or_default();
                                        self.pairing.rename_error = None;
                                    }
                                }
                            });
                        });
                        if has_nickname {
                            ui.label(RichText::new(format!("Original: {}", peer.name)).size(10.5).color(p.text_muted));
                        }
                        if self.pairing.rename_peer_id.as_deref() == Some(peer.id.as_str()) {
                            ui.add_space(4.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.pairing.rename_input)
                                    .hint_text(format!("Nickname (original: {})", peer.name))
                                    .desired_width(ui.available_width().min(260.0)),
                            );
                            let live = crate::pairing::identity::validate_peer_nickname(
                                &peer_snapshot_for_validation,
                                &peer.id,
                                &self.pairing.rename_input,
                            );
                            if let Err(err) = &live {
                                ui.label(RichText::new(err).size(10.5).color(p.warning_text));
                            } else if let Some(err) = &self.pairing.rename_error {
                                ui.label(RichText::new(err).size(10.5).color(p.warning_text));
                            }
                            let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled_ui(live.is_ok(), |ui| {
                                        widgets::tone_button(ui, "Save", Some(widgets::UiIcon::Check), theme::SemanticTone::Primary, widgets::ButtonSize::Small)
                                    })
                                    .inner
                                    .clicked()
                                    || (enter_pressed && live.is_ok())
                                {
                                    match live {
                                        Ok(next_nick) => {
                                            prev_nickname = Some((peer.id.clone(), peer.nickname.clone()));
                                            peer.nickname = next_nick.clone();
                                            saved_nickname = Some(next_nick.unwrap_or_else(|| peer.name.clone()));
                                            peer_changed = true;
                                        }
                                        Err(err) => self.pairing.rename_error = Some(err),
                                    }
                                }
                                if has_nickname && widgets::tone_button(ui, "Reset", None, theme::SemanticTone::Ghost, widgets::ButtonSize::Small).clicked() {
                                    prev_nickname = Some((peer.id.clone(), peer.nickname.clone()));
                                    peer.nickname = None;
                                    saved_nickname = Some(peer.name.clone());
                                    peer_changed = true;
                                }
                                if widgets::tone_button(ui, "Cancel", None, theme::SemanticTone::Ghost, widgets::ButtonSize::Small).clicked() {
                                    self.pairing.rename_peer_id = None;
                                    self.pairing.rename_error = None;
                                }
                            });
                        }
                        ui.add_space(4.0);
                        widgets::horizontal_center_row(ui, 27.0, |ui| {
                            let is_auto = peer.policy == PeerPolicy::AutoAccept;
                            if widgets::toggle_switch(ui, is_auto, if is_basic { "Always accept" } else { "Auto-accept" })
                                .on_hover_text(if is_auto { "On: accepts incoming files automatically" } else { "Off: asks before receiving files" })
                                .clicked()
                            {
                                peer.policy = if is_auto { PeerPolicy::Ask } else { PeerPolicy::AutoAccept };
                                peer_changed = true;
                            }
                            if !is_basic && self.pairing.store.wan_enabled {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let label = if peer.pinned { "Pinned" } else { "Pin" };
                                    let tone = if peer.pinned { theme::SemanticTone::Info } else { theme::SemanticTone::Ghost };
                                    if widgets::tone_button(ui, label, Some(widgets::UiIcon::Pin), tone, widgets::ButtonSize::Small).clicked() {
                                        if !peer.pinned && pinned_count >= MAX_WAN_LISTENER_SLOTS {
                                            self.pairing.status_note = Some(format!("Maximum {MAX_WAN_LISTENER_SLOTS} pinned remote devices reached."));
                                        } else {
                                            peer.pinned = !peer.pinned;
                                            peer_changed = true;
                                        }
                                    }
                                });
                            }
                        });
                    });
                }
                if let Some(id) = revoke_id {
                    if self.pairing.rename_peer_id.as_deref() == Some(id.as_str()) {
                        self.pairing.rename_peer_id = None;
                        self.pairing.rename_error = None;
                    }
                    self.pairing.store.peers.retain(|peer| peer.id != id);
                    let _ = self.persist_pairing_store();
                    if let Some(mgr) = self.pairing.manager.clone() { mgr.revoke_peer(&id); }
                    self.refresh_pairing_snapshot();
                    self.show_toast(if is_basic { "Device removed.".into() } else { "Device unpaired and key revoked.".into() }, WARNING);
                } else if peer_changed {
                    match self.persist_pairing_store() {
                        Ok(()) => {
                            self.sync_pairing_manager();
                            if let Some(display) = saved_nickname {
                                self.pairing.rename_peer_id = None;
                                self.pairing.rename_error = None;
                                self.show_toast(format!("Saved as {display}"), SUCCESS);
                            }
                        }
                        Err(err) => {
                            if let Some((pid, old_nick)) = prev_nickname {
                                if let Some(p) = self.pairing.store.peers.iter_mut().find(|p| p.id == pid) {
                                    p.nickname = old_nick;
                                }
                            }
                            if saved_nickname.is_some() {
                                self.pairing.rename_error = Some(err.clone());
                            }
                            self.show_toast(err, ERROR);
                        }
                    }
                }
            }
            if !is_basic || self.pairing.status_note_is_error {
                if let Some(note) = &self.pairing.status_note {
                    let note_color = if self.pairing.status_note_is_error { p.warning_text } else { p.text_muted };
                    ui.label(RichText::new(note).size(10.5).color(note_color));
                }
            }
        });
    }

    // ── Send Screen Peer Picker ──────────────────────────────────────

    pub(crate) fn send_code_valid(&self) -> bool {
        let croc_ok = |s: &str| {
            let t = s.trim();
            t.is_empty() || (t.chars().count() >= 7 && !t.to_ascii_lowercase().ends_with("-esm"))
        };
        let esm_ok = |s: &str| {
            let t = s.trim();
            t.is_empty() || easy_sendme_code(&new_easy_sendme_code(t)).is_some()
        };
        if self.is_basic_mode() {
            if !self.basic_custom_code_expanded
                || self.croc_browser_send
                || self.selected_tool == SelectedTool::Sendme
            {
                true
            } else if self.selected_tool == SelectedTool::Croc {
                croc_ok(&self.croc_custom_code)
            } else {
                esm_ok(&self.eazysendme_custom_code)
            }
        } else if self.selected_tool == SelectedTool::EazySendme {
            self.eazysendme_random_code || esm_ok(&self.eazysendme_custom_code)
        } else if self.selected_tool == SelectedTool::Croc && !self.croc_browser_send && self.croc_use_custom_code {
            croc_ok(&self.croc_custom_code)
        } else {
            true
        }
    }

    pub(crate) fn show_pairing_send_bar(&mut self, ui: &mut egui::Ui) {
        if self.pairing.store.discovery_mode == DiscoveryMode::Off
            || self.transfer_state != TransferState::Idle
            || (self.selected_tool == SelectedTool::Croc && self.croc_browser_send)
        {
            return;
        }
        let Some(snapshot) = self.pairing.snapshot.as_ref() else { return; };
        let is_empty = snapshot.lan_peers.is_empty()
            && (!self.pairing.store.wan_enabled || self.pairing.store.peers.is_empty());
        if is_empty && self.pairing.store.discovery_mode != DiscoveryMode::EveryoneOnLan {
            return;
        }
        let p = Palette::for_ui(ui);
        let code_valid = self.send_code_valid();
        let can_send = code_valid && if self.selected_tool == SelectedTool::Croc && self.croc_text_mode {
            !self.croc_text_value.trim().is_empty()
        } else {
            !self.send_items.is_empty()
        };
        let is_basic = self.is_basic_mode();
        let mut clicked_target = None;
        let mut open_pair = false;
        card_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Send to device").strong().size(12.0).color(p.text_primary));
                if !is_basic {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if tone_button(ui, "Pair", Some(UiIcon::Qr), SemanticTone::Info, ButtonSize::Small).clicked() { open_pair = true; }
                    });
                }
            });
            ui.add_space(4.0);
            if is_empty {
                ui.label(
                    RichText::new(if is_basic { "Looking for nearby devices..." } else { "Listening for nearby devices on LAN..." })
                        .size(11.0)
                        .color(p.text_muted),
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    clicked_target = render_peer_buttons(ui, snapshot, &self.pairing.store, can_send, is_basic);
                });
                if !can_send {
                    let hint = if !code_valid {
                        if is_basic { "Use at least 7 characters for the custom code." }
                        else { "Fix the custom code before sending to a device." }
                    } else if is_basic {
                        "Add files or text first to send to a device."
                    } else {
                        "Select files or enter text first, then click a device to send directly."
                    };
                    ui.label(RichText::new(hint).size(10.0).color(p.text_muted));
                } else if is_basic {
                    ui.label(RichText::new("Open DataBeam on the other device to receive.").size(10.0).color(p.text_muted));
                }
            }
        });
        ui.add_space(6.0);
        if open_pair {
            let ctx = ui.ctx().clone();
            self.start_host_modal(&ctx);
        }
        if let Some(target) = clicked_target {
            self.pairing.pending_offer_target = Some(target);
            self.pairing.dispatched_offer_for_code = None;
            self.start_send(false);
            if self.transfer_state != TransferState::Running && self.pending_offline_lan.is_none() {
                self.pairing.pending_offer_target = None;
            }
        }
    }

    pub(crate) fn show_pairing_active_send_row(&mut self, ui: &mut egui::Ui) {
        if self.pairing.store.discovery_mode == DiscoveryMode::Off {
            return;
        }
        let Some(draft) = self.current_offer_draft() else { return; };
        let Some(snapshot) = self.pairing.snapshot.as_ref() else { return; };
        if self.pairing.store.peers.is_empty() && snapshot.lan_peers.is_empty() {
            return;
        }
        let mut clicked = None;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(if self.is_basic_mode() { "Also send to:" } else { "Offer to:" }).size(11.0).color(Palette::for_ui(ui).text_muted));
            clicked = render_peer_buttons(ui, snapshot, &self.pairing.store, true, self.is_basic_mode());
        });
        if let Some(target) = clicked {
            self.dispatch_offer_to_target(target, draft);
        }
    }

    // ── Modals ───────────────────────────────────────────────────────

    pub(crate) fn render_pairing_modals(&mut self, ctx: &egui::Context) {
        self.render_pairing_modal(ctx);
        self.render_pairing_reset_confirm(ctx);
        self.render_incoming_offer_modal(ctx);
    }

    fn render_pairing_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.pairing.modal.take() else { return; };
        let mut open = true;
        let mut close_and_cancel = false;
        let mut switch_to_join = false;
        let mut confirm_decision = None;
        let mut start_join = None;
        let mut save_as_action: Option<(String, String, Option<String>)> = None;
        let mut copy_pairing_code: Option<String> = None;
        let p = Palette::for_ctx(ctx);
        let max_modal_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 380.0);
        let max_modal_h = (ctx.screen_rect().height() - 48.0).max(220.0);
        let qr_size = ((ctx.screen_rect().height() - 180.0).max(160.0)).min(260.0).min(max_modal_w - 32.0);
        let window_title = if matches!(modal, PairingModalState::SaveAs { .. }) { "Device paired" } else { "Pair device" };
        let peers_snapshot = self.pairing.store.peers.clone();

        egui::Window::new(window_title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(max_modal_w.min(360.0))
            .max_width(max_modal_w)
            .max_height(max_modal_h)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match &mut modal {
                    PairingModalState::HostWaiting { qr_code, expires_at_secs, .. } => {
                        let rem = expires_at_secs.saturating_sub(unix_now_secs());
                        ui.label(RichText::new("Scan this QR on your other device, or copy the pairing code.").size(12.0).color(p.text_secondary));
                        ui.label(RichText::new(format!("Expires in {}:{:02} (single use)", rem / 60, rem % 60)).size(11.0).color(p.text_muted));
                        ui.add_space(6.0);
                        if let Some(code) = qr_code.as_deref() {
                            render_qr_blocks(ui, code, qr_size);
                            ui.add_space(6.0);
                            if ui.button("Copy pairing code").clicked() {
                                copy_pairing_code = Some(code.to_string());
                            }
                        } else {
                            ui.horizontal(|ui| { ui.spinner(); ui.label("Preparing one-time pairing QR…"); });
                        }
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Enter pairing code").clicked() { switch_to_join = true; }
                            if widgets::ghost_button(ui, "Cancel").clicked() { close_and_cancel = true; }
                        });
                    }
                    PairingModalState::HostConfirm { session_id, peer_name, confirm_code } => {
                        ui.label(format!("Pair with {peer_name}?"));
                        ui.add_space(4.0);
                        ui.label(RichText::new("Verify this 6-digit code matches the other device:").size(11.5).color(p.text_secondary));
                        ui.add_space(4.0);
                        ui.label(RichText::new(confirm_code.as_str()).monospace().size(24.0).strong());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if widgets::accent_button_sized(ui, "Confirm pairing", SENDME_COLOR, Vec2::new(148.0, 32.0)).clicked() { confirm_decision = Some((session_id.clone(), true)); }
                            if widgets::ghost_button(ui, "Decline").clicked() { confirm_decision = Some((session_id.clone(), false)); }
                        });
                    }
                    PairingModalState::JoinEntry { code_input, error, connecting } => {
                        let hint = if self.is_basic_mode() { "Paste pairing code" } else { "dbpair1:..." };
                        ui.label("Paste the pairing code shown on the other device:");
                        ui.add(egui::TextEdit::multiline(code_input).desired_rows(3).desired_width(f32::INFINITY).hint_text(hint));
                        if let Some(err) = error.as_deref() {
                            ui.label(RichText::new(err).size(11.0).color(p.warning_text));
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let can_connect = !*connecting && !code_input.trim().is_empty();
                            if ui.add_enabled_ui(can_connect, |ui| widgets::accent_button_sized(ui, "Connect", SENDME_COLOR, Vec2::new(108.0, 32.0))).inner.clicked() {
                                start_join = Some(code_input.trim().to_string());
                                *connecting = true;
                                *error = None;
                            }
                            if *connecting { ui.spinner(); }
                            if widgets::ghost_button(ui, "Cancel").clicked() { close_and_cancel = true; }
                        });
                    }
                    PairingModalState::JoinConfirm { peer_name, confirm_code } => {
                        ui.label(format!("Waiting for {peer_name} to confirm pairing…"));
                        ui.add_space(4.0);
                        ui.label(RichText::new("Verify this 6-digit code matches the other device:").size(11.5).color(p.text_secondary));
                        ui.add_space(4.0);
                        ui.label(RichText::new(confirm_code.as_str()).monospace().size(24.0).strong());
                        ui.add_space(8.0);
                        if widgets::ghost_button(ui, "Cancel").clicked() { close_and_cancel = true; }
                    }
                    PairingModalState::SaveAs { peer_id, original_name, nickname_input, error, duplicate_hint } => {
                        ui.label(RichText::new(format!("Paired with {original_name}")).strong().size(13.5).color(p.text_primary));
                        ui.add_space(2.0);
                        ui.label(RichText::new(format!("Original name: {original_name}")).size(11.0).color(p.text_muted));
                        if *duplicate_hint {
                            ui.add_space(4.0);
                            ui.label(RichText::new("Another paired device already uses this name — add a nickname to tell them apart.").size(11.0).color(p.warning_text));
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new("Save as (optional nickname):").size(12.0).color(p.text_secondary));
                        let resp = ui.add(
                            egui::TextEdit::singleline(nickname_input)
                                .hint_text(original_name.as_str())
                                .desired_width(f32::INFINITY),
                        );
                        let live = crate::pairing::identity::validate_peer_nickname(
                            &peers_snapshot,
                            peer_id,
                            nickname_input,
                        );
                        if let Err(err) = &live {
                            ui.label(RichText::new(err).size(11.0).color(p.warning_text));
                        } else if let Some(err) = error.as_deref() {
                            ui.label(RichText::new(err).size(11.0).color(p.warning_text));
                        }
                        let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled_ui(live.is_ok(), |ui| {
                                    widgets::accent_button_sized(ui, "Save", SENDME_COLOR, Vec2::new(88.0, 32.0))
                                })
                                .inner
                                .clicked()
                                || (enter_pressed && live.is_ok())
                            {
                                match live {
                                    Ok(nick) => save_as_action = Some((peer_id.clone(), original_name.clone(), nick)),
                                    Err(err) => *error = Some(err),
                                }
                            }
                            if widgets::ghost_button(ui, "Keep original").clicked() {
                                save_as_action = Some((peer_id.clone(), original_name.clone(), None));
                            }
                        });
                    }
                });
            });

        self.pairing.modal = Some(modal);
        if let Some(code) = copy_pairing_code {
            self.copy_with_toast(ctx, code, "Pairing code copied");
        }
        if let Some((pid, orig, nick)) = save_as_action {
            let prev = self.pairing.store.peers.iter().find(|p| p.id == pid).and_then(|p| p.nickname.clone());
            if let Some(peer) = self.pairing.store.peers.iter_mut().find(|p| p.id == pid) {
                peer.nickname = nick.clone();
            }
            match self.persist_pairing_store() {
                Ok(()) => {
                    self.sync_pairing_manager();
                    self.pairing.modal = None;
                    let shown = nick.unwrap_or(orig);
                    self.show_toast(format!("Paired — saved as {shown}"), SUCCESS);
                }
                Err(err) => {
                    if let Some(peer) = self.pairing.store.peers.iter_mut().find(|p| p.id == pid) {
                        peer.nickname = prev;
                    }
                    if let Some(PairingModalState::SaveAs { error, .. }) = &mut self.pairing.modal {
                        *error = Some(err.clone());
                    }
                    self.show_toast(err, ERROR);
                }
            }
        } else if let Some(code) = start_join {
            if let Some(mgr) = self.pairing.manager.clone() {
                if let Err(err) = mgr.join_pairing(code.clone()) {
                    self.pairing.modal = Some(PairingModalState::JoinEntry { code_input: code, error: Some(err), connecting: false });
                }
            }
        } else if let Some((sid, approved)) = confirm_decision {
            if let Some(mgr) = self.pairing.manager.clone() {
                mgr.respond_pairing_confirm(&sid, approved);
            }
            if !approved {
                self.pairing.modal = None;
            }
        } else if switch_to_join {
            if let Some(mgr) = self.pairing.manager.clone() {
                mgr.cancel_pairing();
            }
            self.pairing.modal = Some(PairingModalState::JoinEntry {
                code_input: String::new(),
                error: None,
                connecting: false,
            });
        } else if !open || close_and_cancel {
            if matches!(self.pairing.modal, Some(PairingModalState::SaveAs { .. })) {
                self.pairing.modal = None;
            } else {
                if let Some(mgr) = self.pairing.manager.clone() {
                    mgr.cancel_pairing();
                }
                self.pairing.modal = None;
            }
        }
    }

    fn render_pairing_reset_confirm(&mut self, ctx: &egui::Context) {
        if !self.pairing.reset_confirm_open {
            return;
        }
        let (mut open, mut confirm, mut cancel) = (true, false, false);
        let max_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
        egui::Window::new("Reset all pairings?")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(max_w)
            .max_width(max_w)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("This deletes every paired device secret immediately and closes all pairing listeners.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::destructive_button(ui, "Reset all", false).clicked() { confirm = true; }
                    if widgets::ghost_button(ui, "Cancel").clicked() { cancel = true; }
                });
            });
        if confirm {
            self.pairing.store.peers.clear();
            let _ = self.persist_pairing_store();
            if let Some(mgr) = self.pairing.manager.clone() { mgr.reset_all_pairings(); }
            self.refresh_pairing_snapshot();
            self.pairing.reset_confirm_open = false;
            self.show_toast("All paired devices cleared.".into(), WARNING);
        } else if !open || cancel {
            self.pairing.reset_confirm_open = false;
        }
    }

    fn render_incoming_offer_modal(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.pairing.incoming_queue.front() else { return; };
        let p = Palette::for_ctx(ctx);
        let (mut accept, mut decline, mut join_wifi) = (false, false, false);
        let title = if prompt.is_replacement_prompt {
            if self.is_basic_mode() { "Updated files" } else { "Updated transfer offer" }
        } else if prompt.paired || self.is_basic_mode() {
            "Incoming transfer"
        } else {
            "Incoming LAN transfer"
        };
        let wifi_opt = (prompt.engine == OfferEngine::Croc)
            .then(|| prompt.local_wifi.clone())
            .flatten();
        let needs_hotspot_join = wifi_opt.as_ref().is_some_and(|w| {
            self.pairing
                .active_local_wifi
                .as_ref()
                .is_none_or(|s| s.hotspot_ssid != w.ssid || s.host_ip != w.host_ip)
        });
        let connecting_wifi = self.pairing.local_wifi_connecting;
        let scrim_alpha = if p.dark { 150 } else { 90 };
        egui::Area::new(egui::Id::new("incoming_offer_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(ctx.screen_rect().min)
            .show(ctx, |ui| {
                let rect = ctx.screen_rect();
                ui.allocate_response(rect.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, scrim_alpha),
                );
            });
        let modal_frame = egui::Frame::new()
            .fill(p.bg_card)
            .stroke(egui::Stroke::new(1.0, p.border_subtle))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(18))
            .shadow(egui::Shadow {
                offset: [0, 10],
                blur: 28,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, if p.dark { 140 } else { 45 }),
            });
        let modal_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 392.0);
        let modal_h = (ctx.screen_rect().height() - 48.0).max(220.0);
        egui::Window::new(title)
            .id(egui::Id::new("incoming_offer_modal"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width(modal_w)
            .max_width(modal_w)
            .max_height(modal_h)
            .frame(modal_frame)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                let full_w = ui.available_width();
                let rem = INCOMING_OFFER_TTL.saturating_sub(prompt.received_at.elapsed()).as_secs();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(title).size(16.5).strong().color(p.text_primary));
                    let (badge, badge_color) = if prompt.paired {
                        ("Paired", p.success_text)
                    } else {
                        ("Unpaired", p.warning_text)
                    };
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            badge_color.r(),
                            badge_color.g(),
                            badge_color.b(),
                            if p.dark { 28 } else { 24 },
                        ))
                        .stroke(egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(badge_color.r(), badge_color.g(), badge_color.b(), 72),
                        ))
                        .corner_radius(egui::CornerRadius::same(255))
                        .inner_margin(egui::Margin::symmetric(7, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new(badge).size(10.5).strong().color(badge_color));
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{}:{:02} left", rem / 60, rem % 60))
                                .size(11.0)
                                .color(p.text_muted),
                        );
                    });
                });
                ui.add_space(12.0);
                egui::Frame::new()
                    .fill(p.bg_input)
                    .stroke(egui::Stroke::new(1.0, p.border_subtle))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(full_w - 26.0);
                        egui::Grid::new("incoming_offer_details")
                            .striped(false)
                            .num_columns(2)
                            .spacing([14.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("From").size(12.0).color(p.text_muted));
                                ui.label(RichText::new(&prompt.peer_name).size(12.5).strong().color(p.text_primary));
                                ui.end_row();
                                if !self.is_basic_mode() {
                                    ui.label(RichText::new("Engine").size(12.0).color(p.text_muted));
                                    ui.label(RichText::new(prompt.engine.label()).size(12.5).color(p.text_secondary));
                                    ui.end_row();
                                }
                                ui.label(RichText::new("Payload").size(12.0).color(p.text_muted));
                                ui.label(RichText::new(&prompt.summary).size(12.5).color(p.text_secondary));
                                ui.end_row();
                                if prompt.total_bytes > 0 {
                                    ui.label(RichText::new("Size").size(12.0).color(p.text_muted));
                                    ui.label(
                                        RichText::new(backend::format_size_unit(prompt.total_bytes))
                                            .size(12.5)
                                            .color(p.text_secondary),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                let has_direct_relay_pass = wifi_opt.as_ref().is_some_and(|w| w.relay_pass.is_some());
                if prompt.engine == OfferEngine::Croc && prompt.local_lan.is_some() && !needs_hotspot_join && !self.is_basic_mode() {
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            SENDME_COLOR.r(),
                            SENDME_COLOR.g(),
                            SENDME_COLOR.b(),
                            if p.dark { 24 } else { 18 },
                        ))
                        .stroke(egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(SENDME_COLOR.r(), SENDME_COLOR.g(), SENDME_COLOR.b(), 72),
                        ))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(full_w - 22.0);
                            ui.label(
                                RichText::new("Direct LAN offer - connects locally without internet.")
                                    .size(11.0)
                                    .color(p.text_secondary),
                            );
                        });
                }
                if prompt.engine == OfferEngine::Croc && prompt.uses_custom_relay {
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            p.warning_text.r(),
                            p.warning_text.g(),
                            p.warning_text.b(),
                            if p.dark { 22 } else { 20 },
                        ))
                        .stroke(egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(p.warning_text.r(), p.warning_text.g(), p.warning_text.b(), 64),
                        ))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(full_w - 22.0);
                            let relay_msg = if needs_hotspot_join && has_direct_relay_pass && self.is_basic_mode() {
                                "Direct Wi-Fi works automatically. For regular internet, ask the sender to turn off their custom relay."
                            } else if needs_hotspot_join && has_direct_relay_pass {
                                "Sender uses a custom Croc relay. For regular internet, select the matching relay in Settings -> Relays first — direct Wi-Fi works with any relay."
                            } else if needs_hotspot_join && !self.is_basic_mode() {
                                "Sender uses a custom Croc relay. Select the matching relay (same password) in Settings -> Relays — even for direct Wi-Fi."
                            } else if self.is_basic_mode() {
                                "The sender is using a custom relay. Ask them to turn it off and send again, or switch to Advanced in Settings."
                            } else {
                                "Sender uses a custom Croc relay. Select the matching relay in Settings -> Relays before accepting."
                            };
                            ui.label(
                                RichText::new(relay_msg)
                                    .size(11.0)
                                    .color(p.warning_text),
                            );
                        });
                }
                let browser_public_override = !self.is_basic_mode()
                    && prompt.engine == OfferEngine::Croc
                    && self.custom_croc_relay().is_some()
                    && crate::browser_public_relay_override(&prompt.secret_value).is_some();
                if browser_public_override && !needs_hotspot_join {
                    ui.add_space(8.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            p.warning_text.r(),
                            p.warning_text.g(),
                            p.warning_text.b(),
                            if p.dark { 22 } else { 20 },
                        ))
                        .stroke(egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(p.warning_text.r(), p.warning_text.g(), p.warning_text.b(), 64),
                        ))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(full_w - 22.0);
                            ui.label(
                                RichText::new("This browser link uses public relays only. Your custom relay will be skipped for this transfer.")
                                    .size(11.0)
                                    .color(p.warning_text),
                            );
                        });
                }
                if needs_hotspot_join {
                    if let Some(wifi) = wifi_opt.as_ref() {
                        ui.add_space(8.0);
                        let mut msg = if self.is_basic_mode() {
                            "Temporarily connects directly for faster speed.".to_string()
                        } else if prompt.paired {
                            format!("Direct Wi-Fi available ({}). Joining pauses regular Wi-Fi during the transfer.", wifi.ssid)
                        } else {
                            format!("Unpaired device's direct Wi-Fi ({}). Joining pauses regular Wi-Fi during the transfer.", wifi.ssid)
                        };
                        let show_no_relay_note = !self.is_basic_mode()
                            && prompt.engine == OfferEngine::Croc
                            && (has_direct_relay_pass || !prompt.uses_custom_relay)
                            && (self.custom_croc_relay().is_some()
                                || (prompt.uses_custom_relay && has_direct_relay_pass));
                        if show_no_relay_note {
                            msg.push_str(" Connects directly to the sender over Wi-Fi — no relay server used.");
                        }
                        egui::Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(
                                SENDME_COLOR.r(),
                                SENDME_COLOR.g(),
                                SENDME_COLOR.b(),
                                if p.dark { 24 } else { 18 },
                            ))
                            .stroke(egui::Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(SENDME_COLOR.r(), SENDME_COLOR.g(), SENDME_COLOR.b(), 72),
                            ))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(full_w - 22.0);
                                ui.label(RichText::new(msg).size(11.0).color(p.text_secondary));
                            });
                    }
                }
                ui.add_space(14.0);
                let busy = self.transfer_state == TransferState::Running || self.has_deferred_receive() || connecting_wifi;
                if needs_hotspot_join {
                    let is_basic = self.is_basic_mode();
                    let lbl = if connecting_wifi { "Connecting..." } else if is_basic { "Use fast direct Wi-Fi" } else { "Join direct Wi-Fi" };
                    if ui
                        .add_enabled_ui(!busy, |ui| {
                            widgets::accent_button_sized(ui, lbl, SENDME_COLOR, Vec2::new(full_w, 36.0))
                        })
                        .inner
                        .clicked()
                    {
                        join_wifi = true;
                    }
                    ui.add_space(8.0);
                    let gap = 8.0;
                    let decline_w = 104.0;
                    let alt_w = (full_w - decline_w - gap).max(160.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        if widgets::accent_button_sized(ui, "Decline", p.bg_button_muted, Vec2::new(decline_w, 32.0)).clicked() {
                            decline = true;
                        }
                        if ui
                            .add_enabled_ui(!busy, |ui| {
                                widgets::accent_button_sized(ui, if is_basic { "Use regular internet" } else { "Accept without hotspot" }, p.bg_button_muted, Vec2::new(alt_w, 32.0))
                            })
                            .inner
                            .clicked()
                        {
                            accept = true;
                        }
                    });
                } else {
                    let gap = 8.0;
                    let half = (full_w - gap) * 0.5;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        if widgets::accent_button_sized(ui, "Decline", p.bg_button_muted, Vec2::new(half, 34.0)).clicked() {
                            decline = true;
                        }
                        if ui
                            .add_enabled_ui(!busy, |ui| {
                                widgets::accent_button_sized(ui, "Accept", SENDME_COLOR, Vec2::new(half, 34.0))
                            })
                            .inner
                            .clicked()
                        {
                            accept = true;
                        }
                    });
                }
                if self.transfer_state == TransferState::Running || self.has_deferred_receive() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Finish or stop the active transfer before accepting.")
                            .size(10.5)
                            .color(p.text_muted),
                    );
                }
                });
            });
        if join_wifi {
            if let Some(item) = self.pairing.incoming_queue.front().cloned() {
                if item.engine == OfferEngine::Croc {
                    if let Some(wifi) = item.local_wifi.clone() {
                        self.pairing.local_wifi_req_id = self.pairing.local_wifi_req_id.wrapping_add(1);
                        let req_id = self.pairing.local_wifi_req_id;
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.pairing.local_wifi_connecting = true;
                        self.pairing.local_wifi_rx = Some(rx);
                        self.show_toast(format!("Connecting to {}...", wifi.ssid), WARNING);
                        std::thread::spawn(move || {
                            let res = crate::local_wifi::connect_temporary(&wifi);
                            let _ = tx.send((req_id, item, res));
                        });
                    }
                }
            }
        } else if accept {
            if let Some(item) = self.pairing.incoming_queue.pop_front() {
                self.pairing.cancel_pending_local_wifi();
                if self.accept_incoming_offer(item.clone(), false, false, None) != OfferAcceptOutcome::Rejected {
                    self.record_accepted_offer(&item);
                }
            }
        } else if decline {
            self.pairing.cancel_pending_local_wifi();
            self.pairing.incoming_queue.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::identity::{PairRole, PairedPeer};
    use zeroize::Zeroizing;

    #[test]
    fn paired_store_is_encrypted_and_expired_everyone_reverts_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = parse_tests::SettingsFileGuard::set(&dir.path().join("settings.json"));

        let mut store = PairedDevicesStore::default();
        store.discovery_mode = DiscoveryMode::EveryoneOnLan;
        store.everyone_until_secs = Some(1);
        store.peers.push(PairedPeer {
            id: "peer-1".into(),
            name: "My Phone".into(),
            nickname: None,
            pair_psk: Zeroizing::new([0x42u8; 32]),
            role: PairRole::Initiator,
            policy: PeerPolicy::Ask,
            pinned: true,
            paired_at_secs: 100,
            last_wan_used_secs: 100,
            last_rx_counter: 0,
            last_tx_counter: 0,
        });
        save_paired_store(&store).unwrap();

        let path = paired_devices_path().unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(secure_storage::is_encrypted_file(&path));
        assert!(!raw.contains("My Phone") && !raw.contains("secret_key") && !raw.contains("endpoint_id"));

        let (loaded, blocked) = load_paired_store();
        assert!(!blocked);
        assert_eq!(loaded.discovery_mode, DiscoveryMode::PairedOnly);
        assert_eq!(loaded.everyone_until_secs, None);
        assert_eq!(loaded.peers.len(), 1);
        assert_eq!(*loaded.peers[0].pair_psk, [0x42u8; 32]);
        assert!(loaded.peers[0].pinned);
    }

    #[test]
    fn offer_replacement_enforces_paired_hash_metadata_and_half_progress_guards() {
        let hash_a = "a".repeat(64);
        let hash_b = "b".repeat(64);
        let active = ActivePairedOffer {
            offer_id: "offer-a".into(),
            peer_id: "peer-1".into(),
            engine: OfferEngine::EasySendMe,
            secret_value: "code-a-esm".into(),
            content_hash: Some(hash_a.clone()),
            summary: "clip.mp4".into(),
            total_bytes: 1000,
        };
        let make_incoming = |replaces: Option<&str>, paired: bool, peer: &str, engine: OfferEngine, hash: Option<String>, summary: &str, bytes: u64, custom_relay: bool| IncomingOfferPrompt {
            offer_id: "offer-b".into(),
            replaces_offer_id: replaces.map(ToOwned::to_owned),
            is_replacement_prompt: false,
            peer_id: Some(peer.into()),
            peer_name: "Phone".into(),
            paired,
            engine,
            secret_value: "new-code-1234-esm".into(),
            summary: summary.into(),
            total_bytes: bytes,
            content_hash: hash,
            peer_vpn: false,
            uses_custom_relay: custom_relay,
            local_wifi: None,
            local_lan: None,
            received_at: Instant::now(),
        };

        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(None, true, "peer-1", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), true, 100, 1000, false, false),
            OfferReplaceAction::NotReplacement
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), false, "peer-1", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), true, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-2", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), true, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("stale"), true, "peer-1", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), true, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), false, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::EasySendMe, Some(hash_b), "clip.mp4", 1000, false), true, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::Croc, None, "clip.mp4", 1000, true), true, 100, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::EasySendMe, Some(hash_a.clone()), "clip.mp4", 1000, false), true, 100, 1000, true, false),
            OfferReplaceAction::PromptOnly
        );
        // Exact hash match allows same-engine auto-replace even at 75%.
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::EasySendMe, Some(hash_a), "clip.mp4", 1000, false), true, 750, 1000, false, false),
            OfferReplaceAction::AutoReplace { same_engine: true }
        );
        // Route switch without hash allowed below 50% when summary and size match, denied >= 50% or mismatched.
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::Croc, None, "clip.mp4", 1000, false), true, 200, 1000, false, false),
            OfferReplaceAction::AutoReplace { same_engine: false }
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::Croc, None, "clip.mp4", 1000, false), true, 500, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::Croc, None, "other.mp4", 1000, false), true, 200, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );
        assert_eq!(
            evaluate_offer_replacement(Some(&active), &make_incoming(Some("offer-a"), true, "peer-1", OfferEngine::Croc, None, "clip.mp4", 2000, false), true, 200, 1000, false, false),
            OfferReplaceAction::PromptOnly
        );

        let mut ui_state = PairingUiState::default();
        for i in 0..6 {
            ui_state.record_sent_paired_offer(SentPairedOffer {
                offer_id: format!("o{i}"),
                peer_id: format!("p{i}"),
                peer_name: format!("P{i}"),
                secret_value: format!("code-{i}"),
            });
        }
        assert_eq!(ui_state.last_paired_offers.len(), MAX_SENT_PAIRED_OFFERS);
        assert_eq!(ui_state.last_paired_offers[0].peer_id, "p2");
        ui_state.promote_paired_offers_for_replacement();
        assert!(ui_state.last_paired_offers.is_empty());
        assert_eq!(ui_state.pending_replacement_targets.len(), MAX_SENT_PAIRED_OFFERS);
        assert!(ui_state.preserving_paired_replacements);
        // Second promotion with no new sent offers retains existing unexpired targets.
        ui_state.promote_paired_offers_for_replacement();
        assert_eq!(ui_state.pending_replacement_targets.len(), MAX_SENT_PAIRED_OFFERS);
    }
}
