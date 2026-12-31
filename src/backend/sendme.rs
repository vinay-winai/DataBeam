use super::*;

// Finishing a cancelled receive flushes its partial ranges. A retry can be
// queued before that shutdown finishes, so serialize desktop cache access.
pub(super) static SENDME_RECEIVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn sender_blob_base_dir(base_dir: Option<&Path>) -> Option<PathBuf> {
    base_dir.map(|dir| dir.join("databeam_sender_stuff"))
}

pub(super) fn derive_payload_root_name(paths: &[PathBuf], cancel: &AtomicBool) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Transfer cancelled".into());
    }
    if paths.is_empty() {
        return Err("No paths provided".to_string());
    }

    let mut largest_item = &paths[0];
    if paths.len() > 1 {
        let mut largest_size = 0u64;
        // Finding 11: this walk only picks a cosmetic slug name. Cap the
        // total entries visited across all top-level paths so a huge tree
        // does not stall share setup; sizes past the cap are partial but
        // the ordering between top-level items is preserved well enough.
        let mut walk_budget: u64 = 50_000;
        for p in paths {
            if cancel.load(Ordering::Relaxed) {
                return Err("Transfer cancelled".into());
            }
            let size = match fs::symlink_metadata(p) {
                Ok(meta) if meta.is_dir() => get_dir_size_capped(p, cancel, &mut walk_budget)?,
                Ok(meta) => meta.len(),
                Err(_) => 0,
            };
            if size > largest_size {
                largest_size = size;
                largest_item = p;
            }
        }
    }

    let base_name = largest_item
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("files");

    let mut name_slug: String = base_name.chars().take(20).collect();
    if paths.len() > 1 {
        name_slug.push_str("_and_more");
    }
    name_slug.push_str("_databeam");
    Ok(name_slug)
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NativeSenderRequestStarted {
    pub(super) endpoint_id: String,
    pub(super) connection_id: u64,
    pub(super) request_id: u64,
    pub(super) item_index: u64,
    pub(super) hash_short: String,
    pub(super) total_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NativeSenderRequestProgress {
    pub(super) connection_id: u64,
    pub(super) request_id: u64,
    pub(super) done_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NativeSenderRequestCompleted {
    pub(super) connection_id: u64,
    pub(super) request_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeSenderRouteValue {
    Direct,
    Relay,
    Unknown,
    Closed,
}

#[derive(Debug, Clone)]
pub(super) struct NativeSenderRouteEvent {
    pub(super) connection: String,
    pub(super) route: NativeSenderRouteValue,
}

#[derive(Debug, Clone)]
pub(super) enum NativeSendmeEvent {
    ReceiveReadingMetadata,
    PreparationProgress(PreparationProgress),
    TransferStarted,
    TransferProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    SendRoute(NativeSenderRouteEvent),
    SenderRequestStarted(NativeSenderRequestStarted),
    SenderRequestProgress(NativeSenderRequestProgress),
    SenderRequestCompleted(NativeSenderRequestCompleted),
    TransferCompleted,
    TransferFailed,
    TransferInterrupted,
    ActiveConnectionCount(usize),
    ReceiveStarted,
    ReceiveRoute(Option<SendmeRoute>),
    ReceiveProgress {
        done: u64,
        total: u64,
        speed_bps: f64,
    },
    ReceiveExportStarted,
    ReceiveExportProgress {
        done: u64,
        total: u64,
    },
    ReceiveCompleted,
    ReceiveOutput { path: PathBuf, wrapped: bool },
    PeerVpn(bool),
}

#[derive(Clone)]
pub(super) struct NativeSendmeEmitter {
    pub(super) tx: mpsc::Sender<NativeSendmeEvent>,
}

impl NativeSendmeEmitter {
    pub(super) fn new(tx: mpsc::Sender<NativeSendmeEvent>) -> Self {
        Self { tx }
    }
}

impl NativeSendmeEventEmitter for NativeSendmeEmitter {
    fn emit_event(&self, event_name: &str) -> Result<(), String> {
        let evt = match event_name {
            "transfer-started" => NativeSendmeEvent::TransferStarted,
            "transfer-completed" => NativeSendmeEvent::TransferCompleted,
            "transfer-failed" => NativeSendmeEvent::TransferFailed,
            "transfer-interrupted" => NativeSendmeEvent::TransferInterrupted,
            "receive-started" => NativeSendmeEvent::ReceiveStarted,
            "receive-reading-metadata" => NativeSendmeEvent::ReceiveReadingMetadata,
            "receive-completed" => NativeSendmeEvent::ReceiveCompleted,
            _ => return Ok(()),
        };
        self.tx
            .send(evt)
            .map_err(|e| format!("native event channel closed: {e}"))
    }

    fn emit_event_with_payload(&self, event_name: &str, payload: &str) -> Result<(), String> {
        let evt = match event_name {
            "receive-output" => {
                #[derive(Deserialize)]
                struct Output { path: PathBuf, wrapped: bool }
                let Ok(output) = serde_json::from_str::<Output>(payload) else { return Ok(()); };
                NativeSendmeEvent::ReceiveOutput { path: output.path, wrapped: output.wrapped }
            }
            "peer-vpn" => match payload {
                "true" => NativeSendmeEvent::PeerVpn(true),
                "false" => NativeSendmeEvent::PeerVpn(false),
                _ => return Ok(()),
            },
            "preparation-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::PreparationProgress(PreparationProgress {
                    done,
                    total,
                    speed_bps,
                })
            }
            "receive-route" => NativeSendmeEvent::ReceiveRoute(match payload {
                "direct" => Some(SendmeRoute::Direct),
                "relay" => Some(SendmeRoute::Relay),
                "unknown" => None,
                _ => return Ok(()),
            }),
            "send-route" => {
                #[derive(Deserialize)]
                struct Payload {
                    connection: String,
                    route: String,
                }
                let Ok(parsed) = serde_json::from_str::<Payload>(payload) else {
                    return Ok(());
                };
                let route = match parsed.route.as_str() {
                    "direct" => NativeSenderRouteValue::Direct,
                    "relay" => NativeSenderRouteValue::Relay,
                    "unknown" => NativeSenderRouteValue::Unknown,
                    "closed" => NativeSenderRouteValue::Closed,
                    _ => return Ok(()),
                };
                NativeSendmeEvent::SendRoute(NativeSenderRouteEvent {
                    connection: parsed.connection,
                    route,
                })
            }
            "transfer-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::TransferProgress {
                    done,
                    total,
                    speed_bps,
                }
            }
            "sender-request-started" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestStarted>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestStarted(payload)
            }
            "sender-request-progress" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestProgress>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestProgress(payload)
            }
            "sender-request-completed" => {
                let Ok(payload) = serde_json::from_str::<NativeSenderRequestCompleted>(payload)
                else {
                    return Ok(());
                };
                NativeSendmeEvent::SenderRequestCompleted(payload)
            }
            "receive-progress" => {
                let Some((done, total, speed_bps)) = parse_native_progress_payload(payload) else {
                    return Ok(());
                };
                NativeSendmeEvent::ReceiveProgress {
                    done,
                    total,
                    speed_bps,
                }
            }
            "active-connection-count" => {
                let count = payload.trim().parse::<usize>().unwrap_or(0);
                NativeSendmeEvent::ActiveConnectionCount(count)
            }
            "receive-export-started" => NativeSendmeEvent::ReceiveExportStarted,
            "receive-export-progress" => {
                let mut parts = payload.split(':');
                if let (Some(d_str), Some(t_str)) = (parts.next(), parts.next()) {
                    if let (Ok(done), Ok(total)) =
                        (d_str.trim().parse::<u64>(), t_str.trim().parse::<u64>())
                    {
                        NativeSendmeEvent::ReceiveExportProgress { done, total }
                    } else {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
            }
            _ => return Ok(()),
        };
        self.tx
            .send(evt)
            .map_err(|e| format!("native event channel closed: {e}"))
    }
}

