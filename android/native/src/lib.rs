mod pairing;

use jni::{
    objects::{JClass, JString},
    sys::{jboolean, jstring},
    JNIEnv,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static CANCEL: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
static EVENTS: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
static TRACING_INIT: std::sync::Once = std::sync::Once::new();

struct NativeLogVisitor {
    message: String,
    fields: String,
}

impl NativeLogVisitor {
    fn push_field(&mut self, name: &str, args: std::fmt::Arguments<'_>) {
        if !self.fields.is_empty() {
            self.fields.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(&mut self.fields, "{name}={args}");
    }
}

impl tracing::field::Visit for NativeLogVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.push_field(field.name(), format_args!("{value:?}"));
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_owned();
        } else {
            self.push_field(field.name(), format_args!("{value}"));
        }
    }
}

fn into_jstring(env: JNIEnv, text: String) -> jstring {
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

struct NativeLogSubscriber;

impl tracing::Subscriber for NativeLogSubscriber {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        let level = *metadata.level();
        let target = metadata.target();
        if target.starts_with("noq_proto") || target.starts_with("noq_udp") {
            return level == tracing::Level::ERROR;
        }
        level <= tracing::Level::WARN
            || (target.starts_with("sendme") && level <= tracing::Level::INFO)
            || (target == "iroh::socket::transports::relay::actor"
                && level <= tracing::Level::INFO)
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if !self.enabled(event.metadata()) {
            return;
        }
        let mut visitor = NativeLogVisitor {
            message: String::new(),
            fields: String::new(),
        };
        event.record(&mut visitor);
        let meta = event.metadata();
        let mut line = format!("[{}] {}: {}", meta.level(), meta.target(), visitor.message);
        if !visitor.fields.is_empty() {
            line.push(' ');
            line.push_str(&visitor.fields);
        }
        if line.len() > 400 {
            let mut cut = 400;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str("...");
        }
        crate::event("log", &line);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

fn ensure_tracing_initialized() {
    TRACING_INIT.call_once(|| {
        let _ = tracing::subscriber::set_global_default(NativeLogSubscriber);
    });
}
#[cfg(target_os = "android")]
static ANDROID_DNS_CONTEXT: OnceLock<jni22::refs::Global<jni22::objects::JObject<'static>>> = OnceLock::new();
#[cfg(target_os = "android")]
static ANDROID_DNS_INIT: std::sync::Once = std::sync::Once::new();
fn event(kind: &str, payload: &str) {
    let mut q = EVENTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    queue_event(&mut q, kind, payload);
}
fn queue_event(q: &mut Vec<Value>, kind: &str, payload: &str) {
    if kind == "receive-export-progress" {
        if let Some(last) = q.iter().rposition(|e| e["kind"] == kind) {
            let previous = q[last]["payload"].as_str().unwrap_or("");
            if previous.split(':').nth(1) == payload.split(':').nth(1) {
                q[last]["payload"] = json!(payload);
                return;
            }
        }
    } else if matches!(kind, "receive-progress" | "transfer-progress" | "preparation-progress") {
        let mut count = 0usize;
        let mut last_idx = None;
        for (i, e) in q.iter().enumerate() {
            if e["kind"] == kind {
                count += 1;
                last_idx = Some(i);
            }
        }
        if let Some(last) = last_idx {
            let previous = q[last]["payload"].as_str().unwrap_or("");
            if previous.split(':').next() == payload.split(':').next() {
                q[last]["payload"] = json!(payload);
                return;
            }
            // Keep the baseline, first advancing sample (first-byte timing),
            // and latest sample. Coalesce later samples without reordering any
            // route changes or completion events relative to the latest one.
            if count >= 3 { q.remove(last); }
        }
    }
    if q.len() >= 256 {
        // Progress/log bursts must not evict a route change or completion before
        // Android's next poll. These samples can be superseded safely.
        let discard = q.iter().position(|e| {
            matches!(
                e["kind"].as_str(),
                Some(
                    "log"
                        | "receive-progress"
                        | "receive-export-progress"
                        | "transfer-progress"
                        | "preparation-progress"
                        | "sender-request-progress"
                        | "send-paths"
                        | "receive-paths"
                )
            )
        }).unwrap_or(0);
        q.remove(discard);
    }
    let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    q.push(json!({"kind":kind,"payload":payload,"atMs":at_ms}));
}
#[cfg(test)]
mod event_queue_tests {
    #[test]
    fn progress_burst_retains_path_switch_and_completion() {
        let mut q = Vec::new();
        super::queue_event(&mut q, "receive-route", "relay");
        super::queue_event(&mut q, "receive-route", "direct");
        super::queue_event(&mut q, "transfer-completed", "");
        for n in 0..1000 { super::queue_event(&mut q, "receive-progress", &format!("{n}:1000:0")); }
        assert!(q.len() <= 256);
        let samples: Vec<_> = q.iter().filter(|e| e["kind"] == "receive-progress").map(|e| e["payload"].as_str().unwrap()).collect();
        assert_eq!(samples, ["0:1000:0", "1:1000:0", "999:1000:0"]);
        let routes: Vec<_> = q.iter().filter(|e| e["kind"] == "receive-route").map(|e| e["payload"].as_str().unwrap()).collect();
        assert_eq!(routes, ["relay", "direct"]);
        assert!(q.iter().any(|e| e["kind"] == "transfer-completed"));
    }

    #[test]
    fn native_log_subscriber_captures_warnings_into_event_queue() {
        super::EVENTS.get_or_init(Default::default).lock().unwrap().clear();
        let dispatch = tracing::Dispatch::new(super::NativeLogSubscriber);
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::warn!(target: "iroh::endpoint", "relay probe stalled");
        });
        let q = super::EVENTS.get_or_init(Default::default).lock().unwrap().clone();
        assert!(q.iter().any(|e| {
            e["kind"] == "log"
                && e["payload"].as_str().is_some_and(|s| s.contains("relay probe stalled"))
        }));
    }
}
static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();

