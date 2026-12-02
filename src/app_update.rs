mod install;

use eframe::egui;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const API_URL: &str = "https://api.github.com/repos/vinay-winai/DataBeam/releases/latest";
const DOWNLOAD_ROOT: &str = "https://github.com/vinay-winai/DataBeam/releases/download/";
const CHECK_INTERVAL: Duration = Duration::from_secs(3 * 60 * 60);
const MAX_PACKAGE_SIZE: u64 = 512 * 1024 * 1024;
pub const OFFLINE_CHECK_MESSAGE: &str = "Device is offline, please check your internet connection.";

/// Synchronous kernel route check (zero packets sent, < 1 ms).
/// Returns `false` when no non-loopback route to the public internet exists.
fn has_socket_route() -> bool {
    let ipv4 = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| socket.connect("1.1.1.1:80"))
        .is_ok();
    if ipv4 {
        return true;
    }
    std::net::UdpSocket::bind("[::]:0")
        .and_then(|socket| socket.connect("[2606:4700:4700::1111]:80"))
        .is_ok()
}

/// Queries Windows NCSI (`INetworkListManager::get_IsConnectedToInternet`) synchronously.
/// Catches cases where a local router/VPN/virtual adapter still exposes a route with no WAN access.
#[cfg(windows)]
fn windows_is_connected_to_internet() -> Option<bool> {
    use std::ffi::c_void;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *const c_void,
            cls_context: u32,
            riid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
        fn CoUninitialize();
    }

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_ALL: u32 = 23;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
    const CLSID_NETWORK_LIST_MANAGER: Guid = Guid {
        data1: 0xDCB0_0C01,
        data2: 0x570F,
        data3: 0x4A9B,
        data4: [0x8D, 0x69, 0x19, 0x9F, 0xDB, 0xA5, 0x72, 0x3B],
    };
    const IID_INETWORK_LIST_MANAGER: Guid = Guid {
        data1: 0xDCB0_0000,
        data2: 0x570F,
        data3: 0x4A9B,
        data4: [0x8D, 0x69, 0x19, 0x9F, 0xDB, 0xA5, 0x72, 0x3B],
    };

    unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED);
        let should_uninit = init == S_OK || init == S_FALSE;
        if init < 0 && init != RPC_E_CHANGED_MODE {
            return None;
        }
        let mut manager: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_NETWORK_LIST_MANAGER,
            std::ptr::null(),
            CLSCTX_ALL,
            &IID_INETWORK_LIST_MANAGER,
            &mut manager,
        );
        let result = if hr >= 0 && !manager.is_null() {
            let vtbl = *(manager as *const *const *const c_void);
            let get_connected: unsafe extern "system" fn(*mut c_void, *mut i16) -> i32 =
                std::mem::transmute(*vtbl.add(11));
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(2));
            let mut connected: i16 = 0;
            let hr_conn = get_connected(manager, &mut connected);
            release(manager);
            (hr_conn >= 0).then_some(connected != 0)
        } else {
            None
        };
        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(any(test, target_os = "linux"))]
fn parse_linux_nm_connectivity(output: &str) -> Option<bool> {
    match output.trim().to_ascii_lowercase().as_str() {
        "full" => Some(true),
        "none" | "limited" | "portal" => Some(false),
        _ => None,
    }
}

#[cfg(any(test, target_os = "linux"))]
fn parse_linux_busctl_connectivity(output: &str) -> Option<bool> {
    match output.trim() {
        "u 4" => Some(true),
        "u 1" | "u 2" | "u 3" => Some(false),
        _ => None,
    }
}

/// Queries Linux NetworkManager connectivity state cleanly via `nmcli` or `busctl` without network probes.
/// Returns `None` (`fail-open`) if NetworkManager is absent or connectivity checking is disabled (`unknown`).
#[cfg(target_os = "linux")]
fn linux_is_connected_to_internet() -> Option<bool> {
    if let Ok(output) = std::process::Command::new("nmcli")
        .args(["-t", "-f", "CONNECTIVITY", "general"])
        .output()
    {
        if output.status.success() {
            if let Some(connected) =
                parse_linux_nm_connectivity(&String::from_utf8_lossy(&output.stdout))
            {
                return Some(connected);
            }
        }
    }
    if let Ok(output) = std::process::Command::new("busctl")
        .args([
            "--system",
            "get-property",
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
            "Connectivity",
        ])
        .output()
    {
        if output.status.success() {
            return parse_linux_busctl_connectivity(&String::from_utf8_lossy(&output.stdout));
        }
    }
    None
}

