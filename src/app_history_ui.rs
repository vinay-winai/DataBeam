use crate::*;
use eframe::egui;
use std::path::PathBuf;
use egui::RichText;

impl DataBeamApp {
    pub(crate) fn show_history_page(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        let is_basic = self.is_basic_mode();
        section_header_icon(ui, UiIcon::History, if is_basic { "History" } else { "Transfer history" });
        let Some(directory) = Self::croc_history_path() else {
            ui.label("Transfer history is unavailable.");
            return;
        };
        let busy = self.transfer_state == TransferState::Running;
        let mut selected_native = None;
        let mut resend_entry: Option<croc_history::SendEntry> = None;

        card_frame(ui, |ui| {
            let info = p.tone(SemanticTone::Info);
            ui.scope(|ui| {
                let style = ui.style_mut();
                style.visuals.selection.bg_fill = info.fill;
                style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, info.text);
                style.visuals.widgets.active.bg_fill = info.fill;
                style.visuals.widgets.active.weak_bg_fill = info.fill;
                style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, info.border);
                style.visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, info.text);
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
                if !is_basic {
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
                }
            });
        });
        ui.add_space(6.0);

        enum HistoryAction {
            OpenFolder(PathBuf),
            Unwrap(usize),
            ViewText(usize),
            CopyText(usize),
            ViewSendText(usize),
            CopySendText(usize),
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
                    if !is_basic && !croc_history::item_matches(entry, self.history_status_filter, self.history_engine_filter) {
                        continue;
                    }
                    any_matching = true;
                    ui.push_id(&entry.id, |ui| {
                        card_frame(ui, |ui| {
                            ui.label(RichText::new(title).strong());
                            let status = if entry.complete { "Received" }
                                else if entry.ready_to_save { "Ready to save" }
                                else { "Paused" };
                            if entry.is_text {
                                let size_part = if entry.total > 0 {
                                    format!(" · {}", backend::format_size_unit(entry.total))
                                } else {
                                    String::new()
                                };
                                if is_basic {
                                    ui.label(format!("{status}{size_part}"));
                                } else {
                                    ui.label(format!("{} · {status}{size_part}", entry.mode.label()));
                                }
                            } else if is_basic {
                                ui.label(format!("{status} · {} of {}", backend::format_size_unit(entry.done), backend::format_size_unit(entry.total)));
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
                                    (entry.total > 0).then_some(entry.total),
                                    entry.route,
                                    entry.direct_link_kind.as_deref(),
                                );
                            }
                            if !entry.complete && !entry.error.is_empty() {
                                let err_text = if is_basic { Self::basic_error_text(&entry.error, true) } else { entry.error.as_str() };
                                ui.label(RichText::new(err_text).color(p.text_muted));
                            }
                            ui.add_space(4.0);
                            ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                                if entry.complete && entry.is_text {
                                    if tone_button(ui, "View", None, SemanticTone::Info, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::ViewText(index));
                                    }
                                    if tone_button(ui, if is_basic { "Copy" } else { "Copy text" }, Some(UiIcon::Copy), SemanticTone::Success, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::CopyText(index));
                                    }
                                } else if entry.complete {
                                    if tone_button(ui, if is_basic { "Open" } else { "Open folder" }, Some(UiIcon::Folder), SemanticTone::Success, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::OpenFolder(entry.location().to_path_buf()));
                                    }
                                    if !is_basic && entry.wrapper.is_some() && tone_button(ui, "Unwrap", None, SemanticTone::Secondary, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::Unwrap(index));
                                    }
                                } else if tone_button(ui, if is_basic { "Continue" } else { "Resume" }, Some(UiIcon::Receive), SemanticTone::Primary, ButtonSize::Small).clicked() {
                                    if entry.mode == croc_history::ReceiveMode::Croc {
                                        action = Some(HistoryAction::ResumeCroc(index));
                                    } else {
                                        action = Some(HistoryAction::ResumeNative(index));
                                    }
                                }
                                let rm_label = if is_basic { "Remove" } else if entry.complete { "Remove from history" } else { "Discard partial files" };
                                if link_button(ui, rm_label, SemanticTone::Destructive).clicked() {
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
                    if !is_basic && !croc_history::item_matches(entry, self.history_status_filter, self.history_engine_filter) {
                        continue;
                    }
                    any_matching = true;
                    ui.push_id(&entry.id, |ui| {
                        card_frame(ui, |ui| {
                            ui.label(RichText::new(&entry.title).strong());
                            let status = if entry.complete { "Sent" } else { "Incomplete" };
                            let mode_note = if !is_basic && entry.broadcast { " · Broadcast" } else { "" };
                            let size_part = if entry.total > 0 {
                                format!(" · {}", backend::format_size_unit(entry.total))
                            } else {
                                String::new()
                            };
                            if is_basic {
                                ui.label(format!("{status}{size_part}"));
                            } else {
                                ui.label(format!("{}{mode_note} · {status}{size_part}", entry.mode.label()));
                            }
                            Self::history_metadata_label(
                                ui,
                                p,
                                entry.completed_at.or(Some(entry.updated)),
                                entry.elapsed_ms,
                                (entry.complete && entry.total > 0).then_some(entry.total),
                                entry.route,
                                entry.direct_link_kind.as_deref(),
                            );
                            if !entry.complete && !entry.error.is_empty() {
                                let err_text = if is_basic { Self::basic_error_text(&entry.error, false) } else { entry.error.as_str() };
                                ui.label(RichText::new(err_text).color(p.text_muted));
                            }
                            ui.add_space(4.0);
                            ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                                if entry.text.as_deref().is_some_and(|t| !t.is_empty()) {
                                    if tone_button(ui, "View", None, SemanticTone::Info, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::ViewSendText(index));
                                    }
                                    if tone_button(ui, if is_basic { "Copy" } else { "Copy text" }, Some(UiIcon::Copy), SemanticTone::Success, ButtonSize::Small).clicked() {
                                        action = Some(HistoryAction::CopySendText(index));
                                    }
                                }
                                if entry.can_resend() && tone_button(ui, if is_basic { "Send again" } else { "Resend" }, Some(UiIcon::Send), SemanticTone::Primary, ButtonSize::Small).clicked() {
                                    action = Some(HistoryAction::Resend(index));
                                }
                                if link_button(ui, if is_basic { "Remove" } else { "Remove from history" }, SemanticTone::Destructive).clicked() {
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
            Some(HistoryAction::ViewSendText(index) | HistoryAction::CopySendText(index)) => {
                let is_copy = matches!(action, Some(HistoryAction::CopySendText(_)));
                if let Some(entry) = self.cached_send_history.get(index) {
                    if let Some(text) = entry.text.clone().filter(|t| !t.is_empty()) {
                        if is_copy {
                            self.copy_with_toast(ui.ctx(), text, "Text copied");
                        } else {
                            self.history_view_text = Some((entry.title.clone(), text));
                            self.history_text_copied_until = None;
                        }
                    }
                }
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
            let allow_lan = self.allows_offline_lan_croc(draft.tool, draft.browser);
            if !allow_lan && !(self.online_check)() {
                if Self::can_offer_offline_lan_send(draft.tool, draft.browser) {
                    self.pending_offline_lan = Some(PendingOfflineLanAction::ResendDraft(draft));
                } else {
                    self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
                }
            } else if self.restore_send_draft(draft) {
                self.start_send_inner(false, true);
            }
        }
    }

    pub(crate) fn show_croc_history(&mut self, ctx: &egui::Context) {
        self.render_croc_sas_prompt(ctx);
        self.render_croc_partial_prompt(ctx);
        let Some(directory) = Self::croc_history_path() else { return; };
        let send_directory = directory.join("send");
        let busy = self.transfer_state == TransferState::Running;
        if busy {
            if let Some(entry_id) = self.history_review_entry.clone() {
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
                let fresh = self.pending_review_cache.as_ref().is_some_and(|(cached_id, at, _)| {
                    cached_id == &entry_id && at.elapsed() < std::time::Duration::from_secs(1)
                });
                if !fresh {
                    let found = croc_history::pending_review(&directory, &entry_id).is_some();
                    self.pending_review_cache = Some((entry_id.clone(), std::time::Instant::now(), found));
                }
                let has_review = self
                    .pending_review_cache
                    .as_ref()
                    .is_some_and(|(cached_id, _, found)| cached_id == &entry_id && *found);
                if let Some(review) = has_review.then(|| croc_history::pending_review(&directory, &entry_id)).flatten() {
                    let mut open = true;
                    let mut answer = None;
                    let review_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
                    let is_basic = self.is_basic_mode();
                    let review_title = if is_basic { "Review updated files" } else { "Review updated Croc files" };
                    egui::Window::new(review_title).open(&mut open)
                        .collapsible(false)
                        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                        .default_width(review_w)
                        .max_width(review_w)
                        .show(ctx, |ui| {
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
                                let cancel_label = if is_basic { "Keep current" } else { "Keep partial files" };
                                let apply_label = if is_basic { "Update and continue" } else { "Apply changes and resume" };
                                if ui.button(cancel_label).clicked() { answer = Some(false); }
                                if ui.button(apply_label).clicked() { answer = Some(true); }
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
        if let Some(review) = self.pending_sendme_review.clone() {
            enum SendmeReviewAnswer {
                Keep,
                Apply,
                ReplaceFresh,
                FreeUpSpace,
                RecheckSpace,
            }
            let mut open = true;
            let mut answer: Option<SendmeReviewAnswer> = None;
            let is_basic = self.is_basic_mode();
            let review_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
            let title = if is_basic { "Review updated files" } else { "Review updated Sendme files" };
            egui::Window::new(title)
                .open(&mut open)
                .collapsible(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(review_w)
                .max_width(review_w)
                .show(ctx, |ui| {
                    let p = Palette::for_ui(ui);
                    if let Some(warning) = review.storage_warning.as_deref() {
                        let shown_warning = if review.can_delete_old_to_fit {
                            warning.strip_suffix(" Free up space and try again.").unwrap_or(warning)
                        } else {
                            warning
                        };
                        ui.label(RichText::new(shown_warning).color(p.warning_text).strong());
                        let note = if review.can_delete_old_to_fit {
                            format!(
                                "Deleting your saved partial files ({}) frees enough space to download the updated files from scratch.",
                                backend::format_size_unit(review.diff.old_store_bytes),
                            )
                        } else {
                            "Free up space first. Your saved partial files will stay untouched.".to_string()
                        };
                        ui.label(RichText::new(note).size(11.5).color(p.text_secondary));
                        ui.add_space(6.0);
                    }
                    let summary = if review.storage_warning.is_some() && review.can_delete_old_to_fit {
                        "Starting fresh downloads all files from 0%. Removed files are excluded when saving."
                    } else {
                        "Unchanged files keep their progress. Removed files are excluded when saving."
                    };
                    ui.label(summary);
                    if review.diff.unchanged_count > 0 {
                        ui.label(
                            RichText::new(format!(
                                "Unchanged: {} file(s) ({})",
                                review.diff.unchanged_count,
                                backend::format_size_unit(review.diff.unchanged_bytes)
                            ))
                            .size(11.5)
                            .color(p.text_secondary),
                        );
                    }
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        for (label, files) in [
                            ("Replace", &review.diff.replaced),
                            ("Add", &review.diff.added),
                            ("Remove", &review.diff.removed),
                        ] {
                            if !files.is_empty() {
                                ui.label(RichText::new(label).strong());
                                for file in files {
                                    ui.label(file.as_str());
                                }
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let cancel_label = if is_basic { "Keep current" } else { "Keep partial files" };
                        let apply_label = if is_basic { "Update and continue" } else { "Apply changes and resume" };
                        if ui.button(cancel_label).clicked() {
                            answer = Some(SendmeReviewAnswer::Keep);
                        }
                        if review.storage_warning.is_none() {
                            if ui.button(apply_label).clicked() {
                                answer = Some(SendmeReviewAnswer::Apply);
                            }
                        } else {
                            if review.can_delete_old_to_fit {
                                if tone_button(
                                    ui,
                                    "Delete old & start fresh",
                                    Some(UiIcon::Trash),
                                    SemanticTone::Destructive,
                                    ButtonSize::Small,
                                )
                                .clicked()
                                {
                                    answer = Some(SendmeReviewAnswer::ReplaceFresh);
                                }
                            } else if tone_button(
                                ui,
                                "Free up space",
                                Some(UiIcon::Trash),
                                SemanticTone::Warning,
                                ButtonSize::Small,
                            )
                            .clicked()
                            {
                                answer = Some(SendmeReviewAnswer::FreeUpSpace);
                            }
                            if ui.button("Recheck space").clicked() {
                                answer = Some(SendmeReviewAnswer::RecheckSpace);
                            }
                        }
                    });
                });
            if let Some(choice) = answer.or_else(|| (!open).then_some(SendmeReviewAnswer::Keep)) {
                match choice {
                    SendmeReviewAnswer::RecheckSpace => {
                        let (fresh_warn, fresh_can_delete) = self.evaluate_sendme_review_storage(
                            &review.blob_dir,
                            &review.diff,
                            review.tool,
                            &review.old_ticket,
                        );
                        if let Some(ref mut pending) = self.pending_sendme_review {
                            pending.storage_warning = fresh_warn.clone();
                            pending.can_delete_old_to_fit = fresh_can_delete;
                        }
                        if fresh_warn.is_none() {
                            self.show_toast("Enough space is now available to resume.".to_string(), SUCCESS);
                        }
                    }
                    SendmeReviewAnswer::Apply => {
                        self.pending_sendme_review = None;
                        if let Err(err) = backend::rekey_sendme_store(&review.old_ticket, &review.new_ticket, &review.blob_dir) {
                            self.show_toast(format!("Could not reuse saved files: {err}"), WARNING);
                        }
                        self.launch_reviewed_sendme_transfer(review);
                    }
                    SendmeReviewAnswer::ReplaceFresh => {
                        if self.sendme_replace_delete_job.is_none() {
                            let (fresh_warn, fresh_can_delete) = self.evaluate_sendme_review_storage(
                                &review.blob_dir,
                                &review.diff,
                                review.tool,
                                &review.old_ticket,
                            );
                            if fresh_warn.is_none() {
                                self.pending_sendme_review = None;
                                self.show_toast(
                                    "Enough space is now available. Resuming with your saved partial files.".to_string(),
                                    SUCCESS,
                                );
                                if let Err(err) = backend::rekey_sendme_store(&review.old_ticket, &review.new_ticket, &review.blob_dir) {
                                    self.show_toast(format!("Could not reuse saved files: {err}"), WARNING);
                                }
                                self.launch_reviewed_sendme_transfer(review);
                            } else if !fresh_can_delete {
                                if let Some(ref mut pending) = self.pending_sendme_review {
                                    pending.storage_warning = fresh_warn;
                                    pending.can_delete_old_to_fit = false;
                                }
                                self.show_toast(
                                    "Available space changed. Your existing partial files were kept.".to_string(),
                                    WARNING,
                                );
                            } else {
                                self.pending_sendme_review = None;
                                let old_hash = native_ticket_to_hex_hash(&review.old_ticket);
                                let old_dir = old_hash.as_deref().map(|h| review.blob_dir.join(format!(".sendme-recv-{h}")));
                                if let Some(dir) = old_dir {
                                    if !dir.exists() {
                                        self.launch_reviewed_sendme_transfer(review);
                                    } else {
                                        let expected_name = dir.file_name().and_then(|n| n.to_str());
                                        let is_symlink = std::fs::symlink_metadata(&dir)
                                            .is_ok_and(|m| m.file_type().is_symlink());
                                        let canonical_ok = !is_symlink
                                            && expected_name.is_some_and(|name| {
                                                std::fs::canonicalize(&dir)
                                                    .ok()
                                                    .zip(std::fs::canonicalize(&review.blob_dir).ok())
                                                    .is_some_and(|(d, b)| d == b.join(name))
                                            });
                                        let moving = dir.join(sendme_native::core::storage::EXPORT_MOVED_MARKER).exists();
                                        if !canonical_ok {
                                            self.keep_old_sendme_partial(
                                                &review,
                                                "Could not verify saved partial folder. Your existing files were kept.",
                                                WARNING,
                                            );
                                        } else if moving {
                                            self.keep_old_sendme_partial(
                                                &review,
                                                "Cannot delete saved files while they are being saved. Your existing files were kept.",
                                                WARNING,
                                            );
                                        } else {
                                            // Capture exact History snapshots before deletion because
                                            // croc_history::entries() filters out records once their cache is gone.
                                            // Removal runs on the UI thread once the worker succeeds (no TOCTOU race
                                            // with concurrent saves, and cancelled jobs never touch receipts).
                                            let canonical_old = blob_cleanup::canonical_or_absolute(&dir);
                                            let stale_entries: Vec<croc_history::ReceiveEntry> =
                                                croc_history::entries(&directory)
                                                    .into_iter()
                                                    .filter(|entry| {
                                                        !entry.complete
                                                            && entry.mode != croc_history::ReceiveMode::Croc
                                                            && entry.native_cache().is_some_and(|c| {
                                                                blob_cleanup::canonical_or_absolute(&c) == canonical_old
                                                            })
                                                    })
                                                    .collect();
                                            let delete_blob_dir = review.blob_dir.clone();
                                            let delete_dir = dir.clone();
                                            let (tx, rx) = mpsc::channel();
                                            let wake = ctx.clone();
                                            backend::spawn_worker(move || {
                                                // Serialize deletion under SENDME_RECEIVE_LOCK and re-verify guards.
                                                let result = backend::delete_verified_sendme_store(
                                                    &delete_blob_dir,
                                                    &delete_dir,
                                                );
                                                let _ = tx.send(result);
                                                wake.request_repaint();
                                            });
                                            self.ticket_verification_status = "Removing old partial files";
                                            self.transfer_state = TransferState::Running;
                                            self.sendme_replace_delete_job = Some(SendmeReplaceDeleteJob {
                                                review,
                                                history_dir: directory.clone(),
                                                stale_entries,
                                                cancelled: false,
                                                rx,
                                            });
                                        }
                                    }
                                } else {
                                    self.keep_old_sendme_partial(
                                        &review,
                                        "Could not verify saved partial folder. Your existing files were kept.",
                                        WARNING,
                                    );
                                }
                            }
                        }
                    }
                    SendmeReviewAnswer::Keep => {
                        self.pending_sendme_review = None;
                        self.keep_old_sendme_partial(&review, "Kept your existing partial files.", ACCENT_BLUE);
                    }
                    SendmeReviewAnswer::FreeUpSpace => {
                        self.pending_sendme_review = None;
                        self.keep_old_sendme_partial(&review, "Kept your existing partial files.", ACCENT_BLUE);
                        self.start_manual_storage_cleanup(ctx);
                    }
                }
            }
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
            let resume_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
            let is_basic = self.is_basic_mode();
            let resume_title = if is_basic { "Resume download" } else { "Resume Croc receive" };
            let mut resume_open = true;
            egui::Window::new(resume_title)
                .open(&mut resume_open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .default_width(resume_w)
                .max_width(resume_w)
                .show(ctx, |ui| {
                let preview_input = normalize_croc_command_code(self.history_code.trim())
                    .unwrap_or_else(|| self.history_code.trim().to_string());
                let preview_browser_public = (!entry.ready_to_save)
                    .then(|| browser_public_relay_override(&preview_input))
                    .flatten();
                let active_relay = self.custom_croc_relay().unwrap_or_default();
                let relay_mismatch_msg = if !entry.ready_to_save
                    && self.pairing.active_local_wifi.is_none()
                    && preview_browser_public.is_none()
                {
                    entry.relay.as_deref().and_then(|saved| {
                        let saved_norm = croc_relays::normalize_relay_for_match(saved);
                        let active_norm = croc_relays::normalize_relay_for_match(&active_relay);
                        if saved_norm != active_norm {
                            Some(if is_basic {
                                "This download needs a different connection setting. Ask the sender to send again.".to_string()
                            } else {
                                let saved_label = if saved.trim().is_empty() { "public relays" } else { saved.trim() };
                                let active_label = if active_relay.trim().is_empty() { "public relays" } else { active_relay.trim() };
                                format!(
                                    "This partial transfer used {saved_label}, which does not match your current relay ({active_label}). Switch your relay in Settings -> Relays to resume it."
                                )
                            })
                        } else {
                            None
                        }
                    })
                } else {
                    None
                };
                if !entry.ready_to_save {
                    ui.label(if can_change { "Enter the sender’s current code. You’ll review any changes to the file list." }
                        else { "Ask the sender to share the same files using the original code." });
                    ui.add_enabled(can_change, egui::TextEdit::singleline(&mut self.history_code));
                    if has_easy_sendme_wire_suffix(&preview_input) {
                        let p = Palette::for_ui(ui);
                        let msg = if is_basic {
                            "This download needs the sender's regular backup code. Ask them to resend using Try backup route."
                        } else {
                            "That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe."
                        };
                        ui.label(
                            RichText::new(msg)
                                .color(p.warning_text)
                                .size(11.0),
                        );
                    } else if !is_basic
                        && self.pairing.active_local_wifi.is_some()
                        && self.pairing.active_local_wifi_uses_custom_relay
                        && self.pairing.active_local_wifi_relay_pass.is_none()
                    {
                        let p = Palette::for_ui(ui);
                        ui.label(
                            RichText::new("Sender uses a custom Croc relay. Select the matching relay (same password) in Settings -> Relays — even for direct Wi-Fi.")
                                .color(p.warning_text)
                                .size(11.0),
                        );
                    } else if !is_basic
                        && self.pairing.active_local_wifi.is_some()
                        && (self.custom_croc_relay().is_some() || self.pairing.active_local_wifi_relay_pass.is_some())
                    {
                        let p = Palette::for_ui(ui);
                        ui.label(
                            RichText::new("Connects directly to the sender over Wi-Fi — no relay server used.")
                                .color(p.text_muted)
                                .size(11.0),
                        );
                    } else if !is_basic && self.custom_croc_relay().is_some() && preview_browser_public.is_some() {
                        let p = Palette::for_ui(ui);
                        ui.label(
                            RichText::new("This browser link uses public relays only. Your custom relay will be skipped for this transfer.")
                                .color(p.warning_text)
                                .size(11.0),
                        );
                    } else if let Some(msg) = &relay_mismatch_msg {
                        let p = Palette::for_ui(ui);
                        ui.label(
                            RichText::new(msg)
                                .color(p.warning_text)
                                .size(11.0),
                        );
                    }
                    if !is_basic {
                        ui.add_space(4.0);
                        self.render_sas_verify_checkbox(ui, false, !busy);
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        if matches!(
                            &self.pending_after_aged_cleanup,
                            Some(PendingAfterAgedCleanup::ResumeCrocHistory(req)) if req.entry_id == entry.id
                        ) {
                            self.pending_after_aged_cleanup = None;
                        }
                        self.history_resume = None;
                        self.cached_resume_can_change_code = None;
                    }
                    let normalized_input = normalize_croc_command_code(self.history_code.trim())
                        .unwrap_or_else(|| self.history_code.trim().to_string());
                    let valid_code = entry.ready_to_save || normalized_input.trim().chars().count() >= 7;
                    if ui.add_enabled(!busy && valid_code, egui::Button::new("Resume")).clicked() {
                        let browser_public_relay = (!entry.ready_to_save)
                            .then(|| browser_public_relay_override(&normalized_input))
                            .flatten();
                        let mut defer_offline_lan = false;
                        if !entry.ready_to_save {
                            let allow_offline = if browser_public_relay.is_some() {
                                self.allows_offline_hotspot_croc(SelectedTool::Croc, true)
                            } else {
                                self.allows_offline_lan_croc(SelectedTool::Croc, false)
                                    || self.allows_offline_hotspot_croc(SelectedTool::Croc, false)
                            };
                            if !allow_offline && !(self.online_check)() {
                                if browser_public_relay.is_none() {
                                    defer_offline_lan = true;
                                } else {
                                    self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
                                    return;
                                }
                            }
                        }
                        if !defer_offline_lan {
                            if let Some(msg) = &relay_mismatch_msg {
                                self.show_toast(msg.clone(), WARNING);
                                return;
                            }
                        }
                        if let Some(reason) = unsupported_croc_link_feature(&normalized_input) {
                            let msg = if is_basic {
                                "This link uses an unsupported feature. Switch to Advanced or ask for a regular code.".to_string()
                            } else {
                                reason
                            };
                            self.show_toast(msg, WARNING);
                            return;
                        }
                        let parsed = parse_croc_receive_input(&normalized_input);
                        let code = parsed.code;
                        if !entry.ready_to_save && has_easy_sendme_wire_suffix(&code) {
                            let msg = if is_basic {
                                "This download needs the sender's backup code. Ask them to resend using Try backup route."
                            } else {
                                "That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe."
                            };
                            self.show_toast(msg.to_string(), WARNING);
                            return;
                        }
                        let (binary, resume_relay, resume_relay_password, no_local) = if entry.ready_to_save {
                            (String::new(), None, None, false)
                        } else {
                            let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
                                self.show_toast(if is_basic { "Backup transfer component is unavailable." } else { "Croc not found" }.to_string(), ERROR);
                                return;
                            };
                            let hotspot_relay = self
                                .pairing
                                .active_local_wifi
                                .as_ref()
                                .map(|s| crate::local_wifi::format_host_port(&s.host_ip, 9009));
                            let (resume_relay, resume_relay_password, no_local) =
                                if defer_offline_lan {
                                    (None, None, false)
                                } else if let Some(hs) = hotspot_relay {
                                    let hs_pass = if let Some(ephemeral) = self.pairing.active_local_wifi_relay_pass.clone() {
                                        Some(ephemeral)
                                    } else if self.pairing.active_local_wifi_uses_custom_relay {
                                        match self.active_custom_croc_relay_and_password() {
                                            Ok(cfg) => cfg.and_then(|(_, pass)| pass),
                                            Err(error) => {
                                                self.show_toast(error, ERROR);
                                                return;
                                            }
                                        }
                                    } else {
                                        None
                                    };
                                    (Some(hs), hs_pass, true)
                                } else if let Some(public_relay) = browser_public_relay.clone() {
                                    (Some(public_relay), None, false)
                                } else {
                                    match self.active_custom_croc_relay_and_password() {
                                        Ok(Some((ep, pass))) => (Some(ep), pass, false),
                                        Ok(None) => (
                                            parsed
                                                .relay
                                                .clone()
                                                .filter(|r| croc_relays::is_known_public_croc_relay(r)),
                                            None,
                                            false,
                                        ),
                                        Err(error) => {
                                            self.show_toast(error, ERROR);
                                            return;
                                        }
                                    }
                                };
                            (binary, resume_relay, resume_relay_password, no_local)
                        };
                        let entry_ready_to_save = entry.ready_to_save;
                        self.refresh_vpn_status();
                        let verify_sas = !self.is_basic_mode() && self.croc_verify_sas_receive;
                        let apply_peer_vpn = !entry_ready_to_save && parsed.peer_vpn;
                        let (wait_secs, _) =
                            self.effective_wait_for_direction(false, true, apply_peer_vpn);
                        let wait_duration = std::time::Duration::from_secs(wait_secs);
                        let alternate_wait = backend::croc_alternate_relay_wait(false, wait_duration);
                        let allow_peer_vpn_wait = self.effective_connection_delay_mode() != ConnectionDelayMode::SevenSec;
                        let req = PendingCrocResume {
                            directory: directory.clone(),
                            entry_id: entry.id.clone(),
                            entry_ready_to_save,
                            code,
                            binary,
                            verify_sas,
                            apply_peer_vpn,
                            allow_peer_vpn_wait,
                            resume_relay,
                            resume_relay_password,
                            no_local,
                            local_only: false,
                            pake_mode: parsed.pake_mode.clone(),
                            alternate_relay_wait: alternate_wait,
                            wait_duration,
                        };
                        if defer_offline_lan {
                            self.pending_offline_lan = Some(PendingOfflineLanAction::ResumeCrocHistory(Box::new(req)));
                        } else if self.aged_cleanup.is_some() {
                            self.defer_for_aged_cleanup(PendingAfterAgedCleanup::ResumeCrocHistory(Box::new(req)));
                        } else {
                            self.finish_croc_history_resume(req);
                        }
                    }
                });
            });
            if !resume_open {
                if matches!(
                    &self.pending_after_aged_cleanup,
                    Some(PendingAfterAgedCleanup::ResumeCrocHistory(req)) if req.entry_id == entry.id
                ) {
                    self.pending_after_aged_cleanup = None;
                }
                self.history_resume = None;
                self.cached_resume_can_change_code = None;
            }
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
                Some(true) if busy => {}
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

    pub(crate) fn history_clear_completed_button(ui: &mut egui::Ui, busy: bool, has_completed: bool) -> bool {
        if !has_completed {
            return false;
        }
        let clicked = ui
            .add_enabled_ui(!busy, |ui| {
                tone_button(ui, "Clear completed", Some(UiIcon::Trash), SemanticTone::Destructive, ButtonSize::Small).clicked()
            })
            .inner;
        ui.add_space(4.0);
        clicked
    }

    pub(crate) fn history_metadata_label(
        ui: &mut egui::Ui,
        p: Palette,
        at: Option<u64>,
        elapsed_ms: Option<u64>,
        total_bytes: Option<u64>,
        route: Option<CrocRoute>,
        direct_link_kind: Option<&str>,
    ) {
        let meta = Self::format_history_metadata(at, elapsed_ms, total_bytes, route, direct_link_kind);
        if !meta.is_empty() {
            ui.label(RichText::new(meta).color(p.text_muted).size(11.5));
        }
    }

    pub(crate) fn history_empty_state_card(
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

    pub(crate) fn finish_croc_history_resume(&mut self, req: PendingCrocResume) {
        self.refresh_vpn_status();
        let Some(fresh_entry) = croc_history::entries(&req.directory)
            .into_iter()
            .find(|e| e.id == req.entry_id)
        else {
            self.history_resume = None;
            self.cached_resume_can_change_code = None;
            self.show_toast("This partial transfer was already cleared.".to_string(), WARNING);
            return;
        };
        let review_entry = req.entry_id;
        let code = req.code;
        match croc_history::start(
            req.directory,
            fresh_entry.destination.clone(),
            &req.binary,
            Some(fresh_entry),
            self.effective_always_unwrap(),
            backend::CrocReceiveOptions {
                code: code.clone(),
                confirm_sas: req.verify_sas,
                local_vpn: self.vpn_detected,
                allow_peer_vpn_wait: req.allow_peer_vpn_wait,
                relay: req.resume_relay,
                relay_password: req.resume_relay_password,
                no_local: req.no_local,
                local_only: req.local_only,
                pake_mode: req.pake_mode,
                alternate_relay_wait: Some(req.alternate_relay_wait),
                reconnect_timeout: Some(req.wait_duration),
                network_watch: (!req.local_only).then(|| self.croc_network_watch(!req.no_local)),
                ..Default::default()
            },
            None,
            if self.pairing.active_local_wifi.is_some() {
                Some("Hotspot".to_owned())
            } else if req.local_only {
                Some("Offline LAN".to_owned())
            } else {
                None
            },
        ) {
            Ok((rx, handle)) => {
                self.switch_tool(SelectedTool::Croc);
                self.croc_browser_send = false;
                self.reset_transfer();
                self.transfer_is_send = Some(false);
                self.active_transfer_local_only = req.local_only;
                self.active_transfer_direct_kind = if self.pairing.active_local_wifi.is_some() {
                    Some("Hotspot")
                } else if req.local_only {
                    Some("Offline LAN")
                } else {
                    None
                };
                if req.apply_peer_vpn {
                    self.peer_vpn_detected = true;
                }
                self.begin_transfer_wait_budget(false, true, req.apply_peer_vpn);
                self.view = AppView::Receive;
                self.receive_code = code.clone();
                self.transfer_code = Some(code);
                self.transfer_rx = Some(rx);
                self.transfer_handle = Some(handle);
                self.transfer_state = TransferState::Running;
                self.transfer_start_time = Some(self.animation_time);
                self.history_resume = None;
                self.cached_resume_can_change_code = None;
                self.history_review_entry = (!req.entry_ready_to_save).then_some(review_entry);
                self.invalidate_history_cache();
            }
            Err(error) => {
                self.show_toast(error.to_string(), ERROR);
            }
        }
    }

    pub(crate) fn show_history_confirm_modal(
        ctx: &egui::Context,
        title: &str,
        prompt: &str,
        confirm_label: &str,
        busy: bool,
    ) -> Option<bool> {
        let mut choice = None;
        let max_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(max_w)
            .max_width(max_w)
            .show(ctx, |ui| {
            ui.label(prompt);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if widgets::destructive_button(ui, confirm_label, false).clicked() {
                        choice = Some(true);
                    }
                });
            });
        });
        choice
    }

}
