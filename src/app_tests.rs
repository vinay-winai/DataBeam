use super::{
    extract_croc_received_text, format_eta_compact,
    normalize_sendme_ticket, parse_croc_bar_frame, parse_croc_file_counter_progress,
    parse_croc_total_size_hint, parse_go_duration, parse_payload_progress,
    parse_sendme_imported_size_hint, parse_sendme_item_index, parse_sendme_total_files_hint,
    parse_stage_progress, AppView, DataBeamApp, SavedCustomCrocRelay, SelectedTool,
    TransferMsg, TransferPhase, TransferState,
};
use eframe::egui::Color32;
use sendme_native::core::receive::{TICKET_VERIFICATION_GUIDANCE, TICKET_VERIFICATION_TIMEOUT};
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
            // Home (3), Send arrowhead (1), Receive arrowhead (1), History (3), Help (1), Settings (1);
            // Send/Receive shafts and trays now use pixel-snapped rect_filled shapes instead of paths.
            assert!(paths >= 10, "header should draw vector icons for brand, tabs, history, help, and settings (got {paths})");
            let bounds = |name: &str| labels.iter().find(|(text, _)| text.ends_with(name))
                .unwrap_or_else(|| panic!("missing {name} at width {width} (vpn={vpn_on}), header labels: {labels:?}")).1;
            let engine = bounds("EasySendMe");
            assert!(screen.contains_rect(engine));
            for name in ["Home", "Send", "Receive"] {
                let control = bounds(name);
                assert!(screen.contains_rect(control));
                assert!(!engine.intersects(control));
            }
            if vpn_on {
                let vpn = bounds("VPN detected · 30s wait");
                assert!(
                    screen.contains_rect(vpn),
                    "out of bounds at {width}: vpn={vpn:?}"
                );
                assert!(!vpn.intersects(engine));
                for name in ["Home", "Send", "Receive"] {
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
        "https://getcroc.com/?code=goodboy&relay=croc2.hashpwn.net%3A9009"
    );
    assert_eq!(
        super::qr_payload_for_transfer(SelectedTool::Croc, true, "goodboy", true),
        "https://getcroc.com/?code=goodboy&relay=croc2.hashpwn.net%3A9009&vpn=1"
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
    assert_eq!(super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=pq"), None);
    assert_eq!(super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=spake2"), None);
    assert_eq!(super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=auto"), None);
    assert_eq!(
        super::unsupported_croc_link_feature("https://getcroc.com/?code=goodboy&pake=unknown").as_deref(),
        Some("Croc transfer feature pake=unknown is not yet supported.")
    );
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
    sendme_tx.send(Ok((vec!["https://relay.example/".into()], Some(42)))).unwrap();
    app.poll_relay_checks();
    assert!(app.croc_relay_check_rx.is_none());assert!(app.croc_relay_check_error.is_some());
    assert!(app.sendme_relay_check_rx.is_none());
    assert_eq!(app.sendme_relay_result,Some(Ok((vec!["https://relay.example/".into()], Some(42)))));
}

#[test]
#[ignore="requires public relay network access"]
fn desktop_live_public_relay_checks() {
    let croc=super::backend::check_public_croc_relays().recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    let public_count = croc.iter().filter(|r| !r.is_esm).count();
    assert_eq!(public_count, super::backend::public_croc_relays().len());
    assert!(public_count >= 5);
    for result in croc {println!("{} esm={} reachable={}",result.endpoint,result.is_esm,result.reachable);}
    let (sendme, sendme_ms)=super::backend::check_public_sendme_relay().recv_timeout(std::time::Duration::from_secs(24)).unwrap().unwrap();
    assert!(!sendme.is_empty());println!("Sendme Iroh relay connected (rtt={sendme_ms:?}ms): {}",sendme.join(", "));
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
fn startup_defaults_to_easysendme_and_croc_routing_defaults_to_auto() {
    use super::{default_startup_tool, CrocRoutePreference, Tool, ToolStatus};
    let app = DataBeamApp::default();
    assert_eq!(app.selected_tool, SelectedTool::EazySendme);
    assert_eq!(app.croc_route_preference, CrocRoutePreference::Auto);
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
fn croc_route_preference_defaults_to_auto_and_survives_settings_round_trip() {
    let mut settings: super::UserSettings = serde_json::from_str("{}").unwrap();
    use super::CrocRoutePreference;
    assert_eq!(settings.croc_route_preference, CrocRoutePreference::Auto);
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

    // Without an observed payload start, omit average speed instead of
    // counting prep or waiting-for-receiver time.
    let mut app = DataBeamApp::default();
    app.transfer_start_time = Some(0.0);
    app.transfer_end_time = Some(10.0);
    app.transfer_done_bytes = Some(1000);
    assert!(app.average_transfer_speed_bps().is_none());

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
    assert!(DataBeamApp::format_history_metadata(None, None, None, Some(CrocRoute::Derp), None).contains("DERP relay"));
    assert!(DataBeamApp::format_history_metadata(None, None, None, Some(CrocRoute::Relay), None).contains("Relay"));
    let lan_meta = DataBeamApp::format_history_metadata(None, Some(2000), Some(4096), Some(CrocRoute::Direct), Some("Offline LAN"));
    assert!(lan_meta.contains("Avg 2.0 KB/s"), "expected avg speed in {lan_meta}");
    assert!(lan_meta.contains("Direct · Offline LAN"), "expected route + link kind in {lan_meta}");
    assert_eq!(DataBeamApp::format_history_metadata(None, None, None, None, Some("Hotspot")), "Hotspot");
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
pub(crate) struct SettingsFileGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
impl SettingsFileGuard {
    pub(crate) fn set(path: &std::path::Path) -> Self {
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

#[test]
fn window_inner_size_sanitizes_and_round_trips() {
    use super::sanitize_window_inner_size;
    assert_eq!(sanitize_window_inner_size([0.0, 0.0]), None);
    assert_eq!(sanitize_window_inner_size([459.0, 400.0]), None);
    assert_eq!(sanitize_window_inner_size([f32::NAN, 600.0]), None);
    assert_eq!(sanitize_window_inner_size([5000.0, 800.0]), None);
    assert_eq!(sanitize_window_inner_size([912.4, 701.6]), Some([912.0, 702.0]));

    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    app.last_good_inner = [912.0, 702.0];
    app.persist_user_settings();
    assert_eq!(app.saved_window_inner, Some([912.0, 702.0]));
    assert_eq!(DataBeamApp::startup_window_inner_size(), Some([912.0, 702.0]));

    let mut reloaded = DataBeamApp::default();
    reloaded.load_user_settings();
    assert_eq!(reloaded.last_good_inner, [912.0, 702.0]);
    assert_eq!(reloaded.saved_window_inner, Some([912.0, 702.0]));

    // Iconic or hidden frames must never overwrite the healthy saved size.
    let ctx = egui::Context::default();
    reloaded.window_in_tray = true;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 420.0))),
            ..Default::default()
        },
        |ctx| reloaded.record_last_good_inner(ctx),
    );
    assert_eq!(reloaded.last_good_inner, [912.0, 702.0]);
    reloaded.window_in_tray = false;
    reloaded.tray_quit_requested = true;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520.0, 440.0))),
            ..Default::default()
        },
        |ctx| reloaded.record_last_good_inner(ctx),
    );
    assert_eq!(reloaded.last_good_inner, [912.0, 702.0]);
    reloaded.tray_quit_requested = false;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 610.0))),
            ..Default::default()
        },
        |ctx| reloaded.record_last_good_inner(ctx),
    );
    assert_eq!(reloaded.last_good_inner, [740.0, 610.0]);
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

    // Empty Send (files or Croc text mode) reports missing payload before prompting to continue on LAN.
    app.start_send(false);
    assert_eq!(app.transfer_state, TransferState::Idle);
    assert!(app.pending_offline_lan.is_none());
    assert_eq!(
        app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
        Some("Add files first"),
    );

    app.toast_msg = None;
    app.selected_tool = SelectedTool::Croc;
    app.croc_text_mode = true;
    app.croc_text_value.clear();
    app.start_send(false);
    assert_eq!(app.transfer_state, TransferState::Idle);
    assert!(app.pending_offline_lan.is_none());
    assert_eq!(
        app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
        Some("Enter text to send in text mode"),
    );
    app.croc_text_mode = false;

    // LAN-capable Send (with a payload) and Receive prompt to continue on LAN instead of hard-blocking.
    app.toast_msg = None;
    app.send_items.push(crate::SendItem { path: std::path::PathBuf::from("file.bin"), is_dir: false, size: Some(128) });
    app.start_send(false);
    assert_eq!(app.transfer_state, TransferState::Idle);
    assert!(matches!(app.pending_offline_lan, Some(super::PendingOfflineLanAction::StartSend)));

    app.pending_offline_lan = None;
    app.receive_code = "7-delta-alpha".to_string();
    app.start_receive(false);
    assert_eq!(app.transfer_state, TransferState::Idle);
    assert!(matches!(app.pending_offline_lan, Some(super::PendingOfflineLanAction::StartReceive { .. })));

    // Online-only browser send and non-LAN Sendme ticket still hard-block with the offline transfer toast.
    app.pending_offline_lan = None;
    app.toast_msg = None;
    app.selected_tool = SelectedTool::Croc;
    app.croc_browser_send = true;
    app.start_send(false);
    assert!(app.pending_offline_lan.is_none());
    assert_eq!(
        app.toast_msg.as_ref().map(|(msg, _, _)| msg.as_str()),
        Some(super::OFFLINE_TRANSFER_TOAST),
    );
    app.croc_browser_send = false;

    app.toast_msg = None;
    app.selected_tool = SelectedTool::Sendme;
    app.receive_code = "blob-not-lan".to_string();
    app.start_receive(false);
    assert!(app.pending_offline_lan.is_none());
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

    // Joined direct Wi-Fi hotspot bypasses relay servers (including custom Croc relays).
    app.pairing.active_local_wifi = Some(crate::local_wifi::LocalWifiSession {
        hotspot_ssid: "Direct-Test".to_string(),
        profile_name: "Direct-Test".to_string(),
        previous_ssid: None,
        previous_connection_id: None,
        added_preferred_network: false,
        host_ip: "192.168.49.1".to_string(),
    });
    assert!(app.allows_offline_hotspot_croc(SelectedTool::Croc, false));
    assert!(app.allows_offline_hotspot_croc(SelectedTool::Croc, true));
    assert!(!app.allows_offline_hotspot_croc(SelectedTool::Sendme, false));
    app.croc_custom_relay.clear();
    assert!(app.allows_offline_hotspot_croc(SelectedTool::Croc, false));
    app.croc_custom_relay = "relay.example.com:9009".to_string();
    app.ui_mode = super::UiMode::Basic;
    assert!(app.allows_offline_hotspot_croc(SelectedTool::Croc, false));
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
    app.send_items.push(crate::SendItem { path: std::path::PathBuf::from("file.bin"), is_dir: false, size: Some(128) });
    app.selected_tool = SelectedTool::Croc;
    app.croc_use_custom_code = true;
    app.croc_custom_code = "short".to_string();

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
        is_probe: false,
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
        is_probe: false,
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
        "https://getcroc.com/?code=custom%2B123&relay=3.getcroc.com%3A9009&vpn=1&pake=pq",
    );
    assert_eq!(
        parsed,
        super::ParsedCrocReceiveInput {
            code: "custom+123".into(),
            relay: Some("3.getcroc.com:9009".into()),
            peer_vpn: true,
            pake_mode: Some("pq".into()),
            browser_link: true,
        }
    );
    assert_eq!(
        super::parse_croc_receive_input("https://getcroc.com/?code=custom123&pake=auto").pake_mode,
        None
    );
    assert_eq!(
        super::parse_croc_receive_input("https://getcroc.com/?code=custom123&pake=spake2").pake_mode.as_deref(),
        Some("spake2")
    );
    let plain = super::parse_croc_receive_input("1234-amber-river-cloud-esm");
    assert_eq!(
        plain,
        super::ParsedCrocReceiveInput {
            code: "1234-amber-river-cloud-esm".into(),
            relay: None,
            peer_vpn: false,
            pake_mode: None,
            browser_link: false,
        }
    );
    let blob = super::parse_croc_receive_input("blobafake1234");
    assert!(!blob.peer_vpn);
    assert_eq!(blob.code, "blobafake1234");

    // Cross-platform link parity with Android QrSharing: www/bare-?, fragments, crocapp/croc schemes, and DashBeam tickets.
    for link in [
        "https://www.getcroc.com/?code=amber-river-cloud",
        "getcroc.com?code=amber-river-cloud",
        "https://getcroc.com/r/#amber-river-cloud",
        "https://crocapp.dev/r/#amber-river-cloud",
        "https://www.crocapp.dev/r/#amber-river-cloud",
        "http://crocapp.dev/r#amber-river-cloud",
        "crocapp.dev/r/#amber-river-cloud",
        "crocapp.dev?code=amber-river-cloud",
        "https://crocapp.dev/r/?code=amber-river-cloud",
        "crocapp://receive?code=amber-river-cloud",
        "crocapp://receive#amber-river-cloud",
        "crocapp://r/#amber-river-cloud",
        "crocapp://amber-river-cloud",
        "croc://amber-river-cloud",
        "croc://receive?code=amber-river-cloud",
    ] {
        assert_eq!(super::parse_croc_receive_input(link).code, "amber-river-cloud", "{link}");
    }
    assert_eq!(super::parse_croc_receive_input("https://crocapp.dev/r/#custom+123").code, "custom+123");
    assert_eq!(
        super::unsupported_croc_link_feature("crocapp.dev?code=amber-river-cloud&pake=weird").as_deref(),
        Some("Croc transfer feature pake=weird is not yet supported.")
    );
    assert_eq!(
        super::unsupported_croc_link_feature("https://example.com/?pake=weird"),
        None
    );
    assert_eq!(
        super::parse_croc_receive_input("https://crocapp.dev/faq#privacy").code,
        "https://crocapp.dev/faq#privacy"
    );
    assert_eq!(
        super::parse_croc_receive_input("https://example.com/?code=custom123").code,
        "https://example.com/?code=custom123"
    );
    let dash_ticket = "blobacnapbsj2m6et54djhzluy76ucccswh";
    for link in [
        format!("https://app.dashbeam.net/receive?ticket={dash_ticket}"),
        format!("https://app.dashbeam.net/receive/?ticket={dash_ticket}"),
        format!("http://app.dashbeam.net/receive?ticket={dash_ticket}"),
        format!("app.dashbeam.net/receive?ticket={dash_ticket}"),
        format!("https://app.dashbeam.net/receive?ticket={dash_ticket}&source=qr"),
    ] {
        assert_eq!(super::normalize_sendme_ticket(&link).as_deref(), Some(dash_ticket), "{link}");
    }
    assert_eq!(super::normalize_sendme_ticket(&format!("https://app.dashbeam.net/?ticket={dash_ticket}")), None);
    assert_eq!(super::normalize_sendme_ticket("https://app.dashbeam.net/receive?ticket=blobshort"), None);
    assert_eq!(super::normalize_sendme_ticket("https://app.dashbeam.net/receive?ticket=blobUPPERCASE0123456789"), None);
    assert_eq!(
        super::browser_public_relay_override("https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009").as_deref(),
        Some("3.getcroc.com:9009")
    );
    assert_eq!(
        super::browser_public_relay_override("https://www.getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009").as_deref(),
        Some("3.getcroc.com:9009")
    );
    assert_eq!(
        super::browser_public_relay_override("https://getcroc.com/?code=goodboy&relay=10.0.0.5%3A9109"),
        None
    );
    assert_eq!(
        super::browser_public_relay_override("https://getcroc.com/?code=goodboy&relay=144.225.80.238%3A9009"),
        None
    );
    assert_eq!(
        super::browser_public_relay_override("https://crocapp.dev/r/?code=goodboy&relay=3.getcroc.com%3A9009"),
        None
    );
    assert_eq!(super::browser_public_relay_override("https://getcroc.com/?code=goodboy"), None);
    assert_eq!(
        super::browser_public_relay_override("https://getcroc.com:443/?code=goodboy&relay=3.getcroc.com%3A9009").as_deref(),
        Some("3.getcroc.com:9009")
    );
    for spoof in [
        "https://getcroc.com:x@evil.example/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://getcroc.com@evil.example/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://getcroc.com\\@evil.example/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://getcroc.com:badport/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://getcroc.com:99999/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://[getcroc.com]/?code=goodboy&relay=3.getcroc.com%3A9009",
        "https://[getcroc.com]:443/?code=goodboy&relay=3.getcroc.com%3A9009",
    ] {
        assert_eq!(super::browser_public_relay_override(spoof), None, "{spoof}");
        assert!(!super::parse_croc_receive_input(spoof).browser_link, "{spoof}");
    }
    assert_eq!(
        super::normalize_sendme_ticket(&format!("https://app.dashbeam.net:x@evil.example/receive?ticket={dash_ticket}")),
        None
    );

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
fn croc_copy_to_clipboard_defaults_off_and_persists_when_toggled() {
    let _env = TestSettingsEnv::new();

    let app = DataBeamApp::default();
    assert!(!app.croc_copy_to_clipboard);

    let settings: super::UserSettings = serde_json::from_str("{}").unwrap();
    assert!(!settings.croc_copy_to_clipboard);

    let mut saved = DataBeamApp::default();
    saved.croc_copy_to_clipboard = true;
    saved.persist_user_settings();

    let mut reloaded = DataBeamApp::default();
    assert!(!reloaded.croc_copy_to_clipboard);
    reloaded.load_user_settings();
    assert!(reloaded.croc_copy_to_clipboard);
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
        labels.iter().any(|(text, _)| text.contains("Copy link")),
        "expected Copy link button in Croc browser transfer card: {labels:?}"
    );
    assert!(
        labels.iter().any(|(text, _)| text.contains("Show QR")),
        "expected Show QR button in Croc browser transfer card: {labels:?}"
    );
    assert!(
        !labels.iter().any(|(text, _)| text.contains("Copy Code") || text == "Copy"),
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
        regular_labels.iter().any(|(text, _)| text == "Copy"),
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
fn non_running_send_hides_share_code_qr_offer_and_closes_qr_popup() {
    for state in [TransferState::Failed("Transfer cancelled".into()), TransferState::Completed] {
        let mut app = DataBeamApp::default();
        app.selected_tool = SelectedTool::Croc;
        app.view = AppView::Send;
        app.transfer_is_send = Some(true);
        app.transfer_state = state.clone();
        app.transfer_phase = TransferPhase::WaitingForReceiver;
        app.transfer_code = Some("mailed-wanting-dir".to_string());
        app.croc_qr_popup_open = true;
        app.pairing.store.peers.push(crate::pairing::identity::PairedPeer {
            id: "peer-1".into(),
            name: "SM-M336BU".into(),
            nickname: None,
            pair_psk: zeroize::Zeroizing::new([0u8; 32]),
            role: crate::pairing::identity::PairRole::Initiator,
            policy: crate::pairing::identity::PeerPolicy::Ask,
            pinned: false,
            paired_at_secs: 0,
            last_wan_used_secs: 0,
            last_rx_counter: 0,
            last_tx_counter: 0,
        });
        app.pairing.snapshot = Some(crate::pairing::transport::PairingSnapshot {
            discovery_mode: crate::pairing::identity::DiscoveryMode::PairedOnly,
            everyone_remaining_secs: 0,
            wan_enabled: true,
            lan_ready: true,
            lan_port: 0,
            active_wan_peer_ids: Vec::new(),
            active_wan_endpoint_count: 0,
            lan_peers: Vec::new(),
        });

        let labels = transfer_card_labels(&mut app);
        for hidden in ["Share this code:", "Show QR", "Offer to:"] {
            assert!(
                !labels.iter().any(|(text, _)| text.contains(hidden)),
                "{state:?} send must hide {hidden:?}: {labels:?}"
            );
        }
        let ctx = egui::Context::default();
        let row_out = ctx.run(egui::RawInput::default(), |ui_ctx| {
            egui::CentralPanel::default().show(ui_ctx, |ui| {
                app.show_pairing_active_send_row(ui);
            });
            app.render_popups(ui_ctx);
        });
        let row_labels = extract_test_labels(&row_out);
        assert!(
            !row_labels.iter().any(|(text, _)| text.contains("Offer to:")),
            "{state:?} send must hide direct active offer row: {row_labels:?}"
        );
        assert!(!app.croc_qr_popup_open, "{state:?} must close stale QR popup");
    }
}

#[test]
fn qr_popup_auto_hides_once_when_bytes_start_except_broadcast() {
    let ctx = egui::Context::default();
    let mut app = DataBeamApp::default();
    app.selected_tool = SelectedTool::Croc;
    app.view = AppView::Send;
    app.transfer_is_send = Some(true);
    app.transfer_state = TransferState::Running;
    app.transfer_phase = TransferPhase::WaitingForReceiver;
    app.transfer_code = Some("amber-river-cloud".into());
    app.croc_qr_popup_open = true;

    // Waiting before bytes move keeps QR open.
    let _ = ctx.run(egui::RawInput::default(), |ui_ctx| app.render_popups(ui_ctx));
    assert!(app.croc_qr_popup_open);
    assert!(!app.croc_qr_auto_hidden);

    // Entering Transferring auto-hides QR once for non-broadcast modes.
    app.transfer_phase = TransferPhase::Transferring;
    let _ = ctx.run(egui::RawInput::default(), |ui_ctx| app.render_popups(ui_ctx));
    assert!(!app.croc_qr_popup_open);
    assert!(app.croc_qr_auto_hidden);

    // Manually re-opening QR mid-transfer stays open.
    app.croc_qr_popup_open = true;
    let _ = ctx.run(egui::RawInput::default(), |ui_ctx| app.render_popups(ui_ctx));
    assert!(app.croc_qr_popup_open);

    // Sendme Broadcast keeps QR open even while transferring bytes.
    app.selected_tool = SelectedTool::Sendme;
    app.ui_mode = crate::UiMode::Advanced;
    app.sendme_one_shot = false;
    app.croc_qr_auto_hidden = false;
    app.transfer_done_bytes = Some(4096);
    app.croc_qr_popup_open = true;
    let _ = ctx.run(egui::RawInput::default(), |ui_ctx| app.render_popups(ui_ctx));
    assert!(app.croc_qr_popup_open);
    assert!(!app.croc_qr_auto_hidden);
}

#[test]
fn croc_text_mode_preserves_and_hides_queued_files() {
    let env = TestSettingsEnv::new();
    let ctx = egui::Context::default();
    let screen = egui::vec2(620.0, 820.0);
    let mut app = DataBeamApp::default();
    app.ui_mode = crate::UiMode::Basic;
    app.view = AppView::Send;
    app.selected_tool = SelectedTool::EazySendme;
    app.send_items.push(crate::SendItem {
        path: env.dir.path().join("kept.bin"),
        is_dir: false,
        size: Some(4096),
    });

    // Basic: switching to Text preserves send_items without toast/wipe and hides the file card.
    click_label_in_ui(&ctx, screen, "Text", |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    });
    assert!(app.croc_text_mode);
    assert_eq!(app.selected_tool, SelectedTool::Croc);
    assert_eq!(app.send_items.len(), 1);
    assert!(app.toast_msg.is_none());
    let labels = extract_test_labels(&ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() }, |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    }));
    assert!(!labels.iter().any(|(t, _)| t.contains("kept.bin") || t.contains("Text mode enabled")));

    // Advanced Croc: switching Files/Folders <-> Text also preserves send_items and allows Text send.
    app.ui_mode = crate::UiMode::Advanced;
    app.croc_text_mode = false;
    click_label_in_ui(&ctx, screen, "Text", |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    });
    assert!(app.croc_text_mode);
    assert_eq!(app.send_items.len(), 1);
    app.croc_text_value = "Hello text".into();
    let adv_labels = extract_test_labels(&ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() }, |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    }));
    assert!(!adv_labels.iter().any(|(t, _)| t.contains("Clear files/folders")));

    // Recording a text send draft/history must not include hidden send_items.
    app.record_send_draft(Some("Hello text".into()), None);
    let draft_path = DataBeamApp::send_draft_path().unwrap();
    let (draft, _) = crate::secure_storage::read_encrypted_or_legacy_json::<crate::SendDraft>(
        draft_path.parent().unwrap(),
        &draft_path,
        b"databeam:send-draft:v1",
    )
    .unwrap();
    assert!(draft.paths.is_empty());
    assert_eq!(draft.text.as_deref(), Some("Hello text"));
    app.begin_send_history(Some("Hello text".into()), None, 0, false);
    let entry = app.active_send_entry.as_ref().unwrap();
    assert!(entry.paths.is_empty());
    assert_eq!(entry.text.as_deref(), Some("Hello text"));
    assert_eq!(entry.title, "Text: Hello text");

    // Paired offer draft in text mode must report text size, never hidden send_items bytes.
    app.transfer_state = TransferState::Running;
    app.transfer_phase = TransferPhase::WaitingForReceiver;
    app.transfer_is_send = Some(true);
    app.transfer_code = Some("amber-river-cloud".into());
    app.transfer_total_bytes = None;
    let offer = app.current_offer_draft().unwrap();
    assert!(offer.is_text);
    assert_eq!(offer.summary, "Text message");
    assert_eq!(offer.item_count, 1);
    assert_eq!(offer.total_bytes, "Hello text".len() as u64);
    app.transfer_state = TransferState::Idle;
    app.transfer_phase = TransferPhase::Preparing;
    app.transfer_is_send = None;
    app.transfer_code = None;

    // Switching back to Files restores the preserved item in the UI.
    click_label_in_ui(&ctx, screen, "Files/Folders", |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    });
    assert!(!app.croc_text_mode);
    assert_eq!(app.send_items.len(), 1);
    let back_labels = extract_test_labels(&ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() }, |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    }));
    assert!(back_labels.iter().any(|(t, _)| t.contains("kept.bin")));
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
    app.croc_relay_draft_endpoint = "10.0.0.5:9109".to_string();
    app.croc_relay_draft_password.clear();
    assert!(app.save_custom_croc_relay_draft().is_err());

    app.croc_relay_draft_password = "vault-password".to_string();
    app.save_custom_croc_relay_draft().unwrap();
    assert_eq!(app.croc_saved_relays.len(), 1);
    assert_eq!(app.custom_croc_relay().as_deref(), Some("10.0.0.5:9109"));
    assert_eq!(
        app.active_custom_croc_relay_and_password().unwrap(),
        Some(("10.0.0.5:9109".to_string(), Some("vault-password".to_string())))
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
    for expected in ["DataBeam", "Engine", "Croc", "Sendme", "Quick actions", "Croc files", "Croc text", "Send to browser", "EasySendMe", "Broadcast"] {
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
        ("Broadcast", SelectedTool::Sendme, AppView::Send, false, false, false),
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
        "Files and storage",
        "Window and tray",
        "Relays",
    ] {
        assert!(has(&settings_labels, expected), "Settings missing {expected:?}: {settings_labels:?}");
    }
    // Expand Transfers and Relays under ADVANCED.
    let tall_size = egui::vec2(720.0, 1800.0);
    let tall_screen = egui::Rect::from_min_size(egui::Pos2::ZERO, tall_size);
    let render_settings_tall = |a: &mut DataBeamApp, ui_ctx: &egui::Context| {
        egui::CentralPanel::default().show(ui_ctx, |ui| a.show_settings_page(ui, ui_ctx));
    };
    click_label_in_ui(&ctx, tall_size, "Transfers", |ui_ctx| render_settings_tall(&mut app, ui_ctx));
    let transfers_labels = extract_test_labels(&ctx.run(
        egui::RawInput { screen_rect: Some(tall_screen), ..Default::default() },
        |ui_ctx| render_settings_tall(&mut app, ui_ctx),
    ));
    for expected in [
        "Croc file routing",
        "Connection wait timeout",
        "Skip identical files when sending",
        "Auto-copy Croc code to clipboard",
    ] {
        assert!(has(&transfers_labels, expected), "Transfers missing {expected:?}: {transfers_labels:?}");
    }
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
    let _ = ctx.run(
        egui::RawInput { screen_rect: Some(tall_screen), ..Default::default() },
        |ui_ctx| {
            render_settings_tall(&mut app, ui_ctx);
            app.render_popups(ui_ctx);
        },
    );
    let help_labels = extract_test_labels(&ctx.run(
        egui::RawInput { screen_rect: Some(tall_screen), ..Default::default() },
        |ui_ctx| {
            render_settings_tall(&mut app, ui_ctx);
            app.render_popups(ui_ctx);
        },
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
    // Mid-transfer guard: setup form (including Turn off custom relay) is collapsed while Running.
    app.croc_browser_send = false;
    app.transfer_state = TransferState::Running;
    let running_labels = render_themed_labels(size, |ui_ctx| {
        egui::CentralPanel::default().show(ui_ctx, |ui| app.show_send(ui));
    });
    assert!(!has(&running_labels, "Turn off custom relay"), "Turn off custom relay must be hidden while Running");
    assert_eq!(app.custom_croc_relay().as_deref(), Some("10.0.0.5:9109"), "custom relay must stay pinned while Running");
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
        is_probe: false,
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
    assert!(app.cleanup_deleting);
    let scan = app
        .cleanup_scan_rx
        .take()
        .unwrap()
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    app.apply_blob_cleanup_scan(scan);
    assert!(!app.cleanup_deleting);
    assert!(!fake_partial.exists());
    assert!(
        app.cleanup_result_message
            .as_deref()
            .is_some_and(|m| m.starts_with("Freed ") && m.contains("Saved files")),
        "unexpected cleanup result dialog: {:?}",
        app.cleanup_result_message
    );
    let (result_labels, _) = click_label_in_ui(&ctx, size, "OK", |ui_ctx| app.render_cleanup_result_popup(ui_ctx));
    assert!(has(&result_labels, "Freed "), "Result dialog missing freed amount: {result_labels:?}");
    assert!(app.cleanup_result_message.is_none(), "OK should dismiss cleanup result dialog");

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
    app.croc_text_value = "hello".into();
    app.start_send(false);
    assert_eq!(app.toast_msg.as_ref().map(|t| t.0.as_str()), Some("Custom code phrase is not entered"));

    app.croc_custom_code = "bad-code-esm".into();
    app.start_send(false);
    assert_eq!(
        app.toast_msg.as_ref().map(|t| t.0.as_str()),
        Some("Choose a Croc code that ends with something other than -esm.")
    );
    app.croc_custom_code = "abesm".into();
    app.croc_text_value = "hello".into();
    app.toast_msg = None;
    app.start_send(false);
    assert_eq!(
        app.toast_msg.as_ref().map(|t| t.0.as_str()),
        Some("Croc code should be more than 6 characters"),
        "expected non-hyphenated abesm to pass -esm suffix check and hit length validation"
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

#[test]
fn basic_mode_fresh_install_vs_legacy_upgrade_and_random_code_default() {
    use crate::UiMode;
    // Fresh install (no settings file) enters Basic onboarding with random code ON.
    let env_fresh = TestSettingsEnv::new();
    let mut fresh = DataBeamApp::default();
    assert!(fresh.eazysendme_random_code);
    fresh.load_user_settings();
    assert_eq!(fresh.ui_mode, UiMode::Basic);
    assert!(!fresh.onboarding_done);
    assert_eq!(fresh.view, AppView::Send);
    assert!(fresh.eazysendme_random_code);
    drop(env_fresh);

    // Existing legacy settings.json without ui_mode/onboarding_done upgrades to Advanced.
    let env_legacy = TestSettingsEnv::new();
    let path = DataBeamApp::settings_file_path().expect("settings path");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"eazysendme_random_code": false}"#).unwrap();
    let mut legacy = DataBeamApp::default();
    legacy.load_user_settings();
    assert_eq!(legacy.ui_mode, UiMode::Advanced);
    assert!(legacy.onboarding_done);
    assert!(!legacy.eazysendme_random_code);
    drop(env_legacy);
}

#[test]
fn apply_ui_mode_basic_preserves_custom_relays_and_sas_preferences() {
    use crate::{ConnectionDelayMode, CrocRoutePreference, UiMode};
    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    let relay = SavedCustomCrocRelay {
        id: "r1".to_string(),
        endpoint: "10.0.0.9:9109".to_string(),
        password: "secret".to_string(),
    };
    app.croc_saved_relays.push(relay);
    app.croc_active_relay_id = Some("r1".to_string());
    app.sync_custom_croc_relay_cache();
    app.custom_iroh_relay_draft = "https://relay.example.com:8443/iroh".to_string();
    assert_eq!(
        app.save_custom_iroh_relay_draft().unwrap(),
        "https://relay.example.com:8443/iroh/"
    );
    app.croc_route_preference = CrocRoutePreference::AlwaysRelay;
    app.skip_duplicate_files = true;
    app.always_unwrap = false;
    app.croc_copy_to_clipboard = false;
    app.sendme_one_shot = false;
    app.transfer_cleanup_days = 30;
    app.transfer_history_cap = false;
    app.connection_delay_mode = ConnectionDelayMode::ThirtySec;
    app.croc_verify_sas_send = true;
    app.croc_verify_sas_receive = true;
    app.view = AppView::Home;
    app.apply_ui_mode(UiMode::Basic);

    assert!(app.is_basic_mode());
    assert!(app.onboarding_done);
    assert_eq!(app.view, AppView::Send);
    // Effective values in Basic always use safe defaults.
    assert!(app.custom_croc_relay().is_none());
    assert!(app.active_custom_croc_relay_and_password().unwrap().is_none());
    assert!(app.active_custom_iroh_relay().is_none());
    assert!(matches!(
        app.sendme_relay_mode(false).unwrap(),
        crate::backend::NativeRelayModeOption::Default
    ));
    assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::PreferRelayKeepLan);
    assert!(!app.effective_skip_duplicate_files());
    assert!(app.effective_always_unwrap());
    assert!(!app.effective_croc_copy_to_clipboard());
    assert_eq!(app.effective_transfer_cleanup_days(), 7);
    assert!(app.effective_transfer_history_cap());
    assert_eq!(app.effective_connection_delay_mode(), ConnectionDelayMode::Auto);
    assert!(app.effective_send_one_shot());
    // Stored Advanced preferences stay intact for switching back.
    assert_eq!(app.croc_active_relay_id.as_deref(), Some("r1"));
    assert_eq!(app.croc_saved_relays.len(), 1);
    assert_eq!(app.croc_saved_relays[0].id, "r1");
    assert_eq!(app.custom_iroh_relay_url, "https://relay.example.com:8443/iroh/");
    assert!(app.croc_verify_sas_send);
    assert!(app.croc_verify_sas_receive);
    assert!(!app.basic_custom_code_expanded);
    assert!(!app.basic_broadcast_mode);

    app.apply_ui_mode(UiMode::Advanced);
    app.selected_tool = SelectedTool::Sendme;
    assert_eq!(app.custom_croc_relay().as_deref(), Some("10.0.0.9:9109"));
    assert_eq!(
        app.active_custom_iroh_relay().as_deref(),
        Some("https://relay.example.com:8443/iroh/")
    );
    assert!(matches!(
        app.sendme_relay_mode(false).unwrap(),
        crate::backend::NativeRelayModeOption::Custom(_)
    ));
    assert!(matches!(
        app.sendme_relay_mode(true).unwrap(),
        crate::backend::NativeRelayModeOption::Disabled
    ));
    app.custom_iroh_relay_url = "http://8.8.8.8:3340".to_string();
    assert!(app.sendme_relay_mode(false).is_err());
    // Turning off keeps the saved URL so it can be re-enabled in one click.
    app.set_custom_iroh_relay_enabled(false);
    assert!(app.active_custom_iroh_relay().is_none());
    assert_eq!(app.custom_iroh_relay_url, "http://8.8.8.8:3340");
    assert!(matches!(
        app.sendme_relay_mode(false).unwrap(),
        crate::backend::NativeRelayModeOption::Default
    ));
    app.set_custom_iroh_relay_enabled(true);
    assert_eq!(app.active_custom_iroh_relay().as_deref(), Some("http://8.8.8.8:3340"));
    app.delete_custom_iroh_relay();
    assert!(app.custom_iroh_relay_url.is_empty());
    assert!(app.active_custom_iroh_relay().is_none());
    assert!(matches!(
        app.sendme_relay_mode(false).unwrap(),
        crate::backend::NativeRelayModeOption::Default
    ));
    assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::AlwaysRelay);
    assert!(app.effective_skip_duplicate_files());
    assert!(!app.effective_always_unwrap());
    assert!(!app.effective_croc_copy_to_clipboard());
    assert_eq!(app.effective_transfer_cleanup_days(), 30);
    assert!(!app.effective_transfer_history_cap());
    assert_eq!(app.effective_connection_delay_mode(), ConnectionDelayMode::ThirtySec);
    assert!(!app.effective_send_one_shot());
}

#[test]
fn basic_error_texts_map_cleanly_without_engine_jargon() {
    let banned = ["croc", "sendme", "easysendme", "derp", "doh", "iroh", "tailcat", "-esm", "2fa", "sas", "pake", "ticket", "broadcast"];
    let cases = [
        ("Not enough disk space", "Not enough storage space on this device."),
        ("Custom relay requires a relay password", "This transfer uses a custom relay. Ask the sender to turn it off and send again, or switch to Advanced in Settings."),
        ("Sender offered different files", "Files didn't match. Ask the sender to start a new transfer."),
        ("File verification failed", "Files didn't match. Ask the sender to start a new transfer."),
        ("Room already claimed by another receiver", "This code is already being used by another device. Ask for a new code."),
        ("Relay DNS lookup failed", "No internet connection. Connect and try again."),
        ("wrong password", "Code not found or expired. Check it and try again."),
        ("could not authenticate a sender on known relays", "Code not found or expired. Check it and try again."),
        ("no sender waiting on relay", "Code not found or expired. Check it and try again."),
        ("EOF connection reset", "Connection dropped. Try again."),
        ("timed out waiting for peer", "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."),
        ("could not connect to relay", "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."),
        ("Croc public relay for this code is temporarily failing", "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."),
        ("Croc public relays could not be reached", "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."),
        ("connection refused", "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."),
        ("mystery failure", "Something went wrong. Please try again."),
    ];
    for (raw, expected) in cases {
        let mapped = DataBeamApp::basic_error_text(raw, true);
        assert_eq!(mapped, expected);
        let lower = mapped.to_ascii_lowercase();
        for term in banned {
            assert!(!lower.contains(term), "Basic error leaked '{term}': {mapped}");
        }
    }
    assert_eq!(
        DataBeamApp::basic_error_text("Custom relay requires a relay password", false),
        "This send uses a custom relay. Switch to Advanced in Settings."
    );
    // Verify the normalized mismatch text produced by fail_transfer -> explain_croc_failure.
    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    app.selected_tool = SelectedTool::Croc;
    app.fail_transfer("wrong password".to_string());
    if let TransferState::Failed(stored) = &app.transfer_state {
        assert_eq!(
            DataBeamApp::basic_error_text(stored, true),
            "Code not found or expired. Check it and try again."
        );
    } else {
        panic!("expected Failed transfer state");
    }
    assert!(crate::easy_sendme_code("1234-ocean-monkey").is_none());
    assert!(crate::normalize_sendme_ticket("1234-ocean-monkey").is_none());
}

#[test]
fn receive_failed_edit_resets_to_idle_and_try_with_esm_respects_custom_relay_pin() {
    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    app.ui_mode = crate::UiMode::Basic;
    app.onboarding_done = true;
    app.view = AppView::Receive;
    app.selected_tool = SelectedTool::Croc;
    app.transfer_is_send = Some(false);
    app.receive_code = "alpha-bravo-charlie".to_string();
    app.transfer_state = TransferState::Failed("Timed out waiting for the sender to join.".to_string());

    // Plain public Croc failure offers Try with -esm in Basic mode.
    assert!(app.can_offer_try_with_esm(true));
    assert!(app.can_offer_try_with_esm(false));

    // Privacy pin: Advanced with a non-loopback custom Croc relay hides Try with -esm.
    app.croc_saved_relays.push(crate::SavedCustomCrocRelay {
        id: "r1".to_string(),
        endpoint: "relay.example.com:9009".to_string(),
        password: String::new(),
    });
    app.croc_active_relay_id = Some("r1".to_string());
    app.ui_mode = crate::UiMode::Advanced;
    assert!(!app.can_offer_try_with_esm(false));
    app.ui_mode = crate::UiMode::Basic;
    assert!(app.can_offer_try_with_esm(true));
    app.croc_active_relay_id = None;
    app.croc_saved_relays.clear();

    // Already -esm or low storage must not offer Try with -esm.
    app.receive_code = "alpha-bravo-charlie-esm".to_string();
    assert!(!app.can_offer_try_with_esm(true));
    app.receive_code = "alpha-bravo-charlie".to_string();
    app.transfer_state = TransferState::Failed("Not enough disk space".to_string());
    assert!(!app.can_offer_try_with_esm(true));

    // Editing the Receive box while Failed resets to Idle, keeps text, and shows Receive.
    app.transfer_state = TransferState::Failed("Timed out waiting for the sender to join.".to_string());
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
    let failed_out = render(&mut app, Vec::new());
    let failed_labels = extract_test_labels(&failed_out);
    assert!(failed_labels.iter().any(|(t, _)| t == "Try with -esm"), "{failed_labels:?}");
    assert!(failed_labels.iter().any(|(t, _)| t == "New transfer"), "{failed_labels:?}");

    // Focus the input box and type a character -> resets Failed -> Idle, preserves code, shows Receive.
    let (_, box_rect) = failed_labels
        .iter()
        .find(|(t, _)| t.contains("alpha-bravo-charlie"))
        .expect("receive code box");
    let mut events = pointer_click_events(box_rect.center());
    events.push(egui::Event::Text("x".to_string()));
    let edited_out = render(&mut app, events);
    assert_eq!(app.transfer_state, TransferState::Idle);
    assert!(app.receive_code.contains('x') && app.receive_code.len() == "alpha-bravo-charlie".len() + 1, "{}", app.receive_code);
    let edited_labels = extract_test_labels(&edited_out);
    assert!(edited_labels.iter().any(|(t, _)| t == "Receive"), "{edited_labels:?}");
    assert!(!edited_labels.iter().any(|(t, _)| t == "New transfer"), "{edited_labels:?}");

    // Pressing Enter inside receive_code_input consumes Enter and attempts Receive without wiping the code.
    app.receive_code = "alpha-bravo-charlie".to_string();
    app.online_check = || false;
    let _ = render(&mut app, vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert_eq!(app.receive_code, "alpha-bravo-charlie");
    assert!(app.pending_offline_lan.is_some());
}

#[test]
fn basic_slow_and_down_sendme_relay_triggers_croc_backup() {
    use crate::{CrocRoutePreference, SendmeRoute, Tool, ToolStatus, UiMode};
    let _env = TestSettingsEnv::new();
    assert!(DataBeamApp::is_sendme_relay_down_error("DERP relay lookup failed"));
    assert!(DataBeamApp::is_sendme_relay_down_error("timed out waiting for iroh relay"));
    assert!(!DataBeamApp::is_sendme_relay_down_error("wrong password"));
    assert!(!DataBeamApp::is_sendme_relay_down_error("Transfer cancelled"));

    let mut app = DataBeamApp::default();
    app.tool_statuses = vec![ToolStatus {
        tool: Tool::Croc,
        available: true,
        path: Some("croc".to_string()),
        version: Some("11.7.5".to_string()),
    }];
    // Basic overrides any Advanced route preference to PreferRelayKeepLan.
    for pref in [
        CrocRoutePreference::Auto,
        CrocRoutePreference::PreferDirect,
        CrocRoutePreference::AlwaysRelay,
        CrocRoutePreference::PreferRelayKeepLan,
    ] {
        app.croc_route_preference = pref;
        app.apply_ui_mode(UiMode::Basic);
        assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::PreferRelayKeepLan);
        app.apply_ui_mode(UiMode::Advanced);
        assert_eq!(app.effective_croc_route_preference(), pref);
    }

    app.apply_ui_mode(UiMode::Basic);
    app.selected_tool = SelectedTool::EazySendme;
    app.transfer_state = TransferState::Running;
    app.transfer_phase = TransferPhase::Transferring;
    app.sendme_route = Some(SendmeRoute::Relay);
    app.transfer_speed_bps = Some(120_000.0);

    let t0 = std::time::Instant::now();
    app.update_slow_relay_advisor(t0);
    assert!(!app.slow_relay_croc_hint);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(119));
    assert!(!app.slow_relay_croc_hint);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(120));
    assert!(app.slow_relay_croc_hint);

    // Switching back to fast speed before trigger resets window; resetting clears hint.
    app.reset_transfer();
    assert!(!app.slow_relay_croc_hint);
    app.transfer_state = TransferState::Running;
    app.transfer_phase = TransferPhase::Transferring;
    app.sendme_route = Some(SendmeRoute::Relay);
    app.transfer_speed_bps = Some(120_000.0);
    app.transfer_done_bytes = Some(40);
    app.transfer_total_bytes = Some(100);
    app.update_slow_relay_advisor(t0);
    app.transfer_speed_bps = Some(900_000.0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(60));
    assert!(app.slow_relay_since.is_none());
    assert!(!app.slow_relay_croc_hint);

    // Unlatches once triggered if speed recovers, route upgrades to direct, progress >= 50%, or broadcast is on.
    app.transfer_speed_bps = Some(120_000.0);
    app.update_slow_relay_advisor(t0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(120));
    assert!(app.slow_relay_croc_hint);
    app.transfer_speed_bps = Some(600_000.0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(121));
    assert!(!app.slow_relay_croc_hint);

    app.transfer_speed_bps = Some(120_000.0);
    app.update_slow_relay_advisor(t0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(120));
    assert!(app.slow_relay_croc_hint);
    app.sendme_route = Some(SendmeRoute::Direct);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(121));
    assert!(!app.slow_relay_croc_hint);

    app.sendme_route = Some(SendmeRoute::Relay);
    app.update_slow_relay_advisor(t0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(120));
    assert!(app.slow_relay_croc_hint);
    app.transfer_done_bytes = Some(50);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(121));
    assert!(!app.slow_relay_croc_hint);

    app.transfer_done_bytes = Some(10);
    app.basic_broadcast_mode = true;
    app.update_slow_relay_advisor(t0);
    app.update_slow_relay_advisor(t0 + std::time::Duration::from_secs(200));
    assert!(!app.slow_relay_croc_hint);
}

