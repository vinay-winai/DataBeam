use std::path::PathBuf;
use std::sync::Arc;

// Import the EventEmitter trait - we'll define it here or import it
pub trait EventEmitter: Send + Sync {
    fn emit_event(&self, event_name: &str) -> Result<(), String>;
    fn emit_event_with_payload(&self, event_name: &str, payload: &str) -> Result<(), String>;
}

// Type alias for the app handle - we use Arc<dyn EventEmitter> to allow cloning and avoid direct tauri dependency in core
pub type AppHandle = Option<Arc<dyn EventEmitter>>;

pub struct SendResult {
    pub ticket: String,
    pub hash: String,
    pub size: u64,
    pub entry_type: String, // "file" or "directory"

    // CRITICAL: These fields must be kept alive for the duration of the share
    pub router: iroh::protocol::Router, // Keeps the server running and protocols active
    pub temp_tag: iroh_blobs::api::TempTag, // Prevents data from being garbage collected
    pub blobs_data_dir: PathBuf,        // Path for cleanup when share stops
    pub _progress_handle: n0_future::task::AbortOnDropHandle<anyhow::Result<()>>, // Keeps event channel open
    pub _store: iroh_blobs::store::fs::FsStore, // Keeps the blob storage alive
    pub _network_handle: n0_future::task::AbortOnDropHandle<()>,
}

#[derive(Debug)]
pub struct ReceiveResult {
    pub message: String,
    pub file_path: PathBuf,
    pub wrapped: bool,
}

#[derive(Debug, Default)]
pub struct SendOptions {
    pub relay_mode: RelayModeOption,
    pub ticket_type: AddrInfoOptions,
    pub magic_ipv4_addr: Option<std::net::SocketAddrV4>,
    pub magic_ipv6_addr: Option<std::net::SocketAddrV6>,
    /// If set, iroh blob stores are created under this directory instead of std::env::temp_dir().
    pub blob_dir: Option<PathBuf>,
    /// Number of parallel jobs to use while importing files.
    pub jobs: Option<usize>,
    /// Cooperative GUI cancellation, including directory scanning and imports.
    pub cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// A one-shot share completes when one receiver finishes, even if a
    /// previous receiver's connection is still draining.
    pub complete_on_first_receiver: bool,
    /// Session-local read-only source handles, keyed by their staged filenames.
    #[cfg(feature = "descriptor-sources")]
    pub source_files: Arc<std::collections::HashMap<PathBuf, Arc<std::fs::File>>>,
    /// Local VPN status at transfer start (fallback when `local_vpn_flag` is absent).
    pub local_vpn: bool,
    /// Optional live-updated local VPN flag read on each incoming peer status query.
    pub local_vpn_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

/// Error returned when available disk space is insufficient for a receive operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoragePreflightError {
    pub message: String,
    pub recommend_croc: bool,
}

impl std::fmt::Display for StoragePreflightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoragePreflightError {}

/// Resolved staging context and sizes passed to storage preflight checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageCheckInfo {
    pub payload_size: u64,
    pub local_bytes: u64,
    pub blob_dir: PathBuf,
    pub zero_copy_move: bool,
}

/// Callback invoked once payload and local-cache sizes are known, before payload download or export.
pub type StorageCheckFn = Arc<dyn Fn(&StorageCheckInfo) -> Result<(), StoragePreflightError> + Send + Sync>;

#[derive(Clone, Default)]
pub struct StorageCheck(pub Option<StorageCheckFn>);

impl std::fmt::Debug for StorageCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Some(<storage_check>)" } else { "None" })
    }
}

#[derive(Debug, Default)]
pub struct ReceiveOptions {
    pub output_dir: Option<PathBuf>,
    pub relay_mode: RelayModeOption,
    pub magic_ipv4_addr: Option<std::net::SocketAddrV4>,
    pub magic_ipv6_addr: Option<std::net::SocketAddrV6>,
    /// If set, iroh blob stores are created under this directory instead of std::env::temp_dir().
    pub blob_dir: Option<PathBuf>,
    pub overwrite: bool,
    /// Absolute deadline for establishing a resumed receive and reading the sender's metadata.
    pub verification_deadline: Option<std::time::Instant>,
    /// Stop network work cooperatively, then persist partial data before returning.
    pub cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Free-space verification invoked after metadata resolves and before payload transfer/export.
    pub storage_check: StorageCheck,
    /// Whether this device currently has a VPN active (advertised to DataBeam peers).
    pub local_vpn: bool,
}

#[derive(Clone, Debug)]
pub enum RelayModeOption {
    Disabled,
    Default,
    Custom(iroh::RelayUrl),
}

impl Default for RelayModeOption {
    fn default() -> Self {
        Self::Default
    }
}

impl From<RelayModeOption> for iroh::RelayMode {
    fn from(value: RelayModeOption) -> Self {
        match value {
            RelayModeOption::Disabled => iroh::RelayMode::Disabled,
            RelayModeOption::Default => iroh::RelayMode::Default,
            RelayModeOption::Custom(url) => iroh::RelayMode::Custom(url.into()),
        }
    }
}

#[derive(
    Copy,
    Clone,
    PartialEq,
    Eq,
    Default,
    Debug,
    derive_more::Display,
    derive_more::FromStr,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum AddrInfoOptions {
    #[default]
    Id,
    RelayAndAddresses,
    Relay,
    Addresses,
}

pub fn apply_options(addr: &mut iroh::EndpointAddr, opts: AddrInfoOptions) {
    match opts {
        AddrInfoOptions::Id => {
            addr.addrs.clear();
        }
        AddrInfoOptions::RelayAndAddresses => {
            // nothing to do
        }
        AddrInfoOptions::Relay => {
            addr.addrs
                .retain(|transport_addr| matches!(transport_addr, TransportAddr::Relay(_)));
        }
        AddrInfoOptions::Addresses => {
            addr.addrs
                .retain(|transport_addr| matches!(transport_addr, TransportAddr::Ip(_)));
        }
    }
}

pub fn get_or_create_secret() -> anyhow::Result<iroh::SecretKey> {
    if let Ok(secret) = std::env::var("IROH_SECRET") {
        return iroh::SecretKey::from_str(&secret).context("invalid secret from env");
    }

    // Disabled persistence for now to allow multiple instances on same device.
    /*
    let data_dir = dirs::data_dir()
        .map(|d| d.join("databeam"))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    
    let secret_path = data_dir.join("node_secret.txt");
    
    if let Ok(saved) = std::fs::read_to_string(&secret_path) {
        if let Ok(key) = iroh::SecretKey::from_str(saved.trim()) {
            return Ok(key);
        }
    }
    */

    let key = iroh::SecretKey::generate();
    /*
    let _ = std::fs::create_dir_all(&data_dir);
    let _ = std::fs::write(&secret_path, hex::encode(key.to_bytes()));
    */
    
    Ok(key)
}

use anyhow::Context;
use iroh::TransportAddr;
use std::str::FromStr;
