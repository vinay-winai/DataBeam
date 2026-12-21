//! Desktop Paired Devices state, encrypted storage (`paired-devices.json`),
//! mDNS lifecycle, and egui UI (Settings section, pairing modal, peer picker,
//! and incoming Accept/Decline prompt).
//!
//! Per AGENTS.md, UI strings here use plain ASCII text and `ui.painter()` shapes
//! rather than unverified Unicode/geometric glyphs.

use crate::pairing::discovery::LanMdnsService;
use crate::pairing::identity::{
    select_wan_listener_peers, unix_now_secs, DiscoveryMode, PairedDevicesStore, PeerPolicy,
    MAX_WAN_LISTENER_SLOTS,
};
use crate::pairing::protocol::{
    matches_replacement_offer, sanitize_display_text, OfferEngine, MAX_NAME_CHARS,
};
use crate::pairing::transport::{OfferDraft, PairingEvent, PairingManager, PairingSnapshot};
use crate::*;
use eframe::egui;
use egui::{Color32, RichText, Vec2};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const PAIRED_DEVICES_FILE: &str = "paired-devices.json";
const PAIRED_DEVICES_AAD: &[u8] = b"databeam:paired-devices:v1";

#[derive(Clone)]
pub(crate) struct IncomingOfferPrompt {
    pub(crate) offer_id: String,
    pub(crate) peer_id: Option<String>,
    pub(crate) peer_name: String,
    pub(crate) paired: bool,
    pub(crate) engine: OfferEngine,
    pub(crate) is_text: bool,
    pub(crate) secret_value: String,
    pub(crate) summary: String,
    pub(crate) total_bytes: u64,
    pub(crate) item_count: u32,
    pub(crate) content_hash: Option<String>,
    pub(crate) replaces_offer_id: Option<String>,
    pub(crate) peer_vpn: bool,
    pub(crate) uses_custom_relay: bool,
    pub(crate) matched_partial_resume: bool,
}

#[derive(Clone)]
pub(crate) enum PairingModalState {
    HostWaiting {
        session_id: String,
        qr_code: Option<String>,
        expires_at_secs: u64,
    },
    HostConfirm {
        session_id: String,
        peer_name: String,
        confirm_code: String,
    },
    JoinEntry {
        code_input: String,
        error: Option<String>,
        connecting: bool,
    },
    JoinConfirm {
        peer_name: String,
        confirm_code: String,
    },
}

#[derive(Clone)]
pub(crate) struct LastSentOfferMeta {
    offer_id: String,
    peer_id: String,
    content_hash: Option<String>,
}

#[derive(Clone)]
pub(crate) struct LastIncomingPartialMeta {
    peer_id: String,
    content_hash: Option<String>,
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
    pub(crate) incoming_queue: VecDeque<IncomingOfferPrompt>,
    pub(crate) pending_offer_target: Option<PendingOfferTarget>,
    pub(crate) dispatched_offer_for_code: Option<String>,
    pub(crate) last_sent_offer: Option<LastSentOfferMeta>,
    pub(crate) last_incoming_meta: Option<LastIncomingPartialMeta>,
    pub(crate) status_note: Option<String>,
}

#[derive(Clone)]
pub(crate) enum PendingOfferTarget {
    PairedPeer { peer_id: String, name: String },
    UnpairedLan { lan_key: String, name: String },
}

impl PairingUiState {
    pub(crate) fn has_pending_prompt(&self) -> bool {
        !self.incoming_queue.is_empty()
            || matches!(self.modal, Some(PairingModalState::HostConfirm { .. }))
    }

    pub(crate) fn shutdown(&mut self) {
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
            if store.device_name.trim().is_empty() {
                store.device_name = crate::pairing::identity::default_device_name();
            }
            if was_legacy {
                let _ = save_paired_store(&store);
            }
            (store, false)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            (PairedDevicesStore::default(), false)
        }
        Err(_) => (PairedDevicesStore::default(), true),
    }
}

fn save_paired_store(store: &PairedDevicesStore) -> std::io::Result<()> {
    let Some(path) = paired_devices_path() else {
        return Ok(());
    };
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    secure_storage::write_encrypted_json_atomic(
        parent,
        parent,
        &path,
        store,
        PAIRED_DEVICES_AAD,
        true,
        false,
    )
}

fn active_offer_engine(tool: SelectedTool) -> OfferEngine {
    match tool {
        SelectedTool::Croc => OfferEngine::Croc,
        SelectedTool::Sendme => OfferEngine::Sendme,
        SelectedTool::EazySendme => OfferEngine::EasySendMe,
    }
}

