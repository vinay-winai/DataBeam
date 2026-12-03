use anyhow::Context;
use iroh_blobs::store::fs::FsStore;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub const EXPORT_MOVED_MARKER: &str = ".exporting-moved";
const STORE_OPEN_TIMEOUT: Duration = Duration::from_secs(60);

fn is_exact_hex_suffix(name: &str, prefix: &str, len: usize) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|hex| hex.len() == len && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_sender_staging_wrapper(path: &Path) -> bool {
    let Ok(mut entries) = fs::read_dir(path) else {
        return false;
    };
    entries.all(|entry| {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        name == ".probe" || is_exact_hex_suffix(name, ".sendme-send-", 32)
    })
}

/// Returns `true` for internal DataBeam/Sendme staging directories so sharing a
/// folder (such as Downloads) does not include partial caches or temporary stores.
pub fn is_staging_store_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if is_exact_hex_suffix(name, ".sendme-recv-", 64)
        || is_exact_hex_suffix(name, ".sendme-send-", 32)
        || is_exact_hex_suffix(name, ".databeam-croc-", 32)
    {
        return true;
    }
    name == "databeam_sender_stuff" && path.is_dir() && is_sender_staging_wrapper(path)
}

#[cfg(windows)]
pub fn hide_staging_dir(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
        fn SetFileAttributesW(lp_file_name: *const u16, dw_file_attributes: u32) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    let target_attrs = if attrs == INVALID_FILE_ATTRIBUTES {
        FILE_ATTRIBUTE_HIDDEN
    } else {
        attrs | FILE_ATTRIBUTE_HIDDEN
    };
    if unsafe { SetFileAttributesW(wide.as_ptr(), target_attrs) } == 0 {
        tracing::debug!("Could not hide staging dir {}", path.display());
    }
}

#[cfg(not(windows))]
pub fn hide_staging_dir(_path: &Path) {}

/// Verifies `dir` is writable and supports file locking (skipped on Android,
/// where `std::fs::File::try_lock` is unsupported) before invoking `FsStore`.
pub fn probe_store_dir(dir: &Path) -> anyhow::Result<()> {
    let existed = dir.exists();
    fs::create_dir_all(dir)
        .with_context(|| format!("cannot create staging directory {}", dir.display()))?;
    let probe = dir.join(".probe");
    let result = (|| {
        let file = fs::File::create(&probe)
            .with_context(|| format!("staging directory is not writable: {}", dir.display()))?;
        #[cfg(not(target_os = "android"))]
        {
            file.try_lock()
                .map_err(|e| anyhow::anyhow!("file locking unavailable in {}: {e}", dir.display()))?;
            file.unlock()
                .map_err(|e| anyhow::anyhow!("file unlock failed in {}: {e}", dir.display()))?;
        }
        #[cfg(target_os = "android")]
        drop(file);
        anyhow::Ok(())
    })();
    let _ = fs::remove_file(&probe);
    if result.is_err() && !existed {
        let _ = fs::remove_dir(dir);
    }
    result
}

pub async fn open_store_checked(dir: &Path) -> anyhow::Result<FsStore> {
    open_store_with(dir, |path| FsStore::load(path)).await
}

pub async fn open_store_with<F, Fut, E>(dir: &Path, loader: F) -> anyhow::Result<FsStore>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<FsStore, E>>,
    E: Into<anyhow::Error>,
{
    let probe_dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || probe_store_dir(&probe_dir))
        .await
        .context("store probe panicked")??;
    match tokio::time::timeout(STORE_OPEN_TIMEOUT, loader(dir.to_path_buf())).await {
        Ok(Ok(store)) => Ok(store),
        Ok(Err(err)) => Err(err.into()),
        Err(_) => anyhow::bail!("timed out opening blob store at {}", dir.display()),
    }
}

pub async fn open_send_store<F, Fut, E>(
    dir_name: &str,
    requested_blob_dir: Option<&Path>,
    mut loader: F,
) -> anyhow::Result<(FsStore, PathBuf)>
where
    F: FnMut(PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<FsStore, E>>,
    E: Into<anyhow::Error>,
{
    let temp_base = std::env::temp_dir();

    #[cfg(not(target_os = "android"))]
    if let Some(req) = requested_blob_dir.filter(|base| *base != temp_base.as_path()) {
        let existed_base = req.exists();
        let staged = req.join(dir_name);
        if !staged.exists() {
            match open_store_with(&staged, &mut loader).await {
                Ok(store) => {
                    hide_staging_dir(&staged);
                    return Ok((store, staged));
                }
                Err(err) => {
                    tracing::warn!(
                        "Cannot stage send in {}, falling back to temp dir: {err:#}",
                        staged.display()
                    );
                    if staged.is_dir() {
                        remove_dir_with_retries(&staged).await;
                    }
                    if !existed_base {
                        let _ = fs::remove_dir(req);
                    }
                }
            }
        } else {
            tracing::warn!(
                "Send staging dir already exists at {}, falling back to temp dir",
                staged.display()
            );
        }
    }

    #[cfg(target_os = "android")]
    let target_base = requested_blob_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| temp_base.clone());
    #[cfg(not(target_os = "android"))]
    let target_base = temp_base;

    let store_dir = target_base.join(dir_name);
    if store_dir.exists() {
        anyhow::bail!(
            "can not share twice from the same directory: {}",
            target_base.display()
        );
    }
    let store = open_store_with(&store_dir, &mut loader)
        .await
        .with_context(|| format!("failed to load send store at {}", store_dir.display()))?;
    hide_staging_dir(&store_dir);
    Ok((store, store_dir))
}