pub(super) fn parse_native_progress_payload(payload: &str) -> Option<(u64, u64, f64)> {
    let mut parts = payload.split(':');
    let done = parts.next()?.trim().parse::<u64>().ok()?;
    let total = parts.next()?.trim().parse::<u64>().ok()?;
    let speed_scaled = parts.next()?.trim().parse::<i64>().ok()?;
    let speed_bps = (speed_scaled as f64) / 1000.0;
    Some((done, total, speed_bps))
}

#[derive(Debug, Clone)]
pub(super) struct SenderRequestRenderState {
    pub(super) _endpoint_id: String,
    pub(super) _connection_id: u64,
    pub(super) _request_id: u64,
    pub(super) _item_index: u64,
    pub(super) hash_short: String,
    pub(super) total_bytes: u64,
    pub(super) done_bytes: u64,
    pub(super) started_at: Instant,
}

#[derive(Default)]
pub(super) struct SenderCycleState {
    pub(super) activity_emitted: bool,
    pub(super) last_progress_emit: Option<Instant>,
    pub(super) progress_max: f32,
    pub(super) last_logged_done: u64,
    pub(super) last_seen_total: u64,
    pub(super) last_seen_speed_bps: f64,
    pub(super) requests: HashMap<(u64, u64), SenderRequestRenderState>,
}

impl SenderCycleState {
    pub(super) fn reset(&mut self) {
        self.activity_emitted = false;
        // Clear the throttle timer so the resumed/next cycle's cached baseline emits immediately.
        self.last_progress_emit = None;
        self.progress_max = 0.0;
        self.last_logged_done = 0;
        self.last_seen_total = 0;
        self.last_seen_speed_bps = 0.0;
        self.requests.clear();
    }

    pub(super) fn should_emit_progress(&self, progress: f32) -> bool {
        let elapsed_ok = self
            .last_progress_emit
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(90));
        (progress > self.progress_max && elapsed_ok) || progress >= 0.999
    }
}

#[derive(Default)]
pub(super) struct SenderRouteTracker {
    pub(super) active: HashMap<String, Option<SendmeRoute>>,
    pub(super) last_known: HashMap<String, SendmeRoute>,
    pub(super) last_emitted: Option<SendmeRoute>,
}

impl SenderRouteTracker {
    pub(super) fn reset(&mut self) {
        self.active.clear();
        self.last_known.clear();
        self.last_emitted = None;
    }

    pub(super) fn update(&mut self, event: NativeSenderRouteEvent) -> Option<SendmeRoute> {
        match event.route {
            NativeSenderRouteValue::Direct => {
                self.active
                    .insert(event.connection.clone(), Some(SendmeRoute::Direct));
                self.last_known
                    .insert(event.connection, SendmeRoute::Direct);
            }
            NativeSenderRouteValue::Relay => {
                self.active
                    .insert(event.connection.clone(), Some(SendmeRoute::Relay));
                self.last_known
                    .insert(event.connection, SendmeRoute::Relay);
            }
            NativeSenderRouteValue::Unknown => {
                self.active.entry(event.connection).or_insert(None);
            }
            NativeSenderRouteValue::Closed => {
                self.active.remove(&event.connection);
                if self.active.is_empty() {
                    // Keep the resolved route visible for completion/history across teardown.
                    return None;
                }
            }
        }

        let mut has_direct = false;
        let mut has_relay = false;
        for (conn, route) in &self.active {
            match route.or_else(|| self.last_known.get(conn).copied()) {
                Some(SendmeRoute::Direct) => has_direct = true,
                Some(SendmeRoute::Relay) => has_relay = true,
                Some(SendmeRoute::DirectAndRelay) => {
                    has_direct = true;
                    has_relay = true;
                }
                None => {}
            }
        }

        let aggregate = match (has_direct, has_relay) {
            (true, true) => SendmeRoute::DirectAndRelay,
            (true, false) => SendmeRoute::Direct,
            (false, true) => SendmeRoute::Relay,
            (false, false) => return None,
        };

        if self.last_emitted != Some(aggregate) {
            self.last_emitted = Some(aggregate);
            Some(aggregate)
        } else {
            None
        }
    }
}

