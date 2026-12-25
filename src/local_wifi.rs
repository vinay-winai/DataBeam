//! Optional temporary Wi-Fi handoff client for paired Android `LocalOnlyHotspot` offers.
//!
//! Uses exact argument arrays (no shell interpolation), deletes temporary Windows WLAN XML
//! profiles immediately after `netsh` consumes them, removes the saved profile on restore,
//! and never logs Wi-Fi passphrases.

use crate::pairing::protocol::{validate_local_wifi_info, LocalWifiInfo};
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
fn build_windows_wlan_profile_xml(ssid: &str, password: &str) -> String {
    let ssid_xml = escape_xml(ssid);
    let pass_xml = escape_xml(password);
    format!(
        r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{ssid_xml}</name>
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

/// Connects to a paired Android device's temporary `LocalOnlyHotspot` and returns the
/// previously connected Wi-Fi SSID (if any) so it can be restored when the transfer finishes.
pub fn connect_temporary(raw: &LocalWifiInfo) -> Result<Option<String>, String> {
    let mut info = raw.clone();
    validate_local_wifi_info(&mut info)?;

    #[cfg(windows)]
    {
        let prev = run_cmd("netsh", &["wlan", "show", "interfaces"])
            .ok()
            .and_then(|out| parse_windows_current_ssid(&out));
        let xml = build_windows_wlan_profile_xml(&info.ssid, &info.password);
        let temp_path = std::env::temp_dir().join(format!(
            "databeam-wifi-{}.xml",
            crate::pairing::identity::generate_random_id_hex()
        ));
        std::fs::write(&temp_path, xml.as_bytes())
            .map_err(|e| format!("Could not write temporary Wi-Fi profile: {e}"))?;
        let _guard = TempProfileFile(temp_path.clone());
        let filename_arg = format!("filename={}", temp_path.to_string_lossy());
        let _ = run_cmd("netsh", &["wlan", "add", "profile", &filename_arg, "user=current"])?;
        let name_arg = format!("name={}", info.ssid);
        if let Err(err) = run_cmd("netsh", &["wlan", "connect", &name_arg]) {
            let _ = run_cmd("netsh", &["wlan", "delete", "profile", &name_arg]);
            return Err(format!("Could not join direct Wi-Fi ({err})."));
        }
        return Ok(prev.filter(|s| s != &info.ssid));
    }

    #[cfg(target_os = "linux")]
    {
        let prev = run_cmd("nmcli", &["-t", "-f", "ACTIVE,SSID", "dev", "wifi"])
            .ok()
            .and_then(|out| parse_nmcli_active_ssid(&out));
        run_cmd(
            "nmcli",
            &["dev", "wifi", "connect", &info.ssid, "password", &info.password],
        )
        .map_err(|err| format!("Could not join direct Wi-Fi ({err})."))?;
        return Ok(prev.filter(|s| s != &info.ssid));
    }

    #[cfg(target_os = "macos")]
    {
        let prev = run_cmd("networksetup", &["-getairportnetwork", "en0"])
            .ok()
            .and_then(|out| parse_networksetup_current_ssid(&out));
        run_cmd(
            "networksetup",
            &["-setairportnetwork", "en0", &info.ssid, &info.password],
        )
        .map_err(|err| format!("Could not join direct Wi-Fi ({err})."))?;
        return Ok(prev.filter(|s| s != &info.ssid));
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = info;
        Err("Direct Wi-Fi switching is not supported on this OS.".into())
    }
}

/// Restores the previous Wi-Fi network (if captured) and removes the temporary hotspot profile.
pub fn restore_previous(prev_ssid: Option<&str>, hotspot_ssid: &str) {
    #[cfg(windows)]
    {
        let name_arg = format!("name={hotspot_ssid}");
        let _ = run_cmd("netsh", &["wlan", "disconnect"]);
        let _ = run_cmd("netsh", &["wlan", "delete", "profile", &name_arg]);
        if let Some(prev) = prev_ssid.filter(|s| !s.is_empty() && *s != hotspot_ssid) {
            let prev_arg = format!("name={prev}");
            let _ = run_cmd("netsh", &["wlan", "connect", &prev_arg]);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let _ = run_cmd("nmcli", &["connection", "delete", "id", hotspot_ssid]);
        if let Some(prev) = prev_ssid.filter(|s| !s.is_empty() && *s != hotspot_ssid) {
            let _ = run_cmd("nmcli", &["connection", "up", "id", prev]);
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(prev) = prev_ssid.filter(|s| !s.is_empty() && *s != hotspot_ssid) {
            let _ = run_cmd("networksetup", &["-setairportnetwork", "en0", prev]);
        }
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (prev_ssid, hotspot_ssid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escaping_and_profile_generation_stay_safe() {
        let xml = build_windows_wlan_profile_xml("Phone<AP>&1", "p\"a&s's<word>");
        assert!(xml.contains("Phone&lt;AP&gt;&amp;1"));
        assert!(xml.contains("p&quot;a&amp;s&apos;s&lt;word&gt;"));
        assert!(xml.contains("<connectionMode>manual</connectionMode>"));
        assert!(!xml.contains("Phone<AP>&1"));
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
}
