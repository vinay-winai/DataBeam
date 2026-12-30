use super::discovery::LanMdnsService;
use super::identity::{unix_now_secs, DiscoveryMode, PairedPeer};
use super::protocol::OfferEngine;
use super::transport::{OfferDraft, PairingEvent, PairingManager};
use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn parse_mode(raw: &str) -> DiscoveryMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" => DiscoveryMode::Off,
        "everyone_on_lan" | "everyone" => DiscoveryMode::EveryoneOnLan,
        _ => DiscoveryMode::PairedOnly,
    }
}

fn parse_engine(raw: &str) -> OfferEngine {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sendme" => OfferEngine::Sendme,
        "easysendme" => OfferEngine::EasySendMe,
        _ => OfferEngine::Croc,
    }
}

fn emit(log: &mut File, value: Value) {
    let line = serde_json::to_string(&value).expect("serialize e2e line");
    writeln!(log, "{line}").expect("write e2e log");
    log.flush().expect("flush e2e log");
}

fn build_draft(cmd: &Value) -> OfferDraft {
    OfferDraft {
        offer_id: cmd["offer_id"].as_str().unwrap_or_default().to_string(),
        engine: parse_engine(cmd["engine"].as_str().unwrap_or("croc")),
        is_text: cmd["is_text"].as_bool().unwrap_or(false),
        secret_value: cmd["secret"].as_str().unwrap_or_default().to_string(),
        summary: cmd["summary"].as_str().unwrap_or("fixture.bin").to_string(),
        total_bytes: cmd["total_bytes"].as_u64().unwrap_or(0),
        item_count: cmd["item_count"].as_u64().unwrap_or(1) as u32,
        content_hash: cmd["content_hash"].as_str().map(str::to_string),
        replaces_offer_id: None,
        peer_vpn: false,
        uses_custom_relay: false,
        local_wifi: None,
        local_lan: None,
    }
}

#[test]
#[ignore = "live pairing/LAN E2E driver invoked by android/scripts/pairing_lan_e2e.py"]
fn pairing_live_e2e_driver() {
    let cmd_path = PathBuf::from(
        std::env::var("DATABEAM_PAIRING_E2E_CMD").expect("DATABEAM_PAIRING_E2E_CMD"),
    );
    let log_path = PathBuf::from(
        std::env::var("DATABEAM_PAIRING_E2E_LOG").expect("DATABEAM_PAIRING_E2E_LOG"),
    );
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .expect("open e2e log");

    let mut device_name = std::env::var("DATABEAM_PAIRING_E2E_NAME")
        .unwrap_or_else(|_| "DataBeam-PC-E2E".to_string());
    let mut mode = DiscoveryMode::PairedOnly;
    let mut everyone_until = None;
    let mut peers: Vec<PairedPeer> = Vec::new();

    let manager =
        PairingManager::new(device_name.clone(), mode, everyone_until, false, peers.clone())
            .expect("start PairingManager");
    let mdns = LanMdnsService::start(Arc::clone(&manager)).expect("start LanMdnsService");
    emit(&mut log, json!({"type": "ready", "snapshot": manager.snapshot()}));

    let mut processed_lines = 0usize;
    let mut last_snapshot = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut quit = false;

    while !quit && Instant::now() < deadline {
        if let Ok(file) = File::open(&cmd_path) {
            let lines: Vec<String> = BufReader::new(file)
                .lines()
                .map_while(Result::ok)
                .filter(|l| !l.trim().is_empty())
                .collect();
            while processed_lines < lines.len() {
                let raw = &lines[processed_lines];
                processed_lines += 1;
                let cmd: Value = match serde_json::from_str(raw) {
                    Ok(v) => v,
                    Err(e) => {
                        emit(&mut log, json!({"type": "error", "error": format!("bad json: {e}")}));
                        continue;
                    }
                };
                match cmd["cmd"].as_str().unwrap_or_default() {
                    "configure" => {
                        if let Some(name) = cmd["device_name"].as_str() {
                            device_name = name.to_string();
                        }
                        if let Some(m) = cmd["mode"].as_str() {
                            mode = parse_mode(m);
                            everyone_until = (mode == DiscoveryMode::EveryoneOnLan)
                                .then(|| unix_now_secs() + 900);
                        }
                        if cmd["clear_peers"].as_bool().unwrap_or(false) {
                            peers.clear();
                        }
                        manager.configure(
                            device_name.clone(),
                            mode,
                            everyone_until,
                            false,
                            peers.clone(),
                        );
                        mdns.notify_config_changed();
                        emit(&mut log, json!({"type": "configured", "snapshot": manager.snapshot()}));
                    }
                    "start_host" => match manager.start_pairing_host() {
                        Ok(session_id) => emit(&mut log, json!({"type": "host_started", "session_id": session_id})),
                        Err(e) => emit(&mut log, json!({"type": "error", "error": e})),
                    },
                    "respond_confirm" => {
                        let sid = cmd["session_id"].as_str().unwrap_or_default();
                        let approved = cmd["approved"].as_bool().unwrap_or(false);
                        manager.respond_pairing_confirm(sid, approved);
                        emit(&mut log, json!({"type": "confirm_responded", "session_id": sid, "approved": approved}));
                    }
                    "send_offer_peer" => {
                        let peer_id = cmd["peer_id"].as_str().unwrap_or_default().to_string();
                        match manager.send_offer_to_peer(peer_id, build_draft(&cmd)) {
                            Ok(req_id) => emit(&mut log, json!({"type": "offer_queued", "req_id": req_id})),
                            Err(e) => emit(&mut log, json!({"type": "error", "error": e})),
                        }
                    }
                    "send_offer_lan" => {
                        let lan_key = cmd["lan_key"].as_str().unwrap_or_default().to_string();
                        match manager.send_offer_to_lan_peer(lan_key, build_draft(&cmd)) {
                            Ok(req_id) => emit(&mut log, json!({"type": "offer_queued", "req_id": req_id})),
                            Err(e) => emit(&mut log, json!({"type": "error", "error": e})),
                        }
                    }
                    "snapshot" => {
                        emit(&mut log, json!({"type": "snapshot", "snapshot": manager.snapshot()}));
                    }
                    "reset_all" => {
                        peers.clear();
                        manager.reset_all_pairings();
                        mdns.notify_config_changed();
                        emit(&mut log, json!({"type": "reset", "snapshot": manager.snapshot()}));
                    }
                    "quit" => {
                        quit = true;
                        break;
                    }
                    other => emit(&mut log, json!({"type": "error", "error": format!("unknown cmd: {other}")})),
                }
            }
        }

        for ev in manager.drain_events() {
            if let PairingEvent::PairingCompleted { ref peer } = ev {
                peers.retain(|p| p.id != peer.id);
                peers.push(peer.clone());
                manager.configure(
                    device_name.clone(),
                    mode,
                    everyone_until,
                    false,
                    peers.clone(),
                );
                mdns.notify_config_changed();
            }
            emit(&mut log, json!({"type": "event", "event": ev}));
        }

        if last_snapshot.elapsed() >= Duration::from_millis(750) {
            last_snapshot = Instant::now();
            emit(&mut log, json!({"type": "snapshot", "snapshot": manager.snapshot()}));
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    drop(mdns);
    manager.shutdown();
    emit(&mut log, json!({"type": "done", "quit": quit}));
}
