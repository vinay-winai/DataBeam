use super::*;

pub(super) fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub(super) fn restore_bundled_croc_to(output: &Path, gzip: &[u8], expected_sha256: &str) -> Result<PathBuf, String> {
    if gzip.is_empty() {
        return Err("This development build has no patched Croc payload. Run scripts/prepare_croc.py and rebuild DataBeam.".to_string());
    }
    if file_sha256(output).ok().is_some_and(|digest| digest == expected_sha256) {
        set_executable_permissions(output);
        return Ok(output.to_path_buf());
    }
    let parent = output.parent().ok_or("Croc cache path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| format!("Create Croc cache: {e}"))?;
    let mut staged = tempfile::Builder::new().prefix("croc-bundle-")
        .suffix(if cfg!(windows) { ".exe" } else { "" }).tempfile_in(parent)
        .map_err(|e| format!("Stage bundled Croc: {e}"))?;
    let mut bytes = Vec::new();
    GzDecoder::new(gzip).read_to_end(&mut bytes).map_err(|e| format!("Decode bundled Croc: {e}"))?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if digest != expected_sha256 {
        return Err("Bundled Croc SHA-256 mismatch".to_string());
    }
    staged.write_all(&bytes).map_err(|e| format!("Write bundled Croc: {e}"))?;
    set_executable_permissions(staged.path());
    staged.persist(output).map_err(|e| format!("Restore bundled Croc: {}", e.error))?;
    Ok(output.to_path_buf())
}

pub(super) fn restore_bundled_croc() -> Result<PathBuf, String> {
    let path = restore_bundled_croc_to(&managed_binary_path(&Tool::Croc), CROC_GZ, CROC_BINARY_SHA256)?;
    prune_stale_croc_cache(&bundled_bin_dir(), &active_croc_cache_dir_name());
    Ok(path)
}

// ── Tool Detection ─────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum Tool {
    Croc,
    Sendme,
}

impl Tool {
    pub fn name(&self) -> &str {
        match self {
            Tool::Croc => "croc",
            Tool::Sendme => "sendme",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolStatus {
    pub tool: Tool,
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct GitHubRelease {
    pub(super) tag_name: String,
    pub(super) assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
pub(super) struct GitHubAsset {
    pub(super) name: String,
    pub(super) browser_download_url: String,
    pub(super) size: Option<u64>,
    pub(super) digest: Option<String>,
}

pub(super) fn verify_asset_digest(bytes: &[u8], digest: Option<&str>) -> Result<(), String> {
    let Some(expected) = digest.and_then(|d| d.strip_prefix("sha256:")) else {
        return Ok(());
    };
    let actual: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(())
    } else {
        Err("download checksum mismatch".to_string())
    }
}

/// Hard caps for managed-binary downloads/extractions (B4): real croc/sendme
/// assets are ~10-25 MB; 256 MiB leaves generous headroom while bounding
/// memory/disk exposure from a hostile or compromised asset.
pub(super) const MAX_MANAGED_ASSET_BYTES: u64 = 256 << 20;

pub(super) fn sendme_cargo_value(section: &str, target_key: &str) -> Option<&'static str> {
    let mut in_section = false;
    for line in include_str!("../../third_party/sendme/Cargo.toml").lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == section;
            continue;
        }
        if !in_section || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != target_key {
            continue;
        }
        let version = value.trim().trim_matches('"');
        if !version.is_empty() {
            return Some(version);
        }
    }
    None
}

pub(super) fn native_sendme_version() -> Option<&'static str> {
    sendme_cargo_value("[package]", "version")
}

pub(super) fn native_iroh_version() -> &'static str {
    sendme_cargo_value("[dependencies]", "iroh").unwrap_or("1.6.0")
}

pub(super) fn detect_native_sendme() -> ToolStatus {
    let iroh = native_iroh_version();
    let version = native_sendme_version()
        .map(|version| format!("iroh {iroh} (sendme {version})"))
        .or_else(|| Some(format!("iroh {iroh} (native)")));

    ToolStatus {
        tool: Tool::Sendme,
        available: true,
        path: None,
        version,
    }
}

