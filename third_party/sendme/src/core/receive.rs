use crate::core::types::{
    get_or_create_secret, AppHandle, ReceiveOptions, ReceiveResult, RelayModeOption, StorageCheck,
    StorageCheckInfo,
};
use iroh::{
    address_lookup::dns::DnsAddressLookup,
    endpoint::{
        presets, ConnectError, ConnectWithOptsError, ConnectingError, ConnectionError, ReadError,
        WriteError,
    },
    Endpoint, EndpointAddr, SecretKey,
};
use iroh_blobs::{
    api::{
        blobs::{BlobStatus, ExportMode, ExportOptions, ExportProgressItem},
        remote::GetProgressItem,
        Store,
    },
    format::collection::Collection,
    get::{request::get_hash_seq_and_sizes, GetError, Stats},
    ticket::BlobTicket,
};
use n0_future::StreamExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};
use tokio::select;

#[derive(Debug, derive_more::Display)]
#[display("Could not reach the Sendme sender")]
pub struct SenderUnavailable;

pub const TICKET_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(7);
pub const METADATA_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(30);
pub const TICKET_VERIFICATION_GUIDANCE: &str =
    "Could not verify the ticket. Ask the sender to restart sharing the same files and send their current code or ticket.";

#[cfg(test)]
async fn before_verification_deadline<T>(
    deadline: Option<Instant>,
    work: impl std::future::Future<Output = T>,
) -> anyhow::Result<T> {
    before_verification_idle(
        deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())),
        work,
    )
    .await
}

pub(super) async fn before_verification_idle<T>(
    idle_timeout: Option<Duration>,
    work: impl std::future::Future<Output = T>,
) -> anyhow::Result<T> {
    if let Some(timeout) = idle_timeout {
        if !timeout.is_zero() {
            if let Ok(value) = tokio::time::timeout(timeout, work).await {
                return Ok(value);
            }
        }
        return Err(anyhow::Error::msg(TICKET_VERIFICATION_GUIDANCE).context(SenderUnavailable));
    }
    Ok(work.await)
}

pub(super) fn metadata_verification_idle(verification_idle: Option<Duration>) -> Option<Duration> {
    // Once QUIC connects to the sender node, extend the metadata read stage
    // to at least 30s so slow remote peers do not abort after peer proof.
    verification_idle.map(|timeout| timeout.max(METADATA_VERIFICATION_TIMEOUT))
}

#[cfg(test)]
#[tokio::test]
async fn verification_deadline_is_reused_for_sender_and_metadata() {
    let deadline = Some(Instant::now() + Duration::from_millis(150));
    before_verification_deadline(deadline, std::future::ready(())).await.unwrap();
    let error = before_verification_deadline(deadline, std::future::pending::<()>())
        .await.expect_err("a silent sender should hit the shared deadline");
    assert!(error.is::<SenderUnavailable>());
    assert!(format!("{error:#}").contains(TICKET_VERIFICATION_GUIDANCE));
    assert!(before_verification_deadline(deadline, std::future::ready(())).await.is_err());
}

#[cfg(test)]
#[tokio::test]
async fn verification_idle_timeout_allows_advancing_stages_and_catches_stalls() {
    let stage_limit = Some(Duration::from_millis(120));
    for _ in 0..2 {
        before_verification_idle(stage_limit, tokio::time::sleep(Duration::from_millis(80)))
            .await
            .expect("each active stage within 120ms should succeed even when combined > 120ms");
    }
    let error = before_verification_idle(stage_limit, std::future::pending::<()>())
        .await
        .expect_err("a stalled stage with no progress should time out");
    assert!(error.is::<SenderUnavailable>());
}

#[test]
fn metadata_verification_idle_extends_connected_stage_to_at_least_30s() {
    assert_eq!(metadata_verification_idle(None), None);
    assert_eq!(
        metadata_verification_idle(Some(Duration::from_secs(7))),
        Some(Duration::from_secs(30))
    );
    assert_eq!(
        metadata_verification_idle(Some(Duration::from_secs(45))),
        Some(Duration::from_secs(45))
    );
}

fn emit_receive_output(app_handle: &AppHandle, path: &Path, wrapped: bool) {
    if let Some(path) = path.to_str() {
        emit_event_with_payload(app_handle, "receive-output", &serde_json::json!({ "path": path, "wrapped": wrapped }).to_string());
    }
}

fn sender_unavailable(error: &ConnectError) -> bool {
    match error {
        ConnectError::Connect {
            source: ConnectWithOptsError::NoAddress { .. },
            ..
        } => true,
        ConnectError::Connection { source, .. }
        | ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => super::network::peer_connection_lost(source),
        _ => false,
    }
}

fn download_error(error: GetError) -> anyhow::Error {
    let disconnected = [error.open(), error.remote_write(), error.remote_read()]
        .into_iter()
        .flatten()
        .filter_map(std::io::Error::get_ref)
        .any(|cause| {
            let connection = cause
                .downcast_ref::<ConnectionError>()
                .or_else(|| match cause.downcast_ref::<WriteError>() {
                    Some(WriteError::ConnectionLost(error)) => Some(error),
                    _ => None,
                })
                .or_else(|| match cause.downcast_ref::<ReadError>() {
                    Some(ReadError::ConnectionLost(error)) => Some(error),
                    _ => None,
                });
            connection.is_some_and(super::network::peer_connection_lost)
        });
    let error = anyhow::Error::new(show_get_error(error));
    if disconnected {
        error.context(SenderUnavailable)
    } else {
        error
    }
}

// Helper function to emit events through the app handle
fn emit_event(app_handle: &AppHandle, event_name: &str) {
    if let Some(handle) = app_handle {
        if let Err(e) = handle.emit_event(event_name) {
            tracing::warn!("Failed to emit event {}: {}", event_name, e);
        }
    }
}

// Helper function to emit progress events with payload
fn emit_progress_event(
    app_handle: &AppHandle,
    bytes_transferred: u64,
    total_bytes: u64,
    speed_bps: f64,
) {
    if let Some(handle) = app_handle {
        let event_name = "receive-progress";

        // Convert speed to integer (multiply by 1000 to preserve 3 decimal places)
        let speed_int = (speed_bps * 1000.0) as i64;

        // Create payload data as colon-separated string
        let payload = format!("{}:{}:{}", bytes_transferred, total_bytes, speed_int);

        // Emit the event with appropriate payload
        if let Err(e) = handle.emit_event_with_payload(event_name, &payload) {
            tracing::warn!("Failed to emit progress event: {}", e);
        }
    }
}

// Helper function to emit events with payload
fn emit_event_with_payload(app_handle: &AppHandle, event_name: &str, payload: &str) {
    if let Some(handle) = app_handle {
        if let Err(e) = handle.emit_event_with_payload(event_name, payload) {
            tracing::warn!("Failed to emit event {} with payload: {}", event_name, e);
        }
    }
}

const DIRECT_HANDSHAKE_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct EndpointBindConfig {
    pub(super) relay_mode: RelayModeOption,
    pub(super) magic_ipv4_addr: Option<std::net::SocketAddrV4>,
    pub(super) magic_ipv6_addr: Option<std::net::SocketAddrV6>,
}

fn relay_only_addr(addr: &EndpointAddr) -> Option<EndpointAddr> {
    if addr.ip_addrs().next().is_none() || addr.relay_urls().next().is_none() {
        return None;
    }
    let mut relay_addr = EndpointAddr::new(addr.id);
    for url in addr.relay_urls() {
        relay_addr = relay_addr.with_relay_url(url.clone());
    }
    Some(relay_addr)
}

pub(super) fn relay_fallback_grace(
    addr: &EndpointAddr,
    relay_mode: &RelayModeOption,
    verification_idle: Option<Duration>,
) -> Option<(EndpointAddr, Duration)> {
    if matches!(relay_mode, RelayModeOption::Disabled) {
        return None;
    }
    let relay_addr = relay_only_addr(addr)?;
    let grace = match verification_idle {
        None => DIRECT_HANDSHAKE_GRACE,
        Some(idle) if idle <= Duration::from_millis(800) => return None,
        Some(idle) => DIRECT_HANDSHAKE_GRACE.min((idle * 2) / 5),
    };
    Some((relay_addr, grace))
}

fn format_connect_error(addr: &EndpointAddr, e: ConnectError) -> anyhow::Error {
    tracing::error!("Connection failed: {}", e);
    tracing::error!("Error details: {:?}", e);
    tracing::error!("Tried to connect to node: {}", addr.id);
    tracing::error!("With relay: {:?}", addr.relay_urls().collect::<Vec<_>>());
    tracing::error!(
        "With direct addrs: {:?}",
        addr.ip_addrs().collect::<Vec<_>>()
    );
    let unavailable = sender_unavailable(&e);
    let error = anyhow::Error::new(e).context("Connect to Sendme sender");
    if unavailable {
        error.context(SenderUnavailable)
    } else {
        error
    }
}