#[cfg(windows)]
pub(crate) fn available_disk_space(path: &Path) -> std::io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available_to_caller: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }
    let target = existing_storage_ancestor(path)?;
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(unix)]
pub(crate) fn available_disk_space(path: &Path) -> std::io::Result<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let target = existing_storage_ancestor(path)?;
    let c_path = CString::new(target.as_os_str().as_bytes())?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Ok((stat.f_bavail as u64).saturating_mul(block_size))
}

pub(crate) fn evaluate_sendme_storage(
    same_volume: bool,
    zero_copy_move: bool,
    blob_free: u64,
    output_free: u64,
    payload_size: u64,
    local_bytes: u64,
) -> Result<(), NativeStoragePreflightError> {
    if payload_size == 0 {
        return Ok(());
    }
    let remaining_blob = payload_size.saturating_sub(local_bytes);
    if same_volume {
        let needed = if zero_copy_move {
            remaining_blob
        } else {
            remaining_blob.saturating_add(payload_size)
        };
        if output_free < needed {
            let recommend_croc = !zero_copy_move && output_free >= payload_size;
            let message = if recommend_croc {
                format!(
                    "Not enough free space for Sendme (needs {}; {} available). Switch to Croc instead, which only needs {}.",
                    format_size_unit(needed),
                    format_size_unit(output_free),
                    format_size_unit(payload_size),
                )
            } else {
                format!(
                    "Not enough free space to receive (needs {}; {} available). Free up space and try again.",
                    format_size_unit(needed),
                    format_size_unit(output_free),
                )
            };
            return Err(NativeStoragePreflightError {
                message,
                recommend_croc,
            });
        }
        return Ok(());
    }

    if blob_free < remaining_blob {
        let recommend_croc = output_free >= payload_size;
        let message = if recommend_croc {
            format!(
                "Not enough temporary space for Sendme (needs {}; {} available). Switch to Croc instead, which writes directly to your save folder where {} is available.",
                format_size_unit(remaining_blob),
                format_size_unit(blob_free),
                format_size_unit(output_free),
            )
        } else {
            format!(
                "Not enough temporary space to receive (needs {}; {} available). Free up space and try again.",
                format_size_unit(remaining_blob),
                format_size_unit(blob_free),
            )
        };
        return Err(NativeStoragePreflightError {
            message,
            recommend_croc,
        });
    }

    if output_free < payload_size {
        return Err(NativeStoragePreflightError {
            message: format!(
                "Not enough free space in your save folder (needs {}; {} available). Free up space and try again.",
                format_size_unit(payload_size),
                format_size_unit(output_free),
            ),
            recommend_croc: false,
        });
    }

    Ok(())
}

pub(super) fn desktop_sendme_storage_check(output_dir: Option<PathBuf>) -> NativeStorageCheck {
    let resolved_output = output_dir.unwrap_or_else(|| {
        dirs::download_dir().unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
    });
    NativeStorageCheck(Some(Arc::new(move |info| {
        let Ok(out_free) = available_disk_space(&resolved_output) else {
            return Ok(());
        };
        let same_vol = same_storage_volume(&info.blob_dir, &resolved_output);
        let blob_free = if same_vol {
            out_free
        } else {
            available_disk_space(&info.blob_dir).unwrap_or(out_free)
        };
        evaluate_sendme_storage(
            same_vol,
            same_vol && info.zero_copy_move,
            blob_free,
            out_free,
            info.payload_size,
            info.local_bytes,
        )
    })))
}

pub fn format_size_unit(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.2} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_speed_unit(speed_bps: f64) -> String {
    if speed_bps <= 0.0 {
        return "0 B/s".to_string();
    }
    let speed = speed_bps.round().max(0.0) as u64;
    format!("{}/s", format_size_unit(speed))
}