#[test]
fn basic_mode_ui_renders_clean_copy_without_engine_jargon() {
    use crate::{theme, ThemeMode, UiMode};
    let _env = TestSettingsEnv::new();
    let ctx = egui::Context::default();
    theme::configure_fonts(&ctx);
    theme::apply_theme_mode(&ctx, ThemeMode::Dark);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 760.0));
    let mut app = DataBeamApp::default();
    app.apply_ui_mode(UiMode::Basic);

    let capture = |f: &mut dyn FnMut(&egui::Context)| -> String {
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts.clear();
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let out = ctx.run(input, |c| f(c));
            for shape in out.shapes {
                if let egui::Shape::Text(t) = shape.shape {
                    texts.push(t.galley.text().to_owned());
                }
            }
        }
        texts.join(" | ")
    };

    let banned = ["easysendme", "croc", "sendme", "derp", "2fa", "sas", "broadcast", "relays", "advanced", "-esm"];
    let check_clean = |surface: &str, text: &str, allow_advanced: bool| {
        let lower = text.to_ascii_lowercase();
        for term in banned {
            if allow_advanced && term == "advanced" {
                continue;
            }
            assert!(!lower.contains(term), "Basic {surface} leaked '{term}' in: {text}");
        }
    };

    let onboarding = capture(&mut |c| app.show_onboarding_chooser(c));
    assert!(onboarding.contains("Basic") && onboarding.contains("Recommended") && onboarding.contains("Advanced"));

    let send = capture(&mut |c| {
        app.view = AppView::Send;
        egui::CentralPanel::default().show(c, |ui| app.show_send(ui));
    });
    assert!(send.contains("Use a custom code"));
    check_clean("Send", &send, false);

    let receive = capture(&mut |c| {
        app.view = AppView::Receive;
        egui::CentralPanel::default().show(c, |ui| app.show_receive(ui));
    });
    assert!(receive.contains("Enter code"));
    check_clean("Receive", &receive, false);

    let history = capture(&mut |c| {
        app.view = AppView::History;
        egui::CentralPanel::default().show(c, |ui| app.show_history_page(ui));
    });
    assert!(history.contains("Receive") && history.contains("Send"));
    check_clean("History", &history, false);

    let settings = capture(&mut |c| {
        app.view = AppView::Settings;
        egui::CentralPanel::default().show(c, |ui| app.show_settings_page(ui, c));
    });
    assert!(settings.contains("App mode") && settings.contains("Save folder") && settings.contains("Help & About"));
}