fn shared_runtime() -> anyhow::Result<&'static tokio::runtime::Runtime> {
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Runtime::new().map_err(|e| format!("Failed to create runtime: {e}"))
    }) {
        Ok(rt) => Ok(rt),
        Err(err) => Err(anyhow::anyhow!("{err}")),
    }
}

struct Emitter;
#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_inspectCache(
    mut env: JNIEnv, _: JClass, ticket: JString, base: JString,
) -> jstring {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Value> {
        let ticket: String = env.get_string(&ticket)?.into();
        let base: String = env.get_string(&base)?.into();
        let cache = shared_runtime()?.block_on(sendme::core::cache::inspect(&ticket, std::path::Path::new(&base)))?;
        Ok(serde_json::to_value(cache)?)
    }));
    let value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"error":format!("{error:#}")}),
        Err(_) => json!({"error":"Could not inspect saved receive data"}),
    };
    into_jstring(env, value.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_previewSendmeDiff(
    mut env: JNIEnv,
    _: JClass,
    old_ticket: JString,
    new_ticket: JString,
    base: JString,
    custom_iroh_relay: JString,
    local_only: jboolean,
    timeout_ms: i64,
) -> jstring {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Value> {
        let old_ticket: String = env.get_string(&old_ticket)?.into();
        let new_ticket: String = env.get_string(&new_ticket)?.into();
        let base: String = env.get_string(&base)?.into();
        let custom_relay: String = env.get_string(&custom_iroh_relay)?.into();
        let relay_mode = resolve_relay_mode(
            local_only != 0,
            (!custom_relay.trim().is_empty()).then_some(custom_relay.as_str()),
        )?;
        let deadline = (timeout_ms > 0)
            .then(|| std::time::Instant::now() + Duration::from_millis(timeout_ms as u64));
        let cancel = {
            let mut current = CANCEL
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            anyhow::ensure!(
                current.is_none(),
                "Another native operation is still running"
            );
            let cancel = Arc::new(AtomicBool::new(STOP_REQUESTED.swap(false, Ordering::SeqCst)));
            *current = Some(cancel.clone());
            cancel
        };
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *CANCEL.get().unwrap().lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let _guard = Clear;
        let diff = shared_runtime()?.block_on(sendme::preview_collection_diff(
            &old_ticket,
            &new_ticket,
            std::path::Path::new(&base),
            relay_mode,
            deadline,
            Some(cancel),
        ))?;
        match diff {
            Some(d) if d.has_changes() && d.has_overlap() => {
                let mut value = serde_json::to_value(&d)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.insert("hasDiff".into(), json!(true));
                }
                Ok(value)
            }
            _ => Ok(json!({"hasDiff": false})),
        }
    }));
    let value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"hasDiff": false, "error": format!("{error:#}")}),
        Err(_) => json!({"hasDiff": false, "error": "Could not preview Sendme file changes"}),
    };
    into_jstring(env, value.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_rekeySendmeStore(
    mut env: JNIEnv,
    _: JClass,
    old_ticket: JString,
    new_ticket: JString,
    base: JString,
) -> jstring {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Value> {
        let old_ticket: String = env.get_string(&old_ticket)?.into();
        let new_ticket: String = env.get_string(&new_ticket)?.into();
        let base: String = env.get_string(&base)?.into();
        {
            let mut current = CANCEL
                .get_or_init(Default::default)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            anyhow::ensure!(
                current.is_none(),
                "Another native operation is still running"
            );
            *current = Some(Arc::new(AtomicBool::new(false)));
        }
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                *CANCEL.get().unwrap().lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        let _guard = Clear;
        let rekeyed = shared_runtime()?.block_on(sendme::rekey_recv_store(
            &old_ticket,
            &new_ticket,
            std::path::Path::new(&base),
        ))?;
        Ok(json!({"rekeyed": rekeyed}))
    }));
    let value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"rekeyed": false, "error": format!("{error:#}")}),
        Err(_) => json!({"rekeyed": false, "error": "Could not reuse saved Sendme data"}),
    };
    into_jstring(env, value.to_string())
}
fn check_sendme_relay() -> anyhow::Result<Value> {
    shared_runtime()?.block_on(async {
        match sendme::check_public_relay().await {
            Ok((relays, elapsed_ms)) => Ok(json!({"reachable": true, "relays": relays, "elapsedMs": elapsed_ms})),
            Err(error) => {
                let text = format!("{error:#}");
                if text.contains("No Sendme public relay connection established within 20 seconds") {
                    Ok(json!({
                        "reachable": false,
                        "message": "No Sendme public relay connection established within 20 seconds from this phone."
                    }))
                } else {
                    Err(error)
                }
            }
        }
    })
}