pub(super) fn format_elapsed_precise(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

pub(super) fn format_sender_request_bar(done: u64, total: u64, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let total = total.max(1);
    let done = done.min(total);
    if done >= total {
        return "#".repeat(width);
    }
    let filled = ((done as f64 / total as f64) * width as f64).floor() as usize;
    let mut bar = String::with_capacity(width);
    for idx in 0..width {
        if idx < filled {
            bar.push('#');
        } else if idx == filled {
            bar.push('>');
        } else {
            bar.push('-');
        }
    }
    bar
}

pub(super) fn format_sender_request_line(state: &SenderRequestRenderState) -> String {
    let _spinner = match (state.done_bytes / (256 * 1024)).wrapping_rem(4) {
        0 => '-',
        1 => '\\',
        2 => '|',
        _ => '/',
    };
    format!(
        "{} [{}]  [{}] {}/{}",
        state.hash_short,
        format_elapsed_precise(state.started_at.elapsed()),
        format_sender_request_bar(state.done_bytes, state.total_bytes, 36),
        format_size_unit(state.done_bytes),
        format_size_unit(state.total_bytes),
    )
}

// ── Byte-level reader for \r-delimited progress ────────────────────


pub(crate) fn spawn_sendme_sender(
    opts: SendmeSendOptions,
    skip_duplicates: bool,
    relay_mode: NativeRelayModeOption,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));

    spawn_worker(move || {
        let _ = tx.send(TransferMsg::Started);
        let paths = if skip_duplicates {
            match without_duplicate_send_files(opts.paths, &tx, &cancel2) {
                Ok(paths) => paths,
                Err(error) => {
                    let _ = tx.send(TransferMsg::Error(error.to_string()));
                    return;
                }
            }
        } else {
            opts.paths
        };
        let sender_blob_dir = sender_blob_base_dir(opts.blob_dir.as_deref());
        let payload_root_name = match derive_payload_root_name(&paths, &cancel2) {
            Ok(name) => name,
            Err(e) => {
                let message = if cancel2.load(Ordering::Relaxed) {
                    "Transfer cancelled".into()
                } else {
                    format!("Failed to prepare payload: {e}")
                };
                let _ = tx.send(TransferMsg::Error(message));
                return;
            }
        };

        let runtime = match shared_tokio_runtime() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(e));
                return;
            }
        };

        let (evt_tx, evt_rx) = mpsc::channel::<NativeSendmeEvent>();
        let app_handle: NativeSendmeAppHandle = Some(Arc::new(NativeSendmeEmitter::new(evt_tx)));
        let extra_direct_ips = if matches!(relay_mode, NativeRelayModeOption::Disabled) {
            crate::pairing::transport::local_lan_ips()
        } else {
            Vec::new()
        };
        let preparation = runtime.spawn(native_sendme_start_share(
            paths,
            payload_root_name,
            NativeSendOptions {
                relay_mode,
                ticket_type: NativeAddrInfoOptions::RelayAndAddresses,
                magic_ipv4_addr: None,
                magic_ipv6_addr: None,
                blob_dir: sender_blob_dir.clone(),
                jobs: None,
                cancel: Some(cancel2.clone()),
                complete_on_first_receiver: opts.one_shot,
                local_vpn: opts.local_vpn,
                local_vpn_flag: opts.local_vpn_flag,
                extra_direct_ips,
            },
            app_handle,
        ));

        // Forward hashing events while start_share is running, not after it returns.
        let mut early_events = std::collections::VecDeque::new();
        while !preparation.is_finished() {
            match evt_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(NativeSendmeEvent::PreparationProgress(progress)) => {
                    let _ = tx.send(TransferMsg::PreparationProgress(progress));
                }
                Ok(event) => early_events.push_back(event),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        while let Ok(event) = evt_rx.try_recv() {
            match event {
                NativeSendmeEvent::PreparationProgress(progress) => {
                    let _ = tx.send(TransferMsg::PreparationProgress(progress));
                }
                event => early_events.push_back(event),
            }
        }
        let share = runtime
            .block_on(preparation)
            .map_err(|error| format!("Preparation task stopped: {error}"))
            .and_then(|result| result.map_err(|error| format!("{error:#}")));
        let share = match share {
            Ok(result) => result,
            Err(e) => {
                let message = if cancel2.load(Ordering::Relaxed) {
                    "Transfer cancelled".into()
                } else {
                    format!("Failed to start sendme: {e}")
                };
                let _ = tx.send(TransferMsg::Error(message));
                return;
            }
        };

        if !cancel2.load(Ordering::Relaxed) {
            let _ = tx.send(TransferMsg::Code(share.ticket.clone()));
            let _ = tx.send(TransferMsg::Output(format!(
                "imported {} native, {}",
                share.entry_type,
                format_size_unit(share.size)
            )));
            let _ = tx.send(TransferMsg::Output(format!(
                "sendme receive {}",
                share.ticket
            )));
            let _ = tx.send(TransferMsg::WaitingForReceiver);
        }
        let mut last_progress_emit = Instant::now();
        let mut last_request_emit = Instant::now();
        let mut waiting_for_new_connection = false;
        let mut waiting_seen_zero_connections = false;
        let mut active_connection_count = 0usize;
        let mut cycle = SenderCycleState::default();
        let mut route_tracker = SenderRouteTracker::default();
        let emit_activity = |cycle: &mut SenderCycleState| {
            if !cycle.activity_emitted {
                let _ = tx.send(TransferMsg::SenderTransferActivity);
                cycle.activity_emitted = true;
                true
            } else {
                false
            }
        };
        let emit_upload_line = |done: u64, total: u64, speed_bps: f64| {
            let _ = tx.send(TransferMsg::Output(format!(
                "[3/4] Uploading ... {} / {} {}",
                format_size_unit(done),
                format_size_unit(total),
                format_speed_unit(speed_bps)
            )));
        };

        loop {
            if cancel2.load(Ordering::Relaxed) {
                let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                break;
            }

            match early_events
                .pop_front()
                .map(Ok)
                .unwrap_or_else(|| evt_rx.recv_timeout(Duration::from_millis(150)))
            {
                Ok(NativeSendmeEvent::PreparationProgress(_)) => {}
                Ok(NativeSendmeEvent::SendRoute(route_evt)) => {
                    if !opts.one_shot
                        && waiting_for_new_connection
                        && matches!(
                            route_evt.route,
                            NativeSenderRouteValue::Unknown | NativeSenderRouteValue::Closed
                        )
                    {
                        continue;
                    }
                    if let Some(route) = route_tracker.update(route_evt) {
                        let _ = tx.send(TransferMsg::SendmeRoute(Some(route)));
                    }
                }
                Ok(NativeSendmeEvent::PeerVpn(vpn)) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                Ok(NativeSendmeEvent::TransferStarted) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    if emit_activity(&mut cycle) {
                        let _ = tx.send(TransferMsg::Progress(0.0));
                    }
                }
                Ok(NativeSendmeEvent::TransferProgress {
                    done,
                    total,
                    speed_bps,
                }) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    emit_activity(&mut cycle);

                    let current_total = total.max(1);
                    let aggregate_done = done.min(current_total);
                    cycle.last_seen_total = current_total;
                    cycle.last_seen_speed_bps = speed_bps;

                    let progress = (aggregate_done as f32 / current_total as f32).clamp(0.0, 1.0);
                    if cycle.should_emit_progress(progress) {
                        cycle.progress_max = cycle.progress_max.max(progress);
                        cycle.last_progress_emit = Some(std::time::Instant::now());
                        let _ = tx.send(TransferMsg::SendmeSenderProgress {
                            done: aggregate_done,
                            total: current_total,
                            speed_bps,
                        });
                    }

                    let should_log = aggregate_done > cycle.last_logged_done || aggregate_done == 0;
                    if should_log && last_progress_emit.elapsed() >= Duration::from_millis(200) {
                        emit_upload_line(aggregate_done, current_total, speed_bps);
                        cycle.last_logged_done = aggregate_done;
                        last_progress_emit = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::SenderRequestStarted(started)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    emit_activity(&mut cycle);

                    let key = (started.connection_id, started.request_id);
                    if let Some(mut prev) = cycle.requests.remove(&key) {
                        prev.done_bytes = prev.total_bytes;
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(&prev)));
                    }
                    let state = SenderRequestRenderState {
                        _endpoint_id: started.endpoint_id,
                        _connection_id: started.connection_id,
                        _request_id: started.request_id,
                        _item_index: started.item_index,
                        hash_short: started.hash_short,
                        total_bytes: started.total_bytes.max(1),
                        done_bytes: 0,
                        started_at: Instant::now(),
                    };
                    let line = format_sender_request_line(&state);
                    cycle.requests.insert(key, state);
                    let _ = tx.send(TransferMsg::Output(line));
                }
                Ok(NativeSendmeEvent::SenderRequestProgress(progress_evt)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    emit_activity(&mut cycle);

                    let key = (progress_evt.connection_id, progress_evt.request_id);
                    let state = cycle
                        .requests
                        .entry(key)
                        .or_insert_with(|| SenderRequestRenderState {
                            _endpoint_id: "?".to_string(),
                            _connection_id: progress_evt.connection_id,
                            _request_id: progress_evt.request_id,
                            _item_index: 0,
                            hash_short: "?".to_string(),
                            total_bytes: progress_evt.done_bytes.max(1),
                            done_bytes: 0,
                            started_at: Instant::now(),
                        });
                    let next_done = progress_evt.done_bytes.min(state.total_bytes);
                    state.done_bytes = state.done_bytes.max(next_done);

                    if state.done_bytes == state.total_bytes
                        || state.done_bytes == 0
                        || last_request_emit.elapsed() >= Duration::from_millis(90)
                    {
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(state)));
                        last_request_emit = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::SenderRequestCompleted(completed_evt)) => {
                    if !opts.one_shot && waiting_for_new_connection {
                        continue;
                    }
                    let key = (completed_evt.connection_id, completed_evt.request_id);
                    if let Some(mut state) = cycle.requests.remove(&key) {
                        state.done_bytes = state.total_bytes;
                        let _ = tx.send(TransferMsg::Output(format_sender_request_line(&state)));
                    }
                }
                Ok(NativeSendmeEvent::ActiveConnectionCount(count)) => {
                    active_connection_count = count;
                    let _ = tx.send(TransferMsg::ActiveTransfers(count));
                    if !opts.one_shot && waiting_for_new_connection {
                        if count == 0 {
                            waiting_seen_zero_connections = true;
                        } else if waiting_seen_zero_connections {
                            waiting_for_new_connection = false;
                            waiting_seen_zero_connections = false;
                            emit_activity(&mut cycle);
                        }
                        continue;
                    }
                    if count > 0 {
                        emit_activity(&mut cycle);
                    }
                }
                Ok(NativeSendmeEvent::TransferCompleted) => {
                    if cycle.last_seen_total > 0 {
                        emit_upload_line(cycle.last_seen_total, cycle.last_seen_total, cycle.last_seen_speed_bps);
                    }
                    let _ = tx.send(TransferMsg::Progress(1.0));
                    let _ = tx.send(TransferMsg::Output(
                        "finished sending to client".to_string(),
                    ));
                    if opts.one_shot {
                        let _ = tx.send(TransferMsg::PeerDisconnected);
                        break;
                    } else {
                        let _ = tx.send(TransferMsg::WaitingForReceiver);
                        waiting_for_new_connection = true;
                        // The native sender has already drained this cycle. The next
                        // receiver can start directly with a payload request.
                        waiting_seen_zero_connections = true;
                        cycle.reset();
                        route_tracker.reset();
                    }
                }
                Ok(NativeSendmeEvent::TransferInterrupted) if opts.one_shot => {
                    cycle.reset();
                    route_tracker.reset();
                    let _ = tx.send(TransferMsg::ReceiverDisconnected);
                }
                Ok(NativeSendmeEvent::TransferFailed | NativeSendmeEvent::TransferInterrupted) => {
                    if opts.one_shot {
                        // Written/queued byte counts are not proof of delivery.
                        // Never turn an explicit provider failure into a peer
                        // disconnect that the UI may interpret as success.
                        let _ = tx.send(TransferMsg::Error(
                            "Sendme transfer failed on sender side".to_string(),
                        ));
                        break;
                    } else {
                        if waiting_for_new_connection {
                            continue;
                        }
                        let _ = tx.send(TransferMsg::Output(
                            "sender cycle ended unexpectedly; waiting for receiver".to_string(),
                        ));
                        let _ = tx.send(TransferMsg::WaitingForReceiver);
                        waiting_for_new_connection = true;
                        waiting_seen_zero_connections = active_connection_count == 0;
                        cycle.reset();
                        route_tracker.reset();
                        continue;
                    }
                }
                Ok(NativeSendmeEvent::ReceiveStarted)
                | Ok(NativeSendmeEvent::ReceiveReadingMetadata)
                | Ok(NativeSendmeEvent::ReceiveRoute(_))
                | Ok(NativeSendmeEvent::ReceiveProgress { .. })
                | Ok(NativeSendmeEvent::ReceiveCompleted)
                | Ok(NativeSendmeEvent::ReceiveOutput { .. })
                | Ok(NativeSendmeEvent::ReceiveExportStarted)
                | Ok(NativeSendmeEvent::ReceiveExportProgress { .. }) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if opts.one_shot {
                        let _ = tx.send(TransferMsg::Error(
                            "Sender event stream ended before delivery was confirmed".to_string(),
                        ));
                    } else {
                        let _ = tx.send(TransferMsg::Error(
                            "Send session ended before transfer completed".to_string(),
                        ));
                    }
                    break;
                }
            }
        }

        // Join the endpoint and store before releasing the cache's file handles.
        runtime.block_on(async {
            let _ = share.router.shutdown().await;
        });
        let share_dir = share.blobs_data_dir.clone();
        drop(share);
        remove_dir_sync_with_retries(&share_dir);
        // A cancelled transfer must never clean a different sender's new cache.
        if !cancel2.load(Ordering::Relaxed) {
            if let Some(blob_base) = sender_blob_dir.as_ref() {
                if let Some(parent) = share_dir.parent() {
                    if parent == blob_base.as_path() {
                        let _ = fs::remove_dir(blob_base);
                    }
                }
            }
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: None })
}
pub(super) fn get_dir_size_capped(path: &Path, cancel: &AtomicBool, budget: &mut u64) -> Result<u64, String> {
    let mut total = 0;
    if *budget == 0 {
        return Ok(0);
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Transfer cancelled".into());
            }
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                total += get_dir_size_capped(&entry.path(), cancel, budget)?;
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total += m.len();
                }
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
pub(super) fn cleanup_sendme_send_dirs(base_dir: &Path) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with(".sendme-send-") {
            let _ = fs::remove_dir_all(path);
        }
    }
}

