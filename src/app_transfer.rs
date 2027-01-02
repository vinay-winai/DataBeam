use crate::*;
use eframe::egui;
use egui::{Color32, RichText};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;
use sendme_native::core::receive::TICKET_VERIFICATION_GUIDANCE;

impl DataBeamApp {
    fn cancel_sendme_diff_job(&mut self) {
        if let Some(job) = self.sendme_diff_job.take() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(job) = self.sendme_replace_delete_job.as_mut() {
            job.cancelled = true;
        }
        self.pending_sendme_review = None;
    }

    pub(crate) fn cancel_transfer(&mut self) {
        self.sas_reject_deadline = None;
        self.history_review_entry = None;
        self.cancel_sendme_diff_job();
        self.eazysendme_retry_confirm_sas = false;
        self.pairing.active_paired_offer = None;
        self.pairing.pending_active_paired_offer = None;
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
        self.active_send_one_shot = None;
        self.slow_relay_since = None;
        self.slow_relay_croc_hint = false;
        self.eazy_retry_count = 0;
        self.eazy_next_retry_time = None;
        self.pending_after_aged_cleanup = None;
        self.eazysendme_force_random_once = false;
        self.transfer_end_time = Some(self.animation_time);
        self.transfer_state = TransferState::Failed("Transfer cancelled".to_string());
        self.update_send_history_inner(false, Some("Transfer cancelled".to_string()), false);
        self.invalidate_history_cache();
    }

    pub(crate) fn is_sas_error_message(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        backend::is_sas_failure_line(message)
            || lower.contains("2fa code-word verification")
            || lower.contains("2fa word verification")
    }

