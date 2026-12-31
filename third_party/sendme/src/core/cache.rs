//! Inspect existing receiver data without connecting to the sender or exporting files.
use crate::core::types::{get_or_create_secret, RelayModeOption};
use iroh_blobs::{
    api::blobs::BlobStatus,
    format::collection::Collection,
    hashseq::HashSeq,
    protocol::{ChunkRanges, ChunkRangesExt, ChunkRangesSeq, GetRequest},
    store::mem::MemStore,
    ticket::BlobTicket,
    BlobFormat, Hash, HashAndFormat,
};

const MAX_PREVIEW_METADATA_BYTES: u64 = 16 * 1024 * 1024;
const IROH_BLOB_CHUNK_BYTES: u64 = 1024;
const MAX_PREVIEW_METADATA_CHUNKS: u64 = MAX_PREVIEW_METADATA_BYTES / IROH_BLOB_CHUNK_BYTES;
const MAX_PREVIEW_SIZE_PROBE_ENTRIES: usize = 2048;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    str::FromStr,
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, Default, Serialize)]
pub struct CachedReceive {
    pub complete: bool,
    pub bytes: u64,
    pub total: Option<u64>,
    pub names: Vec<String>,
}

/// Summary of differences between an unfinished local `Collection` and a new ticket.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionDiff {
    pub old_hash: String,
    pub new_hash: String,
    pub unchanged_count: usize,
    pub unchanged_bytes: u64,
    #[serde(default)]
    pub reusable_bytes: u64,
    pub replaced: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    #[serde(default)]
    pub new_payload_bytes: Option<u64>,
    #[serde(default)]
    pub old_store_bytes: u64,
}

impl CollectionDiff {
    pub fn has_changes(&self) -> bool {
        !self.replaced.is_empty() || !self.added.is_empty() || !self.removed.is_empty()
    }

    pub fn has_overlap(&self) -> bool {
        self.unchanged_count > 0 || !self.replaced.is_empty()
    }
}

/// Pure deterministic diff between local `(name, hash, local_bytes)` entries and remote `(name, hash)` entries.
pub fn compute_collection_diff(
    old_entries: &[(String, Hash, u64)],
    new_entries: &[(String, Hash)],
    old_hash: String,
    new_hash: String,
) -> CollectionDiff {
    let old_map: HashMap<&str, (Hash, u64)> = old_entries
        .iter()
        .map(|(name, hash, bytes)| (name.as_str(), (*hash, *bytes)))
        .collect();
    let mut old_bytes_by_hash: HashMap<Hash, u64> = HashMap::new();
    for (_, hash, bytes) in old_entries {
        old_bytes_by_hash
            .entry(*hash)
            .and_modify(|existing| *existing = (*existing).max(*bytes))
            .or_insert(*bytes);
    }
    let new_map: HashMap<&str, Hash> = new_entries
        .iter()
        .map(|(name, hash)| (name.as_str(), *hash))
        .collect();
    let mut diff = CollectionDiff {
        old_hash,
        new_hash,
        ..Default::default()
    };
    let mut seen_new_hashes: HashSet<Hash> = HashSet::new();
    for (name, new_entry_hash) in new_entries {
        if seen_new_hashes.insert(*new_entry_hash) {
            if let Some(bytes) = old_bytes_by_hash.get(new_entry_hash) {
                diff.reusable_bytes = diff.reusable_bytes.saturating_add(*bytes);
            }
        }
        match old_map.get(name.as_str()) {
            Some((old_entry_hash, local_bytes)) if old_entry_hash == new_entry_hash => {
                diff.unchanged_count += 1;
                diff.unchanged_bytes = diff.unchanged_bytes.saturating_add(*local_bytes);
            }
            Some(_) => diff.replaced.push(name.clone()),
            None => diff.added.push(name.clone()),
        }
    }
    for (name, _, _) in old_entries {
        if !new_map.contains_key(name.as_str()) {
            diff.removed.push(name.clone());
        }
    }
    diff.replaced.sort();
    diff.added.sort();
    diff.removed.sort();
    diff
}