pub(super) async fn close_endpoint_bounded(endpoint: Endpoint, timeout: Duration) {
    let _ = tokio::time::timeout(timeout, endpoint.close()).await;
}

pub(super) fn validate_receive_ticket_for_relay_mode(
    addr: &EndpointAddr,
    relay_mode: &RelayModeOption,
) -> anyhow::Result<bool> {
    match relay_mode {
        RelayModeOption::Custom(pinned) => {
            let pinned_key = pinned
                .signature_canonical()
                .ok_or_else(|| anyhow::anyhow!("Invalid custom Iroh relay URL."))?;
            let ticket_relays: Vec<_> = addr.relay_urls().collect();
            if ticket_relays.is_empty() && addr.ip_addrs().count() == 0 {
                anyhow::bail!(
                    "This Sendme ticket has no relay or direct address, and custom Iroh relay is enabled so public n0 DNS lookup is disabled. Ask the sender for a ticket that includes your relay or direct addresses, or turn off custom Iroh relay in Settings -> Relays."
                );
            }
            for ticket_relay in ticket_relays {
                if ticket_relay.signature_canonical().as_deref() != Some(pinned_key.as_str()) {
                    anyhow::bail!(
                        "This Sendme ticket uses relay ({ticket_relay}), which does not match your custom Iroh relay ({pinned}). Turn off custom Iroh relay in Settings -> Relays to receive it."
                    );
                }
            }
            Ok(false)
        }
        RelayModeOption::Default | RelayModeOption::Disabled => {
            Ok(addr.relay_urls().count() == 0 && addr.ip_addrs().count() == 0)
        }
    }
}

pub(super) async fn bind_receive_endpoint(
    cfg: &EndpointBindConfig,
    use_n0_dns: bool,
    secret_key: SecretKey,
    allow_explicit_ports: bool,
) -> anyhow::Result<Endpoint> {
    let is_custom_relay = matches!(cfg.relay_mode, RelayModeOption::Custom(_));
    let mut builder = if is_custom_relay {
        // Avoid n0 DNS/pkarr lookup when pinned to a custom relay.
        Endpoint::builder(presets::Minimal)
    } else {
        Endpoint::builder(presets::N0)
    }
    .dns_resolver(super::network::build_resilient_dns_resolver())
    .alpns(vec![])
    .secret_key(secret_key)
    .relay_mode(cfg.relay_mode.clone().into());
    if use_n0_dns && !is_custom_relay {
        builder = builder.address_lookup(DnsAddressLookup::n0_dns());
    }
    if let Some(addr) = cfg.magic_ipv4_addr {
        if allow_explicit_ports || addr.port() == 0 {
            builder = builder.bind_addr(addr)?;
        }
    }
    if let Some(addr) = cfg.magic_ipv6_addr {
        if allow_explicit_ports || addr.port() == 0 {
            builder = builder.bind_addr(addr)?;
        }
    }
    Ok(builder.bind().await?)
}

/// Races direct+relay handshake against a fresh relay-only endpoint when asymmetric
/// direct paths stall the shared initial QUIC handshake on a relay-capable ticket.
pub(super) async fn connect_with_relay_fallback(
    primary_endpoint: Endpoint,
    addr: EndpointAddr,
    bind_cfg: &EndpointBindConfig,
    fallback_spec: Option<(EndpointAddr, Duration)>,
    backup_endpoint: std::sync::Arc<std::sync::Mutex<Option<Endpoint>>>,
) -> anyhow::Result<(iroh::endpoint::Connection, Endpoint, bool)> {
    let Some((relay_addr, grace)) = fallback_spec else {
        let conn = primary_endpoint
            .connect(addr.clone(), iroh_blobs::protocol::ALPN)
            .await
            .map_err(|e| format_connect_error(&addr, e))?;
        return Ok((conn, primary_endpoint, false));
    };

    let addr_for_ep1 = addr.clone();
    let ep1_connect = primary_endpoint.clone();
    let mut fut1 = Box::pin(async move {
        ep1_connect
            .connect(addr_for_ep1, iroh_blobs::protocol::ALPN)
            .await
    });
    let mut fut1_done = false;
    let mut fut1_err: Option<ConnectError> = None;

    tokio::select! {
        res1 = &mut fut1 => match res1 {
            Ok(conn) => return Ok((conn, primary_endpoint, false)),
            Err(e1) => {
                fut1_done = true;
                fut1_err = Some(e1);
            }
        },
        _ = tokio::time::sleep(grace) => {}
    }

    // Use a distinct identity for the fallback endpoint so its relay socket does
    // not evict primary_endpoint's connection on the same relay server.
    let ep2 = match bind_receive_endpoint(bind_cfg, false, SecretKey::generate(), false).await {
        Ok(ep) => ep,
        Err(bind_err) => {
            tracing::warn!("Relay-only fallback endpoint bind failed: {bind_err}");
            return if let Some(e1) = fut1_err {
                Err(format_connect_error(&addr, e1))
            } else {
                match fut1.await {
                    Ok(conn) => Ok((conn, primary_endpoint, false)),
                    Err(e1) => Err(format_connect_error(&addr, e1)),
                }
            };
        }
    };
    *backup_endpoint.lock().unwrap() = Some(ep2.clone());
    tracing::info!(
        "Direct+relay handshake pending after {:?}; starting relay-only fallback to {:?}",
        grace,
        relay_addr.relay_urls().collect::<Vec<_>>()
    );

    let relay_addr_for_ep2 = relay_addr.clone();
    let ep2_connect = ep2.clone();
    let mut fut2 = Box::pin(async move {
        ep2_connect
            .connect(relay_addr_for_ep2, iroh_blobs::protocol::ALPN)
            .await
    });
    let mut fut2_done = false;
    let mut fut2_err: Option<ConnectError> = None;

    loop {
        tokio::select! {
            res1 = &mut fut1, if !fut1_done => match res1 {
                Ok(conn) => {
                    if let Some(ep) = backup_endpoint.lock().unwrap().take() {
                        tokio::spawn(close_endpoint_bounded(ep, Duration::from_millis(450)));
                    }
                    return Ok((conn, primary_endpoint, false));
                }
                Err(e1) => {
                    fut1_done = true;
                    fut1_err = Some(e1);
                    if fut2_done {
                        let err = fut2_err
                            .map(|e2| format_connect_error(&relay_addr, e2))
                            .unwrap_or_else(|| anyhow::anyhow!("Connect failed"));
                        return Err(err);
                    }
                }
            },
            res2 = &mut fut2, if !fut2_done => match res2 {
                Ok(conn) => {
                    *backup_endpoint.lock().unwrap() = None;
                    return Ok((conn, ep2, true));
                }
                Err(e2) => {
                    tracing::warn!("Relay-only fallback connect failed: {e2}");
                    fut2_done = true;
                    fut2_err = Some(e2);
                    if let Some(ep) = backup_endpoint.lock().unwrap().take() {
                        tokio::spawn(close_endpoint_bounded(ep, Duration::from_millis(450)));
                    }
                    if fut1_done {
                        return Err(format_connect_error(
                            &addr,
                            fut1_err.expect("fut1_done implies fut1_err"),
                        ));
                    }
                }
            },
        }
    }
}