fn check_custom_sendme_relay(url: &str) -> anyhow::Result<Value> {
    shared_runtime()?.block_on(async {
        match sendme::check_custom_relay(url).await {
            Ok((normalized, elapsed_ms)) => Ok(json!({"reachable": true, "url": normalized, "elapsedMs": elapsed_ms})),
            Err(error) => Ok(json!({"reachable": false, "message": format!("{error:#}")})),
        }
    })
}

fn resolve_relay_mode(
    local_only: bool,
    custom_relay_url: Option<&str>,
) -> anyhow::Result<sendme::RelayModeOption> {
    if local_only {
        return Ok(sendme::RelayModeOption::Disabled);
    }
    let Some(raw) = custom_relay_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(sendme::RelayModeOption::Default);
    };
    let parsed = sendme::parse_custom_relay_url(raw)?;
    Ok(sendme::RelayModeOption::Custom(parsed))
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_checkSendmeRelay(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let value = std::panic::catch_unwind(check_sendme_relay);
    let result = match value {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"reachable":false,"message":format!("{error:#}")}),
        Err(_) => json!({"reachable":false,"message":"Sendme relay check failed"}),
    };
    into_jstring(env, result.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_checkCustomSendmeRelay(
    mut env: JNIEnv,
    _: JClass,
    url: JString,
) -> jstring {
    let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Value> {
        let raw: String = env.get_string(&url)?.into();
        check_custom_sendme_relay(&raw)
    }));
    let result = match value {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"reachable":false,"message":format!("{error:#}")}),
        Err(_) => json!({"reachable":false,"message":"Custom Iroh relay check failed"}),
    };
    into_jstring(env, result.to_string())
}
impl sendme::EventEmitter for Emitter {
    fn emit_event(&self, n: &str) -> Result<(), String> {
        event(n, "");
        Ok(())
    }
    fn emit_event_with_payload(&self, n: &str, p: &str) -> Result<(), String> {
        event(n, p);
        Ok(())
    }
}
#[derive(Deserialize)]
struct Config {
    action: String,
    #[serde(default)]
    paths: Vec<PathBuf>,
    #[serde(default)]
    ticket: String,
    #[serde(default, rename = "ticketTimeoutMillis")]
    ticket_timeout_ms: Option<u64>,
    cache: PathBuf,
    output: PathBuf,
    #[serde(default = "root_name")]
    root: String,
    #[serde(default, rename = "internalFreeBytes")]
    internal_free_bytes: Option<u64>,
    #[serde(default, rename = "destFreeBytes")]
    dest_free_bytes: Option<u64>,
    #[serde(default = "default_true", rename = "destSameAsInternal")]
    dest_same_as_internal: bool,
    #[serde(default = "default_true", rename = "destDirectCroc")]
    dest_direct_croc: bool,
    #[serde(default, rename = "downloadsDirectCroc")]
    downloads_direct_croc: bool,
    #[serde(default, rename = "localVpn")]
    local_vpn: bool,
    #[serde(default, rename = "localOnly")]
    local_only: bool,
    #[serde(default, rename = "localLanIps")]
    local_lan_ips: Vec<String>,
    #[serde(default, rename = "customIrohRelay")]
    custom_iroh_relay: Option<String>,
    #[cfg(all(target_os = "android", feature = "descriptor-sources"))]
    #[serde(default, rename = "sourceRoot")]
    source_root: PathBuf,
    #[cfg(all(target_os = "android", feature = "descriptor-sources"))]
    #[serde(default, rename = "sourceDescriptors")]
    source_descriptors: std::collections::HashMap<PathBuf, i32>,
}
fn local_vpn_flag() -> Arc<AtomicBool> {
    static FLAG: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    FLAG.get_or_init(|| Arc::new(AtomicBool::new(false))).clone()
}
fn default_true() -> bool {
    true
}
fn root_name() -> String {
    "DataBeam_databeam".into()
}
#[cfg(all(target_os = "android", feature = "descriptor-sources"))]
fn source_files(config: &Config) -> anyhow::Result<Arc<std::collections::HashMap<PathBuf, Arc<std::fs::File>>>> {
    use std::{collections::HashMap, fs::File, os::fd::FromRawFd};

    let mut files = HashMap::new();
    if config.source_descriptors.is_empty() {
        return Ok(Arc::new(files));
    }
    let root = config.source_root.canonicalize()?;
    for (path, &fd) in &config.source_descriptors {
        anyhow::ensure!(path.is_absolute() && fd >= 0, "Invalid selected file descriptor");
        let parent = path.parent().ok_or_else(|| anyhow::anyhow!("Selected file has no parent"))?;
        anyhow::ensure!(parent.starts_with(&root) && parent.canonicalize()? == parent,
            "Selected file is outside the transfer source folder");
        anyhow::ensure!(std::fs::read_link(path)? == PathBuf::from(format!("databeam-fd:{fd}")),
            "Selected file descriptor changed");
        // Kotlin holds the original until this operation ends. Own a duplicate
        // so the store can finish reads and close its handles independently.
        let duplicate = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let file = unsafe { File::from_raw_fd(duplicate) };
        anyhow::ensure!(file.metadata()?.is_file(), "Selected source is not a regular file");
        files.insert(path.clone(), Arc::new(file));
    }
    Ok(Arc::new(files))
}