    pub(crate) fn render_sas_verify_checkbox(&mut self, ui: &mut egui::Ui, for_send: bool, enabled: bool) {
        let accent = self.engine_color();
        let checked = if for_send {
            &mut self.croc_verify_sas_send
        } else {
            &mut self.croc_verify_sas_receive
        };
        if ui
            .add_enabled_ui(enabled, |ui| {
                widgets::checkbox(
                    ui,
                    checked,
                    "Verify 2 code words before transfer (2FA)",
                    accent,
                )
            })
            .inner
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

    pub(crate) fn explain_croc_failure(line: &str) -> Option<String> {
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

    pub(crate) fn croc_phase_detail(line: &str) -> Option<&'static str> {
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

    pub(crate) fn is_relay_dns_failure_line(line: &str) -> bool {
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

    pub(crate) fn handle_croc_relay_status(&mut self, message: String, replacement: Option<String>, suggest_sendme: bool) {
        self.croc_relay_notice = Some(message.clone()); self.croc_suggest_sendme = suggest_sendme;
        if self.active_transfer_is_send() && (message.starts_with("Auto troubleshooting") || suggest_sendme) {
            self.transfer_code = None;
            self.croc_qr_popup_open = false;
            self.croc_qr_auto_hidden = false;
        }
        self.transfer_log.push(message);
        if let Some(code) = replacement {
            self.transfer_code = None; self.croc_qr_popup_open = false; self.croc_qr_auto_hidden = false;
            if !self.is_basic_mode() {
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
    }

    pub(crate) fn is_seven_sec_timeout_failure(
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

    pub(crate) fn maybe_escalate_thirty_sec_timeout(
        &mut self,
        raw_error: &str,
        explained_error: &str,
        ticket_expired: bool,
    ) {
        if self.effective_connection_delay_mode() == ConnectionDelayMode::ThirtySec {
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

    pub(crate) fn fail_transfer(&mut self, e: String) {
        let ticket_deadline = self.ticket_verification_deadline.take();
        let ticket_expired = ticket_deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || e == TICKET_VERIFICATION_GUIDANCE
            || e.starts_with(TICKET_VERIFICATION_GUIDANCE);
        let raw_error = e.clone();
        self.sas_reject_deadline = None;
        self.invalidate_history_cache();
        self.respond_croc_sas_prompt(false);
        self.croc_partial_prompt = None;
        self.cancel_sendme_diff_job();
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
            let message = if self.selected_tool == SelectedTool::Croc {
                let item = ["mkdir ", "open "].iter().find_map(|prefix| {
                    e.strip_prefix(prefix)?.rsplit_once(": ").map(|(path, _)| path)
                });
                croc_conflict_message(item)
            } else {
                e
            };
            self.transfer_state = TransferState::Failed(message.clone());
            // NOTE: freeze end-time here too so the failure-path elapsed is
            // accurate on these early-return paths (same note as above).
            self.transfer_end_time = Some(self.animation_time);
            if self.active_transfer_is_send() {
                self.update_send_history(false, Some(message));
            }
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
            let direct_wifi = !self.active_transfer_is_send() && self.pairing.active_local_wifi.is_some();
            let explained = if direct_wifi && e.to_ascii_lowercase().contains("bad password") {
                Some(if self.is_basic_mode() {
                    "Sender's direct Wi-Fi rejected the relay password. Ask them to turn off their custom relay and send again, or switch to Advanced in Settings."
                } else {
                    "Sender's direct Wi-Fi rejected the relay password. Select the sender's matching custom relay in Settings -> Relays and retry."
                }.to_string())
            } else {
                Self::explain_croc_failure(&e)
            };
            if let Some(explained) = explained {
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
            && (self.active_transfer_is_send()
                || matches!(
                    self.easy_receive_attempt,
                    EasyReceiveAttempt::New | EasyReceiveAttempt::SavedTicket
                ))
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
            self.update_send_history_inner(false, Some(retry_msg), false);
        } else {
            self.eazy_retry_count = 0;
            self.eazy_next_retry_time = None;
            self.eazysendme_retry_confirm_sas = false;
            self.transfer_state = TransferState::Failed(e.clone());
            self.update_send_history(false, Some(e));
        }
        self.transfer_end_time = Some(self.animation_time);
    }

    pub(crate) fn retry_send(&mut self, is_auto: bool) {
        if self.app_updater.installing {
            self.show_toast("DataBeam is updating. Transfers will be available after restart.".into(), WARNING);
            return;
        }
        let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        if !croc_text_mode && self.send_items.is_empty() {
            self.show_toast("Add files first".to_string(), WARNING);
            return;
        }
        if croc_text_mode && self.croc_text_value.trim().is_empty() {
            self.show_toast("Enter text to send in text mode".to_string(), WARNING);
            return;
        }
        let allow_lan_croc = self.allows_offline_lan_croc(self.selected_tool, self.croc_browser_send);
        if !is_auto && !allow_lan_croc && !(self.online_check)() {
            if Self::can_offer_offline_lan_send(self.selected_tool, self.croc_browser_send) {
                self.pending_offline_lan = Some(PendingOfflineLanAction::StartSend);
            } else {
                self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
            }
            return;
        }
        if !self.check_not_updating_and_online(!is_auto, allow_lan_croc, self.selected_tool, is_auto)
            || !self.ensure_croc_not_updating(
                matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme),
                is_auto,
            )
        {
            return;
        }
        if let Some(handle) = &self.transfer_handle {
            handle.request_cancel();
        }
        let saved_last_offers = self.pairing.last_paired_offers.clone();
        let saved_replacements = self.pairing.pending_replacement_targets.clone();
        self.pairing.promote_paired_offers_for_replacement();
        self.reset_transfer_inner(is_auto);
        self.start_send_inner(is_auto, true);
        self.pairing.preserving_paired_replacements = false;
        if self.transfer_state != TransferState::Running {
            self.pairing.last_paired_offers = saved_last_offers;
            self.pairing.pending_replacement_targets = saved_replacements;
        }
    }

    pub(crate) fn retry_receive(&mut self, is_auto: bool) {
        let easy_code = easy_sendme_code(&self.receive_code).is_some();
        let effective_tool = if easy_code { SelectedTool::EazySendme } else { self.selected_tool };
        let browser_public_relay = (effective_tool == SelectedTool::Croc)
            && browser_public_relay_override(&self.receive_code).is_some();
        let allow_offline = (!browser_public_relay
            && self.allows_offline_lan_croc(effective_tool, false))
            || self.allows_offline_hotspot_croc(effective_tool, browser_public_relay);
        if !is_auto && !allow_offline && !(self.online_check)() {
            if self.offline_lan_receive_kind(effective_tool, &self.receive_code, browser_public_relay).is_some() {
                self.pending_offline_lan = Some(PendingOfflineLanAction::StartReceive {
                    peer_vpn: self.peer_vpn_detected,
                    expected_hash: None,
                });
            } else {
                self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
            }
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
        let current_code = self.receive_code.trim();
        let prev_offer = self.pairing.active_paired_offer.clone().filter(|offer| {
            offer.secret_value == current_code
                && crate::pairing_ui::engine_to_selected_tool(offer.engine) == effective_tool
        });
        self.pairing.pending_active_paired_offer = prev_offer.clone();
        self.start_receive_inner(is_auto, expected_hash, !is_auto, false);
        if self.transfer_state == TransferState::Running {
            self.pairing.pending_active_paired_offer = None;
            if let Some(mut offer) = prev_offer {
                offer.secret_value = self.receive_code.trim().to_owned();
                self.pairing.active_paired_offer = Some(offer);
            }
        } else if !self.has_deferred_receive() {
            self.pairing.pending_active_paired_offer = None;
        }
    }

    pub(crate) fn require_fresh_easy_ticket(&mut self, expected_hash: String, message: &str) {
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

    pub(crate) fn expire_ticket_verification(&mut self, now: Instant) {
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

    pub(crate) fn expire_sas_reject(&mut self, now: Instant) {
        if self.transfer_state != TransferState::Running
            || !self.sas_reject_deadline.is_some_and(|deadline| now >= deadline)
        {
            return;
        }
        self.fail_transfer("SAS verification refused".to_string());
    }

    pub(crate) fn start_easy_sendme_download(&mut self, ticket: String, attempt: EasyReceiveAttempt) {
        if self.cleanup_deleting || self.sendme_replace_delete_job.is_some() {
            self.show_toast("Finishing cleanup first. Try again in a moment.".to_owned(), WARNING);
            return;
        }
        if self.defer_for_aged_cleanup(PendingAfterAgedCleanup::StartEasySendMe {
            ticket: ticket.clone(),
            attempt: attempt.clone(),
        }) {
            return;
        }
        self.refresh_vpn_status();
        self.respond_croc_sas_prompt(false);
        self.eazysendme_ticket = Some(ticket.clone());
        self.easy_receive_attempt = attempt;
        self.ticket_verification_deadline = Some(Instant::now() + self.connection_wait_duration());
        self.ticket_verification_status = "Starting receiver";
        let relay_mode = match self.sendme_relay_mode(false) {
            Ok(mode) => mode,
            Err(err) => {
                self.fail_transfer(err);
                return;
            }
        };
        let opts = self.native_receive_options(ticket);
        let (rx, handle) = backend::sendme_receive_with_relay_mode(opts, relay_mode);
        self.transfer_rx = Some(rx);
        self.transfer_handle = Some(handle);
        self.transfer_phase = TransferPhase::Preparing;
        self.transfer_start_time = Some(self.animation_time);
        self.transfer_end_time = None;
    }

    pub(crate) fn evaluate_sendme_review_storage_with_free(
        same_vol: bool,
        blob_free: u64,
        out_free: u64,
        diff: &backend::NativeCollectionDiff,
    ) -> (Option<String>, bool) {
        let Some(payload_size) = diff.new_payload_bytes else {
            return (None, false);
        };
        let Err(err) = backend::evaluate_sendme_storage(
            same_vol,
            same_vol,
            blob_free,
            out_free,
            payload_size,
            diff.reusable_bytes,
        ) else {
            return (None, false);
        };
        let can_delete_old = diff.old_store_bytes > 0 && {
            let blob_free_after = blob_free.saturating_add(diff.old_store_bytes);
            let out_free_after = if same_vol { blob_free_after } else { out_free };
            backend::evaluate_sendme_storage(
                same_vol,
                same_vol,
                blob_free_after,
                out_free_after,
                payload_size,
                0,
            )
            .is_ok()
        };
        (Some(err.message), can_delete_old)
    }

    pub(crate) fn evaluate_sendme_review_storage(
        &self,
        blob_dir: &Path,
        diff: &backend::NativeCollectionDiff,
        tool: SelectedTool,
        old_ticket: &str,
    ) -> (Option<String>, bool) {
        use croc_history::ReceiveMode;
        if diff.new_payload_bytes.is_none() {
            return (None, false);
        }
        let mode = if tool == SelectedTool::Sendme {
            ReceiveMode::Sendme
        } else {
            ReceiveMode::EasySendMe
        };
        let hash = native_ticket_to_hex_hash(old_ticket);
        let draft = self.native_receive_draft.as_ref().filter(|entry| {
            entry.mode == mode
                && hash.is_some()
                && entry.ticket.as_deref().and_then(native_ticket_to_hex_hash) == hash
        });
        let Some(destination) = draft
            .map(|entry| entry.destination.clone())
            .or_else(|| self.receive_output_dir.clone())
            .or_else(dirs::download_dir)
            .or_else(|| std::env::current_dir().ok())
            .map(|path| blob_cleanup::absolute(&path))
        else {
            return (None, false);
        };
        let Ok(out_free) = backend::available_disk_space(&destination) else {
            return (None, false);
        };
        let same_vol = backend::same_storage_volume(blob_dir, &destination);
        let blob_free = if same_vol {
            out_free
        } else {
            backend::available_disk_space(blob_dir).unwrap_or(out_free)
        };
        Self::evaluate_sendme_review_storage_with_free(same_vol, blob_free, out_free, diff)
    }

    pub(crate) fn native_receive_options(&mut self, ticket: String) -> SendmeReceiveOptions {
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

    pub(crate) fn update_native_receive_entry(&mut self, output: Option<(PathBuf, bool)>) {
        let unwrap = self.effective_always_unwrap();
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
        if self.active_transfer_direct_kind.is_some() {
            entry.direct_link_kind = self.active_transfer_direct_kind.map(str::to_owned);
        }
        let finished = output.is_some();
        let result = match output {
            Some((path, wrapped)) => {
                self.native_receive_draft = None;
                croc_history::finish_native(&history, entry, blob_cleanup::absolute(&path), wrapped, unwrap)
            }
            None => entry.save_progress(&history),
        };
        if let Err(error) = result {
            self.show_toast(format!("Receive history: {error}"), ERROR);
        } else if finished {
            if self.effective_transfer_history_cap() {
                let keep_id = self.native_receive_entry.as_ref().map(|e| e.id.as_str());
                croc_history::cap_receives(&history, HISTORY_CAP_PER_DIRECTION, keep_id);
            }
            self.invalidate_history_cache();
        }
    }

    pub(crate) fn update_transfer_metrics_from_log(&mut self, line: &str) {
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
        let _ = (sendme_raw_progress_line, sendme_sender_request_line);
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
    pub(crate) fn update_croc_received_text_from_output(&mut self, line: &str) -> bool {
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
    pub(crate) const CROC_UPDATE_INTERVAL_SECS: f64 = 6.0 * 3600.0;

    /// One-line self-update status for the home page (`None` when idle).
    pub(crate) fn croc_update_status_line(&self) -> Option<String> {
        match self.croc_update_phase {
            CrocUpdatePhase::Checking => Some("croc: checking for updates…".to_string()),
            CrocUpdatePhase::Updating => Some("croc: updating…".to_string()),
            CrocUpdatePhase::Idle => None,
        }
    }

    /// Detect versions on a worker so external probes cannot block first paint.
    pub(crate) fn start_tool_detection(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn poll_tool_detection(&mut self) {
        if let Some(rx) = self.tool_detection_rx.take() {
            match rx.try_recv() {
                Ok(statuses) => self.tool_statuses = statuses,
                Err(mpsc::TryRecvError::Empty) => self.tool_detection_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    pub(crate) fn refresh_croc_tool_status(&mut self) {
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

    pub(crate) fn record_croc_update_check_time(&mut self) {
        self.croc_update_last_check_at = Some(self.animation_time);
    }

    /// Kick off `croc update --check` in a background thread. No-op while a
    /// transfer runs or another update phase is in flight. Wakes the UI when
    /// done: a fresh idle app schedules no frames, so without an explicit
    /// wakeup the result would sit in the channel uncollected indefinitely.
    pub(crate) fn start_croc_update_check(&mut self, ctx: &egui::Context) {
        self.start_croc_update_check_inner(ctx, None);
    }

    pub(crate) fn start_croc_update_check_inner(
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

    pub(crate) fn start_croc_update_apply(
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
    pub(crate) fn start_croc_legacy_migration(&mut self, ctx: &egui::Context, binary: &str) {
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
    pub(crate) fn poll_managed_install(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn poll_croc_update(&mut self, ctx: &egui::Context) {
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
    pub(crate) fn maybe_trigger_croc_update_check(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn clear_verification_deadlines(&mut self) {
        self.ticket_verification_deadline = None;
        self.sas_reject_deadline = None;
    }

    pub(crate) fn push_transfer_log(&mut self, line: String) {
        self.transfer_log.push(line);
        if self.transfer_log.len() > 500 {
            self.transfer_log.drain(0..100);
        }
    }

    pub(crate) fn handle_croc_sas_prompt(
        &mut self,
        words: [String; 2],
        session: String,
        responder: std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<bool>>>>,
        is_probe: bool,
    ) {
        if is_probe && self.croc_sas_prompt.as_ref().is_some_and(|p| !p.is_probe) {
            return;
        }
        self.clear_verification_deadlines();
        self.croc_sas_prompt = Some(CrocSasPromptState {
            words,
            session,
            responder,
            is_probe,
        });
    }

    pub(crate) fn finish_sendme_one_shot(&mut self, no_payload_error: &str, early_end_error: &str) {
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

    pub(crate) fn transfer_elapsed_secs(&self) -> Option<f64> {
        let start = if matches!(self.transfer_state, TransferState::Completed) {
            self.transfer_payload_start_time?
        } else {
            self.transfer_payload_start_time.or(self.transfer_start_time)?
        };
        let end = self.transfer_end_time.unwrap_or(self.animation_time);
        Some((end - start).max(0.0))
    }

    pub(crate) fn poll_transfer(&mut self) {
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
                                is_probe,
                            } => {
                                self.handle_croc_sas_prompt(words, session, responder, is_probe);
                            }
                            TransferMsg::CrocSasWithdraw { session } => {
                                if self
                                    .croc_sas_prompt
                                    .as_ref()
                                    .is_some_and(|prompt| prompt.session == session)
                                {
                                    self.croc_sas_prompt = None;
                                }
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
                                        && self.effective_connection_delay_mode() != ConnectionDelayMode::SevenSec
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
                            TransferMsg::EasySendMeFallback { esm_code, ticket, peer_vpn } => {
                                self.respond_croc_sas_prompt(false);
                                let is_basic = self.is_basic_mode();
                                let extra_wait_secs = self
                                    .transfer_start_time
                                    .map(|start| ((self.animation_time - start).round() as u64).max(1))
                                    .unwrap_or(7);
                                self.selected_tool = SelectedTool::EazySendme;
                                self.receive_code = esm_code.clone();
                                self.transfer_code = Some(esm_code.clone());
                                self.croc_custom_relay_notice = None;
                                self.croc_route = None;
                                self.croc_status_detail = "";
                                if peer_vpn {
                                    self.peer_vpn_detected = true;
                                }
                                if Self::record_recent_custom_code(
                                    &mut self.eazysendme_receive_recent_codes,
                                    &esm_code,
                                ) {
                                    self.mark_settings_dirty();
                                }
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs();
                                self.eazysendme_code_ticket_map.insert(
                                    esm_code.clone(),
                                    EazyCacheEntry {
                                        ticket: ticket.clone(),
                                        timestamp: now,
                                    },
                                );
                                Self::trim_eazy_ticket_map(&mut self.eazysendme_code_ticket_map);
                                self.mark_settings_dirty();
                                if !is_basic {
                                    self.transfer_log.push(format!(
                                        "Found EasySendMe transfer — switching to {esm_code} (omitting -esm added ~{extra_wait_secs}s)."
                                    ));
                                }
                                self.start_easy_sendme_download(ticket, EasyReceiveAttempt::New);
                                self.esm_fallback_wait_secs = Some(extra_wait_secs);
                                self.ticket_verification_status = if is_basic {
                                    "Found transfer — connecting…"
                                } else {
                                    "Found EasySendMe transfer — connecting…"
                                };
                                return;
                            }
                            TransferMsg::PeerVpn(active) => {
                                self.peer_vpn_detected = active;
                                if active && self.effective_connection_delay_mode() != ConnectionDelayMode::SevenSec {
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
                                                    custom_code: Some({
                                                        let force_random = std::mem::take(&mut self.eazysendme_force_random_once);
                                                        let selected = if force_random {
                                                            None
                                                        } else if self.is_basic_mode() {
                                                            self.eazysendme_active_custom_code.as_deref()
                                                        } else if !self.eazysendme_random_code {
                                                            Some(self.eazysendme_custom_code.as_str())
                                                        } else {
                                                            None
                                                        };
                                                        match selected.filter(|s| !s.trim().is_empty()) {
                                                            Some(c) => new_easy_sendme_code(c),
                                                            None => new_easy_sendme_code(&backend::random_croc_code()),
                                                        }
                                                    }),
                                                    text_mode: true,
                                                    text_value: Some(code.clone()),
                                                    route_preference: CrocRoutePreference::Auto,
                                                    confirm_sas,
                                                    sas_resume_token: None,
                                                    local_vpn: self.vpn_detected,
                                                    allow_peer_vpn_wait: self.effective_connection_delay_mode()
                                                        != ConnectionDelayMode::SevenSec,
                                                    disable_clipboard: !self.effective_croc_copy_to_clipboard(),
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
                                            && self.effective_croc_copy_to_clipboard()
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
                                            let Some(normalized_ticket) = normalize_sendme_ticket(&ticket) else {
                                                self.fail_transfer(
                                                    "Croc finished but no valid Sendme ticket found".to_string(),
                                                );
                                                return;
                                            };
                                            if let EasyReceiveAttempt::RefreshingTicket(expected) = &self.easy_receive_attempt {
                                                if native_ticket_to_hex_hash(&normalized_ticket).as_ref() != Some(expected) {
                                                    let code_key = self.easy_receive_code().to_owned();
                                                    let old_ticket = self
                                                        .native_receive_draft
                                                        .as_ref()
                                                        .and_then(|d| d.ticket.clone())
                                                        .filter(|t| native_ticket_to_hex_hash(t).as_ref() == Some(expected))
                                                        .or_else(|| self.eazysendme_ticket.clone().filter(|t| native_ticket_to_hex_hash(t).as_ref() == Some(expected)))
                                                        .or_else(|| self.eazysendme_code_ticket_map.get(&code_key).map(|e| e.ticket.clone()).filter(|t| native_ticket_to_hex_hash(t).as_ref() == Some(expected)));
                                                    if let Some(old_ticket) = old_ticket {
                                                        let blob_dir = self.native_receive_draft.as_ref().and_then(|d| d.blob_root.clone())
                                                            .or_else(|| {
                                                                let name = format!(".sendme-recv-{expected}");
                                                                self.sendme_blob_scan_roots().into_iter().find(|r| r.join(&name).is_dir())
                                                            })
                                                            .unwrap_or_else(|| blob_cleanup::absolute(&self.effective_sendme_blob_dir().unwrap_or_else(std::env::temp_dir)));
                                                        if blob_dir.join(format!(".sendme-recv-{expected}")).is_dir() {
                                                            if let Ok(relay_mode) = self.sendme_relay_mode(false) {
                                                                let deadline = Some(Instant::now() + self.connection_wait_duration());
                                                                let (rx, cancel) = backend::preview_sendme_diff(
                                                                    old_ticket.clone(),
                                                                    normalized_ticket.clone(),
                                                                    blob_dir.clone(),
                                                                    relay_mode,
                                                                    deadline,
                                                                );
                                                                self.sendme_diff_job = Some(SendmeDiffPreviewJob {
                                                                    tool: SelectedTool::EazySendme,
                                                                    old_ticket,
                                                                    new_ticket: normalized_ticket,
                                                                    code: Some(code_key),
                                                                    blob_dir,
                                                                    local_only: false,
                                                                    attempt: EasyReceiveAttempt::SavedTicket,
                                                                    cancel,
                                                                    rx,
                                                                });
                                                                self.ticket_verification_deadline = None;
                                                                self.transfer_log.push("Checking file changes against saved partial download...".to_string());
                                                                self.ticket_verification_status = "Checking updated files";
                                                                return;
                                                            }
                                                        }
                                                    }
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
                                        && !self.effective_send_one_shot()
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
                                    if self.is_basic_mode()
                                        && self.active_transfer_is_send()
                                        && self.selected_tool == SelectedTool::EazySendme
                                        && !self.basic_broadcast_mode
                                        && self.transfer_code.is_none()
                                        && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
                                    {
                                        self.switch_basic_send_to_croc_backup("Trying backup route...");
                                        return;
                                    } else {
                                        self.sendme_suggest_croc = true;
                                        self.fail_transfer(e);
                                    }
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
                                } else if self.is_basic_mode()
                                    && self.active_transfer_is_send()
                                    && matches!(self.selected_tool, SelectedTool::EazySendme | SelectedTool::Sendme)
                                    && !self.basic_broadcast_mode
                                    && Self::is_sendme_relay_down_error(&e)
                                    && self.tool_statuses.iter().any(|s| s.tool == Tool::Croc && s.available)
                                {
                                    if self.transfer_code.is_none() {
                                        self.switch_basic_send_to_croc_backup("Trying backup route...");
                                        return;
                                    }
                                    self.sendme_suggest_croc = true;
                                    self.fail_transfer(e);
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
                                is_probe,
                            } => {
                                self.handle_croc_sas_prompt(words, session, responder, is_probe);
                            }
                            TransferMsg::CrocSasWithdraw { session } => {
                                if self
                                    .croc_sas_prompt
                                    .as_ref()
                                    .is_some_and(|prompt| prompt.session == session)
                                {
                                    self.croc_sas_prompt = None;
                                }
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
                                let is_custom_esm = if self.is_basic_mode() {
                                    self.eazysendme_active_custom_code.is_some()
                                } else {
                                    !self.eazysendme_random_code
                                };
                                if self.selected_tool == SelectedTool::EazySendme
                                    && is_custom_esm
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
                                if Self::is_sas_error_message(&e)
                                    || ((e.starts_with("Croc public relay")
                                        || self.transfer_state == TransferState::Running)
                                        && !self.sendme_peer_connected
                                        && !self.sendme_had_transfer)
                                {
                                    self.fail_transfer(e);
                                    failed = true;
                                    break;
                                } else {
                                    let msg = if self.is_basic_mode() {
                                        Self::basic_error_text(&e, !self.active_transfer_is_send()).to_string()
                                    } else {
                                        format!("Croc error: {}", e)
                                    };
                                    self.show_toast(msg, ERROR);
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

    pub(crate) fn poll_size_updates(&mut self) {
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

    pub(crate) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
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

        let wants_kb = ctx.wants_keyboard_input();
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

            if !wants_kb {
                for event in &i.events {
                    let text = match event {
                        egui::Event::Paste(s) | egui::Event::Text(s) => s,
                        _ => continue,
                    };
                    if looks_like_file_drop_payload(text) {
                        payloads.push(text.clone());
                    }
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
            self.accept_send_paths(dropped);
        }
    }

    pub(crate) fn accept_send_paths(&mut self, mut paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        paths.sort();
        paths.dedup();
        if self.view != AppView::Send {
            self.view = AppView::Send;
        }
        if self.add_paths(paths) {
            let count = self.send_items.len();
            self.show_toast(
                format!("{} item{} ready", count, if count == 1 { "" } else { "s" }),
                SUCCESS,
            );
        }
    }

    pub(crate) fn show_toast(&mut self, msg: String, color: Color32) {
        self.toast_msg = Some((msg, -1.0, color));
    }

    pub(crate) fn start_send(&mut self, is_auto: bool) {
        self.start_send_inner(is_auto, false);
    }

    pub(crate) fn check_not_updating_and_online(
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
                self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
            }
            return false;
        }
        true
    }

    pub(crate) fn ensure_croc_not_updating(&mut self, needs_croc_guard: bool, is_auto: bool) -> bool {
        // Never overlap a croc self-update: the binary file may be replaced
        // mid-transfer (fatal on Windows file locks, version skew elsewhere).
        // Sendme legs never touch the croc binary, so they are exempt.
        // Updates take seconds; manual attempts get a toast, Eazy auto-retries
        // re-arm briefly instead of being swallowed.
        if needs_croc_guard && self.croc_update_phase != CrocUpdatePhase::Idle {
            if is_auto && self.selected_tool == SelectedTool::EazySendme {
                self.eazy_next_retry_time = Some(self.animation_time + 5.0);
            } else if !is_auto {
                let msg = if self.is_basic_mode() {
                    "Updating transfer engine, try again in a moment."
                } else {
                    "croc is updating itself, try again in a moment"
                };
                self.show_toast(msg.to_string(), WARNING);
            }
            return false;
        }
        true
    }

    pub(crate) fn init_transfer_session(
        &mut self,
        is_send: bool,
        is_auto: bool,
        sas_setting: bool,
        peer_vpn: bool,
    ) -> (std::time::Duration, bool, bool) {
        let verify_sas = if is_auto {
            self.eazysendme_retry_confirm_sas
        } else {
            sas_setting
        };
        let prev_auto_extended = is_auto && self.active_transfer_extended_timeout;
        self.reset_transfer_inner(is_auto);
        if !is_auto {
            self.eazysendme_retry_confirm_sas =
                sas_setting && self.selected_tool == SelectedTool::EazySendme;
        }
        self.transfer_is_send = Some(is_send);
        self.active_transfer_extended_timeout = prev_auto_extended;
        if peer_vpn {
            self.peer_vpn_detected = true;
        }
        let wait_duration = self.begin_transfer_wait_budget(is_send, !is_auto, peer_vpn);
        self.local_vpn_flag
            .store(self.vpn_detected, std::sync::atomic::Ordering::Relaxed);
        let allow_peer_vpn_wait = self.effective_connection_delay_mode() != ConnectionDelayMode::SevenSec;
        (wait_duration, verify_sas, allow_peer_vpn_wait)
    }

    pub(crate) fn attach_transfer_stream(
        &mut self,
        rx: mpsc::Receiver<TransferMsg>,
        handle: backend::ProcessHandle,
    ) {
        self.transfer_rx = Some(rx);
        self.transfer_handle = Some(handle);
    }

    pub(crate) fn start_send_inner(&mut self, is_auto: bool, online_verified: bool) {
        let local_only = std::mem::take(&mut self.offline_lan_once);
        if self.app_updater.installing {
            self.show_toast("DataBeam is updating. Transfers will be available after restart.".into(), WARNING);
            return;
        }
        let croc_text_mode = self.selected_tool == SelectedTool::Croc && self.croc_text_mode;
        if !croc_text_mode && self.send_items.is_empty() {
            self.show_toast("Add files first".to_string(), WARNING);
            return;
        }
        if croc_text_mode && self.croc_text_value.trim().is_empty() {
            self.show_toast("Enter text to send in text mode".to_string(), WARNING);
            return;
        }
        self.refresh_vpn_status();
        let allow_lan_croc = local_only || self.allows_offline_lan_croc(self.selected_tool, self.croc_browser_send);
        if !online_verified && !allow_lan_croc && !(self.online_check)() {
            if !is_auto && Self::can_offer_offline_lan_send(self.selected_tool, self.croc_browser_send) {
                self.pending_offline_lan = Some(PendingOfflineLanAction::StartSend);
            } else if is_auto && self.selected_tool == SelectedTool::EazySendme {
                self.eazy_next_retry_time = Some(self.animation_time + 5.0);
            } else if !is_auto {
                self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
            }
            return;
        }
        let switched_from_easy_offline = local_only && self.selected_tool == SelectedTool::EazySendme;
        if switched_from_easy_offline {
            let saved_items = std::mem::take(&mut self.send_items);
            self.switch_tool(SelectedTool::Croc);
            self.send_items = saved_items;
            self.croc_text_mode = false;
            self.croc_browser_send = false;
            self.basic_restored_tool = Some(SelectedTool::Croc);
        }
        if !self.ensure_croc_not_updating(
            matches!(self.selected_tool, SelectedTool::Croc | SelectedTool::EazySendme),
            is_auto,
        ) {
            return;
        }
        if !is_auto {
            self.eazy_retry_count = 0;
            self.eazy_next_retry_time = None;
        }
        self.pending_after_aged_cleanup = None;

        let binary = match self.selected_tool {
            SelectedTool::Croc => match self.get_tool_binary(&Tool::Croc) {
                Some(b) => b,
                None => {
                    let msg = if self.is_basic_mode() {
                        "Something went wrong. Please try again."
                    } else {
                        "Croc not found"
                    };
                    self.show_toast(msg.to_string(), ERROR);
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
        let is_basic = self.is_basic_mode();
        match self.selected_tool {
            SelectedTool::Croc => {
                if !local_only && !self.croc_browser_send && !is_basic {
                    match self.active_custom_croc_relay_and_password() {
                        Ok(cfg) => croc_relay_config = cfg,
                        Err(error) => {
                            self.show_toast(error, WARNING);
                            return;
                        }
                    }
                }
                let wants_custom = !switched_from_easy_offline && !self.croc_browser_send && if is_basic {
                    self.basic_custom_code_expanded && !self.croc_custom_code.trim().is_empty()
                } else {
                    self.croc_use_custom_code
                };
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
                    if code.to_ascii_lowercase().ends_with("-esm") {
                        self.show_toast(if is_basic {
                            "Choose a code that doesn't end with -esm.".into()
                        } else {
                            "Choose a Croc code that ends with something other than -esm.".into()
                        }, WARNING);
                        return;
                    }
                    if code.chars().count() <= 6 {
                        self.show_toast(
                            if is_basic {
                                "Use at least 7 characters.".to_string()
                            } else {
                                "Croc code should be more than 6 characters".to_string()
                            },
                            WARNING,
                        );
                        if !is_basic {
                            self.croc_use_custom_code = true;
                        }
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
                let easy_uses_custom = if is_basic {
                    self.basic_custom_code_expanded && !self.eazysendme_custom_code.trim().is_empty()
                } else {
                    !self.eazysendme_random_code
                };
                if !is_basic && !self.eazysendme_random_code && self.eazysendme_custom_code.trim().is_empty() {
                    self.show_toast("Custom code phrase is not entered".to_string(), WARNING);
                    return;
                }
                if easy_uses_custom
                    && easy_sendme_code(&new_easy_sendme_code(&self.eazysendme_custom_code)).is_none()
                {
                    self.show_toast(if is_basic {
                        "Use at least 7 characters with no spaces.".to_string()
                    } else {
                        "Enter an EasySendMe code with at least 7 characters and no spaces or URLs.".to_string()
                    }, WARNING);
                    return;
                }
                if self.get_tool_binary(&Tool::Croc).is_none() {
                    self.show_toast(if is_basic { "Something went wrong. Please try again." } else { "Croc not found" }.to_string(), ERROR);
                    return;
                }
            }
            SelectedTool::Sendme => {}
        }

        let (wait_duration, verify_sas, allow_peer_vpn_wait) =
            self.init_transfer_session(true, is_auto, !is_basic && self.croc_verify_sas_send, false);
        self.active_transfer_local_only = local_only;
        self.active_transfer_direct_kind = local_only.then_some("Offline LAN");
        let croc_confirm_sas = !self.croc_browser_send && verify_sas;
        let known_total = if croc_text_mode {
            None
        } else {
            self.known_total_size().filter(|_| !self.effective_skip_duplicate_files())
        };

        match self.selected_tool {
            SelectedTool::Croc => {
                if let Some(code) = &croc_custom_code_validated {
                    if Self::record_recent_custom_code(&mut self.croc_recent_codes, code) {
                        self.mark_settings_dirty();
                    }
                }
                let (relay, relay_password) = if local_only || self.croc_browser_send {
                    (None, None)
                } else {
                    match croc_relay_config {
                        Some((ep, pass)) => (Some(ep), pass),
                        None => (None, None),
                    }
                };
                let opts = CrocSendOptions {
                    paths: if self.croc_text_mode {
                        Vec::new()
                    } else {
                        self.send_paths()
                    },
                    custom_code: croc_custom_code_validated,
                    text_mode: self.croc_text_mode,
                    route_preference: if local_only || self.croc_browser_send {
                        CrocRoutePreference::Auto
                    } else {
                        self.effective_croc_route_preference()
                    },
                    text_value: croc_text_validated,
                    confirm_sas: croc_confirm_sas,
                    sas_resume_token: croc_confirm_sas
                        .then(|| self.active_send_sas_resume_token.as_deref().and_then(backend::normalize_sas_resume_token))
                        .flatten(),
                    local_vpn: self.vpn_detected,
                    allow_peer_vpn_wait,
                    disable_clipboard: !self.effective_croc_copy_to_clipboard(),
                    relay_password,
                    easy_sendme: false,
                    skip_duplicates: self.effective_skip_duplicate_files(),
                    relay,
                    browser_send: !local_only && self.croc_browser_send,
                    local_only,
                    reconnect_timeout: Some(wait_duration),
                    network_watch: (!local_only).then(|| self.croc_network_watch(true)),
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
                let relay_mode = match self.sendme_relay_mode(local_only) {
                    Ok(mode) => mode,
                    Err(err) => {
                        self.fail_transfer(err);
                        return;
                    }
                };
                let one_shot = self.effective_send_one_shot();
                self.active_send_one_shot = Some(one_shot);
                let opts = SendmeSendOptions {
                    paths: self.send_paths(),
                    one_shot,
                    blob_dir: self.effective_sendme_send_blob_dir(),
                    local_vpn: self.vpn_detected,
                    local_vpn_flag: Some(std::sync::Arc::clone(&self.local_vpn_flag)),
                };
                self.record_send_draft(None, None);
                self.begin_send_history(None, None, known_total.unwrap_or(0), is_auto);
                let (rx, handle) = backend::spawn_sendme_sender(
                    opts,
                    self.effective_skip_duplicate_files(),
                    relay_mode,
                );
                self.attach_transfer_stream(rx, handle);
            }
            SelectedTool::EazySendme => {
                let relay_mode = match self.sendme_relay_mode(false) {
                    Ok(mode) => mode,
                    Err(err) => {
                        self.fail_transfer(err);
                        return;
                    }
                };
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
                let uses_custom = if is_basic {
                    self.basic_custom_code_expanded && !self.eazysendme_custom_code.trim().is_empty()
                } else {
                    !self.eazysendme_random_code
                };
                let code = uses_custom.then(|| self.eazysendme_custom_code.trim().to_owned());
                self.eazysendme_active_custom_code = code.clone();
                if uses_custom {
                    let full_code = new_easy_sendme_code(&self.eazysendme_custom_code);
                    if Self::record_recent_custom_code(&mut self.eazysendme_recent_codes, &full_code) {
                        self.mark_settings_dirty();
                    }
                }
                self.record_send_draft(None, code.clone());
                self.begin_send_history(None, code, known_total.unwrap_or(0), is_auto);
                let (rx, handle) = backend::spawn_sendme_sender(
                    opts,
                    self.effective_skip_duplicate_files(),
                    relay_mode,
                );
                self.attach_transfer_stream(rx, handle);
            }
        }

        self.transfer_state = TransferState::Running;
        self.transfer_start_time = Some(self.animation_time);
        self.transfer_total_bytes = known_total;
    }

    pub(crate) fn start_receive(&mut self, is_auto: bool) {
        self.start_receive_inner(is_auto, None, false, false);
    }

    pub(crate) fn start_receive_inner(&mut self, is_auto: bool, expected_hash: Option<String>, online_verified: bool, peer_vpn_override: bool) {
        let local_only = std::mem::take(&mut self.offline_lan_once);
        let direct_lan_ip = self.offline_lan_receive_ip.take();
        if self.app_updater.installing {
            self.show_toast("DataBeam is updating. Transfers will be available after restart.".into(), WARNING);
            return;
        }
        self.refresh_vpn_status();
        let is_basic = self.is_basic_mode();
        let trimmed_receive = self.receive_code.trim();
        if is_basic && trimmed_receive.is_empty() {
            self.show_toast("Enter a code.".to_owned(), WARNING);
            return;
        }
        let easy_code = easy_sendme_code(trimmed_receive).map(str::to_owned);
        if is_basic && easy_code.is_none() && has_easy_sendme_wire_suffix(trimmed_receive) {
            self.show_toast("Enter a valid code.".to_owned(), WARNING);
            return;
        }
        let croc_cmd_code = (easy_code.is_none()
            && (is_basic || self.selected_tool == SelectedTool::Croc))
            .then(|| normalize_croc_command_code(trimmed_receive))
            .flatten();
        let effective_tool = if easy_code.is_some() {
            SelectedTool::EazySendme
        } else if croc_cmd_code.is_some() {
            SelectedTool::Croc
        } else if is_basic && !trimmed_receive.is_empty() {
            if normalize_sendme_ticket(trimmed_receive).is_some() {
                SelectedTool::Sendme
            } else {
                SelectedTool::Croc
            }
        } else {
            self.selected_tool
        };
        let browser_public_relay = (effective_tool == SelectedTool::Croc)
            .then(|| browser_public_relay_override(&self.receive_code))
            .flatten();
        let allow_lan_croc = if browser_public_relay.is_some() {
            self.allows_offline_hotspot_croc(effective_tool, true)
        } else {
            local_only
                || (effective_tool == SelectedTool::Croc && direct_lan_ip.is_some())
                || self.allows_offline_lan_croc(effective_tool, false)
                || self.allows_offline_hotspot_croc(effective_tool, false)
        };
        if !online_verified && !allow_lan_croc && !(self.online_check)() {
            if !is_auto
                && self
                    .offline_lan_receive_kind(effective_tool, &self.receive_code, browser_public_relay.is_some())
                    .is_some()
            {
                self.pending_offline_lan = Some(PendingOfflineLanAction::StartReceive {
                    peer_vpn: peer_vpn_override,
                    expected_hash,
                });
            } else if is_auto && effective_tool == SelectedTool::EazySendme {
                self.eazy_next_retry_time = Some(self.animation_time + 5.0);
            } else if !is_auto {
                self.show_toast(self.offline_transfer_toast().to_owned(), WARNING);
            }
            return;
        }
        let effective_tool = if local_only {
            self.offline_lan_receive_kind(effective_tool, &self.receive_code, browser_public_relay.is_some())
                .unwrap_or(effective_tool)
        } else {
            effective_tool
        };
        let accepted_paired_offer = self.pairing.pending_active_paired_offer.take().map(Box::new);
        if self.cleanup_deleting || self.sendme_replace_delete_job.is_some() {
            self.show_toast("Finishing cleanup first. Try again in a moment.".to_owned(), WARNING);
            return;
        }
        if self.defer_for_aged_cleanup(PendingAfterAgedCleanup::StartReceive {
            is_auto,
            expected_hash: expected_hash.clone(),
            online_verified,
            peer_vpn_override,
            receive_code: self.receive_code.clone(),
            selected_tool: self.selected_tool,
            local_only,
            direct_lan_ip: direct_lan_ip.clone(),
            accepted_paired_offer: accepted_paired_offer.clone(),
        }) {
            return;
        }
        self.pairing.pending_active_paired_offer = accepted_paired_offer.map(|b| *b);
        if effective_tool != self.selected_tool {
            let supplied = std::mem::take(&mut self.receive_code);
            self.switch_tool(effective_tool);
            self.receive_code = supplied;
        }
        if self.selected_tool == SelectedTool::EazySendme && !self.receive_code.trim().is_empty() {
            let code = new_easy_sendme_code(&self.receive_code);
            if easy_sendme_code(&code).is_none() {
                self.show_toast(if is_basic { "Enter a valid code." } else { "Enter the sender’s EasySendMe code." }.to_owned(), WARNING);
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
        let croc_cmd_code_present = croc_cmd_code.is_some();
        if self.selected_tool == SelectedTool::Sendme {
            if let Some(ticket) = normalize_sendme_ticket(&self.receive_code) {
                self.receive_code = ticket;
            }
        } else if self.selected_tool == SelectedTool::Croc {
            if let Some(code) = croc_cmd_code {
                self.receive_code = code;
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
                let msg = if is_basic {
                    "This link uses an unsupported feature. Switch to Advanced or ask for a regular code.".to_string()
                } else {
                    reason
                };
                self.show_toast(msg, WARNING);
                return;
            }
            let direct_wifi = self.pairing.active_local_wifi.is_some();
            let direct_wifi_uses_custom = direct_wifi
                && self.pairing.active_local_wifi_relay_pass.is_none()
                && self.pairing.active_local_wifi_uses_custom_relay;
            if is_basic
                || local_only
                || direct_lan_ip.is_some()
                || browser_public_relay.is_some()
                || (direct_wifi && !direct_wifi_uses_custom)
            {
                None
            } else {
                match self.active_custom_croc_relay_and_password() {
                    Ok(cfg) => cfg,
                    Err(error) => {
                        self.show_toast(error, WARNING);
                        return;
                    }
                }
            }
        } else {
            None
        };
        let binary = if needs_croc {
            let Some(binary) = self.get_tool_binary(&Tool::Croc) else {
                let msg = if is_basic {
                    "Something went wrong. Please try again."
                } else {
                    "Croc not found"
                };
                self.show_toast(msg.to_string(), ERROR);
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
        let peer_vpn = peer_vpn_override || croc_input.as_ref().is_some_and(|parsed| parsed.peer_vpn);
        let (wait_duration, verify_sas, allow_peer_vpn_wait) =
            self.init_transfer_session(false, is_auto, !is_basic && self.croc_verify_sas_receive, peer_vpn);
        self.active_transfer_local_only = local_only;
        self.active_transfer_direct_kind = if self.selected_tool == SelectedTool::Croc && self.pairing.active_local_wifi.is_some() {
            Some("Hotspot")
        } else if local_only
            || (self.selected_tool == SelectedTool::Croc && direct_lan_ip.is_some())
            || (self.selected_tool == SelectedTool::Sendme
                && backend::native_is_direct_lan_ticket(self.receive_code.trim()))
        {
            Some("Offline LAN")
        } else {
            None
        };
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
                let allow_esm_probe = !local_only
                    && direct_lan_ip.is_none()
                    && self.pairing.active_local_wifi.is_none()
                    && croc_relay_config.is_none()
                    && browser_public_relay.is_none()
                    && parsed.relay.is_none()
                    && !croc_cmd_code_present
                    && easy_code.is_none()
                    && !raw_code.contains("://")
                    && !raw_code.chars().any(char::is_whitespace)
                    && !has_easy_sendme_wire_suffix(&raw_code)
                    && raw_code.chars().count() >= 7
                    && normalize_sendme_ticket(&raw_code).is_none();
                let hotspot_relay = self
                    .pairing
                    .active_local_wifi
                    .as_ref()
                    .map(|s| crate::local_wifi::format_host_port(&s.host_ip, 9009));
                let recorded_relay = if hotspot_relay.is_some() {
                    None
                } else {
                    Some(
                        croc_relay_config
                            .as_ref()
                            .map(|(ep, _)| ep.clone())
                            .unwrap_or_default(),
                    )
                };
                let (relay, relay_password, no_local) = if let Some(hs) = hotspot_relay {
                    let hs_pass = if let Some(ephemeral) = self.pairing.active_local_wifi_relay_pass.clone() {
                        Some(ephemeral)
                    } else if self.pairing.active_local_wifi_uses_custom_relay {
                        croc_relay_config.and_then(|(_, pass)| pass)
                    } else {
                        None
                    };
                    (Some(hs), hs_pass, true)
                } else if let Some(lan_ip) = direct_lan_ip.as_deref() {
                    (Some(crate::local_wifi::format_host_port(lan_ip, 9009)), None, true)
                } else if local_only {
                    (None, None, false)
                } else {
                    match croc_relay_config {
                        Some((ep, pass)) => (Some(ep), pass, false),
                        None => (
                            parsed
                                .relay
                                .filter(|r| croc_relays::is_known_public_croc_relay(r)),
                            None,
                            false,
                        ),
                    }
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
                            self.effective_always_unwrap(),
                            backend::CrocReceiveOptions {
                                code: parsed.code,
                                confirm_sas: verify_sas,
                                local_vpn: self.vpn_detected,
                                allow_peer_vpn_wait,
                                allow_esm_probe,
                                relay,
                                relay_password,
                                no_local,
                                local_only: local_only && direct_lan_ip.is_none(),
                                pake_mode: parsed.pake_mode,
                                alternate_relay_wait: Some(alternate_wait),
                                reconnect_timeout: Some(wait_duration),
                                // Avoid fast-failing when the OS promotes the hotspot default route after DHCP.
                                network_watch: (!local_only && direct_lan_ip.is_none())
                                    .then(|| self.croc_network_watch(!no_local)),
                                ..Default::default()
                            },
                            if local_only || direct_lan_ip.is_some() {
                                None
                            } else {
                                recorded_relay
                            },
                            self.active_transfer_direct_kind.map(str::to_owned),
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
                let relay_mode = match self.sendme_relay_mode(local_only) {
                    Ok(mode) => mode,
                    Err(err) => {
                        self.fail_transfer(err);
                        return;
                    }
                };
                let new_ticket = self.receive_code.trim().to_string();
                let new_hash = native_ticket_to_hex_hash(&new_ticket);
                let changed_draft = self.native_receive_draft.as_ref().and_then(|draft| {
                    if draft.mode != croc_history::ReceiveMode::Sendme {
                        return None;
                    }
                    let old_ticket = draft.ticket.as_deref()?;
                    let old_hash = native_ticket_to_hex_hash(old_ticket)?;
                    if new_hash.as_deref() == Some(old_hash.as_str()) {
                        return None;
                    }
                    let root = draft.blob_root.clone().or_else(|| {
                        let name = format!(".sendme-recv-{old_hash}");
                        self.sendme_blob_scan_roots().into_iter().find(|r| r.join(&name).is_dir())
                    })?;
                    root.join(format!(".sendme-recv-{old_hash}"))
                        .is_dir()
                        .then(|| (old_ticket.to_owned(), root))
                });
                if let Some((old_ticket, blob_dir)) = changed_draft {
                    let deadline = Some(Instant::now() + wait_duration);
                    let (rx, cancel) = backend::preview_sendme_diff(
                        old_ticket.clone(),
                        new_ticket.clone(),
                        blob_dir.clone(),
                        relay_mode,
                        deadline,
                    );
                    self.sendme_diff_job = Some(SendmeDiffPreviewJob {
                        tool: SelectedTool::Sendme,
                        old_ticket,
                        new_ticket,
                        code: None,
                        blob_dir,
                        local_only,
                        attempt: EasyReceiveAttempt::New,
                        cancel,
                        rx,
                    });
                    self.ticket_verification_deadline = None;
                    self.transfer_state = TransferState::Running;
                    self.transfer_phase = TransferPhase::Preparing;
                    self.ticket_verification_status = "Checking updated files";
                    self.transfer_log.push("Checking file changes against saved partial download...".to_string());
                    return;
                }
                let opts = self.native_receive_options(new_ticket);
                let (rx, handle) = backend::sendme_receive_with_relay_mode(opts, relay_mode);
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

    pub(crate) fn render_toast(&mut self, ctx: &egui::Context) {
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
                    let max_w = (ctx.screen_rect().width() - 40.0).max(200.0);
                    egui::Frame::NONE
                        .fill(bg)
                        .corner_radius(BUTTON_ROUNDING)
                        .stroke(egui::Stroke::new(1.0_f32, border))
                        .inner_margin(egui::Margin::symmetric(14, 6))
                        .show(ui, |ui| {
                            ui.set_max_width(max_w);
                            ui.add(
                                egui::Label::new(RichText::new(msg).color(fg).size(12.0))
                                    .wrap_mode(egui::TextWrapMode::Wrap),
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

    pub(crate) fn render_drag_overlay(&self, ctx: &egui::Context) {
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

    pub(crate) fn render_popups(&mut self, ctx: &egui::Context) {
        if self.croc_qr_popup_open {
            let is_broadcast =
                self.selected_tool == SelectedTool::Sendme && !self.effective_send_one_shot();
            let bytes_started = self.transfer_phase == TransferPhase::Transferring
                || self.transfer_done_bytes.unwrap_or(0) > 0;
            if self.transfer_state != TransferState::Running
                || !self.active_transfer_is_send()
                || self.transfer_code.is_none()
            {
                self.croc_qr_popup_open = false;
            } else if !is_broadcast && bytes_started && !self.croc_qr_auto_hidden {
                self.croc_qr_popup_open = false;
                self.croc_qr_auto_hidden = true;
            } else {
                self.render_croc_qr_popup(ctx);
            }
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
        if self.cleanup_result_message.is_some() {
            self.render_cleanup_result_popup(ctx);
        }
        if self.croc_relay_help_open && !self.is_basic_mode() {
            egui::Window::new("Custom relay address")
                .open(&mut self.croc_relay_help_open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .max_width((ctx.screen_rect().width() - 32.0).clamp(260.0, 420.0))
                .show(ctx, |ui| {
                    ui.label("Enter the relay as host:port. The port is required; IPv6 addresses must be in brackets. Private/LAN addresses are allowed — no https://, paths, or spaces.");
                    ui.add_space(4.0);
                    ui.label("Valid examples:");
                    for example in ["relay.example.com:9009", "192.168.1.50:9009", "myrelay:9009", "[2001:db8::1]:9009", "localhost:9009"] {
                        ui.monospace(format!("· {example}"));
                    }
                });
        }
        self.render_pairing_modals(ctx);
        self.render_offline_lan_modal(ctx);
    }

    pub(crate) fn launch_reviewed_sendme_transfer(&mut self, review: PendingSendmeReview) {
        if let Some(ref mut draft) = self.native_receive_draft {
            draft.ticket = Some(review.new_ticket.clone());
            draft.blob_root = Some(review.blob_dir.clone());
        }
        if review.tool == SelectedTool::EazySendme {
            if let Some(code_key) = review.code.clone() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                self.eazysendme_code_ticket_map.insert(
                    code_key,
                    EazyCacheEntry { ticket: review.new_ticket.clone(), timestamp: now },
                );
                self.mark_settings_dirty();
            }
            self.start_easy_sendme_download(review.new_ticket, review.attempt);
        } else {
            self.ticket_verification_deadline = Some(Instant::now() + self.connection_wait_duration());
            match self.sendme_relay_mode(review.local_only) {
                Ok(relay_mode) => {
                    let opts = self.native_receive_options(review.new_ticket);
                    let (rx, handle) = backend::sendme_receive_with_relay_mode(opts, relay_mode);
                    self.attach_transfer_stream(rx, handle);
                }
                Err(err) => self.fail_transfer(err),
            }
        }
    }

    pub(crate) fn keep_old_sendme_partial(&mut self, review: &PendingSendmeReview, msg: &str, toast_color: Color32) {
        self.ticket_verification_status = "";
        if review.tool == SelectedTool::EazySendme {
            let expected = native_ticket_to_hex_hash(&review.old_ticket).unwrap_or_default();
            self.require_fresh_easy_ticket(expected, msg);
        } else {
            self.transfer_code = None;
            self.ticket_verification_deadline = None;
            self.transfer_phase = TransferPhase::Preparing;
            self.transfer_state = TransferState::Idle;
        }
        self.show_toast(msg.to_string(), toast_color);
    }

    pub(crate) fn poll_relay_checks(&mut self) {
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
        if let Some((_url, rx)) = self.custom_iroh_relay_verify_job.take() {
            match rx.try_recv() {
                Ok(Ok((verified_url, rtt_ms))) => {
                    self.apply_verified_custom_iroh_relay(verified_url, rtt_ms);
                }
                Ok(Err(err)) => {
                    self.custom_iroh_relay_error = Some(err);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.custom_iroh_relay_error = Some(
                        "Custom Iroh relay verification could not complete. Try again.".into(),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.custom_iroh_relay_verify_job = Some((_url, rx));
                }
            }
        }
        if let Some(job) = self.sendme_diff_job.take() {
            match job.rx.try_recv() {
                Ok(Ok(Some(diff))) if diff.has_changes() && diff.has_overlap() => {
                    self.ticket_verification_deadline = None;
                    let (storage_warning, can_delete_old_to_fit) = self.evaluate_sendme_review_storage(
                        &job.blob_dir,
                        &diff,
                        job.tool,
                        &job.old_ticket,
                    );
                    self.pending_sendme_review = Some(PendingSendmeReview {
                        tool: job.tool,
                        old_ticket: job.old_ticket,
                        new_ticket: job.new_ticket,
                        code: job.code,
                        blob_dir: job.blob_dir,
                        local_only: job.local_only,
                        diff,
                        attempt: job.attempt,
                        storage_warning,
                        can_delete_old_to_fit,
                    });
                    self.ticket_verification_status = "Review updated files";
                }
                Ok(Ok(_)) | Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    // Fall back safely: EasySendMe keeps its old saved ticket; Sendme continues with a fresh deadline.
                    if job.tool == SelectedTool::EazySendme {
                        let expected = native_ticket_to_hex_hash(&job.old_ticket).unwrap_or_default();
                        self.require_fresh_easy_ticket(
                            expected,
                            "This code didn’t provide a ticket for the saved files. Ask the sender to share the original files again, then enter their current EasySendMe code.",
                        );
                    } else {
                        self.ticket_verification_deadline = Some(Instant::now() + self.connection_wait_duration());
                        match self.sendme_relay_mode(job.local_only) {
                            Ok(relay_mode) => {
                                let opts = self.native_receive_options(job.new_ticket);
                                let (rx, handle) = backend::sendme_receive_with_relay_mode(opts, relay_mode);
                                self.attach_transfer_stream(rx, handle);
                            }
                            Err(err) => self.fail_transfer(err),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.sendme_diff_job = Some(job);
                }
            }
        }
        if let Some(job) = self.sendme_replace_delete_job.take() {
            match job.rx.try_recv() {
                Ok(Ok(())) => {
                    for entry in &job.stale_entries {
                        let _ = croc_history::remove_unchanged_incomplete_receipt(
                            &job.history_dir,
                            entry,
                        );
                    }
                    self.invalidate_history_cache();
                    if !job.cancelled {
                        self.native_receive_entry = None;
                        self.transfer_done_bytes = None;
                        self.transfer_total_bytes = None;
                        self.launch_reviewed_sendme_transfer(job.review);
                    }
                }
                Ok(Err(err)) => {
                    if !job.cancelled {
                        self.keep_old_sendme_partial(&job.review, &err, WARNING);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !job.cancelled {
                        self.keep_old_sendme_partial(
                            &job.review,
                            "Could not delete old partial files completely; some partial files may have been removed.",
                            WARNING,
                        );
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.sendme_replace_delete_job = Some(job);
                }
            }
        }
        if let Some(rx) = &self.custom_iroh_relay_check_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.custom_iroh_relay_result = Some(result);
                    self.custom_iroh_relay_check_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.custom_iroh_relay_result = Some(Err("Custom Iroh relay check could not complete. Try again.".into()));
                    self.custom_iroh_relay_check_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

}