// ── Sendme Receive ─────────────────────────────────────────────────

pub(super) fn emit_export_progress(tx: &mpsc::Sender<TransferMsg>, done: u64, total: u64) {
    let _ = tx.send(TransferMsg::Output(format!(
        "[4/4] Writing... {} / {}",
        format_size_unit(done),
        format_size_unit(total.max(done).max(1))
    )));
    if total > 0 {
        let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
        let _ = tx.send(TransferMsg::Progress(progress));
    }
}

pub(super) fn send_storage_preflight_error(tx: &mpsc::Sender<TransferMsg>, storage: Option<&NativeStoragePreflightError>) -> bool {
    let Some(storage) = storage else {
        return false;
    };
    let msg = if storage.recommend_croc {
        TransferMsg::SendmeRecommendCroc(storage.message.clone())
    } else {
        TransferMsg::Error(storage.message.clone())
    };
    let _ = tx.send(msg);
    true
}

pub fn sendme_receive(
    opts: SendmeReceiveOptions,
    _binary_path: &str,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_sendme_receiver(opts, NativeRelayModeOption::Default)
}

pub fn sendme_receive_with_relay_mode(
    opts: SendmeReceiveOptions,
    relay_mode: NativeRelayModeOption,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    spawn_sendme_receiver(opts, relay_mode)
}

