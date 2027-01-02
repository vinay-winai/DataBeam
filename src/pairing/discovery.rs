//! Desktop mDNS-SD advertiser and browser for Paired Devices (`mdns-sd`).
//!
//! Advertises only an ephemeral session `EndpointId`, rotating 5-minute HMAC tags
//! (`t0`..`t2`), and mode (`m=p` or `m=e`). The device display name (`n`) is ONLY
//! broadcast when discovery mode is `EveryoneOnLan` — never in `PairedOnly` mode.

use crate::pairing::identity::{hex_encode, unix_now_secs, DiscoveryMode};
use crate::pairing::protocol::SERVICE_TYPE_LOCAL;
use crate::pairing::transport::{LanAdvertisedInfo, PairingManager};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

enum MdnsCmd {
    Wake,
    Stop,
}

pub struct LanMdnsService {
    cmd_tx: mpsc::Sender<MdnsCmd>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LanMdnsService {
    pub fn start(manager: Arc<PairingManager>) -> Option<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let wake_tx = cmd_tx.clone();
        manager.set_mdns_wake_callback(Arc::new(move || {
            let _ = wake_tx.send(MdnsCmd::Wake);
        }));
        let instance_id = hex_encode(&rand::random::<[u8; 4]>());
        let handle = thread::Builder::new()
            .name("databeam-pairing-mdns".to_string())
            .spawn(move || run_mdns_loop(manager, instance_id, cmd_rx))
            .ok()?;
        Some(Self { cmd_tx, handle: Some(handle) })
    }

    pub fn notify_config_changed(&self) {
        let _ = self.cmd_tx.send(MdnsCmd::Wake);
    }
}