#[test]
fn basic_mode_preserves_sas_custom_codes_and_guards_backup_and_relay_errors() {
    use crate::{SendDraft, Tool, ToolStatus, UiMode};
    let _env = TestSettingsEnv::new();

    // Relay error classifier avoids local-path false positives and catches DNS failures.
    assert!(!DataBeamApp::is_sendme_relay_down_error(r"C:\Users\me\relay\report.pdf: access denied"));
    assert!(DataBeamApp::is_sendme_relay_down_error("dial tcp: lookup example.com: no such host"));
    assert!(DataBeamApp::is_sendme_relay_down_error("timed out waiting for iroh relay"));

    let mut app = DataBeamApp::default();
    app.tool_statuses = vec![ToolStatus {
        tool: Tool::Croc,
        available: true,
        path: Some("croc".to_string()),
        version: Some("11.7.5".to_string()),
    }];
    app.croc_verify_sas_send = true;
    app.croc_verify_sas_receive = true;
    app.croc_custom_code = "my-croc-code".to_string();
    app.eazysendme_custom_code = "my-esm-code".to_string();
    app.eazysendme_random_code = false;
    app.apply_ui_mode(UiMode::Basic);

    // Completing transfers or clearing files in Basic never wipes Advanced 2FA or custom codes.
    app.clear_completed_inputs_for(true);
    app.clear_completed_inputs_for(false);
    app.clear_all_send_payload();
    assert!(app.croc_verify_sas_send);
    assert!(app.croc_verify_sas_receive);
    assert_eq!(app.croc_custom_code, "my-croc-code");
    assert_eq!(app.eazysendme_custom_code, "my-esm-code");

    // Restoring a random-code EasySendMe draft in Basic does not flip Advanced random-code pref.
    let tmp = std::env::temp_dir().join(format!("databeam-basic-draft-{}.txt", std::process::id()));
    std::fs::write(&tmp, b"hi").unwrap();
    let draft = SendDraft {
        tool: SelectedTool::EazySendme,
        paths: vec![tmp.clone()],
        text: None,
        custom_code: None,
        browser: false,
        broadcast: false,
        sas_resume_token: None,
    };
    let _ = app.restore_send_draft(draft);
    let _ = std::fs::remove_file(&tmp);
    assert!(!app.eazysendme_random_code);
    assert_eq!(app.eazysendme_custom_code, "my-esm-code");

    // Basic backup switch never silently downgrades group-share sends.
    app.basic_broadcast_mode = true;
    app.selected_tool = SelectedTool::Sendme;
    app.switch_basic_send_to_croc_backup("Trying backup route…");
    assert_eq!(app.selected_tool, SelectedTool::Sendme);
    assert!(app.basic_broadcast_mode);
}