pub(super) fn managed_binary_name(tool: &Tool) -> String {
    if cfg!(windows) {
        format!("{}.exe", tool.name())
    } else {
        tool.name().to_string()
    }
}

pub(super) fn managed_binary_path(tool: &Tool) -> PathBuf {
    let base = if matches!(tool, Tool::Croc) {
        bundled_bin_dir().join(active_croc_cache_dir_name())
    } else {
        bundled_bin_dir()
    };
    base.join(managed_binary_name(tool))
}

/// True when `path` is our own managed croc binary (not a system install).
/// Legacy migration must only ever replace the managed copy — re-downloading
/// every 6h because a *system* croc predates `update` would be pure waste.
pub fn is_managed_croc_binary(path: &str) -> bool {
    managed_binary_path(&Tool::Croc).to_string_lossy() == path
}

pub(super) fn set_executable_permissions(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(_path, fs::Permissions::from_mode(0o755));
    }
}

pub(super) fn github_repo(tool: &Tool) -> &'static str {
    match tool {
        Tool::Croc => "schollz/croc",
        Tool::Sendme => "n0-computer/sendme",
    }
}

pub(super) fn fetch_release(tool: &Tool) -> Result<GitHubRelease, String> {
    let release = if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        format!("tags/{SUPPORTED_CROC_VERSION}")
    } else {
        "latest".to_string()
    };
    let url = format!(
        "https://api.github.com/repos/{}/releases/{release}", github_repo(tool)
    );
    let json = download_bytes(&url)?;
    serde_json::from_slice::<GitHubRelease>(&json)
        .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))
}

pub(super) fn find_asset_by_markers<'a>(
    release: &'a GitHubRelease,
    prefix: &str,
    markers: &[&str],
) -> Option<&'a GitHubAsset> {
    for marker in markers {
        if let Some(asset) = release.assets.iter().find(|asset| {
            asset.name.starts_with(prefix)
                && asset.name.contains(marker)
                && (asset.name.ends_with(".tar.gz") || asset.name.ends_with(".zip"))
        }) {
            return Some(asset);
        }
    }
    None
}

pub(super) fn sendme_asset_markers() -> Option<&'static [&'static str]> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(&["-darwin-aarch64"]),
        ("macos", "x86_64") => Some(&["-darwin-x86_64"]),
        ("linux", "aarch64") => Some(&["-linux-aarch64"]),
        ("linux", "x86_64") => Some(&["-linux-x86_64"]),
        ("windows", "x86_64") => Some(&["-windows-x86_64"]),
        // Sendme currently ships Windows x86_64 only. On ARM64 Windows, prefer native if it
        // appears in a future release and otherwise fall back to x86_64.
        ("windows", "aarch64") => Some(&["-windows-aarch64", "-windows-x86_64"]),
        _ => None,
    }
}

pub(super) fn croc_asset_markers() -> Option<&'static [&'static str]> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(&["macOS-ARM64", "macOS-64bit"]),
        ("macos", "x86_64") => Some(&["macOS-64bit"]),
        ("linux", "aarch64") => Some(&["Linux-ARM64"]),
        ("linux", "x86_64") => Some(&["Linux-64bit"]),
        ("linux", "arm") => Some(&["Linux-ARM"]),
        ("windows", "aarch64") => Some(&["Windows-ARM64", "Windows-64bit"]),
        ("windows", "x86_64") => Some(&["Windows-64bit"]),
        ("windows", "arm") => Some(&["Windows-ARM", "Windows-64bit"]),
        _ => None,
    }
}

pub(super) fn find_release_asset<'a>(tool: &Tool, release: &'a GitHubRelease) -> Option<&'a GitHubAsset> {
    match tool {
        Tool::Sendme => find_asset_by_markers(release, "sendme-", sendme_asset_markers()?),
        Tool::Croc => find_asset_by_markers(release, "croc_", croc_asset_markers()?),
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let output = new_hidden_command("curl")
        .args(["-fsSL", "--connect-timeout", "20", "--max-time", "180", "--max-filesize", &MAX_MANAGED_ASSET_BYTES.to_string(), "-A", "databeam", url])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to execute curl: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "curl download failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    Ok(output.stdout)
}

