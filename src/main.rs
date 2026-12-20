#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod backend;
mod croc_history;
mod croc_relays;
mod secure_storage;
mod blob_cleanup;
mod app_update;
#[cfg(all(windows, feature = "release-single-instance"))]
mod activation;
#[cfg(all(target_os = "linux", feature = "release-single-instance"))]
#[path = "linux_activation.rs"]
mod activation;
mod theme;
mod troubleshoot;
#[cfg(target_os = "linux")]
mod linux_desktop;
#[cfg(target_os = "macos")]
mod macos_desktop;
#[cfg(all(target_os = "linux", any(test, feature = "release-single-instance")))]
#[path = "linux_instance.rs"]
mod single_instance;
// Native Windows/macOS tray menus and the Linux KSNI indicator backend.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod tray;
mod vpn;
mod widgets;

use eframe::egui;
use egui::{Color32, RichText, Vec2};
use qrcode::types::Color as QrModuleColor;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;
use sendme_native::core::receive::{TICKET_VERIFICATION_GUIDANCE, TICKET_VERIFICATION_TIMEOUT};

use backend::*;
use theme::*;
use widgets::*;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const HOW_TO_USE_URL: &str = "https://wisesloth.pages.dev/DataBeam/how-to-use.html";

// Window geometry baselines: builder size and the minimum accepted size.
// The restore guard reuses the minimums so a shrunken restore can never be
// mistaken for a legitimate user resize (users cannot go below minimum).
const WINDOW_DEFAULT_W: f32 = 620.0;
const WINDOW_DEFAULT_H: f32 = 820.0;
const WINDOW_MIN_W: f32 = 460.0;
const WINDOW_MIN_H: f32 = 400.0;

/// Decide whether a tray restore must force the window size.
/// Returns the size to apply when `current` is below the usable minimum
/// (a state no legitimate resize can produce); otherwise `None` so healthy
/// restores — including user-resized windows — are never touched.
fn restore_size_override(current: [f32; 2], last_good: [f32; 2]) -> Option<[f32; 2]> {
    if current[0] < WINDOW_MIN_W || current[1] < WINDOW_MIN_H {
        Some(last_good)
    } else {
        None
    }
}

// ── Application State ──────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
enum AppView {
    Home,
    Send,
    Receive,
    History,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum SelectedTool {
    Croc,
    Sendme,
    EazySendme,
}

#[derive(Debug, Clone, PartialEq)]
enum TransferState {
    Idle,
    Running,
    Completed,
    Failed(String),
}

#[derive(Default)]
enum EasyReceiveAttempt {
    #[default]
    New,
    SavedTicket,
    NeedsFreshTicket(String),
    RefreshingTicket(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TransferPhase {
    Preparing,
    WaitingForReceiver,
    Transferring,
    // EazySendme specific phases
    EazySharingTicket,
    EazyWaitingForPeer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
enum EngineInfoTab {
    #[default]
    Pros,
    Cons,
}

struct EngineInfoSection {
    name: &'static str,
    pros: &'static [&'static str],
    cons: &'static [&'static str],
}

const ENGINE_INFO_SECTIONS: [EngineInfoSection; 3] = [
    EngineInfoSection {
        name: "Croc",
        pros: &[
            "Faster free public relays",
            "Can resume even when payload is modified (after review)",
            "Text transfers",
            "Browser peer (getcroc.com)",
            "Fewest disk writes and lowest free space needed",
        ],
        cons: &[
            "Weak custom codes without 2FA can be guessed (older Croc clients lack 2FA)",
            "Underperforms Sendme on direct connections",
            "Default relay/direct path is fixed at start (can't roam across network switches)",
            "Unstable/changing networks may drop transfer, requiring resume",
        ],
    },
    EngineInfoSection {
        name: "Sendme",
        pros: &[
            "Strongest default security (no 2FA needed)",
            "Best for unstable and changing networks",
            "Best performance in direct paths",
            "Broadcast mode (multiple receivers)",
        ],
        cons: &[
            "Requires a long exchange ticket/code",
            "If sender modifies payload, resume restarts from 0%",
            "More disk writes and up to ~2x temp space needed (Android / cross-drive blob cache)",
        ],
    },
    EngineInfoSection {
        name: "EasySendMe",
        pros: &[
            "Sendme's direct speed and network-switch resilience",
            "Uses Croc's short code (+ optional 2FA) instead of long tickets",
        ],
        cons: &[
            "Same weak-code security con as Croc if 2FA is off",
            "Same fixed-payload resume and disk/temp-space overhead as Sendme",
        ],
    },
];

/// Croc self-update (`croc update --check` → `croc update`) state machine.
/// Check and apply each run on a background thread; results come back over
/// channels polled once per frame. At most one phase is ever in flight, and
/// update work never overlaps a running transfer in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrocUpdatePhase {
    Idle,
    Checking,
    Updating,
}

struct CrocUpdateCheckResult {
    check: Result<CrocUpdateCheck, String>,
    binary: String,
}

struct CrocUpdateApplyResult {
    outcome: Result<CrocUpdateApplyOutcome, String>,
    binary: String,
    previous_version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerRequest {
    SendFolder,
    SendFiles,
    ReceiveFolder,
    SendmeBlobFolder,
}

#[derive(Debug)]
enum PickerResult {
    SendFolder(Option<PathBuf>),
    SendFiles(Option<Vec<PathBuf>>),
    ReceiveFolder(Option<PathBuf>),
    SendmeBlobFolder(Option<PathBuf>),
}

/// A file/folder entry with its cached size
#[derive(Debug, Clone)]
struct SendItem {
    path: PathBuf,
    size: Option<u64>,
    is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SendDraft {
    tool: SelectedTool,
    paths: Vec<PathBuf>,
    text: Option<String>,
    custom_code: Option<String>,
    browser: bool,
    broadcast: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sas_resume_token: Option<String>,
}

impl SendDraft {
    fn store(&self, path: &Path) -> std::io::Result<()> {
        let parent = path.parent().ok_or_else(|| std::io::Error::other("Missing settings directory"))?;
        secure_storage::write_encrypted_json_atomic(
            parent,
            parent,
            path,
            self,
            b"databeam:send-draft:v1",
            true,
            false,
        )
    }
}

impl SendItem {
    fn new(path: PathBuf) -> Self {
        match fs::metadata(&path) {
            Ok(meta) => Self {
                path,
                size: meta.is_file().then_some(meta.len()),
                is_dir: meta.is_dir(),
            },
            Err(_) => Self {
                path,
                size: None,
                is_dir: false,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EazyCacheEntry {
    ticket: String,
    #[serde(default)]
    timestamp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum SendmeBlobDirMode {
    SystemTemp,
    #[default]
    DownloadDir,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum ConnectionDelayMode {
    #[default]
    Auto,
    SevenSec,
    ThirtySec,
}

impl ConnectionDelayMode {
    const ALL: [Self; 3] = [Self::Auto, Self::SevenSec, Self::ThirtySec];

    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (7s, 30s on VPN or slow path)",
            Self::SevenSec => "7s",
            Self::ThirtySec => "30s",
        }
    }

    fn wait_secs_for(self, vpn_detected: bool, slow_path: bool) -> u64 {
        match self {
            Self::Auto => {
                if vpn_detected || slow_path {
                    VPN_CONNECTION_TIMEOUT_SECS
                } else {
                    7
                }
            }
            Self::SevenSec => 7,
            Self::ThirtySec => VPN_CONNECTION_TIMEOUT_SECS,
        }
    }
}

const NORMAL_CONNECTION_TIMEOUT_SECS: u64 = 7;
const VPN_CONNECTION_TIMEOUT_SECS: u64 = 30;
const VPN_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedCustomCrocRelay {
    id: String,
    endpoint: String,
    #[serde(default)]
    password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UserSettings {
    #[serde(default)]
    croc_recent_codes: Vec<String>,
    #[serde(default)]
    eazysendme_recent_codes: Vec<String>,
    #[serde(default)]
    croc_receive_recent_codes: Vec<String>,
    #[serde(default)]
    eazysendme_receive_recent_codes: Vec<String>,
    #[serde(default)]
    receive_output_dir: Option<String>,
    #[serde(default)]
    sendme_blob_dir_mode: SendmeBlobDirMode,
    #[serde(default)]
    sendme_blob_custom_dir: Option<String>,
    #[serde(default)]
    sendme_blob_cleanup_dirs: Vec<PathBuf>,
    #[serde(default = "default_sendme_one_shot")]
    sendme_one_shot: bool,
    #[serde(default)]
    skip_duplicate_files: bool,
    #[serde(default = "default_true")]
    croc_copy_to_clipboard: bool,
    #[serde(default)]
    croc_route_preference: CrocRoutePreference,
    #[serde(default)]
    always_unwrap_payload: Option<bool>,
    #[serde(default)]
    always_unwrap_croc: Option<bool>,
    #[serde(default)]
    always_unwrap_sendme: Option<bool>,
    #[serde(default)]
    croc_custom_relay: String,
    #[serde(default)]
    croc_saved_relays: Vec<SavedCustomCrocRelay>,
    #[serde(default)]
    croc_active_relay_id: Option<String>,
    #[serde(default)]
    native_engines_always_expanded: bool,
    #[serde(default)]
    eazysendme_custom_code: String,
    #[serde(default)]
    eazysendme_random_code: bool,
    #[serde(default = "default_transfer_cleanup_days")]
    transfer_cleanup_days: u32,
    #[serde(default = "default_true")]
    transfer_history_cap: bool,
    #[serde(default = "default_true")]
    eazysendme_auto_retry: bool,
    #[serde(default)]
    croc_custom_code: String,
    #[serde(default)]
    croc_use_custom_code: bool,
    #[serde(default)]
    croc_verify_sas_send: bool,
    #[serde(default)]
    croc_verify_sas_receive: bool,
    /// Close hides the window to the system tray instead of quitting.
    #[serde(default = "default_true")]
    minimize_to_tray: bool,
    /// Tray debug log to the temp dir (default off).
    #[serde(default)]
    tray_debug_log: bool,
    /// Maps croc code → cache entry containing Sendme ticket and sizes for that session.
    /// Persisted so local-blob retry works even after app restart or reset_transfer.
    #[serde(default)]
    eazysendme_code_ticket_map: HashMap<String, EazyCacheEntry>,
    #[serde(default)]
    troubleshoot_news: troubleshoot::GuideNews,
    #[serde(default)]
    theme_mode: ThemeMode,
    #[serde(default)]
    connection_delay_mode: ConnectionDelayMode,
    #[serde(default)]
    receive_thirty_sec_transfers_remaining: u8,
    #[serde(default)]
    send_thirty_sec_transfers_remaining: u8,
}

const CURRENT_STORAGE_COMPAT_EPOCH: u32 = 2;


fn default_true() -> bool {
    true
}

fn default_transfer_cleanup_days() -> u32 {
    7
}

const HISTORY_CAP_PER_DIRECTION: usize = 20;

fn default_sendme_one_shot() -> bool {
    true
}

#[derive(Clone)]
struct CrocSasPromptState {
    words: [String; 2],
    session: String,
    responder: std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<bool>>>>,
}

#[derive(Clone)]
struct CrocPartialPromptState {
    summary: String,
    total_bytes: u64,
    saved_bytes: u64,
    ready_to_save: bool,
    created_at_epoch_secs: u64,
    responder: std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<backend::CrocPartialDecision>>>>,
}

struct RelayPasswordVerifyJob {
    edit_id: Option<String>,
    endpoint: String,
    password: String,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: mpsc::Receiver<Result<(), String>>,
}

struct DataBeamApp {
    view: AppView,
    selected_tool: SelectedTool,
    history_return_view: AppView,
    settings_return_view: AppView,
    history_tab: croc_history::HistoryDirection,
    history_status_filter: croc_history::HistoryStatusFilter,
    history_engine_filter: croc_history::HistoryEngineFilter,
    history_resume: Option<croc_history::ReceiveEntry>,
    history_discard: Option<croc_history::ReceiveEntry>,
    history_send_discard: Option<croc_history::SendEntry>,
    history_clear_completed: Option<croc_history::HistoryDirection>,
    history_view_text: Option<(String, String)>,
    history_text_copied_until: Option<f64>,
    engine_info_open: bool,
    engine_info_tab: EngineInfoTab,
    history_code: String,
    history_review_entry: Option<String>,
    // 1 Hz-cached pending-review probe (finding 13): the review files were
    // opened/parsed every frame just for the tray-restore check below.
    pending_review_cache: Option<(String, Instant, bool)>,
    croc_sas_prompt: Option<CrocSasPromptState>,
    croc_partial_prompt: Option<CrocPartialPromptState>,
    active_send_entry: Option<croc_history::SendEntry>,
    native_receive_entry: Option<croc_history::ReceiveEntry>,
    native_receive_draft: Option<croc_history::ReceiveEntry>,

    tool_statuses: Vec<ToolStatus>,
    bundled_croc: Option<PathBuf>,
    bundled_sendme: Option<PathBuf>,
    size_update_tx: Option<mpsc::Sender<(PathBuf, u64)>>,
    size_update_rx: Option<mpsc::Receiver<(PathBuf, u64)>>,

    // Send
    send_items: Vec<SendItem>,
    reopened_send: Option<SendDraft>,
    recorded_send_active: bool,
    croc_custom_code: String,
    croc_use_custom_code: bool,
    croc_recent_codes: Vec<String>,
    croc_text_mode: bool,
    croc_text_value: String,
    skip_duplicate_files: bool,
    croc_copy_to_clipboard: bool,
    croc_route_preference: CrocRoutePreference,
    croc_verify_sas_send: bool,
    croc_verify_sas_receive: bool,
    transfer_is_send: Option<bool>,
    settings_load_blocked: bool,
    active_send_sas_resume_token: Option<String>,
    eazysendme_confirm_sas: bool,
    eazysendme_retry_confirm_sas: bool,

    // Receive
    receive_code: String,
    receive_output_dir: Option<PathBuf>,
    always_unwrap: bool,
    croc_custom_relay: String,
    croc_saved_relays: Vec<SavedCustomCrocRelay>,
    croc_active_relay_id: Option<String>,
    croc_relay_editor_open: bool,
    croc_relay_edit_id: Option<String>,
    croc_relay_draft_endpoint: String,
    croc_relay_draft_password: String,
    croc_relay_draft_show_password: bool,
    croc_relay_editor_error: Option<String>,
    croc_relay_help_open: bool,
    croc_custom_relay_check_rx: Option<(String, mpsc::Receiver<Result<bool, String>>)>,
    croc_relay_verify_job: Option<RelayPasswordVerifyJob>,
    croc_custom_relay_health: HashMap<String, Result<bool, String>>,
    pending_croc_clipboard_code: Option<String>,
    sendme_blob_dir_mode: SendmeBlobDirMode,
    sendme_blob_custom_dir: Option<PathBuf>,
    sendme_blob_cleanup_dirs: Vec<PathBuf>,

    // Transfer
    transfer_state: TransferState,
    transfer_progress: f32,
    transfer_code: Option<String>,
    croc_relay_notice: Option<String>,
    croc_suggest_sendme: bool,
    sendme_suggest_croc: bool,
    croc_browser_send: bool,
    transfer_log: Vec<String>,
    transfer_rx: Option<mpsc::Receiver<TransferMsg>>,
    transfer_handle: Option<ProcessHandle>,
    transfer_start_time: Option<f64>,
    transfer_total_bytes: Option<u64>,
    transfer_done_bytes: Option<u64>,
    transfer_speed_bps: Option<f64>,
    transfer_rate_updated_at: Option<Instant>,
    croc_has_live_rate: bool,
    croc_has_overall_progress: bool,
    croc_verifying: bool,
    transfer_speed_samples: Vec<f64>,
    latest_cli_progress_line: Option<String>,
    croc_file_progress: Option<(u64, u64)>,
    /// Live croc progressbar state: current bar's file name.
    croc_bar_file: Option<String>,
    /// Done bytes of the current file per its latest progressbar frame.
    croc_bar_done: u64,
    /// Total bytes of the current file per its latest progressbar frame.
    croc_bar_file_total: u64,
    /// Byte total of all files whose bars have completed (folded on file switch).
    croc_completed_bytes: u64,
    /// Time of the last parsed progressbar frame, for finalize-phase detection.
    croc_last_frame_at: Option<f64>,
    croc_received_text: Option<String>,
    croc_expect_text_payload: bool,
    /// Data path seen on this transfer (`Sending (...)` direction line),
    /// cleared per transfer. Croc mode only — never set from the EazySendme
    /// ticket leg (that leg's path says nothing about the sendme data leg).
    croc_route: Option<CrocRoute>,
    /// Shown once croc has joined the relay room: names the relay endpoint
    /// (with the peer-setup reminder for a custom relay).
    croc_custom_relay_notice: Option<String>,
    sendme_route: Option<SendmeRoute>,
    transfer_phase: TransferPhase,
    preparing_progress: f32,
    preparation_progress: Option<PreparationProgress>,
    preparation_updated_at: Option<Instant>,
    transfer_payload_start_time: Option<f64>,
    transfer_end_time: Option<f64>,
    eazysendme_auto_retry: bool,
    eazy_retry_count: u8,
    eazy_next_retry_time: Option<f64>,
    ticket_verification_deadline: Option<Instant>,
    sas_reject_deadline: Option<Instant>,
    ticket_verification_status: &'static str,
    croc_status_detail: &'static str,
    easy_receive_attempt: EasyReceiveAttempt,
    croc_qr_popup_open: bool,
    croc_text_popup_open: bool,
    croc_text_copied_until: Option<f64>,
    croc_relay_check_rx: Option<mpsc::Receiver<Vec<PublicRelayStatus>>>,
    croc_relay_results: Vec<PublicRelayStatus>,
    croc_relay_check_error: Option<String>,
    sendme_relay_check_rx: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    sendme_relay_result: Option<Result<Vec<String>, String>>,
    /// Tray debug log to temp file (default off; see tray::set_debug_enabled).
    tray_debug_log: bool,

    // EazySendme
    eazysendme_custom_code: String,
    eazysendme_random_code: bool,
    transfer_cleanup_days: u32,
    transfer_history_cap: bool,
    last_transfer_cleanup: Option<std::time::Instant>,
    eazysendme_recent_codes: Vec<String>,
    eazysendme_ticket: Option<String>,
    eazysendme_croc_handle: Option<ProcessHandle>,
    eazysendme_croc_rx: Option<mpsc::Receiver<TransferMsg>>,

    // Croc / EasySendMe receive
    croc_receive_recent_codes: Vec<String>,
    eazysendme_receive_recent_codes: Vec<String>,

    // Croc self-update (`croc update --check` → `croc update`, 6h cadence)
    croc_update_phase: CrocUpdatePhase,
    croc_update_check_rx: Option<mpsc::Receiver<CrocUpdateCheckResult>>,
    croc_update_apply_rx: Option<mpsc::Receiver<CrocUpdateApplyResult>>,
    croc_legacy_migration_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    // Background first-run managed-croc install (spawned in `new()` when no
    // cached copy exists; polled in `poll_managed_install`).
    managed_install_rx: Option<mpsc::Receiver<Option<PathBuf>>>,
    tool_detection_rx: Option<mpsc::Receiver<Vec<ToolStatus>>>,
    croc_update_last_check_at: Option<f64>,
    croc_update_startup_check_done: bool,

    // UI
    toast_msg: Option<(String, f64, Color32)>,
    animation_time: f64,
    drag_hover: bool,
    picker_block_until: f64,
    picker_in_flight: bool,
    picker_rx: Option<mpsc::Receiver<PickerResult>>,
    sendme_one_shot: bool,
    sendme_peer_connected: bool,
    sendme_had_transfer: bool,
    sendme_waiting_after_cycle: bool,
    sendme_last_activity: Option<f64>,
    sendme_active_transfers: usize,
    sendme_total_items: Option<u64>,
    sendme_done_bytes_est: u64,
    sendme_item_progress: HashMap<u64, u64>,
    sendme_item_totals: HashMap<u64, u64>,
    sendme_stream_done_base: u64,
    sendme_stream_last_done: Option<u64>,
    sendme_stream_last_total: Option<u64>,
    sendme_sender_payload_complete: bool,
    last_done_speed_sample: Option<(f64, u64)>,
    initialized_once: bool,
    native_engines_always_expanded: bool,
    /// Persisted map of croc_code → sendme_ticket for local-blob retry.
    eazysendme_code_ticket_map: HashMap<String, EazyCacheEntry>,

    cleanup_scan_rx: Option<mpsc::Receiver<blob_cleanup::Scan>>,
    cleanup_targets: Vec<PathBuf>,
    cleanup_bytes: u64,
    cleanup_prompt_open: bool,

    // System tray (close hides to tray when enabled).
    // Icon ownership stays here (dropping removes the icon); quit intent
    // and menu ids live in tray:: statics (shared with handler thread).
    minimize_to_tray: bool,
    window_in_tray: bool,
    #[cfg(any(target_os = "macos", test))]
    macos_hide_pending: bool,
    tray_quit_requested: bool,
    tray_state: Option<tray::TrayState>,
    tray_startup_pending: bool,
    #[cfg(target_os = "linux")]
    linux_tray_window_supported: bool,
    tray_action_rx: Option<mpsc::Receiver<tray::TrayRawEvent>>,
    #[cfg(all(any(windows, target_os = "linux"), feature = "release-single-instance"))]
    activation_listener: Option<activation::Listener>,
    /// Win32 HWND captured at startup, independent of the tray toggle, so a
    /// later toggle-time init still restores via direct Win32 wake.
    startup_hwnd: Option<isize>,
    /// Last-known-good inner size, recorded on healthy visible frames.
    /// Session-only (never persisted): stale geometry must not outlive it.
    last_good_inner: [f32; 2],
    /// One-shot launch repair done (see update()).
    launch_size_fixed: bool,
    troubleshoot_news: troubleshoot::GuideNews,
    troubleshoot_monitor: troubleshoot::GuideMonitor,
    croc_relay_monitor: croc_relays::CrocRelayMonitor,
    app_updater: app_update::AppUpdater,
    theme_mode: ThemeMode,
    theme_watcher: theme::SystemThemeWatcher,
    online_check: fn() -> bool,
    connection_delay_mode: ConnectionDelayMode,
    receive_thirty_sec_transfers_remaining: u8,
    send_thirty_sec_transfers_remaining: u8,
    vpn_detected: bool,
    peer_vpn_detected: bool,
    local_vpn_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    network_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    net_snapshot_state: std::sync::Arc<std::sync::Mutex<Option<(bool, u64)>>>,
    active_transfer_wait_secs: u64,
    active_transfer_extended_timeout: bool,
    vpn_checked_at: Option<Instant>,
    vpn_monitor: VpnMonitor,
    vpn_check: fn() -> bool,
    net_snapshot_check: fn() -> vpn::NetworkSnapshot,
    slow_link_check: fn() -> bool,
    history_cache_dirty: bool,
    history_cache_generation: u64,
    history_cache_dir: Option<PathBuf>,
    history_cache_loaded_at: Option<Instant>,
    // Off-thread history load (finding 9): decrypting every entry used to
    // run synchronously on the UI thread in ensure_history_cache.
    history_load_rx: Option<
        std::sync::mpsc::Receiver<(
            u64,
            PathBuf,
            Vec<(croc_history::ReceiveEntry, String)>,
            Vec<croc_history::SendEntry>,
        )>,
    >,
    history_load_in_flight: bool,
    cached_receive_history: Vec<(croc_history::ReceiveEntry, String)>,
    cached_send_history: Vec<croc_history::SendEntry>,
    cached_resume_can_change_code: Option<(String, bool)>,
    cached_blob_dir_size: Option<(String, Option<PathBuf>, u64, Instant)>,
    settings_dirty_at: Option<Instant>,
    updater_manual_click: bool,
}

struct VpnMonitorControl {
    active_polling: bool,
    force_refresh: bool,
    stopped: bool,
    check_fn: fn() -> bool,
    snapshot_fn: fn() -> vpn::NetworkSnapshot,
    wake: Option<egui::Context>,
    local_vpn_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    network_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    net_snapshot_state: std::sync::Arc<std::sync::Mutex<Option<(bool, u64)>>>,
    tx: Option<mpsc::Sender<bool>>,
    last_reported: Option<bool>,
}

struct VpnMonitorShared {
    state: std::sync::Mutex<VpnMonitorControl>,
    cv: std::sync::Condvar,
}

struct VpnMonitor {
    shared: std::sync::Arc<VpnMonitorShared>,
    rx: Option<mpsc::Receiver<bool>>,
    started: bool,
}

fn probe_network_state(
    check_fn: fn() -> bool,
    snapshot_fn: fn() -> vpn::NetworkSnapshot,
) -> (bool, u64) {
    if std::ptr::fn_addr_eq(check_fn, vpn::is_vpn_active as fn() -> bool)
        && std::ptr::fn_addr_eq(snapshot_fn, vpn::network_snapshot as fn() -> vpn::NetworkSnapshot)
    {
        let snap = snapshot_fn();
        return (snap.vpn_active, snap.interface_signature);
    }
    (check_fn(), snapshot_fn().interface_signature)
}

fn record_network_probe_state(
    active: bool,
    interface_signature: u64,
    local_vpn_flag: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    network_epoch: &std::sync::Arc<std::sync::atomic::AtomicU64>,
    snapshot_state: &std::sync::Arc<std::sync::Mutex<Option<(bool, u64)>>>,
) -> bool {
    local_vpn_flag.store(active, std::sync::atomic::Ordering::Relaxed);
    let mut changed = false;
    {
        let mut guard = snapshot_state.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            Some((prev_vpn, prev_sig)) => {
                if prev_vpn != active || (prev_sig != 0 && interface_signature != 0 && prev_sig != interface_signature) {
                    changed = true;
                }
            }
            None => {}
        }
        *guard = Some((active, interface_signature));
    }
    if changed {
        clear_slow_network_link();
        sendme_native::notify_network_change();
        network_epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    changed
}

impl VpnMonitor {
    fn with_network_state(
        local_vpn_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
        network_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
        net_snapshot_state: std::sync::Arc<std::sync::Mutex<Option<(bool, u64)>>>,
        check_fn: fn() -> bool,
        snapshot_fn: fn() -> vpn::NetworkSnapshot,
    ) -> Self {
        Self {
            shared: std::sync::Arc::new(VpnMonitorShared {
                state: std::sync::Mutex::new(VpnMonitorControl {
                    active_polling: false,
                    force_refresh: false,
                    stopped: false,
                    check_fn,
                    snapshot_fn,
                    wake: None,
                    local_vpn_flag,
                    network_epoch,
                    net_snapshot_state,
                    tx: None,
                    last_reported: None,
                }),
                cv: std::sync::Condvar::new(),
            }),
            rx: None,
            started: false,
        }
    }

    fn ensure_started(
        &mut self,
        ctx: &egui::Context,
        local_vpn_flag: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        network_epoch: &std::sync::Arc<std::sync::atomic::AtomicU64>,
        net_snapshot_state: &std::sync::Arc<std::sync::Mutex<Option<(bool, u64)>>>,
        check_fn: fn() -> bool,
        snapshot_fn: fn() -> vpn::NetworkSnapshot,
        active_polling: bool,
        force_refresh: bool,
    ) {
        let mut wake_worker = false;
        let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.local_vpn_flag = std::sync::Arc::clone(local_vpn_flag);
        guard.network_epoch = std::sync::Arc::clone(network_epoch);
        guard.net_snapshot_state = std::sync::Arc::clone(net_snapshot_state);
        guard.check_fn = check_fn;
        guard.snapshot_fn = snapshot_fn;
        guard.wake = Some(ctx.clone());
        if active_polling && !guard.active_polling {
            wake_worker = true;
            guard.force_refresh = true;
        }
        guard.active_polling = active_polling;
        if force_refresh {
            guard.force_refresh = true;
            wake_worker = true;
        }
        if !self.started {
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            guard.tx = Some(tx);
            self.started = true;
            let shared = std::sync::Arc::clone(&self.shared);
            drop(guard);
            if thread::Builder::new()
                .name("databeam-vpn-monitor".to_string())
                .spawn(move || Self::worker_loop(shared))
                .is_err()
            {
                self.started = false;
                self.rx = None;
                self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).tx = None;
                return;
            }
            self.shared.cv.notify_one();
            return;
        }
        drop(guard);
        if wake_worker {
            self.shared.cv.notify_one();
        }
    }

    fn record_status(&self, active: bool) {
        let mut guard = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_reported = Some(active);
    }

    fn worker_loop(shared: std::sync::Arc<VpnMonitorShared>) {
        loop {
            let (check_fn, snapshot_fn, force) = {
                let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if guard.stopped {
                        return;
                    }
                    if guard.force_refresh {
                        guard.force_refresh = false;
                        break (guard.check_fn, guard.snapshot_fn, true);
                    }
                    if !guard.active_polling {
                        // Hidden & idle in tray or minimized: park completely with zero polling/repaints.
                        guard = shared.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let (next, wait_res) = shared
                        .cv
                        .wait_timeout(guard, VPN_POLL_INTERVAL)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next;
                    if guard.stopped {
                        return;
                    }
                    if guard.force_refresh {
                        guard.force_refresh = false;
                        break (guard.check_fn, guard.snapshot_fn, true);
                    }
                    if wait_res.timed_out() && guard.active_polling {
                        break (guard.check_fn, guard.snapshot_fn, false);
                    }
                }
            };
            let (active, interface_signature) = probe_network_state(check_fn, snapshot_fn);
            let (flag, epoch, snap_state) = {
                let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard.stopped {
                    return;
                }
                (
                    std::sync::Arc::clone(&guard.local_vpn_flag),
                    std::sync::Arc::clone(&guard.network_epoch),
                    std::sync::Arc::clone(&guard.net_snapshot_state),
                )
            };
            let _ = record_network_probe_state(active, interface_signature, &flag, &epoch, &snap_state);
            let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.stopped {
                return;
            }
            let is_first = guard.last_reported.is_none();
            let changed = guard.last_reported.is_some_and(|prev| prev != active);
            guard.last_reported = Some(active);
            if is_first || changed || force {
                if let Some(tx) = &guard.tx {
                    let _ = tx.send(active);
                }
                if is_first || changed {
                    if let Some(wake) = &guard.wake {
                        wake.request_repaint();
                    }
                }
            }
        }
    }
}

impl Drop for VpnMonitor {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.shared.state.lock() {
            guard.stopped = true;
            guard.tx = None;
            guard.wake = None;
        }
        self.shared.cv.notify_all();
    }
}

const OFFLINE_TRANSFER_TOAST: &str =
    "Device is offline. Currently DataBeam does not support offline transfer.";

/// Returns `true` when `endpoint` targets a loopback, private RFC1918/ULA, link-local, or `.local`
/// relay host that can operate over LAN without internet connectivity.
fn is_private_or_local_host(endpoint: &str) -> bool {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return false;
    }
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if trimmed.matches(':').count() == 1 {
        trimmed.split(':').next().unwrap_or("")
    } else {
        trimmed
    };
    let lower = host.trim().to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".local") {
        return true;
    }
    match lower.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            v4.is_private() || v4.is_loopback() || v4.is_link_local()
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
        Err(_) => false,
    }
}

impl Drop for DataBeamApp {
    fn drop(&mut self) {
        if self.settings_dirty_at.is_some() {
            self.persist_user_settings();
        }
        if let Some(handle) = &self.transfer_handle {
            handle.cancel_on_exit();
        }
        if let Some(handle) = &self.eazysendme_croc_handle {
            handle.request_cancel();
        }
    }
}

/// Selects the initial transfer engine, preferring EasySendMe when both engines exist.
fn default_startup_tool(statuses: &[ToolStatus]) -> SelectedTool {
    let available = |tool| statuses.iter().any(|s| s.tool == tool && s.available);
    match (available(Tool::Sendme), available(Tool::Croc)) {
        (true, true) => SelectedTool::EazySendme,
        (true, false) => SelectedTool::Sendme,
        (false, true) => SelectedTool::Croc,
        (false, false) => SelectedTool::EazySendme,
    }
}

impl Default for DataBeamApp {
    fn default() -> Self {
        let local_vpn_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let network_epoch = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let net_snapshot_state = std::sync::Arc::new(std::sync::Mutex::new(None));
        #[cfg(test)]
        let vpn_check: fn() -> bool = || false;
        #[cfg(not(test))]
        let vpn_check: fn() -> bool = vpn::is_vpn_active;
        #[cfg(test)]
        let net_snapshot_check: fn() -> vpn::NetworkSnapshot = vpn::NetworkSnapshot::default;
        #[cfg(not(test))]
        let net_snapshot_check: fn() -> vpn::NetworkSnapshot = vpn::network_snapshot;
        let vpn_monitor = VpnMonitor::with_network_state(
            std::sync::Arc::clone(&local_vpn_flag),
            std::sync::Arc::clone(&network_epoch),
            std::sync::Arc::clone(&net_snapshot_state),
            vpn_check,
            net_snapshot_check,
        );
        Self {
            view: AppView::Home,
            selected_tool: SelectedTool::EazySendme,
            history_return_view: AppView::Home,
            settings_return_view: AppView::Home,
            history_tab: croc_history::HistoryDirection::Receive,
            history_status_filter: croc_history::HistoryStatusFilter::All,
            history_engine_filter: croc_history::HistoryEngineFilter::All,
            history_resume: None,
            history_discard: None,
            history_send_discard: None,
            history_clear_completed: None,
            history_view_text: None,
            history_text_copied_until: None,
            engine_info_open: false,
            engine_info_tab: EngineInfoTab::Pros,
            history_code: String::new(),
            history_review_entry: None,
            pending_review_cache: None,
            croc_sas_prompt: None,
            croc_partial_prompt: None,
            active_send_entry: None,
            native_receive_entry: None,
            native_receive_draft: None,
            tool_statuses: Vec::new(),
            bundled_croc: None,
            bundled_sendme: None,
            size_update_tx: None,
            size_update_rx: None,
            send_items: Vec::new(),
            reopened_send: None,
            recorded_send_active: false,
            croc_custom_code: String::new(),
            croc_use_custom_code: false,
            croc_recent_codes: Vec::new(),
            croc_text_mode: false,
            croc_text_value: String::new(),
            skip_duplicate_files: false,
            croc_copy_to_clipboard: true,
            croc_route_preference: CrocRoutePreference::default(),
            croc_verify_sas_send: false,
            croc_verify_sas_receive: false,
            transfer_is_send: None,
            settings_load_blocked: false,
            active_send_sas_resume_token: None,
            eazysendme_confirm_sas: false,
            eazysendme_retry_confirm_sas: false,
            receive_code: String::new(),
            receive_output_dir: None,
            always_unwrap: true,
            croc_custom_relay: String::new(),
            croc_saved_relays: Vec::new(),
            croc_active_relay_id: None,
            croc_relay_editor_open: false,
            croc_relay_edit_id: None,
            croc_relay_draft_endpoint: String::new(),
            croc_relay_draft_password: String::new(),
            croc_relay_draft_show_password: false,
            croc_relay_editor_error: None,
            croc_relay_help_open: false,
            croc_custom_relay_check_rx: None,
            croc_relay_verify_job: None,
            croc_custom_relay_health: HashMap::new(),
            pending_croc_clipboard_code: None,
            sendme_blob_dir_mode: SendmeBlobDirMode::DownloadDir,
            sendme_blob_custom_dir: None,
            sendme_blob_cleanup_dirs: Vec::new(),
            transfer_state: TransferState::Idle,
            transfer_progress: 0.0,
            transfer_code: None,
            croc_relay_notice: None,
            croc_suggest_sendme: false,
            sendme_suggest_croc: false,
            croc_browser_send: false,
            transfer_log: Vec::new(),
            transfer_rx: None,
            transfer_handle: None,
            transfer_start_time: None,
            transfer_total_bytes: None,
            transfer_done_bytes: None,
            transfer_speed_bps: None,
            transfer_rate_updated_at: None,
            croc_has_live_rate: false,
            croc_has_overall_progress: false,
            croc_verifying: false,
            transfer_speed_samples: Vec::new(),
            latest_cli_progress_line: None,
            croc_file_progress: None,
            croc_bar_file: None,
            croc_bar_done: 0,
            croc_bar_file_total: 0,
            croc_completed_bytes: 0,
            croc_last_frame_at: None,
            croc_received_text: None,
            croc_expect_text_payload: false,
            croc_route: None,
            croc_custom_relay_notice: None,
            sendme_route: None,
            transfer_phase: TransferPhase::Preparing,
            preparing_progress: 0.0,
            preparation_progress: None,
            preparation_updated_at: None,
            transfer_payload_start_time: None,
            transfer_end_time: None,
            eazysendme_auto_retry: true,
            eazy_retry_count: 0,
            eazy_next_retry_time: None,
            ticket_verification_deadline: None,
            sas_reject_deadline: None,
            ticket_verification_status: "",
            croc_status_detail: "",
            easy_receive_attempt: EasyReceiveAttempt::New,
            croc_qr_popup_open: false,
            croc_text_popup_open: false,
            croc_text_copied_until: None,
            tray_debug_log: false,
            toast_msg: None,
            animation_time: 0.0,
            drag_hover: false,
            picker_block_until: 0.0,
            picker_in_flight: false,
            picker_rx: None,
            sendme_one_shot: true,
            sendme_peer_connected: false,
            sendme_had_transfer: false,
            sendme_waiting_after_cycle: false,
            sendme_last_activity: None,
            sendme_active_transfers: 0,
            sendme_total_items: None,
            sendme_done_bytes_est: 0,
            sendme_item_progress: HashMap::new(),
            sendme_item_totals: HashMap::new(),
            sendme_stream_done_base: 0,
            sendme_stream_last_done: None,
            sendme_stream_last_total: None,
            sendme_sender_payload_complete: false,
            last_done_speed_sample: None,
            initialized_once: false,
            eazysendme_custom_code: String::new(),
            eazysendme_random_code: false,
            transfer_cleanup_days: default_transfer_cleanup_days(),
            transfer_history_cap: true,
            last_transfer_cleanup: None,
            eazysendme_recent_codes: Vec::new(),
            eazysendme_ticket: None,
            eazysendme_croc_handle: None,
            eazysendme_croc_rx: None,
            croc_receive_recent_codes: Vec::new(),
            eazysendme_receive_recent_codes: Vec::new(),
            croc_relay_check_rx: None,
            croc_relay_results: Vec::new(),
            croc_relay_check_error: None,
            sendme_relay_check_rx: None,
            sendme_relay_result: None,
            croc_update_phase: CrocUpdatePhase::Idle,
            croc_update_check_rx: None,
            croc_update_apply_rx: None,
            croc_legacy_migration_rx: None,
            managed_install_rx: None,
            tool_detection_rx: None,
            croc_update_last_check_at: None,
            croc_update_startup_check_done: false,
            native_engines_always_expanded: false,
            eazysendme_code_ticket_map: HashMap::new(),
            cleanup_scan_rx: None,
            cleanup_targets: Vec::new(),
            cleanup_bytes: 0,
            cleanup_prompt_open: false,
            minimize_to_tray: cfg!(target_os = "windows"),
            window_in_tray: false,
            #[cfg(any(target_os = "macos", test))]
            macos_hide_pending: false,
            tray_quit_requested: false,
            tray_state: None,
            tray_startup_pending: true,
            #[cfg(target_os = "linux")]
            linux_tray_window_supported: false,
            tray_action_rx: None,
            #[cfg(all(any(windows, target_os = "linux"), feature = "release-single-instance"))]
            activation_listener: None,
            startup_hwnd: None,
            last_good_inner: [WINDOW_DEFAULT_W, WINDOW_DEFAULT_H],
            launch_size_fixed: false,
            troubleshoot_news: troubleshoot::GuideNews::default(),
            troubleshoot_monitor: troubleshoot::GuideMonitor::default(),
            croc_relay_monitor: croc_relays::CrocRelayMonitor::default(),
            app_updater: {
                #[allow(unused_mut)]
                let mut updater = app_update::AppUpdater::default();
                #[cfg(test)]
                updater.set_online_probe(|| true);
                updater
            },
            theme_mode: ThemeMode::default(),
            theme_watcher: theme::SystemThemeWatcher::default(),
            #[cfg(test)]
            online_check: || true,
            #[cfg(not(test))]
            // Non-blocking cached probe: UI paths must never stall on the
            // synchronous 2.5 s WAN probe (see has_internet_route_cached).
            online_check: app_update::has_internet_route_cached,
            connection_delay_mode: ConnectionDelayMode::Auto,
            receive_thirty_sec_transfers_remaining: 0,
            send_thirty_sec_transfers_remaining: 0,
            vpn_detected: false,
            peer_vpn_detected: false,
            local_vpn_flag,
            network_epoch,
            net_snapshot_state,
            active_transfer_wait_secs: NORMAL_CONNECTION_TIMEOUT_SECS,
            active_transfer_extended_timeout: false,
            vpn_checked_at: None,
            vpn_monitor,
            vpn_check,
            net_snapshot_check,
            #[cfg(test)]
            slow_link_check: || false,
            #[cfg(not(test))]
            slow_link_check: backend::is_slow_network_link_recent,
            history_cache_dirty: true,
            history_cache_generation: 0,
            history_cache_dir: None,
            history_cache_loaded_at: None,
            history_load_rx: None,
            history_load_in_flight: false,
            cached_receive_history: Vec::new(),
            cached_send_history: Vec::new(),
            cached_resume_can_change_code: None,
            cached_blob_dir_size: None,
            settings_dirty_at: None,
            updater_manual_click: false,
        }
    }
}

impl DataBeamApp {
    fn effective_progress(&self) -> f32 {
        match self.transfer_phase {
            TransferPhase::Preparing
            | TransferPhase::WaitingForReceiver
            | TransferPhase::EazySharingTicket
            | TransferPhase::EazyWaitingForPeer => 0.0,
            TransferPhase::Transferring => {
                if self.selected_tool == SelectedTool::Croc && self.croc_file_progress.is_some() {
                    return self.transfer_progress.clamp(0.0, 1.0);
                }
                let mut progress = self.transfer_progress.clamp(0.0, 1.0);
                if let (Some(done), Some(total)) =
                    (self.transfer_done_bytes, self.transfer_total_bytes)
                {
                    if total > 0 {
                        let byte_ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
                        progress = progress.max(byte_ratio);
                    }
                }
                progress
            }
        }
    }

    fn push_speed_sample(&mut self, speed_bps: f64) {
        if !speed_bps.is_finite() || speed_bps < 0.0 || (self.selected_tool == SelectedTool::Croc && self.croc_has_live_rate) {
            return;
        }
        // Native engine rates already use a one-second rolling window.
        self.transfer_speed_bps = Some(speed_bps);
        self.transfer_rate_updated_at = Some(Instant::now());
    }

    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::configure_fonts(&cc.egui_ctx);

        let mut app = Self::default();
        let compat_cleared = app.apply_storage_compat_break_if_needed();
        app.load_user_settings();
        if app.theme_mode == ThemeMode::System {
            app.theme_watcher.ensure_started(&cc.egui_ctx);
        }
        theme::apply_theme_mode(&cc.egui_ctx, app.theme_mode);
        let (size_tx, size_rx) = mpsc::channel();
        app.size_update_tx = Some(size_tx);
        app.size_update_rx = Some(size_rx);

        let (croc_path, sendme_path) = init_bundled_binaries_fast();
        app.bundled_croc = croc_path;
        app.bundled_sendme = sendme_path;

        // Retry installation on a worker if initial cache extraction failed.
        // A version-verified patched system engine can also serve transfers.
        if app.bundled_croc.is_none() {
            let (tx, rx) = mpsc::channel();
            app.managed_install_rx = Some(rx);
            let wake = cc.egui_ctx.clone();
            app.transfer_log
                .push("Preparing the patched Croc engine…".to_string());
            backend::spawn_worker(move || {
                let path = install_managed_binary(&Tool::Croc);
                let _ = tx.send(path);
                wake.request_repaint();
            });
        }

        // No external program may hold up first paint, including --version
        // or macOS quarantine handling for an already-cached croc.
        app.tool_statuses = detect_tool_paths(app.bundled_croc.as_ref());
        app.start_tool_detection(&cc.egui_ctx);

        // Capture the HWND unconditionally: a later toggle-time init needs
        // it for the direct Win32 wake even when no tray init runs now.
        // No tray objects are created while the toggle is off.
        use raw_window_handle::HasWindowHandle as _;
        app.startup_hwnd = cc
            .window_handle()
            .ok()
            .and_then(|handle| tray::hwnd_from_raw(handle.as_raw()));
        #[cfg(target_os = "linux")]
        {
            app.linux_tray_window_supported = cc.window_handle().ok()
                .is_some_and(|handle| linux_desktop::supports_hide(handle.as_raw()));
        }

        // Tray initialization is deferred until the native event loop is running.

        #[cfg(all(any(windows, target_os = "linux"), feature = "release-single-instance"))]
        {
            app.activation_listener = activation::Listener::start(cc.egui_ctx.clone(), app.startup_hwnd)
                .map_err(|error| eprintln!("Could not enable window activation: {error}")).ok();
        }

        // Start with EasySendMe when both engines are available.
        app.selected_tool = default_startup_tool(&app.tool_statuses);
        app.start_vpn_check(&cc.egui_ctx);
        app.load_interrupted_send();

        if compat_cleared {
            app.transfer_log.push(
                "Cleared previous transfer history and partials after a storage-incompatible update."
                    .to_string(),
            );
            app.show_toast(
                "Cleared previous transfers and partials after an incompatible update.".to_string(),
                WARNING,
            );
        }
        if let Some(message) = app_update::restart_result() {
            let color = if message.starts_with("Updated to") { SUCCESS } else { ERROR };
            app.show_toast(message.clone(), color);
            app.app_updater.status = Some(message);
        }
        app
    }

    fn settings_file_path() -> Option<PathBuf> {
        // Overridable for tests (per-thread so parallel tests never clobber
        // each other's settings file) and portable installs.
        #[cfg(test)]
        {
            return parse_tests::thread_settings_file_override();
        }
        #[cfg(not(test))]
        {
            if let Some(custom) = std::env::var_os("DATABEAM_SETTINGS_FILE") {
                let custom = PathBuf::from(custom);
                if !custom.as_os_str().is_empty() {
                    return Some(custom);
                }
            }
            static CACHED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
            CACHED
                .get_or_init(|| {
                    let base = dirs::config_dir()
                        .or_else(dirs::data_local_dir)
                        .or_else(dirs::cache_dir)
                        .or_else(dirs::home_dir)?;
                    Some(base.join("databeam").join("settings.json"))
                })
                .clone()
        }
    }

    fn send_draft_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.with_file_name("unfinished-send.json"))
    }

    fn compat_epoch_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.with_file_name("compat-epoch"))
    }

    fn apply_storage_compat_break_if_needed(&mut self) -> bool {
        let Some(settings_path) = Self::settings_file_path() else {
            return false;
        };
        let Some(cfg_dir) = settings_path.parent() else {
            return false;
        };
        let Some(epoch_path) = Self::compat_epoch_path() else {
            return false;
        };
        let existing_epoch = fs::read_to_string(&epoch_path)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok());
        if existing_epoch.is_some_and(|v| v >= CURRENT_STORAGE_COMPAT_EPOCH) {
            return false;
        }
        let draft_path = Self::send_draft_path();
        let history_dir = Self::croc_history_path();
        let send_dir = Self::send_history_path();
        let had_prior_state = epoch_path.exists()
            || settings_path.exists()
            || draft_path.as_ref().is_some_and(|p| p.exists())
            || history_dir.as_ref().is_some_and(|p| p.exists())
            || send_dir.as_ref().is_some_and(|p| p.exists());
        if !had_prior_state {
            let _ = secure_storage::write_bytes_atomic(
                cfg_dir,
                &epoch_path,
                CURRENT_STORAGE_COMPAT_EPOCH.to_string().as_bytes(),
                true,
            );
            return false;
        }

        let mut blob_roots = vec![blob_cleanup::absolute(&std::env::temp_dir())];
        let mut receive_dests = Vec::new();
        if let Some(dl) = dirs::download_dir() {
            let dl = blob_cleanup::absolute(&dl);
            if !blob_roots.contains(&dl) {
                blob_roots.push(dl.clone());
            }
            receive_dests.push(dl);
        }
        let preserved_settings = if settings_path.exists() {
            match secure_storage::read_encrypted_or_legacy_json::<UserSettings>(
                cfg_dir,
                &settings_path,
                b"databeam:settings:v1",
            ) {
                Ok((mut settings, _)) => {
                    for dir in settings.sendme_blob_cleanup_dirs.drain(..) {
                        if !dir.as_os_str().is_empty() {
                            let abs = blob_cleanup::absolute(&dir);
                            if !blob_roots.contains(&abs) {
                                blob_roots.push(abs);
                            }
                        }
                    }
                    if let Some(custom) = settings
                        .sendme_blob_custom_dir
                        .as_ref()
                        .filter(|s| !s.trim().is_empty())
                    {
                        let abs = blob_cleanup::absolute(Path::new(custom));
                        if !blob_roots.contains(&abs) {
                            blob_roots.push(abs);
                        }
                    }
                    if let Some(out) = settings
                        .receive_output_dir
                        .as_ref()
                        .filter(|s| !s.trim().is_empty())
                    {
                        let abs = blob_cleanup::absolute(Path::new(out));
                        if !receive_dests.contains(&abs) {
                            receive_dests.push(abs);
                        }
                    }
                    settings.croc_recent_codes.clear();
                    settings.eazysendme_recent_codes.clear();
                    settings.croc_receive_recent_codes.clear();
                    settings.eazysendme_receive_recent_codes.clear();
                    settings.eazysendme_code_ticket_map.clear();
                    settings.croc_custom_code.clear();
                    settings.croc_use_custom_code = false;
                    settings.eazysendme_custom_code.clear();
                    settings.croc_verify_sas_send = false;
                    settings.croc_verify_sas_receive = false;
                    Some(settings)
                }
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => None,
                Err(_) => return false,
            }
        } else {
            None
        };

        blob_cleanup::clear_all_for_compat_break(blob_roots);
        if let (Some(h), Some(s)) = (history_dir.as_deref(), send_dir.as_deref()) {
            croc_history::clear_all_for_compat_break(h, s, &receive_dests);
        }
        if let Some(draft) = draft_path {
            let _ = fs::remove_file(draft);
        }
        if settings_path.exists() {
            if let Some(cleaned) = preserved_settings {
                if secure_storage::write_encrypted_json_atomic(
                    cfg_dir,
                    cfg_dir,
                    &settings_path,
                    &cleaned,
                    b"databeam:settings:v1",
                    true,
                    true,
                )
                .is_err()
                {
                    return true;
                }
            } else if fs::remove_file(&settings_path).is_err() {
                return true;
            }
        }
        let _ = secure_storage::write_bytes_atomic(
            cfg_dir,
            &epoch_path,
            CURRENT_STORAGE_COMPAT_EPOCH.to_string().as_bytes(),
            true,
        );
        true
    }

    fn load_interrupted_send(&mut self) {
        self.reopened_send = Self::send_draft_path()
            .and_then(|path| {
                let parent = path.parent()?;
                let (draft, was_legacy) = secure_storage::read_encrypted_or_legacy_json::<SendDraft>(
                    parent,
                    &path,
                    b"databeam:send-draft:v1",
                )
                .ok()?;
                if was_legacy {
                    let _ = draft.store(&path);
                }
                Some(draft)
            })
            .filter(|draft| !draft.paths.is_empty() || draft.text.is_some());
        if let Some(draft) = &self.reopened_send {
            self.view = AppView::Send;
            self.selected_tool = draft.tool;
        }
    }

    fn send_payload_title(paths: &[PathBuf], text: Option<&str>) -> String {
        if let Some(title) = text.and_then(croc_history::text_history_title) {
            return title;
        }
        if let Some(first) = paths.first() {
            let name = first
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| first.to_string_lossy().into_owned());
            if paths.len() > 1 {
                return format!("{name} + {} more", paths.len() - 1);
            }
            return name;
        }
        "Send transfer".into()
    }

    fn current_send_engine(&self) -> croc_history::TransferEngine {
        match self.selected_tool {
            SelectedTool::Croc => croc_history::TransferEngine::Croc,
            SelectedTool::Sendme => croc_history::TransferEngine::Sendme,
            SelectedTool::EazySendme => croc_history::TransferEngine::EasySendMe,
        }
    }

    fn begin_send_history(
        &mut self,
        text: Option<String>,
        custom_code: Option<String>,
        total: u64,
        is_auto: bool,
    ) {
        if is_auto && self.active_send_entry.is_some() {
            return;
        }
        let paths: Vec<PathBuf> = self
            .send_items
            .iter()
            .map(|item| std::path::absolute(&item.path).unwrap_or_else(|_| item.path.clone()))
            .collect();
        let title = Self::send_payload_title(&paths, text.as_deref());
        let mut entry = croc_history::SendEntry {
            id: format!("{:032x}", rand::random::<u128>()),
            mode: self.current_send_engine(),
            title,
            paths,
            text,
            code: custom_code,
            ticket: None,
            broadcast: self.selected_tool == SelectedTool::Sendme && !self.sendme_one_shot,
            browser: self.selected_tool == SelectedTool::Croc && self.croc_browser_send,
            total,
            complete: false,
            updated: 0,
            updated_subsec_nanos: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            sas_resume_token: (self.selected_tool == SelectedTool::Croc && !self.croc_browser_send)
                .then(|| self.active_send_sas_resume_token.clone())
                .flatten(),
            error: String::new(),
        };
        if let Some(dir) = Self::send_history_path() {
            let _ = croc_history::save_send(&dir, &mut entry);
            if self.transfer_history_cap {
                croc_history::cap_sends(&dir, HISTORY_CAP_PER_DIRECTION, Some(entry.id.as_str()));
            }
        }
        self.active_send_entry = Some(entry);
    }

    fn active_transfer_is_send(&self) -> bool {
        self.transfer_is_send
            .unwrap_or(self.view == AppView::Send)
    }

    fn update_send_history(&mut self, complete: bool, error: Option<String>) {
        if !self.active_transfer_is_send() {
            return;
        }
        let Some(entry) = self.active_send_entry.as_mut() else {
            return;
        };
        if let Some(total) = self.transfer_total_bytes {
            entry.total = entry.total.max(total);
        }
        if let Some(route) = self.croc_route.or_else(|| {
            self.sendme_route.map(|r| match r {
                SendmeRoute::Direct => CrocRoute::Direct,
                SendmeRoute::Relay | SendmeRoute::DirectAndRelay => CrocRoute::Relay,
            })
        }) {
            entry.route = Some(route);
        }
        if let Some(start) = self.transfer_payload_start_time.or(self.transfer_start_time) {
            entry.elapsed_ms = Some(((self.animation_time - start).max(0.0) * 1000.0) as u64);
        }
        if complete {
            entry.complete = true;
            entry.completed_at.get_or_insert_with(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            });
            entry.sas_resume_token = None;
            entry.error.clear();
        } else if let Some(err) = error {
            if !entry.complete {
                entry.error = err;
            }
        }
        if let Some(dir) = Self::send_history_path() {
            let _ = croc_history::save_send(&dir, entry);
            if self.transfer_history_cap {
                let keep_id = entry.id.clone();
                croc_history::cap_sends(&dir, HISTORY_CAP_PER_DIRECTION, Some(keep_id.as_str()));
            }
            self.invalidate_history_cache();
        }
    }

    fn respond_croc_sas_prompt(&mut self, approved: bool) {
        if let Some(prompt) = self.croc_sas_prompt.take() {
            if let Some(tx) = prompt.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(approved);
            }
        }
    }

    fn respond_croc_partial_prompt(&mut self, decision: backend::CrocPartialDecision) {
        if let Some(prompt) = self.croc_partial_prompt.take() {
            if let Some(tx) = prompt.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(decision);
            }
        }
    }

    fn record_send_draft(&mut self, text: Option<String>, custom_code: Option<String>) {
        let draft = SendDraft {
            tool: self.selected_tool,
            paths: self.send_items.iter().map(|item|
                std::path::absolute(&item.path).unwrap_or_else(|_| item.path.clone())
            ).collect(),
            text,
            custom_code,
            browser: self.selected_tool == SelectedTool::Croc && self.croc_browser_send,
            broadcast: self.selected_tool == SelectedTool::Sendme && !self.sendme_one_shot,
            sas_resume_token: (self.selected_tool == SelectedTool::Croc && !self.croc_browser_send)
                .then(|| self.active_send_sas_resume_token.clone())
                .flatten(),
        };
        self.recorded_send_active = Self::send_draft_path()
            .is_some_and(|path| draft.store(&path).is_ok());
        if self.recorded_send_active {
            self.reopened_send = None;
        } else {
            self.show_toast("Could not save this send for recovery after closing DataBeam.".into(), WARNING);
        }
    }

    fn set_send_sas_resume_token(&mut self, token: Option<&str>) {
        let clean = token.and_then(backend::normalize_sas_resume_token);
        if clean.is_some() && !self.croc_verify_sas_send {
            return;
        }
        self.active_send_sas_resume_token = clean.clone();
        let mut draft_needs_disk_update = self.recorded_send_active;
        if let Some(draft) = self.reopened_send.as_mut() {
            if draft.sas_resume_token != clean {
                draft.sas_resume_token = clean.clone();
                draft_needs_disk_update = true;
            }
        }
        if draft_needs_disk_update {
            if let Some(path) = Self::send_draft_path() {
                if let Some(parent) = path.parent() {
                    if let Ok((mut draft, _)) = secure_storage::read_encrypted_or_legacy_json::<SendDraft>(
                        parent,
                        &path,
                        b"databeam:send-draft:v1",
                    ) {
                        if draft.sas_resume_token != clean {
                            draft.sas_resume_token = clean.clone();
                            let _ = draft.store(&path);
                        }
                    }
                }
            }
        }
        if let Some(entry) = self.active_send_entry.as_mut() {
            if entry.sas_resume_token != clean {
                entry.sas_resume_token = clean;
                if let Some(dir) = Self::send_history_path() {
                    let _ = croc_history::save_send(&dir, entry);
                    self.invalidate_history_cache();
                }
            }
        }
    }

    fn clear_send_sas_resume_token(&mut self) {
        self.set_send_sas_resume_token(None);
    }

    fn clear_send_draft(&mut self) {
        if let Some(path) = Self::send_draft_path() {
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    self.show_toast(format!("Could not clear the saved send: {error}"), WARNING);
                    return;
                }
            }
        }
        self.recorded_send_active = false;
        self.reopened_send = None;
    }

    fn restore_send_draft(&mut self, draft: SendDraft) -> bool {
        let (available, missing): (Vec<_>, Vec<_>) = draft.paths.into_iter().partition(|path| {
            match fs::metadata(path) {
                Ok(entry) if entry.is_file() => fs::File::open(path).is_ok(),
                Ok(entry) if entry.is_dir() => fs::read_dir(path).is_ok(),
                _ => false,
            }
        });
        if available.is_empty() && draft.text.is_none() {
            self.show_toast("The original files or folders are unavailable. Reconnect their drive or select them again.".into(), WARNING);
            return false;
        }
        self.switch_tool(draft.tool);
        self.reset_transfer();
        self.view = AppView::Send;
        self.send_items.clear();
        self.croc_text_mode = draft.text.is_some();
        self.croc_text_value = draft.text.unwrap_or_default();
        self.croc_browser_send = draft.browser;
        if draft.tool == SelectedTool::Croc {
            self.croc_use_custom_code = !draft.browser && draft.custom_code.is_some();
            if !draft.browser {
                self.croc_custom_code = draft.custom_code.unwrap_or_default();
            }
        } else if draft.tool == SelectedTool::EazySendme {
            self.eazysendme_random_code = draft.custom_code.is_none();
            self.eazysendme_custom_code = draft.custom_code.unwrap_or_default();
        } else {
            self.sendme_one_shot = !draft.broadcast;
        }
        for path in available {
            self.add_path(path);
        }
        self.active_send_sas_resume_token = if draft.tool == SelectedTool::Croc
            && !draft.browser
            && missing.is_empty()
            && self.croc_verify_sas_send
        {
            draft.sas_resume_token.as_deref().and_then(backend::normalize_sas_resume_token)
        } else {
            None
        };
        self.reopened_send = None;
        if !missing.is_empty() {
            self.show_toast(format!("{} original item(s) unavailable. Add them again before sending.", missing.len()), WARNING);
        }
        missing.is_empty()
    }

    fn record_recent_custom_code(codes: &mut Vec<String>, code: &str) -> bool {
        let clean = code.trim();
        if clean.chars().count() <= 6 || backend::is_generated_random_code(clean) {
            return false;
        }
        let owned = clean.to_string();
        codes.retain(|existing| existing != &owned);
        codes.insert(0, owned);
        codes.truncate(5);
        true
    }

    fn load_user_settings(&mut self) {
        let Some(path) = Self::settings_file_path() else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        let (settings, was_legacy) = match secure_storage::read_encrypted_or_legacy_json::<UserSettings>(
            parent,
            &path,
            b"databeam:settings:v1",
        ) {
            Ok(loaded) => {
                self.settings_load_blocked = false;
                loaded
            }
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    self.settings_load_blocked = true;
                    self.show_toast(
                        format!("Could not read saved settings ({err}); existing file was preserved."),
                        WARNING,
                    );
                }
                return;
            }
        };
        if was_legacy {
            let _ = secure_storage::write_encrypted_json_atomic(
                parent,
                parent,
                &path,
                &settings,
                b"databeam:settings:v1",
                true,
                true,
            );
        }

        fn dedup_codes(codes: Vec<String>) -> Vec<String> {
            let mut deduped = Vec::new();
            for code in codes {
                let clean = code.trim().to_string();
                if clean.chars().count() <= 6
                    || backend::is_generated_random_code(&clean)
                    || deduped.iter().any(|c| c == &clean)
                {
                    continue;
                }
                deduped.push(clean);
                if deduped.len() >= 5 {
                    break;
                }
            }
            deduped
        }

        self.croc_recent_codes = dedup_codes(settings.croc_recent_codes);
        self.eazysendme_recent_codes = dedup_codes(settings.eazysendme_recent_codes);
        if settings.eazysendme_receive_recent_codes.is_empty() {
            let (legacy_esm, legacy_croc): (Vec<_>, Vec<_>) = settings
                .croc_receive_recent_codes
                .into_iter()
                .partition(|c| backend::has_easy_sendme_wire_suffix(c.trim()));
            self.croc_receive_recent_codes = dedup_codes(legacy_croc);
            self.eazysendme_receive_recent_codes = dedup_codes(legacy_esm);
        } else {
            self.croc_receive_recent_codes = dedup_codes(settings.croc_receive_recent_codes);
            self.eazysendme_receive_recent_codes = dedup_codes(settings.eazysendme_receive_recent_codes);
        }

        // NOTE: selected_tool is intentionally NOT loaded — always starts as EazySendme.
        self.receive_output_dir = settings
            .receive_output_dir
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty());
        self.sendme_blob_dir_mode = settings.sendme_blob_dir_mode;
        self.sendme_blob_cleanup_dirs = settings.sendme_blob_cleanup_dirs.into_iter()
            .filter(|path| !path.as_os_str().is_empty()).map(|path| blob_cleanup::absolute(&path)).collect();
        let mut seen = std::collections::HashSet::new();
        self.sendme_blob_cleanup_dirs.retain(|path| seen.insert(path.clone()));
        self.sendme_blob_custom_dir = settings
            .sendme_blob_custom_dir
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty());
        self.sendme_one_shot = settings.sendme_one_shot;
        self.skip_duplicate_files = settings.skip_duplicate_files;
        self.croc_copy_to_clipboard = settings.croc_copy_to_clipboard;
        self.croc_route_preference = settings.croc_route_preference;
        self.always_unwrap = settings.always_unwrap_payload.unwrap_or_else(|| {
            match (settings.always_unwrap_croc, settings.always_unwrap_sendme) {
                (None, None) => true,
                (croc, sendme) => croc.unwrap_or(false) || sendme.unwrap_or(false),
            }
        });
        self.croc_saved_relays = settings.croc_saved_relays;
        self.croc_active_relay_id = settings.croc_active_relay_id;
        let legacy_relay = settings.croc_custom_relay.trim();
        if self.croc_saved_relays.is_empty() && !legacy_relay.is_empty() {
            let migrated_id = "legacy-custom-relay".to_string();
            self.croc_saved_relays.push(SavedCustomCrocRelay {
                id: migrated_id.clone(),
                endpoint: legacy_relay.to_owned(),
                password: String::new(),
            });
            self.croc_active_relay_id = Some(migrated_id);
        }
        self.sync_custom_croc_relay_cache();
        self.native_engines_always_expanded = settings.native_engines_always_expanded;
        self.eazysendme_custom_code = settings.eazysendme_custom_code;
        self.eazysendme_random_code = settings.eazysendme_random_code;
        self.transfer_cleanup_days = settings.transfer_cleanup_days;
        self.transfer_history_cap = settings.transfer_history_cap;
        self.eazysendme_auto_retry = true; // Always true on launch
        self.croc_custom_code = settings.croc_custom_code;
        self.croc_use_custom_code = settings.croc_use_custom_code;
        self.croc_verify_sas_send = settings.croc_verify_sas_send;
        self.croc_verify_sas_receive = settings.croc_verify_sas_receive;
        self.minimize_to_tray = tray::supported() && settings.minimize_to_tray;
        self.tray_debug_log = cfg!(target_os = "windows") && settings.tray_debug_log;
        tray::set_debug_enabled(self.tray_debug_log);
        // Limit map size to 20 entries (keep newest)
        self.eazysendme_code_ticket_map = settings.eazysendme_code_ticket_map;
        Self::trim_eazy_ticket_map(&mut self.eazysendme_code_ticket_map);
        self.troubleshoot_news = settings.troubleshoot_news;
        self.theme_mode = settings.theme_mode;
        self.connection_delay_mode = settings.connection_delay_mode;
        self.receive_thirty_sec_transfers_remaining = settings.receive_thirty_sec_transfers_remaining.min(3);
        self.send_thirty_sec_transfers_remaining = settings.send_thirty_sec_transfers_remaining.min(3);
    }

    fn trim_eazy_ticket_map(map: &mut HashMap<String, EazyCacheEntry>) {
        if map.len() <= 20 {
            return;
        }
        let mut keys: Vec<_> = map.iter().map(|(k, v)| (v.timestamp, k.clone())).collect();
        keys.sort_by_key(|(ts, _)| *ts);
        let to_remove = map.len() - 20;
        for (_, key) in keys.into_iter().take(to_remove) {
            map.remove(&key);
        }
    }

    /// Mark settings changed; the 400 ms debounce in `run_frame_with_native_minimized`
    /// (and the `Drop` flush) performs the actual encrypted write, coalescing
    /// bursts (e.g. completion sequences firing several persists in one frame).
    fn mark_settings_dirty(&mut self) {
        // Tests assert persisted state synchronously (reload app / read the
        // settings file without driving frames first), so persist at once
        // under cfg(test); production coalesces via the 400 ms debounce.
        #[cfg(test)]
        self.persist_user_settings();
        #[cfg(not(test))]
        if self.settings_dirty_at.is_none() {
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    fn persist_user_settings(&mut self) {
        self.settings_dirty_at = None;
        if self.settings_load_blocked {
            return;
        }
        Self::trim_eazy_ticket_map(&mut self.eazysendme_code_ticket_map);
        let Some(path) = Self::settings_file_path() else {
            return;
        };
        self.sync_custom_croc_relay_cache();
        let legacy_compat_relay = self.custom_croc_relay().unwrap_or_default();
        let settings = UserSettings {
            croc_recent_codes: self.croc_recent_codes.clone(),
            eazysendme_recent_codes: self.eazysendme_recent_codes.clone(),
            croc_receive_recent_codes: self.croc_receive_recent_codes.clone(),
            eazysendme_receive_recent_codes: self.eazysendme_receive_recent_codes.clone(),
            receive_output_dir: self
                .receive_output_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            sendme_blob_dir_mode: self.sendme_blob_dir_mode,
            sendme_blob_cleanup_dirs: self.sendme_blob_cleanup_dirs.clone(),
            sendme_blob_custom_dir: self
                .sendme_blob_custom_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            sendme_one_shot: self.sendme_one_shot,
            skip_duplicate_files: self.skip_duplicate_files,
            croc_copy_to_clipboard: self.croc_copy_to_clipboard,
            croc_route_preference: self.croc_route_preference,
            always_unwrap_payload: Some(self.always_unwrap),
            always_unwrap_croc: Some(self.always_unwrap),
            always_unwrap_sendme: Some(self.always_unwrap),
            croc_custom_relay: legacy_compat_relay,
            croc_saved_relays: self.croc_saved_relays.clone(),
            croc_active_relay_id: self.croc_active_relay_id.clone(),
            native_engines_always_expanded: self.native_engines_always_expanded,
            eazysendme_custom_code: self.eazysendme_custom_code.clone(),
            eazysendme_random_code: self.eazysendme_random_code,
            transfer_cleanup_days: self.transfer_cleanup_days,
            transfer_history_cap: self.transfer_history_cap,
            eazysendme_auto_retry: self.eazysendme_auto_retry,
            croc_custom_code: self.croc_custom_code.clone(),
            croc_use_custom_code: self.croc_use_custom_code,
            croc_verify_sas_send: self.croc_verify_sas_send,
            croc_verify_sas_receive: self.croc_verify_sas_receive,
            minimize_to_tray: self.minimize_to_tray,
            tray_debug_log: self.tray_debug_log,
            eazysendme_code_ticket_map: self.eazysendme_code_ticket_map.clone(),
            troubleshoot_news: self.troubleshoot_news.clone(),
            theme_mode: self.theme_mode,
            connection_delay_mode: self.connection_delay_mode,
            receive_thirty_sec_transfers_remaining: self.receive_thirty_sec_transfers_remaining.min(3),
            send_thirty_sec_transfers_remaining: self.send_thirty_sec_transfers_remaining.min(3),
        };
        if let Some(parent) = path.parent() {
            let _ = secure_storage::write_encrypted_json_atomic(
                parent,
                parent,
                &path,
                &settings,
                b"databeam:settings:v1",
                true,
                // Not pretty: the output is encrypted/opaque, pretty-printing
                // only burns time serializing whitespace nobody can see.
                false,
            );
        }
    }

    fn cleanup_eazy_cache_by_hash(&mut self, hash: &str, delete_blobs: bool) {
        let mut ticket_to_cleanup = None;
        self.eazysendme_code_ticket_map.retain(|_, v| {
            if let Some(h) = native_ticket_to_hex_hash(&v.ticket) {
                if h == hash {
                    if delete_blobs && ticket_to_cleanup.is_none() {
                        ticket_to_cleanup = Some(v.ticket.clone());
                    }
                    false
                } else {
                    true
                }
            } else {
                true
            }
        });
        if let Some(ticket) = ticket_to_cleanup {
            crate::backend::cleanup_sendme_receive_artifacts_for_ticket(
                &ticket,
                self.native_receive_entry.as_ref().and_then(|entry| entry.blob_root.clone())
                    .or_else(|| self.effective_sendme_blob_dir()).as_deref(),
            );
        }
        self.mark_settings_dirty();
    }

    fn get_tool_binary(&self, tool: &Tool) -> Option<String> {
        resolve_tool_path(tool, &self.tool_statuses)
    }

    fn engine_color(&self) -> Color32 {
        match self.selected_tool {
            SelectedTool::Croc => CROC_COLOR,
            SelectedTool::Sendme => SENDME_COLOR,
            SelectedTool::EazySendme => EAZYSENDME_COLOR, // Orange-ish
        }
    }

    fn effective_receive_folder(&self) -> Option<PathBuf> {
        self.receive_output_dir.clone().or_else(|| {
            static STARTUP_CWD: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
            STARTUP_CWD.get_or_init(|| std::env::current_dir().ok()).clone()
        })
    }

    fn cached_download_dir() -> Option<PathBuf> {
        #[cfg(not(test))]
        {
            static DOWNLOAD_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
            DOWNLOAD_DIR.get_or_init(dirs::download_dir).clone()
        }
        #[cfg(test)]
        {
            dirs::download_dir()
        }
    }

    fn effective_sendme_blob_dir(&self) -> Option<PathBuf> {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::SystemTemp => None,
            SendmeBlobDirMode::DownloadDir => self.effective_receive_folder(),
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .clone()
                .filter(|p| !p.as_os_str().is_empty()),
        }
    }

    /// Sends only need small metadata/outboard hashes; keep sender caches out of
    /// the user's Downloads folder unless a dedicated Custom folder was chosen.
    fn effective_sendme_send_blob_dir(&self) -> Option<PathBuf> {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .clone()
                .filter(|p| !p.as_os_str().is_empty()),
            SendmeBlobDirMode::SystemTemp | SendmeBlobDirMode::DownloadDir => None,
        }
    }

    fn sendme_blob_scan_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.sendme_blob_cleanup_dirs.clone();
        for path in [std::env::temp_dir(), self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)] {
            let path = blob_cleanup::absolute(&path);
            if !roots.contains(&path) { roots.push(path); }
        }
        roots
    }

    fn remember_sendme_blob_dir(&mut self) {
        let path = blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir));
        if !self.sendme_blob_cleanup_dirs.contains(&path) {
            self.sendme_blob_cleanup_dirs.push(path);
            self.mark_settings_dirty();
        }
    }

    fn start_blob_cleanup_scan(&mut self, ctx: &egui::Context, show_prompt: bool) {
        if self.cleanup_scan_rx.is_some() { return; }
        let roots = self.sendme_blob_scan_roots();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.cleanup_scan_rx = Some(rx);
        backend::spawn_worker(move || {
            let _ = tx.send(blob_cleanup::scan(roots, show_prompt));
            ctx.request_repaint();
        });
    }

    fn invalidate_history_cache(&mut self) {
        self.history_cache_dirty = true;
        self.history_cache_generation = self.history_cache_generation.wrapping_add(1);
    }

    fn ensure_history_cache(&mut self, ctx: &egui::Context, directory: &Path, force_running_refresh: bool) {
        // Apply a finished off-thread load first (unless the directory has
        // since changed, in which case the result is stale and dropped).
        if self.history_load_in_flight {
            let ready = self.history_load_rx.as_ref().and_then(|rx| {
                rx.try_recv().ok()
            });
            if let Some((loaded_gen, loaded_dir, receives, sends)) = ready {
                self.history_load_rx = None;
                self.history_load_in_flight = false;
                if loaded_dir == directory {
                    self.cached_receive_history = receives;
                    self.cached_send_history = sends;
                    self.history_cache_dir = Some(directory.to_path_buf());
                    // Preserve any invalidation that arrived while this load ran.
                    if loaded_gen == self.history_cache_generation {
                        self.history_cache_dirty = false;
                    }
                    self.history_cache_loaded_at = Some(Instant::now());
                }
            } else {
                return; // Load in flight: keep rendering the stale cache.
            }
        }
        let dir_changed = self.history_cache_dir.as_deref() != Some(directory);
        let running_refresh = force_running_refresh
            && self.history_cache_loaded_at.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(1));
        if self.history_cache_dirty || dir_changed || running_refresh {
            #[cfg(test)]
            {
                let _ = ctx;
                // Tests assert synchronous cache semantics; production loads
                // on a worker (finding 9).
                let receive_entries = croc_history::entries(directory);
                self.cached_receive_history = receive_entries
                    .into_iter()
                    .map(|entry| {
                        let title = entry.title(directory);
                        (entry, title)
                    })
                    .collect();
                self.cached_send_history = croc_history::send_entries(&directory.join("send"));
                self.history_cache_dir = Some(directory.to_path_buf());
                self.history_cache_dirty = false;
                self.history_cache_loaded_at = Some(Instant::now());
                return;
            }
            #[cfg(not(test))]
            {
                let (tx, rx) = std::sync::mpsc::channel();
                self.history_load_rx = Some(rx);
                self.history_load_in_flight = true;
                let dir = directory.to_path_buf();
                let generation = self.history_cache_generation;
                let wake = ctx.clone();
                backend::spawn_worker(move || {
                    let receives: Vec<(croc_history::ReceiveEntry, String)> =
                        croc_history::entries(&dir)
                            .into_iter()
                            .map(|entry| {
                                let title = entry.title(&dir);
                                (entry, title)
                            })
                            .collect();
                    let sends = croc_history::send_entries(&dir.join("send"));
                    let _ = tx.send((generation, dir, receives, sends));
                    wake.request_repaint();
                });
            }
        }
    }

    fn apply_transfer_history_cap(&mut self) {
        if !self.transfer_history_cap {
            return;
        }
        if let Some(send_dir) = Self::send_history_path() {
            let active_send = (self.transfer_state == TransferState::Running)
                .then(|| self.active_send_entry.as_ref().map(|entry| entry.id.as_str()))
                .flatten();
            croc_history::cap_sends(&send_dir, HISTORY_CAP_PER_DIRECTION, active_send);
        }
        if let Some(history) = Self::croc_history_path() {
            let active_receive = (self.transfer_state == TransferState::Running)
                .then(|| self.native_receive_entry.as_ref().map(|entry| entry.id.as_str()))
                .flatten();
            croc_history::cap_receives(&history, HISTORY_CAP_PER_DIRECTION, active_receive);
        }
        self.invalidate_history_cache();
    }

    fn clear_aged_transfers(&mut self) {
        if self.transfer_state == TransferState::Running
            || self.history_resume.is_some()
            || self.history_discard.is_some()
            || self.history_send_discard.is_some()
            || self.last_transfer_cleanup.is_some_and(|last| last.elapsed().as_secs() < 3600)
        {
            return;
        }
        self.last_transfer_cleanup = Some(std::time::Instant::now());
        self.apply_transfer_history_cap();
        if !matches!(self.transfer_cleanup_days, 7 | 30) {
            return;
        }
        let now = std::time::SystemTime::now();
        let age = std::time::Duration::from_secs(u64::from(self.transfer_cleanup_days) * 86_400);
        let Some(cutoff) = now.checked_sub(age) else { return; };
        let seconds = cutoff.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        if let Some(history) = Self::croc_history_path() {
            croc_history::clear_expired(&history, seconds);
        }
        if let Some(send_dir) = Self::send_history_path() {
            croc_history::clear_expired_sends(&send_dir, seconds);
        }
        let present = self.eazysendme_code_ticket_map.len();
        self.eazysendme_code_ticket_map.retain(|_, entry| entry.timestamp == 0 || entry.timestamp > seconds);
        let mut kept: std::collections::HashSet<_> = self.eazysendme_code_ticket_map.values()
            .filter_map(|entry| native_ticket_to_hex_hash(&entry.ticket)).collect();
        if let Some(history) = Self::croc_history_path() {
            kept.extend(croc_history::entries(&history).iter().filter_map(|entry|
                entry.ticket.as_deref().and_then(native_ticket_to_hex_hash)));
        }
        blob_cleanup::clear_expired(self.sendme_blob_scan_roots(), &kept, cutoff);
        self.invalidate_history_cache();
        if present != self.eazysendme_code_ticket_map.len() {
            self.mark_settings_dirty();
        }
    }

    fn apply_blob_cleanup_scan(&mut self, scan: blob_cleanup::Scan) {
        let before = self.sendme_blob_cleanup_dirs.clone();
        let active = (self.transfer_state == TransferState::Running)
            .then(|| blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)));
        for root in scan.occupied {
            if !self.sendme_blob_cleanup_dirs.contains(&root) { self.sendme_blob_cleanup_dirs.push(root); }
        }
        self.sendme_blob_cleanup_dirs.retain(|root| !scan.empty.contains(root) || active.as_ref() == Some(root));
        if before != self.sendme_blob_cleanup_dirs { self.mark_settings_dirty(); }
        if scan.show_prompt {
            self.cleanup_targets.clear();
            self.cleanup_bytes = 0;
            for (path, size) in scan.targets {
                if active.as_deref() != path.parent() {
                    self.cleanup_targets.push(path);
                    self.cleanup_bytes += size;
                }
            }
            self.cleanup_prompt_open = !self.cleanup_targets.is_empty();
        }
    }

    fn sendme_blob_dir_summary(&self) -> String {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::SystemTemp => std::env::temp_dir().to_string_lossy().to_string(),
            SendmeBlobDirMode::DownloadDir => self
                .effective_receive_folder()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "Same as download folder".to_string()),
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "Choose a folder".to_string()),
        }
    }

    fn update_derived_speed_from_done_bytes(&mut self) {
        if self.selected_tool == SelectedTool::Croc && self.croc_has_live_rate { return; }
        if matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme) {
            // Native engine rates use the one-second window and exclude cached
            // bytes. Byte-counter fallbacks must not overwrite those rates.
            return;
        }
        let Some(done) = self.transfer_done_bytes else {
            return;
        };
        if let Some((prev_t, prev_done)) = self.last_done_speed_sample {
            let dt = self.animation_time - prev_t;
            if dt >= 0.3 {
                if done >= prev_done {
                    let rate = (done - prev_done) as f64 / dt;
                    if rate >= 1024.0 {
                        self.transfer_speed_bps = Some(rate);
                    }
                }
                self.last_done_speed_sample = Some((self.animation_time, done));
            }
        } else {
            self.last_done_speed_sample = Some((self.animation_time, done));
        }
    }

    /// Folds a parsed croc progressbar frame into byte-accurate overall progress.
    /// When croc switches to the next file's bar, the finished file's size is
    /// accumulated so progress never resets between files.
    fn apply_croc_bar_frame(&mut self, frame: CrocBarFrame) {
        if self.croc_has_overall_progress { return; }
        // A new bar starts with a blank 0% render, so a done-bytes drop means
        // another file with the same name began (croc's bar description is the
        // bare filename, which repeats across folders).
        let new_bar_started = match &self.croc_bar_file {
            Some(prev) => *prev != frame.file_name || frame.done_bytes < self.croc_bar_done,
            None => false,
        };
        if new_bar_started {
            self.croc_completed_bytes = self
                .croc_completed_bytes
                .saturating_add(self.croc_bar_file_total.max(self.croc_bar_done));
        }
        self.croc_bar_file = Some(frame.file_name);
        self.croc_bar_file_total = frame.total_bytes;
        self.croc_bar_done = frame.done_bytes;
        self.croc_last_frame_at = Some(self.animation_time);

        if let (Some(done_files), Some(total_files)) = (frame.file_index, frame.file_count) {
            if total_files > 0 {
                self.croc_file_progress = Some((done_files.min(total_files), total_files));
            }
        }

        // Single-file transfers announce their size only via the bar itself.
        if self.transfer_total_bytes.is_none() {
            self.transfer_total_bytes = Some(frame.total_bytes);
        }

        self.enter_transferring_phase(true, false);

        let overall_done = self
            .croc_completed_bytes
            .saturating_add(frame.done_bytes)
            .min(self.transfer_total_bytes.unwrap_or(u64::MAX));
        if overall_done >= self.transfer_done_bytes.unwrap_or(0) {
            self.transfer_done_bytes = Some(overall_done);
        }

        let total = self.transfer_total_bytes.unwrap_or(0);
        if total > 0 {
            self.transfer_progress =
                (self.transfer_done_bytes.unwrap_or(0) as f32 / total as f32).clamp(0.0, 1.0);
        } else if let Some((done_files, total_files)) = self.croc_file_progress {
            if total_files > 0 {
                let within = frame.done_bytes as f32 / frame.total_bytes.max(1) as f32;
                self.transfer_progress = (((done_files.saturating_sub(1)) as f32 + within)
                    / total_files as f32)
                    .clamp(0.0, 1.0);
            }
        } else {
            self.transfer_progress = self
                .transfer_progress
                .max((frame.done_bytes as f32 / frame.total_bytes.max(1) as f32).clamp(0.0, 1.0));
        }

        if self.croc_has_live_rate { return; }
        match frame.speed_bps {
            Some(speed) if speed > 0.0 => {
                self.transfer_speed_bps = Some(speed);
                self.last_done_speed_sample =
                    Some((self.animation_time, self.transfer_done_bytes.unwrap_or(0)));
            }
            _ => self.update_derived_speed_from_done_bytes(),
        }
    }

    fn build_croc_panel_data(
        &self,
        effective_progress: f32,
        done: u64,
        total: u64,
    ) -> CrocPanelData {
        // Silence does not identify a phase: Croc may be hashing existing files,
        // waiting for a peer, or doing disk/network work. Only hide stale rates.
        let progress_stale = self
            .croc_last_frame_at
            .is_some_and(|t| self.animation_time - t > 8.0)
            && !self.transfer_rate_updated_at.is_some_and(|at| at.elapsed().as_secs_f64() < 6.0);
        let verb = if self.view == AppView::Send {
            "Sending"
        } else {
            "Receiving"
        };
        let current_file = self.croc_bar_file.clone().unwrap_or_default();
        let title = if self.croc_verifying {
            "Verifying files…".to_string()
        } else if progress_stale {
            format!("{verb}\u{2026} (waiting for progress)")
        } else if current_file.is_empty() {
            format!("{verb}\u{2026}")
        } else {
            format!("{verb} {current_file}")
        };

        let transferred_label = if total > 0 {
            format!(
                "{} / {}",
                format_file_size(done),
                format_file_size(total)
            )
        } else {
            format_file_size(done)
        };

        let detail_left = match self.croc_file_progress {
            Some((done_files, total_files)) if total_files > 0 => {
                Some(format!("{done_files}/{total_files} {current_file}"))
            }
            _ if !current_file.is_empty() => Some(current_file),
            _ => None,
        };

        let (rate_value, eta_value) = self.panel_rate_eta(done, total, progress_stale || self.croc_verifying);

        CrocPanelData {
            title,
            transferred_label,
            progress: effective_progress,
            percent_label: format!("{:.1}%", effective_progress * 100.0),
            detail_left,
            rate_value,
            eta_value,
        }
    }

    fn build_preparation_panel_data(&self) -> Option<CrocPanelData> {
        if self.transfer_phase != TransferPhase::Preparing
            || self.view != AppView::Send
            || !matches!(
                self.selected_tool,
                SelectedTool::Croc | SelectedTool::Sendme | SelectedTool::EazySendme
            )
        {
            return None;
        }
        let PreparationProgress {
            done,
            total,
            speed_bps,
        } = self.preparation_progress?;
        let speed_bps = if self.preparation_updated_at.is_some_and(|at| at.elapsed().as_secs_f64() > 1.0) { 0.0 } else { speed_bps };
        if total == 0 {
            return None;
        }
        let progress = (done as f64 / total as f64).clamp(0.0, 1.0) as f32;
        Some(CrocPanelData {
            title: if done >= total {
                "Finalizing preparation…"
            } else {
                "Preparing files…"
            }
            .into(),
            transferred_label: format!("{} / {}", format_file_size(done), format_file_size(total)),
            progress,
            percent_label: format!("{:.1}%", progress * 100.0),
            detail_left: Some("Hashing files".into()),
            rate_value: if speed_bps > 0.0 {
                format!("{}/s", format_file_size(speed_bps.round() as u64))
            } else {
                "--".into()
            },
            eta_value: if done >= total {
                "0s".into()
            } else if speed_bps > 0.0 {
                format_eta_compact((total - done) as f64 / speed_bps)
            } else {
                "--".into()
            },
        })
    }

    /// Windowed rate + overall ETA shared by the croc and sendme panels.
    fn effective_send_one_shot(&self) -> bool {
        self.selected_tool == SelectedTool::EazySendme || self.sendme_one_shot
    }

    fn panel_rate_eta(&self, done: u64, total: u64, progress_stale: bool) -> (String, String) {
        if progress_stale {
            return ("--".to_string(), "--".to_string());
        }
        let current_speed = if self.transfer_rate_updated_at.is_some_and(|at| at.elapsed().as_secs_f64() > 6.0) { Some(0.0) } else { self.transfer_speed_bps };
        let rate_value = match current_speed {
            Some(speed) if speed.is_finite() && speed >= 0.0 => {
                format!("{}/s", format_file_size(speed.round() as u64))
            }
            _ => "--".to_string(),
        };
        let eta_value = if total > done {
            match current_speed {
                Some(speed) if speed.is_finite() && speed > 0.0 => {
                    format_eta_compact((total - done) as f64 / speed)
                }
                _ => "--".to_string(),
            }
        } else if total > 0 {
            "0s".to_string()
        } else {
            "--".to_string()
        };
        (rate_value, eta_value)
    }

    /// Panel data for native sendme transfers: done/total and speed come from
    /// exact native events, so no finalize heuristics are needed.
    fn build_sendme_panel_data(
        &self,
        effective_progress: f32,
        done: u64,
        total: u64,
    ) -> CrocPanelData {
        let verb = if self.view == AppView::Send {
            "Sending"
        } else {
            "Receiving"
        };
        let title = format!("{verb}\u{2026}");
        let transferred_label = if total > 0 {
            format!("{} / {}", format_file_size(done), format_file_size(total))
        } else {
            format_file_size(done)
        };
        let detail_left = self
            .sendme_total_items
            .map(|total_files| format!("{total_files} files"));
        let (rate_value, eta_value) = self.panel_rate_eta(done, total, false);
        CrocPanelData {
            title,
            transferred_label,
            progress: effective_progress,
            percent_label: format!("{:.1}%", effective_progress * 100.0),
            detail_left,
            rate_value,
            eta_value,
        }
    }

    /// End-to-end average speed over the actual payload transfer window
    /// (excluding prep and waiting-for-receiver time), like getcroc's Rate.
    fn average_transfer_speed_bps(&self) -> Option<f64> {
        let start = self.transfer_payload_start_time.or(self.transfer_start_time)?;
        let end = self.transfer_end_time?;
        let secs = end - start;
        if secs <= 0.0 {
            return None;
        }
        let done = self.transfer_done_bytes.unwrap_or(0) as f64;
        if done <= 0.0 {
            return None;
        }
        Some(done / secs)
    }

    fn switch_tool(&mut self, tool: SelectedTool) {
        if self.selected_tool == tool {
            return;
        }
        self.native_receive_draft = None;
        let within_sendme = matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme)
            && matches!(tool, SelectedTool::Sendme | SelectedTool::EazySendme);
        self.selected_tool = tool;
        self.croc_browser_send = false;
        if !within_sendme {
            self.send_items.clear();
        }
        self.receive_code.clear();
        self.clear_send_sas_resume_token();
        self.reset_transfer();
    }

    fn launch_picker(&mut self, ctx: &egui::Context, request: PickerRequest) {
        if self.picker_in_flight {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        self.picker_in_flight = true;
        self.picker_rx = Some(rx);
        self.picker_block_until = self.animation_time + 0.15;
        backend::spawn_worker(move || {
            let result = match request {
                PickerRequest::SendFolder => {
                    PickerResult::SendFolder(rfd::FileDialog::new().pick_folder())
                }
                PickerRequest::SendFiles => {
                    PickerResult::SendFiles(rfd::FileDialog::new().pick_files())
                }
                PickerRequest::ReceiveFolder => {
                    PickerResult::ReceiveFolder(rfd::FileDialog::new().pick_folder())
                }
                PickerRequest::SendmeBlobFolder => {
                    PickerResult::SendmeBlobFolder(rfd::FileDialog::new().pick_folder())
                }
            };
            let _ = tx.send(result);
            wake.request_repaint();
        });
    }

    fn poll_picker_results(&mut self) {
        let Some(rx) = self.picker_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.picker_in_flight = false;
                self.picker_block_until = self.animation_time + 0.2;
                match result {
                    PickerResult::SendFolder(Some(path)) => {
                        self.add_path(path);
                    }
                    PickerResult::SendFiles(Some(paths)) => {
                        self.add_paths(paths);
                    }
                    PickerResult::ReceiveFolder(Some(path)) => {
                        self.native_receive_draft = None;
                        self.receive_output_dir = Some(path);
                        self.mark_settings_dirty();
                    }
                    PickerResult::SendmeBlobFolder(Some(path)) => {
                        self.sendme_blob_custom_dir = Some(path);
                        self.sendme_blob_dir_mode = SendmeBlobDirMode::Custom;
                        self.mark_settings_dirty();
                    }
                    PickerResult::SendFolder(None)
                    | PickerResult::SendFiles(None)
                    | PickerResult::ReceiveFolder(None)
                    | PickerResult::SendmeBlobFolder(None) => {}
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.picker_rx = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.picker_in_flight = false;
                self.picker_block_until = self.animation_time + 0.2;
            }
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_text_mode {
            self.show_toast(
                "Disable Croc text mode to add files/folders".to_string(),
                WARNING,
            );
            return;
        }
        let mut seen: std::collections::HashSet<PathBuf> =
            self.send_items.iter().map(|item| item.path.clone()).collect();
        let mut reset_done = false;
        let mut added_any = false;
        for path in paths {
            if seen.insert(path.clone()) {
                added_any = true;
                if !reset_done
                    && self.transfer_state != TransferState::Idle
                    && self.transfer_state != TransferState::Running
                {
                    self.reset_transfer();
                    reset_done = true;
                }
                let item = SendItem::new(path.clone());
                let needs_dir_size = item.is_dir && item.size.is_none();
                self.send_items.push(item);
                if needs_dir_size {
                    if let Some(tx) = self.size_update_tx.clone() {
                        backend::spawn_worker(move || {
                            let size = dir_size_capped(&path, 0, 64);
                            let _ = tx.send((path, size));
                        });
                    }
                }
            }
        }
        if added_any {
            self.clear_send_sas_resume_token();
        }
    }

    fn add_path(&mut self, path: PathBuf) {
        self.add_paths(vec![path]);
    }

    fn total_size(&self) -> u64 {
        self.send_items.iter().filter_map(|i| i.size).sum()
    }

    fn total_size_complete(&self) -> bool {
        self.send_items.iter().all(|i| i.size.is_some())
    }

    fn known_total_size(&self) -> Option<u64> {
        if self.send_items.is_empty() || !self.total_size_complete() {
            None
        } else {
            Some(self.total_size())
        }
    }

    fn send_paths(&self) -> Vec<PathBuf> {
        self.send_items.iter().map(|i| i.path.clone()).collect()
    }

    fn reset_transfer(&mut self) {
        self.respond_croc_sas_prompt(false);
        self.respond_croc_partial_prompt(backend::CrocPartialDecision::Cancel);
        self.eazysendme_confirm_sas = false;
        self.native_receive_entry = None;
        self.recorded_send_active = false;
        self.transfer_is_send = None;
        self.peer_vpn_detected = false;
        self.active_transfer_wait_secs = NORMAL_CONNECTION_TIMEOUT_SECS;
        self.active_transfer_extended_timeout = false;
        self.history_review_entry = None;
        self.cached_blob_dir_size = None;
        self.cached_resume_can_change_code = None;
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        if let Some(handle) = &self.eazysendme_croc_handle {
            handle.request_cancel();
        }
        self.transfer_state = TransferState::Idle;
        self.transfer_progress = 0.0;
        self.transfer_code = None;
        self.transfer_log.clear();
        self.croc_relay_notice = None;
        self.croc_suggest_sendme = false;
        self.sendme_suggest_croc = false;
        self.transfer_rx = None;
        self.transfer_handle = None;
        self.transfer_start_time = None;
        self.transfer_total_bytes = None;
        self.transfer_done_bytes = None;
        self.transfer_speed_bps = None;
        self.transfer_rate_updated_at = None;
        self.croc_has_live_rate = false;
        self.croc_has_overall_progress = false;
        self.croc_verifying = false;
        self.transfer_speed_samples.clear();
        self.latest_cli_progress_line = None;
        self.croc_file_progress = None;
        self.croc_bar_file = None;
        self.croc_bar_done = 0;
        self.croc_bar_file_total = 0;
        self.croc_completed_bytes = 0;
        self.croc_last_frame_at = None;
        self.croc_received_text = None;
        self.croc_expect_text_payload = false;
        self.croc_route = None;
        self.croc_custom_relay_notice = None;
        self.sendme_route = None;
        self.transfer_phase = TransferPhase::Preparing;
        self.preparing_progress = 0.0;
        self.preparation_progress = None;
        self.preparation_updated_at = None;
        self.transfer_payload_start_time = None;
        self.transfer_end_time = None;
        self.croc_qr_popup_open = false;
        self.ticket_verification_deadline = None;
        self.sas_reject_deadline = None;
        self.ticket_verification_status = "";
        self.croc_status_detail = "";
        self.easy_receive_attempt = EasyReceiveAttempt::New;
        self.eazysendme_ticket = None;
        self.eazysendme_croc_handle = None;
        self.eazysendme_croc_rx = None;
        self.croc_text_popup_open = false;
        self.croc_text_copied_until = None;
        self.sendme_peer_connected = false;
        self.sendme_had_transfer = false;
        self.sendme_waiting_after_cycle = false;
        self.sendme_last_activity = None;
        self.sendme_active_transfers = 0;
        self.picker_block_until = 0.0;
        self.picker_in_flight = false;
        self.picker_rx = None;
        self.reset_sendme_stream_progress();
        self.last_done_speed_sample = None;
    }

    fn reset_sendme_stream_progress(&mut self) {
        self.sendme_total_items = None;
        self.sendme_done_bytes_est = 0;
        self.sendme_item_progress.clear();
        self.sendme_item_totals.clear();
        self.sendme_stream_done_base = 0;
        self.sendme_stream_last_done = None;
        self.sendme_stream_last_total = None;
        self.sendme_sender_payload_complete = false;
    }

    fn mark_sendme_sender_waiting(&mut self) {
        self.transfer_phase = TransferPhase::WaitingForReceiver;
        self.transfer_payload_start_time = None;
        self.transfer_progress = 0.0;
        self.transfer_done_bytes = None;
        self.transfer_speed_bps = None;
        self.sendme_peer_connected = false;
        self.sendme_had_transfer = false;
        self.sendme_waiting_after_cycle = true;
        self.sendme_last_activity = None;
        self.sendme_active_transfers = 0;
        self.reset_sendme_stream_progress();
        self.sendme_route = None;
    }

    fn clear_completed_inputs_for(&mut self, is_send: bool) {
        let should_persist = if is_send {
            self.send_items.clear();
            self.croc_text_value.clear();
            let had_custom_code =
                !self.croc_custom_code.is_empty() || !self.eazysendme_custom_code.is_empty();
            let had_verify_sas = std::mem::take(&mut self.croc_verify_sas_send);
            self.croc_custom_code.clear();
            self.eazysendme_custom_code.clear();
            self.clear_send_sas_resume_token();
            had_custom_code || had_verify_sas
        } else {
            self.receive_code.clear();
            std::mem::take(&mut self.croc_verify_sas_receive)
        };
        if should_persist {
            self.mark_settings_dirty();
        }
    }

    #[cfg(test)]
    fn clear_completed_inputs(&mut self) {
        let is_send = self.transfer_is_send.unwrap_or(self.view == AppView::Send);
        self.clear_completed_inputs_for(is_send);
    }

    fn clear_all_send_payload(&mut self) {
        self.clear_send_sas_resume_token();
        if self.transfer_state != TransferState::Idle {
            self.reset_transfer();
        }
        self.send_items.clear();
        self.clear_send_sas_resume_token();
        if std::mem::take(&mut self.croc_verify_sas_send) {
            self.mark_settings_dirty();
        }
    }

    fn enter_transferring_phase(&mut self, mark_prepared: bool, mark_sendme_had_transfer: bool) {
        if self.transfer_phase != TransferPhase::Transferring {
            self.transfer_phase = TransferPhase::Transferring;
            if mark_prepared {
                self.preparing_progress = 1.0;
            }
            if self.transfer_payload_start_time.is_none() {
                self.transfer_payload_start_time = Some(self.animation_time);
            }
        }
        if mark_sendme_had_transfer {
            self.sendme_had_transfer = true;
        }
    }

    fn cleanup_completed_native_artifacts(&mut self) {
        // Standalone Sendme / EasySendMe receives do not keep local blob cache
        // after a successful export.
        let blob_cleanup_dir = self
            .native_receive_entry
            .as_ref()
            .and_then(|entry| entry.blob_root.clone())
            .or_else(|| self.effective_sendme_blob_dir());
        if self.selected_tool == SelectedTool::Sendme && !self.active_transfer_is_send() {
            if let Some(ticket) = self.transfer_code.clone() {
                crate::backend::cleanup_sendme_receive_artifacts_for_ticket(
                    &ticket,
                    blob_cleanup_dir.as_deref(),
                );
            }
        }
        let code_key = self.easy_receive_code().to_owned();
        let mut cleaned_easy = false;
        if let Some(entry) = self.eazysendme_code_ticket_map.get(&code_key).cloned() {
            if let Some(hash) = native_ticket_to_hex_hash(&entry.ticket) {
                self.cleanup_eazy_cache_by_hash(&hash, true);
                cleaned_easy = true;
            } else {
                self.eazysendme_code_ticket_map.remove(&code_key);
                crate::backend::cleanup_sendme_receive_artifacts_for_ticket(
                    &entry.ticket,
                    blob_cleanup_dir.as_deref(),
                );
                cleaned_easy = true;
                self.mark_settings_dirty();
            }
        }
        if !cleaned_easy {
            if let Some(ticket) = self
                .eazysendme_ticket
                .as_deref()
                .or_else(|| self.native_receive_entry.as_ref().and_then(|e| e.ticket.as_deref()))
            {
                crate::backend::cleanup_sendme_receive_artifacts_for_ticket(
                    ticket,
                    blob_cleanup_dir.as_deref(),
                );
            }
        }
    }

    fn finish_completed_transfer_state(
        &mut self,
        zero_total_updates_done: bool,
        clear_sendme_session: bool,
        clear_send: bool,
    ) {
        self.transfer_state = TransferState::Completed;
        self.eazy_retry_count = 0;
        self.eazy_next_retry_time = None;
        self.eazysendme_confirm_sas = false;
        self.eazysendme_retry_confirm_sas = false;
        self.transfer_progress = 1.0;
        self.preparing_progress = 1.0;
        if let Some(total) = self.transfer_total_bytes {
            if zero_total_updates_done || total > 0 {
                self.transfer_done_bytes = Some(total);
            }
        }
        if clear_sendme_session {
            self.sendme_peer_connected = false;
            self.sendme_had_transfer = false;
            self.sendme_waiting_after_cycle = false;
            self.sendme_last_activity = None;
            self.sendme_active_transfers = 0;
            self.sendme_sender_payload_complete = false;
        }
        self.update_send_history(true, None);
        if clear_sendme_session {
            if let Some(handle) = &self.transfer_handle {
                handle.request_cancel();
            }
        } else {
            self.invalidate_history_cache();
            self.cleanup_completed_native_artifacts();
        }
        self.clear_completed_inputs_for(clear_send);
    }

    fn mark_sendme_one_shot_completed(&mut self) {
        self.transfer_end_time = Some(self.animation_time);
        self.finish_completed_transfer_state(false, true, true);
        // NOTE: we intentionally do NOT evict the map entry here. The blob dir is cleaned up
        // by iroh after export, so the map entry becomes a dead link — but leaving it in the
        // map doesn’t cause incorrect behavior: next time the code is used, the dir won’t
        // exist and check_and_export_local will return Ok(false), falling through to Croc.
    }

    /// HWND for tray restore: the startup-captured handle wins because it is
    /// always taken, while the shared cached one only exists when a prior
    /// tray init ran. Toggle-time init with no prior init used to pass
    /// `None`, silently disabling the direct Win32 wake on every restore.
    fn pick_restore_hwnd(startup: Option<isize>, cached: Option<isize>) -> Option<isize> {
        startup.or(cached)
    }

    /// Restore a hidden/minimized main window and focus it: raw Win32 show
    /// first (needs no event loop — this is what wakes a hidden loop),
    /// then winit-consistent viewport commands. Finally the size guard:
    /// if the reported rect is below the usable minimum (shrunken-restore
    /// race), force the last-known-good size instead.
    fn show_main_window(&mut self, ctx: &egui::Context) {
        self.window_in_tray = false;
        #[cfg(any(target_os = "macos", test))]
        { self.macos_hide_pending = false; }
        tray::debug_log("tray action applied: Show");
        tray::restore_window_now(ctx, Self::pick_restore_hwnd(self.startup_hwnd, tray::tray_hwnd()));
        let current = ctx.screen_rect();
        if let Some(size) =
            restore_size_override([current.width(), current.height()], self.last_good_inner)
        {
            tray::debug_log(&format!(
                "tray restore size guard: forcing {}x{}",
                size[0] as u32, size[1] as u32
            ));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(size[0], size[1])));
        }
    }

    #[cfg(all(any(windows, target_os = "linux"), feature = "release-single-instance"))]
    fn poll_activation(&mut self, ctx: &egui::Context) {
        if self.activation_listener.as_ref().is_some_and(|listener| listener.take_request()) {
            self.show_main_window(ctx);
        }
    }

    /// Hide Linux/X11 windows completely. Windows retains an iconic window
    /// with taskbar suppression; macOS keeps its existing minimize behavior.
    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.window_in_tray = true;
        #[cfg(any(target_os = "macos", test))]
        { self.macos_hide_pending = true; }
        tray::debug_log("window hidden to tray");
        #[cfg(target_os = "linux")]
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        #[cfg(not(target_os = "linux"))]
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        #[cfg(windows)]
        if let Some(hwnd) = Self::pick_restore_hwnd(self.startup_hwnd, tray::tray_hwnd()) {
            tray::sw_hide_to_tray(hwnd);
        }
        if let Some(retry_time) = self.eazy_next_retry_time {
            let secs = (retry_time - self.animation_time).clamp(0.0, 3600.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(secs));
        }
    }

    /// Apply one tray-menu/click action; Exit follows eframe's close path.
    fn apply_tray_action(&mut self, ctx: &egui::Context, action: tray::TrayAction) {
        match action {
            tray::TrayAction::Show => {
                self.show_main_window(ctx);
            }
            tray::TrayAction::Quit => {
                self.tray_quit_requested = true;
                self.respond_croc_sas_prompt(false);
                self.respond_croc_partial_prompt(backend::CrocPartialDecision::Cancel);
                backend::kill_all_tracked_children();
                self.tray_state.take();
                self.tray_action_rx = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn poll_tray_startup(&mut self, ctx: &egui::Context) {
        if !self.tray_startup_pending {
            return;
        }
        self.tray_startup_pending = false;
        if self.minimize_to_tray {
            // Reuse the toggle path on the app thread, after winit startup,
            // without rewriting settings.json when already enabled.
            self.minimize_to_tray = false;
            self.apply_minimize_to_tray(ctx, true, false);
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn sync_native_minimized_state(&mut self, ctx: &egui::Context, minimized: Option<bool>) {
        // Read actual AppKit state, not egui-winit's stale minimized flag.
        // A close command may not have been applied yet (including a second
        // egui pass in the same frame). That is not a Dock restore. Wait for
        // Cocoa to confirm minimization before accepting a restore transition.
        if self.macos_hide_pending && minimized == Some(false) {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        self.macos_hide_pending = false;
        if self.window_in_tray && minimized == Some(false) {
            self.show_main_window(ctx);
            ctx.request_repaint();
        } else {
            // Unknown state must never suppress a potentially visible UI.
            self.window_in_tray = minimized == Some(true);
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn macos_tray_is_hidden(&self) -> bool {
        // Continue drawing while Cocoa is still applying the close command.
        self.window_in_tray && !self.macos_hide_pending
    }

    /// Toggle close-to-tray from the settings popup (persisted).
    fn set_minimize_to_tray(&mut self, ctx: &egui::Context, enabled: bool) {
        self.apply_minimize_to_tray(ctx, enabled, true);
    }

    fn apply_minimize_to_tray(&mut self, ctx: &egui::Context, enabled: bool, persist: bool) {
        let enabled = tray::supported() && enabled;
        #[cfg(target_os = "linux")]
        if enabled && !self.linux_tray_window_supported {
            self.minimize_to_tray = false;
            self.show_toast("Close-to-tray requires X11/XWayland on this desktop.".to_string(), WARNING);
            self.mark_settings_dirty();
            return;
        }
        if self.minimize_to_tray == enabled {
            return;
        }
        self.minimize_to_tray = enabled;
        let mut changed_on_error = false;
        if enabled && self.tray_state.is_none() {
            // No frame handle here; prefer the startup-captured HWND so the
            // direct Win32 wake works even when no prior tray init ran.
            let hwnd = Self::pick_restore_hwnd(self.startup_hwnd, tray::tray_hwnd());
            tray::debug_log(&format!(
                "tray toggle init hwnd: {}",
                if hwnd.is_some() { "present" } else { "missing" }
            ));
            if let Some((state, rx)) = tray::init_tray(ctx.clone(), hwnd) {
                self.tray_state = Some(state);
                self.tray_action_rx = Some(rx);
            } else {
                self.minimize_to_tray = false;
                changed_on_error = true;
                let message = if cfg!(target_os = "linux") {
                    "System tray unavailable. Enable your desktop's AppIndicator/StatusNotifier support."
                } else {
                    "System tray unavailable. Closing the window will quit DataBeam."
                };
                self.show_toast(message.to_string(), WARNING);
            }
        } else if !enabled {
            // Drop the icon immediately so it never lingers.
            self.tray_state.take();
            self.tray_action_rx = None;
        }
        if persist || changed_on_error {
            self.mark_settings_dirty();
        }
    }

    fn cancel_transfer(&mut self) {
        self.sas_reject_deadline = None;
        self.history_review_entry = None;
        self.eazysendme_retry_confirm_sas = false;
        self.respond_croc_sas_prompt(false);
        self.respond_croc_partial_prompt(backend::CrocPartialDecision::Cancel);
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        if let Some(handle) = &self.eazysendme_croc_handle {
            handle.request_cancel();
        }
        self.transfer_rx = None;
        self.transfer_handle = None;
        self.eazysendme_croc_handle = None;
        self.eazysendme_croc_rx = None;
        self.eazy_retry_count = 0;
        self.eazy_next_retry_time = None;
        self.transfer_end_time = Some(self.animation_time);
        self.transfer_state = TransferState::Failed("Transfer cancelled".to_string());
        self.update_send_history(false, Some("Transfer cancelled".to_string()));
        self.invalidate_history_cache();
    }

    fn is_sas_error_message(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        backend::is_sas_failure_line(message)
            || lower.contains("2fa code-word verification")
            || lower.contains("2fa word verification")
    }

    fn render_sas_verify_checkbox(&mut self, ui: &mut egui::Ui, for_send: bool, enabled: bool) {
        let checked = if for_send {
            &mut self.croc_verify_sas_send
        } else {
            &mut self.croc_verify_sas_receive
        };
        if ui
            .add_enabled(
                enabled,
                egui::Checkbox::new(checked, "Verify 2 code words before transfer (2FA)"),
            )
            .changed()
        {
            if !*checked {
                if for_send {
                    self.clear_send_sas_resume_token();
                    if let Some(send_dir) = Self::send_history_path() {
                        let _ = croc_history::clear_all_send_sas_tokens(&send_dir);
                    }
                } else {
                    if let Some(entry) = self.history_resume.as_mut() {
                        entry.sas_resume_token = None;
                    }
                    if let Some(dir) = Self::croc_history_path() {
                        let _ = croc_history::clear_all_receive_sas_tokens(&dir);
                    }
                }
                self.invalidate_history_cache();
            }
            self.mark_settings_dirty();
        }
    }

    fn explain_croc_failure(line: &str) -> Option<String> {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if lower.contains("could not secure channel") {
            Some("Couldn't establish a secure channel with the peer (wrong code, or the connection dropped during security handshake).".to_string())
        } else if lower.contains("waiting for peer to rejoin") {
            let wait = lower
                .split_once("after ")
                .and_then(|(_, rest)| rest.split_once(" waiting for peer to rejoin"))
                .map(|(w, _)| w.trim())
                .filter(|w| !w.is_empty());
            if let Some(wait) = wait {
                Some(format!("The other device did not connect or rejoin within {wait} (sender hasn't started, wrong code, or different/custom relay)."))
            } else {
                Some("The other device did not rejoin before the reconnect timeout expired (the connection, network, or relay may have changed).".to_string())
            }
        } else if lower == "eof" || lower.ends_with(": eof") || lower.contains("unexpected eof") {
            Some("Connection was closed unexpectedly by the peer or relay (EOF).".to_string())
        } else if lower.contains("room not found") {
            Some("Transfer code was not found on the relay (the sender hasn't started sharing, you entered a different code, or the sender is on a different/custom relay).".to_string())
        } else if lower.contains("room is full") {
            Some("Another receiver is already using this Croc transfer code.".to_string())
        } else if lower.contains("bad password") {
            Some("Custom relay rejected the relay password. Check Settings -> Relays on both devices and retry.".to_string())
        } else if lower.contains("wrong password")
            || lower.contains("incorrect password")
            || lower.contains("pake")
        {
            Some("Transfer code mismatch or encryption verification failed. Check that both devices use the same code.".to_string())
        } else if lower.contains("context deadline exceeded") {
            Some("Connection timed out waiting for the relay or peer to respond.".to_string())
        } else if lower.contains("network is unreachable") || lower.contains("no route to host") {
            Some("Network is unreachable. Check your Wi-Fi or internet connection.".to_string())
        } else if lower.contains("relay admission rejected") {
            Some("Public Croc relay is busy or rate-limiting connections (relay admission rejected). Retry shortly, pick a custom relay, or use Sendme.".to_string())
        } else if lower.contains("connection refused") {
            Some("Connection was refused by the relay or peer.".to_string())
        } else if lower.contains("peer error:") && lower.contains("refusing files") {
            Some("Transfer was stopped by the other device.".to_string())
        } else if lower.contains("sas verification refused")
            || lower.contains("peer refused sas verification")
            || lower.contains("sas commitment mismatch")
        {
            Some("2FA code-word verification did not match or was declined.".to_string())
        } else if lower.contains("sas initialization/reveal timed out") {
            Some("2FA code-word verification timed out before both devices confirmed.".to_string())
        } else if lower.contains("--confirm requires sas support") {
            Some("The other device's Croc client is older and does not support 2FA word verification.".to_string())
        } else {
            None
        }
    }

    fn croc_phase_detail(line: &str) -> Option<&'static str> {
        // Allocation-free matching (was a to_lowercase() copy per output line).
        let trimmed = line.trim();
        let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(trimmed, needle);
        if contains(b"connecting...") {
            Some("Connecting to Croc relay…")
        } else if contains(b"looking for sender...") || contains(b"waiting for sender...") {
            Some("Connected to relay; waiting for sender…")
        } else if contains(b"authenticating code...") {
            Some("Sender found; verifying shared code…")
        } else if contains(b"opening transfer channels...") {
            Some("Code verified; opening direct or relay channels…")
        } else if contains(b"waiting for file list...") {
            Some("Connected; reading file list…")
        } else if contains(b"waiting for file preparation...") {
            Some("Sender is preparing files…")
        } else if backend::starts_with_ascii_case_insensitive(trimmed, "relay dns lookup failed") {
            Some("Local DNS timed out; retrying relay lookup…")
        } else {
            None
        }
    }

    fn is_relay_dns_failure_line(line: &str) -> bool {
        let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(line, needle);
        contains(b"no such host")
            || contains(b"could not resolve")
            || contains(b"cannot resolve")
            || contains(b"temporary failure in name resolution")
            || contains(b"server misbehaving")
            || contains(b"dns error")
            || contains(b"dns lookup failed")
            || (contains(b"lookup") && contains(b"getcroc"))
            || (contains(b"lookup") && contains(b"i/o timeout"))
    }

    fn handle_croc_relay_status(&mut self, message: String, replacement: Option<String>, suggest_sendme: bool) {
        self.croc_relay_notice = Some(message.clone()); self.croc_suggest_sendme = suggest_sendme;
        if self.active_transfer_is_send() && (message.starts_with("Auto troubleshooting") || suggest_sendme) {
            self.transfer_code = None;
            self.croc_qr_popup_open = false;
        }
        self.transfer_log.push(message);
        if let Some(code) = replacement {
            self.transfer_code = None; self.croc_qr_popup_open = false;
            if self.selected_tool == SelectedTool::EazySendme {
                if !self.eazysendme_random_code {
                    self.eazysendme_custom_code = strip_easy_sendme_wire_suffix(&code).to_owned();
                }
            } else if !self.croc_browser_send {
                self.croc_custom_code = code;
            }
            self.mark_settings_dirty();
        }
    }

    fn is_seven_sec_timeout_failure(
        raw_error: &str,
        explained_error: &str,
        ticket_expired: bool,
        active_wait_secs: u64,
    ) -> bool {
        if active_wait_secs >= VPN_CONNECTION_TIMEOUT_SECS {
            return false;
        }
        if ticket_expired {
            return true;
        }
        if raw_error.starts_with("Network or VPN changed mid-transfer")
            || explained_error.starts_with("Network or VPN changed mid-transfer")
        {
            return false;
        }
        if raw_error.starts_with(TICKET_VERIFICATION_GUIDANCE)
            || explained_error.starts_with(TICKET_VERIFICATION_GUIDANCE)
            || raw_error.starts_with("Croc could not reconnect.")
            || explained_error.starts_with("Croc could not reconnect.")
        {
            return true;
        }
        let lower_raw = raw_error.to_ascii_lowercase();
        let lower_exp = explained_error.to_ascii_lowercase();
        if Self::is_sas_error_message(&lower_raw)
            || Self::is_sas_error_message(&lower_exp)
            || lower_raw.contains("within 30s")
            || lower_exp.contains("within 30s")
            || lower_raw.contains("after 30s")
        {
            return false;
        }
        lower_raw.contains("waiting for peer to rejoin")
            || lower_exp.contains("did not rejoin")
            || lower_raw.contains("i/o timeout")
            || lower_raw.contains("timed out")
            || lower_exp.contains("timed out")
            || lower_raw.contains("deadline exceeded")
    }

    fn maybe_escalate_thirty_sec_timeout(
        &mut self,
        raw_error: &str,
        explained_error: &str,
        ticket_expired: bool,
    ) {
        if self.connection_delay_mode == ConnectionDelayMode::ThirtySec {
            return;
        }
        if Self::is_seven_sec_timeout_failure(
            raw_error,
            explained_error,
            ticket_expired,
            self.active_transfer_wait_secs,
        ) {
            let is_send = self.active_transfer_is_send();
            if self.direction_thirty_sec_remaining(is_send) < 3 {
                self.set_direction_thirty_sec_remaining(is_send, 3);
                self.mark_settings_dirty();
            }
        }
    }

    fn fail_transfer(&mut self, e: String) {
        let ticket_deadline = self.ticket_verification_deadline.take();
        let ticket_expired = ticket_deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || e == TICKET_VERIFICATION_GUIDANCE
            || e.starts_with(TICKET_VERIFICATION_GUIDANCE);
        let raw_error = e.clone();
        self.sas_reject_deadline = None;
        self.invalidate_history_cache();
        self.respond_croc_sas_prompt(false);
        self.croc_partial_prompt = None;
        self.eazysendme_confirm_sas = false;
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        if let Some(handle) = self.eazysendme_croc_handle.take() {
            handle.request_cancel();
        }
        self.eazysendme_croc_rx = None;

        // Don't let generic cancellation message overwrite a more specific error already set.
        if e == "Transfer cancelled" {
            if let TransferState::Failed(_) = self.transfer_state {
                return;
            }
        }

        // "File already exists" should be intercepted to show the overwrite modal.
        let is_file_exists_error = !e.starts_with("conflict-detected") && (e.to_lowercase().contains("already exists")
            || e.to_lowercase().contains("file exists")
            || e.to_lowercase().contains("os error 17") // EEXIST on Unix
            || e.to_lowercase().contains("os error 183")); // ERROR_ALREADY_EXISTS on Windows

        // NOTE: failure-path elapsed is shown on the Failed card for consistency;
        // the original request was the Elapsed label in the Completed body row
        // next to Avg speed.
        if is_file_exists_error {
            self.eazy_retry_count = 0;
            if self.selected_tool == SelectedTool::Croc {
                let item = ["mkdir ", "open "].iter().find_map(|prefix| {
                    e.strip_prefix(prefix)?.rsplit_once(": ").map(|(path, _)| path)
                });
                self.transfer_state = TransferState::Failed(croc_conflict_message(item));
            }
            // NOTE: freeze end-time here too so the failure-path elapsed is
            // accurate on these early-return paths (same note as above).
            self.transfer_end_time = Some(self.animation_time);
            return;
        }

        if e == "conflict-detected" || e.starts_with("conflict-detected: ") {
            self.eazy_retry_count = 0;
            self.transfer_state = TransferState::Failed(croc_conflict_message(e.strip_prefix("conflict-detected: ")));
            // NOTE: same as above — freeze end-time for an accurate
            // failure-path elapsed on this early-return path.
            self.transfer_end_time = Some(self.animation_time);
            return;
        }

        // Classify the terminal error, not old warnings from a recovered attempt.
        let sas_failure = Self::is_sas_error_message(&e);
        let e = if matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme)
            && Self::is_relay_dns_failure_line(&e)
        {
            if !self.transfer_log.iter().any(|line| line == &e) {
                self.transfer_log.push(e);
            }
            "Couldn't reach the relay: DNS lookup failed. Check your DNS or VPN connection and retry (details in the log below).".to_string()
        } else if matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme) {
            if let Some(explained) = Self::explain_croc_failure(&e) {
                if !self.transfer_log.iter().any(|line| line == &e) {
                    self.transfer_log.push(e);
                }
                explained
            } else {
                e
            }
        } else {
            e
        };
        let sas_failure = sas_failure || Self::is_sas_error_message(&e);
        let public_croc_receive = !self.active_transfer_is_send()
            && (self.selected_tool == SelectedTool::Croc
                || (self.selected_tool == SelectedTool::EazySendme
                    && self.eazysendme_ticket.is_none()))
            && self.custom_croc_relay().is_none()
            && (self.selected_tool != SelectedTool::Croc
                || parse_croc_receive_input(&self.receive_code).relay.is_none());
        if public_croc_receive
            && !sas_failure
            && raw_error != "Transfer cancelled"
            && (ticket_expired
                || croc_relays::is_receive_mismatch_or_not_found_error(&raw_error)
                || croc_relays::is_receive_mismatch_or_not_found_error(&e))
        {
            croc_relays::spawn_early_refresh_on_failure();
        }
        if !sas_failure && e != "Transfer cancelled" {
            self.maybe_escalate_thirty_sec_timeout(&raw_error, &e, ticket_expired);
        }

        let non_retryable_easy_error = e.starts_with("Transfer code was not found")
            || e.starts_with("Another receiver is already using")
            || e.starts_with("Transfer code mismatch")
            || e == "Transfer was stopped by the other device.";
        if self.selected_tool == SelectedTool::EazySendme
            && self.eazysendme_auto_retry
            && !ticket_expired
            && !non_retryable_easy_error
            && !sas_failure
            && (self.active_transfer_is_send() || matches!(self.easy_receive_attempt, EasyReceiveAttempt::New))
            && self.eazy_retry_count < 3
            && !self.sendme_suggest_croc
            && !e.starts_with("Croc public relay")
            && !e.starts_with("Not enough ")
            && e != "Transfer cancelled"
            && !is_file_exists_error
        {
            self.eazy_retry_count += 1;

            // Sender retries immediately — it just relaunches a process (no disk import needed).
            // Receiver waits longer because the sender must re-import blobs from disk before it's
            // ready to accept connections again. We scale by payload size: min 30s, +1s per 100 MB,
            // capped at 120s.
            let wait_secs = if self.active_transfer_is_send() {
                0.0_f64
            } else {
                let bytes = self.transfer_total_bytes.unwrap_or(0);
                let size_mb = bytes as f64 / (100.0 * 1024.0 * 1024.0); // 1s per 100 MB
                (30.0_f64 + size_mb).min(120.0)
            };

            self.eazy_next_retry_time = Some(self.animation_time + wait_secs);
            let retry_msg = if wait_secs == 0.0 {
                format!(
                    "Transfer failed ({}). Auto-retrying {}/3 immediately...",
                    e, self.eazy_retry_count
                )
            } else {
                format!(
                    "Transfer failed ({}). Auto-retrying {}/3 in {}s...",
                    e, self.eazy_retry_count, wait_secs as u32
                )
            };
            self.transfer_log.push(retry_msg.clone());
            self.transfer_state = TransferState::Failed(retry_msg.clone());
            self.update_send_history(false, Some(retry_msg));
        } else {
            self.eazy_retry_count = 0;
            self.eazy_next_retry_time = None;
            self.eazysendme_retry_confirm_sas = false;
            self.transfer_state = TransferState::Failed(e.clone());
            self.update_send_history(false, Some(e));
        }
        self.transfer_end_time = Some(self.animation_time);
    }

    fn retry_send(&mut self, is_auto: bool) {
        if !is_auto && !self.ensure_online_for_transfer(self.allows_offline_lan_croc(self.selected_tool, self.croc_browser_send)) {
            return;
        }
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        self.reset_transfer();
        self.start_send_inner(is_auto, !is_auto);
    }

    fn retry_receive(&mut self, is_auto: bool) {
        let easy_code = easy_sendme_code(&self.receive_code).is_some();
        let effective_tool = if easy_code { SelectedTool::EazySendme } else { self.selected_tool };
        if !is_auto && !self.ensure_online_for_transfer(self.allows_offline_lan_croc(effective_tool, false)) {
            return;
        }
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        let expected_hash = match &self.easy_receive_attempt {
            EasyReceiveAttempt::NeedsFreshTicket(hash) | EasyReceiveAttempt::RefreshingTicket(hash) =>
                Some(hash.clone()),
            _ => None,
        };
        self.start_receive_inner(is_auto, expected_hash, !is_auto);
    }

    fn require_fresh_easy_ticket(&mut self, expected_hash: String, message: &str) {
        let ticket_expired = self
            .ticket_verification_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            || message == TICKET_VERIFICATION_GUIDANCE
            || message.starts_with(TICKET_VERIFICATION_GUIDANCE);
        self.maybe_escalate_thirty_sec_timeout(message, message, ticket_expired);
        self.ticket_verification_deadline = None;
        self.sas_reject_deadline = None;
        self.easy_receive_attempt = EasyReceiveAttempt::NeedsFreshTicket(expected_hash);
        self.eazy_retry_count = 0;
        self.eazy_next_retry_time = None;
        self.transfer_state = TransferState::Failed(message.to_owned());
        self.transfer_end_time = Some(self.animation_time);
    }

    fn expire_ticket_verification(&mut self, now: Instant) {
        if self.transfer_state != TransferState::Running ||
            !self.ticket_verification_deadline.is_some_and(|deadline| now >= deadline)
        {
            return;
        }
        if let Some(handle) = self.transfer_handle.take() {
            handle.request_cancel();
        }
        self.transfer_rx = None;
        let expected_hash = match &self.easy_receive_attempt {
            EasyReceiveAttempt::RefreshingTicket(hash) => Some(hash.clone()),
            _ if self.selected_tool == SelectedTool::EazySendme =>
                self.eazysendme_ticket.as_deref().and_then(native_ticket_to_hex_hash),
            _ => None,
        };
        if let Some(hash) = expected_hash {
            self.require_fresh_easy_ticket(hash, TICKET_VERIFICATION_GUIDANCE);
        } else {
            self.fail_transfer(TICKET_VERIFICATION_GUIDANCE.to_owned());
        }
    }

    fn expire_sas_reject(&mut self, now: Instant) {
        if self.transfer_state != TransferState::Running
            || !self.sas_reject_deadline.is_some_and(|deadline| now >= deadline)
        {
            return;
        }
        self.fail_transfer("SAS verification refused".to_string());
    }

    fn start_easy_sendme_download(&mut self, ticket: String, attempt: EasyReceiveAttempt) {
        self.refresh_vpn_status();
        self.eazysendme_ticket = Some(ticket.clone());
        self.easy_receive_attempt = attempt;
        self.ticket_verification_deadline = Some(Instant::now() + self.connection_wait_duration());
        self.ticket_verification_status = "Starting receiver";
        let opts = self.native_receive_options(ticket);
        let (rx, handle) = sendme_receive(opts, "");
        self.transfer_rx = Some(rx);
        self.transfer_handle = Some(handle);
        self.transfer_phase = TransferPhase::Preparing;
        self.transfer_start_time = Some(self.animation_time);
        self.transfer_end_time = None;
    }

    fn native_receive_options(&mut self, ticket: String) -> SendmeReceiveOptions {
        use croc_history::ReceiveMode;
        let mode = if self.selected_tool == SelectedTool::Sendme { ReceiveMode::Sendme } else { ReceiveMode::EasySendMe };
        let hash = native_ticket_to_hex_hash(&ticket);
        let draft = self.native_receive_draft.as_ref().filter(|entry| {
            entry.mode == mode && hash.is_some()
                && entry.ticket.as_deref().and_then(native_ticket_to_hex_hash) == hash
        });
        let destination = draft.map(|entry| entry.destination.clone())
            .or_else(|| self.receive_output_dir.clone())
            .or_else(dirs::download_dir)
            .or_else(|| std::env::current_dir().ok())
            .map(|path| blob_cleanup::absolute(&path));
        let root = draft.and_then(|entry| entry.blob_root.clone()).or_else(|| {
            let name = format!(".sendme-recv-{}", hash.as_deref()?);
            self.sendme_blob_scan_roots().into_iter().find(|root| root.join(&name).is_dir())
        }).unwrap_or_else(|| blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)));
        let code = (mode == ReceiveMode::EasySendMe).then(|| self.easy_receive_code().to_owned());
        if let (Some(history), Some(destination), Some(_)) = (Self::croc_history_path(), destination.clone(), hash.as_ref()) {
            match croc_history::remember_native(&history, mode, ticket.clone(), code, destination, root.clone()) {
                Ok(entry) => self.native_receive_entry = Some(entry),
                Err(error) => self.transfer_log.push(format!("Could not save receive history: {error}")),
            }
        }
        let verification_deadline = self.ticket_verification_deadline;
        SendmeReceiveOptions {
            ticket,
            output_dir: destination,
            blob_dir: Some(root),
            overwrite: true,
            verification_deadline,
            local_vpn: self.vpn_detected,
        }
    }

    fn update_native_receive_entry(&mut self, output: Option<(PathBuf, bool)>) {
        let (Some(history), Some(entry)) = (Self::croc_history_path(), &mut self.native_receive_entry) else { return; };
        if entry.complete { return; }
        let done = self.transfer_done_bytes.unwrap_or(entry.done);
        let total = self.transfer_total_bytes.unwrap_or(entry.total);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        if output.is_none() && (now <= entry.updated || (entry.done == done && entry.total == total)) { return; }
        entry.done = if output.is_some() { total } else { done };
        entry.total = total;
        entry.elapsed_ms = self.transfer_payload_start_time.map(|start| ((self.animation_time - start).max(0.0) * 1000.0) as u64);
        entry.route = self.sendme_route.map(|route| match route {
            SendmeRoute::Direct => CrocRoute::Direct,
            SendmeRoute::Relay | SendmeRoute::DirectAndRelay => CrocRoute::Relay,
        });
        let finished = output.is_some();
        let result = match output {
            Some((path, wrapped)) => {
                self.native_receive_draft = None;
                croc_history::finish_native(&history, entry, blob_cleanup::absolute(&path), wrapped, self.always_unwrap)
            }
            None => entry.save_progress(&history),
        };
        if let Err(error) = result {
            self.show_toast(format!("Receive history: {error}"), ERROR);
        } else if finished {
            if self.transfer_history_cap {
                let keep_id = self.native_receive_entry.as_ref().map(|e| e.id.as_str());
                croc_history::cap_receives(&history, HISTORY_CAP_PER_DIRECTION, keep_id);
            }
            self.invalidate_history_cache();
        }
    }

    fn update_transfer_metrics_from_log(&mut self, line: &str) {
        let eazy_receive_pre_ticket = self.selected_tool == SelectedTool::EazySendme
            && !self.active_transfer_is_send()
            && self.eazysendme_ticket.is_none();
        if eazy_receive_pre_ticket {
            return;
        }
        if self.selected_tool == SelectedTool::Croc {
            if let Some(frame) = parse_croc_bar_frame(line) {
                // Hashing uses the same bar format as payload transfers. It is
                // local disk work, including checks of files from a prior run.
                if frame.file_name.starts_with("Hashing ") {
                    if self.transfer_phase != TransferPhase::Transferring {
                        self.transfer_phase = TransferPhase::Preparing;
                    }
                    return;
                }
                self.apply_croc_bar_frame(frame);
                return;
            }
        }
        let is_send = self.active_transfer_is_send();
        let eazy_sendme_active = self.selected_tool == SelectedTool::EazySendme
            && if is_send {
                true
            } else {
                self.eazysendme_ticket.is_some()
            };
        let sendme_like = self.selected_tool == SelectedTool::Sendme || eazy_sendme_active;
        let sendme_r_counter = if sendme_like {
            parse_sendme_r_counter(line)
        } else {
            None
        };
        let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(line, needle);
        let export_line = contains(b"exporting ");
        let croc_counter_any = if self.selected_tool == SelectedTool::Croc && !self.croc_has_overall_progress {
            parse_croc_file_counter_progress(line)
        } else {
            None
        };
        let sendme_raw_progress_line =
            sendme_like && !is_send && sendme_r_counter.is_some();
        let sendme_sender_request_line =
            sendme_like && is_send && is_sendme_sender_request_line(line);
        if is_cli_progress_line(line) || sendme_raw_progress_line || sendme_sender_request_line {
            if !(self.selected_tool == SelectedTool::Croc && croc_counter_any.is_some()) {
                self.latest_cli_progress_line = Some(compact_cli_progress_line(line));
            }
        }
        if self.selected_tool == SelectedTool::Croc && parse_croc_direction(line).is_some() {
            self.enter_transferring_phase(true, false);
        }

        if let Some(p) = parse_stage_progress(line) {
            if self.transfer_phase == TransferPhase::Preparing {
                self.preparing_progress = self.preparing_progress.max(p);
            }
        }

        if self.selected_tool == SelectedTool::Croc && self.preparation_progress.is_none() && !self.croc_has_overall_progress {
            if let Some(total) = parse_croc_total_size_hint(line) {
                let update = match self.transfer_total_bytes {
                    Some(existing) => total > existing,
                    None => true,
                };
                if update {
                    self.transfer_total_bytes = Some(total);
                }
            }
        }
        if sendme_like {
            if let Some(total) = parse_sendme_imported_size_hint(line) {
                let update = match self.transfer_total_bytes {
                    Some(existing) => total > existing,
                    None => true,
                };
                if update {
                    self.transfer_total_bytes = Some(total);
                }
            }
            if let Some(total_items) = parse_sendme_total_files_hint(line) {
                let update = match self.sendme_total_items {
                    Some(existing) => total_items > existing,
                    None => true,
                };
                if update {
                    self.sendme_total_items = Some(total_items);
                }
            }
            if !is_send {
                if let Some((counter_done, counter_total)) = sendme_r_counter {
                    if counter_total > 0 {
                        let update = match self.transfer_total_bytes {
                            Some(existing) => counter_total > existing,
                            None => true,
                        };
                        if update {
                            self.transfer_total_bytes = Some(counter_total);
                        }
                        let prev_done = self.transfer_done_bytes.unwrap_or(0);
                        let mut next_done = counter_done.max(prev_done);
                        next_done = next_done.min(counter_total);
                        if next_done > prev_done {
                            self.transfer_done_bytes = Some(next_done);
                            self.update_derived_speed_from_done_bytes();
                        }
                        self.transfer_progress =
                            (next_done as f32 / counter_total as f32).clamp(0.0, 1.0);
                        self.enter_transferring_phase(false, false);
                    }
                }
            }
            if is_send && !sendme_sender_request_line {
                let item_index = parse_sendme_item_index(line);
                let sender_payload = parse_payload_progress(line);
                if let (Some((item_done, item_total)), Some(idx)) = (sender_payload, item_index) {
                    if item_total > 0 {
                        let key = idx.saturating_sub(1);
                        let done = item_done.min(item_total);
                        let prev_done = self.sendme_item_progress.get(&key).copied().unwrap_or(0);
                        let prev_total = self
                            .sendme_item_totals
                            .get(&key)
                            .copied()
                            .unwrap_or(item_total);
                        if done >= prev_done {
                            self.sendme_done_bytes_est = self
                                .sendme_done_bytes_est
                                .saturating_add(done.saturating_sub(prev_done));
                        } else if item_total != prev_total {
                            self.sendme_done_bytes_est = self
                                .sendme_done_bytes_est
                                .saturating_sub(prev_done)
                                .saturating_add(prev_total.max(prev_done))
                                .saturating_add(done);
                        }
                        self.sendme_item_progress.insert(key, done);
                        self.sendme_item_totals.insert(key, item_total);
                    }
                } else if let Some((item_done, item_total)) = sender_payload {
                    let done = item_done.min(item_total);
                    if item_total > 0 && line.contains(" r ") && line.contains(" # ") {
                        if let (Some(prev_done), Some(prev_total)) =
                            (self.sendme_stream_last_done, self.sendme_stream_last_total)
                        {
                            if done < prev_done {
                                self.sendme_stream_done_base =
                                    self.sendme_stream_done_base.saturating_add(prev_total);
                            }
                        }
                        self.sendme_stream_last_done = Some(done);
                        self.sendme_stream_last_total = Some(item_total);
                    }
                }
                if let Some(total_bytes) = self.transfer_total_bytes {
                    if total_bytes > 0 {
                        let stream_done = if let (Some(cur_done), Some(cur_total)) =
                            (self.sendme_stream_last_done, self.sendme_stream_last_total)
                        {
                            if cur_total > 0 {
                                self.sendme_stream_done_base
                                    .saturating_add(cur_done.min(cur_total))
                            } else {
                                self.sendme_stream_done_base
                            }
                        } else {
                            self.sendme_stream_done_base
                        };
                        let est_done = self.sendme_done_bytes_est.max(stream_done).min(total_bytes);
                        if est_done > self.transfer_done_bytes.unwrap_or(0) {
                            self.transfer_done_bytes = Some(est_done);
                            self.transfer_progress =
                                (est_done as f32 / total_bytes as f32).clamp(0.0, 1.0);
                            self.update_derived_speed_from_done_bytes();
                        }
                        if let Some((item_done, item_total)) = sender_payload {
                            self.sendme_sender_payload_complete = est_done >= total_bytes
                                && item_total > 0
                                && item_done.min(item_total) >= item_total;
                        }
                    }
                }
            }
        }

        let croc_file_counter = if self.selected_tool == SelectedTool::Croc
            && self.transfer_phase == TransferPhase::Transferring
        {
            croc_counter_any
        } else {
            None
        };
        if let Some((done_files, total_files)) = croc_file_counter {
            if total_files > 0 {
                self.croc_file_progress = Some((done_files, total_files));
                // Byte-accurate bar tracking (croc_bar_file) supersedes the
                // file-counter model once progressbar frames have been seen.
                if self.croc_bar_file.is_none() {
                    let mut overall = done_files as f32 / total_files as f32;
                    if let Some((cur_done, cur_total)) = parse_payload_progress(line) {
                        if cur_total > 0 {
                            let cur_ratio = (cur_done as f32 / cur_total as f32).clamp(0.0, 1.0);
                            let complete_before = done_files.saturating_sub(1) as f32;
                            overall =
                                ((complete_before + cur_ratio) / total_files as f32).clamp(0.0, 1.0);
                        }
                    }
                    // In Croc file-counter mode, overall progress should follow file counter directly.
                    self.transfer_progress = overall;
                    if let Some(total_bytes) = self.transfer_total_bytes {
                        if total_bytes > 0 {
                            let derived_done = (overall as f64 * total_bytes as f64) as u64;
                            self.transfer_done_bytes = Some(derived_done.min(total_bytes));
                        }
                    }
                }
            }
        }

        if !export_line && croc_file_counter.is_none() {
            let payload_progress = if sendme_like && !is_send {
                parse_sendme_r_payload_progress(line).or_else(|| parse_payload_progress(line))
            } else {
                parse_payload_progress(line)
            };
            if let Some((done, total)) = payload_progress {
                if self.selected_tool == SelectedTool::Croc
                    && self.transfer_phase != TransferPhase::Transferring
                {
                    return;
                }
                let allow_sendme_payload = if sendme_like {
                    if is_send {
                        contains(b"download")
                            || contains(b"upload")
                            || contains(b"sending")
                            || contains(b"transferring")
                    } else {
                        contains(b"downloading")
                            || contains(b"uploading")
                            || contains(b"[3/4]")
                            || contains(b"[4/4]")
                            || parse_sendme_r_payload_progress(line).is_some()
                    }
                } else {
                    true
                };
                if !allow_sendme_payload {
                    return;
                }
                if self.selected_tool == SelectedTool::Croc {
                    // Croc emits many per-file payload lines; use file-counter model only.
                    return;
                }
                if self.selected_tool == SelectedTool::Sendme
                    && is_send
                    && self.transfer_phase != TransferPhase::Transferring
                    && done == 0
                {
                    let active_transfer_line = contains(b"[3/4]")
                        || contains(b"[4/4]")
                        || (contains(b"downloading") && self.sendme_peer_connected);
                    if active_transfer_line {
                        self.enter_transferring_phase(false, false);
                    } else {
                        // Keep sender in waiting while still in connect/prep stages.
                        return;
                    }
                }
                if self.transfer_phase != TransferPhase::Transferring {
                    self.transfer_payload_start_time = Some(self.animation_time);
                    self.preparing_progress = 1.0;
                }
                self.transfer_phase = TransferPhase::Transferring;
                let prev_done = self.transfer_done_bytes.unwrap_or(0);
                let prev_total = self.transfer_total_bytes.unwrap_or(0);
                let next_done =
                    if self.selected_tool == SelectedTool::Sendme && is_send {
                        done
                    } else {
                        done.max(prev_done)
                    };
                let mut next_total = total;
                if prev_total > 0 && next_total < prev_total {
                    next_total = prev_total;
                }
                if next_total < next_done {
                    next_total = next_done;
                }
                self.transfer_done_bytes = Some(next_done.min(next_total));
                if self.selected_tool != SelectedTool::Croc {
                    self.transfer_total_bytes = Some(next_total);
                }
                if next_total > 0 {
                    self.transfer_progress = (next_done as f32 / next_total as f32).clamp(0.0, 1.0);
                }
                self.update_derived_speed_from_done_bytes();
            }
        }

        if self.transfer_total_bytes.is_none()
            && self.transfer_phase == TransferPhase::Preparing
            && self.selected_tool == SelectedTool::Croc
        {
            if let Some(total) = parse_total_size_hint(line) {
                self.transfer_total_bytes = Some(total);
            }
        }

        if let Some(speed) = parse_speed_hint(line) {
            if self.transfer_phase == TransferPhase::Transferring {
                if self.selected_tool == SelectedTool::Sendme
                    && !is_send
                    && !contains(b"downloading")
                {
                    return;
                }
                self.push_speed_sample(speed);
            }
        }
        if sendme_like && is_send && self.transfer_done_bytes.unwrap_or(0) > 0 {
            self.sendme_had_transfer = true;
        }
        
    }

    // Only consume incoming Croc output. The display log also contains
    // app-generated status (such as Route: ...), which is not payload.
    fn update_croc_received_text_from_output(&mut self, line: &str) -> bool {
        if let Some(text) = extract_croc_received_text(line) {
            if !text.is_empty() && self.croc_received_text.as_deref() != Some(text.as_str()) {
                self.croc_received_text = Some(text);
                if self.selected_tool == SelectedTool::Croc {
                    self.croc_text_popup_open = true;
                }
                self.croc_expect_text_payload = false;
            }
            return true;
        }
        if (self.selected_tool == SelectedTool::Croc
            || self.selected_tool == SelectedTool::EazySendme)
            && !self.active_transfer_is_send()
        {
            let lower = line.to_lowercase();
            if (lower.contains("receiv") && lower.contains("text"))
                || lower.contains("text message")
                || lower.contains("message received")
            {
                self.croc_expect_text_payload = true;
            }
            if self.croc_expect_text_payload && is_probable_croc_text_payload_line(line) {
                let text = line.trim().trim_matches('"').to_string();
                if !text.is_empty() && self.croc_received_text.as_deref() != Some(text.as_str()) {
                    self.croc_received_text = Some(text);
                    if self.selected_tool == SelectedTool::Croc {
                        self.croc_text_popup_open = true;
                    }
                    self.croc_expect_text_payload = false;
                    return true;
                }
            }
        }
        false
    }

    /// Seconds between automatic croc update checks (after the on-open check).
    const CROC_UPDATE_INTERVAL_SECS: f64 = 6.0 * 3600.0;

    /// One-line self-update status for the home page (`None` when idle).
    fn croc_update_status_line(&self) -> Option<String> {
        match self.croc_update_phase {
            CrocUpdatePhase::Checking => Some("croc: checking for updates…".to_string()),
            CrocUpdatePhase::Updating => Some("croc: updating…".to_string()),
            CrocUpdatePhase::Idle => None,
        }
    }

    /// Detect versions on a worker so external probes cannot block first paint.
    fn start_tool_detection(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.tool_detection_rx = Some(rx);
        let croc = self.bundled_croc.clone();
        let sendme = self.bundled_sendme.clone();
        let wake = ctx.clone();
        backend::spawn_worker(move || {
            let statuses = detect_all_tools(croc.as_ref(), sendme.as_ref());
            let _ = tx.send(statuses);
            wake.request_repaint();
        });
    }

    fn poll_tool_detection(&mut self) {
        if let Some(rx) = self.tool_detection_rx.take() {
            match rx.try_recv() {
                Ok(statuses) => self.tool_statuses = statuses,
                Err(mpsc::TryRecvError::Empty) => self.tool_detection_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    fn refresh_croc_tool_status(&mut self) {
        // A startup probe that finishes late must not overwrite the newly
        // installed version with its pre-update result.
        self.tool_detection_rx = None;
        let fresh = redetect_croc_status(self.bundled_croc.as_ref());
        if let Some(slot) = self.tool_statuses.iter_mut().find(|s| s.tool == Tool::Croc) {
            *slot = fresh;
        } else {
            self.tool_statuses.push(fresh);
        }
    }

    fn record_croc_update_check_time(&mut self) {
        self.croc_update_last_check_at = Some(self.animation_time);
    }

    /// Kick off `croc update --check` in a background thread. No-op while a
    /// transfer runs or another update phase is in flight. Wakes the UI when
    /// done: a fresh idle app schedules no frames, so without an explicit
    /// wakeup the result would sit in the channel uncollected indefinitely.
    fn start_croc_update_check(&mut self, ctx: &egui::Context) {
        self.start_croc_update_check_inner(ctx, None);
    }

    fn start_croc_update_check_inner(
        &mut self,
        ctx: &egui::Context,
        online_gate: Option<fn() -> bool>,
    ) {
        if self.app_updater.installing || self.croc_update_phase != CrocUpdatePhase::Idle {
            return;
        }
        if self.transfer_state == TransferState::Running {
            return;
        }
        let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.croc_update_check_rx = Some(rx);
        self.croc_update_phase = CrocUpdatePhase::Checking;
        let wake = ctx.clone();
        backend::spawn_worker(move || {
            if let Some(check_online) = online_gate {
                if !check_online() {
                    drop(tx);
                    wake.request_repaint();
                    return;
                }
            }
            let check = croc_update_check(&binary);
            let _ = tx.send(CrocUpdateCheckResult { check, binary });
            wake.request_repaint();
        });
    }

    fn start_croc_update_apply(
        &mut self,
        ctx: &egui::Context,
        binary: String,
        previous_version: Option<String>,
    ) {
        if self.app_updater.installing { return; }
        let (tx, rx) = mpsc::channel();
        self.croc_update_apply_rx = Some(rx);
        self.croc_update_phase = CrocUpdatePhase::Updating;
        let wake = ctx.clone();
        backend::spawn_worker(move || {
            let outcome = croc_update_apply(&binary);
            let _ = tx.send(CrocUpdateApplyResult {
                outcome,
                binary,
                previous_version,
            });
            wake.request_repaint();
        });
    }

    /// One-time migration for cached binaries that predate `croc update`:
    /// restore the bundled patched engine in the background, then
    /// re-detect so the home page version updates. Managed copy only — a
    /// legacy *system* croc is left alone (never overwrite foreign files).
    fn start_croc_legacy_migration(&mut self, ctx: &egui::Context, binary: &str) {
        if self.app_updater.installing || self.croc_update_phase != CrocUpdatePhase::Idle {
            return;
        }
        if self.transfer_state == TransferState::Running {
            return;
        }
        if !is_managed_croc_binary(binary) {
            self.transfer_log.push(
                "croc is system-managed and predates self-update; leaving it alone".to_string(),
            );
            return;
        }
        let (tx, rx) = mpsc::channel::<Result<PathBuf, String>>();
        self.croc_update_phase = CrocUpdatePhase::Updating;
        self.croc_legacy_migration_rx = Some(rx);
        let wake = ctx.clone();
        backend::spawn_worker(move || {
            let path = refresh_managed_croc_to_latest();
            let _ = tx.send(path);
            wake.request_repaint();
        });
    }

    /// Background managed-croc install (spawned in `new()` when no cached
    /// copy exists): adopt the binary and re-detect so the tool card flips
    /// without a restart.
    fn poll_managed_install(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.managed_install_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(path) => {
                if let Some(path) = path {
                    self.bundled_croc = Some(path);
                    self.tool_statuses = detect_tool_paths(self.bundled_croc.as_ref());
                    self.start_tool_detection(ctx);
                    self.transfer_log
                        .push("Patched Croc engine is ready.".to_string());
                } else {
                    self.transfer_log.push(
                        "Could not prepare the patched Croc engine; checking for a matching system copy."
                            .to_string(),
                    );
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.managed_install_rx = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn poll_croc_update(&mut self, ctx: &egui::Context) {
        // ── check results ──
        if let Some(rx) = self.croc_update_check_rx.take() {
            match rx.try_recv() {
                Ok(result) => {
                    self.croc_update_check_rx = None;
                    self.record_croc_update_check_time();
                    match result.check {
                        Ok(CrocUpdateCheck::Pinned { version }) => {
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            self.transfer_log.push(format!("croc {version} is pinned for relay compatibility"));
                        }
                        Ok(CrocUpdateCheck::Available { current, latest, .. }) => {
                            self.transfer_log.push(format!(
                                "croc update available ({current} -> {latest}), updating…"
                            ));
                            self.show_toast(
                                format!("croc update available ({current} -> {latest}), updating…"),
                                WARNING,
                            );
                            let prev = Some(current);
                            self.start_croc_update_apply(ctx, result.binary, prev);
                        }
                        Ok(CrocUpdateCheck::UpToDate { version, .. }) => {
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            self.refresh_croc_tool_status();
                            // Speak up: without this the check spins and
                            // vanishes silently, indistinguishable from a
                            // no-op (log only — background checks run
                            // every 6h, so no toast).
                            if version.is_empty() {
                                self.transfer_log.push("croc is up to date".to_string());
                            } else {
                                self.transfer_log
                                    .push(format!("croc is up to date ({version})"));
                            }
                        }
                        Ok(CrocUpdateCheck::NotWritable { .. }) => {
                            // Package-managed croc: never overwrite, just
                            // refresh the displayed version. Same audibility
                            // reason as UpToDate above.
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            self.refresh_croc_tool_status();
                            self.transfer_log.push(
                                "croc is system-managed; update it with your package manager"
                                    .to_string(),
                            );
                        }
                        Ok(CrocUpdateCheck::Unsupported { .. }) => {
                            // Legacy binary without `update`: migrate via a
                            // managed re-download to the supported release.
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            let binary = result.binary.clone();
                            self.start_croc_legacy_migration(ctx, &binary);
                        }
                        Ok(CrocUpdateCheck::Unknown { raw }) => {
                            // Unrecognized output (e.g. croc reworded it):
                            // stay quiet in UI but leave one log line so the
                            // drift is visible instead of silent stagnation.
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            let snippet: String = raw.chars().take(120).collect();
                            self.transfer_log.push(format!(
                                "croc update check returned unrecognized output: {snippet}"
                            ));
                        }
                        Err(e) => {
                            self.croc_update_phase = CrocUpdatePhase::Idle;
                            let message = format!("croc update check failed: {e}");
                            self.transfer_log.push(message.clone());
                            self.show_toast(message, WARNING);
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.croc_update_check_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.croc_update_phase = CrocUpdatePhase::Idle;
                }
            }
        }

        // ── legacy migration results ──
        if let Some(rx) = self.croc_legacy_migration_rx.take() {
            match rx.try_recv() {
                Ok(path) => {
                    self.croc_legacy_migration_rx = None;
                    if let Ok(path) = path {
                        self.bundled_croc = Some(path);
                        self.refresh_croc_tool_status();
                        let ver = self
                            .tool_statuses
                            .iter()
                            .find(|s| s.tool == Tool::Croc)
                            .and_then(|s| s.version.clone())
                            .unwrap_or_default();
                        self.transfer_log.push(format!("croc restored to supported release ({ver})"));
                        self.show_toast(format!("croc updated ({ver})"), SUCCESS);
                    } else {
                        let error = path.unwrap_err();
                        self.transfer_log.push(format!("croc migration download failed: {error}"));
                        self.show_toast(format!("croc update failed: {error}"), WARNING);
                    }
                    self.croc_update_phase = CrocUpdatePhase::Idle;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.croc_legacy_migration_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.croc_update_phase = CrocUpdatePhase::Idle;
                }
            }
        }

        // ── apply results ──
        if let Some(rx) = self.croc_update_apply_rx.take() {
            match rx.try_recv() {
                Ok(result) => {
                    self.croc_update_apply_rx = None;
                    self.croc_update_phase = CrocUpdatePhase::Idle;
                    match result.outcome {
                        Ok(outcome) if outcome.updated => {
                            self.refresh_croc_tool_status();
                            let new_ver = outcome.new_version.clone().or_else(|| {
                                croc_version_string(&result.binary)
                            });
                            let msg = match (result.previous_version, new_ver) {
                                (Some(prev), Some(new)) if prev != new => {
                                    format!("croc updated ({prev} -> {new})")
                                }
                                (_, Some(new)) => format!("croc updated ({new})"),
                                _ => "croc updated".to_string(),
                            };
                            self.transfer_log.push(msg.clone());
                            self.show_toast(msg, SUCCESS);
                        }
                        Ok(outcome) if outcome.already_up_to_date => {
                            self.refresh_croc_tool_status();
                        }
                        Ok(outcome) if outcome.not_writable => {
                            self.refresh_croc_tool_status();
                            self.transfer_log.push(outcome.raw);
                            self.show_toast("croc update requires your package manager".to_string(), WARNING);
                        }
                        Ok(outcome) if outcome.needs_redownload => {
                            // Self-update refused by the environment (verified:
                            // always on Windows, unregistered installs on
                            // Unix). Managed copy: re-download latest instead;
                            // foreign binaries are left alone.
                            if is_managed_croc_binary(&result.binary) {
                                self.transfer_log.push(
                                    "croc self-update refused by platform, migrating via re-download…"
                                        .to_string(),
                                );
                                let binary = result.binary.clone();
                                self.start_croc_legacy_migration(ctx, &binary);
                            } else {
                                self.transfer_log.push(
                                    "croc self-update refused; leaving system binary alone"
                                        .to_string(),
                                );
                                self.refresh_croc_tool_status();
                            }
                        }
                        Ok(_) => {
                            // Declined/cancelled or no-op: stay silent-ish.
                            self.refresh_croc_tool_status();
                        }
                        Err(e) => {
                            self.transfer_log.push(format!("croc update failed: {e}"));
                            self.show_toast(format!("croc update failed: {e}"), WARNING);
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.croc_update_apply_rx = Some(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.croc_update_phase = CrocUpdatePhase::Idle;
                }
            }
        }
    }

    /// Decide whether a periodic (or startup) check is due. Called every frame;
    /// cheap no-op most of the time.
    fn maybe_trigger_croc_update_check(&mut self, ctx: &egui::Context) {
        // Automatic update checks are Windows-only and skipped when pinned.
        if !cfg!(target_os = "windows") || backend::CROC_COMPATIBILITY_PINNED {
            return;
        }
        if self.croc_update_phase != CrocUpdatePhase::Idle {
            return;
        }
        if self.croc_update_check_rx.is_some()
            || self.croc_update_apply_rx.is_some()
            || self.croc_legacy_migration_rx.is_some()
        {
            return;
        }
        if self.transfer_state == TransferState::Running {
            return;
        }
        if !self
            .tool_statuses
            .iter()
            .any(|s| s.tool == Tool::Croc && s.available)
        {
            return;
        }
        // First run of the app process: check immediately on open (once).
        if !self.croc_update_startup_check_done {
            self.croc_update_startup_check_done = true;
            self.croc_update_last_check_at = Some(self.animation_time);
            self.start_croc_update_check_inner(ctx, Some(self.online_check));
            return;
        }
        // Afterwards: every 6 hours.
        if let Some(last) = self.croc_update_last_check_at {
            if self.animation_time - last >= Self::CROC_UPDATE_INTERVAL_SECS {
                self.croc_update_last_check_at = Some(self.animation_time);
                self.start_croc_update_check_inner(ctx, Some(self.online_check));
            }
        }
    }

    fn clear_verification_deadlines(&mut self) {
        self.ticket_verification_deadline = None;
        self.sas_reject_deadline = None;
    }

    fn push_transfer_log(&mut self, line: String) {
        self.transfer_log.push(line);
        if self.transfer_log.len() > 500 {
            self.transfer_log.drain(0..100);
        }
    }

    fn handle_croc_sas_prompt(
        &mut self,
        words: [String; 2],
        session: String,
        responder: std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<bool>>>>,
    ) {
        self.clear_verification_deadlines();
        self.croc_sas_prompt = Some(CrocSasPromptState {
            words,
            session,
            responder,
        });
    }

    fn finish_sendme_one_shot(&mut self, no_payload_error: &str, early_end_error: &str) {
        let done = self.transfer_done_bytes.unwrap_or(0);
        let total = self.transfer_total_bytes.unwrap_or(0);
        let has_payload = done > 0 || self.sendme_had_transfer;
        let complete = self.sendme_sender_payload_complete || (total > 0 && done >= total);
        if !has_payload {
            self.fail_transfer(no_payload_error.to_string());
        } else if complete {
            self.mark_sendme_one_shot_completed();
        } else {
            self.fail_transfer(early_end_error.to_string());
        }
    }

    fn transfer_elapsed_secs(&self) -> Option<f64> {
        let start = self.transfer_payload_start_time.or(self.transfer_start_time)?;
        let end = self.transfer_end_time.unwrap_or(self.animation_time);
        Some((end - start).max(0.0))
    }

    fn poll_transfer(&mut self) {
        // Take the receiver out to satisfy borrow checker
        if let Some(rx) = self.transfer_rx.take() {
            let mut processed = 0usize;
            let mut restart_sendme_serve = false;
            let mut transfer_rx_disconnected = false;
            let max_msgs_per_frame = if self.selected_tool == SelectedTool::Sendme
                || self.selected_tool == SelectedTool::EazySendme
            {
                600
            } else {
                800
            };
            loop {
                if processed >= max_msgs_per_frame {
                    break;
                }
                match rx.try_recv() {
                    Ok(msg) => {
                        processed += 1;
                        match msg {
                            TransferMsg::CrocSasPrompt {
                                words,
                                session,
                                responder,
                            } => {
                                self.handle_croc_sas_prompt(words, session, responder);
                            }
                            TransferMsg::CrocSasResumeToken(token) => {
                                if self.active_transfer_is_send()
                                    && self.selected_tool == SelectedTool::Croc
                                    && !self.croc_browser_send
                                {
                                    self.set_send_sas_resume_token(Some(&token));
                                }
                            }
                            TransferMsg::CrocPartialPrompt {
                                summary,
                                total_bytes,
                                saved_bytes,
                                ready_to_save,
                                created_at_epoch_secs,
                                responder,
                            } => {
                                self.croc_partial_prompt = Some(CrocPartialPromptState {
                                    summary,
                                    total_bytes,
                                    saved_bytes,
                                    ready_to_save,
                                    created_at_epoch_secs,
                                    responder,
                                });
                            }
                            TransferMsg::ReceivedText(text) => {
                                self.croc_received_text = Some(text);
                                self.croc_expect_text_payload = false;
                                self.croc_text_copied_until = None;
                            }
                            TransferMsg::SendmeRoute(route) => {
                                if self.sendme_route != route {
                                    self.sendme_route = route;
                                    self.transfer_log.push(format!(
                                        "Transfer mode: {}",
                                        route.map(SendmeRoute::label).unwrap_or("Reconnecting")
                                    ));
                                }
                            }
                            TransferMsg::SendmeReceiveVerified => {
                                self.clear_verification_deadlines();
                                self.transfer_phase = TransferPhase::Transferring;
                            }
                            TransferMsg::SendmeTicketStatus(status) => {
                                if self.ticket_verification_deadline.is_some()
                                    && self.ticket_verification_status != status
                                {
                                    let mut wait = self.connection_wait_duration();
                                    if status == SENDME_METADATA_STATUS
                                        && self.connection_delay_mode != ConnectionDelayMode::SevenSec
                                    {
                                        wait = wait.max(std::time::Duration::from_secs(
                                            VPN_CONNECTION_TIMEOUT_SECS,
                                        ));
                                    }
                                    self.ticket_verification_deadline =
                                        Some(Instant::now() + wait);
                                }
                                self.ticket_verification_status = status;
                            }
                            TransferMsg::CrocRoute(route) => {
                                if self.selected_tool == SelectedTool::Croc && route.is_none() {
                                    // Attempt ended (e.g. relay rotation): the
                                    // joined-room notice names the old relay.
                                    // Clear even if croc_route is already None.
                                    self.croc_custom_relay_notice = None;
                                }
                                if self.selected_tool == SelectedTool::Croc && self.croc_route != route {
                                    self.croc_route = route;
                                    if route == Some(backend::CrocRoute::Direct) {
                                        // Payload is going direct/local: the
                                        // relay-room notice no longer applies.
                                        self.croc_custom_relay_notice = None;
                                    }
                                    if let Some(route) = route {
                                        self.transfer_log.push(format!("Route: {}", route.label()));
                                    }
                                }
                            }
                            TransferMsg::CrocRelayJoined(endpoint, is_custom) => {
                                // The relay room is joined. With a custom relay the
                                // rendezvous now depends on the peer using the same
                                // custom relay (and password); with a public relay
                                // both sides derive it from the code, so the peer
                                // needs no setup — the notice just names the relay.
                                // Classification is attempt-local (backend flag):
                                // receive-link relays and mid-transfer Settings
                                // changes must not flip the wording.
                                if self.selected_tool == SelectedTool::Croc {
                                    let message = if is_custom {
                                        if self.active_transfer_is_send() {
                                            format!("Sending via custom relay {endpoint} — make sure the receiver selected the same custom relay (and password).")
                                        } else {
                                            format!("Waiting via custom relay {endpoint} — make sure the sender selected the same custom relay (and password).")
                                        }
                                    } else if self.active_transfer_is_send() {
                                        format!("Sending via public relay {endpoint}")
                                    } else {
                                        format!("Waiting via public relay {endpoint}")
                                    };
                                    if self.croc_custom_relay_notice.as_deref()
                                        != Some(message.as_str())
                                    {
                                        self.transfer_log.push(message.clone());
                                    }
                                    self.croc_custom_relay_notice = Some(message);
                                }
                            }
                            TransferMsg::PeerVpn(active) => {
                                self.peer_vpn_detected = active;
                                if active && self.connection_delay_mode != ConnectionDelayMode::SevenSec {
                                    if self.active_transfer_wait_secs < VPN_CONNECTION_TIMEOUT_SECS {
                                        self.active_transfer_wait_secs = VPN_CONNECTION_TIMEOUT_SECS;
                                    }
                                    if let Some(deadline) = &mut self.ticket_verification_deadline {
                                        *deadline = (*deadline).max(
                                            Instant::now()
                                                + std::time::Duration::from_secs(
                                                    VPN_CONNECTION_TIMEOUT_SECS,
                                                ),
                                        );
                                    }
                                }
                            }
                            TransferMsg::Output(line) => {
                                // Allocation-free matching (finding 4): was a to_lowercase() copy
                                // of every output line plus ~25 substring scans of the copy.
                                let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(&line, needle);
                                let starts_with = |prefix: &str| backend::starts_with_ascii_case_insensitive(&line, prefix);
                                if matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme) {
                                    if let Some(detail) = Self::croc_phase_detail(&line) {
                                        let peer_progress_detail = matches!(
                                            detail,
                                            "Sender found; verifying shared code…"
                                                | "Code verified; opening direct or relay channels…"
                                                | "Connected; reading file list…"
                                                | "Sender is preparing files…"
                                        );
                                        if self.ticket_verification_deadline.is_some()
                                            && peer_progress_detail
                                            && self.croc_status_detail != detail
                                        {
                                            self.ticket_verification_deadline =
                                                Some(Instant::now() + self.connection_wait_duration());
                                        }
                                        self.croc_status_detail = detail;
                                    }
                                }
                                // The direction line supplies the initial route for older engines.
                                if self.selected_tool == SelectedTool::Croc
                                    && self.croc_route.is_none()
                                {
                                    if let Some(route) = parse_croc_direction(&line) {
                                        self.croc_route = Some(route);
                                        if route == backend::CrocRoute::Direct {
                                            self.croc_custom_relay_notice = None;
                                        }
                                        self.transfer_log.push(format!(
                                            "Route: {}",
                                            route.label()
                                        ));
                                    }
                                }
                                if self.selected_tool == SelectedTool::Sendme
                                    && !self.active_transfer_is_send()
                                    && (contains(b"[2/4] downloading")
                                        || contains(b"[3/4] downloading")
                                        || contains(b"[4/4] writing files to disk")
                                        || contains(b"[4/4] writing..."))
                                {
                                    self.enter_transferring_phase(true, false);
                                }
                                if self.ticket_verification_deadline.is_some()
                                    && (contains(b"[local] blobs complete locally, exporting")
                                        || contains(b"[4/4] writing files to disk")
                                        || contains(b"[4/4] writing..."))
                                {
                                    self.clear_verification_deadlines();
                                }
                                let sendme_counter_activity =
                                    parse_sendme_r_counter(&line).is_some();
                                if self.transfer_state == TransferState::Running {
                                    self.update_transfer_metrics_from_log(&line);
                                }
                                let mut skip_log_line = false;
                                if (self.selected_tool == SelectedTool::Croc
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && !self.active_transfer_is_send()
                                {
                                    skip_log_line = self.update_croc_received_text_from_output(&line);
                                }
                                if self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running
                                {
                                    if (self.selected_tool == SelectedTool::Sendme
                                        || self.selected_tool == SelectedTool::EazySendme)
                                        && contains(b"sendme receive ")
                                    {
                                        if self.transfer_phase == TransferPhase::Preparing {
                                            self.transfer_phase = TransferPhase::WaitingForReceiver;
                                        }
                                    }
                                    if self.selected_tool == SelectedTool::Croc
                                        && self.transfer_phase == TransferPhase::WaitingForReceiver
                                        && parse_croc_direction(&line).is_some()
                                    {
                                        self.enter_transferring_phase(false, true);
                                    }
                                }
                                if !skip_log_line
                                    && !(self.selected_tool == SelectedTool::Croc
                                        && (parse_croc_bar_frame(&line).is_some()
                                            || (starts_with("hashing ")
                                                && line.contains('%')
                                                && line.contains('|')))
                                    )
                                    && !(matches!(
                                        self.selected_tool,
                                        SelectedTool::Sendme | SelectedTool::EazySendme
                                    ) && (is_sendme_sender_request_line(&line)
                                        || contains(b"downloading ...")
                                        || contains(b"uploading ...")
                                        || contains(b"writing... ")
                                        || (line.starts_with("n ") && line.contains(" r "))))
                                    && (self.selected_tool == SelectedTool::Sendme
                                        || self.selected_tool == SelectedTool::EazySendme
                                        || self.transfer_log.last() != Some(&line))
                                {
                                    // Clone (not move): the contains/starts_with
                                    // closures below still borrow `line`.
                                    self.push_transfer_log(line.clone());
                                }
                                if self.selected_tool == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme
                                {
                                    // Transition to Transferring only on actual connection acceptance or data flow
                                    if contains(b"disco_in{endpoint=")
                                        || contains(b"new direct addr for endpoint")
                                        || contains(b"new connection type")
                                        || contains(b"typ=direct")
                                        || contains(b"typ=mixed")
                                        || contains(b"connect{")
                                        || contains(b"add_endpoint_addr")
                                    {
                                        self.sendme_peer_connected = true;
                                        self.sendme_waiting_after_cycle = false;
                                        self.sendme_last_activity = Some(self.animation_time);
                                    } else if self.sendme_peer_connected
                                        && (contains(b" r ")
                                            || contains(b"sending")
                                            || contains(b"download")
                                            || contains(b"upload"))
                                    {
                                        self.sendme_last_activity = Some(self.animation_time);
                                        if self.active_transfer_is_send()
                                            && self.transfer_phase
                                                == TransferPhase::WaitingForReceiver
                                        {
                                            self.enter_transferring_phase(false, true);
                                        }
                                    }
                                    if self.active_transfer_is_send()
                                        && (sendme_counter_activity
                                            || ((contains(b"[3/4]")
                                                || contains(b"[4/4]"))
                                                && (contains(b"uploading")
                                                    || contains(b"downloading"))))
                                        && (!self.sendme_waiting_after_cycle
                                            || self.sendme_peer_connected)
                                    {
                                        self.sendme_waiting_after_cycle = false;
                                        self.sendme_last_activity = Some(self.animation_time);
                                        self.enter_transferring_phase(false, true);
                                    }
                                }
                            }
                            TransferMsg::CrocRate(speed) => {
                                if self.selected_tool == SelectedTool::Croc && self.transfer_state == TransferState::Running {
                                    self.croc_has_live_rate = true;
                                    if self.transfer_phase == TransferPhase::Transferring && speed.is_finite() && speed >= 0.0 {
                                        self.transfer_speed_bps = Some(speed);
                                        self.transfer_rate_updated_at = Some(Instant::now());
                                    }
                                }
                            }
                            TransferMsg::CrocProgress(progress) => {
                                if self.selected_tool == SelectedTool::Croc && self.transfer_state == TransferState::Running {
                                    self.croc_has_overall_progress = true;
                                    self.croc_verifying = false;
                                    self.croc_has_live_rate = true;
                                    self.enter_transferring_phase(true, false);
                                    self.preparing_progress = 1.0;
                                    self.transfer_done_bytes = Some(progress.done);
                                    self.transfer_total_bytes = Some(progress.total);
                                    self.transfer_speed_bps = (progress.speed_bps.is_finite() && progress.speed_bps > 0.0).then_some(progress.speed_bps);
                                    self.transfer_rate_updated_at = Some(Instant::now());
                                    self.croc_last_frame_at = Some(self.animation_time);
                                    self.croc_file_progress = Some((progress.files_done, progress.files_total));
                                    self.transfer_progress = if progress.total > 0 {
                                        progress.done as f32 / progress.total as f32
                                    } else if progress.files_total > 0 {
                                        progress.files_done as f32 / progress.files_total as f32
                                    } else { 0.0 };
                                }
                            }
                            TransferMsg::CrocVerifying => {
                                if self.selected_tool == SelectedTool::Croc && self.transfer_state == TransferState::Running {
                                    self.croc_verifying = true;
                                    self.transfer_speed_bps = None;
                                }
                            }
                            TransferMsg::SendmeSenderProgress {
                                done,
                                total,
                                speed_bps,
                            } => {
                                if self.transfer_state == TransferState::Running
                                    && self.active_transfer_is_send()
                                    && matches!(
                                        self.selected_tool,
                                        SelectedTool::Sendme | SelectedTool::EazySendme
                                    )
                                    && !(self.sendme_waiting_after_cycle
                                        && !self.sendme_peer_connected)
                                {
                                    let done = done.min(total);
                                    self.transfer_total_bytes = Some(total);
                                    self.transfer_done_bytes = Some(done);
                                    if total > 0 {
                                        self.transfer_progress =
                                            self.transfer_progress.max(done as f32 / total as f32);
                                    }
                                    // The baseline includes cached data. Use the native
                                    // wire rate rather than deriving speed from that jump.
                                    self.transfer_speed_bps =
                                        (speed_bps > 0.0).then_some(speed_bps);
                                    self.transfer_rate_updated_at = Some(Instant::now());
                                    self.last_done_speed_sample = Some((self.animation_time, done));
                                }
                            }
                            TransferMsg::SendmeReceiveProgress {
                                done,
                                total,
                                speed_bps,
                            } => {
                                if self.transfer_state == TransferState::Running
                                    && !self.active_transfer_is_send()
                                    && matches!(
                                        self.selected_tool,
                                        SelectedTool::Sendme | SelectedTool::EazySendme
                                    )
                                {
                                    self.enter_transferring_phase(true, false);
                                    if total > 0 {
                                        let done = done.min(total);
                                        self.transfer_total_bytes = Some(total);
                                        self.transfer_done_bytes = Some(
                                            self.transfer_done_bytes.unwrap_or(0).max(done).min(total),
                                        );
                                        self.transfer_progress = self
                                            .transfer_progress
                                            .max((done as f32 / total as f32).clamp(0.0, 1.0));
                                    }
                                    self.push_speed_sample(speed_bps);
                                }
                            }
                            TransferMsg::PreparationProgress(progress) => {
                                if self.transfer_state == TransferState::Running
                                    && self.transfer_phase == TransferPhase::Preparing
                                    && self.active_transfer_is_send()
                                    && matches!(
                                        self.selected_tool,
                                        SelectedTool::Croc | SelectedTool::Sendme | SelectedTool::EazySendme
                                    )
                                {
                                    self.preparation_progress = Some(progress);
                                    self.preparation_updated_at = Some(Instant::now());
                                    self.preparing_progress = (progress.done as f64 / progress.total.max(1) as f64).clamp(0.0, 1.0) as f32;
                                    if self.selected_tool == SelectedTool::Croc { self.transfer_total_bytes = Some(progress.total); }
                                }
                            }
                            TransferMsg::Progress(p) => {
                                if self.selected_tool == SelectedTool::Croc && self.croc_has_overall_progress { continue; }
                                if self.ticket_verification_deadline.is_some() && p > 0.0 {
                                    self.clear_verification_deadlines();
                                }
                                let sendme_broadcast_sender = (self.selected_tool
                                    == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running
                                    && !self.effective_send_one_shot();
                                if sendme_broadcast_sender
                                    && self.sendme_waiting_after_cycle
                                    && !self.sendme_peer_connected
                                {
                                    continue;
                                }
                                self.transfer_progress = self.transfer_progress.max(p);
                                if self.transfer_phase == TransferPhase::Transferring {
                                    if let Some(total) = self.transfer_total_bytes {
                                        if total > 0 {
                                            let derived_done =
                                                ((p.clamp(0.0, 1.0) as f64) * total as f64) as u64;
                                            let next_done = self
                                                .transfer_done_bytes
                                                .unwrap_or(0)
                                                .max(derived_done);
                                            self.transfer_done_bytes = Some(next_done.min(total));
                                            self.update_derived_speed_from_done_bytes();
                                        }
                                    }
                                }
                            }
                            TransferMsg::CrocRelayStatus { message, replacement, suggest_sendme } => {
                                self.handle_croc_relay_status(message, replacement, suggest_sendme);
                            }
                            TransferMsg::Code(code) => {
                                let should_replace = if is_masked_croc_code(&code) {
                                    self.transfer_code.is_none()
                                } else {
                                    true
                                };
                                if should_replace {
                                    // Serve mode ticket detected — start sharing it via Croc
                                    if self.selected_tool == SelectedTool::EazySendme
                                        && self.active_transfer_is_send()
                                    {
                                        if self.eazysendme_ticket.is_none() {
                                            self.transfer_phase = TransferPhase::EazySharingTicket;
                                            self.eazysendme_ticket = Some(code.clone());
                                            self.transfer_log.push(format!(
                                                "Ticket generated: {}. Sharing via Croc...",
                                                code
                                            ));

                                            // Start croc_send
                                            if let Some(binary) = self.get_tool_binary(&Tool::Croc)
                                            {
                                                self.refresh_vpn_status();
                                                let confirm_sas = std::mem::take(&mut self.eazysendme_confirm_sas);
                                                let opts = CrocSendOptions {
                                                    paths: Vec::new(),
                                                    custom_code: Some(if self.eazysendme_random_code {
                                                        new_easy_sendme_code(&backend::random_croc_code())
                                                    } else {
                                                        new_easy_sendme_code(&self.eazysendme_custom_code)
                                                    }),
                                                    text_mode: true,
                                                    text_value: Some(code.clone()),
                                                    route_preference: CrocRoutePreference::Auto,
                                                    confirm_sas,
                                                    sas_resume_token: None,
                                                    local_vpn: self.vpn_detected,
                                                    allow_peer_vpn_wait: self.connection_delay_mode
                                                        != ConnectionDelayMode::SevenSec,
                                                    disable_clipboard: !self.croc_copy_to_clipboard,
                                                    relay_password: None,
                                                    easy_sendme: true,
                                                    relay: self.easy_sendme_croc_relay(),
                                                    reconnect_timeout: Some(self.connection_wait_duration()),
                                                    ..Default::default()
                                                };
                                                let (croc_rx, croc_handle) = backend::croc_send(opts, &binary);
                                                self.eazysendme_croc_handle = Some(croc_handle);
                                                self.eazysendme_croc_rx = Some(croc_rx);
                                            } else {
                                                self.fail_transfer("Croc not found".to_string());
                                            }
                                        }
                                    } else if self.selected_tool == SelectedTool::EazySendme
                                        && !self.active_transfer_is_send()
                                    {
                                        // Keep Eazy receive code field owned by Croc flow.
                                    } else {
                                        // Normal Sendme or Croc: show the code/ticket we got
                                        if self.selected_tool == SelectedTool::Croc
                                            && self.active_transfer_is_send()
                                            && !self.croc_browser_send
                                            && self.croc_copy_to_clipboard
                                            && self.active_custom_croc_relay_and_password()
                                                .is_ok_and(|cfg| cfg.is_some_and(|(_, pass)| pass.is_some()))
                                        {
                                            // Croc's own clipboard helper was suppressed so --pass/CROC_PASS
                                            // cannot leak; copy only the share code here.
                                            self.pending_croc_clipboard_code = Some(code.clone());
                                        }
                                        self.transfer_code = Some(code);
                                    }
                                }

                                if matches!(
                                    self.selected_tool,
                                    SelectedTool::Sendme | SelectedTool::Croc
                                ) && self.active_transfer_is_send()
                                    && self.transfer_phase == TransferPhase::Preparing
                                {
                                    self.transfer_phase = TransferPhase::WaitingForReceiver;
                                    self.sendme_waiting_after_cycle = false;
                                    self.sendme_active_transfers = 0;
                                }
                            }
                            TransferMsg::WaitingForReceiver => {
                                let sendme_sender = (self.selected_tool == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running;
                                if sendme_sender {
                                    if !self.effective_send_one_shot()
                                        && (self.sendme_had_transfer
                                            || self.sendme_waiting_after_cycle)
                                    {
                                        // Keep repeat-cycle waiting state sticky so late events
                                        // from the previous cycle cannot repopulate stale progress.
                                        self.mark_sendme_sender_waiting();
                                    } else {
                                        self.transfer_phase = TransferPhase::WaitingForReceiver;
                                        self.sendme_waiting_after_cycle = false;
                                        self.sendme_active_transfers = 0;
                                    }
                                }
                            }
                            TransferMsg::SenderTransferActivity => {
                                if (self.selected_tool == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running
                                {
                                    if self.sendme_waiting_after_cycle
                                        && !self.sendme_peer_connected
                                    {
                                        continue;
                                    }
                                    self.sendme_peer_connected = true;
                                    self.sendme_had_transfer = true;
                                    if self.sendme_active_transfers == 0 {
                                        self.sendme_active_transfers = 1;
                                    }
                                    self.sendme_waiting_after_cycle = false;
                                    self.sendme_last_activity = Some(self.animation_time);
                                    self.enter_transferring_phase(false, false);
                                }
                            }
                            TransferMsg::ActiveTransfers(count) => {
                                let sendme_broadcast_sender = (self.selected_tool
                                    == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running
                                    && !self.effective_send_one_shot();
                                if sendme_broadcast_sender {
                                    self.sendme_active_transfers = count;
                                    if count > 0 {
                                        self.sendme_peer_connected = true;
                                        self.sendme_had_transfer = true;
                                        self.sendme_waiting_after_cycle = false;
                                        self.sendme_last_activity = Some(self.animation_time);
                                        if self.transfer_phase == TransferPhase::WaitingForReceiver
                                        {
                                            self.enter_transferring_phase(false, false);
                                        }
                                    } else {
                                        self.sendme_peer_connected = false;
                                    }
                                }
                            }
                            TransferMsg::ReceiveOutput { path, wrapped } => {
                                self.update_native_receive_entry(Some((path, wrapped)));
                            }
                            TransferMsg::Completed => {
                                self.clear_verification_deadlines();
                                self.transfer_end_time = Some(self.animation_time);
                                if self.selected_tool == SelectedTool::Croc
                                    && self.active_transfer_is_send()
                                    && self.transfer_code.is_none()
                                {
                                    self.fail_transfer(
                                        "Croc send ended before starting. Check options and retry."
                                            .to_string(),
                                    );
                                } else {
                                    if self.selected_tool == SelectedTool::EazySendme
                                        && !self.active_transfer_is_send()
                                        && self.eazysendme_ticket.is_none()
                                        && self.transfer_rx.is_none()
                                    {
                                        // Receiver side: Croc finished receiving the ticket
                                        if self.croc_received_text.is_none()
                                            && !matches!(self.easy_receive_attempt, EasyReceiveAttempt::RefreshingTicket(_))
                                        {
                                            // Fallback: If Croc finished but we already had this ticket in cache (unlikely but possible during retries), reuse it.
                                            let code_key = self.easy_receive_code().to_owned();
                                            if let Some(entry) = self.eazysendme_code_ticket_map.get(&code_key) {
                                                self.croc_received_text = Some(entry.ticket.clone());
                                            }
                                        }

                                        if let Some(ticket) = self.croc_received_text.clone() {
                                            let normalized_ticket =
                                                normalize_sendme_ticket(&ticket).unwrap_or(ticket);
                                            if let EasyReceiveAttempt::RefreshingTicket(expected) = &self.easy_receive_attempt {
                                                if native_ticket_to_hex_hash(&normalized_ticket).as_ref() != Some(expected) {
                                                    self.require_fresh_easy_ticket(
                                                        expected.clone(),
                                                        "This code didn’t provide a ticket for the saved files. Ask the sender to share the original files again, then enter their current EasySendMe code.",
                                                    );
                                                    return;
                                                }
                                            }
                                            self.transfer_log.push(
                                                "Ticket received via Croc. Starting Sendme..."
                                                    .to_string(),
                                            );
                                            // Record code→ticket mapping so local-blob retry
                                            // works even after reset_transfer clears the ticket.
                                            let code_key = self.easy_receive_code().to_owned();
                                            if !code_key.is_empty() {
                                                let now = std::time::SystemTime::now()
                                                    .duration_since(std::time::UNIX_EPOCH)
                                                    .unwrap_or_default()
                                                    .as_secs();

                                                 self.eazysendme_code_ticket_map
                                                     .insert(code_key, EazyCacheEntry {
                                                         ticket: normalized_ticket.clone(),
                                                         timestamp: now,
                                                     });
                                                self.mark_settings_dirty();
                                            }
                                            let attempt = if matches!(self.easy_receive_attempt, EasyReceiveAttempt::RefreshingTicket(_)) {
                                                EasyReceiveAttempt::SavedTicket
                                            } else {
                                                EasyReceiveAttempt::New
                                            };
                                            self.start_easy_sendme_download(normalized_ticket, attempt);
                                            return; // Exit poll_transfer, will resume next frame with new_rx
                                        } else {
                                            self.fail_transfer(
                                                "Croc finished but no ticket found".to_string(),
                                            );
                                        }
                                    } else {
                                        let completed_is_send = self.active_transfer_is_send();
                                        self.finish_completed_transfer_state(
                                            true,
                                            false,
                                            completed_is_send,
                                        );
                                    }
                                }
                            }
                            TransferMsg::ReceiverDisconnected => {
                                if matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme)
                                    && self.effective_send_one_shot()
                                    && self.active_transfer_is_send()
                                    && self.transfer_state == TransferState::Running
                                {
                                    self.mark_sendme_sender_waiting();
                                    if self.selected_tool == SelectedTool::EazySendme {
                                        self.transfer_phase = TransferPhase::EazyWaitingForPeer;
                                    }
                                    self.sendme_waiting_after_cycle = false;
                                    self.sendme_route = None;
                                    self.eazy_next_retry_time = None;
                                    self.transfer_log.push("Receiver disconnected. Waiting for it to reconnect.".to_string());
                                }
                            }
                            TransferMsg::PeerDisconnected => {
                                if self.transfer_state == TransferState::Completed {
                                    continue;
                                }
                                self.transfer_log.push("Peer disconnected".to_string());
                                if (self.selected_tool == SelectedTool::Sendme
                                    || self.selected_tool == SelectedTool::EazySendme)
                                    && self.effective_send_one_shot()
                                {
                                    self.finish_sendme_one_shot(
                                        "Peer disconnected before transfer started",
                                        "Transfer was not completed (peer disconnected early)",
                                    );
                                } else {
                                    // Keep running, maybe show a toast
                                    self.show_toast(
                                        "Peer finished downloading".to_string(),
                                        SUCCESS,
                                    );
                                    if self.selected_tool == SelectedTool::EazySendme {
                                        // If our shared ticket was received via Croc, nothing more to do for Croc
                                        if self.transfer_phase == TransferPhase::EazySharingTicket {
                                            self.transfer_phase = TransferPhase::EazyWaitingForPeer;
                                            self.transfer_log.push("Ticket shared via Croc. Waiting for Sendme transfer...".to_string());
                                            // Croc process ends here, but we stay in Running (or EazyWaitingForPeer)
                                            // because Sendme is still serving.
                                        }
                                    }
                                    if self.selected_tool == SelectedTool::Sendme
                                        && self.active_transfer_is_send()
                                        && !self.sendme_one_shot
                                    {
                                        self.update_send_history(true, None);
                                        self.invalidate_history_cache();
                                        self.mark_sendme_sender_waiting();
                                    } else {
                                        let next_phase = if self.selected_tool == SelectedTool::EazySendme
                                            && self.active_transfer_is_send()
                                        {
                                            TransferPhase::EazyWaitingForPeer
                                        } else {
                                            TransferPhase::Preparing
                                        };
                                        self.reset_cycle_progress_fields(next_phase);
                                    }
                                }
                            }
                            TransferMsg::SendmeSenderUnavailable(e) => {
                                if self.transfer_state != TransferState::Completed {
                                    let expected_hash = self.eazysendme_ticket.as_deref().and_then(native_ticket_to_hex_hash);
                                    if let (EasyReceiveAttempt::SavedTicket, Some(hash)) =
                                        (&self.easy_receive_attempt, expected_hash)
                                    {
                                        self.transfer_log.push(e);
                                        self.require_fresh_easy_ticket(
                                            hash,
                                            TICKET_VERIFICATION_GUIDANCE,
                                        );
                                    } else {
                                        self.fail_transfer(e);
                                    }
                                }
                            }
                            TransferMsg::Error(ref e)
                                if e == "blobs-incomplete"
                                    && self.selected_tool == SelectedTool::EazySendme
                                    && !self.active_transfer_is_send()
                                    && self.eazysendme_ticket.is_some()
                                    && self.transfer_state == TransferState::Running =>
                            {
                                let ticket = self.eazysendme_ticket.take().expect("saved ticket");
                                self.transfer_log.push("Trying the saved Sendme ticket to continue this download.".to_string());
                                self.start_easy_sendme_download(ticket, EasyReceiveAttempt::SavedTicket);
                                return;
                            }
                            TransferMsg::SendmeRecommendCroc(e) => {
                                self.clear_verification_deadlines();
                                if self.transfer_state != TransferState::Completed {
                                    self.sendme_suggest_croc = true;
                                    self.fail_transfer(e);
                                }
                            }
                            TransferMsg::Error(e) => {
                                if self.transfer_state == TransferState::Completed {
                                    // Ignore late process-shutdown errors after completion.
                                } else if e == "Transfer cancelled" {
                                    // Keep explicit completion from caller paths; otherwise stay idle-ish failed.
                                    self.fail_transfer("Transfer cancelled".to_string());
                                } else if e == "Send session ended before transfer completed"
                                    && (self.selected_tool == SelectedTool::Sendme
                                        || self.selected_tool == SelectedTool::EazySendme)
                                    && self.effective_send_one_shot()
                                    && (self.sendme_had_transfer
                                        || self.transfer_done_bytes.unwrap_or(0) > 0)
                                {
                                    self.finish_sendme_one_shot(
                                        "Send session ended before payload started",
                                        "Transfer was not completed (session ended early)",
                                    );
                                } else if e == "Send session ended before transfer completed"
                                    && (self.selected_tool == SelectedTool::Sendme
                                        || self.selected_tool == SelectedTool::EazySendme)
                                    && !self.effective_send_one_shot()
                                {
                                    // Serve mode: this session can expire while idle; immediately
                                    // start a fresh sendme process instead of failing the UI.
                                    restart_sendme_serve = true;
                                    break;
                                } else if e == "Sendme transfer failed on sender side"
                                    && (self.selected_tool == SelectedTool::Sendme
                                        || self.selected_tool == SelectedTool::EazySendme)
                                    && !self.effective_send_one_shot()
                                {
                                    // Serve mode: non-fatal per-cycle sender failure, restart cleanly.
                                    restart_sendme_serve = true;
                                    break;
                                } else {
                                    self.fail_transfer(e);
                                }
                            }
                            TransferMsg::Started => {
                                self.preparation_progress = None;
                                self.preparation_updated_at = None;
                                self.transfer_rate_updated_at = None;
                                self.croc_has_live_rate = false;
                                self.croc_has_overall_progress = false;
                                self.croc_verifying = false;
                                if self.selected_tool == SelectedTool::Croc
                                    && self.active_transfer_is_send()
                                {
                                    self.transfer_code = None;
                                }
                                self.transfer_state = TransferState::Running;
                                self.transfer_start_time = Some(self.animation_time);
                                self.transfer_phase = if self.selected_tool == SelectedTool::Sendme
                                    && !self.active_transfer_is_send()
                                {
                                    // Native receive can start emitting useful transfer/export
                                    // signals immediately; keep it out of "Preparing" stalls.
                                    TransferPhase::Transferring
                                } else {
                                    TransferPhase::Preparing
                                };
                                self.preparing_progress = if self.transfer_phase == TransferPhase::Transferring {
                                    1.0
                                } else {
                                    0.0
                                };
                                self.transfer_payload_start_time = if self.transfer_phase == TransferPhase::Transferring {
                                    Some(self.animation_time)
                                } else {
                                    None
                                };
                                self.transfer_end_time = None;
                                self.croc_route = None;
                                self.croc_custom_relay_notice = None;
                                self.sendme_route = None;
                                self.croc_status_detail = "";
                                self.transfer_speed_bps = None;
                                self.transfer_speed_samples.clear();
                                self.transfer_done_bytes = None;
                                self.sendme_had_transfer = false;
                                self.sendme_waiting_after_cycle = false;
                                self.sendme_active_transfers = 0;
                            }
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        transfer_rx_disconnected = true;
                        break;
                    }
                }
            }
            if restart_sendme_serve {
                self.start_send(true);
                if self.transfer_rx.is_none() && self.transfer_state == TransferState::Running {
                    self.fail_transfer(
                        "Send session ended and could not restart automatically. Please retry."
                            .to_string(),
                    );
                }
            } else if transfer_rx_disconnected {
                if self.transfer_state == TransferState::Running {
                    self.fail_transfer(
                        "Transfer process ended unexpectedly. Please retry.".to_string(),
                    );
                }
            } else {
                // Put it back
                self.transfer_rx = Some(rx);
            }
        }

        // Poll eazysendme_croc_rx if present to get the code
        if let Some(rx) = self.eazysendme_croc_rx.take() {
            let mut processed = 0;
            let mut completed = false;
            let mut disconnected = false;
            let mut failed = false;
            loop {
                if processed > 100 {
                    break;
                }
                match rx.try_recv() {
                    Ok(msg) => {
                        processed += 1;
                        match msg {
                            TransferMsg::CrocSasPrompt {
                                words,
                                session,
                                responder,
                            } => {
                                self.handle_croc_sas_prompt(words, session, responder);
                            }
                            TransferMsg::CrocSasResumeToken(_) => {}
                            TransferMsg::Output(line) => {
                                let skip = self.update_croc_received_text_from_output(&line);
                                if !skip {
                                    self.push_transfer_log(format!("[Croc] {}", line));
                                }
                            }
                            TransferMsg::CrocRelayStatus { message, replacement, suggest_sendme } => {
                                self.handle_croc_relay_status(message, replacement, suggest_sendme);
                            }
                            TransferMsg::Code(code) => {
                                // This is the short code we want to show!
                                if self.selected_tool == SelectedTool::EazySendme
                                    && !self.eazysendme_random_code
                                    && Self::record_recent_custom_code(
                                        &mut self.eazysendme_recent_codes,
                                        &code,
                                    )
                                {
                                    self.mark_settings_dirty();
                                }
                                self.transfer_code = Some(code);
                                if self.selected_tool == SelectedTool::EazySendme
                                    && self.active_transfer_is_send()
                                    && self.transfer_phase == TransferPhase::EazySharingTicket
                                {
                                    self.transfer_phase = TransferPhase::EazyWaitingForPeer;
                                    self.transfer_log.push(
                                        "Croc code generated. Share this code with receiver."
                                            .to_string(),
                                    );
                                }
                            }
                            TransferMsg::Error(e) => {
                                if e.starts_with("Croc public relay")
                                    || Self::is_sas_error_message(&e)
                                    || (self.transfer_state == TransferState::Running
                                        && !self.sendme_peer_connected
                                        && !self.sendme_had_transfer)
                                {
                                    self.fail_transfer(e);
                                    failed = true;
                                    break;
                                } else {
                                    self.show_toast(format!("Croc error: {}", e), ERROR);
                                }
                            }
                            TransferMsg::Completed => {
                                completed = true;
                                self.transfer_log
                                    .push("Croc finished sharing ticket.".to_string());
                                if self.selected_tool == SelectedTool::EazySendme
                                    && self.active_transfer_is_send()
                                    && self.transfer_phase == TransferPhase::EazySharingTicket
                                {
                                    self.transfer_phase = TransferPhase::EazyWaitingForPeer;
                                    self.transfer_log.push(
                                        "Waiting for receiver to connect via Sendme...".to_string(),
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected
                && !completed
                && !failed
                && self.transfer_state == TransferState::Running
                && matches!(
                    self.transfer_phase,
                    TransferPhase::EazySharingTicket | TransferPhase::EazyWaitingForPeer
                )
                && !self.sendme_peer_connected
                && !self.sendme_had_transfer
            {
                self.fail_transfer("Croc ticket handoff closed unexpectedly.".to_string());
            } else if !disconnected && !completed && !failed {
                self.eazysendme_croc_rx = Some(rx);
            }
        }
    }

    fn poll_size_updates(&mut self) {
        let Some(rx) = self.size_update_rx.as_ref() else {
            return;
        };
        for _ in 0..32 {
            match rx.try_recv() {
                Ok((path, size)) => {
                    if let Some(item) = self.send_items.iter_mut().find(|i| i.path == path) {
                        item.size = Some(size);
                    }
                }
                Err(_) => break,
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        if self.transfer_state == TransferState::Running {
            self.drag_hover = false;
            return;
        }
        self.drag_hover = false;
        ctx.input(|i| {
            if !i.raw.hovered_files.is_empty() {
                self.drag_hover = true;
            }
        });

        let (mut dropped, fallback_payloads): (Vec<PathBuf>, Vec<String>) = ctx.input(|i| {
            let mut direct_paths = Vec::new();
            let mut payloads = Vec::new();

            for file in &i.raw.dropped_files {
                if let Some(path) = file.path.clone() {
                    direct_paths.push(path);
                } else if !file.name.trim().is_empty() {
                    payloads.push(file.name.clone());
                }
            }

            for event in &i.events {
                let text = match event {
                    egui::Event::Paste(s) | egui::Event::Text(s) => s,
                    _ => continue,
                };
                if looks_like_file_drop_payload(text) {
                    payloads.push(text.clone());
                }
            }

            (direct_paths, payloads)
        });

        if dropped.is_empty() {
            for payload in fallback_payloads {
                dropped.extend(parse_file_drop_payload(&payload));
            }
        }

        if !dropped.is_empty() {
            dropped.sort();
            dropped.dedup();
            if self.view != AppView::Send {
                self.view = AppView::Send;
            }
            self.add_paths(dropped);
            let count = self.send_items.len();
            self.show_toast(
                format!("{} item{} ready", count, if count == 1 { "" } else { "s" }),
                SUCCESS,
            );
        }
    }

    fn show_toast(&mut self, msg: String, color: Color32) {
        self.toast_msg = Some((msg, -1.0, color));
    }

    fn start_send(&mut self, is_auto: bool) {
        self.start_send_inner(is_auto, false);
    }

    fn check_not_updating_and_online(
        &mut self,
        online_verified: bool,
        allow_lan_croc: bool,
        tool: SelectedTool,
        is_auto: bool,
    ) -> bool {
        if !online_verified && !allow_lan_croc && !(self.online_check)() {
            if is_auto && tool == SelectedTool::EazySendme {
                self.eazy_next_retry_time = Some(self.animation_time + 5.0);
            } else if !is_auto {
                self.show_toast(OFFLINE_TRANSFER_TOAST.to_owned(), WARNING);
            }
            return false;
        }
        true
    }

    fn ensure_croc_not_updating(&mut self, needs_croc_guard: bool, is_auto: bool) -> bool {
        // Never overlap a croc self-update: the binary file may be replaced
        // mid-transfer (fatal on Windows file locks, version skew elsewhere).
        // Sendme legs never touch the croc binary, so they are exempt.
        // Updates take seconds; manual attempts get a toast, Eazy auto-retries
        // re-arm briefly instead of being swallowed.
        if needs_croc_guard && self.croc_update_phase != CrocUpdatePhase::Idle {
            if is_auto && self.selected_tool == SelectedTool::EazySendme {
                self.eazy_next_retry_time = Some(self.animation_time + 5.0);
            } else if !is_auto {
                self.show_toast(
                    "croc is updating itself, try again in a moment".to_string(),
                    WARNING,
                );
            }
            return false;
        }
        true
    }

    fn init_transfer_session(
        &mut self,
        is_send: bool,
        is_auto: bool,
        sas_setting: bool,
        peer_vpn: bool,
    ) -> (std::time::Duration, bool, bool) {
        let verify_sas = if is_auto {
            self.eazysendme_retry_confirm_sas
        } else {
            self.eazysendme_retry_confirm_sas =
                sas_setting && self.selected_tool == SelectedTool::EazySendme;
            sas_setting
        };
        let prev_auto_extended = is_auto && self.active_transfer_extended_timeout;
        self.reset_transfer();
        self.transfer_is_send = Some(is_send);
        self.active_transfer_extended_timeout = prev_auto_extended;
        if peer_vpn {
            self.peer_vpn_detected = true;
        }
        let wait_duration = self.begin_transfer_wait_budget(is_send, !is_auto, peer_vpn);
        self.local_vpn_flag
            .store(self.vpn_detected, std::sync::atomic::Ordering::Relaxed);
        let allow_peer_vpn_wait = self.connection_delay_mode != ConnectionDelayMode::SevenSec;
        (wait_duration, verify_sas, allow_peer_vpn_wait)
    }

    fn attach_transfer_stream(
        &mut self,
        rx: mpsc::Receiver<TransferMsg>,
        handle: backend::ProcessHandle,
    ) {
        self.transfer_rx = Some(rx);
        self.transfer_handle = Some(handle);
    }

    fn start_send_inner(&mut self, is_auto: bool, online_verified: bool) {
        if self.app_updater.installing {
            self.show_toast("DataBeam is updating. Transfers will be available after restart.".into(), WARNING);
            return;
        }
        self.refresh_vpn_status();
        let allow_lan_croc = self.allows_offline_lan_croc(self.selected_tool, self.croc_browser_send);
        if !self.check_not_updating_and_online(online_verified, allow_lan_croc, self.selected_tool, is_auto)
            || !self.ensure_croc_not_updating(
                matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme),
                is_auto,
            )
        {
            return;
        }
        if !is_auto {
            self.eazy_retry_count = 0;
            self.eazy_next_retry_time = None;
        }
        let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        if croc_text_mode && !self.send_items.is_empty() {
            self.show_toast(
                "Croc text mode cannot send files/folders at the same time".to_string(),
                WARNING,
            );
            return;
        }
        if !croc_text_mode && self.send_items.is_empty() {
            self.show_toast("Add files first".to_string(), WARNING);
            return;
        }

        let binary = match self.selected_tool {
            SelectedTool::Croc => match self.get_tool_binary(&Tool::Croc) {
                Some(b) => b,
                None => {
                    self.show_toast("Croc not found".to_string(), ERROR);
                    return;
                }
            },
            SelectedTool::Sendme | SelectedTool::EazySendme => {
                self.get_tool_binary(&Tool::Sendme).unwrap_or_default()
            }
        };

        let mut croc_custom_code_validated = None;
        let mut croc_text_validated = None;
        let mut croc_relay_config = None;
        match self.selected_tool {
            SelectedTool::Croc => {
                if !self.croc_browser_send {
                    match self.active_custom_croc_relay_and_password() {
                        Ok(cfg) => croc_relay_config = cfg,
                        Err(error) => {
                            self.show_toast(error, WARNING);
                            return;
                        }
                    }
                }
                let wants_custom = self.croc_use_custom_code && !self.croc_browser_send;
                let custom_code = if wants_custom {
                    let trimmed = self.croc_custom_code.trim();
                    if trimmed.is_empty() {
                        self.show_toast(
                            "Custom code phrase is not entered".to_string(),
                            WARNING,
                        );
                        return;
                    }
                    Some(trimmed.to_string())
                } else {
                    None
                };
                if let Some(code) = &custom_code {
                    if code.to_ascii_lowercase().ends_with("esm") {
                        self.show_toast("Choose a Croc code that ends with something other than esm.".into(), WARNING);
                        return;
                    }
                    if code.chars().count() <= 6 {
                        self.show_toast(
                            "Croc code should be more than 6 characters".to_string(),
                            WARNING,
                        );
                        self.croc_use_custom_code = true;
                        return;
                    }
                }
                if self.croc_text_mode {
                    let t = self.croc_text_value.trim();
                    if t.is_empty() {
                        self.show_toast("Enter text to send in text mode".to_string(), WARNING);
                        return;
                    }
                    croc_text_validated = Some(t.to_string());
                }
                croc_custom_code_validated = custom_code;
            }
            SelectedTool::EazySendme => {
                if !self.eazysendme_random_code && self.eazysendme_custom_code.trim().is_empty() {
                    self.show_toast("Custom code phrase is not entered".to_string(), WARNING);
                    return;
                }
                if !self.eazysendme_random_code
                    && easy_sendme_code(&new_easy_sendme_code(&self.eazysendme_custom_code)).is_none()
                {
                    self.show_toast("Enter an EasySendMe code with at least 7 characters and no spaces or URLs.".to_string(), WARNING);
                    return;
                }
                if self.get_tool_binary(&Tool::Croc).is_none() {
                    self.show_toast("Croc not found".to_string(), ERROR);
                    return;
                }
            }
            SelectedTool::Sendme => {}
        }

        let (wait_duration, verify_sas, allow_peer_vpn_wait) =
            self.init_transfer_session(true, is_auto, self.croc_verify_sas_send, false);
        let croc_confirm_sas = !self.croc_browser_send && verify_sas;
        let known_total = self.known_total_size().filter(|_| !self.skip_duplicate_files);

        match self.selected_tool {
            SelectedTool::Croc => {
                if let Some(code) = &croc_custom_code_validated {
                    if Self::record_recent_custom_code(&mut self.croc_recent_codes, code) {
                        self.mark_settings_dirty();
                    }
                }
                let (relay, relay_password) = if self.croc_browser_send {
                    (None, None)
                } else {
                    match croc_relay_config {
                        Some((ep, pass)) => (Some(ep), pass),
                        None => (None, None),
                    }
                };
                let opts = CrocSendOptions {
                    paths: self.send_paths(),
                    custom_code: croc_custom_code_validated,
                    text_mode: self.croc_text_mode,
                    route_preference: if self.croc_browser_send {
                        CrocRoutePreference::Auto
                    } else {
                        self.croc_route_preference
                    },
                    text_value: croc_text_validated,
                    confirm_sas: croc_confirm_sas,
                    sas_resume_token: croc_confirm_sas
                        .then(|| self.active_send_sas_resume_token.as_deref().and_then(backend::normalize_sas_resume_token))
                        .flatten(),
                    local_vpn: self.vpn_detected,
                    allow_peer_vpn_wait,
                    disable_clipboard: !self.croc_copy_to_clipboard,
                    relay_password,
                    easy_sendme: false,
                    skip_duplicates: self.skip_duplicate_files,
                    relay,
                    browser_send: self.croc_browser_send,
                    reconnect_timeout: Some(wait_duration),
                    network_watch: Some(self.croc_network_watch(true)),
                };
                self.record_send_draft(opts.text_value.clone(), opts.custom_code.clone());
                self.begin_send_history(
                    opts.text_value.clone(),
                    opts.custom_code.clone(),
                    known_total.unwrap_or(0),
                    is_auto,
                );
                let (rx, handle) = backend::croc_send(opts, &binary);
                self.attach_transfer_stream(rx, handle);
            }
            SelectedTool::Sendme => {
                let opts = SendmeSendOptions {
                    paths: self.send_paths(),
                    one_shot: self.sendme_one_shot,
                    blob_dir: self.effective_sendme_send_blob_dir(),
                    local_vpn: self.vpn_detected,
                    local_vpn_flag: Some(std::sync::Arc::clone(&self.local_vpn_flag)),
                };
                self.record_send_draft(None, None);
                self.begin_send_history(None, None, known_total.unwrap_or(0), is_auto);
                let (rx, handle) = backend::spawn_sendme_sender(
                    opts,
                    self.skip_duplicate_files,
                    backend::NativeRelayModeOption::Default,
                );
                self.attach_transfer_stream(rx, handle);
            }
            SelectedTool::EazySendme => {
                // Always one-shot without overwriting the user's Sendme Broadcast preference.
                self.eazysendme_confirm_sas = verify_sas;
                self.transfer_phase = TransferPhase::Preparing;

                let opts = SendmeSendOptions {
                    paths: self.send_paths(),
                    one_shot: true,
                    blob_dir: self.effective_sendme_send_blob_dir(),
                    local_vpn: self.vpn_detected,
                    local_vpn_flag: Some(std::sync::Arc::clone(&self.local_vpn_flag)),
                };
                let code = (!self.eazysendme_random_code).then(|| self.eazysendme_custom_code.trim().to_owned());
                if !self.eazysendme_random_code {
                    let full_code = new_easy_sendme_code(&self.eazysendme_custom_code);
                    if Self::record_recent_custom_code(&mut self.eazysendme_recent_codes, &full_code) {
                        self.mark_settings_dirty();
                    }
                }
                self.record_send_draft(None, code.clone());
                self.begin_send_history(None, code, known_total.unwrap_or(0), is_auto);
                let (rx, handle) = backend::spawn_sendme_sender(
                    opts,
                    self.skip_duplicate_files,
                    backend::NativeRelayModeOption::Default,
                );
                self.attach_transfer_stream(rx, handle);
            }
        }

        self.transfer_state = TransferState::Running;
        self.transfer_start_time = Some(self.animation_time);
        self.transfer_total_bytes = known_total;
    }

    fn start_receive(&mut self, is_auto: bool) {
        self.start_receive_inner(is_auto, None, false);
    }

    fn start_receive_inner(&mut self, is_auto: bool, expected_hash: Option<String>, online_verified: bool) {
        if self.app_updater.installing {
            self.show_toast("DataBeam is updating. Transfers will be available after restart.".into(), WARNING);
            return;
        }
        self.refresh_vpn_status();
        let easy_code = easy_sendme_code(&self.receive_code).map(str::to_owned);
        let effective_tool = if easy_code.is_some() { SelectedTool::EazySendme } else { self.selected_tool };
        let allow_lan_croc = self.allows_offline_lan_croc(effective_tool, false);
        if !self.check_not_updating_and_online(online_verified, allow_lan_croc, effective_tool, is_auto) {
            return;
        }
        if easy_code.is_some() && self.selected_tool != SelectedTool::EazySendme {
            let supplied = std::mem::take(&mut self.receive_code);
            self.switch_tool(SelectedTool::EazySendme);
            self.receive_code = supplied;
        }
        if self.selected_tool == SelectedTool::EazySendme && !self.receive_code.trim().is_empty() {
            let code = new_easy_sendme_code(&self.receive_code);
            if easy_sendme_code(&code).is_none() {
                self.show_toast("Enter the sender’s EasySendMe code.".to_owned(), WARNING);
                return;
            }
            self.receive_code = code;
        }
        let cached_ticket = if self.selected_tool == SelectedTool::EazySendme && expected_hash.is_none() {
            self.eazysendme_code_ticket_map
                .get(self.easy_receive_code())
                .map(|entry| entry.ticket.clone())
        } else {
            None
        };
        // Same overlap guard as start_send (see above): never run a
        // croc-backed transfer while the croc binary may be replaced.
        let needs_croc = cached_ticket.is_none() && matches!(
            self.selected_tool,
            SelectedTool::Croc | SelectedTool::EazySendme
        );
        if !self.ensure_croc_not_updating(needs_croc, is_auto) {
            return;
        }
        if !is_auto {
            self.eazy_retry_count = 0;
            self.eazy_next_retry_time = None;
        }
        if self.selected_tool == SelectedTool::Sendme {
            if let Some(ticket) = normalize_sendme_ticket(&self.receive_code) {
                self.receive_code = ticket;
            }
        }
        if self.receive_code.trim().is_empty() {
            let msg = if self.selected_tool == SelectedTool::Sendme {
                "Ticket is not entered"
            } else {
                "Code phrase is not entered"
            };
            self.show_toast(msg.to_string(), WARNING);
            return;
        }
        let croc_relay_config = if self.selected_tool == SelectedTool::Croc {
            if let Some(reason) = unsupported_croc_link_feature(&self.receive_code) {
                self.show_toast(reason, WARNING);
                return;
            }
            match self.active_custom_croc_relay_and_password() {
                Ok(cfg) => cfg,
                Err(error) => {
                    self.show_toast(error, WARNING);
                    return;
                }
            }
        } else {
            None
        };
        let binary = if needs_croc {
            let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
                self.show_toast("Croc not found".to_string(), ERROR);
                return;
            };
            binary
        } else {
            String::new()
        };

        if matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme) {
            self.remember_sendme_blob_dir();
        }
        let croc_input = (self.selected_tool == SelectedTool::Croc)
            .then(|| parse_croc_receive_input(&self.receive_code));
        let peer_vpn = croc_input.as_ref().is_some_and(|parsed| parsed.peer_vpn);
        let (wait_duration, verify_sas, allow_peer_vpn_wait) =
            self.init_transfer_session(false, is_auto, self.croc_verify_sas_receive, peer_vpn);
        if matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme) {
            self.ticket_verification_deadline = Some(Instant::now() + wait_duration);
            self.ticket_verification_status = if cached_ticket.is_some() {
                "Checking saved data"
            } else if self.selected_tool == SelectedTool::EazySendme {
                "Getting the Sendme ticket through Croc"
            } else {
                "Starting receiver"
            };
        }
        if let Some(hash) = expected_hash {
            self.easy_receive_attempt = EasyReceiveAttempt::RefreshingTicket(hash);
        }
        let raw_code = self.receive_code.trim().to_owned();
        self.transfer_code = Some(
            croc_input
                .as_ref()
                .map(|parsed| parsed.code.clone())
                .unwrap_or_else(|| raw_code.clone()),
        );

        // Persist custom receive codes into engine-specific recent history.
        let receive_recorded = match self.selected_tool {
            SelectedTool::Croc => Self::record_recent_custom_code(
                &mut self.croc_receive_recent_codes,
                croc_input
                    .as_ref()
                    .map(|parsed| parsed.code.as_str())
                    .unwrap_or(&self.receive_code),
            ),
            SelectedTool::EazySendme => {
                Self::record_recent_custom_code(&mut self.eazysendme_receive_recent_codes, &self.receive_code)
            }
            SelectedTool::Sendme => false,
        };
        if receive_recorded {
            self.mark_settings_dirty();
        }

        match self.selected_tool {
            SelectedTool::Croc => {
                let parsed = croc_input.unwrap_or_else(|| parse_croc_receive_input(&self.receive_code));
                let (relay, relay_password) = match croc_relay_config {
                    Some((ep, pass)) => (Some(ep), pass),
                    None => (parsed.relay, None),
                };
                let alternate_wait = backend::croc_alternate_relay_wait(false, wait_duration);
                let result = Self::croc_history_path()
                    .zip(self.effective_receive_folder())
                    .ok_or_else(|| std::io::Error::other("Choose a receive destination"))
                    .and_then(|(history, destination)| {
                        croc_history::start(
                            history,
                            destination,
                            &binary,
                            None,
                            self.always_unwrap,
                            backend::CrocReceiveOptions {
                                code: parsed.code,
                                confirm_sas: verify_sas,
                                local_vpn: self.vpn_detected,
                                allow_peer_vpn_wait,
                                relay,
                                relay_password,
                                alternate_relay_wait: Some(alternate_wait),
                                reconnect_timeout: Some(wait_duration),
                                network_watch: Some(self.croc_network_watch(true)),
                                ..Default::default()
                            },
                        )
                    });
                match result {
                    Ok((rx, handle)) => {
                        self.attach_transfer_stream(rx, handle);
                        self.invalidate_history_cache();
                    }
                    Err(error) => { self.fail_transfer(error.to_string()); return; }
                }
            }
            SelectedTool::Sendme => {
                let opts = self.native_receive_options(self.receive_code.trim().to_string());
                let (rx, handle) = sendme_receive(opts, &binary);
                self.attach_transfer_stream(rx, handle);
            }
            SelectedTool::EazySendme => {
                let code_key = raw_code;

                if let Some(ticket) = cached_ticket {
                    let disk_size = crate::backend::get_sendme_blob_directory_size(
                        &ticket,
                        self.effective_sendme_blob_dir().as_deref(),
                    );

                    self.transfer_log.push(if disk_size > 0 {
                        format!(
                            "[Local] Found cached blobs ({} bytes). Verifying local completeness...",
                            disk_size
                        )
                    } else {
                        "[Local] Cached ticket found. Verifying local completeness...".to_string()
                    });

                    // Set the ticket now to prevent "ghost" Croc restarts later
                    self.eazysendme_ticket = Some(ticket.clone());
                    self.easy_receive_attempt = EasyReceiveAttempt::SavedTicket;

                    let opts = self.native_receive_options(ticket);
                    let (rx, handle) = sendme_check_local(opts);
                    self.attach_transfer_stream(rx, handle);
                    self.transfer_phase = TransferPhase::Transferring;
                    self.transfer_state = TransferState::Running;
                    self.transfer_start_time = Some(self.animation_time);
                    return;
                }

                // Fall back to Phase 1 (Croc)
                let alternate_wait = backend::croc_alternate_relay_wait(true, wait_duration);
                let (rx, handle) = match crate::backend::croc_receive_ticket(
                    backend::CrocReceiveOptions {
                        code: code_key,
                        confirm_sas: verify_sas,
                        local_vpn: self.vpn_detected,
                        allow_peer_vpn_wait,
                        relay: self.easy_sendme_croc_relay(),
                        alternate_relay_wait: Some(alternate_wait),
                        reconnect_timeout: Some(wait_duration),
                        ..Default::default()
                    },
                    &binary,
                ) {
                    Ok(transfer) => transfer,
                    Err(error) => {
                        if let EasyReceiveAttempt::RefreshingTicket(hash) = &self.easy_receive_attempt {
                            self.require_fresh_easy_ticket(hash.clone(), &error);
                        } else {
                            self.show_toast(error, ERROR);
                        }
                        return;
                    }
                };
                self.attach_transfer_stream(rx, handle);
            }
        }

        self.transfer_state = TransferState::Running;
        self.transfer_start_time = Some(self.animation_time);
    }

    fn render_toast(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if let Some((_, ref mut start, _)) = self.toast_msg {
            if *start < 0.0 {
                *start = now;
            }
        }
        if let Some((msg, start, color)) = &self.toast_msg {
            let elapsed = (now - start).max(0.0);
            if elapsed > 3.0 {
                self.toast_msg = None;
                return;
            }

            let alpha = if elapsed > 2.0 {
                ((3.0 - elapsed) * 255.0) as u8
            } else {
                255
            };

            egui::Area::new(egui::Id::new("toast"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 12.0))
                .constrain_to(ctx.screen_rect().shrink(8.0))
                .show(ctx, |ui| {
                    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
                    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
                    let fg = Color32::from_rgba_unmultiplied(0, 0, 0, alpha);
                    egui::Frame::NONE
                        .fill(bg)
                        .corner_radius(BUTTON_ROUNDING)
                        .stroke(egui::Stroke::new(1.0_f32, border))
                        .inner_margin(egui::Margin::symmetric(14, 6))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(msg).color(fg).size(12.0))
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
            if elapsed > 2.0 {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64((2.0 - elapsed).max(0.01)));
            }
        }
    }

    fn render_drag_overlay(&self, ctx: &egui::Context) {
        if !self.drag_hover {
            return;
        }

        let p = Palette::for_ctx(ctx);
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drag_overlay"),
        ));
        painter.rect_filled(
            screen,
            egui::epaint::CornerRadius::same(0),
            p.drag_overlay_fill,
        );
        painter.rect_stroke(
            screen.shrink(3.0),
            egui::epaint::CornerRadius::same(10),
            egui::Stroke::new(2.0_f32, p.drag_overlay_stroke),
            egui::StrokeKind::Inside,
        );
        let is_croc_text = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        let text = if is_croc_text {
            "TEXT MODE SELECTED"
        } else {
            "Drop files/folders here"
        };
        let font_size = if is_croc_text { 24.0 } else { 20.0 };
        
        painter.text(
            screen.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::new(font_size, egui::FontFamily::Proportional),
            p.drag_overlay_text,
        );
    }

    fn render_popups(&mut self, ctx: &egui::Context) {
        if self.croc_qr_popup_open {
            self.render_croc_qr_popup(ctx);
        }
        if self.croc_text_popup_open {
            self.render_croc_text_popup(ctx);
        }
        if self.history_view_text.is_some() {
            self.render_history_text_popup(ctx);
        }
        if self.cleanup_prompt_open {
            self.render_cleanup_popup(ctx);
        }
    }

    fn poll_relay_checks(&mut self) {
        if let Some(rx) = &self.croc_relay_check_rx {
            match rx.try_recv() {
                Ok(results) => { self.croc_relay_results = results; self.croc_relay_check_rx = None; }
                Err(mpsc::TryRecvError::Disconnected) => { self.croc_relay_check_error = Some("Croc relay check could not complete. Try again.".into()); self.croc_relay_check_rx = None; }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some((relay_id, rx)) = self.croc_custom_relay_check_rx.take() {
            match rx.try_recv() {
                Ok(result) => {
                    self.croc_custom_relay_health.insert(relay_id, result);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.croc_custom_relay_health
                        .insert(relay_id, Err("Relay check could not complete.".to_string()));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.croc_custom_relay_check_rx = Some((relay_id, rx));
                }
            }
        }
        if let Some(job) = self.croc_relay_verify_job.take() {
            match job.rx.try_recv() {
                Ok(Ok(())) => {
                    if let Err(err) = self.save_verified_custom_croc_relay(job.edit_id, job.endpoint, job.password) {
                        self.croc_relay_editor_error = Some(err);
                    }
                }
                Ok(Err(err)) => {
                    self.croc_relay_editor_error = Some(err);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.croc_relay_editor_error =
                        Some("Relay password verification could not complete. Try again.".to_string());
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.croc_relay_verify_job = Some(job);
                }
            }
        }
        if let Some(rx) = &self.sendme_relay_check_rx {
            match rx.try_recv() {
                Ok(result) => { self.sendme_relay_result = Some(result); self.sendme_relay_check_rx = None; }
                Err(mpsc::TryRecvError::Disconnected) => { self.sendme_relay_result = Some(Err("Sendme relay check could not complete. Try again.".into())); self.sendme_relay_check_rx = None; }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn show_settings_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = Palette::for_ui(ui);
        if self.croc_relay_check_rx.is_some()
            || self.croc_custom_relay_check_rx.is_some()
            || self.croc_relay_verify_job.is_some()
            || self.sendme_relay_check_rx.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        section_header(ui, "⚙", "Settings");
        if ui
            .button("How to use DataBeam")
            .on_hover_text("Open guide on choosing engines, 2FA, resume, and tips")
            .clicked()
            && self.ensure_online_for_action()
        {
            if let Err(error) = open::that(HOW_TO_USE_URL) {
                self.show_toast(format!("Could not open how-to guide: {error}"), ERROR);
            }
        }
        ui.add_space(6.0);
        card_frame(ui, |ui| {
                egui::CollapsingHeader::new("Appearance").default_open(true).show(ui, |ui| {
                    let previous = self.theme_mode;
                    egui::ComboBox::from_label("Theme")
                        .selected_text(previous.label())
                        .show_ui(ui, |ui| {
                            for mode in ThemeMode::ALL {
                                ui.selectable_value(&mut self.theme_mode, mode, mode.label());
                            }
                        });
                    if previous != self.theme_mode {
                        if self.theme_mode == ThemeMode::System {
                            self.theme_watcher.ensure_started(ctx);
                        }
                        theme::apply_theme_mode(ctx, self.theme_mode);
                        self.mark_settings_dirty();
                    }
                });
                egui::CollapsingHeader::new("Transfers").default_open(true).show(ui, |ui| {
                    ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                        if Self::settings_enum_combo(
                            ui,
                            "Croc file routing",
                            &CrocRoutePreference::ALL,
                            &mut self.croc_route_preference,
                            CrocRoutePreference::label,
                            "Auto uses Tailcat remotely for 128 MiB+. Prefer Direct tries Tailcat at any file size. Prefer Relay (keep LAN) skips Tailcat remotely while keeping LAN Direct. Always Relay skips all Direct attempts.",
                        ) {
                            self.mark_settings_dirty();
                        }
                        if Self::settings_enum_combo(
                            ui,
                            "Connection wait timeout",
                            &ConnectionDelayMode::ALL,
                            &mut self.connection_delay_mode,
                            ConnectionDelayMode::label,
                            "How long Receive and relay reconnects wait before timing out. Auto uses 7s normally and 30s on local/peer VPN, slow paths, or for the next 3 transfers after a 7s timeout; choose 30s if the other device is on a slow or VPN connection.",
                        ) {
                            self.clear_thirty_sec_escalations();
                            self.mark_settings_dirty();
                        }
                        if Self::settings_checkbox(
                            ui,
                            &mut self.skip_duplicate_files,
                            "Skip identical files when sending",
                            "Compares the contents of files selected individually. Selected folders keep their contents.",
                        ) {
                            self.mark_settings_dirty();
                        }
                        if Self::settings_checkbox(
                            ui,
                            &mut self.croc_copy_to_clipboard,
                            "Auto-copy Croc code to clipboard",
                            "Automatically copies the sharing code on send (Croc and EasySendMe).",
                        ) {
                            self.mark_settings_dirty();
                        }
                    });
                });
                egui::CollapsingHeader::new("Files and storage").show(ui, |ui| {
                    ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                        if Self::settings_checkbox(
                            ui,
                            &mut self.always_unwrap,
                            "Always unwrap payload after download",
                            "Save verified files and folders directly in the receive location. Keep both items when their names match.",
                        ) {
                            self.mark_settings_dirty();
                        }
                        let previous = self.transfer_cleanup_days;
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Auto-clear transfer history and partials");
                            egui::ComboBox::from_id_salt("transfer_cleanup_age")
                                .selected_text(match self.transfer_cleanup_days {
                                    7 => "After 1 week", 30 => "After 1 month", _ => "Off",
                                }).show_ui(ui, |ui| {
                                    for (days, label) in [(0, "Off"), (7, "After 1 week"), (30, "After 1 month")] {
                                        ui.selectable_value(&mut self.transfer_cleanup_days, days, label);
                                    }
                                });
                        });
                        ui.label(RichText::new("Removes old history and inactive partial data. Saved files are kept.").size(11.0).color(p.text_muted));
                        if self.transfer_cleanup_days != previous {
                            self.last_transfer_cleanup = None;
                            self.mark_settings_dirty();
                        }
        if Self::settings_checkbox(
            ui,
            &mut self.transfer_history_cap,
            "Cap transfer history (20 send, 20 receive)",
            "Automatically keeps only the 20 most recent send and 20 most recent receive entries.",
        ) {
            self.mark_settings_dirty();
            if self.transfer_history_cap {
                self.apply_transfer_history_cap();
            }
        }
                        ui.label(RichText::new("Keeps the 20 most recent send and 20 most recent receive entries.").size(11.0).color(p.text_muted));
                    });
                    ui.add_space(6.0);
                    self.show_sendme_blob_dir_setup(
                        ui,
                        self.transfer_state == TransferState::Running,
                    );
                });
                egui::CollapsingHeader::new("Window and tray").show(ui, |ui| {
                    // NOTE: checkbox edits a LOCAL copy on purpose. Binding `&mut
                    // self.minimize_to_tray` directly would flip the field before
                    // `set_minimize_to_tray` runs, making its changed-guard always
                    // true and silently skipping init/drop/persist.
                    let mut tray_toggle = self.minimize_to_tray;
                    if ui
                        .checkbox(&mut tray_toggle, "Keep running in system tray when closed")
                        .changed()
                    {
                        let ctx = ui.ctx().clone();
                        self.set_minimize_to_tray(&ctx, tray_toggle);
                    }
                    #[cfg(all(windows, debug_assertions))]
                    {
                        let mut debug_toggle = self.tray_debug_log;
                        if ui
                            .checkbox(&mut debug_toggle, "Tray debug log (temp file)")
                            .on_hover_text("Writes tray events to databeam-tray-debug.log in the temp dir")
                            .changed()
                        {
                            self.tray_debug_log = debug_toggle;
                            tray::set_debug_enabled(debug_toggle);
                            self.mark_settings_dirty();
                        }
                    }
                });
                egui::CollapsingHeader::new("Relays").show(ui, |ui| {
                    ui.label("Custom Croc relays");
                    if ui
                        .radio(self.croc_active_relay_id.is_none(), "None (Auto public relays)")
                        .clicked()
                    {
                        self.select_saved_custom_croc_relay(None);
                    }
                    let saved_snapshot = self.croc_saved_relays.clone();
                    let checking_id = self
                        .croc_custom_relay_check_rx
                        .as_ref()
                        .map(|(id, _)| id.clone());
                    for relay in &saved_snapshot {
                        let is_selected =
                            self.croc_active_relay_id.as_deref() == Some(relay.id.as_str());
                        let is_public = croc_relays::is_known_public_relay(&relay.endpoint);
                        let is_loopback = croc_relays::is_loopback_relay_endpoint(&relay.endpoint);
                        let has_pass = !relay.password.trim().is_empty();
                        let tag = if has_pass {
                            "Password set"
                        } else if is_public || is_loopback {
                            "Default password"
                        } else {
                            "Password required"
                        };
                        let tag_color = if !is_public && !is_loopback && !has_pass {
                            p.warning_text
                        } else {
                            p.text_muted
                        };
                        ui.horizontal_wrapped(|ui| {
                            if ui.radio(is_selected, &relay.endpoint).clicked() {
                                self.select_saved_custom_croc_relay(Some(relay.id.clone()));
                            }
                            ui.label(RichText::new(format!("({tag})")).size(11.0).color(tag_color));
                            let this_checking = checking_id.as_deref() == Some(relay.id.as_str());
                            if ui
                                .add_enabled(
                                    checking_id.is_none(),
                                    egui::Button::new(if this_checking { "Checking…" } else { "Check" }).small(),
                                )
                                .clicked()
                            {
                                let allow_offline = is_private_or_local_host(&relay.endpoint)
                                    || croc_relays::is_loopback_relay_endpoint(&relay.endpoint);
                                if allow_offline || self.ensure_online_for_action() {
                                    self.croc_custom_relay_health.remove(&relay.id);
                                    self.croc_custom_relay_check_rx = Some((
                                        relay.id.clone(),
                                        backend::check_custom_croc_relay(relay.endpoint.clone()),
                                    ));
                                    ctx.request_repaint();
                                }
                            }
                            if ui.small_button("Edit").clicked() {
                                self.open_custom_croc_relay_editor(Some(relay));
                            }
                            if ui.small_button("Delete").clicked() {
                                self.delete_saved_custom_croc_relay(&relay.id);
                            }
                        });
                        if let Some(health) = self.croc_custom_relay_health.get(&relay.id) {
                            let (status_text, status_color) = match health {
                                Ok(true) => ("  Reachable".to_string(), p.success_text),
                                Ok(false) => ("  Unreachable".to_string(), p.warning_text),
                                Err(err) => (format!("  {err}"), p.warning_text),
                            };
                            ui.label(RichText::new(status_text).size(11.0).color(status_color));
                        }
                    }
                    if !self.croc_relay_editor_open {
                        if ui.button("+ Add custom relay").clicked() {
                            self.open_custom_croc_relay_editor(None);
                        }
                    } else {
                        ui.add_space(4.0);
                        ui.group(|ui| {
                            let title = if self.croc_relay_edit_id.is_some() {
                                "Edit custom Croc relay"
                            } else {
                                "Add custom Croc relay"
                            };
                            ui.label(RichText::new(title).strong().size(11.5));
                            let relay_fields_enabled = self.croc_relay_verify_job.is_none();
                            ui.horizontal(|ui| {
                                ui.label("Relay address");
                                ui.add_enabled(
                                    relay_fields_enabled,
                                    egui::TextEdit::singleline(&mut self.croc_relay_draft_endpoint)
                                        .hint_text("host:port")
                                        .desired_width(210.0),
                                );
                                if ui.small_button("How to use").clicked() {
                                    self.croc_relay_help_open = !self.croc_relay_help_open;
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Relay password");
                                ui.add_enabled(
                                    relay_fields_enabled,
                                    egui::TextEdit::singleline(&mut self.croc_relay_draft_password)
                                        .password(!self.croc_relay_draft_show_password)
                                        .hint_text("Required for private relays")
                                        .desired_width(175.0),
                                );
                                let toggle_label = if self.croc_relay_draft_show_password {
                                    "Hide"
                                } else {
                                    "Show"
                                };
                                if ui.small_button(toggle_label).clicked() {
                                    self.croc_relay_draft_show_password = !self.croc_relay_draft_show_password;
                                }
                            });
                            ui.label(
                                RichText::new("Known public and loopback Croc relays allow blank password; private/personal relays require a matching password on both devices. Saving verifies the password with the relay first.")
                                    .size(10.5)
                                    .color(p.text_muted),
                            );
                            if let Some(error) = &self.croc_relay_editor_error {
                                ui.label(RichText::new(error).size(11.0).color(p.warning_text));
                            }
                            ui.horizontal(|ui| {
                                let verifying = self.croc_relay_verify_job.is_some();
                                if ui
                                    .add_enabled(
                                        !verifying,
                                        egui::Button::new(if verifying { "Verifying…" } else { "Save" }),
                                    )
                                    .clicked()
                                {
                                    if let Err(err) = self.start_custom_croc_relay_verification() {
                                        self.croc_relay_editor_error = Some(err);
                                    }
                                }
                                if verifying {
                                    ui.spinner();
                                    ui.label("Verifying relay password…");
                                }
                                if ui.button("Cancel").clicked() {
                                    self.close_custom_croc_relay_editor();
                                }
                            });
                        });
                    }
                    if self.croc_relay_help_open {
                        egui::Window::new("Custom relay address")
                            .open(&mut self.croc_relay_help_open)
                            .resizable(false)
                            .show(ui.ctx(), |ui| {
                                ui.label("Enter the relay as host:port. The port is required; IPv6 addresses must be in brackets. Private/LAN addresses are allowed — no https://, paths, or spaces.");
                                ui.add_space(4.0);
                                ui.label("Valid examples:");
                                for example in ["relay.example.com:9009", "192.168.1.50:9009", "myrelay:9009", "[2001:db8::1]:9009", "localhost:9009"] {
                                    ui.monospace(format!("· {example}"));
                                }
                            });
                    }
                    ui.label(
                        RichText::new("Applies strictly to non-browser Croc transfers (Send to browser uses public relays; EasySendMe uses public/ESM relays except loopback).")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                    ui.separator();
                    ui.label(RichText::new("Checks reachability from this device.").size(11.0).color(p.text_muted));
                    if ui.add_enabled(self.croc_relay_check_rx.is_none(), egui::Button::new("Check Croc public relays")).clicked()
                        && self.ensure_online_for_action()
                    {
                        self.croc_relay_results.clear(); self.croc_relay_check_error = None;
                        self.croc_relay_check_rx = Some(backend::check_public_croc_relays());
                        ctx.request_repaint();
                    }
                    if self.croc_relay_check_rx.is_some() {
                        ui.horizontal(|ui| { ui.spinner(); ui.label("Checking Croc public relays…"); });
                    }
                    for result in &self.croc_relay_results {
                        let suffix = if result.is_esm { " (ESM)" } else { "" };
                        ui.label(RichText::new(format!("{}{} · {}", result.endpoint, suffix, if result.reachable { "Reachable" } else { "Unreachable" }))
                            .size(11.0).color(if result.reachable { p.success_text } else { p.warning_text }));
                    }
                    if !self.croc_relay_results.is_empty() && self.croc_relay_results.iter().all(|result| !result.reachable) {
                        ui.label(RichText::new("No Croc public relay reachable. Use Sendme instead.").size(11.0).color(p.warning_text));
                    }
                    if let Some(error) = &self.croc_relay_check_error { ui.label(RichText::new(error).size(11.0).color(p.warning_text)); }
                    if ui.add_enabled(self.sendme_relay_check_rx.is_none(), egui::Button::new("Check Sendme public relay")).clicked()
                        && self.ensure_online_for_action()
                    {
                        self.sendme_relay_result = None;
                        self.sendme_relay_check_rx = Some(backend::check_public_sendme_relay());
                        ctx.request_repaint();
                    }
                    if self.sendme_relay_check_rx.is_some() {
                        ui.horizontal(|ui| { ui.spinner(); ui.label("Connecting to a Sendme relay…"); });
                    }
                    if let Some(result) = &self.sendme_relay_result {
                        match result {
                            Ok(relays) => { ui.label(RichText::new(format!("Reachable · {}", relays.join(", "))).size(11.0).color(p.success_text)); }
                            Err(error) => { ui.label(RichText::new(error).size(11.0).color(p.warning_text)); }
                        }
                    }
                });
                if !CROC_COMPATIBILITY_PINNED {
                    egui::CollapsingHeader::new("Croc updates").show(ui, |ui| {
                        if let Some(line) = self.croc_update_status_line() {
                            ui.label(RichText::new(line).size(11.0).color(p.text_muted).italics());
                        }
                        ui.horizontal(|ui| {
                            let checking = self.croc_update_phase != CrocUpdatePhase::Idle;
                            let btn = ui.add_enabled(
                                !checking,
                                egui::Button::new("↻ Check croc update now"),
                            );
                            if btn.clicked() && self.ensure_online_for_action() {
                                self.croc_update_startup_check_done = true;
                                self.start_croc_update_check(ctx);
                                if self.croc_update_phase == CrocUpdatePhase::Idle {
                                    self.show_toast("croc is busy or unavailable".to_string(), WARNING);
                                }
                            }
                        });
                    });
                }
        });
    }

    fn cleanup_receive_codes(&self) -> Vec<String> {
        let mut codes: Vec<_> = self
            .eazysendme_code_ticket_map
            .iter()
            .filter_map(|(code, entry)| {
                let hash = native_ticket_to_hex_hash(&entry.ticket)?;
                let name = format!(".sendme-recv-{hash}");
                self.cleanup_targets.iter().any(|path| path.file_name().is_some_and(|file| file == name.as_str()))
                    .then(|| code.clone())
            })
            .collect();
        codes.sort();
        codes
    }

    fn populate_cleanup_receive(&mut self, code: &str) {
        self.native_receive_draft = None;
        if self.selected_tool == SelectedTool::EazySendme {
            self.reset_transfer();
        } else {
            self.switch_tool(SelectedTool::EazySendme);
        }
        self.view = AppView::Receive;
        self.receive_code = code.to_owned();
    }

    fn populate_native_receive(&mut self, entry: croc_history::ReceiveEntry) {
        use croc_history::ReceiveMode;
        let Some(ticket) = entry.ticket.clone() else { return; };
        match entry.mode {
            ReceiveMode::Croc => return,
            ReceiveMode::Sendme => {
                self.switch_tool(SelectedTool::Sendme);
                self.reset_transfer();
                self.receive_code = ticket;
            }
            ReceiveMode::EasySendMe => {
                let Some(code) = entry.code.as_deref() else { return; };
                self.populate_cleanup_receive(code);
                self.eazysendme_code_ticket_map.insert(code.to_owned(), EazyCacheEntry { ticket, timestamp: entry.updated });
                self.mark_settings_dirty();
            }
        }
        self.view = AppView::Receive;
        self.native_receive_draft = Some(entry);
    }

    fn render_cleanup_popup(&mut self, ctx: &egui::Context) {
        let mut open = self.cleanup_prompt_open;
        if !open {
            return;
        }
        let mut close_modal = false;
        if let Some(history) = Self::croc_history_path() {
            self.ensure_history_cache(ctx, &history, false);
        }
        let target_set: std::collections::HashSet<&PathBuf> = self.cleanup_targets.iter().collect();
        let entries: Vec<_> = self.cached_receive_history.iter()
            .filter(|(entry, _)| entry.native_cache().as_ref().is_some_and(|path| target_set.contains(path)))
            .map(|(entry, _)| entry.clone())
            .collect();
        let mut codes = self.cleanup_receive_codes();
        codes.retain(|code| !entries.iter().any(|entry| entry.code.as_ref() == Some(code)));
        let handled: std::collections::HashSet<_> = entries.iter().filter_map(|entry| entry.native_cache())
            .collect();
        let legacy_names: std::collections::HashSet<_> = codes.iter().filter_map(|code| {
            native_ticket_to_hex_hash(&self.eazysendme_code_ticket_map.get(code)?.ticket)
                .map(|hash| std::ffi::OsString::from(format!(".sendme-recv-{hash}")))
        }).collect();
        let unidentified = self.cleanup_targets.iter().any(|path|
            !handled.contains(path) && !path.file_name().is_some_and(|name| legacy_names.contains(name)));
        let mut resume_entry = None;
        let mut resume_code = None;
        let mut enter_ticket = false;
        
        egui::Window::new("Incomplete Downloads Detected")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("DataBeam found incomplete temporary Sendme/EasySendMe downloads.");
                ui.add_space(4.0);
                ui.label(RichText::new(format!(
                    "Found {} folder(s) using {}.",
                    self.cleanup_targets.len(),
                    backend::format_size_unit(self.cleanup_bytes)
                )).strong());
                
                ui.add_space(8.0);
                let p = Palette::for_ui(ui);
                ui.label(RichText::new("Would you like to delete these incomplete temporary files to reclaim disk space?").color(p.text_muted));
                
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                        if entries.len() + codes.len() + usize::from(unidentified) <= 1 {
                            if ui.button("Continue transfer").clicked() {
                                resume_entry = entries.first().cloned();
                                resume_code = codes.first();
                                enter_ticket = resume_entry.is_none() && resume_code.is_none();
                            }
                        } else {
                            ui.menu_button("Continue transfer", |ui| {
                                for entry in &entries {
                                    let label = entry.code.as_ref().map(|code| format!("EasySendMe · {code}"))
                                        .unwrap_or_else(|| format!("Sendme · {}", backend::format_size_unit(entry.done)));
                                    if ui.button(label).clicked() {
                                        resume_entry = Some(entry.clone());
                                        ui.close_menu();
                                    }
                                }
                                for code in &codes {
                                    if ui.button(code.as_str()).clicked() {
                                        resume_code = Some(code);
                                        ui.close_menu();
                                    }
                                }
                                if unidentified && ui.button("Use a Sendme ticket").clicked() {
                                    enter_ticket = true;
                                    ui.close_menu();
                                }
                            });
                        }
                    });
                    if ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui|
                        accent_button_sized(ui, "Delete Files", Color32::from_rgb(200, 60, 60), Vec2::new(120.0, 32.0))
                    ).inner.clicked() {
                        let targets = self.cleanup_targets.clone();
                        let roots = self.sendme_blob_scan_roots();
                        let ctx = ctx.clone();
                        let (tx, rx) = mpsc::channel();
                        self.cleanup_scan_rx = Some(rx);
                        backend::spawn_worker(move || {
                            for path in targets {
                                let _ = std::fs::remove_dir_all(&path);
                            }
                            let _ = tx.send(blob_cleanup::scan(roots, false));
                            ctx.request_repaint();
                        });
                        self.show_toast("Deleted incomplete downloads".to_string(), SUCCESS);
                        close_modal = true;
                    }
                    if ui.add_sized([80.0, 32.0], egui::Button::new("Keep Files")).clicked() {
                        close_modal = true;
                    }
                });
            });

        if let Some(code) = resume_code {
            if self.ensure_online_for_transfer(false) {
                self.populate_cleanup_receive(code);
                close_modal = true;
            }
        }
        if let Some(entry) = resume_entry {
            if self.ensure_online_for_transfer(false) {
                self.populate_native_receive(entry);
                close_modal = true;
            }
        }
        if enter_ticket {
            if self.ensure_online_for_transfer(false) {
                self.switch_tool(SelectedTool::Sendme);
                self.reset_transfer();
                self.native_receive_draft = None;
                self.receive_code.clear();
                self.view = AppView::Receive;
                self.show_toast("Paste a Sendme ticket for the same files to reuse the saved bytes.".into(), WARNING);
                close_modal = true;
            }
        }
        if !open || close_modal {
            self.cleanup_prompt_open = false;
            self.cleanup_targets.clear();
            self.cleanup_bytes = 0;
        }
    }

    fn croc_network_watch(&self, fast_fail_on_network_change: bool) -> backend::CrocNetworkWatch {
        let epoch = std::sync::Arc::clone(&self.network_epoch);
        let vpn_flag = std::sync::Arc::clone(&self.local_vpn_flag);
        let snap_state = std::sync::Arc::clone(&self.net_snapshot_state);
        let check_fn = self.vpn_check;
        let snapshot_fn = self.net_snapshot_check;
        let probe_epoch = std::sync::Arc::clone(&epoch);
        backend::CrocNetworkWatch {
            epoch,
            probe: Some(std::sync::Arc::new(move || {
                let (active, interface_signature) = probe_network_state(check_fn, snapshot_fn);
                let _ = record_network_probe_state(
                    active,
                    interface_signature,
                    &vpn_flag,
                    &probe_epoch,
                    &snap_state,
                );
            })),
            fast_fail_on_network_change,
        }
    }

    fn active_ui_repaint_delay(
        ui_hidden: bool,
        transfer_running: bool,
        waiting_for_peer: bool,
        has_retry_timer: bool,
    ) -> Option<std::time::Duration> {
        if ui_hidden {
            if transfer_running {
                Some(std::time::Duration::from_millis(500))
            } else {
                None
            }
        } else if transfer_running || has_retry_timer {
            let interval_ms = if waiting_for_peer || !transfer_running {
                300
            } else {
                100
            };
            Some(std::time::Duration::from_millis(interval_ms))
        } else {
            None
        }
    }

    fn refresh_vpn_status(&mut self) {
        let prev = self.vpn_detected;
        let (active, interface_signature) =
            probe_network_state(self.vpn_check, self.net_snapshot_check);
        let changed = record_network_probe_state(
            active,
            interface_signature,
            &self.local_vpn_flag,
            &self.network_epoch,
            &self.net_snapshot_state,
        );
        self.vpn_detected = active;
        self.vpn_checked_at = Some(Instant::now());
        self.vpn_monitor.record_status(self.vpn_detected);
        if self.vpn_detected != prev && !changed {
            clear_slow_network_link();
            sendme_native::notify_network_change();
            self.network_epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    fn ensure_vpn_monitor(&mut self, ctx: &egui::Context, active_polling: bool, force_refresh: bool) {
        self.vpn_monitor.ensure_started(
            ctx,
            &self.local_vpn_flag,
            &self.network_epoch,
            &self.net_snapshot_state,
            self.vpn_check,
            self.net_snapshot_check,
            active_polling,
            force_refresh,
        );
    }

    fn start_vpn_check(&mut self, ctx: &egui::Context) {
        self.vpn_checked_at = Some(Instant::now());
        self.ensure_vpn_monitor(ctx, true, true);
    }

    fn poll_vpn_check(&mut self, ctx: &egui::Context, active_polling: bool) {
        if let Some(rx) = &self.vpn_monitor.rx {
            let mut latest = None;
            while let Ok(active) = rx.try_recv() {
                latest = Some(active);
            }
            if let Some(active) = latest {
                if active != self.vpn_detected {
                    clear_slow_network_link();
                    sendme_native::notify_network_change();
                }
                self.vpn_detected = active;
                self.local_vpn_flag
                    .store(active, std::sync::atomic::Ordering::Relaxed);
                self.vpn_checked_at = Some(Instant::now());
            }
        }
        self.ensure_vpn_monitor(ctx, active_polling, false);
    }

    fn direction_thirty_sec_remaining(&self, is_send: bool) -> u8 {
        if is_send {
            self.send_thirty_sec_transfers_remaining
        } else {
            self.receive_thirty_sec_transfers_remaining
        }
    }

    fn set_direction_thirty_sec_remaining(&mut self, is_send: bool, count: u8) {
        let clamped = count.min(3);
        if is_send {
            self.send_thirty_sec_transfers_remaining = clamped;
        } else {
            self.receive_thirty_sec_transfers_remaining = clamped;
        }
    }

    fn clear_thirty_sec_escalations(&mut self) {
        self.receive_thirty_sec_transfers_remaining = 0;
        self.send_thirty_sec_transfers_remaining = 0;
        self.active_transfer_extended_timeout = false;
    }

    fn effective_wait_for_direction(
        &self,
        is_send: bool,
        user_initiated_pending: bool,
        peer_vpn_hint: bool,
    ) -> (u64, bool) {
        let slow_path = !self.vpn_detected && (self.slow_link_check)();
        let mut secs = self
            .connection_delay_mode
            .wait_secs_for(self.vpn_detected, slow_path);
        let peer_vpn_active =
            peer_vpn_hint || (self.transfer_state == TransferState::Running && self.peer_vpn_detected);
        if self.connection_delay_mode != ConnectionDelayMode::SevenSec && peer_vpn_active {
            secs = secs.max(VPN_CONNECTION_TIMEOUT_SECS);
        }
        let escalated = self.connection_delay_mode != ConnectionDelayMode::ThirtySec
            && (self.direction_thirty_sec_remaining(is_send) > 0
                || (!user_initiated_pending && self.active_transfer_extended_timeout));
        let used_extension = escalated && secs < VPN_CONNECTION_TIMEOUT_SECS;
        if escalated {
            secs = secs.max(VPN_CONNECTION_TIMEOUT_SECS);
        }
        (secs, used_extension)
    }

    fn begin_transfer_wait_budget(
        &mut self,
        is_send: bool,
        user_initiated: bool,
        peer_vpn_hint: bool,
    ) -> std::time::Duration {
        let remaining = self.direction_thirty_sec_remaining(is_send);
        let (secs, used_extension) =
            self.effective_wait_for_direction(is_send, user_initiated, peer_vpn_hint);
        if user_initiated
            && self.connection_delay_mode != ConnectionDelayMode::ThirtySec
            && remaining > 0
        {
            self.set_direction_thirty_sec_remaining(is_send, remaining - 1);
            self.mark_settings_dirty();
        }
        self.active_transfer_wait_secs = secs;
        self.active_transfer_extended_timeout = used_extension
            || (!user_initiated
                && self.connection_delay_mode != ConnectionDelayMode::ThirtySec
                && remaining > 0
                && secs >= VPN_CONNECTION_TIMEOUT_SECS);
        if secs == TICKET_VERIFICATION_TIMEOUT.as_secs() {
            TICKET_VERIFICATION_TIMEOUT
        } else {
            std::time::Duration::from_secs(secs)
        }
    }

    fn connection_wait_duration(&self) -> std::time::Duration {
        let is_send = if self.transfer_state == TransferState::Running {
            self.active_transfer_is_send()
        } else {
            self.view == AppView::Send
        };
        let (secs, _) = self.effective_wait_for_direction(
            is_send,
            self.transfer_state != TransferState::Running,
            false,
        );
        if secs == TICKET_VERIFICATION_TIMEOUT.as_secs() {
            TICKET_VERIFICATION_TIMEOUT
        } else {
            std::time::Duration::from_secs(secs)
        }
    }

    fn vpn_status_badge(&self) -> Option<String> {
        let running = self.transfer_state == TransferState::Running;
        let is_send = if running {
            self.active_transfer_is_send()
        } else {
            self.view == AppView::Send
        };
        let wait_secs = if running {
            let local_base = self
                .connection_delay_mode
                .wait_secs_for(self.vpn_detected, !self.vpn_detected && (self.slow_link_check)());
            if self.vpn_detected || self.active_transfer_extended_timeout {
                self.active_transfer_wait_secs.max(local_base)
            } else {
                local_base
            }
        } else {
            self.effective_wait_for_direction(is_send, true, false).0
        };
        if self.vpn_detected {
            let wait_tag = if wait_secs >= VPN_CONNECTION_TIMEOUT_SECS {
                "30s wait"
            } else {
                "7s wait"
            };
            Some(format!("VPN detected · {wait_tag}"))
        } else if self.connection_delay_mode == ConnectionDelayMode::ThirtySec {
            None
        } else if running && self.active_transfer_extended_timeout {
            Some("30s timeout active (auto-extended)".to_string())
        } else {
            let remaining = self.direction_thirty_sec_remaining(is_send);
            (remaining > 0).then(|| {
                let unit = if remaining == 1 { "transfer" } else { "transfers" };
                format!("30s timeout active ({remaining} {unit} left)")
            })
        }
    }

    fn peer_vpn_status_badge(&self) -> Option<String> {
        if !self.peer_vpn_detected || self.transfer_state == TransferState::Idle {
            return None;
        }
        let wait_secs = if self.transfer_state == TransferState::Running {
            self.active_transfer_wait_secs
                .max(self.connection_wait_duration().as_secs())
        } else {
            self.active_transfer_wait_secs
        };
        let wait_tag = if wait_secs >= VPN_CONNECTION_TIMEOUT_SECS {
            "30s wait"
        } else {
            "7s wait"
        };
        Some(format!("Peer VPN detected · {wait_tag}"))
    }

    fn sync_custom_croc_relay_cache(&mut self) {
        if let Some(active_id) = &self.croc_active_relay_id {
            if !self.croc_saved_relays.iter().any(|entry| &entry.id == active_id) {
                self.croc_active_relay_id = None;
            }
        }
        if self.croc_active_relay_id.is_some() || !self.croc_saved_relays.is_empty() {
            self.croc_custom_relay = self
                .active_saved_custom_relay()
                .map(|entry| entry.endpoint.trim().to_owned())
                .unwrap_or_default();
        }
    }

    fn active_saved_custom_relay(&self) -> Option<&SavedCustomCrocRelay> {
        let active_id = self.croc_active_relay_id.as_deref()?;
        self.croc_saved_relays
            .iter()
            .find(|entry| entry.id == active_id)
    }

    fn custom_croc_relay(&self) -> Option<String> {
        if let Some(entry) = self.active_saved_custom_relay() {
            let trimmed = entry.endpoint.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        if self.croc_active_relay_id.is_none() && self.croc_saved_relays.is_empty() {
            let relay = self.croc_custom_relay.trim();
            return (!relay.is_empty()).then(|| relay.to_owned());
        }
        None
    }

    fn custom_croc_relay_requires_password(endpoint: &str) -> bool {
        !croc_relays::is_known_public_relay(endpoint)
            && !croc_relays::is_loopback_relay_endpoint(endpoint)
    }

    fn active_custom_croc_relay_and_password(
        &self,
    ) -> Result<Option<(String, Option<String>)>, String> {
        if let Some(entry) = self.active_saved_custom_relay() {
            let endpoint = croc_relays::validate_custom_relay_endpoint(&entry.endpoint)?;
            let password = entry.password.trim();
            if Self::custom_croc_relay_requires_password(&endpoint) && password.is_empty() {
                return Err(format!(
                    "Custom relay {endpoint} requires a relay password. Open Settings -> Relays to set it."
                ));
            }
            return Ok(Some((
                endpoint,
                (!password.is_empty()).then(|| password.to_owned()),
            )));
        }
        if self.croc_active_relay_id.is_none() && self.croc_saved_relays.is_empty() {
            let legacy = self.croc_custom_relay.trim();
            if !legacy.is_empty() {
                let endpoint = croc_relays::validate_custom_relay_endpoint(legacy)?;
                if Self::custom_croc_relay_requires_password(&endpoint) {
                    return Err(format!(
                        "Custom relay {endpoint} requires a relay password. Open Settings -> Relays to set it."
                    ));
                }
                return Ok(Some((endpoint, None)));
            }
        }
        Ok(None)
    }

    fn easy_sendme_croc_relay(&self) -> Option<String> {
        self.custom_croc_relay()
            .filter(|endpoint| croc_relays::is_loopback_relay_endpoint(endpoint))
    }

    fn cancel_custom_croc_relay_verification(&mut self) {
        if let Some(job) = self.croc_relay_verify_job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn open_custom_croc_relay_editor(&mut self, existing: Option<&SavedCustomCrocRelay>) {
        self.cancel_custom_croc_relay_verification();
        self.croc_relay_editor_open = true;
        self.croc_relay_draft_show_password = false;
        self.croc_relay_editor_error = None;
        if let Some(entry) = existing {
            self.croc_relay_edit_id = Some(entry.id.clone());
            self.croc_relay_draft_endpoint = entry.endpoint.clone();
            self.croc_relay_draft_password = entry.password.clone();
        } else {
            self.croc_relay_edit_id = None;
            self.croc_relay_draft_endpoint.clear();
            self.croc_relay_draft_password.clear();
        }
    }

    fn close_custom_croc_relay_editor(&mut self) {
        self.cancel_custom_croc_relay_verification();
        self.croc_relay_editor_open = false;
        self.croc_relay_help_open = false;
        self.croc_relay_edit_id = None;
        self.croc_relay_draft_endpoint.clear();
        self.croc_relay_draft_password.clear();
        self.croc_relay_draft_show_password = false;
        self.croc_relay_editor_error = None;
    }

    fn validate_custom_croc_relay_draft(&self) -> Result<(String, String), String> {
        let endpoint = croc_relays::validate_custom_relay_endpoint(&self.croc_relay_draft_endpoint)?;
        let password = self.croc_relay_draft_password.trim().to_owned();
        if Self::custom_croc_relay_requires_password(&endpoint) && password.is_empty() {
            return Err("Password is required for custom non-public Croc relays.".to_string());
        }
        let edit_id = self.croc_relay_edit_id.as_deref();
        if self.croc_saved_relays.iter().any(|entry| {
            entry.endpoint.eq_ignore_ascii_case(&endpoint) && edit_id != Some(entry.id.as_str())
        }) {
            return Err(format!("Relay {endpoint} is already in your saved list."));
        }
        Ok((endpoint, password))
    }

    /// Save-time verification: the draft is only persisted after the relay has
    /// accepted the entered password (see `poll_relay_checks`). Captures the
    /// verified `(edit_id, endpoint, password)` snapshot so mutable draft state
    /// can never substitute unverified credentials.
    fn start_custom_croc_relay_verification(&mut self) -> Result<(), String> {
        let (endpoint, password) = self.validate_custom_croc_relay_draft()?;
        let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
            return Err("Croc engine is unavailable, so the relay password cannot be verified.".to_string());
        };
        self.cancel_custom_croc_relay_verification();
        self.croc_relay_editor_error = None;
        let (rx, cancel) =
            backend::verify_custom_croc_relay_password(endpoint.clone(), password.clone(), binary);
        self.croc_relay_verify_job = Some(RelayPasswordVerifyJob {
            edit_id: self.croc_relay_edit_id.clone(),
            endpoint,
            password,
            cancel,
            rx,
        });
        Ok(())
    }

    #[cfg(test)]
    fn save_custom_croc_relay_draft(&mut self) -> Result<(), String> {
        let (endpoint, password) = self.validate_custom_croc_relay_draft()?;
        let edit_id = self.croc_relay_edit_id.clone();
        self.save_verified_custom_croc_relay(edit_id, endpoint, password)
    }

    fn save_verified_custom_croc_relay(
        &mut self,
        edit_id: Option<String>,
        endpoint: String,
        password: String,
    ) -> Result<(), String> {
        if self.croc_saved_relays.iter().any(|entry| {
            entry.endpoint.eq_ignore_ascii_case(&endpoint) && edit_id.as_deref() != Some(entry.id.as_str())
        }) {
            return Err(format!("Relay {endpoint} is already in your saved list."));
        }
        if let Some(id) = edit_id {
            if let Some(entry) = self.croc_saved_relays.iter_mut().find(|entry| entry.id == id) {
                entry.endpoint = endpoint;
                entry.password = password;
            }
            self.croc_custom_relay_health.remove(&id);
        } else {
            let new_id = format!("relay-{:016x}", rand::random::<u64>());
            self.croc_saved_relays.push(SavedCustomCrocRelay {
                id: new_id.clone(),
                endpoint,
                password,
            });
            self.croc_active_relay_id = Some(new_id);
        }
        self.close_custom_croc_relay_editor();
        self.sync_custom_croc_relay_cache();
        self.mark_settings_dirty();
        Ok(())
    }

    fn select_saved_custom_croc_relay(&mut self, relay_id: Option<String>) {
        self.croc_active_relay_id = relay_id;
        self.sync_custom_croc_relay_cache();
        self.mark_settings_dirty();
    }

    /// Turn the custom relay off (public relays from the next transfer on).
    /// Covers both the saved-relay selection and the legacy free-text relay;
    /// a running transfer keeps the endpoint it started with.
    fn turn_off_custom_croc_relay(&mut self) {
        self.croc_active_relay_id = None;
        self.croc_custom_relay.clear();
        self.sync_custom_croc_relay_cache();
        self.croc_custom_relay_notice = None;
        self.mark_settings_dirty();
    }

    fn delete_saved_custom_croc_relay(&mut self, relay_id: &str) {
        self.croc_saved_relays.retain(|entry| entry.id != relay_id);
        self.croc_custom_relay_health.remove(relay_id);
        if self.croc_relay_edit_id.as_deref() == Some(relay_id) {
            self.close_custom_croc_relay_editor();
        }
        if self.croc_active_relay_id.as_deref() == Some(relay_id) {
            self.croc_active_relay_id = None;
            self.croc_custom_relay.clear();
        }
        self.sync_custom_croc_relay_cache();
        self.mark_settings_dirty();
    }

    fn allows_offline_lan_croc(&self, tool: SelectedTool, browser_send: bool) -> bool {
        tool == SelectedTool::Croc
            && !browser_send
            && self
                .custom_croc_relay()
                .is_some_and(|relay| is_private_or_local_host(&relay))
    }

    fn ensure_online_for_transfer(&mut self, allow_lan_croc: bool) -> bool {
        if allow_lan_croc || (self.online_check)() {
            return true;
        }
        self.show_toast(OFFLINE_TRANSFER_TOAST.to_owned(), WARNING);
        false
    }

    fn ensure_online_for_action(&mut self) -> bool {
        if (self.online_check)() {
            return true;
        }
        self.show_toast(app_update::OFFLINE_CHECK_MESSAGE.to_owned(), WARNING);
        false
    }

    fn easy_receive_code(&self) -> &str {
        self.receive_code.trim()
    }

    /// Render the Croc browser Copy Link button and copy `qr_payload` to clipboard.
    fn reset_cycle_progress_fields(&mut self, next_phase: TransferPhase) {
        self.transfer_progress = 0.0;
        self.transfer_phase = next_phase;
        self.preparing_progress = 0.0;
        self.transfer_payload_start_time = None;
        self.transfer_done_bytes = None;
        self.transfer_total_bytes = None;
        self.sendme_had_transfer = false;
        self.sendme_waiting_after_cycle = false;
        self.sendme_active_transfers = 0;
    }

    fn copy_with_toast(&mut self, ctx: &egui::Context, text: String, toast: &str) {
        ctx.copy_text(text);
        self.show_toast(toast.to_string(), SUCCESS);
    }

    fn copy_browser_link_button(
        &mut self,
        ui: &mut egui::Ui,
        qr_payload: &str,
        accent: Color32,
    ) {
        if accent_button_sized(ui, "🔗 Copy Link", accent, Vec2::new(100.0, 24.0)).clicked() {
            self.copy_with_toast(ui.ctx(), qr_payload.to_owned(), "Browser link copied");
        }
    }

    fn render_croc_qr_popup(&mut self, ctx: &egui::Context) {
        let mut open = self.croc_qr_popup_open;
        let code_opt = self.transfer_code.clone();
        let accent = self.engine_color();
        let qr_side: f32 = if self.selected_tool == SelectedTool::Sendme { 420.0 } else { 320.0 };
        let browser_send = self.selected_tool == SelectedTool::Croc
            && self.croc_browser_send
            && self.active_transfer_is_send();
        let (title, share_label) = match self.selected_tool {
            SelectedTool::Croc if browser_send => ("Croc QR", "Scan in a browser or copy link"),
            SelectedTool::Croc => ("Croc QR", "Scan or copy this code"),
            SelectedTool::Sendme => ("Sendme QR", "Scan or copy this ticket"),
            SelectedTool::EazySendme => ("EasySendMe QR", "Scan or copy this code"),
        };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .min_width((qr_side + 16.0).min((ctx.screen_rect().width() - 32.0).max(240.0)))
            .show(ctx, |ui| {
                let Some(code) = code_opt.as_ref() else {
                    ui.label("Waiting for code...");
                    return;
                };
                let p = Palette::for_ui(ui);
                let qr_payload = qr_payload_for_transfer(
                    self.selected_tool,
                    browser_send,
                    code,
                    self.vpn_detected,
                );
                ui.label(RichText::new(share_label).color(p.text_secondary));
                ui.horizontal(|ui| {
                    if browser_send {
                        self.copy_browser_link_button(ui, &qr_payload, accent);
                    } else if accent_button_sized(ui, "📋 Copy Code", accent, Vec2::new(100.0, 24.0))
                        .clicked()
                    {
                        self.copy_with_toast(ui.ctx(), code.clone(), "Code copied");
                    }
                });
                ui.add_space(4.0);
                render_qr_blocks(ui, &qr_payload, qr_side);
                ui.label(
                    RichText::new(&qr_payload)
                        .monospace()
                        .size(11.0)
                        .color(p.text_primary),
                );
            });
        self.croc_qr_popup_open = open;
    }

    fn show_text_popup_window(
        ctx: &egui::Context,
        window_title: &str,
        text: Option<&str>,
        empty_label: &str,
        open: &mut bool,
        copied: bool,
        id_salt: &'static str,
    ) -> bool {
        let screen = ctx.screen_rect().size() - Vec2::new(32.0, 48.0);
        let mut did_copy = false;
        egui::Window::new(window_title)
            .open(open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(720.0_f32.min(screen.x), 520.0_f32.min(screen.y)))
            .min_size(Vec2::new(300.0_f32.min(screen.x), 200.0_f32.min(screen.y)))
            .max_size(screen)
            .show(ctx, |ui| {
                let Some(text) = text else {
                    ui.label(empty_label);
                    return;
                };
                let height = (ui.available_height() - 88.0).max(80.0);
                did_copy = received_text_card(ui, text, copied, false, height, id_salt).copied;
            });
        did_copy
    }

    fn render_croc_text_popup(&mut self, ctx: &egui::Context) {
        let mut open = self.croc_text_popup_open;
        let copied = self.croc_text_copied_until.is_some_and(|until| self.animation_time < until);
        if Self::show_text_popup_window(
            ctx,
            "Received text",
            self.croc_received_text.as_deref(),
            "No text received yet",
            &mut open,
            copied,
            "croc_text_expanded",
        ) {
            self.croc_text_copied_until = Some(self.animation_time + 2.0);
            self.show_toast("Text copied".to_string(), SUCCESS);
        }
        self.croc_text_popup_open = open;
    }

    fn render_history_text_popup(&mut self, ctx: &egui::Context) {
        let mut open = self.history_view_text.is_some();
        let copied = self
            .history_text_copied_until
            .is_some_and(|until| self.animation_time < until);
        let did_copy = if let Some((title, text)) = self.history_view_text.as_ref() {
            Self::show_text_popup_window(
                ctx,
                title,
                Some(text.as_str()),
                "Text is no longer available",
                &mut open,
                copied,
                "history_text_expanded",
            )
        } else {
            false
        };
        if did_copy {
            self.history_text_copied_until = Some(self.animation_time + 2.0);
            self.show_toast("Text copied".to_string(), SUCCESS);
        }
        if !open {
            self.history_view_text = None;
            self.history_text_copied_until = None;
        }
    }
}

impl eframe::App for DataBeamApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        let native_minimized = macos_desktop::is_minimized(_frame);
        #[cfg(not(target_os = "macos"))]
        let native_minimized: Option<bool> = None;
        self.run_frame_with_native_minimized(ctx, native_minimized);
    }
}

impl DataBeamApp {
    #[cfg(test)]
    fn run_frame(&mut self, ctx: &egui::Context) {
        self.run_frame_with_native_minimized(ctx, None);
    }

    fn run_frame_with_native_minimized(&mut self, ctx: &egui::Context, _native_minimized: Option<bool>) {
        self.animation_time = ctx.input(|i| i.time);
        self.theme_watcher.poll(ctx, self.theme_mode);
        if let Some(dirty_at) = self.settings_dirty_at {
            let debounce = std::time::Duration::from_millis(400);
            let elapsed = dirty_at.elapsed();
            if elapsed >= debounce {
                self.persist_user_settings();
            } else {
                // Schedule a wake so idle settings changes flush on time.
                ctx.request_repaint_after(debounce - elapsed);
            }
        }
        // One-shot launch repair: a poisoned persisted rect (saved while
        // tiny/iconic) would otherwise open small every launch. A static
        // tiny window generates no further updates, so this cannot wait.
        if !self.launch_size_fixed {
            self.launch_size_fixed = true;
            let first = ctx.screen_rect();
            if let Some(size) = restore_size_override(
                [first.width(), first.height()],
                [WINDOW_DEFAULT_W, WINDOW_DEFAULT_H],
            ) {
                tray::debug_log(&format!(
                    "launch size guard: forcing {}x{}",
                    size[0] as u32, size[1] as u32
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                    size[0], size[1],
                )));
            }
        }
        // Track last-known-good window size for the restore-size guard.
        // Only healthy visible frames qualify (below-minimum rects, e.g. a
        // shrunken restore, are never recorded).
        let screen = ctx.screen_rect();
        if screen.width() >= WINDOW_MIN_W && screen.height() >= WINDOW_MIN_H {
            self.last_good_inner = [screen.width(), screen.height()];
        }
        // ── System tray: close-to-tray + menu actions ──
        #[cfg(target_os = "macos")]
        {
            self.sync_native_minimized_state(ctx, _native_minimized);
        }
        self.poll_tray_startup(ctx);
        #[cfg(all(any(windows, target_os = "linux"), feature = "release-single-instance"))]
        self.poll_activation(ctx);
        // Handlers wake the native window; apply each queued action here.
        let tray_actions = match self.tray_action_rx.as_ref() {
            Some(rx) => tray::drain_actions_global(rx),
            _ => Vec::new(),
        };
        for action in tray_actions {
            self.apply_tray_action(ctx, action);
        }
        if self.tray_quit_requested {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            // Exit bypasses this via the quit flag. Failed tray creation
            // leaves normal close behavior available.
            if self.minimize_to_tray && self.tray_state.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_to_tray(ctx);
            }
        }
        if !self.initialized_once {
            if self.reopened_send.is_none() {
                self.view = AppView::Home;
            }
            self.initialized_once = true;

            self.clear_aged_transfers();
            self.start_blob_cleanup_scan(ctx, true);
        }
        self.poll_relay_checks();

        if let Some(rx) = &self.cleanup_scan_rx {
            match rx.try_recv() {
                Ok(scan) => {
                    self.cleanup_scan_rx = None;
                    self.apply_blob_cleanup_scan(scan);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.cleanup_scan_rx = None;
                }
                _ => {}
            }
        }

        self.poll_picker_results();
        if self.animation_time < self.picker_block_until {
            let remaining = (self.picker_block_until - self.animation_time).clamp(0.01, 0.25);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        }
        self.handle_dropped_files(ctx);
        self.poll_size_updates();
        if !self.total_size_complete() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let was_running = self.transfer_state == TransferState::Running;
        self.poll_transfer();
        if let Some(code) = self.pending_croc_clipboard_code.take() {
            if self.croc_copy_to_clipboard {
                ctx.copy_text(code);
            }
        }
        if self.transfer_state == TransferState::Running {
            self.update_native_receive_entry(None);
        }
        self.clear_aged_transfers();
        if was_running && self.transfer_state != TransferState::Running {
            self.cached_blob_dir_size = None;
            if self.selected_tool == SelectedTool::Croc {
                self.apply_transfer_history_cap();
            } else {
                self.invalidate_history_cache();
            }
        }
        if was_running && self.transfer_state == TransferState::Completed {
            if self.recorded_send_active {
                self.clear_send_draft();
            }
            self.start_blob_cleanup_scan(ctx, false);
        }
        if self.troubleshoot_monitor.poll(ctx, &mut self.troubleshoot_news) {
            self.mark_settings_dirty();
        }
        let wake_ctx = ctx.clone();
        if let Some(delay) = self.croc_relay_monitor.poll_with_wake(move || wake_ctx.request_repaint()) {
            ctx.request_repaint_after(delay);
        }
        if self.app_updater.poll(ctx) {
            self.mark_settings_dirty();
            self.tray_quit_requested = true;
            self.tray_state.take();
            self.tray_action_rx = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.updater_manual_click && !self.app_updater.busy() && !self.app_updater.installing {
            self.updater_manual_click = false;
            if let Some(status) = self.app_updater.status.as_deref() {
                if app_update::is_offline_message(status) {
                    self.show_toast(status.to_owned(), WARNING);
                }
            }
        }
        // Automatic checks are Windows-only; macOS/Linux remain manual-only.
        self.poll_tool_detection();
        self.poll_managed_install(ctx);
        self.poll_croc_update(ctx);
        self.maybe_trigger_croc_update_check(ctx);
        self.expire_ticket_verification(Instant::now());
        self.expire_sas_reject(Instant::now());

        let mut window_minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if let TransferState::Failed(_) = self.transfer_state {
            if let Some(retry_time) = self.eazy_next_retry_time {
                if self.animation_time >= retry_time {
                    self.eazy_next_retry_time = None;
                    if self.active_transfer_is_send() {
                        self.retry_send(true);
                    } else {
                        self.retry_receive(true);
                    }
                } else {
                    let remaining = (retry_time - self.animation_time).max(0.0);
                    let delay = if self.window_in_tray || window_minimized {
                        remaining
                    } else {
                        remaining.min(0.3)
                    };
                    ctx.request_repaint_after(std::time::Duration::from_secs_f64(delay));
                }
            }
        }

        #[cfg(not(target_os = "macos"))]
        let mut tray_ui_hidden = self.window_in_tray;
        #[cfg(target_os = "macos")]
        let mut tray_ui_hidden = self.macos_tray_is_hidden();

        let has_pending_review = self.transfer_state == TransferState::Running
            && self.history_review_entry.as_deref().is_some_and(|id| {
                let fresh = self.pending_review_cache.as_ref().is_some_and(|(cached_id, at, _)| {
                    cached_id == id && at.elapsed() < std::time::Duration::from_secs(1)
                });
                if !fresh {
                    let found = Self::croc_history_path()
                        .is_some_and(|dir| croc_history::pending_review(&dir, id).is_some());
                    self.pending_review_cache =
                        Some((id.to_string(), Instant::now(), found));
                }
                self.pending_review_cache
                    .as_ref()
                    .is_some_and(|(cached_id, _, found)| cached_id == id && *found)
            });
        if (tray_ui_hidden || window_minimized)
            && (self.croc_sas_prompt.is_some()
                || self.croc_partial_prompt.is_some()
                || has_pending_review)
        {
            self.show_main_window(ctx);
            window_minimized = false;
            #[cfg(not(target_os = "macos"))]
            {
                tray_ui_hidden = self.window_in_tray;
            }
            #[cfg(target_os = "macos")]
            {
                tray_ui_hidden = self.macos_tray_is_hidden();
            }
        }
        let ui_hidden = tray_ui_hidden || window_minimized;
        let active_vpn_polling = !ui_hidden || self.transfer_state == TransferState::Running;
        self.poll_vpn_check(ctx, active_vpn_polling);

        let waiting_for_peer = self.transfer_state == TransferState::Running
            && matches!(
                self.transfer_phase,
                TransferPhase::WaitingForReceiver | TransferPhase::EazyWaitingForPeer
            )
            && self.ticket_verification_deadline.is_none()
            && self.sas_reject_deadline.is_none();
        if let Some(delay) = Self::active_ui_repaint_delay(
            ui_hidden,
            self.transfer_state == TransferState::Running,
            waiting_for_peer,
            self.eazy_next_retry_time.is_some(),
        ) {
            ctx.request_repaint_after(delay);
        }
        if ui_hidden {
            // Poll background work above; hidden or minimized UI widgets must not animate.
            return;
        }
        self.show_croc_history(ctx);
        self.show_engine_info_modal(ctx);

        let p = Palette::for_ctx(ctx);
        self.show_top_bar(ctx);

        egui::TopBottomPanel::bottom("app_update_footer")
            .frame(egui::Frame::NONE.fill(p.bg_panel).inner_margin(egui::Margin::symmetric(12, 5)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("v{APP_VERSION}")).size(11.0).color(p.text_muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let transfer_active = self.transfer_state == TransferState::Running
                            || self.eazy_next_retry_time.is_some()
                            || self.croc_update_phase != CrocUpdatePhase::Idle;
                        let available = self.app_updater.available.is_some();
                        let label = if self.app_updater.installing { "Updating…" }
                            else if self.app_updater.busy() { "Checking…" }
                            else { "Update" };
                        let tooltip = if transfer_active { "Finish or stop the transfer before updating DataBeam." }
                            else { self.app_updater.status.as_deref().unwrap_or("Check for DataBeam updates") };
                        let update_button = ui.add_enabled(
                            !transfer_active && !self.app_updater.busy() && !self.app_updater.installing,
                            egui::Button::new(RichText::new(label).size(12.0).color(if available {
                                p.notification_orange
                            } else {
                                p.text_secondary
                            })),
                        );
                        if update_button
                            .on_hover_text(tooltip).clicked() {
                            self.updater_manual_click = true;
                            self.app_updater.install(ctx);
                            if !self.app_updater.busy() && !self.app_updater.installing {
                                if let Some(status) = self.app_updater.status.as_deref() {
                                    if app_update::is_offline_message(status) {
                                        self.updater_manual_click = false;
                                        self.show_toast(status.to_owned(), WARNING);
                                    }
                                }
                            }
                        }
                        if let Some(status) = &self.app_updater.status {
                            ui.add(egui::Label::new(RichText::new(status).size(11.0)
                                .color(if available { p.notification_orange } else { p.text_muted })).truncate())
                                .on_hover_text(status);
                        }
                    });
                });
            });

        // ── Status Bar ──────────────────────────────────────
        if self.transfer_state == TransferState::Running {
            egui::TopBottomPanel::bottom("status_bar")
                .frame(
                    egui::Frame::NONE
                        .fill(p.bg_panel)
                        .inner_margin(egui::Margin::symmetric(12, 5)),
                )
                .show(ctx, |ui| {
                    let accent = self.engine_color();
                    ui.horizontal(|ui| {
                        let phase = (self.animation_time * 3.0) as usize % 4;
                        ui.label(
                            RichText::new(["◐", "◓", "◑", "◒"][phase])
                                .color(accent)
                                .monospace(),
                        );

                        if let Some(start) = self.transfer_start_time {
                            let e = self.animation_time - start;
                            ui.label(
                                RichText::new(format_mm_ss(e))
                                    .color(p.text_muted)
                                    .monospace()
                                    .size(11.0),
                            );
                        }

                        match self.transfer_phase {
                            TransferPhase::Preparing => {
                                ui.label(
                                    RichText::new("preparing")
                                        .color(p.text_muted)
                                        .monospace()
                                        .size(11.0),
                                );
                            }
                            TransferPhase::WaitingForReceiver => {
                                ui.label(
                                    RichText::new("waiting")
                                        .color(p.text_muted)
                                        .monospace()
                                        .size(11.0),
                                );
                            }
                            TransferPhase::Transferring => {
                                let effective_progress = self.effective_progress();
                                if effective_progress > 0.01 {
                                    ui.label(
                                        RichText::new(format!(
                                            "{:.0}%",
                                            effective_progress * 100.0
                                        ))
                                        .color(accent)
                                        .monospace()
                                        .size(11.0),
                                    );
                                }
                            }
                            TransferPhase::EazySharingTicket => {
                                ui.label(
                                    RichText::new("sharing ticket")
                                        .color(p.text_muted)
                                        .monospace()
                                        .size(11.0),
                                );
                            }
                            TransferPhase::EazyWaitingForPeer => {
                                ui.label(
                                    RichText::new("waiting for peer")
                                        .color(p.text_muted)
                                        .monospace()
                                        .size(11.0),
                                );
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if accent_button_sized(ui, "⏹ Stop", ERROR, Vec2::new(75.0, 22.0))
                                .clicked()
                            {
                                self.cancel_transfer();
                            }
                        });
                    });
                });
        }

        // ── Central Panel ───────────────────────────────────
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(4.0);
                match self.view {
                    AppView::Home => self.show_home(ui),
                    AppView::Send => self.show_send(ui),
                    AppView::Receive => self.show_receive(ui),
                    AppView::History => self.show_history_page(ui),
                    AppView::Settings => self.show_settings_page(ui, ctx),
                }
                ui.add_space(12.0);
            });
        });

        self.render_toast(ctx);
        self.render_popups(ctx);
        self.render_drag_overlay(ctx);
    }
}

// ── Views ──────────────────────────────────────────────────────────

impl DataBeamApp {
    fn show_top_bar(&mut self, ctx: &egui::Context) {
        // ── Top Bar ─────────────────────────────────────────
        let p = Palette::for_ctx(ctx);
        let narrow = ctx.available_rect().width() < WINDOW_MIN_W;
        let vpn_height = match (self.vpn_status_badge().is_some(), narrow) {
            (true, true) => 46.0,
            (true, false) => 26.0,
            (false, _) => 0.0,
        };
        let min_height = if narrow { 70.0 } else { 42.0 } + vpn_height;
        egui::TopBottomPanel::top("top_bar")
            .min_height(min_height)
            .frame(
                egui::Frame::NONE
                    .fill(p.bg_panel)
                    .inner_margin(egui::Margin::symmetric(12, 7)),
            )
            .show(ctx, |ui| {
                let (engine_color, engine_name) = match self.selected_tool {
                    SelectedTool::Croc => (CROC_COLOR, "🐊 croc"),
                    SelectedTool::Sendme => (SENDME_COLOR, "📡 sendme"),
                    SelectedTool::EazySendme => (EAZYSENDME_COLOR, "⚡ easysendme"),
                };
                let mut tools_on_second_row = true;
                ui.horizontal_wrapped(|ui| {
                    let accent = engine_color;
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().button_padding.x = 7.0;
                    ui.label(RichText::new("⚡").size(18.0).color(accent));

                    ui.scope(|ui| {
                        let mut style = (*ui.style()).as_ref().clone();
                        style.visuals.widgets.active.bg_fill = accent;
                        style.visuals.widgets.active.fg_stroke =
                            egui::Stroke::new(1.0_f32, Color32::BLACK);
                        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, accent);
                        style.visuals.selection.bg_fill = accent;
                        style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, Color32::BLACK);
                        ui.set_style(style);

                        let transfer_running = self.transfer_state == TransferState::Running;
                        let mut home_button_height = ui.spacing().interact_size.y;
                        for (label, view) in &[
                            ("🏠 Home", AppView::Home),
                            ("📤 Send", AppView::Send),
                            ("📥 Receive", AppView::Receive),
                        ] {
                            let active = self.view == *view;
                            let return_to_active = (self.view == AppView::History
                                && self.history_return_view == *view)
                                || (self.view == AppView::Settings
                                    && self.settings_return_view == *view);
                            let enabled = !transfer_running || active || return_to_active;
                            let c = if active {
                                Color32::BLACK
                            } else if !enabled {
                                p.text_muted
                            } else {
                                p.text_secondary
                            };
                            let btn = ui.add_enabled(
                                enabled,
                                egui::SelectableLabel::new(
                                    active,
                                    RichText::new(*label).size(12.0).color(c),
                                ),
                            );
                            if *view == AppView::Home {
                                home_button_height = btn.rect.height();
                            }
                            if btn.clicked() && self.view != *view && enabled {
                                self.view = *view;
                                if !transfer_running {
                                    self.croc_browser_send = false;
                                    // Clear receive/transfer state when switching tabs, but keep selected Send items.
                                    self.receive_code.clear();
                                    self.reset_transfer();
                                }
                            }
                        }

                        if history_button(ui, home_button_height, self.view == AppView::History).clicked() {
                            if self.view != AppView::History {
                                self.history_return_view = match self.view {
                                    AppView::Settings => self.settings_return_view,
                                    other => other,
                                };
                                if self.view == AppView::Send {
                                    self.history_tab = croc_history::HistoryDirection::Send;
                                } else if self.view == AppView::Receive {
                                    self.history_tab = croc_history::HistoryDirection::Receive;
                                }
                                self.invalidate_history_cache();
                                self.view = AppView::History;
                            } else {
                                self.view = match self.history_return_view {
                                    AppView::History | AppView::Settings => AppView::Home,
                                    other => other,
                                };
                            }
                        }

                        let unread_news = self.troubleshoot_news.has_unread();
                        let troubleshoot_button = ui
                            .scope(|ui| {
                                ui.spacing_mut().button_padding.y = 0.0;
                                ui.add(
                                    egui::Button::new(
                                        RichText::new("?").size(18.0).color(p.text_secondary),
                                    )
                                    .min_size(egui::vec2(28.0, home_button_height)),
                                )
                            })
                            .inner;
                        if unread_news {
                            notification_dot(ui, &troubleshoot_button);
                        }
                        if troubleshoot_button
                            .on_hover_text(if unread_news {
                                "New troubleshooting guide or release news"
                            } else {
                                "Open troubleshooting guide and release news"
                            })
                            .clicked()
                            && self.ensure_online_for_action()
                        {
                            match open::that(troubleshoot::GUIDE_URL) {
                                Ok(()) => {
                                    if self.troubleshoot_news.mark_read() {
                                        self.mark_settings_dirty();
                                    }
                                }
                                Err(error) => self.show_toast(
                                    format!("Could not open troubleshooting guide: {error}"), ERROR,
                                ),
                            }
                        }
                    });

                    let tools_width = status_badge_width(ui, engine_name)
                        + ui.spacing().item_spacing.x
                        + 26.0;
                    if ui.available_size_before_wrap().x >= tools_width {
                        self.show_header_tools(ui, engine_name, engine_color);
                        tools_on_second_row = false;
                    }
                });
                if tools_on_second_row {
                    ui.horizontal(|ui| {
                        self.show_header_tools(ui, engine_name, engine_color);
                    });
                }
                if let Some(badge) = self.vpn_status_badge() {
                    ui.add_space(2.0);
                    status_badge(ui, &badge, WARNING);
                }
            });
    }

    fn show_header_tools(&mut self, ui: &mut egui::Ui, engine: &str, color: Color32) {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding.x = 7.0;
        let settings_width = 26.0;
        let gap = ui.spacing().item_spacing.x;
        let space = ui.available_size_before_wrap().x - status_badge_width(ui, engine)
            - settings_width - 2.0 * gap;
        if space > 0.0 {
            ui.add_space(space);
        }
        status_badge(ui, engine, color);
        let p = Palette::for_ui(ui);
        let settings_active = self.view == AppView::Settings;
        if ui
            .add_sized(
                egui::vec2(settings_width, 22.0),
                egui::Button::new(RichText::new("⚙").size(14.0).color(if settings_active { color } else { p.text_secondary }))
                    .frame(false),
            )
            .on_hover_text("Settings")
            .clicked()
        {
            if !settings_active {
                self.settings_return_view = match self.view {
                    AppView::History => self.history_return_view,
                    other => other,
                };
                self.view = AppView::Settings;
            } else {
                self.view = match self.settings_return_view {
                    AppView::Settings | AppView::History => AppView::Home,
                    other => other,
                };
            }
        }
    }

    fn croc_history_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.parent()?.join("croc-receives"))
    }

    fn send_history_path() -> Option<PathBuf> {
        Some(Self::croc_history_path()?.join("send"))
    }

    fn format_history_metadata(
        timestamp: Option<u64>,
        elapsed_ms: Option<u64>,
        route: Option<CrocRoute>,
    ) -> String {
        let mut info = Vec::new();
        if let Some(date) = timestamp
            .and_then(|value| i64::try_from(value).ok())
            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
        {
            info.push(date.with_timezone(&chrono::Local).format("%d %b %Y %H:%M").to_string());
        }
        if let Some(ms) = elapsed_ms {
            let seconds = ms / 1000;
            info.push(format!(
                "Elapsed {}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ));
        }
        if let Some(route) = route {
            info.push(
                match route {
                    CrocRoute::Direct => "Direct",
                    CrocRoute::Derp => "DERP relay",
                    CrocRoute::Relay => "Relay",
                }
                .to_owned(),
            );
        }
        info.join(" · ")
    }

    fn show_engine_info_modal(&mut self, ctx: &egui::Context) {
        if !self.engine_info_open {
            return;
        }
        let mut open = true;
        let p = Palette::for_ctx(ctx);
        let screen = ctx.screen_rect();
        let modal_width = (screen.width() - 32.0).clamp(260.0, 380.0);
        let scroll_height = (screen.height() - 140.0).clamp(160.0, 360.0);
        egui::Window::new("About transfer engines")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(modal_width)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.engine_info_tab, EngineInfoTab::Pros, "Pros");
                    ui.selectable_value(&mut self.engine_info_tab, EngineInfoTab::Cons, "Cons");
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(self.engine_info_tab)
                    .max_height(scroll_height)
                    .show(ui, |ui| {
                    for section in ENGINE_INFO_SECTIONS {
                        ui.strong(section.name);
                        let items = match self.engine_info_tab {
                            EngineInfoTab::Pros => section.pros,
                            EngineInfoTab::Cons => section.cons,
                        };
                        for item in items {
                            ui.label(
                                RichText::new(format!("- {item}"))
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                        }
                        ui.add_space(6.0);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() {
                        self.engine_info_open = false;
                    }
                });
            });
        if !open {
            self.engine_info_open = false;
        }
    }

    fn render_croc_sas_prompt(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.croc_sas_prompt.clone() else {
            return;
        };
        let mut open = true;
        let mut decision = None;
        egui::Window::new("Verify 2FA code words")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                let p = Palette::for_ui(ui);
                ui.label("Compare these two words with the other person over a trusted call or in person:");
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(p.bg_panel)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{}   {}", prompt.words[0], prompt.words[1]))
                                    .monospace()
                                    .strong()
                                    .size(18.0)
                                    .color(p.text_primary),
                            );
                        });
                    });
                if prompt.session.chars().count() >= 12 {
                    let prefix: String = prompt.session.chars().take(12).collect();
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Session: {prefix}…"))
                            .monospace()
                            .size(10.5)
                            .color(p.text_muted),
                    );
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Only continue if both devices show the exact same two words in the same order.")
                        .size(11.0)
                        .color(p.text_secondary),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Words match — Continue").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Do not match — Reject").clicked() {
                        decision = Some(false);
                    }
                });
            });
        if let Some(approved) = decision.or_else(|| (!open).then_some(false)) {
            self.respond_croc_sas_prompt(approved);
            if !approved {
                if self.transfer_rx.is_some() || self.eazysendme_croc_rx.is_some() {
                    self.sas_reject_deadline =
                        Some(Instant::now() + std::time::Duration::from_secs(2));
                } else {
                    self.fail_transfer("SAS verification refused".to_string());
                }
            }
        }
    }

    fn render_croc_partial_prompt(&mut self, ctx: &egui::Context) {
        if self.croc_sas_prompt.is_some() {
            return;
        }
        let Some(prompt) = self.croc_partial_prompt.clone() else {
            return;
        };
        let mut open = true;
        let mut action = None;
        egui::Window::new("Continue previous transfer?")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(&prompt.summary).strong());
                ui.add_space(4.0);
                let detail = if prompt.ready_to_save {
                    format!(
                        "A completed download ({}) matching these file hashes is waiting in receive history.",
                        backend::format_size_unit(prompt.total_bytes),
                    )
                } else {
                    format!(
                        "An incomplete Croc receive matching these file hashes is in history ({} of {} saved).",
                        backend::format_size_unit(prompt.saved_bytes),
                        backend::format_size_unit(prompt.total_bytes),
                    )
                };
                ui.label(detail);
                if prompt.created_at_epoch_secs > 0 {
                    let p = Palette::for_ui(ui);
                    let meta = Self::format_history_metadata(
                        Some(prompt.created_at_epoch_secs),
                        None,
                        None,
                    );
                    if !meta.is_empty() {
                        ui.label(RichText::new(format!("Saved {meta}")).size(11.5).color(p.text_muted));
                    }
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(if prompt.ready_to_save {
                            "Save previous"
                        } else {
                            "Continue previous"
                        })
                        .clicked()
                    {
                        action = Some(backend::CrocPartialDecision::ContinuePrevious);
                    }
                    if ui.button("Start new").clicked() {
                        action = Some(backend::CrocPartialDecision::StartNew);
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(backend::CrocPartialDecision::Cancel);
                    }
                });
            });
        if let Some(decision) = action.or_else(|| (!open).then_some(backend::CrocPartialDecision::Cancel)) {
            self.respond_croc_partial_prompt(decision);
            if decision == backend::CrocPartialDecision::Cancel {
                self.cancel_transfer();
            }
        }
    }

    fn show_history_page(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        section_header(ui, "🕒", "Transfer history");
        let Some(directory) = Self::croc_history_path() else {
            ui.label("Transfer history is unavailable.");
            return;
        };
        let busy = self.transfer_state == TransferState::Running;
        let mut selected_native = None;
        let mut resend_entry: Option<croc_history::SendEntry> = None;

        card_frame(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(
                    &mut self.history_tab,
                    croc_history::HistoryDirection::Receive,
                    "Receive",
                );
                ui.selectable_value(
                    &mut self.history_tab,
                    croc_history::HistoryDirection::Send,
                    "Send",
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for status in [
                    croc_history::HistoryStatusFilter::All,
                    croc_history::HistoryStatusFilter::Partial,
                    croc_history::HistoryStatusFilter::Complete,
                ] {
                    ui.selectable_value(
                        &mut self.history_status_filter,
                        status,
                        status.label(),
                    );
                }
                ui.separator();
                egui::ComboBox::from_id_salt("history_engine_filter")
                    .selected_text(self.history_engine_filter.label())
                    .show_ui(ui, |ui| {
                        for engine in [
                            croc_history::HistoryEngineFilter::All,
                            croc_history::HistoryEngineFilter::Croc,
                            croc_history::HistoryEngineFilter::Sendme,
                            croc_history::HistoryEngineFilter::EasySendMe,
                        ] {
                            ui.selectable_value(
                                &mut self.history_engine_filter,
                                engine,
                                engine.label(),
                            );
                        }
                    });
            });
        });
        ui.add_space(6.0);

        enum HistoryAction {
            OpenFolder(PathBuf),
            Unwrap(usize),
            ViewText(usize),
            CopyText(usize),
            ResumeCroc(usize),
            ResumeNative(usize),
            DiscardReceive(usize),
            Resend(usize),
            DiscardSend(usize),
        }
        let mut action: Option<HistoryAction> = None;

        self.ensure_history_cache(ui.ctx(), &directory, busy);
        match self.history_tab {
            croc_history::HistoryDirection::Receive => {
                if Self::history_clear_completed_button(ui, busy, self.cached_receive_history.iter().any(|(e, _)| e.complete)) {
                    self.history_clear_completed = Some(croc_history::HistoryDirection::Receive);
                }
                let mut any_matching = false;
                for (index, (entry, title)) in self.cached_receive_history.iter().enumerate() {
                    if !croc_history::item_matches(entry, self.history_status_filter, self.history_engine_filter) {
                        continue;
                    }
                    any_matching = true;
                    ui.push_id(&entry.id, |ui| {
                        card_frame(ui, |ui| {
                            ui.label(RichText::new(title).strong());
                            let status = if entry.complete { "Received" }
                                else if entry.ready_to_save { "Ready to save" }
                                else { "Interrupted" };
                            if entry.is_text {
                                let size_part = if entry.total > 0 {
                                    format!(" · {}", backend::format_size_unit(entry.total))
                                } else {
                                    String::new()
                                };
                                ui.label(format!("{} · {status}{size_part}", entry.mode.label()));
                            } else {
                                ui.label(format!(
                                    "{} · {status} · {} of {}",
                                    entry.mode.label(),
                                    backend::format_size_unit(entry.done),
                                    backend::format_size_unit(entry.total)
                                ));
                            }
                            if entry.complete {
                                Self::history_metadata_label(
                                    ui,
                                    p,
                                    entry.completed_at,
                                    entry.elapsed_ms,
                                    entry.route,
                                );
                            }
                            if !entry.complete && !entry.error.is_empty() {
                                ui.label(RichText::new(&entry.error).color(p.text_muted));
                            }
                            ui.add_space(4.0);
                            ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                                if entry.complete && entry.is_text {
                                    if ui.button("View").clicked() {
                                        action = Some(HistoryAction::ViewText(index));
                                    }
                                    if ui.button("Copy text").clicked() {
                                        action = Some(HistoryAction::CopyText(index));
                                    }
                                } else if entry.complete {
                                    if ui.button("Open folder").clicked() {
                                        action = Some(HistoryAction::OpenFolder(entry.location().to_path_buf()));
                                    }
                                    if entry.wrapper.is_some() && ui.button("Unwrap").clicked() {
                                        action = Some(HistoryAction::Unwrap(index));
                                    }
                                } else if ui.button("Resume").clicked() {
                                    if entry.mode == croc_history::ReceiveMode::Croc {
                                        action = Some(HistoryAction::ResumeCroc(index));
                                    } else {
                                        action = Some(HistoryAction::ResumeNative(index));
                                    }
                                }
                                if ui.button(if entry.complete { "Remove from history" } else { "Discard partial files" }).clicked() {
                                    action = Some(HistoryAction::DiscardReceive(index));
                                }
                            }));
                        });
                        ui.add_space(4.0);
                    });
                }
                Self::history_empty_state_card(
                    ui,
                    self.cached_receive_history.is_empty(),
                    any_matching,
                    "Received files, text, and unfinished downloads will appear here.",
                    "No matching receive transfers.",
                );
            }
            croc_history::HistoryDirection::Send => {
                if Self::history_clear_completed_button(ui, busy, self.cached_send_history.iter().any(|e| e.complete)) {
                    self.history_clear_completed = Some(croc_history::HistoryDirection::Send);
                }
                let mut any_matching = false;
                for (index, entry) in self.cached_send_history.iter().enumerate() {
                    if !croc_history::item_matches(entry, self.history_status_filter, self.history_engine_filter) {
                        continue;
                    }
                    any_matching = true;
                    ui.push_id(&entry.id, |ui| {
                        card_frame(ui, |ui| {
                            ui.label(RichText::new(&entry.title).strong());
                            let status = if entry.complete { "Sent" } else { "Incomplete" };
                            let mode_note = if entry.broadcast { " · Broadcast" } else { "" };
                            let size_part = if entry.total > 0 {
                                format!(" · {}", backend::format_size_unit(entry.total))
                            } else {
                                String::new()
                            };
                            ui.label(format!("{}{mode_note} · {status}{size_part}", entry.mode.label()));
                            Self::history_metadata_label(
                                ui,
                                p,
                                entry.completed_at.or(Some(entry.updated)),
                                entry.elapsed_ms,
                                entry.route,
                            );
                            if !entry.complete && !entry.error.is_empty() {
                                ui.label(RichText::new(&entry.error).color(p.text_muted));
                            }
                            ui.add_space(4.0);
                            ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                                if entry.can_resend() && ui.button("Resend").clicked() {
                                    action = Some(HistoryAction::Resend(index));
                                }
                                if ui.button("Remove from history").clicked() {
                                    action = Some(HistoryAction::DiscardSend(index));
                                }
                            }));
                        });
                        ui.add_space(4.0);
                    });
                }
                Self::history_empty_state_card(
                    ui,
                    self.cached_send_history.is_empty(),
                    any_matching,
                    "Sent files and unfinished shares will appear here.",
                    "No matching send transfers.",
                );
            }
        }

        match action {
            Some(HistoryAction::OpenFolder(location)) => {
                if let Err(error) = open::that(location) {
                    self.show_toast(error.to_string(), ERROR);
                }
            }
            Some(HistoryAction::Unwrap(index)) => {
                if let Some((entry, _)) = self.cached_receive_history.get_mut(index) {
                    let outcome = croc_history::unwrap(&directory, entry);
                    match outcome {
                        Err(error) => self.show_toast(error.to_string(), ERROR),
                        Ok(()) => self.invalidate_history_cache(),
                    }
                }
            }
            Some(HistoryAction::ViewText(index) | HistoryAction::CopyText(index)) => {
                let is_copy = matches!(action, Some(HistoryAction::CopyText(_)));
                if let Some((entry, title)) = self.cached_receive_history.get(index) {
                    match croc_history::read_received_text(&directory, &entry.id) {
                        Ok(text) if is_copy => {
                            self.copy_with_toast(ui.ctx(), text, "Text copied");
                        }
                        Ok(text) => {
                            self.history_view_text = Some((title.clone(), text));
                            self.history_text_copied_until = None;
                        }
                        Err(_) => self.show_toast("Saved received text is no longer available.".to_string(), ERROR),
                    }
                }
            }
            Some(HistoryAction::ResumeCroc(index)) => {
                if let Some((entry, _)) = self.cached_receive_history.get(index) {
                    self.history_code = entry.code.clone().unwrap_or_default();
                    self.cached_resume_can_change_code =
                        Some((entry.id.clone(), entry.can_change_code(&directory)));
                    self.history_resume = Some(entry.clone());
                }
            }
            Some(HistoryAction::ResumeNative(index)) => {
                selected_native = self.cached_receive_history.get(index).map(|(entry, _)| entry.clone());
            }
            Some(HistoryAction::DiscardReceive(index)) => {
                self.history_discard = self.cached_receive_history.get(index).map(|(entry, _)| entry.clone());
            }
            Some(HistoryAction::Resend(index)) => {
                resend_entry = self.cached_send_history.get(index).cloned();
            }
            Some(HistoryAction::DiscardSend(index)) => {
                self.history_send_discard = self.cached_send_history.get(index).cloned();
            }
            None => {}
        }

        if let Some(entry) = selected_native {
            if self.ensure_online_for_transfer(false) {
                self.populate_native_receive(entry);
            }
        }
        if let Some(entry) = resend_entry {
            let tool = match entry.mode {
                croc_history::ReceiveMode::Croc => SelectedTool::Croc,
                croc_history::ReceiveMode::Sendme => SelectedTool::Sendme,
                croc_history::ReceiveMode::EasySendMe => SelectedTool::EazySendme,
            };
            let draft = SendDraft {
                tool,
                paths: entry.paths,
                text: entry.text,
                custom_code: entry.code,
                browser: entry.browser,
                broadcast: entry.broadcast,
                sas_resume_token: (!entry.complete).then_some(entry.sas_resume_token).flatten(),
            };
            if self.ensure_online_for_transfer(self.allows_offline_lan_croc(draft.tool, draft.browser))
                && self.restore_send_draft(draft)
            {
                self.start_send_inner(false, true);
            }
        }
    }

    fn show_croc_history(&mut self, ctx: &egui::Context) {
        self.render_croc_sas_prompt(ctx);
        self.render_croc_partial_prompt(ctx);
        let Some(directory) = Self::croc_history_path() else { return; };
        let send_directory = directory.join("send");
        let busy = self.transfer_state == TransferState::Running;
        if busy {
            if let Some(entry_id) = self.history_review_entry.clone() {
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
                if let Some(review) = croc_history::pending_review(&directory, &entry_id) {
                    let mut open = true;
                    let mut answer = None;
                    egui::Window::new("Review updated Croc files").open(&mut open)
                        .collapsible(false).default_width(420.0).show(ctx, |ui| {
                            ui.label("Matching files keep their progress. Removed files are discarded from this unfinished receive.");
                            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                                for (label, files) in [
                                    ("Replace", &review.replaced), ("Add", &review.added), ("Remove", &review.removed),
                                ] {
                                    if !files.is_empty() {
                                        ui.label(RichText::new(label).strong());
                                        for file in files { ui.label(file.as_str()); }
                                    }
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Keep partial files").clicked() { answer = Some(false); }
                                if ui.button("Apply changes and resume").clicked() { answer = Some(true); }
                            });
                        });
                    if let Some(apply) = answer.or_else(|| (!open).then_some(false)) {
                        if let Err(error) = croc_history::answer_review(&directory, &entry_id, &review.id, apply) {
                            self.show_toast(error.to_string(), ERROR);
                        } else {
                            self.history_review_entry = None;
                        }
                    }
                }
            }
        } else {
            self.history_review_entry = None;
        }
        if let Some(entry) = self.history_resume.clone() {
            let can_change = if entry.ready_to_save {
                false
            } else {
                match &self.cached_resume_can_change_code {
                    Some((cached_id, allowed)) if cached_id == &entry.id => *allowed,
                    _ => {
                        let allowed = entry.can_change_code(&directory);
                        self.cached_resume_can_change_code = Some((entry.id.clone(), allowed));
                        allowed
                    }
                }
            };
            egui::Window::new("Resume Croc receive").collapsible(false).resizable(false).show(ctx, |ui| {
                if !entry.ready_to_save {
                    ui.label(if can_change { "Enter the sender’s current code. You’ll review any changes to the file list." }
                        else { "Ask the sender to share the same files using the original code." });
                    ui.add_enabled(can_change, egui::TextEdit::singleline(&mut self.history_code));
                    if !entry.ready_to_save && has_easy_sendme_wire_suffix(&self.history_code) {
                        let p = Palette::for_ui(ui);
                        ui.label(
                            RichText::new("That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe.")
                                .color(p.warning_text)
                                .size(11.0),
                        );
                    }
                    if !entry.ready_to_save {
                        ui.add_space(4.0);
                        self.render_sas_verify_checkbox(ui, false, !busy);
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.history_resume = None;
                        self.cached_resume_can_change_code = None;
                    }
                    let valid_code = entry.ready_to_save || self.history_code.trim().len() >= 7;
                    if ui.add_enabled(!busy && valid_code, egui::Button::new("Resume")).clicked() {
                        if !entry.ready_to_save
                            && !self.ensure_online_for_transfer(
                                self.allows_offline_lan_croc(SelectedTool::Croc, false),
                            )
                        {
                            return;
                        }
                        let parsed = parse_croc_receive_input(&self.history_code);
                        let code = parsed.code;
                        if !entry.ready_to_save && has_easy_sendme_wire_suffix(&code) {
                            self.show_toast(
                                "That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe.".to_string(),
                                WARNING,
                            );
                            return;
                        }
                        let (binary, resume_relay, resume_relay_password) = if entry.ready_to_save {
                            (String::new(), None, None)
                        } else {
                            let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
                                self.show_toast("Croc not found".to_string(), ERROR);
                                return;
                            };
                            let (resume_relay, resume_relay_password) =
                                match self.active_custom_croc_relay_and_password() {
                                    Ok(Some((ep, pass))) => (Some(ep), pass),
                                    Ok(None) => (parsed.relay.clone(), None),
                                    Err(error) => {
                                        self.show_toast(error, ERROR);
                                        return;
                                    }
                                };
                            (binary, resume_relay, resume_relay_password)
                        };
                        let review_entry = entry.id.clone();
                        self.refresh_vpn_status();
                        let verify_sas = self.croc_verify_sas_receive;
                        let apply_peer_vpn = !entry.ready_to_save && parsed.peer_vpn;
                        let (wait_secs, _) =
                            self.effective_wait_for_direction(false, true, apply_peer_vpn);
                        let wait_duration = std::time::Duration::from_secs(wait_secs);
                        let alternate_wait = backend::croc_alternate_relay_wait(false, wait_duration);
                        let allow_peer_vpn_wait = self.connection_delay_mode != ConnectionDelayMode::SevenSec;
                        match croc_history::start(
                            directory.clone(),
                            entry.destination.clone(),
                            &binary,
                            Some(entry),
                            self.always_unwrap,
                            backend::CrocReceiveOptions {
                                code: code.clone(),
                                confirm_sas: verify_sas,
                                local_vpn: self.vpn_detected,
                                allow_peer_vpn_wait,
                                relay: resume_relay,
                                relay_password: resume_relay_password,
                                alternate_relay_wait: Some(alternate_wait),
                                reconnect_timeout: Some(wait_duration),
                                network_watch: Some(self.croc_network_watch(true)),
                                ..Default::default()
                            },
                        ) {
                            Ok((rx, handle)) => {
                                self.switch_tool(SelectedTool::Croc);
                                self.reset_transfer();
                                self.transfer_is_send = Some(false);
                                if apply_peer_vpn {
                                    self.peer_vpn_detected = true;
                                }
                                self.begin_transfer_wait_budget(false, true, apply_peer_vpn);
                                self.view = AppView::Receive;
                                self.receive_code = code.clone();
                                self.transfer_code = Some(code);
                                self.transfer_rx = Some(rx);
                                self.transfer_handle = Some(handle);
                                self.transfer_state = TransferState::Running;
                                self.transfer_start_time = Some(self.animation_time);
                                self.history_resume = None;
                                self.cached_resume_can_change_code = None;
                                self.history_review_entry = Some(review_entry);
                                self.invalidate_history_cache();
                            }
                            Err(error) => {
                                self.show_toast(error.to_string(), ERROR);
                            }
                        }
                    }
                });
            });
        }
        if let Some(entry) = self.history_discard.clone() {
            let prompt = if entry.complete && entry.is_text {
                "Remove this received text from history?"
            } else if entry.complete {
                "Remove this history entry? Saved files will stay."
            } else {
                "Delete the partial data for this transfer? Files already saved will stay."
            };
            match Self::show_history_confirm_modal(ctx, "Remove transfer", prompt, "Remove", busy) {
                Some(false) => self.history_discard = None,
                Some(true) => match croc_history::discard(&directory, &entry) {
                    Err(error) => self.show_toast(error.to_string(), ERROR),
                    Ok(()) => {
                        self.history_discard = None;
                        if entry.is_text {
                            self.history_view_text = None;
                            self.history_text_copied_until = None;
                        }
                        self.invalidate_history_cache();
                    }
                },
                None => {}
            }
        }
        if let Some(direction) = self.history_clear_completed {
            let prompt = match direction {
                croc_history::HistoryDirection::Receive => "Remove all completed receive history entries? Saved files will stay.",
                croc_history::HistoryDirection::Send => "Remove all completed send history entries? Your source files will stay.",
            };
            match Self::show_history_confirm_modal(ctx, "Clear completed history", prompt, "Clear", busy) {
                Some(false) => self.history_clear_completed = None,
                Some(true) => {
                    let outcome = match direction {
                        croc_history::HistoryDirection::Receive => croc_history::clear_completed_receive(&directory),
                        croc_history::HistoryDirection::Send => croc_history::clear_completed_send(&send_directory),
                    };
                    match outcome {
                        Err(error) => self.show_toast(error.to_string(), ERROR),
                        Ok(_) => {
                            self.history_clear_completed = None;
                            if direction == croc_history::HistoryDirection::Receive {
                                self.history_view_text = None;
                                self.history_text_copied_until = None;
                            }
                            self.invalidate_history_cache();
                        }
                    }
                }
                None => {}
            }
        }
        if let Some(entry) = self.history_send_discard.clone() {
            match Self::show_history_confirm_modal(
                ctx,
                "Remove send record",
                "Remove this send history entry? Your source files will stay.",
                "Remove",
                busy,
            ) {
                Some(false) => self.history_send_discard = None,
                Some(true) => match croc_history::discard_send(&send_directory, &entry.id) {
                    Err(error) => self.show_toast(error.to_string(), ERROR),
                    Ok(()) => {
                        self.history_send_discard = None;
                        self.invalidate_history_cache();
                    }
                },
                None => {}
            }
        }
    }

    fn history_clear_completed_button(ui: &mut egui::Ui, busy: bool, has_completed: bool) -> bool {
        if !has_completed {
            return false;
        }
        let clicked = ui
            .add_enabled_ui(!busy, |ui| ui.button("Clear completed").clicked())
            .inner;
        ui.add_space(4.0);
        clicked
    }

    fn history_metadata_label(
        ui: &mut egui::Ui,
        p: Palette,
        at: Option<u64>,
        elapsed_ms: Option<u64>,
        route: Option<CrocRoute>,
    ) {
        let meta = Self::format_history_metadata(at, elapsed_ms, route);
        if !meta.is_empty() {
            ui.label(RichText::new(meta).color(p.text_muted).size(11.5));
        }
    }

    fn history_empty_state_card(
        ui: &mut egui::Ui,
        is_empty: bool,
        any_matching: bool,
        empty_msg: &str,
        no_match_msg: &str,
    ) {
        if is_empty {
            card_frame(ui, |ui| { ui.label(empty_msg); });
        } else if !any_matching {
            card_frame(ui, |ui| { ui.label(no_match_msg); });
        }
    }

    fn show_history_confirm_modal(
        ctx: &egui::Context,
        title: &str,
        prompt: &str,
        confirm_label: &str,
        busy: bool,
    ) -> Option<bool> {
        let mut choice = None;
        egui::Window::new(title).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(prompt);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
                if ui.add_enabled(!busy, egui::Button::new(confirm_label)).clicked() {
                    choice = Some(true);
                }
            });
        });
        choice
    }

    fn show_home(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("DataBeam")
                    .size(28.0)
                    .color(p.text_primary)
                    .strong(),
            );
            ui.label(
                RichText::new("Drag & drop files to start")
                    .size(11.0)
                    .color(p.text_muted)
                    .italics(),
            );
            ui.add_space(16.0);
        });

        ui.horizontal(|ui| {
            ui.label(RichText::new("🔧").size(15.0));
            let heading = ui.label(RichText::new("Engine").size(14.0).color(p.text_primary).strong());
            let height = heading.rect.height();
            let button = egui::Button::new(RichText::new("i").size(12.0).strong())
                .small()
                .frame(false)
                .min_size(Vec2::splat(height));
            let info = ui.add(button).on_hover_text("About transfer engines");
            if info.clicked() {
                self.engine_info_open = !self.engine_info_open;
            }
            let stroke = ui.style().interact(&info).fg_stroke;
            ui.painter().circle_stroke(info.rect.center(), (height - stroke.width) * 0.5, stroke);
        });
        ui.add_space(4.0);

        let croc_status = self
            .tool_statuses
            .iter()
            .find(|s| s.tool == Tool::Croc)
            .cloned();
        let sendme_status = self
            .tool_statuses
            .iter()
            .find(|s| s.tool == Tool::Sendme)
            .cloned();

        let locked = self.transfer_state == TransferState::Running;
        ui.add_enabled_ui(!locked, |ui| {
            if let Some(croc) = &croc_status {
                if tool_card(
                    ui, "Croc", "Fast relay · Low disk · Text & web", croc.available,
                    croc.version.as_deref(), CROC_COLOR, self.selected_tool == SelectedTool::Croc,
                ).clicked() && croc.available {
                    self.switch_tool(SelectedTool::Croc);
                }
            }
            ui.add_space(6.0);
            if let Some(sendme) = &sendme_status {
                let selected = matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme);
                let summary = if self.selected_tool == SelectedTool::EazySendme {
                    "Short code + Sendme transfer"
                } else {
                    "Best direct & roaming · Broadcast"
                };
                if tool_card(
                    ui, "Sendme", summary, sendme.available,
                    sendme.version.as_deref(), SENDME_COLOR, selected,
                ).clicked() && sendme.available && !selected {
                    let croc_available = croc_status.as_ref().is_some_and(|status| status.available);
                    self.switch_tool(if croc_available { SelectedTool::EazySendme } else { SelectedTool::Sendme });
                }
                if selected {
                    self.show_sendme_modes(ui, locked);
                }
            }
        });

        // Live croc self-update status (first check on open, then every 6h).
        // The Croc engine card above re-reads `tool_statuses` each frame, so
        // the version there refreshes automatically after an update.
        if let Some(line) = self.croc_update_status_line() {
            ui.add_space(6.0);
            ui.label(RichText::new(line).size(11.0).color(p.text_muted).italics());
        }

        ui.add_space(12.0);
        section_header(ui, "🚀", "Quick Actions");
        ui.add_space(4.0);

        ui.columns(2, |columns| {
            for (column, (label, view)) in columns.iter_mut().zip([
                ("Send", AppView::Send),
                ("Receive", AppView::Receive),
            ]) {
                let size = Vec2::new(column.available_width(), 38.0);
                if accent_button_sized(column, label, ACCENT_BLUE, size).clicked() {
                    self.view = view;
                }
            }
        });
        ui.add_space(4.0);

        let croc_available = croc_status.is_some_and(|status| status.available);
        let sendme_available = sendme_status.is_some_and(|status| status.available);
        let shortcut = |ui: &mut egui::Ui, label: &str, available: bool| {
            let size = Vec2::new(ui.available_width(), 34.0);
            ui.add_enabled(!locked && available, egui::Button::new(label).min_size(size).wrap())
        };
        ui.columns(2, |columns| {
            let croc = &mut columns[0];
            for (label, text_mode) in [("Croc files", false), ("Croc text", true)] {
                if shortcut(croc, label, croc_available).clicked() {
                    if self.selected_tool != SelectedTool::Croc || self.croc_browser_send || self.croc_text_mode != text_mode {
                        self.clear_send_sas_resume_token();
                    }
                    self.switch_tool(SelectedTool::Croc);
                    self.croc_browser_send = false;
                    self.croc_text_mode = text_mode;
                    self.view = AppView::Send;
                }
            }
            if shortcut(croc, "Send to browser", croc_available).clicked() {
                self.clear_send_sas_resume_token();
                self.switch_tool(SelectedTool::Croc);
                self.reset_transfer();
                self.croc_text_mode = false;
                self.croc_browser_send = true;
                self.view = AppView::Send;
            }

            let sendme = &mut columns[1];
            if shortcut(sendme, "EasySendMe", croc_available && sendme_available)
                .on_hover_text("Send files with a short code")
                .clicked()
            {
                self.switch_tool(SelectedTool::EazySendme);
                self.reset_transfer();
                self.view = AppView::Send;
            }
            if shortcut(sendme, "Sendme Broadcast", sendme_available).clicked() {
                self.switch_tool(SelectedTool::Sendme);
                self.sendme_one_shot = false;
                self.mark_settings_dirty();
                self.view = AppView::Send;
            }
        });
    }

    fn show_croc_send_setup(&mut self, ui: &mut egui::Ui, send_locked: bool) {
        let p = Palette::for_ui(ui);
        let accent = self.engine_color();
        card_frame(ui, |ui| {
            ui.label(
                RichText::new("1) Choose payload")
                    .color(p.text_primary)
                    .strong()
                    .size(12.0),
            );
            ui.add_space(4.0);
            ui.add_enabled_ui(!send_locked, |ui| {
                ui.horizontal(|ui| {
                    let file_mode = !self.croc_text_mode;
                    let file_color = if file_mode {
                        accent
                    } else {
                        p.bg_button_muted
                    };
                    if accent_button_sized(ui, "Files/Folders", file_color, Vec2::new(110.0, 24.0))
                        .clicked()
                    {
                        if self.croc_text_mode {
                            self.clear_send_sas_resume_token();
                        }
                        self.croc_text_mode = false;
                    }
                    let text_color = if self.croc_text_mode {
                        accent
                    } else {
                        p.bg_button_muted
                    };
                    if accent_button_sized(ui, "Text", text_color, Vec2::new(64.0, 24.0)).clicked()
                    {
                        if self.send_items.is_empty() {
                            if !self.croc_text_mode {
                                self.clear_send_sas_resume_token();
                            }
                            self.croc_text_mode = true;
                        } else {
                            self.show_toast(
                                "Clear files/folders first to switch to text mode".to_string(),
                                WARNING,
                            );
                        }
                    }
                });
                if self.croc_text_mode {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Text to send").color(p.text_secondary).size(11.0));
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                            if !self.croc_text_value.is_empty()
                                && ui.small_button("×").on_hover_text("Clear text").clicked()
                            {
                                self.croc_text_value.clear();
                                self.clear_send_sas_resume_token();
                            }
                            if ui.add(
                                egui::TextEdit::multiline(&mut self.croc_text_value)
                                    .id(egui::Id::new("croc_text_payload_input"))
                                    .desired_rows(3)
                                    .desired_width(ui.available_width())
                                    .hint_text("Enter text payload"),
                            ).changed() {
                                self.clear_send_sas_resume_token();
                            }
                        });
                    });
                } else {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Add files/folders in the item list below.")
                            .size(10.5)
                            .color(p.text_muted),
                    );
                }
            });
        });
        ui.add_space(6.0);

        card_frame(ui, |ui| {
            ui.label(
                RichText::new("2) Choose code mode")
                    .color(p.text_primary)
                    .strong()
                    .size(12.0),
            );
            ui.add_space(4.0);
            ui.add_enabled_ui(!send_locked, |ui| {
                if self.croc_browser_send {
                    ui.label(RichText::new("Browser link (fastest relay)").strong().size(11.5).color(p.text_primary));
                    ui.label(
                        RichText::new("Custom codes are disabled in Send to browser so the link uses your fastest relay reliably.")
                            .size(10.5)
                            .color(p.text_muted),
                    );
                } else {
                    let prev_custom = self.croc_use_custom_code;
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.croc_use_custom_code, false, "Random code");
                        ui.radio_value(&mut self.croc_use_custom_code, true, "Custom code");
                    });
                    if self.croc_use_custom_code != prev_custom {
                        self.clear_send_sas_resume_token();
                    }

                    if self.croc_use_custom_code
                        && !prev_custom
                        && self.croc_custom_code.trim().is_empty()
                    {
                        if let Some(latest) = self.croc_recent_codes.first() {
                            self.croc_custom_code = latest.clone();
                        }
                    }

                    if self.croc_use_custom_code {
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Custom code")
                                    .color(p.text_secondary)
                                    .size(11.0),
                            );
                            if ui.add(
                                egui::TextEdit::singleline(&mut self.croc_custom_code)
                                    .id(egui::Id::new("croc_custom_code_input"))
                                    .desired_width(220.0)
                                    .hint_text("At least 7 characters"),
                            ).changed() {
                                self.clear_send_sas_resume_token();
                            }
                            if !self.croc_custom_code.is_empty()
                                && ui.small_button("×").on_hover_text("Clear code").clicked()
                            {
                                self.croc_custom_code.clear();
                                self.clear_send_sas_resume_token();
                            }
                        });
                        let custom_len = self.croc_custom_code.trim().chars().count();
                        if custom_len > 0 && custom_len <= 6 {
                            ui.label(
                                RichText::new("Custom code must be at least 7 characters.")
                                    .size(10.0)
                                    .color(p.warning_text),
                            );
                        }

                        match show_recent_codes_ui(
                            ui,
                            egui::Id::new("croc_send_recent"),
                            "Select recent",
                            &self.croc_recent_codes,
                            true,
                        ) {
                            Some(RecentCodeAction::Pick(code)) => {
                                if self.croc_custom_code != code {
                                    self.clear_send_sas_resume_token();
                                    self.croc_custom_code = code;
                                }
                            }
                            Some(RecentCodeAction::Clear) => {
                                self.croc_recent_codes.clear();
                                self.mark_settings_dirty();
                            }
                            None => {}
                        }

                        ui.label(
                            RichText::new("At least 7 characters; cannot end with esm.")
                                .size(10.0)
                                .color(p.text_muted),
                        );
                    }
                }
                ui.add_space(4.0);
                self.render_sas_verify_checkbox(ui, true, !self.croc_browser_send);
                if !self.croc_browser_send {
                    self.show_custom_relay_active_row(ui, 6.0, 2.0);
                }
            });
        });
    }

    fn show_custom_relay_active_row(&mut self, ui: &mut egui::Ui, top_space: f32, bottom_space: f32) {
        let Some(active_relay) = self.custom_croc_relay() else {
            return;
        };
        let p = Palette::for_ui(ui);
        let accent = self.engine_color();
        let can_turn_off = self.transfer_state != TransferState::Running;
        if top_space > 0.0 {
            ui.add_space(top_space);
        }
        let mut turn_off = false;
        egui::Frame::NONE
            .fill(p.bg_card_hover)
            .stroke(egui::Stroke::new(1.0, p.border_subtle))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.2, accent);
                    ui.label(
                        RichText::new("Custom relay")
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.label(
                        RichText::new(active_relay)
                            .size(11.5)
                            .monospace()
                            .color(p.text_primary),
                    );
                    ui.spacing_mut().button_padding = egui::vec2(9.0, 3.0);
                    let hover = if can_turn_off {
                        "Use public relays from the next transfer on"
                    } else {
                        "Finish the current transfer to change relays"
                    };
                    if ui
                        .add_enabled(
                            can_turn_off,
                            egui::Button::new(RichText::new("Turn off custom relay").size(11.0)),
                        )
                        .on_hover_text(hover)
                        .on_disabled_hover_text(hover)
                        .clicked()
                    {
                        turn_off = true;
                    }
                });
            });
        if turn_off {
            self.turn_off_custom_croc_relay();
        }
        if bottom_space > 0.0 {
            ui.add_space(bottom_space);
        }
    }

    fn show_sendme_blob_dir_setup(&mut self, ui: &mut egui::Ui, locked: bool) {
        let p = Palette::for_ui(ui);
        card_frame(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Blob Cache")
                        .color(p.text_primary)
                        .strong()
                        .size(13.0),
                );
                ui.label(
                    RichText::new(truncate_middle(&self.sendme_blob_dir_summary(), 46))
                        .color(p.text_muted)
                        .size(11.0),
                );
            });
            ui.add_space(4.0);
            ui.add_enabled_ui(!locked, |ui| {
                let mut changed = false;
                changed |= ui
                    .radio_value(
                        &mut self.sendme_blob_dir_mode,
                        SendmeBlobDirMode::DownloadDir,
                        "Use same folder as downloads (1x space)",
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        &mut self.sendme_blob_dir_mode,
                        SendmeBlobDirMode::SystemTemp,
                        "Use OS temp folder",
                    )
                    .changed();
                changed |= ui
                    .radio_value(
                        &mut self.sendme_blob_dir_mode,
                        SendmeBlobDirMode::Custom,
                        "Use custom folder",
                    )
                    .changed();

                if self.sendme_blob_dir_mode == SendmeBlobDirMode::Custom {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let custom_text = self
                            .sendme_blob_custom_dir
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| "Choose a folder".to_string());
                        ui.label(
                            RichText::new(truncate_middle(&custom_text, 40))
                                .color(p.text_muted)
                                .size(10.5),
                        );
                        if accent_button_sized(
                            ui,
                            "📂",
                            self.engine_color(),
                            Vec2::new(32.0, 22.0),
                        )
                        .clicked()
                        {
                            self.launch_picker(ui.ctx(), PickerRequest::SendmeBlobFolder);
                        }
                        if self.sendme_blob_custom_dir.is_some()
                            && accent_button_sized(
                                ui,
                                "×",
                                p.bg_clear_btn,
                                Vec2::new(24.0, 22.0),
                            )
                            .clicked()
                        {
                            self.sendme_blob_custom_dir = None;
                            self.sendme_blob_dir_mode = SendmeBlobDirMode::default();
                            changed = true;
                        }
                    });
                }

                if changed {
                    self.mark_settings_dirty();
                }
            });
            ui.label(
                RichText::new(
                    "Used for Sendme/EasySendMe staging. Receives using the downloads folder move files in place (~1x space) and fall back to OS temp if unsupported; sends use OS temp unless a Custom folder is chosen.",
                )
                .color(p.text_muted)
                .size(10.0),
            );
        });
    }

    fn show_send(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        if let Some(draft) = self.reopened_send.as_ref() {
            let mut restore = false;
            let mut clear = false;
            card_frame(ui, |ui| {
                ui.label(RichText::new("Sharing interrupted").strong());
                ui.label("DataBeam closed before the send finished.");
                if draft.text.is_some() {
                    ui.label("Text message");
                }
                for path in &draft.paths {
                    ui.label(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy());
                }
                ui.horizontal(|ui| {
                    restore = ui.button("Resend").clicked();
                    clear = ui.button("Clear transfer card").clicked();
                });
            });
            if let Some(draft) = restore.then(|| draft.clone()) {
                let allow_lan_croc = self.allows_offline_lan_croc(draft.tool, draft.browser);
                if self.ensure_online_for_transfer(allow_lan_croc) && self.restore_send_draft(draft) {
                    self.start_send_inner(false, true);
                }
            }
            if clear {
                self.clear_send_draft();
            }
            ui.add_space(8.0);
        }
        self.show_sendme_modes(ui, self.transfer_state == TransferState::Running);
        if self.selected_tool == SelectedTool::Croc && self.croc_browser_send {
            card_frame(ui, |ui| {
                ui.label(RichText::new("Share with a browser").strong().color(p.text_primary));
                ui.label(
                    RichText::new("Choose files or text below, start sending, then share the browser link or let the receiver scan the QR code.")
                        .size(12.0)
                        .color(p.text_secondary),
                );
            });
            ui.add_space(8.0);
        }
        section_header(ui, "📤", "Send");
        ui.add_space(4.0);
        let send_locked = self.transfer_state == TransferState::Running;
        let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        let croc_text_conflict = croc_text_mode && !self.send_items.is_empty();

        if self.selected_tool == SelectedTool::Croc {
            self.show_croc_send_setup(ui, send_locked);
            ui.add_space(6.0);
        }

        if self.selected_tool == SelectedTool::EazySendme {
            card_frame(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("EasySendMe code").color(p.text_primary).strong());
                });
                ui.add_space(4.0);
                ui.add_enabled_ui(!send_locked, |ui| {
                    let previous = self.eazysendme_random_code;
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.eazysendme_random_code, true, "Random code");
                        ui.radio_value(&mut self.eazysendme_random_code, false, "Custom code");
                    });
                    self.render_sas_verify_checkbox(ui, true, true);
                    if previous != self.eazysendme_random_code {
                        if !self.eazysendme_random_code
                            && self.eazysendme_custom_code.trim().is_empty()
                        {
                            if let Some(latest) = self.eazysendme_recent_codes.first() {
                                self.eazysendme_custom_code =
                                    strip_easy_sendme_wire_suffix(latest).to_owned();
                            }
                        }
                        self.mark_settings_dirty();
                    }
                    if self.eazysendme_random_code {
                        ui.label(RichText::new("A three-word code with an -esm suffix is generated when you send.").size(11.0).color(p.text_muted));
                        if let Some(RecentCodeAction::Pick(code)) = show_recent_codes_ui(
                            ui,
                            egui::Id::new("eazy_recent_codes"),
                            "Recent codes",
                            &self.eazysendme_recent_codes,
                            false,
                        ) {
                            self.eazysendme_random_code = false;
                            self.eazysendme_custom_code =
                                strip_easy_sendme_wire_suffix(&code).to_owned();
                            self.mark_settings_dirty();
                        }
                        return;
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Custom code")
                                .color(p.text_secondary)
                                .size(11.0),
                        );
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut self.eazysendme_custom_code)
                                    .id(egui::Id::new("eazysendme_custom_code_input"))
                                    .desired_width(176.0).hint_text("At least 7 characters"));
                                egui::Frame::new().fill(EAZYSENDME_COLOR).corner_radius(3.0)
                                    .inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
                                        ui.label(RichText::new("-esm").monospace().color(Color32::BLACK));
                                    });
                            });
                        });
                        if !self.eazysendme_custom_code.is_empty()
                            && ui.small_button("×").on_hover_text("Clear code").clicked()
                        {
                            self.eazysendme_custom_code.clear();
                        }
                    });
                    let custom_trimmed = self.eazysendme_custom_code.trim();
                    if !custom_trimmed.is_empty()
                        && easy_sendme_code(&new_easy_sendme_code(custom_trimmed)).is_none()
                    {
                        ui.label(
                            RichText::new("Custom code must be at least 7 characters with no spaces or URLs.")
                                .size(10.0)
                                .color(p.warning_text),
                        );
                    }

                    match show_recent_codes_ui(
                        ui,
                        egui::Id::new("eazy_recent_codes"),
                        "Recent codes",
                        &self.eazysendme_recent_codes,
                        true,
                    ) {
                        Some(RecentCodeAction::Pick(code)) => {
                            self.eazysendme_custom_code =
                                strip_easy_sendme_wire_suffix(&code).to_owned();
                        }
                        Some(RecentCodeAction::Clear) => {
                            self.eazysendme_recent_codes.clear();
                            self.mark_settings_dirty();
                        }
                        None => {}
                    }
                    ui.label(
                        RichText::new("At least 7 characters with no spaces or URLs.")
                            .size(10.0)
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(6.0);
        }

        // ── File list ──
        card_frame(ui, |ui| {
            if croc_text_conflict {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Text mode enabled: clear files/folders to send only text.")
                        .size(13.0).strong().color(p.warning_text));
                });
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Items")
                        .color(p.text_primary)
                        .strong()
                        .size(13.0),
                );
                if !self.send_items.is_empty() {
                    let n = self.send_items.len();
                    let total = self.total_size();
                    let total_text = if self.total_size_complete() {
                        format_file_size(total)
                    } else if total > 0 {
                        format!("{} (estimating…)", format_file_size(total))
                    } else {
                        "estimating…".to_string()
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} item{} — {}",
                            n,
                            if n == 1 { "" } else { "s" },
                            total_text
                        ))
                        .color(p.text_muted)
                        .size(11.0),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let accent = self.engine_color();
                    let picker_ready =
                        !self.picker_in_flight && self.animation_time >= self.picker_block_until;
                    let mut picker_used_this_frame = false;
                    // Add buttons specific to folders/files
                    if !send_locked
                        && !croc_text_mode
                        && picker_ready
                        && !picker_used_this_frame
                        && accent_button_sized(ui, "+ Folder", accent, Vec2::new(70.0, 22.0))
                            .clicked()
                    {
                        self.launch_picker(ui.ctx(), PickerRequest::SendFolder);
                        picker_used_this_frame = true;
                    }
                    if !send_locked
                        && !croc_text_mode
                        && picker_ready
                        && !picker_used_this_frame
                        && accent_button_sized(ui, "+ File", accent, Vec2::new(60.0, 22.0))
                            .clicked()
                    {
                        self.launch_picker(ui.ctx(), PickerRequest::SendFiles);
                    }
                    match self.send_items.is_empty() {
                        true => {} // No clear button if empty
                        false => {
                            if !send_locked
                                && accent_button_sized(
                                    ui,
                                    "Clear All",
                                    p.bg_clear_btn,
                                    Vec2::new(70.0, 22.0),
                                )
                                .clicked()
                            {
                                self.clear_all_send_payload();
                            }
                            ui.add_space(8.0);
                        }
                    }
                });
            });

            if self.send_items.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(20.0);
                    ui.label(RichText::new("📁").size(32.0).color(p.text_muted));
                    let message = if croc_text_mode {
                        RichText::new("Text mode enabled: file/folder selection is disabled")
                            .color(p.warning_text).strong()
                    } else {
                        RichText::new("Drag & drop files here").color(p.text_muted)
                    };
                    ui.label(message.size(14.0));
                    ui.add_space(20.0);
                });
            } else {
                ui.add_space(4.0);
                let mut to_remove = Vec::new();
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (i, item) in self.send_items.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let icon = if item.is_dir { "📂" } else { "📄" };
                                ui.label(RichText::new(icon).size(14.0));
                                let name = item
                                    .path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| item.path.to_string_lossy().to_string());
                                let display_name = truncate_middle(&name, 52);
                                ui.label(
                                    RichText::new(display_name).color(p.text_primary).size(13.0),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !send_locked && ui.small_button("×").clicked() {
                                            to_remove.push(i);
                                        }
                                        let size_label = if let Some(size) = item.size {
                                            format_file_size(size)
                                        } else if item.is_dir {
                                            "…".to_string()
                                        } else {
                                            "0 B".to_string()
                                        };
                                        ui.label(
                                            RichText::new(size_label).color(p.text_muted).size(11.0),
                                        );
                                    },
                                );
                            });
                        }
                    });
                for idx in to_remove.into_iter().rev() {
                    if self.transfer_state != TransferState::Idle {
                        self.reset_transfer();
                    }
                    self.send_items.remove(idx);
                    self.clear_send_sas_resume_token();
                }
            }
        });
        // Removing the old bottom buttons block entirely

        if self.selected_tool == SelectedTool::Sendme {
            ui.add_space(4.0);
            ui.add_enabled_ui(!send_locked, |ui| {
                if toggle_button_sized(
                    ui, if self.sendme_one_shot { "📡 Broadcast" } else { "📡 Broadcast On" },
                    !self.sendme_one_shot,
                    SENDME_COLOR, Vec2::new(130.0, 32.0),
                ).clicked() {
                    self.sendme_one_shot = !self.sendme_one_shot;
                    self.mark_settings_dirty();
                }
                if !self.sendme_one_shot {
                    ui.label(
                        RichText::new(
                            "Broadcast enabled: sender stays online and shows active transfers.",
                        )
                        .size(10.0)
                        .color(p.text_muted),
                    );
                }
            });
        } else if self.selected_tool == SelectedTool::EazySendme {
            self.eazysendme_auto_retry_checkbox(ui, send_locked);
        }

        ui.add_space(8.0);

        // ── Transfer action ──
        match &self.transfer_state {
            TransferState::Idle => {
                let (color, label) = match self.selected_tool {
                    SelectedTool::Croc => (
                        CROC_COLOR,
                        if croc_text_mode {
                            "🐊 Send Text".to_string()
                        } else {
                            format!(
                                "🐊 Send{}",
                                if self.send_items.len() > 1 {
                                    format!(" {} items", self.send_items.len())
                                } else {
                                    String::new()
                                }
                            )
                        },
                    ),
                    SelectedTool::Sendme => (
                        SENDME_COLOR,
                        format!(
                            "📡 Send{}",
                            if self.send_items.len() > 1 {
                                format!(" {} items", self.send_items.len())
                            } else {
                                String::new()
                            }
                        ),
                    ),
                    SelectedTool::EazySendme => (
                        EAZYSENDME_COLOR,
                        format!(
                            "⚡ EasySendMe{}",
                            if self.send_items.len() > 1 {
                                format!(" {} items", self.send_items.len())
                            } else {
                                String::new()
                            }
                        ),
                    ),
                };
                if croc_text_conflict {
                    ui.label(
                        RichText::new("Clear files/folders or disable text mode before sending.")
                            .size(10.5)
                            .color(p.error_text),
                    );
                }
                let enabled = if self.selected_tool == SelectedTool::EazySendme {
                    self.eazysendme_random_code
                        || self.eazysendme_custom_code.trim().is_empty()
                        || self.eazysendme_custom_code.trim().chars().count() >= 7
                } else {
                    true
                };

                ui.add_enabled_ui(enabled, |ui| {
                    if accent_button(ui, &label, color).clicked() {
                        self.start_send(false);
                    }
                });
                if !enabled && self.selected_tool == SelectedTool::EazySendme {
                    ui.label(
                        RichText::new("Code too short (min 7 chars)")
                            .color(p.error_text)
                            .size(10.0),
                    );
                }
            }
            TransferState::Running => {
                self.show_transfer_status(ui);
            }
            TransferState::Completed => {
                self.show_transfer_status(ui);
                ui.add_space(8.0);
                let accent = self.engine_color();
                if accent_button_sized(ui, "🆕 New Transfer", accent, Vec2::new(130.0, 32.0))
                    .clicked()
                {
                    self.reset_transfer();
                }
            }
            TransferState::Failed(_) => {
                self.show_transfer_status(ui);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let accent = self.engine_color();
                    if accent_button_sized(ui, "🔄 Retry", accent, Vec2::new(100.0, 32.0)).clicked()
                    {
                        self.retry_send(false);
                    }
                    if accent_button_sized(ui, "🆕 New", accent, Vec2::new(100.0, 32.0)).clicked()
                    {
                        self.clear_send_sas_resume_token();
                        self.reset_transfer();
                        self.send_items.clear();
                    }
                });
            }
        }
    }

    fn show_sendme_modes(&mut self, ui: &mut egui::Ui, locked: bool) {
        if !matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme) {
            return;
        }
        let p = Palette::for_ui(ui);
        let croc_available = self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available);
        ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (mode, label, color, available) in [
                    (SelectedTool::EazySendme, "EasySendMe", EAZYSENDME_COLOR, croc_available),
                    (SelectedTool::Sendme, "Ticket", SENDME_COLOR, true),
                ] {
                    let selected = self.selected_tool == mode;
                    let button = egui::Button::new(RichText::new(label).color(p.text_primary))
                        .min_size(Vec2::new(88.0, 28.0))
                        .selected(selected)
                        .fill(if selected { p.bg_card_hover } else { p.bg_card })
                        .stroke(egui::Stroke::new(1.0_f32, if selected { color } else { p.border_subtle }))
                        .corner_radius(BUTTON_ROUNDING);
                    if ui.add_enabled(available, button).clicked() {
                        self.switch_tool(mode);
                    }
                }
            });
        });
    }

    fn eazysendme_auto_retry_checkbox(&mut self, ui: &mut egui::Ui, locked: bool) {
        ui.add_space(4.0);
        ui.add_enabled_ui(!locked, |ui| {
            if ui
                .checkbox(
                    &mut self.eazysendme_auto_retry,
                    RichText::new("Auto-retry on failure").size(12.0),
                )
                .on_hover_text("Automatically retries connection failures up to 3 times (resets to enabled on launch).")
                .changed()
            {
                self.mark_settings_dirty();
            }
        });
    }

    fn show_receive(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        section_header(ui, "📥", "Receive");
        self.show_sendme_modes(ui, self.transfer_state == TransferState::Running);
        ui.add_space(4.0);

        // ── Code input ──
        card_frame(ui, |ui| {
            let (label, hint) = match self.selected_tool {
                SelectedTool::Croc | SelectedTool::EazySendme => {
                    ("Code Phrase", "e.g. 1234-ocean-monkey")
                }
                SelectedTool::Sendme => ("Ticket", "paste ticket here"),
            };
            ui.label(RichText::new(label).color(p.text_primary).strong().size(13.0));
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let running = self.transfer_state == TransferState::Running || self.transfer_state == TransferState::Completed;
                    if !self.receive_code.is_empty()
                        && ui.add_enabled(!running, egui::Button::new("×").small()).on_hover_text("Clear code").clicked()
                    {
                        self.receive_code.clear();
                    }
                    ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut self.receive_code)
                            .id(egui::Id::new("receive_code_input"))
                            .hint_text(hint)
                            .desired_width(ui.available_width())
                            .font(egui::FontId::new(13.0, egui::FontFamily::Monospace)),
                    );
                });
            });

            // Recent codes kept separate for Croc vs EazySendme receivers
            let receive_recent = match self.selected_tool {
                SelectedTool::Croc => Some(("croc_receive_recent", &mut self.croc_receive_recent_codes)),
                SelectedTool::EazySendme => Some(("eazysendme_receive_recent", &mut self.eazysendme_receive_recent_codes)),
                SelectedTool::Sendme => None,
            };
            if let Some((recent_id, recent_list)) = receive_recent {
                let receive_running = self.transfer_state == TransferState::Running;
                match ui
                    .add_enabled_ui(!receive_running, |ui| {
                        show_recent_codes_ui(
                            ui,
                            egui::Id::new(recent_id),
                            "Recent codes",
                            recent_list,
                            true,
                        )
                    })
                    .inner
                {
                    Some(RecentCodeAction::Pick(code)) => self.receive_code = code,
                    Some(RecentCodeAction::Clear) => {
                        recent_list.clear();
                        self.mark_settings_dirty();
                    }
                    None => {}
                }
            }

            if self.selected_tool == SelectedTool::Croc {
                self.show_custom_relay_active_row(ui, 6.0, 4.0);
            }
            ui.add_space(3.0);
            if self.selected_tool == SelectedTool::EazySendme {
                let code_key = self.easy_receive_code().to_owned();
                let (icon, msg, color) = if !code_key.is_empty() {
                    let active_ticket = self.eazysendme_ticket.clone();
                    let active_code = self.transfer_code.as_deref().unwrap_or("").trim();
                    let is_active = code_key == active_code;

                    let ticket_to_check = if is_active && active_ticket.is_some() {
                        active_ticket
                    } else {
                        self.eazysendme_code_ticket_map.get(&code_key).map(|e| e.ticket.clone())
                    };

                    if let Some(tick) = ticket_to_check {
                        let blob_dir = self.effective_sendme_blob_dir();
                        let disk_size = match &self.cached_blob_dir_size {
                            Some((cached_tick, cached_dir, cached_size, loaded_at))
                                if cached_tick == &tick
                                    && cached_dir == &blob_dir
                                    && loaded_at.elapsed() < std::time::Duration::from_secs(2) =>
                            {
                                *cached_size
                            }
                            _ => {
                                let size = crate::backend::get_sendme_blob_directory_size(
                                    &tick,
                                    blob_dir.as_deref(),
                                );
                                self.cached_blob_dir_size =
                                    Some((tick, blob_dir, size, Instant::now()));
                                size
                            }
                        };
                        if disk_size > 0 {
                            (
                                true,
                                "Saved download found. Receive will continue with the saved ticket.",
                                p.success_text,
                            )
                        } else {
                            (
                                false,
                                "Receive will try the saved ticket.",
                                p.text_muted,
                            )
                        }
                    } else {
                        (false, "No local cache for this code", p.text_muted)
                    }
                } else {
                    (false, "No code entered", p.text_muted)
                };
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    let center = rect.center();
                    if icon {
                        ui.painter().circle_filled(center, 3.0, color);
                    } else {
                        ui.painter()
                            .circle_stroke(center, 3.0, egui::Stroke::new(1.0_f32, color));
                    }
                    ui.add_space(2.0);
                    ui.label(RichText::new(msg).color(color).size(10.0));
                });
            } else if self.selected_tool == SelectedTool::Croc {
                ui.label(RichText::new("Resume interrupted downloads from Transfer history (or re-enter the code to resume matching partial files).")
                    .color(p.text_muted).size(10.0));
            } else {
                ui.label(
                    RichText::new("Interrupted downloads can be resumed by running Receive again.")
                        .color(p.text_muted)
                        .size(10.0),
                );
            }
            if matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme) {
                let locked = self.transfer_state == TransferState::Running;
                ui.add_space(3.0);
                self.render_sas_verify_checkbox(ui, false, !locked);
            }
        });

        ui.add_space(6.0);

        // ── Output dir ──
        card_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Save to")
                        .color(p.text_primary)
                        .strong()
                        .size(13.0),
                );
                let draft = self.native_receive_draft.as_ref().filter(|entry| match self.selected_tool {
                    SelectedTool::Sendme => entry.ticket.as_deref() == Some(self.receive_code.trim()),
                    SelectedTool::EazySendme => entry.code.as_deref() == Some(self.easy_receive_code()),
                    SelectedTool::Croc => false,
                });
                let has_draft = draft.is_some();
                let folder = draft.map(|entry| entry.destination.clone())
                    .or_else(|| self.receive_output_dir.clone())
                    .or_else(|| (self.selected_tool != SelectedTool::Croc).then(Self::cached_download_dir).flatten());
                let dir_text = folder.as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Current directory".into());
                ui.label(
                    RichText::new(truncate_middle(&dir_text, 46))
                        .color(p.text_muted)
                        .size(11.0),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(dir) = folder.or_else(|| self.effective_receive_folder()) {
                        if accent_button_sized(ui, "↗", self.engine_color(), Vec2::new(24.0, 22.0))
                            .clicked()
                        {
                            let _ = open::that(&dir);
                        }
                    }
                    let receive_running = self.transfer_state == TransferState::Running;
                    if ui
                        .add_enabled_ui(!receive_running, |ui| {
                            accent_button_sized(ui, "📂", self.engine_color(), Vec2::new(32.0, 22.0))
                        })
                        .inner
                        .clicked()
                    {
                        self.launch_picker(ui.ctx(), PickerRequest::ReceiveFolder);
                    }
                    if (has_draft || self.receive_output_dir.is_some())
                        && ui
                            .add_enabled_ui(!receive_running, |ui| {
                                accent_button_sized(
                                    ui,
                                    "×",
                                    p.bg_clear_btn,
                                    Vec2::new(24.0, 22.0),
                                )
                            })
                            .inner
                            .clicked()
                    {
                        self.native_receive_draft = None;
                        self.receive_output_dir = None;
                        self.mark_settings_dirty();
                    }
                });
            });
        });
        if self.selected_tool == SelectedTool::Croc && self.croc_received_text.is_some() {
            ui.add_space(6.0);
            let copied = self.croc_text_copied_until.is_some_and(|until| self.animation_time < until);
            let actions = received_text_card(ui, self.croc_received_text.as_deref().unwrap(),
                copied, true, 260.0, "croc_text_inline");
            if actions.copied {
                self.croc_text_copied_until = Some(self.animation_time + 2.0);
                self.show_toast("Text copied".to_string(), SUCCESS);
            }
            if actions.expand { self.croc_text_popup_open = true; }
        }

        if self.selected_tool == SelectedTool::EazySendme {
            let receive_locked = !matches!(
                self.transfer_state,
                TransferState::Idle | TransferState::Failed(_) | TransferState::Completed
            );
            self.eazysendme_auto_retry_checkbox(ui, receive_locked);
        }

        ui.add_space(8.0);

        match &self.transfer_state {
            TransferState::Idle => {
                let (color, label) = match self.selected_tool {
                    SelectedTool::Croc => (CROC_COLOR, "🐊 Receive"),
                    SelectedTool::Sendme => (SENDME_COLOR, "📡 Receive"),
                    SelectedTool::EazySendme => (EAZYSENDME_COLOR, "⚡ Receive"),
                };
                if accent_button(ui, label, color).clicked() {
                    self.start_receive(false);
                }
            }
            TransferState::Running => {
                self.show_transfer_status(ui);
            }
            TransferState::Completed => {
                self.show_transfer_status(ui);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if accent_button_sized(
                        ui,
                        "🆕 New Transfer",
                        self.engine_color(),
                        Vec2::new(130.0, 32.0),
                    )
                    .clicked()
                    {
                        self.reset_transfer();
                        self.receive_code.clear();
                    }
                    if let Some(dir) = self.native_receive_entry.as_ref()
                        .filter(|entry| entry.complete).map(|entry| entry.location().to_path_buf())
                        .or_else(|| self.effective_receive_folder()) {
                        if accent_button_sized(
                            ui,
                            "📂 Open Folder",
                            self.engine_color(),
                            Vec2::new(100.0, 32.0),
                        )
                        .clicked()
                        {
                            let _ = open::that(&dir);
                        }
                    }
                });
            }
            TransferState::Failed(_) => {
                self.show_transfer_status(ui);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if accent_button_sized(ui, "🆕 New", self.engine_color(), Vec2::new(100.0, 32.0))
                        .clicked()
                    {
                        self.reset_transfer();
                        self.receive_code.clear();
                    }
                    if self.selected_tool != SelectedTool::Croc {
                        let fresh_ticket = matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_));
                        let (label, width) = if fresh_ticket { ("Get fresh ticket", 130.0) } else { ("🔄 Retry", 100.0) };
                        if accent_button_sized(ui, label, self.engine_color(), Vec2::new(width, 32.0)).clicked() {
                            self.retry_receive(false);
                        }
                    }
                });
            }
        }
    }

    fn show_transfer_status(&mut self, ui: &mut egui::Ui) {
        let mut wants_show_qr = false;
        let mut wants_sendme = false;
        let mut wants_croc = false;

        let p = Palette::for_ui(ui);
        card_frame(ui, |ui| {
            match &self.transfer_state {
                TransferState::Idle => {}
                TransferState::Running => {
                    let accent = self.engine_color();
                    let sendme_serve_mode = self.selected_tool == SelectedTool::Sendme
                        && self.view == AppView::Send
                        && !self.sendme_one_shot;
                    let effective_progress = self.effective_progress();
                    let total = self.transfer_total_bytes.unwrap_or(0);
                    let mut done = self.transfer_done_bytes.unwrap_or(0);
                    if self.selected_tool == SelectedTool::Croc
                        && self.croc_file_progress.is_some()
                        && total > 0
                        && self.transfer_done_bytes.is_none()
                    {
                        done = ((effective_progress as f64) * total as f64) as u64;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let phase = (self.animation_time * 3.0) as usize % 4;
                        ui.label(
                            RichText::new(["◐", "◓", "◑", "◒"][phase])
                                .color(accent)
                                .monospace(),
                        );

                        let status_text = match self.transfer_phase {
                            _ if self.ticket_verification_deadline.is_some() => "Checking if ticket is valid…",
                            TransferPhase::Preparing => if self.croc_status_detail.is_empty() { "Preparing…" } else { self.croc_status_detail },
                            TransferPhase::WaitingForReceiver => {
                                if sendme_serve_mode {
                                    "Broadcast mode: waiting for receivers…"
                                } else {
                                    "Waiting for receiver…"
                                }
                            }
                            TransferPhase::Transferring => {
                                if self.view == AppView::Receive {
                                    if effective_progress >= 0.999 {
                                        "Building and verifying content…"
                                    } else {
                                        "Downloading…"
                                    }
                                } else {
                                    if sendme_serve_mode {
                                        "Broadcast mode active…"
                                    } else {
                                        "Uploading on sender…"
                                    }
                                }
                            }
                            TransferPhase::EazySharingTicket => "Sharing ticket via Croc…",
                            TransferPhase::EazyWaitingForPeer => "Waiting for peer (Sendme)…",
                        };
                        ui.label(RichText::new(status_text).color(accent).strong().size(13.0));

                        if let Some(start) = self.transfer_start_time {
                            let e = self.animation_time - start;
                            ui.label(
                                RichText::new(format_mm_ss(e))
                                    .color(p.text_muted)
                                    .size(11.0),
                            );
                        }
                        Self::render_transfer_route_labels(
                            ui,
                            p,
                            self.sendme_route,
                            self.selected_tool,
                            self.croc_route,
                            false,
                        );
                        if let Some(peer_badge) = self.peer_vpn_status_badge() {
                            status_badge(ui, &peer_badge, WARNING);
                        }
                    });
                    if matches!(
                        self.transfer_phase,
                        TransferPhase::Preparing | TransferPhase::WaitingForReceiver
                    ) {
                        if let Some(notice) = &self.croc_custom_relay_notice {
                            ui.label(RichText::new(notice).color(p.text_secondary).size(11.0));
                        }
                    }
                    if self.ticket_verification_deadline.is_some() && !self.ticket_verification_status.is_empty() {
                        ui.label(RichText::new(self.ticket_verification_status).color(p.text_secondary).size(12.0));
                    }
                    ui.add_space(4.0);

                    let preparation_panel = self.build_preparation_panel_data();
                    if let Some(panel) = &preparation_panel {
                        croc_progress_panel(ui, panel, accent);
                    }
                    if !sendme_serve_mode && preparation_panel.is_none() {
                        let panel_active = self.transfer_phase == TransferPhase::Transferring
                            && matches!(
                                self.selected_tool,
                                SelectedTool::Croc | SelectedTool::Sendme | SelectedTool::EazySendme
                            );
                        if panel_active {
                            let panel = if self.selected_tool == SelectedTool::Croc {
                                self.build_croc_panel_data(
                                    effective_progress,
                                    done,
                                    total,
                                )
                            } else {
                                self.build_sendme_panel_data(
                                    effective_progress,
                                    done,
                                    total,
                                )
                            };
                            croc_progress_panel(ui, &panel, accent);
                        } else if self.transfer_phase == TransferPhase::Transferring {
                            animated_progress_bar(ui, effective_progress, accent);
                        } else {
                            pulsing_progress_bar(ui, self.animation_time, accent);
                        }
                        let pct_text = format!("{:>5.1}%", effective_progress * 100.0);
                        if !panel_active {
                            ui.horizontal_wrapped(|ui| match self.transfer_phase {
                            TransferPhase::Preparing
                            | TransferPhase::EazySharingTicket
                            | TransferPhase::EazyWaitingForPeer
                            | TransferPhase::WaitingForReceiver => {
                                let label = match self.transfer_phase {
                                    TransferPhase::EazySharingTicket => "Sharing ticket via Croc…",
                                    TransferPhase::EazyWaitingForPeer => "Waiting for peer (Sendme)…",
                                    TransferPhase::WaitingForReceiver => "Waiting for receiver…",
                                    _ if !self.croc_status_detail.is_empty() => self.croc_status_detail,
                                    _ => "Preparing…",
                                };
                                ui.label(RichText::new(label).size(10.0).color(p.text_secondary));
                                if total > 0 {
                                    ui.label(
                                        RichText::new(format!("Total: {:>9}", format_file_size(total)))
                                            .size(10.0)
                                            .color(p.text_muted)
                                            .monospace(),
                                    );
                                }
                            }
                            TransferPhase::Transferring => {
                                let is_send_view = self.view == AppView::Send;
                                let progress_label = if is_send_view {
                                    format!("Upload progress (sender): {}", pct_text)
                                } else {
                                    format!("Download progress: {}", pct_text)
                                };
                                ui.label(
                                    RichText::new(progress_label)
                                        .size(10.0)
                                        .color(p.text_secondary)
                                        .monospace(),
                                );
                                Self::render_transfer_data_and_speed(
                                    ui,
                                    p,
                                    is_send_view,
                                    done,
                                    total,
                                    self.transfer_speed_bps,
                                    false,
                                );
                                let files_progress = match self.selected_tool {
                                    SelectedTool::Croc => self.croc_file_progress,
                                    SelectedTool::Sendme => self.sendme_total_items.map(|total_files| {
                                        let done_files = ((effective_progress * total_files as f32).round() as u64).min(total_files);
                                        (done_files, total_files)
                                    }),
                                    SelectedTool::EazySendme => None,
                                };
                                if let Some((done_files, total_files)) = files_progress {
                                    ui.label(
                                        RichText::new(format!("Files: {done_files}/{total_files}"))
                                            .size(10.0)
                                            .color(p.text_muted),
                                    );
                                }
                            }
                        });
                        }
                    } else if sendme_serve_mode {
                        let active = self.sendme_active_transfers;
                        let transfer_word = if active == 1 { "transfer" } else { "transfers" };
                        let status_line = match self.transfer_phase {
                            TransferPhase::Preparing => "Preparing broadcast session...",
                            TransferPhase::Transferring if active > 0 => "Broadcast mode active",
                            _ => "Broadcast mode waiting for receivers...",
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(status_line).size(10.0).color(p.text_secondary));
                            ui.label(
                                RichText::new(format!("{} {} in progress", active, transfer_word))
                                    .size(10.0)
                                    .color(p.text_muted),
                            );
                            if total > 0 {
                                ui.label(
                                    RichText::new(format!("Payload: {}", format_file_size(total)))
                                        .size(10.0)
                                        .color(p.text_muted),
                                );
                            }
                        });
                    }
                    ui.add_space(6.0);
                    // Cancel removed – use Top Bar Stop button for consistency.
                }
                TransferState::Completed => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("✅").size(14.0));
                        ui.label(RichText::new("Complete").color(p.success_text).strong().size(13.0));
                        if let Some(e) = self.transfer_elapsed_secs() {
                            ui.label(
                                RichText::new(format_mm_ss(e))
                                    .color(p.text_muted)
                                    .size(11.0),
                            );
                        }
                    });
                    let done = self.transfer_done_bytes.unwrap_or(0);
                    let total = self.transfer_total_bytes.unwrap_or(0);
                    let is_send_view = self.view == AppView::Send;
                    // Show the whole-transfer average (bytes / elapsed) like
                    // getcroc's Rate; the last live sample is a wire burst and
                    // wildly overstates real throughput.
                    let speed = self
                        .average_transfer_speed_bps()
                        .or(self.transfer_speed_bps);
                    ui.horizontal_wrapped(|ui| {
                        Self::render_transfer_data_and_speed(
                            ui,
                            p,
                            is_send_view,
                            done,
                            total,
                            speed,
                            true,
                        );
                        // Elapsed wall time next to the speed, same value as
                        // the header above (payload start if known, else send
                        // start, through completion).
                        if let Some(e) = self.transfer_elapsed_secs() {
                            ui.label(
                                RichText::new(format!("Elapsed: {}", format_mm_ss(e)))
                                .size(10.0)
                                .color(p.text_muted)
                                .monospace(),
                            );
                        }
                        Self::render_transfer_route_labels(
                            ui,
                            p,
                            self.sendme_route,
                            self.selected_tool,
                            self.croc_route,
                            true,
                        );
                        if let Some(peer_badge) = self.peer_vpn_status_badge() {
                            status_badge(ui, &peer_badge, WARNING);
                        }
                    });
                }
                TransferState::Failed(e) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("❌").size(14.0));
                        ui.label(RichText::new(e).color(p.error_text).size(12.0));
                        // NOTE: failure-path elapsed is shown here for consistency;
                        // the original request was the Elapsed label in the
                        // Completed body row next to Avg speed.
                        if let Some(e) = self.transfer_elapsed_secs() {
                            ui.label(
                                RichText::new(format_mm_ss(e))
                                    .color(p.text_muted)
                                    .size(11.0),
                            );
                        }
                        if let Some(peer_badge) = self.peer_vpn_status_badge() {
                            status_badge(ui, &peer_badge, WARNING);
                        }
                    });
                }
            }

            if let Some(message) = &self.croc_relay_notice {
                ui.add_space(6.0);
                ui.label(RichText::new(message).color(p.warning_text).size(12.0));
                if self.croc_suggest_sendme && ui.button("Use Sendme instead").clicked() { wants_sendme = true; }
            }
            if self.sendme_suggest_croc
                && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
                && ui.button("Use Croc instead").clicked()
            {
                wants_croc = true;
            }
            // Code/ticket — only a sender shares a code. Receiving already knows it, so the
            // card (and its QR button) stays hidden for every engine while receiving, and a
            // Croc sender only shows it once past the Preparing phase.
            let show_code = self.transfer_code.is_some()
                && self.view != AppView::Receive
                && !(self.selected_tool == SelectedTool::Croc
                    && self.view == AppView::Send
                    && self.transfer_phase == TransferPhase::Preparing);
            if show_code {
                if let Some(code) = &self.transfer_code.clone() {
                    ui.add_space(6.0);
                    let (label, color) = match self.selected_tool {
                        SelectedTool::Croc => ("Share this code:", CROC_COLOR),
                        SelectedTool::Sendme => ("Share this ticket:", SENDME_COLOR),
                        SelectedTool::EazySendme => ("EasySendMe code:", EAZYSENDME_COLOR),
                    };
                    let browser_send = self.selected_tool == SelectedTool::Croc
                        && self.croc_browser_send
                        && self.active_transfer_is_send();
                    let browser_link = browser_send.then(|| {
                        qr_payload_for_transfer(
                            self.selected_tool,
                            true,
                            code,
                            self.vpn_detected,
                        )
                    });
                    let (display_label, display_value) = if let Some(link) = &browser_link {
                        ("Share this link:", link.as_str())
                    } else {
                        (label, code.as_str())
                    };
                    if widgets::code_display_with_copy(
                        ui,
                        display_label,
                        display_value,
                        color,
                        self.selected_tool == SelectedTool::EazySendme && self.view == AppView::Send,
                        !browser_send,
                    ) {
                        self.show_toast("Code copied".to_string(), SUCCESS);
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if accent_button_sized(ui, "🔳 Show QR", color, Vec2::new(100.0, 24.0))
                            .clicked()
                        {
                            wants_show_qr = true;
                        }
                        if let Some(link) = &browser_link {
                            self.copy_browser_link_button(ui, link, color);
                        }
                    });
                }
            }

            // Logs (collapsed)
            if !self.transfer_log.is_empty() {
                ui.add_space(6.0);
                if accent_button_sized(
                    ui,
                    "📋 Copy Log",
                    self.engine_color(),
                    Vec2::new(90.0, 22.0),
                )
                .clicked()
                {
                    let joined = self.transfer_log.join("\n");
                    self.copy_with_toast(ui.ctx(), joined, "Log copied");
                }
                let stick_bottom = self.transfer_state == TransferState::Running;
                egui::CollapsingHeader::new(RichText::new("Log").color(p.text_muted).size(10.0))
                    .default_open(false)
                    .show(ui, |ui| {
                        log_area(ui, &self.transfer_log, 120.0, stick_bottom);
                    });
            }
        });

        // Handle button actions (deferred because we can't borrow &mut self inside card_frame closure)
        let fallback = if wants_sendme {
            Some((
                SelectedTool::Sendme,
                "Sendme selected. Sender: share a new ticket. Receiver: paste the sender's ticket.",
            ))
        } else if wants_croc {
            Some((
                SelectedTool::Croc,
                "Croc selected. Ask the sender to share a Croc code instead.",
            ))
        } else {
            None
        };
        if let Some((target, toast)) = fallback {
            let keep_items = if self.view == AppView::Send
                && !(self.selected_tool == SelectedTool::Croc && self.croc_text_mode)
            {
                std::mem::take(&mut self.send_items)
            } else {
                Vec::new()
            };
            self.reset_transfer();
            self.switch_tool(target);
            if !keep_items.is_empty() {
                self.send_items = keep_items;
                if target == SelectedTool::Croc {
                    self.croc_text_mode = false;
                }
            }
            if self.view == AppView::Receive {
                self.receive_code.clear();
            }
            self.show_toast(toast.into(), WARNING);
        }
        if wants_show_qr {
            self.croc_qr_popup_open = true;
        }
    }

    fn settings_enum_combo<T: Copy + PartialEq + 'static>(
        ui: &mut egui::Ui,
        label: &str,
        variants: &[T],
        value: &mut T,
        variant_label: fn(T) -> &'static str,
        hover: &str,
    ) -> bool {
        let previous = *value;
        egui::ComboBox::from_label(label)
            .selected_text(variant_label(previous))
            .show_ui(ui, |ui| {
                for &item in variants {
                    ui.selectable_value(value, item, variant_label(item));
                }
            })
            .response
            .on_hover_text(hover);
        previous != *value
    }

    fn settings_checkbox(
        ui: &mut egui::Ui,
        value: &mut bool,
        label: &str,
        hover: &str,
    ) -> bool {
        ui.checkbox(value, label).on_hover_text(hover).changed()
    }

    fn render_transfer_route_labels(
        ui: &mut egui::Ui,
        p: Palette,
        sendme_route: Option<SendmeRoute>,
        tool: SelectedTool,
        croc_route: Option<CrocRoute>,
        completed: bool,
    ) {
        let size = if completed { 10.0 } else { 11.0 };
        let styled = |text: String| {
            let rich = RichText::new(text).color(p.text_muted).size(size);
            if completed { rich.monospace() } else { rich }
        };
        if let Some(route) = sendme_route {
            ui.label(styled(format!("Transfer mode: {}", route.label())));
        }
        if tool == SelectedTool::Croc {
            if let Some(route) = croc_route {
                ui.label(styled(route.label().to_string()));
            }
        }
    }

    fn render_transfer_data_and_speed(
        ui: &mut egui::Ui,
        p: Palette,
        is_send: bool,
        done: u64,
        total: u64,
        speed: Option<f64>,
        completed: bool,
    ) {
        if total > 0 {
            let data_label = if is_send { "Uploaded (sender)" } else { "Downloaded" };
            ui.label(
                RichText::new(format!(
                    "{data_label}: {:>9} / {:>9}",
                    format_file_size(done),
                    format_file_size(total)
                ))
                .size(10.0)
                .color(p.text_muted)
                .monospace(),
            );
            if completed {
                let progress_label = if is_send { "Upload progress (sender)" } else { "Download progress" };
                ui.label(
                    RichText::new(format!(
                        "{progress_label}: {:>5.1}%",
                        (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
                    ))
                    .size(10.0)
                    .color(p.text_secondary)
                    .monospace(),
                );
            }
        }
        if let Some(speed) = speed {
            let speed_label = match (completed, is_send) {
                (true, true) => "Avg upload speed",
                (true, false) => "Avg download speed",
                (false, true) => "Upload speed",
                (false, false) => "Download speed",
            };
            ui.label(
                RichText::new(format!("{speed_label}: {:>9}/s", format_file_size(speed as u64)))
                    .size(10.0)
                    .color(p.text_muted)
                    .monospace(),
            );
        }
    }
}

// ── Helpers ────────────────────────────────────────────────────────

fn format_mm_ss(secs: f64) -> String {
    let total = secs as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn encode_uri_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn unsupported_croc_link_feature(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !trimmed.contains("://") && !lower.starts_with("getcroc.com/") && !lower.starts_with("getcroc.com?") {
        return None;
    }
    let query = trimmed.split('#').next()?.split_once('?')?.1;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        if k.eq_ignore_ascii_case("pake") {
            let val_lower = v.trim().to_ascii_lowercase();
            if !val_lower.is_empty() && val_lower != "auto" && val_lower != "spake2" {
                return Some(format!("Croc transfer feature pake={val_lower} is not yet supported."));
            }
        }
    }
    None
}

fn decode_uri_query_component(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCrocReceiveInput {
    code: String,
    relay: Option<String>,
    peer_vpn: bool,
}

fn parse_croc_receive_input(raw: &str) -> ParsedCrocReceiveInput {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let after_scheme = if lower.starts_with("https://") {
        Some(&trimmed[8..])
    } else if lower.starts_with("http://") {
        Some(&trimmed[7..])
    } else if lower.starts_with("getcroc.com/") || lower.starts_with("getcroc.com?") {
        Some(trimmed)
    } else {
        None
    };
    let plain = || ParsedCrocReceiveInput {
        code: trimmed.to_string(),
        relay: None,
        peer_vpn: false,
    };
    let Some(rest) = after_scheme else {
        return plain();
    };
    let no_frag = rest.split('#').next().unwrap_or(rest);
    let Some((authority_and_path, query)) = no_frag.split_once('?') else {
        return plain();
    };
    let host = authority_and_path
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if !host.eq_ignore_ascii_case("getcroc.com") {
        return plain();
    }
    let mut code = None;
    let mut relay = None;
    let mut peer_vpn = false;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = decode_uri_query_component(v.trim());
        if key.eq_ignore_ascii_case("code") && !val.trim().is_empty() {
            code = Some(val.trim().to_string());
        } else if key.eq_ignore_ascii_case("relay") && !val.trim().is_empty() {
            relay = croc_relays::validate_custom_relay_endpoint(val.trim()).ok();
        } else if key.eq_ignore_ascii_case("vpn") {
            let vlower = val.trim().to_ascii_lowercase();
            peer_vpn = vlower == "1" || vlower == "true";
        }
    }
    if let Some(code) = code {
        ParsedCrocReceiveInput {
            code,
            relay,
            peer_vpn,
        }
    } else {
        plain()
    }
}

fn qr_payload_for_transfer(
    tool: SelectedTool,
    croc_browser_send: bool,
    code: &str,
    local_vpn: bool,
) -> String {
    if tool == SelectedTool::Croc && croc_browser_send {
        let pool = crate::croc_relays::current_pool();
        let relay = pool.primary_relay(code);
        let vpn_suffix = if local_vpn { "&vpn=1" } else { "" };
        format!(
            "https://getcroc.com/?code={}&relay={}{}",
            encode_uri_query_component(code),
            encode_uri_query_component(relay),
            vpn_suffix,
        )
    } else {
        code.to_string()
    }
}

// Shared by the desktop widget and interoperability fixtures. Include the QR
// quiet zone and rasterize whole pixels instead of anti-aliased vector modules.
fn desktop_qr_image_from_code(qr: &QrCode, module_pixels: usize) -> egui::ColorImage {
    let side = qr.width();
    let scale = module_pixels.max(1);
    let width = (side + 8) * scale;
    let mut image = egui::ColorImage::new([width, width], Color32::WHITE);
    let modules = qr.to_colors();
    for y in 0..side {
        for x in 0..side {
            if modules[y * side + x] == QrModuleColor::Dark {
                for py in (y + 4) * scale..(y + 5) * scale {
                    for px in (x + 4) * scale..(x + 5) * scale {
                        image.pixels[py * width + px] = Color32::BLACK;
                    }
                }
            }
        }
    }
    image
}

#[cfg(test)]
fn desktop_qr_image(code: &str, module_pixels: usize) -> Result<egui::ColorImage, qrcode::types::QrError> {
    let qr = QrCode::new(code.as_bytes())?;
    Ok(desktop_qr_image_from_code(&qr, module_pixels))
}

fn render_qr_blocks(ui: &mut egui::Ui, code: &str, max_side: f32) {
    let ppp = ui.ctx().pixels_per_point();
    let avail = max_side.min(ui.available_width());
    let scale_for = |qr_width: usize| -> usize {
        ((avail * ppp) / (qr_width + 8) as f32).floor().max(1.0) as usize
    };
    let id = egui::Id::new("desktop-transfer-qr-texture");
    let cached = ui.ctx().data_mut(|d| {
        d.get_temp::<(String, usize, usize, egui::TextureHandle)>(id)
    });
    let texture = match cached {
        Some((old, qr_width, old_scale, texture))
            if old == code && old_scale == scale_for(qr_width) =>
        {
            texture
        }
        _ => {
            let Ok(qr) = QrCode::new(code.as_bytes()) else {
                ui.label("Unable to generate QR");
                return;
            };
            let qr_width = qr.width();
            let scale = scale_for(qr_width);
            let image = desktop_qr_image_from_code(&qr, scale);
            let texture = ui.ctx().load_texture(
                "DataBeam sharing QR",
                image,
                egui::TextureOptions::NEAREST,
            );
            ui.ctx().data_mut(|d| {
                d.insert_temp(id, (code.to_owned(), qr_width, scale, texture.clone()))
            });
            texture
        }
    };
    let size = texture.size_vec2() / ppp;
    ui.image((texture.id(), size));
}

enum RecentCodeAction {
    Pick(String),
    Clear,
}

fn show_recent_codes_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    selected_text: &str,
    codes: &[String],
    show_actions: bool,
) -> Option<RecentCodeAction> {
    if codes.is_empty() {
        return None;
    }
    let mut action = None;
    ui.add_space(3.0);
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(selected_text)
        .show_ui(ui, |ui| {
            for code in codes {
                if ui.selectable_label(false, truncate_middle(code, 34)).clicked() {
                    action = Some(RecentCodeAction::Pick(code.clone()));
                }
            }
        });
    if show_actions {
        ui.horizontal(|ui| {
            if ui.small_button("Overwrite with latest").clicked() {
                if let Some(latest) = codes.first() {
                    action = Some(RecentCodeAction::Pick(latest.clone()));
                }
            }
            if ui.small_button("Clear recent").clicked() {
                action = Some(RecentCodeAction::Clear);
            }
        });
    }
    action
}

fn is_masked_croc_code(code: &str) -> bool {
    let trimmed = code.trim();
    !trimmed.is_empty()
        && trimmed.contains('*')
        && !trimmed.chars().any(|c| c.is_ascii_alphanumeric())
}

fn databeam_icon() -> egui::IconData {
    let png = include_bytes!("../assets/icons/icon-256.png");
    let image = image::load_from_memory(png)
        .expect("embedded app icon must decode")
        .into_rgba8();
    let (width, height) = image.dimensions();

    egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    }
}

fn parse_total_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    if let Some(idx) = lower.find("in total,") {
        let tail = line.get(idx + "in total,".len()..)?.trim();
        return parse_croc_header_size(tail);
    }
    None
}

/// Sizes in croc's session-summary lines ("Sending 4 files (60.1 MB)") come
/// from a base-1024 humanizer, unlike the progressbar frames (base-1000).
fn parse_croc_header_size(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let num = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let unit = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let value = num.parse::<f64>().ok()?;
    if value < 0.0 {
        return None;
    }
    let lower = unit.to_lowercase();
    let mult = if lower.ends_with("ib") {
        unit_multiplier(unit)
    } else {
        match lower.as_str() {
            "b" => 1.0,
            "kb" => 1024.0,
            "mb" => 1024.0 * 1024.0,
            "gb" => 1024f64.powi(3),
            "tb" => 1024f64.powi(4),
            "pb" => 1024f64.powi(5),
            _ => return None,
        }
    };
    Some((value * mult) as u64)
}

fn parse_stage_progress(line: &str) -> Option<f32> {
    let mut scan = line;
    while let Some(open) = scan.find('[') {
        let after_open = &scan[open + 1..];
        let Some(close_rel) = after_open.find(']') else {
            break;
        };
        let inside = after_open[..close_rel].trim();
        if let Some((left, right)) = inside.split_once('/') {
            let cur = left.trim().parse::<u32>();
            let total = right.trim().parse::<u32>();
            if let (Ok(cur), Ok(total)) = (cur, total) {
                if total > 0 && cur <= total && total <= 12 {
                    return Some(cur as f32 / total as f32);
                }
            }
        }
        scan = &after_open[close_rel + 1..];
    }
    None
}

fn parse_croc_file_counter_progress(line: &str) -> Option<(u64, u64)> {
    let mut tokens: Vec<&str> = line.split_whitespace().collect();
    let token = tokens.pop()?;
    let clean =
        token.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']' || c == ',');
    let (done_s, total_s) = clean.split_once('/')?;
    if !done_s.chars().all(|c| c.is_ascii_digit()) || !total_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let done = done_s.parse::<u64>().ok()?;
    let total = total_s.parse::<u64>().ok()?;
    if total == 0 || done > total {
        return None;
    }
    Some((done, total))
}

fn parse_croc_total_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    let starts_ok = lower.starts_with("sending ") || lower.starts_with("receiving ");
    let looks_like_session_summary = lower.contains(" file (") || lower.contains(" files (");
    if !(starts_ok && looks_like_session_summary) {
        return None;
    }
    let open = line.rfind('(')?;
    let close = line.rfind(')')?;
    if close <= open + 1 {
        return None;
    }
    let inside = line.get(open + 1..close)?.trim();
    parse_croc_header_size(inside)
}

// ── Croc progressbar frame parsing (schollz/progressbar v3 output) ───
//
// Croc renders one progressbar per file on stderr using \r-delimited redraws.
// With stderr piped (no TTY, colors disabled) a frame looks like:
//
//   \r<filename>  56% |███████             | (56.2 MB/600.7 MB, 4.46 MB/s) [1m3s:2m3s]
//
// The final 100% render omits the [elapsed:eta] bracket. Sizes use SI units
// (base-1000 kB/MB/GB). This parser extracts exact byte counts, speed and ETA.

#[derive(Debug, Clone, PartialEq)]
pub struct CrocBarFrame {
    pub file_name: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: Option<f64>,
    pub eta_secs: Option<f64>,
    /// Per-file completion counter (" 1/4") appended to the final frame line.
    pub file_index: Option<u64>,
    pub file_count: Option<u64>,
}

/// Multiplier for croc's humanized units. Decimal units (kB/MB/...) are
/// base-1000 as used by progressbar's `humanizeBytes`; binary units stay at 1024.
fn croc_unit_multiplier(unit: &str) -> Option<f64> {
    fn prefix_power(u: &str) -> Option<i32> {
        match u {
            "k" => Some(1),
            "m" => Some(2),
            "g" => Some(3),
            "t" => Some(4),
            "p" => Some(5),
            "e" => Some(6),
            _ => None,
        }
    }
    let lower = unit.trim().to_lowercase();
    if lower == "b" {
        return Some(1.0);
    }
    if let Some(stripped) = lower.strip_suffix("ib") {
        return Some(1024f64.powi(prefix_power(stripped)?));
    }
    Some(1000f64.powi(prefix_power(lower.strip_suffix('b')?)?))
}

/// Parses Go `time.Duration.String()` output like "45s", "2m3s", "1h4m5s".
fn parse_go_duration(text: &str) -> Option<f64> {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.is_empty() || !chars[0].is_ascii_digit() {
        return None;
    }
    let mut total = 0.0f64;
    let mut i = 0usize;
    while i < chars.len() {
        let num_start = i;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
            i += 1;
        }
        if num_start == i {
            return None;
        }
        let value: f64 = chars[num_start..i].iter().collect::<String>().parse().ok()?;
        let unit_start = i;
        while i < chars.len() && !chars[i].is_ascii_digit() && chars[i] != '.' {
            i += 1;
        }
        let unit: String = chars[unit_start..i].iter().collect();
        let mul = match unit.as_str() {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            "us" | "µs" => 0.000001,
            "ns" => 0.000000001,
            _ => return None,
        };
        total += value * mul;
    }
    Some(total)
}

/// Parses "(done/total[, speed])" stats where sizes are either "A/B UNIT"
/// (shared suffix, e.g. "56.2/600.7 MB") or "A UNIT_A/B UNIT_B"
/// (different suffixes, e.g. "210 MB/5 GB").
fn parse_croc_size_pair(part: &str) -> Option<(u64, u64)> {
    let tokens: Vec<&str> = part.split_whitespace().collect();
    let (done, total) = match tokens.len() {
        2 => {
            let mult = croc_unit_multiplier(tokens[1])?;
            let (a, b) = tokens[0].split_once('/')?;
            (
                a.trim().parse::<f64>().ok()? * mult,
                b.trim().parse::<f64>().ok()? * mult,
            )
        }
        3 => {
            let (unit_a, total_num) = tokens[1].split_once('/')?;
            let mult_a = croc_unit_multiplier(unit_a)?;
            let mult_b = croc_unit_multiplier(tokens[2])?;
            (
                tokens[0].parse::<f64>().ok()? * mult_a,
                total_num.parse::<f64>().ok()? * mult_b,
            )
        }
        _ => return None,
    };
    if done < 0.0 || total <= 0.0 {
        return None;
    }
    Some((done as u64, total as u64))
}

fn parse_croc_speed_part(part: &str) -> Option<f64> {
    let speed = part.trim();
    let value_part = speed.strip_suffix("/s")?;
    let mut tokens = value_part.split_whitespace();
    let num: f64 = tokens.next()?.parse().ok()?;
    let unit = tokens.next()?;
    if tokens.next().is_some() {
        return None;
    }
    let mult = croc_unit_multiplier(unit)?;
    if num < 0.0 {
        return None;
    }
    Some(num * mult)
}

/// Finds the `%` token of a bar frame and validates the `|...|` bar after it.
/// Returns the byte index of `%` and the start index of its digit run.
fn find_croc_percent_token(s: &str) -> Option<(usize, usize)> {
    for (idx, ch) in s.char_indices() {
        if ch != '%' {
            continue;
        }
        let before = &s[..idx];
        let digits: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.is_empty() || digits.len() > 3 {
            continue;
        }
        let after = s[idx + 1..].trim_start();
        let Some(inner) = after.strip_prefix('|') else {
            continue;
        };
        let Some(close) = inner.find('|') else {
            continue;
        };
        // Bar content is saucer/padding glyphs only; reject prose like "|note|".
        if !inner[..close].is_empty()
            && !inner[..close]
                .chars()
                .any(|c| c.is_ascii_alphanumeric() && c != '=')
        {
            return Some((idx, idx - digits.len()));
        }
    }
    None
}

/// Parses one redraw of croc's per-file progressbar into structured data.
pub fn parse_croc_bar_frame(line: &str) -> Option<CrocBarFrame> {
    let s = line.trim();
    let (pct_idx, digits_start) = find_croc_percent_token(s)?;
    let percent: u32 = s[digits_start..pct_idx].parse().ok()?;
    if percent > 100 {
        return None;
    }

    let after_bar = s[pct_idx + 1..].trim_start();
    let inner = after_bar.strip_prefix('|')?;
    let close = inner.find('|')?;
    let rest = inner[close + 1..].trim_start();

    let stats = rest.strip_prefix('(')?;
    let stats_close = stats.rfind(')')?;
    let body = &stats[..stats_close];
    let tail = stats[stats_close + 1..].trim();

    let mut parts = body.split(',');
    let size_part = parts.next()?.trim();
    let speed_bps = parts.next().and_then(parse_croc_speed_part);
    if parts.next().is_some() {
        return None;
    }

    let (done_bytes, total_bytes) = parse_croc_size_pair(size_part)?;

    // Optional "[elapsed:eta]" tail; absent on the finished 100% render, where
    // croc instead appends the per-file completion counter (" 1/4").
    let mut rest = tail;
    let mut eta_secs = None;
    if rest.starts_with('[') {
        if let Some(close) = rest.find(']') {
            eta_secs = rest[1..close]
                .split_once(':')
                .and_then(|(_, remaining)| parse_go_duration(remaining));
            rest = rest[close + 1..].trim();
        }
    }
    let counter = rest.split_whitespace().next().unwrap_or("");
    let (file_index, file_count) = match counter.split_once('/') {
        Some((a, b))
            if !a.is_empty()
                && !b.is_empty()
                && a.chars().all(|c| c.is_ascii_digit())
                && b.chars().all(|c| c.is_ascii_digit()) =>
        {
            match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(i), Ok(n)) => (Some(i), Some(n)),
                _ => (None, None),
            }
        }
        _ => (None, None),
    };

    Some(CrocBarFrame {
        file_name: s[..digits_start].trim().to_string(),
        done_bytes,
        total_bytes,
        speed_bps,
        eta_secs,
        file_index,
        file_count,
    })
}

/// Formats seconds like croc's UI: "45s", "2m 3s", "1h 4m".
pub fn format_eta_compact(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "--".to_string();
    }
    let secs = secs.round() as u64;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn parse_sendme_imported_size_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    if !(lower.starts_with("imported directory ") || lower.starts_with("imported file ")) {
        return None;
    }
    let mut parts = line.split(',');
    let _path_part = parts.next()?;
    let size_part = parts.next()?.trim();
    parse_size_prefix(size_part)
}

fn parse_sendme_total_files_hint(line: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    let start = lower.find("importing ")?;
    let tail = lower.get(start + "importing ".len()..)?;
    let mut parts = tail.split_whitespace();
    let total = parts.next()?.parse::<u64>().ok()?;
    let unit = parts.next().unwrap_or_default();
    if !unit.starts_with("file") {
        return None;
    }
    Some(total)
}

fn parse_sendme_item_index(line: &str) -> Option<u64> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0] == "i" {
            if let Ok(raw) = pair[1].parse::<u64>() {
                return Some(raw.saturating_add(1));
            }
        }
    }
    None
}

fn parse_sendme_r_counter(line: &str) -> Option<(u64, u64)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[0] == "r" {
            let raw = pair[1]
                .trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
            let (done_s, total_s) = raw.split_once('/')?;
            let done = done_s.parse::<u64>().ok()?;
            let total = total_s.parse::<u64>().ok()?;
            return Some((done, total));
        }
    }
    None
}

fn parse_sendme_r_payload_progress(line: &str) -> Option<(u64, u64)> {
    let (done, total) = parse_sendme_r_counter(line)?;
    if total == 0 || done > total {
        return None;
    }
    Some((done, total))
}

fn is_sendme_sender_request_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("n ")
        && trimmed.contains(" r ")
        && trimmed.contains(" i ")
        && trimmed.contains(" # ")
        && parse_payload_progress(trimmed).is_some()
}

fn is_cli_progress_line(line: &str) -> bool {
    (backend::contains_ascii_case_insensitive(line, b"download")
        || backend::contains_ascii_case_insensitive(line, b"upload"))
        && line.contains('/')
        && (line.contains("B/s")
            || line.contains("iB/s")
            || line.contains("KB/s")
            || line.contains("MB/s")
            || line.contains("GB/s"))
}

fn compact_cli_progress_line(line: &str) -> String {
    let trimmed = line.trim();
    if let Some(idx) = trimmed.rfind("[3/4]") {
        return trimmed[idx..].trim().to_string();
    }
    if let Some(idx) = trimmed.rfind("[4/4]") {
        return trimmed[idx..].trim().to_string();
    }
    if trimmed.chars().count() > 220 {
        return trimmed
            .chars()
            .rev()
            .take(220)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
    }
    trimmed.to_string()
}

fn parse_payload_progress(line: &str) -> Option<(u64, u64)> {
    let words: Vec<&str> = line.split_whitespace().collect();

    // Pattern A: "11/11 MB"
    for w in words.windows(2) {
        let ratio =
            w[0].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let unit =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let Some((done_str, total_str)) = ratio.split_once('/') else {
            continue;
        };
        if !is_size_unit(unit) {
            continue;
        }
        let Ok(done_num) = done_str.parse::<f64>() else {
            continue;
        };
        let Ok(total_num) = total_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let mul = unit_multiplier(unit);
        return Some(((done_num * mul) as u64, (total_num * mul) as u64));
    }

    // Pattern B: "8.98 MiB/19.02 MiB"
    for w in words.windows(3) {
        let done_clean = w[0]
            .trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',')
            .to_string();
        let Ok(done_num) = done_clean.parse::<f64>() else {
            continue;
        };
        let mid =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_unit =
            w[2].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');

        let Some((done_unit, total_num_str)) = mid.split_once('/') else {
            continue;
        };
        if !is_size_unit(done_unit) || !is_size_unit(total_unit) {
            continue;
        }
        let Ok(total_num) = total_num_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let done = (done_num * unit_multiplier(done_unit)) as u64;
        let total = (total_num * unit_multiplier(total_unit)) as u64;
        if total > 0 {
            return Some((done, total));
        }
    }

    // Pattern C: "8.98 MiB / 19.02 MiB"
    for w in words.windows(5) {
        let done_str =
            w[0].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let done_unit =
            w[1].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let slash =
            w[2].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_str =
            w[3].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        let total_unit =
            w[4].trim_matches(|c: char| c == '[' || c == ']' || c == '(' || c == ')' || c == ',');
        if slash != "/" {
            continue;
        }
        if !is_size_unit(done_unit) || !is_size_unit(total_unit) {
            continue;
        }
        let Ok(done_num) = done_str.parse::<f64>() else {
            continue;
        };
        let Ok(total_num) = total_str.parse::<f64>() else {
            continue;
        };
        if done_num < 0.0 || total_num <= 0.0 {
            continue;
        }
        let done = (done_num * unit_multiplier(done_unit)) as u64;
        let total = (total_num * unit_multiplier(total_unit)) as u64;
        if total > 0 {
            return Some((done, total));
        }
    }
    None
}

fn parse_speed_hint(line: &str) -> Option<f64> {
    let words: Vec<&str> = line.split_whitespace().collect();
    for token in &words {
        if let Some(speed) = parse_speed_token(token) {
            return Some(speed);
        }
    }
    for pair in words.windows(2) {
        let n = pair[0].trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
        let u = pair[1].trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
        if let Ok(value) = n.parse::<f64>() {
            if let Some(unit) = u.strip_suffix("/s") {
                if !is_size_unit(unit) {
                    continue;
                }
                return Some(value * unit_multiplier(unit));
            }
        }
    }
    None
}

fn parse_speed_token(token: &str) -> Option<f64> {
    let cleaned = token.trim_matches(|c: char| c == '(' || c == ')' || c == '[' || c == ']');
    let slash = cleaned.find('/')?;
    let (num_part, unit_part) = cleaned.split_at(slash);
    let unit = unit_part.strip_prefix('/')?;
    if !unit.eq_ignore_ascii_case("s")
        && !unit.eq_ignore_ascii_case("b/s")
        && !unit.eq_ignore_ascii_case("kb/s")
        && !unit.eq_ignore_ascii_case("kib/s")
        && !unit.eq_ignore_ascii_case("mb/s")
        && !unit.eq_ignore_ascii_case("mib/s")
        && !unit.eq_ignore_ascii_case("gb/s")
        && !unit.eq_ignore_ascii_case("gib/s")
    {
        return None;
    }
    let amount = num_part.parse::<f64>().ok()?;
    if amount < 0.0 {
        return None;
    }
    if unit.eq_ignore_ascii_case("s") {
        return None;
    }
    Some(amount * unit_multiplier(unit.trim_end_matches("/s")))
}

fn parse_size_prefix(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let num = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let unit = parts.next()?.trim_matches(|c: char| c == ',' || c == '.');
    let value = num.parse::<f64>().ok()?;
    if value < 0.0 {
        return None;
    }
    Some((value * unit_multiplier(unit)) as u64)
}

fn unit_multiplier(unit: &str) -> f64 {
    let lower = unit.to_lowercase();
    // Binary units are base-1024; decimal units (used by croc's CLI and
    // progressbar) are base-1000.
    match lower.as_str() {
        "b" => 1.0,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "pib" => 1024f64.powi(5),
        "eib" => 1024f64.powi(6),
        "kb" => 1000.0,
        "mb" => 1000.0 * 1000.0,
        "gb" => 1000.0 * 1000.0 * 1000.0,
        "tb" => 1000f64.powi(4),
        "pb" => 1000f64.powi(5),
        "eb" => 1000f64.powi(6),
        _ => 1.0,
    }
}

fn is_size_unit(unit: &str) -> bool {
    matches!(
        unit.to_lowercase().as_str(),
        "b" | "kb" | "kib" | "mb" | "mib" | "gb" | "gib" | "tb" | "tib"
    )
}

fn extract_croc_received_text(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    for marker in [
        "received text:",
        "text received:",
        "received text ",
        "message:",
        "received message:",
        "received:",
        "text message:",
        "text payload:",
    ] {
        if let Some(pos) = lower.find(marker) {
            let start = pos + marker.len();
            let text = trimmed.get(start..)?.trim().to_string();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }

    if lower.starts_with("text:") {
        let text = trimmed[5..].trim().to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }

    if let Some(stripped) = trimmed.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        let candidate = stripped.trim();
        if !candidate.is_empty() && candidate.len() < 2000 {
            return Some(candidate.to_string());
        }
    }

    None
}

fn croc_conflict_message(item: Option<&str>) -> String {
    let detail = item.map(|name| format!("\n\nAffected item: {name}\n\n")).unwrap_or_else(|| " ".into());
    format!("The file/folder you intended to download has the same name as another item at the destination.{detail}Rename that item and try a new transfer.")
}

fn strip_easy_sendme_wire_suffix(code: &str) -> &str {
    let code = code.trim();
    if has_easy_sendme_wire_suffix(code) {
        &code[..code.len() - 4]
    } else {
        code
    }
}

fn new_easy_sendme_code(code: &str) -> String {
    let code = code.trim();
    if has_easy_sendme_wire_suffix(code) { code.to_owned() } else { format!("{code}-esm") }
}

fn easy_sendme_code(text: &str) -> Option<&str> {
    let text = text.trim();
    if !has_easy_sendme_wire_suffix(text) {
        return None;
    }
    let base = &text[..text.len() - 4];
    (base.chars().count() >= 7 && !base.contains("://")
        && !base.chars().any(|ch| ch.is_whitespace() || ch == '\0'))
        .then_some(text)
}

fn normalize_sendme_ticket(text: &str) -> Option<String> {
    let trimmed = text.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    // Accept either a raw "blob..." ticket or a full command line like
    // "sendme receive blob...".
    for token in trimmed.split_whitespace() {
        let t = token
            .trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == ';')
            .trim();
        if t.starts_with("blob")
            && t.len() > 20
            && t.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            return Some(t.to_string());
        }
    }
    None
}

fn is_probable_croc_text_payload_line(line: &str) -> bool {
    let candidate = line.trim().trim_matches('"');
    if candidate.is_empty() || candidate.len() > 2000 {
        return false;
    }
    let contains = |needle: &[u8]| backend::contains_ascii_case_insensitive(candidate, needle);
    let looks_like_status = contains(b"connecting")
        || contains(b"securing")
        || contains(b"receiving")
        || contains(b"sending")
        || contains(b"code is")
        || contains(b"croc_secret")
        || contains(b"download")
        || contains(b"upload")
        || contains(b"mb/s")
        || contains(b"kb/s")
        || contains(b"b/s")
        || contains(b"error")
        || contains(b"failed")
        || contains(b"files")
        || contains(b"file");
    !looks_like_status
}

fn looks_like_file_drop_payload(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("file://") {
        return true;
    }
    if !trimmed.contains('\n') && !trimmed.contains('\r') {
        return false;
    }

    for raw in trimmed.lines() {
        let line = raw.trim().trim_matches('"');
        if line.eq_ignore_ascii_case("copy") || line.eq_ignore_ascii_case("cut") {
            return true;
        }
        if PathBuf::from(line).is_absolute() {
            return true;
        }
    }

    false
}

fn parse_file_drop_payload(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim().trim_matches('\0').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.eq_ignore_ascii_case("copy") || line.eq_ignore_ascii_case("cut") {
            continue;
        }
        if line.starts_with("file://") {
            if let Some(path) = path_from_file_uri(line) {
                if path.exists() {
                    out.push(path);
                }
            }
            continue;
        }

        let path = PathBuf::from(line.trim_matches('"'));
        if path.is_absolute() && path.exists() {
            out.push(path);
        }
    }

    out
}

fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let uri_body = uri
        .strip_prefix("file://")?
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    if uri_body.is_empty() {
        return None;
    }

    #[cfg(target_os = "windows")]
    {
        // file:///C:/path -> C:/path
        // file://localhost/C:/path -> C:/path
        let decoded = percent_decode_uri_component(uri_body);
        let cleaned = decoded.strip_prefix("localhost/").unwrap_or(&decoded);
        let trimmed = cleaned.trim_start_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let bytes = trimmed.as_bytes();
        let is_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if !is_drive && !decoded.starts_with('/') && !decoded.starts_with("localhost/") {
            return Some(PathBuf::from(format!("\\\\{}", trimmed.replace('/', "\\"))));
        }
        return Some(PathBuf::from(trimmed));
    }

    #[cfg(not(target_os = "windows"))]
    {
        // file:///path or file://localhost/path or file://host/path
        let normalized = if uri_body.starts_with('/') {
            uri_body.to_string()
        } else if let Some(rest) = uri_body.strip_prefix("localhost/") {
            format!("/{rest}")
        } else if let Some((_host, rest)) = uri_body.split_once('/') {
            format!("/{rest}")
        } else {
            return None;
        };
        let decoded = percent_decode_uri_component(&normalized);
        if decoded.is_empty() {
            return None;
        }
        return Some(PathBuf::from(decoded));
    }
}

fn percent_decode_uri_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) as u8) | (b as u8));
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;

    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

/// Recursively compute directory size in a background worker.
fn dir_size_capped(path: &std::path::Path, depth: u32, max_depth: u32) -> u64 {
    if depth > max_depth {
        return 0;
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| match e.file_type() {
                    Ok(ft) if ft.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                    Ok(ft) if ft.is_dir() => dir_size_capped(&e.path(), depth + 1, max_depth),
                    _ => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

// ── Entry Point ────────────────────────────────────────────────────

#[cfg(all(
    feature = "release-single-instance",
    any(target_os = "windows", target_os = "linux")
))]
fn enforce_single_instance_release() -> Option<single_instance::SingleInstance> {
    let instance_name = "com.vinaywinai.databeam.release";
    match single_instance::SingleInstance::new(instance_name) {
        Ok(instance) => {
            if !instance.is_single() {
                activation::notify_existing();
                eprintln!("DataBeam is already running; exiting duplicate release instance.");
                std::process::exit(0);
            }
            Some(instance)
        }
        Err(err) => {
            eprintln!("Failed to create single-instance lock: {err}");
            None
        }
    }
}

fn main() -> eframe::Result {
    if app_update::run_helper_if_requested() { return Ok(()); }
    #[cfg(all(
        feature = "release-single-instance",
        any(target_os = "windows", target_os = "linux")
    ))]
    let _single_instance_guard = enforce_single_instance_release();

        let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WINDOW_DEFAULT_W, WINDOW_DEFAULT_H])
            .with_min_inner_size([WINDOW_MIN_W, WINDOW_MIN_H])
            .with_title("DataBeam — Encrypted & Fast Transfer")
            .with_icon(databeam_icon())
            .with_drag_and_drop(true),
        ..Default::default()
    };

    #[cfg(target_os = "linux")]
    let options = linux_desktop::configure(options);

    eframe::run_native(
        "DataBeam",
        options,
        Box::new(|cc| Ok(Box::new(DataBeamApp::new(cc)))),
    )
}

#[cfg(test)]
mod parse_tests {
    use super::{
        extract_croc_received_text, format_eta_compact,
        normalize_sendme_ticket, parse_croc_bar_frame, parse_croc_file_counter_progress,
        parse_croc_total_size_hint, parse_go_duration, parse_payload_progress,
        parse_sendme_imported_size_hint, parse_sendme_item_index, parse_sendme_total_files_hint,
        parse_stage_progress, AppView, DataBeamApp, SavedCustomCrocRelay, SelectedTool,
        TransferMsg, TransferPhase, TransferState,
    };
    use eframe::egui::Color32;
    use super::{TICKET_VERIFICATION_GUIDANCE, TICKET_VERIFICATION_TIMEOUT};
    use std::{sync::mpsc, time::Instant};

    #[test]
    fn desktop_header_keeps_history_engine_and_settings_visible_when_narrow() {
        for width in [super::WINDOW_MIN_W, 340.0] {
            for vpn_on in [false, true] {
                let mut app = DataBeamApp::default();
                app.selected_tool = SelectedTool::EazySendme;
                app.vpn_detected = vpn_on;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 200.0));
                let output = run_themed_ui(screen.size(), Vec::new(), |context| app.show_top_bar(context)).1;
                let mut labels = Vec::new();
                let mut paths = 0;
                for shape in &output.shapes {
                    collect_test_labels_inner(&shape.shape, &mut labels, Some(&mut paths));
                }
                assert!(paths >= 3, "the history icon should have a drawn outline and hands");
                let bounds = |name: &str| labels.iter().find(|(text, _)| text.ends_with(name))
                    .unwrap_or_else(|| panic!("missing {name} at width {width} (vpn={vpn_on}), header labels: {labels:?}")).1;
                let engine = bounds("easysendme");
                let settings = bounds("⚙");
                assert!(screen.contains_rect(engine) && screen.contains_rect(settings));
                for name in ["Home", "Send", "Receive", "?"] {
                    let control = bounds(name);
                    assert!(!engine.intersects(control) && !settings.intersects(control));
                }
                assert!(!engine.intersects(settings));
                if vpn_on {
                    let vpn = bounds("VPN detected · 30s wait");
                    assert!(
                        screen.contains_rect(vpn),
                        "out of bounds at {width}: vpn={vpn:?}"
                    );
                    assert!(!vpn.intersects(engine) && !vpn.intersects(settings));
                    for name in ["Home", "Send", "Receive", "?"] {
                        let control = bounds(name);
                        assert!(!vpn.intersects(control));
                    }
                }
            }
        }
    }

    #[test]
    fn connection_delay_mode_defaults_to_auto_and_drives_timeout_and_badge() {
        use super::ConnectionDelayMode;
        let settings: super::UserSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.connection_delay_mode, ConnectionDelayMode::Auto);

        let mut app = DataBeamApp::default();
        assert_eq!(app.connection_delay_mode, ConnectionDelayMode::Auto);
        assert_eq!(app.connection_wait_duration().as_secs(), 7);
        assert_eq!(app.vpn_status_badge(), None);

        app.vpn_detected = true;
        assert_eq!(app.connection_wait_duration().as_secs(), 30);
        assert_eq!(app.vpn_status_badge().as_deref(), Some("VPN detected · 30s wait"));

        app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        assert_eq!(app.connection_wait_duration().as_secs(), 7);
        assert_eq!(app.vpn_status_badge().as_deref(), Some("VPN detected · 7s wait"));

        app.vpn_detected = false;
        assert_eq!(app.connection_wait_duration().as_secs(), 7);
        assert_eq!(app.vpn_status_badge(), None);

        app.connection_delay_mode = ConnectionDelayMode::Auto;
        app.slow_link_check = || true;
        assert_eq!(app.connection_wait_duration().as_secs(), 30);
        assert_eq!(app.vpn_status_badge(), None);

        app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        assert_eq!(app.connection_wait_duration().as_secs(), 7);

        app.connection_delay_mode = ConnectionDelayMode::Auto;
        app.slow_link_check = || false;
        app.transfer_state = super::TransferState::Running;
        let (tx, rx) = std::sync::mpsc::channel();
        app.transfer_rx = Some(rx);
        app.ticket_verification_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(7));
        let _ = tx.send(super::TransferMsg::SendmeTicketStatus(super::backend::SENDME_METADATA_STATUS));
        app.poll_transfer();
        let expanded = app
            .ticket_verification_deadline
            .unwrap()
            .saturating_duration_since(std::time::Instant::now());
        assert!(expanded >= std::time::Duration::from_secs(28), "expanded={expanded:?}");

        app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        app.ticket_verification_status = "";
        app.ticket_verification_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(7));
        let _ = tx.send(super::TransferMsg::SendmeTicketStatus(super::backend::SENDME_METADATA_STATUS));
        app.poll_transfer();
        let capped = app
            .ticket_verification_deadline
            .unwrap()
            .saturating_duration_since(std::time::Instant::now());
        assert!(capped <= std::time::Duration::from_secs(8), "capped={capped:?}");

        app.vpn_detected = false;
        app.connection_delay_mode = ConnectionDelayMode::ThirtySec;
        assert_eq!(app.connection_wait_duration().as_secs(), 30);
        assert_eq!(app.vpn_status_badge(), None);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let _guard = SettingsFileGuard::set(&path);
        app.persist_user_settings();
        let mut reloaded = DataBeamApp::default();
        reloaded.load_user_settings();
        assert_eq!(reloaded.connection_delay_mode, ConnectionDelayMode::ThirtySec);
    }

    #[test]
    fn easy_sendme_handoff_uses_the_full_wire_code() {
        let code = super::new_easy_sendme_code(" orchard-stone-cedar ");
        assert_eq!(code, "orchard-stone-cedar-esm");
        assert_eq!(super::easy_sendme_code(&code), Some(code.as_str()));
        assert_eq!(super::new_easy_sendme_code(&code), code);
        assert_eq!(super::easy_sendme_code("orchard-stone-cedaresm"), None);
        assert_eq!(super::easy_sendme_code("a b c-esm"), None);
    }

    #[test]
    fn stalled_native_resume_stops_without_auto_retry() {
        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Receive;
            app.transfer_state = TransferState::Running;
            app.eazysendme_auto_retry = true;
            let start = Instant::now();
            let deadline = start + TICKET_VERIFICATION_TIMEOUT;
            app.ticket_verification_deadline = Some(deadline);
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            app.expire_ticket_verification(start);
            assert_eq!(app.transfer_state, TransferState::Running);
            app.expire_ticket_verification(deadline);
            assert_eq!(app.transfer_state, TransferState::Failed(TICKET_VERIFICATION_GUIDANCE.into()));
            assert!(app.eazy_next_retry_time.is_none());
            assert!(tx.send(TransferMsg::Started).is_err());
        }
    }

    #[test]
    fn desktop_qr_has_four_white_modules_and_integer_blocks() {
        let image = super::desktop_qr_image("desktop-qr-test", 5).unwrap();
        let width = image.size[0];
        for y in 0..width {
            for x in 0..width {
                if x < 20 || y < 20 || x >= width - 20 || y >= width - 20 { assert_eq!(image.pixels[y * width + x], Color32::WHITE); }
                assert_eq!(image.pixels[y * width + x], image.pixels[(y / 5 * 5) * width + (x / 5 * 5)]);
            }
        }
        // Standard finder: black outer ring, white inner ring, black centre.
        for (module, expected) in [(4, Color32::BLACK), (5, Color32::WHITE), (7, Color32::BLACK)] {
            assert_eq!(image.pixels[(module * 5) * width + module * 5], expected);
        }
    }

    #[test]
    fn croc_browser_qr_payload_prepends_getcroc_url_only_for_browser_send() {
        let pool = crate::croc_relays::current_pool();
        let expected_amber = format!(
            "https://getcroc.com/?code=1234-amber-river-cloud&relay={}",
            super::encode_uri_query_component(pool.primary_relay("1234-amber-river-cloud"))
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Croc, true, "1234-amber-river-cloud", false),
            expected_amber
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Croc, true, "goodboy", false),
            "https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009"
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Croc, true, "goodboy", true),
            "https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009&vpn=1"
        );
        let expected_custom = format!(
            "https://getcroc.com/?code=custom%2B123&relay={}",
            super::encode_uri_query_component(pool.primary_relay("custom+123"))
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Croc, true, "custom+123", false),
            expected_custom
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Croc, false, "1234-amber-river-cloud", true),
            "1234-amber-river-cloud"
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::EazySendme, true, "1234-amber-river-cloud-esm", true),
            "1234-amber-river-cloud-esm"
        );
        assert_eq!(
            super::qr_payload_for_transfer(SelectedTool::Sendme, true, "blobticket123", true),
            "blobticket123"
        );
        assert!(super::desktop_qr_image(&expected_amber, 5).is_ok());
        assert_eq!(
            super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=pq").as_deref(),
            Some("Croc transfer feature pake=pq is not yet supported.")
        );
        assert_eq!(super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=auto"), None);
        assert_eq!(super::unsupported_croc_link_feature("amber-river-cloud"), None);
    }

    #[test]
    #[ignore = "writes exact desktop QR image fixtures into DATABEAM_QR_FIXTURE_DIR"]
    fn desktop_qr_interop_fixtures() {
        let folder = std::path::PathBuf::from(std::env::var("DATABEAM_QR_FIXTURE_DIR").unwrap());
        std::fs::create_dir_all(&folder).unwrap();
        let ticket = std::env::var("DATABEAM_QR_TICKET_FILE").ok()
            .map(|path| std::fs::read_to_string(path).unwrap().trim().to_owned())
            .unwrap_or_else(|| "blob".to_string() + &"a".repeat(220));
        for (name, value) in [("croc", "desktop-croc-code".to_string()), ("easysendme", "desktop-easy-code".to_string()), ("sendme", ticket)] {
            let raster = super::desktop_qr_image(&value, 6).unwrap();
            let mut png = image::RgbImage::new(raster.size[0] as u32, raster.size[1] as u32);
            for (i, pixel) in raster.pixels.iter().enumerate() { png.put_pixel((i % raster.size[0]) as u32, (i / raster.size[0]) as u32, image::Rgb([pixel.r(), pixel.g(), pixel.b()])); }
            png.save(folder.join(format!("{name}.png"))).unwrap();
            std::fs::write(folder.join(format!("{name}.txt")), value).unwrap();
        }
    }

    #[test]
    fn relay_checks_do_not_block_and_recover_when_a_worker_disconnects() {
        let mut app=DataBeamApp::default();
        let (croc_tx,croc_rx)=mpsc::channel();
        let (sendme_tx,sendme_rx)=mpsc::channel();
        app.croc_relay_check_rx=Some(croc_rx);app.sendme_relay_check_rx=Some(sendme_rx);
        app.poll_relay_checks();
        assert!(app.croc_relay_check_rx.is_some() && app.sendme_relay_check_rx.is_some());
        drop(croc_tx);
        sendme_tx.send(Ok(vec!["https://relay.example/".into()])).unwrap();
        app.poll_relay_checks();
        assert!(app.croc_relay_check_rx.is_none());assert!(app.croc_relay_check_error.is_some());
        assert!(app.sendme_relay_check_rx.is_none());
        assert_eq!(app.sendme_relay_result,Some(Ok(vec!["https://relay.example/".into()])));
    }

    #[test]
    #[ignore="requires public relay network access"]
    fn desktop_live_public_relay_checks() {
        let croc=super::backend::check_public_croc_relays().recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        let public_count = croc.iter().filter(|r| !r.is_esm).count();
        assert_eq!(public_count, super::backend::public_croc_relays().len());
        assert!(public_count >= 5);
        for result in croc {println!("{} esm={} reachable={}",result.endpoint,result.is_esm,result.reachable);}
        let sendme=super::backend::check_public_sendme_relay().recv_timeout(std::time::Duration::from_secs(24)).unwrap().unwrap();
        assert!(!sendme.is_empty());println!("Sendme Iroh relay connected: {}",sendme.join(", "));
    }

    #[test]
    fn croc_relay_replacement_updates_input_and_clears_stale_share_code() {
        let temp = tempfile::tempdir().unwrap();
        let _settings = SettingsFileGuard::set(&temp.path().join("settings.json"));
        for tool in [SelectedTool::Croc, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default(); app.selected_tool = tool;
            app.eazysendme_random_code = false;
            app.transfer_code = Some("old-code".into()); app.croc_qr_popup_open = true;
            app.handle_croc_relay_status("Earlier code temporarily failing".into(), Some("new-working-code".into()), false);
            assert!(app.transfer_code.is_none()); assert!(!app.croc_qr_popup_open);
            if tool == SelectedTool::Croc { assert_eq!(app.croc_custom_code, "new-working-code"); }
            else { assert_eq!(app.eazysendme_custom_code, "new-working-code"); }
            assert!(app.croc_recent_codes.is_empty());
            assert!(app.eazysendme_recent_codes.is_empty());
        }
    }

    #[test]
    fn croc_all_relays_down_does_not_loop_easysendme_auto_retry() {
        let mut app = DataBeamApp::default(); app.selected_tool = SelectedTool::EazySendme;
        app.eazysendme_auto_retry = true;
        app.handle_croc_relay_status("Use Sendme instead".into(), None, true);
        app.fail_transfer("Croc public relays could not be reached. Use Sendme instead.".into());
        assert!(app.croc_suggest_sendme); assert!(app.eazy_next_retry_time.is_none());
        assert!(matches!(app.transfer_state, TransferState::Failed(_)));
    }

    #[test]
    fn completed_transfer_clears_payload_and_code_fields() {
        let _lock = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let _settings = SettingsFileGuard::set(&dir.path().join("settings.json"));
        let mut sender = DataBeamApp::default();
        sender.selected_tool = SelectedTool::Croc;
        sender.view = AppView::Send;
        sender.send_items.push(crate::SendItem { path: std::path::PathBuf::from("file.bin"), is_dir: false, size: Some(128) });
        sender.croc_text_value = "hello".to_string();
        sender.croc_custom_code = "custom-secret".to_string();
        sender.eazysendme_custom_code = "easy-secret".to_string();
        sender.croc_verify_sas_send = true;
        sender.transfer_state = TransferState::Running;
        sender.transfer_code = Some("custom-secret".to_string());
        let (tx, rx) = mpsc::channel();
        sender.transfer_rx = Some(rx);
        tx.send(TransferMsg::Completed).unwrap();
        sender.poll_transfer();
        assert_eq!(sender.transfer_state, TransferState::Completed);
        assert!(sender.send_items.is_empty());
        assert!(sender.croc_text_value.is_empty());
        assert!(sender.croc_custom_code.is_empty());
        assert!(sender.eazysendme_custom_code.is_empty());
        assert!(!sender.croc_verify_sas_send);
        assert_eq!(sender.transfer_code.as_deref(), Some("custom-secret"));

        let mut receiver = DataBeamApp::default();
        receiver.selected_tool = SelectedTool::EazySendme;
        receiver.view = AppView::Receive;
        receiver.receive_code = "ramp-wand-scuba-esm".to_string();
        receiver.eazysendme_ticket = Some("blobtestticket".to_string());
        receiver.transfer_state = TransferState::Running;
        receiver.transfer_phase = TransferPhase::Transferring;
        let (tx, rx) = mpsc::channel();
        receiver.transfer_rx = Some(rx);
        tx.send(TransferMsg::Completed).unwrap();
        receiver.poll_transfer();
        assert_eq!(receiver.transfer_state, TransferState::Completed);
        assert!(receiver.receive_code.is_empty());

        let mut croc_receiver = DataBeamApp::default();
        croc_receiver.selected_tool = SelectedTool::Croc;
        croc_receiver.view = AppView::Receive;
        croc_receiver.receive_code = "wimp-even-poker".to_string();
        croc_receiver.croc_verify_sas_receive = true;
        croc_receiver.transfer_state = TransferState::Running;
        let (tx, rx) = mpsc::channel();
        croc_receiver.transfer_rx = Some(rx);
        tx.send(TransferMsg::Completed).unwrap();
        croc_receiver.poll_transfer();
        assert_eq!(croc_receiver.transfer_state, TransferState::Completed);
        assert!(croc_receiver.receive_code.is_empty());
        assert!(!croc_receiver.croc_verify_sas_receive);

        let mut failed = DataBeamApp::default();
        failed.view = AppView::Receive;
        failed.receive_code = "keep-on-fail".to_string();
        failed.croc_verify_sas_receive = true;
        failed.fail_transfer("network lost".to_string());
        assert_eq!(failed.receive_code, "keep-on-fail");
        assert!(failed.croc_verify_sas_receive);
    }

    #[test]
    fn croc_conflict_card_includes_the_affected_item() {
        for name in ["folder/John's report.txt", "folder/file exists.txt"] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            app.view = AppView::Receive;
            app.fail_transfer(format!("conflict-detected: {name}"));
            let TransferState::Failed(message) = &app.transfer_state else { panic!("expected failure card") };
            assert!(message.contains(&format!("Affected item: {name}")));
            assert!(message.contains("Rename that item and try a new transfer."));
        }
    }

    #[test]
    fn startup_defaults_to_easysendme_and_croc_routing_defaults_to_relay_keep_lan() {
        use super::{default_startup_tool, CrocRoutePreference, Tool, ToolStatus};
        let app = DataBeamApp::default();
        assert_eq!(app.selected_tool, SelectedTool::EazySendme);
        assert_eq!(app.croc_route_preference, CrocRoutePreference::PreferRelayKeepLan);
        let status = |tool, available| ToolStatus { tool, available, path: None, version: None };
        assert_eq!(default_startup_tool(&[status(Tool::Sendme, true), status(Tool::Croc, true)]), SelectedTool::EazySendme);
        assert_eq!(default_startup_tool(&[status(Tool::Sendme, true), status(Tool::Croc, false)]), SelectedTool::Sendme);
        assert_eq!(default_startup_tool(&[status(Tool::Sendme, false), status(Tool::Croc, true)]), SelectedTool::Croc);
    }

    #[test]
    fn recent_code_history_stores_only_custom_codes() {
        let _lock = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let random_croc = super::backend::random_croc_code();
        let random_easy = format!("{}-esm", super::backend::random_croc_code());
        std::fs::write(
            &settings_path,
            serde_json::json!({
                "croc_recent_codes": [random_croc.clone(), "custom-croc-pass"],
                "eazysendme_recent_codes": [random_easy.clone(), "custom-easy-esm"],
                "croc_receive_recent_codes": [crate::backend::random_croc_code(), "doggydog", "legacy-easy-esm"]
            })
            .to_string(),
        )
        .unwrap();
        let _settings = SettingsFileGuard::set(&settings_path);

        let mut app = DataBeamApp::default();
        app.load_user_settings();
        assert_eq!(app.croc_recent_codes, vec!["custom-croc-pass"]);
        assert_eq!(app.eazysendme_recent_codes, vec!["custom-easy-esm"]);
        assert_eq!(app.croc_receive_recent_codes, vec!["doggydog"]);
        assert_eq!(app.eazysendme_receive_recent_codes, vec!["legacy-easy-esm"]);

        // EasySendMe random send codes emitted via TransferMsg::Code must not be recorded.
        let mut easy_sender = DataBeamApp::default();
        easy_sender.selected_tool = SelectedTool::EazySendme;
        easy_sender.view = AppView::Send;
        easy_sender.eazysendme_random_code = true;
        let (tx, rx) = mpsc::channel();
        easy_sender.eazysendme_croc_rx = Some(rx);
        tx.send(TransferMsg::Code(random_easy)).unwrap();
        drop(tx);
        easy_sender.poll_transfer();
        assert!(easy_sender.eazysendme_recent_codes.is_empty());

        // EasySendMe custom send codes ARE recorded.
        let mut custom_sender = DataBeamApp::default();
        custom_sender.selected_tool = SelectedTool::EazySendme;
        custom_sender.view = AppView::Send;
        custom_sender.eazysendme_random_code = false;
        let (tx, rx) = mpsc::channel();
        custom_sender.eazysendme_croc_rx = Some(rx);
        tx.send(TransferMsg::Code("team-share-esm".to_string())).unwrap();
        drop(tx);
        custom_sender.poll_transfer();
        assert_eq!(custom_sender.eazysendme_recent_codes, vec!["team-share-esm"]);

        // Receive code recording skips EFF random codes and tracks Croc vs EazySendme separately.
        assert!(!DataBeamApp::record_recent_custom_code(&mut app.croc_receive_recent_codes, &random_croc));
        assert!(DataBeamApp::record_recent_custom_code(&mut app.croc_receive_recent_codes, "crazydog"));
        assert!(DataBeamApp::record_recent_custom_code(&mut app.eazysendme_receive_recent_codes, "team-rx-esm"));
        assert_eq!(app.croc_receive_recent_codes, vec!["crazydog", "doggydog"]);
        assert_eq!(app.eazysendme_receive_recent_codes, vec!["team-rx-esm", "legacy-easy-esm"]);
    }

    #[test]
    fn croc_route_preference_defaults_to_relay_keep_lan_and_survives_settings_round_trip() {
        let mut settings: super::UserSettings = serde_json::from_str("{}").unwrap();
        use super::CrocRoutePreference;
        assert_eq!(settings.croc_route_preference, CrocRoutePreference::PreferRelayKeepLan);
        for mode in CrocRoutePreference::ALL {
            settings.croc_route_preference = mode;
            let actual: super::UserSettings = serde_json::from_value(
                serde_json::to_value(&settings).unwrap(),
            ).unwrap();
            assert_eq!(actual.croc_route_preference, mode);
        }
        let legacy_alias: super::UserSettings = serde_json::from_value(serde_json::json!({
            "croc_route_preference": "prefer_relay",
        }))
        .unwrap();
        assert_eq!(legacy_alias.croc_route_preference, CrocRoutePreference::AlwaysRelay);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let _guard = SettingsFileGuard::set(&path);
        std::fs::write(&path, r#"{"always_unwrap_croc":true,"always_unwrap_sendme":false}"#).unwrap();
        let mut app = DataBeamApp::default();
        app.load_user_settings();
        assert!(app.always_unwrap);

        // B7: once a settings file has migrated to the encrypted envelope,
        // later plaintext overwrites are rejected by secure_storage, so
        // each remaining legacy scenario needs a fresh directory (no marker).
        drop(_guard);
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("settings.json");
        let _guard2 = SettingsFileGuard::set(&path2);
        std::fs::write(&path2, r#"{}"#).unwrap();
        let mut fresh = DataBeamApp::default();
        assert!(fresh.always_unwrap);
        fresh.load_user_settings();
        assert!(fresh.always_unwrap);

        drop(_guard2);
        let dir3 = tempfile::tempdir().unwrap();
        let path3 = dir3.path().join("settings.json");
        let _guard3 = SettingsFileGuard::set(&path3);
        std::fs::write(&path3, r#"{"always_unwrap_croc":false,"always_unwrap_sendme":false}"#).unwrap();
        let mut legacy_off = DataBeamApp::default();
        legacy_off.load_user_settings();
        assert!(!legacy_off.always_unwrap);
    }

    #[test]
    fn transfer_cleanup_defaults_to_one_week_and_preserves_saved_intervals() {
        let missing: super::UserSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.transfer_cleanup_days, 7);
        assert_eq!(super::DataBeamApp::default().transfer_cleanup_days, 7);

        for days in [0, 7, 30] {
            let settings: super::UserSettings = serde_json::from_value(serde_json::json!({
                "transfer_cleanup_days": days,
            }))
            .unwrap();
            assert_eq!(settings.transfer_cleanup_days, days);
        }
        assert!(missing.transfer_history_cap);
        assert!(super::DataBeamApp::default().transfer_history_cap);
        let disabled: super::UserSettings = serde_json::from_value(serde_json::json!({
            "transfer_history_cap": false,
        }))
        .unwrap();
        assert!(!disabled.transfer_history_cap);
    }

    #[test]
    fn old_settings_support_troubleshoot_news_and_preserve_it_when_saved() {
        let mut settings: super::UserSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.troubleshoot_news.has_unread());
        settings.troubleshoot_news = serde_json::from_value(serde_json::json!({
            "seen_revision": "read guide", "latest_revision": "updated guide"
        })).unwrap();
        let restored: super::UserSettings = serde_json::from_str(
            &serde_json::to_string(&settings).unwrap(),
        ).unwrap();
        assert!(restored.troubleshoot_news.has_unread());
    }

    #[test]
    fn app_update_blocks_new_transfers_until_restart() {
        let mut app = DataBeamApp::default();
        app.app_updater.installing = true;
        app.start_send(false);
        assert_eq!(app.transfer_state, TransferState::Idle);
        assert!(app.transfer_handle.is_none());
        assert!(app.toast_msg.as_ref().unwrap().0.contains("updating"));
        let ctx = eframe::egui::Context::default();
        app.start_croc_update_check(&ctx);
        app.start_croc_update_apply(&ctx, "unused-croc".into(), None);
        app.start_croc_legacy_migration(&ctx, "unused-croc");
        assert_eq!(app.croc_update_phase, super::CrocUpdatePhase::Idle);
        assert!(app.croc_update_check_rx.is_none());
        assert!(app.croc_update_apply_rx.is_none());
        assert!(app.croc_legacy_migration_rx.is_none());
        app.toast_msg = None;
        app.start_receive(false);
        assert_eq!(app.transfer_state, TransferState::Idle);
        assert!(app.transfer_handle.is_none());
        assert!(app.toast_msg.as_ref().unwrap().0.contains("updating"));
    }

    #[test]
    fn stage_progress_parses_bracket_with_spinner() {
        let line = "[1/4]⠁ Connecting ... [00:00:00]";
        let p = parse_stage_progress(line).expect("stage progress");
        assert!((p - 0.25).abs() < f32::EPSILON);
    }

    #[test]
    fn croc_dns_failure_restores_guidance_and_keeps_details() {
        for error in [
            "could not connect to 1.getcroc.com:9009: dial tcp: lookup 1.getcroc.com: i/o timeout",
            "dial tcp: lookup 1.getcroc.com: no such host",
            "temporary failure in name resolution",
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::Error(error.to_string())).unwrap();
            app.poll_transfer();
            assert_eq!(app.transfer_state, TransferState::Failed(
                "Couldn't reach the relay: DNS lookup failed. Check your DNS or VPN connection and retry (details in the log below).".to_string()
            ));
            assert!(app.transfer_log.iter().any(|line| line == error));
        }
    }

    #[test]
    fn croc_relay_joined_shows_custom_relay_notice_by_direction() {
        use super::CrocRoute;
        for (view, send, expected) in [
            (
                AppView::Send,
                true,
                "Sending via custom relay relay.example.com:9009 — make sure the receiver selected the same custom relay (and password).",
            ),
            (
                AppView::Receive,
                false,
                "Waiting via custom relay relay.example.com:9009 — make sure the sender selected the same custom relay (and password).",
            ),
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            app.view = view;
            app.croc_custom_relay = "relay.example.com:9009".to_string();
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::CrocRelayJoined(
                "relay.example.com:9009".to_string(),
                true,
            ))
            .unwrap();
            app.poll_transfer();
            assert_eq!(app.croc_custom_relay_notice.as_deref(), Some(expected), "send={send}");
            assert!(app.transfer_log.iter().any(|line| line == expected));
        }
        // Without a custom relay the joined event names the public relay the
        // code derived (no peer-setup hint: both sides derive it themselves).
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Started).unwrap();
        tx.send(TransferMsg::CrocRelayJoined(
            "1.getcroc.com:9009".to_string(),
            false,
        ))
        .unwrap();
        app.poll_transfer();
        assert_eq!(
            app.croc_custom_relay_notice.as_deref(),
            Some("Sending via public relay 1.getcroc.com:9009")
        );
        // Route reset (relay rotation) clears the notice even though
        // croc_route is already None in this app.
        tx.send(TransferMsg::CrocRoute(None)).unwrap();
        app.poll_transfer();
        assert_eq!(app.croc_custom_relay_notice, None);
        // Rejoin, then a direct/local route makes the notice stale: it clears.
        tx.send(TransferMsg::CrocRelayJoined(
            "1.getcroc.com:9009".to_string(),
            false,
        ))
        .unwrap();
        tx.send(TransferMsg::CrocRoute(Some(CrocRoute::Direct)))
            .unwrap();
        app.poll_transfer();
        assert_eq!(app.croc_custom_relay_notice, None);
    }

    #[test]
    fn turn_off_custom_relay_clears_saved_selection_and_legacy_relay() {
        // Saved-relay selection.
        let mut app = DataBeamApp::default();
        app.croc_saved_relays.push(SavedCustomCrocRelay {
            id: "relay-1".to_string(),
            endpoint: "relay.example.com:9009".to_string(),
            password: "secret".to_string(),
        });
        app.croc_active_relay_id = Some("relay-1".to_string());
        app.sync_custom_croc_relay_cache();
        assert!(app.custom_croc_relay().is_some());
        app.turn_off_custom_croc_relay();
        assert_eq!(app.croc_active_relay_id, None);
        assert_eq!(app.custom_croc_relay(), None);
        // The saved entry itself is kept; only the selection is off.
        assert_eq!(app.croc_saved_relays.len(), 1);

        // Legacy free-text relay (no saved relays).
        let mut app = DataBeamApp::default();
        app.croc_custom_relay = "relay.example.com:9009".to_string();
        assert!(app.custom_croc_relay().is_some());
        app.turn_off_custom_croc_relay();
        assert_eq!(app.custom_croc_relay(), None);
    }

    #[test]
    fn croc_old_dns_warning_does_not_mask_terminal_error() {
        for error in [
            "decompress data: flate: corrupt input before offset 6",
            "dial tcp 142.132.189.179:9009: i/o timeout",
            "relay closed",
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::Output(
                "Relay DNS lookup failed; retrying croc once.".to_string()
            )).unwrap();
            tx.send(TransferMsg::Error(error.to_string())).unwrap();
            app.poll_transfer();
            assert_eq!(app.transfer_state, TransferState::Failed(error.to_string()));
        }
    }

    #[test]
    fn croc_cryptic_failures_explain_clear_reason_and_keep_raw_log() {
        for (raw, expected) in [
            ("could not secure channel", "secure channel"),
            ("EOF", "EOF"),
            ("room not found", "not found on the relay"),
            ("room is full", "already using"),
            ("peer error: refusing files", "stopped by the other device"),
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::Output("connecting...".to_string())).unwrap();
            tx.send(TransferMsg::Output("authenticating code...".to_string())).unwrap();
            app.poll_transfer();
            assert_eq!(app.croc_status_detail, "Sender found; verifying shared code…");
            let (tx2, rx2) = mpsc::channel();
            app.transfer_rx = Some(rx2);
            tx2.send(TransferMsg::Error(raw.to_string())).unwrap();
            app.poll_transfer();
            match &app.transfer_state {
                TransferState::Failed(msg) => assert!(msg.contains(expected), "unexpected message for {raw}: {msg}"),
                other => panic!("expected Failed for {raw}, got {other:?}"),
            }
            assert!(app.transfer_log.iter().any(|line| line == raw));
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn non_windows_never_schedules_automatic_croc_updates() {
        let mut app = DataBeamApp::default();
        app.tool_statuses = vec![crate::backend::ToolStatus {
            tool: crate::backend::Tool::Croc,
            available: true,
            path: Some("unused-croc".to_string()),
            version: None,
        }];
        let ctx = eframe::egui::Context::default();
        for startup_done in [false, true] {
            app.croc_update_startup_check_done = startup_done;
            app.croc_update_last_check_at = Some(0.0);
            app.animation_time = DataBeamApp::CROC_UPDATE_INTERVAL_SECS + 1.0;
            app.maybe_trigger_croc_update_check(&ctx);
            assert_eq!(app.croc_update_phase, super::CrocUpdatePhase::Idle);
            assert!(app.croc_update_check_rx.is_none());
            assert_eq!(app.croc_update_startup_check_done, startup_done);
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn non_windows_settings_allow_tray_without_creating_native_objects() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        std::fs::write(&path, r#"{"minimize_to_tray":true,"tray_debug_log":true}"#).unwrap();
        let _guard = SettingsFileGuard::set(&path);
        let mut app = DataBeamApp::default();
        assert!(!app.minimize_to_tray);
        app.load_user_settings();
        assert!(app.minimize_to_tray);
        assert!(!app.tray_debug_log);
        assert!(app.tray_state.is_none());
        assert!(app.tray_action_rx.is_none());
    }

    #[test]
    fn non_windows_macos_close_waits_for_minimization_before_dock_restore() {
        let _guard = crate::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = DataBeamApp::default();
        let ctx = egui::Context::default();
        app.transfer_state = super::TransferState::Running;
        app.transfer_progress = 0.5;
        for _ in 0..3 {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                app.hide_to_tray(ctx);
                // A second egui pass, or Cocoa's animation, can leave the
                // native window unminimized before our command takes effect.
                app.sync_native_minimized_state(ctx, Some(false));
                app.sync_native_minimized_state(ctx, Some(false));
            });
            assert!(app.window_in_tray, "pending close must not be treated as a Dock restore");
            assert!(app.macos_hide_pending);
            assert!(!app.macos_tray_is_hidden(), "visible window must still be drawn during minimization");
            assert!(!output.viewport_output[&egui::ViewportId::ROOT].commands.iter()
                .any(|command| matches!(command, egui::ViewportCommand::Minimized(false))));
            app.sync_native_minimized_state(&ctx, Some(true));
            assert!(app.window_in_tray);
            assert!(!app.macos_hide_pending);
            assert!(app.macos_tray_is_hidden());
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                app.sync_native_minimized_state(ctx, Some(false));
            });
            assert!(!app.window_in_tray);
            assert!(output.viewport_output[&egui::ViewportId::ROOT].commands.iter()
                .any(|command| matches!(command, egui::ViewportCommand::Minimized(false))));
            assert_eq!(app.transfer_state, super::TransferState::Running);
            assert_eq!(app.transfer_progress, 0.5);
        }
    }

    #[test]
    fn non_windows_macos_explicit_tray_show_can_cancel_a_pending_close() {
        let _guard = crate::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = DataBeamApp::default();
        let ctx = egui::Context::default();
        app.hide_to_tray(&ctx);
        app.sync_native_minimized_state(&ctx, Some(false));
        assert!(app.macos_hide_pending);
        app.apply_tray_action(&ctx, crate::tray::TrayAction::Show);
        assert!(!app.window_in_tray);
        assert!(!app.macos_hide_pending);
        app.sync_native_minimized_state(&ctx, Some(false));
        assert!(!app.window_in_tray);
    }

    #[test]
    fn non_windows_macos_dock_restore_clears_stale_minimized_cache_and_keeps_transfer() {
        let _guard = crate::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let mut app = DataBeamApp::default();
        let ctx = egui::Context::default();
        app.transfer_state = super::TransferState::Running;
        app.transfer_progress = 0.5;
        app.sync_native_minimized_state(&ctx, Some(true));
        assert!(app.window_in_tray);
        let mut input = egui::RawInput::default();
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
        let output = ctx.run(input, |ctx| {
            // Cocoa has restored the window while egui still says minimized.
            assert_eq!(ctx.input(|i| i.viewport().minimized), Some(true));
            app.sync_native_minimized_state(ctx, Some(false));
        });
        assert!(!app.window_in_tray);
        assert!(output.viewport_output[&egui::ViewportId::ROOT].commands.iter()
            .any(|command| matches!(command, egui::ViewportCommand::Minimized(false))));
        assert_eq!(app.transfer_state, super::TransferState::Running);
        assert_eq!(app.transfer_progress, 0.5);
        app.sync_native_minimized_state(&ctx, None);
        assert!(!app.window_in_tray);
    }

    #[test]
    fn up_to_date_check_leaves_confirmation_log() {
        use super::{CrocUpdateCheck, CrocUpdateCheckResult, CrocUpdatePhase};

        // Regression: UpToDate used to go Idle silently, so a finished
        // check was indistinguishable from a no-op.
        let mut app = DataBeamApp::default();
        let (tx, rx) = mpsc::channel();
        app.croc_update_check_rx = Some(rx);
        app.croc_update_phase = CrocUpdatePhase::Checking;
        tx.send(CrocUpdateCheckResult {
            check: Ok(CrocUpdateCheck::UpToDate {
                version: "v11.5.2".to_string(),
                raw: "croc v11.5.2 is up to date.".to_string(),
            }),
            binary: "croc".to_string(),
        })
        .expect("send check result");
        app.poll_croc_update(&eframe::egui::Context::default());
        assert_eq!(app.croc_update_phase, CrocUpdatePhase::Idle);
        assert!(app.transfer_log.iter().any(|l| l.contains("up to date")
            && l.contains("v11.5.2")));
    }

    #[test]
    fn croc_random_send_has_share_code_and_completes_from_a_fresh_state() {
        use crate::backend::TransferMsg;
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        for (custom, code) in [
            (false, "lip-swab-jab"),
            (true, "custom-secret"),
            (false, "july-wake-flint"),
        ] {
            app.reset_transfer();
            app.croc_use_custom_code = custom;
            if custom {
                app.transfer_code = Some(code.to_string());
            }
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::Code(code.to_string())).unwrap();
            tx.send(TransferMsg::Output(format!(
                "croc --relay 142.132.189.179:9009 {code} (code copied to clipboard)"
            )))
            .unwrap();
            app.poll_transfer();
            // These are the conditions that make Copy Code and Show QR visible.
            assert_eq!(app.transfer_code.as_deref(), Some(code));
            assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
            tx.send(TransferMsg::Completed).unwrap();
            app.poll_transfer();
            assert_eq!(app.transfer_state, TransferState::Completed);
            assert_eq!(app.transfer_code.as_deref(), Some(code));
        }
    }

    #[test]
    fn payload_progress_parses_mib_ratio() {        let line = "Downloading ... 8.98 MiB/19.02 MiB 35.34 MiB/s";
        let (done, total) = parse_payload_progress(line).expect("payload progress");
        assert!(done > 0);
        assert!(total > done);
    }

    #[test]
    fn payload_progress_parses_spaced_ratio() {
        let line = "progress 11 MB / 22 MB speed 5 MB/s";
        let (done, total) = parse_payload_progress(line).expect("payload progress");
        assert_eq!(done * 2, total);
    }

    #[test]
    fn payload_progress_parses_mixed_units() {
        let line = "Downloading ... [##>-----] 57.0 MB/6.3 GB 10.08 MiB/s";
        let (done, total) = parse_payload_progress(line).expect("payload progress");
        assert!(done > 50 * 1024 * 1024);
        assert!(total > 6_000_000_000);
        assert!(total > done);
    }

    #[test]
    fn croc_file_counter_progress_parses() {
        let line = "f_99.bin  100% |████████████████████| (16/16 kB, 1.5 MB/s) 300/300";
        let (done, total) = parse_croc_file_counter_progress(line).expect("counter progress");
        assert_eq!(done, 300);
        assert_eq!(total, 300);
    }

    #[test]
    fn croc_file_counter_progress_parses_small_totals() {
        let line = "tiny.bin 100% |████████████████████| (6/6 kB, 1.0 MB/s) 3/3";
        let (done, total) = parse_croc_file_counter_progress(line).expect("counter progress");
        assert_eq!(done, 3);
        assert_eq!(total, 3);
    }

    #[test]
    fn croc_file_counter_progress_ignores_stage_ratio() {
        let line = "[1/4] Getting sizes... [00:00:00]";
        assert!(parse_croc_file_counter_progress(line).is_none());
    }

    #[test]
    fn croc_total_size_hint_parses() {
        // croc's session header uses base-1024 units: 6.4 GB -> 6.4 * 1024^3
        let line = "Sending 57865 files (6.4 GB)";
        let total = parse_croc_total_size_hint(line).expect("croc total");
        assert!(total > 6_800_000_000u64, "unexpected total: {total}");
        assert!(total < 6_900_000_000u64, "unexpected total: {total}");
    }

    #[test]
    fn croc_total_size_hint_uses_binary_units() {
        // Real capture: payload of 62,974,560 bytes printed as "60.1 MB".
        let line = "Receiving 4 files (60.1 MB)";
        let total = parse_croc_total_size_hint(line).expect("croc total");
        assert_eq!(total, 63_019_417);
    }

    #[test]
    fn croc_total_size_hint_ignores_per_file_lines() {
        let line = "sending databeam_QWIXer/readme.txt (6.0 KB)";
        assert!(parse_croc_total_size_hint(line).is_none());
    }

    #[test]
    fn croc_bar_frame_parses_mid_transfer() {
        let line =
            "\rscan641.pdf  56% |███████             | (56.2/600.7 MB, 4.46 MB/s) [1m3s:2m3s]";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.file_name, "scan641.pdf");
        assert_eq!(frame.done_bytes, 56_200_000);
        assert_eq!(frame.total_bytes, 600_700_000);
        assert_eq!(frame.speed_bps, Some(4_460_000.0));
        assert_eq!(frame.eta_secs, Some(123.0));
    }

    #[test]
    fn croc_bar_frame_parses_single_digit_percent() {
        let line = "\rtiny.bin   9% |█                   | (16/16 kB, 1.5 MB/s) [0s:0s]";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.file_name, "tiny.bin");
        assert_eq!(frame.done_bytes, 16_000);
        assert_eq!(frame.total_bytes, 16_000);
        assert_eq!(frame.speed_bps, Some(1_500_000.0));
        assert_eq!(frame.eta_secs, Some(0.0));
    }

    #[test]
    fn croc_bar_frame_final_frame_has_no_brackets() {
        let line = "\rf.bin 100% |████████████████████| (1500/1500 B, 1.0 MB/s)";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.done_bytes, 1500);
        assert_eq!(frame.total_bytes, 1500);
        assert_eq!(frame.speed_bps, Some(1_000_000.0));
        assert_eq!(frame.eta_secs, None);
    }

    #[test]
    fn croc_bar_frame_parses_mixed_suffixes() {
        let line =
            "\rbig.iso  42% |████████            | (210 MB/5 GB, 12.5 MB/s) [4m10s:5m50s]";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.done_bytes, 210_000_000);
        assert_eq!(frame.total_bytes, 5_000_000_000);
        assert_eq!(frame.speed_bps, Some(12_500_000.0));
        assert_eq!(frame.eta_secs, Some(350.0));
    }

    #[test]
    fn croc_bar_frame_without_speed_is_ok() {
        let line = "\rf.bin  10% |██                  | (60.07/600.7 MB)";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.done_bytes, 60_070_000);
        assert_eq!(frame.total_bytes, 600_700_000);
        assert_eq!(frame.speed_bps, None);
        assert_eq!(frame.eta_secs, None);
    }

    #[test]
    fn croc_bar_frame_rejects_non_frames() {
        assert!(parse_croc_bar_frame("").is_none());
        assert!(parse_croc_bar_frame("[1/4] Getting sizes... [00:00:00]").is_none());
        assert!(parse_croc_bar_frame("Sending 2 files (6.4 GB)").is_none());
        assert!(
            parse_croc_bar_frame("n abc r 123/0 i 474 # hash [] 6.7 KiB/6.7 KiB").is_none(),
            "sendme lines must not match"
        );
        assert!(parse_croc_bar_frame("50% off sale |buy now| today").is_none());
    }

    #[test]
    fn go_duration_parses_variants() {
        assert_eq!(parse_go_duration("45s"), Some(45.0));
        assert_eq!(parse_go_duration("2m3s"), Some(123.0));
        assert_eq!(parse_go_duration("1h4m5s"), Some(3845.0));
        assert_eq!(parse_go_duration("1m30.5s"), Some(90.5));
        assert_eq!(parse_go_duration("0s"), Some(0.0));
        assert_eq!(parse_go_duration(""), None);
        assert_eq!(parse_go_duration("00:00:00"), None);
        assert_eq!(parse_go_duration("abc"), None);
    }

    #[test]
    fn eta_formatting_compacts() {
        assert_eq!(format_eta_compact(45.0), "45s");
        assert_eq!(format_eta_compact(123.0), "2m 3s");
        assert_eq!(format_eta_compact(3723.0), "1h 2m");
        assert_eq!(format_eta_compact(0.0), "--");
        assert_eq!(format_eta_compact(-1.0), "--");
    }

    #[test]
    fn sendme_panel_shows_eta_and_files() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Receive;
        app.transfer_speed_bps = Some(100_000.0);
        app.sendme_total_items = Some(5);
        let panel = app.build_sendme_panel_data(0.5, 500_000, 1_500_000);
        assert_eq!(panel.title, "Receiving\u{2026}");
        assert_eq!(panel.detail_left.as_deref(), Some("5 files"));
        assert_eq!(panel.rate_value, "97.7 KB/s");
        assert_eq!(panel.eta_value, "10s");
    }

    #[test]
    fn average_speed_uses_payload_window() {
        let mut app = DataBeamApp::default();
        app.transfer_payload_start_time = Some(10.0);
        app.transfer_end_time = Some(130.0);
        app.transfer_done_bytes = Some(600_700_000);
        let avg = app.average_transfer_speed_bps().expect("avg speed");
        assert!((avg - 600_700_000.0 / 120.0).abs() < 1.0);

        // Falls back to the session start when no payload timestamp exists.
        let mut app = DataBeamApp::default();
        app.transfer_start_time = Some(0.0);
        app.transfer_end_time = Some(10.0);
        app.transfer_done_bytes = Some(1000);
        assert!((app.average_transfer_speed_bps().unwrap() - 100.0).abs() < 1e-6);

        assert!(DataBeamApp::default().average_transfer_speed_bps().is_none());
    }

    #[test]
    fn croc_frames_accumulate_across_files() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        // Real total: 2 x 1536 B = 3072 B, printed base-1024 as "3.0 kB".
        app.update_transfer_metrics_from_log("Receiving 2 files (3.0 kB)");
        assert_eq!(app.transfer_total_bytes, Some(3072));

        app.animation_time = 1.0;
        app.update_transfer_metrics_from_log(
            "\ra.bin  50% |██████████          | (768/1536 B, 1.0 MB/s) [0s:2s]",
        );
        assert_eq!(app.croc_completed_bytes, 0);
        assert_eq!(app.transfer_done_bytes, Some(768));
        assert!((app.transfer_progress - 0.25).abs() < 1e-4);

        app.animation_time = 2.0;
        app.update_transfer_metrics_from_log(
            "\ra.bin 100% |████████████████████| (1536/1536 B, 1.0 MB/s)",
        );

        app.animation_time = 3.0;
        app.update_transfer_metrics_from_log(
            "\rb.bin   5% |█                   | (75/1536 B, 900 kB/s) [0s:2s]",
        );
        assert_eq!(app.croc_completed_bytes, 1536);
        assert_eq!(app.transfer_done_bytes, Some(1611));
        let expected = 1611.0f32 / 3072.0;
        assert!((app.transfer_progress - expected).abs() < 1e-4);
    }

    #[test]
    fn croc_bar_frame_parses_trailing_file_counter() {
        let line = "\ra.txt 100% |████████████████████| (30/30 kB, 11 MB/s) 1/4";
        let frame = parse_croc_bar_frame(line).expect("frame");
        assert_eq!(frame.file_index, Some(1));
        assert_eq!(frame.file_count, Some(4));
        assert_eq!(frame.eta_secs, None);
        assert_eq!(frame.done_bytes, 30_000);
        assert_eq!(frame.total_bytes, 30_000);
    }

    #[test]
    fn croc_frames_fold_duplicate_filenames() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        app.transfer_total_bytes = Some(90_000);

        app.animation_time = 1.0;
        app.update_transfer_metrics_from_log(
            "\rdup.txt   0% |                    | ( 0 B/15 kB) [0s:0s]",
        );
        app.animation_time = 2.0;
        app.update_transfer_metrics_from_log(
            "\rdup.txt 100% |████████████████████| (15/15 kB, 5.7 MB/s) 1/2",
        );
        assert_eq!(app.croc_completed_bytes, 0);
        assert_eq!(app.croc_file_progress, Some((1, 2)));

        // Second file with the SAME name: its blank 0% frame must trigger the fold.
        app.animation_time = 3.0;
        app.update_transfer_metrics_from_log(
            "\rdup.txt   0% |                    | ( 0 B/15 kB) [0s:0s]",
        );
        assert_eq!(app.croc_completed_bytes, 15_000);

        app.animation_time = 4.0;
        app.update_transfer_metrics_from_log(
            "\rdup.txt 100% |████████████████████| (15/15 kB, 5.7 MB/s) 2/2",
        );
        assert_eq!(app.croc_completed_bytes, 15_000);
        assert_eq!(app.transfer_done_bytes, Some(30_000));
        assert_eq!(app.croc_file_progress, Some((2, 2)));
    }

    #[test]
    fn croc_preparation_keeps_code_hidden_and_payload_metrics_empty_until_ready() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Started).unwrap();
        tx.send(TransferMsg::Output(
            "croc supa677 (code copied to clipboard)".into(),
        ))
        .unwrap();
        tx.send(TransferMsg::Output(
            "Hashing X:\\Games\\large.bin  75% |██████  | (750/1000 MB, 100 MB/s) [7s:2s]".into(),
        ))
        .unwrap();
        tx.send(TransferMsg::PreparationProgress(crate::backend::PreparationProgress {
            done: 750_000_000, total: 4_000_000_000, speed_bps: 25_000_000.0,
        })).unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_phase, TransferPhase::Preparing);
        assert_eq!(app.transfer_code, None);
        assert_eq!(app.transfer_progress, 0.0);
        assert_eq!(app.transfer_done_bytes, None);
        assert_eq!(app.transfer_payload_start_time, None);
        let panel = app.build_preparation_panel_data().unwrap();
        assert!(panel.title.starts_with("Preparing files"));
        assert_eq!(panel.progress, 0.1875);
        assert_eq!(panel.eta_value, "2m 10s");
        assert!(panel.transferred_label.ends_with("3.7 GB"));
        assert_eq!(
            panel.detail_left.as_deref(),
            Some("Hashing files")
        );

        tx.send(TransferMsg::Code("supa677".into())).unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_code.as_deref(), Some("supa677"));
        assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
        assert!(app.build_preparation_panel_data().is_none());
        assert_eq!(app.transfer_payload_start_time, None);
        app.animation_time = 20.0;
        tx.send(TransferMsg::Output("Sending (->203.0.113.1:9009)".into()))
            .unwrap();
        tx.send(TransferMsg::Output(
            "large.bin  10% |██      | (100/1000 MB, 10 MB/s) [10s:1m30s]".into(),
        ))
        .unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
        assert_eq!(app.transfer_progress, 0.025);
        assert_eq!(app.transfer_done_bytes, Some(100_000_000));
        assert_eq!(app.croc_completed_bytes, 0);
        app.reset_transfer();
        assert!(app.preparation_progress.is_none());
    }

    #[test]
    fn croc_overall_telemetry_supersedes_legacy_file_bars() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.transfer_state = TransferState::Running;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::CrocProgress(crate::backend::CrocProgress {
            done: 250, total: 400, speed_bps: 50.0, files_done: 1, files_total: 3,
        })).unwrap();
        tx.send(TransferMsg::Output("second.bin  10% |█ | (30/300 B, 1 B/s) [0s:1s]".into())).unwrap();
        tx.send(TransferMsg::Output(" 2/3".into())).unwrap();
        tx.send(TransferMsg::Progress(0.99)).unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_done_bytes, Some(250));
        assert_eq!(app.transfer_total_bytes, Some(400));
        assert_eq!(app.transfer_progress, 0.625);
        assert_eq!(app.croc_file_progress, Some((1, 3)));
        tx.send(TransferMsg::CrocVerifying).unwrap();
        app.poll_transfer();
        assert_eq!(app.build_croc_panel_data(app.transfer_progress, 250, 400).title, "Verifying files…");
        assert_eq!(app.transfer_done_bytes, Some(250));
        app.reset_transfer();
        assert!(!app.croc_has_overall_progress);
    }

    #[test]
    fn croc_rate_and_eta_use_engine_window_without_cli_average() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::CrocRate(100_000.0)).unwrap();
        app.poll_transfer();
        assert_eq!(app.panel_rate_eta(100_000, 1_000_000, false).1, "9s");
        tx.send(TransferMsg::CrocRate(10_000.0)).unwrap();
        app.poll_transfer();
        assert_eq!(app.panel_rate_eta(100_000, 1_000_000, false).1, "1m 30s");
        app.update_transfer_metrics_from_log("big.bin  10% |██   | (100/1000 kB, 100 kB/s) [1s:9s]");
        assert_eq!(app.transfer_speed_bps, Some(10_000.0));
        tx.send(TransferMsg::CrocRate(0.0)).unwrap();
        app.poll_transfer();
        assert_eq!(app.panel_rate_eta(100_000, 1_000_000, false), ("0 B/s".into(), "--".into()));
        app.transfer_speed_bps = Some(25_600.0);
        app.transfer_rate_updated_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(3));
        assert_eq!(app.panel_rate_eta(100_000, 1_000_000, false), ("25.0 KB/s".into(), "35s".into()));
        app.transfer_speed_bps = Some(100_000.0);
        app.transfer_rate_updated_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(7));
        assert_eq!(app.panel_rate_eta(100_000, 1_000_000, false), ("0 B/s".into(), "--".into()));
        // Structured Sendme receive progress transitions directly from Preparing and keeps slow rates.
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_phase = TransferPhase::Preparing;
        app.transfer_speed_bps = None;
        let (rx_tx, rx_rx) = mpsc::channel();
        app.transfer_rx = Some(rx_rx);
        rx_tx.send(TransferMsg::SendmeReceiveProgress {
            done: 256_000,
            total: 100_000_000,
            speed_bps: 25_600.0,
        }).unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
        assert_eq!(app.transfer_done_bytes, Some(256_000));
        assert_eq!(app.transfer_speed_bps, Some(25_600.0));
    }

    #[test]
    fn native_windowed_rate_is_not_overwritten_by_byte_counter_jumps() {
        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            for view in [AppView::Send, AppView::Receive] {
                let mut app = DataBeamApp::default();
                app.selected_tool = tool;
                app.view = view;
                app.transfer_speed_bps = Some(50_000.0);
                app.last_done_speed_sample = Some((1.0, 0));
                app.animation_time = 1.5;
                app.transfer_done_bytes = Some(1_000_000_000);
                app.update_derived_speed_from_done_bytes();
                assert_eq!(app.transfer_speed_bps, Some(50_000.0));
                assert_eq!(app.panel_rate_eta(950_000, 1_000_000, false).1, "1s");
            }
        }
    }

    #[test]
    fn croc_panel_silence_does_not_claim_finalization_or_verification() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.croc_bar_file = Some("big.bin".to_string());
        app.croc_last_frame_at = Some(10.0);

        for view in [AppView::Send, AppView::Receive] {
            app.view = view;
            app.animation_time = 11.0;
            let panel = app.build_croc_panel_data(0.75, 75, 100);
            assert!(!panel.title.contains("waiting for progress"));

            app.animation_time = 20.0;
            for (progress, done) in [(0.75, 75), (1.0, 100)] {
                let panel = app.build_croc_panel_data(progress, done, 100);
                assert!(panel.title.contains("waiting for progress"));
                assert!(!panel.title.contains("Finalizing"));
                assert!(!panel.title.contains("verifying"));
                assert_eq!(panel.progress, progress);
                assert_eq!(panel.eta_value, "--");
                assert_eq!(panel.rate_value, "--");
            }
        }
    }

    #[test]
    fn croc_hashing_and_file_inventory_do_not_advance_payload_progress() {
        for view in [AppView::Send, AppView::Receive] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            app.view = view;
            app.transfer_state = TransferState::Running;
            app.update_transfer_metrics_from_log(
                "Hashing X:\\Games\\large.bin  75% |██████  | (750/1000 MB, 100 MB/s) [7s:2s]",
            );
            assert_eq!(app.transfer_phase, TransferPhase::Preparing);
            assert_eq!(app.preparing_progress, 0.0);
            assert_eq!(app.transfer_done_bytes, None);
            assert_eq!(app.transfer_payload_start_time, None);

            app.transfer_phase = TransferPhase::Transferring;
            app.transfer_total_bytes = Some(26_800_000_000);
            app.transfer_done_bytes = Some(20_100_000_000);
            app.transfer_progress = 0.75;
            app.croc_bar_file = Some("payload.bin".into());
            app.croc_bar_done = 100_000;
            app.croc_completed_bytes = 20_099_900_000;
            for line in [
                "Sending 688 files (26.8 GB)",
                "Sending 689 files (26.8 GB)",
                "Sending 690 files (26.8 GB)",
                "Sending 691 files and 15 folders (26.8 GB)",
                "Hashing X:\\Games\\large.bin 100% |████████| (1000/1000 MB, 100 MB/s)",
            ] {
                app.update_transfer_metrics_from_log(line);
                assert_eq!(app.transfer_done_bytes, Some(20_100_000_000));
                assert_eq!(app.transfer_progress, 0.75);
                assert_eq!(app.croc_bar_file.as_deref(), Some("payload.bin"));
                assert_eq!(app.croc_completed_bytes, 20_099_900_000);
            }
            app.update_transfer_metrics_from_log(
                "payload.bin 100% |████████| (200/200 kB, 10 MB/s)",
            );
            assert_eq!(app.transfer_done_bytes, Some(20_100_100_000));
        }
    }

    #[test]
    fn sendme_imported_size_hint_parses() {
        let line = "imported directory /tmp/sample, 6.4 GiB, hash abcdef";
        let total = parse_sendme_imported_size_hint(line).expect("sendme imported size");
        assert!(total > 6 * 1024 * 1024 * 1024);
    }

    #[test]
    fn sendme_total_files_hint_parses() {
        let line = "importing 500 files [00:00:00]";
        let total = parse_sendme_total_files_hint(line).expect("total files");
        assert_eq!(total, 500);
    }

    #[test]
    fn sendme_item_index_parses() {
        let line = "n abc r 123/0 i 474 # hash [] 6.7 KiB/6.7 KiB";
        let idx = parse_sendme_item_index(line).expect("item index");
        assert_eq!(idx, 475);
    }

    #[test]
    fn croc_waiting_ignores_per_file_progress_lines() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_total_bytes = Some((6.4_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log("file_download.py 2628/57865");

        assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
        assert!(app.transfer_done_bytes.is_none());
        assert!(app.transfer_progress <= f32::EPSILON);
    }

    #[test]
    fn croc_switches_to_transferring_on_peer_line_then_uses_file_counter_progress() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;

        app.update_transfer_metrics_from_log("Sending 57865 files (6.4 GB)");
        assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
        let total = app
            .transfer_total_bytes
            .expect("total bytes from summary line");
        assert_eq!(total, 6_871_947_673);

        app.update_transfer_metrics_from_log("Sending (->192.168.1.60:56052)");
        assert_eq!(app.transfer_phase, TransferPhase::Transferring);

        // Before any progressbar frame arrives, the file-counter model drives
        // overall progress.
        app.update_transfer_metrics_from_log("file_download.py 2628/57865");

        let p = app.effective_progress();
        assert!(p > 0.04 && p < 0.05, "unexpected overall progress: {p}");
        let done = app.transfer_done_bytes.expect("derived done bytes");
        assert!(done > 200 * 1024 * 1024, "unexpected done bytes: {done}");
    }

    #[test]
    fn croc_frame_progress_supersedes_file_counter_model() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        app.croc_file_progress = Some((2628, 57865));
        app.transfer_total_bytes = Some(6_400_000_000);

        app.animation_time = 1.0;
        app.update_transfer_metrics_from_log(
            "\rfile_download.py  56% |███████             | (3.4/6.1 GB, 44.6 MB/s) [1m3s:1m13s]",
        );

        assert_eq!(app.croc_bar_done, 3_400_000_000);
        assert_eq!(app.transfer_speed_bps, Some(44_600_000.0));
        let p = app.effective_progress();
        let expected = 3_400_000_000f32 / 6_400_000_000.0;
        assert!((p - expected).abs() < 1e-4, "unexpected progress: {p}");
    }

    #[test]
    fn sendme_waiting_ignores_zero_payload_lines_on_sender() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_total_bytes = Some((6.4_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log("Downloading ... [----] 0 B/6.4 GB 0 B/s");

        assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
        assert!(app.transfer_done_bytes.is_none());
        assert!(app.transfer_progress <= f32::EPSILON);
    }

    #[test]
    fn sendme_waiting_switches_to_transferring_when_payload_bytes_appear() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_total_bytes = Some((6.4_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log(
            "Downloading ... [##>------] 168.6 MB/6.4 GB 10.0 MB/s",
        );

        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
        let done = app.transfer_done_bytes.expect("done bytes");
        assert!(done > 150 * 1024 * 1024);
    }

    #[test]
    fn sendme_waiting_switches_to_transferring_on_downloading_stage_zero_bytes() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_total_bytes = Some((6.4_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log(
            "[3/4] Downloading ... [------------------------] 0 B/6.4 GB 0 B/s",
        );

        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
        assert_eq!(app.transfer_done_bytes.unwrap_or(0), 0);
    }

    #[test]
    fn sendme_receive_ignores_non_downloading_payload_lines() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        app.transfer_total_bytes = Some((6.8_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log(
            "n 99549f9de3 r 31724666896/0 i 0 # f706408fbb [] 15.66 KiB/15.66 KiB",
        );

        assert!(app.transfer_done_bytes.is_none());
        assert!(app.transfer_progress <= f32::EPSILON);
    }

    #[test]
    fn sendme_receive_progress_is_monotonic() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        app.transfer_total_bytes = Some((6.85_f64 * 1024.0 * 1024.0 * 1024.0) as u64);

        app.update_transfer_metrics_from_log(
            "Downloading ... [00:05:49] [###########>--] 5.73 GiB/6.85 GiB 20.08 MiB/s",
        );
        let first_done = app.transfer_done_bytes.expect("first done");

        app.update_transfer_metrics_from_log(
            "Downloading ... [00:05:50] [##########>---] 4.60 GiB/6.85 GiB 12.00 MiB/s",
        );
        let second_done = app.transfer_done_bytes.expect("second done");

        assert!(second_done >= first_done);
    }

    #[test]
    fn croc_text_marker_without_colon_parses() {
        let line = "received text hello from croc";
        let text = extract_croc_received_text(line).expect("text parsed");
        assert_eq!(text, "hello from croc");
    }

    #[test]
    fn croc_complete_received_text_keeps_whitespace_and_uses_inline_view() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        let text = format!("\n  \"start\"\r\n\n{}\nerror: file --overwrite\n\n", "x".repeat(20_000));
        tx.send(TransferMsg::ReceivedText(text.clone())).unwrap();
        app.poll_transfer();
        assert_eq!(app.croc_received_text.as_deref(), Some(text.as_str()));
        assert!(!app.croc_text_popup_open, "received text should not force a popup");
        assert!(!app.transfer_log.iter().any(|line| line.contains("--overwrite")));
    }

    #[test]
    fn sendme_route_updates_follow_the_payload_and_reset_between_transfers() {
        use super::SendmeRoute;

        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Receive;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);

            // Croc's ticket handoff must never determine Sendme's data path.
            tx.send(TransferMsg::Output("Receiving (<-203.0.113.1:9009)".into())).unwrap();
            app.poll_transfer();
            assert_eq!(app.sendme_route, None);

            for route in [Some(SendmeRoute::Relay), Some(SendmeRoute::Direct), None] {
                tx.send(TransferMsg::SendmeRoute(route)).unwrap();
                app.poll_transfer();
                assert_eq!(app.sendme_route, route);
            }
            assert!(app.transfer_log.iter().any(|line| line == "Transfer mode: Relay"));
            assert!(app.transfer_log.iter().any(|line| line == "Transfer mode: Direct"));

            tx.send(TransferMsg::SendmeRoute(Some(SendmeRoute::Direct))).unwrap();
            app.poll_transfer();
            app.reset_transfer();
            assert_eq!(app.sendme_route, None);
        }
    }

    #[test]
    fn sendme_sender_route_persists_to_completed_state_and_history_and_clears_on_waiting() {
        use super::{CrocRoute, SendmeRoute};

        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Send;
            app.transfer_state = TransferState::Running;
            app.transfer_phase = TransferPhase::WaitingForReceiver;
            app.sendme_one_shot = true;
            app.transfer_total_bytes = Some(1024);
            app.active_send_entry = Some(crate::croc_history::SendEntry {
                id: "send-route-test".into(),
                mode: match tool {
                    SelectedTool::EazySendme => crate::croc_history::TransferEngine::EasySendMe,
                    _ => crate::croc_history::TransferEngine::Sendme,
                },
                title: "payload.bin".into(),
                total: 1024,
                ..Default::default()
            });
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);

            tx.send(TransferMsg::SendmeRoute(Some(SendmeRoute::Direct))).unwrap();
            tx.send(TransferMsg::SenderTransferActivity).unwrap();
            tx.send(TransferMsg::SendmeSenderProgress {
                done: 1024,
                total: 1024,
                speed_bps: 1024.0,
            })
            .unwrap();
            tx.send(TransferMsg::PeerDisconnected).unwrap();
            app.poll_transfer();

            assert_eq!(app.transfer_state, TransferState::Completed);
            assert_eq!(app.sendme_route, Some(SendmeRoute::Direct));
            assert_eq!(
                app.active_send_entry.as_ref().and_then(|e| e.route),
                Some(CrocRoute::Direct)
            );
            assert!(app.transfer_log.iter().any(|line| line == "Transfer mode: Direct"));

            // In Broadcast (!one_shot), returning to WaitingForReceiver clears the previous cycle's route.
            app.selected_tool = SelectedTool::Sendme;
            app.transfer_state = TransferState::Running;
            app.sendme_one_shot = false;
            app.sendme_had_transfer = true;
            app.sendme_route = Some(SendmeRoute::Relay);
            let (btx, brx) = mpsc::channel();
            app.transfer_rx = Some(brx);
            btx.send(TransferMsg::WaitingForReceiver).unwrap();
            app.poll_transfer();
            assert_eq!(app.sendme_route, None);
        }
    }

    #[test]
    fn croc_route_events_override_the_initial_direction_and_follow_upgrades() {
        use super::CrocRoute;

        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Output("Receiving (<-203.0.113.1)".into())).unwrap();
        app.poll_transfer();
        assert_eq!(app.croc_route, Some(CrocRoute::Relay));
        for route in [Some(CrocRoute::Derp), Some(CrocRoute::Direct), Some(CrocRoute::Relay), None] {
            tx.send(TransferMsg::CrocRoute(route)).unwrap();
            app.poll_transfer();
            assert_eq!(app.croc_route, route);
        }
        assert!(DataBeamApp::format_history_metadata(None, None, Some(CrocRoute::Derp)).contains("DERP relay"));
        assert!(DataBeamApp::format_history_metadata(None, None, Some(CrocRoute::Relay)).contains("Relay"));
    }

    #[test]
    fn croc_text_from_output_sequence_parses() {
        // A real message may itself look like the app's route annotation.
        for payload in ["hello popup", "Route: via public relay"] {
            let mut app = DataBeamApp::default();
            app.selected_tool = SelectedTool::Croc;
            app.view = AppView::Receive;
            assert!(!app.update_croc_received_text_from_output("Connecting ..."));
            assert!(!app.update_croc_received_text_from_output("Receiving 'text'"));
            assert!(app.update_croc_received_text_from_output(payload));
            assert_eq!(app.croc_received_text.as_deref(), Some(payload));
        }
    }

    #[test]
    fn croc_received_text_ignores_app_route_log() {
        for direction in [
            "Receiving (<-203.0.113.1:9009)",
            "Receiving (192.168.1.2:9009<-192.168.1.3:9009)",
        ] {
            for header_first in [true, false] {
                let mut app = DataBeamApp::default();
                app.selected_tool = SelectedTool::Croc;
                app.view = AppView::Receive;
                let (tx, rx) = mpsc::channel();
                app.transfer_rx = Some(rx);
                tx.send(TransferMsg::Started).unwrap();
                let header = "Receiving text message (11 B)";
                let lines = if header_first {
                    [header, direction]
                } else {
                    [direction, header]
                };
                for line in lines {
                    tx.send(TransferMsg::Output(line.to_string())).unwrap();
                    app.poll_transfer();
                    assert_eq!(app.croc_received_text, None);
                    assert!(!app.croc_text_popup_open);
                }
                assert!(app.transfer_log.iter().any(|line| line.starts_with("Route: ")));
                tx.send(TransferMsg::Output(";ljwpiojpej".to_string())).unwrap();
                tx.send(TransferMsg::Completed).unwrap();
                app.poll_transfer();
                assert_eq!(app.croc_received_text.as_deref(), Some(";ljwpiojpej"));
                assert!(app.croc_text_popup_open);
                assert_eq!(app.transfer_state, TransferState::Completed);
            }
        }
    }

    #[test]
    fn normalize_sendme_ticket_parses_raw_and_command() {
        let raw = "blobabc123def456ghi789jkl";
        assert_eq!(
            normalize_sendme_ticket(raw).as_deref(),
            Some("blobabc123def456ghi789jkl")
        );

        let command = "sendme receive blobabc123def456ghi789jkl";
        assert_eq!(
            normalize_sendme_ticket(command).as_deref(),
            Some("blobabc123def456ghi789jkl")
        );
    }

    #[test]
    fn sendme_waiting_switches_to_transferring_on_n_line_output() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_code = Some("blobxyz".to_string());
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        // This test simulates output from a command, but doesn't actually run one.
        // The `cmd.current_dir` change is for actual command execution, not this test setup.
        // Therefore, no change is needed here.
        tx.send(TransferMsg::Output(
            "n 99549f9de3 r 31724666896/0 i 0 # f706408fbb".to_string(),
        ))
        .expect("send output");
        drop(tx);

        app.poll_transfer();

        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
    }

    #[test]
    fn sendme_preparation_is_separate_from_payload_progress() {
        use crate::backend::PreparationProgress;
        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            for one_shot in [true, false] {
                let mut app = DataBeamApp::default();
                app.selected_tool = tool;
                app.view = AppView::Send;
                app.sendme_one_shot = one_shot;
                app.animation_time = 5.0;
                let (tx, rx) = mpsc::channel();
                app.transfer_rx = Some(rx);
                tx.send(TransferMsg::Started).unwrap();
                tx.send(TransferMsg::PreparationProgress(PreparationProgress {
                    done: 500,
                    total: 1000,
                    speed_bps: 100.0,
                }))
                .unwrap();
                app.poll_transfer();
                let panel = app.build_preparation_panel_data().unwrap();
                assert_eq!(panel.progress, 0.5);
                assert_eq!(panel.eta_value, "5s");
                assert_eq!(app.transfer_progress, 0.0);
                assert_eq!(app.transfer_done_bytes, None);
                assert_eq!(app.transfer_speed_bps, None);
                assert_eq!(app.transfer_payload_start_time, None);

                tx.send(TransferMsg::PreparationProgress(PreparationProgress {
                    done: 1000,
                    total: 1000,
                    speed_bps: 100.0,
                }))
                .unwrap();
                app.poll_transfer();
                assert_eq!(app.build_preparation_panel_data().unwrap().eta_value, "0s");
                tx.send(TransferMsg::WaitingForReceiver).unwrap();
                app.poll_transfer();
                assert_eq!(app.transfer_phase, TransferPhase::WaitingForReceiver);
                assert!(app.build_preparation_panel_data().is_none());
                assert_eq!(app.transfer_progress, 0.0);
                app.transfer_total_bytes = Some(1000);
                app.animation_time = 10.0;
                tx.send(TransferMsg::SenderTransferActivity).unwrap();
                tx.send(TransferMsg::Progress(0.25)).unwrap();
                // A delayed preparation event must never regress the phase or payload.
                tx.send(TransferMsg::PreparationProgress(PreparationProgress {
                    done: 1000,
                    total: 1000,
                    speed_bps: 99999.0,
                }))
                .unwrap();
                app.poll_transfer();
                assert_eq!(app.transfer_phase, TransferPhase::Transferring);
                assert_eq!(app.transfer_progress, 0.25);
                assert_eq!(app.transfer_done_bytes, Some(250));
                assert_eq!(app.transfer_payload_start_time, Some(10.0));
                assert!(app.build_preparation_panel_data().is_none());
                assert_ne!(app.transfer_speed_bps, Some(99999.0));
                app.reset_transfer();
                assert!(app.preparation_progress.is_none());
            }
        }
    }

    #[test]
    fn sendme_resumed_sender_uses_cached_baseline_without_a_speed_spike() {
        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Send;
            app.sendme_one_shot = true;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Started).unwrap();
            tx.send(TransferMsg::SenderTransferActivity).unwrap();
            tx.send(TransferMsg::Progress(0.0)).unwrap();
            app.poll_transfer();
            app.animation_time = 10.0;
            tx.send(TransferMsg::SendmeSenderProgress {
                done: 750_000,
                total: 1_000_000,
                speed_bps: 0.0,
            })
            .unwrap();
            app.poll_transfer();
            assert_eq!(app.transfer_progress, 0.75);
            assert_eq!(app.transfer_done_bytes, Some(750_000));
            assert_eq!(app.transfer_speed_bps, None);
            let panel = app.build_sendme_panel_data(
                app.transfer_progress,
                750_000,
                1_000_000,
            );
            assert_eq!(panel.rate_value, "--");
            assert_eq!(panel.eta_value, "--");
            app.animation_time = 11.0;
            tx.send(TransferMsg::SendmeSenderProgress {
                done: 800_000,
                total: 1_000_000,
                speed_bps: 50_000.0,
            })
            .unwrap();
            app.poll_transfer();
            assert_eq!(app.transfer_progress, 0.8);
            assert_eq!(app.transfer_speed_bps, Some(50_000.0));
        }
    }

    #[test]
    fn sendme_sender_activity_switches_to_transferring() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.sendme_one_shot = true;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::SenderTransferActivity)
            .expect("send activity");
        drop(tx);

        app.poll_transfer();

        assert_eq!(app.transfer_phase, TransferPhase::Transferring);
        assert!(app.sendme_had_transfer);
    }

    #[test]
    fn easy_sendme_sender_keeps_sharing_after_receiver_disconnects() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        app.eazysendme_auto_retry = true;
        app.sendme_one_shot = true;
        app.transfer_code = Some("resume-code".into());
        app.eazysendme_ticket = Some("saved-ticket".into());
        app.transfer_progress = 1.0;
        app.sendme_had_transfer = true;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::ReceiverDisconnected).unwrap();

        app.poll_transfer();

        assert_eq!(app.transfer_state, TransferState::Running);
        assert_eq!(app.transfer_phase, TransferPhase::EazyWaitingForPeer);
        assert_eq!(app.transfer_progress, 0.0);
        assert_eq!(app.transfer_code.as_deref(), Some("resume-code"));
        assert_eq!(app.eazysendme_ticket.as_deref(), Some("saved-ticket"));
        assert!(app.eazy_next_retry_time.is_none());

        tx.send(TransferMsg::SenderTransferActivity).unwrap();
        app.poll_transfer();
        assert_eq!(app.transfer_phase, TransferPhase::Transferring);

        tx.send(TransferMsg::Error("Sendme transfer failed on sender side".into())).unwrap();
        app.poll_transfer();
        assert!(matches!(app.transfer_state, TransferState::Failed(_)));
        assert!(app.eazy_next_retry_time.is_some());
    }

    #[test]
    fn easy_sendme_resume_requires_matching_content_from_a_fresh_code() {
        use super::{native_ticket_to_hex_hash, EasyReceiveAttempt};
        let saved_ticket = "blobacxfr74igmsbvsbnn73wcecg5vt3kbzncqwfrdiampuufwnhkublmaaaaafyju2y4tel43bymjvsdax7k5mbrotl2p2lsbdetff6ctftksqhe";
        let saved_hash = native_ticket_to_hex_hash(saved_ticket).unwrap();
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.eazysendme_auto_retry = true;
        app.easy_receive_attempt = EasyReceiveAttempt::SavedTicket;
        app.eazysendme_ticket = Some(saved_ticket.into());
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::SendmeSenderUnavailable("Connection timed out".into())).unwrap();

        app.poll_transfer();

        assert!(matches!(&app.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(hash) if hash == &saved_hash));
        assert!(app.eazy_next_retry_time.is_none());
        assert_eq!(app.eazysendme_ticket.as_deref(), Some(saved_ticket));

        app.transfer_state = TransferState::Running;
        app.eazysendme_ticket = None;
        let other_hash = "0".repeat(64);
        assert_ne!(saved_hash, other_hash);
        app.easy_receive_attempt = EasyReceiveAttempt::RefreshingTicket(other_hash.clone());
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::ReceivedText(saved_ticket.into())).unwrap();
        tx.send(TransferMsg::Completed).unwrap();

        app.poll_transfer();

        assert!(matches!(&app.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(hash) if hash == &other_hash));
        assert!(app.eazysendme_ticket.is_none());
        assert!(app.transfer_handle.is_none());
        assert!(app.eazysendme_code_ticket_map.is_empty());
    }

    #[test]
    fn sendme_one_shot_incomplete_on_early_peer_disconnect() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.sendme_one_shot = true;
        app.transfer_phase = TransferPhase::Transferring;
        app.sendme_had_transfer = true;
        app.transfer_total_bytes = Some(4096);
        app.transfer_done_bytes = Some(2048); // 50% — early disconnect
        app.transfer_progress = 0.5;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::PeerDisconnected)
            .expect("send peer disconnected");
        drop(tx);

        app.poll_transfer();

        assert!(
            matches!(app.transfer_state, TransferState::Failed(_)),
            "expected Failed for 50% progress disconnect, got {:?}",
            app.transfer_state
        );
    }

    #[test]
    fn sendme_explicit_failure_at_full_queued_progress_is_not_success() {
        for tool in [SelectedTool::Sendme, SelectedTool::EazySendme] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Send;
            app.transfer_state = TransferState::Running;
            app.sendme_one_shot = true;
            app.eazysendme_auto_retry = false;
            app.sendme_had_transfer = true;
            app.transfer_total_bytes = Some(4096);
            app.transfer_done_bytes = Some(4096);
            app.transfer_progress = 1.0;
            app.sendme_sender_payload_complete = true;
            let (tx, rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            tx.send(TransferMsg::Error("Sendme transfer failed on sender side".into())).unwrap();
            app.poll_transfer();
            assert!(matches!(app.transfer_state, TransferState::Failed(_)));
        }
    }

    #[test]
    fn sendme_one_shot_completes_on_peer_disconnected_signal() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.sendme_one_shot = true;
        app.transfer_phase = TransferPhase::Transferring;
        app.sendme_had_transfer = true;
        app.transfer_total_bytes = Some(4096);
        app.transfer_done_bytes = Some(4096); // 100% — normal completion
        app.transfer_progress = 1.0;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::PeerDisconnected)
            .expect("send peer disconnected");
        drop(tx);

        app.poll_transfer();

        assert_eq!(app.transfer_state, TransferState::Completed);
    }

    #[test]
    fn eazy_local_check_watch_stays_armed_during_verification_silence() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        let deadline = Instant::now() + TICKET_VERIFICATION_TIMEOUT;
        app.ticket_verification_deadline = Some(deadline);
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Output(
            "[Local] still checking cached blobs".to_string(),
        ))
        .expect("send output");

        app.poll_transfer();

        assert_eq!(app.ticket_verification_deadline, Some(deadline));
    }

    #[test]
    fn eazy_local_check_watch_clears_when_local_export_starts() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        let deadline = Instant::now() + TICKET_VERIFICATION_TIMEOUT;
        app.ticket_verification_deadline = Some(deadline);
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Output(
            "[local] Blobs complete locally, exporting...".to_string(),
        ))
        .expect("send output");
        drop(tx);

        app.poll_transfer();

        assert!(app.ticket_verification_deadline.is_none());
    }

    #[test]
    fn eazy_local_check_watch_clears_on_local_export_progress() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Transferring;
        let deadline = Instant::now() + TICKET_VERIFICATION_TIMEOUT;
        app.ticket_verification_deadline = Some(deadline);
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Progress(0.25))
            .expect("send progress");
        drop(tx);

        app.poll_transfer();

        assert!(app.ticket_verification_deadline.is_none());
    }

    static SETTINGS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    thread_local! {
        static THREAD_SETTINGS_FILE: std::cell::RefCell<Option<std::path::PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn thread_settings_file_override() -> Option<std::path::PathBuf> {
        THREAD_SETTINGS_FILE.with(|slot| slot.borrow().clone())
    }

    /// Guards test settings overrides so each test thread stays isolated from
    /// unrelated parallel tests while serializing key-cache resets.
    struct SettingsFileGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
    impl SettingsFileGuard {
        fn set(path: &std::path::Path) -> Self {
            let lock = SETTINGS_TEST_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            THREAD_SETTINGS_FILE.with(|slot| {
                *slot.borrow_mut() = Some(path.to_path_buf());
            });
            SettingsFileGuard(lock)
        }
    }
    impl Drop for SettingsFileGuard {
        fn drop(&mut self) {
            THREAD_SETTINGS_FILE.with(|slot| {
                *slot.borrow_mut() = None;
            });
        }
    }

    struct TestSettingsEnv {
        _guard: SettingsFileGuard,
        settings: std::path::PathBuf,
        dir: tempfile::TempDir,
    }
    impl TestSettingsEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = dir.path().join("settings.json");
            let guard = SettingsFileGuard::set(&settings);
            Self { _guard: guard, settings, dir }
        }
        fn in_subdir(sub: &str, clear_keys: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let sub_dir = dir.path().join(sub);
            std::fs::create_dir_all(&sub_dir).unwrap();
            let settings = sub_dir.join("settings.json");
            let guard = SettingsFileGuard::set(&settings);
            if clear_keys {
                super::secure_storage::clear_cached_keys_for_tests();
            }
            Self { _guard: guard, settings, dir }
        }
        fn path(&self) -> &std::path::Path {
            self.dir.path()
        }
        fn cfg_dir(&self) -> &std::path::Path {
            self.settings.parent().unwrap()
        }
    }

    fn collect_test_labels_inner(
        shape: &egui::Shape,
        labels: &mut Vec<(String, egui::Rect)>,
        mut paths: Option<&mut usize>,
    ) {
        match shape {
            egui::Shape::Text(text) => {
                labels.push((
                    text.galley.job.text.clone(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                ));
            }
            egui::Shape::Path(_) => {
                if let Some(count) = paths.as_deref_mut() {
                    *count += 1;
                }
            }
            egui::Shape::Vec(shapes) => {
                for inner in shapes {
                    collect_test_labels_inner(inner, labels, paths.as_deref_mut());
                }
            }
            _ => {}
        }
    }

    fn extract_test_labels(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        let mut labels = Vec::new();
        for shape in &output.shapes {
            collect_test_labels_inner(&shape.shape, &mut labels, None);
        }
        labels
    }

    fn run_themed_ui(
        size: egui::Vec2,
        events: Vec<egui::Event>,
        ui_fn: impl FnMut(&egui::Context),
    ) -> (egui::Context, egui::FullOutput) {
        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let output = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            ui_fn,
        );
        (ctx, output)
    }

    fn render_themed_labels(
        size: egui::Vec2,
        ui_fn: impl FnMut(&egui::Context),
    ) -> Vec<(String, egui::Rect)> {
        extract_test_labels(&run_themed_ui(size, Vec::new(), ui_fn).1)
    }

    fn pointer_click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn assert_labels_in_screen(
        labels: &[(String, egui::Rect)],
        expected_list: &[&str],
        screen: egui::Rect,
        width: f32,
        kind: &str,
    ) {
        for expected in expected_list {
            let found = labels
                .iter()
                .find(|(text, _)| text == expected)
                .unwrap_or_else(|| {
                    panic!("missing {kind} label {expected} at width {width}: {labels:?}")
                });
            assert!(
                screen.contains_rect(found.1),
                "label {expected} clipped outside screen at width {width}: {:?}",
                found.1
            );
        }
    }

    #[test]
    fn test_settings_never_fall_back_to_user_config_dir() {
        {
            let _lock = SETTINGS_TEST_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            assert!(DataBeamApp::settings_file_path().is_none());
            assert!(DataBeamApp::send_draft_path().is_none());
            assert!(DataBeamApp::croc_history_path().is_none());
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        {
            let _guard = SettingsFileGuard::set(&path);
            assert_eq!(DataBeamApp::settings_file_path().as_deref(), Some(path.as_path()));
        }
        let _lock = SETTINGS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert!(DataBeamApp::settings_file_path().is_none());
    }

    #[test]
    fn interrupted_send_requires_the_full_payload_to_start_immediately() {
        let _lock = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let _settings = SettingsFileGuard::set(&directory.path().join("settings.json"));
        let file = directory.path().join("original.txt");
        std::fs::write(&file, "payload").unwrap();
        let missing = directory.path().join("missing.txt");
        let mut sender = DataBeamApp::default();
        sender.selected_tool = SelectedTool::EazySendme;
        sender.add_path(file.clone());
        sender.add_path(missing.clone());
        sender.record_send_draft(None, Some("original-code".into()));
        drop(sender);

        let mut reopened = DataBeamApp::default();
        reopened.load_interrupted_send();
        assert_eq!(reopened.view, AppView::Send);
        assert_eq!(reopened.selected_tool, SelectedTool::EazySendme);
        assert!(reopened.send_items.is_empty());
        let draft = reopened.reopened_send.clone().unwrap();
        assert!(!reopened.restore_send_draft(draft));
        assert_eq!(reopened.send_paths(), [file.clone()]);
        assert_eq!(reopened.eazysendme_custom_code, "original-code");
        assert_eq!(reopened.transfer_state, TransferState::Idle);

        std::fs::write(&missing, "restored file").unwrap();
        reopened.load_interrupted_send();
        let draft = reopened.reopened_send.clone().unwrap();
        assert!(reopened.restore_send_draft(draft));
        assert_eq!(reopened.send_paths(), [file, missing]);

        reopened.selected_tool = SelectedTool::Croc;
        reopened.send_items.clear();
        reopened.record_send_draft(Some("saved text".into()), None);
        reopened.load_interrupted_send();
        let draft = reopened.reopened_send.clone().unwrap();
        assert!(reopened.restore_send_draft(draft));
        assert!(reopened.croc_text_mode);
        assert_eq!(reopened.croc_text_value, "saved text");

        reopened.clear_send_draft();
        reopened.load_interrupted_send();
        assert!(reopened.reopened_send.is_none());
    }

    #[test]
    fn startup_prompts_for_a_remembered_easy_sendme_partial() {
        let _lock = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let env = TestSettingsEnv::new();
        let root = env.path().join("blobs");
        let code = "test-easy-receive";
        let ticket = "blobacxfr74igmsbvsbnn73wcecg5vt3kbzncqwfrdiampuufwnhkublmaaaaafyju2y4tel43bymjvsdax7k5mbrotl2p2lsbdetff6ctftksqhe";
        let hash = super::native_ticket_to_hex_hash(ticket).unwrap();
        let cache = root.join(format!(".sendme-recv-{hash}"));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("partial"), vec![0; 1024 * 1024 + 1]).unwrap();

        let mut app = DataBeamApp::default();
        app.sendme_blob_dir_mode = super::SendmeBlobDirMode::Custom;
        app.sendme_blob_custom_dir = Some(root);
        app.eazysendme_code_ticket_map.insert(code.into(), super::EazyCacheEntry {
            ticket: ticket.into(),
            timestamp: 0,
        });
        app.persist_user_settings();

        let mut restarted = DataBeamApp::default();
        restarted.load_user_settings();
        restarted.start_blob_cleanup_scan(&egui::Context::default(), true);
        let scan = restarted.cleanup_scan_rx.take().unwrap()
            .recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        restarted.apply_blob_cleanup_scan(scan);

        assert!(restarted.cleanup_prompt_open);
        assert!(restarted.cleanup_targets.contains(&cache));
        assert_eq!(restarted.eazysendme_code_ticket_map[code].ticket, ticket);
        assert_eq!(restarted.cleanup_receive_codes(), [code.to_owned()]);
        restarted.populate_cleanup_receive(code);
        assert_eq!(restarted.selected_tool, SelectedTool::EazySendme);
        assert_eq!(restarted.view, AppView::Receive);
        assert_eq!(restarted.easy_receive_code(), code);
        assert_eq!(restarted.transfer_state, TransferState::Idle);
        assert!(cache.is_dir());
    }

    #[test]
    fn blob_cleanup_history_survives_destination_change_and_prunes_after_removal() {
        let _lock = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let env = TestSettingsEnv::new();
        let old = env.path().join("old");
        let new = env.path().join("new");
        let cache = old.join(format!(".sendme-recv-{}", "a".repeat(64)));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir(&new).unwrap();
        std::fs::write(cache.join("data"), vec![0; 1024 * 1024 + 1]).unwrap();
        let mut app = DataBeamApp::default();
        app.sendme_blob_dir_mode = super::SendmeBlobDirMode::DownloadDir;
        app.receive_output_dir = Some(old.clone());
        app.remember_sendme_blob_dir();
        app.remember_sendme_blob_dir();
        assert_eq!(app.sendme_blob_cleanup_dirs, [old.clone()]);
        app.receive_output_dir = Some(new.clone());
        app.persist_user_settings();

        let mut restarted = DataBeamApp::default();
        restarted.load_user_settings();
        assert!(restarted.sendme_blob_scan_roots().contains(&old));
        assert!(restarted.sendme_blob_scan_roots().contains(&new));
        restarted.apply_blob_cleanup_scan(crate::blob_cleanup::scan(vec![old.clone(), new.clone()], true));
        assert_eq!(restarted.cleanup_targets, [cache.clone()]);
        assert!(restarted.cleanup_prompt_open);

        assert!(cache.starts_with(env.path()));
        std::fs::remove_dir_all(&cache).unwrap();
        restarted.apply_blob_cleanup_scan(crate::blob_cleanup::scan(vec![old.clone()], false));
        let mut restored = DataBeamApp::default();
        restored.load_user_settings();
        assert!(!restored.sendme_blob_cleanup_dirs.contains(&old));

        restored.remember_sendme_blob_dir();
        restored.view = AppView::Home;
        restored.transfer_state = TransferState::Running;
        restored.apply_blob_cleanup_scan(crate::blob_cleanup::scan(vec![new.clone()], false));
        assert!(restored.sendme_blob_cleanup_dirs.contains(&new), "do not prune a receiver's directory before its store is created");
    }

    #[test]
    fn default_blob_cache_is_download_dir_for_receives_only() {
        let mut app = DataBeamApp::default();
        assert_eq!(app.sendme_blob_dir_mode, super::SendmeBlobDirMode::DownloadDir);
        let dl = std::path::PathBuf::from("dummy-downloads");
        let custom = std::path::PathBuf::from("dummy-custom");
        app.receive_output_dir = Some(dl.clone());
        app.sendme_blob_custom_dir = Some(custom.clone());
        assert_eq!(app.effective_sendme_blob_dir().as_ref(), Some(&dl));
        assert_eq!(app.effective_sendme_send_blob_dir(), None);
        app.sendme_blob_dir_mode = super::SendmeBlobDirMode::Custom;
        assert_eq!(app.effective_sendme_blob_dir().as_ref(), Some(&custom));
        assert_eq!(app.effective_sendme_send_blob_dir().as_ref(), Some(&custom));
    }

    #[test]
    fn pick_restore_hwnd_prefers_startup_capture() {
        use super::DataBeamApp;
        // Startup capture always wins: it is taken unconditionally, while the
        // cached one only exists when a prior tray init ran. Toggle-time init
        // with no prior init used to pass None (silent dead restores).
        assert_eq!(DataBeamApp::pick_restore_hwnd(Some(123), Some(456)), Some(123));
        assert_eq!(DataBeamApp::pick_restore_hwnd(Some(123), None), Some(123));
        assert_eq!(DataBeamApp::pick_restore_hwnd(None, Some(456)), Some(456));
        assert_eq!(DataBeamApp::pick_restore_hwnd(None, None), None);
        // Default has no capture yet (filled in new()).
        assert_eq!(DataBeamApp::default().startup_hwnd, None);
    }

    #[test]
    fn restore_size_override_only_fires_below_minimum() {
        use super::restore_size_override;
        // Healthy sizes (default, user-resized, exactly minimum): untouched.
        assert_eq!(restore_size_override([620.0, 820.0], [800.0, 600.0]), None);
        assert_eq!(restore_size_override([800.0, 600.0], [800.0, 600.0]), None);
        assert_eq!(restore_size_override([460.0, 400.0], [620.0, 820.0]), None);
        // Shrunken restore states: forced to last good.
        assert_eq!(
            restore_size_override([160.0, 31.0], [620.0, 820.0]),
            Some([620.0, 820.0])
        );
        assert_eq!(
            restore_size_override([0.0, 0.0], [800.0, 600.0]),
            Some([800.0, 600.0])
        );
        assert_eq!(
            restore_size_override([620.0, 399.0], [620.0, 820.0]),
            Some([620.0, 820.0])
        );
    }

    // Windows-only: drives the real tray init, whose muda Menu construction
    // panics on non-main threads on macOS (test harness uses worker threads).
    #[cfg_attr(not(target_os = "windows"), ignore)]
    #[test]
    fn tray_toggle_setter_drives_init_drop_and_persist() {
        let _test_guard = super::tray::TRAY_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        // Redirect settings so this test never touches real user data.
        // Regression test: the checkbox must go through the setter with the
        // not-yet-applied value. Binding `&mut app.minimize_to_tray`
        // directly flips the field first, making the setter's changed-guard
        // always true — toggle ON then silently never initialized the tray.
        let dir = std::env::temp_dir().join(format!(
            "databeam-test-settings-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("test settings dir");
        let file = dir.join("settings.json");
        let _guard = SettingsFileGuard::set(&file);

        let mut app = DataBeamApp::default();
        assert!(app.minimize_to_tray);
        let ctx = eframe::egui::Context::default();

        // OFF: flips the field and persists (no icon was ever created).
        // May briefly show a tray icon on machines with a tray; it is
        // dropped with `app` at test end.
        app.set_minimize_to_tray(&ctx, false);
        assert!(!app.minimize_to_tray);
        assert!(app.tray_state.is_none());
        let raw = std::fs::read_to_string(&file).expect("settings written");
        assert!(crate::secure_storage::is_encrypted_file(&file));
        assert!(!raw.contains("minimize_to_tray"));
        let mut reloaded = DataBeamApp::default();
        reloaded.load_user_settings();
        assert!(!reloaded.minimize_to_tray);

        // ON: flips back and ATTEMPTS init (graceful None headless).
        app.set_minimize_to_tray(&ctx, true);
        assert!(app.minimize_to_tray);

        // Same value: no-op, still on.
        app.set_minimize_to_tray(&ctx, true);
        assert!(app.minimize_to_tray);

        // Persisted file reflects the final value.
        let raw = std::fs::read_to_string(&file).expect("settings written");
        assert!(crate::secure_storage::is_encrypted_file(&file));
        assert!(!raw.contains("minimize_to_tray"));
        let mut reloaded_on = DataBeamApp::default();
        reloaded_on.load_user_settings();
        assert!(reloaded_on.minimize_to_tray);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sendme_recommend_croc_skips_auto_retry_and_sets_fallback() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.eazysendme_auto_retry = true;
        let (tx, rx) = std::sync::mpsc::channel();
        app.transfer_rx = Some(rx);
        app.transfer_state = TransferState::Running;
        let msg = "Not enough free space for Sendme (needs 200.0 MB; 150.0 MB available). Switch to Croc instead, which only needs 100.0 MB.".to_string();
        tx.send(TransferMsg::SendmeRecommendCroc(msg.clone())).unwrap();
        drop(tx);
        app.poll_transfer();
        assert!(app.sendme_suggest_croc);
        assert!(app.eazy_next_retry_time.is_none());
        assert_eq!(app.eazy_retry_count, 0);
        assert_eq!(app.transfer_state, TransferState::Failed(msg));
    }

    #[test]
    fn croc_partial_prompt_responds_and_clears_on_cancel() {
        let mut app = DataBeamApp::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let (resp_tx, resp_rx) = std::sync::mpsc::channel();
        app.transfer_rx = Some(rx);
        app.transfer_state = TransferState::Running;
        tx.send(TransferMsg::CrocPartialPrompt {
            summary: "movie.mkv".into(),
            total_bytes: 1000,
            saved_bytes: 400,
            ready_to_save: false,
            created_at_epoch_secs: 100,
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(resp_tx))),
        })
        .unwrap();
        app.poll_transfer();
        let prompt = app.croc_partial_prompt.as_ref().expect("prompt queued");
        assert_eq!(prompt.summary, "movie.mkv");
        assert_eq!(prompt.saved_bytes, 400);
        app.cancel_transfer();
        assert!(app.croc_partial_prompt.is_none());
        assert_eq!(resp_rx.recv().unwrap(), super::backend::CrocPartialDecision::Cancel);
    }

    #[test]
    fn croc_partial_prompt_closes_after_receive_failure() {
        let mut app = DataBeamApp::default();
        app.view = AppView::Receive;
        app.selected_tool = SelectedTool::Croc;
        app.transfer_state = TransferState::Running;
        let (tx, rx) = mpsc::channel();
        let (responder, response) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::CrocPartialPrompt {
            summary: "sample.bin".into(),
            total_bytes: 512,
            saved_bytes: 64,
            ready_to_save: false,
            created_at_epoch_secs: 100,
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
        }).unwrap();
        app.poll_transfer();
        assert!(app.croc_partial_prompt.is_some());
        tx.send(TransferMsg::Error("The sender disconnected.".into())).unwrap();
        app.poll_transfer();
        assert!(app.croc_partial_prompt.is_none());
        assert!(matches!(app.transfer_state, TransferState::Failed(_)));
        assert!(matches!(response.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    }

    #[test]
    fn send_history_records_and_updates_completion_and_failure() {
        let env = TestSettingsEnv::new();
        let file = env.path().join("report.pdf");
        std::fs::write(&file, "hello").unwrap();

        let mut app = DataBeamApp::default();
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::Croc;
        app.add_path(file.clone());
        app.begin_send_history(None, Some("7777-alpha-beta".into()), 5, false);
        app.transfer_start_time = Some(1.0);
        app.animation_time = 2.5;
        app.update_send_history(true, None);

        let send_dir = DataBeamApp::send_history_path().unwrap();
        let saved = super::croc_history::send_entries(&send_dir);
        assert_eq!(saved.len(), 1);
        assert!(saved[0].complete);
        assert_eq!(saved[0].title, "report.pdf");
        assert_eq!(saved[0].code.as_deref(), Some("7777-alpha-beta"));
        assert_eq!(saved[0].paths, vec![std::path::absolute(&file).unwrap()]);

        app.begin_send_history(Some("secret note".into()), None, 0, false);
        app.update_send_history(false, Some("Stopped".into()));
        let saved = super::croc_history::send_entries(&send_dir);
        assert_eq!(saved.len(), 2);
        assert!(!saved[0].complete);
        assert_eq!(saved[0].error, "Stopped");
    }

    #[test]
    fn desktop_inline_history_renders_in_central_panel_without_popup() {
        let _env = TestSettingsEnv::new();
        for width in [super::WINDOW_MIN_W, 340.0] {
            let mut app = DataBeamApp::default();
            app.view = AppView::History;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 640.0));
            let labels = render_themed_labels(screen.size(), |ctx| {
                app.show_top_bar(ctx);
                egui::CentralPanel::default().show(ctx, |ui| app.show_history_page(ui));
            });
            assert_labels_in_screen(&labels, &["Transfer history", "Receive", "Send"], screen, width, "inline history");
        }
    }

    #[test]
    fn desktop_inline_settings_renders_in_central_panel_without_popup() {
        let _env = TestSettingsEnv::new();
        for width in [super::WINDOW_MIN_W, 340.0] {
            let mut app = DataBeamApp::default();
            app.view = AppView::Settings;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0));
            let labels = render_themed_labels(screen.size(), |ctx| {
                app.show_top_bar(ctx);
                egui::CentralPanel::default().show(ctx, |ui| app.show_settings_page(ui, ctx));
            });
            assert_labels_in_screen(
                &labels,
                &["Settings", "Transfers", "Files and storage", "Relays"],
                screen,
                width,
                "inline settings",
            );
        }
    }

    #[test]
    fn croc_partial_prompt_clears_and_forwards_continue_and_new_decisions() {
        for decision in [
            super::backend::CrocPartialDecision::ContinuePrevious,
            super::backend::CrocPartialDecision::StartNew,
        ] {
            let mut app = DataBeamApp::default();
            let (tx, rx) = mpsc::channel();
            let (resp_tx, resp_rx) = mpsc::channel();
            app.transfer_rx = Some(rx);
            app.transfer_state = TransferState::Running;
            tx.send(TransferMsg::CrocPartialPrompt {
                summary: "archive.tar".into(),
                total_bytes: 2048,
                saved_bytes: 512,
                ready_to_save: false,
                created_at_epoch_secs: 100,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(resp_tx))),
            })
            .unwrap();
            app.poll_transfer();
            assert!(app.croc_partial_prompt.is_some());
            app.respond_croc_partial_prompt(decision);
            assert!(app.croc_partial_prompt.is_none());
            assert_eq!(resp_rx.recv().unwrap(), decision);
        }
    }

    #[test]
    fn switching_views_preserves_selected_send_items() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("payload.bin");
        std::fs::write(&file, b"hello").unwrap();
        let mut app = DataBeamApp::default();
        app.view = AppView::Send;
        app.add_path(file.clone());
        assert_eq!(app.send_paths(), [file.clone()]);

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 720.0));
        let (context, output) = run_themed_ui(screen.size(), Vec::new(), |ctx| {
            app.show_top_bar(ctx);
        });
        let labels = extract_test_labels(&output);
        let pos = labels
            .iter()
            .find(|(text, _)| text.contains("Receive"))
            .map(|(_, rect)| rect.center())
            .expect("Receive tab button");
        let _ = context.run(
            egui::RawInput { screen_rect: Some(screen), events: pointer_click_events(pos), ..Default::default() },
            |ctx| {
                app.show_top_bar(ctx);
            },
        );
        assert_eq!(app.view, AppView::Receive);
        assert_eq!(app.send_paths(), [file]);
        assert!(DataBeamApp::explain_croc_failure("unexpected EOF (reconnect attempt 1 failed: timed out after 7s waiting for peer to rejoin)").unwrap().contains("within 7s"));
    }

    #[test]
    fn receive_code_input_keeps_focus_after_first_char_reveals_clear_button() {
        let mut app = DataBeamApp::default();
        app.view = AppView::Receive;
        let context = egui::Context::default();
        crate::theme::apply_theme(&context);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 680.0));
        let render = |app: &mut DataBeamApp, events: Vec<egui::Event>| {
            context.run(
                egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.show_receive(ui);
                    });
                },
            )
        };
        let initial = render(&mut app, Vec::new());
        let labels = extract_test_labels(&initial);
        let (_, hint_rect) = labels
            .iter()
            .find(|(text, _)| text.contains("1234-ocean-monkey"))
            .expect("receive code hint");
        let mut events = pointer_click_events(hint_rect.center());
        events.push(egui::Event::Text("i".to_string()));
        render(&mut app, events);
        assert_eq!(app.receive_code, "i");
        assert_eq!(context.memory(|m| m.focused()), Some(egui::Id::new("receive_code_input")));

        render(&mut app, vec![egui::Event::Text("n".to_string())]);
        assert_eq!(app.receive_code, "in");
        assert_eq!(context.memory(|m| m.focused()), Some(egui::Id::new("receive_code_input")));
    }

    #[test]
    fn completed_croc_file_receive_renders_transfer_card_like_other_engines() {
        let mut app = DataBeamApp::default();
        app.view = AppView::Receive;
        app.selected_tool = SelectedTool::Croc;
        app.croc_received_text = None;
        app.transfer_state = TransferState::Completed;
        app.transfer_total_bytes = Some(1024 * 1024);
        app.transfer_done_bytes = Some(1024 * 1024);
        let labels = render_themed_labels(egui::vec2(560.0, 680.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_receive(ui);
            });
        });
        let all_text: Vec<&str> = labels.iter().map(|(text, _)| text.as_str()).collect();
        assert!(all_text.iter().any(|t| t.contains("Complete")), "{all_text:?}");
        assert!(all_text.iter().any(|t| t.contains("New Transfer")), "{all_text:?}");
        assert!(all_text.iter().any(|t| t.contains("Open Folder")), "{all_text:?}");
        assert!(!all_text.iter().any(|t| t == &"Files saved"), "{all_text:?}");
    }

    #[test]
    fn eazysendme_send_records_custom_code_immediately_and_shows_recent_picker() {
        let env = TestSettingsEnv::new();
        let fake_sendme = env.path().join("sendme-fake.exe");
        std::fs::write(&fake_sendme, b"").unwrap();
        let payload = env.path().join("sample.bin");
        std::fs::write(&payload, b"payload").unwrap();

        let mut app = DataBeamApp::default();
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::EazySendme;
        app.eazysendme_random_code = false;
        app.eazysendme_custom_code = "teamshare".to_string();
        app.tool_statuses.push(super::ToolStatus {
            tool: super::Tool::Sendme,
            available: true,
            version: Some("1.0".into()),
            path: Some(fake_sendme.to_string_lossy().into_owned()),
        });
        app.tool_statuses.push(super::ToolStatus {
            tool: super::Tool::Croc,
            available: true,
            version: Some("11.6.9".into()),
            path: Some(fake_sendme.to_string_lossy().into_owned()),
        });
        app.add_path(payload);
        app.start_send(false);
        app.reset_transfer();

        assert_eq!(app.eazysendme_recent_codes, vec!["teamshare-esm"]);
        assert_eq!(super::strip_easy_sendme_wire_suffix("teamshare-esm"), "teamshare");

        app.eazysendme_random_code = true;
        let labels = render_themed_labels(egui::vec2(560.0, 680.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_send(ui);
            });
        });
        assert!(
            labels.iter().any(|(text, _)| text.contains("Recent codes")),
            "EasySendMe send must surface Recent codes even when Random code is active"
        );
    }

    #[test]
    fn croc_history_resume_rejects_easysendme_code_with_clear_guidance() {
        let env = TestSettingsEnv::new();
        let history_dir = DataBeamApp::croc_history_path().unwrap();
        let id = format!("{:032x}", 0xabu128);
        let entry: super::croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
            "id": id,
            "mode": "Croc",
            "destination": env.path(),
            "original_code": "alpha-bravo-charlie",
            "code": "alpha-bravo-charlie",
            "done": 100,
            "total": 200,
            "complete": false,
            "ready_to_save": false,
            "unwrap_on_save": true,
            "updated": 1
        }))
        .unwrap();
        std::fs::create_dir_all(&history_dir).unwrap();
        std::fs::write(
            history_dir.join(format!("{id}.offer")),
            r#"{"wrapper":"files_databeam","total":200,"strong":true}"#,
        )
        .unwrap();

        let mut app = DataBeamApp::default();
        app.history_code = "dogmann-esm".to_string();
        app.history_resume = Some(entry);

        let context = egui::Context::default();
        crate::theme::apply_theme(&context);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 680.0));
        let mut labels = Vec::new();
        for _ in 0..2 {
            let output = context.run(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ctx| {
                    app.show_croc_history(ctx);
                },
            );
            labels = extract_test_labels(&output);
        }
        let combined = labels.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(
            combined.contains("EasySendMe code (-esm)") && combined.contains("using Croc"),
            "Expected -esm rejection hint in Resume Croc receive modal, got: {combined}"
        );
        assert!(app.history_resume.is_some());
    }

    #[test]
    fn empty_code_field_on_send_and_receive_shows_custom_code_not_entered_toast() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("sample.bin");
        std::fs::write(&payload, b"payload").unwrap();
        let fake_bin = dir.path().join("fake.exe");
        std::fs::write(&fake_bin, b"").unwrap();

        let mut app = DataBeamApp::default();
        app.tool_statuses.push(super::ToolStatus {
            tool: super::Tool::Croc,
            available: true,
            version: Some("1.0".into()),
            path: Some(fake_bin.to_string_lossy().into_owned()),
        });
        app.tool_statuses.push(super::ToolStatus {
            tool: super::Tool::Sendme,
            available: true,
            version: Some("1.0".into()),
            path: Some(fake_bin.to_string_lossy().into_owned()),
        });
        app.add_path(payload);

        // Croc Send with Custom code selected and empty field
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.croc_use_custom_code = true;
        app.croc_custom_code.clear();
        app.start_send(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Custom code phrase is not entered"));

        // EasySendMe Send with Custom code selected and empty field
        app.toast_msg = None;
        app.selected_tool = SelectedTool::EazySendme;
        app.eazysendme_random_code = false;
        app.eazysendme_custom_code.clear();
        app.start_send(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Custom code phrase is not entered"));

        // Receive with empty code field across engines
        for tool in [SelectedTool::Croc, SelectedTool::EazySendme, SelectedTool::Sendme] {
            app.toast_msg = None;
            app.selected_tool = tool;
            app.view = AppView::Receive;
            app.receive_code.clear();
            app.start_receive(false);
            let want = if tool == SelectedTool::Sendme {
                "Ticket is not entered"
            } else {
                "Code phrase is not entered"
            };
            assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some(want));
        }
    }

    #[test]
    fn toast_renders_with_black_text_for_all_colors() {
        fn find_text_colors(shape: &egui::Shape, needle: &str, out: &mut Vec<(egui::Color32, usize)>) {
            match shape {
                egui::Shape::Text(text) => {
                    if text.galley.job.text.contains(needle) {
                        let rows = text.galley.rows.len();
                        if let Some(c) = text.override_text_color {
                            out.push((c, rows));
                        } else {
                            for sec in &text.galley.job.sections {
                                out.push((sec.format.color, rows));
                            }
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for inner in shapes {
                        find_text_colors(inner, needle, out);
                    }
                }
                _ => {}
            }
        }

        for color in [super::SUCCESS, super::WARNING, super::ERROR] {
            let mut app = DataBeamApp::default();
            app.show_toast("Custom code phrase is not entered".to_string(), color);
            let context = egui::Context::default();
            crate::theme::apply_theme(&context);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 680.0));
            let mut colors = Vec::new();
            for frame_time in [100.0, 100.1] {
                let output = context.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(frame_time),
                        ..Default::default()
                    },
                    |ctx| {
                        app.render_toast(ctx);
                    },
                );
                colors.clear();
                for shape in &output.shapes {
                    find_text_colors(&shape.shape, "Custom code phrase is not entered", &mut colors);
                }
            }
            assert!(!colors.is_empty());
            assert!(colors.iter().all(|(c, rows)| *c == egui::Color32::BLACK && *rows == 1), "expected single-line BLACK text, got {colors:?}");
        }
    }

    #[test]
    fn old_settings_default_to_follow_system_theme_and_theme_mode_roundtrips() {
        let legacy: super::UserSettings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(legacy.theme_mode, crate::theme::ThemeMode::System);

        for mode in crate::theme::ThemeMode::ALL {
            let serialized = serde_json::json!({ "theme_mode": mode });
            let parsed: super::UserSettings = serde_json::from_value(serialized).unwrap();
            assert_eq!(parsed.theme_mode, mode);
        }
    }

    #[test]
    fn offline_prechecks_block_online_actions_with_expected_messages() {
        let mut app = DataBeamApp::default();
        app.online_check = || false;

        // Public-relay Send and Receive are blocked with the offline transfer toast before mutating state.
        app.start_send(false);
        assert_eq!(app.transfer_state, TransferState::Idle);
        assert_eq!(
            app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
            Some(super::OFFLINE_TRANSFER_TOAST),
        );

        app.toast_msg = None;
        app.receive_code = "7-delta-alpha".to_string();
        app.start_receive(false);
        assert_eq!(app.transfer_state, TransferState::Idle);
        assert_eq!(
            app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
            Some(super::OFFLINE_TRANSFER_TOAST),
        );

        // Online-only utility actions (relay checks, croc update check, ?) use the offline connection toast.
        app.toast_msg = None;
        assert!(!app.ensure_online_for_action());
        assert_eq!(
            app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
            Some(crate::app_update::OFFLINE_CHECK_MESSAGE),
        );

        // Private/LAN custom Croc relay is allowed offline, whereas Sendme/browser-send still require internet.
        app.croc_custom_relay = "192.168.1.50:9009".to_string();
        assert!(app.allows_offline_lan_croc(SelectedTool::Croc, false));
        assert!(!app.allows_offline_lan_croc(SelectedTool::Croc, true));
        assert!(!app.allows_offline_lan_croc(SelectedTool::Sendme, false));
        app.croc_custom_relay = "relay.example.com:9009".to_string();
        assert!(!app.allows_offline_lan_croc(SelectedTool::Croc, false));
    }

    #[test]
    fn retry_actions_probe_online_status_at_most_once() {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn count_online() -> bool {
            CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }

        let mut app = DataBeamApp::default();
        app.online_check = count_online;

        CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        app.retry_send(false);
        assert_eq!(CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);

        CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        app.retry_send(true);
        assert_eq!(CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);

        app.receive_code = "invalid".to_string();
        CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        app.retry_receive(false);
        assert_eq!(CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);

        CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        app.retry_receive(true);
        assert_eq!(CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn croc_sas_toggle_persists_until_completion_or_clear_all_and_pauses_deadlines() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = SettingsFileGuard::set(&dir.path().join("settings.json"));

        let mut app = DataBeamApp::default();
        assert!(!app.croc_verify_sas_send, "Send 2FA toggle must default OFF");
        assert!(!app.croc_verify_sas_receive, "Receive 2FA toggle must default OFF");
        app.croc_verify_sas_send = true;
        app.croc_verify_sas_receive = true;
        app.persist_user_settings();
        let mut reopened = DataBeamApp::default();
        reopened.load_user_settings();
        assert!(reopened.croc_verify_sas_send, "Send 2FA toggle must persist across restarts while uncompleted");
        assert!(reopened.croc_verify_sas_receive, "Receive 2FA toggle must persist across restarts while uncompleted");

        app.reset_transfer();
        app.switch_tool(SelectedTool::Croc);
        app.transfer_state = TransferState::Running;
        app.cancel_transfer();
        assert!(app.croc_verify_sas_send, "reset/switch/cancel must not uncheck Send 2FA");
        assert!(app.croc_verify_sas_receive, "reset/switch/cancel must not uncheck Receive 2FA");
        app.fail_transfer("Simulated error".into());
        assert!(app.croc_verify_sas_send, "fail_transfer must not uncheck Send 2FA");
        assert!(app.croc_verify_sas_receive, "fail_transfer must not uncheck Receive 2FA");

        app.send_items.push(super::SendItem {
            path: std::path::PathBuf::from("dummy.bin"),
            size: Some(1),
            is_dir: false,
        });
        app.clear_all_send_payload();
        assert!(!app.croc_verify_sas_send, "Clear All payload must uncheck Send 2FA");
        assert!(app.croc_verify_sas_receive, "Clear All payload must preserve Receive 2FA");
        let mut after_clear = DataBeamApp::default();
        after_clear.load_user_settings();
        assert!(!after_clear.croc_verify_sas_send, "Clear All payload must persist unchecked Send 2FA");
        assert!(after_clear.croc_verify_sas_receive, "Clear All payload must preserve Receive 2FA");

        app.croc_verify_sas_send = true;
        app.persist_user_settings();
        app.mark_sendme_one_shot_completed();
        assert!(!app.croc_verify_sas_send, "Completed transfer must uncheck Send 2FA");
        assert!(app.croc_verify_sas_receive, "Completed Send must preserve Receive 2FA");
        let mut after_complete = DataBeamApp::default();
        after_complete.load_user_settings();
        assert!(!after_complete.croc_verify_sas_send, "Completed transfer must persist unchecked Send 2FA");

        let (sas_tx, sas_rx) = mpsc::channel();
        let (partial_tx, partial_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        app.transfer_state = TransferState::Running;
        app.ticket_verification_deadline = Some(Instant::now() + TICKET_VERIFICATION_TIMEOUT);
        tx.send(TransferMsg::CrocSasPrompt {
            words: ["cedar".into(), "delta".into()],
            session: "abcdef123456".into(),
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(sas_tx))),
        }).unwrap();
        tx.send(TransferMsg::CrocPartialPrompt {
            summary: "file.zip".into(),
            total_bytes: 100,
            saved_bytes: 50,
            ready_to_save: false,
            created_at_epoch_secs: 1,
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(partial_tx))),
        }).unwrap();
        app.poll_transfer();
        assert!(app.ticket_verification_deadline.is_none(), "SAS prompt must pause ticket verification deadline");
        assert!(app.croc_sas_prompt.is_some());

        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            app.render_croc_partial_prompt(ctx);
        });
        // Rejecting SAS responds false cleanly and does not hang partial responder.
        app.respond_croc_sas_prompt(false);
        assert_eq!(sas_rx.recv().unwrap(), false);
        assert!(app.croc_sas_prompt.is_none());
        app.cancel_transfer();
        assert_eq!(partial_rx.recv().unwrap(), crate::backend::CrocPartialDecision::Cancel);
    }

    #[test]
    fn easy_sendme_sas_refusal_never_auto_retries_and_validation_keeps_toggle() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.eazysendme_auto_retry = true;
        app.online_check = || false;

        // Validation failure (offline / missing code / empty send) must not clear the 2FA checkbox.
        app.croc_verify_sas_receive = true;
        app.croc_verify_sas_send = true;
        app.view = AppView::Receive;
        app.receive_code = "alpha-bravo-charlie-esm".into();
        app.start_receive(false);
        assert!(app.croc_verify_sas_receive, "failed offline check must preserve 2FA toggle");

        app.online_check = || true;
        app.receive_code.clear();
        app.start_receive(false);
        assert!(app.croc_verify_sas_receive, "empty code validation error must preserve 2FA toggle");

        app.view = AppView::Send;
        app.eazysendme_random_code = false;
        app.eazysendme_custom_code.clear();
        app.send_items.push(super::SendItem {
            path: std::path::PathBuf::from("dummy.bin"),
            size: Some(1),
            is_dir: false,
        });
        app.start_send(false);
        assert!(app.croc_verify_sas_send, "missing custom code error must preserve 2FA toggle");

        // Explicit SAS rejection or peer refusal must never trigger auto-retry (even with auto_retry=true).
        for (view, msg) in [
            (AppView::Receive, "SAS verification refused"),
            (AppView::Send, "peer refused SAS verification"),
            (AppView::Send, "SAS initialization/reveal timed out"),
        ] {
            app.view = view;
            app.transfer_state = TransferState::Running;
            app.ticket_verification_deadline = None;
            app.eazy_retry_count = 0;
            app.eazy_next_retry_time = None;
            app.eazysendme_confirm_sas = true;
            app.eazysendme_retry_confirm_sas = true;
            app.fail_transfer(msg.to_string());
            assert!(app.eazy_next_retry_time.is_none(), "SAS failure '{msg}' must not schedule auto-retry");
            assert_eq!(app.eazy_retry_count, 0);
            assert!(!app.eazysendme_confirm_sas);
            assert!(!app.eazysendme_retry_confirm_sas);
        }
    }

    #[test]
    fn croc_receive_history_cache_invalidates_on_cancel_fail_and_completion() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let dest = dir.path().join("dest");
        std::fs::create_dir_all(&history).unwrap();
        std::fs::create_dir_all(&dest).unwrap();

        let mut app = DataBeamApp::default();
        let ctx = egui::Context::default();
        app.ensure_history_cache(&ctx, &history, false);
        assert!(!app.history_cache_dirty);
        assert!(app.cached_receive_history.is_empty());

        // Creating a partial Croc receive on disk and cancelling must invalidate history cache.
        let id = format!("{:032x}", 99);
        let mut entry: crate::croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
            "id": id,
            "mode": "Croc",
            "destination": dest,
            "original_code": "delta-echo-foxtrot",
            "code": "delta-echo-foxtrot",
            "wrapper": null,
            "done": 1024,
            "total": 4096,
            "complete": false,
            "ready_to_save": false,
            "unwrap_on_save": true,
            "updated": 1,
            "error": "Transfer cancelled",
        }))
        .unwrap();
        std::fs::create_dir_all(dest.join(format!(".databeam-croc-{id}"))).unwrap();
        entry.save(&history).unwrap();

        app.transfer_state = TransferState::Running;
        app.cancel_transfer();
        assert!(app.history_cache_dirty, "cancel_transfer must invalidate history cache");
        app.ensure_history_cache(&ctx, &history, false);
        assert_eq!(app.cached_receive_history.len(), 1);
        assert_eq!(app.cached_receive_history[0].0.id, id);
        let ctx_fail = egui::Context::default();

        // fail_transfer must also invalidate cache even without an active_send_entry.
        app.transfer_state = TransferState::Running;
        app.fail_transfer("Simulated error".into());
        assert!(app.history_cache_dirty, "fail_transfer must invalidate history cache");
        app.ensure_history_cache(&ctx_fail, &history, false);
        assert!(!app.history_cache_dirty);

        // TransferMsg::Completed on Croc receive must invalidate cache.
        let (tx, rx) = mpsc::channel();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Completed).unwrap();
        app.poll_transfer();
        assert!(app.history_cache_dirty, "TransferMsg::Completed must invalidate history cache");
    }

    #[test]
    fn engine_info_modal_and_settings_how_to_guide_render_expected_copy() {
        use super::{EngineInfoTab, ENGINE_INFO_SECTIONS, HOW_TO_USE_URL};
        assert_eq!(HOW_TO_USE_URL, "https://wisesloth.pages.dev/DataBeam/how-to-use.html");

        let croc = ENGINE_INFO_SECTIONS.iter().find(|s| s.name == "Croc").unwrap();
        assert!(croc.pros.contains(&"Faster free public relays"));
        assert!(croc.pros.contains(&"Fewest disk writes and lowest free space needed"));
        assert!(croc.cons.iter().any(|c| c.contains("Default relay/direct path is fixed at start")));

        let sendme = ENGINE_INFO_SECTIONS.iter().find(|s| s.name == "Sendme").unwrap();
        assert!(sendme.pros.contains(&"Strongest default security (no 2FA needed)"));
        assert!(sendme.cons.iter().any(|c| c.contains("2x temp space")));

        let esm = ENGINE_INFO_SECTIONS.iter().find(|s| s.name == "EasySendMe").unwrap();
        assert!(esm.cons.iter().all(|c| !c.contains("Broadcast")));

        let mut app = DataBeamApp::default();
        app.engine_info_open = true;
        let ctx = egui::Context::default();
        for tab in [EngineInfoTab::Pros, EngineInfoTab::Cons] {
            app.engine_info_tab = tab;
            for width in [340.0_f32, 460.0_f32] {
                let mut input = egui::RawInput::default();
                input.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 400.0),
                ));
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.show_settings_page(ui, ctx);
                    });
                    app.show_engine_info_modal(ctx);
                });
            }
        }
        assert!(app.engine_info_open);

        assert!(DataBeamApp::explain_croc_failure("SAS commitment mismatch")
            .unwrap()
            .contains("2FA code-word verification"));
        assert!(DataBeamApp::explain_croc_failure("SAS initialization/reveal timed out")
            .unwrap()
            .contains("timed out"));

        let (_tx, rx) = mpsc::channel();
        app.eazysendme_croc_rx = Some(rx);
        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        app.eazysendme_croc_handle = Some(crate::backend::ProcessHandle {
            cancel: std::sync::Arc::clone(&cancel_flag),
            child_pid: std::sync::Arc::new(std::sync::Mutex::new(None)),
            receive_shutdown: None,
        });
        app.transfer_state = TransferState::Running;
        app.cancel_transfer();
        assert!(cancel_flag.load(std::sync::atomic::Ordering::Relaxed));
        assert!(app.eazysendme_croc_handle.is_none());
        assert!(app.eazysendme_croc_rx.is_none());
    }

    #[test]
    fn croc_send_sas_resume_token_lifecycle_and_settings_atomic_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let nested_dir = dir.path().join("cfg");
        let settings_path = nested_dir.join("settings.json");
        let _guard = SettingsFileGuard::set(&settings_path);

        let payload1 = dir.path().join("one.bin");
        let payload2 = dir.path().join("two.bin");
        std::fs::write(&payload1, b"alpha").unwrap();
        std::fs::write(&payload2, b"beta").unwrap();

        let mut app = DataBeamApp::default();
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::Croc;
        app.croc_verify_sas_send = true;
        app.croc_use_custom_code = true;
        app.croc_custom_code = "alpha-bravo-charlie".into();
        app.add_path(payload1.clone());
        app.persist_user_settings();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(&settings_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        let token_raw = "  0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF  ";
        let expected_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        app.record_send_draft(None, Some("alpha-bravo-charlie".into()));
        app.begin_send_history(None, Some("alpha-bravo-charlie".into()), 5, false);
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        app.transfer_state = TransferState::Running;
        tx.send(TransferMsg::CrocSasResumeToken("too-short".into())).unwrap();
        app.poll_transfer();
        assert!(app.active_send_sas_resume_token.is_none());

        tx.send(TransferMsg::CrocSasResumeToken(token_raw.into())).unwrap();
        app.poll_transfer();

        assert_eq!(app.active_send_sas_resume_token.as_deref(), Some(expected_token));
        let send_dir = DataBeamApp::send_history_path().unwrap();
        let saved_entries = super::croc_history::send_entries(&send_dir);
        assert_eq!(saved_entries[0].sas_resume_token.as_deref(), Some(expected_token));

        // Unchecking/clearing after reopening an interrupted send must clear unfinished-send.json on disk too.
        let mut reopened2 = DataBeamApp::default();
        reopened2.load_user_settings();
        reopened2.load_interrupted_send();
        assert_eq!(
            reopened2.reopened_send.as_ref().unwrap().sas_resume_token.as_deref(),
            Some(expected_token)
        );
        reopened2.clear_send_sas_resume_token();
        let mut reopened3 = DataBeamApp::default();
        reopened3.load_user_settings();
        reopened3.load_interrupted_send();
        assert!(reopened3.reopened_send.as_ref().unwrap().sas_resume_token.is_none());

        // Restore with intact payload + 2FA enabled preserves token.
        app.record_send_draft(None, Some("alpha-bravo-charlie".into()));
        let mut reopened = DataBeamApp::default();
        reopened.load_user_settings();
        reopened.load_interrupted_send();
        let draft = reopened.reopened_send.clone().unwrap();
        assert_eq!(draft.sas_resume_token.as_deref(), Some(expected_token));
        assert!(reopened.restore_send_draft(draft));
        assert_eq!(reopened.active_send_sas_resume_token.as_deref(), Some(expected_token));

        // Adding another file invalidates the active token and clears send_draft.json.
        reopened.add_path(payload2.clone());
        assert!(reopened.active_send_sas_resume_token.is_none());

        // Switching tool invalidates any armed token.
        reopened.active_send_sas_resume_token = Some(expected_token.into());
        reopened.switch_tool(SelectedTool::Sendme);
        assert!(reopened.active_send_sas_resume_token.is_none());

        // Browser send ignores CrocSasResumeToken messages.
        reopened.switch_tool(SelectedTool::Croc);
        reopened.croc_verify_sas_send = true;
        reopened.croc_browser_send = true;
        let (btx, brx) = mpsc::channel();
        reopened.transfer_rx = Some(brx);
        reopened.transfer_state = TransferState::Running;
        btx.send(TransferMsg::CrocSasResumeToken(token_raw.into())).unwrap();
        reopened.poll_transfer();
        assert!(reopened.active_send_sas_resume_token.is_none());

        // Completing a transfer clears sas_resume_token in history and memory.
        app.update_send_history(true, None);
        let after_complete = super::croc_history::send_entries(&send_dir);
        assert!(after_complete[0].sas_resume_token.is_none());
        app.active_send_sas_resume_token = Some(expected_token.into());
        app.clear_completed_inputs();
        assert!(app.active_send_sas_resume_token.is_none());

        // Manually unchecking 2FA in UI clears both send token and history_resume receive token.
        let history_dir = DataBeamApp::croc_history_path().unwrap();
        let recv_id = format!("{:032x}", 0x77u128);
        let work_dir = dir.path().join(format!(".databeam-croc-{recv_id}"));
        std::fs::create_dir_all(&work_dir).unwrap();
        let mut recv_entry: super::croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
            "id": recv_id,
            "mode": "Croc",
            "destination": dir.path(),
            "original_code": "alpha-bravo-charlie",
            "code": "alpha-bravo-charlie",
            "done": 100,
            "total": 200,
            "complete": false,
            "ready_to_save": false,
            "unwrap_on_save": true,
            "files": [],
            "updated": 1,
            "wrapper": null,
            "sas_resume_token": expected_token
        }))
        .unwrap();
        recv_entry.save(&history_dir).unwrap();
        let mut send_incomplete = super::croc_history::SendEntry {
            id: format!("{:032x}", 0x88u128),
            mode: super::croc_history::TransferEngine::Croc,
            title: "one.bin".into(),
            paths: vec![payload1.clone()],
            code: Some("alpha-bravo-charlie".into()),
            total: 5,
            updated: 1,
            sas_resume_token: Some(expected_token.into()),
            ..Default::default()
        };
        super::croc_history::save_send(&send_dir, &mut send_incomplete).unwrap();

        app.croc_verify_sas_send = true;
        app.croc_verify_sas_receive = true;
        app.active_send_sas_resume_token = Some(expected_token.into());
        app.history_resume = Some(recv_entry);
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560.0, 200.0));
        let output = ctx.run(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.render_sas_verify_checkbox(ui, true, true);
                });
            },
        );
        let labels = extract_test_labels(&output);
        let checkbox_pos = labels
            .iter()
            .find(|(text, _)| text.contains("Verify 2 code words"))
            .map(|(_, rect)| rect.center())
            .expect("2FA checkbox label");
        let click_input = egui::RawInput {
            screen_rect: Some(screen),
            events: pointer_click_events(checkbox_pos),
            ..Default::default()
        };
        let _ = ctx.run(click_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.render_sas_verify_checkbox(ui, true, true);
            });
        });
        assert!(!app.croc_verify_sas_send, "clicking Send 2FA checkbox must uncheck it");
        assert!(app.croc_verify_sas_receive, "unchecking Send 2FA must leave Receive 2FA untouched");
        assert!(app.active_send_sas_resume_token.is_none());
        assert_eq!(app.history_resume.as_ref().unwrap().sas_resume_token.as_deref(), Some(expected_token));
        let reloaded_sends = super::croc_history::send_entries(&send_dir);
        assert!(reloaded_sends.iter().all(|e| e.sas_resume_token.is_none()));
        let reloaded_recv = super::croc_history::entries(&history_dir);
        assert_eq!(reloaded_recv[0].sas_resume_token.as_deref(), Some(expected_token));

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: pointer_click_events(checkbox_pos),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.render_sas_verify_checkbox(ui, false, true);
                });
            },
        );
        assert!(!app.croc_verify_sas_receive, "clicking Receive 2FA checkbox must uncheck it");
        assert!(app.history_resume.as_ref().unwrap().sas_resume_token.is_none());
        let reloaded_recv = super::croc_history::entries(&history_dir);
        assert!(reloaded_recv[0].sas_resume_token.is_none());

        // clear_all_send_payload clears token too.
        app.croc_verify_sas_send = true;
        app.active_send_sas_resume_token = Some(expected_token.into());
        app.clear_all_send_payload();
        assert!(app.active_send_sas_resume_token.is_none());
        assert!(!app.croc_verify_sas_send);
    }

    #[test]
    fn desktop_encrypted_storage_hides_secrets_and_migrates_legacy_plaintext() {
        let env = TestSettingsEnv::in_subdir("databeam", true);
        let settings_path = &env.settings;

        let secret_code = "super-secret-custom-code";
        let secret_relay = "private-relay.internal:9009";
        let secret_text = "Confidential OTP 987654";
        let secret_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        // 1. Seed legacy plaintext settings & unfinished-send draft and verify auto-migration.
        std::fs::write(
            settings_path,
            serde_json::json!({
                "croc_recent_codes": [secret_code],
                "croc_custom_relay": secret_relay,
                "croc_custom_code": secret_code,
                "croc_use_custom_code": true,
                "croc_verify_sas_send": true
            })
            .to_string(),
        )
        .unwrap();

        let draft_path = DataBeamApp::send_draft_path().unwrap();
        std::fs::write(
            &draft_path,
            serde_json::json!({
                "tool": "Croc",
                "paths": [],
                "text": secret_text,
                "custom_code": secret_code,
                "browser": false,
                "broadcast": false,
                "sas_resume_token": secret_token
            })
            .to_string(),
        )
        .unwrap();

        let mut app = DataBeamApp::default();
        app.load_user_settings();
        app.load_interrupted_send();
        assert_eq!(app.croc_recent_codes, vec![secret_code]);
        assert_eq!(app.croc_custom_relay, secret_relay);
        assert_eq!(
            app.reopened_send.as_ref().and_then(|d| d.text.as_deref()),
            Some(secret_text)
        );
        assert_eq!(
            app.reopened_send
                .as_ref()
                .and_then(|d| d.sas_resume_token.as_deref()),
            Some(secret_token)
        );

        let disk_settings = std::fs::read_to_string(&settings_path).unwrap();
        let disk_draft = std::fs::read_to_string(&draft_path).unwrap();
        assert!(super::secure_storage::is_encrypted_file(&settings_path));
        assert!(super::secure_storage::is_encrypted_file(&draft_path));
        assert!(!disk_settings.contains(secret_code));
        assert!(!disk_settings.contains(secret_relay));
        assert!(!disk_draft.contains(secret_text));
        assert!(!disk_draft.contains(secret_token));

        // 2. Encrypt send & receive history records with zero plaintext leakage on disk.
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::Croc;
        app.croc_verify_sas_send = true;
        app.active_send_sas_resume_token = Some(secret_token.into());
        app.begin_send_history(Some(secret_text.into()), Some(secret_code.into()), 10, false);

        let send_dir = DataBeamApp::send_history_path().unwrap();
        let send_json_file = std::fs::read_dir(&send_dir)
            .unwrap()
            .flatten()
            .find(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .unwrap()
            .path();
        assert!(super::secure_storage::is_encrypted_file(&send_json_file));
        let disk_send_entry = std::fs::read_to_string(&send_json_file).unwrap();
        assert!(!disk_send_entry.contains(secret_code));
        assert!(!disk_send_entry.contains(secret_text));
        assert!(!disk_send_entry.contains(secret_token));

        // 3. Clearing RAM key cache still unlocks & decrypts cleanly from Windows DPAPI / OS keyring/keyfile.
        super::secure_storage::clear_cached_keys_for_tests();
        let mut fresh_app = DataBeamApp::default();
        fresh_app.load_user_settings();
        fresh_app.load_interrupted_send();
        assert_eq!(fresh_app.croc_custom_code, secret_code);
        assert_eq!(fresh_app.croc_custom_relay, secret_relay);
        let reloaded_sends = super::croc_history::send_entries(&send_dir);
        assert_eq!(reloaded_sends.len(), 1);
        assert_eq!(reloaded_sends[0].text.as_deref(), Some(secret_text));
        assert_eq!(reloaded_sends[0].sas_resume_token.as_deref(), Some(secret_token));

        // 4. Domain AAD mismatch & tampered ciphertext must fail cleanly (never return legacy/partial data).
        assert!(super::secure_storage::read_encrypted_or_legacy_json::<super::UserSettings>(
            env.cfg_dir(),
            &draft_path,
            b"databeam:settings:v1",
        )
        .is_err());

        let mut env_json: serde_json::Value = serde_json::from_str(&disk_settings).unwrap();
        env_json["ciphertext"] = serde_json::Value::String("AAAA".into());
        let tampered_path = env.cfg_dir().join("tampered.json");
        std::fs::write(&tampered_path, env_json.to_string()).unwrap();
        assert!(super::secure_storage::read_encrypted_or_legacy_json::<super::UserSettings>(
            env.cfg_dir(),
            &tampered_path,
            b"databeam:settings:v1",
        )
        .is_err());
    }

    #[test]
    fn unreadable_settings_file_blocks_overwrite_on_persist() {
        let env = TestSettingsEnv::in_subdir("databeam", true);
        let settings_path = &env.settings;

        let future_envelope = r#"{"databeam_enc":2,"alg":"aes-256-gcm","nonce":"a","ciphertext":"b"}"#;
        std::fs::write(&settings_path, future_envelope).unwrap();

        let mut app = DataBeamApp::default();
        app.load_user_settings();
        assert!(app.settings_load_blocked);
        app.croc_custom_code = "should-not-overwrite".into();
        app.persist_user_settings();
        assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), future_envelope);
    }

    #[test]
    fn storage_compat_break_clears_history_partials_drafts_and_tickets() {
        let env = TestSettingsEnv::in_subdir("databeam", true);
        let blob_root = env.path().join("blobs");
        let recv_partial_dir = blob_root.join(format!(".sendme-recv-{}", "a".repeat(64)));
        let send_partial_dir = blob_root.join(".sendme-send-abc");
        std::fs::create_dir_all(&recv_partial_dir).unwrap();
        std::fs::create_dir_all(&send_partial_dir).unwrap();
        std::fs::write(recv_partial_dir.join("data.bin"), b"part").unwrap();

        let mut app = DataBeamApp::default();
        app.minimize_to_tray = false;
        app.croc_verify_sas_send = true;
        app.croc_verify_sas_receive = true;
        app.croc_custom_code = "stale-custom".into();
        app.croc_recent_codes.push("stale-custom".into());
        app.sendme_blob_cleanup_dirs.push(blob_root.clone());
        app.eazysendme_code_ticket_map.insert(
            "old-code-esm".into(),
            super::EazyCacheEntry { ticket: "old-ticket".into(), timestamp: 1 },
        );
        app.persist_user_settings();

        let draft_path = DataBeamApp::send_draft_path().unwrap();
        std::fs::write(&draft_path, r#"{"tool":"Croc","paths":[],"text":"old"}"#).unwrap();

        let history_dir = DataBeamApp::croc_history_path().unwrap();
        let send_dir = DataBeamApp::send_history_path().unwrap();
        let dest = env.path().join("downloads");
        std::fs::create_dir_all(&dest).unwrap();
        let id = "55555555555545558555555555555555";
        let croc_work = dest.join(format!(".databeam-croc-{id}"));
        std::fs::create_dir_all(&croc_work).unwrap();
        std::fs::create_dir_all(&send_dir).unwrap();
        let mut recv_entry: super::croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
            "id": id,
            "mode": "Croc",
            "destination": dest,
            "code": "stale",
            "done": 5,
            "total": 10,
            "complete": false,
            "ready_to_save": false,
            "unwrap_on_save": true,
            "updated": 1,
            "name": "partial.bin"
        }))
        .unwrap();
        recv_entry.save(&history_dir).unwrap();

        std::fs::write(DataBeamApp::compat_epoch_path().unwrap(), "1").unwrap();

        let mut upgraded = DataBeamApp::default();
        assert!(upgraded.apply_storage_compat_break_if_needed());
        upgraded.load_user_settings();
        upgraded.load_interrupted_send();

        assert!(!recv_partial_dir.exists());
        assert!(!send_partial_dir.exists());
        assert!(!croc_work.exists());
        assert!(!draft_path.exists());
        assert!(super::croc_history::entries(&history_dir).is_empty());
        assert!(upgraded.eazysendme_code_ticket_map.is_empty());
        assert!(upgraded.croc_recent_codes.is_empty());
        assert!(!upgraded.croc_verify_sas_send);
        assert!(!upgraded.croc_verify_sas_receive);
        assert!(!upgraded.minimize_to_tray);
        assert_eq!(
            std::fs::read_to_string(DataBeamApp::compat_epoch_path().unwrap()).unwrap(),
            super::CURRENT_STORAGE_COMPAT_EPOCH.to_string()
        );
        assert!(!upgraded.apply_storage_compat_break_if_needed());
    }

    #[test]
    fn tray_hidden_prompts_auto_restore_and_utf8_sas_session_never_panics() {
        let mut app = DataBeamApp::default();
        app.window_in_tray = true;
        let (sas_tx, _sas_rx) = mpsc::channel();
        app.croc_sas_prompt = Some(super::CrocSasPromptState {
            words: ["apple".into(), "zebra".into()],
            session: "αβγδεζηθικλμνξο".into(),
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(sas_tx))),
        });

        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            let tray_ui_hidden = app.window_in_tray;
            if tray_ui_hidden && app.croc_sas_prompt.is_some() {
                app.show_main_window(ctx);
            }
            app.render_croc_sas_prompt(ctx);
        });
        assert!(!app.window_in_tray, "active SAS prompt must unhide tray window");
    }

    #[test]
    fn eazysendme_croc_rx_fails_on_error_or_unexpected_disconnect_and_keeps_phase2_deadline() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::EazySharingTicket;
        let (tx, rx) = mpsc::channel();
        app.eazysendme_croc_rx = Some(rx);
        tx.send(TransferMsg::Error("wrong password".into())).unwrap();
        app.poll_transfer();
        assert!(matches!(app.transfer_state, TransferState::Failed(_)));
        assert!(app.eazysendme_croc_rx.is_none());

        let mut app2 = DataBeamApp::default();
        app2.selected_tool = SelectedTool::EazySendme;
        app2.view = AppView::Send;
        app2.transfer_state = TransferState::Running;
        app2.transfer_phase = TransferPhase::EazyWaitingForPeer;
        let (tx2, rx2) = mpsc::channel();
        app2.eazysendme_croc_rx = Some(rx2);
        drop(tx2);
        app2.poll_transfer();
        assert!(matches!(app2.transfer_state, TransferState::Failed(_)));

        let mut recv = DataBeamApp::default();
        recv.selected_tool = SelectedTool::EazySendme;
        recv.view = AppView::Receive;
        recv.start_easy_sendme_download(
            "blobnotvalid".into(),
            super::EasyReceiveAttempt::New,
        );
        assert!(
            recv.ticket_verification_deadline.is_some(),
            "Phase 2 Sendme download must preserve a fresh verification deadline"
        );
        recv.cancel_transfer();
    }

    #[test]
    fn compat_break_skips_downgrade_and_blocks_unreadable_settings_load() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let settings_path = cfg_dir.join("settings.json");
        let _guard = SettingsFileGuard::set(&settings_path);
        super::secure_storage::clear_cached_keys_for_tests();

        let send_dir = DataBeamApp::send_history_path().unwrap();
        std::fs::create_dir_all(&send_dir).unwrap();
        let mut app = DataBeamApp::default();
        app.croc_recent_codes = vec!["keep-code-1234".into()];
        app.persist_user_settings();

        let higher_epoch = (super::CURRENT_STORAGE_COMPAT_EPOCH + 1).to_string();
        std::fs::write(DataBeamApp::compat_epoch_path().unwrap(), &higher_epoch).unwrap();

        let mut downgraded = DataBeamApp::default();
        assert!(!downgraded.apply_storage_compat_break_if_needed());
        assert_eq!(
            std::fs::read_to_string(DataBeamApp::compat_epoch_path().unwrap()).unwrap(),
            higher_epoch
        );

        let other_dir = dir.path().join("no_key_cfg");
        std::fs::create_dir_all(&other_dir).unwrap();
        let no_key_settings = other_dir.join("settings.json");
        std::fs::copy(&settings_path, &no_key_settings).unwrap();
        drop(_guard);
        let _guard2 = SettingsFileGuard::set(&no_key_settings);
        super::secure_storage::clear_cached_keys_for_tests();

        let mut blocked_only = DataBeamApp::default();
        blocked_only.load_user_settings();
        assert!(blocked_only.settings_load_blocked);
        assert!(no_key_settings.exists());
        blocked_only.croc_recent_codes.push("should-not-overwrite".into());
        blocked_only.persist_user_settings();
        assert!(super::secure_storage::is_encrypted_file(&no_key_settings));

        let mut compat_clear = DataBeamApp::default();
        assert!(compat_clear.apply_storage_compat_break_if_needed());
        assert!(!no_key_settings.exists());
    }

    #[test]
    fn send_history_and_sas_token_follow_transfer_is_send_across_tab_switches() {
        let _env = TestSettingsEnv::in_subdir("cfg", true);

        let mut app = DataBeamApp::default();
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::Croc;
        app.croc_browser_send = false;
        app.croc_verify_sas_send = true;
        app.transfer_is_send = Some(true);
        app.transfer_state = TransferState::Running;
        app.begin_send_history(None, Some("7777-alpha-beta".into()), 64, false);

        app.view = AppView::History;
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        tx.send(TransferMsg::CrocSasResumeToken(token.into()))
            .unwrap();
        app.poll_transfer();
        assert_eq!(
            app.active_send_sas_resume_token.as_deref(),
            Some(token)
        );

        app.view = AppView::Receive;
        app.update_send_history(true, None);
        let entry = app.active_send_entry.as_ref().unwrap();
        assert!(entry.complete);
        assert!(entry.sas_resume_token.is_none());
    }

    #[test]
    fn tray_hidden_history_review_entry_without_file_does_not_force_restore() {
        let _env = TestSettingsEnv::in_subdir("cfg", true);

        let mut app = DataBeamApp::default();
        app.window_in_tray = true;
        app.history_review_entry = Some("11111111111111118111111111111111".into());
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            let has_pending_review = app.history_review_entry.as_deref().is_some_and(|id| {
                DataBeamApp::croc_history_path()
                    .is_some_and(|dir| super::croc_history::pending_review(&dir, id).is_some())
            });
            if app.window_in_tray && has_pending_review {
                app.show_main_window(ctx);
            }
        });
        assert!(app.window_in_tray);
    }

    #[test]
    fn compat_break_wipes_tampered_settings_and_advances_epoch() {
        let env = TestSettingsEnv::in_subdir("cfg", true);
        let settings_path = &env.settings;

        let mut app = DataBeamApp::default();
        app.croc_recent_codes = vec!["stale-code-9999".into()];
        app.persist_user_settings();

        let mut env_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        env_json["ciphertext"] = serde_json::Value::String("AAAA".into());
        std::fs::write(&settings_path, env_json.to_string()).unwrap();

        let history_dir = DataBeamApp::croc_history_path().unwrap();
        let send_dir = DataBeamApp::send_history_path().unwrap();
        std::fs::create_dir_all(&send_dir).unwrap();
        std::fs::write(history_dir.join("stale.json"), b"bad").unwrap();
        std::fs::write(DataBeamApp::compat_epoch_path().unwrap(), "1").unwrap();

        let mut upgraded = DataBeamApp::default();
        assert!(upgraded.apply_storage_compat_break_if_needed());
        assert!(!settings_path.exists());
        assert!(!history_dir.join("stale.json").exists());
        assert_eq!(
            std::fs::read_to_string(DataBeamApp::compat_epoch_path().unwrap()).unwrap(),
            super::CURRENT_STORAGE_COMPAT_EPOCH.to_string()
        );
    }

    #[test]
    fn blobs_incomplete_receive_starts_phase2_even_when_user_switched_tabs() {
        let _env = TestSettingsEnv::in_subdir("cfg", true);

        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::History;
        app.transfer_is_send = Some(false);
        app.transfer_state = TransferState::Running;
        app.eazysendme_ticket = Some("blobtestticket".into());
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Error("blobs-incomplete".into())).unwrap();
        app.poll_transfer();

        assert!(matches!(
            app.easy_receive_attempt,
            super::EasyReceiveAttempt::SavedTicket
        ));
        assert!(app.ticket_verification_deadline.is_some());
        assert!(!matches!(app.transfer_state, TransferState::Failed(_)));
        app.cancel_transfer();
    }

    #[test]
    fn receive_history_renders_text_entry_with_view_and_copy_actions_instead_of_open_folder() {
        let env = TestSettingsEnv::in_subdir("cfg", true);

        let history_dir = DataBeamApp::croc_history_path().unwrap();
        let dest = env.path().join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let id = format!("{:032x}", 42);
        let payload = "Hello from macOS";
        let mut entry: super::croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
            "id": id,
            "mode": "Croc",
            "destination": dest,
            "done": 0,
            "total": 0,
            "complete": false,
            "ready_to_save": false,
            "unwrap_on_save": false,
            "is_text": false,
            "updated": 0,
            "name": ""
        }))
        .unwrap();
        super::croc_history::finish_text_receive(&history_dir, &mut entry, payload).unwrap();

        let mut app = DataBeamApp::default();
        app.view = AppView::History;
        app.history_tab = super::croc_history::HistoryDirection::Receive;
        let labels = render_themed_labels(egui::vec2(640.0, 720.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.show_history_page(ui));
        });
        assert!(labels.iter().any(|(s, _)| s == "Text: Hello from macOS"));
        assert!(labels.iter().any(|(s, _)| s == "View"));
        assert!(labels.iter().any(|(s, _)| s == "Copy text"));
        assert!(!labels.iter().any(|(s, _)| s == "Open folder"));
        assert!(!labels.iter().any(|(s, _)| s.contains("16 B of 16 B")));
        assert_eq!(app.cached_receive_history.len(), 1);
        assert_eq!(super::croc_history::read_received_text(&history_dir, &id).unwrap(), payload);
    }

    #[test]
    fn easysendme_auto_retry_triggers_on_phase1_drop_and_ignores_relay_rotation_reset() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::EazySendme;
        app.view = AppView::Receive;
        app.transfer_is_send = Some(false);
        app.eazysendme_auto_retry = true;
        app.transfer_state = TransferState::Running;
        let initial_deadline = Instant::now() + std::time::Duration::from_secs(30);
        app.ticket_verification_deadline = Some(initial_deadline);
        app.croc_status_detail = "Connecting to Croc relay…";

        // Relay rotation oscillations must NOT extend ticket_verification_deadline.
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);
        tx.send(TransferMsg::Output("looking for sender...".into())).unwrap();
        app.poll_transfer();
        drop(tx);
        assert_eq!(app.ticket_verification_status, "");
        assert_eq!(app.ticket_verification_deadline, Some(initial_deadline));

        // Transient Phase 1 EOF while deadline has NOT expired must allow auto-retry.
        app.eazy_retry_count = 0;
        app.fail_transfer("EOF".into());
        assert_eq!(app.eazy_retry_count, 1);
        assert!(app.eazy_next_retry_time.is_some());

        // Offline auto-retry re-arms instead of abandoning retry loop.
        app.online_check = || false;
        app.eazy_next_retry_time = None;
        app.receive_code = "alpha-bravo-charlie-esm".into();
        app.retry_receive(true);
        assert!(app.eazy_next_retry_time.is_some());
    }

    #[test]
    fn relay_replacement_preserves_random_and_browser_flags_and_reports_dynamic_wait() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.croc_browser_send = true;
        app.croc_use_custom_code = false;
        app.croc_custom_code = "user-saved".into();
        app.handle_croc_relay_status("Replaced".into(), Some("new-browser-code".into()), false);
        assert!(!app.croc_use_custom_code);
        assert_eq!(app.croc_custom_code, "user-saved");

        assert!(DataBeamApp::explain_croc_failure("timed out after 30s waiting for peer to rejoin")
            .unwrap()
            .contains("within 30s"));
        assert!(DataBeamApp::explain_croc_failure(
            "relay connection failed: could not connect to relay.crocapp.dev:9009: relay admission rejected"
        )
        .unwrap()
        .contains("rate-limiting"));
    }

    #[test]
    fn send_entry_persists_browser_flag_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let send_dir = dir.path().join("send");
        let mut entry = super::croc_history::SendEntry {
            id: format!("{:032x}", 99u128),
            mode: super::croc_history::TransferEngine::Croc,
            title: "clip.bin".into(),
            paths: vec![dir.path().join("clip.bin")],
            browser: true,
            total: 10,
            ..Default::default()
        };
        super::croc_history::save_send(&send_dir, &mut entry).unwrap();
        let loaded = super::croc_history::send_entries(&send_dir);
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].browser);
    }

    #[test]
    fn peer_vpn_signaling_updates_badge_timeout_and_qr_link_parsing() {
        use super::{ConnectionDelayMode, NORMAL_CONNECTION_TIMEOUT_SECS};
        let mut app = DataBeamApp::default();
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(false);
        app.active_transfer_wait_secs = NORMAL_CONNECTION_TIMEOUT_SECS;
        app.ticket_verification_deadline = Some(Instant::now() + std::time::Duration::from_secs(7));
        let (tx, rx) = mpsc::channel();
        app.transfer_rx = Some(rx);

        tx.send(TransferMsg::PeerVpn(true)).unwrap();
        app.poll_transfer();
        assert!(app.peer_vpn_detected);
        assert_eq!(app.connection_wait_duration().as_secs(), 30);
        assert_eq!(app.vpn_status_badge(), None);
        assert_eq!(
            app.peer_vpn_status_badge().as_deref(),
            Some("Peer VPN detected · 30s wait")
        );
        assert!(
            app.ticket_verification_deadline
                .unwrap()
                .saturating_duration_since(Instant::now())
                >= std::time::Duration::from_secs(28)
        );

        app.vpn_detected = true;
        assert_eq!(
            app.vpn_status_badge().as_deref(),
            Some("VPN detected · 30s wait")
        );
        assert_eq!(
            app.peer_vpn_status_badge().as_deref(),
            Some("Peer VPN detected · 30s wait")
        );

        app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        app.active_transfer_wait_secs = NORMAL_CONNECTION_TIMEOUT_SECS;
        assert_eq!(app.connection_wait_duration().as_secs(), 7);
        assert_eq!(
            app.vpn_status_badge().as_deref(),
            Some("VPN detected · 7s wait")
        );
        assert_eq!(
            app.peer_vpn_status_badge().as_deref(),
            Some("Peer VPN detected · 7s wait")
        );

        let parsed = super::parse_croc_receive_input(
            "https://getcroc.com/?code=custom%2B123&relay=3.getcroc.com%3A9009&vpn=1",
        );
        assert_eq!(
            parsed,
            super::ParsedCrocReceiveInput {
                code: "custom+123".into(),
                relay: Some("3.getcroc.com:9009".into()),
                peer_vpn: true,
            }
        );
        let plain = super::parse_croc_receive_input("1234-amber-river-cloud-esm");
        assert_eq!(
            plain,
            super::ParsedCrocReceiveInput {
                code: "1234-amber-river-cloud-esm".into(),
                relay: None,
                peer_vpn: false,
            }
        );
        let blob = super::parse_croc_receive_input("blobafake1234");
        assert!(!blob.peer_vpn);
        assert_eq!(blob.code, "blobafake1234");

        // Pending peer-VPN hint (e.g. `?vpn=1` before state reaches Running) still initializes a 30s
        // engine budget in Auto mode, while SevenSec overrides it and stale Completed cards do not.
        let mut init_app = DataBeamApp::default();
        init_app.connection_delay_mode = ConnectionDelayMode::Auto;
        assert_eq!(init_app.init_transfer_session(false, false, false, true).0.as_secs(), 30);
        assert_eq!(init_app.effective_wait_for_direction(false, true, true).0, 30);
        init_app.transfer_state = TransferState::Completed;
        assert!(init_app.peer_vpn_detected);
        assert_eq!(init_app.connection_wait_duration().as_secs(), 7);
        init_app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        assert_eq!(init_app.init_transfer_session(false, false, false, true).0.as_secs(), 7);
    }

    #[test]
    fn direction_aware_seven_sec_timeout_escalates_next_three_transfers_and_persists() {
        use super::ConnectionDelayMode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let _guard = SettingsFileGuard::set(&path);

        let mut app = DataBeamApp::default();
        app.view = AppView::Receive;
        app.connection_delay_mode = ConnectionDelayMode::Auto;

        // 1. Non-timeout errors must never trigger escalation.
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(false);
        app.active_transfer_wait_secs = 7;
        app.fail_transfer("Room not found".into());
        assert_eq!(app.receive_thirty_sec_transfers_remaining, 0);

        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(false);
        app.active_transfer_wait_secs = 7;
        app.fail_transfer("SAS verification refused".into());
        assert_eq!(app.receive_thirty_sec_transfers_remaining, 0);

        // 2. Receive 7s timeout -> next 3 Receives use 30s; Sends remain at 7s.
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(false);
        app.active_transfer_wait_secs = 7;
        app.fail_transfer(TICKET_VERIFICATION_GUIDANCE.into());
        assert_eq!(app.receive_thirty_sec_transfers_remaining, 3);
        assert_eq!(app.send_thirty_sec_transfers_remaining, 0);
        assert_eq!(app.effective_wait_for_direction(false, true, false).0, 30);
        assert_eq!(app.effective_wait_for_direction(true, true, false).0, 7);
        assert_eq!(
            app.vpn_status_badge().as_deref(),
            Some("30s timeout active (3 transfers left)")
        );

        // Persists across restart.
        let mut reloaded = DataBeamApp::default();
        reloaded.load_user_settings();
        assert_eq!(reloaded.receive_thirty_sec_transfers_remaining, 3);
        assert_eq!(reloaded.send_thirty_sec_transfers_remaining, 0);

        // Consumes exactly 3 user-initiated receives, then returns to 7s.
        // Auto-retry during transfer #3 must NOT drop back to 7s or consume extra slots.
        for expected_remaining_after in [2u8, 1u8, 0u8] {
            app.reset_transfer();
            app.transfer_is_send = Some(false);
            let wait = app.begin_transfer_wait_budget(false, true, false);
            assert_eq!(wait.as_secs(), 30);
            assert!(app.active_transfer_extended_timeout);
            assert_eq!(app.receive_thirty_sec_transfers_remaining, expected_remaining_after);
            // Simulated internal retry (`user_initiated = false`) keeps 30s without decrementing.
            let prev = app.active_transfer_extended_timeout;
            app.reset_transfer();
            app.transfer_is_send = Some(false);
            app.active_transfer_extended_timeout = prev;
            let retry_wait = app.begin_transfer_wait_budget(false, false, false);
            assert_eq!(retry_wait.as_secs(), 30);
            assert_eq!(app.receive_thirty_sec_transfers_remaining, expected_remaining_after);
        }
        // 4th Receive reverts to 7s.
        app.reset_transfer();
        app.transfer_is_send = Some(false);
        assert_eq!(app.begin_transfer_wait_budget(false, true, false).as_secs(), 7);
        assert!(!app.active_transfer_extended_timeout);

        // 3. Also works when user selected manual 7s mode AND for Send mid-transfer rejoin timeouts.
        app.connection_delay_mode = ConnectionDelayMode::SevenSec;
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(true);
        app.active_transfer_wait_secs = 7;
        app.fail_transfer("timed out after 7s waiting for peer to rejoin".into());
        assert_eq!(app.send_thirty_sec_transfers_remaining, 3);
        assert_eq!(app.effective_wait_for_direction(true, true, false).0, 30);
        assert_eq!(app.effective_wait_for_direction(false, true, false).0, 7);

        // 30s timeout itself never re-escalates, and changing delay mode clears counters.
        app.clear_thirty_sec_escalations();
        assert_eq!(app.send_thirty_sec_transfers_remaining, 0);
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(true);
        app.active_transfer_wait_secs = 30;
        app.fail_transfer("timed out after 30s waiting for peer to rejoin".into());
        assert_eq!(app.send_thirty_sec_transfers_remaining, 0);
    }

    #[test]
    fn blob_cache_controls_moved_to_settings_files_and_storage() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 900.0));
        // Open "Files and storage" header in Settings even while Croc is selected.
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Settings;
        let (ctx, prime_out) = run_themed_ui(screen.size(), Vec::new(), |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_settings_page(ui, ui_ctx));
        });
        let prime_texts = extract_test_labels(&prime_out);
        let header_pos = prime_texts
            .iter()
            .find(|(text, _)| text == "Files and storage")
            .expect("Files and storage header rendered")
            .1
            .center();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: pointer_click_events(header_pos),
                ..Default::default()
            },
            |ui_ctx| {
                egui::CentralPanel::default().show(ui_ctx, |ui| app.show_settings_page(ui, ui_ctx));
            },
        );
        // Advance past egui collapsing animation and inspect Settings with "Files and storage" open.
        let settings_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(2.0),
                ..Default::default()
            },
            |ui_ctx| {
                egui::CentralPanel::default().show(ui_ctx, |ui| app.show_settings_page(ui, ui_ctx));
            },
        );
        let settings_texts = extract_test_labels(&settings_out);
        assert!(
            settings_texts.iter().any(|(t, _)| t == "Blob Cache"),
            "Settings -> Files and storage must contain Blob Cache; got {:?}",
            settings_texts.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>()
        );

        app.selected_tool = SelectedTool::Sendme;
        app.view = AppView::Receive;
        let receive_texts = render_themed_labels(screen.size(), |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_receive(ui));
        });
        assert!(
            !receive_texts.iter().any(|(t, _)| t == "Blob Cache"),
            "Receive view must no longer render Blob Cache"
        );
    }

    #[test]
    fn vpn_monitor_uses_single_thread_and_skips_idle_repaints() {
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Mutex, OnceLock,
        };
        static STATE: AtomicBool = AtomicBool::new(false);
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static THREADS: OnceLock<Mutex<Vec<std::thread::ThreadId>>> = OnceLock::new();
        fn probe() -> bool {
            THREADS
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap()
                .push(std::thread::current().id());
            CALLS.fetch_add(1, Ordering::SeqCst);
            STATE.load(Ordering::SeqCst)
        }

        STATE.store(false, Ordering::SeqCst);
        CALLS.store(0, Ordering::SeqCst);
        let mut app = DataBeamApp::default();
        app.vpn_check = probe;
        let ctx = egui::Context::default();
        app.start_vpn_check(&ctx);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while CALLS.load(Ordering::SeqCst) < 1 {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for initial VPN probe");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.poll_vpn_check(&ctx, true);
        assert!(!app.vpn_detected);
        assert!(!app.local_vpn_flag.load(Ordering::Relaxed));

        STATE.store(true, Ordering::SeqCst);
        app.start_vpn_check(&ctx);
        while CALLS.load(Ordering::SeqCst) < 2 {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for refreshed VPN probe");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // Wait briefly for the worker to publish the transition on its channel.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let _ = ctx.run(egui::RawInput::default(), |ui_ctx| {
            app.poll_vpn_check(ui_ctx, false);
        });
        assert!(app.vpn_detected);
        assert!(app.local_vpn_flag.load(Ordering::Relaxed));
        let idle_out = ctx.run(egui::RawInput::default(), |ui_ctx| {
            app.poll_vpn_check(ui_ctx, false);
        });
        assert_eq!(
            idle_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            std::time::Duration::MAX,
            "poll_vpn_check must not schedule periodic idle repaints"
        );

        let seen = THREADS.get().unwrap().lock().unwrap();
        assert!(seen.len() >= 2);
        assert!(seen.iter().all(|id| *id == seen[0]), "VPN monitor must reuse one OS thread, saw {seen:?}");
    }

    #[test]
    fn reconnect_handshake_timeout_and_network_change_errors_are_classified_accurately() {
        use crate::backend;
        let msg = DataBeamApp::explain_croc_failure(
            "transfer disconnected: wsarecv: connection aborted (reconnect attempt 1 failed: could not reconnect to any relay (waiting for peer to rejoin): 1.getcroc.com:9009: timed out waiting for reconnect handshake)",
        )
        .unwrap();
        assert!(msg.contains("did not rejoin"), "{msg}");
        assert!(!msg.contains("within 7s"), "{msg}");

        assert!(!DataBeamApp::is_seven_sec_timeout_failure(
            backend::croc_network_change_message(false),
            backend::croc_network_change_message(false),
            false,
            7,
        ));
        assert!(DataBeamApp::is_seven_sec_timeout_failure(
            "could not reconnect to any relay (waiting for peer to rejoin)",
            &msg,
            false,
            7,
        ));
        assert!(!DataBeamApp::is_seven_sec_timeout_failure(
            "could not reconnect to any relay (waiting for peer to rejoin)",
            &msg,
            false,
            30,
        ));
    }

    #[test]
    fn refresh_vpn_status_and_minimized_idle_window_update_monitor_cleanly() {
        use std::sync::atomic::Ordering;
        static VPN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        fn fake_vpn() -> bool {
            VPN.load(Ordering::SeqCst)
        }
        VPN.store(false, Ordering::SeqCst);
        let mut app = DataBeamApp::default();
        app.vpn_check = fake_vpn;
        app.refresh_vpn_status();
        let initial_epoch = app.network_epoch.load(Ordering::SeqCst);

        VPN.store(true, Ordering::SeqCst);
        app.refresh_vpn_status();
        assert!(app.vpn_detected);
        assert!(app.network_epoch.load(Ordering::SeqCst) > initial_epoch);

        // Idle minimized viewport parks VpnMonitor polling until restored.
        let ctx = egui::Context::default();
        let mut min_input = egui::RawInput::default();
        min_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
        let _ = ctx.run(min_input, |ui_ctx| {
            let minimized = ui_ctx.input(|i| i.viewport().minimized == Some(true));
            app.poll_vpn_check(ui_ctx, !minimized);
        });
        assert!(!app.vpn_monitor.shared.state.lock().unwrap().active_polling);

        let mut restore_input = egui::RawInput::default();
        restore_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(false);
        let _ = ctx.run(restore_input, |ui_ctx| {
            let minimized = ui_ctx.input(|i| i.viewport().minimized == Some(true));
            app.poll_vpn_check(ui_ctx, !minimized);
        });
        assert!(app.vpn_monitor.shared.state.lock().unwrap().active_polling);
    }

    #[test]
    fn active_minimized_and_waiting_for_peer_throttle_repaints_and_skip_hidden_ui() {
        assert_eq!(
            DataBeamApp::active_ui_repaint_delay(true, true, false, false),
            Some(std::time::Duration::from_millis(500))
        );
        assert_eq!(
            DataBeamApp::active_ui_repaint_delay(false, true, true, false),
            Some(std::time::Duration::from_millis(300))
        );
        assert_eq!(
            DataBeamApp::active_ui_repaint_delay(false, true, false, false),
            Some(std::time::Duration::from_millis(100))
        );
        assert_eq!(DataBeamApp::active_ui_repaint_delay(true, false, false, true), None);

        let mut app = DataBeamApp::default();
        app.launch_size_fixed = true;
        app.initialized_once = true;
        app.croc_update_startup_check_done = true;
        app.troubleshoot_monitor.defer_check_for_test();
        app.app_updater.defer_check_for_test();
        app.croc_relay_monitor.defer_check_for_test();
        app.theme_watcher.defer_for_test();
        app.tray_startup_pending = false;
        app.vpn_check = || false;
        app.vpn_monitor.record_status(false);
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::EazyWaitingForPeer;
        let ctx = egui::Context::default();
        let mut min_input = egui::RawInput::default();
        min_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
        // Prime one initial frame so first-time egui/watcher setup finishes before checking steady state.
        let _ = ctx.run(min_input.clone(), |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let min_out = ctx.run(min_input, |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        let min_delay = min_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            min_delay >= std::time::Duration::from_millis(450)
                && min_delay <= std::time::Duration::from_millis(500),
            "unexpected minimized repaint delay: {min_delay:?}"
        );
        assert!(
            min_out.shapes.is_empty(),
            "minimized active transfer must skip widget rendering, saw {} shapes",
            min_out.shapes.len()
        );

        let mut vis_input = egui::RawInput::default();
        vis_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(false);
        let _ = ctx.run(vis_input.clone(), |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        let wait_out = ctx.run(vis_input.clone(), |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        let wait_delay = wait_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            wait_delay >= std::time::Duration::from_millis(250)
                && wait_delay <= std::time::Duration::from_millis(300),
            "unexpected waiting-for-peer repaint delay: {wait_delay:?}"
        );
        assert!(!wait_out.shapes.is_empty());

        app.transfer_phase = TransferPhase::Transferring;
        let xfer_out = ctx.run(vis_input, |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        let xfer_delay = xfer_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            xfer_delay >= std::time::Duration::from_millis(50)
                && xfer_delay <= std::time::Duration::from_millis(120),
            "unexpected transferring repaint delay: {xfer_delay:?}"
        );
    }

    #[test]
    fn croc_copy_to_clipboard_defaults_on_and_persists_when_toggled() {
        let _env = TestSettingsEnv::new();

        let app = DataBeamApp::default();
        assert!(app.croc_copy_to_clipboard);

        let settings: super::UserSettings = serde_json::from_str("{}").unwrap();
        assert!(settings.croc_copy_to_clipboard);

        let mut saved = DataBeamApp::default();
        saved.croc_copy_to_clipboard = false;
        saved.persist_user_settings();

        let mut reloaded = DataBeamApp::default();
        assert!(reloaded.croc_copy_to_clipboard);
        reloaded.load_user_settings();
        assert!(!reloaded.croc_copy_to_clipboard);
    }

    #[test]
    fn croc_browser_send_shows_only_copy_link_without_copy_code() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_code = Some("amber-river-cloud".to_string());
        app.croc_browser_send = true;
        app.croc_qr_popup_open = true;

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 560.0));
        let (ctx, output) = run_themed_ui(screen.size(), Vec::new(), |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| {
                app.show_transfer_status(ui);
            });
            app.render_croc_qr_popup(ui_ctx);
        });
        let labels = extract_test_labels(&output);
        assert!(
            labels.iter().any(|(text, _)| text.contains("Share this link:")),
            "expected browser link label in card: {labels:?}"
        );
        assert!(
            labels.iter().any(|(text, _)| text.contains("https://getcroc.com/?code=amber-river-cloud&relay=")),
            "expected full browser URL in card/QR popup: {labels:?}"
        );
        assert!(
            !labels.iter().any(|(text, _)| text == "amber-river-cloud" || text.contains("Share this code:")),
            "browser Croc send card must hide standalone raw Croc code: {labels:?}"
        );
        assert!(
            labels.iter().any(|(text, _)| text.contains("Copy Link")),
            "expected Copy Link button in Croc browser transfer card: {labels:?}"
        );
        assert!(
            labels.iter().any(|(text, _)| text.contains("Show QR")),
            "expected Show QR button in Croc browser transfer card: {labels:?}"
        );
        assert!(
            !labels.iter().any(|(text, _)| text.contains("Copy Code") || text.contains("📋 Copy")),
            "browser Croc send must not show Copy Code button: {labels:?}"
        );

        app.croc_browser_send = false;
        let regular_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui_ctx| {
                egui::CentralPanel::default().show(ui_ctx, |ui| {
                    app.show_transfer_status(ui);
                });
                app.render_croc_qr_popup(ui_ctx);
            },
        );
        let regular_labels = extract_test_labels(&regular_out);
        assert!(
            !regular_labels.iter().any(|(text, _)| text.contains("Copy Link")),
            "non-browser Croc send must not show Copy Link: {regular_labels:?}"
        );
        assert!(
            regular_labels.iter().any(|(text, _)| text.contains("Copy Code")),
            "non-browser Croc send QR popup must keep Copy Code: {regular_labels:?}"
        );
        assert!(
            regular_labels.iter().any(|(text, _)| text.contains("📋 Copy")),
            "non-browser Croc send card must keep Copy button: {regular_labels:?}"
        );
    }

    fn transfer_card_labels(app: &mut DataBeamApp) -> Vec<(String, egui::Rect)> {
        render_themed_labels(egui::vec2(520.0, 560.0), |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| {
                app.show_transfer_status(ui);
            });
        })
    }

    #[test]
    fn receive_cards_never_show_a_share_code_or_qr_button() {
        for (tool, code) in [
            (SelectedTool::Croc, "amber-river-cloud"),
            (SelectedTool::EazySendme, "amber-river-cloud-esm"),
            (SelectedTool::Sendme, "blobabc"),
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Receive;
            app.transfer_state = TransferState::Running;
            app.transfer_phase = TransferPhase::Transferring;
            app.transfer_code = Some(code.to_string());
            app.transfer_log.push("Downloading ... 1.0 MiB/2.0 MiB".to_string());

            let labels = transfer_card_labels(&mut app);
            for hidden in ["Share this code:", "Share this ticket:", "EasySendMe code:", "Show QR"] {
                assert!(
                    !labels.iter().any(|(text, _)| text.contains(hidden)),
                    "{tool:?} receive must hide {hidden:?}: {labels:?}"
                );
            }
            assert!(
                labels.iter().any(|(text, _)| text.contains("Copy Log")),
                "{tool:?} receive must keep the log button: {labels:?}"
            );
        }
    }

    #[test]
    fn local_vpn_badge_stays_in_header_and_peer_vpn_badge_stays_on_transfer_card() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Receive;
        app.transfer_state = TransferState::Running;
        app.transfer_is_send = Some(false);
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.vpn_detected = true;
        app.peer_vpn_detected = true;
        app.ticket_verification_deadline =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(7));

        let card = transfer_card_labels(&mut app);
        assert!(
            card.iter().any(|(text, _)| text == "Peer VPN detected · 30s wait"),
            "the transfer card must show the peer VPN badge near progress: {card:?}"
        );
        assert!(
            !card.iter().any(|(text, _)| text.starts_with("VPN detected")
                || text.contains("Local & Peer VPN")
                || text.contains("30s timeout")),
            "the transfer card must not show the local header VPN/timeout badge: {card:?}"
        );

        let labels = render_themed_labels(egui::vec2(520.0, 560.0), |ui_ctx| {
            app.show_top_bar(ui_ctx);
            egui::CentralPanel::default().show(ui_ctx, |ui| {
                app.show_transfer_status(ui);
            });
        });
        let local_badges: Vec<_> = labels
            .iter()
            .filter(|(text, _)| text.starts_with("VPN detected") || text.contains("Local & Peer VPN"))
            .collect();
        let peer_badges: Vec<_> = labels
            .iter()
            .filter(|(text, _)| text.starts_with("Peer VPN detected"))
            .collect();
        assert_eq!(
            local_badges.len(),
            1,
            "local VPN badge must render once (header only): {labels:?}"
        );
        assert_eq!(
            peer_badges.len(),
            1,
            "peer VPN badge must render once (transfer card only): {labels:?}"
        );
        assert!(
            local_badges[0].0 == "VPN detected · 30s wait",
            "header badge must be local-only: {local_badges:?}"
        );
        assert!(
            peer_badges[0].0 == "Peer VPN detected · 30s wait",
            "card badge must be peer-only: {peer_badges:?}"
        );
    }

    #[test]
    fn send_cards_still_show_the_share_code_and_qr_button() {
        for (tool, expected) in [
            (SelectedTool::Croc, "Share this code:"),
            (SelectedTool::EazySendme, "EasySendMe code:"),
            (SelectedTool::Sendme, "Share this ticket:"),
        ] {
            let mut app = DataBeamApp::default();
            app.selected_tool = tool;
            app.view = AppView::Send;
            app.transfer_state = TransferState::Running;
            app.transfer_phase = TransferPhase::WaitingForReceiver;
            app.transfer_code = Some("amber-river-cloud".to_string());

            let labels = transfer_card_labels(&mut app);
            assert!(
                labels.iter().any(|(text, _)| text.contains(expected)),
                "{tool:?} send must keep {expected:?}: {labels:?}"
            );
            assert!(
                labels.iter().any(|(text, _)| text.contains("Show QR")),
                "{tool:?} send must keep the QR button: {labels:?}"
            );
        }
    }

    #[test]
    fn croc_send_hides_the_code_only_while_preparing() {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_state = TransferState::Running;
        app.transfer_phase = TransferPhase::Preparing;
        app.transfer_code = Some("amber-river-cloud".to_string());

        let preparing = transfer_card_labels(&mut app);
        assert!(
            !preparing.iter().any(|(text, _)| text.contains("Share this code:")),
            "Croc send must hide the code while preparing: {preparing:?}"
        );

        app.transfer_phase = TransferPhase::WaitingForReceiver;
        let sharing = transfer_card_labels(&mut app);
        assert!(
            sharing.iter().any(|(text, _)| text.contains("Share this code:")),
            "Croc send must show the code once the relay accepts it: {sharing:?}"
        );
    }

    #[test]
    fn saved_custom_croc_relay_management_password_rules_and_isolation() {
        let _env = TestSettingsEnv::new();
        let mut app = DataBeamApp::default();

        // Non-public, non-loopback custom relay requires password before saving or transferring.
        app.open_custom_croc_relay_editor(None);
        app.croc_relay_draft_endpoint = "129.225.84.238:9109".to_string();
        app.croc_relay_draft_password.clear();
        assert!(app.save_custom_croc_relay_draft().is_err());

        app.croc_relay_draft_password = "vault-password".to_string();
        app.save_custom_croc_relay_draft().unwrap();
        assert_eq!(app.croc_saved_relays.len(), 1);
        assert_eq!(app.custom_croc_relay().as_deref(), Some("129.225.84.238:9109"));
        assert_eq!(
            app.active_custom_croc_relay_and_password().unwrap(),
            Some(("129.225.84.238:9109".to_string(), Some("vault-password".to_string())))
        );

        // EasySendMe omits user non-loopback custom relays.
        assert_eq!(app.easy_sendme_croc_relay(), None);

        // Selecting None clears active custom relay without deleting saved entry.
        app.select_saved_custom_croc_relay(None);
        assert_eq!(app.custom_croc_relay(), None);
        assert_eq!(app.croc_saved_relays.len(), 1);

        // Adding a known public Croc relay allows blank password, and loopback harnesses work for ESM.
        app.open_custom_croc_relay_editor(None);
        app.croc_relay_draft_endpoint = "croc.schollz.com:9009".to_string();
        app.croc_relay_draft_password.clear();
        app.save_custom_croc_relay_draft().unwrap();
        assert_eq!(
            app.active_custom_croc_relay_and_password().unwrap(),
            Some(("croc.schollz.com:9009".to_string(), None))
        );

        app.open_custom_croc_relay_editor(None);
        app.croc_relay_draft_endpoint = "127.0.0.1:19009".to_string();
        app.save_custom_croc_relay_draft().unwrap();
        assert_eq!(app.easy_sendme_croc_relay().as_deref(), Some("127.0.0.1:19009"));

        // Relay password and room-not-found explanations match strict Option A diagnostics.
        assert!(DataBeamApp::explain_croc_failure("bad password")
            .unwrap()
            .contains("relay password"));
        assert!(DataBeamApp::explain_croc_failure("room not found")
            .unwrap()
            .contains("different/custom relay"));
    }

    fn click_label_in_ui(
        ctx: &egui::Context,
        size: egui::Vec2,
        target: &str,
        mut ui_fn: impl FnMut(&egui::Context),
    ) -> (Vec<(String, egui::Rect)>, Vec<(String, egui::Rect)>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        // Brand-new egui::Window instances run a sizing pass on frame 1 with no painted shapes.
        let mut before = Vec::new();
        let mut rect = None;
        for _ in 0..3 {
            let pass = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                &mut ui_fn,
            );
            before = extract_test_labels(&pass);
            if let Some((_, found)) = before.iter().find(|(text, _)| text == target) {
                rect = Some(*found);
                break;
            }
        }
        let rect = rect.unwrap_or_else(|| panic!("button/label {target:?} not found in {before:?}"));
        let events = pointer_click_events(rect.center());
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            &mut ui_fn,
        );
        // Settle one extra frame so newly opened/closed egui::Window modals reflect the click.
        let settled = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            &mut ui_fn,
        );
        (before, extract_test_labels(&settled))
    }

    #[test]
    fn desktop_ui_gauntlet_exercises_views_settings_modals_and_toasts() {
        use super::{
            backend, croc_history, CrocPartialPromptState, CrocSasPromptState, EngineInfoTab,
            SendItem, SendmeBlobDirMode, Tool, ToolStatus,
        };
        // Strictly isolated temp config/history/draft dir — never touches real user settings or Downloads.
        let env = TestSettingsEnv::new();
        let size = egui::vec2(720.0, 960.0);
        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);

        let mut app = DataBeamApp::default();
        app.online_check = || true;
        app.vpn_check = || false;
        app.net_snapshot_check = || super::vpn::NetworkSnapshot::default();
        app.tool_statuses = vec![
            ToolStatus { tool: Tool::Croc, available: true, version: Some("11.6.9-databeam".into()), path: Some("croc".into()) },
            ToolStatus { tool: Tool::Sendme, available: true, version: Some("0.37.1".into()), path: Some("sendme".into()) },
        ];
        app.sendme_blob_dir_mode = SendmeBlobDirMode::Custom;
        app.sendme_blob_custom_dir = Some(env.path().join("blob-cache"));
        app.receive_output_dir = Some(env.path().join("downloads"));

        let has = |labels: &[(String, egui::Rect)], needle: &str| {
            labels.iter().any(|(text, _)| text.contains(needle))
        };
        // 1. Home view, Engine info modal (Pros -> Cons -> Close), and all Quick Actions.
        let home_labels = extract_test_labels(&ctx.run(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui_ctx| {
                app.show_top_bar(ui_ctx);
                egui::CentralPanel::default().show(ui_ctx, |ui| app.show_home(ui));
                app.show_engine_info_modal(ui_ctx);
            },
        ));
        for expected in ["DataBeam", "Engine", "Croc", "Sendme", "Quick Actions", "Croc files", "Croc text", "Send to browser", "EasySendMe", "Sendme Broadcast"] {
            assert!(has(&home_labels, expected), "Home missing {expected:?}: {home_labels:?}");
        }
        let (_, info_labels) = click_label_in_ui(&ctx, size, "i", |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_home(ui));
            app.show_engine_info_modal(ui_ctx);
        });
        assert!(app.engine_info_open, "Engine info modal did not open");
        assert!(has(&info_labels, "About transfer engines") && has(&info_labels, "Pros") && has(&info_labels, "Cons"));
        let (_, cons_labels) = click_label_in_ui(&ctx, size, "Cons", |ui_ctx| app.show_engine_info_modal(ui_ctx));
        assert_eq!(app.engine_info_tab, EngineInfoTab::Cons);
        assert!(has(&cons_labels, "Default relay/direct path is fixed at start"));
        click_label_in_ui(&ctx, size, "Close", |ui_ctx| app.show_engine_info_modal(ui_ctx));
        assert!(!app.engine_info_open, "Engine info modal did not close");

        for (action, want_tool, want_view, want_browser, want_text, want_one_shot) in [
            ("Croc files", SelectedTool::Croc, AppView::Send, false, false, true),
            ("Croc text", SelectedTool::Croc, AppView::Send, false, true, true),
            ("Send to browser", SelectedTool::Croc, AppView::Send, true, false, true),
            ("EasySendMe", SelectedTool::EazySendme, AppView::Send, false, false, true),
            ("Sendme Broadcast", SelectedTool::Sendme, AppView::Send, false, false, false),
        ] {
            app.view = AppView::Home;
            click_label_in_ui(&ctx, size, action, |ui_ctx| {
                egui::CentralPanel::default().show(ui_ctx, |ui| app.show_home(ui));
            });
            assert_eq!(app.selected_tool, want_tool, "Quick Action {action} tool mismatch");
            assert_eq!(app.view, want_view, "Quick Action {action} view mismatch");
            assert_eq!(app.croc_browser_send, want_browser, "Quick Action {action} browser flag mismatch");
            assert_eq!(app.croc_text_mode, want_text, "Quick Action {action} text flag mismatch");
            assert_eq!(app.sendme_one_shot, want_one_shot, "Quick Action {action} broadcast flag mismatch");
        }

        // 2. Settings sections, custom relay editor/help modal, validation copy, Croc-only strip, and isolated destructive delete.
        app.view = AppView::Settings;
        let settings_labels = extract_test_labels(&ctx.run(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui_ctx| {
                egui::CentralPanel::default().show(ui_ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| app.show_settings_page(ui, ui_ctx));
                });
            },
        ));
        for expected in [
            "Settings",
            "How to use DataBeam",
            "Appearance",
            "Theme",
            "Transfers",
            "Croc file routing",
            "Connection wait timeout",
            "Skip identical files when sending",
            "Auto-copy Croc code to clipboard",
            "Files and storage",
            "Window and tray",
            "Relays",
        ] {
            assert!(has(&settings_labels, expected), "Settings missing {expected:?}: {settings_labels:?}");
        }
        // Expand Relays and exercise + Add custom relay -> How to use -> validation errors -> Save -> Edit -> Delete.
        let tall_size = egui::vec2(720.0, 1800.0);
        let tall_screen = egui::Rect::from_min_size(egui::Pos2::ZERO, tall_size);
        let render_settings_tall = |a: &mut DataBeamApp, ui_ctx: &egui::Context| {
            egui::CentralPanel::default().show(ui_ctx, |ui| a.show_settings_page(ui, ui_ctx));
        };
        click_label_in_ui(&ctx, tall_size, "Relays", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
        let relay_labels = extract_test_labels(&ctx.run(
            egui::RawInput { screen_rect: Some(tall_screen), ..Default::default() },
            |ui_ctx| render_settings_tall(&mut app, ui_ctx),
        ));
        for expected in [
            "Custom Croc relays",
            "None (Auto public relays)",
            "+ Add custom relay",
            "Applies strictly to non-browser Croc transfers (Send to browser uses public relays; EasySendMe uses public/ESM relays except loopback).",
            "Check Croc public relays",
            "Check Sendme public relay",
        ] {
            assert!(has(&relay_labels, expected), "Relays missing {expected:?}: {relay_labels:?}");
        }
        click_label_in_ui(&ctx, tall_size, "+ Add custom relay", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
        assert!(app.croc_relay_editor_open);
        click_label_in_ui(&ctx, tall_size, "How to use", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
        assert!(app.croc_relay_help_open);
        let help_labels = extract_test_labels(&ctx.run(
            egui::RawInput { screen_rect: Some(tall_screen), ..Default::default() },
            |ui_ctx| render_settings_tall(&mut app, ui_ctx),
        ));
        for example in ["Custom relay address", "host:port", "relay.example.com:9009", "192.168.1.50:9009", "[2001:db8::1]:9009", "localhost:9009"] {
            assert!(has(&help_labels, example), "Relay help modal missing {example:?}");
        }
        app.croc_relay_help_open = false;
        // Trigger private-relay missing-password error via Save button.
        app.croc_relay_draft_endpoint = "10.0.0.5:9109".to_string();
        app.croc_relay_draft_password.clear();
        click_label_in_ui(&ctx, tall_size, "Save", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
        assert!(
            app.croc_relay_editor_error.as_deref().is_some_and(|e| e.to_lowercase().contains("password")),
            "Expected password-required error, got {:?}", app.croc_relay_editor_error
        );
        // Save a valid relay into isolated TestSettingsEnv, then verify Croc-only strip & mid-transfer disable.
        let temp_relay_pass = std::env::var("DATABEAM_TEST_CUSTOM_RELAY_PASSWORD").unwrap_or_else(|_| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            format!("{:x}-{nanos:x}", std::process::id())
        });
        app.croc_relay_draft_password = temp_relay_pass;
        app.save_custom_croc_relay_draft().unwrap();
        assert_eq!(app.custom_croc_relay().as_deref(), Some("10.0.0.5:9109"));

        app.view = AppView::Send;
        app.selected_tool = SelectedTool::Croc;
        app.croc_browser_send = false;
        let croc_send_labels = render_themed_labels(size, |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
        });
        assert!(has(&croc_send_labels, "Custom relay") && has(&croc_send_labels, "10.0.0.5:9109") && has(&croc_send_labels, "Turn off custom relay"));
        // EasySendMe and Send to browser hide the custom relay strip.
        app.selected_tool = SelectedTool::EazySendme;
        let esm_labels = render_themed_labels(size, |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
        });
        assert!(!has(&esm_labels, "Turn off custom relay"));
        app.selected_tool = SelectedTool::Croc;
        app.croc_browser_send = true;
        let browser_labels = render_themed_labels(size, |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
        });
        assert!(!has(&browser_labels, "Turn off custom relay"));
        // Mid-transfer guard: Turn off custom relay stays disabled while running.
        app.croc_browser_send = false;
        app.transfer_state = TransferState::Running;
        click_label_in_ui(&ctx, size, "Turn off custom relay", |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
        });
        assert_eq!(app.custom_croc_relay().as_deref(), Some("10.0.0.5:9109"), "Turn off custom relay must be blocked while Running");
        // Idle click turns custom relay off without deleting saved entry.
        app.transfer_state = TransferState::Idle;
        click_label_in_ui(&ctx, size, "Turn off custom relay", |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
        });
        assert_eq!(app.custom_croc_relay(), None);
        assert_eq!(app.croc_saved_relays.len(), 1);
        // Destructive delete inside isolated settings removes the saved entry only in temp dir.
        app.view = AppView::Settings;
        click_label_in_ui(&ctx, tall_size, "Delete", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
        assert!(app.croc_saved_relays.is_empty());

        // 3. Modals & Prompts: 2FA SAS, Continue previous (partial + ready_to_save), Review updated files, Resume Croc receive, Cleanup, Confirm, Text popup.
        let (sas_tx, sas_rx) = mpsc::channel();
        app.croc_sas_prompt = Some(CrocSasPromptState {
            words: ["amber".into(), "falcon".into()],
            session: "abcdef1234567890".into(),
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(sas_tx))),
        });
        let (sas_labels, _) = click_label_in_ui(&ctx, size, "Words match — Continue", |ui_ctx| app.render_croc_sas_prompt(ui_ctx));
        for expected in ["Verify 2FA code words", "amber   falcon", "Session: abcdef123456", "Words match — Continue", "Do not match — Reject"] {
            assert!(has(&sas_labels, expected), "SAS modal missing {expected:?}: {sas_labels:?}");
        }
        assert_eq!(sas_rx.try_recv().ok(), Some(true));
        assert!(app.croc_sas_prompt.is_none());

        for ready in [false, true] {
            let (ptx, prx) = mpsc::channel();
            app.croc_partial_prompt = Some(CrocPartialPromptState {
                summary: "bundle.bin".into(),
                total_bytes: 1024 * 1024,
                saved_bytes: 512 * 1024,
                ready_to_save: ready,
                created_at_epoch_secs: 1_766_000_000,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(ptx))),
            });
            let button = if ready { "Save previous" } else { "Continue previous" };
            let (partial_labels, _) = click_label_in_ui(&ctx, size, button, |ui_ctx| app.render_croc_partial_prompt(ui_ctx));
            assert!(has(&partial_labels, "Continue previous transfer?") && has(&partial_labels, "Start new") && has(&partial_labels, "Cancel"));
            assert_eq!(prx.try_recv().ok(), Some(backend::CrocPartialDecision::ContinuePrevious));
        }

        // Seed real Croc history entry + pending review strictly inside TestSettingsEnv (32-hex IDs).
        let history_dir = DataBeamApp::croc_history_path().unwrap();
        std::fs::create_dir_all(&history_dir).unwrap();
        let entry_id = "0123456789abcdef0123456789abcdef".to_string();
        let review_id = "fedcba9876543210fedcba9876543210".to_string();
        std::fs::write(
            history_dir.join(format!("{entry_id}.offer.review")),
            serde_json::json!({
                "id": review_id,
                "replaced": ["edit.bin"],
                "added": ["added.bin"],
                "removed": ["old.bin"],
            })
            .to_string(),
        )
        .unwrap();
        app.transfer_state = TransferState::Running;
        app.history_review_entry = Some(entry_id.clone());
        let (review_labels, _) = click_label_in_ui(&ctx, size, "Apply changes and resume", |ui_ctx| app.show_croc_history(ui_ctx));
        for expected in ["Review updated Croc files", "Replace", "edit.bin", "Add", "added.bin", "Remove", "old.bin", "Keep partial files", "Apply changes and resume"] {
            assert!(has(&review_labels, expected), "Review modal missing {expected:?}: {review_labels:?}");
        }
        assert!(app.history_review_entry.is_none());
        app.transfer_state = TransferState::Idle;

        // Resume Croc receive modal with -esm warning wording.
        app.history_resume = Some(
            serde_json::from_str::<croc_history::ReceiveEntry>(
                &serde_json::json!({
                    "id": entry_id,
                    "destination": env.path().join("downloads"),
                    "original_code": "orig-code-123",
                    "code": "orig-code-123",
                    "done": 512,
                    "total": 1024,
                    "complete": false,
                    "ready_to_save": false,
                    "updated": 1_766_000_000
                })
                .to_string(),
            )
            .unwrap(),
        );
        app.cached_resume_can_change_code = Some((entry_id, true));
        app.history_code = "wrong-mode-code-esm".to_string();
        let (resume_labels, _) = click_label_in_ui(&ctx, size, "Cancel", |ui_ctx| app.show_croc_history(ui_ctx));
        for expected in ["Resume Croc receive", "That is an EasySendMe code (-esm)", "Verify 2 code words", "Resume", "Cancel"] {
            assert!(has(&resume_labels, expected), "Resume modal missing {expected:?}: {resume_labels:?}");
        }
        assert!(app.history_resume.is_none());

        // Incomplete Downloads Detected modal (deletes only temp dir inside TestSettingsEnv).
        let fake_partial = env.path().join(".sendme-recv-gauntlet");
        std::fs::create_dir_all(&fake_partial).unwrap();
        std::fs::write(fake_partial.join("part.bin"), vec![1u8; 4096]).unwrap();
        app.cleanup_targets = vec![fake_partial.clone()];
        app.cleanup_bytes = 4096;
        app.cleanup_prompt_open = true;
        let (cleanup_labels, _) = click_label_in_ui(&ctx, size, "Delete Files", |ui_ctx| app.render_cleanup_popup(ui_ctx));
        for expected in ["Incomplete Downloads Detected", "1 folder(s)", "Continue transfer", "Delete Files"] {
            assert!(has(&cleanup_labels, expected), "Cleanup modal missing {expected:?}: {cleanup_labels:?}");
        }
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Deleted incomplete downloads"));

        // History confirm modal & Received text popup.
        let mut confirm_choice = None;
        let (confirm_labels, _) = click_label_in_ui(&ctx, size, "Clear", |ui_ctx| {
            let res = DataBeamApp::show_history_confirm_modal(
                ui_ctx,
                "Clear completed history?",
                "Saved files remain on disk.",
                "Clear",
                false,
            );
            if res.is_some() {
                confirm_choice = res;
            }
        });
        assert!(has(&confirm_labels, "Clear completed history?") && has(&confirm_labels, "Saved files remain on disk."));
        assert_eq!(confirm_choice, Some(true));

        fn render_settled<F: FnMut(&egui::Context)>(
            c: &egui::Context,
            screen: egui::Rect,
            mut ui_fn: F,
        ) -> Vec<(String, egui::Rect)> {
            let mut out = Vec::new();
            for _ in 0..2 {
                let pass = c.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    &mut ui_fn,
                );
                out = extract_test_labels(&pass);
            }
            out
        }
        app.croc_text_popup_open = true;
        app.croc_received_text = None;
        let empty_text_labels = render_settled(&ctx, screen, |ui_ctx| app.render_croc_text_popup(ui_ctx));
        assert!(has(&empty_text_labels, "Received text") && has(&empty_text_labels, "No text received yet"));
        app.croc_received_text = Some("Hello gauntlet text".into());
        let text_labels = render_settled(&ctx, screen, |ui_ctx| app.render_croc_text_popup(ui_ctx));
        assert!(has(&text_labels, "Hello gauntlet text"));

        // 4. Validation & guard toasts (exact strings).
        app.toast_msg = None;
        app.selected_tool = SelectedTool::Croc;
        app.croc_browser_send = false;
        app.croc_text_mode = false;
        app.send_items.clear();
        app.start_send(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Add files first"));

        app.croc_text_mode = true;
        app.croc_text_value.clear();
        app.croc_use_custom_code = false;
        app.start_send(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Enter text to send in text mode"));

        app.croc_use_custom_code = true;
        app.croc_custom_code.clear();
        app.start_send(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Custom code phrase is not entered"));

        app.croc_custom_code = "bad-code-esm".into();
        app.start_send(false);
        assert_eq!(
            app.toast_msg.as_ref().map(|t| t.0.as_str()),
            Some("Choose a Croc code that ends with something other than esm.")
        );

        app.selected_tool = SelectedTool::EazySendme;
        app.eazysendme_random_code = false;
        app.eazysendme_custom_code = "a b".into();
        app.send_items = vec![SendItem { path: env.path().join("dummy.txt"), size: Some(1), is_dir: false }];
        app.start_send(false);
        assert_eq!(
            app.toast_msg.as_ref().map(|t| t.0.as_str()),
            Some("Enter an EasySendMe code with at least 7 characters and no spaces or URLs.")
        );

        app.selected_tool = SelectedTool::Croc;
        app.receive_code.clear();
        app.start_receive(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Code phrase is not entered"));

        app.selected_tool = SelectedTool::EazySendme;
        app.receive_code = "bad".into();
        app.start_receive(false);
        assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Enter the sender’s EasySendMe code."));

        app.app_updater.installing = true;
        app.start_send(false);
        assert_eq!(
            app.toast_msg.as_ref().map(|t| t.0.as_str()),
            Some("DataBeam is updating. Transfers will be available after restart.")
        );
        app.app_updater.installing = false;
    }
}