#[test]
fn basic_mode_reopened_send_history_and_backup_failover_e2e() {
    use crate::{
        croc_history, theme, CrocRoutePreference, SendDraft, ThemeMode, Tool, ToolStatus, UiMode,
    };
    let _env = TestSettingsEnv::new();
    let ctx = egui::Context::default();
    theme::configure_fonts(&ctx);
    theme::apply_theme_mode(&ctx, ThemeMode::Dark);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 820.0));
    let capture = |f: &mut dyn FnMut(&egui::Context)| -> String {
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts.clear();
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let out = ctx.run(input, |c| f(c));
            for shape in out.shapes {
                if let egui::Shape::Text(t) = shape.shape {
                    texts.push(t.galley.text().to_owned());
                }
            }
        }
        texts.join(" | ")
    };

    let mut app = DataBeamApp::default();
    app.tool_statuses = vec![ToolStatus {
        tool: Tool::Croc,
        available: true,
        path: Some("croc".to_string()),
        version: Some("11.7.5".to_string()),
    }];
    app.croc_route_preference = CrocRoutePreference::AlwaysRelay;
    app.croc_verify_sas_send = true;
    app.croc_verify_sas_receive = true;
    app.eazysendme_custom_code = "adv-code-99".to_string();
    app.reopened_send = Some(SendDraft {
        tool: SelectedTool::EazySendme,
        paths: vec![],
        text: Some("interrupted text".to_string()),
        custom_code: None,
        browser: false,
        broadcast: false,
        sas_resume_token: None,
    });

    // Reopened interrupted send labels match Basic vs Advanced.
    app.apply_ui_mode(UiMode::Basic);
    let basic_send = capture(&mut |c| {
        app.view = AppView::Send;
        egui::CentralPanel::default().show(c, |ui| app.show_send(ui));
    });
    assert!(basic_send.contains("Send again"), "missing Basic 'Send again': {basic_send}");
    assert!(basic_send.contains("Dismiss"), "missing Basic 'Dismiss': {basic_send}");
    assert!(!basic_send.contains("Discard draft") && !basic_send.contains("Resend") && !basic_send.contains("Clear transfer card"));

    app.apply_ui_mode(UiMode::Advanced);
    let adv_send = capture(&mut |c| {
        app.view = AppView::Send;
        egui::CentralPanel::default().show(c, |ui| app.show_send(ui));
    });
    assert!(adv_send.contains("Resend"), "missing Advanced 'Resend': {adv_send}");
    assert!(adv_send.contains("Clear transfer card"), "missing Advanced 'Clear transfer card': {adv_send}");

    // Populated History cards render clean Basic copy and full Advanced details.
    let recv_dir = DataBeamApp::croc_history_path().unwrap();
    let send_dir = DataBeamApp::send_history_path().unwrap();
    let work_dir = recv_dir.join(".databeam-croc-11111111111111111111111111111111");
    std::fs::create_dir_all(&work_dir).unwrap();
    let mut recv_entry: croc_history::ReceiveEntry = serde_json::from_value(serde_json::json!({
        "id": "11111111111111111111111111111111",
        "mode": "Croc",
        "destination": recv_dir.to_string_lossy(),
        "done": 1024,
        "total": 4096,
        "complete": false,
        "ready_to_save": false,
        "updated": 1700000000u64,
        "name": "report.pdf",
        "error": "wrong password"
    }))
    .unwrap();
    recv_entry.save(&recv_dir).unwrap();
    let mut send_entry = croc_history::SendEntry {
        id: "22222222222222222222222222222222".to_string(),
        mode: croc_history::TransferEngine::EasySendMe,
        title: "notes.txt".to_string(),
        paths: vec![],
        text: Some("hello".to_string()),
        code: None,
        ticket: None,
        broadcast: false,
        browser: false,
        total: 5,
        complete: false,
        updated: 1700000000,
        updated_subsec_nanos: 0,
        completed_at: None,
        elapsed_ms: None,
        route: None,
        direct_link_kind: None,
        sas_resume_token: None,
        error: "Custom relay x:9009 requires a relay password".to_string(),
    };
    croc_history::save_send(&send_dir, &mut send_entry).unwrap();
    app.invalidate_history_cache();
    let load_deadline = Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let _ = capture(&mut |c| {
            app.view = AppView::History;
            egui::CentralPanel::default().show(c, |ui| app.show_history_page(ui));
        });
        if (!app.history_cache_dirty && !app.history_load_in_flight)
            || Instant::now() >= load_deadline
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(
        !app.history_cache_dirty && !app.history_load_in_flight,
        "Timed out waiting for async history cache load to finish"
    );

    app.apply_ui_mode(UiMode::Basic);
    app.history_tab = croc_history::HistoryDirection::Receive;
    let basic_recv_hist = capture(&mut |c| {
        app.view = AppView::History;
        egui::CentralPanel::default().show(c, |ui| app.show_history_page(ui));
    });
    assert!(basic_recv_hist.contains("Code not found or expired"), "{basic_recv_hist}");
    assert!(basic_recv_hist.contains("Continue") && basic_recv_hist.contains("Remove"));
    assert!(!basic_recv_hist.to_ascii_lowercase().contains("croc"));
    assert!(!basic_recv_hist.to_ascii_lowercase().contains("wrong password"));

    app.history_tab = croc_history::HistoryDirection::Send;
    let basic_send_hist = capture(&mut |c| {
        app.view = AppView::History;
        egui::CentralPanel::default().show(c, |ui| app.show_history_page(ui));
    });
    assert!(basic_send_hist.contains("This send uses a custom relay. Switch to Advanced in Settings."), "{basic_send_hist}");
    assert!(!basic_send_hist.to_ascii_lowercase().contains("easysendme"));

    app.apply_ui_mode(UiMode::Advanced);
    app.history_tab = croc_history::HistoryDirection::Receive;
    let adv_recv_hist = capture(&mut |c| {
        app.view = AppView::History;
        egui::CentralPanel::default().show(c, |ui| app.show_history_page(ui));
    });
    assert!(adv_recv_hist.contains("Croc") && adv_recv_hist.contains("wrong password"));

    // Non-broadcast Basic backup failover switches to Croc without wiping Advanced settings.
    app.apply_ui_mode(UiMode::Basic);
    app.selected_tool = SelectedTool::EazySendme;
    app.basic_broadcast_mode = false;
    app.send_items = vec![crate::SendItem {
        path: std::env::temp_dir().join("databeam-nonexistent-basic-backup.bin"),
        size: Some(12),
        is_dir: false,
    }];
    app.switch_basic_send_to_croc_backup("Trying backup route…");
    assert_eq!(app.selected_tool, SelectedTool::Croc);
    assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::PreferRelayKeepLan);
    app.apply_ui_mode(UiMode::Advanced);
    assert_eq!(app.croc_route_preference, CrocRoutePreference::AlwaysRelay);
    assert!(app.croc_verify_sas_send && app.croc_verify_sas_receive);
    assert_eq!(app.eazysendme_custom_code, "adv-code-99");
}