#[cfg(target_os = "windows")]
pub(super) fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    fn escape_ps_single_quote(value: &str) -> String {
        value.replace('\'', "''")
    }

    let tmp =
        tempfile::NamedTempFile::new().map_err(|e| format!("Failed to allocate temp file: {e}"))?;
    let tmp_path = tmp.into_temp_path(); // Close file handle, keep temp path
    let tmp_path_str = tmp_path.to_string_lossy().to_string();

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; $ErrorActionPreference='Stop'; $limit={}; $tmp='{}'; try {{ $req=[System.Net.HttpWebRequest]::Create('{}'); $req.Timeout=180000; $req.ReadWriteTimeout=180000; $req.UserAgent='Mozilla/5.0 (Windows NT 10.0; Win64; x64) DataBeam/{}'; $req.Accept='application/vnd.github+json, application/octet-stream'; $resp=$req.GetResponse(); try {{ if ($resp.ContentLength -gt $limit) {{ throw \"Asset exceeds size limit: $($resp.ContentLength) bytes\" }}; $in=$resp.GetResponseStream(); $out=[System.IO.File]::Create($tmp); try {{ $buf=New-Object byte[] 65536; [long]$total=0; while (($n=$in.Read($buf,0,$buf.Length)) -gt 0) {{ $total+=$n; if ($total -gt $limit) {{ throw \"Downloaded asset exceeds size limit: $total bytes\" }}; $out.Write($buf,0,$n) }} }} finally {{ $out.Dispose(); $in.Dispose() }} }} finally {{ $resp.Dispose() }} }} catch {{ Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue; throw }}",
        MAX_MANAGED_ASSET_BYTES,
        escape_ps_single_quote(&tmp_path_str),
        escape_ps_single_quote(url),
        env!("CARGO_PKG_VERSION")
    );

    let output = new_hidden_command("powershell")
        .args(["-NoProfile", "-Command", &script])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to execute PowerShell download: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "PowerShell download failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let downloaded_len = fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
    if downloaded_len > MAX_MANAGED_ASSET_BYTES {
        return Err(format!("Downloaded asset exceeds size limit: {downloaded_len} bytes"));
    }
    fs::read(&tmp_path).map_err(|e| format!("Failed to read downloaded file: {e}"))
}

pub(super) fn copy_capped(reader: &mut impl Read, out: &mut fs::File) -> Result<(), String> {
    use std::io::Write;
    let mut remaining = MAX_MANAGED_ASSET_BYTES;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let to_read = buf.len().min((remaining + 1) as usize);
        let read = reader.read(&mut buf[..to_read]).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(());
        }
        if (read as u64) > remaining {
            return Err("Extracted binary exceeds size limit".to_string());
        }
        remaining -= read as u64;
        out.write_all(&buf[..read]).map_err(|e| e.to_string())?;
    }
}

pub(super) fn try_extract_matching_binary<R: std::io::Read>(
    entry_path: &Path,
    expected_name: &str,
    reader: &mut R,
    output_path: &Path,
) -> Result<bool, String> {
    let entry_name = entry_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !entry_name.eq_ignore_ascii_case(expected_name) {
        return Ok(false);
    }
    let mut out = fs::File::create(output_path).map_err(|e| e.to_string())?;
    copy_capped(reader, &mut out)?;
    set_executable_permissions(output_path);
    Ok(true)
}

pub(super) fn extract_binary_from_tar_gz(
    archive_bytes: &[u8],
    expected_name: &str,
    output_path: &Path,
) -> Result<(), String> {
    let cursor = Cursor::new(archive_bytes);
    let decoder = GzDecoder::new(cursor);
    let mut archive = tar::Archive::new(decoder);

    for entry_res in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        if try_extract_matching_binary(&path, expected_name, &mut entry, output_path)? {
            return Ok(());
        }
    }

    Err(format!(
        "Archive did not contain expected binary '{}'",
        expected_name
    ))
}

pub(super) fn extract_binary_from_zip(
    archive_bytes: &[u8],
    expected_name: &str,
    output_path: &Path,
) -> Result<(), String> {
    let cursor = Cursor::new(archive_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|e| e.to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.name().ends_with('/') {
            continue;
        }
        let path = PathBuf::from(entry.name());
        if try_extract_matching_binary(&path, expected_name, &mut entry, output_path)? {
            return Ok(());
        }
    }

    Err(format!(
        "Archive did not contain expected binary '{}'",
        expected_name
    ))
}

/// Non-empty cached managed binary, if present. Never touches the network.
/// This path never launches subprocesses; version/quarantine work runs later.
pub(super) fn cached_managed_binary(tool: &Tool) -> Option<PathBuf> {
    let path = managed_binary_path(tool);
    if path.exists() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
        Some(path)
    } else {
        None
    }
}

