use crate::*;
use eframe::egui;
use egui::{Color32, RichText, Vec2};
use std::path::PathBuf;
use std::time::Instant;

impl DataBeamApp {
    pub(crate) fn show_onboarding_chooser(&mut self, ctx: &egui::Context) {
        let p = Palette::for_ctx(ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.bg_window).inner_margin(egui::Margin::symmetric(28, 24)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(28.0);
                        ui.label(RichText::new("Choose how DataBeam looks").size(24.0).strong().color(p.text_primary));
                        ui.add_space(6.0);
                        ui.label(RichText::new("You can switch anytime in Settings.").size(13.0).color(p.text_secondary));
                        ui.add_space(24.0);
                    });
                    let card_w = (ui.available_width()).min(460.0);
                    let pad = ((ui.available_width() - card_w) * 0.5).max(0.0);
                    let mut picked: Option<UiMode> = None;
                    for (mode, title, badges, body, emphasized) in [
                        (
                            UiMode::Basic,
                            "Basic",
                            &[("Recommended default", EAZYSENDME_COLOR)][..],
                            "Send and receive files or text in a few clicks with smart defaults. Uses simple codes for sending files and text.",
                            true,
                        ),
                        (
                            UiMode::Advanced,
                            "Advanced",
                            &[("Croc", CROC_COLOR), ("Sendme", SENDME_COLOR)][..],
                            "Exposes all engines (Croc, Sendme, EasySendMe) and options including routing, custom relays, 2FA code words, and diagnostics.",
                            false,
                        ),
                    ] {
                        ui.horizontal(|ui| {
                            if pad > 0.0 {
                                ui.add_space(pad);
                            }
                            let stroke_w = if emphasized { 1.5_f32 } else { 1.0_f32 };
                            let stroke = if emphasized {
                                egui::Stroke::new(stroke_w, EAZYSENDME_COLOR)
                            } else {
                                egui::Stroke::new(stroke_w, p.border_subtle)
                            };
                            let inner_w = (card_w - 36.0 - stroke_w * 2.0).max(160.0);
                            let card_id = ui.id().with(("onboarding_card", title));
                            let hovered = ui.ctx().input(|i| i.pointer.hover_pos())
                                .zip(ui.ctx().memory(|m| m.area_rect(card_id)))
                                .is_some_and(|(pos, r)| r.contains(pos));
                            let fill = if hovered { p.bg_card_hover } else { p.bg_card };
                            let inner_resp = egui::Frame::NONE
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(CARD_ROUNDING)
                                .inner_margin(egui::Margin::symmetric(18, 16))
                                .show(ui, |ui| {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(inner_w, 0.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_width(inner_w);
                                            horizontal_center_row(ui, 24.0, |ui| {
                                                ui.label(RichText::new(title).size(18.0).strong().color(p.text_primary));
                                                if !badges.is_empty() {
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        for &(badge_text, badge_fill) in badges.iter().rev() {
                                                            egui::Frame::NONE
                                                                .fill(badge_fill)
                                                                .corner_radius(PILL_ROUNDING)
                                                                .inner_margin(egui::Margin::symmetric(9, 2))
                                                                .show(ui, |ui| {
                                                                    ui.label(RichText::new(badge_text).size(11.0).strong().color(contrast_text_color(badge_fill)));
                                                                });
                                                        }
                                                    });
                                                }
                                            });
                                            ui.add_space(6.0);
                                            ui.add(egui::Label::new(RichText::new(body).size(12.5).color(p.text_secondary)).wrap());
                                        },
                                    );
                                });
                            let resp = ui
                                .interact(inner_resp.response.rect, card_id, egui::Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.clicked() {
                                picked = Some(mode);
                            }
                        });
                        ui.add_space(12.0);
                    }
                    if let Some(mode) = picked {
                        self.apply_ui_mode(mode);
                        self.persist_user_settings();
                    }
                });
            });
    }

    pub(crate) fn show_top_bar(&mut self, ctx: &egui::Context) {
        // ── Top Bar ─────────────────────────────────────────
        let p = Palette::for_ctx(ctx);
        let is_basic = self.is_basic_mode();
        let narrow = ctx.available_rect().width() < WINDOW_MIN_W;
        let show_vpn = !is_basic && self.vpn_status_badge().is_some();
        let vpn_height = match (show_vpn, narrow) {
            (true, true) => 46.0,
            (true, false) => 26.0,
            (false, _) => 0.0,
        };
        let min_height = if narrow && !is_basic { 70.0 } else { 42.0 } + vpn_height;
        egui::TopBottomPanel::top("top_bar")
            .min_height(min_height)
            .frame(
                egui::Frame::NONE
                    .fill(p.bg_panel)
                    .inner_margin(egui::Margin::symmetric(12, 7)),
            )
            .show(ctx, |ui| {
                let (engine_color, engine_name) = if is_basic {
                    (EAZYSENDME_COLOR, "")
                } else {
                    match self.selected_tool {
                        SelectedTool::Croc => (CROC_COLOR, "Croc"),
                        SelectedTool::Sendme => (SENDME_COLOR, "Sendme"),
                        SelectedTool::EazySendme => (EAZYSENDME_COLOR, "EasySendMe"),
                    }
                };
                let mut tools_on_second_row = !is_basic;
                ui.horizontal_wrapped(|ui| {
                    let accent = engine_color;
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().button_padding.x = 7.0;

                    ui.scope(|ui| {
                        let mut style = (*ui.style()).as_ref().clone();
                        style.visuals.widgets.active.bg_fill = accent;
                        style.visuals.widgets.active.fg_stroke =
                            egui::Stroke::new(1.0_f32, contrast_text_color(accent));
                        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, accent);
                        style.visuals.selection.bg_fill = accent;
                        style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, contrast_text_color(accent));
                        ui.set_style(style);

                        let transfer_running = self.transfer_state == TransferState::Running;
                        let tabs: &[(&str, UiIcon, AppView)] = if is_basic {
                            &[
                                ("Send", UiIcon::Send, AppView::Send),
                                ("Receive", UiIcon::Receive, AppView::Receive),
                            ]
                        } else {
                            &[
                                ("Home", UiIcon::Home, AppView::Home),
                                ("Send", UiIcon::Send, AppView::Send),
                                ("Receive", UiIcon::Receive, AppView::Receive),
                            ]
                        };
                        for (label, icon, view) in tabs {
                            let active = self.view == *view;
                            let return_to_active = (self.view == AppView::History
                                && self.history_return_view == *view)
                                || (self.view == AppView::Settings
                                    && self.settings_return_view == *view);
                            let enabled = !transfer_running || active || return_to_active;
                            let ink = if active {
                                contrast_text_color(accent)
                            } else if !enabled {
                                p.text_muted
                            } else {
                                p.text_secondary
                            };
                            let text_galley = ui.painter().layout_no_wrap(
                                (*label).to_owned(),
                                egui::FontId::proportional(12.0),
                                ink,
                            );
                            let size = Vec2::new(14.0 + 5.0 + text_galley.size().x + 16.0, 26.0);
                            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                            let resp = if enabled {
                                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                            } else {
                                resp.on_disabled_hover_text("Finish or stop the active transfer first.")
                            };
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::SelectableLabel, enabled, *label));
                            if ui.is_rect_visible(rect) {
                                let fill = if active {
                                    accent
                                } else if resp.hovered() && enabled {
                                    p.bg_card_hover
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if fill != Color32::TRANSPARENT {
                                    ui.painter().rect_filled(rect, BUTTON_ROUNDING, fill);
                                }
                                let start_x = rect.left() + 8.0;
                                paint_icon(
                                    ui.painter(),
                                    egui::Rect::from_center_size(egui::Pos2::new(start_x + 7.0, rect.center().y), Vec2::splat(14.0)),
                                    *icon,
                                    ink,
                                );
                                ui.painter().galley(
                                    egui::Pos2::new(start_x + 19.0, rect.center().y - text_galley.size().y * 0.5),
                                    text_galley,
                                    ink,
                                );
                            }
                            if enabled && resp.clicked() && self.view != *view {
                                self.view = *view;
                                if !transfer_running {
                                    self.croc_browser_send = false;
                                    // Clear receive/transfer state when switching tabs, but keep selected Send items.
                                    self.receive_code.clear();
                                    self.reset_transfer();
                                }
                            }
                        }

                        let header_icon_size = 28.0;
                        let history_active = self.view == AppView::History;
                        if icon_button(
                            ui,
                            UiIcon::History,
                            if history_active { SemanticTone::Info } else { SemanticTone::Secondary },
                            if is_basic { "History" } else { "Transfer history" },
                            header_icon_size,
                        ).clicked() {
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
                                    AppView::History | AppView::Settings => if is_basic { AppView::Send } else { AppView::Home },
                                    AppView::Home if is_basic => AppView::Send,
                                    other => other,
                                };
                            }
                        }

                        let unread_news = self.troubleshoot_news.has_unread();
                        let troubleshoot_button = icon_button(
                            ui,
                            UiIcon::Help,
                            SemanticTone::Secondary,
                            if unread_news {
                                "New troubleshooting guide or release news"
                            } else {
                                "Open troubleshooting guide and release news"
                            },
                            header_icon_size,
                        );
                        if unread_news {
                            notification_dot(ui, &troubleshoot_button);
                        }
                        if troubleshoot_button.clicked() && self.ensure_online_for_action() {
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

                    if is_basic {
                        let icon_w = 28.0;
                        let right_w = icon_w * 2.0 + ui.spacing().item_spacing.x;
                        let space = ui.available_size_before_wrap().x - right_w - ui.spacing().item_spacing.x;
                        if space > 0.0 {
                            ui.add_space(space);
                        }
                        self.show_basic_quick_actions_button(ui, icon_w);
                        self.show_settings_icon_button(ui, icon_w, true);
                    } else {
                        let tools_width = status_badge_width(ui, engine_name)
                            + ui.spacing().item_spacing.x
                            + 28.0;
                        if ui.available_size_before_wrap().x >= tools_width {
                            self.show_header_tools(ui, engine_name, engine_color);
                            tools_on_second_row = false;
                        }
                    }
                });
                if tools_on_second_row {
                    ui.horizontal(|ui| {
                        self.show_header_tools(ui, engine_name, engine_color);
                    });
                }
                if show_vpn {
                    if let Some(badge) = self.vpn_status_badge() {
                        ui.add_space(2.0);
                        status_badge(ui, &badge, WARNING);
                    }
                }
            });
    }

    fn show_basic_quick_actions_button(&mut self, ui: &mut egui::Ui, size: f32) {
        let p = Palette::for_ui(ui);
        let popup_id = ui.make_persistent_id("basic_quick_actions_popup");
        let resp = icon_button(ui, UiIcon::Bolt, SemanticTone::Secondary, "Quick actions", size);
        if resp.clicked() {
            ui.memory_mut(|mem| mem.toggle_popup(popup_id));
        }
        let locked = self.transfer_state == TransferState::Running;
        let croc_available = self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available);
        let mut close_popup = false;
        let mut open_host = false;
        let mut open_join = false;
        egui::popup::popup_below_widget(
            ui,
            popup_id,
            &resp,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_min_width(225.0);
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                ui.label(RichText::new("SEND").size(10.5).strong().color(p.text_muted));
                if tone_button_enabled(
                    ui,
                    !locked && croc_available,
                    "Send to web browser",
                    Some(UiIcon::Globe),
                    SemanticTone::Secondary,
                    ButtonSize::Small,
                )
                .on_disabled_hover_text(if locked {
                    "Finish or cancel the active transfer first."
                } else {
                    "Browser sharing is not available right now."
                })
                .clicked()
                {
                    self.clear_send_sas_resume_token();
                    self.switch_tool(SelectedTool::Croc);
                    self.reset_transfer();
                    self.basic_broadcast_mode = false;
                    self.croc_text_mode = false;
                    self.croc_browser_send = true;
                    self.view = AppView::Send;
                    close_popup = true;
                }
                ui.add_space(4.0);
                ui.label(RichText::new("DEVICES").size(10.5).strong().color(p.text_muted));
                let pairing_enabled = !self.pairing.load_blocked;
                if tone_button_enabled(ui, pairing_enabled, "Show pairing QR", Some(UiIcon::Qr), SemanticTone::Secondary, ButtonSize::Small)
                    .clicked()
                {
                    open_host = true;
                    close_popup = true;
                }
                if tone_button_enabled(ui, pairing_enabled, "Enter pairing code", Some(UiIcon::Scan), SemanticTone::Secondary, ButtonSize::Small)
                    .clicked()
                {
                    open_join = true;
                    close_popup = true;
                }
                if self.pairing.load_blocked {
                    ui.label(
                        RichText::new("Paired devices storage could not be decrypted. Existing file preserved.")
                            .size(10.5)
                            .color(p.warning_text),
                    );
                } else {
                    ui.add_space(2.0);
                    ui.label(RichText::new("Visible to nearby").size(11.0).color(p.text_secondary));
                    let prev_mode = self.pairing.store.discovery_mode;
                    for (mode, label) in [
                        (crate::pairing::identity::DiscoveryMode::Off, "Off"),
                        (crate::pairing::identity::DiscoveryMode::PairedOnly, "My devices only"),
                        (crate::pairing::identity::DiscoveryMode::EveryoneOnLan, "Everyone nearby"),
                    ] {
                        ui.selectable_value(&mut self.pairing.store.discovery_mode, mode, label);
                    }
                    self.apply_discovery_mode_change(prev_mode);
                    self.render_discovery_warning(ui);
                }
            },
        );
        if close_popup {
            ui.memory_mut(|mem| mem.close_popup());
        }
        if open_host {
            let ctx = ui.ctx().clone();
            self.start_host_modal(&ctx);
        }
        if open_join {
            self.open_pairing_join_modal();
        }
    }

    fn show_settings_icon_button(&mut self, ui: &mut egui::Ui, settings_width: f32, is_basic: bool) {
        let settings_active = self.view == AppView::Settings;
        let settings_resp = icon_button(
            ui,
            UiIcon::Settings,
            if settings_active { SemanticTone::Info } else { SemanticTone::Secondary },
            "Settings",
            settings_width,
        );
        if settings_resp.clicked() {
            if !settings_active {
                self.settings_return_view = match self.view {
                    AppView::History => self.history_return_view,
                    other => other,
                };
                self.view = AppView::Settings;
            } else {
                self.view = match self.settings_return_view {
                    AppView::Settings | AppView::History => if is_basic { AppView::Send } else { AppView::Home },
                    AppView::Home if is_basic => AppView::Send,
                    other => other,
                };
            }
        }
    }

    pub(crate) fn show_header_tools(&mut self, ui: &mut egui::Ui, engine: &str, color: Color32) {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding.x = 7.0;
        let settings_width = 28.0;
        let gap = ui.spacing().item_spacing.x;
        let space = ui.available_size_before_wrap().x - status_badge_width(ui, engine)
            - settings_width - 2.0 * gap;
        if space > 0.0 {
            ui.add_space(space);
        }
        status_badge(ui, engine, color);
        self.show_settings_icon_button(ui, settings_width, false);
    }

    pub(crate) fn croc_history_path() -> Option<PathBuf> {
        Some(Self::settings_file_path()?.parent()?.join("croc-receives"))
    }

    pub(crate) fn send_history_path() -> Option<PathBuf> {
        Some(Self::croc_history_path()?.join("send"))
    }

    pub(crate) fn format_history_metadata(
        timestamp: Option<u64>,
        elapsed_ms: Option<u64>,
        total_bytes: Option<u64>,
        route: Option<CrocRoute>,
        direct_link_kind: Option<&str>,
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
            if let Some(total) = total_bytes.filter(|&b| b > 0 && ms > 0) {
                let bps = (total as f64 / (ms as f64 / 1000.0)).round() as u64;
                if bps > 0 {
                    info.push(format!("Avg {}/s", format_file_size(bps)));
                }
            }
        }
        let route_label = route.map(|r| match r {
            CrocRoute::Direct => "Direct",
            CrocRoute::Derp => "DERP relay",
            CrocRoute::Relay => "Relay",
        });
        match (route_label, direct_link_kind) {
            (Some(r), Some(kind)) => info.push(format!("{r} · {kind}")),
            (Some(r), None) => info.push(r.to_owned()),
            (None, Some(kind)) => info.push(kind.to_owned()),
            (None, None) => {}
        }
        info.join(" · ")
    }

    pub(crate) fn show_engine_info_modal(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn render_croc_sas_prompt(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.croc_sas_prompt.clone() else {
            return;
        };
        let mut open = true;
        let mut decision = None;
        let modal_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
        egui::Window::new("Verify 2FA code words")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(modal_w)
            .max_width(modal_w)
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

    pub(crate) fn render_croc_partial_prompt(&mut self, ctx: &egui::Context) {
        if self.croc_sas_prompt.is_some() {
            return;
        }
        let Some(prompt) = self.croc_partial_prompt.clone() else {
            return;
        };
        let mut open = true;
        let mut action = None;
        let partial_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 430.0);
        egui::Window::new("Continue previous transfer?")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(partial_w)
            .max_width(partial_w)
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


    pub(crate) fn show_home(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        let locked = self.transfer_state == TransferState::Running;
        card_frame(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("DataBeam")
                        .size(26.0)
                        .color(p.text_primary)
                        .strong(),
                );
                ui.label(
                    RichText::new("Drag & drop files anywhere to send")
                        .size(11.5)
                        .color(p.text_muted),
                );
                ui.add_space(10.0);
                let total_gap = 8.0;
                let recv_w = 104.0;
                let hero_w = (ui.available_width() - total_gap - recv_w).clamp(150.0, 320.0);
                let group_w = hero_w + total_gap + recv_w;
                let pad_x = ((ui.available_width() - group_w) * 0.5).max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 42.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if pad_x > 0.0 {
                            ui.add_space(pad_x);
                        }
                        ui.allocate_ui(Vec2::new(hero_w, 42.0), |ui| {
                            if tone_button_enabled(ui, !locked, "Send", Some(UiIcon::Send), SemanticTone::Primary, ButtonSize::Hero).clicked() {
                                self.view = AppView::Send;
                            }
                        });
                        if tone_button_enabled(ui, !locked, "Receive", Some(UiIcon::Receive), SemanticTone::Info, ButtonSize::Standard).clicked() {
                            self.view = AppView::Receive;
                        }
                    },
                );
                ui.add_space(2.0);
            });
        });

        ui.add_space(12.0);
        horizontal_center_row(ui, 22.0, |ui| {
            let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
            paint_icon(ui.painter(), ic_r, UiIcon::Layers, p.text_secondary);
            ui.label(RichText::new("Engine").size(14.0).color(p.text_primary).strong());
            let (info_rect, info) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::click());
            let info = info.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("About transfer engines");
            if info.clicked() {
                self.engine_info_open = !self.engine_info_open;
            }
            let stroke = ui.style().interact(&info).fg_stroke;
            ui.painter().circle_stroke(info_rect.center(), (info_rect.height() - stroke.width) * 0.5, stroke);
            ui.painter().text(
                info_rect.center(),
                egui::Align2::CENTER_CENTER,
                "i",
                egui::FontId::proportional(12.0),
                stroke.color,
            );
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

        ui.add_enabled_ui(!locked, |ui| {
            if let Some(croc) = &croc_status {
                if tool_card(
                    ui, "Croc", "Fast relay · Text & web · Works with croc CLI", croc.available,
                    croc.version.as_deref(), CROC_COLOR, self.selected_tool == SelectedTool::Croc,
                ).clicked() && croc.available {
                    self.switch_tool(SelectedTool::Croc);
                }
            }
            ui.add_space(6.0);
            if let Some(sendme) = &sendme_status {
                let selected = matches!(self.selected_tool, SelectedTool::Sendme | SelectedTool::EazySendme);
                let summary = if self.selected_tool == SelectedTool::EazySendme {
                    "Short code + Sendme · DataBeam apps only"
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

        if let Some(line) = self.croc_update_status_line() {
            ui.add_space(6.0);
            ui.label(RichText::new(line).size(11.0).color(p.text_muted).italics());
        }

        ui.add_space(12.0);
        section_header_icon(ui, UiIcon::Bolt, "Quick actions");
        ui.add_space(6.0);

        let croc_available = croc_status.is_some_and(|status| status.available);
        let sendme_available = sendme_status.is_some_and(|status| status.available);
        ui.label(RichText::new("SEND").size(10.5).strong().color(p.text_muted));
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            for (label, icon, text_mode) in [
                ("Croc files", UiIcon::File, false),
                ("Croc text", UiIcon::Text, true),
            ] {
                if tone_button_enabled(ui, !locked && croc_available, label, Some(icon), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                    if self.selected_tool != SelectedTool::Croc || self.croc_browser_send || self.croc_text_mode != text_mode {
                        self.clear_send_sas_resume_token();
                    }
                    self.switch_tool(SelectedTool::Croc);
                    self.reset_transfer();
                    self.croc_browser_send = false;
                    self.croc_text_mode = text_mode;
                    self.view = AppView::Send;
                }
            }
            if tone_button_enabled(ui, !locked && croc_available, "Send to browser", Some(UiIcon::Globe), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                self.clear_send_sas_resume_token();
                self.switch_tool(SelectedTool::Croc);
                self.reset_transfer();
                self.croc_text_mode = false;
                self.croc_browser_send = true;
                self.view = AppView::Send;
            }
            if tone_button_enabled(ui, !locked && croc_available && sendme_available, "EasySendMe", Some(UiIcon::Send), SemanticTone::Secondary, ButtonSize::Small)
                .on_hover_text("Send files with a short code")
                .clicked()
            {
                self.switch_tool(SelectedTool::EazySendme);
                self.reset_transfer();
                self.view = AppView::Send;
            }
            if tone_button_enabled(ui, !locked && sendme_available, "Broadcast", Some(UiIcon::Broadcast), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                self.switch_tool(SelectedTool::Sendme);
                self.reset_transfer();
                self.sendme_one_shot = false;
                self.mark_settings_dirty();
                self.view = AppView::Send;
            }
        });

        ui.add_space(8.0);
        ui.label(RichText::new("DEVICES").size(10.5).strong().color(p.text_muted));
        ui.add_space(2.0);
        let pairing_enabled = !self.pairing.load_blocked;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            if tone_button_enabled(ui, pairing_enabled, "Show pairing QR", Some(UiIcon::Qr), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                let ctx = ui.ctx().clone();
                self.start_host_modal(&ctx);
            }
            if tone_button_enabled(ui, pairing_enabled, "Enter pairing code", Some(UiIcon::Scan), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                self.open_pairing_join_modal();
            }
            self.render_discovery_pill(ui);
        });
        if self.pairing.load_blocked {
            ui.label(
                RichText::new("Paired devices storage could not be decrypted. Existing file preserved.")
                    .size(10.5)
                    .color(p.warning_text),
            );
        }
        self.render_discovery_warning(ui);
    }

    pub(crate) fn show_croc_send_setup(&mut self, ui: &mut egui::Ui, send_locked: bool) {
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
                        if !self.croc_text_mode {
                            self.clear_send_sas_resume_token();
                        }
                        self.croc_text_mode = true;
                    }
                });
                if self.croc_text_mode {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Text to send").color(p.text_secondary).size(11.0));
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                            if !self.croc_text_value.is_empty()
                                && accent_icon_button(
                                    ui,
                                    UiIcon::Close,
                                    p.bg_clear_btn,
                                    Vec2::new(24.0, 22.0),
                                    "Clear text",
                                )
                                .clicked()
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
                        RichText::new("Custom codes are disabled in Send to browser so the link uses your fastest relay reliably. Transfers here use public relays only.")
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
                                && accent_icon_button(
                                    ui,
                                    UiIcon::Close,
                                    p.bg_clear_btn,
                                    Vec2::new(24.0, 22.0),
                                    "Clear code",
                                )
                                .clicked()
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
                            RichText::new("At least 7 characters; cannot end with -esm.")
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

    pub(crate) fn show_custom_relay_active_row(&mut self, ui: &mut egui::Ui, top_space: f32, bottom_space: f32) {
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
            .stroke(egui::Stroke::new(1.0_f32, p.border_subtle))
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

    pub(crate) fn show_sendme_blob_dir_setup(&mut self, ui: &mut egui::Ui, locked: bool) {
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
                        if accent_icon_button(
                            ui,
                            UiIcon::Folder,
                            self.engine_color(),
                            Vec2::new(32.0, 22.0),
                            "Choose folder",
                        )
                        .clicked()
                        {
                            self.launch_picker(ui.ctx(), PickerRequest::SendmeBlobFolder);
                        }
                        if self.sendme_blob_custom_dir.is_some()
                            && accent_icon_button(
                                ui,
                                UiIcon::Close,
                                p.bg_clear_btn,
                                Vec2::new(24.0, 22.0),
                                "Clear folder",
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

    pub(crate) fn show_send(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        let is_basic = self.is_basic_mode();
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
                    restore = ui.button(if is_basic { "Send again" } else { "Resend" }).clicked();
                    clear = ui.button(if is_basic { "Dismiss" } else { "Clear transfer card" }).clicked();
                });
            });
            if let Some(draft) = restore.then(|| draft.clone()) {
                let allow_lan_croc = self.allows_offline_lan_croc(draft.tool, draft.browser);
                if !allow_lan_croc && !(self.online_check)() {
                    if Self::can_offer_offline_lan_send(draft.tool, draft.browser) {
                        self.pending_offline_lan = Some(PendingOfflineLanAction::ResendDraft(draft));
                    } else {
                        self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
                    }
                } else if self.restore_send_draft(draft) {
                    self.start_send_inner(false, true);
                }
            }
            if clear {
                self.clear_send_draft();
            }
            ui.add_space(8.0);
        }
        section_header_icon(ui, UiIcon::Send, "Send");
        if self.transfer_state == TransferState::Running {
            ui.add_space(4.0);
            self.show_transfer_status(ui);
            ui.add_space(6.0);
            let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
            card_frame(ui, |ui| {
                if croc_text_mode {
                    ui.label(RichText::new("Text message").size(12.0).color(p.text_secondary));
                } else {
                    let count = self.send_items.len();
                    let word = if count == 1 { "item" } else { "items" };
                    let total = self.total_size();
                    let size_txt = if total > 0 { format!(" · {}", format_file_size(total)) } else { String::new() };
                    ui.label(RichText::new(format!("{count} {word}{size_txt}")).size(12.0).color(p.text_secondary));
                }
            });
            return;
        }
        if is_basic {
            if self.transfer_state == TransferState::Idle
                && !self.croc_text_mode
                && !self.croc_browser_send
                && !self.basic_broadcast_mode
                && self.basic_restored_tool != Some(self.selected_tool)
                && self.selected_tool != SelectedTool::EazySendme
            {
                self.selected_tool = SelectedTool::EazySendme;
            }
            let send_locked = self.transfer_state == TransferState::Running;
            if self.transfer_state == TransferState::Idle {
                ui.add_space(4.0);
                ui.add_enabled_ui(!send_locked, |ui| {
                    ui.horizontal(|ui| {
                        let is_text = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
                        let is_group = self.selected_tool == SelectedTool::Sendme && self.basic_broadcast_mode;
                        let files_color = if !is_text && (self.croc_browser_send || !is_group) { EAZYSENDME_COLOR } else { p.bg_button_muted };
                        let text_color = if is_text { EAZYSENDME_COLOR } else { p.bg_button_muted };
                        if accent_button_sized(ui, "Files", files_color, Vec2::new(82.0, 28.0)).clicked()
                            && (is_text || is_group)
                        {
                            self.croc_text_mode = false;
                            self.basic_broadcast_mode = false;
                            self.basic_restored_tool = None;
                            if !self.croc_browser_send {
                                self.selected_tool = SelectedTool::EazySendme;
                            }
                        }
                        if accent_button_sized(ui, "Text", text_color, Vec2::new(82.0, 28.0)).clicked() && !is_text {
                            self.basic_broadcast_mode = false;
                            self.basic_restored_tool = None;
                            self.croc_text_mode = true;
                            self.selected_tool = SelectedTool::Croc;
                        }
                    });
                    if !self.croc_browser_send && !(self.selected_tool == SelectedTool::Croc && self.croc_text_mode) {
                        ui.add_space(4.0);
                        let mut group_share = self.basic_broadcast_mode;
                        if widgets::checkbox(ui, &mut group_share, "Send to multiple people", EAZYSENDME_COLOR).changed() {
                            self.basic_broadcast_mode = group_share;
                            self.selected_tool = if group_share { SelectedTool::Sendme } else { SelectedTool::EazySendme };
                        }
                        if self.basic_broadcast_mode {
                            ui.label(RichText::new("Anyone with this code can download until you click Cancel.").size(11.0).color(p.text_muted));
                        }
                    }
                });
            }
        } else {
            self.show_sendme_modes(ui, self.transfer_state == TransferState::Running);
        }
        if self.selected_tool == SelectedTool::Croc && self.croc_browser_send {
            ui.add_space(6.0);
            card_frame(ui, |ui| {
                horizontal_center_row(ui, 24.0, |ui| {
                    ui.label(RichText::new("Share with a browser").strong().color(p.text_primary));
                    if is_basic && self.transfer_state == TransferState::Idle {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tone_button(ui, "Back", None, SemanticTone::Ghost, ButtonSize::Small).clicked() {
                                self.croc_browser_send = false;
                                self.croc_text_mode = false;
                                self.basic_broadcast_mode = false;
                                self.basic_restored_tool = None;
                                self.selected_tool = SelectedTool::EazySendme;
                            }
                        });
                    }
                });
                ui.label(
                    RichText::new("Choose files or text below, start sending, then share the browser link or let the receiver scan the QR code.")
                        .size(12.0)
                        .color(p.text_secondary),
                );
            });
            ui.add_space(8.0);
        }
        ui.add_space(4.0);
        let send_locked = self.transfer_state == TransferState::Running;
        let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;

        if self.selected_tool == SelectedTool::Croc && !is_basic {
            self.show_croc_send_setup(ui, send_locked);
            ui.add_space(6.0);
        }

        if is_basic && croc_text_mode {
            card_frame(ui, |ui| {
                ui.label(RichText::new("Text to send").color(p.text_secondary).size(12.0));
                ui.add_space(3.0);
                ui.add_enabled_ui(!send_locked, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.croc_text_value)
                            .id(egui::Id::new("basic_text_payload_input"))
                            .desired_rows(4)
                            .desired_width(ui.available_width())
                            .hint_text("Type or paste text to send"),
                    );
                });
            });
            ui.add_space(6.0);
        }

        if is_basic && !self.croc_browser_send && matches!(self.selected_tool, SelectedTool::EazySendme | SelectedTool::Croc) {
            ui.add_enabled_ui(!send_locked, |ui| {
                let toggle_label = if self.basic_custom_code_expanded { "Hide custom code" } else { "Use a custom code" };
                if tone_button(ui, toggle_label, None, SemanticTone::Ghost, ButtonSize::Small).clicked() {
                    self.basic_custom_code_expanded = !self.basic_custom_code_expanded;
                }
                if self.basic_custom_code_expanded {
                    ui.add_space(4.0);
                    let is_croc = self.selected_tool == SelectedTool::Croc;
                    let code_buf = if is_croc {
                        &mut self.croc_custom_code
                    } else {
                        &mut self.eazysendme_custom_code
                    };
                    let mut changed = false;
                    ui.horizontal(|ui| {
                        changed = ui.add(
                            egui::TextEdit::singleline(code_buf)
                                .id(egui::Id::new("basic_custom_code_input"))
                                .desired_width(220.0)
                                .hint_text("Custom code (optional)"),
                        ).changed();
                        let trimmed = code_buf.trim();
                        if !is_croc
                            && !trimmed.is_empty()
                            && !crate::backend::has_easy_sendme_wire_suffix(trimmed)
                        {
                            egui::Frame::new()
                                .fill(p.bg_button_muted)
                                .stroke(egui::Stroke::new(1.0, p.border_subtle))
                                .corner_radius(3.0)
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("-esm")
                                            .monospace()
                                            .size(11.0)
                                            .color(p.text_muted),
                                    );
                                });
                        }
                        if !code_buf.is_empty()
                            && accent_icon_button(ui, UiIcon::Close, p.bg_clear_btn, Vec2::new(24.0, 22.0), "Clear code").clicked()
                        {
                            code_buf.clear();
                            changed = true;
                        }
                    });
                    let trimmed = code_buf.trim();
                    if !trimmed.is_empty() {
                        let err = if is_croc {
                            if trimmed.to_ascii_lowercase().ends_with("-esm") {
                                Some("Choose a code that doesn't end with -esm.")
                            } else if trimmed.chars().count() < 7 {
                                Some("Use at least 7 characters.")
                            } else {
                                None
                            }
                        } else if easy_sendme_code(&new_easy_sendme_code(trimmed)).is_none() {
                            Some("Use at least 7 characters with no spaces.")
                        } else {
                            None
                        };
                        if let Some(msg) = err {
                            ui.label(RichText::new(msg).size(10.0).color(p.warning_text));
                        }
                    }
                    if changed {
                        self.mark_settings_dirty();
                    }
                }
            });
            ui.add_space(4.0);
        }

        if !is_basic && self.selected_tool == SelectedTool::EazySendme {
            card_frame(ui, |ui| {
                ui.set_min_width(ui.available_width());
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
                            && accent_icon_button(
                                ui,
                                UiIcon::Close,
                                p.bg_clear_btn,
                                Vec2::new(24.0, 22.0),
                                "Clear code",
                            )
                            .clicked()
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
        let accent = if is_basic { EAZYSENDME_COLOR } else { self.engine_color() };
        let picker_ready =
            !self.picker_in_flight && self.animation_time >= self.picker_block_until;
        let show_add_items = !send_locked && !croc_text_mode;
        let can_click_dropzone = show_add_items && picker_ready;
        if !croc_text_mode {
        card_frame(ui, |ui| {
            let show_add_header_btn = !self.send_items.is_empty();
            if show_add_header_btn {
                horizontal_center_row(ui, 24.0, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if show_add_items {
                            ui.add_enabled_ui(picker_ready, |ui| {
                                if accent_button_sized(ui, "Add folder", accent, Vec2::new(82.0, 24.0)).clicked() {
                                    self.launch_picker(ui.ctx(), PickerRequest::SendFolder);
                                }
                                if accent_button_sized(ui, "Add files", accent, Vec2::new(76.0, 24.0)).clicked() {
                                    self.launch_picker(ui.ctx(), PickerRequest::SendFiles);
                                }
                            });
                        }
                        if !send_locked
                            && accent_button_sized(
                                ui,
                                "Clear all",
                                p.bg_clear_btn,
                                Vec2::new(70.0, 24.0),
                            )
                            .clicked()
                        {
                            self.clear_all_send_payload();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new("Items")
                                    .color(p.text_primary)
                                    .strong()
                                    .size(13.0),
                            );
                            let n = self.send_items.len();
                            let total = self.total_size();
                            let total_text = if self.total_size_complete() {
                                format_file_size(total)
                            } else if total > 0 {
                                format!("{} (estimating…)", format_file_size(total))
                            } else {
                                "estimating…".to_string()
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} item{} — {}",
                                        n,
                                        if n == 1 { "" } else { "s" },
                                        total_text
                                    ))
                                    .color(p.text_muted)
                                    .size(11.0),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            }

            if self.send_items.is_empty() {
                let desired = Vec2::new(ui.available_width(), 136.0);
                let (zone_rect, zone_resp) = ui.allocate_exact_size(
                    desired,
                    if can_click_dropzone { egui::Sense::click() } else { egui::Sense::hover() },
                );
                let hovered = can_click_dropzone && zone_resp.hovered();
                let zone_fill = if hovered { p.bg_input } else { p.bg_card };
                let border_color = if hovered { accent } else { p.text_muted.gamma_multiply(0.55) };
                ui.painter().rect_filled(zone_rect, 12.0, zone_fill);
                let inset = zone_rect.shrink(1.0);
                let r = 11.0_f32.min(inset.width() * 0.5).min(inset.height() * 0.5);
                let mut pts = Vec::with_capacity(37);
                let corners = [
                    (egui::pos2(inset.right() - r, inset.top() + r), -std::f32::consts::FRAC_PI_2, 0.0),
                    (egui::pos2(inset.right() - r, inset.bottom() - r), 0.0, std::f32::consts::FRAC_PI_2),
                    (egui::pos2(inset.left() + r, inset.bottom() - r), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
                    (egui::pos2(inset.left() + r, inset.top() + r), std::f32::consts::PI, 3.0 * std::f32::consts::FRAC_PI_2),
                ];
                for (center, start, end) in corners {
                    for step in 0..=6 {
                        let a = start + (end - start) * (step as f32 / 6.0);
                        pts.push(egui::pos2(center.x + r * a.cos(), center.y + r * a.sin()));
                    }
                }
                if let Some(&first) = pts.first() {
                    pts.push(first);
                }
                ui.painter().add(egui::Shape::dashed_line(
                    &pts,
                    egui::Stroke::new(1.5, border_color),
                    6.0,
                    5.0,
                ));
                let center = zone_rect.center();
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(center.x, center.y - 24.0),
                    Vec2::splat(34.0),
                );
                paint_icon(
                    ui.painter(),
                    icon_rect,
                    UiIcon::Send,
                    if hovered { accent } else { p.text_muted },
                );
                ui.painter().text(
                    egui::pos2(center.x, center.y + 10.0),
                    egui::Align2::CENTER_CENTER,
                    "Drop files or folders here",
                    egui::FontId::proportional(15.0),
                    p.text_primary,
                );
                ui.painter().text(
                    egui::pos2(center.x, center.y + 30.0),
                    egui::Align2::CENTER_CENTER,
                    "or click to add files",
                    egui::FontId::proportional(12.0),
                    p.text_muted,
                );
                let zone_resp = if can_click_dropzone {
                    zone_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                } else {
                    zone_resp
                };
                if can_click_dropzone && zone_resp.clicked() {
                    self.launch_picker(ui.ctx(), PickerRequest::SendFiles);
                }
                if show_add_items {
                    ui.add_space(10.0);
                    ui.add_enabled_ui(picker_ready, |ui| {
                        ui.horizontal(|ui| {
                            let btn_w = 112.0;
                            let gap = 10.0;
                            let pad = ((ui.available_width() - (btn_w * 2.0 + gap)) * 0.5).max(0.0);
                            ui.add_space(pad);
                            if accent_button_sized(ui, "Add files", accent, Vec2::new(btn_w, 32.0)).clicked() {
                                self.launch_picker(ui.ctx(), PickerRequest::SendFiles);
                            }
                            ui.add_space(gap);
                            if accent_button_sized(ui, "Add folder", accent, Vec2::new(btn_w, 32.0)).clicked() {
                                self.launch_picker(ui.ctx(), PickerRequest::SendFolder);
                            }
                        });
                    });
                }
            } else {
                ui.add_space(4.0);
                let mut to_remove = Vec::new();
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .show(ui, |ui| {
                        for (i, item) in self.send_items.iter().enumerate() {
                            horizontal_center_row(ui, 24.0, |ui| {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if !send_locked
                                        && accent_icon_button(
                                            ui,
                                            UiIcon::Close,
                                            p.bg_clear_btn,
                                            Vec2::new(24.0, 22.0),
                                            "Remove item",
                                        )
                                        .clicked()
                                    {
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
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        let icon = if item.is_dir { UiIcon::Folder } else { UiIcon::File };
                                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                                        paint_icon(ui.painter(), ir, icon, p.text_secondary);
                                        let name = item
                                            .path
                                            .file_name()
                                            .map(|n| n.to_string_lossy().to_string())
                                            .unwrap_or_else(|| item.path.to_string_lossy().to_string());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(name).color(p.text_primary).size(13.0),
                                            )
                                            .truncate(),
                                        );
                                    });
                                });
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
        }
        // Removing the old bottom buttons block entirely

        if !is_basic && self.selected_tool == SelectedTool::Sendme {
            ui.add_space(4.0);
            ui.add_enabled_ui(!send_locked, |ui| {
                if toggle_button_sized(
                    ui, if self.sendme_one_shot { "Broadcast" } else { "Broadcast On" },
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
        } else if !is_basic && self.selected_tool == SelectedTool::EazySendme {
            self.eazysendme_auto_retry_checkbox(ui, send_locked);
        }

        ui.add_space(8.0);
        self.show_pairing_send_bar(ui);

        // ── Transfer action ──
        match &self.transfer_state {
            TransferState::Idle => {
                let (color, label) = if is_basic {
                    (EAZYSENDME_COLOR, "Send".to_string())
                } else {
                    match self.selected_tool {
                        SelectedTool::Croc => (
                            CROC_COLOR,
                            if croc_text_mode {
                                "Send Text".to_string()
                            } else {
                                format!(
                                    "Send{}",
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
                                "Send{}",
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
                                "Send{}",
                                if self.send_items.len() > 1 {
                                    format!(" {} items", self.send_items.len())
                                } else {
                                    String::new()
                                }
                            ),
                        ),
                    }
                };
                let code_valid = self.send_code_valid();
                let payload_ready = if croc_text_mode {
                    !self.croc_text_value.trim().is_empty()
                } else {
                    !self.send_items.is_empty()
                };
                let enabled = code_valid && payload_ready;

                ui.add_enabled_ui(enabled, |ui| {
                    if accent_button(ui, &label, color).clicked() {
                        self.start_send(false);
                    }
                });
            }
            TransferState::Running => {
                self.show_transfer_status(ui);
            }
            TransferState::Completed => {
                self.show_transfer_status(ui);
                ui.add_space(8.0);
                let accent = self.engine_color();
                if accent_button_sized(
                    ui,
                    "New transfer",
                    accent,
                    Vec2::new(130.0, 32.0),
                )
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
                    if matches!(&self.transfer_state, TransferState::Failed(msg) if Self::is_low_storage_error(msg)) {
                        if tone_button(ui, "Free up space", Some(UiIcon::Trash), SemanticTone::Warning, ButtonSize::Small).clicked() {
                            self.start_manual_storage_cleanup(ui.ctx());
                        }
                    }
                    if accent_button_sized(
                        ui,
                        if is_basic { "Send again" } else { "Retry" },
                        accent,
                        Vec2::new(if is_basic { 104.0 } else { 92.0 }, 32.0),
                    )
                    .clicked()
                    {
                        self.retry_send(false);
                    }
                    if tone_button(
                        ui,
                        if is_basic { "New transfer" } else { "New" },
                        None,
                        SemanticTone::Ghost,
                        ButtonSize::Standard,
                    )
                    .clicked()
                    {
                        self.clear_send_sas_resume_token();
                        self.reset_transfer();
                        self.send_items.clear();
                    }
                });
            }
        }
    }

    pub(crate) fn show_sendme_modes(&mut self, ui: &mut egui::Ui, locked: bool) {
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

    pub(crate) fn eazysendme_auto_retry_checkbox(&mut self, ui: &mut egui::Ui, locked: bool) {
        let accent = self.engine_color();
        ui.add_space(4.0);
        ui.add_enabled_ui(!locked, |ui| {
            if widgets::checkbox(
                ui,
                &mut self.eazysendme_auto_retry,
                "Auto-retry on failure",
                accent,
            )
            .on_hover_text("Automatically retries connection failures up to 3 times (resets to enabled on launch).")
            .changed()
            {
                if !self.eazysendme_auto_retry {
                    self.eazy_next_retry_time = None;
                    self.eazy_retry_count = 0;
                }
                self.mark_settings_dirty();
            }
        });
    }

    pub(crate) fn show_receive(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        section_header_icon(ui, UiIcon::Receive, "Receive");
        let is_basic = self.is_basic_mode();
        if !is_basic {
            self.show_sendme_modes(ui, self.transfer_state == TransferState::Running);
        }
        ui.add_space(4.0);

        // ── Code input ──
        card_frame(ui, |ui| {
            let (label, hint) = if is_basic {
                ("Enter code", "Paste or type a code")
            } else {
                match self.selected_tool {
                    SelectedTool::Croc | SelectedTool::EazySendme => {
                        ("Code Phrase", "e.g. 1234-ocean-monkey")
                    }
                    SelectedTool::Sendme => ("Ticket", "paste ticket here"),
                }
            };
            ui.label(RichText::new(label).color(p.text_primary).strong().size(13.0));
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let running = self.transfer_state == TransferState::Running || self.transfer_state == TransferState::Completed;
                    if !self.receive_code.is_empty()
                        && ui
                            .add_enabled_ui(!running, |ui| {
                                accent_icon_button(
                                    ui,
                                    UiIcon::Close,
                                    p.bg_clear_btn,
                                    Vec2::new(24.0, 22.0),
                                    "Clear code",
                                )
                            })
                            .inner
                            .clicked()
                    {
                        self.receive_code.clear();
                        self.eazy_next_retry_time = None;
                        self.eazy_retry_count = 0;
                        if matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_)) {
                            self.easy_receive_attempt = EasyReceiveAttempt::New;
                        }
                    }
                    let code_resp = ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut self.receive_code)
                            .id(egui::Id::new("receive_code_input"))
                            .hint_text(hint)
                            .desired_width(ui.available_width())
                            .font(egui::FontId::new(13.0, egui::FontFamily::Monospace)),
                    );
                    if code_resp.changed() {
                        if matches!(self.transfer_state, TransferState::Failed(_)) {
                            self.reset_transfer();
                        }
                        if matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_)) {
                            self.easy_receive_attempt = EasyReceiveAttempt::New;
                        }
                    }
                    if !running
                        && !self.receive_code.trim().is_empty()
                        && code_resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                        if matches!(self.transfer_state, TransferState::Failed(_)) {
                            self.retry_receive(false);
                        } else {
                            self.start_receive(false);
                        }
                    }
                });
            });

            // Recent codes kept separate for Croc vs EazySendme receivers
            if !is_basic {
                let receive_recent = match self.selected_tool {
                    SelectedTool::Croc => Some(("croc_receive_recent", &mut self.croc_receive_recent_codes)),
                    SelectedTool::EazySendme => Some(("eazysendme_receive_recent", &mut self.eazysendme_receive_recent_codes)),
                    SelectedTool::Sendme => None,
                };
                if let Some((recent_id, recent_list)) = receive_recent {
                    let receive_locked = matches!(self.transfer_state, TransferState::Running | TransferState::Completed);
                    match ui
                        .add_enabled_ui(!receive_locked, |ui| {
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
                        Some(RecentCodeAction::Pick(code)) => {
                            if code != self.receive_code {
                                self.receive_code = code;
                                if matches!(self.transfer_state, TransferState::Failed(_)) {
                                    self.reset_transfer();
                                }
                                if matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_)) {
                                    self.easy_receive_attempt = EasyReceiveAttempt::New;
                                }
                            }
                        }
                        Some(RecentCodeAction::Clear) => {
                            recent_list.clear();
                            self.mark_settings_dirty();
                        }
                        None => {}
                    }
                }

                if self.selected_tool == SelectedTool::Croc {
                    if !is_basic
                        && self.pairing.active_local_wifi.is_some()
                        && self.pairing.active_local_wifi_uses_custom_relay
                        && self.pairing.active_local_wifi_relay_pass.is_none()
                    {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Sender uses a custom Croc relay. Select the matching relay (same password) in Settings -> Relays — even for direct Wi-Fi.")
                                .size(11.5)
                                .color(p.warning_text),
                        );
                        ui.add_space(4.0);
                    } else if !is_basic
                        && self.pairing.active_local_wifi.is_some()
                        && (self.custom_croc_relay().is_some() || self.pairing.active_local_wifi_relay_pass.is_some())
                    {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Connects directly to the sender over Wi-Fi — no relay server used.")
                                .size(11.5)
                                .color(p.text_muted),
                        );
                        ui.add_space(4.0);
                    } else if !is_basic
                        && self.custom_croc_relay().is_some()
                        && browser_public_relay_override(&self.receive_code).is_some()
                    {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("This browser link uses public relays only. Your custom relay will be skipped for this transfer.")
                                .size(11.5)
                                .color(p.warning_text),
                        );
                        ui.add_space(4.0);
                    } else {
                        self.show_custom_relay_active_row(ui, 6.0, 4.0);
                    }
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
            if !is_basic && matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme) {
                let locked = self.transfer_state == TransferState::Running;
                ui.add_space(3.0);
                self.render_sas_verify_checkbox(ui, false, !locked);
            }
            }
        });

        ui.add_space(6.0);

        // ── Output dir ──
        if !is_basic {
        card_frame(ui, |ui| {
            horizontal_center_row(ui, 24.0, |ui| {
                let draft = self.native_receive_draft.as_ref().filter(|entry| match self.selected_tool {
                    SelectedTool::Sendme => entry.ticket.as_deref() == Some(self.receive_code.trim()),
                    SelectedTool::EazySendme => entry.code.as_deref() == Some(self.easy_receive_code()),
                    SelectedTool::Croc => false,
                });
                let has_draft = draft.is_some();
                let folder = draft.map(|entry| entry.destination.clone())
                    .or_else(|| self.receive_output_dir.clone())
                    .or_else(Self::cached_download_dir);
                let dir_text = folder.as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Current directory".into());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(dir) = folder.or_else(|| self.effective_receive_folder()) {
                        if accent_icon_button(ui, UiIcon::External, self.engine_color(), Vec2::new(26.0, 22.0), "Open folder")
                            .clicked()
                        {
                            let _ = open::that(&dir);
                        }
                    }
                    let receive_running = self.transfer_state == TransferState::Running;
                    if ui
                        .add_enabled_ui(!receive_running, |ui| {
                            accent_icon_button(ui, UiIcon::Folder, self.engine_color(), Vec2::new(26.0, 22.0), "Choose folder")
                        })
                        .inner
                        .clicked()
                    {
                        self.launch_picker(ui.ctx(), PickerRequest::ReceiveFolder);
                    }
                    if (has_draft || self.receive_output_dir.is_some())
                        && ui
                            .add_enabled_ui(!receive_running, |ui| {
                                accent_icon_button(
                                    ui,
                                    UiIcon::Close,
                                    p.bg_clear_btn,
                                    Vec2::new(26.0, 22.0),
                                    "Clear folder",
                                )
                            })
                            .inner
                            .clicked()
                    {
                        self.native_receive_draft = None;
                        self.receive_output_dir = None;
                        self.mark_settings_dirty();
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new("Save to")
                                .color(p.text_primary)
                                .strong()
                                .size(13.0),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(dir_text)
                                    .color(p.text_muted)
                                    .size(11.0),
                            )
                            .truncate(),
                        );
                    });
                });
            });
        });
        }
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

        if !is_basic && self.selected_tool == SelectedTool::EazySendme {
            let receive_locked = !matches!(
                self.transfer_state,
                TransferState::Idle | TransferState::Failed(_) | TransferState::Completed
            );
            self.eazysendme_auto_retry_checkbox(ui, receive_locked);
        }

        ui.add_space(8.0);

        match &self.transfer_state {
            TransferState::Idle => {
                let (color, label) = if is_basic {
                    (EAZYSENDME_COLOR, "Receive")
                } else {
                    match self.selected_tool {
                        SelectedTool::Croc => (CROC_COLOR, "Receive"),
                        SelectedTool::Sendme => (SENDME_COLOR, "Receive"),
                        SelectedTool::EazySendme => (EAZYSENDME_COLOR, "Receive"),
                    }
                };
                let receive_enabled = !self.receive_code.trim().is_empty();
                ui.add_enabled_ui(receive_enabled, |ui| {
                    if accent_button(ui, label, color).clicked() {
                        self.start_receive(false);
                    }
                });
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
                        if is_basic { "New transfer" } else { "New Transfer" },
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
                            "Open Folder",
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
                let offer_try_esm = self.can_offer_try_with_esm(is_basic);
                if offer_try_esm {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("If the sender used DataBeam Basic, try adding -esm.")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let accent = if is_basic { EAZYSENDME_COLOR } else { self.engine_color() };
                    if matches!(&self.transfer_state, TransferState::Failed(msg) if Self::is_low_storage_error(msg)) {
                        if tone_button(ui, "Free up space", Some(UiIcon::Trash), SemanticTone::Warning, ButtonSize::Small).clicked() {
                            self.start_manual_storage_cleanup(ui.ctx());
                        }
                    }
                    if offer_try_esm
                        && accent_button_sized(
                            ui,
                            "Try with -esm",
                            accent,
                            Vec2::new(112.0, 32.0),
                        )
                        .clicked()
                    {
                        let next_code = new_easy_sendme_code(self.receive_code.trim());
                        self.reset_transfer();
                        self.receive_code = next_code;
                        self.start_receive(false);
                    }
                    if accent_button_sized(
                        ui,
                        if is_basic {
                            "Try again"
                        } else if matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_)) {
                            "Get fresh ticket"
                        } else {
                            "Retry"
                        },
                        accent,
                        Vec2::new(
                            if is_basic {
                                96.0
                            } else if matches!(self.easy_receive_attempt, EasyReceiveAttempt::NeedsFreshTicket(_)) {
                                130.0
                            } else {
                                92.0
                            },
                            32.0,
                        ),
                    )
                    .clicked()
                    {
                        self.retry_receive(false);
                    }
                    if tone_button(
                        ui,
                        if is_basic { "New transfer" } else { "New" },
                        None,
                        SemanticTone::Ghost,
                        ButtonSize::Standard,
                    )
                    .clicked()
                    {
                        self.reset_transfer();
                        self.receive_code.clear();
                    }
                });
            }
        }
    }

    pub(crate) fn show_transfer_status(&mut self, ui: &mut egui::Ui) {
        let mut wants_show_qr = false;
        let mut wants_sendme = false;
        let mut wants_croc = false;

        let p = Palette::for_ui(ui);
        let is_basic = self.is_basic_mode();
        card_frame(ui, |ui| {
            match &self.transfer_state {
                TransferState::Idle => {}
                TransferState::Running => {
                    let accent = if is_basic { EAZYSENDME_COLOR } else { self.engine_color() };
                    let text_accent = p.engine_text_color(accent);
                    let is_send = self.active_transfer_is_send();
                    let sendme_serve_mode = self.selected_tool == SelectedTool::Sendme
                        && is_send
                        && !self.effective_send_one_shot();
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
                    let header_status_text = if is_basic {
                        let status_text = match self.transfer_phase {
                            _ if self.ticket_verification_deadline.is_some() => "Connecting…",
                            TransferPhase::Preparing | TransferPhase::EazySharingTicket => "Preparing…",
                            TransferPhase::WaitingForReceiver | TransferPhase::EazyWaitingForPeer => {
                                if sendme_serve_mode { "Waiting for others to join…" } else { "Waiting for the other device…" }
                            }
                            TransferPhase::Transferring => {
                                if !is_send {
                                    if effective_progress >= 0.999 { "Saving…" } else { "Receiving…" }
                                } else if sendme_serve_mode {
                                    "Sharing with multiple people…"
                                } else {
                                    "Sending…"
                                }
                            }
                        };
                        horizontal_center_row(ui, 26.0, |ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if accent_button_sized(ui, "Cancel", p.bg_button_muted, Vec2::new(72.0, 24.0)).clicked() {
                                    self.cancel_transfer();
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(status_text).color(text_accent).strong().size(13.0)).truncate());
                                    if let Some(start) = self.transfer_start_time {
                                        let e = self.animation_time - start;
                                        ui.label(RichText::new(format_mm_ss(e)).color(p.text_muted).size(11.0));
                                    }
                                    Self::render_transfer_route_labels(
                                        ui,
                                        p,
                                        self.sendme_route,
                                        self.selected_tool,
                                        self.croc_route,
                                        self.active_transfer_direct_kind,
                                        false,
                                    );
                                });
                            });
                        });
                        status_text
                    } else {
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
                                if !is_send {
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
                        ui.horizontal_wrapped(|ui| {
                            widgets::busy_arc(ui, self.animation_time, text_accent);
                            ui.label(RichText::new(status_text).color(text_accent).strong().size(13.0));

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
                                self.active_transfer_direct_kind,
                                false,
                            );
                            if let Some(peer_badge) = self.peer_vpn_status_badge() {
                                status_badge(ui, &peer_badge, WARNING);
                            }
                        });
                        status_text
                    };
                    if !is_basic && matches!(
                        self.transfer_phase,
                        TransferPhase::Preparing | TransferPhase::WaitingForReceiver
                    ) {
                        if let Some(notice) = &self.croc_custom_relay_notice {
                            ui.label(RichText::new(notice).color(p.text_secondary).size(11.0));
                        }
                    }
                    if !is_basic && self.ticket_verification_deadline.is_some() && !self.ticket_verification_status.is_empty() {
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
                        }
                        let pct_text = format!("{:>5.1}%", effective_progress * 100.0);
                        if !panel_active {
                            ui.horizontal_wrapped(|ui| match self.transfer_phase {
                            TransferPhase::Preparing
                            | TransferPhase::EazySharingTicket
                            | TransferPhase::EazyWaitingForPeer
                            | TransferPhase::WaitingForReceiver => {
                                let label = if is_basic {
                                    match self.transfer_phase {
                                        TransferPhase::Preparing | TransferPhase::EazySharingTicket => "Preparing…",
                                        TransferPhase::WaitingForReceiver | TransferPhase::EazyWaitingForPeer => {
                                            if sendme_serve_mode { "Waiting for others to join…" } else { "Waiting for the other device…" }
                                        }
                                        _ => "Preparing…",
                                    }
                                } else {
                                    match self.transfer_phase {
                                        TransferPhase::EazySharingTicket => "Sharing ticket via Croc…",
                                        TransferPhase::EazyWaitingForPeer => "Waiting for peer (Sendme)…",
                                        TransferPhase::WaitingForReceiver => "Waiting for receiver…",
                                        _ if !self.croc_status_detail.is_empty() => self.croc_status_detail,
                                        _ => "Preparing…",
                                    }
                                };
                                if label != header_status_text {
                                    ui.label(RichText::new(label).size(10.0).color(p.text_secondary));
                                }
                                if total > 0 {
                                    ui.label(
                                        RichText::new(format!("Total: {}", format_file_size(total)))
                                            .size(10.0)
                                            .color(p.text_muted),
                                    );
                                }
                            }
                            TransferPhase::Transferring => {
                                let is_send_view = is_send;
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
                        let transfer_word = if active == 1 { "person" } else { "people" };
                        let status_line = if is_basic {
                            match self.transfer_phase {
                                TransferPhase::Preparing => "Preparing…",
                                TransferPhase::Transferring if active > 0 => "Sharing with multiple people",
                                _ => "Anyone with this code can download until you click Cancel.",
                            }
                        } else {
                            match self.transfer_phase {
                                TransferPhase::Preparing => "Preparing broadcast session…",
                                TransferPhase::Transferring if active > 0 => "Broadcast mode active",
                                _ => "",
                            }
                        };
                        ui.horizontal_wrapped(|ui| {
                            if !status_line.is_empty() {
                                ui.label(RichText::new(status_line).size(10.0).color(p.text_secondary));
                            }
                            ui.label(
                                RichText::new(if is_basic {
                                    format!("{active} {transfer_word} downloading")
                                } else {
                                    format!("{} {} in progress", active, if active == 1 { "transfer" } else { "transfers" })
                                })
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
                        let (cr, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                        paint_icon(ui.painter(), cr, UiIcon::Check, p.success_text);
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
                    let is_send_view = self.active_transfer_is_send();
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
                            self.active_transfer_direct_kind,
                            true,
                        );
                        if !is_basic {
                            if let Some(peer_badge) = self.peer_vpn_status_badge() {
                                status_badge(ui, &peer_badge, WARNING);
                            }
                        }
                    });
                    if let Some(wait_secs) = self.esm_fallback_wait_secs {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "Tip: You left out -esm, which added ~{wait_secs}s of waiting. Include -esm next time to connect right away."
                            ))
                            .size(11.0)
                            .color(p.warning_text),
                        );
                    }
                }
                TransferState::Failed(e) => {
                    ui.horizontal_wrapped(|ui| {
                        let (xr, _) = ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                        paint_icon(ui.painter(), xr, UiIcon::Close, p.error_text);
                        let shown_error = if is_basic { Self::basic_error_text(e, !self.active_transfer_is_send()) } else { e.as_str() };
                        ui.label(RichText::new(shown_error).color(p.error_text).size(12.0));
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
                        if !is_basic {
                            if let Some(peer_badge) = self.peer_vpn_status_badge() {
                                status_badge(ui, &peer_badge, WARNING);
                            }
                        }
                    });
                }
            }

            let slow_done = self.transfer_done_bytes.unwrap_or(0);
            let slow_total = self.transfer_total_bytes.unwrap_or(0);
            let slow_high_progress = slow_total > 0 && (slow_done as f64) / (slow_total as f64) >= 0.5;
            let show_basic_slow = is_basic
                && self.slow_relay_croc_hint
                && self.transfer_state == TransferState::Running
                && !self.basic_broadcast_mode
                && !slow_high_progress
                && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available);
            if !show_basic_slow {
                self.basic_slow_route_confirm = false;
            }
            if show_basic_slow {
                ui.add_space(6.0);
                if self.active_transfer_is_send() {
                    let msg = if slow_done > 0 {
                        "Transfer is slow on this connection. Switching restarts from the beginning on another route."
                    } else {
                        "Transfer is slow on this connection."
                    };
                    ui.label(RichText::new(msg).color(p.warning_text).size(12.0));
                    if slow_done > 0 && self.basic_slow_route_confirm {
                        ui.horizontal(|ui| {
                            if tone_button(ui, "Start over", Some(UiIcon::Send), SemanticTone::Warning, ButtonSize::Small).clicked() {
                                self.basic_slow_route_confirm = false;
                                wants_croc = true;
                            }
                            if tone_button(ui, "Keep current", None, SemanticTone::Ghost, ButtonSize::Small).clicked() {
                                self.basic_slow_route_confirm = false;
                            }
                        });
                    } else if tone_button(ui, "Try faster route", Some(UiIcon::Send), SemanticTone::Info, ButtonSize::Small).clicked() {
                        if slow_done > 0 {
                            self.basic_slow_route_confirm = true;
                        } else {
                            wants_croc = true;
                        }
                    }
                } else {
                    let msg = if slow_done > 0 {
                        "Transfer is slow on this connection. Switching restarts from the beginning — ask the sender only if you want to start over."
                    } else {
                        "Transfer is slow on this connection. Ask the sender to click Try faster route and share the new code."
                    };
                    ui.label(RichText::new(msg).color(p.warning_text).size(12.0));
                }
            } else if is_basic && self.sendme_suggest_croc
                && self.view == AppView::Send
                && !self.basic_broadcast_mode
                && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
            {
                ui.add_space(6.0);
                ui.label(RichText::new("Couldn't connect on the regular route.").color(p.warning_text).size(12.0));
                if tone_button(ui, "Try backup route", Some(UiIcon::Send), SemanticTone::Info, ButtonSize::Small).clicked() {
                    wants_croc = true;
                }
            } else if !is_basic {
            if let Some(message) = &self.croc_relay_notice {
                ui.add_space(6.0);
                ui.label(RichText::new(message).color(p.warning_text).size(12.0));
                if self.croc_suggest_sendme && tone_button(ui, "Use Sendme instead", Some(UiIcon::Globe), SemanticTone::Info, ButtonSize::Small).clicked() { wants_sendme = true; }
            }
            if self.sendme_suggest_croc
                && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
                && tone_button(ui, "Use Croc instead", Some(UiIcon::Send), SemanticTone::Info, ButtonSize::Small).clicked()
            {
                wants_croc = true;
            }
            }
            // Code/ticket — only an active sender shares a code. Receiving already knows it,
            // dead/completed/cancelled sends cannot accept connections, and a Croc/EasySendMe
            // sender only shows it once past the preparing/ticket-publish phase.
            let show_code = self.transfer_code.is_some()
                && self.transfer_state == TransferState::Running
                && self.active_transfer_is_send()
                && !matches!(
                    (self.selected_tool, self.transfer_phase),
                    (SelectedTool::Croc, TransferPhase::Preparing)
                        | (SelectedTool::EazySendme, TransferPhase::EazySharingTicket)
                );
            if show_code {
                if let Some(code) = &self.transfer_code.clone() {
                    ui.add_space(6.0);
                    let browser_send = self.selected_tool == SelectedTool::Croc
                        && self.croc_browser_send
                        && self.active_transfer_is_send();
                    let is_long_ticket = !browser_send && code.chars().count() > 64;
                    let (label, color) = if is_basic {
                        (
                            if is_long_ticket { "Share this ticket:" } else { "Share this code:" },
                            EAZYSENDME_COLOR,
                        )
                    } else {
                        match self.selected_tool {
                            SelectedTool::Croc => ("Share this code:", CROC_COLOR),
                            SelectedTool::Sendme => ("Share this ticket:", SENDME_COLOR),
                            SelectedTool::EazySendme => ("EasySendMe code:", EAZYSENDME_COLOR),
                        }
                    };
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
                        !is_basic && self.selected_tool == SelectedTool::EazySendme && self.active_transfer_is_send(),
                        true,
                    ) {
                        self.show_toast(
                            if browser_send {
                                "Link copied"
                            } else if is_long_ticket {
                                "Ticket copied"
                            } else {
                                "Code copied"
                            }
                            .to_string(),
                            SUCCESS,
                        );
                    }
                    if let Some(link) = &browser_link {
                        ui.add_space(2.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("Code: {code}"))
                                    .size(10.5)
                                    .monospace()
                                    .color(p.text_muted),
                            );
                            if ui.small_button("Copy code").clicked() {
                                ui.ctx().copy_text(code.clone());
                                self.show_toast("Code copied".to_string(), SUCCESS);
                            }
                        });
                        let _ = link;
                    }
                    ui.add_space(4.0);
                    let guidance = if browser_send {
                        "Open this link in any web browser on the other device."
                    } else if is_long_ticket {
                        "Copy or scan QR — too long to read aloud."
                    } else if is_basic {
                        "Read this code aloud, click Copy, or scan QR in DataBeam -> Receive."
                    } else {
                        "Enter this code in DataBeam -> Receive on the other device, or scan QR."
                    };
                    ui.label(RichText::new(guidance).size(11.0).color(p.text_secondary));
                    if self.selected_tool == SelectedTool::EazySendme {
                        ui.label(
                            RichText::new("Only works with DataBeam apps.")
                                .size(10.5)
                                .color(p.text_muted),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if tone_button(ui, "Show QR", Some(UiIcon::Qr), SemanticTone::Secondary, ButtonSize::Small)
                            .clicked()
                        {
                            wants_show_qr = true;
                        }
                    });
                    if self.active_transfer_is_send() && !browser_send {
                        self.show_pairing_active_send_row(ui);
                    }
                }
            }

            // Logs (collapsed)
            if !is_basic && !self.transfer_log.is_empty() {
                ui.add_space(6.0);
                if tone_button(ui, "Copy Log", Some(UiIcon::Copy), SemanticTone::Ghost, ButtonSize::Small)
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
                if is_basic {
                    "Trying backup route..."
                } else {
                    "Croc selected. Ask the sender to share a Croc code instead."
                },
            ))
        } else {
            None
        };
        if let Some((target, toast)) = fallback {
            if is_basic && wants_croc && self.active_transfer_is_send() {
                self.view = AppView::Send;
                self.switch_basic_send_to_croc_backup("Trying backup route…");
            } else {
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
        }
        if wants_show_qr {
            if self.transfer_phase == TransferPhase::Transferring
                || self.transfer_done_bytes.unwrap_or(0) > 0
            {
                self.croc_qr_auto_hidden = true;
            }
            self.croc_qr_popup_open = true;
        }
    }

    pub(crate) fn settings_enum_combo<T: Copy + PartialEq + 'static>(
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

    pub(crate) fn settings_checkbox(
        ui: &mut egui::Ui,
        value: &mut bool,
        label: &str,
        hover: &str,
    ) -> bool {
        widgets::checkbox(ui, value, label, ACCENT_BLUE)
            .on_hover_text(hover)
            .changed()
    }

    pub(crate) fn render_transfer_route_labels(
        ui: &mut egui::Ui,
        p: Palette,
        sendme_route: Option<SendmeRoute>,
        tool: SelectedTool,
        croc_route: Option<CrocRoute>,
        direct_kind: Option<&str>,
        completed: bool,
    ) {
        let size = if completed { 10.0 } else { 11.0 };
        let styled = |text: String| {
            let rich = RichText::new(text).color(p.text_muted).size(size);
            if completed { rich.monospace() } else { rich }
        };
        let suffix = direct_kind.map(|k| format!(" · {k}")).unwrap_or_default();
        let mut shown = false;
        if let Some(route) = sendme_route {
            ui.label(styled(format!("Transfer mode: {}{suffix}", route.label())));
            shown = true;
        }
        if tool == SelectedTool::Croc {
            if let Some(route) = croc_route {
                ui.label(styled(format!("{}{suffix}", route.label())));
                shown = true;
            }
        }
        if !shown {
            if let Some(kind) = direct_kind {
                let text = if completed {
                    kind.to_string()
                } else {
                    format!("Connecting… · {kind}")
                };
                ui.label(styled(text));
            }
        }
    }

    pub(crate) fn render_transfer_data_and_speed(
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
