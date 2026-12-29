//! Restore the existing Windows release instance when its EXE is launched again.
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "release-single-instance"))]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
#[cfg(any(test, feature = "release-single-instance"))]
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(any(test, feature = "release-single-instance"))]
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE,
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, EnumWindows, GetPropW, GetWindowThreadProcessId, RemovePropW,
        SetPropW, ShowWindowAsync, SW_RESTORE,
    },
};

#[cfg(feature = "release-single-instance")]
const NAME: &str = "Local\\com.vinaywinai.databeam.release.activate";

#[cfg(any(test, feature = "release-single-instance"))]
fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(Some(0)).collect()
}

#[cfg(any(test, feature = "release-single-instance"))]
struct Event(HANDLE);
// Kernel event handles can be waited on and signalled across threads.
#[cfg(any(test, feature = "release-single-instance"))]
unsafe impl Send for Event {}
#[cfg(any(test, feature = "release-single-instance"))]
unsafe impl Sync for Event {}
#[cfg(any(test, feature = "release-single-instance"))]
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[cfg(any(test, feature = "release-single-instance"))]
unsafe extern "system" fn grant_foreground(window: HWND, key: isize) -> i32 {
    if unsafe { !GetPropW(window, key as *const u16).is_null() } {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(window, &mut pid);
            AllowSetForegroundWindow(pid);
        }
        return 0;
    }
    1
}