/// macOS tags files downloaded by an app with com.apple.quarantine; the
/// first exec then stalls in Gatekeeper verification (on the calling
/// thread). Managed binaries are built from verified upstream source, so
/// clearing the flag best-effort is safe.
#[cfg(target_os = "macos")]
pub(super) fn strip_quarantine(path: &Path) {
    let _ = std::process::Command::new("xattr")
        .args(["-d", "com.apple.quarantine"])
        .arg(path)
        .output();
}

pub fn install_managed_binary(tool: &Tool) -> Option<PathBuf> {
    if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        return restore_bundled_croc().map_err(|e| eprintln!("Croc install failed: {e}")).ok();
    }
    if let Some(cached) = cached_managed_binary(tool) {
        return Some(cached);
    }
    download_managed_binary(tool).map_err(|e| {
        eprintln!("{} install failed: {e}", tool.name());
    }).ok()
}

pub(super) fn download_managed_binary(tool: &Tool) -> Result<PathBuf, String> {
    if matches!(tool, Tool::Croc) && CROC_COMPATIBILITY_PINNED {
        return restore_bundled_croc();
    }
    let output_path = managed_binary_path(tool);
    fs::create_dir_all(output_path.parent().ok_or("Binary path has no parent")?)
        .map_err(|e| format!("Create binary cache: {e}"))?;
    let release = fetch_release(tool)?;
    let asset = find_release_asset(tool, &release).ok_or_else(|| format!(
        "{} has no release asset for {}-{} in {}",
        tool.name(), std::env::consts::OS, std::env::consts::ARCH, release.tag_name
    ))?;
    if asset.size.is_some_and(|size| size > MAX_MANAGED_ASSET_BYTES) {
        return Err(format!("{} asset exceeds size limit: {} bytes", tool.name(), asset.size.unwrap()));
    }
    let bytes = download_bytes(&asset.browser_download_url)?;
    if bytes.len() as u64 > MAX_MANAGED_ASSET_BYTES {
        return Err(format!("{} download exceeds size limit", tool.name()));
    }
    if let Some(size) = asset.size {
        if bytes.len() as u64 != size {
            return Err(format!("{} download size mismatch: expected {size} bytes, got {}", tool.name(), bytes.len()));
        }
    }
    // Verify the GitHub-published SHA-256 digest (when the API provides one)
    // BEFORE extraction or any execution of the staged binary (B4).
    verify_asset_digest(&bytes, asset.digest.as_deref())
        .map_err(|error| format!("{} {error}", tool.name()))?;
    stage_managed_binary(tool, &asset.name, &bytes, &release.tag_name, &output_path)?;
    Ok(output_path)
}