pub async fn download(
    ticket_str: String,
    options: ReceiveOptions,
    app_handle: AppHandle,
) -> anyhow::Result<ReceiveResult> {
    let cancel = options.cancel.clone();
    anyhow::ensure!(
        !cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)),
        "Operation cancelled"
    );
    let ticket = BlobTicket::from_str(&ticket_str)?;

    let addr = ticket.addr().clone();

    let use_n0_dns = validate_receive_ticket_for_relay_mode(&addr, &options.relay_mode)?;

    let secret_key = get_or_create_secret()?;
    let bind_cfg = EndpointBindConfig {
        relay_mode: options.relay_mode.clone(),
        magic_ipv4_addr: options.magic_ipv4_addr,
        magic_ipv6_addr: options.magic_ipv6_addr,
    };

    let verification_deadline = options.verification_deadline;
    let verification_idle =
        verification_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
    let endpoint = before_verification_idle(
        verification_idle,
        bind_receive_endpoint(&bind_cfg, use_n0_dns, secret_key, true),
    )
    .await??;
    let active_endpoint = std::sync::Arc::new(std::sync::Mutex::new(Some((
        endpoint.clone(),
        super::network::watch_endpoint(endpoint.clone()),
    ))));
    let active_endpoint_fut = std::sync::Arc::clone(&active_endpoint);
    let backup_endpoint = std::sync::Arc::new(std::sync::Mutex::new(None));
    let backup_endpoint_fut = std::sync::Arc::clone(&backup_endpoint);

    // Open or fall back to OS temp on Desktop if the chosen folder cannot host the store.
    let output_dir_base = options.output_dir.clone().unwrap_or_else(|| {
        dirs::download_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir)
    });
    let dir_name = format!(".sendme-recv-{}", ticket.hash().to_hex());
    let mut opened = super::storage::open_recv_store(&dir_name, options.blob_dir.as_deref()).await?;
    let local = match opened.store.remote().local(ticket.hash_and_format()).await {
        Ok(local) => local,
        Err(err) => {
            tracing::warn!(
                "Removing poisoned receive cache at {}: {err:#}",
                opened.store_dir.display()
            );
            let super::storage::OpenedRecvStore { store: poisoned_store, store_dir: poisoned_dir, .. } = opened;
            let _ = poisoned_store.shutdown().await;
            drop(poisoned_store);
            super::storage::remove_dir_with_retries(&poisoned_dir).await;
            opened = super::storage::open_recv_store(&dir_name, options.blob_dir.as_deref()).await?;
            match opened.store.remote().local(ticket.hash_and_format()).await {
                Ok(local) => local,
                Err(err) => {
                    let _ = opened.store.shutdown().await;
                    return Err(err.into());
                }
            }
        }
    };
    let iroh_data_dir = opened.store_dir;
    let blob_base = opened.blob_base;
    let zero_copy_move = super::storage::same_storage_volume(&blob_base, &output_dir_base);
    let db = opened.store;
    let db2 = db.clone();
    let moved_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let moved_out_inner = moved_out.clone();
    let iroh_data_dir_inner = iroh_data_dir.clone();
    let blob_base_check = blob_base.clone();
    let output_dir_base_inner = output_dir_base.clone();

    let cancelled = async {
        let Some(flag) = cancel.as_ref() else {
            return std::future::pending().await;
        };
        while !flag.load(std::sync::atomic::Ordering::Relaxed) {
            // 100 ms poll: cancel latency is irrelevant next to transfer
            // timescales; 25 ms meant 40 wakeups/s for a whole transfer.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };

    let storage_check = options.storage_check.clone();

    let (outcome, moved) = {
        let outcome: anyhow::Result<(u64, u64, Stats, PathBuf, bool)> = {
            let fut = async move {
            let hash_and_format = ticket.hash_and_format();

        let (stats, total_files, payload_size, checked_storage) = if !local.is_complete() {
            // Emit receive-started event
            emit_event(&app_handle, "receive-started");
            tracing::info!(
                "Sendme receive connecting to {} relays={:?} direct={:?}",
                addr.id,
                addr.relay_urls().collect::<Vec<_>>(),
                addr.ip_addrs().collect::<Vec<_>>()
            );

            let mut peer_status_task = n0_future::task::AbortOnDropHandle::new(tokio::spawn(
                super::peer_status::exchange_peer_vpn(
                    endpoint.clone(),
                    addr.clone(),
                    options.local_vpn,
                    app_handle.clone(),
                ),
            ));

            let fallback_spec = relay_fallback_grace(&addr, &bind_cfg.relay_mode, verification_idle);
            let (connection, active_ep, used_relay_fallback) = before_verification_idle(
                verification_idle,
                connect_with_relay_fallback(
                    endpoint.clone(),
                    addr.clone(),
                    &bind_cfg,
                    fallback_spec.clone(),
                    backup_endpoint_fut,
                ),
            )
            .await??;
            if used_relay_fallback {
                if let Some((relay_addr, _)) = fallback_spec {
                    let prev = {
                        let mut guard = active_endpoint_fut.lock().unwrap();
                        let net = super::network::watch_endpoint(active_ep.clone());
                        guard.replace((active_ep.clone(), net))
                    };
                    if let Some((prev_ep, prev_net)) = prev {
                        drop(prev_net);
                        tokio::spawn(close_endpoint_bounded(prev_ep, Duration::from_millis(450)));
                    }
                    peer_status_task = n0_future::task::AbortOnDropHandle::new(tokio::spawn(
                        super::peer_status::exchange_peer_vpn(
                            active_ep,
                            relay_addr,
                            options.local_vpn,
                            app_handle.clone(),
                        ),
                    ));
                }
            }

            emit_event(&app_handle, "receive-reading-metadata");

            // Follow the selected data path, as upstream Sendme does. A ticket's
            // relay address alone does not tell us how the payload is travelling.
            // Abort the watcher when this download finishes or is cancelled.
            let _route_watcher = n0_future::task::AbortOnDropHandle::new(tokio::spawn({
                let connection = connection.clone();
                let app_handle = app_handle.clone();
                async move {
                    let mut paths = connection.paths_stream();
                    let mut last = None;
                    let mut last_topology: Option<Vec<(String, bool, bool)>> = None;
                    while let Some(list) = paths.next().await {
                        // Coalesce on topology (remote, selected, route) so 1 ms RTT jitter
                        // does not repeatedly serialize and emit identical path updates.
                        let topology = super::network::path_topology_key(&list);
                        if last_topology.as_ref() != Some(&topology) {
                            let paths_json = super::network::describe_paths(&list).to_string();
                            emit_event_with_payload(&app_handle, "receive-paths", &paths_json);
                            last_topology = Some(topology);
                        }
                        let selected = (&list)
                            .into_iter()
                            .find(|path| path.is_selected())
                            .map(|path| path.is_relay());
                        if selected != last {
                            emit_event_with_payload(
                                &app_handle,
                                "receive-route",
                                match selected {
                                    Some(true) => "relay",
                                    Some(false) => "direct",
                                    None => "unknown",
                                },
                            );
                            last = selected;
                        }
                    }
                }
            }));

            let metadata_idle = metadata_verification_idle(verification_idle);
            let sizes_result = before_verification_idle(
                metadata_idle,
                get_hash_seq_and_sizes(&connection, &hash_and_format.hash, 1024 * 1024 * 32, None),
            ).await?;

            let (_hash_seq, sizes) = match sizes_result {
                Ok((hash_seq, sizes)) => (hash_seq, sizes),
                Err(e) => {
                    tracing::error!("Failed to get sizes: {:?}", e);
                    tracing::error!("Error type: {}", std::any::type_name_of_val(&e));
                    return Err(download_error(e));
                }
            };
            let _total_size = sizes.iter().copied().sum::<u64>();
            // For payload size, we want the actual file data size
            // The sizes array contains: [collection_size, file1_size, file2_size, ...]
            // We skip the first element (collection metadata) but include all file sizes
            let payload_size = sizes.iter().skip(1).copied().sum::<u64>();
            let total_files = (sizes.len().saturating_sub(1)) as u64;

            // Calculate how much we already successfully downloaded in previous attempts
            let local_size = local.local_bytes();

            if let Some(check) = storage_check.0.as_ref() {
                check(&StorageCheckInfo {
                    payload_size,
                    local_bytes: local_size,
                    blob_dir: blob_base_check.clone(),
                    zero_copy_move,
                })
                .map_err(anyhow::Error::new)?;
            }

            // Emit initial progress event right away with our resumed progress
            emit_progress_event(&app_handle, local_size.min(payload_size), payload_size, 0.0);

            let get = db.remote().execute_get(connection.clone(), local.missing());
            let mut stats = Stats::default();
            let mut stream = get.stream();
            let mut last_progress_emit = Instant::now();
            let mut current_offset = 0;
            let mut rate = super::live_rate::LiveRate::new(0, Instant::now());
            let mut download_completed = false;

            while let Some(item) = stream.next().await {
                match item {
                    GetProgressItem::Progress(offset) => {
                        current_offset = offset;
                        let now = Instant::now();
                        let speed_bps = rate.observe(offset, now);
                        if last_progress_emit.elapsed() >= Duration::from_millis(100) {
                            last_progress_emit = now;

                            emit_progress_event(
                                &app_handle,
                                (local_size + offset).min(payload_size),
                                payload_size,
                                speed_bps,
                            );
                        }
                    }
                    GetProgressItem::Done(value) => {
                        stats = value;
                        download_completed = true;

                        // Emit final progress event
                        let speed_bps = rate.observe(current_offset, Instant::now());
                        emit_progress_event(&app_handle, payload_size, payload_size, speed_bps);

                        break;
                    }
                    GetProgressItem::Error(cause) => {
                        tracing::error!("Download error: {:?}", cause);
                        return Err(download_error(cause));
                    }
                }
            }

            if !download_completed {
                anyhow::bail!(
                    "Download stream ended before completion - sender may have disconnected"
                );
            }

            // A successful, verified GET may close before the sender sees
            // the final transport ACK. Confirm that the payload arrived.
            connection.close(super::sender_protocol::PAYLOAD_RECEIVED, b"payload received");
            let _ = tokio::time::timeout(Duration::from_millis(150), peer_status_task).await;
            (stats, total_files, payload_size, true)
        } else {
            let total_files = local.children().unwrap_or(0).saturating_sub(1);
            let payload_bytes = 0; // todo local.sizes().skip(2).map(Option::unwrap).sum::<u64>();

            // Emit events for already complete data
            emit_event(&app_handle, "receive-started");

            (Stats::default(), total_files, payload_bytes, false)
        };

        let collection = wrap_unwrapped_collection(
            db.as_ref(), Collection::load(hash_and_format.hash, db.as_ref()).await?,
        ).await?;
        
        // If we skipped download (blobs were already complete), calculate the real payload size now
        let mut final_payload_size = payload_size;
        if payload_size == 0 && !collection.is_empty() {
            final_payload_size = collection_payload_size(db.as_ref(), &collection).await;
        }
        if !checked_storage {
            if let Some(check) = storage_check.0.as_ref() {
                check(&StorageCheckInfo {
                    payload_size: final_payload_size,
                    local_bytes: final_payload_size,
                    blob_dir: blob_base_check.clone(),
                    zero_copy_move,
                })
                .map_err(anyhow::Error::new)?;
            }
        }

        if payload_size == 0 && final_payload_size > 0 {
             // We are already at 100% for the download phase
             emit_progress_event(&app_handle, final_payload_size, final_payload_size, 0.0);
        }

        // Extract file names from collection and emit them BEFORE export
        // This allows the UI to show file names during the export phase
        let mut file_names: Vec<String> = Vec::new();
        for (name, _hash) in collection.iter() {
            file_names.push(name.to_string());
        }

        // Emit file names information
        if !file_names.is_empty() {
            let file_names_json =
                serde_json::to_string(&file_names).unwrap_or_else(|_| "[]".to_string());
            emit_event_with_payload(&app_handle, "receive-file-names", &file_names_json);
        }

        // Determine output directory
        let output_dir_base = &output_dir_base_inner;

        // 1. Calculate Content Hash (Collection Hash)
        // We use the ticket's data hash as the unique signature for this specific payload.
        let content_hash = ticket.hash().to_hex().to_string();

        // 2. Resolve destination with smart incrementing logic
        let mut final_output_dir = output_dir_base.to_path_buf();
        let use_signature = uses_export_signature(&collection);
        let wrapped = collection_root(&collection).is_some();
        if let Some(dir_component) = collection_root(&collection) {
            validate_path_component(dir_component)?;
            
            let mut attempt = 1;
            loop {
                let name = if attempt == 1 {
                    dir_component.to_string()
                } else {
                    format!("{}_{}", attempt - 1, dir_component)
                };
                
                let check_path = output_dir_base.join(&name);
                if tokio::fs::symlink_metadata(&check_path).await.is_err() {
                    final_output_dir = check_path;
                    break;
                }
                
                // If it exists, check for our databeam_hash.txt signature.
                // The marker is sender-plantable plaintext, so never delete
                // on its authority: move the old folder aside (preserving
                // its contents) and export fresh into place.
                let signature_path = check_path.join("databeam_hash.txt");
                if let Some(existing_hash) = read_signature_marker(&signature_path).await {
                    if existing_hash.trim() == content_hash
                        && move_aside_for_overwrite(&check_path).await
                    {
                        final_output_dir = check_path;
                        break;
                    }
                }
                
                // No match or no signature, try next increment
                attempt += 1;
                if attempt > 100 { anyhow::bail!("Too many conflicting versions at destination"); }
            }
        }

        emit_event(&app_handle, "receive-export-started");
        let export_mode = if zero_copy_move {
            ExportMode::TryReference
        } else {
            ExportMode::Copy
        };
        if export_mode == ExportMode::TryReference {
            let marker = iroh_data_dir_inner.join(super::storage::EXPORT_MOVED_MARKER);
            let _ = tokio::fs::write(&marker, b"moving").await;
            moved_out_inner.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let allow_overwrite = options.overwrite || collection_root(&collection).is_some();
        export(&db, collection, &final_output_dir, &app_handle, &content_hash, allow_overwrite, export_mode).await?;

        // Remove the smart-overwrite signature file now that export is finished
        if use_signature {
            let signature_path = final_output_dir.join("databeam_hash.txt");
            let _ = tokio::fs::remove_file(&signature_path).await;
        }

        // Emit completion event AFTER everything is done
        emit_receive_output(&app_handle, &final_output_dir, wrapped);
        emit_event(&app_handle, "receive-completed");

            anyhow::Ok((total_files, payload_size, stats, final_output_dir, wrapped))
            };

            select! {
                biased;
                _ = cancelled => Err(anyhow::anyhow!("Operation cancelled")),
                x = fut => match x {
                    Ok(x) => Ok(x),
                    Err(e) => {
                        tracing::error!("Download operation failed: {}", e);
                        if verification_deadline.is_some() && e.is::<SenderUnavailable>() {
                            Err(anyhow::Error::msg(TICKET_VERIFICATION_GUIDANCE).context(SenderUnavailable))
                        } else {
                            Err(e.context("Sendme receive failed"))
                        }
                    }
                },
                _ = tokio::signal::ctrl_c() => {
                    tracing::warn!("Operation cancelled by user");
                    Err(anyhow::anyhow!("Operation cancelled"))
                }
            }
        };
        let active = active_endpoint.lock().unwrap().take();
        let backup = backup_endpoint.lock().unwrap().take();
        if let Some((endpoint_close, network_handle)) = active {
            drop(network_handle);
            // Bound close on both success and error paths so completed receives
            // do not stall waiting for QUIC close ACKs over a slow relay.
            close_endpoint_bounded(endpoint_close, Duration::from_millis(450)).await;
        }
        if let Some(ep) = backup {
            close_endpoint_bounded(ep, Duration::from_millis(450)).await;
        }
        (outcome, moved_out.load(std::sync::atomic::Ordering::SeqCst))
    };

    let shutdown_res = db2.shutdown().await;
    drop(db2);
    match outcome {
        Ok((total_files, payload_size, _stats, output_dir, wrapped)) => {
            shutdown_res?;
            if zero_copy_move {
                let _ = tokio::fs::remove_file(
                    iroh_data_dir.join(super::storage::EXPORT_MOVED_MARKER),
                )
                .await;
            }
            Ok(ReceiveResult {
                message: format!("Downloaded {} files, {} bytes", total_files, payload_size),
                file_path: output_dir,
                wrapped,
            })
        }
        Err(err) => {
            if let Err(shutdown_err) = shutdown_res {
                if err.to_string() == "Operation cancelled" {
                    return Err(anyhow::Error::new(shutdown_err).context("Save partial download before cancellation"));
                }
                return Err(shutdown_err.into());
            }
            if moved {
                super::storage::remove_dir_with_retries(&iroh_data_dir).await;
            }
            Err(err)
        }
    }
}

// GUI senders share a common wrapper directory; CLI collections can contain
// plain filenames or a mixture of top-level files and nested directories.
fn collection_root(collection: &Collection) -> Option<&str> {
    let (first, _) = collection.iter().next()?;
    let (root, _) = first.split_once('/')?;
    collection.iter().all(|(name, _)| name.split_once('/').is_some_and(|(part, _)| part == root))
        .then_some(root)
}

async fn collection_payload_size(db: &Store, collection: &Collection) -> u64 {
    let mut sum = 0u64;
    for (name, hash) in collection.iter() {
        if name == super::directories::NAME {
            continue;
        }
        if let Ok(BlobStatus::Complete { size }) = db.status(*hash).await {
            sum = sum.saturating_add(size);
        }
    }
    sum
}

async fn wrap_unwrapped_collection(db: &Store, collection: Collection) -> anyhow::Result<Collection> {
    if collection.is_empty() || collection_root(&collection).is_some() {
        return Ok(collection);
    }

    // Match the GUI sender's wrapper naming: largest top-level item, then
    // _and_more for multiple items and _databeam. Equal sizes keep their order.
    let mut items: Vec<(&str, u64)> = Vec::new();
    let mut indices = std::collections::HashMap::new();
    for (name, hash) in collection.iter() {
        let top = name.split('/').next().unwrap();
        let size = match db.status(*hash).await? {
            iroh_blobs::api::blobs::BlobStatus::Complete { size } => size,
            _ => anyhow::bail!("Cannot wrap an incomplete received file: {name}"),
        };
        let index = *indices.entry(top).or_insert_with(|| {
            items.push((top, 0));
            items.len() - 1
        });
        items[index].1 = items[index].1.saturating_add(size);
    }
    let (mut largest, mut largest_size) = items[0];
    for &(name, size) in &items[1..] {
        if size > largest_size {
            largest = name;
            largest_size = size;
        }
    }
    let mut wrapper: String = largest.chars().take(20).collect();
    if items.len() > 1 {
        wrapper.push_str("_and_more");
    }
    wrapper.push_str("_databeam");

    // Change export names only, preserving the stored collection, verified
    // blob hashes, ticket and cache identity supplied by the sender.
    Ok(collection.iter().map(|(name, hash)| (format!("{wrapper}/{name}"), *hash)).collect())
}

async fn read_signature_marker(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() || meta.len() > 256 {
            return None;
        }
        let mut buf = String::new();
        std::fs::File::open(&path).ok()?.take(256).read_to_string(&mut buf).ok()?;
        Some(buf)
    })
    .await
    .ok()
    .flatten()
}