#[cfg(any(test, target_os = "macos"))]
fn parse_macos_nwi_reachable(output: &str) -> Option<bool> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.to_ascii_lowercase().contains("no network") {
        return Some(false);
    }
    if !trimmed.contains("reach :") {
        return None;
    }
    Some(trimmed.contains("(Reachable"))
}

/// Queries macOS `scutil --nwi` (`configd` network/DNS reachability state, zero packets).
#[cfg(target_os = "macos")]
fn macos_is_connected_to_internet() -> Option<bool> {
    let output = std::process::Command::new("scutil")
        .arg("--nwi")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_macos_nwi_reachable(&String::from_utf8_lossy(&output.stdout))
}

const WAN_PROBE_TIMEOUT: Duration = Duration::from_millis(600);

/// Races direct IP TCP connects (no DNS lookup) to verify real WAN reachability when OS caches are stale.
/// Returns `true` immediately on the first SYN-ACK (~15 ms online) and fails in `<= 600 ms` on dead WAN.
fn any_tcp_reachable(endpoints: &[std::net::SocketAddr], timeout: Duration) -> bool {
    if endpoints.is_empty() {
        return false;
    }
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::channel();
    for &addr in endpoints {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let ok = std::net::TcpStream::connect_timeout(&addr, timeout).is_ok();
            let _ = tx.send(ok);
        });
    }
    drop(tx);
    for _ in 0..endpoints.len() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        match rx.recv_timeout(remaining) {
            Ok(true) => return true,
            Ok(false) => continue,
            Err(_) => return false,
        }
    }
    false
}

fn has_wan_reachability() -> bool {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    const ENDPOINTS: [SocketAddr; 4] = [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 443),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)), 443),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)), 443),
    ];
    any_tcp_reachable(&ENDPOINTS, WAN_PROBE_TIMEOUT)
}

/// Fast synchronous online check: first checks local OS route & OS connectivity state (`0` packets),
/// then verifies live WAN TCP reachability (`~15 ms` online, `<= 600 ms` if router WAN is unplugged).
pub fn has_internet_route() -> bool {
    if !has_socket_route() {
        return false;
    }
    #[cfg(windows)]
    if matches!(windows_is_connected_to_internet(), Some(false)) {
        return false;
    }
    #[cfg(target_os = "linux")]
    if matches!(linux_is_connected_to_internet(), Some(false)) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if matches!(macos_is_connected_to_internet(), Some(false)) {
        return false;
    }
    has_wan_reachability()
}