pub fn remove_dir_sync_with_retries(path: &Path) {
    const ATTEMPTS: u64 = 5;
    for attempt in 1..=ATTEMPTS {
        match fs::remove_dir_all(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if attempt == ATTEMPTS => {
                tracing::warn!("Failed to remove staging dir {}: {e}", path.display());
                return;
            }
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(120 * attempt));
    }
}

pub async fn remove_dir_with_retries(path: &Path) {
    const ATTEMPTS: u64 = 5;
    for attempt in 1..=ATTEMPTS {
        let target = path.to_path_buf();
        match tokio::task::spawn_blocking(move || fs::remove_dir_all(&target)).await {
            Ok(Ok(())) => return,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return,
            Ok(Err(e)) if attempt == ATTEMPTS => {
                tracing::warn!("Failed to remove staging dir {}: {e}", path.display());
                return;
            }
            Ok(Err(_)) => {}
            Err(e) => {
                tracing::warn!("Staging cleanup task failed for {}: {e}", path.display());
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(150 * attempt)).await;
    }
}

pub struct OpenedRecvStore {
    pub store: FsStore,
    pub store_dir: PathBuf,
    pub blob_base: PathBuf,
}

async fn clear_half_moved_store(store_dir: &Path) {
    if store_dir.join(EXPORT_MOVED_MARKER).exists() {
        tracing::warn!(
            "Removing interrupted moved-export store at {}",
            store_dir.display()
        );
        remove_dir_with_retries(store_dir).await;
    }
}

pub async fn open_recv_store(
    dir_name: &str,
    requested_blob_dir: Option<&Path>,
) -> anyhow::Result<OpenedRecvStore> {
    let temp_base = std::env::temp_dir();

    #[cfg(not(target_os = "android"))]
    if let Some(req) = requested_blob_dir.filter(|base| *base != temp_base.as_path()) {
        let staged = req.join(dir_name);
        clear_half_moved_store(&staged).await;
        match open_store_checked(&staged).await {
            Ok(store) => {
                hide_staging_dir(&staged);
                return Ok(OpenedRecvStore {
                    store,
                    store_dir: staged,
                    blob_base: req.to_path_buf(),
                });
            }
            Err(err) => {
                tracing::warn!(
                    "Cannot stage receive in {}, falling back to temp dir: {err:#}",
                    staged.display()
                );
                if staged.is_dir() {
                    remove_dir_with_retries(&staged).await;
                }
            }
        }
    }

    #[cfg(target_os = "android")]
    let target_base = requested_blob_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| temp_base.clone());
    #[cfg(not(target_os = "android"))]
    let target_base = temp_base;

    let store_dir = target_base.join(dir_name);
    clear_half_moved_store(&store_dir).await;
    let store = open_store_checked(&store_dir)
        .await
        .with_context(|| format!("failed to load recv store at {}", store_dir.display()))?;
    hide_staging_dir(&store_dir);
    Ok(OpenedRecvStore {
        store,
        store_dir,
        blob_base: target_base,
    })
}

pub fn existing_storage_ancestor(path: &Path) -> std::io::Result<PathBuf> {
    for candidate in path.ancestors() {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        if fs::symlink_metadata(candidate).is_ok() {
            return Ok(candidate.to_path_buf());
        }
    }
    std::env::current_dir()
}

#[cfg(windows)]
pub fn same_storage_volume(a: &Path, b: &Path) -> bool {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumePathNameW(
            file_name: *const u16,
            volume_path_name: *mut u16,
            buffer_length: u32,
        ) -> i32;
    }
    fn volume_root(path: &Path) -> Option<String> {
        let target = existing_storage_ancestor(path).ok()?;
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf = vec![0u16; 1024];
        if unsafe { GetVolumePathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } != 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let raw = std::ffi::OsString::from_wide(&buf[..len])
                .to_string_lossy()
                .to_lowercase();
            return Some(raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string());
        }
        let canonical = fs::canonicalize(target).ok()?;
        let raw = canonical
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())?;
        Some(raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string())
    }
    volume_root(a).zip(volume_root(b)).is_some_and(|(va, vb)| va == vb)
}

#[cfg(unix)]
pub fn same_storage_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(ma) = existing_storage_ancestor(a).and_then(fs::metadata) else {
        return false;
    };
    let Ok(mb) = existing_storage_ancestor(b).and_then(fs::metadata) else {
        return false;
    };
    ma.dev() == mb.dev()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn hide_staging_dir_sets_windows_hidden_attribute() -> anyhow::Result<()> {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

        let dir = tempfile::tempdir()?;
        let staged = dir.path().join(".sendme-recv-test");
        std::fs::create_dir_all(&staged)?;
        hide_staging_dir(&staged);
        let attrs = std::fs::metadata(&staged)?.file_attributes();
        assert_ne!(
            attrs & FILE_ATTRIBUTE_HIDDEN,
            0,
            "expected FILE_ATTRIBUTE_HIDDEN on {}, got attrs={attrs:#x}",
            staged.display()
        );
        Ok(())
    }
}