/// Fetch only the new ticket's `Collection` metadata (no payload bytes) and compare it
/// against an existing local partial `.sendme-recv-<old-hash>` store without mutating it.
pub async fn preview_collection_diff(
    old_ticket: &str,
    new_ticket: &str,
    blob_dir: &Path,
    relay_mode: RelayModeOption,
    verification_deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
) -> anyhow::Result<Option<CollectionDiff>> {
    let old = BlobTicket::from_str(old_ticket)?;
    let new = BlobTicket::from_str(new_ticket)?;
    if old.hash() == new.hash()
        || old.format() != BlobFormat::HashSeq
        || new.format() != BlobFormat::HashSeq
    {
        return Ok(None);
    }
    let old_dir = blob_dir.join(format!(".sendme-recv-{}", old.hash().to_hex()));
    if !old_dir.is_dir() || old_dir.join(super::storage::EXPORT_MOVED_MARKER).exists() {
        return Ok(None);
    }
    let old_store_bytes = super::receive::calculate_dir_allocated_size(&old_dir);

    // Read old collection entries without modifying the partial staging directory.
    let db = match super::storage::load_store_with(&old_dir, |opts| opts).await {
        Ok(store) => store,
        Err(_) => return Ok(None),
    };
    let old_entries = async {
        let Ok(collection) = Collection::load(old.hash(), db.as_ref()).await else {
            return Ok::<_, anyhow::Error>(None);
        };
        let mut entries = Vec::new();
        for (name, hash) in collection.iter() {
            if cancel
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
            {
                anyhow::bail!("Operation cancelled");
            }
            let local_bytes = db
                .remote()
                .local(HashAndFormat::raw(*hash))
                .await
                .map(|entry| entry.local_bytes())
                .unwrap_or(0);
            entries.push((name.clone(), *hash, local_bytes));
        }
        Ok(Some(entries))
    }
    .await;
    let _ = db.shutdown().await;
    let Some(old_entries) = old_entries? else {
        return Ok(None);
    };

    anyhow::ensure!(
        !cancel.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)),
        "Operation cancelled"
    );

    let addr = new.addr().clone();
    let use_n0_dns = super::receive::validate_receive_ticket_for_relay_mode(&addr, &relay_mode)?;
    let secret_key = get_or_create_secret()?;
    let bind_cfg = super::receive::EndpointBindConfig {
        relay_mode: relay_mode.clone(),
        magic_ipv4_addr: None,
        magic_ipv6_addr: None,
    };
    let verification_idle =
        verification_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
    let endpoint = super::receive::before_verification_idle(
        verification_idle,
        super::receive::bind_receive_endpoint(&bind_cfg, use_n0_dns, secret_key, true),
    )
    .await??;
    let backup_endpoint = Arc::new(Mutex::new(None));
    let fallback_spec = super::receive::relay_fallback_grace(&addr, &relay_mode, verification_idle);

    let preview_result = async {
        let (connection, active_ep, used_fallback) = super::receive::before_verification_idle(
            verification_idle,
            super::receive::connect_with_relay_fallback(
                endpoint.clone(),
                addr.clone(),
                &bind_cfg,
                fallback_spec,
                Arc::clone(&backup_endpoint),
            ),
        )
        .await??;
        let metadata_idle = super::receive::metadata_verification_idle(verification_idle);
        let bounded_ranges = ChunkRanges::chunks(0..MAX_PREVIEW_METADATA_CHUNKS + 1);
        let mem = MemStore::new();
        // Fetch only the root HashSeq (bounded); never probe child payload blobs.
        let hs_req = GetRequest::new(new.hash(), ChunkRangesSeq::from_ranges([bounded_ranges.clone()]));
        super::receive::before_verification_idle(
            metadata_idle,
            mem.remote().execute_get(connection.clone(), hs_req).complete(),
        )
        .await??;
        match mem.status(new.hash()).await? {
            BlobStatus::Complete { size } if size <= MAX_PREVIEW_METADATA_BYTES => {}
            _ => anyhow::bail!("Sendme collection index exceeds preview size limit"),
        }
        let hash_seq = HashSeq::try_from(mem.blobs().get_bytes(new.hash()).await?)?;
        let Some(meta_hash) = hash_seq.iter().next() else {
            return Ok::<_, anyhow::Error>(None);
        };
        // Fetch only the Collection metadata blob (bounded); zero payload bytes requested.
        let meta_req = GetRequest::new(meta_hash, ChunkRangesSeq::from_ranges([bounded_ranges]));
        super::receive::before_verification_idle(
            metadata_idle,
            mem.remote().execute_get(connection.clone(), meta_req).complete(),
        )
        .await??;
        match mem.status(meta_hash).await? {
            BlobStatus::Complete { size } if size <= MAX_PREVIEW_METADATA_BYTES => {}
            _ => anyhow::bail!("Sendme collection metadata exceeds preview size limit"),
        }
        let new_collection = Collection::load(new.hash(), mem.as_ref()).await?;
        let new_entries: Vec<(String, Hash)> = new_collection
            .iter()
            .map(|(name, hash)| (name.clone(), *hash))
            .collect();
        let mut diff = compute_collection_diff(
            &old_entries,
            &new_entries,
            old.hash().to_hex().to_string(),
            new.hash().to_hex().to_string(),
        );
        diff.old_store_bytes = old_store_bytes;
        // Only probe child sizes (last chunk per child, zero full payload downloads)
        // when we are actually going to show the review prompt.
        if diff.has_changes()
            && diff.has_overlap()
            && new_entries.len() <= MAX_PREVIEW_SIZE_PROBE_ENTRIES
        {
            if let Ok(Ok((_, sizes))) = super::receive::before_verification_idle(
                metadata_idle,
                iroh_blobs::get::request::get_hash_seq_and_sizes(
                    &connection,
                    &new.hash(),
                    MAX_PREVIEW_METADATA_BYTES,
                    None,
                ),
            )
            .await
            {
                if sizes.len() > 1 {
                    diff.new_payload_bytes = Some(
                        sizes
                            .iter()
                            .skip(1)
                            .copied()
                            .fold(0u64, u64::saturating_add),
                    );
                }
            }
        }
        connection.close(0u32.into(), b"metadata preview done");
        if used_fallback {
            super::receive::close_endpoint_bounded(active_ep, Duration::from_millis(450)).await;
        }
        Ok(Some(diff))
    };

    let cancelled = async {
        let Some(flag) = cancel.as_ref() else {
            return std::future::pending().await;
        };
        while !flag.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let out = tokio::select! {
        biased;
        _ = cancelled => Err(anyhow::anyhow!("Operation cancelled")),
        res = preview_result => res,
    };
    let backup = backup_endpoint.lock().unwrap().take();
    if let Some(ep) = backup {
        super::receive::close_endpoint_bounded(ep, Duration::from_millis(450)).await;
    }
    super::receive::close_endpoint_bounded(endpoint, Duration::from_millis(450)).await;
    out
}