pub fn managed_by_flatpak() -> bool {
    cfg!(target_os = "linux") && (std::env::var_os("FLATPAK_ID").is_some()
        || Path::new("/.flatpak-info").exists())
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum PackageKind {
    WindowsExe,
    MacDmg,
    LinuxAppImage,
    LinuxDeb,
}

#[derive(Clone, Debug)]
pub struct AvailableUpdate {
    pub version: String,
    package: Asset,
    checksums: Asset,
    kind: PackageKind,
}

fn select_update(
    release: Release,
    current: &str,
    os: &str,
    arch: &str,
    appimage: bool,
) -> Result<Option<AvailableUpdate>, String> {
    let version = Version::parse(release.tag_name.trim_start_matches('v'))
        .map_err(|error| format!("Invalid release version: {error}"))?;
    let current = Version::parse(current).map_err(|error| error.to_string())?;
    if release.draft || release.prerelease || !version.pre.is_empty() || version <= current {
        return Ok(None);
    }
    let candidates: Vec<String> = match (os, arch, appimage) {
        ("windows", "x86_64" | "aarch64", _) => vec![
            "databeam_windows-x64.exe".into(),
            format!("databeam_{}_windows-x64.exe", release.tag_name),
        ],
        ("macos", "aarch64", _) => vec![
            "databeam_macos-aarch64.dmg".into(),
            format!("databeam_{}_macos-aarch64.dmg", release.tag_name),
        ],
        ("macos", "x86_64", _) => vec![
            "databeam_macos-universal.dmg".into(),
            format!("databeam_{}_macos-universal.dmg", release.tag_name),
        ],
        ("linux", "x86_64", true) => vec![
            "DataBeam-x86_64.AppImage".into(),
            "databeam-x86_64.AppImage".into(),
            "databeam-x64.AppImage".into(),
            "databeam_linux-x64.AppImage".into(),
            format!("databeam_{}_linux-x64.AppImage", release.tag_name),
        ],
        ("linux", "aarch64", true) => vec![
            "DataBeam-aarch64.AppImage".into(),
            "databeam-aarch64.AppImage".into(),
            "databeam-arm64.AppImage".into(),
            "databeam_linux-arm64.AppImage".into(),
            format!("databeam_{}_linux-arm64.AppImage", release.tag_name),
        ],
        ("linux", _, false) => return Err("DEB updates are no longer published. Download the AppImage from https://vinay-winai.github.io/DataBeam/ and switch to it manually.".into()),
        _ => return Err("Automatic updates are unavailable for this platform.".into()),
    };
    let kind = match (os, arch, appimage) {
        ("windows", ..) => PackageKind::WindowsExe,
        ("macos", ..) => PackageKind::MacDmg,
        ("linux", _, true) => PackageKind::LinuxAppImage,
        _ => unreachable!(),
    };
    let name = candidates
        .iter()
        .find(|candidate| release.assets.iter().any(|asset| &asset.name == *candidate))
        .cloned()
        .unwrap_or_else(|| candidates[0].clone());
    let find = |name: &str| -> Result<Asset, String> {
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .ok_or_else(|| format!("Release is missing {name}"))?
            .clone();
        let expected_url = format!("{DOWNLOAD_ROOT}{}/{name}", release.tag_name);
        if asset.browser_download_url != expected_url
            || asset.size == 0
            || asset.size > MAX_PACKAGE_SIZE
        {
            return Err(format!("Invalid release asset: {name}"));
        }
        Ok(asset)
    };
    Ok(Some(AvailableUpdate {
        version: version.to_string(),
        package: find(&name)?,
        checksums: find("SHA256SUMS.txt")?,
        kind,
    }))
}

fn curl(url: &str, max_bytes: u64, timeout_secs: u64) -> std::process::Command {
    let mut command = crate::backend::new_hidden_command("curl");
    command.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--user-agent",
        "DataBeam-updater",
        "--header",
        "Accept: application/vnd.github+json",
        "--max-filesize",
        &max_bytes.to_string(),
        "--max-time",
        &timeout_secs.to_string(),
        url,
    ]);
    command
}

fn is_offline_curl_output(output: &std::process::Output) -> bool {
    if matches!(output.status.code(), Some(6 | 7 | 28)) {
        return true;
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    stderr.contains("could not resolve host")
        || stderr.contains("failed to connect")
        || stderr.contains("network is unreachable")
        || stderr.contains("no route to host")
}

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let output = curl(url, 1024 * 1024, 20)
        .output()
        .map_err(|error| curl_start_error("Update check", error))?;
    if !output.status.success() {
        if is_offline_curl_output(&output) {
            return Err(OFFLINE_CHECK_MESSAGE.into());
        }
        return Err(format!(
            "Update check failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn curl_start_error(action: &str, error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        let hint = if cfg!(target_os = "linux") {
            "Install curl using your Linux package manager, then retry."
        } else {
            "Make sure curl is installed and available on PATH."
        };
        format!("{action} failed: could not start curl. {hint}")
    } else {
        format!("{action} failed: could not start curl: {error}")
    }
}

fn fetch_update() -> Result<Option<AvailableUpdate>, String> {
    let release =
        serde_json::from_slice(&fetch_bytes(API_URL)?).map_err(|error| error.to_string())?;
    select_update(
        release,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::var_os("APPIMAGE").is_some(),
    )
}

fn file_digest(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn expected_digest(manifest: &[u8], asset: &Asset) -> Result<String, String> {
    let manifest = std::str::from_utf8(manifest).map_err(|error| error.to_string())?;
    let mut matches = manifest.lines().filter_map(|line| {
        let (digest, name) = line.split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == asset.name).then_some(digest)
    });
    let digest = matches.next().ok_or("Package checksum is missing")?;
    if matches.next().is_some()
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid package checksum manifest".into());
    }
    if let Some(api_digest) = &asset.digest {
        if !api_digest.eq_ignore_ascii_case(&format!("sha256:{digest}")) {
            return Err("Release checksum disagrees with GitHub's asset digest".into());
        }
    }
    Ok(digest.to_ascii_lowercase())
}

