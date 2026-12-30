use crate::core::types::{
    apply_options, get_or_create_secret, AddrInfoOptions, AppHandle, SendOptions, SendResult,
};
use super::{
    peer_status::{PeerStatusHandler, PEER_STATUS_ALPN},
    sender_protocol::{AcknowledgedBlobs, PeerInterruptions},
};
use anyhow::Context;
use data_encoding::HEXLOWER;
use iroh::{
    address_lookup::pkarr::PkarrPublisher,
    endpoint::{presets, AckFrequencyConfig, QuicTransportConfig, VarInt},
    Endpoint, RelayMode,
};
use iroh_blobs::{
    api::{
        blobs::{AddPathOptions, ImportMode},
        Store, TempTag,
    },
    format::collection::Collection,
    provider::events::{ConnectMode, EventMask, EventSender, RequestMode},
    ticket::BlobTicket,
    BlobFormat,
};
use n0_future::StreamExt;
use n0_future::{task::AbortOnDropHandle, BufferedStreamExt};
use rand::Rng;
use serde::Serialize;
use std::{
    collections::HashMap,
    fs::File,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{select, sync::mpsc};
use tracing::trace;
use walkdir::WalkDir;

type SourceFiles = HashMap<PathBuf, Arc<File>>;

fn emit_event(app_handle: &AppHandle, event_name: &str) {
    if let Some(handle) = app_handle {
        if let Err(e) = handle.emit_event(event_name) {
            tracing::warn!("Failed to emit event {}: {}", event_name, e);
        }
    }
}

fn emit_progress_event(
    app_handle: &AppHandle,
    bytes_transferred: u64,
    total_bytes: u64,
    speed_bps: f64,
) {
    if let Some(handle) = app_handle {
        let event_name = "transfer-progress";

        let speed_int = (speed_bps * 1000.0) as i64;

        let payload = format!("{}:{}:{}", bytes_transferred, total_bytes, speed_int);

        if let Err(e) = handle.emit_event_with_payload(event_name, &payload) {
            tracing::warn!("Failed to emit progress event: {}", e);
        }
    }
}

fn emit_active_connection_count(app_handle: &AppHandle, count: usize) {
    if let Some(handle) = app_handle {
        let event_name = "active-connection-count";
        let payload = count.to_string();

        if let Err(e) = handle.emit_event_with_payload(event_name, &payload) {
            tracing::warn!("Failed to emit active connection count event: {}", e);
        }
    }
}

#[derive(Serialize)]
struct SenderRequestStartedPayload {
    endpoint_id: String,
    connection_id: u64,
    request_id: u64,
    item_index: u64,
    hash_short: String,
    total_bytes: u64,
}

#[derive(Serialize)]
struct SenderRequestProgressPayload {
    connection_id: u64,
    request_id: u64,
    done_bytes: u64,
}

#[derive(Serialize)]
struct SenderRequestCompletedPayload {
    connection_id: u64,
    request_id: u64,
}

fn emit_event_with_payload<T: Serialize>(app_handle: &AppHandle, event_name: &str, payload: &T) {
    if let Some(handle) = app_handle {
        match serde_json::to_string(payload) {
            Ok(json) => {
                if let Err(e) = handle.emit_event_with_payload(event_name, &json) {
                    tracing::warn!("Failed to emit event {}: {}", event_name, e);
                }
            }
            Err(e) => {
                tracing::warn!("Failed to serialize event {}: {}", event_name, e);
            }
        }
    }
}
/// Packets the receiver may receive before sending an immediate ACK. QUIC's
/// default is 1 (every second packet); without UDP segmentation offload
/// (macOS, iOS) each ACK costs a syscall on both ends.
/// Keep this well below Cubic's 10-packet initial window so small flights and
/// loss-reduced cwnds do not stall on the 25 ms max ACK delay timer.
const ACK_ELICITING_THRESHOLD: u32 = 3;

/// Asks receivers to acknowledge every fourth packet. Peers without the QUIC
/// ACK frequency extension ignore this request.
fn share_transport_config() -> QuicTransportConfig {
    let mut ack_frequency = AckFrequencyConfig::default();
    ack_frequency.ack_eliciting_threshold(VarInt::from_u32(ACK_ELICITING_THRESHOLD));
    QuicTransportConfig::builder()
        .ack_frequency_config(Some(ack_frequency))
        .build()
}

pub async fn start_share(
    paths: Vec<PathBuf>,
    payload_root: String,
    options: SendOptions,
    app_handle: AppHandle,
) -> anyhow::Result<SendResult> {
    let cancel = options.cancel.clone();
    check_cancelled(cancel.as_deref())?;
    let secret_key = get_or_create_secret()?;

    let relay_mode: RelayMode = options.relay_mode.clone().into();
    let is_custom_relay = matches!(options.relay_mode, crate::core::types::RelayModeOption::Custom(_));
    anyhow::ensure!(
        !(is_custom_relay && options.ticket_type == AddrInfoOptions::Id),
        "ID-only tickets are not supported with a custom Iroh relay because public n0 DNS publishing is disabled; include relay addresses in the ticket."
    );

    let mut builder = if is_custom_relay {
        // Avoid n0 DNS/pkarr publishing and lookup when pinned to a custom relay.
        Endpoint::builder(presets::Minimal)
    } else {
        Endpoint::builder(presets::N0)
    }
    .dns_resolver(super::network::build_resilient_dns_resolver())
    .alpns(vec![iroh_blobs::protocol::ALPN.to_vec(), PEER_STATUS_ALPN.to_vec()])
    .secret_key(secret_key)
    .relay_mode(relay_mode.clone())
    .transport_config(share_transport_config());

    if options.ticket_type == AddrInfoOptions::Id && !is_custom_relay {
        builder = builder.address_lookup(PkarrPublisher::n0_dns());
    }
    if let Some(addr) = options.magic_ipv4_addr {
        builder = builder.bind_addr(addr)?;
    }
    if let Some(addr) = options.magic_ipv6_addr {
        builder = builder.bind_addr(addr)?;
    }

    let suffix = rand::rng().random::<[u8; 16]>();
    let dir_name = format!(".sendme-send-{}", HEXLOWER.encode(&suffix));
    let requested_blob_dir = options.blob_dir.clone();
    let (progress_tx, progress_rx) = mpsc::channel(32);
    let app_handle_clone = app_handle.clone();
    anyhow::ensure!(!paths.is_empty(), "no valid paths to share");
    #[cfg(feature = "descriptor-sources")]
    let source_files = options.source_files.as_ref();
    #[cfg(not(feature = "descriptor-sources"))]
    let source_files = &SourceFiles::new();
    let entry_type = if paths.len() == 1 && (source_files.contains_key(&paths[0]) || paths[0].is_file()) {
        "file"
    } else {
        "directory"
    };
    let paths2 = paths.clone();
    let payload_root2 = payload_root.clone();

    // Retain cleanup handles outside the setup future. Cancelling drops its
    // import streams first, then closes their workers before removing files.
    let mut setup_endpoint = None;
    let mut setup_store = None;
    let mut setup_router = None;
    let mut setup_blobs_dir = None;
    let setup_result = async {
        let t0 = Instant::now();
        check_cancelled(cancel.as_deref())?;

        let endpoint = builder.bind().await?;
        let network_handle = super::network::watch_endpoint(endpoint.clone());
        setup_endpoint = Some(endpoint.clone());
        check_cancelled(cancel.as_deref())?;

        #[cfg(feature = "descriptor-sources")]
        let (store, blobs_data_dir2) = {
            let sources = Arc::clone(&options.source_files);
            super::storage::open_send_store(&dir_name, requested_blob_dir.as_deref(), move |dir| {
                let sources = Arc::clone(&sources);
                async move {
                    super::storage::load_store_with(&dir, |opts| {
                        super::storage::send_store_options(opts).with_source_files(sources)
                    })
                    .await
                }
            })
            .await?
        };
        #[cfg(not(feature = "descriptor-sources"))]
        let (store, blobs_data_dir2) = super::storage::open_send_store(
            &dir_name,
            requested_blob_dir.as_deref(),
            |dir| async move {
                super::storage::load_store_with(&dir, super::storage::send_store_options).await
            },
        )
        .await?;
        setup_blobs_dir = Some(blobs_data_dir2.clone());
        setup_store = Some(store.clone());
        check_cancelled(cancel.as_deref())?;

        let setup = async {
            let blobs = AcknowledgedBlobs::new(
                store.as_ref().clone(),
                EventSender::new(
                    progress_tx,
                    EventMask {
                        connected: ConnectMode::Notify,
                        get: RequestMode::NotifyLog,
                        ..EventMask::DEFAULT
                    },
                ),
            ).with_route_emitter(app_handle.clone());

            let import_result = import(
                paths2,
                payload_root2,
                blobs.store(),
                source_files,
                options.jobs,
                cancel.clone(),
                &app_handle,
            )
            .await?;
            let dt = t0.elapsed();

            let (ref temp_tag, size, ref _collection, ref sizes) = import_result;
            let progress_handle =
                AbortOnDropHandle::new(n0_future::task::spawn(show_provide_progress_with_logging(
                    progress_rx,
                    app_handle_clone,
                    size,
                    temp_tag.hash(),
                    sizes.clone(),
                    blobs.peer_interruptions(),
                    options.complete_on_first_receiver,
                )));

            let peer_status = PeerStatusHandler::new(
                options.local_vpn,
                options.local_vpn_flag.clone(),
                app_handle.clone(),
            );
            let router = iroh::protocol::Router::builder(endpoint)
                .accept(iroh_blobs::ALPN, blobs.clone())
                .accept(PEER_STATUS_ALPN, peer_status)
                .spawn();
            setup_router = Some(router.clone());

            let ep = router.endpoint();
            tokio::time::timeout(Duration::from_secs(30), async move {
                if !matches!(relay_mode, RelayMode::Disabled) {
                    let _ = ep.online().await;
                }
            })
            .await?;

            anyhow::Ok((
                router,
                import_result,
                dt,
                blobs_data_dir2,
                store,
                progress_handle,
                network_handle,
            ))
        };

        select! {
            biased;
            _ = wait_for_cancel(cancel.as_deref()) => Err(anyhow::anyhow!("Operation cancelled")),
            _ = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("Operation cancelled")),
            x = setup => x,
        }
    }
    .await;
    let (
        router,
        (temp_tag, size, _collection, _sizes),
        _dt,
        blobs_data_dir,
        store,
        progress_handle,
        network_handle,
    ) = match setup_result {
        Ok(v) => v,
        Err(e) => {
            if let Some(router) = setup_router {
                let _ = router.shutdown().await;
                // AcknowledgedBlobs::shutdown closes the store with the router.
            } else {
                if let Some(endpoint) = setup_endpoint {
                    endpoint.close().await;
                }
                if let Some(store) = setup_store.take() {
                    if let Err(error) = store.shutdown().await {
                        tracing::warn!("Failed to close cancelled Sendme store: {error:#}");
                    }
                }
            }
            drop(setup_store);
            if let Some(dir) = setup_blobs_dir {
                super::storage::remove_dir_with_retries(&dir).await;
            }
            return Err(e);
        }
    };
    let hash = temp_tag.hash();

    let mut addr = router.endpoint().addr();
    if let crate::core::types::RelayModeOption::Custom(ref pinned) = options.relay_mode {
        if addr.relay_urls().count() == 0 {
            let _ = router.shutdown().await;
            drop(store);
            super::storage::remove_dir_with_retries(&blobs_data_dir).await;
            anyhow::bail!(
                "Could not connect to custom Iroh relay ({pinned}). Check the URL and try again, or turn it off in Settings -> Relays."
            );
        }
    }
    if matches!(options.relay_mode, crate::core::types::RelayModeOption::Disabled) && !options.extra_direct_ips.is_empty() {
        let bound = router.endpoint().bound_sockets();
        let v4_port = bound.iter().find_map(|s| match s {
            std::net::SocketAddr::V4(a) => Some(a.port()),
            std::net::SocketAddr::V6(_) => None,
        });
        let v6_port = bound.iter().find_map(|s| match s {
            std::net::SocketAddr::V6(a) => Some(a.port()),
            std::net::SocketAddr::V4(_) => None,
        });
        let mut added = false;
        for ip in &options.extra_direct_ips {
            if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            let (is_lan, port) = match ip {
                std::net::IpAddr::V4(v4) => (v4.is_private() || v4.is_link_local(), v4_port),
                std::net::IpAddr::V6(v6) => (v6.is_unique_local() || v6.is_unicast_link_local(), v6_port),
            };
            if is_lan {
                if let Some(port) = port {
                    addr.addrs.insert(iroh::TransportAddr::Ip(std::net::SocketAddr::new(*ip, port)));
                    added = true;
                }
            }
        }
        if added && options.magic_ipv4_addr.is_none() && options.magic_ipv6_addr.is_none() {
            addr.addrs.retain(|ta| match ta {
                iroh::TransportAddr::Ip(s) => !s.ip().is_loopback(),
                _ => true,
            });
        }
    }

    apply_options(&mut addr, options.ticket_type);

    let ticket = BlobTicket::new(addr, hash, BlobFormat::HashSeq);

    Ok(SendResult {
        ticket: ticket.to_string(),
        hash: hash.to_hex().to_string(),
        size,
        entry_type: entry_type.to_string(),
        router,
        temp_tag,
        blobs_data_dir,
        _progress_handle: progress_handle,
        _store: store,
        _network_handle: network_handle,
    })
}

