//! Shared pairing core compiled into `libdatabeam_android.so`.
//!
//! Uses `#[path]` so Desktop and Android compile the exact same identity,
//! protocol, and transport source files with zero duplication and no `mdns-sd`
//! dependency on Android.

#[path = "../../../src/pairing/identity.rs"]
pub mod identity;
#[path = "../../../src/pairing/protocol.rs"]
pub mod protocol;
#[path = "../../../src/pairing/transport.rs"]
pub mod transport;

use identity::{DiscoveryMode, PairedPeer};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use transport::{OfferDraft, PairingManager};

static MANAGER: OnceLock<Mutex<Option<Arc<PairingManager>>>> = OnceLock::new();

fn manager_slot() -> &'static Mutex<Option<Arc<PairingManager>>> {
    MANAGER.get_or_init(|| Mutex::new(None))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingConfigInput {
    device_name: String,
    discovery_mode: String,
    #[serde(default)]
    everyone_until_secs: Option<u64>,
    #[serde(default = "default_true")]
    wan_enabled: bool,
    #[serde(default)]
    peers: Vec<PairedPeer>,
}

fn default_true() -> bool {
    true
}

fn get_manager() -> Option<Arc<PairingManager>> {
    manager_slot().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn current_manager() -> Result<Arc<PairingManager>, String> {
    get_manager().ok_or_else(|| "Pairing service not initialized.".to_string())
}

pub fn configure(json_input: &str) -> Result<Value, String> {
    let cfg: PairingConfigInput =
        serde_json::from_str(json_input).map_err(|e| format!("Invalid pairing config: {e}"))?;
    let mode = DiscoveryMode::from_wire(&cfg.discovery_mode);
    let mut slot = manager_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = slot.as_ref() {
        existing.configure(cfg.device_name, mode, cfg.everyone_until_secs, cfg.wan_enabled, cfg.peers);
        return Ok(json!({"ok": true}));
    }
    *slot = Some(PairingManager::new(
        cfg.device_name,
        mode,
        cfg.everyone_until_secs,
        cfg.wan_enabled,
        cfg.peers,
    )?);
    Ok(json!({"ok": true}))
}

pub fn poll_events() -> Value {
    get_manager()
        .and_then(|mgr| serde_json::to_value(mgr.drain_events()).ok())
        .unwrap_or_else(|| json!([]))
}

pub fn snapshot() -> Value {
    get_manager()
        .and_then(|mgr| serde_json::to_value(mgr.snapshot()).ok())
        .unwrap_or_else(|| {
            json!({
                "discovery_mode": "off",
                "everyone_remaining_secs": 0,
                "wan_enabled": false,
                "lan_ready": false,
                "lan_port": 0,
                "active_wan_peer_ids": [],
                "active_wan_endpoint_count": 0,
                "lan_peers": [],
            })
        })
}

pub fn lan_advertised_info() -> Value {
    let Some(info) = get_manager().and_then(|m| m.lan_advertised_info(identity::unix_now_secs())) else {
        return json!(null);
    };
    let mut txt = serde_json::Map::new();
    txt.insert("v".into(), json!("1"));
    txt.insert("m".into(), json!(if info.mode == DiscoveryMode::EveryoneOnLan { "e" } else { "p" }));
    txt.insert("e".into(), json!(info.endpoint_id_hex));
    for (k, v) in info.tag_entries {
        txt.insert(k, json!(v));
    }
    if info.mode == DiscoveryMode::EveryoneOnLan {
        if let Some(name) = info.display_name.filter(|n| !n.is_empty()) {
            txt.insert("n".into(), json!(name));
        }
    }
    let should_advertise = info.mode == DiscoveryMode::EveryoneOnLan
        || (info.mode == DiscoveryMode::PairedOnly && txt.keys().any(|k| k.starts_with('t')));
    json!({
        "mode": info.mode.as_str(),
        "port": info.port,
        "shouldAdvertise": should_advertise,
        "txt": txt,
    })
}

pub fn update_lan_peer(key: &str, ips_json: &str, port: u16, txt_json: &str) {
    let (Ok(mgr), Ok(ip_strs), Ok(txt)) = (
        current_manager(),
        serde_json::from_str::<Vec<String>>(ips_json),
        serde_json::from_str::<HashMap<String, String>>(txt_json),
    ) else {
        return;
    };
    let ips: Vec<IpAddr> = ip_strs.iter().filter_map(|s| s.parse().ok()).collect();
    mgr.update_lan_peer_from_txt(key, &ips, port, &txt);
}

pub fn remove_lan_peer(key: &str) {
    if let Some(mgr) = get_manager() {
        mgr.remove_lan_peer(key);
    }
}

pub fn clear_lan_peers() {
    if let Some(mgr) = get_manager() {
        mgr.clear_lan_peers();
    }
}

pub fn set_listeners_paused(paused: bool) {
    if let Some(mgr) = get_manager() {
        mgr.set_listeners_paused(paused);
    }
}

pub fn resolve_auto_accept(offer_id: &str, accepted: bool) {
    if let Some(mgr) = get_manager() {
        mgr.resolve_auto_accept(offer_id, accepted);
    }
}

pub fn start_pairing_host() -> Result<Value, String> {
    Ok(json!({"sessionId": current_manager()?.start_pairing_host()?}))
}

pub fn respond_pairing_confirm(session_id: &str, approved: bool) -> Result<Value, String> {
    if session_id.is_empty() {
        return Err("Missing pairing session ID.".into());
    }
    current_manager()?.respond_pairing_confirm(session_id, approved);
    Ok(json!({"ok": true}))
}

pub fn cancel_pairing() {
    if let Some(mgr) = get_manager() {
        mgr.cancel_pairing();
    }
}

pub fn join_pairing(qr_raw: &str) -> Result<Value, String> {
    current_manager()?.join_pairing(qr_raw.to_string())?;
    Ok(json!({"ok": true}))
}

pub fn revoke_peer(peer_id: &str) -> Result<Value, String> {
    if peer_id.is_empty() {
        return Err("Missing peer ID.".into());
    }
    current_manager()?.revoke_peer(peer_id);
    Ok(json!({"ok": true}))
}

pub fn reset_all_pairings() -> Result<Value, String> {
    current_manager()?.reset_all_pairings();
    Ok(json!({"ok": true}))
}

pub fn send_offer(target_kind: &str, target_id: &str, draft_json: &str) -> Result<Value, String> {
    let draft: OfferDraft =
        serde_json::from_str(draft_json).map_err(|e| format!("Invalid offer draft: {e}"))?;
    let mgr = current_manager()?;
    let req_id = match target_kind {
        "paired" => mgr.send_offer_to_peer(target_id.to_string(), draft)?,
        "lan" => mgr.send_offer_to_lan_peer(target_id.to_string(), draft)?,
        _ => return Err("Unknown offer target kind.".into()),
    };
    Ok(json!({"reqId": req_id}))
}