fn download_verified(update: &AvailableUpdate, directory: &Path) -> Result<(PathBuf, String), String> {
    let digest = expected_digest(
        &fetch_bytes(&update.checksums.browser_download_url)?,
        &update.package,
    )?;
    let path = directory.join(&update.package.name);
    let output = curl(
        &update.package.browser_download_url,
        update.package.size,
        600,
    )
    .arg("--output")
    .arg(&path)
    .output()
    .map_err(|error| curl_start_error("Update download", error))?;
    if !output.status.success() {
        if is_offline_curl_output(&output) {
            return Err(OFFLINE_CHECK_MESSAGE.into());
        }
        return Err(format!(
            "Update download failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    if fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len()
        != update.package.size
        || file_digest(&path)? != digest
    {
        return Err(
            "Downloaded update failed SHA-256 verification; the app was not changed.".into(),
        );
    }
    Ok((path, digest))
}

enum Event {
    Checked(Result<Option<AvailableUpdate>, String>),
    Prepared(Result<(), String>),
}

#[derive(Default)]
pub struct AppUpdater {
    pub available: Option<AvailableUpdate>,
    pub status: Option<String>,
    pub installing: bool,
    pending: Option<mpsc::Receiver<Event>>,
    next_check: Option<Instant>,
    online_probe: Option<fn() -> bool>,
}

impl AppUpdater {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    #[cfg(test)]
    pub fn set_online_probe(&mut self, probe: fn() -> bool) {
        self.online_probe = Some(probe);
    }

    pub fn check(&mut self, ctx: &egui::Context) {
        if managed_by_flatpak() {
            self.status = Some("Updates are managed by Flatpak.".into());
            return;
        }
        if self.busy() || self.installing {
            return;
        }
        self.next_check = Some(Instant::now() + CHECK_INTERVAL);
        if matches!(&self.online_probe, Some(probe) if !probe()) {
            self.status = Some(OFFLINE_CHECK_MESSAGE.into());
            return;
        }
        self.status = Some("Checking for updates…".into());
        let check_live_route = self.online_probe.is_none();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let result = if check_live_route && !has_internet_route() {
                Err(OFFLINE_CHECK_MESSAGE.into())
            } else {
                fetch_update()
            };
            let _ = tx.send(Event::Checked(result));
            wake.request_repaint();
        });
    }

    pub fn install(&mut self, ctx: &egui::Context) {
        if managed_by_flatpak() {
            self.status = Some("Updates are managed by Flatpak.".into());
            return;
        }
        if self.busy() || self.installing {
            return;
        }
        let Some(update) = self.available.clone() else {
            self.check(ctx);
            return;
        };
        if matches!(&self.online_probe, Some(probe) if !probe()) {
            self.next_check = Some(Instant::now() + CHECK_INTERVAL);
            self.status = Some(OFFLINE_CHECK_MESSAGE.into());
            return;
        }
        self.installing = true;
        self.status = Some(format!("Downloading and verifying v{}…", update.version));
        let check_live_route = self.online_probe.is_none();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let result = if check_live_route && !has_internet_route() {
                Err(OFFLINE_CHECK_MESSAGE.into())
            } else {
                install::prepare(&update).and_then(|prepared| prepared.launch())
            };
            let _ = tx.send(Event::Prepared(result));
            wake.request_repaint();
        });
    }

    /// Returns true when a replacement helper is ready and the app should exit.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        if managed_by_flatpak() {
            self.status.get_or_insert_with(|| "Updates are managed by Flatpak.".into());
            return false;
        }
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(Event::Checked(Ok(update))) => {
                    self.status = Some(match &update {
                        Some(update) => format!(
                            "v{} is available. Click Update to install and restart.",
                            update.version
                        ),
                        None => "DataBeam is up to date.".into(),
                    });
                    self.available = update;
                }
                Ok(Event::Checked(Err(error))) => self.status = Some(error),
                Ok(Event::Prepared(Ok(()))) => return true,
                Ok(Event::Prepared(Err(error))) => {
                    self.status = Some(if error == OFFLINE_CHECK_MESSAGE {
                        self.next_check = Some(Instant::now() + CHECK_INTERVAL);
                        error
                    } else {
                        format!("Update failed: {error}")
                    });
                    self.installing = false;
                }
                Err(mpsc::TryRecvError::Empty) => self.pending = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status = Some("Update worker stopped; click Update to retry.".into());
                    self.installing = false;
                }
            }
        }
        if !self.busy() && !self.installing {
            let delay = self
                .next_check
                .map(|next| next.saturating_duration_since(Instant::now()))
                .unwrap_or_default();
            if delay.is_zero() {
                self.check(ctx);
            } else {
                ctx.request_repaint_after(delay);
            }
        }
        false
    }
}