fn engine_to_selected_tool(engine: OfferEngine) -> SelectedTool {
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
        let target = dest
            .ancestors()
            .find(|p| !p.as_os_str().is_empty() && p.exists())
            .unwrap_or(dest);
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut avail = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            return avail >= total_bytes;
        }
        true
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let target = dest
            .ancestors()
            .find(|p| !p.as_os_str().is_empty() && p.exists())
            .unwrap_or(dest);
        let Ok(c_path) = CString::new(target.as_os_str().as_bytes()) else {
            return true;
        };
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0 {
            let block = if stat.f_frsize > 0 {
                stat.f_frsize as u64
            } else {
                stat.f_bsize as u64
            };
            let avail = (stat.f_bavail as u64).saturating_mul(block);
            return avail >= total_bytes;
        }
        true
    }
}

impl DataBeamApp {
    pub(crate) fn init_pairing(&mut self, ctx: &egui::Context) {
        let (store, blocked) = load_paired_store();
        self.pairing.store = store.clone();
        self.pairing.load_blocked = blocked;
        if blocked {
            self.show_toast(
                "Could not read saved paired devices; existing file was preserved.".into(),
                WARNING,
            );
            return;
        }
        match PairingManager::new(
            store.device_name,
            store.discovery_mode,
            store.wan_enabled,
            store.peers,
        ) {
            Ok(mgr) => {
                let wake = ctx.clone();
                mgr.set_wake_callback(Arc::new(move || wake.request_repaint()));
                if let Some(mdns) = LanMdnsService::start(Arc::clone(&mgr)) {
                    self.pairing.mdns = Some(mdns);
                }
                self.pairing.manager = Some(mgr);
                self.refresh_pairing_snapshot();
            }
            Err(err) => {
                self.pairing.status_note = Some(err);
            }
        }
    }

    fn persist_pairing_store(&mut self) {
        if self.pairing.load_blocked {
            return;
        }
        let _ = save_paired_store(&self.pairing.store);
    }