/// Stage beside the destination so replacement is atomic and a failed
/// download, extraction or version probe leaves the working copy intact.
pub(super) fn stage_managed_binary(
    tool: &Tool, asset_name: &str, bytes: &[u8], release_tag: &str, output_path: &Path,
) -> Result<(), String> {
    let parent = output_path.parent().ok_or("Binary path has no parent")?;
    let staged = tempfile::Builder::new().prefix("croc-stage-")
        .suffix(if cfg!(windows) { ".exe" } else { "" }).tempfile_in(parent)
        .map_err(|e| format!("Stage binary: {e}"))?.into_temp_path();
    if asset_name.ends_with(".tar.gz") {
        extract_binary_from_tar_gz(bytes, &managed_binary_name(tool), &staged)?;
    } else if asset_name.ends_with(".zip") {
        extract_binary_from_zip(bytes, &managed_binary_name(tool), &staged)?;
    } else {
        return Err(format!("Unsupported archive format: {asset_name}"));
    }
    if fs::metadata(&staged).map_err(|e| e.to_string())?.len() == 0 {
        return Err("Downloaded binary is empty".to_string());
    }
    set_executable_permissions(&staged);
    #[cfg(target_os = "macos")]
    strip_quarantine(&staged);
    if matches!(tool, Tool::Croc) {
        let reported = croc_version_string(&staged.to_string_lossy())
            .ok_or("Downloaded croc could not report its version")?;
        verify_croc_version(&reported, release_tag)?;
    }
    staged.persist(output_path).map_err(|e| format!("Replace cached binary: {}", e.error))?;
    Ok(())
}

// ── Croc Self-Update (`croc update`) ─────────────────────────────────
// Managed croc is compatibility-pinned. The self-update machinery remains
// available for a future verified release, but cannot replace the pin:
//
//   1. `croc update --check`  → detect whether an update is available.
//   2. `croc update --yes`    → apply it non-interactively.
//
// Restoring a managed copy extracts the bundled patch while pinned.

/// Result of `croc update --check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrocUpdateCheck {
    Pinned { version: String },
    UpToDate {
        version: String,
        raw: String,
    },
    Available {
        current: String,
        latest: String,
        raw: String,
    },
    /// Binary is package-managed / non-writable: croc prints upgrade guidance
    /// instead of self-updating. Never attempt to overwrite it.
    NotWritable {
        raw: String,
    },
    /// Binary predates the `update` subcommand (or otherwise doesn't support
    /// it). Caller should migrate via managed re-download instead.
    Unsupported {
        raw: String,
    },
    Unknown {
        raw: String,
    },
}

/// Outcome of `croc update --yes` (or interactive `croc update` + `y`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrocUpdateApplyOutcome {
    pub updated: bool,
    pub already_up_to_date: bool,
    pub not_writable: bool,
    /// croc refused to self-update for environment reasons (verified live:
    /// Windows always refuses with "cannot safely replace the running
    /// executable in place"; Unix refuses unless the binary carries the
    /// official-installer registration). Caller should fall back to a
    /// managed re-download (managed copy only) instead of retrying.
    pub needs_redownload: bool,
    pub new_version: Option<String>,
    pub raw: String,
}

/// Extract `(current, latest)` from an availability line.
/// Expected: "croc v11.5.0 is available (current: v11.2.5)."
/// Operates on the lowercased line throughout so non-ASCII input can never
/// misalign byte indices (version tokens are ASCII by construction).
pub(super) fn extract_croc_versions_from_available_line(lower: &str) -> Option<(String, String)> {
    let avail_idx = lower.find("is available")?;
    let current_idx = lower.find("(current:")?;
    let before = lower[..avail_idx].trim();
    let latest = before
        .split_whitespace()
        .last()?
        .trim()
        .trim_matches(['.', ',', ';', ')', '('])
        .to_string();
    let after = &lower[current_idx + "(current:".len()..];
    let current = after
        .split_whitespace()
        .next()?
        .trim()
        .trim_matches(['.', ',', ';', ')', '(', ':'])
        .to_string();
    if latest.is_empty() || current.is_empty() {
        return None;
    }
    Some((current, latest))
}

pub(super) fn contains_package_manager_guidance(lower: &str) -> bool {
    lower.contains("upgrade with")
        || lower.contains("package-manager")
        || lower.contains("package manager")
        || lower.contains("will not be overwritten")
        || lower.contains("not be overwritten")
        || lower.contains("use your package manager")
        || lower.contains("install a stable croc release")
        || lower.contains("cannot update development build")
}

pub(super) fn looks_like_legacy_receive_prompt(output: &str) -> bool {
    let lower = output.to_lowercase();
    lower.contains("enter receive code") || lower.contains("could not read receive code")
}

