#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod backend;
mod croc_history;
mod croc_relays;
mod secure_storage;
mod blob_cleanup;
mod app_update;
#[cfg(windows)]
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
mod app_history_ui;
mod app_parsers;
mod app_settings_ui;
mod app_state;
mod app_transfer;
mod app_views;
mod pairing;
mod pairing_ui;
mod local_wifi;
mod mcp;
#[cfg(test)]
#[path = "app_tests.rs"]
mod parse_tests;

use eframe::egui;
use egui::{Color32, RichText, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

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
const WINDOW_MAX_W: f32 = 3840.0;
const WINDOW_MAX_H: f32 = 2160.0;

fn sanitize_window_inner_size(size: [f32; 2]) -> Option<[f32; 2]> {
    if size[0].is_finite()
        && size[1].is_finite()
        && size[0] >= WINDOW_MIN_W
        && size[1] >= WINDOW_MIN_H
        && size[0] <= WINDOW_MAX_W
        && size[1] <= WINDOW_MAX_H
    {
        Some([size[0].round(), size[1].round()])
    } else {
        None
    }
}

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

impl SelectedTool {
    const ALL: [Self; 3] = [Self::EazySendme, Self::Croc, Self::Sendme];

    const fn label(self) -> &'static str {
        match self {
            Self::EazySendme => "EasySendMe",
            Self::Croc => "Croc",
            Self::Sendme => "Sendme",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TransferState {
    Idle,
    Running,
    Completed,
    Failed(String),
}

#[derive(Default, Clone)]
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
                size: Some(0),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum UiMode {
    Basic,
    Advanced,
}

fn default_ui_mode_legacy() -> UiMode {
    UiMode::Advanced
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UserSettings {
    #[serde(default = "default_ui_mode_legacy")]
    ui_mode: UiMode,
    #[serde(default = "default_true")]
    onboarding_done: bool,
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
    #[serde(default)]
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
    custom_iroh_relay_url: String,
    #[serde(default)]
    custom_iroh_relay_enabled: Option<bool>,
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
    #[serde(default = "default_engine_value")]
    default_engine: SelectedTool,
    /// Last healthy non-iconic window inner size (logical points), saved by
    /// DataBeam instead of eframe so tray/iconic exits never corrupt startup geometry.
    #[serde(default)]
    window_inner_size: Option<[f32; 2]>,
    /// Opt-in flag to start the local authenticated MCP IPC bridge (default false = zero overhead).
    #[serde(default)]
    mcp_enabled: bool,
    /// Canonical folders MCP clients are allowed to send/share files from (empty = fail closed).
    #[serde(default)]
    mcp_allowed_paths: Vec<String>,
}

const CURRENT_STORAGE_COMPAT_EPOCH: u32 = 2;


fn default_true() -> bool {
    true
}

fn default_engine_value() -> SelectedTool {
    SelectedTool::EazySendme
}

fn default_transfer_cleanup_days() -> u32 {
    7
}

const HISTORY_CAP_PER_DIRECTION: usize = 20;

fn default_sendme_one_shot() -> bool {
    true
}

#[derive(Clone)]
struct PendingSendmeReview {
    tool: SelectedTool,
    old_ticket: String,
    new_ticket: String,
    code: Option<String>,
    blob_dir: PathBuf,
    local_only: bool,
    diff: backend::NativeCollectionDiff,
    attempt: EasyReceiveAttempt,
    storage_warning: Option<String>,
    can_delete_old_to_fit: bool,
}

struct SendmeDiffPreviewJob {
    tool: SelectedTool,
    old_ticket: String,
    new_ticket: String,
    code: Option<String>,
    blob_dir: PathBuf,
    local_only: bool,
    attempt: EasyReceiveAttempt,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rx: mpsc::Receiver<Result<Option<backend::NativeCollectionDiff>, String>>,
}

struct SendmeReplaceDeleteJob {
    review: PendingSendmeReview,
    history_dir: PathBuf,
    stale_entries: Vec<croc_history::ReceiveEntry>,
    cancelled: bool,
    rx: mpsc::Receiver<Result<(), String>>,
}

#[derive(Clone)]
struct CrocSasPromptState {
    words: [String; 2],
    session: String,
    responder: std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<bool>>>>,
    is_probe: bool,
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

struct PendingCrocResume {
    directory: PathBuf,
    entry_id: String,
    entry_ready_to_save: bool,
    code: String,
    binary: String,
    verify_sas: bool,
    apply_peer_vpn: bool,
    allow_peer_vpn_wait: bool,
    resume_relay: Option<String>,
    resume_relay_password: Option<String>,
    no_local: bool,
    local_only: bool,
    pake_mode: Option<String>,
    alternate_relay_wait: std::time::Duration,
    wait_duration: std::time::Duration,
}

pub(crate) enum PendingOfflineLanAction {
    StartSend,
    StartReceive {
        peer_vpn: bool,
        expected_hash: Option<String>,
    },
    ResendDraft(SendDraft),
    ResumeCrocHistory(Box<PendingCrocResume>),
}

enum PendingAfterAgedCleanup {
    StartEasySendMe {
        ticket: String,
        attempt: EasyReceiveAttempt,
    },
    StartReceive {
        is_auto: bool,
        expected_hash: Option<String>,
        online_verified: bool,
        peer_vpn_override: bool,
        receive_code: String,
        selected_tool: SelectedTool,
        local_only: bool,
        direct_lan_ip: Option<String>,
        accepted_paired_offer: Option<Box<crate::pairing_ui::ActivePairedOffer>>,
    },
    ResumeCrocHistory(Box<PendingCrocResume>),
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
    sendme_diff_job: Option<SendmeDiffPreviewJob>,
    sendme_replace_delete_job: Option<SendmeReplaceDeleteJob>,
    pending_sendme_review: Option<PendingSendmeReview>,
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
    custom_iroh_relay_url: String,
    custom_iroh_relay_enabled: bool,
    custom_iroh_relay_draft: String,
    custom_iroh_relay_error: Option<String>,
    custom_iroh_relay_editor_open: bool,
    croc_relay_editor_open: bool,
    croc_relay_edit_id: Option<String>,
    croc_relay_draft_endpoint: String,
    croc_relay_draft_password: String,
    croc_relay_draft_show_password: bool,
    croc_relay_editor_error: Option<String>,
    croc_relay_help_open: bool,
    croc_custom_relay_check_rx: Option<(String, mpsc::Receiver<Result<Option<u64>, String>>)>,
    croc_relay_verify_job: Option<RelayPasswordVerifyJob>,
    croc_custom_relay_health: HashMap<String, Result<Option<u64>, String>>,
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
    croc_qr_auto_hidden: bool,
    croc_text_popup_open: bool,
    croc_text_copied_until: Option<f64>,
    croc_relay_check_rx: Option<mpsc::Receiver<Vec<PublicRelayStatus>>>,
    croc_relay_results: Vec<PublicRelayStatus>,
    croc_relay_check_error: Option<String>,
    sendme_relay_check_rx: Option<mpsc::Receiver<Result<(Vec<String>, Option<u64>), String>>>,
    sendme_relay_result: Option<Result<(Vec<String>, Option<u64>), String>>,
    custom_iroh_relay_check_rx: Option<mpsc::Receiver<Result<(String, Option<u64>), String>>>,
    custom_iroh_relay_verify_job: Option<(String, mpsc::Receiver<Result<(String, Option<u64>), String>>)>,
    custom_iroh_relay_result: Option<Result<(String, Option<u64>), String>>,
    /// Tray debug log to temp file (default off; see tray::set_debug_enabled).
    tray_debug_log: bool,

    // EazySendme
    default_engine: SelectedTool,
    ui_mode: UiMode,
    onboarding_done: bool,
    basic_custom_code_expanded: bool,
    basic_broadcast_mode: bool,
    basic_restored_tool: Option<SelectedTool>,
    active_send_one_shot: Option<bool>,
    slow_relay_since: Option<Instant>,
    slow_relay_croc_hint: bool,
    basic_slow_route_confirm: bool,
    eazysendme_custom_code: String,
    eazysendme_random_code: bool,
    eazysendme_force_random_once: bool,
    eazysendme_active_custom_code: Option<String>,
    transfer_cleanup_days: u32,
    transfer_history_cap: bool,
    last_transfer_cleanup: Option<std::time::Instant>,
    eazysendme_recent_codes: Vec<String>,
    eazysendme_ticket: Option<String>,
    esm_fallback_wait_secs: Option<u64>,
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
    aged_cleanup: Option<(mpsc::Receiver<bool>, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    pending_after_aged_cleanup: Option<PendingAfterAgedCleanup>,
    pending_offline_lan: Option<PendingOfflineLanAction>,
    offline_lan_once: bool,
    offline_lan_receive_ip: Option<String>,
    active_transfer_local_only: bool,
    active_transfer_direct_kind: Option<&'static str>,
    cleanup_targets: Vec<PathBuf>,
    cleanup_bytes: u64,
    cleanup_protected_bytes: u64,
    cleanup_manual_pending: bool,
    cleanup_prompt_is_manual: bool,
    cleanup_deleting: bool,
    cleanup_prompt_open: bool,
    cleanup_result_message: Option<String>,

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
    #[cfg(target_os = "windows")]
    startup_send_paths: Vec<PathBuf>,
    /// Win32 HWND captured at startup, independent of the tray toggle, so a
    /// later toggle-time init still restores via direct Win32 wake.
    startup_hwnd: Option<isize>,
    /// Last-known-good inner size, recorded on healthy visible frames.
    last_good_inner: [f32; 2],
    /// Window inner size last loaded from or written to `settings.json`.
    saved_window_inner: Option<[f32; 2]>,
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
    pairing: pairing_ui::PairingUiState,
    mcp_enabled: bool,
    mcp_allowed_paths: Vec<String>,
    mcp_bridge: Option<mcp::McpBridgeServer>,
    mcp_peer_hints: mcp::PeerHintStore,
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
    "Device is offline, please check your internet connection.";
const OFFLINE_TRANSFER_TOAST_BASIC: &str =
    "Device is offline, please check your internet connection.";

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
        self.cancel_custom_croc_relay_verification();
        self.pairing.shutdown();
        let window_size_changed = sanitize_window_inner_size(self.last_good_inner)
            .is_some_and(|size| match self.saved_window_inner {
                Some(saved) => {
                    (saved[0] - size[0]).abs() >= 1.0 || (saved[1] - size[1]).abs() >= 1.0
                }
                None => {
                    (size[0] - WINDOW_DEFAULT_W).abs() >= 1.0
                        || (size[1] - WINDOW_DEFAULT_H).abs() >= 1.0
                }
            });
        if self.settings_dirty_at.is_some() || window_size_changed {
            self.persist_user_settings();
        }
        if let Some(handle) = &self.transfer_handle {
            handle.cancel_on_exit();
        }
        if let Some(handle) = &self.eazysendme_croc_handle {
            handle.cancel_on_exit();
        }
    }
}

/// Selects the initial transfer engine, honoring the user's preferred default when available.
fn resolve_startup_tool(statuses: &[ToolStatus], preferred: SelectedTool) -> SelectedTool {
    let available = |tool| statuses.iter().any(|s| s.tool == tool && s.available);
    match (preferred, available(Tool::Sendme), available(Tool::Croc)) {
        (SelectedTool::Croc, _, true) => SelectedTool::Croc,
        (SelectedTool::Croc, true, false) => SelectedTool::Sendme,
        (SelectedTool::Croc, false, false) => SelectedTool::Croc,
        (SelectedTool::Sendme, true, _) => SelectedTool::Sendme,
        (SelectedTool::Sendme, false, true) => SelectedTool::Croc,
        (SelectedTool::Sendme, false, false) => SelectedTool::Sendme,
        (SelectedTool::EazySendme, true, true) => SelectedTool::EazySendme,
        (SelectedTool::EazySendme, true, false) => SelectedTool::Sendme,
        (SelectedTool::EazySendme, false, true) => SelectedTool::Croc,
        (SelectedTool::EazySendme, false, false) => SelectedTool::EazySendme,
    }
}

/// Selects the initial transfer engine, preferring EasySendMe when both engines exist.
#[cfg(test)]
fn default_startup_tool(statuses: &[ToolStatus]) -> SelectedTool {
    resolve_startup_tool(statuses, SelectedTool::EazySendme)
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
            sendme_diff_job: None,
            sendme_replace_delete_job: None,
            pending_sendme_review: None,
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
            croc_copy_to_clipboard: false,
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
            custom_iroh_relay_url: String::new(),
            custom_iroh_relay_enabled: false,
            custom_iroh_relay_draft: String::new(),
            custom_iroh_relay_error: None,
            custom_iroh_relay_editor_open: false,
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
            croc_qr_auto_hidden: false,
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
            default_engine: SelectedTool::EazySendme,
            ui_mode: UiMode::Advanced,
            onboarding_done: true,
            basic_custom_code_expanded: false,
            basic_broadcast_mode: false,
            basic_restored_tool: None,
            active_send_one_shot: None,
            slow_relay_since: None,
            slow_relay_croc_hint: false,
            basic_slow_route_confirm: false,
            eazysendme_custom_code: String::new(),
            eazysendme_random_code: true,
            eazysendme_force_random_once: false,
            eazysendme_active_custom_code: None,
            transfer_cleanup_days: default_transfer_cleanup_days(),
            transfer_history_cap: true,
            last_transfer_cleanup: None,
            eazysendme_recent_codes: Vec::new(),
            eazysendme_ticket: None,
            esm_fallback_wait_secs: None,
            eazysendme_croc_handle: None,
            eazysendme_croc_rx: None,
            croc_receive_recent_codes: Vec::new(),
            eazysendme_receive_recent_codes: Vec::new(),
            croc_relay_check_rx: None,
            croc_relay_results: Vec::new(),
            croc_relay_check_error: None,
            sendme_relay_check_rx: None,
            sendme_relay_result: None,
            custom_iroh_relay_check_rx: None,
            custom_iroh_relay_verify_job: None,
            custom_iroh_relay_result: None,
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
            aged_cleanup: None,
            pending_after_aged_cleanup: None,
            pending_offline_lan: None,
            offline_lan_once: false,
            offline_lan_receive_ip: None,
            active_transfer_local_only: false,
            active_transfer_direct_kind: None,
            cleanup_targets: Vec::new(),
            cleanup_bytes: 0,
            cleanup_protected_bytes: 0,
            cleanup_manual_pending: false,
            cleanup_prompt_is_manual: false,
            cleanup_deleting: false,
            cleanup_prompt_open: false,
            cleanup_result_message: None,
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
            #[cfg(target_os = "windows")]
            startup_send_paths: Vec::new(),
            startup_hwnd: None,
            last_good_inner: [WINDOW_DEFAULT_W, WINDOW_DEFAULT_H],
            saved_window_inner: None,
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
            pairing: pairing_ui::PairingUiState::default(),
            mcp_enabled: false,
            mcp_allowed_paths: Vec::new(),
            mcp_bridge: None,
            mcp_peer_hints: mcp::PeerHintStore::default(),
        }
    }
}

pub(crate) use app_parsers::*;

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
                self.last_good_inner,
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
        self.record_last_good_inner(ctx);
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
        if self.onboarding_done && !self.initialized_once {
            if self.reopened_send.is_none() {
                self.view = if self.is_basic_mode() {
                    AppView::Send
                } else {
                    AppView::Home
                };
            }
            self.initialized_once = true;

            self.clear_aged_transfers(ctx);
            self.start_blob_cleanup_scan(ctx, true);
        }
        #[cfg(target_os = "windows")]
        self.poll_shell_send_paths(ctx);
        if self.mcp_bridge.is_some() {
            self.poll_mcp_bridge(ctx);
        }
        self.poll_relay_checks();
        if self.sendme_diff_job.is_some() || self.sendme_replace_delete_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        let finished_aged_cleanup = if let Some((rx, _)) = &self.aged_cleanup {
            match rx.try_recv() {
                Ok(completed) => {
                    self.aged_cleanup = None;
                    if !completed {
                        self.last_transfer_cleanup = None;
                    }
                    self.invalidate_history_cache();
                    true
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.aged_cleanup = None;
                    self.invalidate_history_cache();
                    true
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => false,
            }
        } else {
            false
        };
        if finished_aged_cleanup {
            if let Some(pending) = self.pending_after_aged_cleanup.take() {
                self.run_pending_after_aged_cleanup(pending);
            }
        }

        if let Some(rx) = &self.cleanup_scan_rx {
            match rx.try_recv() {
                Ok(scan) => {
                    self.cleanup_scan_rx = None;
                    self.apply_blob_cleanup_scan(scan);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.cleanup_scan_rx = None;
                    self.cleanup_deleting = false;
                    self.cleanup_manual_pending = false;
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
            if self.effective_croc_copy_to_clipboard() {
                self.copy_with_toast(ctx, code, "Code copied");
            }
        }
        if self.transfer_state == TransferState::Running {
            self.update_native_receive_entry(None);
        }
        self.clear_aged_transfers(ctx);
        if was_running && self.transfer_state != TransferState::Running {
            if self.mcp_bridge.is_some() {
                self.refresh_mcp_snapshot(true);
            }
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
        self.update_slow_relay_advisor(Instant::now());
        self.poll_pairing(ctx);

        let mut window_minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if let TransferState::Failed(_) = self.transfer_state {
            if self.selected_tool == SelectedTool::EazySendme
                && self.eazysendme_auto_retry
                && !self.cleanup_deleting
                && !self.cleanup_manual_pending
                && !self.cleanup_prompt_open
            {
                if let Some(retry_time) = self.eazy_next_retry_time {
                    if self.animation_time >= retry_time {
                        self.eazy_next_retry_time = None;
                        if self.active_transfer_is_send() {
                            self.view = AppView::Send;
                            self.retry_send(true);
                        } else {
                            self.view = AppView::Receive;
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
                || self.pairing.has_pending_prompt()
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
        let p = Palette::for_ctx(ctx);
        if !self.onboarding_done {
            self.show_onboarding_chooser(ctx);
            return;
        }
        self.show_croc_history(ctx);
        self.show_engine_info_modal(ctx);
        self.show_top_bar(ctx);

        let show_footer = !self.is_basic_mode()
            || self.app_updater.available.is_some()
            || self.app_updater.busy()
            || self.app_updater.installing;
        if show_footer {
        egui::TopBottomPanel::bottom("app_update_footer")
            .frame(egui::Frame::NONE.fill(p.bg_panel).inner_margin(egui::Margin::symmetric(12, 5)))
            .show(ctx, |ui| {
                horizontal_center_row(ui, 27.0, |ui| {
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
                        let update_tone = if available { SemanticTone::Warning } else { SemanticTone::Secondary };
                        let update_button = ui.add_enabled_ui(
                            !transfer_active && !self.app_updater.busy() && !self.app_updater.installing,
                            |ui| tone_button(ui, label, None, update_tone, ButtonSize::Small),
                        ).inner;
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
        }

        // ── Status Bar ──────────────────────────────────────
        let is_basic_running_away = self.is_basic_mode()
            && matches!(self.view, AppView::History | AppView::Settings);
        if self.transfer_state == TransferState::Running && (!self.is_basic_mode() || is_basic_running_away) {
            egui::TopBottomPanel::bottom("status_bar")
                .frame(
                    egui::Frame::NONE
                        .fill(p.bg_panel)
                        .inner_margin(egui::Margin::symmetric(12, 5)),
                )
                .show(ctx, |ui| {
                    let accent = self.engine_color();
                    horizontal_center_row(ui, 24.0, |ui| {
                        widgets::busy_arc(ui, self.animation_time, accent);

                        if let Some(start) = self.transfer_start_time {
                            let e = self.animation_time - start;
                            ui.label(
                                RichText::new(format_mm_ss(e))
                                    .color(p.text_muted)
                                    .monospace()
                                    .size(11.0),
                            );
                        }

                        if is_basic_running_away {
                            let label = if self.active_transfer_is_send() { "Sending…" } else { "Receiving…" };
                            ui.label(RichText::new(label).color(p.text_secondary).size(11.0));
                            let pct = self.effective_progress();
                            if self.transfer_phase == TransferPhase::Transferring && pct > 0.01 {
                                ui.label(
                                    RichText::new(format!("{:.0}%", pct * 100.0))
                                        .color(p.engine_text_color(accent))
                                        .monospace()
                                        .size(11.0),
                                );
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if accent_button_sized(ui, "Cancel", p.bg_button_muted, Vec2::new(72.0, 22.0))
                                    .clicked()
                                {
                                    self.cancel_transfer();
                                }
                            });
                            return;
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
                            if accent_button_sized(ui, "Stop", ERROR, Vec2::new(62.0, 22.0))
                                .clicked()
                            {
                                self.cancel_transfer();
                            }
                        });
                    });
                });
        }

        // ── Central Panel ───────────────────────────────────
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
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


// ── Entry Point ────────────────────────────────────────────────────

#[cfg(all(
    feature = "release-single-instance",
    any(target_os = "windows", target_os = "linux")
))]
fn enforce_single_instance_release(
    #[cfg(target_os = "windows")] cli_send_paths: &[PathBuf],
) -> Option<single_instance::SingleInstance> {
    let instance_name = "com.vinaywinai.databeam.release";
    match single_instance::SingleInstance::new(instance_name) {
        Ok(instance) => {
            if !instance.is_single() {
                #[cfg(target_os = "windows")]
                if !cli_send_paths.is_empty() {
                    if let Err(err) = activation::enqueue_send_paths(cli_send_paths) {
                        eprintln!("Failed to queue --send paths: {err}");
                    }
                }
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
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        let code = mcp::run_stdio_server();
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }
    let cli_enable_mcp = std::env::args().any(|a| a == "--enable-mcp");
    #[cfg(target_os = "windows")]
    let cli_send_paths = activation::parse_send_args(std::env::args_os().skip(1));
    #[cfg(all(
        feature = "release-single-instance",
        any(target_os = "windows", target_os = "linux")
    ))]
    let _single_instance_guard = enforce_single_instance_release(
        #[cfg(target_os = "windows")]
        &cli_send_paths,
    );

    let initial_inner_size = DataBeamApp::startup_window_inner_size()
        .unwrap_or([WINDOW_DEFAULT_W, WINDOW_DEFAULT_H]);
    // Use a dedicated eframe state file beside settings.json so eframe 0.31
    // (which still reads "window" even when persist_window is false) never
    // overrides window_inner_size with a stale legacy app.ron entry, and
    // DATABEAM_SETTINGS_FILE isolates eframe UI state too.
    let persistence_path = DataBeamApp::settings_file_path().map(|path| {
        match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join("eframe-state.ron"),
            _ => PathBuf::from("eframe-state.ron"),
        }
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(initial_inner_size)
            .with_min_inner_size([WINDOW_MIN_W, WINDOW_MIN_H])
            .with_title("DataBeam — Encrypted & Fast Transfer")
            .with_icon(databeam_icon())
            .with_drag_and_drop(true),
        centered: true,
        // Persist window size inside settings.json from healthy frames only;
        // eframe's shutdown snapshot records iconic 0x0 / off-screen rects on tray Exit.
        persist_window: false,
        persistence_path,
        ..Default::default()
    };

    #[cfg(target_os = "linux")]
    let options = linux_desktop::configure(options);

    eframe::run_native(
        "DataBeam",
        options,
        Box::new(move |cc| {
            let mut app = DataBeamApp::new(cc);
            if app.mcp_enabled || cli_enable_mcp {
                app.start_mcp_bridge(cc.egui_ctx.clone());
            }
            app_update::kick_online_refresh();
            #[cfg(target_os = "windows")]
            {
                app.startup_send_paths = cli_send_paths;
            }
            Ok(Box::new(app))
        }),
    )
}