pub(super) struct SendmeReceiveEnv {
    pub(super) _cache: std::sync::MutexGuard<'static, ()>,
    pub(super) lock_waited: Duration,
    pub(super) runtime: &'static tokio::runtime::Runtime,
    pub(super) evt_rx: mpsc::Receiver<NativeSendmeEvent>,
    pub(super) app_handle: NativeSendmeAppHandle,
    pub(super) storage_check: NativeStorageCheck,
}

pub(super) fn init_sendme_receive_env(
    tx: &mpsc::Sender<TransferMsg>,
    cancel: &AtomicBool,
    output_dir: Option<PathBuf>,
) -> Option<SendmeReceiveEnv> {
    let lock_wait_started = Instant::now();
    let cache = SENDME_RECEIVE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let lock_waited = lock_wait_started.elapsed();
    if cancel.load(Ordering::Relaxed) {
        let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
        return None;
    }
    let _ = tx.send(TransferMsg::Started);
    let runtime = match shared_tokio_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            let _ = tx.send(TransferMsg::Error(e));
            return None;
        }
    };
    let (evt_tx, evt_rx) = mpsc::channel::<NativeSendmeEvent>();
    let app_handle: NativeSendmeAppHandle = Some(Arc::new(NativeSendmeEmitter::new(evt_tx)));
    let storage_check = desktop_sendme_storage_check(output_dir);
    Some(SendmeReceiveEnv {
        _cache: cache,
        lock_waited,
        runtime,
        evt_rx,
        app_handle,
        storage_check,
    })
}

