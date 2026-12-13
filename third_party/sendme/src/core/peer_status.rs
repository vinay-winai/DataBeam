//! Optional side-ALPN protocol for bidirectional VPN status exchange between DataBeam peers.
use super::types::AppHandle;
use iroh::{
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
    Endpoint, EndpointAddr,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

pub const PEER_STATUS_ALPN: &[u8] = b"/databeam/peer-status/1";
const PEER_STATUS_VERSION: u8 = 1;
const MAX_MESSAGE_BYTES: usize = 512;
const IO_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct PeerStatusPayload {
    v: u8,
    vpn: bool,
}

#[derive(Clone)]
pub(super) struct PeerStatusHandler {
    local_vpn_default: bool,
    local_vpn_flag: Option<Arc<AtomicBool>>,
    app_handle: AppHandle,
}

impl std::fmt::Debug for PeerStatusHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerStatusHandler")
            .field("local_vpn_default", &self.local_vpn_default)
            .finish_non_exhaustive()
    }
}

impl PeerStatusHandler {
    pub(super) fn new(
        local_vpn_default: bool,
        local_vpn_flag: Option<Arc<AtomicBool>>,
        app_handle: AppHandle,
    ) -> Self {
        Self {
            local_vpn_default,
            local_vpn_flag,
            app_handle,
        }
    }

    fn current_local_vpn(&self) -> bool {
        self.local_vpn_flag
            .as_ref()
            .map_or(self.local_vpn_default, |flag| flag.load(Ordering::Relaxed))
    }
}

fn emit_peer_vpn(app_handle: &AppHandle, peer_vpn: bool) {
    if let Some(handle) = app_handle {
        let payload = if peer_vpn { "true" } else { "false" };
        if let Err(err) = handle.emit_event_with_payload("peer-vpn", payload) {
            tracing::debug!("Failed to emit peer-vpn event: {err}");
        }
    }
}

impl ProtocolHandler for PeerStatusHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let local_vpn = self.current_local_vpn();
        let app_handle = self.app_handle.clone();
        let work = async move {
            let (mut send, mut recv) = connection.accept_bi().await.map_err(AcceptError::from_err)?;
            let incoming = recv
                .read_to_end(MAX_MESSAGE_BYTES)
                .await
                .map_err(AcceptError::from_err)?;
            if let Ok(msg) = serde_json::from_slice::<PeerStatusPayload>(&incoming) {
                if msg.v == PEER_STATUS_VERSION {
                    emit_peer_vpn(&app_handle, msg.vpn);
                }
            }
            let reply = serde_json::to_vec(&PeerStatusPayload {
                v: PEER_STATUS_VERSION,
                vpn: local_vpn,
            })
            .map_err(AcceptError::from_err)?;
            send.write_all(&reply).await.map_err(AcceptError::from_err)?;
            let _ = send.finish();
            let _ = connection.closed().await;
            Ok::<(), AcceptError>(())
        };
        let _ = tokio::time::timeout(IO_TIMEOUT, work).await;
        Ok(())
    }
}

/// Best-effort side-channel probe over `PEER_STATUS_ALPN` on an already-bound `Endpoint`.
/// Vanilla `sendme` or older peers reject the ALPN cleanly without affecting `iroh_blobs`.
pub(super) async fn exchange_peer_vpn(
    endpoint: Endpoint,
    addr: EndpointAddr,
    local_vpn: bool,
    app_handle: AppHandle,
) -> Option<bool> {
    let result = tokio::time::timeout(IO_TIMEOUT, async move {
        let connection = endpoint.connect(addr, PEER_STATUS_ALPN).await.ok()?;
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        let request = serde_json::to_vec(&PeerStatusPayload {
            v: PEER_STATUS_VERSION,
            vpn: local_vpn,
        })
        .ok()?;
        send.write_all(&request).await.ok()?;
        send.finish().ok()?;
        let response = recv.read_to_end(MAX_MESSAGE_BYTES).await.ok()?;
        let parsed = serde_json::from_slice::<PeerStatusPayload>(&response).ok()?;
        if parsed.v != PEER_STATUS_VERSION {
            return None;
        }
        emit_peer_vpn(&app_handle, parsed.vpn);
        connection.close(0u32.into(), b"ok");
        Some(parsed.vpn)
    })
    .await;
    result.ok().flatten()
}