/// True when croc declined to self-update for environment reasons rather
/// than failing. Verified against 11.5.x source (`registeredWritableTarget`)
/// and live on Windows: unconditional refusal there, registration/writability
/// probes elsewhere. None of these are fixed by retrying or piping `y`.
pub(super) fn is_self_update_refusal(lower: &str) -> bool {
    lower.contains("cannot safely replace the running executable")
        || lower.contains("not registered as an official standalone install")
        || lower.contains("registration does not match the running executable")
        || lower.contains("not a replaceable regular file")
        || lower.contains("not writable without privilege escalation")
        || lower.contains("directory is not writable without privilege escalation")
}

/// Pure parser for `croc update --check` output. Unit-tested below.
pub fn parse_croc_update_check_output(output: &str) -> CrocUpdateCheck {
    let raw = output.to_string();
    let lower = output.to_lowercase();
    if looks_like_legacy_receive_prompt(output)
        || lower.contains("unknown command")
        || (lower.contains("incorrect usage") && lower.contains("update"))
    {
        return CrocUpdateCheck::Unsupported { raw };
    }
    if lower.contains("is up to date") {
        let version = lower
            .split_whitespace()
            .find(|t| {
                let c = t.trim_matches(|c: char| !c.is_alphanumeric() && c != '.' && c != 'v');
                (c.starts_with('v') || c.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
                    && c.contains('.')
            })
            .unwrap_or("")
            .trim()
            .trim_matches(['.', ',', ';', ')', '('])
            .to_string();
        return CrocUpdateCheck::UpToDate { version, raw };
    }
    if lower.contains("is available") {
        if contains_package_manager_guidance(&lower) {
            return CrocUpdateCheck::NotWritable { raw };
        }
        if let Some((current, latest)) = extract_croc_versions_from_available_line(&lower) {
            return CrocUpdateCheck::Available {
                current,
                latest,
                raw,
            };
        }
        return CrocUpdateCheck::Unknown { raw };
    }
    if contains_package_manager_guidance(&lower) {
        return CrocUpdateCheck::NotWritable { raw };
    }
    CrocUpdateCheck::Unknown { raw }
}

/// Pure parser for `croc update` apply output. Unit-tested below.
pub fn parse_croc_update_apply_output(output: &str) -> CrocUpdateApplyOutcome {
    let lower = output.to_lowercase();
    if looks_like_legacy_receive_prompt(output) {
        return CrocUpdateApplyOutcome {
            updated: false,
            already_up_to_date: false,
            not_writable: false,
            needs_redownload: false,
            new_version: None,
            raw: output.to_string(),
        };
    }
    let already_up_to_date = lower.contains("is up to date");
    let needs_redownload = !already_up_to_date && is_self_update_refusal(&lower);
    // A refused standalone update also prints "Upgrade with ..." guidance.
    // Keep the refusal distinct so our managed copy reaches the fallback.
    let not_writable = !needs_redownload && contains_package_manager_guidance(&lower);
    let mut updated = lower.contains("updated croc from");
    let mut new_version: Option<String> = None;
    // "Updated croc from v11.2.5 to v11.5.0."
    if let Some(idx) = lower.find("updated croc from") {
        let tail = &lower[idx + "updated croc from".len()..];
        let parts: Vec<&str> = tail.split_whitespace().collect();
        if parts.len() >= 3 {
            let to = parts[2].trim().trim_matches(['.', ',', ';', ')', '(']).to_string();
            if !to.is_empty() {
                new_version = Some(to);
            }
        }
    }
    if already_up_to_date || not_writable || needs_redownload {
        updated = false;
    }
    CrocUpdateApplyOutcome {
        updated,
        already_up_to_date,
        not_writable,
        needs_redownload,
        new_version,
        raw: output.to_string(),
    }
}

pub(super) fn run_croc_command(binary: &str, args: &[&str], stdin_input: Option<&[u8]>) -> Result<String, String> {
    use std::io::{Read, Write};
    let mut cmd = new_hidden_command(binary);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin_input.is_some() { Stdio::piped() } else { Stdio::null() });
    let config_dir = croc_config_dir();
    let _ = fs::create_dir_all(&config_dir);
    cmd.env("CROC_CONFIG_DIR", config_dir);
    cmd.current_dir(std::env::temp_dir());
    let mut child = cmd.spawn().map_err(|e| format!("Failed to start croc: {e}"))?;
    if let Some(input) = stdin_input {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let limit = if args == ["--version"] { 10 } else { 210 };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(limit);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("croc {} timed out after {limit}s", args.join(" ")));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("Failed to wait for croc: {e}"));
            }
        }
    };
    let out = out_reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    let mut combined = String::from_utf8_lossy(&out).to_string();
    if !err.is_empty() {
        if !combined.is_empty() { combined.push('\n'); }
        combined.push_str(&String::from_utf8_lossy(&err));
    }
    let status = status?;
    // Old croc versions reject `update` with a nonzero status; callers need
    // that output for migration. Actual network/process errors must surface.
    if !status.success()
        && !matches!(parse_croc_update_check_output(&combined), CrocUpdateCheck::Unsupported { .. } | CrocUpdateCheck::NotWritable { .. })
        && !is_self_update_refusal(&combined.to_lowercase())
    {
        return Err(format!("croc exited with {status}: {}", combined.trim()));
    }
    Ok(combined)
}