#[test]
fn basic_mode_poll_transfer_sendme_relay_down_triggers_croc_backup() {
    use crate::{CrocRoutePreference, SendItem, Tool, ToolStatus, UiMode};
    let _env = TestSettingsEnv::new();
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), b"relay-down-payload").unwrap();

    let make_app = || {
        let mut app = DataBeamApp::default();
        app.tool_statuses = vec![ToolStatus {
            tool: Tool::Croc,
            available: true,
            path: Some("croc".to_string()),
            version: Some("11.7.5".to_string()),
        }];
        app.croc_route_preference = CrocRoutePreference::AlwaysRelay;
        app.croc_verify_sas_send = true;
        app.apply_ui_mode(UiMode::Basic);
        app.view = AppView::Send;
        app.selected_tool = SelectedTool::EazySendme;
        app.send_items = vec![SendItem {
            path: tmp.path().to_path_buf(),
            size: Some(18),
            is_dir: false,
        }];
        app.transfer_state = TransferState::Running;
        app
    };

    // Guardrail 1: once transfer_code is already advertised, never silently swap engines.
    let mut app_adv = make_app();
    app_adv.transfer_code = Some("1234-already-shared-esm".to_string());
    let (tx, rx) = mpsc::channel();
    app_adv.transfer_rx = Some(rx);
    tx.send(TransferMsg::Error("No Sendme public relay connection established within 20 seconds".into())).unwrap();
    drop(tx);
    app_adv.poll_transfer();
    assert_eq!(app_adv.selected_tool, SelectedTool::EazySendme);
    assert!(app_adv.sendme_suggest_croc);

    // Guardrail 2: broadcast/group-share never silently downgrades to Croc.
    let mut app_bcast = make_app();
    app_bcast.basic_broadcast_mode = true;
    app_bcast.selected_tool = SelectedTool::Sendme;
    let (tx, rx) = mpsc::channel();
    app_bcast.transfer_rx = Some(rx);
    tx.send(TransferMsg::Error("No Sendme public relay connection established within 20 seconds".into())).unwrap();
    drop(tx);
    app_bcast.poll_transfer();
    assert_eq!(app_bcast.selected_tool, SelectedTool::Sendme);

    // Positive path: unadvertised Basic EasySendMe send hitting relay outage switches to Croc.
    let mut app = make_app();
    let (tx, rx) = mpsc::channel();
    app.transfer_rx = Some(rx);
    tx.send(TransferMsg::Error("No Sendme public relay connection established within 20 seconds".into())).unwrap();
    drop(tx);
    app.poll_transfer();
    assert_eq!(app.selected_tool, SelectedTool::Croc);
    assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::PreferRelayKeepLan);
    assert!(!app.croc_browser_send && !app.basic_broadcast_mode);
    app.cancel_transfer();
    app.apply_ui_mode(UiMode::Advanced);
    assert_eq!(app.croc_route_preference, CrocRoutePreference::AlwaysRelay);
    assert!(app.croc_verify_sas_send);
}

#[test]
#[ignore = "requires DATABEAM_CROC_TEST_BINARY and spawns a local Croc relay"]
fn basic_mode_live_transfer_e2e() {
    use crate::{
        backend::{croc_send, CrocSendOptions},
        croc_history, CrocRoutePreference, UiMode,
    };
    use sha2::{Digest, Sha256};
    use std::net::TcpListener;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    let _env = TestSettingsEnv::new();
    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
    let listeners: Vec<TcpListener> = (0..3).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = listeners.iter().map(|l| l.local_addr().unwrap().port()).collect();
    drop(listeners);
    let relay_addr = format!("127.0.0.1:{}", ports[0]);
    let ports_arg = ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    let relay = Command::new(&binary)
        .args(["relay", "--host", "127.0.0.1", "--ports", &ports_arg])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    struct KillOnDrop(std::process::Child);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _relay = KillOnDrop(relay);
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if std::net::TcpStream::connect(&relay_addr).is_ok() {
            break;
        }
        assert!(
            Instant::now() < ready_deadline,
            "Local Croc relay on {relay_addr} did not start accepting connections within 5s"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    let mut app = DataBeamApp::default();
    app.croc_route_preference = CrocRoutePreference::AlwaysRelay;
    app.croc_verify_sas_send = true;
    app.croc_verify_sas_receive = true;
    app.apply_ui_mode(UiMode::Basic);
    assert_eq!(app.effective_croc_route_preference(), CrocRoutePreference::PreferRelayKeepLan);
    let send_confirm_sas = !app.is_basic_mode() && app.croc_verify_sas_send;
    let recv_confirm_sas = !app.is_basic_mode() && app.croc_verify_sas_receive;
    assert!(!send_confirm_sas);
    assert!(!recv_confirm_sas);

    let root = tempfile::tempdir().unwrap();
    let src_file = root.path().join("basic-live.bin");
    let data: Vec<u8> = (0..262_144).map(|i| (i % 251) as u8).collect();
    let expected_hash = Sha256::digest(&data);
    std::fs::write(&src_file, &data).unwrap();
    let dest = root.path().join("downloads");
    std::fs::create_dir(&dest).unwrap();
    let history = root.path().join("history");

    let code = format!("basic-live-{:012x}", rand::random::<u64>());
    let (_send_rx, sender) = croc_send(
        CrocSendOptions {
            paths: vec![src_file],
            custom_code: Some(code.clone()),
            relay: Some(relay_addr.clone()),
            route_preference: app.effective_croc_route_preference(),
            confirm_sas: send_confirm_sas,
            ..Default::default()
        },
        &binary,
    );
    let _sender = crate::backend::CancelOnDrop(sender);
    let (recv_rx, receiver) = croc_history::start(
        history.clone(),
        dest.clone(),
        &binary,
        None,
        false,
        crate::backend::CrocReceiveOptions {
            code,
            relay: Some(relay_addr),
            confirm_sas: recv_confirm_sas,
            ..Default::default()
        },
        None,
        None,
    )
    .unwrap();
    let _receiver = crate::backend::CancelOnDrop(receiver);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match recv_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            TransferMsg::Completed => break,
            TransferMsg::Error(e) => panic!("Basic live Croc receive failed: {e}"),
            _ => {}
        }
    }
    let received_path = walk_find(&dest, "basic-live.bin").expect("missing received file");
    assert_eq!(Sha256::digest(&std::fs::read(received_path).unwrap()), expected_hash);

    // Switching back to Advanced preserves all original Advanced preferences.
    app.apply_ui_mode(UiMode::Advanced);
    assert_eq!(app.croc_route_preference, CrocRoutePreference::AlwaysRelay);
    assert!(app.croc_verify_sas_send && app.croc_verify_sas_receive);

    fn walk_find(dir: &std::path::Path, target: &str) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let p = entry.path();
            if p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(target) {
                return Some(p);
            }
            if p.is_dir() {
                if let Some(found) = walk_find(&p, target) {
                    return Some(found);
                }
            }
        }
        None
    }
}

#[test]
fn normalize_croc_command_code_parses_simple_commands_and_preserves_relay_flags() {
    use crate::normalize_croc_command_code;
    assert_eq!(normalize_croc_command_code("croc 1234-river-lamp").as_deref(), Some("1234-river-lamp"));
    assert_eq!(normalize_croc_command_code("croc --yes 1234-river-lamp").as_deref(), Some("1234-river-lamp"));
    assert_eq!(normalize_croc_command_code("croc -y --overwrite 1234-river-lamp").as_deref(), Some("1234-river-lamp"));
    assert_eq!(normalize_croc_command_code("CROC_SECRET=1234-river-lamp croc --yes").as_deref(), Some("1234-river-lamp"));
    assert_eq!(normalize_croc_command_code("croc 'custom123;'").as_deref(), Some("custom123;"));
    assert_eq!(normalize_croc_command_code("croc \"custom123,\"").as_deref(), Some("custom123,"));
    assert_eq!(normalize_croc_command_code("croc 'custom123;';").as_deref(), Some("custom123;"));
    assert_eq!(normalize_croc_command_code("CROC_SECRET='custom123;' croc --yes").as_deref(), Some("custom123;"));
    assert_eq!(normalize_croc_command_code("croc custom123;").as_deref(), Some("custom123"));
    assert_eq!(normalize_croc_command_code("1234-river-lamp"), None);
    assert_eq!(normalize_croc_command_code("croc send file.txt"), None);
    assert_eq!(normalize_croc_command_code("croc --yes --relay 3.getcroc.com:9009 1234-river-lamp"), None);
    assert_eq!(normalize_croc_command_code("croc --pass secret 1234-river-lamp"), None);
    assert_eq!(normalize_croc_command_code("croc short"), None);
    assert_eq!(normalize_croc_command_code("croc https://getcroc.com/?code=1234-river-lamp"), None);
}