/// Move an existing destination folder aside instead of deleting it.
///
/// The matching `databeam_hash.txt` marker is unauthenticated plaintext: a
/// sender can plant that filename (with the next payload's hash as contents)
/// inside a first payload, and a second payload with the same root name
/// would then match and recursively delete the folder — including anything
/// the user added meanwhile. Renaming preserves the previous contents under
/// a visible sibling name and never destroys data on marker authority alone.
async fn move_aside_for_overwrite(check_path: &Path) -> bool {
    let Some(parent) = check_path.parent() else { return false };
    let Some(name) = check_path.file_name().and_then(|n| n.to_str()) else { return false };
    for suffix in 1..=100u32 {
        let aside = parent.join(format!(".databeam-replaced-{suffix}-{name}"));
        if tokio::fs::symlink_metadata(&aside).await.is_ok() {
            continue;
        }
        match tokio::fs::rename(check_path, &aside).await {
            Ok(()) => {
                tracing::warn!(
                    "Moved previous {} aside to {} for smart overwrite",
                    check_path.display(),
                    aside.display()
                );
                return true;
            }
            Err(e) => {
                tracing::error!("Failed to move {} aside: {e}", check_path.display());
                return false;
            }
        }
    }
    false
}

fn uses_export_signature(collection: &Collection) -> bool {
    let Some(root) = collection_root(collection) else { return false };
    let reserved = format!("{root}/databeam_hash.txt");
    !collection.iter().any(|(name, _)| name == &reserved)
}