impl Drop for LanMdnsService {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(MdnsCmd::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

const LAN_LOST_DEBOUNCE: Duration = Duration::from_secs(12);

fn run_mdns_loop(
    manager: Arc<PairingManager>,
    mut instance_id: String,
    cmd_rx: mpsc::Receiver<MdnsCmd>,
) {
    let mut daemon: Option<ServiceDaemon> = None;
    let mut browse_rx = None;
    let mut last_mode = DiscoveryMode::Off;
    let mut registered_fullname: Option<String> = None;
    let mut last_signature = String::new();
    let mut last_reconcile = Instant::now() - Duration::from_secs(60);
    let mut waiting_for_bind = false;
    let mut known_peers: HashSet<String> = HashSet::new();
    let mut pending_removals: HashMap<String, Instant> = HashMap::new();
    let mut own_prefix = format!("{instance_id}.");

    loop {
        let wait = if browse_rx.is_some() {
            Duration::from_millis(1000)
        } else if waiting_for_bind {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(5)
        };
        let woke = match cmd_rx.recv_timeout(wait) {
            Ok(MdnsCmd::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(MdnsCmd::Wake) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
        };
        let reconcile_every = if waiting_for_bind { Duration::from_secs(1) } else { Duration::from_secs(30) };
        if woke || last_reconcile.elapsed() >= reconcile_every {
            last_reconcile = Instant::now();
            let mode_active = manager.discovery_mode() != DiscoveryMode::Off;
            if !mode_active {
                if let Some(d) = daemon.take() {
                    let prev = registered_fullname.take();
                    let had_prev = prev.is_some();
                    shutdown_mdns_daemon(d, prev, browse_rx.take().is_some());
                    if had_prev {
                        // Match restart behavior so peers' stale-echo tombstones never hide a quick Off->On toggle.
                        instance_id = hex_encode(&rand::random::<[u8; 4]>());
                        own_prefix = format!("{instance_id}.");
                    }
                }
                last_signature.clear();
                last_mode = DiscoveryMode::Off;
                known_peers.clear();
                pending_removals.clear();
                manager.clear_lan_peers();
                waiting_for_bind = false;
                continue;
            }
            if daemon.is_none() {
                daemon = ServiceDaemon::new().ok();
            }
            let Some(d) = daemon.as_ref() else {
                waiting_for_bind = true;
                continue;
            };
            let ad = manager.lan_advertised_info(unix_now_secs());
            waiting_for_bind = ad.is_none();
            let current_mode = ad.as_ref().map(|info| info.mode).unwrap_or(DiscoveryMode::Off);
            let entered_everyone = current_mode == DiscoveryMode::EveryoneOnLan
                && last_mode != DiscoveryMode::EveryoneOnLan;
            let should_browse = current_mode != DiscoveryMode::Off;
            if should_browse && (browse_rx.is_none() || entered_everyone) {
                if let Some(old_rx) = browse_rx.take() {
                    drain_mdns_events(&old_rx, &own_prefix, &manager, &mut known_peers, &mut pending_removals);
                    let deadline = Instant::now() + LAN_LOST_DEBOUNCE;
                    for name in &known_peers {
                        pending_removals.entry(name.clone()).or_insert(deadline);
                    }
                    let _ = d.stop_browse(SERVICE_TYPE_LOCAL);
                }
                browse_rx = d.browse(SERVICE_TYPE_LOCAL).ok();
            } else if !should_browse && browse_rx.is_some() {
                let _ = d.stop_browse(SERVICE_TYPE_LOCAL);
                browse_rx = None;
                known_peers.clear();
                pending_removals.clear();
                manager.clear_lan_peers();
            }
            if ad.is_some() {
                last_mode = current_mode;
            }
            let desired = ad.filter(|info| {
                info.mode != DiscoveryMode::Off
                    && info.port > 0
                    && !(info.mode == DiscoveryMode::PairedOnly && info.tag_entries.is_empty())
            });
            match desired {
                Some(info) => {
                    let sig = advert_signature(&info);
                    if sig != last_signature {
                        if let Some(service_info) = build_service_info(&instance_id, &info) {
                            let fullname = service_info.get_fullname().to_string();
                            // Replace same-fullname advertisements in place so rotating TXT tags
                            // do not broadcast an mDNS Goodbye that flaps peers to Remote.
                            if let Some(prev) = registered_fullname.as_deref() {
                                if prev != fullname {
                                    let _ = d.unregister(prev);
                                }
                            }
                            if d.register(service_info).is_ok() {
                                registered_fullname = Some(fullname);
                                last_signature = sig;
                            }
                        }
                    }
                }
                None => {
                    if let Some(prev) = registered_fullname.take() {
                        let _ = d.unregister(&prev);
                        instance_id = hex_encode(&rand::random::<[u8; 4]>());
                        own_prefix = format!("{instance_id}.");
                    }
                    last_signature.clear();
                }
            }
        }
        if let Some(rx) = browse_rx.as_ref() {
            drain_mdns_events(rx, &own_prefix, &manager, &mut known_peers, &mut pending_removals);
            if !pending_removals.is_empty() {
                let now = Instant::now();
                let expired: Vec<String> = pending_removals
                    .iter()
                    .filter(|(_, deadline)| now >= **deadline)
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in expired {
                    pending_removals.remove(&name);
                    known_peers.remove(&name);
                    manager.remove_lan_peer(&name);
                }
            }
        }
    }
    if let Some(d) = daemon.take() {
        shutdown_mdns_daemon(d, registered_fullname.take(), browse_rx.is_some());
    }
}

fn shutdown_mdns_daemon(
    d: ServiceDaemon,
    registered_fullname: Option<String>,
    browsing: bool,
) {
    let mut sent_goodbye = false;
    if let Some(prev) = registered_fullname {
        if let Ok(rx) = d.unregister(&prev) {
            sent_goodbye = matches!(
                rx.recv_timeout(Duration::from_millis(250)),
                Ok(mdns_sd::UnregisterStatus::OK)
            );
        }
    }
    if browsing {
        let _ = d.stop_browse(SERVICE_TYPE_LOCAL);
    }
    if sent_goodbye {
        // mdns-sd schedules a 120 ms Command::UnregisterResend Goodbye after unregister().
        // Wait for it to hit the wire before Command::Exit tears down the daemon thread.
        thread::sleep(Duration::from_millis(180));
    }
    if let Ok(rx) = d.shutdown() {
        let _ = rx.recv_timeout(Duration::from_millis(300));
    }
}

fn drain_mdns_events(
    rx: &mdns_sd::Receiver<ServiceEvent>,
    own_prefix: &str,
    manager: &Arc<PairingManager>,
    known_peers: &mut HashSet<String>,
    pending_removals: &mut HashMap<String, Instant>,
) {
    while let Ok(event) = rx.try_recv() {
        match event {
            ServiceEvent::ServiceFound(_, fullname) if !fullname.starts_with(own_prefix) => {
                pending_removals.remove(&fullname);
            }
            ServiceEvent::ServiceResolved(resolved) => {
                let fullname = resolved.get_fullname();
                if fullname.starts_with(own_prefix) {
                    continue;
                }
                pending_removals.remove(fullname);
                let props: HashMap<String, String> = resolved
                    .get_properties()
                    .iter()
                    .map(|p| (p.key().to_string(), p.val_str().to_string()))
                    .collect();
                let ips: Vec<IpAddr> = resolved
                    .get_addresses()
                    .iter()
                    .map(|s| s.to_ip_addr())
                    .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
                    .collect();
                if !ips.is_empty() && resolved.get_port() > 0 {
                    known_peers.insert(fullname.to_string());
                    manager.update_lan_peer_from_txt(fullname, &ips, resolved.get_port(), &props);
                }
            }
            ServiceEvent::ServiceRemoved(_, fullname) if !fullname.starts_with(own_prefix) => {
                pending_removals.insert(fullname, Instant::now() + LAN_LOST_DEBOUNCE);
            }
            _ => {}
        }
    }
}

fn advert_signature(info: &LanAdvertisedInfo) -> String {
    let mut parts = vec![
        info.mode.as_str().to_string(),
        info.endpoint_id_hex.clone(),
        info.port.to_string(),
        info.display_name.clone().unwrap_or_default(),
    ];
    for (k, v) in &info.tag_entries {
        parts.push(format!("{k}={v}"));
    }
    let mut ips: Vec<String> = info.lan_ips.iter().map(ToString::to_string).collect();
    ips.sort();
    parts.extend(ips);
    parts.join("|")
}

fn build_service_info(instance_id: &str, info: &LanAdvertisedInfo) -> Option<ServiceInfo> {
    let mut props = vec![
        ("v".to_string(), "1".to_string()),
        ("m".to_string(), if info.mode == DiscoveryMode::EveryoneOnLan { "e" } else { "p" }.into()),
        ("e".to_string(), info.endpoint_id_hex.clone()),
    ];
    props.extend(info.tag_entries.iter().cloned());
    if info.mode == DiscoveryMode::EveryoneOnLan {
        if let Some(name) = info.display_name.as_deref().filter(|n| !n.is_empty()) {
            props.push(("n".into(), name.chars().take(48).collect()));
        }
    }
    let ips_str: Vec<String> = info.lan_ips.iter().map(ToString::to_string).collect();
    let prop_refs: Vec<(&str, &str)> = props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    ServiceInfo::new(
        SERVICE_TYPE_LOCAL,
        instance_id,
        &format!("db-{instance_id}.local."),
        ips_str.as_slice(),
        info.port,
        prop_refs.as_slice(),
    )
    .ok()
}
