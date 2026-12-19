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
pub const VPN_OFFLINE_CHECK_MESSAGE: &str = "Please check your internet connection / turn off VPN.";
const DOH_FALLBACK_URL: &str = "https://1.1.1.1/dns-query";

pub fn is_offline_message(status: &str) -> bool {
    matches!(status, OFFLINE_CHECK_MESSAGE | VPN_OFFLINE_CHECK_MESSAGE)
}

fn offline_error_message(vpn_active: bool) -> String {
    if vpn_active {
        VPN_OFFLINE_CHECK_MESSAGE.into()
    } else {
        OFFLINE_CHECK_MESSAGE.into()
    }
}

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

const WAN_PROBE_TIMEOUT: Duration = Duration::from_millis(2_500);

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
        crate::backend::spawn_worker(move || {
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
    const ENDPOINTS: [SocketAddr; 6] = [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 443),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)), 443),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)), 443),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)), 443),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2620, 0x00fe, 0, 0, 0, 0, 0, 0x00fe)), 443),
    ];
    any_tcp_reachable(&ENDPOINTS, WAN_PROBE_TIMEOUT)
}

fn resolve_internet_route(socket_route: bool, wan_reachable: impl FnOnce() -> bool) -> bool {
    // Only trust zero-packet route absence to reject offline immediately; OS connectivity caches
    // (Windows NCSI / Linux NetworkManager / macOS scutil) frequently report false negatives when a
    // VPN tunnel is active, so verify live TCP reachability instead of short-circuiting.
    socket_route && wan_reachable()
}

/// Fast synchronous online check: first checks local kernel route (`0` packets), then verifies live
/// WAN TCP reachability (`~15 ms` online, `<= 2.5 s` on dead WAN or slow VPN).
pub fn has_internet_route() -> bool {
    resolve_internet_route(has_socket_route(), has_wan_reachability)
}