pub(super) fn check_cancelled(cancel: Option<&AtomicBool>) -> anyhow::Result<()> {
    anyhow::ensure!(
        !cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Operation cancelled"
    );
    Ok(())
}

async fn wait_for_cancel(cancel: Option<&AtomicBool>) {
    let Some(cancel) = cancel else {
        return std::future::pending().await;
    };
    while !cancel.load(Ordering::Relaxed) {
        // 100 ms poll (see receive.rs): far fewer wakeups, same UX latency.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Hashing progress across parallel imports, separate from network progress.
struct PreparationProgress {
    done: u64,
    total: u64,
    rate: super::live_rate::LiveRate,
    last_emit: Option<Instant>,
}

impl PreparationProgress {
    fn take_emit(&mut self, force: bool) -> Option<(u64, u64, i64)> {
        let now = Instant::now();
        if !force
            && self
                .last_emit
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(100))
        {
            return None;
        }
        self.last_emit = Some(now);
        let speed = self.rate.observe(self.done, now);
        Some((self.done, self.total, (speed * 1000.0) as i64))
    }

    fn emit_payload(app_handle: &AppHandle, snapshot: Option<(u64, u64, i64)>) {
        if let (Some(handle), Some((done, total, speed_milli))) = (app_handle, snapshot) {
            let payload = format!("{done}:{total}:{speed_milli}");
            let _ = handle.emit_event_with_payload("preparation-progress", &payload);
        }
    }

    fn emit(&mut self, app_handle: &AppHandle, force: bool) {
        let snapshot = self.take_emit(force);
        Self::emit_payload(app_handle, snapshot);
    }

    fn advance_take_emit(
        &mut self,
        offset: u64,
        previous: &mut u64,
        item_size: u64,
    ) -> Option<(u64, u64, i64)> {
        let offset = offset.min(item_size).max(*previous);
        self.done = self.done.saturating_add(offset - *previous).min(self.total);
        *previous = offset;
        self.take_emit(false)
    }
}

async fn import(
    paths: Vec<PathBuf>,
    payload_root: String,
    db: &Store,
    source_files: &SourceFiles,
    jobs: Option<usize>,
    cancel: Option<std::sync::Arc<AtomicBool>>,
    app_handle: &AppHandle,
) -> anyhow::Result<(TempTag, u64, Collection, Vec<u64>)> {
    // B2: the source walk is synchronous filesystem work (recursive stat per
    // entry); run it on a blocking thread so a huge tree cannot stall a
    // tokio worker for the whole walk. Cancel stays responsive (checked per
    // entry inside the walk).
    let source_files_owned = source_files.clone();
    let payload_root_owned = payload_root.clone();
    let cancel_owned = cancel.clone();
    let (sized_sources, directories) = tokio::task::spawn_blocking(move || {
        collect_sources_and_empty_dirs(
            paths,
            &payload_root_owned,
            &source_files_owned,
            cancel_owned.as_deref(),
        )
    })
    .await??;
    anyhow::ensure!(!sized_sources.is_empty() || !directories.is_empty(), "no valid files or folders to share");
    let manifest_name = format!("{payload_root}/{}", super::directories::NAME);
    anyhow::ensure!(!sized_sources.iter().any(|(name, _, _)| name == &manifest_name), "{} is reserved for DataBeam folder metadata; rename that file before sharing", super::directories::NAME);
    let total = sized_sources.iter().fold(0_u64, |acc, (_, _, size)| acc.saturating_add(*size));
    let progress = std::sync::Arc::new(std::sync::Mutex::new(PreparationProgress {
        done: 0,
        total,
        rate: super::live_rate::LiveRate::new(0, Instant::now()),
        last_emit: None,
    }));
    progress.lock().unwrap().emit(app_handle, true);

    let parallelism = jobs.unwrap_or_else(num_cpus::get).max(1);

    let mut names_and_tags = n0_future::stream::iter(sized_sources)
        .map(|(name, path, expected_size)| {
            let db = db.clone();
            let progress = progress.clone();
            let cancel = cancel.clone();
            async move {
                check_cancelled(cancel.as_deref())?;
                let import = db.add_path_with_opts(AddPathOptions {
                    path,
                    mode: ImportMode::TryReference,
                    format: iroh_blobs::BlobFormat::Raw,
                });
                let mut stream = import.stream().await;
                let mut item_size = 0;
                let mut item_done = 0;
                let mut reported_import = false;
                let temp_tag = loop {
                    let item = stream
                        .next()
                        .await
                        .context("import stream ended without a tag")?;
                    trace!("importing {name} {item:?}");
                    match item {
                        iroh_blobs::api::blobs::AddProgressItem::Size(size) => {
                            item_size = size;
                            let mut progress = progress.lock().unwrap();
                            progress.total = progress
                                .total
                                .saturating_sub(expected_size)
                                .saturating_add(size);
                        }
                        iroh_blobs::api::blobs::AddProgressItem::CopyProgress(_) => {}
                        iroh_blobs::api::blobs::AddProgressItem::CopyDone => {}
                        iroh_blobs::api::blobs::AddProgressItem::OutboardProgress(offset) => {
                            let snapshot = progress.lock().unwrap().advance_take_emit(
                                offset,
                                &mut item_done,
                                item_size,
                            );
                            PreparationProgress::emit_payload(app_handle, snapshot);
                            // One event per file, after hashing has actually begun.
                            if offset > 0 && !reported_import {
                                emit_event_with_payload(
                                    app_handle,
                                    "sendme-import-progress",
                                    &offset,
                                );
                                reported_import = true;
                            }
                        }
                        iroh_blobs::api::blobs::AddProgressItem::Error(cause) => {
                            anyhow::bail!("error importing {}: {}", name, cause);
                        }
                        iroh_blobs::api::blobs::AddProgressItem::Done(tt) => {
                            let snapshot = progress.lock().unwrap().advance_take_emit(
                                item_size,
                                &mut item_done,
                                item_size,
                            );
                            PreparationProgress::emit_payload(app_handle, snapshot);
                            break tt;
                        }
                    }
                    check_cancelled(cancel.as_deref())?;
                };
                anyhow::Ok((name, temp_tag, item_size))
            }
        })
        .buffered_unordered(parallelism)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<anyhow::Result<Vec<_>>>()?;

    if !directories.is_empty() {
        check_cancelled(cancel.as_deref())?;
        let bytes = super::directories::encode(directories)?;
        let size = bytes.len() as u64;
        let tag = db.add_bytes(bytes).temp_tag().await?;
        names_and_tags.push((manifest_name, tag, size));
    }
    names_and_tags.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
    let size = names_and_tags.iter().map(|(_, _, size)| *size).sum::<u64>();
    let sizes = names_and_tags.iter().map(|(_, _, size)| *size).collect();
    check_cancelled(cancel.as_deref())?;
    let (collection, tags) = names_and_tags
        .into_iter()
        .map(|(name, tag, _)| ((name, tag.hash()), tag))
        .unzip::<_, _, Collection, Vec<_>>();
    let temp_tag = collection.clone().store(db).await?;
    drop(tags);
    progress.lock().unwrap().emit(app_handle, true);
    Ok((temp_tag, size, collection, sizes))
}

fn collect_sources_and_empty_dirs(
    paths: Vec<PathBuf>,
    payload_root: &str,
    source_files: &SourceFiles,
    cancel: Option<&AtomicBool>,
) -> anyhow::Result<(Vec<(String, PathBuf, u64)>, Vec<String>)> {
    let mut sized_sources = Vec::new();
    let mut empty_dirs = Vec::new();

    for source in paths {
        check_cancelled(cancel)?;
        let registered = source_files.contains_key(&source);
        let alias = registered;
        #[cfg(target_os = "android")]
        let alias = alias || android_fd_alias(&source);
        let canonical = if alias { std::path::absolute(&source)? } else { source.canonicalize()? };
        anyhow::ensure!(
            registered || canonical.exists(),
            "path {} does not exist",
            canonical.display()
        );

        let source_name = canonical
            .file_name()
            .context("shared path has no file name")?;
        let source_name = canonicalized_path_to_string(Path::new(source_name), true)?;

        if let Some(file) = source_files.get(&canonical) {
            sized_sources.push((format!("{payload_root}/{source_name}"), canonical, file.metadata()?.len()));
            continue;
        }
        if canonical.is_file() {
            let size = std::fs::metadata(&canonical)?.len();
            sized_sources.push((format!("{payload_root}/{source_name}"), canonical, size));
            continue;
        }

        let dir_parent = (!alias).then(|| {
            canonical
                .parent()
                .ok_or_else(|| anyhow::anyhow!("folder has no parent"))
        }).transpose()?;

        let walk = WalkDir::new(&canonical).into_iter().filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_dir()
                || !super::storage::is_staging_store_dir(entry.path())
        });
        for entry in walk {
            check_cancelled(cancel)?;
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("skipping inaccessible entry: {}", e);
                    continue;
                }
            };
            if let Some(parent) = dir_parent {
                if entry.file_type().is_dir() {
                    let empty = match std::fs::read_dir(entry.path()) {
                        Ok(mut rd) => rd.next().is_none(),
                        Err(e) => {
                            tracing::warn!("skipping unreadable directory {}: {}", entry.path().display(), e);
                            continue;
                        }
                    };
                    if empty {
                        let rel = match entry.path().strip_prefix(parent) {
                            Ok(r) => r,
                            Err(e) => {
                                tracing::warn!("skipping directory outside root {}: {}", entry.path().display(), e);
                                continue;
                            }
                        };
                        match canonicalized_path_to_string(rel, true) {
                            Ok(name) => empty_dirs.push(name),
                            Err(e) => tracing::warn!("skipping directory with invalid name {}: {}", entry.path().display(), e),
                        }
                        continue;
                    }
                }
            }
            let is_registered = source_files.contains_key(entry.path());
            #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
            let mut regular = entry.file_type().is_file() || is_registered;
            #[cfg(target_os = "android")]
            if !regular && android_fd_alias(entry.path()) {
                regular = entry.path().is_file();
            }
            if !regular {
                continue;
            }
            let size = if let Some(file) = source_files.get(entry.path()) {
                file.metadata()?.len()
            } else {
                entry.metadata()?.len()
            };
            let path = entry.into_path();
            let relative = match path.strip_prefix(&canonical) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("skipping {}: {}", path.display(), e);
                    continue;
                }
            };
            let relative = match canonicalized_path_to_string(relative, true) {
                Ok(name) => name,
                Err(e) => {
                    tracing::warn!("skipping {}: {}", path.display(), e);
                    continue;
                }
            };
            sized_sources.push((format!("{payload_root}/{source_name}/{relative}"), path, size));
        }
    }

    empty_dirs.sort();
    empty_dirs.dedup();
    Ok((sized_sources, empty_dirs))
}