pub(super) fn spawn_sendme_receiver(
    opts: SendmeReceiveOptions,
    relay_mode: NativeRelayModeOption,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));
    let (shutdown, receive_shutdown) = mpsc::channel();

    spawn_worker(move || {
        // Keep this alive until the runtime and store have shut down.
        let _shutdown = shutdown;
        let tx = tx;
        let Some(env) = init_sendme_receive_env(&tx, &cancel2, opts.output_dir.clone()) else {
            return;
        };
        let verification_deadline = opts.verification_deadline.map(|deadline| deadline + env.lock_waited);
        let runtime = env.runtime;
        let evt_rx = env.evt_rx;
        let task = runtime.spawn(native_sendme_download(
            opts.ticket.clone(),
            NativeReceiveOptions {
                output_dir: opts.output_dir.clone(),
                relay_mode,
                magic_ipv4_addr: None,
                magic_ipv6_addr: None,
                blob_dir: opts.blob_dir.clone(),
                overwrite: opts.overwrite,
                verification_deadline,
                cancel: Some(cancel2.clone()),
                storage_check: env.storage_check,
                local_vpn: opts.local_vpn,
            },
            env.app_handle,
        ));

        let mut last_progress_log = Instant::now();
        let mut last_progress_emit = Instant::now() - Duration::from_millis(90);
        let mut last_export_emit = Instant::now() - Duration::from_millis(90);
        let mut verified = false;
        loop {
            if cancel2.load(Ordering::Relaxed) {
                // The native task observes this flag and flushes the partial
                // store. Aborting it would skip that persistence step.
                break;
            }

            match evt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(NativeSendmeEvent::ReceiveStarted) => {
                    let _ = tx.send(TransferMsg::SendmeTicketStatus("Finding the sender"));
                }
                Ok(NativeSendmeEvent::ReceiveReadingMetadata) => {
                    let _ = tx.send(TransferMsg::SendmeTicketStatus(SENDME_METADATA_STATUS));
                }
                Ok(NativeSendmeEvent::ReceiveRoute(route)) => {
                    let _ = tx.send(TransferMsg::SendmeRoute(route));
                }
                Ok(NativeSendmeEvent::PeerVpn(vpn)) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                Ok(NativeSendmeEvent::ReceiveProgress {
                    done,
                    total,
                    speed_bps,
                }) => {
                    if !verified {
                        verified = true;
                        let _ = tx.send(TransferMsg::SendmeReceiveVerified);
                    }
                    // Coalesce to 90 ms like the sender loop: the native
                    // emitter can fire per chunk, and the UI channel is
                    // unbounded, so forwarding every event floods it faster
                    // than the UI drains (600-800 msgs/frame).
                    if done == 0 || done >= total || last_progress_emit.elapsed() >= Duration::from_millis(90) {
                        last_progress_emit = Instant::now();
                        if total > 0 {
                            let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                            let _ = tx.send(TransferMsg::Progress(progress));
                        }
                        let _ = tx.send(TransferMsg::SendmeReceiveProgress {
                            done,
                            total,
                            speed_bps,
                        });
                    }
                    // Progress lines are UI metrics; throttle them so the log
                    // and channel are not flooded by per-chunk events.
                    if last_progress_log.elapsed() >= Duration::from_millis(200) {
                        let _ = tx.send(TransferMsg::Output(format!(
                            "[3/4] Downloading ... {} / {} {}",
                            format_size_unit(done),
                            format_size_unit(total.max(done).max(1)),
                            format_speed_unit(speed_bps)
                        )));
                        let _ = tx.send(TransferMsg::Output(format!(
                            "n native r {}/{} i 0 # recv",
                            done,
                            total.max(done).max(1)
                        )));
                        last_progress_log = Instant::now();
                    }
                }
                Ok(NativeSendmeEvent::ReceiveCompleted) => {
                    let _ = tx.send(TransferMsg::Progress(1.0));
                }
                Ok(NativeSendmeEvent::ReceiveOutput { path, wrapped }) => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                Ok(NativeSendmeEvent::ReceiveExportStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[4/4] Writing files to disk...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportProgress { done, total }) => {
                    if done >= total || last_export_emit.elapsed() >= Duration::from_millis(90) {
                        last_export_emit = Instant::now();
                        emit_export_progress(&tx, done, total);
                    }
                }
                Ok(NativeSendmeEvent::PreparationProgress(_))
                | Ok(NativeSendmeEvent::TransferStarted)
                | Ok(NativeSendmeEvent::TransferProgress { .. })
                | Ok(NativeSendmeEvent::SendRoute(_))
                | Ok(NativeSendmeEvent::SenderRequestStarted(_))
                | Ok(NativeSendmeEvent::SenderRequestProgress(_))
                | Ok(NativeSendmeEvent::SenderRequestCompleted(_))
                | Ok(NativeSendmeEvent::TransferCompleted)
                | Ok(NativeSendmeEvent::TransferFailed)
                | Ok(NativeSendmeEvent::TransferInterrupted)
                | Ok(NativeSendmeEvent::ActiveConnectionCount(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Channel is dead but the native task may still be
                    // running: recv_timeout returns immediately, so park
                    // briefly instead of busy-spinning on is_finished().
                    thread::sleep(Duration::from_millis(100));
                }
            }

            if task.is_finished() {
                break;
            }
        }

        while let Ok(evt) = evt_rx.try_recv() {
            match evt {
                NativeSendmeEvent::ReceiveOutput { path, wrapped } => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                NativeSendmeEvent::ReceiveProgress { done, total, .. } if total > 0 => {
                    let progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                    let _ = tx.send(TransferMsg::Progress(progress));
                }
                NativeSendmeEvent::ReceiveRoute(route) => {
                    let _ = tx.send(TransferMsg::SendmeRoute(route));
                }
                NativeSendmeEvent::PeerVpn(vpn) => {
                    let _ = tx.send(TransferMsg::PeerVpn(vpn));
                }
                _ => {}
            }
        }

        let result = runtime.block_on(async move { task.await });
        if cancel2.load(Ordering::Relaxed) {
            let message = match result {
                Ok(Ok(_)) => "Transfer cancelled".to_string(),
                Ok(Err(error)) if error.to_string() == "Operation cancelled" => "Transfer cancelled".to_string(),
                Ok(Err(error)) => format!("Transfer cancelled; receiver shutdown failed: {error:#}"),
                Err(error) => format!("Transfer cancelled; receiver task stopped unexpectedly: {error}"),
            };
            let _ = tx.send(TransferMsg::Error(message));
            return;
        }
        match result {
            Ok(Ok(receive)) => {
                let _ = tx.send(TransferMsg::Output(receive.message.to_lowercase()));
                let _ = tx.send(TransferMsg::Progress(1.0));
                let _ = tx.send(TransferMsg::Completed);
            }
            Ok(Err(e)) => {
                if send_storage_preflight_error(&tx, e.downcast_ref::<NativeStoragePreflightError>()) {
                    return;
                }
                let message = format!("{e:#}");
                let event = if e.is::<sendme_native::core::receive::SenderUnavailable>() {
                    TransferMsg::SendmeSenderUnavailable(message)
                } else {
                    TransferMsg::Error(message)
                };
                let _ = tx.send(event);
            }
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(format!(
                    "Receive task ended unexpectedly: {}",
                    e
                )));
            }
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: Some(receive_shutdown) })
}