async fn export(
    db: &Store,
    collection: Collection,
    output_dir: &Path,
    app_handle: &AppHandle,
    content_hash: &str,
    overwrite: bool,
    mode: ExportMode,
) -> anyhow::Result<()> {
    // Ensure the output directory exists
    tokio::fs::create_dir_all(output_dir).await?;

    // Write the signature hash BEFORE starting the export loop
    // This serves as the 'Smart Overwrite' fingerprint
    let root = collection_root(&collection);
    let signature_path = output_dir.join("databeam_hash.txt");
    if uses_export_signature(&collection) {
        if let Err(e) = tokio::fs::write(&signature_path, content_hash.as_bytes()).await {
            tracing::error!("Failed to write smart-overwrite signature to {}: {}", signature_path.display(), e);
        } else {
            tracing::info!("Wrote smart-overwrite signature to {}", signature_path.display());
        }
    }

    for (_i, (name, hash)) in collection.iter().enumerate() {
        let relative = if root.is_some() {
            name.split_once('/').unwrap().1
        } else {
            name.as_str()
        };
        if root.is_some() && relative == super::directories::NAME {
            // Validate every path before creating any directories. get_export_path
            // applies the same traversal protection as ordinary collection entries.
            anyhow::ensure!(matches!(db.status(*hash).await?, BlobStatus::Complete { size } if size <= super::directories::MAX_BYTES as u64), "directory metadata is incomplete or too large");
            let bytes = db.get_bytes(*hash).await?;
            let directories = super::directories::decode(&bytes)?;
            let targets = directories.iter().map(|name| get_export_path(output_dir, name)).collect::<anyhow::Result<Vec<_>>>()?;
            for target in targets { tokio::fs::create_dir_all(target).await?; }
            continue;
        }
        let target = get_export_path(output_dir, relative)?;
        if target.is_dir() {
            anyhow::bail!("Cannot export {name}: {} is a directory; choose a different receive folder", target.display());
        }
        if target.exists() && !overwrite {
            anyhow::bail!("File already exists: {}", target.display());
        }
        export_file_with_retries(db, *hash, &target, name, mode, app_handle).await?;
    }

    Ok(())
}

async fn export_blob_once(
    db: &Store,
    hash: iroh_blobs::Hash,
    target: &Path,
    mode: ExportMode,
    app_handle: &AppHandle,
) -> anyhow::Result<()> {
    let mut stream = db
        .export_with_opts(ExportOptions {
            hash,
            target: target.to_path_buf(),
            mode,
        })
        .stream()
        .await;
    let mut current_size = 0u64;
    let mut last_log_offset = 0u64;
    while let Some(item) = stream.next().await {
        match item {
            ExportProgressItem::Size(size) => {
                current_size = size;
            }
            ExportProgressItem::CopyProgress(offset) => {
                if offset.saturating_sub(last_log_offset) > 1_000_000 {
                    last_log_offset = offset;
                    let payload = format!("{}:{}", offset, current_size);
                    emit_event_with_payload(app_handle, "receive-export-progress", &payload);
                }
            }
            ExportProgressItem::Done => {
                if current_size > 0 {
                    let payload = format!("{}:{}", current_size, current_size);
                    emit_event_with_payload(app_handle, "receive-export-progress", &payload);
                }
                return Ok(());
            }
            ExportProgressItem::Error(cause) => {
                return Err(anyhow::Error::new(cause));
            }
        }
    }
    anyhow::bail!("Export stream ended before completion")
}

fn is_retryable_export_err(err: &anyhow::Error) -> bool {
    #[cfg(windows)]
    {
        for cause in err.chain() {
            if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
                if matches!(io_err.raw_os_error(), Some(2 | 3 | 32)) {
                    return true;
                }
            }
        }
        let lower = format!("{err:#}").to_lowercase();
        for code in ["2", "3", "32"] {
            let needle = format!("os error {code}");
            if let Some(idx) = lower.find(&needle) {
                let after = lower.as_bytes().get(idx + needle.len());
                if !after.is_some_and(|b| b.is_ascii_digit()) {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        err.chain().any(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::Interrupted)
        })
    }
}

async fn export_file_with_mode(
    db: &Store,
    hash: iroh_blobs::Hash,
    target: &Path,
    name: &str,
    mode: ExportMode,
    app_handle: &AppHandle,
) -> anyhow::Result<()> {
    const MAX_ATTEMPTS: u32 = 5;
    for attempt in 1..=MAX_ATTEMPTS {
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        match export_blob_once(db, hash, target, mode, app_handle).await {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = attempt < MAX_ATTEMPTS && is_retryable_export_err(&err);
                if retryable {
                    // Never delete `target` after a failed TryReference move: iroh-blobs
                    // renames the owned blob before updating metadata, so target may be
                    // the only surviving copy of the payload.
                    if mode == ExportMode::Copy {
                        let _ = tokio::fs::remove_file(target).await;
                    }
                    tokio::time::sleep(Duration::from_millis(250 * attempt as u64)).await;
                    continue;
                }
                return Err(err.context(format!("Export {name} to {}", target.display())));
            }
        }
    }
    unreachable!("loop returns on Ok or non-retryable/final Err")
}

async fn export_file_with_retries(
    db: &Store,
    hash: iroh_blobs::Hash,
    target: &Path,
    name: &str,
    mode: ExportMode,
    app_handle: &AppHandle,
) -> anyhow::Result<()> {
    if mode == ExportMode::TryReference {
        match export_file_with_mode(db, hash, target, name, ExportMode::TryReference, app_handle).await {
            Ok(()) => return Ok(()),
            Err(err) => {
                tracing::warn!("Move export failed for {name}, falling back to copy: {err:#}");
                // Do not unlink `target` here; if rename succeeded before metadata commit
                // failed, `target` is the only surviving copy. Copy will only proceed if
                // the owned source blob is still intact.
            }
        }
    }
    export_file_with_mode(db, hash, target, name, ExportMode::Copy, app_handle).await
}

fn get_export_path(root: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let parts = name.split('/');
    let mut path = root.to_path_buf();
    for part in parts {
        validate_path_component(part)?;
        path.push(part);
    }
    #[cfg(windows)]
    {
        path = to_windows_extended_path(path);
    }
    Ok(path)
}

#[cfg(windows)]
fn to_windows_extended_path(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy().to_string();
    if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") {
        return path;
    }
    if let Some(unc_tail) = raw.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{}", unc_tail));
    }
    if path.is_absolute() {
        return PathBuf::from(format!(r"\\?\{}", raw));
    }
    path
}