#[test]
fn onboarding_esm_hint_and_basic_quick_actions_render() {
    use crate::UiMode;
    let _env = TestSettingsEnv::new();
    let capture = |draw: &mut dyn FnMut(&egui::Context)| -> String {
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        let out = ctx.run(egui::RawInput::default(), |c| draw(c));
        for clipped in out.shapes {
            if let egui::Shape::Text(t) = clipped.shape {
                texts.push(t.galley.job.text.clone());
            }
        }
        texts.join(" | ")
    };

    let mut app = DataBeamApp::default();
    let onboarding = capture(&mut |c| app.show_onboarding_chooser(c));
    assert!(onboarding.contains("Recommended default"), "{onboarding}");
    assert!(onboarding.contains("smart defaults"), "{onboarding}");
    assert!(onboarding.contains("Uses simple codes for sending files and text."), "{onboarding}");
    assert!(onboarding.contains("Croc") && onboarding.contains("Sendme"), "{onboarding}");
    assert!(onboarding.contains("Exposes all engines (Croc, Sendme, EasySendMe)"), "{onboarding}");

    app.apply_ui_mode(UiMode::Basic);
    app.view = AppView::Send;
    app.selected_tool = SelectedTool::EazySendme;
    app.transfer_state = TransferState::Running;
    app.transfer_code = Some("amber-river-cloud-esm".to_string());
    let top_bar = capture(&mut |c| app.show_top_bar(c));
    assert!(!top_bar.contains("Home"), "{top_bar}");
    let mut ctx_info = String::new();
    let ctx = egui::Context::default();
    let out = ctx.run(egui::RawInput::default(), |c| {
        app.show_top_bar(c);
        egui::CentralPanel::default().show(c, |ui| app.show_transfer_status(ui));
    });
    for clipped in out.shapes {
        if let egui::Shape::Text(t) = clipped.shape {
            ctx_info.push_str(&t.galley.job.text);
            ctx_info.push(' ');
        }
    }
    assert!(ctx_info.contains("Only works with DataBeam apps."), "{ctx_info}");

    // Verify the top-bar Basic Quick actions button (bolt icon) exposes its AccessKit label
    // and opens the popup with Send to web browser and device actions.
    let a11y_ctx = egui::Context::default();
    a11y_ctx.enable_accesskit();
    let _ = a11y_ctx.run(egui::RawInput::default(), |c| app.show_top_bar(c));
    let out = a11y_ctx.run(egui::RawInput::default(), |c| app.show_top_bar(c));
    let mut qa_node_pos: Option<egui::Pos2> = None;
    if let Some(update) = out.platform_output.accesskit_update {
        for (_, node) in update.nodes {
            if node.label() == Some("Quick actions") {
                if let Some(bounds) = node.bounds() {
                    qa_node_pos = Some(egui::pos2(
                        ((bounds.x0 + bounds.x1) * 0.5) as f32,
                        ((bounds.y0 + bounds.y1) * 0.5) as f32,
                    ));
                }
            }
        }
    }
    let pos = qa_node_pos.expect("Desktop Basic top bar should expose Quick actions");
    let mut click_input = egui::RawInput::default();
    click_input.events.push(egui::Event::PointerMoved(pos));
    click_input.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = a11y_ctx.run(click_input, |c| app.show_top_bar(c));
    let mut release_input = egui::RawInput::default();
    release_input.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = a11y_ctx.run(release_input, |c| app.show_top_bar(c));
    let popup_out = a11y_ctx.run(egui::RawInput::default(), |c| app.show_top_bar(c));
    let mut popup_text = String::new();
    for clipped in popup_out.shapes {
        if let egui::Shape::Text(t) = clipped.shape {
            popup_text.push_str(&t.galley.job.text);
            popup_text.push(' ');
        }
    }
    for expected in ["Send to web browser", "Show pairing QR", "Enter pairing code", "Visible to nearby"] {
        assert!(popup_text.contains(expected), "missing {expected:?} in Basic Quick actions popup: {popup_text}");
    }

    // Basic mode pins engine_color() to EAZYSENDME_COLOR regardless of underlying tool.
    use crate::{CROC_COLOR, EAZYSENDME_COLOR, SENDME_COLOR};
    for tool in [SelectedTool::Croc, SelectedTool::Sendme, SelectedTool::EazySendme] {
        app.selected_tool = tool;
        assert_eq!(app.engine_color(), EAZYSENDME_COLOR, "Basic leaked color for {tool:?}");
    }
    app.apply_ui_mode(UiMode::Advanced);
    app.selected_tool = SelectedTool::Croc;
    assert_eq!(app.engine_color(), CROC_COLOR);
    app.selected_tool = SelectedTool::Sendme;
    assert_eq!(app.engine_color(), SENDME_COLOR);
    app.selected_tool = SelectedTool::EazySendme;
    assert_eq!(app.engine_color(), EAZYSENDME_COLOR);
}

#[test]
fn first_frame_keeps_basic_mode_on_send_view() {
    use crate::UiMode;
    let _env = TestSettingsEnv::new();
    for (mode, expected_view) in [
        (UiMode::Basic, AppView::Send),
        (UiMode::Advanced, AppView::Home),
    ] {
        let mut app = DataBeamApp::default();
        app.ui_mode = mode;
        app.onboarding_done = true;
        app.reopened_send = None;
        app.initialized_once = false;
        app.launch_size_fixed = true;
        app.croc_update_startup_check_done = true;
        app.troubleshoot_monitor.defer_check_for_test();
        app.app_updater.defer_check_for_test();
        app.croc_relay_monitor.defer_check_for_test();
        app.theme_watcher.defer_for_test();
        app.tray_startup_pending = false;
        app.vpn_check = || false;
        app.vpn_monitor.record_status(false);
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
        let _ = ctx.run(input, |ui_ctx| {
            app.run_frame(ui_ctx);
        });
        assert!(app.initialized_once);
        assert_eq!(app.view, expected_view, "unexpected initial view for {mode:?}");
    }
}

#[test]
fn auto_retry_preserves_retry_budget_and_sas_requirement() {
    let mut app = DataBeamApp::default();
    app.selected_tool = SelectedTool::EazySendme;
    let (_, initial_sas, _) = app.init_transfer_session(true, false, true, false);
    assert!(initial_sas);
    assert!(app.eazysendme_retry_confirm_sas);

    app.eazy_retry_count = 2;
    app.eazy_next_retry_time = Some(10.0);
    let (_, auto_sas, _) = app.init_transfer_session(true, true, false, false);
    assert!(auto_sas, "auto-retry must preserve SAS verification requirement");
    assert!(app.eazysendme_retry_confirm_sas);
    assert_eq!(app.eazy_retry_count, 2, "auto-retry must preserve retry count");
    assert!(app.eazy_next_retry_time.is_none());

    app.reset_transfer();
    assert_eq!(app.eazy_retry_count, 0);
    assert!(!app.eazysendme_retry_confirm_sas);
}

#[test]
fn basic_pairing_error_and_narrow_relays_render_within_bounds() {
    use crate::UiMode;
    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    app.ui_mode = UiMode::Basic;
    app.onboarding_done = true;
    app.view = AppView::Settings;
    app.pairing.status_note = Some("Pairing socket failed to bind".to_string());
    app.pairing.status_note_is_error = true;

    let ctx = egui::Context::default();
    let narrow_size = egui::vec2(460.0, 900.0);
    let narrow_screen = egui::Rect::from_min_size(egui::Pos2::ZERO, narrow_size);
    let render_settings = |a: &mut DataBeamApp, ui_ctx: &egui::Context| {
        egui::CentralPanel::default().show(ui_ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| a.show_settings_page(ui, ui_ctx));
        });
    };
    let _ = ctx.run(egui::RawInput { screen_rect: Some(narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c));
    click_label_in_ui(&ctx, narrow_size, "My devices", |c| render_settings(&mut app, c));
    let err_labels = extract_test_labels(&ctx.run(egui::RawInput { screen_rect: Some(narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c)));
    assert!(err_labels.iter().any(|l| l.0.contains("Pairing socket failed to bind")), "Basic must show error note: {err_labels:?}");

    app.pairing.status_note_is_error = false;
    let info_labels = extract_test_labels(&ctx.run(egui::RawInput { screen_rect: Some(narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c)));
    assert!(!info_labels.iter().any(|l| l.0.contains("Pairing socket failed to bind")), "Basic must hide non-error note: {info_labels:?}");

    // Advanced 460 px narrow window: long saved custom relay row actions must stay within 460 px.
    let tall_narrow = egui::vec2(460.0, 1800.0);
    let tall_narrow_screen = egui::Rect::from_min_size(egui::Pos2::ZERO, tall_narrow);
    app.apply_ui_mode(UiMode::Advanced);
    app.view = AppView::Settings;
    app.croc_saved_relays.push(SavedCustomCrocRelay {
        id: "long-relay".to_string(),
        endpoint: "my-very-long-custom-relay.example.com:9009".to_string(),
        password: String::new(),
    });
    let _ = ctx.run(egui::RawInput { screen_rect: Some(tall_narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c));
    let out = ctx.run(egui::RawInput { screen_rect: Some(tall_narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c));
    let labels_now = extract_test_labels(&out);
    let out = if !labels_now.iter().any(|l| l.0.contains("my-very-long-custom-relay")) {
        click_label_in_ui(&ctx, tall_narrow, "Relays", |c| render_settings(&mut app, c));
        ctx.run(egui::RawInput { screen_rect: Some(tall_narrow_screen), ..Default::default() }, |c| render_settings(&mut app, c))
    } else {
        out
    };
    let mut found = std::collections::HashSet::new();
    for clipped in &out.shapes {
        if let egui::Shape::Text(t) = &clipped.shape {
            let txt = t.galley.job.text.as_str();
            if matches!(txt, "Check" | "Edit" | "Delete") {
                found.insert(txt);
                let bounds = clipped.clip_rect.intersect(tall_narrow_screen);
                let left = t.pos.x;
                let right = t.pos.x + t.galley.size().x;
                assert!(
                    left >= bounds.left() - 0.5 && right <= bounds.right() + 0.5,
                    "{txt:?} clipped in 460 px narrow window: [{left}, {right}] vs clip [{}, {}]",
                    bounds.left(),
                    bounds.right()
                );
            }
        }
    }
    for required in ["Check", "Edit", "Delete"] {
        assert!(found.contains(required), "missing {required:?} button in narrow Relays view");
    }
}

#[test]
fn common_path_hardening_checks() {
    use crate::{EasyReceiveAttempt, PendingAfterAgedCleanup, UiMode};

    // Percent-encoded pake query parameters must still be rejected.
    assert!(super::unsupported_croc_link_feature("https://getcroc.com/?code=1234-a-b&%70ake=spake2plus").is_some());
    assert!(super::unsupported_croc_link_feature("https://getcroc.com/?code=1234-a-b&pake=%70%71").is_none());

    let _env = TestSettingsEnv::new();
    let mut app = DataBeamApp::default();
    app.apply_ui_mode(UiMode::Advanced);
    app.croc_saved_relays.push(SavedCustomCrocRelay {
        id: "r1".to_string(),
        endpoint: "relay.example.com:9009".to_string(),
        password: "secret".to_string(),
    });
    app.croc_active_relay_id = Some("r1".to_string());
    app.pairing.active_local_wifi = Some(crate::local_wifi::LocalWifiSession {
        hotspot_ssid: "DIRECT-Test".to_string(),
        profile_name: "DIRECT-Test".to_string(),
        previous_ssid: None,
        previous_connection_id: None,
        added_preferred_network: false,
        host_ip: "192.168.49.1".to_string(),
    });
    // Direct Wi-Fi bypasses relay servers even when a custom Croc relay is configured.
    assert!(app.allows_offline_hotspot_croc(SelectedTool::Croc, false));

    // Basic switch closes the custom relay editor.
    app.croc_relay_editor_open = true;
    app.croc_relay_draft_endpoint = "relay.example.com:9009".to_string();
    app.apply_ui_mode(UiMode::Basic);
    assert!(!app.croc_relay_editor_open);
    assert!(app.croc_relay_draft_endpoint.is_empty());

    // Cancelling clears queued post-cleanup actions.
    app.pending_after_aged_cleanup = Some(PendingAfterAgedCleanup::StartEasySendMe {
        ticket: "blob123".to_string(),
        attempt: EasyReceiveAttempt::New,
    });
    app.cancel_transfer();
    assert!(app.pending_after_aged_cleanup.is_none());
}

#[test]
fn offline_lan_classification_matches_supported_modes() {
    let _env = TestSettingsEnv::new();
    let app = DataBeamApp::default();

    assert!(DataBeamApp::can_offer_offline_lan_send(SelectedTool::Croc, false));
    assert!(DataBeamApp::can_offer_offline_lan_send(SelectedTool::Sendme, false));
    assert!(DataBeamApp::can_offer_offline_lan_send(SelectedTool::EazySendme, false));
    assert!(!DataBeamApp::can_offer_offline_lan_send(SelectedTool::Croc, true));

    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::Croc, "alpha-beta-gamma", false),
        Some(SelectedTool::Croc)
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::Croc, "abc", false),
        None
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::Croc, "alpha-beta-gamma-esm", false),
        None
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::Croc, "alpha-beta-gamma", true),
        None
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::EazySendme, "alpha-beta-gamma", false),
        Some(SelectedTool::Croc)
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::EazySendme, "alpha-beta-gamma-esm", false),
        None
    );
    assert_eq!(
        app.offline_lan_receive_kind(SelectedTool::Sendme, "not-a-ticket", false),
        None
    );
}

#[test]
fn pending_pairing_offer_target_survives_offline_lan_modal() {
    let mut app = DataBeamApp::default();
    app.transfer_state = TransferState::Idle;
    app.pairing.pending_offer_target = Some(crate::pairing_ui::PendingOfferTarget::PairedPeer {
        peer_id: "peer-1".to_string(),
        name: "Phone".to_string(),
    });
    app.pending_offline_lan = Some(super::PendingOfflineLanAction::StartSend);
    app.maybe_dispatch_pending_pairing_offer();
    assert!(app.pairing.pending_offer_target.is_some());

    app.pending_offline_lan = None;
    app.maybe_dispatch_pending_pairing_offer();
    assert!(app.pairing.pending_offer_target.is_none());
}

