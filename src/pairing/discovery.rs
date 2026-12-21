//! Desktop mDNS-SD advertiser and browser for Paired Devices (`mdns-sd`).
//!
//! Advertises only an ephemeral session `EndpointId`, rotating 5-minute HMAC tags
//! (`t0`..`t2`), and mode (`m=p` or `m=e`). The device display name (`n`) is ONLY
//! broadcast when discovery mode is `EveryoneOnLan` — never in `PairedOnly` mode.

use crate::pairing::identity::{unix_now_secs, DiscoveryMode};
use crate::pairing::protocol::SERVICE_TYPE_LOCAL;
use crate::pairing::transport::{LanAdvertisedInfo, PairingManager};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub struct LanMdnsService {
    stop_tx: std::sync::mpsc::Sender<()>,
    wake_tx: std::sync::mpsc::Sender<()>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LanMdnsService {
    pub fn start(manager: Arc<PairingManager>) -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();
        let (wake_tx, wake_rx) = std::sync::mpsc::channel();
        let instance_id = crate::pairing::identity::hex_encode(&rand::random::<[u8; 4]>());

        let handle = thread::Builder::new()
            .name("databeam-pairing-mdns".to_string())
            .spawn(move || {
                run_mdns_loop(daemon, manager, instance_id, stop_rx, wake_rx);
            })
            .ok()?;
        Some(Self {
            stop_tx,
            wake_tx,
            handle: Some(handle),
        })
    }

    pub fn notify_config_changed(&self) {
        let _ = self.wake_tx.send(());
    }
}

impl Drop for LanMdnsService {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_mdns_loop(
    daemon: ServiceDaemon,
    manager: Arc<PairingManager>,
    instance_id: String,
    stop_rx: std::sync::mpsc::Receiver<()>,
    wake_rx: std::sync::mpsc::Receiver<()>,
) {
    let mut browse_rx = None;
    let mut registered_fullname: Option<String> = None;
    let mut last_signature = String::new();
    let mut last_reconcile = Instant::now() - Duration::from_secs(60);
    let own_prefix = format!("{instance_id}.");

    loop {
        if stop_rx.try_recv().is_ok() {
            break;
        }
        let woke = wake_rx.try_recv().is_ok();
        if woke || last_reconcile.elapsed() >= Duration::from_secs(30) {
            last_reconcile = Instant::now();
            let now = unix_now_secs();
            let ad = manager.lan_advertised_info(now);
            let should_browse = ad.as_ref().is_some_and(|info| info.mode != DiscoveryMode::Off);
            if should_browse && browse_rx.is_none() {
                browse_rx = daemon.browse(SERVICE_TYPE_LOCAL).ok();
            } else if !should_browse && browse_rx.is_some() {
                let _ = daemon.stop_browse(SERVICE_TYPE_LOCAL);
                browse_rx = None;
                manager.clear_lan_peers();
            }

            let desired = ad.and_then(|info| {
                if info.mode == DiscoveryMode::Off || info.port == 0 {
                    return None;
                }
                // Stay completely silent on LAN when PairedOnly and no peers exist.
                if info.mode == DiscoveryMode::PairedOnly && info.tag_entries.is_empty() {
                    return None;
                }
                Some(info)
            });

            match desired {
                Some(info) => {
                    let sig = advert_signature(&info);
                    if sig != last_signature {
                        if let Some(prev) = registered_fullname.take() {
                            let _ = daemon.unregister(&prev);
                        }
                        if let Some(service_info) = build_service_info(&instance_id, &info) {
                            let fullname = service_info.get_fullname().to_string();
                            if daemon.register(service_info).is_ok() {
                                registered_fullname = Some(fullname);
                                last_signature = sig;
                            }
                        }
                    }
                }
                None => {
                    if let Some(prev) = registered_fullname.take() {
                        let _ = daemon.unregister(&prev);
                    }
                    last_signature.clear();
                }
            }
        }

        if let Some(rx) = browse_rx.as_ref() {
            while let Ok(event) = rx.try_recv() {
                match event {
                    ServiceEvent::ServiceResolved(resolved) => {
                        let fullname = resolved.get_fullname();
                        if fullname.starts_with(&own_prefix) {
                            continue;
                        }
                        let mut props = HashMap::new();
                        for prop in resolved.get_properties().iter() {
                            props.insert(prop.key().to_string(), prop.val_str().to_string());
                        }
                        let port = resolved.get_port();
                        let ips: Vec<IpAddr> = resolved
                            .get_addresses()
                            .iter()
                            .map(|scoped| scoped.to_ip_addr())
                            .filter(|ip| !ip.is_unspecified() && !ip.is_multicast())
                            .collect();
                        if !ips.is_empty() && port > 0 {
                            manager.update_lan_peer_from_txt(fullname, &ips, port, &props);
                        }
                    }
                    ServiceEvent::ServiceRemoved(_, fullname) => {
                        if !fullname.starts_with(&own_prefix) {
                            manager.remove_lan_peer(&fullname);
                        }
                    }
                    _ => {}
                }
            }
        }

        thread::sleep(Duration::from_millis(200));
    }

    if let Some(prev) = registered_fullname.take() {
        let _ = daemon.unregister(&prev);
    }
    if browse_rx.is_some() {
        let _ = daemon.stop_browse(SERVICE_TYPE_LOCAL);
    }
    let _ = daemon.shutdown();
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
    let mut ips: Vec<String> = info.lan_ips.iter().map(|ip| ip.to_string()).collect();
    ips.sort();
    parts.extend(ips);
    parts.join("|")
}

fn build_service_info(instance_id: &str, info: &LanAdvertisedInfo) -> Option<ServiceInfo> {
    let mut props: Vec<(String, String)> = Vec::new();
    props.push(("v".into(), "1".into()));
    props.push((
        "m".into(),
        match info.mode {
            DiscoveryMode::EveryoneOnLan => "e".into(),
            _ => "p".into(),
        },
    ));
    props.push(("e".into(), info.endpoint_id_hex.clone()));
    for (k, v) in &info.tag_entries {
        props.push((k.clone(), v.clone()));
    }
    // Never advertise display name in PairedOnly mode.
    if info.mode == DiscoveryMode::EveryoneOnLan {
        if let Some(name) = info.display_name.as_deref() {
            if !name.is_empty() {
                props.push(("n".into(), name.chars().take(48).collect()));
            }
        }
    }
    let host_name = format!("db-{instance_id}.local.");
    let ips_str: Vec<String> = info.lan_ips.iter().map(|ip| ip.to_string()).collect();
    let prop_refs: Vec<(&str, &str)> = props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    ServiceInfo::new(
        SERVICE_TYPE_LOCAL,
        instance_id,
        &host_name,
        ips_str.as_slice(),
        info.port,
        prop_refs.as_slice(),
    )
    .ok()
}
