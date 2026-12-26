//! Optional temporary Wi-Fi handoff client for paired Android `LocalOnlyHotspot` offers.
//!
//! Uses exact argument arrays (no shell interpolation), an app-generated wildcard-free
//! Windows profile name (never deletes saved profiles by raw SSID), deletes temporary XML
//! files immediately after `netsh` consumes them, and never logs Wi-Fi passphrases.

use crate::pairing::protocol::{validate_local_wifi_info, LocalWifiInfo};
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returned by `connect_temporary` so cleanup deletes only DataBeam's own temporary profile.
#[derive(Debug, Clone)]
pub struct LocalWifiSession {
    pub hotspot_ssid: String,
    pub profile_name: String,
    pub previous_ssid: Option<String>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub previous_connection_id: Option<String>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub added_preferred_network: bool,
    pub host_ip: String,
}

pub fn format_host_port(host_ip: &str, port: u16) -> String {
    let trimmed = host_ip
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_ip.trim());
    if trimmed.contains(':') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

fn format_cmd_error(program: &str, status: std::process::ExitStatus, detail: &str) -> String {
    let trimmed = detail.trim();
    let clean = trimmed
        .strip_prefix("Error: ")
        .or_else(|| trimmed.strip_prefix("error: "))
        .unwrap_or(trimmed)
        .trim_end_matches('.');
    if clean.is_empty() {
        format!("{program} exited with {status}")
    } else {
        clean.chars().take(160).collect()
    }
}

fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("{program} failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
        Err(format_cmd_error(program, out.status, detail))
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn build_windows_wlan_profile_xml(profile_name: &str, ssid: &str, password: &str) -> String {
    let profile_xml = escape_xml(profile_name);
    let ssid_xml = escape_xml(ssid);
    let pass_xml = escape_xml(password);
    format!(
        r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{profile_xml}</name>
  <SSIDConfig>
    <SSID>
      <name>{ssid_xml}</name>
    </SSID>
  </SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>manual</connectionMode>
  <MSM>
    <security>
      <authEncryption>
        <authentication>WPA2PSK</authentication>
        <encryption>AES</encryption>
        <useOneX>false</useOneX>
      </authEncryption>
      <sharedKey>
        <keyType>passPhrase</keyType>
        <protected>false</protected>
        <keyMaterial>{pass_xml}</keyMaterial>
      </sharedKey>
    </security>
  </MSM>
</WLANProfile>"#
    )
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn parse_windows_current_ssid(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((key, val)) = trimmed.split_once(':') else { continue; };
        if key.trim().eq_ignore_ascii_case("SSID") {
            let ssid = val.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_string());
            }
        }
    }
    None
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn unescape_nmcli_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        out.push('\\');
    }
    out
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn split_nmcli_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut start = 0usize;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            fields.push(unescape_nmcli_field(&line[start..idx]));
            start = idx + 1;
        }
    }
    fields.push(unescape_nmcli_field(&line[start..]));
    fields
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_nmcli_active_wifi_connection(output: &str) -> Option<(String, String)> {
    for line in output.lines() {
        let fields = split_nmcli_fields(line);
        if fields.len() < 4 {
            continue;
        }
        let name = fields[0].trim();
        let uuid = fields[1].trim();
        let conn_type = fields[2].trim();
        let active = fields[3].trim();
        if active.eq_ignore_ascii_case("yes")
            && conn_type == "802-11-wireless"
            && !name.is_empty()
            && !uuid.is_empty()
        {
            return Some((name.to_string(), uuid.to_string()));
        }
    }
    None
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn nmcli_profile_exists(output: &str, target: &str) -> bool {
    output
        .lines()
        .any(|line| unescape_nmcli_field(line.trim()) == target)
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_networksetup_current_ssid(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("Current Wi-Fi Network:") {
            let ssid = rest.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_string());
            }
        }
    }
    None
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_macos_preferred_networks(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("Preferred networks on ") {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect()
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_macos_route_interface(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("interface:") {
            let iface = rest.trim();
            if !iface.is_empty() {
                return Some(iface.to_string());
            }
        }
    }
    None
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_macos_route_on_link(output: &str, expected_iface: &str) -> bool {
    let mut matched_iface = false;
    let mut has_gateway = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("interface:") {
            matched_iface = rest.trim() == expected_iface;
        } else if let Some(gw) = trimmed.strip_prefix("gateway:") {
            // BSD routing tables print `gateway: link#<ifindex>` for direct L2 subnet routes.
            if !gw.trim().starts_with("link#") {
                has_gateway = true;
            }
        }
    }
    matched_iface && !has_gateway
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn macos_setairportnetwork_failed(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("could not find network")
        || lower.contains("failed to join")
        || lower.contains("error:")
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_nmcli_wifi_device_for_connection(output: &str, connection_name: &str) -> Option<String> {
    for line in output.lines() {
        let fields = split_nmcli_fields(line);
        if fields.len() < 3 || fields[1].trim() != "wifi" {
            continue;
        }
        let dev = fields[0].trim();
        let conn = fields[2].trim();
        if !dev.is_empty() && conn == connection_name {
            return Some(dev.to_string());
        }
    }
    None
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_linux_route_on_link(output: &str, expected_iface: Option<&str>) -> bool {
    let trimmed = output.trim();
    if trimmed.is_empty() || trimmed.contains(" via ") {
        return false;
    }
    let mut tokens = trimmed.split_whitespace();
    let mut dev = None;
    while let Some(tok) = tokens.next() {
        if tok == "dev" {
            dev = tokens.next();
            break;
        }
    }
    let Some(dev) = dev else {
        return false;
    };
    if let Some(expected) = expected_iface {
        return dev == expected;
    }
    // Without a known Wi-Fi device name, still reject common point-to-point VPN interfaces.
    !["wg", "tun", "tap", "ppp", "utun"]
        .iter()
        .any(|prefix| dev.starts_with(prefix))
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn tcp_endpoint_reachable(host_ip: &str, port: u16, timeout: std::time::Duration) -> bool {
    let Ok(addr) = format_host_port(host_ip, port).parse::<std::net::SocketAddr>() else {
        return false;
    };
    std::net::TcpStream::connect_timeout(&addr, timeout).is_ok()
}

#[cfg(target_os = "macos")]
fn wait_for_macos_hotspot_ready(iface: &str, host_ip: &str, timeout: std::time::Duration) -> (bool, bool) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let on_link = run_cmd("route", &["-n", "get", host_ip])
            .ok()
            .is_some_and(|out| parse_macos_route_on_link(&out, iface));
        if on_link && tcp_endpoint_reachable(host_ip, 9009, std::time::Duration::from_millis(800)) {
            return (true, true);
        }
        if std::time::Instant::now() >= deadline {
            return (false, on_link);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

#[cfg(target_os = "linux")]
fn wait_for_linux_hotspot_ready(
    wifi_iface: Option<&str>,
    host_ip: &str,
    timeout: std::time::Duration,
) -> (bool, bool) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let on_link = run_cmd("ip", &["-o", "route", "get", host_ip])
            .ok()
            .is_some_and(|out| parse_linux_route_on_link(&out, wifi_iface));
        if on_link && tcp_endpoint_reachable(host_ip, 9009, std::time::Duration::from_millis(800)) {
            return (true, true);
        }
        if std::time::Instant::now() >= deadline {
            return (false, on_link);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

#[cfg(windows)]
struct TempProfileFile(std::path::PathBuf);

#[cfg(windows)]
impl Drop for TempProfileFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Connects to a paired Android device's temporary `LocalOnlyHotspot` and returns a session
/// handle storing our app-generated profile name and the previous Wi-Fi SSID (if any).
pub fn connect_temporary(raw: &LocalWifiInfo) -> Result<LocalWifiSession, String> {
    let mut info = raw.clone();
    validate_local_wifi_info(&mut info)?;

    #[cfg(windows)]
    {
        let prev = run_cmd("netsh", &["wlan", "show", "interfaces"])
            .ok()
            .and_then(|out| parse_windows_current_ssid(&out));
        let suffix = crate::pairing::identity::generate_random_id_hex();
        let profile_name = format!("databeam-temp-{}", &suffix[..12]);
        let xml = build_windows_wlan_profile_xml(&profile_name, &info.ssid, &info.password);
        let temp_path = std::env::temp_dir().join(format!("{profile_name}.xml"));
        std::fs::write(&temp_path, xml.as_bytes())
            .map_err(|e| format!("Could not write temporary Wi-Fi profile: {e}"))?;
        let _guard = TempProfileFile(temp_path.clone());
        let filename_arg = format!("filename={}", temp_path.to_string_lossy());
        let _ = run_cmd("netsh", &["wlan", "add", "profile", &filename_arg, "user=current"])?;
        let name_arg = format!("name={profile_name}");
        let ssid_arg = format!("ssid={}", info.ssid);
        if let Err(err) = run_cmd("netsh", &["wlan", "connect", &name_arg, &ssid_arg]) {
            let _ = run_cmd("netsh", &["wlan", "delete", "profile", &name_arg]);
            return Err(format!("Could not join direct Wi-Fi ({err})."));
        }
        // `WlanConnect` can return before association completes; poll briefly for the target SSID.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut associated = false;
        while std::time::Instant::now() < deadline {
            if let Ok(out) = run_cmd("netsh", &["wlan", "show", "interfaces"]) {
                if parse_windows_current_ssid(&out).as_deref() == Some(info.ssid.as_str()) {
                    associated = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        if !associated {
            let session = LocalWifiSession {
                hotspot_ssid: info.ssid,
                profile_name,
                previous_ssid: prev.filter(|s| !s.is_empty()),
                previous_connection_id: None,
                added_preferred_network: false,
                host_ip: info.host_ip,
            };
            restore_previous(&session);
            return Err("Timed out waiting to associate with direct Wi-Fi.".into());
        }
        return Ok(LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            profile_name,
            previous_ssid: prev.filter(|s| s != &info.ssid),
            previous_connection_id: None,
            added_preferred_network: false,
            host_ip: info.host_ip.clone(),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let prev_conn = run_cmd(
            "nmcli",
            &["-t", "-f", "NAME,UUID,TYPE,ACTIVE", "connection", "show", "--active"],
        )
        .ok()
        .and_then(|out| parse_nmcli_active_wifi_connection(&out));
        let (prev_name, prev_uuid) = match prev_conn {
            Some((name, uuid)) if name != info.ssid => (Some(name), Some(uuid)),
            _ => (None, None),
        };
        let confirmed_absent = run_cmd("nmcli", &["-t", "-f", "NAME", "connection", "show"])
            .ok()
            .is_some_and(|out| !nmcli_profile_exists(&out, &info.ssid));
        let first = run_cmd(
            "nmcli",
            &["dev", "wifi", "connect", &info.ssid, "password", &info.password],
        );
        if let Err(err) = first {
            let lower = err.to_ascii_lowercase();
            let missing_ap = lower.contains("no network with ssid") || lower.contains("not found");
            if missing_ap {
                let _ = run_cmd("nmcli", &["dev", "wifi", "rescan"]);
                std::thread::sleep(std::time::Duration::from_millis(1500));
                run_cmd(
                    "nmcli",
                    &["dev", "wifi", "connect", &info.ssid, "password", &info.password],
                )
                .map_err(|retry_err| format!("Could not join direct Wi-Fi ({retry_err})."))?;
            } else {
                return Err(format!("Could not join direct Wi-Fi ({err})."));
            }
        }
        let wifi_iface = run_cmd("nmcli", &["-t", "-f", "DEVICE,TYPE,CONNECTION", "dev", "status"])
            .ok()
            .and_then(|out| parse_nmcli_wifi_device_for_connection(&out, &info.ssid));
        let session = LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            // Only delete a profile when a successful query confirmed it did not exist beforehand.
            profile_name: if confirmed_absent { info.ssid.clone() } else { String::new() },
            previous_ssid: prev_name,
            previous_connection_id: prev_uuid,
            added_preferred_network: false,
            host_ip: info.host_ip.clone(),
        };
        let (reachable, on_link) = wait_for_linux_hotspot_ready(
            wifi_iface.as_deref(),
            &info.host_ip,
            std::time::Duration::from_secs(12),
        );
        if !reachable && !on_link {
            restore_previous(&session);
            return Err(format!(
                "Timed out waiting for direct Wi-Fi route to {}.",
                info.host_ip
            ));
        }
        return Ok(session);
    }

    #[cfg(target_os = "macos")]
    {
        let iface = detect_macos_wifi_interface().unwrap_or_else(|| "en0".to_string());
        let prev = run_cmd("networksetup", &["-getairportnetwork", &iface])
            .ok()
            .and_then(|out| parse_networksetup_current_ssid(&out));
        let preferred_before = run_cmd("networksetup", &["-listpreferredwirelessnetworks", &iface])
            .ok()
            .map(|out| parse_macos_preferred_networks(&out));
        // Only remove the hotspot SSID on cleanup when a successful query confirmed it was absent.
        let confirmed_absent = preferred_before
            .as_ref()
            .is_some_and(|list| !list.iter().any(|s| s == &info.ssid));
        let already_connected_ssid = prev.as_deref() == Some(info.ssid.as_str());
        let already_ready = {
            let route_on_link = run_cmd("route", &["-n", "get", &info.host_ip])
                .ok()
                .is_some_and(|out| parse_macos_route_on_link(&out, &iface));
            route_on_link && tcp_endpoint_reachable(&info.host_ip, 9009, std::time::Duration::from_millis(800))
        };
        // Avoid re-running `networksetup -setairportnetwork` if the hotspot is already
        // directly reachable on the Wi-Fi interface; macOS releases DHCP on every reconnect.
        let skipped_connect = already_ready && (already_connected_ssid || prev.is_none());
        if !skipped_connect {
            let out = run_cmd(
                "networksetup",
                &["-setairportnetwork", &iface, &info.ssid, &info.password],
            )
            .map_err(|err| format!("Could not join direct Wi-Fi ({err})."))?;
            if macos_setairportnetwork_failed(&out) {
                return Err(format!("Could not join direct Wi-Fi ({}).", out.trim()));
            }
        }
        let session = LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            profile_name: iface.clone(),
            previous_ssid: prev.filter(|s| s != &info.ssid),
            previous_connection_id: None,
            added_preferred_network: !skipped_connect && confirmed_absent,
            host_ip: info.host_ip.clone(),
        };
        if !skipped_connect {
            let (reachable, on_link) =
                wait_for_macos_hotspot_ready(&iface, &info.host_ip, std::time::Duration::from_secs(15));
            if !reachable && !on_link {
                // Always restore when previous_ssid is known; when previous_ssid is redacted,
                // only skip the power-cycle fallback if we confirmed the hotspot wasn't added.
                let confirmed_not_added = !session.added_preferred_network
                    || run_cmd("networksetup", &["-listpreferredwirelessnetworks", &iface])
                        .ok()
                        .is_some_and(|out| {
                            !parse_macos_preferred_networks(&out)
                                .iter()
                                .any(|s| s == &info.ssid)
                        });
                if session.previous_ssid.is_some() || !confirmed_not_added {
                    restore_previous(&session);
                }
                return Err(format!(
                    "Timed out waiting for direct Wi-Fi route to {}.",
                    info.host_ip
                ));
            }
        }
        return Ok(session);
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = info;
        Err("Direct Wi-Fi switching is not supported on this OS.".into())
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_wifi_interface() -> Option<String> {
    let out = run_cmd("networksetup", &["-listallhardwareports"]).ok()?;
    let mut is_wifi = false;
    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(port) = trimmed.strip_prefix("Hardware Port:") {
            let lower = port.trim().to_ascii_lowercase();
            is_wifi = lower.contains("wi-fi") || lower.contains("airport");
        } else if is_wifi {
            if let Some(dev) = trimmed.strip_prefix("Device:") {
                let dev = dev.trim();
                if !dev.is_empty() {
                    return Some(dev.to_string());
                }
            }
        }
    }
    None
}

/// Restores the previous Wi-Fi network (if captured) and removes only DataBeam's temporary profile.
pub fn restore_previous(session: &LocalWifiSession) {
    #[cfg(windows)]
    {
        let name_arg = format!("name={}", session.profile_name);
        let _ = run_cmd("netsh", &["wlan", "disconnect"]);
        let _ = run_cmd("netsh", &["wlan", "delete", "profile", &name_arg]);
        if let Some(prev) = session
            .previous_ssid
            .as_deref()
            .filter(|s| !s.is_empty() && *s != session.hotspot_ssid)
        {
            let prev_arg = format!("name={prev}");
            let _ = run_cmd("netsh", &["wlan", "connect", &prev_arg]);
        }
    }

    #[cfg(target_os = "linux")]
    {
        if !session.profile_name.is_empty() {
            let _ = run_cmd("nmcli", &["connection", "delete", "id", &session.profile_name]);
        }
        if let Some(uuid) = session
            .previous_connection_id
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            let _ = run_cmd("nmcli", &["connection", "up", "uuid", uuid]);
        } else if let Some(prev) = session
            .previous_ssid
            .as_deref()
            .filter(|s| !s.is_empty() && *s != session.hotspot_ssid)
        {
            let _ = run_cmd("nmcli", &["connection", "up", "id", prev]);
        } else if session.profile_name.is_empty() {
            // Wi-Fi started disconnected and the hotspot reused a saved profile:
            // disconnect without deleting the user's profile.
            let _ = run_cmd("nmcli", &["connection", "down", "id", &session.hotspot_ssid]);
        }
    }

    #[cfg(target_os = "macos")]
    {
        let iface = if session.profile_name.is_empty() {
            "en0"
        } else {
            session.profile_name.as_str()
        };
        if session.added_preferred_network {
            let _ = run_cmd(
                "networksetup",
                &["-removepreferredwirelessnetwork", iface, &session.hotspot_ssid],
            );
        }
        if let Some(prev) = session
            .previous_ssid
            .as_deref()
            .filter(|s| !s.is_empty() && *s != session.hotspot_ssid)
        {
            let _ = run_cmd("networksetup", &["-setairportnetwork", iface, prev]);
        } else if session.added_preferred_network {
            // macOS 26+ may redact current SSID from `-getairportnetwork`; cycling Wi-Fi power
            // drops the temporary hotspot immediately so macOS rejoins a saved network.
            let _ = run_cmd("networksetup", &["-setairportpower", iface, "off"]);
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = run_cmd("networksetup", &["-setairportpower", iface, "on"]);
        }
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = session;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escaping_and_app_profile_name_stay_safe() {
        let xml = build_windows_wlan_profile_xml("databeam-temp-abc123", "Phone<AP>*&1", "p\"a&s's<word>");
        assert!(xml.contains("<name>databeam-temp-abc123</name>"));
        assert!(xml.contains("Phone&lt;AP&gt;*&amp;1"));
        assert!(xml.contains("p&quot;a&amp;s&apos;s&lt;word&gt;"));
        assert!(xml.contains("<connectionMode>manual</connectionMode>"));
        assert!(!xml.contains("Phone<AP>*&1"));
    }

    #[test]
    fn ssid_parsers_handle_platform_outputs() {
        let win = "    Name                   : Wi-Fi\n    State                  : connected\n    SSID                   : Home-5G\n    BSSID                  : aa:bb:cc:dd:ee:ff\n";
        assert_eq!(parse_windows_current_ssid(win).as_deref(), Some("Home-5G"));
        assert_eq!(parse_windows_current_ssid("    State : disconnected\n"), None);

        let linux = "Wired\\:1:11111111-1111-1111-1111-111111111111:802-3-ethernet:yes\nOffice\\:WiFi\\\\A:22222222-2222-2222-2222-222222222222:802-11-wireless:yes\n";
        assert_eq!(
            parse_nmcli_active_wifi_connection(linux),
            Some((
                "Office:WiFi\\A".to_string(),
                "22222222-2222-2222-2222-222222222222".to_string()
            ))
        );
        assert!(nmcli_profile_exists("Home\\:5G\nAndroidShare_1234\n", "Home:5G"));
        assert!(!nmcli_profile_exists("Home\\:5G\n", "Other"));

        let mac = "Current Wi-Fi Network: Studio\n";
        assert_eq!(parse_networksetup_current_ssid(mac).as_deref(), Some("Studio"));
        assert_eq!(
            parse_networksetup_current_ssid("You are not associated with an AirPort network.\n"),
            None
        );

        let prefs = "Preferred networks on en0:\n\tHome-5G\n\tAndroidShare_8538\n";
        assert_eq!(parse_macos_preferred_networks(prefs), vec!["Home-5G", "AndroidShare_8538"]);

        let route_direct = "   route to: 10.153.123.2\ndestination: 10.153.123.2\n  interface: en0\n      flags: <UP,HOST,DONE,LLINFO,IFSCOPE>\n";
        let route_link_gw = "   route to: 10.153.123.2\ndestination: 10.153.123.0\n    gateway: link#11\n  interface: en0\n";
        let route_gw = "   route to: 10.153.123.2\ndestination: default\n    gateway: 192.168.1.1\n  interface: en0\n";
        assert_eq!(parse_macos_route_interface(route_direct).as_deref(), Some("en0"));
        assert!(parse_macos_route_on_link(route_direct, "en0"));
        assert!(parse_macos_route_on_link(route_link_gw, "en0"));
        assert!(!parse_macos_route_on_link(route_gw, "en0"));
        assert!(!parse_macos_route_on_link(route_direct, "en1"));
        assert!(macos_setairportnetwork_failed("Could not find network AndroidShare_1234.\n"));
        assert!(!macos_setairportnetwork_failed(""));

        assert_eq!(
            parse_nmcli_wifi_device_for_connection("wlan0:wifi:Home\nwlan1:wifi:AndroidShare_1234\n", "AndroidShare_1234").as_deref(),
            Some("wlan1")
        );
        assert_eq!(
            parse_nmcli_wifi_device_for_connection("wlan0:wifi:Home\nwlan1:wifi:Phone transfer\n", "AndroidShare_1234"),
            None
        );
        assert!(parse_linux_route_on_link("10.153.123.2 dev wlan0 src 10.153.123.163 uid 1000", Some("wlan0")));
        assert!(!parse_linux_route_on_link("10.153.123.2 dev wg0 src 10.2.0.2 uid 1000", Some("wlan0")));
        assert!(!parse_linux_route_on_link("10.153.123.2 dev wg0 src 10.2.0.2 uid 1000", None));
        assert!(!parse_linux_route_on_link("10.153.123.2 via 192.168.1.1 dev wlan0 src 192.168.1.20", Some("wlan0")));
    }

    #[test]
    fn formats_direct_hotspot_relay_host_port() {
        assert_eq!(format_host_port("10.171.151.215", 9009), "10.171.151.215:9009");
        assert_eq!(format_host_port("fe80::1", 9009), "[fe80::1]:9009");
        assert_eq!(format_host_port("[fe80::1]", 9009), "[fe80::1]:9009");
    }
}