#[test]
fn basic_cleanup_uses_total_one_gib_threshold_and_protects_history_entries() {
    let mut app = DataBeamApp::default();
    app.ui_mode = super::UiMode::Basic;
    let protected_path = std::path::PathBuf::from("H:/protected/.sendme-recv-aaa");
    let orphan_a = std::path::PathBuf::from("H:/orphan/.sendme-recv-bbb");
    let orphan_b = std::path::PathBuf::from("H:/orphan/.sendme-recv-ccc");
    let mut protected = std::collections::HashSet::new();
    protected.insert(protected_path.clone());

    // Two 600 MiB orphans total 1.2 GiB -> should open Basic launch prompt.
    app.apply_blob_cleanup_scan(crate::blob_cleanup::Scan {
        targets: vec![(orphan_a.clone(), 600 * 1024 * 1024), (orphan_b.clone(), 600 * 1024 * 1024)],
        protected_paths: protected.clone(),
        protected_bytes: 2 * 1024 * 1024 * 1024,
        show_prompt: true,
        ..Default::default()
    });
    assert!(app.cleanup_prompt_open);
    assert_eq!(app.cleanup_bytes, 1200 * 1024 * 1024);
    assert_eq!(app.cleanup_protected_bytes, 2 * 1024 * 1024 * 1024);
    assert!(!app.cleanup_targets.contains(&protected_path));

    // Under 1 GiB total -> stays closed on Basic launch.
    app.cleanup_prompt_open = false;
    app.apply_blob_cleanup_scan(crate::blob_cleanup::Scan {
        targets: vec![(orphan_a.clone(), 400 * 1024 * 1024), (orphan_b.clone(), 400 * 1024 * 1024)],
        protected_paths: protected.clone(),
        show_prompt: true,
        ..Default::default()
    });
    assert!(!app.cleanup_prompt_open);

    // Manual Settings trigger opens even when 0 bytes are cleanable.
    app.cleanup_manual_pending = true;
    app.apply_blob_cleanup_scan(crate::blob_cleanup::Scan {
        targets: vec![],
        protected_paths: protected,
        protected_bytes: 200 * 1024 * 1024,
        show_prompt: true,
        ..Default::default()
    });
    assert!(app.cleanup_prompt_open);
    assert!(app.cleanup_prompt_is_manual);
    assert!(app.cleanup_targets.is_empty());

    assert!(DataBeamApp::is_low_storage_error("Not enough free space to receive (needs 2 GB; 1 GB available)."));
    assert!(DataBeamApp::is_low_storage_error("Not enough storage space on this device."));
    assert!(!DataBeamApp::is_low_storage_error("Connection timed out."));
}

#[test]
fn sendme_review_storage_check_detects_delete_old_to_fit() {
    let gib = 1024u64 * 1024 * 1024;
    let base_diff = crate::backend::NativeCollectionDiff {
        old_hash: "a".repeat(64),
        new_hash: "b".repeat(64),
        unchanged_count: 1,
        unchanged_bytes: gib / 2,
        reusable_bytes: gib / 2,
        replaced: vec!["movie.mkv".into()],
        added: vec![],
        removed: vec![],
        new_payload_bytes: Some(12 * gib + gib / 2),
        old_store_bytes: 12 * gib,
    };

    // Same volume (1x zero-copy): 14 GiB free fits 12 GiB remaining -> no warning.
    assert_eq!(
        DataBeamApp::evaluate_sendme_review_storage_with_free(true, 14 * gib, 14 * gib, &base_diff),
        (None, false)
    );

    // Same volume (1x zero-copy): 8 GiB free fails (needs 12 GiB), deleting 12 GiB old frees 20 GiB -> fits.
    let (warn, can_delete) =
        DataBeamApp::evaluate_sendme_review_storage_with_free(true, 8 * gib, 8 * gib, &base_diff);
    assert!(warn.is_some());
    assert!(can_delete);

    // Same volume with no old store bytes -> cannot delete old to fit.
    let no_old = crate::backend::NativeCollectionDiff {
        old_store_bytes: 0,
        ..base_diff.clone()
    };
    let (warn, can_delete) =
        DataBeamApp::evaluate_sendme_review_storage_with_free(true, 8 * gib, 8 * gib, &no_old);
    assert!(warn.is_some());
    assert!(!can_delete);

    // Cross-volume where output volume is too small -> deleting blob store does not free output volume.
    let (warn, can_delete) =
        DataBeamApp::evaluate_sendme_review_storage_with_free(false, 20 * gib, 8 * gib, &base_diff);
    assert!(warn.is_some());
    assert!(!can_delete);

    // Missing size probe falls back cleanly without blocking.
    let unknown_size = crate::backend::NativeCollectionDiff {
        new_payload_bytes: None,
        ..base_diff.clone()
    };
    assert_eq!(
        DataBeamApp::evaluate_sendme_review_storage_with_free(true, 1024, 1024, &unknown_size),
        (None, false)
    );

    // Renamed 11 GiB file with 10 GiB cached + 1 GiB unchanged fits in 2 GiB free via reusable_bytes
    // (would fail with unchanged_bytes alone since 12 GiB - 1 GiB = 11 GiB > 2 GiB).
    let renamed_diff = crate::backend::NativeCollectionDiff {
        unchanged_bytes: gib,
        reusable_bytes: 11 * gib,
        new_payload_bytes: Some(12 * gib),
        ..base_diff
    };
    assert_eq!(
        DataBeamApp::evaluate_sendme_review_storage_with_free(true, 2 * gib, 2 * gib, &renamed_diff),
        (None, false)
    );
}

#[test]
fn sendme_replace_delete_job_respects_cancel_and_preserves_error_toast() {
    use crate::{PendingSendmeReview, SendmeReplaceDeleteJob, TransferState};
    let _env = TestSettingsEnv::new();
    let review = PendingSendmeReview {
        tool: SelectedTool::Sendme,
        old_ticket: "blob-old".into(),
        new_ticket: "blob-new".into(),
        code: None,
        blob_dir: std::env::temp_dir(),
        local_only: false,
        diff: crate::backend::NativeCollectionDiff {
            old_hash: "a".repeat(64),
            new_hash: "b".repeat(64),
            unchanged_count: 1,
            unchanged_bytes: 1024,
            reusable_bytes: 1024,
            replaced: vec!["movie.mkv".into()],
            added: vec![],
            removed: vec![],
            new_payload_bytes: Some(2048),
            old_store_bytes: 2048,
        },
        attempt: crate::EasyReceiveAttempt::New,
        storage_warning: Some("Not enough free space to receive.".into()),
        can_delete_old_to_fit: true,
    };

    // 1. Cancel marks replace-delete job cancelled while retaining the barrier until the worker finishes.
    let mut app = DataBeamApp::default();
    let (tx, rx) = std::sync::mpsc::channel();
    app.sendme_replace_delete_job = Some(SendmeReplaceDeleteJob {
        review: review.clone(),
        history_dir: std::env::temp_dir(),
        stale_entries: Vec::new(),
        cancelled: false,
        rx,
    });
    app.cancel_transfer();
    assert!(
        app.sendme_replace_delete_job.as_ref().is_some_and(|job| job.cancelled),
        "cancel must retain replace-delete barrier until worker finishes"
    );
    app.toast_msg = None;
    app.start_easy_sendme_download(review.old_ticket.clone(), crate::EasyReceiveAttempt::SavedTicket);
    assert!(
        app.transfer_rx.is_none()
            && app.toast_msg.as_ref().is_some_and(|(m, _, _)| m.contains("Finishing cleanup")),
        "new receive must wait while replace-delete worker is still running"
    );
    let _ = tx.send(Ok(()));
    app.poll_relay_checks();
    assert!(app.sendme_replace_delete_job.is_none());
    assert!(app.transfer_rx.is_none());
    assert!(matches!(app.transfer_state, TransferState::Failed(ref m) if m == "Transfer cancelled"));

    // 2. Delete failure on Sendme preserves the exact honest partial-deletion warning toast.
    let (err_tx, err_rx) = std::sync::mpsc::channel();
    app.sendme_replace_delete_job = Some(SendmeReplaceDeleteJob {
        review: review.clone(),
        history_dir: std::env::temp_dir(),
        stale_entries: Vec::new(),
        cancelled: false,
        rx: err_rx,
    });
    err_tx
        .send(Err("Could not delete old partial files completely; some partial files may have been removed.".into()))
        .unwrap();
    app.poll_relay_checks();
    assert!(
        matches!(app.transfer_state, TransferState::Idle),
        "state={:?} toast={:?} review_open={}",
        app.transfer_state,
        app.toast_msg,
        app.pending_sendme_review.is_some()
    );
    assert_eq!(
        app.toast_msg.as_ref().map(|(msg, _, color)| (msg.as_str(), *color)),
        Some((
            "Could not delete old partial files completely; some partial files may have been removed.",
            crate::WARNING,
        ))
    );

    // 3. Review modal renders the expected buttons across normal, delete-to-fit, and free-up-space states.
    let ctx = egui::Context::default();
    crate::theme::configure_fonts(&ctx);
    crate::theme::apply_theme_mode(&ctx, crate::ThemeMode::Dark);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024.0, 768.0));
    let render = |state: &mut DataBeamApp| -> Vec<String> {
        let mut labels = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui_ctx| state.show_croc_history(ui_ctx),
            );
            labels = extract_test_labels(&out).into_iter().map(|(t, _)| t).collect();
        }
        labels
    };

    app.pending_sendme_review = Some(PendingSendmeReview {
        storage_warning: None,
        can_delete_old_to_fit: false,
        ..review.clone()
    });
    let normal_labels = render(&mut app);
    assert!(normal_labels.iter().any(|s| s.contains("Apply changes and resume")));
    assert!(!normal_labels.iter().any(|s| s.contains("Delete old & start fresh")));
    assert!(!normal_labels.iter().any(|s| s.contains("Recheck space")));

    app.pending_sendme_review = Some(review.clone());
    let delete_labels = render(&mut app);
    assert!(delete_labels.iter().any(|s| s.contains("Delete old & start fresh")));
    assert!(delete_labels.iter().any(|s| s.contains("Recheck space")));
    assert!(!delete_labels.iter().any(|s| s.contains("Apply changes and resume")));

    app.pending_sendme_review = Some(PendingSendmeReview {
        can_delete_old_to_fit: false,
        ..review
    });
    let free_labels = render(&mut app);
    assert!(free_labels.iter().any(|s| s.contains("Free up space")));
    assert!(free_labels.iter().any(|s| s.contains("Recheck space")));
    assert!(!free_labels.iter().any(|s| s.contains("Delete old & start fresh")));
}