    fn sync_pairing_manager(&mut self) {
        if let Some(mgr) = self.pairing.manager.clone() {
            mgr.configure(
                self.pairing.store.device_name.clone(),
                self.pairing.store.discovery_mode,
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
        if self.pairing.manager.is_none() {
            return;
        }
        let events = self
            .pairing
            .manager
            .as_ref()
            .map(|m| m.drain_events())
            .unwrap_or_default();
        for ev in events {
            self.handle_pairing_event(ev);
        }
        if self
            .pairing
            .last_snapshot_at
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2))
        {
            self.refresh_pairing_snapshot();
        }
        if self.pairing.modal.is_some()
            || self
                .pairing
                .store
                .discovery_mode
                == DiscoveryMode::EveryoneOnLan
        {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.maybe_dispatch_pending_pairing_offer();
    }

    fn handle_pairing_event(&mut self, ev: PairingEvent) {
        match ev {
            PairingEvent::PairingHostCodeReady {
                session_id,
                qr_code,
                expires_at_secs,
            } => {
                if matches!(
                    &self.pairing.modal,
                    Some(PairingModalState::HostWaiting { session_id: cur, .. }) if cur == &session_id
                ) {
                    self.pairing.modal = Some(PairingModalState::HostWaiting {
                        session_id,
                        qr_code: Some(qr_code),
                        expires_at_secs,
                    });
                }
            }
            PairingEvent::PairingIncomingConfirm {
                session_id,
                peer_name,
                confirm_code,
            } => {
                self.pairing.modal = Some(PairingModalState::HostConfirm {
                    session_id,
                    peer_name,
                    confirm_code,
                });
            }
            PairingEvent::PairingJoinConfirmCode {
                peer_name,
                confirm_code,
            } => {
                self.pairing.modal = Some(PairingModalState::JoinConfirm {
                    peer_name,
                    confirm_code,
                });
            }
            PairingEvent::PairingCompleted { peer } => {
                let name = peer.name.clone();
                self.pairing.store.peers.retain(|p| p.id != peer.id);
                self.pairing.store.peers.push(peer);
                self.persist_pairing_store();
                self.pairing.modal = None;
                self.sync_pairing_manager();
                self.show_toast(format!("Paired with {name}"), SUCCESS);
            }
            PairingEvent::PairingCancelled { reason } => {
                if let Some(PairingModalState::JoinEntry { .. }) = &self.pairing.modal {
                    self.pairing.modal = Some(PairingModalState::JoinEntry {
                        code_input: String::new(),
                        error: Some(reason.clone()),
                        connecting: false,
                    });
                } else {
                    self.pairing.modal = None;
                    self.show_toast(reason, WARNING);
                }
            }
            PairingEvent::PeerRevoked { peer_id } => {
                self.pairing
                    .incoming_queue
                    .retain(|p| p.peer_id.as_deref() != Some(peer_id.as_str()));
                if self
                    .pairing
                    .last_incoming_meta
                    .as_ref()
                    .is_some_and(|m| m.peer_id == peer_id)
                {
                    self.pairing.last_incoming_meta = None;
                }
                if self
                    .pairing
                    .last_sent_offer
                    .as_ref()
                    .is_some_and(|m| m.peer_id == peer_id)
                {
                    self.pairing.last_sent_offer = None;
                }
                self.refresh_pairing_snapshot();
            }
            PairingEvent::WanPeerPromoted {
                peer_id,
                last_wan_used_secs,
            } => {
                if let Some(p) = self
                    .pairing
                    .store
                    .peers
                    .iter_mut()
                    .find(|p| p.id == peer_id)
                {
                    p.last_wan_used_secs = last_wan_used_secs;
                    self.persist_pairing_store();
                }
                self.refresh_pairing_snapshot();
            }
            PairingEvent::PeerRxCounterUpdated {
                peer_id,
                last_rx_counter,
            } => {
                if let Some(p) = self
                    .pairing
                    .store
                    .peers
                    .iter_mut()
                    .find(|p| p.id == peer_id)
                {
                    if last_rx_counter > p.last_rx_counter {
                        p.last_rx_counter = last_rx_counter;
                        self.persist_pairing_store();
                    }
                }
            }
            PairingEvent::PeerTxCounterUpdated {
                peer_id,
                last_tx_counter,
            } => {
                if let Some(p) = self
                    .pairing
                    .store
                    .peers
                    .iter_mut()
                    .find(|p| p.id == peer_id)
                {
                    if last_tx_counter > p.last_tx_counter {
                        p.last_tx_counter = last_tx_counter;
                        self.persist_pairing_store();
                    }
                }
            }
            PairingEvent::OfferSendResult {
                target_label,
                ok,
                ack_status,
                used_wan,
                error,
                ..
            } => {
                let path_tag = if used_wan { "WAN" } else { "LAN" };
                if ok {
                    let msg = if ack_status == "auto_accepted" {
                        format!("Sent offer to {target_label} ({path_tag}) - auto-accepted")
                    } else {
                        format!("Sent offer to {target_label} ({path_tag})")
                    };
                    self.pairing.status_note = Some(msg.clone());
                    self.show_toast(msg, SUCCESS);
                } else {
                    let msg = error.unwrap_or_else(|| format!("Could not reach {target_label}"));
                    self.pairing.status_note = Some(msg.clone());
                    self.show_toast(msg, WARNING);
                }
            }
            PairingEvent::DiscoveryAutoReverted => {
                self.pairing.store.discovery_mode = DiscoveryMode::PairedOnly;
                self.sync_pairing_manager();
                self.show_toast("LAN discovery reverted to Paired only.".into(), WARNING);
            }
            PairingEvent::Error { message } => {
                self.pairing.status_note = Some(message);
            }
            PairingEvent::IncomingOffer {
                offer_id,
                peer_id,
                peer_name,
                paired,
                auto_accept,
                engine,
                is_text,
                secret_value,
                summary,
                total_bytes,
                item_count,
                content_hash,
                replaces_offer_id,
                peer_vpn,
                uses_custom_relay,
            } => {
                let matched_partial_resume = match (&peer_id, &self.pairing.last_incoming_meta) {
                    (Some(pid), Some(prev)) => matches_replacement_offer(
                        &prev.peer_id,
                        prev.content_hash.as_deref(),
                        pid,
                        content_hash.as_deref(),
                    ),
                    _ => false,
                };
                let prompt = IncomingOfferPrompt {
                    offer_id,
                    peer_id,
                    peer_name,
                    paired,
                    engine,
                    is_text,
                    secret_value,
                    summary,
                    total_bytes,
                    item_count,
                    content_hash,
                    replaces_offer_id,
                    peer_vpn,
                    uses_custom_relay,
                    matched_partial_resume,
                };
                let can_auto = auto_accept
                    && paired
                    && self.transfer_state != TransferState::Running
                    && !(engine == OfferEngine::Croc && uses_custom_relay);
                if can_auto {
                    let dest = self
                        .effective_native_receive_folder()
                        .unwrap_or_else(|| PathBuf::from("."));
                    if free_space_ok_for_receive(&dest, total_bytes) {
                        self.accept_incoming_offer(prompt, true);
                        return;
                    }
                    self.show_toast(
                        "Auto-accept skipped: insufficient free disk space.".into(),
                        WARNING,
                    );
                }
                if self.pairing.incoming_queue.len() < 8 {
                    self.pairing.incoming_queue.push_back(prompt);
                }
            }
        }
    }

    fn current_offer_draft(&self) -> Option<OfferDraft> {
        let code = self.transfer_code.clone()?;
        if self.selected_tool == SelectedTool::Croc
            && self.transfer_phase == TransferPhase::Preparing
        {
            return None;
        }
        if self.selected_tool == SelectedTool::EazySendme && self.eazysendme_ticket.is_none() {
            return None;
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_browser_send {
            return None;
        }
        let is_text = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        let summary = if is_text {
            "Text message".to_string()
        } else {
            Self::send_payload_title(
                &self
                    .send_items
                    .iter()
                    .map(|i| i.path.clone())
                    .collect::<Vec<_>>(),
                None,
            )
        };
        let content_hash = match self.selected_tool {
            SelectedTool::Sendme => crate::backend::native_ticket_to_hex_hash(&code),
            SelectedTool::EazySendme => self
                .eazysendme_ticket
                .as_deref()
                .and_then(crate::backend::native_ticket_to_hex_hash),
            SelectedTool::Croc => {
                if is_text {
                    use sha2::{Digest, Sha256};
                    let digest = Sha256::digest(self.croc_text_value.trim().as_bytes());
                    Some(crate::pairing::identity::hex_encode(&digest))
                } else {
                    None
                }
            }
        };
        let uses_custom_relay = self.selected_tool == SelectedTool::Croc
            && !self.croc_browser_send
            && self.custom_croc_relay().is_some();
        Some(OfferDraft {
            offer_id: crate::pairing::identity::generate_random_id_hex(),
            engine: active_offer_engine(self.selected_tool),
            is_text,
            secret_value: code,
            summary,
            total_bytes: self.transfer_total_bytes.unwrap_or_else(|| self.total_size()),
            item_count: if is_text {
                1
            } else {
                self.send_items.len().min(u32::MAX as usize) as u32
            },
            content_hash,
            replaces_offer_id: None,
            peer_vpn: self.vpn_detected,
            uses_custom_relay,
        })
    }

    pub(crate) fn maybe_dispatch_pending_pairing_offer(&mut self) {
        if self.transfer_state != TransferState::Running || !self.active_transfer_is_send() {
            if self.transfer_state != TransferState::Running {
                self.pairing.dispatched_offer_for_code = None;
            }
            return;
        }
        let Some(target) = self.pairing.pending_offer_target.clone() else {
            return;
        };
        let Some(draft) = self.current_offer_draft() else {
            return;
        };
        if self.pairing.dispatched_offer_for_code.as_deref() == Some(draft.secret_value.as_str()) {
            return;
        }
        self.pairing.dispatched_offer_for_code = Some(draft.secret_value.clone());
        self.pairing.pending_offer_target = None;
        self.dispatch_offer_to_target(target, draft);
    }

    fn dispatch_offer_to_target(&mut self, target: PendingOfferTarget, mut draft: OfferDraft) {
        let Some(mgr) = self.pairing.manager.clone() else {
            self.show_toast("Paired devices service is not running.".into(), WARNING);
            return;
        };
        match target {
            PendingOfferTarget::PairedPeer { peer_id, name } => {
                if let Some(prev) = &self.pairing.last_sent_offer {
                    if prev.peer_id == peer_id
                        && prev.content_hash.is_some()
                        && prev.content_hash == draft.content_hash
                    {
                        draft.replaces_offer_id = Some(prev.offer_id.clone());
                    }
                }
                self.pairing.last_sent_offer = Some(LastSentOfferMeta {
                    offer_id: draft.offer_id.clone(),
                    peer_id: peer_id.clone(),
                    content_hash: draft.content_hash.clone(),
                });
                match mgr.send_offer_to_peer(peer_id, draft) {
                    Ok(_) => {
                        self.show_toast(format!("Sending offer to {name}..."), WARNING);
                    }
                    Err(err) => self.show_toast(err, WARNING),
                }
            }
            PendingOfferTarget::UnpairedLan { lan_key, name } => {
                match mgr.send_offer_to_lan_peer(lan_key, draft) {
                    Ok(_) => {
                        self.show_toast(format!("Sending offer to {name}..."), WARNING);
                    }
                    Err(err) => self.show_toast(err, WARNING),
                }
            }
        }
    }

    fn accept_incoming_offer(&mut self, prompt: IncomingOfferPrompt, auto: bool) {
        if self.transfer_state == TransferState::Running {
            self.show_toast("Finish or stop the active transfer first.".into(), WARNING);
            return;
        }
        if let Some(pid) = prompt.peer_id.clone() {
            self.pairing.last_incoming_meta = Some(LastIncomingPartialMeta {
                peer_id: pid,
                content_hash: prompt.content_hash.clone(),
            });
        }
        let target_tool = engine_to_selected_tool(prompt.engine);
        self.switch_tool(target_tool);
        self.reset_transfer();
        self.view = AppView::Receive;
        self.receive_code = prompt.secret_value.clone();
        self.peer_vpn_detected = prompt.peer_vpn;
        if auto {
            self.show_toast(
                format!("Auto-accepted {} from {}", prompt.summary, prompt.peer_name),
                SUCCESS,
            );
        }
        let allow_lan = prompt.paired && self.allows_offline_lan_croc(target_tool, false);
        let _ = allow_lan;
        self.start_receive_inner(false, None, false);
    }

    // ── Settings UI ──────────────────────────────────────────────────

    pub(crate) fn show_pairing_settings_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = Palette::for_ui(ui);
        egui::CollapsingHeader::new("Paired devices")
            .default_open(false)
            .show(ui, |ui| {
                if self.pairing.load_blocked {
                    ui.label(
                        RichText::new("Paired devices storage could not be decrypted. Existing file preserved.")
                            .size(11.0)
                            .color(p.warning_text),
                    );
                    return;
                }
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Device name");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.pairing.store.device_name)
                            .desired_width(200.0)
                            .hint_text("My PC"),
                    );
                    if resp.lost_focus() {
                        let clean = sanitize_display_text(&self.pairing.store.device_name, MAX_NAME_CHARS);
                        self.pairing.store.device_name = if clean.is_empty() {
                            crate::pairing::identity::default_device_name()
                        } else {
                            clean
                        };
                        changed = true;
                    }
                });

                let prev_mode = self.pairing.store.discovery_mode;
                egui::ComboBox::from_label("Discovery mode")
                    .selected_text(prev_mode.label())
                    .show_ui(ui, |ui| {
                        for mode in DiscoveryMode::ALL {
                            ui.selectable_value(
                                &mut self.pairing.store.discovery_mode,
                                mode,
                                mode.label(),
                            );
                        }
                    });
                if prev_mode != self.pairing.store.discovery_mode {
                    changed = true;
                }
                if self.pairing.store.discovery_mode == DiscoveryMode::EveryoneOnLan {
                    let rem = self
                        .pairing
                        .snapshot
                        .as_ref()
                        .map(|s| s.everyone_remaining_secs)
                        .unwrap_or(0);
                    let mins = rem / 60;
                    let secs = rem % 60;
                    ui.label(
                        RichText::new(format!(
                            "Unpaired LAN devices always require Accept/Decline. Auto-reverts to Paired only in {mins}:{secs:02}."
                        ))
                        .size(10.5)
                        .color(p.warning_text),
                    );
                }

                let prev_wan = self.pairing.store.wan_enabled;
                ui.checkbox(
                    &mut self.pairing.store.wan_enabled,
                    "Allow WAN discovery (rotating daily keys, max 10 active slots)",
                )
                .on_hover_text(
                    "When off, Paired Devices stays strictly LAN-only with zero relay or Pkarr traffic.",
                );
                if prev_wan != self.pairing.store.wan_enabled {
                    changed = true;
                }
                ui.label(
                    RichText::new("No global device ID is stored. LAN uses 5-minute rotating HMAC tags; WAN uses per-pair daily rotating keys (Pinned + most recently used). Transfer engines remain unchanged.")
                        .size(10.5)
                        .color(p.text_muted),
                );

                if changed {
                    self.persist_pairing_store();
                    self.sync_pairing_manager();
                }

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Pair new device").clicked() {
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
                    if ui.button("Enter pairing code").clicked() {
                        self.pairing.modal = Some(PairingModalState::JoinEntry {
                            code_input: String::new(),
                            error: None,
                            connecting: false,
                        });
                    }
                    if !self.pairing.store.peers.is_empty()
                        && ui.button("Reset all pairings").clicked()
                    {
                        self.pairing.reset_confirm_open = true;
                    }
                });

                ui.add_space(6.0);
                if self.pairing.store.peers.is_empty() {
                    ui.label(
                        RichText::new("No paired devices yet.")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                } else {
                    let snapshot = self.pairing.snapshot.clone();
                    let wan_slot_ids: std::collections::HashSet<String> =
                        select_wan_listener_peers(&self.pairing.store.peers, MAX_WAN_LISTENER_SLOTS)
                            .into_iter()
                            .map(|p| p.id)
                            .collect();
                    let mut revoke_id: Option<String> = None;
                    let mut peer_changed = false;
                    let pinned_count = self
                        .pairing
                        .store
                        .peers
                        .iter()
                        .filter(|p| p.pinned)
                        .count();

                    for peer in &mut self.pairing.store.peers {
                        let on_lan = snapshot.as_ref().is_some_and(|s| {
                            s.lan_peers
                                .iter()
                                .any(|lp| lp.paired_peer_id.as_deref() == Some(peer.id.as_str()))
                        });
                        let on_wan_slot = self.pairing.store.wan_enabled && wan_slot_ids.contains(&peer.id);
                        ui.group(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                let dot_color = if on_lan {
                                    p.success_text
                                } else if on_wan_slot {
                                    SENDME_COLOR
                                } else {
                                    p.text_muted
                                };
                                paint_status_dot(ui, dot_color);
                                ui.strong(&peer.name);
                                let status_lbl = if on_lan {
                                    "LAN"
                                } else if on_wan_slot {
                                    "WAN slot"
                                } else {
                                    "LAN / code"
                                };
                                ui.label(RichText::new(status_lbl).size(10.5).color(p.text_muted));
                            });
                            ui.horizontal_wrapped(|ui| {
                                let prev_pol = peer.policy;
                                egui::ComboBox::from_id_salt(("pair_policy", &peer.id))
                                    .selected_text(match peer.policy {
                                        PeerPolicy::Ask => "Ask before accepting",
                                        PeerPolicy::AutoAccept => "Auto-accept",
                                    })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut peer.policy,
                                            PeerPolicy::Ask,
                                            "Ask before accepting",
                                        );
                                        ui.selectable_value(
                                            &mut peer.policy,
                                            PeerPolicy::AutoAccept,
                                            "Auto-accept",
                                        );
                                    });
                                if prev_pol != peer.policy {
                                    peer_changed = true;
                                }
                                let pin_lbl = if peer.pinned { "Unpin" } else { "Pin WAN" };
                                if ui.small_button(pin_lbl).clicked() {
                                    if !peer.pinned && pinned_count >= MAX_WAN_LISTENER_SLOTS {
                                        self.pairing.status_note = Some(format!(
                                            "Maximum {MAX_WAN_LISTENER_SLOTS} pinned WAN devices reached."
                                        ));
                                    } else {
                                        peer.pinned = !peer.pinned;
                                        peer_changed = true;
                                    }
                                }
                                if ui.small_button("Unpair").clicked() {
                                    revoke_id = Some(peer.id.clone());
                                }
                            });
                        });
                    }
                    if let Some(id) = revoke_id {
                        self.pairing.store.peers.retain(|p| p.id != id);
                        self.persist_pairing_store();
                        if let Some(mgr) = self.pairing.manager.clone() {
                            mgr.revoke_peer(&id);
                        }
                        self.refresh_pairing_snapshot();
                        self.show_toast("Device unpaired and key revoked.".into(), WARNING);
                    } else if peer_changed {
                        self.persist_pairing_store();
                        self.sync_pairing_manager();
                    }
                }
                if let Some(note) = &self.pairing.status_note {
                    ui.label(RichText::new(note).size(10.5).color(p.text_muted));
                }
            });
    }

    // ── Send Screen Peer Picker ──────────────────────────────────────

    pub(crate) fn show_pairing_send_bar(&mut self, ui: &mut egui::Ui) {
        if self.pairing.store.discovery_mode == DiscoveryMode::Off {
            return;
        }
        if self.transfer_state != TransferState::Idle {
            return;
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_browser_send {
            return;
        }
        let Some(snapshot) = self.pairing.snapshot.clone() else {
            return;
        };
        if self.pairing.store.peers.is_empty() && snapshot.lan_peers.is_empty() {
            return;
        }
        let p = Palette::for_ui(ui);
        let can_send = if self.selected_tool == SelectedTool::Croc && self.croc_text_mode {
            !self.croc_text_value.trim().is_empty() && self.send_items.is_empty()
        } else {
            !self.send_items.is_empty()
        };
        let mut clicked_target: Option<PendingOfferTarget> = None;
        let mut open_pair = false;
        card_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Send to device")
                        .strong()
                        .size(12.0)
                        .color(p.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Pair").clicked() {
                        open_pair = true;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                // 1. Live LAN peers first (paired + unpaired when EveryoneOnLan).
                let mut shown_paired = std::collections::HashSet::new();
                for lp in &snapshot.lan_peers {
                    let is_paired = lp.paired_peer_id.is_some();
                    if let Some(pid) = &lp.paired_peer_id {
                        shown_paired.insert(pid.clone());
                    }
                    let label = if is_paired {
                        format!("{} (LAN)", lp.display_name)
                    } else {
                        format!("{} (Unpaired LAN)", lp.display_name)
                    };
                    let btn = ui.add_enabled(can_send, egui::Button::new(label).small());
                    if btn.clicked() {
                        clicked_target = Some(match &lp.paired_peer_id {
                            Some(pid) => PendingOfferTarget::PairedPeer {
                                peer_id: pid.clone(),
                                name: lp.display_name.clone(),
                            },
                            None => PendingOfferTarget::UnpairedLan {
                                lan_key: lp.key.clone(),
                                name: lp.display_name.clone(),
                            },
                        });
                    }
                }
                // 2. Remaining paired peers (dial on tap over WAN if enabled).
                if self.pairing.store.wan_enabled {
                    for peer in &self.pairing.store.peers {
                        if shown_paired.contains(&peer.id) {
                            continue;
                        }
                        let btn = ui.add_enabled(
                            can_send,
                            egui::Button::new(format!("{} (WAN)", peer.name)).small(),
                        );
                        if btn.clicked() {
                            clicked_target = Some(PendingOfferTarget::PairedPeer {
                                peer_id: peer.id.clone(),
                                name: peer.name.clone(),
                            });
                        }
                    }
                }
            });
            if !can_send {
                ui.label(
                    RichText::new("Select files or enter text first, then click a device to send directly.")
                        .size(10.0)
                        .color(p.text_muted),
                );
            }
        });
        ui.add_space(6.0);
        if open_pair {
            if let Some(mgr) = self.pairing.manager.clone() {
                match mgr.start_pairing_host() {
                    Ok(session_id) => {
                        self.pairing.modal = Some(PairingModalState::HostWaiting {
                            session_id,
                            qr_code: None,
                            expires_at_secs: unix_now_secs() + 180,
                        });
                    }
                    Err(err) => self.show_toast(err, WARNING),
                }
            }
        }
        if let Some(target) = clicked_target {
            self.pairing.pending_offer_target = Some(target);
            self.pairing.dispatched_offer_for_code = None;
            self.start_send(false);
            if self.transfer_state != TransferState::Running {
                self.pairing.pending_offer_target = None;
            }
        }
    }

    pub(crate) fn show_pairing_active_send_row(&mut self, ui: &mut egui::Ui) {
        if self.pairing.store.discovery_mode == DiscoveryMode::Off {
            return;
        }
        let Some(draft) = self.current_offer_draft() else {
            return;
        };
        let Some(snapshot) = self.pairing.snapshot.clone() else {
            return;
        };
        if self.pairing.store.peers.is_empty() && snapshot.lan_peers.is_empty() {
            return;
        }
        let mut clicked: Option<PendingOfferTarget> = None;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Offer to:").size(11.0).color(Palette::for_ui(ui).text_muted));
            let mut shown = std::collections::HashSet::new();
            for lp in &snapshot.lan_peers {
                if let Some(pid) = &lp.paired_peer_id {
                    shown.insert(pid.clone());
                }
                let text = if lp.paired_peer_id.is_some() {
                    format!("{} (LAN)", lp.display_name)
                } else {
                    format!("{} (Unpaired LAN)", lp.display_name)
                };
                if ui.small_button(text).clicked() {
                    clicked = Some(match &lp.paired_peer_id {
                        Some(pid) => PendingOfferTarget::PairedPeer {
                            peer_id: pid.clone(),
                            name: lp.display_name.clone(),
                        },
                        None => PendingOfferTarget::UnpairedLan {
                            lan_key: lp.key.clone(),
                            name: lp.display_name.clone(),
                        },
                    });
                }
            }
            if self.pairing.store.wan_enabled {
                for peer in &self.pairing.store.peers {
                    if shown.contains(&peer.id) {
                        continue;
                    }
                    if ui.small_button(format!("{} (WAN)", peer.name)).clicked() {
                        clicked = Some(PendingOfferTarget::PairedPeer {
                            peer_id: peer.id.clone(),
                            name: peer.name.clone(),
                        });
                    }
                }
            }
        });
        if let Some(target) = clicked {
            self.dispatch_offer_to_target(target, draft);
        }
    }

    // ── Modals (Pairing QR, Confirmation, Reset Confirm, Incoming Offer) ──

    pub(crate) fn render_pairing_modals(&mut self, ctx: &egui::Context) {
        self.render_pairing_modal(ctx);
        self.render_pairing_reset_confirm(ctx);
        self.render_incoming_offer_modal(ctx);
    }

    fn render_pairing_modal(&mut self, ctx: &egui::Context) {
        let Some(mut modal) = self.pairing.modal.clone() else {
            return;
        };
        let mut open = true;
        let mut close_and_cancel = false;
        let mut confirm_decision: Option<(String, bool)> = None;
        let mut start_join: Option<String> = None;
        let p = Palette::for_ctx(ctx);

        egui::Window::new("Pair device")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(360.0)
            .show(ctx, |ui| match &mut modal {
                PairingModalState::HostWaiting {
                    qr_code,
                    expires_at_secs,
                    ..
                } => {
                    let rem = expires_at_secs.saturating_sub(unix_now_secs());
                    ui.label(
                        RichText::new("Scan this QR on your other device, or copy the pairing code.")
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(format!("Expires in {}:{:02} (single use)", rem / 60, rem % 60))
                            .size(11.0)
                            .color(p.text_muted),
                    );
                    ui.add_space(6.0);
                    if let Some(code) = qr_code.clone() {
                        render_qr_blocks(ui, &code, 260.0);
                        ui.add_space(6.0);
                        if ui.button("Copy pairing code").clicked() {
                            ctx.copy_text(code);
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Preparing one-time pairing QR...");
                        });
                    }
                    ui.add_space(6.0);
                    if ui.button("Cancel").clicked() {
                        close_and_cancel = true;
                    }
                }
                PairingModalState::HostConfirm {
                    session_id,
                    peer_name,
                    confirm_code,
                } => {
                    ui.label(format!("Pair with {peer_name}?"));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Verify this 6-digit code matches the other device:")
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new(confirm_code.as_str()).monospace().size(24.0).strong());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Confirm pairing").clicked() {
                            confirm_decision = Some((session_id.clone(), true));
                        }
                        if ui.button("Decline").clicked() {
                            confirm_decision = Some((session_id.clone(), false));
                        }
                    });
                }
                PairingModalState::JoinEntry {
                    code_input,
                    error,
                    connecting,
                } => {
                    ui.label("Paste the pairing code shown on the other device:");
                    ui.add(
                        egui::TextEdit::multiline(code_input)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text("dbpair1:..."),
                    );
                    if let Some(err) = error.as_deref() {
                        ui.label(RichText::new(err).size(11.0).color(p.warning_text));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!*connecting && !code_input.trim().is_empty(), egui::Button::new("Connect"))
                            .clicked()
                        {
                            start_join = Some(code_input.trim().to_string());
                            *connecting = true;
                            *error = None;
                        }
                        if *connecting {
                            ui.spinner();
                        }
                        if ui.button("Cancel").clicked() {
                            close_and_cancel = true;
                        }
                    });
                }
                PairingModalState::JoinConfirm {
                    peer_name,
                    confirm_code,
                } => {
                    ui.label(format!("Waiting for {peer_name} to confirm pairing..."));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Verify this 6-digit code matches the other device:")
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new(confirm_code.as_str()).monospace().size(24.0).strong());
                    ui.add_space(8.0);
                    if ui.button("Cancel").clicked() {
                        close_and_cancel = true;
                    }
                }
            });

        self.pairing.modal = Some(modal);
        if let Some(code) = start_join {
            if let Some(mgr) = self.pairing.manager.clone() {
                if let Err(err) = mgr.join_pairing(code) {
                    self.pairing.modal = Some(PairingModalState::JoinEntry {
                        code_input: String::new(),
                        error: Some(err),
                        connecting: false,
                    });
                }
            }
        }
        if let Some((sid, approved)) = confirm_decision {
            if let Some(mgr) = self.pairing.manager.clone() {
                mgr.respond_pairing_confirm(&sid, approved);
            }
            if !approved {
                self.pairing.modal = None;
            }
        }
        if !open || close_and_cancel {
            if let Some(mgr) = self.pairing.manager.clone() {
                mgr.cancel_pairing();
            }
            self.pairing.modal = None;
        }
    }

    fn render_pairing_reset_confirm(&mut self, ctx: &egui::Context) {
        if !self.pairing.reset_confirm_open {
            return;
        }
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new("Reset all pairings?")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("This deletes every paired device secret immediately and closes all pairing listeners.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Reset all").clicked() {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            self.pairing.store.peers.clear();
            self.persist_pairing_store();
            if let Some(mgr) = self.pairing.manager.clone() {
                mgr.reset_all_pairings();
            }
            self.refresh_pairing_snapshot();
            self.pairing.reset_confirm_open = false;
            self.show_toast("All paired devices cleared.".into(), WARNING);
        } else if !open || cancel {
            self.pairing.reset_confirm_open = false;
        }
    }

    fn render_incoming_offer_modal(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.pairing.incoming_queue.front().cloned() else {
            return;
        };
        let p = Palette::for_ctx(ctx);
        let mut accept = false;
        let mut decline = false;
        let title = if prompt.paired {
            "Incoming transfer"
        } else {
            "Incoming LAN transfer (unpaired)"
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(360.0)
            .show(ctx, |ui| {
                let badge = if prompt.paired { "Paired" } else { "Unpaired LAN" };
                ui.label(RichText::new(format!("From: {} ({badge})", prompt.peer_name)).strong());
                ui.label(format!("Engine: {}", prompt.engine.label()));
                ui.label(format!("Payload: {}", prompt.summary));
                if prompt.total_bytes > 0 {
                    ui.label(format!("Size: {}", backend::format_size_unit(prompt.total_bytes)));
                }
                if prompt.matched_partial_resume {
                    ui.label(
                        RichText::new("Matches an earlier transfer from this paired device (content hash verified).")
                            .size(11.0)
                            .color(p.success_text),
                    );
                }
                if prompt.engine == OfferEngine::Croc && prompt.uses_custom_relay {
                    ui.label(
                        RichText::new("Sender uses a custom Croc relay. Select the matching relay in Settings -> Relays before accepting.")
                            .size(11.0)
                            .color(p.warning_text),
                    );
                }
                ui.add_space(8.0);
                let busy = self.transfer_state == TransferState::Running;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Accept"))
                        .clicked()
                    {
                        accept = true;
                    }
                    if ui.button("Decline").clicked() {
                        decline = true;
                    }
                });
                if busy {
                    ui.label(
                        RichText::new("Finish or stop the active transfer before accepting.")
                            .size(10.5)
                            .color(p.text_muted),
                    );
                }
            });
        if accept {
            if let Some(item) = self.pairing.incoming_queue.pop_front() {
                self.accept_incoming_offer(item, false);
            }
        } else if decline {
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
    fn paired_store_is_encrypted_and_contains_no_global_node_key() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let _guard = parse_tests::SettingsFileGuard::set(&settings_path);

        let mut store = PairedDevicesStore::default();
        store.peers.push(PairedPeer {
            id: "peer-1".into(),
            name: "My Phone".into(),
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
        assert!(!raw.contains("My Phone"));
        assert!(!raw.contains("secret_key"));
        assert!(!raw.contains("endpoint_id"));

        let (loaded, blocked) = load_paired_store();
        assert!(!blocked);
        assert_eq!(loaded.peers.len(), 1);
        assert_eq!(*loaded.peers[0].pair_psk, [0x42u8; 32]);
        assert!(loaded.peers[0].pinned);
    }
}