/// Re-key an existing unfinished `.sendme-recv-<old-hash>` staging store to
/// `.sendme-recv-<new-hash>` so `iroh-blobs` reuses matching BLAKE3 blobs with zero copying.
/// Only call after explicit user confirmation.
pub async fn rekey_recv_store(
    old_ticket: &str,
    new_ticket: &str,
    blob_dir: &Path,
) -> anyhow::Result<bool> {
    let old = BlobTicket::from_str(old_ticket)?;
    let new = BlobTicket::from_str(new_ticket)?;
    if old.hash() == new.hash() {
        return Ok(false);
    }
    let old_dir = blob_dir.join(format!(".sendme-recv-{}", old.hash().to_hex()));
    let new_dir = blob_dir.join(format!(".sendme-recv-{}", new.hash().to_hex()));
    if !old_dir.is_dir()
        || old_dir.join(super::storage::EXPORT_MOVED_MARKER).exists()
        || new_dir.exists()
    {
        return Ok(false);
    }
    tokio::fs::rename(&old_dir, &new_dir).await?;
    Ok(true)
}

pub async fn inspect(ticket: &str, base: &Path) -> anyhow::Result<Option<CachedReceive>> {
    let ticket = BlobTicket::from_str(ticket)?;
    let directory = base.join(format!(".sendme-recv-{}", ticket.hash().to_hex()));
    if !directory.is_dir() || directory.join(super::storage::EXPORT_MOVED_MARKER).exists() {
        return Ok(None);
    }
    let db = super::storage::load_store_with(&directory, |opts| opts).await?;
    let result = async {
        let Ok(local) = db.remote().local(ticket.hash_and_format()).await else {
            return Ok::<_, anyhow::Error>(None);
        };
        let mut result = CachedReceive {
            complete: local.is_complete(),
            ..Default::default()
        };
        if let Ok(collection) = Collection::load(ticket.hash(), db.as_ref()).await {
            let mut total = Some(0u64);
            for (name, hash) in collection.iter() {
                let Ok(entry) = db.remote().local(HashAndFormat::raw(*hash)).await else {
                    return Ok::<_, anyhow::Error>(None);
                };
                result.bytes += entry.local_bytes();
                let size = match db.status(*hash).await? {
                    BlobStatus::Complete { size } => Some(size),
                    BlobStatus::Partial { size } => size,
                    BlobStatus::NotFound => None,
                };
                total = total.zip(size).map(|(sum, size)| sum.saturating_add(size));
                if result.names.len() < 5 {
                    result.names.push(name.clone());
                }
            }
            result.total = total;
        } else if local.is_complete() {
            // Complete metadata that fails to load indicates a corrupted/poisoned store.
            return Ok::<_, anyhow::Error>(None);
        } else {
            // Collection metadata can itself be partial. Report only verified local ranges.
            result.bytes = local.local_bytes();
        }
        Ok::<_, anyhow::Error>(Some(result))
    }
    .await;
    db.shutdown().await?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh_blobs::{store::fs::FsStore, BlobFormat, Hash};

    #[tokio::test]
    async fn inspection_distinguishes_partial_complete_and_absent_without_export(
    ) -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = FsStore::load(directory.path().join("seed")).await?;
        let present = store.add_bytes(b"already verified".to_vec()).await?;
        let missing = b"still to download";
        let collection = vec![
            ("folder/first.txt".to_string(), present.hash),
            ("folder/second.txt".to_string(), Hash::new(missing)),
        ]
        .into_iter()
        .collect::<Collection>();
        let root = collection.store(&store).await?;
        let ticket = BlobTicket::new(
            iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[42; 32]).public()),
            root.hash(),
            BlobFormat::HashSeq,
        )
        .to_string();
        let base = directory.path().join("cache");
        assert!(inspect(&ticket, &base).await?.is_none());
        assert!(!base.exists());
        let target = base.join(format!(".sendme-recv-{}", root.hash().to_hex()));
        store.shutdown().await?;
        std::fs::create_dir_all(&base)?;
        std::fs::rename(directory.path().join("seed"), &target)?;
        let partial = inspect(&ticket, &base).await?.unwrap();
        assert!(!partial.complete);
        assert_eq!(partial.bytes, b"already verified".len() as u64);
        assert_eq!(partial.total, None);
        assert_eq!(partial.names.len(), 2);
        let store = FsStore::load(&target).await?;
        let _added = store.add_bytes(missing.to_vec()).await?;
        store.shutdown().await?;
        let complete = inspect(&ticket, &base).await?.unwrap();
        assert!(complete.complete);
        assert_eq!(
            complete.bytes,
            (b"already verified".len() + missing.len()) as u64
        );
        assert_eq!(complete.total, Some(complete.bytes));
        assert_eq!(
            std::fs::read_dir(directory.path())?.count(),
            1,
            "Inspection must not export files"
        );
        std::fs::write(target.join(crate::core::storage::EXPORT_MOVED_MARKER), b"moving")?;
        assert!(inspect(&ticket, &base).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn inspect_ignores_poisoned_store_with_missing_data_file() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = FsStore::load(directory.path().join("seed")).await?;
        // Exceed inline threshold so iroh-blobs stores an owned `.data` file on disk.
        let payload = vec![0x5Au8; 64 * 1024];
        let present = store.add_bytes(payload).await?;
        let collection = vec![("large.bin".to_string(), present.hash)]
            .into_iter()
            .collect::<Collection>();
        let root = collection.store(&store).await?;
        let ticket = BlobTicket::new(
            iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public()),
            root.hash(),
            BlobFormat::HashSeq,
        )
        .to_string();
        let base = directory.path().join("cache");
        let target = base.join(format!(".sendme-recv-{}", root.hash().to_hex()));
        store.shutdown().await?;
        std::fs::create_dir_all(&base)?;
        std::fs::rename(directory.path().join("seed"), &target)?;

        assert!(inspect(&ticket, &base).await?.is_some_and(|info| info.complete));
        std::fs::remove_file(target.join("data").join(format!("{}.data", present.hash.to_hex())))?;
        assert!(
            inspect(&ticket, &base).await?.is_none(),
            "poisoned store with missing .data must not be advertised as reusable"
        );
        Ok(())
    }

    #[test]
    fn compute_collection_diff_classifies_unchanged_replaced_added_removed() {
        let same = Hash::new(b"same");
        let old_edit = Hash::new(b"old-edit");
        let new_edit = Hash::new(b"new-edit");
        let removed = Hash::new(b"removed");
        let added = Hash::new(b"added");

        let diff = compute_collection_diff(
            &[
                ("keep.txt".into(), same, 4),
                ("edit.txt".into(), old_edit, 8),
                ("gone.txt".into(), removed, 7),
            ],
            &[
                ("keep.txt".into(), same),
                ("edit.txt".into(), new_edit),
                ("new.txt".into(), added),
            ],
            "old".into(),
            "new".into(),
        );
        assert!(diff.has_changes());
        assert!(diff.has_overlap());
        assert_eq!(diff.unchanged_count, 1);
        assert_eq!(diff.unchanged_bytes, 4);
        assert_eq!(diff.replaced, vec!["edit.txt"]);
        assert_eq!(diff.added, vec!["new.txt"]);
        assert_eq!(diff.removed, vec!["gone.txt"]);

        let disjoint = compute_collection_diff(
            &[("movie.mkv".into(), removed, 100)],
            &[("notes.pdf".into(), added)],
            "old".into(),
            "new".into(),
        );
        assert!(disjoint.has_changes());
        assert!(!disjoint.has_overlap());

        let single_replace = compute_collection_diff(
            &[("a.txt".into(), old_edit, 8)],
            &[("a.txt".into(), new_edit)],
            "old".into(),
            "new".into(),
        );
        assert!(single_replace.has_changes());
        assert!(single_replace.has_overlap());

        // Renamed file keeps content-hash cache credit in reusable_bytes without inflating unchanged_count.
        let renamed_hash = Hash::new(b"renamed-large");
        let renamed_diff = compute_collection_diff(
            &[
                ("keep.bin".into(), same, 100),
                ("old-name.mkv".into(), renamed_hash, 1000),
            ],
            &[
                ("keep.bin".into(), same),
                ("new-name.mkv".into(), renamed_hash),
                ("twin-name.mkv".into(), renamed_hash),
            ],
            "old".into(),
            "new".into(),
        );
        assert_eq!(renamed_diff.unchanged_count, 1);
        assert_eq!(renamed_diff.unchanged_bytes, 100);
        assert_eq!(renamed_diff.reusable_bytes, 1100);
        assert!(renamed_diff.added.contains(&"new-name.mkv".into()));
        assert!(renamed_diff.removed.contains(&"old-name.mkv".into()));
    }

    #[tokio::test]
    async fn preview_collection_diff_and_rekey_preserves_old_store_and_skips_removed() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let base = directory.path().join("cache");
        std::fs::create_dir_all(&base)?;

        // Seed unfinished old partial store with keep.bin (complete), old-edit.bin, and gone.bin.
        let keep_bytes = vec![0x11u8; 64 * 1024];
        let old_edit_bytes = b"old version".to_vec();
        let new_edit_bytes = b"new updated version".to_vec();
        let gone_bytes = b"removed entry".to_vec();
        let added_bytes = b"brand new entry".to_vec();

        let seed = FsStore::load(directory.path().join("old-seed")).await?;
        let keep_tag = seed.add_bytes(keep_bytes.clone()).await?;
        let old_edit_tag = seed.add_bytes(old_edit_bytes).await?;
        let gone_tag = seed.add_bytes(gone_bytes).await?;
        let old_collection: Collection = [
            ("batch/keep.bin".to_string(), keep_tag.hash),
            ("batch/edit.bin".to_string(), old_edit_tag.hash),
            ("batch/gone.bin".to_string(), gone_tag.hash),
        ]
        .into_iter()
        .collect();
        let old_root = old_collection.store(&seed).await?;
        let old_dir = base.join(format!(".sendme-recv-{}", old_root.hash().to_hex()));
        seed.shutdown().await?;
        std::fs::rename(directory.path().join("old-seed"), &old_dir)?;
        let old_ticket = BlobTicket::new(
            iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[9; 32]).public()),
            old_root.hash(),
            BlobFormat::HashSeq,
        )
        .to_string();

        // Start a loopback sender hosting the modified collection (keep.bin unchanged, edit.bin replaced, gone.bin removed, added.bin added).
        let server_store = FsStore::load(directory.path().join("server")).await?;
        let s_keep = server_store.add_bytes(keep_bytes.clone()).await?;
        let s_edit = server_store.add_bytes(new_edit_bytes.clone()).await?;
        let s_added = server_store.add_bytes(added_bytes.clone()).await?;
        let new_collection: Collection = [
            ("batch/keep.bin".to_string(), s_keep.hash),
            ("batch/edit.bin".to_string(), s_edit.hash),
            ("batch/added.bin".to_string(), s_added.hash),
        ]
        .into_iter()
        .collect();
        let new_root = new_collection.store(&server_store).await?;
        let new_hash_seq = HashSeq::try_from(server_store.get_bytes(new_root.hash()).await?)?;
        let new_meta_hash = new_hash_seq.iter().next().expect("collection metadata hash");
        let (events, mut event_rx) = iroh_blobs::provider::events::EventSender::channel(
            32,
            iroh_blobs::provider::events::EventMask {
                get: iroh_blobs::provider::events::RequestMode::Notify,
                ..iroh_blobs::provider::events::EventMask::DEFAULT
            },
        );
        let preview_requests = Arc::new(Mutex::new(Vec::<(Hash, bool, bool, bool)>::new()));
        let preview_requests_task = Arc::clone(&preview_requests);
        let recorder = tokio::spawn(async move {
            while let Some(msg) = event_rx.recv().await {
                if let iroh_blobs::provider::events::ProviderMessage::GetRequestReceivedNotify(req) =
                    msg
                {
                    let r = &req.request;
                    preview_requests_task.lock().unwrap().push((
                        r.hash,
                        r.ranges.is_infinite(),
                        !r.ranges[0].is_empty(),
                        r.ranges[1].is_empty(),
                    ));
                }
            }
        });
        let server_ep = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
            .alpns(vec![iroh_blobs::ALPN.to_vec()])
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await?;
        let blobs = iroh_blobs::BlobsProtocol::new(&server_store, Some(events));
        let router = iroh::protocol::Router::builder(server_ep)
            .accept(iroh_blobs::ALPN, blobs)
            .spawn();
        let new_ticket = BlobTicket::new(router.endpoint().addr(), new_root.hash(), BlobFormat::HashSeq)
            .to_string();

        // 0. Raw-blob tickets return Ok(None) with zero provider requests.
        let raw_ticket = BlobTicket::new(router.endpoint().addr(), s_added.hash, BlobFormat::Raw)
            .to_string();
        assert!(preview_collection_diff(
            &old_ticket,
            &raw_ticket,
            &base,
            RelayModeOption::Disabled,
            Some(Instant::now() + Duration::from_secs(15)),
            None,
        )
        .await?
        .is_none());
        assert!(
            preview_requests.lock().unwrap().is_empty(),
            "raw-blob ticket preview must not contact the provider"
        );

        // 1. Preview diff is strictly read-only: root HashSeq + metadata child 0,
        //    plus a single last-chunk size query only when overlap triggers review.
        let diff = preview_collection_diff(
            &old_ticket,
            &new_ticket,
            &base,
            RelayModeOption::Disabled,
            Some(Instant::now() + Duration::from_secs(15)),
            None,
        )
        .await?
        .expect("expected collection diff");
        // Allow provider notification channel to deliver before checking recorded requests.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = preview_requests.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                (new_root.hash(), false, true, true),
                (new_meta_hash, false, true, true),
                (new_root.hash(), true, true, false),
            ],
            "preview must fetch only root HashSeq, metadata child 0, and last-chunk size probe"
        );
        for payload_hash in [s_keep.hash, s_edit.hash, s_added.hash] {
            assert!(
                seen.iter().all(|(h, ..)| *h != payload_hash),
                "preview must never request payload blob {payload_hash} directly"
            );
        }
        assert!(old_dir.is_dir(), "preview must not rename or remove old partial store");
        assert_eq!(diff.unchanged_count, 1);
        assert_eq!(diff.unchanged_bytes, keep_bytes.len() as u64);
        assert_eq!(
            diff.new_payload_bytes,
            Some((keep_bytes.len() + new_edit_bytes.len() + added_bytes.len()) as u64)
        );
        assert!(diff.old_store_bytes > 0, "expected non-zero old staging store size");
        let json = serde_json::to_value(&diff)?;
        assert_eq!(json.get("newPayloadBytes").and_then(|v| v.as_u64()), diff.new_payload_bytes);
        assert_eq!(json.get("oldStoreBytes").and_then(|v| v.as_u64()), Some(diff.old_store_bytes));
        assert_eq!(json.get("reusableBytes").and_then(|v| v.as_u64()), Some(diff.reusable_bytes));
        assert_eq!(diff.replaced, vec!["batch/edit.bin"]);
        assert_eq!(diff.added, vec!["batch/added.bin"]);
        assert_eq!(diff.removed, vec!["batch/gone.bin"]);

        // 1b. Oversized metadata child (> MAX_PREVIEW_METADATA_BYTES) is rejected cleanly.
        let big_meta = server_store
            .add_bytes(vec![0u8; MAX_PREVIEW_METADATA_BYTES as usize + 2048])
            .await?;
        let big_seq: HashSeq = [big_meta.hash, s_added.hash].into_iter().collect();
        let big_root = server_store
            .add_bytes_with_opts(iroh_blobs::api::blobs::AddBytesOptions {
                data: big_seq.into_inner(),
                format: BlobFormat::HashSeq,
            })
            .await?;
        let big_ticket = BlobTicket::new(router.endpoint().addr(), big_root.hash, BlobFormat::HashSeq)
            .to_string();
        preview_requests.lock().unwrap().clear();
        let big_err = preview_collection_diff(
            &old_ticket,
            &big_ticket,
            &base,
            RelayModeOption::Disabled,
            Some(Instant::now() + Duration::from_secs(15)),
            None,
        )
        .await
        .expect_err("oversized metadata blob must be rejected");
        assert!(
            format!("{big_err:#}").contains("preview size limit"),
            "unexpected error for oversized metadata: {big_err:#}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        let big_seen = preview_requests.lock().unwrap().clone();
        assert_eq!(
            big_seen,
            vec![
                (big_root.hash, false, true, true),
                (big_meta.hash, false, true, true),
            ],
            "oversized metadata check must not request child payload blobs"
        );

        // 2. Re-keying fails if EXPORT_MOVED_MARKER exists.
        let marker = old_dir.join(crate::core::storage::EXPORT_MOVED_MARKER);
        std::fs::write(&marker, b"moving")?;
        assert!(!rekey_recv_store(&old_ticket, &new_ticket, &base).await?);
        std::fs::remove_file(&marker)?;

        // 3. Re-keying renames old_dir -> new_dir, and download finishes with only new collection files.
        let new_dir = base.join(format!(".sendme-recv-{}", new_root.hash().to_hex()));
        assert!(rekey_recv_store(&old_ticket, &new_ticket, &base).await?);
        assert!(!old_dir.exists() && new_dir.is_dir());

        let out_dir = directory.path().join("out");
        let received = crate::core::receive::download(
            new_ticket.clone(),
            crate::core::types::ReceiveOptions {
                output_dir: Some(out_dir),
                blob_dir: Some(base.clone()),
                relay_mode: RelayModeOption::Disabled,
                verification_deadline: Some(Instant::now() + Duration::from_secs(30)),
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(received.file_path.join("keep.bin"))?, keep_bytes);
        assert_eq!(std::fs::read(received.file_path.join("edit.bin"))?, new_edit_bytes);
        assert_eq!(std::fs::read(received.file_path.join("added.bin"))?, added_bytes);
        assert!(!received.file_path.join("gone.bin").exists());
        assert!(!new_dir.join(crate::core::storage::EXPORT_MOVED_MARKER).exists());
        crate::core::receive::cleanup_sendme_receive_artifacts_for_ticket_in(
            &new_ticket,
            Some(base),
        );
        assert!(!new_dir.exists(), "caller cleanup removes staging store after export");
        router.shutdown().await?;
        recorder.abort();
        Ok(())
    }
}