#[cfg(target_os = "android")]
pub(super) fn android_fd_alias(path: &Path) -> bool {
    let Ok(target) = std::fs::read_link(path) else { return false; };
    let prefix = format!("/proc/{}/fd/", std::process::id());
    target.to_str().and_then(|target| target.strip_prefix(&prefix))
        .is_some_and(|fd| !fd.is_empty() && fd.bytes().all(|byte| byte.is_ascii_digit()))
}

pub fn canonicalized_path_to_string(
    path: impl AsRef<Path>,
    must_be_relative: bool,
) -> anyhow::Result<String> {
    let mut path_str = String::new();
    let parts = path
        .as_ref()
        .components()
        .filter_map(|c| match c {
            Component::Normal(x) => {
                let c = match x.to_str() {
                    Some(c) => c,
                    None => return Some(Err(anyhow::anyhow!("invalid character in path"))),
                };

                if !c.contains('/') && !c.contains('\\') {
                    Some(Ok(c))
                } else {
                    Some(Err(anyhow::anyhow!("invalid path component {:?}", c)))
                }
            }
            Component::RootDir => {
                if must_be_relative {
                    Some(Err(anyhow::anyhow!("invalid path component {:?}", c)))
                } else {
                    path_str.push('/');
                    None
                }
            }
            _ => Some(Err(anyhow::anyhow!("invalid path component {:?}", c))),
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let parts = parts.join("/");
    path_str.push_str(&parts);
    Ok(path_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::{atomic::AtomicU64, Arc};

    #[tokio::test]
    async fn aborted_requests_report_the_payload_failure_reason() -> anyhow::Result<()> {
        use iroh_blobs::{protocol::{GetRequest, ChunkRangesSeq}, provider::events::{Notify, ProviderProto, RequestReceived, RequestUpdate, TransferStarted, TransferAborted}};
        #[derive(Default)]
        struct Events(std::sync::Mutex<Vec<String>>);
        impl crate::core::types::EventEmitter for Events {
            fn emit_event(&self, name: &str) -> Result<(), String> {
                self.0.lock().unwrap().push(name.into()); Ok(())
            }
            fn emit_event_with_payload(&self, _: &str, _: &str) -> Result<(), String> { Ok(()) }
        }
        for (probe, interrupted, expected) in [
            (true, true, None),
            (false, true, Some("transfer-interrupted")),
            (false, false, Some("transfer-failed")),
        ] {
            let hash = iroh_blobs::Hash::new(b"payload");
            let events = Arc::new(Events::default());
            let (tx, rx) = tokio::sync::mpsc::channel(16);
            let interruptions = PeerInterruptions::default();
            if interrupted {
                interruptions.lock().unwrap().insert((1, 1));
            }
            let task = tokio::spawn(show_provide_progress_with_logging(
                rx, Some(events.clone()), 4096, hash, vec![4096], interruptions.clone(), false,
            ));
            // Notify's constructor is private; its public serde representation
            // lets the test exercise the real provider-event stream.
            let request: Notify<RequestReceived<GetRequest>> = serde_json::from_value(serde_json::to_value(RequestReceived {
                connection_id: 1, request_id: 1,
                request: GetRequest { hash, ranges: if probe { ChunkRangesSeq::verified_child_sizes() } else { ChunkRangesSeq::all() } },
            })?)?;
            let (updates, requests) = irpc::channel::mpsc::channel(16);
            let request: irpc::WithChannels<_, ProviderProto> = (request, irpc::channel::none::NoSender, requests).into();
            tx.send(request.into()).await?;
            // Size probes include a child index, but that does not make them
            // payload requests. A deliberate early reset must leave sharing alive.
            updates.send(RequestUpdate::Started(TransferStarted { index: 2, hash, size: 4096 })).await?;
            updates.send(RequestUpdate::Aborted(TransferAborted { stats: Box::new(iroh_blobs::provider::TransferStats {
                payload_bytes_sent: 1024, other_bytes_sent: 8, other_bytes_read: 0, duration: Duration::ZERO,
            }) })).await?;
            drop(updates);
            drop(tx);
            tokio::time::timeout(Duration::from_secs(5), task).await???;
            let events = events.0.lock().unwrap();
            let failures: Vec<_> = events.iter().map(String::as_str)
                .filter(|name| matches!(*name, "transfer-interrupted" | "transfer-failed"))
                .collect();
            assert_eq!(failures, expected.into_iter().collect::<Vec<_>>());
            assert!(!events.iter().any(|name| name == "transfer-completed"));
            assert!(interruptions.lock().unwrap().is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn one_shot_resume_completes_while_the_old_receiver_is_still_open() -> anyhow::Result<()> {
        use iroh_blobs::{
            protocol::{ChunkRangesSeq, GetRequest},
            provider::{
                events::{Notify, ProviderProto, RequestReceived, RequestUpdate, TransferAborted,
                    TransferCompleted, TransferStarted},
                TransferStats,
            },
        };
        #[derive(Default)]
        struct Events(std::sync::Mutex<Vec<String>>);
        impl crate::core::types::EventEmitter for Events {
            fn emit_event(&self, name: &str) -> Result<(), String> {
                self.0.lock().unwrap().push(name.into());
                Ok(())
            }
            fn emit_event_with_payload(&self, _: &str, _: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let hash = iroh_blobs::Hash::new(b"payload");
        let events = Arc::new(Events::default());
        let interruptions = PeerInterruptions::default();
        let (tx, rx) = mpsc::channel(16);
        let task = tokio::spawn(show_provide_progress_with_logging(
            rx, Some(events.clone()), 4096, hash, vec![4096], interruptions.clone(), true,
        ));

        let start = |connection_id| {
            let tx = tx.clone();
            async move {
                let (updates, requests) = irpc::channel::mpsc::channel(16);
                let request: Notify<RequestReceived<GetRequest>> =
                    serde_json::from_value(serde_json::to_value(RequestReceived {
                        connection_id,
                        request_id: 1,
                        request: GetRequest { hash, ranges: ChunkRangesSeq::all() },
                    })?)?;
                let request: irpc::WithChannels<_, ProviderProto> =
                    (request, irpc::channel::none::NoSender, requests).into();
                tx.send(request.into()).await?;
                updates.send(RequestUpdate::Started(TransferStarted { index: 2, hash, size: 4096 })).await?;
                anyhow::Ok(updates)
            }
        };
        let stats = |payload_bytes_sent| Box::new(TransferStats {
            payload_bytes_sent,
            other_bytes_sent: 8,
            other_bytes_read: 0,
            duration: Duration::ZERO,
        });
        let old = start(1).await?;
        let reopened = start(2).await?;
        reopened.send(RequestUpdate::Completed(TransferCompleted { stats: stats(4096) })).await?;
        drop(reopened);

        tokio::time::timeout(Duration::from_secs(3), async {
            while !events.0.lock().unwrap().iter().any(|event| event == "transfer-completed") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.context("waiting for the old connection blocked completion")?;

        interruptions.lock().unwrap().insert((1, 1));
        old.send(RequestUpdate::Aborted(TransferAborted { stats: stats(1024) })).await?;
        drop(old);
        drop(tx);
        task.await??;
        let events = events.0.lock().unwrap();
        assert_eq!(events.iter().filter(|event| *event == "transfer-completed").count(), 1);
        assert!(!events.iter().any(|event| matches!(event.as_str(), "transfer-failed" | "transfer-interrupted")));
        Ok(())
    }

    #[cfg(feature = "descriptor-sources")]
    #[tokio::test]
    async fn registered_files_stay_external_and_reopen_without_a_path() -> anyhow::Result<()> {
        use iroh_blobs::store::fs::FsStore;
        use std::io::{Seek, SeekFrom};

        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let original = root.join("original");
        let data: Vec<u8> = (0..65536).map(|n| (n % 251) as u8).collect();
        std::fs::write(&original, &data)?;
        let mut file = File::open(original)?;
        file.seek(SeekFrom::End(0))?;
        let file = Arc::new(file);

        let selected = root.join("picked.bin");
        let folder = root.join("Picked folder");
        std::fs::create_dir(&folder)?;
        let nested = folder.join("nested.bin");
        std::fs::write(&nested, [])?;
        let files = Arc::new(SourceFiles::from([
            (selected.clone(), Arc::clone(&file)),
            (nested, file),
        ]));
        let store_root = root.join("store");
        std::fs::create_dir(&store_root)?;
        let db = store_root.join("blobs.db");
        let options =
            crate::core::storage::store_options(&store_root).with_source_files(Arc::clone(&files));
        let store = FsStore::load_with_opts(db.clone(), options.clone()).await?;
        let (tag, size, collection, _) = import(
            vec![selected.clone(), folder],
            "payload".into(),
            store.as_ref(),
            &files,
            Some(2),
            None,
            &None,
        )
        .await?;
        assert_eq!(size, 2 * data.len() as u64);
        let hash = iroh_blobs::Hash::new(&data);
        assert_eq!(collection.iter().filter(|(_, entry)| *entry == hash).count(), 2);
        assert!(!selected.exists());
        assert!(!options.path.data_path(&hash).exists());
        assert_eq!(store.get_bytes(hash).await?.as_ref(), data.as_slice());
        drop(tag);
        store.shutdown().await?;
        let reopened = FsStore::load_with_opts(db, options).await?;
        assert_eq!(reopened.get_bytes(hash).await?.as_ref(), data.as_slice());
        reopened.shutdown().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preparation_progress_counts_parallel_files_once() -> anyhow::Result<()> {
        #[derive(Default)]
        struct Events(std::sync::Mutex<Vec<String>>);
        impl crate::core::types::EventEmitter for Events {
            fn emit_event(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn emit_event_with_payload(&self, event: &str, payload: &str) -> Result<(), String> {
                if event == "preparation-progress" {
                    self.0.lock().unwrap().push(payload.into());
                }
                Ok(())
            }
        }
        let directory = tempfile::tempdir()?;
        let mut paths = Vec::new();
        let mut total = 0;
        for (name, size) in [
            ("a.bin", 8 * 1024 * 1024),
            ("b.bin", 4 * 1024 * 1024),
            ("empty", 0),
        ] {
            let path = directory.path().join(name);
            std::fs::File::create(&path)?.set_len(size)?;
            paths.push(path);
            total += size;
        }
        let events = Arc::new(Events::default());
        let share = start_share(
            paths,
            "payload".into(),
            SendOptions {
                relay_mode: crate::core::types::RelayModeOption::Disabled,
                blob_dir: Some(directory.path().join("cache")),
                jobs: Some(2),
                ..Default::default()
            },
            Some(events.clone()),
        )
        .await?;
        let events = events.0.lock().unwrap().clone();
        let mut previous = 0;
        for (index, event) in events.iter().enumerate() {
            let values: Vec<u64> = event.split(':').map(|n| n.parse().unwrap()).collect();
            assert_eq!(values[1], total);
            assert!(values[0] >= previous && values[0] <= total);
            if index == 0 {
                assert_eq!(values[0], 0);
            }
            previous = values[0];
        }
        assert!(events.len() >= 2);
        assert_eq!(previous, total);
        assert_eq!(share.size, total);
        share.router.shutdown().await?;
        let cache = share.blobs_data_dir.clone();
        drop(share);
        std::fs::remove_dir_all(cache)?;
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_preparation_does_not_create_cache() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        let result = start_share(
            vec![directory.path().join("does-not-exist")],
            "payload".into(),
            SendOptions {
                cancel: Some(Arc::new(AtomicBool::new(true))),
                blob_dir: Some(cache.clone()),
                ..Default::default()
            },
            None,
        )
        .await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("cancelled share succeeded"),
        };
        assert!(error.to_string().contains("Operation cancelled"));
        assert!(!cache.exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_preparation_stops_import_and_releases_resources() -> anyhow::Result<()> {
        struct CancelAfterRead {
            cancel: Arc<AtomicBool>,
            offset: AtomicU64,
        }
        impl crate::core::types::EventEmitter for CancelAfterRead {
            fn emit_event(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn emit_event_with_payload(&self, event: &str, payload: &str) -> Result<(), String> {
                if event == "sendme-import-progress" {
                    self.offset
                        .store(payload.parse().unwrap(), Ordering::SeqCst);
                    self.cancel.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
        }

        let directory = tempfile::tempdir()?;
        let source = directory.path().join("large.bin");
        const SIZE: u64 = 64 * 1024 * 1024;
        std::fs::File::create(&source)?.set_len(SIZE)?;
        let cache = directory.path().join("cache");
        let other_share = cache.join(".sendme-send-other");
        std::fs::create_dir_all(&other_share)?;
        std::fs::write(other_share.join("keep.txt"), b"other active share")?;
        let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let bind_addr = socket.local_addr()?;
        drop(socket);
        let cancel = Arc::new(AtomicBool::new(false));
        let events = Arc::new(CancelAfterRead {
            cancel: cancel.clone(),
            offset: AtomicU64::new(0),
        });
        let options = || SendOptions {
            relay_mode: crate::core::types::RelayModeOption::Disabled,
            magic_ipv4_addr: Some(match bind_addr {
                std::net::SocketAddr::V4(a) => a,
                _ => unreachable!(),
            }),
            blob_dir: Some(cache.clone()),
            jobs: Some(1),
            ..Default::default()
        };
        let mut first_options = options();
        first_options.cancel = Some(cancel);
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            start_share(
                vec![source.clone()],
                "payload".into(),
                first_options,
                Some(events.clone()),
            ),
        )
        .await?;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("cancelled import succeeded"),
        };
        assert!(error.to_string().contains("Operation cancelled"));
        let offset = events.offset.load(Ordering::SeqCst);
        assert!(
            offset > 0 && offset < SIZE,
            "must cancel after reading starts, before EOF"
        );
        let remaining: Vec<_> = std::fs::read_dir(&cache)?
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(
            remaining,
            vec![other_share.clone()],
            "only this share's cache should be removed"
        );
        assert_eq!(
            std::fs::read(other_share.join("keep.txt"))?,
            b"other active share"
        );

        // Windows refuses this open if the cancelled reader still owns the file.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            drop(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(&source)?,
            );
        }
        std::fs::write(&source, b"a fresh share after cancellation")?;
        let share = tokio::time::timeout(
            Duration::from_secs(5),
            start_share(vec![source], "payload".into(), options(), None),
        )
        .await??;
        assert!(
            !share.ticket.is_empty(),
            "fresh share should reuse the released UDP port"
        );
        share.router.shutdown().await?;
        let share_dir = share.blobs_data_dir.clone();
        drop(share);
        std::fs::remove_dir_all(share_dir)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn canonicalized_path_rejects_backslash() {
        let path = Path::new("system-systemd\\x2dcryptsetup.slice");
        assert!(canonicalized_path_to_string(path, true).is_err());
    }

    #[test]
    fn canonicalized_path_accepts_normal() {
        let result = canonicalized_path_to_string(Path::new("subdir/file.txt"), true);
        assert_eq!(result.unwrap(), "subdir/file.txt");
    }

    #[test]
    fn canonicalized_path_rejects_parent_traversal() {
        assert!(canonicalized_path_to_string(Path::new("../etc/passwd"), true).is_err());
    }

    #[test]
    fn canonicalized_path_rejects_absolute_when_relative() {
        assert!(canonicalized_path_to_string(Path::new("/etc/passwd"), true).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn import_skips_invalid_files() {
        use tempfile::TempDir;

        let td = TempDir::new().unwrap();
        let dir = td.path().join("testdir");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("good.txt"), "hello").unwrap();
        std::fs::write(dir.join(format!("bad{}file.txt", '\\')), "bad").unwrap();

        let path = dir.canonicalize().unwrap();
        let root = path.parent().unwrap();
        let data_sources: Vec<(String, PathBuf)> = WalkDir::new(path.clone())
            .into_iter()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                if !entry.file_type().is_file() {
                    return None;
                }
                let path = entry.into_path();
                let relative = path.strip_prefix(root).ok()?;
                canonicalized_path_to_string(relative, true)
                    .ok()
                    .map(|name| (name, path))
            })
            .collect();

        assert_eq!(data_sources.len(), 1, "should skip file with backslash");
        assert!(data_sources[0].0.contains("good.txt"));
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_window_cancels_superseded_generation_and_emits_once() {
        use std::sync::atomic::AtomicUsize;

        struct CountingHandle(Arc<AtomicUsize>);
        impl crate::core::types::EventEmitter for CountingHandle {
            fn emit_event(&self, event: &str) -> Result<(), String> {
                if event == "transfer-completed" {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
            fn emit_event_with_payload(&self, _event: &str, _payload: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let completed = Arc::new(AtomicUsize::new(0));
        let handle: AppHandle = Some(Arc::new(CountingHandle(Arc::clone(&completed))));
        let cycle = Arc::new(TransferCycle::default());
        let tracker = Arc::new(tokio::sync::Mutex::new(ProgressTracker {
            pending_requests: std::collections::HashSet::new(),
            transfers: std::collections::HashMap::new(),
            completed_bytes: 0,
            started_at: None,
            resume: super::super::sender_progress::SenderProgress::new(vec![]),
        }));
        let latest = Arc::new(std::sync::Mutex::new(Some(1u64)));

        // Request 1 completes payload and starts waiting on gen 1.
        let (epoch, gen1) = {
            let mut st = cycle.state.lock().unwrap();
            st.requests = 1;
            st.finished = 1;
            st.payload_completed = true;
            st.generation = 1;
            (st.epoch, st.generation)
        };
        let wait1 = tokio::spawn({
            let (cycle, tracker, latest, handle) =
                (Arc::clone(&cycle), Arc::clone(&tracker), Arc::clone(&latest), handle.clone());
            async move {
                maybe_complete_after_quiet_window(&cycle, &tracker, &latest, &handle, 1, epoch, gen1, true).await;
            }
        });

        // At 200ms a follow-up non-payload request arrives and exits without starting payload.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let gen2 = {
            let mut st = cycle.state.lock().unwrap();
            st.requests += 1;
            st.generation += 1;
            st.finished += 1;
            st.generation
        };
        let wait2 = tokio::spawn({
            let (cycle, tracker, latest, handle) =
                (Arc::clone(&cycle), Arc::clone(&tracker), Arc::clone(&latest), handle.clone());
            async move {
                maybe_complete_after_quiet_window(&cycle, &tracker, &latest, &handle, 1, epoch, gen2, true).await;
            }
        });

        // At 500ms wait1 wakes and sees gen2 != gen1, so completion must NOT fire yet.
        tokio::time::sleep(Duration::from_millis(350)).await;
        wait1.await.unwrap();
        assert_eq!(completed.load(Ordering::SeqCst), 0);

        // At 700ms wait2 finishes the quiet window and emits transfer-completed once.
        tokio::time::sleep(Duration::from_millis(200)).await;
        wait2.await.unwrap();
        assert_eq!(completed.load(Ordering::SeqCst), 1);
    }
}

#[derive(Clone)]
struct TransferState {
    started: bool,
    count_toward_payload: bool,
    total_size: u64,
    last_offset: u64,
    item_index: u64,
}

struct ProgressTracker {
    pending_requests: std::collections::HashSet<(u64, u64)>,
    transfers: std::collections::HashMap<(u64, u64), TransferState>,
    completed_bytes: u64,
    started_at: Option<Instant>,
    resume: super::sender_progress::SenderProgress,
}

#[derive(Default)]
struct CycleState {
    requests: usize,
    finished: usize,
    started: bool,
    payload_completed: bool,
    pending_failure: Option<&'static str>,
    epoch: u64,
    generation: u64,
}

#[derive(Default)]
struct TransferCycle {
    state: std::sync::Mutex<CycleState>,
}

impl TransferCycle {
    fn reset_locked(state: &mut CycleState) {
        state.requests = 0;
        state.finished = 0;
        state.started = false;
        state.payload_completed = false;
        state.pending_failure = None;
        state.epoch = state.epoch.wrapping_add(1);
        state.generation = state.generation.wrapping_add(1);
    }

    fn record_failure_locked(state: &mut CycleState, event: &'static str) {
        if state.pending_failure.is_none() || event == "transfer-interrupted" {
            state.pending_failure = Some(event);
        }
    }

    fn drain_failure_locked(state: &mut CycleState) -> Option<&'static str> {
        if state.pending_failure.is_some() && state.finished >= state.requests {
            let ev = state.pending_failure.take();
            Self::reset_locked(state);
            ev
        } else {
            None
        }
    }

    fn mark_started(&self, epoch: u64) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.epoch != epoch {
            return true;
        }
        let prev = st.started;
        st.started = true;
        prev
    }
}

async fn maybe_complete_after_quiet_window(
    cycle: &Arc<TransferCycle>,
    progress_tracker_task: &Arc<tokio::sync::Mutex<ProgressTracker>>,
    latest_receiver: &Arc<std::sync::Mutex<Option<u64>>>,
    app_handle_task: &AppHandle,
    connection_id: u64,
    request_epoch: u64,
    gen_before_wait: u64,
    complete_on_first_receiver: bool,
) {
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Always acquire progress_tracker before cycle.state to avoid lock cycles.
    let tracker = progress_tracker_task.lock().await;
    let has_active_transfers = tracker.transfers.iter().any(|((peer, _), state)| {
        state.count_toward_payload && (!complete_on_first_receiver || *peer == connection_id)
    });
    let current = !complete_on_first_receiver
        || *latest_receiver.lock().unwrap() == Some(connection_id);
    let completed = {
        let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.epoch != request_epoch
            || !st.payload_completed
            || st.pending_failure.is_some()
            || st.generation != gen_before_wait
            || st.finished < st.requests
            || has_active_transfers
            || !current
        {
            false
        } else {
            TransferCycle::reset_locked(&mut st);
            true
        }
    };
    drop(tracker);
    if completed {
        emit_event(app_handle_task, "transfer-completed");
    }
}

async fn show_provide_progress_with_logging(
    mut recv: mpsc::Receiver<iroh_blobs::provider::events::ProviderMessage>,
    app_handle: AppHandle,
    total_file_size: u64,
    collection_hash: iroh_blobs::Hash,
    file_sizes: Vec<u64>,
    peer_interruptions: PeerInterruptions,
    complete_on_first_receiver: bool,
) -> anyhow::Result<()> {
    use n0_future::FuturesUnordered;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    let mut tasks = FuturesUnordered::new();
    let connections: Arc<Mutex<std::collections::HashMap<u64, String>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));
    let total_bytes = total_file_size.max(1);

    fn snapshot_progress(tracker: &ProgressTracker, total_bytes: u64) -> (u64, f64) {
        if let Some((done, speed)) = tracker.resume.snapshot() {
            return (done.min(total_bytes), speed);
        }
        let active_done = tracker
            .transfers
            .values()
            .filter(|state| state.count_toward_payload)
            .map(|state| state.last_offset.min(state.total_size))
            .sum::<u64>();
        let done_bytes = tracker
            .completed_bytes
            .saturating_add(active_done)
            .min(total_bytes);
        let speed_bps = tracker
            .started_at
            .and_then(|started_at| {
                let elapsed = started_at.elapsed().as_secs_f64();
                (elapsed > 0.0).then_some(done_bytes as f64 / elapsed)
            })
            .unwrap_or(0.0);
        (done_bytes, speed_bps)
    }

    let progress_tracker = Arc::new(Mutex::new(ProgressTracker {
        pending_requests: Default::default(),
        transfers: Default::default(),
        completed_bytes: 0,
        started_at: None,
        resume: super::sender_progress::SenderProgress::new(file_sizes),
    }));
    let mut peer_cycles = std::collections::HashMap::<u64, Arc<TransferCycle>>::new();
    let latest_receiver = Arc::new(std::sync::Mutex::new(None));

    loop {
        tokio::select! {
            biased;
            item = recv.recv() => {
                let Some(item) = item else {
                    break;
                };

                match item {
                    iroh_blobs::provider::events::ProviderMessage::ClientConnectedNotify(msg) => {
                        let endpoint_id = msg
                            .endpoint_id
                            .map(|id| id.fmt_short().to_string())
                            .unwrap_or_else(|| "?".to_string());
                        connections.lock().await.insert(msg.connection_id, endpoint_id);
                    }
                    iroh_blobs::provider::events::ProviderMessage::ConnectionClosed(msg) => {
                        peer_cycles.remove(&msg.connection_id);
                        connections.lock().await.remove(&msg.connection_id);
                        let mut tracker = progress_tracker.lock().await;
                        tracker.resume.close(msg.connection_id);
                        // Keep causes for requests whose buffered abort events still need reading.
                        peer_interruptions.lock().unwrap().retain(|request| {
                            request.0 != msg.connection_id || tracker.pending_requests.contains(request)
                        });
                    }
                    iroh_blobs::provider::events::ProviderMessage::GetRequestReceivedNotify(msg) => {
                        let connection_id = msg.connection_id;
                        let request_id = msg.request_id;

                        // Size probes may deliberately drop their stream before FIN. They
                        // must not delay or decide whether a separate payload GET completed.
                        let is_size_probe = msg.request.ranges
                            == iroh_blobs::protocol::ChunkRangesSeq::verified_child_sizes();
                        let cycle = if !is_size_probe {
                            if complete_on_first_receiver {
                                *latest_receiver.lock().unwrap() = Some(connection_id);
                            }
                            peer_cycles.entry(connection_id).or_default().clone()
                        } else {
                            Arc::new(TransferCycle::default())
                        };
                        let request_epoch = if !is_size_probe {
                            let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
                            st.requests += 1;
                            st.generation = st.generation.wrapping_add(1);
                            st.epoch
                        } else {
                            0
                        };

                        let app_handle_task = app_handle.clone();
                        let connections_task = connections.clone();
                        let progress_tracker_task = progress_tracker.clone();
                        let latest_receiver = latest_receiver.clone();
                        let peer_interruptions = peer_interruptions.clone();
                        {
                            let mut tracker = progress_tracker.lock().await;
                            tracker.pending_requests.insert((connection_id, request_id));
                            if !is_size_probe && msg.request.hash == collection_hash {
                                tracker.resume.begin(connection_id, request_id, &msg.request.ranges);
                            }
                        }

                        let mut rx = msg.rx;
                        tasks.push(async move {
                            let mut transfer_started = false;
                            let mut request_completed = false;
                            let mut payload_started = false;
                            let mut cycle_accounted = false;
                            let mut last_progress_emit: Option<Instant> = None;
                            let current_receiver = || {
                                !complete_on_first_receiver
                                    || *latest_receiver.lock().unwrap() == Some(connection_id)
                            };
                            let failure_event = || {
                                if peer_interruptions.lock().unwrap().remove(&(connection_id, request_id)) {
                                    "transfer-interrupted"
                                } else {
                                    "transfer-failed"
                                }
                            };

                            while let Ok(Some(update)) = rx.recv().await {
                                if is_size_probe && !matches!(&update, iroh_blobs::provider::events::RequestUpdate::Started(_)) {
                                    continue;
                                }
                                match update {
                                    iroh_blobs::provider::events::RequestUpdate::Started(msg) => {
                                        let endpoint_id = connections_task
                                            .lock()
                                            .await
                                            .get(&connection_id)
                                            .cloned()
                                            .unwrap_or_else(|| "?".to_string());
                                        let hash_short = msg.hash.fmt_short().to_string();
                                        let total_size = msg.size.max(1);
                                        emit_event_with_payload(
                                            &app_handle_task,
                                            "sender-request-started",
                                            &SenderRequestStartedPayload {
                                                endpoint_id,
                                                connection_id,
                                                request_id,
                                                item_index: msg.index,
                                                hash_short,
                                                total_bytes: total_size,
                                            },
                                        );
                                        if is_size_probe {
                                            continue;
                                        }
                                        // Index 0 is the hash sequence and index 1
                                        // is collection metadata, not file data.
                                        let count_toward_payload = msg.index > 1;
                                        payload_started |= count_toward_payload;

                                        let (active_count, done_bytes, speed_bps) = {
                                            let mut tracker = progress_tracker_task.lock().await;
                                            if tracker.started_at.is_none() {
                                                tracker.started_at = Some(Instant::now());
                                            }
                                            let key = (connection_id, request_id);
                                            match tracker.transfers.remove(&key) {
                                                Some(state) if state.started => {
                                                    if state.count_toward_payload {
                                                        tracker.resume.complete_blob(connection_id, request_id, state.item_index);
                                                        tracker.completed_bytes = tracker
                                                            .completed_bytes
                                                            .saturating_add(state.total_size);
                                                    }
                                                    tracker.transfers.insert(
                                                        key,
                                                        TransferState {
                                                            started: true,
                                                            count_toward_payload,
                                                            total_size,
                                                            last_offset: 0,
                                                            item_index: msg.index,
                                                        },
                                                    );
                                                }
                                                Some(mut state) => {
                                                    state.started = true;
                                                    state.count_toward_payload = count_toward_payload;
                                                    state.item_index = msg.index;
                                                    state.total_size = total_size.max(state.last_offset).max(1);
                                                    tracker.transfers.insert(key, state);
                                                }
                                                None => {
                                                    tracker.transfers.insert(
                                                        key,
                                                        TransferState {
                                                            started: true,
                                                            count_toward_payload,
                                                            total_size,
                                                            last_offset: 0,
                                                            item_index: msg.index,
                                                        },
                                                    );
                                                }
                                            }
                                            let (done_bytes, speed_bps) =
                                                snapshot_progress(&tracker, total_bytes);
                                            (tracker.transfers.len(), done_bytes, speed_bps)
                                        };

                                        emit_progress_event(&app_handle_task, done_bytes, total_bytes, speed_bps);

                                        if !transfer_started {
                                            emit_active_connection_count(&app_handle_task, active_count);

                                            if !cycle.mark_started(request_epoch) {
                                                emit_event(&app_handle_task, "transfer-started");
                                            }

                                            transfer_started = true;
                                        }
                                    }
                                    iroh_blobs::provider::events::RequestUpdate::Progress(msg) => {
                                        if !transfer_started {
                                            let active_count = {
                                                let tracker = progress_tracker_task.lock().await;
                                                tracker.transfers.len()
                                            };

                                            emit_active_connection_count(&app_handle_task, active_count);

                                            if !cycle.mark_started(request_epoch) {
                                                emit_event(&app_handle_task, "transfer-started");
                                            }
                                            transfer_started = true;
                                        }

                                        let should_emit = last_progress_emit
                                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(80));
                                        let progress_update = {
                                            let mut tracker = progress_tracker_task.lock().await;
                                            if tracker.started_at.is_none() {
                                                tracker.started_at = Some(Instant::now());
                                            }
                                            let state = tracker
                                                .transfers
                                                .entry((connection_id, request_id))
                                                .or_insert(TransferState {
                                                    started: false,
                                                    count_toward_payload: false,
                                                    total_size: msg.end_offset.max(1),
                                                    last_offset: 0,
                                                    item_index: 0,
                                                });
                                            state.total_size = state.total_size.max(msg.end_offset).max(1);
                                            state.last_offset = state
                                                .last_offset
                                                .max(msg.end_offset.min(state.total_size));
                                            let index = state.item_index;
                                            let offset = state.last_offset;
                                            let payload = should_emit.then_some(SenderRequestProgressPayload {
                                                connection_id,
                                                request_id,
                                                done_bytes: offset,
                                            });
                                            tracker.resume.advance(connection_id, request_id, index, offset);
                                            payload.map(|p| {
                                                let (done_bytes, speed_bps) =
                                                    snapshot_progress(&tracker, total_bytes);
                                                (p, done_bytes, speed_bps)
                                            })
                                        };

                                        if let Some((payload, done_bytes, speed_bps)) = progress_update {
                                            last_progress_emit = Some(Instant::now());
                                            emit_event_with_payload(
                                                &app_handle_task,
                                                "sender-request-progress",
                                                &payload,
                                            );
                                            emit_progress_event(&app_handle_task, done_bytes, total_bytes, speed_bps);
                                        }
                                    }
                                    iroh_blobs::provider::events::RequestUpdate::Completed(_msg) => {
                                        if transfer_started && !request_completed {
                                            let (active_count, done_bytes, speed_bps) = {
                                                let mut tracker = progress_tracker_task.lock().await;
                                                if let Some(state) = tracker.transfers.remove(&(connection_id, request_id)) {
                                                    if state.count_toward_payload {
                                                        tracker.resume.complete_blob(connection_id, request_id, state.item_index);
                                                        tracker.completed_bytes = tracker
                                                            .completed_bytes
                                                            .saturating_add(state.total_size);
                                                    }
                                                }
                                                tracker.resume.finish_request(connection_id, request_id);
                                                let (done_bytes, speed_bps) =
                                                    snapshot_progress(&tracker, total_bytes);
                                                (tracker.transfers.len(), done_bytes, speed_bps)
                                            };

                                            emit_event_with_payload(
                                                &app_handle_task,
                                                "sender-request-completed",
                                                &SenderRequestCompletedPayload {
                                                    connection_id,
                                                    request_id,
                                                },
                                            );
                                            emit_progress_event(&app_handle_task, done_bytes, total_bytes, speed_bps);
                                            emit_active_connection_count(&app_handle_task, active_count);

                                            request_completed = true;

                                            let (completed, active, should_wait, pending_failure, gen_before_wait) = {
                                                let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
                                                if st.epoch != request_epoch {
                                                    cycle_accounted = true;
                                                    (0, 1, false, None, st.generation)
                                                } else {
                                                    if !cycle_accounted {
                                                        st.finished += 1;
                                                        cycle_accounted = true;
                                                    }
                                                    if payload_started {
                                                        st.payload_completed = true;
                                                    }
                                                    if st.pending_failure.is_some() {
                                                        let failure = TransferCycle::drain_failure_locked(&mut st);
                                                        (st.finished, st.requests, false, failure, st.generation)
                                                    } else {
                                                        (st.finished, st.requests, st.payload_completed, None, st.generation)
                                                    }
                                                }
                                            };

                                            if let Some(ev) = pending_failure {
                                                if current_receiver() {
                                                    emit_event(&app_handle_task, ev);
                                                }
                                            } else if should_wait && completed >= active && current_receiver() {
                                                maybe_complete_after_quiet_window(
                                                    &cycle,
                                                    &progress_tracker_task,
                                                    &latest_receiver,
                                                    &app_handle_task,
                                                    connection_id,
                                                    request_epoch,
                                                    gen_before_wait,
                                                    complete_on_first_receiver,
                                                )
                                                .await;
                                            }
                                        }
                                    }
                                    iroh_blobs::provider::events::RequestUpdate::Aborted(_msg) => {
                                        let terminal_event = failure_event();
                                        tracing::warn!("Request aborted: conn {} req {}", connection_id, request_id);
                                        if transfer_started && !request_completed {
                                            let (active_count, done_bytes, speed_bps) = {
                                                let mut tracker = progress_tracker_task.lock().await;
                                                tracker.transfers.remove(&(connection_id, request_id));
                                                tracker.resume.finish_request(connection_id, request_id);
                                                let (done_bytes, speed_bps) = snapshot_progress(&tracker, total_bytes);
                                                (tracker.transfers.len(), done_bytes, speed_bps)
                                            };
                                            emit_progress_event(&app_handle_task, done_bytes, total_bytes, speed_bps);
                                            emit_active_connection_count(&app_handle_task, active_count);

                                            request_completed = true;

                                            let drained_failure = {
                                                let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
                                                if st.epoch != request_epoch {
                                                    cycle_accounted = true;
                                                    None
                                                } else {
                                                    if !cycle_accounted {
                                                        st.finished += 1;
                                                        cycle_accounted = true;
                                                    }
                                                    if payload_started {
                                                        TransferCycle::record_failure_locked(&mut st, terminal_event);
                                                    }
                                                    TransferCycle::drain_failure_locked(&mut st)
                                                }
                                            };

                                            // Size discovery deliberately stops reading once
                                            // it has the sizes. Its reset is not payload loss.
                                            if let Some(ev) = drained_failure {
                                                if current_receiver() {
                                                    emit_event(&app_handle_task, ev);
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            if transfer_started && !request_completed {
                                let (done_bytes, speed_bps) = {
                                    let mut tracker = progress_tracker_task.lock().await;
                                    tracker.transfers.remove(&(connection_id, request_id));
                                    tracker.resume.finish_request(connection_id, request_id);
                                    snapshot_progress(&tracker, total_bytes)
                                };

                                emit_progress_event(&app_handle_task, done_bytes, total_bytes, speed_bps);

                                // Losing the update stream is not a successful
                                // payload completion, regardless of byte counts.
                                let terminal_event = failure_event();
                                let drained_failure = {
                                    let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
                                    if st.epoch != request_epoch {
                                        cycle_accounted = true;
                                        None
                                    } else {
                                        if !cycle_accounted {
                                            st.finished += 1;
                                            cycle_accounted = true;
                                        }
                                        if payload_started {
                                            TransferCycle::record_failure_locked(&mut st, terminal_event);
                                        }
                                        if payload_started && terminal_event == "transfer-interrupted" {
                                            // Advance epoch immediately so stale requests from the interrupted
                                            // cycle are ignored while fresh retries start a clean cycle.
                                            TransferCycle::reset_locked(&mut st);
                                            Some(terminal_event)
                                        } else {
                                            TransferCycle::drain_failure_locked(&mut st)
                                        }
                                    }
                                };
                                if let Some(ev) = drained_failure {
                                    if current_receiver() {
                                        emit_event(&app_handle_task, ev);
                                    }
                                }
                            }
                            if !is_size_probe && !cycle_accounted {
                                let drained_failure = {
                                    let mut st = cycle.state.lock().unwrap_or_else(|e| e.into_inner());
                                    if st.epoch != request_epoch {
                                        None
                                    } else {
                                        st.finished += 1;
                                        TransferCycle::drain_failure_locked(&mut st)
                                    }
                                };
                                if let Some(ev) = drained_failure {
                                    if current_receiver() {
                                        emit_event(&app_handle_task, ev);
                                    }
                                }
                            }
                            // Also release display state when a request failed
                            // before its first Started update.
                            let mut tracker = progress_tracker_task.lock().await;
                            tracker.resume.finish_request(connection_id, request_id);
                            tracker.pending_requests.remove(&(connection_id, request_id));
                            peer_interruptions.lock().unwrap().remove(&(connection_id, request_id));
                        });
                    }
                    _ => {}
                }
            }
            Some(_) = tasks.next(), if !tasks.is_empty() => {}
        }
    }

    while tasks.next().await.is_some() {}

    Ok(())
}
