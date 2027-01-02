use crate::*;
use eframe::egui;
use egui::{Color32, Vec2};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;
use sendme_native::core::receive::TICKET_VERIFICATION_TIMEOUT;

impl DataBeamApp {
    pub(crate) fn effective_progress(&self) -> f32 {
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

    pub(crate) fn push_speed_sample(&mut self, speed_bps: f64) {
        if !speed_bps.is_finite() || speed_bps < 0.0 || (self.selected_tool == SelectedTool::Croc && self.croc_has_live_rate) {
            return;
        }
        // Native engine rates already use a one-second rolling window.
        self.transfer_speed_bps = Some(speed_bps);
        self.transfer_rate_updated_at = Some(Instant::now());
    }

    pub(crate) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::configure_fonts(&cc.egui_ctx);

        let mut app = Self::default();
        let compat_cleared = app.apply_storage_compat_break_if_needed();
        app.load_user_settings();
        if app.is_basic_mode() && app.view == AppView::Home {
            app.view = AppView::Send;
        }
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

        // Respect the user's Advanced default engine (Basic always starts with EasySendMe).
        let preferred = if app.is_basic_mode() {
            SelectedTool::EazySendme
        } else {
            app.default_engine
        };
        app.selected_tool = resolve_startup_tool(&app.tool_statuses, preferred);
        app.start_vpn_check(&cc.egui_ctx);
        app.load_interrupted_send();
        #[cfg(not(test))]
        app.init_pairing(&cc.egui_ctx);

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

    pub(crate) fn settings_file_path() -> Option<PathBuf> {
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

    pub(crate) fn send_draft_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.with_file_name("unfinished-send.json"))
    }

