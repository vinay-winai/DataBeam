use anyhow::Context;
use iroh_blobs::store::fs::FsStore;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        OnceLock,
    },
    time::Duration,
};
use iroh_blobs::store::fs::options::Options as FsStoreOptions;

pub const EXPORT_MOVED_MARKER: &str = ".exporting-moved";
const STORE_OPEN_TIMEOUT: Duration = Duration::from_secs(60);

fn is_exact_hex_suffix(name: &str, prefix: &str, len: usize) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|hex| hex.len() == len && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_generated_probe_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".probe-") else {
        return false;
    };
    let Some((pid, seq)) = rest.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !seq.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && seq.bytes().all(|b| b.is_ascii_digit())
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
        name == ".probe"
            || is_generated_probe_name(name)
            || is_exact_hex_suffix(name, ".sendme-send-", 32)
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
    static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);
    let probe = dir.join(format!(
        ".probe-{}-{}",
        std::process::id(),
        PROBE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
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

/// Returns a shared dedicated multi-thread runtime for `FsStore` instances.
///
/// Keeping synchronous file and `redb` I/O on one persistent runtime isolates
/// store work from network tasks while avoiding per-transfer runtime thread
/// churn across repeated transfers.
pub fn shared_store_runtime() -> &'static tokio::runtime::Handle {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(if cfg!(target_os = "android") { 2 } else { 4 })
                .thread_name("sendme-blob-store")
                .thread_keep_alive(if cfg!(target_os = "android") {
                    Duration::from_secs(60)
                } else {
                    Duration::from_secs(365 * 24 * 3600)
                })
                .enable_all()
                .build()
                .expect("create shared sendme blob-store runtime")
        })
        .handle()
}

/// Build `FsStore` options for `dir` backed by [`shared_store_runtime`].
pub fn store_options(dir: &Path) -> FsStoreOptions {
    FsStoreOptions::new(dir).with_runtime(shared_store_runtime().clone())
}

/// Configure an ephemeral send store to reference every non-empty file in place
/// and batch import metadata up to 10,000 ops per commit (or 500 ms timer).
///
/// Empty files remain inlined (`0 <= 0`), Android `descriptor-sources` already
/// stays `External`, and `EntityManager` recycles idle file handles.
pub fn send_store_options(opts: FsStoreOptions) -> FsStoreOptions {
    let mut opts = opts;
    opts.inline.max_data_inlined = 0;
    opts.batch.max_write_batch = 10_000;
    opts
}

/// Load a `FsStore` under `dir` using the shared blob-store runtime.
pub async fn load_store_with<F>(dir: &Path, configure: F) -> anyhow::Result<FsStore>
where
    F: FnOnce(FsStoreOptions) -> FsStoreOptions,
{
    let options = configure(store_options(dir));
    FsStore::load_with_opts(dir.join("blobs.db"), options)
        .await
        .map_err(anyhow::Error::from)
}

pub async fn open_store_checked(dir: &Path) -> anyhow::Result<FsStore> {
    open_store_with(dir, |path| async move { load_store_with(&path, |opts| opts).await }).await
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

#[cfg(test)]
mod shared_runtime_tests {
    use super::*;

    #[tokio::test]
    async fn load_store_with_reuses_shared_runtime_and_unlocks_on_shutdown() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db_dir = dir.path().join("store");

        let mut last_hash = None;
        for byte in 0..4u8 {
            let store = load_store_with(&db_dir, |opts| opts).await?;
            let tag = store.add_bytes(vec![byte; 256]).await?;
            last_hash = Some(tag.hash);
            drop(tag);
            store.shutdown().await?;
            drop(store);
        }

        let reopened = load_store_with(&db_dir, |opts| opts).await?;
        let data = reopened.get_bytes(last_hash.unwrap()).await?;
        assert_eq!(data.as_ref(), &[3u8; 256]);
        reopened.shutdown().await?;
        Ok(())
    }

    #[test]
    fn send_store_options_disables_data_inlining_and_count_commits() {
        let defaults = store_options(Path::new("unused"));
        assert!(defaults.is_inlined_data(1024));
        assert_eq!(defaults.batch.max_write_batch, 1000);

        let send = send_store_options(defaults);
        assert_eq!(send.inline.max_data_inlined, 0);
        assert!(send.is_inlined_data(0));
        assert!(!send.is_inlined_data(1));
        assert_eq!(send.batch.max_write_batch, 10_000);
    }
}