/// The helper runs before UI and single-instance setup, from its own copy.
pub fn run_helper_if_requested() -> bool {
    let args: Vec<_> = std::env::args_os().collect();
    if args
        .get(1)
        .is_some_and(|arg| arg == "--databeam-apply-update")
    {
        if let Some(config) = args.get(2) {
            if let Err(error) = install::apply(Path::new(config)) {
                eprintln!("DataBeam update: {error}");
            }
        }
        return true;
    }
    false
}

pub fn restart_result() -> Option<String> {
    let args: Vec<_> = std::env::args_os().collect();
    if args
        .get(1)
        .is_some_and(|arg| arg == "--databeam-update-result")
    {
        args.get(2)
            .and_then(|path| install::acknowledge_restart(Path::new(path)).ok())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: [
                "windows-x64.exe",
                "windows-x64.zip",
                "macos-aarch64.dmg",
                "macos-universal.dmg",
                "linux-x64.AppImage",
                "linux-arm64.AppImage",
            ]
            .into_iter()
            .map(|suffix| format!("databeam_{tag}_{suffix}"))
            .chain(std::iter::once("SHA256SUMS.txt".into()))
            .map(|name| Asset {
                browser_download_url: format!("{DOWNLOAD_ROOT}{tag}/{name}"),
                name,
                size: 1024,
                digest: None,
            })
            .collect(),
        }
    }

    #[test]
    fn stable_versions_compare_numerically_and_never_downgrade() {
        assert!(
            select_update(release("v0.6.10"), "0.6.9", "windows", "x86_64", false)
                .unwrap()
                .is_some()
        );
        for tag in ["v0.6.6", "v0.6.5", "v0.7.0-rc.1"] {
            assert!(
                select_update(release(tag), "0.6.6", "windows", "x86_64", false)
                    .unwrap()
                    .is_none()
            );
        }
        let mut preview = release("v0.7.0");
        preview.prerelease = true;
        assert!(select_update(preview, "0.6.6", "windows", "x86_64", false)
            .unwrap()
            .is_none());
    }

    #[test]
    fn correct_assets_are_selected_on_all_shipping_platforms() {
        for (os, arch, appimage, suffix) in [
            ("windows", "x86_64", false, "windows-x64.exe"),
            ("windows", "aarch64", false, "windows-x64.exe"),
            ("macos", "aarch64", false, "macos-aarch64.dmg"),
            ("macos", "x86_64", false, "macos-universal.dmg"),
            ("linux", "x86_64", true, "linux-x64.AppImage"),
            ("linux", "aarch64", true, "linux-arm64.AppImage"),
        ] {
            for versioned in [true, false] {
                let mut available = release("v0.7.0");
                if !versioned {
                    for asset in &mut available.assets {
                        asset.name = asset.name.replace("databeam_v0.7.0_", "databeam_");
                        asset.browser_download_url = format!("{DOWNLOAD_ROOT}v0.7.0/{}", asset.name);
                    }
                }
                let selected = select_update(available, "0.6.6", os, arch, appimage)
                    .unwrap()
                    .unwrap()
                    .package;
                let expected = if versioned {
                    format!("databeam_v0.7.0_{suffix}")
                } else {
                    format!("databeam_{suffix}")
                };
                assert_eq!(selected.name, expected);
            }
        }
    }

    #[test]
    fn linux_appimage_updater_accepts_names_without_linux_prefix() {
        let make = || {
            let mut available = release("v0.9.8");
            available.assets = vec![
                Asset {
                    name: "DataBeam-x86_64.AppImage".into(),
                    browser_download_url: format!("{DOWNLOAD_ROOT}v0.9.8/DataBeam-x86_64.AppImage"),
                    size: 1024,
                    digest: None,
                },
                Asset {
                    name: "DataBeam-aarch64.AppImage".into(),
                    browser_download_url: format!("{DOWNLOAD_ROOT}v0.9.8/DataBeam-aarch64.AppImage"),
                    size: 1024,
                    digest: None,
                },
                Asset {
                    name: "SHA256SUMS.txt".into(),
                    browser_download_url: format!("{DOWNLOAD_ROOT}v0.9.8/SHA256SUMS.txt"),
                    size: 128,
                    digest: None,
                },
            ];
            available
        };
        assert_eq!(
            select_update(make(), "0.9.7", "linux", "x86_64", true)
                .unwrap()
                .unwrap()
                .package
                .name,
            "DataBeam-x86_64.AppImage"
        );
        assert_eq!(
            select_update(make(), "0.9.7", "linux", "aarch64", true)
                .unwrap()
                .unwrap()
                .package
                .name,
            "DataBeam-aarch64.AppImage"
        );
    }

    #[test]
    fn non_windows_linux_native_installation_explains_appimage_migration() {
        let error = select_update(release("v0.7.3"), "0.7.2", "linux", "x86_64", false).unwrap_err();
        assert!(error.contains("DEB updates are no longer published"));
        assert!(error.contains("AppImage"));
    }

    #[test]
    fn linux_arm64_never_selects_an_x64_package() {
        let mut available = release("v0.7.1");
        available.assets.retain(|asset| !asset.name.contains("linux-arm64"));
        assert!(select_update(available, "0.7.0", "linux", "aarch64", true).is_err());
    }

    #[test]
    fn untrusted_asset_urls_and_incomplete_releases_are_rejected() {
        let mut bad = release("v0.7.0");
        bad.assets[0].browser_download_url = "https://example.com/payload.exe".into();
        assert!(select_update(bad, "0.6.6", "windows", "x86_64", false).is_err());
        let mut bad = release("v0.7.0");
        bad.assets.retain(|asset| asset.name != "SHA256SUMS.txt");
        assert!(select_update(bad, "0.6.6", "windows", "x86_64", false).is_err());
    }

    #[test]
    fn checksum_requires_exact_filename_and_matches_github_digest() {
        let mut asset = release("v0.7.0").assets.remove(0);
        let hash = "ab".repeat(32);
        let manifest = format!("{hash}  {}\n", asset.name);
        asset.digest = Some(format!("sha256:{hash}"));
        assert_eq!(expected_digest(manifest.as_bytes(), &asset).unwrap(), hash);
        assert!(expected_digest(format!("{manifest}{manifest}").as_bytes(), &asset).is_err());
        asset.digest = Some(format!("sha256:{}", "cd".repeat(32)));
        assert!(expected_digest(manifest.as_bytes(), &asset).is_err());
        assert!(expected_digest(format!("{hash}  wrong.exe\n").as_bytes(), &asset).is_err());
    }

    #[test]
    fn offline_checks_keep_an_available_update_and_do_not_spin() {
        let mut updater = AppUpdater::default();
        updater.set_online_probe(|| false);
        updater.available =
            select_update(release("v0.7.0"), "0.6.6", "windows", "x86_64", false).unwrap();
        let (tx, rx) = mpsc::channel();
        updater.pending = Some(rx);
        updater.next_check = Some(Instant::now() + CHECK_INTERVAL);
        tx.send(Event::Checked(Err("offline".into()))).unwrap();
        assert!(!updater.poll(&egui::Context::default()));
        assert!(updater.available.is_some());
        assert!(!updater.busy());
        assert_eq!(CHECK_INTERVAL, Duration::from_secs(10800));
    }

    #[test]
    fn offline_startup_scheduled_and_manual_update_skip_curl_with_exact_status() {
        let ctx = egui::Context::default();
        let mut updater = AppUpdater::default();
        updater.set_online_probe(|| false);

        // Startup check via poll() (next_check == None) hits offline check immediately.
        assert!(!updater.poll(&ctx));
        assert!(!updater.busy());
        assert_eq!(updater.status.as_deref(), Some(OFFLINE_CHECK_MESSAGE));
        assert!(updater.next_check.is_some());

        // Subsequent poll while still before CHECK_INTERVAL does not re-check or spin.
        updater.status = None;
        assert!(!updater.poll(&ctx));
        assert_eq!(updater.status, None);

        // Simulated 3h scheduled check firing again sets offline status cleanly.
        updater.next_check = Some(Instant::now() - Duration::from_secs(1));
        assert!(!updater.poll(&ctx));
        assert!(!updater.busy());
        assert_eq!(updater.status.as_deref(), Some(OFFLINE_CHECK_MESSAGE));

        // Clicking Update (install) while offline also skips downloading and keeps available update.
        updater.available =
            select_update(release("v0.7.0"), "0.6.6", "windows", "x86_64", false).unwrap();
        updater.status = None;
        updater.install(&ctx);
        assert!(!updater.installing);
        assert!(!updater.busy());
        assert!(updater.available.is_some());
        assert_eq!(updater.status.as_deref(), Some(OFFLINE_CHECK_MESSAGE));

        // Clicking Update when no update is cached yet delegates to check() and probes only once.
        static PROBE_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        PROBE_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        updater.available = None;
        updater.set_online_probe(|| {
            PROBE_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            false
        });
        updater.install(&ctx);
        assert_eq!(PROBE_CALLS.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(windows)]
    #[test]
    fn offline_curl_output_classification_matches_network_failures_only() {
        use std::os::windows::process::ExitStatusExt;
        let output = |code: u32, stderr: &[u8]| std::process::Output {
            status: std::process::ExitStatus::from_raw(code),
            stdout: Vec::new(),
            stderr: stderr.to_vec(),
        };
        assert!(is_offline_curl_output(&output(6, b"curl: (6) Could not resolve host: api.github.com")));
        assert!(is_offline_curl_output(&output(7, b"curl: (7) Failed to connect")));
        assert!(is_offline_curl_output(&output(28, b"curl: (28) Connection timed out")));
        assert!(!is_offline_curl_output(&output(22, b"curl: (22) The requested URL returned error: 404")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_network_list_manager_queries_connectivity_cleanly() {
        assert!(windows_is_connected_to_internet().is_some());
    }

    #[test]
    fn linux_and_macos_connectivity_parsers_classify_states_cleanly() {
        assert_eq!(parse_linux_nm_connectivity("full\n"), Some(true));
        assert_eq!(parse_linux_nm_connectivity("limited\n"), Some(false));
        assert_eq!(parse_linux_nm_connectivity("portal\n"), Some(false));
        assert_eq!(parse_linux_nm_connectivity("none\n"), Some(false));
        assert_eq!(parse_linux_nm_connectivity("unknown\n"), None);

        assert_eq!(parse_linux_busctl_connectivity("u 4\n"), Some(true));
        assert_eq!(parse_linux_busctl_connectivity("u 3\n"), Some(false));
        assert_eq!(parse_linux_busctl_connectivity("u 2\n"), Some(false));
        assert_eq!(parse_linux_busctl_connectivity("u 1\n"), Some(false));
        assert_eq!(parse_linux_busctl_connectivity("u 0\n"), None);

        assert_eq!(
            parse_macos_nwi_reachable("IPv4 network interface information:\n     en0 : flags : 0x5 (IPv4,DNS)\n            reach : 0x00000002 (Reachable)\n"),
            Some(true),
        );
        assert_eq!(
            parse_macos_nwi_reachable("IPv4 network interface information:\n     en0 : flags : 0x1\n            reach : 0x00000000 (Not Reachable)\n"),
            Some(false),
        );
        assert_eq!(parse_macos_nwi_reachable("No network information\n"), Some(false));
        assert_eq!(parse_macos_nwi_reachable(""), None);
    }

    #[test]
    fn tcp_reachability_race_succeeds_fast_and_fails_on_closed_ports() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open_addr = listener.local_addr().unwrap();
        let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        assert!(!any_tcp_reachable(&[closed_addr], Duration::from_millis(250)));
        assert!(any_tcp_reachable(
            &[closed_addr, open_addr],
            Duration::from_millis(250),
        ));
    }

    #[test]
    #[ignore = "downloads a public release package; verifies without installing"]
    fn public_release_download_passes_checksum_verification() {
        let release: Release = serde_json::from_slice(&fetch_bytes(API_URL).unwrap()).unwrap();
        let update = select_update(release, "0.0.0", "windows", "x86_64", false)
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (payload, _) = download_verified(&update, directory.path()).unwrap();
        assert_eq!(fs::metadata(payload).unwrap().len(), update.package.size);
    }
}