    pub(crate) fn compat_epoch_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.with_file_name("compat-epoch"))
    }

    pub(crate) fn apply_storage_compat_break_if_needed(&mut self) -> bool {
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

    pub(crate) fn load_interrupted_send(&mut self) {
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

    pub(crate) fn send_payload_title(paths: &[PathBuf], text: Option<&str>) -> String {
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

    pub(crate) fn current_send_engine(&self) -> croc_history::TransferEngine {
        match self.selected_tool {
            SelectedTool::Croc => croc_history::TransferEngine::Croc,
            SelectedTool::Sendme => croc_history::TransferEngine::Sendme,
            SelectedTool::EazySendme => croc_history::TransferEngine::EasySendMe,
        }
    }

    pub(crate) fn begin_send_history(
        &mut self,
        text: Option<String>,
        custom_code: Option<String>,
        total: u64,
        is_auto: bool,
    ) {
        if is_auto && self.active_send_entry.is_some() {
            return;
        }
        let paths: Vec<PathBuf> = if text.is_some() {
            Vec::new()
        } else {
            self.send_items
                .iter()
                .map(|item| std::path::absolute(&item.path).unwrap_or_else(|_| item.path.clone()))
                .collect()
        };
        let title = Self::send_payload_title(&paths, text.as_deref());
        let mut entry = croc_history::SendEntry {
            id: format!("{:032x}", rand::random::<u128>()),
            mode: self.current_send_engine(),
            title,
            paths,
            text,
            code: custom_code,
            ticket: None,
            broadcast: self.selected_tool == SelectedTool::Sendme && !self.effective_send_one_shot(),
            browser: self.selected_tool == SelectedTool::Croc && self.croc_browser_send,
            total,
            complete: false,
            updated: 0,
            updated_subsec_nanos: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            direct_link_kind: self.active_transfer_direct_kind.map(str::to_owned),
            sas_resume_token: (!self.is_basic_mode()
                && self.selected_tool == SelectedTool::Croc
                && !self.croc_browser_send)
                .then(|| self.active_send_sas_resume_token.clone())
                .flatten(),
            error: String::new(),
        };
        if let Some(dir) = Self::send_history_path() {
            let _ = croc_history::save_send(&dir, &mut entry);
            if self.effective_transfer_history_cap() {
                croc_history::cap_sends(&dir, HISTORY_CAP_PER_DIRECTION, Some(entry.id.as_str()));
            }
        }
        self.active_send_entry = Some(entry);
    }

    pub(crate) fn active_transfer_is_send(&self) -> bool {
        self.transfer_is_send
            .unwrap_or(self.view == AppView::Send)
    }

    pub(crate) fn update_send_history(&mut self, complete: bool, error: Option<String>) {
        self.update_send_history_inner(complete, error, true);
    }

    pub(crate) fn update_send_history_inner(
        &mut self,
        complete: bool,
        error: Option<String>,
        record_peer_hint: bool,
    ) {
        if !self.active_transfer_is_send() {
            return;
        }
        let history_cap = self.effective_transfer_history_cap();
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
        if self.active_transfer_direct_kind.is_some() {
            entry.direct_link_kind = self.active_transfer_direct_kind.map(str::to_owned);
        }
        if let Some(start) = self.transfer_payload_start_time {
            entry.elapsed_ms = Some(((self.animation_time - start).max(0.0) * 1000.0) as u64);
        }
        let was_complete = entry.complete;
        let has_error = error.is_some();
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
        let hint_outcome = (record_peer_hint && ((complete && !was_complete) || (has_error && !was_complete))).then(|| {
            let bytes = if complete {
                (entry.total > 0).then_some(entry.total)
            } else {
                self.transfer_done_bytes.filter(|&b| b > 0)
            };
            let avg_bps = match (bytes, entry.elapsed_ms) {
                (Some(b), Some(ms)) if ms > 0 => Some(((b as f64) / (ms as f64 / 1000.0)).round() as u64),
                _ => None,
            };
            (entry.route, avg_bps)
        });
        if let Some(dir) = Self::send_history_path() {
            let _ = croc_history::save_send(&dir, entry);
            if history_cap {
                let keep_id = entry.id.clone();
                croc_history::cap_sends(&dir, HISTORY_CAP_PER_DIRECTION, Some(keep_id.as_str()));
            }
            self.invalidate_history_cache();
        }
        if let Some((route, avg_bps)) = hint_outcome {
            let tool = self.selected_tool;
            let slow = self.slow_relay_croc_hint;
            let peer_ids: Vec<String> = self
                .pairing
                .last_paired_offers
                .iter()
                .map(|o| o.peer_id.clone())
                .collect();
            self.record_mcp_peer_outcomes_batch(&peer_ids, tool, route, avg_bps, slow);
        }
    }

    pub(crate) fn respond_croc_sas_prompt(&mut self, approved: bool) {
        if let Some(prompt) = self.croc_sas_prompt.take() {
            if let Some(tx) = prompt.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(approved);
            }
        }
    }

    pub(crate) fn respond_croc_partial_prompt(&mut self, decision: backend::CrocPartialDecision) {
        if let Some(prompt) = self.croc_partial_prompt.take() {
            if let Some(tx) = prompt.responder.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = tx.send(decision);
            }
        }
    }

    pub(crate) fn record_send_draft(&mut self, text: Option<String>, custom_code: Option<String>) {
        let draft = SendDraft {
            tool: self.selected_tool,
            paths: if text.is_some() {
                Vec::new()
            } else {
                self.send_items.iter().map(|item|
                    std::path::absolute(&item.path).unwrap_or_else(|_| item.path.clone())
                ).collect()
            },
            text,
            custom_code,
            browser: self.selected_tool == SelectedTool::Croc && self.croc_browser_send,
            broadcast: self.selected_tool == SelectedTool::Sendme && !self.effective_send_one_shot(),
            sas_resume_token: (!self.is_basic_mode()
                && self.selected_tool == SelectedTool::Croc
                && !self.croc_browser_send)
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

    pub(crate) fn set_send_sas_resume_token(&mut self, token: Option<&str>) {
        let clean = token.and_then(backend::normalize_sas_resume_token);
        if clean.is_some() && (self.is_basic_mode() || !self.croc_verify_sas_send) {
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

    pub(crate) fn clear_send_sas_resume_token(&mut self) {
        self.set_send_sas_resume_token(None);
    }

    pub(crate) fn clear_send_draft(&mut self) {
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

    pub(crate) fn restore_send_draft(&mut self, draft: SendDraft) -> bool {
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
        let is_basic = self.is_basic_mode();
        if draft.tool == SelectedTool::Croc {
            if is_basic {
                self.basic_custom_code_expanded = !draft.browser && draft.custom_code.is_some();
                if let Some(code) = draft.custom_code.clone() {
                    if !draft.browser {
                        self.croc_custom_code = code;
                    }
                }
            } else {
                self.croc_use_custom_code = !draft.browser && draft.custom_code.is_some();
                if !draft.browser {
                    self.croc_custom_code = draft.custom_code.clone().unwrap_or_default();
                }
            }
        } else if draft.tool == SelectedTool::EazySendme {
            if is_basic {
                self.basic_custom_code_expanded = draft.custom_code.is_some();
                if let Some(code) = draft.custom_code.clone() {
                    self.eazysendme_custom_code = code;
                }
            } else {
                self.eazysendme_random_code = draft.custom_code.is_none();
                self.eazysendme_custom_code = draft.custom_code.clone().unwrap_or_default();
            }
        } else {
            if is_basic {
                self.basic_broadcast_mode = draft.broadcast;
            } else {
                self.sendme_one_shot = !draft.broadcast;
            }
        }
        for path in available {
            self.add_path(path);
        }
        self.active_send_sas_resume_token = if !is_basic
            && draft.tool == SelectedTool::Croc
            && !draft.browser
            && missing.is_empty()
            && self.croc_verify_sas_send
        {
            draft.sas_resume_token.as_deref().and_then(backend::normalize_sas_resume_token)
        } else {
            None
        };
        self.reopened_send = None;
        self.basic_restored_tool = if is_basic && !missing.is_empty() {
            Some(draft.tool)
        } else {
            None
        };
        if !missing.is_empty() {
            self.show_toast(format!("{} original item(s) unavailable. Add them again before sending.", missing.len()), WARNING);
        }
        missing.is_empty()
    }

    pub(crate) fn record_recent_custom_code(codes: &mut Vec<String>, code: &str) -> bool {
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

    pub(crate) fn record_last_good_inner(&mut self, ctx: &egui::Context) {
        // Track last-known-good window size for the restore-size guard and
        // safe persistence (never record iconic/hidden/below-minimum frames).
        let screen = ctx.screen_rect();
        if !self.window_in_tray
            && !self.tray_quit_requested
            && ctx.input(|i| i.viewport().minimized != Some(true))
        {
            if let Some(valid) = sanitize_window_inner_size([screen.width(), screen.height()]) {
                self.last_good_inner = valid;
            }
        }
    }

    pub(crate) fn startup_window_inner_size() -> Option<[f32; 2]> {
        let path = Self::settings_file_path()?;
        let parent = path.parent()?;
        let (settings, _) = secure_storage::read_encrypted_or_legacy_json::<UserSettings>(
            parent,
            &path,
            b"databeam:settings:v1",
        )
        .ok()?;
        settings.window_inner_size.and_then(sanitize_window_inner_size)
    }

    pub(crate) fn load_user_settings(&mut self) {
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
                if err.kind() == std::io::ErrorKind::NotFound {
                    self.ui_mode = UiMode::Basic;
                    self.onboarding_done = false;
                    self.eazysendme_random_code = true;
                    if self.view == AppView::Home {
                        self.view = AppView::Send;
                    }
                } else {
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

        // NOTE: selected_tool is intentionally NOT persisted — startup resolves `default_engine`.
        self.default_engine = settings.default_engine;
        self.mcp_enabled = settings.mcp_enabled;
        self.mcp_allowed_paths = settings.mcp_allowed_paths;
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
        self.custom_iroh_relay_url = settings.custom_iroh_relay_url.trim().to_owned();
        self.custom_iroh_relay_enabled = !self.custom_iroh_relay_url.is_empty()
            && settings.custom_iroh_relay_enabled.unwrap_or(true);
        self.custom_iroh_relay_draft = self.custom_iroh_relay_url.clone();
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
        self.ui_mode = settings.ui_mode;
        self.onboarding_done = settings.onboarding_done;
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
        self.saved_window_inner = settings.window_inner_size.and_then(sanitize_window_inner_size);
        if let Some(size) = self.saved_window_inner {
            self.last_good_inner = size;
        }
    }

    pub(crate) fn is_basic_mode(&self) -> bool {
        self.ui_mode == UiMode::Basic
    }

    pub(crate) fn effective_croc_route_preference(&self) -> CrocRoutePreference {
        if self.is_basic_mode() { CrocRoutePreference::PreferRelayKeepLan } else { self.croc_route_preference }
    }

    pub(crate) fn effective_always_unwrap(&self) -> bool {
        if self.is_basic_mode() { true } else { self.always_unwrap }
    }

    pub(crate) fn effective_skip_duplicate_files(&self) -> bool {
        if self.is_basic_mode() { false } else { self.skip_duplicate_files }
    }

    pub(crate) fn effective_croc_copy_to_clipboard(&self) -> bool {
        if self.is_basic_mode() { false } else { self.croc_copy_to_clipboard }
    }

    pub(crate) fn effective_connection_delay_mode(&self) -> ConnectionDelayMode {
        if self.is_basic_mode() { ConnectionDelayMode::Auto } else { self.connection_delay_mode }
    }

    pub(crate) fn effective_transfer_cleanup_days(&self) -> u32 {
        if self.is_basic_mode() { default_transfer_cleanup_days() } else { self.transfer_cleanup_days }
    }

    pub(crate) fn effective_transfer_history_cap(&self) -> bool {
        if self.is_basic_mode() { true } else { self.transfer_history_cap }
    }

    pub(crate) fn apply_ui_mode(&mut self, mode: UiMode) {
        let completing_onboarding = !self.onboarding_done;
        self.ui_mode = mode;
        self.onboarding_done = true;
        self.basic_custom_code_expanded = false;
        self.basic_broadcast_mode = false;
        if mode == UiMode::Basic {
            if self.view == AppView::Home {
                self.view = AppView::Send;
            }
            if self.history_return_view == AppView::Home {
                self.history_return_view = AppView::Send;
            }
            if self.settings_return_view == AppView::Home {
                self.settings_return_view = AppView::Send;
            }
            self.engine_info_open = false;
            self.cleanup_prompt_open = false;
            self.cleanup_prompt_is_manual = false;
            self.croc_relay_help_open = false;
            self.pairing.reset_confirm_open = false;
            self.close_custom_croc_relay_editor();
            self.custom_iroh_relay_editor_open = false;
            self.custom_iroh_relay_check_rx = None;
            self.custom_iroh_relay_verify_job = None;
            self.sync_custom_croc_relay_cache();
            if self.transfer_state != TransferState::Running {
                self.croc_browser_send = false;
                if !(self.selected_tool == SelectedTool::Croc && self.croc_text_mode) {
                    self.selected_tool = SelectedTool::EazySendme;
                }
                self.receive_code.clear();
                self.reset_transfer();
            }
        } else if completing_onboarding && self.reopened_send.is_none() {
            self.view = AppView::Home;
        }
        self.mark_settings_dirty();
    }

    pub(crate) fn is_sendme_relay_down_error(raw: &str) -> bool {
        if Self::is_relay_dns_failure_line(raw) {
            return true;
        }
        let lower = raw.to_ascii_lowercase();
        let relay_failure = lower.contains("iroh relay")
            || lower.contains("relay server")
            || lower.contains("relay connection")
            || lower.contains("relay unavailable")
            || lower.contains("relay error")
            || lower.contains("could not connect to relay")
            || lower.contains("failed to connect to relay")
            || lower.contains("no relay")
            || (lower.contains("relay")
                && (lower.contains("timed out")
                    || lower.contains("timeout")
                    || lower.contains("unreachable")
                    || lower.contains("refused")
                    || lower.contains("failed")));
        relay_failure
            || lower.contains("derp")
            || lower.contains("no route to host")
            || lower.contains("network is down")
            || lower.contains("network is unreachable")
            || lower.contains("connection refused")
            || lower.contains("failed to establish")
            || lower.contains("could not connect to the other device")
    }

    pub(crate) fn update_slow_relay_advisor(&mut self, now: Instant) {
        const RELAY_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);
        const SPEED_LIMIT_BPS: f64 = 500.0 * 1024.0;
        let croc_available = self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available);
        if !self.is_basic_mode() || !croc_available {
            self.slow_relay_since = None;
            self.slow_relay_croc_hint = false;
            return;
        }
        let running = self.transfer_state == TransferState::Running;
        let high_progress = matches!(
            (self.transfer_done_bytes, self.transfer_total_bytes),
            (Some(done), Some(total)) if total > 0 && (done as f64) / (total as f64) >= 0.5
        );
        let eligible = running
            && !self.basic_broadcast_mode
            && matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme)
            && self.transfer_phase == TransferPhase::Transferring
            && self.sendme_route == Some(SendmeRoute::Relay)
            && !high_progress;
        let speed = self.transfer_speed_bps.unwrap_or(0.0);
        if !eligible || !speed.is_finite() || speed < 0.0 || speed >= SPEED_LIMIT_BPS {
            self.slow_relay_since = None;
            self.slow_relay_croc_hint = false;
            self.basic_slow_route_confirm = false;
            return;
        }
        if self.slow_relay_croc_hint {
            return;
        }
        match self.slow_relay_since {
            None => self.slow_relay_since = Some(now),
            Some(started) if now.saturating_duration_since(started) >= RELAY_WINDOW => {
                self.slow_relay_croc_hint = true;
            }
            Some(_) => {}
        }
    }

    pub(crate) fn switch_basic_send_to_croc_backup(&mut self, toast: &str) {
        if self.basic_broadcast_mode
            || self.send_items.is_empty()
            || !self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
        {
            return;
        }
        let abandoned = self.active_send_entry.clone();
        let saved_last_offers = self.pairing.last_paired_offers.clone();
        let saved_replacements = self.pairing.pending_replacement_targets.clone();
        self.pairing.promote_paired_offers_for_replacement();
        let keep_items = std::mem::take(&mut self.send_items);
        self.reset_transfer();
        self.switch_tool(SelectedTool::Croc);
        self.send_items = keep_items;
        self.croc_text_mode = false;
        self.croc_browser_send = false;
        self.basic_custom_code_expanded = false;
        self.basic_broadcast_mode = false;
        self.start_send(false);
        self.pairing.preserving_paired_replacements = false;
        if self.transfer_state == TransferState::Running {
            if let Some(abandoned) = abandoned {
                if let Some(dir) = Self::send_history_path() {
                    let _ = croc_history::discard_send(&dir, &abandoned.id);
                    self.invalidate_history_cache();
                }
            }
            self.show_toast(toast.to_string(), WARNING);
        } else {
            self.active_send_entry = abandoned;
            self.pairing.last_paired_offers = saved_last_offers;
            self.pairing.pending_replacement_targets = saved_replacements;
        }
    }

    pub(crate) fn basic_error_text(raw: &str, receiving: bool) -> &'static str {
        let lower = raw.to_ascii_lowercase();
        if lower.contains("cancelled") || lower.contains("canceled") {
            "Transfer cancelled."
        } else if lower.contains("auto-retrying") {
            "Connection dropped. Retrying automatically…"
        } else if lower.contains("already exists") || lower.contains("file exists") {
            "A file with that name already exists. Clear or rename it and try again."
        } else if lower.contains("no space") || lower.contains("disk space") || lower.contains("storage") {
            "Not enough storage space on this device."
        } else if lower.contains("requires a relay password") {
            if receiving {
                "This transfer uses a custom relay. Ask the sender to turn it off and send again, or switch to Advanced in Settings."
            } else {
                "This send uses a custom relay. Switch to Advanced in Settings."
            }
        } else if lower.contains("different files") || (lower.contains("verification failed") && !lower.contains("encryption verification") && !lower.contains("relay password")) {
            "Files didn't match. Ask the sender to start a new transfer."
        } else if lower.contains("another receiver") {
            "This code is already being used by another device. Ask for a new code."
        } else if lower.contains("dns") || lower.contains("resolve") || lower.contains("offline") || lower.contains("no internet") || lower.contains("network is unreachable") {
            "No internet connection. Connect and try again."
        } else if lower.contains("wrong password")
            || lower.contains("not found")
            || lower.contains("expired")
            || lower.contains("invalid ticket")
            || lower.contains("bad code")
            || lower.contains("mismatch")
            || lower.contains("encryption verification")
            || lower.contains("could not authenticate a sender")
            || lower.contains("no sender")
        {
            "Code not found or expired. Check it and try again."
        } else if lower.contains("eof") || lower.contains("connection reset") || lower.contains("network changed") {
            "Connection dropped. Try again."
        } else if lower.contains("timed out")
            || lower.contains("timeout")
            || lower.contains("did not join")
            || lower.contains("no response")
            || lower.contains("could not reach")
            || lower.contains("could not be reached")
            || lower.contains("could not connect")
            || lower.contains("connection refused")
            || lower.contains("temporarily failing")
            || lower.contains("stopped sharing")
        {
            if receiving {
                "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."
            } else {
                "Couldn't connect. Make sure both devices are online and try again."
            }
        } else {
            "Something went wrong. Please try again."
        }
    }

    pub(crate) fn can_offer_try_with_esm(&self, is_basic: bool) -> bool {
        if self.selected_tool != SelectedTool::Croc
            || self.active_transfer_is_send()
            || self.active_transfer_local_only
            || self.pairing.active_local_wifi.is_some()
        {
            return false;
        }
        let TransferState::Failed(msg) = &self.transfer_state else {
            return false;
        };
        let lower = msg.to_ascii_lowercase();
        if Self::is_low_storage_error(msg)
            || lower.contains("cancelled")
            || lower.contains("canceled")
            || lower.contains("different files")
            || lower.contains("another receiver")
        {
            return false;
        }
        if !is_basic && self.custom_croc_relay().is_some() {
            return false;
        }
        let raw = self.receive_code.trim();
        raw.chars().count() >= 7
            && !raw.chars().any(char::is_whitespace)
            && !raw.contains("://")
            && easy_sendme_code(raw).is_none()
            && !has_easy_sendme_wire_suffix(raw)
            && normalize_sendme_ticket(raw).is_none()
            && normalize_croc_command_code(raw).is_none()
    }

    pub(crate) fn trim_eazy_ticket_map(map: &mut HashMap<String, EazyCacheEntry>) {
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
    pub(crate) fn mark_settings_dirty(&mut self) {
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

    pub(crate) fn persist_user_settings(&mut self) {
        self.settings_dirty_at = None;
        if self.settings_load_blocked {
            return;
        }
        Self::trim_eazy_ticket_map(&mut self.eazysendme_code_ticket_map);
        let Some(path) = Self::settings_file_path() else {
            return;
        };
        self.sync_custom_croc_relay_cache();
        let legacy_compat_relay = self
            .croc_active_relay_id
            .as_deref()
            .and_then(|id| self.croc_saved_relays.iter().find(|r| r.id == id))
            .map(|r| r.endpoint.clone())
            .unwrap_or_default();
        let settings = UserSettings {
            ui_mode: self.ui_mode,
            onboarding_done: self.onboarding_done,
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
            custom_iroh_relay_url: self.custom_iroh_relay_url.clone(),
            custom_iroh_relay_enabled: Some(self.custom_iroh_relay_enabled),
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
            default_engine: self.default_engine,
            window_inner_size: sanitize_window_inner_size(self.last_good_inner),
            mcp_enabled: self.mcp_enabled,
            mcp_allowed_paths: self.mcp_allowed_paths.clone(),
        };
        if let Some(parent) = path.parent() {
            if secure_storage::write_encrypted_json_atomic(
                parent,
                parent,
                &path,
                &settings,
                b"databeam:settings:v1",
                true,
                // Not pretty: the output is encrypted/opaque, pretty-printing
                // only burns time serializing whitespace nobody can see.
                false,
            )
            .is_ok()
            {
                self.saved_window_inner = settings.window_inner_size;
            }
        }
    }

    pub(crate) fn cleanup_eazy_cache_by_hash(&mut self, hash: &str, delete_blobs: bool) {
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

    pub(crate) fn get_tool_binary(&self, tool: &Tool) -> Option<String> {
        resolve_tool_path(tool, &self.tool_statuses)
    }

    pub(crate) fn engine_color(&self) -> Color32 {
        if self.is_basic_mode() {
            return EAZYSENDME_COLOR;
        }
        match self.selected_tool {
            SelectedTool::Croc => CROC_COLOR,
            SelectedTool::Sendme => SENDME_COLOR,
            SelectedTool::EazySendme => EAZYSENDME_COLOR, // Orange-ish
        }
    }

    pub(crate) fn effective_receive_folder(&self) -> Option<PathBuf> {
        // Share the Downloads fallback with native engines so Finder launches
        // (cwd = `/` on macOS) and updater relaunches (cwd = `/Applications`)
        // never write temp receive folders outside the user's Downloads dir.
        self.effective_native_receive_folder()
    }

    pub(crate) fn cached_download_dir() -> Option<PathBuf> {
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

    pub(crate) fn effective_native_receive_folder(&self) -> Option<PathBuf> {
        self.receive_output_dir
            .clone()
            .or_else(Self::cached_download_dir)
            .or_else(|| {
                static STARTUP_CWD: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
                STARTUP_CWD.get_or_init(|| std::env::current_dir().ok()).clone()
            })
    }

    pub(crate) fn effective_sendme_blob_dir(&self) -> Option<PathBuf> {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::SystemTemp => None,
            SendmeBlobDirMode::DownloadDir => self.effective_native_receive_folder(),
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .clone()
                .filter(|p| !p.as_os_str().is_empty()),
        }
    }

    /// Sends only need small metadata/outboard hashes; keep sender caches out of
    /// the user's Downloads folder unless a dedicated Custom folder was chosen.
    pub(crate) fn effective_sendme_send_blob_dir(&self) -> Option<PathBuf> {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .clone()
                .filter(|p| !p.as_os_str().is_empty()),
            SendmeBlobDirMode::SystemTemp | SendmeBlobDirMode::DownloadDir => None,
        }
    }

    pub(crate) fn sendme_blob_scan_roots(&self) -> Vec<PathBuf> {
        let mut roots = self.sendme_blob_cleanup_dirs.clone();
        for path in [std::env::temp_dir(), self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)] {
            let path = blob_cleanup::absolute(&path);
            if !roots.contains(&path) { roots.push(path); }
        }
        roots
    }

    pub(crate) fn remember_sendme_blob_dir(&mut self) {
        let path = blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir));
        if !self.sendme_blob_cleanup_dirs.contains(&path) {
            self.sendme_blob_cleanup_dirs.push(path);
            self.mark_settings_dirty();
        }
    }

    pub(crate) fn is_low_storage_error(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("not enough free space")
            || lower.contains("not enough storage space")
            || lower.contains("no space left")
            || lower.contains("insufficient free disk space")
            || lower.contains("not enough disk space")
    }

    pub(crate) fn start_manual_storage_cleanup(&mut self, ctx: &egui::Context) {
        if self.transfer_state == TransferState::Running {
            return;
        }
        if self.cleanup_deleting {
            self.show_toast("Finishing cleanup first. Try again in a moment.".to_owned(), WARNING);
            return;
        }
        self.eazy_next_retry_time = None;
        self.eazy_retry_count = 0;
        self.cleanup_manual_pending = true;
        // Replace any in-flight automatic scan so manual cleanup never reuses unprotected options.
        self.spawn_blob_cleanup_scan(ctx, true, 0, true);
    }

    pub(crate) fn start_blob_cleanup_scan(&mut self, ctx: &egui::Context, show_prompt: bool) {
        if self.cleanup_scan_rx.is_some() { return; }
        let protect_history = show_prompt && self.is_basic_mode();
        let min_bytes = if protect_history { 0 } else { 1024 * 1024 };
        self.spawn_blob_cleanup_scan(ctx, show_prompt, min_bytes, protect_history);
    }

    pub(crate) fn spawn_blob_cleanup_delete(&mut self, ctx: &egui::Context) {
        let targets = self.cleanup_targets.clone();
        let roots = self.sendme_blob_scan_roots();
        let mut seed_protected = std::collections::HashSet::new();
        if let Some(path) = self.native_receive_draft.as_ref().and_then(|d| d.native_cache()) {
            seed_protected.insert(blob_cleanup::canonical_or_absolute(&path));
        }
        let history_dir = Self::croc_history_path();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.cleanup_deleting = true;
        self.cleanup_manual_pending = false;
        self.eazy_next_retry_time = None;
        self.eazy_retry_count = 0;
        self.cleanup_scan_rx = Some(rx);
        backend::spawn_worker(move || {
            let mut protected = seed_protected;
            if let Some(dir) = history_dir {
                for entry in croc_history::entries(&dir) {
                    if !entry.complete {
                        if let Some(path) = entry.native_cache() {
                            protected.insert(blob_cleanup::canonical_or_absolute(&path));
                        }
                    }
                }
            }
            let _ = tx.send(blob_cleanup::delete_targets(targets, roots, protected));
            ctx.request_repaint();
        });
    }

    fn spawn_blob_cleanup_scan(
        &mut self,
        ctx: &egui::Context,
        show_prompt: bool,
        min_bytes: u64,
        protect_history: bool,
    ) {
        let roots = self.sendme_blob_scan_roots();
        let mut seed_protected = std::collections::HashSet::new();
        if protect_history {
            if let Some(path) = self.native_receive_draft.as_ref().and_then(|d| d.native_cache()) {
                seed_protected.insert(blob_cleanup::absolute(&path));
            }
        }
        let history_dir = protect_history.then(Self::croc_history_path).flatten();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.cleanup_scan_rx = Some(rx);
        backend::spawn_worker(move || {
            let mut protected = seed_protected;
            if let Some(dir) = history_dir {
                for entry in croc_history::entries(&dir) {
                    if !entry.complete {
                        if let Some(path) = entry.native_cache() {
                            protected.insert(blob_cleanup::absolute(&path));
                        }
                    }
                }
            }
            let _ = tx.send(blob_cleanup::scan_with_options(roots, show_prompt, min_bytes, protected));
            ctx.request_repaint();
        });
    }

    pub(crate) fn invalidate_history_cache(&mut self) {
        self.history_cache_dirty = true;
        self.history_cache_generation = self.history_cache_generation.wrapping_add(1);
    }

    pub(crate) fn ensure_history_cache(&mut self, ctx: &egui::Context, directory: &Path, force_running_refresh: bool) {
        // Apply a finished off-thread load first (unless the directory has
        // since changed, in which case the result is stale and dropped).
        if self.history_load_in_flight {
            match self.history_load_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok((loaded_gen, loaded_dir, receives, sends))) => {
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
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) | None => {
                    self.history_load_rx = None;
                    self.history_load_in_flight = false;
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) => {
                    return; // Load in flight: keep rendering the stale cache.
                }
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

    pub(crate) fn apply_transfer_history_cap(&mut self) {
        if !self.effective_transfer_history_cap() {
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

    pub(crate) fn clear_aged_transfers(&mut self, ctx: &egui::Context) {
        if self.transfer_state == TransferState::Running
            || self.history_resume.is_some()
            || self.history_discard.is_some()
            || self.history_send_discard.is_some()
        {
            if let Some((_, cancel)) = &self.aged_cleanup {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return;
        }
        if self.aged_cleanup.is_some()
            || self.last_transfer_cleanup.is_some_and(|last| last.elapsed().as_secs() < 3600)
        {
            return;
        }
        self.last_transfer_cleanup = Some(std::time::Instant::now());
        self.apply_transfer_history_cap();
        let cleanup_days = self.effective_transfer_cleanup_days();
        if !matches!(cleanup_days, 7 | 30) {
            return;
        }
        let now = std::time::SystemTime::now();
        let age = std::time::Duration::from_secs(u64::from(cleanup_days) * 86_400);
        let Some(cutoff) = now.checked_sub(age) else { return; };
        let seconds = cutoff.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let present = self.eazysendme_code_ticket_map.len();
        self.eazysendme_code_ticket_map.retain(|_, entry| entry.timestamp == 0 || entry.timestamp > seconds);
        let mut kept: std::collections::HashSet<_> = self.eazysendme_code_ticket_map.values()
            .filter_map(|entry| native_ticket_to_hex_hash(&entry.ticket)).collect();
        if present != self.eazysendme_code_ticket_map.len() {
            self.mark_settings_dirty();
        }
        let history_path = Self::croc_history_path();
        let send_dir = Self::send_history_path();
        let scan_roots = self.sendme_blob_scan_roots();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let run_cleanup = move || {
            if let Some(history) = &history_path {
                if worker_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return false;
                }
                croc_history::clear_expired(history, seconds, &worker_cancel);
                if worker_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return false;
                }
                kept.extend(croc_history::entries(history).iter().filter_map(|entry|
                    entry.ticket.as_deref().and_then(native_ticket_to_hex_hash)));
            }
            if let Some(dir) = &send_dir {
                if worker_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return false;
                }
                croc_history::clear_expired_sends(dir, seconds, &worker_cancel);
            }
            if worker_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return false;
            }
            blob_cleanup::clear_expired(scan_roots, &kept, cutoff, &worker_cancel);
            !worker_cancel.load(std::sync::atomic::Ordering::Relaxed)
        };
        #[cfg(test)]
        {
            let _ = ctx;
            let _ = run_cleanup();
            self.invalidate_history_cache();
        }
        #[cfg(not(test))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let repaint_ctx = ctx.clone();
            if std::thread::Builder::new()
                .name("databeam-aged-cleanup".to_string())
                .spawn(move || {
                    let completed = run_cleanup();
                    let _ = tx.send(completed);
                    repaint_ctx.request_repaint();
                })
                .is_ok()
            {
                self.aged_cleanup = Some((rx, cancel));
            } else {
                self.last_transfer_cleanup = None;
            }
        }
    }

    pub(crate) fn defer_for_aged_cleanup(&mut self, pending: PendingAfterAgedCleanup) -> bool {
        if let Some((_, cancel)) = &self.aged_cleanup {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.pending_after_aged_cleanup = Some(pending);
            self.show_toast("Finishing background cleanup...".to_owned(), ACCENT_BLUE);
            true
        } else {
            false
        }
    }

    pub(crate) fn run_pending_after_aged_cleanup(&mut self, pending: PendingAfterAgedCleanup) {
        match pending {
            PendingAfterAgedCleanup::StartEasySendMe { ticket, attempt } => {
                if self.transfer_state != TransferState::Running {
                    self.start_easy_sendme_download(ticket, attempt);
                }
            }
            PendingAfterAgedCleanup::StartReceive {
                is_auto,
                expected_hash,
                online_verified,
                peer_vpn_override,
                receive_code,
                selected_tool,
                local_only,
                direct_lan_ip,
                accepted_paired_offer,
            } => {
                if self.transfer_state != TransferState::Running
                    && self.receive_code == receive_code
                    && self.selected_tool == selected_tool
                {
                    self.offline_lan_once = local_only;
                    self.offline_lan_receive_ip = direct_lan_ip;
                    self.pairing.pending_active_paired_offer = accepted_paired_offer.map(|b| *b);
                    self.start_receive_inner(is_auto, expected_hash, online_verified, peer_vpn_override);
                    if self.transfer_state == TransferState::Running {
                        if let Some(mut offer) = self.pairing.pending_active_paired_offer.take() {
                            offer.secret_value = self.receive_code.trim().to_owned();
                            self.pairing.active_paired_offer = Some(offer);
                        }
                    } else if self.pending_after_aged_cleanup.is_none() {
                        let current_code = self.receive_code.clone();
                        self.pairing.accepted_offer_keys.retain(|(_, secret, _)| {
                            secret != &receive_code && secret != &current_code
                        });
                        self.pairing.pending_active_paired_offer = None;
                    }
                } else if !(self.transfer_state == TransferState::Running && self.receive_code == receive_code) {
                    self.pairing
                        .accepted_offer_keys
                        .retain(|(_, secret, _)| secret != &receive_code);
                }
            }
            PendingAfterAgedCleanup::ResumeCrocHistory(req) => {
                if self.transfer_state != TransferState::Running {
                    self.finish_croc_history_resume(*req);
                }
            }
        }
    }

    pub(crate) fn apply_blob_cleanup_scan(&mut self, scan: blob_cleanup::Scan) {
        if let Some((freed, errors)) = scan.delete_report {
            self.cleanup_deleting = false;
            self.cleanup_result_message = Some(if errors == 0 {
                format!(
                    "Freed {}. Saved files and paused downloads were kept.",
                    backend::format_size_unit(freed)
                )
            } else if freed > 0 {
                format!(
                    "Freed {}, but {} folder(s) could not be removed.",
                    backend::format_size_unit(freed),
                    errors
                )
            } else {
                format!(
                    "Could not remove {} folder(s). Close any app using them and try again.",
                    errors
                )
            });
        }
        let before = self.sendme_blob_cleanup_dirs.clone();
        let active = (self.transfer_state == TransferState::Running)
            .then(|| blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)));
        for root in scan.occupied {
            if !self.sendme_blob_cleanup_dirs.contains(&root) { self.sendme_blob_cleanup_dirs.push(root); }
        }
        self.sendme_blob_cleanup_dirs.retain(|root| !scan.empty.contains(root) || active.as_ref() == Some(root));
        if before != self.sendme_blob_cleanup_dirs { self.mark_settings_dirty(); }
        let manual = if scan.delete_report.is_some() {
            false
        } else {
            std::mem::take(&mut self.cleanup_manual_pending)
        };
        if manual || scan.show_prompt {
            self.cleanup_targets.clear();
            self.cleanup_bytes = 0;
            self.cleanup_protected_bytes = scan.protected_bytes;
            for (path, size) in scan.targets {
                let norm_path = blob_cleanup::canonical_or_absolute(&path);
                if active.as_deref() != path.parent() && !scan.protected_paths.contains(&norm_path) {
                    self.cleanup_targets.push(path);
                    self.cleanup_bytes = self.cleanup_bytes.saturating_add(size);
                }
            }
            self.cleanup_prompt_is_manual = manual;
            self.cleanup_prompt_open = if manual {
                true
            } else if self.is_basic_mode() {
                self.cleanup_bytes >= 1024 * 1024 * 1024
            } else {
                !self.cleanup_targets.is_empty()
            };
        }
    }

    pub(crate) fn sendme_blob_dir_summary(&self) -> String {
        match self.sendme_blob_dir_mode {
            SendmeBlobDirMode::SystemTemp => std::env::temp_dir().to_string_lossy().to_string(),
            SendmeBlobDirMode::DownloadDir => self
                .effective_native_receive_folder()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "Same as download folder".to_string()),
            SendmeBlobDirMode::Custom => self
                .sendme_blob_custom_dir
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "Choose a folder".to_string()),
        }
    }

    pub(crate) fn update_derived_speed_from_done_bytes(&mut self) {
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
    pub(crate) fn apply_croc_bar_frame(&mut self, frame: CrocBarFrame) {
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

    pub(crate) fn build_croc_panel_data(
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
        let verb = if self.active_transfer_is_send() {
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

    pub(crate) fn build_preparation_panel_data(&self) -> Option<CrocPanelData> {
        if self.transfer_phase != TransferPhase::Preparing
            || !self.active_transfer_is_send()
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
    pub(crate) fn effective_send_one_shot(&self) -> bool {
        if self.transfer_state == TransferState::Running {
            if let Some(active) = self.active_send_one_shot {
                return active;
            }
        }
        if self.selected_tool == SelectedTool::EazySendme {
            true
        } else if self.is_basic_mode() {
            !self.basic_broadcast_mode
        } else {
            self.sendme_one_shot
        }
    }

    pub(crate) fn panel_rate_eta(&self, done: u64, total: u64, progress_stale: bool) -> (String, String) {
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
    pub(crate) fn build_sendme_panel_data(
        &self,
        effective_progress: f32,
        done: u64,
        total: u64,
    ) -> CrocPanelData {
        let verb = if self.active_transfer_is_send() {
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
    pub(crate) fn average_transfer_speed_bps(&self) -> Option<f64> {
        let start = self.transfer_payload_start_time?;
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

    pub(crate) fn switch_tool(&mut self, tool: SelectedTool) {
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

    pub(crate) fn launch_picker(&mut self, ctx: &egui::Context, request: PickerRequest) {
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

    pub(crate) fn poll_picker_results(&mut self) {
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

    pub(crate) fn add_paths(&mut self, paths: Vec<PathBuf>) -> bool {
        if paths.is_empty() {
            return false;
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_text_mode {
            let msg = if self.is_basic_mode() {
                "Switch to Files to add files or folders"
            } else {
                "Disable Croc text mode to add files/folders"
            };
            self.show_toast(msg.to_string(), WARNING);
            return false;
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
        added_any
    }

    pub(crate) fn add_path(&mut self, path: PathBuf) {
        let _ = self.add_paths(vec![path]);
    }

    pub(crate) fn total_size(&self) -> u64 {
        self.send_items.iter().filter_map(|i| i.size).sum()
    }

    pub(crate) fn total_size_complete(&self) -> bool {
        self.send_items.iter().all(|i| i.size.is_some())
    }

    pub(crate) fn known_total_size(&self) -> Option<u64> {
        if self.send_items.is_empty() || !self.total_size_complete() {
            None
        } else {
            Some(self.total_size())
        }
    }

    pub(crate) fn send_paths(&self) -> Vec<PathBuf> {
        self.send_items.iter().map(|i| i.path.clone()).collect()
    }

    pub(crate) fn reset_transfer(&mut self) {
        self.reset_transfer_inner(false);
    }

    pub(crate) fn reset_transfer_inner(&mut self, preserve_auto_retry: bool) {
        self.pending_after_aged_cleanup = None;
        self.respond_croc_sas_prompt(false);
        self.respond_croc_partial_prompt(backend::CrocPartialDecision::Cancel);
        self.eazysendme_confirm_sas = false;
        self.eazy_next_retry_time = None;
        if !preserve_auto_retry {
            self.eazy_retry_count = 0;
            self.eazysendme_retry_confirm_sas = false;
        }
        self.native_receive_entry = None;
        self.recorded_send_active = false;
        self.transfer_is_send = None;
        self.active_transfer_local_only = false;
        self.active_transfer_direct_kind = None;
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
        if let Some(job) = self.sendme_diff_job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(job) = self.sendme_replace_delete_job.as_mut() {
            job.cancelled = true;
        }
        self.pending_sendme_review = None;
        self.transfer_state = TransferState::Idle;
        self.transfer_progress = 0.0;
        self.transfer_code = None;
        self.transfer_log.clear();
        self.croc_relay_notice = None;
        self.croc_suggest_sendme = false;
        self.sendme_suggest_croc = false;
        if !self.pairing.preserving_paired_replacements {
            self.pairing.clear_sent_paired_offers();
        }
        if !self.pairing.replacing_incoming_offer {
            self.pairing.active_paired_offer = None;
        }
        self.pairing.replacing_incoming_offer = false;
        self.slow_relay_since = None;
        self.slow_relay_croc_hint = false;
        self.basic_slow_route_confirm = false;
        self.active_send_one_shot = None;
        self.basic_restored_tool = None;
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
        self.croc_qr_auto_hidden = false;
        self.ticket_verification_deadline = None;
        self.sas_reject_deadline = None;
        self.ticket_verification_status = "";
        self.croc_status_detail = "";
        self.easy_receive_attempt = EasyReceiveAttempt::New;
        self.eazysendme_ticket = None;
        self.esm_fallback_wait_secs = None;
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
        self.reset_sendme_stream_progress();
        self.last_done_speed_sample = None;
    }

    pub(crate) fn reset_sendme_stream_progress(&mut self) {
        self.sendme_total_items = None;
        self.sendme_done_bytes_est = 0;
        self.sendme_item_progress.clear();
        self.sendme_item_totals.clear();
        self.sendme_stream_done_base = 0;
        self.sendme_stream_last_done = None;
        self.sendme_stream_last_total = None;
        self.sendme_sender_payload_complete = false;
    }

    pub(crate) fn mark_sendme_sender_waiting(&mut self) {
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

    pub(crate) fn clear_completed_inputs_for(&mut self, is_send: bool) {
        let is_basic = self.is_basic_mode();
        let should_persist = if is_send {
            self.send_items.clear();
            self.croc_text_value.clear();
            self.clear_send_sas_resume_token();
            if is_basic {
                false
            } else {
                let had_custom_code =
                    !self.croc_custom_code.is_empty() || !self.eazysendme_custom_code.is_empty();
                let had_verify_sas = std::mem::take(&mut self.croc_verify_sas_send);
                self.croc_custom_code.clear();
                self.eazysendme_custom_code.clear();
                had_custom_code || had_verify_sas
            }
        } else {
            self.receive_code.clear();
            if is_basic {
                false
            } else {
                std::mem::take(&mut self.croc_verify_sas_receive)
            }
        };
        if should_persist {
            self.mark_settings_dirty();
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_completed_inputs(&mut self) {
        let is_send = self.transfer_is_send.unwrap_or(self.view == AppView::Send);
        self.clear_completed_inputs_for(is_send);
    }

    pub(crate) fn clear_all_send_payload(&mut self) {
        self.clear_send_sas_resume_token();
        if self.transfer_state != TransferState::Idle {
            self.reset_transfer();
        }
        self.send_items.clear();
        self.basic_restored_tool = None;
        self.clear_send_sas_resume_token();
        if !self.is_basic_mode() && std::mem::take(&mut self.croc_verify_sas_send) {
            self.mark_settings_dirty();
        }
    }

    pub(crate) fn enter_transferring_phase(&mut self, mark_prepared: bool, mark_sendme_had_transfer: bool) {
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

    pub(crate) fn cleanup_completed_native_artifacts(&mut self) {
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

    pub(crate) fn finish_completed_transfer_state(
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

    pub(crate) fn mark_sendme_one_shot_completed(&mut self) {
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
    pub(crate) fn pick_restore_hwnd(startup: Option<isize>, cached: Option<isize>) -> Option<isize> {
        startup.or(cached)
    }

    /// Restore a hidden/minimized main window and focus it: raw Win32 show
    /// first (needs no event loop — this is what wakes a hidden loop),
    /// then winit-consistent viewport commands. Finally the size guard:
    /// if the reported rect is below the usable minimum (shrunken-restore
    /// race), force the last-known-good size instead.
    pub(crate) fn show_main_window(&mut self, ctx: &egui::Context) {
        self.window_in_tray = false;
        self.sync_mcp_window_in_tray();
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
    pub(crate) fn poll_activation(&mut self, ctx: &egui::Context) {
        if self.activation_listener.as_ref().is_some_and(|listener| listener.take_request()) {
            self.show_main_window(ctx);
        }
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn poll_shell_send_paths(&mut self, ctx: &egui::Context) {
        #[cfg_attr(not(feature = "release-single-instance"), allow(unused_mut))]
        let mut paths = std::mem::take(&mut self.startup_send_paths);
        #[cfg(feature = "release-single-instance")]
        paths.extend(activation::drain_send_paths());
        if paths.is_empty() {
            return;
        }
        self.show_main_window(ctx);
        if self.transfer_state == TransferState::Running {
            self.show_toast(
                "Finish or stop the active transfer before adding new files.".to_string(),
                WARNING,
            );
            return;
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_text_mode {
            self.croc_text_mode = false;
        }
        self.accept_send_paths(paths);
    }

    /// Hide Linux/X11 windows completely. Windows retains an iconic window
    /// with taskbar suppression; macOS keeps its existing minimize behavior.
    pub(crate) fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.window_in_tray = true;
        self.sync_mcp_window_in_tray();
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
    pub(crate) fn apply_tray_action(&mut self, ctx: &egui::Context, action: tray::TrayAction) {
        match action {
            tray::TrayAction::Show => {
                self.show_main_window(ctx);
            }
            tray::TrayAction::Quit => {
                self.tray_quit_requested = true;
                #[cfg(windows)]
                if let Some(hwnd) = Self::pick_restore_hwnd(self.startup_hwnd, tray::tray_hwnd()) {
                    tray::sw_hide_for_exit(hwnd);
                }
                self.cancel_custom_croc_relay_verification();
                self.respond_croc_sas_prompt(false);
                self.respond_croc_partial_prompt(backend::CrocPartialDecision::Cancel);
                backend::kill_all_tracked_children();
                self.tray_state.take();
                self.tray_action_rx = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn poll_tray_startup(&mut self, ctx: &egui::Context) {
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
    pub(crate) fn sync_native_minimized_state(&mut self, ctx: &egui::Context, minimized: Option<bool>) {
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
    pub(crate) fn macos_tray_is_hidden(&self) -> bool {
        // Continue drawing while Cocoa is still applying the close command.
        self.window_in_tray && !self.macos_hide_pending
    }

    /// Toggle close-to-tray from the settings popup (persisted).
    pub(crate) fn set_minimize_to_tray(&mut self, ctx: &egui::Context, enabled: bool) {
        self.apply_minimize_to_tray(ctx, enabled, true);
    }

    pub(crate) fn apply_minimize_to_tray(&mut self, ctx: &egui::Context, enabled: bool, persist: bool) {
        let enabled = tray::supported() && enabled;
        #[cfg(target_os = "linux")]
        if enabled && !self.linux_tray_window_supported {
            self.minimize_to_tray = false;
            self.show_toast("Close-to-tray requires X11/XWayland on this desktop.".to_string(), WARNING);
            if persist {
                self.mark_settings_dirty();
            }
            return;
        }
        if self.minimize_to_tray == enabled {
            return;
        }
        self.minimize_to_tray = enabled;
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
        if persist {
            self.mark_settings_dirty();
        }
    }


    pub(crate) fn croc_network_watch(&self, fast_fail_on_network_change: bool) -> backend::CrocNetworkWatch {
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

    pub(crate) fn active_ui_repaint_delay(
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
                100
            } else {
                66
            };
            Some(std::time::Duration::from_millis(interval_ms))
        } else {
            None
        }
    }

    pub(crate) fn refresh_vpn_status(&mut self) {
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

    pub(crate) fn ensure_vpn_monitor(&mut self, ctx: &egui::Context, active_polling: bool, force_refresh: bool) {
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

    pub(crate) fn start_vpn_check(&mut self, ctx: &egui::Context) {
        self.vpn_checked_at = Some(Instant::now());
        self.ensure_vpn_monitor(ctx, true, true);
    }

    pub(crate) fn poll_vpn_check(&mut self, ctx: &egui::Context, active_polling: bool) {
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

    pub(crate) fn direction_thirty_sec_remaining(&self, is_send: bool) -> u8 {
        if is_send {
            self.send_thirty_sec_transfers_remaining
        } else {
            self.receive_thirty_sec_transfers_remaining
        }
    }

    pub(crate) fn set_direction_thirty_sec_remaining(&mut self, is_send: bool, count: u8) {
        let clamped = count.min(3);
        if is_send {
            self.send_thirty_sec_transfers_remaining = clamped;
        } else {
            self.receive_thirty_sec_transfers_remaining = clamped;
        }
    }

    pub(crate) fn clear_thirty_sec_escalations(&mut self) {
        self.receive_thirty_sec_transfers_remaining = 0;
        self.send_thirty_sec_transfers_remaining = 0;
        self.active_transfer_extended_timeout = false;
    }

    pub(crate) fn effective_wait_for_direction(
        &self,
        is_send: bool,
        user_initiated_pending: bool,
        peer_vpn_hint: bool,
    ) -> (u64, bool) {
        let slow_path = !self.vpn_detected && (self.slow_link_check)();
        let delay_mode = self.effective_connection_delay_mode();
        let mut secs = delay_mode.wait_secs_for(self.vpn_detected, slow_path);
        let peer_vpn_active =
            peer_vpn_hint || (self.transfer_state == TransferState::Running && self.peer_vpn_detected);
        if delay_mode != ConnectionDelayMode::SevenSec && peer_vpn_active {
            secs = secs.max(VPN_CONNECTION_TIMEOUT_SECS);
        }
        let escalated = delay_mode != ConnectionDelayMode::ThirtySec
            && (self.direction_thirty_sec_remaining(is_send) > 0
                || (!user_initiated_pending && self.active_transfer_extended_timeout));
        let used_extension = escalated && secs < VPN_CONNECTION_TIMEOUT_SECS;
        if escalated {
            secs = secs.max(VPN_CONNECTION_TIMEOUT_SECS);
        }
        (secs, used_extension)
    }

    pub(crate) fn begin_transfer_wait_budget(
        &mut self,
        is_send: bool,
        user_initiated: bool,
        peer_vpn_hint: bool,
    ) -> std::time::Duration {
        let remaining = self.direction_thirty_sec_remaining(is_send);
        let (secs, used_extension) =
            self.effective_wait_for_direction(is_send, user_initiated, peer_vpn_hint);
        let delay_mode = self.effective_connection_delay_mode();
        if user_initiated
            && delay_mode != ConnectionDelayMode::ThirtySec
            && remaining > 0
        {
            self.set_direction_thirty_sec_remaining(is_send, remaining - 1);
            self.mark_settings_dirty();
        }
        self.active_transfer_wait_secs = secs;
        self.active_transfer_extended_timeout = used_extension
            || (!user_initiated
                && delay_mode != ConnectionDelayMode::ThirtySec
                && remaining > 0
                && secs >= VPN_CONNECTION_TIMEOUT_SECS);
        if secs == TICKET_VERIFICATION_TIMEOUT.as_secs() {
            TICKET_VERIFICATION_TIMEOUT
        } else {
            std::time::Duration::from_secs(secs)
        }
    }

    pub(crate) fn connection_wait_duration(&self) -> std::time::Duration {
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

    pub(crate) fn vpn_status_badge(&self) -> Option<String> {
        let running = self.transfer_state == TransferState::Running;
        let is_send = if running {
            self.active_transfer_is_send()
        } else {
            self.view == AppView::Send
        };
        let delay_mode = self.effective_connection_delay_mode();
        let wait_secs = if running {
            let local_base = delay_mode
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
        } else if delay_mode == ConnectionDelayMode::ThirtySec {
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

    pub(crate) fn peer_vpn_status_badge(&self) -> Option<String> {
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

    pub(crate) fn sync_custom_croc_relay_cache(&mut self) {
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

    pub(crate) fn active_saved_custom_relay(&self) -> Option<&SavedCustomCrocRelay> {
        let active_id = self.croc_active_relay_id.as_deref()?;
        self.croc_saved_relays
            .iter()
            .find(|entry| entry.id == active_id)
    }

    pub(crate) fn custom_croc_relay(&self) -> Option<String> {
        if self.is_basic_mode() {
            return None;
        }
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

    pub(crate) fn custom_croc_relay_requires_password(endpoint: &str) -> bool {
        !croc_relays::is_known_public_relay(endpoint)
            && !croc_relays::is_loopback_relay_endpoint(endpoint)
    }

    pub(crate) fn active_custom_croc_relay_and_password(
        &self,
    ) -> Result<Option<(String, Option<String>)>, String> {
        if self.is_basic_mode() {
            return Ok(None);
        }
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

    pub(crate) fn easy_sendme_croc_relay(&self) -> Option<String> {
        self.custom_croc_relay()
            .filter(|endpoint| croc_relays::is_loopback_relay_endpoint(endpoint))
    }

    pub(crate) fn active_custom_iroh_relay(&self) -> Option<String> {
        if self.is_basic_mode() || !self.custom_iroh_relay_enabled {
            return None;
        }
        let trimmed = self.custom_iroh_relay_url.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    pub(crate) fn sendme_relay_mode(
        &self,
        local_only: bool,
    ) -> Result<backend::NativeRelayModeOption, String> {
        let active = self.active_custom_iroh_relay();
        backend::resolve_sendme_relay_mode(local_only, active.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn save_custom_iroh_relay_draft(&mut self) -> Result<String, String> {
        let normalized = backend::parse_custom_iroh_relay_url(&self.custom_iroh_relay_draft)?;
        self.apply_verified_custom_iroh_relay(normalized.clone(), None);
        Ok(normalized)
    }

    pub(crate) fn apply_verified_custom_iroh_relay(&mut self, normalized: String, rtt_ms: Option<u64>) {
        self.custom_iroh_relay_url = normalized.clone();
        self.custom_iroh_relay_enabled = true;
        self.custom_iroh_relay_draft = normalized.clone();
        self.custom_iroh_relay_error = None;
        self.custom_iroh_relay_editor_open = false;
        self.custom_iroh_relay_result = Some(Ok((normalized, rtt_ms)));
        self.custom_iroh_relay_check_rx = None;
        self.mark_settings_dirty();
    }

    pub(crate) fn start_custom_iroh_relay_verification(
        &mut self,
        normalized: String,
    ) {
        self.custom_iroh_relay_error = None;
        self.custom_iroh_relay_result = None;
        self.custom_iroh_relay_check_rx = None;
        let rx = backend::check_custom_sendme_relay(normalized.clone());
        self.custom_iroh_relay_verify_job = Some((normalized, rx));
    }

    pub(crate) fn set_custom_iroh_relay_enabled(&mut self, enabled: bool) {
        self.custom_iroh_relay_enabled = enabled && !self.custom_iroh_relay_url.trim().is_empty();
        self.custom_iroh_relay_error = None;
        self.custom_iroh_relay_result = None;
        self.custom_iroh_relay_check_rx = None;
        self.custom_iroh_relay_verify_job = None;
        self.mark_settings_dirty();
    }

    pub(crate) fn delete_custom_iroh_relay(&mut self) {
        self.custom_iroh_relay_url.clear();
        self.custom_iroh_relay_enabled = false;
        self.custom_iroh_relay_draft.clear();
        self.custom_iroh_relay_error = None;
        self.custom_iroh_relay_editor_open = false;
        self.custom_iroh_relay_result = None;
        self.custom_iroh_relay_check_rx = None;
        self.custom_iroh_relay_verify_job = None;
        self.mark_settings_dirty();
    }

    pub(crate) fn cancel_custom_croc_relay_verification(&mut self) {
        if let Some(job) = self.croc_relay_verify_job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub(crate) fn open_custom_croc_relay_editor(&mut self, existing: Option<&SavedCustomCrocRelay>) {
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

    pub(crate) fn close_custom_croc_relay_editor(&mut self) {
        self.cancel_custom_croc_relay_verification();
        self.croc_relay_editor_open = false;
        self.croc_relay_help_open = false;
        self.croc_relay_edit_id = None;
        self.croc_relay_draft_endpoint.clear();
        self.croc_relay_draft_password.clear();
        self.croc_relay_draft_show_password = false;
        self.croc_relay_editor_error = None;
    }

    pub(crate) fn validate_custom_croc_relay_draft(&self) -> Result<(String, String), String> {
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
    pub(crate) fn start_custom_croc_relay_verification(&mut self) -> Result<(), String> {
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
    pub(crate) fn save_custom_croc_relay_draft(&mut self) -> Result<(), String> {
        let (endpoint, password) = self.validate_custom_croc_relay_draft()?;
        let edit_id = self.croc_relay_edit_id.clone();
        self.save_verified_custom_croc_relay(edit_id, endpoint, password)
    }

    pub(crate) fn save_verified_custom_croc_relay(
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

    pub(crate) fn select_saved_custom_croc_relay(&mut self, relay_id: Option<String>) {
        self.croc_active_relay_id = relay_id;
        self.sync_custom_croc_relay_cache();
        self.mark_settings_dirty();
    }

    /// Turn the custom relay off (public relays from the next transfer on).
    /// Covers both the saved-relay selection and the legacy free-text relay;
    /// a running transfer keeps the endpoint it started with.
    pub(crate) fn turn_off_custom_croc_relay(&mut self) {
        self.croc_active_relay_id = None;
        self.croc_custom_relay.clear();
        self.sync_custom_croc_relay_cache();
        self.croc_custom_relay_notice = None;
        self.mark_settings_dirty();
    }

    pub(crate) fn delete_saved_custom_croc_relay(&mut self, relay_id: &str) {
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

    pub(crate) fn allows_offline_lan_croc(&self, tool: SelectedTool, browser_send: bool) -> bool {
        tool == SelectedTool::Croc
            && !browser_send
            && self
                .custom_croc_relay()
                .is_some_and(|relay| is_private_or_local_host(&relay))
    }

    pub(crate) fn allows_offline_hotspot_croc(
        &self,
        tool: SelectedTool,
        _browser_public_relay: bool,
    ) -> bool {
        tool == SelectedTool::Croc && self.pairing.active_local_wifi.is_some()
    }

    pub(crate) fn offline_transfer_toast(&self) -> &'static str {
        if self.is_basic_mode() {
            OFFLINE_TRANSFER_TOAST_BASIC
        } else {
            OFFLINE_TRANSFER_TOAST
        }
    }

    pub(crate) fn can_offer_offline_lan_send(tool: SelectedTool, browser_send: bool) -> bool {
        !browser_send
            && matches!(
                tool,
                SelectedTool::Croc | SelectedTool::Sendme | SelectedTool::EazySendme
            )
    }

    pub(crate) fn offline_lan_receive_kind(
        &self,
        effective_tool: SelectedTool,
        raw_code: &str,
        browser_public_relay: bool,
    ) -> Option<SelectedTool> {
        let trimmed = raw_code.trim();
        if trimmed.is_empty() || browser_public_relay {
            return None;
        }
        match effective_tool {
            SelectedTool::Croc => {
                let parsed = parse_croc_receive_input(trimmed);
                (!has_easy_sendme_wire_suffix(&parsed.code) && parsed.code.chars().count() >= 7)
                    .then_some(SelectedTool::Croc)
            }
            SelectedTool::Sendme => {
                backend::native_is_direct_lan_ticket(trimmed).then_some(SelectedTool::Sendme)
            }
            SelectedTool::EazySendme => {
                if has_easy_sendme_wire_suffix(trimmed) {
                    None
                } else if backend::native_is_direct_lan_ticket(trimmed) {
                    Some(SelectedTool::Sendme)
                } else if trimmed.chars().count() >= 7 {
                    Some(SelectedTool::Croc)
                } else {
                    None
                }
            }
        }
    }

    pub(crate) fn render_offline_lan_modal(&mut self, ctx: &egui::Context) {
        if self.pending_offline_lan.is_none() {
            return;
        }
        let is_basic = self.is_basic_mode();
        let mut cancel = false;
        let mut confirm = false;
        let title = if is_basic { "You're offline" } else { "Device is offline" };
        let body = if is_basic {
            "If the other device is on the same Wi-Fi network, you can transfer directly without internet."
        } else {
            "If the other device is on the same Wi-Fi/LAN network, you can continue directly over LAN."
        };
        let max_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 390.0);
        egui::Window::new(title)
            .id(egui::Id::new("offline_lan_modal"))
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width(max_w)
            .max_width(max_w)
            .show(ctx, |ui| {
                ui.label(RichText::new(body).size(12.5).color(Palette::for_ui(ui).text_secondary));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel").clicked() {
                        cancel = true;
                    }
                    if widgets::accent_button_sized(
                        ui,
                        "Continue on LAN",
                        SENDME_COLOR,
                        egui::vec2(148.0, 32.0),
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                });
            });
        if cancel {
            self.pending_offline_lan = None;
            self.pairing.pending_offer_target = None;
        } else if confirm {
            if let Some(action) = self.pending_offline_lan.take() {
                self.offline_lan_once = true;
                match action {
                    PendingOfflineLanAction::StartSend => {
                        self.start_send_inner(false, true);
                    }
                    PendingOfflineLanAction::StartReceive { peer_vpn, expected_hash } => {
                        self.start_receive_inner(false, expected_hash, true, peer_vpn);
                    }
                    PendingOfflineLanAction::ResendDraft(draft) => {
                        if self.restore_send_draft(draft) {
                            self.start_send_inner(false, true);
                        } else {
                            self.offline_lan_once = false;
                        }
                    }
                    PendingOfflineLanAction::ResumeCrocHistory(req) => {
                        self.offline_lan_once = false;
                        let mut req = *req;
                        req.local_only = true;
                        req.resume_relay = None;
                        req.resume_relay_password = None;
                        req.no_local = false;
                        self.finish_croc_history_resume(req);
                    }
                }
            }
        }
    }

    pub(crate) fn ensure_online_for_transfer(&mut self, allow_lan_croc: bool) -> bool {
        if allow_lan_croc || (self.online_check)() {
            return true;
        }
        self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
        false
    }

    pub(crate) fn ensure_online_for_action(&mut self) -> bool {
        if (self.online_check)() {
            return true;
        }
        self.show_toast(app_update::OFFLINE_CHECK_MESSAGE.to_owned(), WARNING);
        false
    }

    pub(crate) fn easy_receive_code(&self) -> &str {
        self.receive_code.trim()
    }

    /// Render the Croc browser Copy Link button and copy `qr_payload` to clipboard.
    pub(crate) fn reset_cycle_progress_fields(&mut self, next_phase: TransferPhase) {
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

    pub(crate) fn copy_with_toast(&mut self, ctx: &egui::Context, text: String, toast: &str) {
        ctx.copy_text(text);
        self.show_toast(toast.to_string(), SUCCESS);
    }

    pub(crate) fn copy_browser_link_button(
        &mut self,
        ui: &mut egui::Ui,
        qr_payload: &str,
        accent: Color32,
    ) {
        if accent_button_sized(ui, "Copy Link", accent, Vec2::new(100.0, 24.0)).clicked() {
            self.copy_with_toast(ui.ctx(), qr_payload.to_owned(), "Browser link copied");
        }
    }

}
