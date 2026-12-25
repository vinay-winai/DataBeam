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
        Err(format!("{program} exited with {}: {}", out.status, detail.chars().take(160).collect::<String>()))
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
fn parse_nmcli_active_ssid(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(ssid) = line.strip_prefix("yes:") {
            let ssid = ssid.trim();
            if !ssid.is_empty() {
                return Some(ssid.to_string());
            }
        }
    }
    None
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
                host_ip: info.host_ip,
            };
            restore_previous(&session);
            return Err("Timed out waiting to associate with direct Wi-Fi.".into());
        }
        return Ok(LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            profile_name,
            previous_ssid: prev.filter(|s| s != &info.ssid),
            host_ip: info.host_ip.clone(),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let prev = run_cmd("nmcli", &["-t", "-f", "ACTIVE,SSID", "dev", "wifi"])
            .ok()
            .and_then(|out| parse_nmcli_active_ssid(&out));
        let existed = run_cmd("nmcli", &["-t", "-f", "NAME", "connection", "show"])
            .ok()
            .is_some_and(|out| out.lines().any(|line| line.trim() == info.ssid));
        run_cmd(
            "nmcli",
            &["dev", "wifi", "connect", &info.ssid, "password", &info.password],
        )
        .map_err(|err| format!("Could not join direct Wi-Fi ({err})."))?;
        return Ok(LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            // Only delete a profile we created; never remove a pre-existing saved network.
            profile_name: if existed { String::new() } else { info.ssid.clone() },
            previous_ssid: prev.filter(|s| s != &info.ssid),
            host_ip: info.host_ip.clone(),
        });
    }

    #[cfg(target_os = "macos")]
    {
        let iface = detect_macos_wifi_interface().unwrap_or_else(|| "en0".to_string());
        let prev = run_cmd("networksetup", &["-getairportnetwork", &iface])
            .ok()
            .and_then(|out| parse_networksetup_current_ssid(&out));
        run_cmd(
            "networksetup",
            &["-setairportnetwork", &iface, &info.ssid, &info.password],
        )
        .map_err(|err| format!("Could not join direct Wi-Fi ({err})."))?;
        return Ok(LocalWifiSession {
            hotspot_ssid: info.ssid.clone(),
            profile_name: iface,
            previous_ssid: prev.filter(|s| s != &info.ssid),
            host_ip: info.host_ip.clone(),
        });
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
        if let Some(prev) = session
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
        if let Some(prev) = session
            .previous_ssid
            .as_deref()
            .filter(|s| !s.is_empty() && *s != session.hotspot_ssid)
        {
            let iface = if session.profile_name.is_empty() { "en0" } else { session.profile_name.as_str() };
            let _ = run_cmd("networksetup", &["-setairportnetwork", iface, prev]);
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

        let linux = "no:Guest\nyes:Office-WiFi\n";
        assert_eq!(parse_nmcli_active_ssid(linux).as_deref(), Some("Office-WiFi"));

        let mac = "Current Wi-Fi Network: Studio\n";
        assert_eq!(parse_networksetup_current_ssid(mac).as_deref(), Some("Studio"));
    }

    #[test]
    fn formats_direct_hotspot_relay_host_port() {
        assert_eq!(format_host_port("10.171.151.215", 9009), "10.171.151.215:9009");
        assert_eq!(format_host_port("fe80::1", 9009), "[fe80::1]:9009");
        assert_eq!(format_host_port("[fe80::1]", 9009), "[fe80::1]:9009");
    }
}