/// Run `croc update --check` and parse the result.
pub fn croc_update_check(binary: &str) -> Result<CrocUpdateCheck, String> {
    if CROC_COMPATIBILITY_PINNED {
        return Ok(CrocUpdateCheck::Pinned { version: SUPPORTED_CROC_VERSION.to_string() });
    }
    let output = run_croc_command(binary, &["update", "--check"], None)?;
    Ok(parse_croc_update_check_output(&output))
}

/// Run the update itself. Prefers non-interactive `--yes`; falls back to
/// piping `y` into `croc update` exactly as a user answering the
/// `Update croc from vX to vY? (y/N)` prompt would. Runs at most two croc
/// invocations: a decline/cancel surfaces as `updated == false`, which the
/// caller treats as a no-op.
pub fn croc_update_apply(binary: &str) -> Result<CrocUpdateApplyOutcome, String> {
    if CROC_COMPATIBILITY_PINNED {
        return Err(format!("croc {SUPPORTED_CROC_VERSION} is pinned for relay compatibility"));
    }
    // Fast path: `--yes` skips the prompt when self-update is safe.
    let output = run_croc_command(binary, &["update", "--yes"], None)?;
    let mut outcome = parse_croc_update_apply_output(&output);
    if outcome.updated || outcome.already_up_to_date || outcome.not_writable || outcome.needs_redownload {
        return verify_croc_update_result(binary, outcome);
    }
    // If --yes was rejected (very old/new flag variants) or the prompt is
    // still pending, answer `y` explicitly.
    if output.to_lowercase().contains("update croc from")
        || output.to_lowercase().contains("(y/n)")
        || output.to_lowercase().contains("requires an interactive terminal")
        || (!outcome.updated && output.trim().is_empty())
    {
        let fallback = run_croc_command(binary, &["update"], Some(b"y\n"))?;
        outcome = parse_croc_update_apply_output(&fallback);
    }
    verify_croc_update_result(binary, outcome)
}

pub(super) fn verify_croc_update_result(binary: &str, outcome: CrocUpdateApplyOutcome) -> Result<CrocUpdateApplyOutcome, String> {
    if outcome.updated {
        let expected = outcome.new_version.as_deref().ok_or("croc reported success without a version")?;
        let reported = croc_version_string(binary).ok_or("Updated croc could not report its installed version")?;
        verify_croc_version(&reported, expected)?;
    }
    Ok(outcome)
}

pub(super) fn verify_croc_version(reported: &str, expected: &str) -> Result<(), String> {
    let expected = format!("croc version {}", expected.trim_start_matches('v'));
    if reported.trim() != expected {
        return Err(format!("croc reports {reported:?}; expected {expected:?}"));
    }
    Ok(())
}