#[cfg(any(test, feature = "release-single-instance"))]
fn notify_named(name: &str) -> bool {
    let name = wide(name);
    for _ in 0..10 {
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !handle.is_null() {
            let event = Event(handle);
            // Transfer foreground permission only to the window registered by
            // the primary instance, independent of its title or EXE filename.
            unsafe {
                EnumWindows(Some(grant_foreground), name.as_ptr() as isize);
            }
            return unsafe { SetEvent(event.0) != 0 };
        }
        thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

#[cfg(feature = "release-single-instance")]
pub fn notify_existing() -> bool {
    notify_named(NAME)
}

const MAX_SEND_QUEUE_FILES: usize = 500;
const MAX_SEND_PATH_BYTES: usize = 4096;

/// Extracts existing file/folder paths passed via `--send <path>` (used by the
/// Windows Explorer "Send with DataBeam" context menu).
pub fn parse_send_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<PathBuf> {
    let mut iter = args.into_iter();
    let mut out = Vec::new();
    while let Some(arg) = iter.next() {
        if arg == "--send" {
            let Some(raw) = iter.next() else { break };
            if let Some(path) = validate_send_path(&raw.to_string_lossy()) {
                out.push(path);
                if out.len() >= MAX_SEND_QUEUE_FILES {
                    break;
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn validate_send_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.len() > MAX_SEND_PATH_BYTES || raw.contains('\0') {
        return None;
    }
    let path = PathBuf::from(raw);
    let abs = std::path::absolute(&path).ok()?;
    abs.exists().then_some(abs)
}

#[cfg(feature = "release-single-instance")]
pub fn pending_send_queue_dir() -> Option<PathBuf> {
    // Keep the queue path aligned with the fixed single-instance lock and
    // activation event so a primary started with DATABEAM_SETTINGS_FILE still
    // receives Explorer --send launches that lack that env var.
    dirs::data_local_dir().map(|dir| dir.join("DataBeam").join("pending-send-queue"))
}

#[cfg(feature = "release-single-instance")]
pub fn enqueue_send_paths(paths: &[PathBuf]) -> std::io::Result<()> {
    let Some(dir) = pending_send_queue_dir() else {
        return Ok(());
    };
    enqueue_send_paths_in(&dir, paths)
}

#[cfg(any(test, feature = "release-single-instance"))]
fn enqueue_send_paths_in(dir: &Path, paths: &[PathBuf]) -> std::io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for (idx, path) in paths.iter().take(MAX_SEND_QUEUE_FILES).enumerate() {
        let Some(text) = path.to_str() else { continue };
        if text.is_empty() || text.len() > MAX_SEND_PATH_BYTES || text.contains('\0') {
            continue;
        }
        let stem = format!("{pid}-{nanos}-{idx}");
        let tmp = dir.join(format!("{stem}.tmp"));
        let final_path = dir.join(format!("{stem}.path"));
        if let Err(err) = std::fs::write(&tmp, text.as_bytes()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&tmp, &final_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(feature = "release-single-instance")]
pub fn drain_send_paths() -> Vec<PathBuf> {
    let Some(dir) = pending_send_queue_dir() else {
        return Vec::new();
    };
    drain_send_paths_in(&dir)
}

#[cfg(any(test, feature = "release-single-instance"))]
fn drain_send_paths_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten().take(MAX_SEND_QUEUE_FILES) {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("path") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() > MAX_SEND_PATH_BYTES as u64 {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let content = std::fs::read_to_string(&path).ok();
        let _ = std::fs::remove_file(&path);
        if let Some(raw) = content {
            if let Some(valid) = validate_send_path(&raw) {
                out.push(valid);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(any(test, feature = "release-single-instance"))]
pub struct Listener {
    event: Arc<Event>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    requests: mpsc::Receiver<()>,
    hwnd: Option<isize>,
    name: Vec<u16>,
}

#[cfg(any(test, feature = "release-single-instance"))]
impl Listener {
    #[cfg(feature = "release-single-instance")]
    pub fn start(ctx: eframe::egui::Context, hwnd: Option<isize>) -> std::io::Result<Self> {
        Self::start_named(ctx, hwnd, NAME)
    }

    fn start_named(
        ctx: eframe::egui::Context,
        hwnd: Option<isize>,
        name: &str,
    ) -> std::io::Result<Self> {
        let name = wide(name);
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let event = Arc::new(Event(handle));
        if let Some(hwnd) = hwnd {
            unsafe {
                SetPropW(hwnd as HWND, name.as_ptr(), 1usize as HANDLE);
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, requests) = mpsc::channel();
        let worker_event = event.clone();
        let worker_stop = stop.clone();
        let worker = thread::spawn(move || {
            while unsafe { WaitForSingleObject(worker_event.0, INFINITE) } == WAIT_OBJECT_0 {
                if worker_stop.load(Ordering::Acquire) {
                    break;
                }
                if tx.send(()).is_err() {
                    break;
                }
                if let Some(hwnd) = hwnd {
                    // Do not block the worker on the UI thread: it may be
                    // shutting down. The app restores tray styles itself.
                    unsafe {
                        ShowWindowAsync(hwnd as HWND, SW_RESTORE);
                    }
                }
                ctx.request_repaint();
            }
        });
        Ok(Self {
            event,
            stop,
            worker: Some(worker),
            requests,
            hwnd,
            name,
        })
    }

    #[cfg(any(test, feature = "release-single-instance"))]
    pub fn take_request(&self) -> bool {
        self.requests.try_iter().count() > 0
    }
}

#[cfg(any(test, feature = "release-single-instance"))]
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            SetEvent(self.event.0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(hwnd) = self.hwnd {
            unsafe {
                RemovePropW(hwnd as HWND, self.name.as_ptr());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_signal_child() {
        if let Ok(name) = std::env::var("DATABEAM_ACTIVATION_TEST_EVENT") {
            assert!(notify_named(&name));
        }
    }

    #[test]
    fn second_process_notifies_existing_instance_and_listener_stops() {
        let name = format!("Local\\DataBeam-activation-test-{}", std::process::id());
        let listener =
            Listener::start_named(eframe::egui::Context::default(), None, &name).unwrap();
        for _ in 0..2 {
            let result = crate::backend::new_hidden_command(std::env::current_exe().unwrap())
                .args(["--exact", "activation::tests::activation_signal_child"])
                .env("DATABEAM_ACTIVATION_TEST_EVENT", &name)
                .output()
                .unwrap();
            assert!(result.status.success());
            listener
                .requests
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
        }
        assert!(!listener.take_request());
        drop(listener);
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(&name).as_ptr()) };
        assert!(handle.is_null(), "listener leaked its named event");
    }

    #[test]
    #[cfg(feature = "release-single-instance")]
    fn activation_restores_tray_state_without_resetting_a_transfer() {
        let _guard = crate::tray::TRAY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let ctx = eframe::egui::Context::default();
        let name = format!("Local\\DataBeam-activation-state-{}", std::process::id());
        let mut app = crate::DataBeamApp::default();
        app.activation_listener = Some(Listener::start_named(ctx.clone(), None, &name).unwrap());
        app.window_in_tray = true;
        app.transfer_state = crate::TransferState::Running;
        app.transfer_progress = 0.5;
        assert!(notify_named(&name));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.window_in_tray && std::time::Instant::now() < deadline {
            app.poll_activation(&ctx);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!app.window_in_tray);
        assert_eq!(app.transfer_state, crate::TransferState::Running);
        assert_eq!(app.transfer_progress, 0.5);
    }

    #[test]
    fn parse_and_queue_shell_send_paths_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("alpha.txt");
        let f2 = dir.path().join("beta.txt");
        let missing = dir.path().join("missing.txt");
        std::fs::write(&f1, b"a").unwrap();
        std::fs::write(&f2, b"b").unwrap();

        let args = vec![
            std::ffi::OsString::from("--unrelated"),
            std::ffi::OsString::from("--send"),
            f1.clone().into_os_string(),
            std::ffi::OsString::from("--send"),
            missing.into_os_string(),
            std::ffi::OsString::from("--send"),
            f2.clone().into_os_string(),
            std::ffi::OsString::from("--send"),
            f1.clone().into_os_string(),
        ];
        let parsed = parse_send_args(args);
        assert_eq!(parsed, vec![f1.clone(), f2.clone()]);

        let queue = dir.path().join("queue");
        std::fs::create_dir_all(&queue).unwrap();
        std::fs::write(queue.join("partial.tmp"), f1.to_string_lossy().as_bytes()).unwrap();
        enqueue_send_paths_in(&queue, &parsed).unwrap();
        let drained = drain_send_paths_in(&queue);
        assert_eq!(drained, vec![f1, f2]);
        assert!(drain_send_paths_in(&queue).is_empty());

        // Trailing Unicode whitespace is preserved, and relative paths resolve to absolute.
        let ws_name = "space\u{3000}.txt";
        let ws_file = dir.path().join(ws_name);
        std::fs::write(&ws_file, b"w").unwrap();
        let ws_parsed = parse_send_args(vec![
            std::ffi::OsString::from("--send"),
            ws_file.clone().into_os_string(),
        ]);
        assert_eq!(ws_parsed, vec![ws_file]);

        let expected_cargo = std::env::current_dir().unwrap().join("Cargo.toml");
        if expected_cargo.exists() {
            let rel_parsed = parse_send_args(vec![
                std::ffi::OsString::from("--send"),
                std::ffi::OsString::from("Cargo.toml"),
            ]);
            assert_eq!(rel_parsed, vec![expected_cargo]);
        }
    }
}
