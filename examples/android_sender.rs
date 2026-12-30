//! Exercise the real desktop one-shot sender against an Android receiver.
#[allow(dead_code)]
mod app_update {
    pub(crate) fn has_internet_route() -> bool {
        true
    }
}
#[allow(dead_code)]
mod pairing {
    pub(crate) mod transport {
        pub(crate) fn local_lan_ips() -> Vec<std::net::IpAddr> {
            Vec::new()
        }
    }
}
#[allow(dead_code, unused_imports)]
#[path = "../src/croc_relays.rs"]
mod croc_relays;
#[allow(dead_code, unused_imports)]
#[path = "../src/backend/mod.rs"]
mod backend;
use backend::{spawn_sendme_sender, NativeRelayModeOption, SendmeSendOptions, TransferMsg};
use std::{path::PathBuf, time::Duration};

fn main() {
    let args:Vec<_>=std::env::args().collect();
    let relay_mode = match std::env::var("DATABEAM_TEST_CUSTOM_IROH_RELAY") {
        Ok(raw) if !raw.trim().is_empty() => {
            backend::resolve_sendme_relay_mode(false, Some(&raw)).expect("valid custom Iroh relay")
        }
        _ => NativeRelayModeOption::Default,
    };
    let (events,handle)=spawn_sendme_sender(SendmeSendOptions{
        paths:vec![PathBuf::from(&args[2])],one_shot:true,blob_dir:Some(PathBuf::from(&args[3])),..Default::default()
    },false,relay_mode);
    let result=loop {
        match events.recv_timeout(Duration::from_secs(150)) {
            Ok(TransferMsg::Code(ticket))=>println!("TICKET={ticket}"),
            Ok(TransferMsg::PeerDisconnected)=>{println!("SENDER_ENDED=completed");break true},
            Ok(TransferMsg::Error(error))=>{eprintln!("SENDER_ENDED=failed: {error}");break false},
            Ok(_)=>{},
            Err(error)=>{eprintln!("Sender ended without success: {error}");break false},
        }
    };
    handle.request_cancel();
    if !result{std::process::exit(1)}
}