/// Best-effort `croc --version` string (without managed/system suffix).
pub fn croc_version_string(binary: &str) -> Option<String> {
    let output = run_croc_command(binary, &["--version"], None).ok()?;
    let version = output.trim();
    (!version.is_empty()).then(|| version.to_string())
}

/// Restore the bundled patched engine (download latest only when unpinned).
pub fn refresh_managed_croc_to_latest() -> Result<PathBuf, String> {
    download_managed_binary(&Tool::Croc)
}

/// Re-run version detection for croc after an update so the home page
/// `tool_card` shows the new version immediately.
pub fn redetect_croc_status(bundled_croc: Option<&PathBuf>) -> ToolStatus {
    detect_tool_with_bundled(&Tool::Croc, bundled_croc)
}

/// Startup extraction and cached reuse; never touches the network or executes
/// Croc. Version probes and quarantine handling run on a worker.
pub fn init_bundled_binaries_fast() -> (Option<PathBuf>, Option<PathBuf>) {
    let mut croc_path = if CROC_GZ.is_empty() { None } else { restore_bundled_croc().ok() };

    // Prefer managed Croc binaries on every platform for consistent behavior.
    // Only a version-verified system copy may stand in during background install.
    if croc_path.is_none() && CROC_GZ.is_empty() {
        croc_path = cached_managed_binary(&Tool::Croc);
    }

    // Sendme is linked as a native Rust library (third_party/sendme), so no external
    // sendme binary is required for transfers.
    let sendme_path = None;

    (croc_path, sendme_path)
}

/// Detect a tool — first check managed path, then fall back to system PATH.
pub(super) fn detect_tool_with_bundled(tool: &Tool, bundled_path: Option<&PathBuf>) -> ToolStatus {
    // Try managed binary first
    if let Some(bp) = bundled_path {
        if bp.exists() {
            #[cfg(target_os = "macos")]
            strip_quarantine(bp);
            let version = croc_version_string(&bp.to_string_lossy())
                .map(|version| format!("{version} (managed)"));

            return ToolStatus {
                tool: tool.clone(),
                available: true,
                path: Some(bp.to_string_lossy().to_string()),
                version,
            };
        }
    }

    // Fall back to system PATH
    let name = tool.name();
    let sys_path = which::which(name).ok();
    let path_str = sys_path.as_ref().map(|p| p.to_string_lossy().to_string());
    let reported = if let Some(path) = sys_path {
        croc_version_string(&path.to_string_lossy())
    } else {
        None
    };
    let available = path_str.is_some() && (!matches!(tool, Tool::Croc)
        || reported.as_deref().is_some_and(|version| verify_croc_version(version, SUPPORTED_CROC_VERSION).is_ok()));
    let version = reported.map(|version| format!("{version} (system)"));

    ToolStatus {
        tool: tool.clone(),
        available,
        path: path_str,
        version,
    }
}

/// Initial status without executing croc: safe before first paint.
pub fn detect_tool_paths(bundled_croc: Option<&PathBuf>) -> Vec<ToolStatus> {
    // A system copy is only eligible after background version verification.
    let path = bundled_croc.filter(|path| path.exists()).cloned();
    vec![ToolStatus {
        tool: Tool::Croc,
        available: path.is_some(),
        path: path.map(|path| path.to_string_lossy().to_string()),
        version: None,
    }, detect_native_sendme()]
}

pub fn detect_all_tools(
    bundled_croc: Option<&PathBuf>,
    _bundled_sendme: Option<&PathBuf>,
) -> Vec<ToolStatus> {
    vec![
        detect_tool_with_bundled(&Tool::Croc, bundled_croc),
        detect_native_sendme(),
    ]
}

/// Resolve the binary path for a tool — prefer bundled, fall back to system
pub fn resolve_tool_path(tool: &Tool, statuses: &[ToolStatus]) -> Option<String> {
    statuses
        .iter()
        .find(|s| s.tool == *tool && s.available)
        .and_then(|s| s.path.clone())
}

// ── Transfer Messages ──────────────────────────────────────────────

