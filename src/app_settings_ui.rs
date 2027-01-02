use crate::*;
use eframe::egui;
use egui::{RichText, Vec2};
use std::path::PathBuf;

impl DataBeamApp {
    pub(crate) fn show_settings_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = Palette::for_ui(ui);
        if self.croc_relay_check_rx.is_some()
            || self.croc_custom_relay_check_rx.is_some()
            || self.croc_relay_verify_job.is_some()
            || self.sendme_relay_check_rx.is_some()
            || self.custom_iroh_relay_check_rx.is_some()
            || self.custom_iroh_relay_verify_job.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
        let is_basic = self.is_basic_mode();
        horizontal_center_row(ui, 27.0, |ui| {
            section_header_icon(ui, UiIcon::Settings, "Settings");
            if !is_basic {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tone_button(ui, "How to use DataBeam", Some(UiIcon::Help), SemanticTone::Info, ButtonSize::Small)
                        .on_hover_text("Open guide on choosing engines, 2FA, resume, and tips")
                        .clicked()
                        && self.ensure_online_for_action()
                    {
                        if let Err(error) = open::that(HOW_TO_USE_URL) {
                            self.show_toast(format!("Could not open how-to guide: {error}"), ERROR);
                        }
                    }
                });
            }
        });
        ui.add_space(6.0);
        card_frame(ui, |ui| {
                horizontal_center_row(ui, 28.0, |ui| {
                    ui.label(RichText::new("App mode").strong().color(p.text_primary));
                    ui.add_space(8.0);
                    ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                        let basic_active = is_basic;
                        if toggle_button_sized(ui, "Basic", basic_active, ACCENT_BLUE, Vec2::new(72.0, 26.0))
                            .on_disabled_hover_text("Finish or cancel the active transfer first.")
                            .clicked() && !basic_active
                        {
                            self.apply_ui_mode(UiMode::Basic);
                        }
                        if toggle_button_sized(ui, "Advanced", !basic_active, ACCENT_BLUE, Vec2::new(88.0, 26.0))
                            .on_disabled_hover_text("Finish or cancel the active transfer first.")
                            .clicked() && basic_active
                        {
                            self.apply_ui_mode(UiMode::Advanced);
                        }
                    });
                });
                ui.label(RichText::new("Basic keeps only everyday controls. Advanced shows all engines, routing, custom relays, and diagnostics.").size(11.0).color(p.text_muted));
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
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
                self.show_pairing_settings_section(ui, ctx);
                if is_basic {
                    egui::CollapsingHeader::new("Save folder").show(ui, |ui| {
                        let folder = self.receive_output_dir.clone().or_else(Self::cached_download_dir);
                        let dir_text = folder.as_ref()
                            .map(|path| path.to_string_lossy().to_string())
                            .unwrap_or_else(|| "Downloads".to_string());
                        ui.label(RichText::new(truncate_middle(&dir_text, 48)).size(11.5).color(p.text_secondary));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if let Some(dir) = folder {
                                if tone_button(ui, "Open", Some(UiIcon::Folder), SemanticTone::Secondary, ButtonSize::Small).clicked() {
                                    let _ = open::that(&dir);
                                }
                            }
                            if ui
                                .add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                                    tone_button(ui, "Change", None, SemanticTone::Secondary, ButtonSize::Small)
                                })
                                .inner
                                .on_disabled_hover_text("Finish or cancel the active transfer first.")
                                .clicked()
                            {
                                self.launch_picker(ctx, PickerRequest::ReceiveFolder);
                            }
                            if self.receive_output_dir.is_some()
                                && ui
                                    .add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                                        tone_button(ui, "Reset", None, SemanticTone::Ghost, ButtonSize::Small)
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
                    egui::CollapsingHeader::new("Storage").show(ui, |ui| {
                        ui.label(RichText::new("Clear unused unfinished download data. Saved files and your paused downloads stay safe.").size(11.5).color(p.text_muted));
                        ui.add_space(4.0);
                        if ui
                            .add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                                tone_button(ui, "Free up space", Some(UiIcon::Trash), SemanticTone::Secondary, ButtonSize::Small)
                            })
                            .inner
                            .on_disabled_hover_text("Finish or cancel the active transfer first.")
                            .clicked()
                        {
                            self.start_manual_storage_cleanup(ctx);
                        }
                    });
                    if tray::supported() {
                        egui::CollapsingHeader::new("Keep running in background").show(ui, |ui| {
                            let mut tray_toggle = self.minimize_to_tray;
                            if widgets::checkbox(ui, &mut tray_toggle, "Keep running in system tray when closed", ACCENT_BLUE).changed() {
                                self.set_minimize_to_tray(ctx, tray_toggle);
                            }
                        });
                    }
                    egui::CollapsingHeader::new("Help & About").show(ui, |ui| {
                        ui.label(RichText::new(format!("DataBeam v{APP_VERSION}")).size(11.5).color(p.text_secondary));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if tone_button(ui, "How to use", Some(UiIcon::Help), SemanticTone::Info, ButtonSize::Small).clicked()
                                && self.ensure_online_for_action()
                            {
                                let _ = open::that(HOW_TO_USE_URL);
                            }
                            let transfer_active = self.transfer_state == TransferState::Running
                                || self.eazy_next_retry_time.is_some()
                                || self.croc_update_phase != CrocUpdatePhase::Idle;
                            let update_label = if self.app_updater.installing { "Updating…" }
                                else if self.app_updater.busy() { "Checking…" }
                                else if self.app_updater.available.is_some() { "Install update" }
                                else { "Check for updates" };
                            let update_tone = if self.app_updater.available.is_some() {
                                SemanticTone::Warning
                            } else {
                                SemanticTone::Secondary
                            };
                            if ui
                                .add_enabled_ui(!transfer_active && !self.app_updater.busy() && !self.app_updater.installing, |ui| {
                                    tone_button(ui, update_label, None, update_tone, ButtonSize::Small)
                                })
                                .inner
                                .on_disabled_hover_text(if transfer_active {
                                    "Finish or cancel the active transfer before updating."
                                } else {
                                    "Update check is already running."
                                })
                                .clicked()
                            {
                                self.updater_manual_click = true;
                                self.app_updater.install(ctx);
                            }
                        });
                        if let Some(status) = &self.app_updater.status {
                            ui.add_space(4.0);
                            let color = if self.app_updater.available.is_some() {
                                p.notification_orange
                            } else {
                                p.text_muted
                            };
                            ui.label(RichText::new(status).size(11.0).color(color));
                        }
                    });
                    return;
                }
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
                    });
                    ui.add_space(6.0);
                    if ui
                        .add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                            tone_button(ui, "Review and clean storage", Some(UiIcon::Trash), SemanticTone::Warning, ButtonSize::Small)
                        })
                        .inner
                        .on_disabled_hover_text("Finish or cancel the active transfer first.")
                        .clicked()
                    {
                        self.start_manual_storage_cleanup(ctx);
                    }
                    ui.add_space(6.0);
                    self.show_sendme_blob_dir_setup(
                        ui,
                        self.transfer_state == TransferState::Running,
                    );
                });
                if tray::supported() {
                    egui::CollapsingHeader::new("Window and tray").show(ui, |ui| {
                        // NOTE: checkbox edits a LOCAL copy on purpose. Binding `&mut
                        // self.minimize_to_tray` directly would flip the field before
                        // `set_minimize_to_tray` runs, making its changed-guard always
                        // true and silently skipping init/drop/persist.
                        let mut tray_toggle = self.minimize_to_tray;
                        if widgets::checkbox(
                            ui,
                            &mut tray_toggle,
                            "Keep running in system tray when closed",
                            ACCENT_BLUE,
                        )
                        .changed()
                        {
                            let ctx = ui.ctx().clone();
                            self.set_minimize_to_tray(&ctx, tray_toggle);
                        }
                        #[cfg(all(windows, debug_assertions))]
                        {
                            let mut debug_toggle = self.tray_debug_log;
                            if widgets::checkbox(
                                ui,
                                &mut debug_toggle,
                                "Tray debug log (temp file)",
                                ACCENT_BLUE,
                            )
                            .on_hover_text("Writes tray events to databeam-tray-debug.log in the temp dir")
                            .changed()
                            {
                                self.tray_debug_log = debug_toggle;
                                tray::set_debug_enabled(debug_toggle);
                                self.mark_settings_dirty();
                            }
                        }
                    });
                }
                ui.add_space(6.0);
                ui.separator();
                ui.label(RichText::new("ADVANCED").size(10.5).strong().color(p.text_muted));
                egui::CollapsingHeader::new("Transfers").default_open(false).show(ui, |ui| {
                    ui.add_enabled_ui(self.transfer_state != TransferState::Running, |ui| {
                        let croc_available = self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available);
                        let sendme_available = self.tool_statuses.iter().any(|s| s.tool == Tool::Sendme && s.available);
                        let previous_default = self.default_engine;
                        horizontal_center_row(ui, 28.0, |ui| {
                            egui::ComboBox::from_id_salt("default_engine_combo")
                                .selected_text(self.default_engine.label())
                                .show_ui(ui, |ui| {
                                    for engine in SelectedTool::ALL {
                                        let available = match engine {
                                            SelectedTool::EazySendme => croc_available && sendme_available,
                                            SelectedTool::Croc => croc_available,
                                            SelectedTool::Sendme => sendme_available,
                                        };
                                        ui.add_enabled_ui(available, |ui| {
                                            ui.selectable_value(
                                                &mut self.default_engine,
                                                engine,
                                                engine.label(),
                                            )
                                            .on_disabled_hover_text("Engine is not available on this device.");
                                        });
                                    }
                                });
                            ui.label("Default engine")
                                .on_hover_text("Engine selected when DataBeam opens in Advanced mode. Temporary switches (QR codes, links, Broadcast, or -esm auto-detection) never change this default.");
                        });
                        if self.default_engine != previous_default {
                            self.mark_settings_dirty();
                        }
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
                egui::CollapsingHeader::new("Relays").show(ui, |ui| {
                    let relays_locked = self.transfer_state == TransferState::Running;
                    ui.label("Custom Croc relays");
                    if relays_locked {
                        ui.label(
                            RichText::new("Finish or stop the active transfer to change relays.")
                                .size(11.0)
                                .color(p.text_muted),
                        );
                    }
                    ui.add_enabled_ui(!relays_locked, |ui| {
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
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if ui.radio(is_selected, &relay.endpoint).clicked() {
                                self.select_saved_custom_croc_relay(Some(relay.id.clone()));
                            }
                            ui.label(RichText::new(format!("({tag})")).size(11.0).color(tag_color));
                        });
                        ui.indent(("relay_actions", &relay.id), |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let this_checking = checking_id.as_deref() == Some(relay.id.as_str());
                                if tone_button_enabled(
                                    ui,
                                    checking_id.is_none(),
                                    if this_checking { "Checking…" } else { "Check" },
                                    None,
                                    SemanticTone::Info,
                                    ButtonSize::Small,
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
                                if tone_button(ui, "Edit", None, SemanticTone::Secondary, ButtonSize::Small).clicked() {
                                    self.open_custom_croc_relay_editor(Some(relay));
                                }
                                if link_button(ui, "Delete", SemanticTone::Destructive).clicked() {
                                    self.delete_saved_custom_croc_relay(&relay.id);
                                }
                            });
                        });
                        if let Some(health) = self.croc_custom_relay_health.get(&relay.id) {
                            let (status_text, status_color) = match health {
                                Ok(Some(ms)) => (format!("Reachable · {ms}ms"), p.success_text),
                                Ok(None) => ("Unreachable".to_string(), p.warning_text),
                                Err(err) => (err.clone(), p.warning_text),
                            };
                            ui.indent(("relay_health", &relay.id), |ui| {
                                ui.label(RichText::new(status_text).size(11.0).color(status_color));
                            });
                        }
                    }
                    if !self.croc_relay_editor_open {
                        if tone_button(ui, "+ Add custom relay", None, SemanticTone::Secondary, ButtonSize::Small).clicked() {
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
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().interact_size.y = 27.0;
                                ui.label("Relay address");
                                ui.add_enabled(
                                    relay_fields_enabled,
                                    egui::TextEdit::singleline(&mut self.croc_relay_draft_endpoint)
                                        .hint_text("host:port")
                                        .desired_width(190.0),
                                );
                                if link_button(ui, "How to use", SemanticTone::Info).clicked() {
                                    self.croc_relay_help_open = !self.croc_relay_help_open;
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().interact_size.y = 27.0;
                                ui.label("Relay password");
                                ui.add_enabled(
                                    relay_fields_enabled,
                                    egui::TextEdit::singleline(&mut self.croc_relay_draft_password)
                                        .password(!self.croc_relay_draft_show_password)
                                        .hint_text("Required for private relays")
                                        .desired_width(165.0),
                                );
                                let toggle_label = if self.croc_relay_draft_show_password {
                                    "Hide"
                                } else {
                                    "Show"
                                };
                                if tone_button(ui, toggle_label, None, SemanticTone::Ghost, ButtonSize::Small).clicked() {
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
                                    .add_enabled_ui(!verifying, |ui| {
                                        tone_button(
                                            ui,
                                            if verifying { "Verifying…" } else { "Save" },
                                            Some(UiIcon::Check),
                                            SemanticTone::Primary,
                                            ButtonSize::Small,
                                        )
                                    })
                                    .inner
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
                                if tone_button(ui, "Cancel", None, SemanticTone::Ghost, ButtonSize::Small).clicked() {
                                    self.close_custom_croc_relay_editor();
                                }
                            });
                        });
                    }
                    ui.label(
                        RichText::new("Applies strictly to non-browser Croc transfers (Send to browser uses public relays; EasySendMe uses public/ESM relays except loopback).")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label("Custom Iroh relay (Sendme)");
                    let saved_iroh = self.custom_iroh_relay_url.trim().to_owned();
                    let iroh_active = !saved_iroh.is_empty() && self.custom_iroh_relay_enabled;
                    if ui
                        .radio(!iroh_active, "None (Default public Iroh relays)")
                        .clicked()
                    {
                        self.set_custom_iroh_relay_enabled(false);
                    }
                    let iroh_checking = self.custom_iroh_relay_check_rx.is_some();
                    let iroh_verifying = self.custom_iroh_relay_verify_job.is_some();
                    let is_local_iroh_url = |normalized: &str| {
                        let host = normalized
                            .split_once("://")
                            .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
                            .unwrap_or("");
                        let host_only = if let Some(rest) = host.strip_prefix('[') {
                            rest.split(']').next().unwrap_or("")
                        } else {
                            host.split(':').next().unwrap_or(host)
                        };
                        backend::is_local_sendme_relay_host(host_only)
                    };
                    if !saved_iroh.is_empty() {
                        if ui.radio(iroh_active, &saved_iroh).clicked() {
                            self.set_custom_iroh_relay_enabled(true);
                        }
                        ui.indent("iroh_relay_actions", |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if tone_button_enabled(
                                    ui,
                                    !iroh_checking && !iroh_verifying,
                                    if iroh_checking { "Checking…" } else { "Check" },
                                    None,
                                    SemanticTone::Info,
                                    ButtonSize::Small,
                                )
                                .clicked()
                                {
                                    match backend::parse_custom_iroh_relay_url(&saved_iroh) {
                                        Ok(normalized) => {
                                            if is_local_iroh_url(&normalized) || self.ensure_online_for_action() {
                                                self.custom_iroh_relay_error = None;
                                                self.custom_iroh_relay_result = None;
                                                self.custom_iroh_relay_check_rx = Some(backend::check_custom_sendme_relay(normalized));
                                                ctx.request_repaint();
                                            }
                                        }
                                        Err(err) => {
                                            self.custom_iroh_relay_error = Some(err);
                                        }
                                    }
                                }
                                if tone_button_enabled(
                                    ui,
                                    !iroh_verifying,
                                    "Edit",
                                    None,
                                    SemanticTone::Secondary,
                                    ButtonSize::Small,
                                )
                                .clicked()
                                {
                                    self.custom_iroh_relay_draft = saved_iroh.clone();
                                    self.custom_iroh_relay_error = None;
                                    self.custom_iroh_relay_editor_open = true;
                                }
                                if link_button(ui, "Delete", SemanticTone::Destructive).clicked() {
                                    self.delete_custom_iroh_relay();
                                }
                            });
                        });
                        if iroh_checking {
                            ui.indent("iroh_relay_health", |ui| {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new(format!("Checking {saved_iroh}…")).size(11.0).color(p.text_muted));
                                });
                            });
                        } else if !self.custom_iroh_relay_editor_open {
                            if let Some(result) = &self.custom_iroh_relay_result {
                                let (status_text, status_color) = match result {
                                    Ok((_, Some(ms))) => (format!("Reachable · {ms}ms"), p.success_text),
                                    Ok((_, None)) => ("Reachable".to_string(), p.success_text),
                                    Err(error) => (error.clone(), p.warning_text),
                                };
                                ui.indent("iroh_relay_health", |ui| {
                                    ui.label(RichText::new(status_text).size(11.0).color(status_color));
                                });
                            }
                        }
                    }
                    if !self.custom_iroh_relay_editor_open {
                        if saved_iroh.is_empty()
                            && tone_button(ui, "+ Add custom Iroh relay", None, SemanticTone::Secondary, ButtonSize::Small).clicked()
                        {
                            self.custom_iroh_relay_draft.clear();
                            self.custom_iroh_relay_error = None;
                            self.custom_iroh_relay_editor_open = true;
                        }
                    } else {
                        ui.add_space(4.0);
                        ui.group(|ui| {
                            let title = if saved_iroh.is_empty() {
                                "Add custom Iroh relay"
                            } else {
                                "Edit custom Iroh relay"
                            };
                            ui.label(RichText::new(title).strong().size(11.5));
                            ui.add_enabled(
                                !iroh_verifying,
                                egui::TextEdit::singleline(&mut self.custom_iroh_relay_draft)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("https://relay.example.com"),
                            );
                            if iroh_verifying {
                                ui.horizontal(|ui| { ui.spinner(); ui.label("Verifying custom Iroh relay…"); });
                            }
                            if let Some(error) = &self.custom_iroh_relay_error {
                                ui.label(RichText::new(error).size(11.0).color(p.warning_text));
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui.add_enabled_ui(!iroh_verifying && !iroh_checking, |ui| {
                                    tone_button(
                                        ui,
                                        if iroh_verifying { "Verifying…" } else { "Save" },
                                        None,
                                        SemanticTone::Primary,
                                        ButtonSize::Small,
                                    )
                                }).inner.clicked() {
                                    match backend::parse_custom_iroh_relay_url(&self.custom_iroh_relay_draft) {
                                        Ok(normalized) => {
                                            if is_local_iroh_url(&normalized) || self.ensure_online_for_action() {
                                                self.start_custom_iroh_relay_verification(normalized);
                                                ctx.request_repaint();
                                            }
                                        }
                                        Err(err) => {
                                            self.custom_iroh_relay_error = Some(err);
                                        }
                                    }
                                }
                                if tone_button(ui, "Cancel", None, SemanticTone::Secondary, ButtonSize::Small).clicked() {
                                    self.custom_iroh_relay_verify_job = None;
                                    self.custom_iroh_relay_error = None;
                                    self.custom_iroh_relay_editor_open = false;
                                }
                            });
                        });
                    }
                    ui.label(
                        RichText::new("Applies to Sendme transfers (and EasySendMe payload only). Pairing and EasySendMe's Croc handoff are unaffected.")
                            .size(11.0)
                            .color(p.text_muted),
                    );
                    });
                    ui.separator();
                    ui.label(RichText::new("Checks reachability from this device.").size(11.0).color(p.text_muted));
                    if ui.add_enabled_ui(self.croc_relay_check_rx.is_none(), |ui| {
                        tone_button(ui, "Check Croc public relays", Some(UiIcon::Globe), SemanticTone::Info, ButtonSize::Small)
                    }).inner.clicked()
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
                        let status = match result.elapsed_ms {
                            Some(ms) if result.reachable => format!("Reachable · {ms}ms"),
                            _ if result.reachable => "Reachable".to_string(),
                            _ => "Unreachable".to_string(),
                        };
                        ui.label(RichText::new(format!("{}{} · {}", result.endpoint, suffix, status))
                            .size(11.0).color(if result.reachable { p.success_text } else { p.warning_text }));
                    }
                    if !self.croc_relay_results.is_empty() && self.croc_relay_results.iter().all(|result| !result.reachable) {
                        ui.label(RichText::new("No Croc public relay reachable. Use Sendme instead.").size(11.0).color(p.warning_text));
                    }
                    if let Some(error) = &self.croc_relay_check_error { ui.label(RichText::new(error).size(11.0).color(p.warning_text)); }
                    if ui.add_enabled_ui(self.sendme_relay_check_rx.is_none(), |ui| {
                        tone_button(ui, "Check Sendme public relay", Some(UiIcon::Globe), SemanticTone::Info, ButtonSize::Small)
                    }).inner.clicked()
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
                            Ok((relays, Some(ms))) => { ui.label(RichText::new(format!("Reachable · {} · {ms}ms", relays.join(", "))).size(11.0).color(p.success_text)); }
                            Ok((relays, None)) => { ui.label(RichText::new(format!("Reachable · {}", relays.join(", "))).size(11.0).color(p.success_text)); }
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
                            let btn = ui.add_enabled_ui(!checking, |ui| {
                                tone_button(ui, "Check croc update now", Some(UiIcon::Globe), SemanticTone::Info, ButtonSize::Small)
                            }).inner;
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

    pub(crate) fn cleanup_receive_codes(&self) -> Vec<String> {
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

    pub(crate) fn populate_cleanup_receive(&mut self, code: &str) {
        self.native_receive_draft = None;
        if self.selected_tool == SelectedTool::EazySendme {
            self.reset_transfer();
        } else {
            self.switch_tool(SelectedTool::EazySendme);
        }
        self.view = AppView::Receive;
        self.receive_code = code.to_owned();
    }

    pub(crate) fn populate_native_receive(&mut self, entry: croc_history::ReceiveEntry) {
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

    pub(crate) fn render_cleanup_popup(&mut self, ctx: &egui::Context) {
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
        
        let is_basic = self.is_basic_mode();
        let is_manual = self.cleanup_prompt_is_manual;
        let max_modal_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 460.0);
        let title = if is_basic {
            "Free up space"
        } else if is_manual {
            "Transfer storage"
        } else {
            "Incomplete Downloads Detected"
        };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(max_modal_w)
            .max_width(max_modal_w)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let p = Palette::for_ui(ui);
                if is_basic || is_manual {
                    if self.cleanup_targets.is_empty() {
                        ui.label(if is_basic {
                            "No extra unused data to clear right now."
                        } else {
                            "No orphaned incomplete downloads found."
                        });
                    } else {
                        ui.label(RichText::new(format!(
                            "{}: {}",
                            if is_basic { "Unused transfer data" } else { "Orphaned incomplete data" },
                            backend::format_size_unit(self.cleanup_bytes)
                        )).strong());
                    }
                    if !is_basic && self.cleanup_protected_bytes > 0 {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!(
                            "Kept for resume: {}",
                            backend::format_size_unit(self.cleanup_protected_bytes)
                        )).color(p.text_muted));
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new(if is_basic {
                        "Saved files and paused downloads stay safe. To free more space, remove old unfinished items in History."
                    } else {
                        "Saved files and paused History entries stay safe. To remove protected resume data, discard its entry in History first."
                    }).color(p.text_muted));
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        if !self.cleanup_targets.is_empty()
                            && ui.add_enabled_ui(self.transfer_state != TransferState::Running && !self.cleanup_deleting, |ui| {
                                if is_basic {
                                    tone_button(ui, "Free up space", Some(UiIcon::Trash), SemanticTone::Warning, ButtonSize::Small)
                                } else {
                                    destructive_button(ui, "Delete incomplete data", false)
                                }
                            }).inner.clicked()
                        {
                            self.spawn_blob_cleanup_delete(ctx);
                            close_modal = true;
                        }
                        let dismiss = if self.cleanup_targets.is_empty() { "Close" } else { "Keep" };
                        if ui.add_sized([80.0, 32.0], egui::Button::new(dismiss)).clicked() {
                            close_modal = true;
                        }
                    });
                    return;
                }
                ui.label("DataBeam found incomplete temporary Sendme/EasySendMe downloads.");
                ui.add_space(4.0);
                ui.label(RichText::new(format!(
                    "Found {} folder(s) using {}.",
                    self.cleanup_targets.len(),
                    backend::format_size_unit(self.cleanup_bytes)
                )).strong());
                
                ui.add_space(8.0);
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
                    if ui.add_enabled_ui(self.transfer_state != TransferState::Running && !self.cleanup_deleting, |ui|
                        destructive_button(ui, "Delete Files", false)
                    ).inner.clicked() {
                        self.spawn_blob_cleanup_delete(ctx);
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
            self.cleanup_prompt_is_manual = false;
            self.cleanup_protected_bytes = 0;
            self.cleanup_targets.clear();
            self.cleanup_bytes = 0;
        }
    }

    pub(crate) fn render_cleanup_result_popup(&mut self, ctx: &egui::Context) {
        let Some(message) = self.cleanup_result_message.clone() else {
            return;
        };
        let mut open = true;
        let mut dismiss = false;
        let title = if self.is_basic_mode() {
            "Free up space"
        } else {
            "Transfer storage"
        };
        let max_modal_w = (ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0);
        egui::Window::new(title)
            .id(egui::Id::new("cleanup_result_modal"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(max_modal_w)
            .max_width(max_modal_w)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(message);
                ui.add_space(10.0);
                if ui.add_sized([72.0, 30.0], egui::Button::new("OK")).clicked() {
                    dismiss = true;
                }
            });
        if !open || dismiss {
            self.cleanup_result_message = None;
        }
    }


    pub(crate) fn render_croc_qr_popup(&mut self, ctx: &egui::Context) {
        let mut open = self.croc_qr_popup_open;
        let code_opt = self.transfer_code.clone();
        let accent = self.engine_color();
        let qr_side: f32 = if self.selected_tool == SelectedTool::Sendme { 420.0 } else { 320.0 };
        let browser_send = self.selected_tool == SelectedTool::Croc
            && self.croc_browser_send
            && self.active_transfer_is_send();
        let is_basic = self.is_basic_mode();
        let (title, share_label) = if is_basic {
            if browser_send {
                ("Share QR", "Scan in a browser or copy link")
            } else {
                ("Share QR", "Scan or copy this code")
            }
        } else {
            match self.selected_tool {
                SelectedTool::Croc if browser_send => ("Croc QR", "Scan in a browser or copy link"),
                SelectedTool::Croc => ("Croc QR", "Scan or copy this code"),
                SelectedTool::Sendme => ("Sendme QR", "Scan or copy this ticket"),
                SelectedTool::EazySendme => ("EasySendMe QR", "Scan or copy this code"),
            }
        };
        let max_qr_w = (ctx.screen_rect().width() - 32.0).max(240.0);
        let max_qr_h = (ctx.screen_rect().height() - 180.0).max(160.0);
        let qr_side = qr_side.min(max_qr_w - 24.0).min(max_qr_h).max(160.0);
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .min_width((qr_side + 16.0).min(max_qr_w))
            .max_width(max_qr_w)
            .max_height((ctx.screen_rect().height() - 28.0).max(260.0))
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
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(RichText::new(share_label).color(p.text_secondary));
                    ui.horizontal(|ui| {
                        if browser_send {
                            self.copy_browser_link_button(ui, &qr_payload, accent);
                        } else if accent_button_sized(ui, "Copy Code", accent, Vec2::new(96.0, 26.0))
                            .clicked()
                        {
                            self.copy_with_toast(ui.ctx(), code.clone(), "Code copied");
                        }
                    });
                    ui.add_space(4.0);
                    render_qr_blocks(ui, &qr_payload, qr_side);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&qr_payload)
                                .monospace()
                                .size(11.0)
                                .color(p.text_primary),
                        )
                        .wrap(),
                    );
                });
            });
        self.croc_qr_popup_open = open;
    }

    pub(crate) fn show_text_popup_window(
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
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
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

    pub(crate) fn render_croc_text_popup(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn render_history_text_popup(&mut self, ctx: &egui::Context) {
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