pub(super) fn validate_path_component(component: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!component.is_empty(), "empty path component");
    anyhow::ensure!(!component.contains('/'), "contains /");
    anyhow::ensure!(!component.contains('\\'), "contains \\");
    anyhow::ensure!(!component.contains(':'), "contains colon");
    anyhow::ensure!(component != "..", "parent directory traversal");
    anyhow::ensure!(component != ".", "current directory reference");
    anyhow::ensure!(!component.contains('\0'), "contains null byte");
    // Windows reserved device names (CON, PRN, AUX, NUL, COM1-9, LPT1-9),
    // matched against the stem before the first dot, and trailing dots/spaces
    // (which Windows strips silently) are rejected up front instead of
    // failing oddly at export time under \\?\ extended paths.
    anyhow::ensure!(
        !component.ends_with('.') && !component.ends_with(' '),
        "trailing dot or space"
    );
    let stem = component.split('.').next().unwrap_or(component);
    let reserved = matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    anyhow::ensure!(!reserved, "reserved device name");
    Ok(())
}

/// Checks if all blobs for the given ticket hash are already in the local iroh-blobs store.
/// If yes, runs the export directly to `output_dir` without any network connection (no Croc, no Sendme).
/// Returns `Ok(true)` if export succeeded from local blobs.
/// Returns `Ok(false)` if blobs are incomplete and a full receive is needed.
/// Returns `Err` if something went wrong during the local export itself.
pub async fn check_and_export_local(
    ticket_str: &str,
    output_dir: Option<PathBuf>,
    app_handle: AppHandle,
) -> anyhow::Result<bool> {
    check_and_export_local_in(ticket_str, output_dir, app_handle, None, false, None).await
}

pub fn cleanup_sendme_receive_artifacts_for_ticket(ticket_str: &str) {
    cleanup_sendme_receive_artifacts_for_ticket_in(ticket_str, None)
}

pub fn cleanup_sendme_receive_artifacts_for_ticket_in(
    ticket_str: &str,
    blob_dir: Option<PathBuf>,
) {
    if let Ok(ticket) = BlobTicket::from_str(ticket_str) {
        let dir_name = format!(".sendme-recv-{}", ticket.hash().to_hex());
        let mut candidates = Vec::new();
        if let Some(base) = blob_dir {
            candidates.push(base.join(&dir_name));
        }
        let temp_candidate = std::env::temp_dir().join(&dir_name);
        if !candidates.contains(&temp_candidate) {
            candidates.push(temp_candidate);
        }
        for candidate in candidates {
            if candidate.exists() {
                super::storage::remove_dir_sync_with_retries(&candidate);
            }
        }
    }
}

pub fn ticket_to_hex_hash(ticket_str: &str) -> Option<String> {
    BlobTicket::from_str(ticket_str).ok().map(|t| t.hash().to_hex())
}


/// Same as `check_and_export_local` but also checks `extra_blob_dir` if the default
/// temp-dir location doesn't have the blobs (e.g., user configured a custom blob dir).
pub async fn check_and_export_local_in(
    ticket_str: &str,
    output_dir: Option<PathBuf>,
    app_handle: AppHandle,
    blob_dir: Option<PathBuf>,
    overwrite: bool,
    cancel_token: Option<tokio::sync::oneshot::Receiver<()>>,
) -> anyhow::Result<bool> {
    check_and_export_local_in_with_check(
        ticket_str,
        output_dir,
        app_handle,
        blob_dir,
        overwrite,
        cancel_token,
        StorageCheck::default(),
    )
    .await
}

pub async fn check_and_export_local_in_with_check(
    ticket_str: &str,
    output_dir: Option<PathBuf>,
    app_handle: AppHandle,
    blob_dir: Option<PathBuf>,
    overwrite: bool,
    cancel_token: Option<tokio::sync::oneshot::Receiver<()>>,
    storage_check: StorageCheck,
) -> anyhow::Result<bool> {
    let ticket = match BlobTicket::from_str(ticket_str) {
        Ok(t) => t,
        Err(_) => return Ok(false), // malformed ticket, need full receive
    };

    let dir_name = format!(".sendme-recv-{}", ticket.hash().to_hex());
    // Check both the user-specified blob dir and the default temp dir.
    let candidates: Vec<PathBuf> = {
        let mut v = Vec::new();
        if let Some(ref bd) = blob_dir {
            v.push(bd.join(&dir_name));
        }
        let temp_candidate = std::env::temp_dir().join(&dir_name);
        if !v.contains(&temp_candidate) {
            v.push(temp_candidate);
        }
        v
    };
    let mut iroh_data_dir = None;
    for candidate in candidates {
        if candidate.join(super::storage::EXPORT_MOVED_MARKER).exists() {
            super::storage::remove_dir_with_retries(&candidate).await;
            continue;
        }
        if candidate.exists() {
            iroh_data_dir = Some(candidate);
            break;
        }
    }
    let Some(iroh_data_dir) = iroh_data_dir else {
        return Ok(false);
    };

    let db = match super::storage::open_store_checked(&iroh_data_dir).await {
        Ok(db) => db,
        Err(_) => return Ok(false),
    };

    let hash_and_format = ticket.hash_and_format();
    let local = match db.remote().local(hash_and_format).await {
        Ok(local) => local,
        Err(_) => {
            tracing::warn!(
                "Removing poisoned local receive cache at {}",
                iroh_data_dir.display()
            );
            let _ = db.shutdown().await;
            drop(db);
            super::storage::remove_dir_with_retries(&iroh_data_dir).await;
            return Ok(false);
        }
    };

    if !local.is_complete() {
        let _ = db.shutdown().await;
        return Ok(false); // partial download, need to reconnect to sender
    }

    // All blobs are local — run export directly, no network needed
    let output_dir = output_dir.unwrap_or_else(|| {
        dirs::download_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(std::env::temp_dir)
    });
    let actual_blob_base = iroh_data_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let zero_copy_move = super::storage::same_storage_volume(&actual_blob_base, &output_dir);

    // Load collection from local store (always shut down `db` on early errors)
    let raw_collection = match Collection::load(hash_and_format.hash, db.as_ref()).await {
        Ok(c) => c,
        Err(err) => {
            let _ = db.shutdown().await;
            return Err(err.into());
        }
    };
    let collection = match wrap_unwrapped_collection(db.as_ref(), raw_collection).await {
        Ok(c) => c,
        Err(err) => {
            let _ = db.shutdown().await;
            return Err(err);
        }
    };

    if let Some(check) = storage_check.0.as_ref() {
        let payload_size = collection_payload_size(db.as_ref(), &collection).await;
        if let Err(err) = check(&StorageCheckInfo {
            payload_size,
            local_bytes: payload_size,
            blob_dir: actual_blob_base,
            zero_copy_move,
        }) {
            let _ = db.shutdown().await;
            return Err(anyhow::Error::new(err));
        }
    }

    // Emit file names
    let mut file_names: Vec<String> = Vec::new();
    for (name, _hash) in collection.iter() {
        file_names.push(name.to_string());
    }
    if !file_names.is_empty() {
        let json = serde_json::to_string(&file_names).unwrap_or_else(|_| "[]".to_string());
        emit_event_with_payload(&app_handle, "receive-file-names", &json);
    }

    // Use exact same smart resolution logic as the download path
    let content_hash = ticket.hash().to_hex().to_string();
    let mut final_output_dir = output_dir.to_path_buf();
    
    let use_signature = uses_export_signature(&collection);
    if let Some(dir_component) = collection_root(&collection) {
        if let Err(err) = validate_path_component(dir_component) {
            let _ = db.shutdown().await;
            return Err(err);
        }
        
        let mut attempt = 1;
        loop {
            let name = if attempt == 1 {
                dir_component.to_string()
            } else {
                format!("{}_{}", attempt - 1, dir_component)
            };
            
            let check_path = output_dir.join(&name);
            if tokio::fs::symlink_metadata(&check_path).await.is_err() {
                final_output_dir = check_path;
                break;
            }
            
            let signature_path = check_path.join("databeam_hash.txt");
            if let Some(existing_hash) = read_signature_marker(&signature_path).await {
                if existing_hash.trim() == content_hash
                    && move_aside_for_overwrite(&check_path).await
                {
                    final_output_dir = check_path;
                    break;
                }
            }
            attempt += 1;
            if attempt > 100 {
                let _ = db.shutdown().await;
                anyhow::bail!("Too many conflicting versions");
            }
        }
    }

    emit_event(&app_handle, "receive-started");
    emit_event(&app_handle, "receive-export-started");
    let wrapped = collection_root(&collection).is_some();
    let allow_overwrite = overwrite || wrapped;
    let export_mode = if zero_copy_move {
        ExportMode::TryReference
    } else {
        ExportMode::Copy
    };
    let mut moved_out = false;
    if export_mode == ExportMode::TryReference {
        let _ = tokio::fs::write(
            iroh_data_dir.join(super::storage::EXPORT_MOVED_MARKER),
            b"moving",
        )
        .await;
        moved_out = true;
    }

    let export_res = {
        let export_fut = export(
            &db,
            collection,
            &final_output_dir,
            &app_handle,
            &content_hash,
            allow_overwrite,
            export_mode,
        );
        if let Some(mut cancel_rx) = cancel_token {
            tokio::select! {
                res = export_fut => res,
                _ = &mut cancel_rx => {
                    tracing::warn!("Local export cancelled by token");
                    Err(anyhow::anyhow!("Operation cancelled"))
                }
            }
        } else {
            export_fut.await
        }
    };

    // Release database handles before removing or preserving the store directory.
    let shutdown_res = db.shutdown().await;
    drop(db);

    if let Err(err) = export_res {
        if moved_out {
            super::storage::remove_dir_with_retries(&iroh_data_dir).await;
        }
        return Err(err);
    }
    shutdown_res?;

    // Remove the smart-overwrite signature file before signaling completion
    // so downstream publishers never expose the temporary marker file.
    if use_signature {
        let signature_path = final_output_dir.join("databeam_hash.txt");
        let _ = tokio::fs::remove_file(&signature_path).await;
    }

    emit_receive_output(&app_handle, &final_output_dir, wrapped);
    emit_event(&app_handle, "receive-completed");

    // Clean up the temporary blob store after successful local export
    if let Ok(ticket) = BlobTicket::from_str(ticket_str) {
        let expected_dir = format!(".sendme-recv-{}", ticket.hash().to_hex());
        let mut cleanup_targets = Vec::new();
        cleanup_targets.push(std::env::temp_dir().join(&expected_dir));
        if let Some(base) = blob_dir {
            let custom_target = base.join(&expected_dir);
            if !cleanup_targets.contains(&custom_target) {
                cleanup_targets.push(custom_target);
            }
        }
        for target in cleanup_targets {
            super::storage::remove_dir_with_retries(&target).await;
        }
    }

    Ok(true)
}
/// Recursively calculates the allocated on-disk size of a directory without
/// following symlinks, clamped to logical length so sparse partial files never
/// overstate reclaimable space.
pub(super) fn calculate_dir_allocated_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.filter_map(|e| e.ok()) {
            let entry_path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                total = total.saturating_add(calculate_dir_allocated_size(&entry_path));
            } else {
                total = total.saturating_add(allocated_file_bytes(&entry_path, &meta));
            }
        }
    }
    total
}