/// Tries to complete the receive by exporting blobs that are already fully cached locally.
/// Returns a channel that sends `Completed` if successful or `Error("blobs-incomplete")` if not.
/// Callers should fall back to a full `sendme_receive` if they get `blobs-incomplete`.
pub fn sendme_check_local(
    opts: SendmeReceiveOptions,
) -> (mpsc::Receiver<TransferMsg>, ProcessHandle) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    let child_pid = Arc::new(std::sync::Mutex::new(None));

    spawn_worker(move || {
        let Some(env) = init_sendme_receive_env(&tx, &cancel2, opts.output_dir.clone()) else {
            return;
        };
        let runtime = env.runtime;
        let evt_rx = env.evt_rx;
        let ticket = opts.ticket.clone();
        let output_dir = opts.output_dir.clone();
        let blob_dir = opts.blob_dir.clone();
        let overwrite = opts.overwrite;
        let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
        let mut abort_tx = Some(abort_tx);
        let mut task = runtime.spawn(async move {
            native_check_and_export_local_in_with_check(
                &ticket,
                output_dir,
                env.app_handle,
                blob_dir,
                overwrite,
                Some(abort_rx),
                env.storage_check,
            )
            .await
        });

        // Forward events to the transfer channel while task runs
        loop {
            if cancel2.load(Ordering::Relaxed) {
                if let Some(signal) = abort_tx.take() {
                    let _ = signal.send(());
                }
                let finished = runtime.block_on(async {
                    tokio::time::timeout(Duration::from_secs(2), &mut task).await
                });
                if finished.is_err() {
                    task.abort();
                    let _ = runtime.block_on(task);
                }
                let _ = tx.send(TransferMsg::Error("Transfer cancelled".to_string()));
                return;
            }
            match evt_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(NativeSendmeEvent::ReceiveStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[local] Blobs complete locally, exporting...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportStarted) => {
                    let _ = tx.send(TransferMsg::Output(
                        "[4/4] Writing files to disk...".to_string(),
                    ));
                }
                Ok(NativeSendmeEvent::ReceiveExportProgress { done, total }) => {
                    emit_export_progress(&tx, done, total);
                }
                Ok(NativeSendmeEvent::ReceiveCompleted) => {
                    let _ = tx.send(TransferMsg::Progress(1.0));
                }
                Ok(NativeSendmeEvent::ReceiveOutput { path, wrapped }) => {
                    let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Park instead of spinning: the emitter is gone but the
                    // task may still finish; loop head checks cancel/task.
                    thread::sleep(Duration::from_millis(100));
                }
                _ => {}
            }
            if task.is_finished() {
                break;
            }
        }

        let result = runtime.block_on(async { task.await });
        for event in evt_rx.try_iter() {
            if let NativeSendmeEvent::ReceiveOutput { path, wrapped } = event {
                let _ = tx.send(TransferMsg::ReceiveOutput { path, wrapped });
            }
        }
        match result {
            Ok(Ok(true)) => {
                // Successfully exported from local blobs
                let _ = tx.send(TransferMsg::Progress(1.0));
                let _ = tx.send(TransferMsg::Completed);
            }
            Ok(Ok(false)) => {
                // Blobs not complete locally — caller should do full receive
                let _ = tx.send(TransferMsg::Error("blobs-incomplete".to_string()));
            }
            Ok(Err(e)) => {
                if send_storage_preflight_error(&tx, e.downcast_ref::<NativeStoragePreflightError>()) {
                    return;
                }
                let _ = tx.send(TransferMsg::Error(format!("{e}")));
            }
            Err(e) => {
                let _ = tx.send(TransferMsg::Error(format!("Local check task failed: {e}")));
            }
        }
    });

    (rx, ProcessHandle { cancel, child_pid, receive_shutdown: None })
}




pub fn cleanup_sendme_receive_artifacts_for_ticket(ticket_str: &str, blob_dir: Option<&Path>) {
    match blob_dir {
        Some(path) => native_cleanup_sendme_receive_artifacts_for_ticket_in(
            ticket_str,
            Some(path.to_path_buf()),
        ),
        None => native_cleanup_sendme_receive_artifacts_for_ticket(ticket_str),
    }
}

pub fn get_sendme_blob_directory_size(ticket_str: &str, blob_dir: Option<&Path>) -> u64 {
    match blob_dir {
        Some(path) => native_local_ticket_size_on_disk_in(ticket_str, Some(path.to_path_buf())),
        None => native_local_ticket_size_on_disk(ticket_str),
    }
}

pub(crate) fn preview_sendme_diff(
    old_ticket: String,
    new_ticket: String,
    blob_dir: PathBuf,
    relay_mode: NativeRelayModeOption,
    verification_deadline: Option<Instant>,
) -> (mpsc::Receiver<Result<Option<NativeCollectionDiff>, String>>, Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = Arc::clone(&cancel);
    spawn_worker(move || {
        let result = shared_tokio_runtime().and_then(|runtime| {
            runtime
                .block_on(native_preview_collection_diff(
                    &old_ticket,
                    &new_ticket,
                    &blob_dir,
                    relay_mode,
                    verification_deadline,
                    Some(cancel2),
                ))
                .map_err(|error| error.to_string())
        });
        let _ = tx.send(result);
    });
    (rx, cancel)
}

pub(crate) fn rekey_sendme_store(
    old_ticket: &str,
    new_ticket: &str,
    blob_dir: &Path,
) -> Result<bool, String> {
    let _cache = SENDME_RECEIVE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let runtime = shared_tokio_runtime()?;
    runtime
        .block_on(native_rekey_recv_store(old_ticket, new_ticket, blob_dir))
        .map_err(|error| error.to_string())
}

/// Deletes a single verified `.sendme-recv-<64-hex>` directory under
/// `SENDME_RECEIVE_LOCK` so concurrent receive startup or re-keying cannot
/// overlap with recursive deletion, and redirects (symlinks/junctions) even
/// within `blob_dir` are refused.
pub(crate) fn delete_verified_sendme_store(blob_dir: &Path, dir: &Path) -> Result<(), String> {
    let _cache = SENDME_RECEIVE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return Err("Could not verify saved partial folder. Your existing files were kept.".to_string());
    };
    let name_ok = name
        .strip_prefix(".sendme-recv-")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if !name_ok {
        return Err("Could not verify saved partial folder. Your existing files were kept.".to_string());
    }
    if !dir.exists() && std::fs::symlink_metadata(dir).is_err() {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|_| "Could not verify saved partial folder. Your existing files were kept.".to_string())?;
    if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
        return Err("Could not verify saved partial folder. Your existing files were kept.".to_string());
    }
    let canonical_ok = std::fs::canonicalize(dir)
        .ok()
        .zip(std::fs::canonicalize(blob_dir).ok())
        .is_some_and(|(d, b)| d == b.join(name));
    if !canonical_ok {
        return Err("Could not verify saved partial folder. Your existing files were kept.".to_string());
    }
    if dir.join(sendme_native::core::storage::EXPORT_MOVED_MARKER).exists() {
        return Err("Cannot delete saved files while they are being saved. Your existing files were kept.".to_string());
    }
    remove_dir_sync_with_retries(dir);
    if dir.exists() {
        Err("Could not delete old partial files completely; some partial files may have been removed.".to_string())
    } else {
        Ok(())
    }
}