// Referenced only from the non-test default online_check; allow dead_code
// so test builds (which inject probe stubs) stay warning-clean.
#[allow(dead_code)]
const ONLINE_CACHE_TTL: Duration = Duration::from_secs(5);
#[allow(dead_code)]
static ONLINE_CACHE: std::sync::Mutex<Option<(bool, Instant)>> = std::sync::Mutex::new(None);
#[allow(dead_code)]
static ONLINE_PROBE_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Kick a single-flight background refresh of the cached online status.
#[allow(dead_code)]
pub fn kick_online_refresh() {
    if ONLINE_PROBE_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    crate::backend::spawn_worker(move || {
        let online = has_internet_route();
        if let Ok(mut cache) = ONLINE_CACHE.lock() {
            *cache = Some((online, Instant::now()));
        }
        ONLINE_PROBE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Non-blocking online status for UI-thread callers: fresh cache (5 s TTL)
/// wins; otherwise kick a single-flight background probe and optimistically
/// return the last known status (`true` if never probed) so a black-holed
/// WAN can never freeze the UI for the probe's 2.5 s timeout. Offline
/// verdicts land in the cache for the next check.
#[allow(dead_code)]
pub fn has_internet_route_cached() -> bool {
    let cached = ONLINE_CACHE
        .lock()
        .ok()
        .and_then(|cache| *cache);
    if let Some((online, checked_at)) = cached {
        if checked_at.elapsed() < ONLINE_CACHE_TTL {
            return online;
        }
        kick_online_refresh();
        return online;
    }
    kick_online_refresh();
    true
}

pub fn managed_by_flatpak() -> bool {
    // Called every frame on Linux; the answer cannot change in-process.
    static MANAGED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MANAGED.get_or_init(|| {
        cfg!(target_os = "linux")
            && (std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists())
    })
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

fn curl(url: &str, max_bytes: u64, timeout_secs: u64, doh_url: Option<&str>) -> std::process::Command {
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
    ]);
    if let Some(doh_url) = doh_url {
        command.args(["--doh-url", doh_url]);
    }
    #[cfg(windows)]
    command.arg("--ssl-revoke-best-effort");
    command.arg(url);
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

fn run_curl_with(
    action: &str,
    mut exec: impl FnMut(Option<&str>) -> std::io::Result<std::process::Output>,
) -> Result<std::process::Output, String> {
    let first = exec(None).map_err(|error| curl_start_error(action, error))?;
    if first.status.success() {
        return Ok(first);
    }
    if is_offline_curl_output(&first) {
        let retry =
            exec(Some(DOH_FALLBACK_URL)).map_err(|error| curl_start_error(action, error))?;
        if retry.status.success() {
            return Ok(retry);
        }
        // Keep the offline hint even when an older curl rejects --doh-url with exit code 2.
        if is_offline_curl_output(&retry) || retry.status.code() == Some(2) {
            return Err(offline_error_message(crate::vpn::is_vpn_active()));
        }
        return Err(format!(
            "{action} failed: {}",
            String::from_utf8_lossy(&retry.stderr).trim()
        ));
    }
    Err(format!(
        "{action} failed: {}",
        String::from_utf8_lossy(&first.stderr).trim()
    ))
}

fn run_curl_checked(
    action: &str,
    url: &str,
    max_bytes: u64,
    timeout_secs: u64,
    output_path: Option<&Path>,
) -> Result<std::process::Output, String> {
    run_curl_with(action, |doh_url| {
        if let (Some(_), Some(path)) = (doh_url, output_path) {
            let _ = fs::remove_file(path);
        }
        let mut command = curl(url, max_bytes, timeout_secs, doh_url);
        if let Some(path) = output_path {
            command.arg("--output").arg(path);
        }
        command.output()
    })
}

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    Ok(run_curl_checked("Update check", url, 1024 * 1024, 20, None)?.stdout)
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
    run_curl_checked(
        "Update download",
        &update.package.browser_download_url,
        update.package.size,
        600,
        Some(&path),
    )?;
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
    pub fn defer_check_for_test(&mut self) {
        self.next_check = Some(Instant::now() + CHECK_INTERVAL);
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
        crate::backend::spawn_worker(move || {
            let result = if check_live_route && !has_internet_route() {
                Err(offline_error_message(crate::vpn::is_vpn_active()))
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
        crate::backend::spawn_worker(move || {
            let result = if check_live_route && !has_internet_route() {
                Err(offline_error_message(crate::vpn::is_vpn_active()))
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
                    self.status = Some(if is_offline_message(&error) {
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
            Duration::from_secs(2),
        ));
    }

    #[test]
    fn route_without_os_cache_short_circuit_uses_live_wan_reachability() {
        assert!(!resolve_internet_route(false, || panic!("must not probe WAN without socket route")));
        assert!(resolve_internet_route(true, || true));
        assert!(!resolve_internet_route(true, || false));
    }

    #[test]
    fn offline_error_message_uses_vpn_hint_only_when_vpn_active() {
        assert_eq!(offline_error_message(false), OFFLINE_CHECK_MESSAGE);
        assert_eq!(offline_error_message(true), VPN_OFFLINE_CHECK_MESSAGE);
        assert!(is_offline_message(OFFLINE_CHECK_MESSAGE));
        assert!(is_offline_message(VPN_OFFLINE_CHECK_MESSAGE));
        assert!(!is_offline_message("Update failed: HTTP 404"));
    }

    #[test]
    fn curl_command_adds_doh_url_only_when_requested() {
        let plain: Vec<String> = curl(API_URL, 1024, 20, None)
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(!plain.iter().any(|arg| arg == "--doh-url"));
        assert_eq!(plain.last().map(String::as_str), Some(API_URL));

        let with_doh: Vec<String> = curl(API_URL, 1024, 20, Some(DOH_FALLBACK_URL))
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let idx = with_doh
            .iter()
            .position(|arg| arg == "--doh-url")
            .expect("missing --doh-url flag");
        assert_eq!(with_doh.get(idx + 1).map(String::as_str), Some(DOH_FALLBACK_URL));
        assert_eq!(with_doh.last().map(String::as_str), Some(API_URL));
    }

    #[cfg(windows)]
    #[test]
    fn doh_fallback_retries_offline_errors_and_skips_http_errors() {
        use std::os::windows::process::ExitStatusExt;
        let output = |code: u32, stdout: &[u8], stderr: &[u8]| std::process::Output {
            status: std::process::ExitStatus::from_raw(code),
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        };

        let mut seen_doh = Vec::new();
        let recovered = run_curl_with("Update check", |doh_url| {
            seen_doh.push(doh_url.map(str::to_owned));
            if doh_url.is_none() {
                Ok(output(28, b"", b"curl: (28) Resolving timed out"))
            } else {
                Ok(output(0, b"{}", b""))
            }
        })
        .expect("DoH retry should recover after DNS timeout");
        assert_eq!(recovered.stdout, b"{}");
        assert_eq!(seen_doh, vec![None, Some(DOH_FALLBACK_URL.to_owned())]);

        let mut http_calls = 0usize;
        let http_err = run_curl_with("Update check", |doh_url| {
            http_calls += 1;
            assert_eq!(doh_url, None);
            Ok(output(22, b"", b"HTTP 404"))
        })
        .unwrap_err();
        assert_eq!(http_calls, 1);
        assert_eq!(http_err, "Update check failed: HTTP 404");

        let both_failed = run_curl_with("Update check", |doh_url| {
            if doh_url.is_none() {
                Ok(output(6, b"", b"Could not resolve host"))
            } else {
                Ok(output(2, b"", b"option --doh-url: is unknown"))
            }
        })
        .unwrap_err();
        assert!(is_offline_message(&both_failed));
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