#[cfg(unix)]
fn allocated_file_bytes(_path: &std::path::Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512).min(meta.len())
}

#[cfg(windows)]
fn allocated_file_bytes(path: &std::path::Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    const INVALID_FILE_SIZE: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCompressedFileSizeW(lp_file_name: *const u16, lp_file_size_high: *mut u32) -> u32;
        fn GetLastError() -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == INVALID_FILE_SIZE && unsafe { GetLastError() } != 0 {
        return 0;
    }
    (((high as u64) << 32) | (low as u64)).min(meta.len())
}

#[cfg(not(any(unix, windows)))]
fn allocated_file_bytes(_path: &std::path::Path, _meta: &std::fs::Metadata) -> u64 {
    0
}

/// Recursively calculates the size of a directory without following symlinks.
pub(super) fn calculate_dir_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.filter_map(|e| e.ok()) {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                total = total.saturating_add(calculate_dir_size(&entry.path()));
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Returns the total size in bytes of the local blob directory for the given ticket.
pub fn local_ticket_size_on_disk(ticket_str: &str) -> u64 {
    local_ticket_size_on_disk_in(ticket_str, None)
}

pub fn local_ticket_size_on_disk_in(ticket_str: &str, blob_dir: Option<PathBuf>) -> u64 {
    let Ok(ticket) = BlobTicket::from_str(ticket_str) else {
        return 0;
    };
    let expected_dir = format!(".sendme-recv-{}", ticket.hash().to_hex());
    let mut candidates = Vec::new();
    if let Some(base) = blob_dir {
        candidates.push(base.join(&expected_dir));
    }
    let temp_candidate = std::env::temp_dir().join(expected_dir);
    if !candidates.contains(&temp_candidate) {
        candidates.push(temp_candidate);
    }
    candidates
        .into_iter()
        .filter(|path| path.exists())
        .map(|path| calculate_dir_size(&path))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_empty() {
        assert!(validate_path_component("").is_err());
    }

    #[test]
    fn validate_rejects_slash() {
        assert!(validate_path_component("a/b").is_err());
    }

    #[test]
    fn validate_rejects_backslash() {
        assert!(validate_path_component("a\\b").is_err());
    }

    #[test]
    fn validate_rejects_parent_traversal() {
        assert!(validate_path_component("..").is_err());
    }

    #[test]
    fn validate_rejects_dot() {
        assert!(validate_path_component(".").is_err());
    }

    #[test]
    fn validate_rejects_null_byte() {
        assert!(validate_path_component("a\0b").is_err());
    }

    #[test]
    fn validate_rejects_colon() {
        assert!(validate_path_component("C:foo").is_err());
    }

    #[test]
    fn validate_accepts_normal() {
        assert!(validate_path_component("file.txt").is_ok());
        assert!(validate_path_component("my-file_v2.tar.gz").is_ok());
    }

    #[test]
    fn get_export_path_blocks_drive_prefix() {
        let root = Path::new("/tmp/test");
        assert!(get_export_path(root, "C:foo").is_err());
    }

    #[test]
    fn get_export_path_blocks_traversal() {
        let root = Path::new("/tmp/test");
        assert!(get_export_path(root, "../etc/passwd").is_err());
        assert!(get_export_path(root, "subdir/../../etc/passwd").is_err());
    }

    #[test]
    fn get_export_path_blocks_backslash() {
        assert!(get_export_path(Path::new("/tmp/test"), "file\\name").is_err());
    }

    #[test]
    fn get_export_path_allows_normal() {
        let p = get_export_path(Path::new("/tmp/test"), "subdir/file.txt").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/test/subdir/file.txt"));
    }

    #[test]
    fn relay_only_addr_strips_direct_ips_and_requires_both() {
        let id = iroh::SecretKey::generate().public();
        let relay: iroh::RelayUrl = "https://use1-1.relay.n0.iroh.link./".parse().unwrap();
        let ip: std::net::SocketAddr = "192.168.1.64:55931".parse().unwrap();

        let both = iroh::EndpointAddr::new(id)
            .with_relay_url(relay.clone())
            .with_ip_addr(ip);
        let stripped = super::relay_only_addr(&both).expect("both relay and ip present");
        assert_eq!(stripped.id, id);
        assert_eq!(stripped.ip_addrs().count(), 0);
        assert_eq!(stripped.relay_urls().collect::<Vec<_>>(), vec![&relay]);

        assert!(super::relay_only_addr(&stripped).is_none());
        let direct_only = iroh::EndpointAddr::new(id).with_ip_addr(ip);
        assert!(super::relay_only_addr(&direct_only).is_none());

        assert!(super::relay_fallback_grace(&both, &super::RelayModeOption::Disabled, Some(Duration::from_secs(30))).is_none());
        assert!(super::relay_fallback_grace(&both, &super::RelayModeOption::Default, Some(Duration::from_millis(500))).is_none());
        let (_, grace_vpn) = super::relay_fallback_grace(&both, &super::RelayModeOption::Default, Some(Duration::from_secs(30))).unwrap();
        assert_eq!(grace_vpn, Duration::from_secs(2));
        let (_, grace_short) = super::relay_fallback_grace(&both, &super::RelayModeOption::Default, Some(Duration::from_secs(3))).unwrap();
        assert_eq!(grace_short, Duration::from_millis(1200));
    }

    #[test]
    fn custom_relay_pin_validates_ticket_and_disables_n0_dns() {
        let id = iroh::SecretKey::generate().public();
        let custom_url: iroh::RelayUrl = "https://relay.example.com".parse().unwrap();
        let custom_url_slash: iroh::RelayUrl = "https://relay.example.com:443/".parse().unwrap();
        let other_url: iroh::RelayUrl = "https://use1-1.relay.n0.iroh.link./".parse().unwrap();
        let ip: std::net::SocketAddr = "192.168.1.64:55931".parse().unwrap();
        let custom_mode = super::RelayModeOption::Custom(custom_url);

        let matching = iroh::EndpointAddr::new(id).with_relay_url(custom_url_slash.clone());
        assert!(!super::validate_receive_ticket_for_relay_mode(&matching, &custom_mode).unwrap());

        let direct_only = iroh::EndpointAddr::new(id).with_ip_addr(ip);
        assert!(!super::validate_receive_ticket_for_relay_mode(&direct_only, &custom_mode).unwrap());

        let mismatched = iroh::EndpointAddr::new(id).with_relay_url(other_url.clone());
        let err = super::validate_receive_ticket_for_relay_mode(&mismatched, &custom_mode).unwrap_err();
        assert!(err.to_string().contains("does not match your custom Iroh relay"));

        let mixed = iroh::EndpointAddr::new(id)
            .with_relay_url(custom_url_slash)
            .with_relay_url(other_url);
        assert!(super::validate_receive_ticket_for_relay_mode(&mixed, &custom_mode).is_err());

        let bare_id = iroh::EndpointAddr::new(id);
        assert!(super::validate_receive_ticket_for_relay_mode(&bare_id, &custom_mode).is_err());
        assert!(super::validate_receive_ticket_for_relay_mode(&bare_id, &super::RelayModeOption::Default).unwrap());
    }

    #[tokio::test]
    async fn connect_with_relay_fallback_direct_fast_path_skips_backup_endpoint() {
        let server_ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let store = iroh_blobs::store::mem::MemStore::new();
        let blobs = iroh_blobs::BlobsProtocol::new(&store, None);
        let router = iroh::protocol::Router::builder(server_ep)
            .accept(iroh_blobs::ALPN, blobs)
            .spawn();
        let server_addr = router.endpoint().addr();

        let cfg = super::EndpointBindConfig {
            relay_mode: super::RelayModeOption::Disabled,
            magic_ipv4_addr: None,
            magic_ipv6_addr: None,
        };
        let ep1 = super::bind_receive_endpoint(&cfg, false, iroh::SecretKey::generate(), true)
            .await
            .unwrap();
        let backup = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (conn, winner, used_fallback) = super::connect_with_relay_fallback(
            ep1,
            server_addr,
            &cfg,
            None,
            std::sync::Arc::clone(&backup),
        )
        .await
        .unwrap();
        assert!(!used_fallback);
        assert!(backup.lock().unwrap().is_none());
        conn.close(0u32.into(), b"done");
        winner.close().await;
        router.shutdown().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires live internet relays"]
    async fn connect_with_relay_fallback_recovers_when_direct_ip_stalls() {
        let server_ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .bind()
            .await
            .unwrap();
        let _ = server_ep.online().await;
        let store = iroh_blobs::store::mem::MemStore::new();
        let blobs = iroh_blobs::BlobsProtocol::new(&store, None);
        let router = iroh::protocol::Router::builder(server_ep)
            .accept(iroh_blobs::ALPN, blobs)
            .spawn();
        let mut poison_addr = iroh::EndpointAddr::new(router.endpoint().id());
        for r in router.endpoint().addr().relay_urls() {
            poison_addr = poison_addr.with_relay_url(r.clone());
        }
        poison_addr = poison_addr.with_ip_addr("192.0.2.1:55555".parse().unwrap());
        let cfg = super::EndpointBindConfig {
            relay_mode: super::RelayModeOption::Default,
            magic_ipv4_addr: None,
            magic_ipv6_addr: None,
        };
        let fallback_spec = super::relay_fallback_grace(&poison_addr, &cfg.relay_mode, Some(Duration::from_secs(15)));
        let ep1 = super::bind_receive_endpoint(&cfg, false, iroh::SecretKey::generate(), true)
            .await
            .unwrap();
        let backup = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (conn, winner, _used_fallback) = super::connect_with_relay_fallback(
            ep1,
            poison_addr,
            &cfg,
            fallback_spec,
            std::sync::Arc::clone(&backup),
        )
        .await
        .unwrap();
        assert!(backup.lock().unwrap().is_none());
        conn.close(0u32.into(), b"done");
        winner.close().await;
        router.shutdown().await.unwrap();
    }
}

fn show_get_error(e: GetError) -> GetError {
    match &e {
        GetError::InitialNext { source, .. } => {
            tracing::error!("initial connection error: {source}");
        }
        GetError::ConnectedNext { source, .. } => {
            tracing::error!("connected error: {source}");
        }
        GetError::AtBlobHeaderNext { source, .. } => {
            tracing::error!("reading blob header error: {source}");
        }
        GetError::Decode { source, .. } => {
            tracing::error!("decoding error: {source}");
        }
        GetError::IrpcSend { source, .. } => {
            tracing::error!("error sending over irpc: {source}");
        }
        GetError::AtClosingNext { source, .. } => {
            tracing::error!("error at closing: {source}");
        }
        GetError::BadRequest { .. } => {
            tracing::error!("bad request");
        }
        GetError::LocalFailure { source, .. } => {
            tracing::error!("local failure {source:?}");
        }
    }
    e
}

/// Returns true when `ticket_str` parses as a valid Sendme ticket that contains
/// at least one private/link-local direct IP address and no relay URLs.
pub fn is_direct_lan_ticket(ticket_str: &str) -> bool {
    let Ok(ticket) = BlobTicket::from_str(ticket_str.trim()) else {
        return false;
    };
    let addr = ticket.addr();
    if addr.relay_urls().count() != 0 {
        return false;
    }
    let has_private_ip = addr.ip_addrs().any(|sock| match sock.ip() {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    });
    has_private_ip
}

/// Returns the direct IP socket addresses embedded in a Sendme ticket.
pub fn ticket_ip_addrs(ticket_str: &str) -> anyhow::Result<Vec<std::net::SocketAddr>> {
    let ticket = BlobTicket::from_str(ticket_str)?;
    Ok(ticket.addr().ip_addrs().copied().collect())
}

/// Rewrites a Sendme ticket so its endpoint addresses contain only `addr`, preserving identity and blob metadata.
pub fn rewrite_ticket_direct_addr(ticket_str: &str, addr: std::net::SocketAddr) -> anyhow::Result<String> {
    let ticket = BlobTicket::from_str(ticket_str)?;
    let endpoint = iroh::EndpointAddr::from_parts(ticket.addr().id, [iroh::TransportAddr::Ip(addr)]);
    Ok(BlobTicket::new(endpoint, ticket.hash(), ticket.hash_and_format().format).to_string())
}

#[cfg(test)]
mod direct_lan_ticket_tests {
    use super::*;

    #[test]
    fn direct_lan_ticket_requires_private_ip_and_no_relay() {
        let key = SecretKey::from_bytes(&[7u8; 32]).public();
        let hash = iroh_blobs::Hash::from_bytes([1u8; 32]);
        let lan_ticket = BlobTicket::new(
            EndpointAddr::from_parts(key, [iroh::TransportAddr::Ip("192.168.1.50:12345".parse().unwrap())]),
            hash,
            iroh_blobs::BlobFormat::HashSeq,
        )
        .to_string();
        assert!(is_direct_lan_ticket(&lan_ticket));

        let relay_ticket = BlobTicket::new(
            EndpointAddr::from_parts(
                key,
                [
                    iroh::TransportAddr::Ip("192.168.1.50:12345".parse().unwrap()),
                    iroh::TransportAddr::Relay("https://relay.example.com".parse().unwrap()),
                ],
            ),
            hash,
            iroh_blobs::BlobFormat::HashSeq,
        )
        .to_string();
        assert!(!is_direct_lan_ticket(&relay_ticket));

        let public_ip_ticket = BlobTicket::new(
            EndpointAddr::from_parts(key, [iroh::TransportAddr::Ip("8.8.8.8:12345".parse().unwrap())]),
            hash,
            iroh_blobs::BlobFormat::HashSeq,
        )
        .to_string();
        assert!(!is_direct_lan_ticket(&public_ip_ticket));
        assert!(!is_direct_lan_ticket("not-a-ticket"));
    }

    #[test]
    fn calculate_dir_allocated_size_counts_regular_files_and_clamps_sparse() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("data");
        std::fs::create_dir_all(&nested).unwrap();
        let regular = nested.join("regular.bin");
        let payload = vec![0xABu8; 128 * 1024];
        std::fs::write(&regular, &payload).unwrap();
        let total = calculate_dir_allocated_size(dir.path());
        assert!(total > 0 && total <= payload.len() as u64, "unexpected allocated size: {total}");

        #[cfg(unix)]
        {
            let sparse_dir = tempfile::tempdir().unwrap();
            let sparse = sparse_dir.path().join("sparse.bin");
            let file = std::fs::File::create(&sparse).unwrap();
            file.set_len(16 * 1024 * 1024).unwrap();
            drop(file);
            assert!(calculate_dir_allocated_size(sparse_dir.path()) < 1024 * 1024);
        }
        #[cfg(windows)]
        {
            // Verify sparse NTFS files return allocated bytes (< logical length).
            let sparse_dir = tempfile::tempdir().unwrap();
            let sparse = sparse_dir.path().join("sparse.bin");
            let file = std::fs::File::create(&sparse).unwrap();
            drop(file);
            let marked = std::process::Command::new("fsutil")
                .args(["sparse", "setflag", &sparse.to_string_lossy()])
                .status()
                .is_ok_and(|s| s.success());
            if marked {
                let file = std::fs::OpenOptions::new().write(true).open(&sparse).unwrap();
                file.set_len(16 * 1024 * 1024).unwrap();
                drop(file);
                assert!(
                    calculate_dir_allocated_size(sparse_dir.path()) < 1024 * 1024,
                    "sparse NTFS file should not report full 16 MiB logical length"
                );
            }
        }
    }
}