#[cfg(target_os = "android")]
fn live_internal_free_bytes(path: &std::path::Path) -> Option<u64> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let target = path.ancestors().find(|p| !p.as_os_str().is_empty() && p.exists())?;
    let c_path = CString::new(target.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let block_size = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
    Some((stat.f_bavail as u64).saturating_mul(block_size))
}

#[cfg(not(target_os = "android"))]
fn live_internal_free_bytes(_path: &std::path::Path) -> Option<u64> {
    None
}

fn format_space_bytes(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1_048_576 {
        format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn evaluate_android_sendme_storage(
    internal_free: Option<u64>,
    dest_free: Option<u64>,
    dest_same_as_internal: bool,
    dest_direct_croc: bool,
    downloads_direct_croc: bool,
    payload_size: u64,
    local_bytes: u64,
) -> Result<(), sendme::StoragePreflightError> {
    if payload_size == 0 {
        return Ok(());
    }
    let remaining_blob = payload_size.saturating_sub(local_bytes);
    // Internal Downloads / primary SAF still stream-copies staged files on /data (2x),
    // while moving blobs -> staging in place keeps external SD/USB saves at 1x internal.
    let needed_internal = if dest_same_as_internal {
        remaining_blob.saturating_add(payload_size)
    } else {
        remaining_blob
    };
    if !dest_same_as_internal {
        if let Some(d_free) = dest_free {
            if d_free < payload_size {
                return Err(sendme::StoragePreflightError {
                    message: format!(
                        "Not enough free space in the selected save folder (needs {}; {} available). Free up space and try again.",
                        format_space_bytes(payload_size),
                        format_space_bytes(d_free),
                    ),
                    recommend_croc: false,
                });
            }
        }
    }
    if let Some(i_free) = internal_free {
        if i_free < needed_internal {
            let ext_ok = dest_same_as_internal || dest_free.is_none_or(|f| f >= payload_size);
            let recommend_croc = if dest_same_as_internal {
                dest_direct_croc && i_free >= payload_size
            } else {
                ext_ok && i_free >= payload_size
            };
            let switch_folder_and_croc = dest_same_as_internal
                && !dest_direct_croc
                && downloads_direct_croc
                && i_free >= payload_size;
            let message = if recommend_croc {
                format!(
                    "Not enough free space for Sendme (needs {}; {} available). Switch to Croc instead, which only needs {}.",
                    format_space_bytes(needed_internal),
                    format_space_bytes(i_free),
                    format_space_bytes(payload_size),
                )
            } else if switch_folder_and_croc {
                format!(
                    "Not enough free space when copying to a custom folder (needs {}; {} available). Switch save location to Downloads / DataBeam and use Croc instead, which only needs {}, or free up space.",
                    format_space_bytes(needed_internal),
                    format_space_bytes(i_free),
                    format_space_bytes(payload_size),
                )
            } else {
                format!(
                    "Not enough free space to receive (needs {}; {} available). Free up space and try again.",
                    format_space_bytes(needed_internal),
                    format_space_bytes(i_free),
                )
            };
            return Err(sendme::StoragePreflightError {
                message,
                recommend_croc,
            });
        }
    }
    Ok(())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_supportsSendmeFileDescriptors(
    _: JNIEnv, _: JClass,
) -> jboolean {
    u8::from(cfg!(all(target_os = "android", feature = "descriptor-sources")))
}

fn run(c: Config) -> anyhow::Result<Value> {
    // Consume-and-clear under CANCEL lock so cancel() cannot race between
    // swapping STOP_REQUESTED and publishing the live cancel flag (and a
    // cancel during an active run never leaves STOP_REQUESTED set for the
    // next run).
    let cancel = {
        let mut current = CANCEL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(
            current.is_none(),
            "Another native operation is still running"
        );
        let cancel = Arc::new(AtomicBool::new(STOP_REQUESTED.swap(false, Ordering::SeqCst)));
        *current = Some(cancel.clone());
        cancel
    };
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            *CANCEL.get().unwrap().lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    let mut guard = Some(Clear);
    let rt = shared_runtime()?;
    rt.block_on(async {
        let local_vpn_state = local_vpn_flag();
        local_vpn_state.store(c.local_vpn, Ordering::Relaxed);
        let app: sendme::AppHandle = Some(Arc::new(Emitter));
        let relay_mode = resolve_relay_mode(c.local_only, c.custom_iroh_relay.as_deref())?;
        if c.action == "send" {
            #[cfg(all(target_os = "android", feature = "descriptor-sources"))]
            let source_files = source_files(&c)?;
            let share = sendme::start_share(
                c.paths,
                c.root,
                sendme::SendOptions {
                    blob_dir: Some(c.cache),
                    cancel: Some(cancel.clone()),
                    ticket_type: sendme::AddrInfoOptions::RelayAndAddresses,
                    relay_mode,
                    extra_direct_ips: if c.local_only {
                        c.local_lan_ips
                            .iter()
                            .filter_map(|s| s.trim().parse::<std::net::IpAddr>().ok())
                            .collect()
                    } else {
                        Vec::new()
                    },
                    local_vpn: c.local_vpn,
                    local_vpn_flag: Some(local_vpn_state),
                    #[cfg(all(target_os = "android", feature = "descriptor-sources"))]
                    source_files,
                    ..Default::default()
                },
                app,
            )
            .await?;
            event("ticket", &share.ticket);
            // A failed receiver does not destroy the share. Keep serving until the user stops.
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let shutdown_guard = guard.take();
            let (tx, rx) = tokio::sync::oneshot::channel();
            tokio::spawn(async move {
                // Keep CANCEL held and do not abort Router's AbortOnDropHandle
                // until router + store shutdown actually completes.
                let _guard = shutdown_guard;
                let res = share.router.shutdown().await;
                drop(share);
                drop(_guard);
                let _ = tx.send(res);
            });
            match tokio::time::timeout(Duration::from_secs(10), rx).await {
                Ok(Ok(res)) => res?,
                Ok(Err(_)) => return Err(anyhow::anyhow!("Sender shutdown task stopped unexpectedly")),
                Err(_) => return Err(anyhow::anyhow!("Timed out shutting down sender")),
            }
            Ok(json!({"status":"stopped"}))
        } else {
            anyhow::ensure!(c.action == "receive", "Unknown action");
            let cache_for_check = c.cache.clone();
            let internal_fallback = c.internal_free_bytes;
            let dest_free = c.dest_free_bytes;
            let dest_same = c.dest_same_as_internal;
            let dest_direct = c.dest_direct_croc;
            let downloads_direct = c.downloads_direct_croc;
            let storage_check = sendme::StorageCheck(Some(Arc::new(move |info| {
                let live_internal = live_internal_free_bytes(&cache_for_check).or(internal_fallback);
                let live_dest = if dest_same { live_internal.or(dest_free) } else { dest_free };
                evaluate_android_sendme_storage(
                    live_internal,
                    live_dest,
                    dest_same,
                    dest_direct,
                    downloads_direct,
                    info.payload_size,
                    info.local_bytes,
                )
            })));
            match sendme::download(
                c.ticket,
                sendme::ReceiveOptions {
                    output_dir: Some(c.output),
                    blob_dir: Some(c.cache),
                    overwrite: false,
                    verification_deadline: c.ticket_timeout_ms.map(|ms| std::time::Instant::now() + Duration::from_millis(ms)),
                    cancel: Some(cancel),
                    storage_check,
                    relay_mode,
                    local_vpn: c.local_vpn,
                    ..Default::default()
                },
                app,
            )
            .await
            {
                Ok(result) => Ok(json!({"status":"complete","path":result.file_path,"wrapped":result.wrapped})),
                Err(error) => {
                    if let Some(storage) = error.downcast_ref::<sendme::StoragePreflightError>() {
                        return Ok(json!({
                            "status": "error",
                            "message": storage.message,
                            "recommendCroc": storage.recommend_croc,
                        }));
                    }
                    Err(error)
                }
            }
        }
    })
}
#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_run(
    mut env: JNIEnv,
    _: JClass,
    input: JString,
) -> jstring {
    ensure_tracing_initialized();
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Value> {
            let text: String = env.get_string(&input)?.into();
            run(serde_json::from_str(&text)?)
        }));
    let value = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => json!({"status":"error","message":format!("{e:#}")}),
        Err(_) => json!({"status":"error","message":"Native engine panic"}),
    };
    into_jstring(env, value.to_string())
}
#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_poll(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let values = std::mem::take(&mut *EVENTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()));
    into_jstring(env, serde_json::to_string(&values).unwrap_or_else(|_| "[]".to_string()))
}
#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_cancel(_: JNIEnv, _: JClass) {
    let current = CANCEL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(c) = current.as_ref() {
        c.store(true, Ordering::Relaxed);
    } else {
        STOP_REQUESTED.store(true, Ordering::SeqCst);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_isDirectLanTicket(
    mut env: JNIEnv,
    _: JClass,
    ticket: JString,
) -> jni::sys::jboolean {
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = env
            .get_string(&ticket)
            .map(String::from)
            .unwrap_or_default();
        sendme::is_direct_lan_ticket(&text)
    }))
    .unwrap_or(false);
    u8::from(ok)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_hash(
    mut env: JNIEnv,
    _: JClass,
    ticket: JString,
) -> jstring {
    let hash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = env
            .get_string(&ticket)
            .map(String::from)
            .unwrap_or_default();
        sendme::ticket_to_hex_hash(&text).unwrap_or_default()
    }))
    .unwrap_or_default();
    into_jstring(env, hash)
}