#[test]
fn sendme_review_live_disk_guards_recheck_and_free_up_space() {
    use crate::{PendingSendmeReview, TransferState};
    let env = TestSettingsEnv::new();
    let saved_ticket = "blobacxfr74igmsbvsbnn73wcecg5vt3kbzncqwfrdiampuufwnhkublmaaaaafyju2y4tel43bymjvsdax7k5mbrotl2p2lsbdetff6ctftksqhe";
    let old_hash = crate::backend::native_ticket_to_hex_hash(saved_ticket).unwrap();
    let blob_dir = env.path().join("blobs");
    let dest_dir = env.path().join("dest");
    std::fs::create_dir_all(&blob_dir).unwrap();
    std::fs::create_dir_all(&dest_dir).unwrap();
    let old_dir = blob_dir.join(format!(".sendme-recv-{old_hash}"));
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("partial.bin"), vec![0x42u8; 4096]).unwrap();

    // Real decoy in std::env::temp_dir() with EXPORT_MOVED_MARKER to prove ReplaceFresh never touches it.
    let decoy_dir = std::env::temp_dir().join(format!(".sendme-recv-{old_hash}"));
    struct RemoveDirGuard(std::path::PathBuf, bool);
    impl Drop for RemoveDirGuard {
        fn drop(&mut self) {
            if self.1 {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
    let decoy_owned = !decoy_dir.exists();
    if decoy_owned {
        std::fs::create_dir_all(&decoy_dir).unwrap();
        std::fs::write(
            decoy_dir.join(sendme_native::core::storage::EXPORT_MOVED_MARKER),
            b"moving",
        )
        .unwrap();
        std::fs::write(decoy_dir.join("keep.txt"), b"must-survive").unwrap();
    }
    let _decoy_guard = RemoveDirGuard(decoy_dir.clone(), decoy_owned);

    let history_dir = DataBeamApp::croc_history_path().expect("isolated history dir");
    let stale_entry = crate::croc_history::remember_native(
        &history_dir,
        crate::croc_history::ReceiveMode::Sendme,
        saved_ticket.to_string(),
        None,
        dest_dir.clone(),
        blob_dir.clone(),
    )
    .unwrap();
    let stale_receipt = history_dir.join(format!("{}.json", stale_entry.id));
    assert!(stale_receipt.is_file());

    let out_free = crate::backend::available_disk_space(&dest_dir).expect("available_disk_space");
    let mut app = DataBeamApp::default();
    app.selected_tool = SelectedTool::Sendme;
    app.receive_output_dir = Some(dest_dir.clone());

    let make_diff = |new_payload_bytes: u64, old_store_bytes: u64| crate::backend::NativeCollectionDiff {
        old_hash: old_hash.clone(),
        new_hash: "b".repeat(64),
        unchanged_count: 1,
        unchanged_bytes: 0,
        reusable_bytes: 0,
        replaced: vec!["movie.mkv".into()],
        added: vec![],
        removed: vec![],
        new_payload_bytes: Some(new_payload_bytes),
        old_store_bytes,
    };

    // Use a large margin over live OS free space so parallel tests cannot flip Check 1.
    let gib = 1024u64 * 1024 * 1024;
    let diff_fit_on_delete = make_diff(out_free.saturating_add(10 * gib), 20 * gib);
    let (warn, can_delete) =
        app.evaluate_sendme_review_storage(&blob_dir, &diff_fit_on_delete, SelectedTool::Sendme, saved_ticket);
    assert!(warn.is_some(), "expected shortage warning against real free space {out_free}");
    assert!(can_delete, "deleting 20 GiB old store should make out_free+10 GiB fit");

    let new_ticket = "blobaatsilcmt5tqs2unein5va24gxavkmlzuwwrbdn53yjt344u55v26ajjnb2hi4dthixs6zdpm5txszdpm4xdcmrzfuzdenjnha2c2mrthaxhg43mnfyc42lpf4babqfiafajdoidadakqoabsg4qganm7afueb7cj2qe7lxv7mkixumelzjdhxt66s575txwahge63x7fa";
    let new_hash = crate::backend::native_ticket_to_hex_hash(new_ticket).unwrap();
    let new_dir = blob_dir.join(format!(".sendme-recv-{new_hash}"));
    let base_review = PendingSendmeReview {
        tool: SelectedTool::Sendme,
        old_ticket: saved_ticket.to_string(),
        new_ticket: new_ticket.to_string(),
        code: None,
        blob_dir: blob_dir.clone(),
        local_only: true,
        diff: diff_fit_on_delete,
        attempt: crate::EasyReceiveAttempt::New,
        storage_warning: warn,
        can_delete_old_to_fit: can_delete,
    };

    let ctx = egui::Context::default();
    crate::theme::configure_fonts(&ctx);
    crate::theme::apply_theme_mode(&ctx, crate::ThemeMode::Dark);
    let size = egui::vec2(1024.0, 768.0);

    // 1. Delete old & start fresh removes ONLY blob_dir store + pre-captured History receipt, leaving temp_dir decoy intact.
    app.pending_sendme_review = Some(base_review.clone());
    let _ = click_label_in_ui(&ctx, size, "Delete old & start fresh", |ui_ctx| {
        app.show_croc_history(ui_ctx);
    });
    assert!(app.sendme_replace_delete_job.is_some(), "expected async delete worker to start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.sendme_replace_delete_job.is_some() && std::time::Instant::now() < deadline {
        app.poll_relay_checks();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(app.sendme_replace_delete_job.is_none(), "delete worker timed out");
    if let Some(handle) = app.transfer_handle.take() {
        handle.request_cancel();
    }
    app.transfer_rx = None;
    assert!(!old_dir.exists(), "expected verified old_dir to be deleted");
    assert!(!stale_receipt.exists(), "expected pre-captured stale history receipt to be discarded");
    if decoy_owned {
        assert_eq!(std::fs::read(decoy_dir.join("keep.txt")).unwrap(), b"must-survive");
    }

    // 2. Recheck space clears warning and switches button back to Apply when disk space frees up.
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("partial.bin"), vec![0x42u8; 4096]).unwrap();
    app.pending_sendme_review = Some(PendingSendmeReview {
        diff: make_diff(1024, 4096),
        ..base_review.clone()
    });
    let _ = click_label_in_ui(&ctx, size, "Recheck space", |ui_ctx| {
        app.show_croc_history(ui_ctx);
    });
    let after_recheck = app.pending_sendme_review.as_ref().expect("review should stay open");
    assert!(after_recheck.storage_warning.is_none());
    assert!(!after_recheck.can_delete_old_to_fit);

    // 3. Clicking Delete old & start fresh after space frees up preserves partial data via re-key (auto-switches to Apply).
    app.toast_msg = None;
    app.pending_sendme_review = Some(PendingSendmeReview {
        diff: make_diff(1024, 4096),
        ..base_review.clone()
    });
    let _ = click_label_in_ui(&ctx, size, "Delete old & start fresh", |ui_ctx| {
        app.show_croc_history(ui_ctx);
    });
    if let Some(handle) = app.transfer_handle.take() {
        handle.request_cancel();
    }
    app.transfer_rx = None;
    assert!(
        new_dir.is_dir() && new_dir.join("partial.bin").is_file(),
        "old partial must be preserved & re-keyed when space is now available"
    );
    assert!(
        app.toast_msg
            .as_ref()
            .is_some_and(|(m, _, _)| m.contains("Enough space is now available")),
        "unexpected toast: {:?}",
        app.toast_msg
    );
    std::fs::remove_dir_all(&new_dir).unwrap();
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("partial.bin"), vec![0x42u8; 4096]).unwrap();

    // 4. EXPORT_MOVED_MARKER blocks deletion and keeps old_dir + Idle state + warning toast.
    let marker = old_dir.join(sendme_native::core::storage::EXPORT_MOVED_MARKER);
    std::fs::write(&marker, b"moving").unwrap();
    app.toast_msg = None;
    app.pending_sendme_review = Some(base_review.clone());
    let _ = click_label_in_ui(&ctx, size, "Delete old & start fresh", |ui_ctx| {
        app.show_croc_history(ui_ctx);
    });
    assert!(old_dir.is_dir() && marker.is_file());
    assert!(
        matches!(app.transfer_state, TransferState::Idle),
        "state={:?} toast={:?} review_open={}",
        app.transfer_state,
        app.toast_msg,
        app.pending_sendme_review.is_some()
    );
    assert!(
        app.toast_msg
            .as_ref()
            .is_some_and(|(m, _, c)| m.contains("being saved") && *c == crate::WARNING),
        "unexpected toast: {:?}",
        app.toast_msg
    );
    std::fs::remove_file(&marker).unwrap();

    // 5. NTFS junction guard refuses deletion and preserves victim target.
    #[cfg(windows)]
    {
        std::fs::remove_dir_all(&old_dir).unwrap();
        let victim = env.path().join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("secret.txt"), b"do-not-delete").unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&old_dir)
            .arg(&victim)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed");
        app.toast_msg = None;
        app.pending_sendme_review = Some(base_review.clone());
        let _ = click_label_in_ui(&ctx, size, "Delete old & start fresh", |ui_ctx| {
            app.show_croc_history(ui_ctx);
        });
        assert_eq!(std::fs::read(victim.join("secret.txt")).unwrap(), b"do-not-delete");
        assert!(
            app.toast_msg
                .as_ref()
                .is_some_and(|(m, _, c)| m.contains("Could not verify saved partial folder") && *c == crate::WARNING),
            "unexpected junction toast: {:?}",
            app.toast_msg
        );
        let _ = std::fs::remove_dir(&old_dir);
        // Also reject an ordinary direct child and a junction targeting a sibling inside blob_dir.
        let photos = blob_dir.join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(photos.join("pic.jpg"), b"keep-photo").unwrap();
        assert!(crate::backend::delete_verified_sendme_store(&blob_dir, &photos).is_err());
        assert_eq!(std::fs::read(photos.join("pic.jpg")).unwrap(), b"keep-photo");

        let sibling_store = blob_dir.join(format!(".sendme-recv-{}", "f".repeat(64)));
        std::fs::create_dir_all(&sibling_store).unwrap();
        std::fs::write(sibling_store.join("keep.bin"), b"sibling-safe").unwrap();
        let sib_status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&old_dir)
            .arg(&sibling_store)
            .status()
            .expect("mklink /J sibling");
        assert!(sib_status.success(), "mklink /J sibling failed");
        assert!(crate::backend::delete_verified_sendme_store(&blob_dir, &old_dir).is_err());
        assert_eq!(std::fs::read(sibling_store.join("keep.bin")).unwrap(), b"sibling-safe");
        let _ = std::fs::remove_dir(&old_dir);
        std::fs::create_dir_all(&old_dir).unwrap();
    }

    // 6. Free up space preserves old_dir and launches manual storage cleanup scan.
    app.transfer_state = TransferState::Idle;
    app.cleanup_manual_pending = false;
    app.pending_sendme_review = Some(PendingSendmeReview {
        diff: make_diff(u64::MAX / 2, 1024),
        can_delete_old_to_fit: false,
        ..base_review
    });
    let _ = click_label_in_ui(&ctx, size, "Free up space", |ui_ctx| {
        app.show_croc_history(ui_ctx);
    });
    assert!(old_dir.is_dir(), "Free up space must keep old partial files");
    assert!(app.cleanup_manual_pending, "Free up space should start manual storage cleanup");

    // 7. Conditional receipt removal preserves records updated in the same second or completed after capture.
    let mut updated_entry = crate::croc_history::remember_native(
        &history_dir,
        crate::croc_history::ReceiveMode::Sendme,
        saved_ticket.to_string(),
        None,
        dest_dir.clone(),
        blob_dir.clone(),
    )
    .unwrap();
    let captured_snapshot = updated_entry.clone();
    updated_entry.done = updated_entry.done.saturating_add(4096);
    updated_entry.save(&history_dir).unwrap();
    assert!(
        !crate::croc_history::remove_unchanged_incomplete_receipt(&history_dir, &captured_snapshot)
            .unwrap(),
        "same-second updated incomplete receipt must never be removed by stale snapshot"
    );
    let updated_incomplete_snapshot = updated_entry.clone();
    updated_entry.complete = true;
    updated_entry.save(&history_dir).unwrap();
    assert!(
        !crate::croc_history::remove_unchanged_incomplete_receipt(
            &history_dir,
            &updated_incomplete_snapshot
        )
        .unwrap(),
        "completed receipt must never be removed by stale snapshot"
    );
    assert!(history_dir.join(format!("{}.json", updated_entry.id)).is_file());

    // 8. EasySendMe failure keeps warning toast visible even in Basic mode.
    app.ui_mode = crate::UiMode::Basic;
    app.toast_msg = None;
    let esm_review = PendingSendmeReview {
        tool: SelectedTool::EazySendme,
        old_ticket: saved_ticket.to_string(),
        new_ticket: new_ticket.to_string(),
        code: Some("testcode-esm".into()),
        blob_dir,
        local_only: false,
        diff: make_diff(1024, 1024),
        attempt: crate::EasyReceiveAttempt::SavedTicket,
        storage_warning: None,
        can_delete_old_to_fit: false,
    };
    app.keep_old_sendme_partial(
        &esm_review,
        "Cannot delete saved files while they are being saved. Your existing files were kept.",
        crate::WARNING,
    );
    assert!(
        app.toast_msg
            .as_ref()
            .is_some_and(|(m, _, c)| m.contains("being saved") && *c == crate::WARNING),
        "EasySendMe must retain warning toast in Basic mode: {:?}",
        app.toast_msg
    );
}

#[test]
fn default_engine_resolves_startup_tool_and_round_trips_settings() {
    use super::{resolve_startup_tool, SelectedTool, Tool, ToolStatus, UserSettings};
    let status = |tool, available| ToolStatus { tool, available, path: None, version: None };
    let both = [status(Tool::Sendme, true), status(Tool::Croc, true)];
    let croc_only = [status(Tool::Sendme, false), status(Tool::Croc, true)];
    let sendme_only = [status(Tool::Sendme, true), status(Tool::Croc, false)];

    assert_eq!(resolve_startup_tool(&both, SelectedTool::EazySendme), SelectedTool::EazySendme);
    assert_eq!(resolve_startup_tool(&both, SelectedTool::Croc), SelectedTool::Croc);
    assert_eq!(resolve_startup_tool(&both, SelectedTool::Sendme), SelectedTool::Sendme);
    assert_eq!(resolve_startup_tool(&croc_only, SelectedTool::Sendme), SelectedTool::Croc);
    assert_eq!(resolve_startup_tool(&croc_only, SelectedTool::EazySendme), SelectedTool::Croc);
    assert_eq!(resolve_startup_tool(&sendme_only, SelectedTool::Croc), SelectedTool::Sendme);
    assert_eq!(resolve_startup_tool(&sendme_only, SelectedTool::EazySendme), SelectedTool::Sendme);

    let legacy: UserSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy.default_engine, SelectedTool::EazySendme);

    let mut settings: UserSettings = serde_json::from_str("{}").unwrap();
    settings.default_engine = SelectedTool::Croc;
    let json = serde_json::to_string(&settings).unwrap();
    let parsed: UserSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.default_engine, SelectedTool::Croc);
}

#[test]
fn history_confirm_modal_disables_confirm_when_busy() {
    let ctx = egui::Context::default();
    let size = egui::vec2(520.0, 420.0);
    let mut busy_choice = None;
    let _ = click_label_in_ui(&ctx, size, "Remove", |ui_ctx| {
        if let Some(c) = DataBeamApp::show_history_confirm_modal(ui_ctx, "Remove transfer", "Delete?", "Remove", true) {
            busy_choice = Some(c);
        }
    });
    assert_ne!(busy_choice, Some(true), "busy confirm modal must not accept Remove");

    let mut idle_choice = None;
    let _ = click_label_in_ui(&ctx, size, "Remove", |ui_ctx| {
        if let Some(c) = DataBeamApp::show_history_confirm_modal(ui_ctx, "Remove transfer", "Delete?", "Remove", false) {
            idle_choice = Some(c);
        }
    });
    assert_eq!(idle_choice, Some(true), "idle confirm modal should accept Remove");
}

#[test]
fn probe_sas_prompt_cannot_replace_active_main_prompt() {
    let mut app = DataBeamApp::default();
    let (main_tx, main_rx) = mpsc::channel();
    let (probe_tx, probe_rx) = mpsc::channel();

    app.handle_croc_sas_prompt(
        ["amber".into(), "cedar".into()],
        "main-session".into(),
        std::sync::Arc::new(std::sync::Mutex::new(Some(main_tx))),
        false,
    );
    app.handle_croc_sas_prompt(
        ["wrong".into(), "probe".into()],
        "probe-session".into(),
        std::sync::Arc::new(std::sync::Mutex::new(Some(probe_tx))),
        true,
    );

    let active = app.croc_sas_prompt.as_ref().expect("main SAS prompt must remain active");
    assert_eq!(active.session, "main-session");
    assert_eq!(active.words, ["amber", "cedar"]);
    assert!(!active.is_probe);
    assert!(matches!(probe_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    assert!(matches!(main_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
}