#[cfg(target_os = "android")]
#[jni22::jni_mangle("com.vinaywinai.databeam.NativeBridge")]
pub fn initialize<'caller>(
    mut env: jni22::EnvUnowned<'caller>,
    _: jni22::objects::JClass<'caller>,
    context: jni22::objects::JObject<'caller>,
) {
    use jni22::errors::ThrowRuntimeExAndDefault;
    env.with_env(|env| {
        let reference = env.new_global_ref(&context)?;
        let vm = env.get_java_vm()?;
        let held = ANDROID_DNS_CONTEXT.get_or_init(|| reference);
        // ndk-context borrows these pointers for the entire process lifetime.
        // Keep a global application reference and initialize it exactly once.
        ANDROID_DNS_INIT.call_once(|| unsafe {
            iroh::dns::install_android_jni_context(vm.get_raw().cast(), held.as_obj().as_raw().cast());
        });
        ensure_tracing_initialized();
        rustls_platform_verifier::android::init_with_env(env, context)
    })
        .resolve::<ThrowRuntimeExAndDefault>();
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_networkChanged(_: JNIEnv, _: JClass) {
    sendme::notify_network_change();
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_setLocalVpn(
    _: JNIEnv,
    _: JClass,
    active: jboolean,
) {
    local_vpn_flag().store(active != 0, Ordering::Relaxed);
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_prepare(_: JNIEnv, _: JClass) {
    ensure_tracing_initialized();
    let current = CANCEL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if current.is_some() {
        return;
    }
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    EVENTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn jni_json_result(env: JNIEnv, res: Result<Value, String>) -> jstring {
    let val = match res {
        Ok(v) => v,
        Err(e) => json!({"error": e}),
    };
    into_jstring(env, val.to_string())
}

fn read_jstring(env: &mut JNIEnv, value: &JString, label: &str) -> Result<String, String> {
    if value.is_null() {
        return Err(format!("Missing {label}."));
    }
    env.get_string(value)
        .map(String::from)
        .map_err(|_| format!("Could not read {label}."))
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingConfigure(
    mut env: JNIEnv,
    _: JClass,
    config_json: JString,
) -> jstring {
    ensure_tracing_initialized();
    let res = read_jstring(&mut env, &config_json, "pairing config").and_then(|input| {
        std::panic::catch_unwind(|| pairing::configure(&input))
            .unwrap_or_else(|_| Err("Pairing configure panic".into()))
    });
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingPollEvents(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let out = std::panic::catch_unwind(pairing::poll_events)
        .unwrap_or_else(|_| json!([]));
    into_jstring(env, out.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingSnapshot(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let out = std::panic::catch_unwind(pairing::snapshot)
        .unwrap_or_else(|_| json!({}));
    into_jstring(env, out.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingLanAdInfo(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let out = std::panic::catch_unwind(pairing::lan_advertised_info)
        .unwrap_or_else(|_| json!(null));
    into_jstring(env, out.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingUpdateLanPeer(
    mut env: JNIEnv,
    _: JClass,
    key: JString,
    ips_json: JString,
    port: jni::sys::jint,
    txt_json: JString,
) {
    let (Ok(k), Ok(ips), Ok(txt)) = (
        read_jstring(&mut env, &key, "peer key"),
        read_jstring(&mut env, &ips_json, "IP list"),
        read_jstring(&mut env, &txt_json, "TXT map"),
    ) else {
        return;
    };
    if port > 0 && port <= u16::MAX as i32 {
        let _ = std::panic::catch_unwind(|| pairing::update_lan_peer(&k, &ips, port as u16, &txt));
    }
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingRemoveLanPeer(
    mut env: JNIEnv,
    _: JClass,
    key: JString,
) {
    let Ok(k) = read_jstring(&mut env, &key, "peer key") else {
        return;
    };
    let _ = std::panic::catch_unwind(|| pairing::remove_lan_peer(&k));
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingClearLanPeers(
    _: JNIEnv,
    _: JClass,
) {
    let _ = std::panic::catch_unwind(pairing::clear_lan_peers);
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingSetPaused(
    _: JNIEnv,
    _: JClass,
    paused: jboolean,
) {
    let _ = std::panic::catch_unwind(|| pairing::set_listeners_paused(paused != 0));
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingResolveAutoAccept(
    mut env: JNIEnv,
    _: JClass,
    offer_id: JString,
    accepted: jboolean,
) {
    let Ok(oid) = read_jstring(&mut env, &offer_id, "offer ID") else {
        return;
    };
    let _ = std::panic::catch_unwind(|| pairing::resolve_auto_accept(&oid, accepted != 0));
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingStartHost(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let res = std::panic::catch_unwind(pairing::start_pairing_host)
        .unwrap_or_else(|_| Err("Pairing host panic".into()));
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingRespondConfirm(
    mut env: JNIEnv,
    _: JClass,
    session_id: JString,
    approved: jboolean,
) -> jstring {
    let res = read_jstring(&mut env, &session_id, "session ID").and_then(|sid| {
        std::panic::catch_unwind(|| pairing::respond_pairing_confirm(&sid, approved != 0))
            .unwrap_or_else(|_| Err("Pairing confirm panic".into()))
    });
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingCancel(
    _: JNIEnv,
    _: JClass,
) {
    let _ = std::panic::catch_unwind(pairing::cancel_pairing);
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingJoin(
    mut env: JNIEnv,
    _: JClass,
    qr_raw: JString,
) -> jstring {
    let res = read_jstring(&mut env, &qr_raw, "pairing code").and_then(|raw| {
        std::panic::catch_unwind(|| pairing::join_pairing(&raw))
            .unwrap_or_else(|_| Err("Pairing join panic".into()))
    });
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingRevokePeer(
    mut env: JNIEnv,
    _: JClass,
    peer_id: JString,
) -> jstring {
    let res = read_jstring(&mut env, &peer_id, "peer ID").and_then(|pid| {
        std::panic::catch_unwind(|| pairing::revoke_peer(&pid))
            .unwrap_or_else(|_| Err("Pairing revoke panic".into()))
    });
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingResetAll(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    let res = std::panic::catch_unwind(pairing::reset_all_pairings)
        .unwrap_or_else(|_| Err("Pairing reset panic".into()));
    jni_json_result(env, res)
}

#[no_mangle]
pub extern "system" fn Java_com_vinaywinai_databeam_NativeBridge_pairingSendOffer(
    mut env: JNIEnv,
    _: JClass,
    target_kind: JString,
    target_id: JString,
    draft_json: JString,
) -> jstring {
    let res = (|| {
        let tk = read_jstring(&mut env, &target_kind, "target kind")?;
        let tid = read_jstring(&mut env, &target_id, "target ID")?;
        let draft = read_jstring(&mut env, &draft_json, "offer draft")?;
        std::panic::catch_unwind(|| pairing::send_offer(&tk, &tid, &draft))
            .unwrap_or_else(|_| Err("Pairing send offer panic".into()))
    })();
    jni_json_result(env, res)
}

#[cfg(test)]
mod storage_tests {
    use super::evaluate_android_sendme_storage;

    #[test]
    fn android_sendme_needs_2x_and_recommends_croc_when_1x_fits() {
        let size = 100 * 1024 * 1024;
        // 150 MiB internal free: Sendme needs 200 MiB (2x), direct Croc needs 100 MiB (1x).
        let err = evaluate_android_sendme_storage(
            Some(150 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            true,
            true,
            true,
            size,
            0,
        )
        .unwrap_err();
        assert!(err.recommend_croc);

        // Custom primary internal folder on Android 10+ with 1x-only space: tell the user
        // to switch save location back to Downloads / DataBeam AND use Croc instead.
        let err = evaluate_android_sendme_storage(
            Some(150 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            true,
            false,
            true,
            size,
            0,
        )
        .unwrap_err();
        assert!(!err.recommend_croc);
        assert!(err.message.contains("Downloads / DataBeam"), "{}", err.message);
        assert!(err.message.contains("use Croc instead"), "{}", err.message);

        // Pre-Android 10 without direct Downloads Croc falls back to generic space prompt.
        let err = evaluate_android_sendme_storage(
            Some(150 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            true,
            false,
            false,
            size,
            0,
        )
        .unwrap_err();
        assert!(!err.recommend_croc);
        assert!(!err.message.contains("Croc"), "{}", err.message);

        // Under 1x: neither fits.
        let err = evaluate_android_sendme_storage(
            Some(80 * 1024 * 1024),
            Some(80 * 1024 * 1024),
            true,
            true,
            true,
            size,
            0,
        )
        .unwrap_err();
        assert!(!err.recommend_croc);

        // Resuming with 60 MiB cached needs 140 MiB -> passes at 150 MiB.
        evaluate_android_sendme_storage(
            Some(150 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            true,
            true,
            true,
            size,
            60 * 1024 * 1024,
        )
        .unwrap();

        // External SD save folder with 1x SD space and 1x internal space now passes
        // because blobs -> internal staging moves in place before copying to SD.
        evaluate_android_sendme_storage(
            Some(150 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            false,
            false,
            true,
            size,
            0,
        )
        .unwrap();

        // External SD with < 1x internal space fails (neither fits).
        let err = evaluate_android_sendme_storage(
            Some(80 * 1024 * 1024),
            Some(150 * 1024 * 1024),
            false,
            false,
            true,
            size,
            0,
        )
        .unwrap_err();
        assert!(!err.recommend_croc);
    }
}
