//! Loopback regression coverage for the upstream security and route changes.
use super::{receive::download, send::start_share, types::*};
use anyhow::Context;
use iroh::{endpoint::presets, Endpoint, EndpointAddr, RelayMode};
use iroh_blobs::{
    api::blobs::BlobStatus,
    protocol::{ChunkRangesSeq, PushRequest, RequestType, ERR_PERMISSION},
    ticket::BlobTicket,
    BlobFormat,
};
use irpc::util::WriteVarintExt;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Events(Mutex<Vec<(String, String)>>);

#[tokio::test]
async fn empty_directories_survive_network_and_cached_export() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        for empty_only in [false, true] {
            let dir = tempfile::tempdir()?;
            let source = dir.path().join("folder");
            std::fs::create_dir_all(source.join("nested/empty"))?;
            if !empty_only {
                std::fs::write(source.join("zero.txt"), b"")?;
                std::fs::write(source.join("payload.txt"), b"keep payload")?;
            }
            let share = start_share(vec![source], "payload".into(), SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            }, None).await?;
            let address = EndpointAddr::new(share.router.endpoint().id()).with_ip_addr(
                share.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap());
            let ticket = BlobTicket::new(address, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
            let cache = dir.path().join("cache");
            let result = download(ticket.clone(), ReceiveOptions {
                output_dir: Some(dir.path().join("received")),
                blob_dir: Some(cache.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            }, None).await?;
            assert!(result.file_path.join("folder/nested/empty").is_dir());
            assert!(!result.file_path.join(super::directories::NAME).exists());
            if !empty_only {
                assert_eq!(std::fs::read(result.file_path.join("folder/payload.txt"))?, b"keep payload");
                assert_eq!(std::fs::metadata(result.file_path.join("folder/zero.txt"))?.len(), 0);
            }
            share.router.shutdown().await?;
            let output = dir.path().join("offline");
            assert!(super::receive::check_and_export_local_in(&ticket, Some(output.clone()), None, Some(cache), false, None).await?);
            assert!(output.join("payload/folder/nested/empty").is_dir());
        }
        anyhow::Ok(())
    }).await?
}

impl EventEmitter for Events {
    fn emit_event(&self, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((name.into(), String::new()));
        Ok(())
    }
    fn emit_event_with_payload(&self, name: &str, payload: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((name.into(), payload.into()));
        Ok(())
    }
}

#[tokio::test]
async fn same_ticket_serves_two_receivers_after_success() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("broadcast.bin");
        let bytes = vec![0xb7; 512 * 1024];
        std::fs::write(&source, &bytes)?;
        let events = Arc::new(Events::default());
        let share = start_share(
            vec![source],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            Some(events.clone()),
        ).await?;
        let endpoint = share.router.endpoint();
        let addr = EndpointAddr::new(endpoint.id()).with_ip_addr(
            endpoint.bound_sockets().into_iter().find(|addr| addr.is_ipv4()).unwrap());
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        for cycle in 1..=2 {
            let result = download(
                ticket.clone(),
                ReceiveOptions {
                    output_dir: Some(dir.path().join(format!("received-{cycle}"))),
                    blob_dir: Some(dir.path().join(format!("cache-{cycle}"))),
                    relay_mode: RelayModeOption::Disabled,
                    ..Default::default()
                },
                None,
            ).await?;
            assert_eq!(std::fs::read(result.file_path.join("broadcast.bin"))?, bytes);
            tokio::time::timeout(Duration::from_secs(5), async {
                while events.0.lock().unwrap().iter()
                    .filter(|(event, _)| event == "transfer-completed").count() < cycle {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.context("sender did not confirm broadcast download")?;
        }
        assert!(!events.0.lock().unwrap().iter().any(|(event, _)| event == "transfer-interrupted"));
        share.router.shutdown().await?;
        anyhow::Ok(())
    }).await?
}

#[tokio::test]
async fn cli_collection_names_export_without_file_directory_collisions() -> anyhow::Result<()> {
    use iroh_blobs::{format::collection::Collection, store::fs::FsStore, BlobsProtocol};
    tokio::time::timeout(Duration::from_secs(30), async {
        for (names, expected_wrapper) in [
            (vec!["report copy.txt"], "report copy.txt_databeam"),
            (vec!["top.txt", "sub/nested.txt"], "sub_and_more_databeam"),
            (vec!["databeam_hash.txt"], "databeam_hash.txt_databeam"),
        ] {
            let dir = tempfile::tempdir()?;
            let store = FsStore::load(dir.path().join("sender")).await?;
            let mut entries = Vec::new();
            for name in &names {
                let tag = store
                    .add_bytes(format!("synthetic payload: {name}").into_bytes())
                    .await?;
                entries.push((name.to_string(), tag.hash));
            }
            let root = entries
                .into_iter()
                .collect::<Collection>()
                .store(&store)
                .await?;
            let endpoint = Endpoint::builder(presets::N0)
                .alpns(vec![iroh_blobs::ALPN.to_vec()])
                .relay_mode(RelayMode::Disabled)
                .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>()?)?
                .bind()
                .await?;
            let bound = endpoint
                .bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv4())
                .unwrap();
            let addr = EndpointAddr::new(endpoint.id()).with_ip_addr(bound);
            let router = iroh::protocol::Router::builder(endpoint)
                .accept(iroh_blobs::ALPN, BlobsProtocol::new(&store, None))
                .spawn();
            let ticket = BlobTicket::new(addr, root.hash(), BlobFormat::HashSeq);
            let output = dir.path().join("received");
            // Failed older receivers could leave a directory with the plain
            // filename. Wrapping must avoid it and preserve anything inside.
            let old_directory = output.join(names[0]);
            std::fs::create_dir_all(&old_directory)?;
            std::fs::write(old_directory.join("keep.txt"), b"existing data")?;
            let result = download(
                ticket.to_string(),
                ReceiveOptions {
                    output_dir: Some(output.clone()),
                    relay_mode: RelayModeOption::Disabled,
                    blob_dir: Some(dir.path().join("receiver")),
                    ..Default::default()
                },
                None,
            )
            .await
            .context("receive CLI-style collection")?;
            assert_eq!(result.file_path.parent(), Some(output.as_path()));
            let wrapper = result.file_path.file_name().unwrap().to_owned();
            assert_eq!(wrapper.to_string_lossy(), expected_wrapper);
            assert_eq!(
                std::fs::read(old_directory.join("keep.txt"))?,
                b"existing data"
            );
            for name in &names {
                assert_eq!(
                    std::fs::read(result.file_path.join(name))?,
                    format!("synthetic payload: {name}").as_bytes()
                );
            }
            let cached_output = dir.path().join("cached-export");
            assert!(
                super::receive::check_and_export_local_in(
                    &ticket.to_string(),
                    Some(cached_output.clone()),
                    None,
                    Some(dir.path().join("receiver")),
                    false,
                    None,
                )
                .await?,
                "complete CLI collection was not exported from cache"
            );
            for name in &names {
                assert_eq!(
                    std::fs::read(cached_output.join(&wrapper).join(name))?,
                    format!("synthetic payload: {name}").as_bytes()
                );
            }
            router.shutdown().await?;
        }
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "requires network access to the public iroh relays"]
async fn public_relay_only_download_preserves_payload() -> anyhow::Result<()> {
    use super::sender_protocol::AcknowledgedBlobs;
    use iroh_blobs::{
        format::collection::Collection, provider::events::EventSender, store::fs::FsStore,
    };
    tokio::time::timeout(Duration::from_secs(90), async {
        let dir = tempfile::tempdir()?;
        let store = FsStore::load(dir.path().join("sender")).await?;
        let bytes: Vec<u8> = (0..262_144).map(|n| (n % 251) as u8).collect();
        let data_tag = store.add_bytes(bytes.clone()).await?;
        let collection: Collection = [("relay payload.txt".to_string(), data_tag.hash)]
            .into_iter()
            .collect();
        let root = collection.store(&store).await?;
        // No IP transport exists on the server: direct/loopback shortcuts
        // cannot satisfy this transfer, even though both peers run locally.
        let endpoint = Endpoint::builder(presets::N0)
            .alpns(vec![iroh_blobs::ALPN.to_vec()])
            .clear_ip_transports()
            .bind()
            .await?;
        let router = iroh::protocol::Router::builder(endpoint)
            .accept(
                iroh_blobs::ALPN,
                AcknowledgedBlobs::new(store.as_ref().clone(), EventSender::DEFAULT),
            )
            .spawn();
        router.endpoint().online().await;
        let addr = router.endpoint().addr();
        assert_eq!(addr.ip_addrs().count(), 0);
        assert!(
            addr.relay_urls().count() > 0,
            "sender has no public relay address"
        );
        let ticket = BlobTicket::new(addr, root.hash(), BlobFormat::HashSeq);
        let events = Arc::new(Events::default());
        let result = download(
            ticket.to_string(),
            ReceiveOptions {
                output_dir: Some(dir.path().join("received")),
                blob_dir: Some(dir.path().join("receiver")),
                ..Default::default()
            },
            Some(events.clone()),
        )
        .await?;
        assert_eq!(
            std::fs::read(result.file_path.join("relay payload.txt"))?,
            bytes
        );
        assert!(events
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|(name, value)| name == "receive-route" && value == "relay"));
        eprintln!(
            "Verified 262144 payload bytes through a public relay; server IP transport disabled."
        );
        router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "requires live custom Iroh relay via DATABEAM_TEST_CUSTOM_IROH_RELAY"]
async fn custom_relay_end_to_end_check_transfer_and_pin() -> anyhow::Result<()> {
    let raw_url = std::env::var("DATABEAM_TEST_CUSTOM_IROH_RELAY")
        .map_err(|_| anyhow::anyhow!("set DATABEAM_TEST_CUSTOM_IROH_RELAY"))?;
    let relay_url = super::diagnostics::parse_custom_relay_url(&raw_url)?;

    tokio::time::timeout(Duration::from_secs(120), async {
        // 1. Live Check succeeds on the configured relay and fails cleanly on an unreachable one.
        let (checked, _ms) = super::diagnostics::check_custom_relay(&raw_url).await?;
        assert_eq!(checked, relay_url.to_string());
        assert!(super::diagnostics::check_custom_relay("https://127.0.0.1:1/").await.is_err());

        // 2. ID-only tickets are rejected when pinned to a custom relay.
        let dir = tempfile::tempdir()?;
        let src_file = dir.path().join("custom-relay-payload.bin");
        let bytes: Vec<u8> = (0..262_144).map(|n| (n % 251) as u8).collect();
        std::fs::write(&src_file, &bytes)?;
        let id_err = crate::start_share(
            vec![src_file.clone()],
            "custom-relay-payload.bin".into(),
            SendOptions {
                relay_mode: RelayModeOption::Custom(relay_url.clone()),
                ticket_type: AddrInfoOptions::Id,
                blob_dir: Some(dir.path().join("id-reject")),
                ..Default::default()
            },
            None,
        )
        .await
        .err()
        .expect("ID-only ticket must be rejected with custom relay");
        assert!(id_err.to_string().contains("ID-only tickets are not supported"));

        // 3. Real start_share + download strictly via the custom relay (Relay-only ticket, no direct IPs).
        let share = crate::start_share(
            vec![src_file],
            "custom-relay-payload.bin".into(),
            SendOptions {
                relay_mode: RelayModeOption::Custom(relay_url.clone()),
                ticket_type: AddrInfoOptions::Relay,
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let parsed_ticket: BlobTicket = share.ticket.parse()?;
        assert_eq!(parsed_ticket.addr().ip_addrs().count(), 0);
        let relays: Vec<_> = parsed_ticket.addr().relay_urls().collect();
        assert_eq!(relays.len(), 1);
        assert_eq!(relays[0].signature_canonical(), relay_url.signature_canonical());

        let events = Arc::new(Events::default());
        let received = download(
            share.ticket.clone(),
            ReceiveOptions {
                output_dir: Some(dir.path().join("received")),
                blob_dir: Some(dir.path().join("receiver")),
                relay_mode: RelayModeOption::Custom(relay_url.clone()),
                ..Default::default()
            },
            Some(events.clone()),
        )
        .await?;
        let saved_file = if received.file_path.is_dir() {
            received.file_path.join("custom-relay-payload.bin")
        } else {
            received.file_path
        };
        assert_eq!(std::fs::read(&saved_file)?, bytes);
        assert!(events
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|(name, value)| name == "receive-route" && value == "relay"));
        share.router.shutdown().await?;

        // 4. Privacy pin rejects a ticket advertising a different relay.
        let other_id = iroh::SecretKey::generate().public();
        let candidate_a: iroh::RelayUrl = "https://use1-1.relay.n0.iroh.link./".parse()?;
        let candidate_b: iroh::RelayUrl = "https://euw1-1.relay.n0.iroh.link./".parse()?;
        let other_relay = if relay_url.signature_canonical() == candidate_a.signature_canonical() {
            candidate_b
        } else {
            candidate_a
        };
        let mismatched = BlobTicket::new(
            iroh::EndpointAddr::new(other_id).with_relay_url(other_relay),
            parsed_ticket.hash(),
            BlobFormat::HashSeq,
        );
        let pin_err = download(
            mismatched.to_string(),
            ReceiveOptions {
                output_dir: Some(dir.path().join("mismatch-out")),
                blob_dir: Some(dir.path().join("mismatch-recv")),
                relay_mode: RelayModeOption::Custom(relay_url),
                ..Default::default()
            },
            None,
        )
        .await
        .expect_err("custom relay receiver must reject mismatched public-relay ticket");
        assert!(pin_err.to_string().contains("does not match your custom Iroh relay"));

        eprintln!(
            "Verified custom Iroh relay E2E ({checked}): check ok, unreachable rejected, ID-only rejected, 262144 bytes transferred over relay, mismatched public ticket rejected."
        );
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "requires live custom Iroh relay via DATABEAM_TEST_CUSTOM_IROH_RELAY and DATABEAM_TEST_TICKET"]
async fn custom_relay_receive_relay_only_ticket() -> anyhow::Result<()> {
    let raw_url = std::env::var("DATABEAM_TEST_CUSTOM_IROH_RELAY")?;
    let relay_url = super::diagnostics::parse_custom_relay_url(&raw_url)?;
    let raw_ticket = std::env::var("DATABEAM_TEST_TICKET")?;
    let expected_len: usize = std::env::var("DATABEAM_TEST_EXPECTED_LEN")?.parse()?;
    let expected_first_bytes = (0..expected_len).map(|n| (n % 251) as u8).collect::<Vec<_>>();
    let parsed: BlobTicket = raw_ticket.trim().parse()?;
    let mut addr = parsed.addr().clone();
    // Strip all direct IP addresses so the download must traverse the custom relay.
    addr.addrs.retain(|ta| !matches!(ta, iroh::TransportAddr::Ip(_)));
    anyhow::ensure!(addr.relay_urls().count() == 1, "expected 1 relay URL in ticket");
    anyhow::ensure!(
        addr.relay_urls().next().unwrap().signature_canonical() == relay_url.signature_canonical(),
        "ticket relay URL does not match custom relay"
    );
    let relay_only_ticket = BlobTicket::new(addr, parsed.hash(), parsed.format());
    let dir = tempfile::tempdir()?;
    let events = Arc::new(Events::default());
    let received = tokio::time::timeout(
        Duration::from_secs(90),
        download(
            relay_only_ticket.to_string(),
            ReceiveOptions {
                output_dir: Some(dir.path().join("out")),
                blob_dir: Some(dir.path().join("recv")),
                relay_mode: RelayModeOption::Custom(relay_url),
                ..Default::default()
            },
            Some(events.clone()),
        ),
    )
    .await??;
    let payload_file = if received.file_path.is_dir() {
        std::fs::read_dir(&received.file_path)?
            .next()
            .expect("received file")?
            .path()
    } else {
        received.file_path
    };
    assert_eq!(std::fs::read(&payload_file)?, expected_first_bytes);
    assert!(events
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|(name, value)| name == "receive-route" && value == "relay"));
    eprintln!("Verified {expected_len} bytes received relay-only from phone over {raw_url}");
    Ok(())
}

#[tokio::test]
async fn restarted_sender_reports_cached_files_and_partial_file_progress() -> anyhow::Result<()> {
    use iroh_blobs::{
        api::remote::GetProgressItem,
        protocol::{ChunkRanges, ChunkRangesExt, GetRequest},
        store::fs::FsStore,
    };
    use n0_future::StreamExt;
    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("source");
        std::fs::create_dir(&source)?;
        let a = vec![0x51; 2 * 1024 * 1024];
        let b = vec![0x92; 2 * 1024 * 1024];
        std::fs::write(source.join("a.bin"), &a)?;
        std::fs::write(source.join("b.bin"), &b)?;
        let options = || SendOptions {
            relay_mode: RelayModeOption::Disabled,
            magic_ipv4_addr: Some("127.0.0.1:0".parse().unwrap()),
            blob_dir: Some(dir.path().join("sender")),
            ..Default::default()
        };
        let first = start_share(vec![source.clone()], "payload".into(), options(), None).await?;
        let root = first.temp_tag.hash();
        let peer = Endpoint::builder(presets::N0)
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await?;
        let address = EndpointAddr::new(first.router.endpoint().id()).with_ip_addr(
            first
                .router
                .endpoint()
                .bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv4())
                .unwrap(),
        );
        let connection = peer.connect(address, iroh_blobs::ALPN).await?;
        let receiver_base = dir.path().join("receiver");
        let cache = receiver_base.join(format!(".sendme-recv-{}", root.to_hex()));
        let db = FsStore::load(&cache).await?;
        // Receive all of a.bin and the first half of b.bin, then stop both
        // engines and reopen their stores, as with a real sender restart.
        let request = GetRequest {
            hash: root,
            ranges: ChunkRangesSeq::from_ranges([
                ChunkRanges::all(),
                ChunkRanges::all(),
                ChunkRanges::all(),
                ChunkRanges::bytes(..1024 * 1024),
            ]),
        };
        let get = db.remote().execute_get(connection, request);
        let mut stream = get.stream();
        let mut completed = false;
        while let Some(item) = stream.next().await {
            match item {
                GetProgressItem::Done(_) => {
                    completed = true;
                    break;
                }
                GetProgressItem::Error(error) => anyhow::bail!("partial get: {error}"),
                _ => {}
            }
        }
        assert!(completed);
        let content = iroh_blobs::HashAndFormat::hash_seq(root);
        assert!(!db.remote().local(content).await?.is_complete());
        drop(stream);
        peer.close().await;
        db.shutdown().await?;
        drop(db);
        first.router.shutdown().await?;
        let old_cache = first.blobs_data_dir.clone();
        drop(first);
        std::fs::remove_dir_all(old_cache)?;

        let events = Arc::new(Events::default());
        let second = start_share(
            vec![source],
            "payload".into(),
            options(),
            Some(events.clone()),
        )
        .await?;
        assert_eq!(second.temp_tag.hash(), root);
        let address = EndpointAddr::new(second.router.endpoint().id()).with_ip_addr(
            second
                .router
                .endpoint()
                .bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv4())
                .unwrap(),
        );
        let ticket = BlobTicket::new(address, root, BlobFormat::HashSeq);
        let received = download(
            ticket.to_string(),
            ReceiveOptions {
                relay_mode: RelayModeOption::Disabled,
                blob_dir: Some(receiver_base),
                output_dir: Some(dir.path().join("received")),
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(received.file_path.join("source/a.bin"))?, a);
        assert_eq!(std::fs::read(received.file_path.join("source/b.bin"))?, b);
        let events = events.0.lock().unwrap().clone();
        let first_progress = events
            .iter()
            .filter(|(name, _)| name == "transfer-progress")
            .map(|(_, payload)| {
                payload
                    .split(':')
                    .map(|n| n.parse::<u64>().unwrap())
                    .collect::<Vec<_>>()
            })
            .find(|values| values[0] > 0)
            .context("no resumed sender progress")?;
        assert_eq!(
            first_progress,
            [3 * 1024 * 1024, 4 * 1024 * 1024, 0],
            "resumed sender must start at 75%, without counting cached bytes as upload speed"
        );
        // Size discovery still probes the last chunk of every child, including
        // cached files. Only that probe should touch a.bin on the second run.
        let cached_file_requests = events
            .iter()
            .filter(|(name, _)| name == "sender-request-started")
            .filter(|(_, payload)| {
                serde_json::from_str::<serde_json::Value>(payload).unwrap()["item_index"] == 2
            })
            .count();
        assert_eq!(
            cached_file_requests, 1,
            "cached a.bin should only receive its size probe"
        );
        second.router.shutdown().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn delayed_payload_after_repeated_size_probes_does_not_complete_sender() -> anyhow::Result<()>
{
    use iroh_blobs::{
        api::remote::GetProgressItem, format::collection::Collection,
        get::request::get_hash_seq_and_sizes, store::fs::FsStore,
    };
    use n0_future::StreamExt;

    tokio::time::timeout(Duration::from_secs(40), async {
        for kind in ["file", "directory", "empty", "unprobed", "resumed"] {
            let dir = tempfile::tempdir()?;
            let source = dir.path().join(kind);
            let expected = match kind {
                "directory" | "resumed" => {
                    std::fs::create_dir(&source)?;
                    std::fs::write(source.join("first.bin"), vec![0x5a; 44_100])?;
                    std::fs::write(source.join("second.bin"), vec![0x33; 8_000])?;
                    vec![vec![0x5a; 44_100], vec![0x33; 8_000]]
                }
                "empty" => {
                    std::fs::write(&source, [])?;
                    vec![vec![]]
                }
                _ => {
                    std::fs::write(&source, vec![0x5a; 44_100])?;
                    vec![vec![0x5a; 44_100]]
                }
            };
            let events = Arc::new(Events::default());
            let share = start_share(
                vec![source],
                "payload".into(),
                SendOptions {
                    relay_mode: RelayModeOption::Disabled,
                    magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                    blob_dir: Some(dir.path().join("sender")),
                    ..Default::default()
                },
                Some(events.clone()),
            )
            .await?;
            let endpoint = share.router.endpoint();
            let bound = endpoint
                .bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv4())
                .unwrap();
            let addr = EndpointAddr::new(endpoint.id()).with_ip_addr(bound);
            let peer = Endpoint::builder(presets::N0)
                .relay_mode(RelayMode::Disabled)
                .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>()?)?
                .bind()
                .await?;
            let connection = peer.connect(addr, iroh_blobs::ALPN).await?;
            // Size probes fetch the root and the last chunk of each child. They
            // are not payload completion, even on request IDs greater than zero.
            for _ in 0..if kind == "unprobed" { 0 } else { 2 } {
                get_hash_seq_and_sizes(&connection, &share.temp_tag.hash(), 32 * 1024 * 1024, None)
                    .await?;
                tokio::time::sleep(Duration::from_millis(1_100)).await;
                assert!(
                    !events
                        .0
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(name, _)| name == "transfer-completed"),
                    "{kind}: sender completed after metadata, before any payload request"
                );
            }
            let db = FsStore::load(dir.path().join("receiver")).await?;
            // A resumed receiver can already have one file and request only
            // the remaining child. Completion must still work in that case.
            let _cached_tag = if kind == "resumed" {
                Some(db.add_bytes(expected[0].clone()).await?)
            } else {
                None
            };
            let content = iroh_blobs::HashAndFormat::hash_seq(share.temp_tag.hash());
            let local = db.remote().local(content).await?;
            let get = db.remote().execute_get(connection, local.missing());
            let mut stream = get.stream();
            let mut finished = false;
            while let Some(item) = stream.next().await {
                match item {
                    GetProgressItem::Done(_) => {
                        finished = true;
                        break;
                    }
                    GetProgressItem::Error(error) => anyhow::bail!("{kind}: {error}"),
                    _ => {}
                }
            }
            assert!(finished, "{kind}: payload stream ended early");
            assert!(db.remote().local(content).await?.is_complete());
            let collection = Collection::load(content.hash, db.as_ref()).await?;
            assert_eq!(collection.len(), expected.len());
            for ((_, hash), bytes) in collection.iter().zip(&expected) {
                assert_eq!(db.get_bytes(*hash).await?.as_ref(), bytes.as_slice());
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if events
                        .0
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(name, _)| name == "transfer-completed")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .context("sender did not complete after the real payload request")?;
            peer.close().await;
            share.router.shutdown().await?;
            db.shutdown().await?;
        }
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn loopback_download_reports_direct_and_sender_rejects_push() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("payload.bin");
        let bytes = vec![0x5a; 2 * 1024 * 1024];
        std::fs::write(&source, &bytes)?;
        let share = start_share(
            vec![source],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await.context("start sharing")?;
        let sender = share.router.endpoint();
        let bound = sender
            .bound_sockets()
            .into_iter()
            .find(|addr| addr.is_ipv4())
            .unwrap();
        let addr = EndpointAddr::new(sender.id()).with_ip_addr(bound);

        // A peer with the sender's address/ticket may download, but must not
        // be able to write arbitrary blobs into the sender's store.
        let peer = Endpoint::builder(presets::N0)
            .relay_mode(RelayMode::Disabled)
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>()?)?
            .bind()
            .await?;
        let connection = peer.connect(addr.clone(), iroh_blobs::ALPN).await?;
        let unwanted = iroh_blobs::Hash::new(b"unsolicited upload");
        let (mut send, mut recv) = connection.open_bi().await?;
        let mut header = vec![RequestType::Push as u8];
        header.write_length_prefixed(PushRequest::new(unwanted, ChunkRangesSeq::root()))?;
        send.write_all(&header).await?;
        // execute_push() only confirms writes to local QUIC buffers. Check the
        // actual remote permission rejection before sending any blob body.
        let response = recv.read(&mut [0u8; 1]).await;
        assert!(
            matches!(response, Err(iroh::endpoint::ReadError::Reset(code)) if code == ERR_PERMISSION),
            "expected remote permission rejection, got {response:?}"
        );
        assert!(matches!(
            share._store.status(unwanted).await.context("check rejected blob")?,
            BlobStatus::NotFound
        ));
        peer.close().await;

        let events = Arc::new(Events::default());
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq);
        let result = download(
            ticket.to_string(),
            ReceiveOptions {
                relay_mode: RelayModeOption::Disabled,
                output_dir: Some(dir.path().join("received")),
                blob_dir: Some(dir.path().join("receiver")),
                ..Default::default()
            },
            Some(events.clone()),
        )
        .await.context("download and export")?;
        assert_eq!(result.file_path, dir.path().join("received/payload"));
        assert_eq!(std::fs::read(result.file_path.join("payload.bin"))?, bytes);
        assert!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|(name, payload)| { name == "receive-route" && payload == "direct" }),
            "download did not report its selected direct path"
        );
        share.router.shutdown().await.context("stop sharing router")?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn storage_check_aborts_before_downloading_payload_bytes() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("big.bin");
        let bytes = vec![0x5a; 256 * 1024];
        std::fs::write(&source, &bytes)?;
        let share = start_share(
            vec![source],
            "big".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let addr = EndpointAddr::new(share.router.endpoint().id()).with_ip_addr(
            share.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        let events = Arc::new(Events::default());
        let observed = Arc::new(Mutex::new(Vec::new()));
        let observed_check = observed.clone();
        let output_dir = dir.path().join("received");
        let err = download(
            ticket,
            ReceiveOptions {
                output_dir: Some(output_dir.clone()),
                blob_dir: Some(dir.path().join("cache")),
                relay_mode: RelayModeOption::Disabled,
                storage_check: StorageCheck(Some(Arc::new(move |info| {
                    observed_check.lock().unwrap().push((info.payload_size, info.local_bytes));
                    Err(StoragePreflightError {
                        message: "Not enough free space for Sendme".into(),
                        recommend_croc: true,
                    })
                }))),
                ..Default::default()
            },
            Some(events.clone()),
        )
        .await
        .unwrap_err();
        let preflight = err
            .downcast_ref::<StoragePreflightError>()
            .expect("StoragePreflightError should stay attached");
        assert!(preflight.recommend_croc);
        assert_eq!(*observed.lock().unwrap(), vec![(bytes.len() as u64, 0)]);
        assert!(!output_dir.join("big").exists());
        let recorded = events.0.lock().unwrap();
        assert!(!recorded.iter().any(|(kind, _)| kind == "receive-progress" || kind == "receive-export-started"));
        drop(recorded);
        share.router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn same_volume_download_uses_zero_copy_move_and_handles_twins() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("twins");
        std::fs::create_dir_all(&source)?;
        let big: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 241) as u8).collect();
        std::fs::write(source.join("twin_a.bin"), &big)?;
        std::fs::write(source.join("twin_b.bin"), &big)?;
        std::fs::write(source.join("small.txt"), b"tiny")?;

        let share = start_share(
            vec![source],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let addr = EndpointAddr::new(share.router.endpoint().id()).with_ip_addr(
            share.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        let output_dir = dir.path().join("received");
        std::fs::create_dir_all(&output_dir)?;

        let checked = Arc::new(Mutex::new(None));
        let checked_cb = checked.clone();
        let res = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(output_dir.clone()),
                blob_dir: Some(output_dir.clone()),
                relay_mode: RelayModeOption::Disabled,
                storage_check: StorageCheck(Some(Arc::new(move |info| {
                    *checked_cb.lock().unwrap() = Some((info.blob_dir.clone(), info.zero_copy_move));
                    Ok(())
                }))),
                ..Default::default()
            },
            None,
        )
        .await?;

        let info = checked.lock().unwrap().clone().expect("storage check should run");
        assert_eq!(info.0, output_dir);
        assert!(info.1, "expected same-volume download to enable zero_copy_move");
        assert_eq!(std::fs::read(res.file_path.join("twins/twin_a.bin"))?, big);
        assert_eq!(std::fs::read(res.file_path.join("twins/twin_b.bin"))?, big);
        assert_eq!(std::fs::read(res.file_path.join("twins/small.txt"))?, b"tiny");

        // Owned >inline data blobs were moved out of the store (leaving no .data file behind).
        let store_dir = output_dir.join(format!(".sendme-recv-{}", share.temp_tag.hash().to_hex()));
        assert!(!store_dir.join(super::storage::EXPORT_MOVED_MARKER).exists());
        let data_dir = store_dir.join("data");
        let remaining_data_files: Vec<_> = std::fs::read_dir(&data_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "data"))
            .collect();
        assert!(
            remaining_data_files.is_empty(),
            "expected moved blobs out of {data_dir:?}, still had {remaining_data_files:?}"
        );

        share.router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn unusable_blob_dir_falls_back_to_temp_and_preserves_siblings() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("fallback.bin");
        let bytes: Vec<u8> = (0..(128 * 1024)).map(|i| (i % 199) as u8).collect();
        std::fs::write(&source, &bytes)?;

        let share = start_share(
            vec![source],
            "fallback".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let addr = EndpointAddr::new(share.router.endpoint().id()).with_ip_addr(
            share.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        let hash_hex = share.temp_tag.hash().to_hex();

        let requested_dir = dir.path().join("blocked-cache");
        std::fs::create_dir_all(&requested_dir)?;
        // A regular file where `.sendme-recv-<hash>` should go forces store open to fail.
        let blocker = requested_dir.join(format!(".sendme-recv-{hash_hex}"));
        std::fs::write(&blocker, b"not a directory")?;
        let output_dir = dir.path().join("received");

        let used_blob_dir = Arc::new(Mutex::new(None));
        let used_cb = used_blob_dir.clone();
        let res = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(output_dir.clone()),
                blob_dir: Some(requested_dir.clone()),
                relay_mode: RelayModeOption::Disabled,
                storage_check: StorageCheck(Some(Arc::new(move |info| {
                    *used_cb.lock().unwrap() = Some(info.blob_dir.clone());
                    Ok(())
                }))),
                ..Default::default()
            },
            None,
        )
        .await?;

        assert_eq!(std::fs::read(&blocker)?, b"not a directory");
        assert_eq!(used_blob_dir.lock().unwrap().as_ref(), Some(&std::env::temp_dir()));
        assert_eq!(std::fs::read(res.file_path.join("fallback.bin"))?, bytes);
        super::receive::cleanup_sendme_receive_artifacts_for_ticket(&ticket);

        // Verify sibling paused caches are preserved rather than wiped when starting a receive.
        let dl_cache = dir.path().join("downloads");
        std::fs::create_dir_all(&dl_cache)?;
        let sibling = dl_cache.join(format!(".sendme-recv-{}", "f".repeat(64)));
        std::fs::create_dir_all(&sibling)?;
        std::fs::write(sibling.join("partial.bin"), b"keep-me")?;
        let _ = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(dir.path().join("out2")),
                blob_dir: Some(dl_cache.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(sibling.join("partial.bin"))?, b"keep-me");
        super::receive::cleanup_sendme_receive_artifacts_for_ticket_in(&ticket, Some(dl_cache));

        share.router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn sending_folder_skips_staging_dirs_and_failed_move_cleans_store() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir()?;
        let downloads = dir.path().join("Downloads");
        std::fs::create_dir_all(&downloads)?;
        let payload: Vec<u8> = (0..(128 * 1024)).map(|i| (i % 223) as u8).collect();
        std::fs::write(downloads.join("photo.bin"), &payload)?;
        let paused_recv = downloads.join(format!(".sendme-recv-{}", "a".repeat(64)));
        std::fs::create_dir_all(&paused_recv)?;
        std::fs::write(paused_recv.join("blobs.db"), b"internal")?;
        let sender_wrap = downloads.join("databeam_sender_stuff").join(format!(".sendme-send-{}", "b".repeat(32)));
        std::fs::create_dir_all(&sender_wrap)?;
        std::fs::write(sender_wrap.join("blobs.db"), b"internal")?;
        // A user folder not matching internal hex format must still be shared.
        let custom_dot = downloads.join(".sendme-recv-mine");
        std::fs::create_dir_all(&custom_dot)?;
        std::fs::write(custom_dot.join("keep.txt"), b"user file")?;

        let share = start_share(
            vec![downloads],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let addr = EndpointAddr::new(share.router.endpoint().id()).with_ip_addr(
            share.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        let recv_dir = dir.path().join("received");
        let res = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(recv_dir.clone()),
                blob_dir: Some(recv_dir.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(res.file_path.join("Downloads/photo.bin"))?, payload);
        assert_eq!(std::fs::read(res.file_path.join("Downloads/.sendme-recv-mine/keep.txt"))?, b"user file");
        assert!(!res.file_path.join(format!("Downloads/.sendme-recv-{}", "a".repeat(64))).exists());
        assert!(!res.file_path.join("Downloads/databeam_sender_stuff").exists());
        super::receive::cleanup_sendme_receive_artifacts_for_ticket_in(&ticket, Some(recv_dir));

        // Now place a blocking file so second file export fails mid-move -> store must be wiped.
        let broken_src = dir.path().join("broken");
        std::fs::create_dir_all(broken_src.join("sub"))?;
        std::fs::write(broken_src.join("a.bin"), &payload)?;
        std::fs::write(broken_src.join("sub/b.bin"), &payload)?;
        let share2 = start_share(
            vec![broken_src],
            "broken".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender2")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let addr2 = EndpointAddr::new(share2.router.endpoint().id()).with_ip_addr(
            share2.router.endpoint().bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket2 = BlobTicket::new(addr2, share2.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        let fail_out = dir.path().join("fail_out");
        std::fs::create_dir_all(&fail_out)?;
        // Block `sub/b.bin` only once `receive-export-started` fires (after destination
        // resolution picked `fail_out/broken` and right before `export()` writes files).
        struct BlockSecondFile(std::path::PathBuf);
        impl EventEmitter for BlockSecondFile {
            fn emit_event(&self, name: &str) -> Result<(), String> {
                if name == "receive-export-started" {
                    let parent = self.0.join("broken/broken");
                    let _ = std::fs::create_dir_all(&parent);
                    let _ = std::fs::write(parent.join("sub"), b"block");
                }
                Ok(())
            }
            fn emit_event_with_payload(&self, _: &str, _: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let err = download(
            ticket2.clone(),
            ReceiveOptions {
                output_dir: Some(fail_out.clone()),
                blob_dir: Some(fail_out.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            },
            Some(Arc::new(BlockSecondFile(fail_out.clone()))),
        )
        .await;
        assert!(err.is_err());
        let staged = fail_out.join(format!(".sendme-recv-{}", share2.temp_tag.hash().to_hex()));
        assert!(!staged.exists(), "half-moved store must be removed on export failure");

        // Half-moved crash marker prevents local export from trusting an interrupted store.
        std::fs::create_dir_all(&staged)?;
        std::fs::write(staged.join(super::storage::EXPORT_MOVED_MARKER), b"moving")?;
        assert!(!super::receive::check_and_export_local_in(
            &ticket2,
            Some(fail_out.clone()),
            None,
            Some(fail_out),
            true,
            None,
        ).await?);
        assert!(!staged.exists());

        share.router.shutdown().await?;
        share2.router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn peer_vpn_status_exchanged_bidirectionally_and_ignored_by_vanilla_sendme() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("vpn-peer.txt");
        std::fs::write(&source, b"peer vpn test payload")?;

        // Case 1: Sender has VPN active, Receiver does not.
        let sender_events = Arc::new(Events::default());
        let recv_events = Arc::new(Events::default());
        let share = start_share(
            vec![source.clone()],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender-1")),
                local_vpn: true,
                complete_on_first_receiver: true,
                ..Default::default()
            },
            Some(sender_events.clone()),
        )
        .await?;
        let ep = share.router.endpoint();
        let addr = EndpointAddr::new(ep.id()).with_ip_addr(
            ep.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        download(
            ticket,
            ReceiveOptions {
                output_dir: Some(dir.path().join("recv-1")),
                blob_dir: Some(dir.path().join("cache-1")),
                relay_mode: RelayModeOption::Disabled,
                local_vpn: false,
                ..Default::default()
            },
            Some(recv_events.clone()),
        )
        .await?;
        assert!(
            recv_events.0.lock().unwrap().iter().any(|(k, v)| k == "peer-vpn" && v == "true"),
            "receiver must receive peer-vpn=true from VPN sender"
        );
        assert!(
            sender_events.0.lock().unwrap().iter().any(|(k, v)| k == "peer-vpn" && v == "false"),
            "sender must receive peer-vpn=false from non-VPN receiver"
        );
        share.router.shutdown().await?;

        // Case 2: Receiver has VPN active, Sender updates live atomic flag after start.
        let sender_events2 = Arc::new(Events::default());
        let recv_events2 = Arc::new(Events::default());
        let live_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let share2 = start_share(
            vec![source],
            "payload".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender-2")),
                local_vpn: false,
                local_vpn_flag: Some(live_flag.clone()),
                ..Default::default()
            },
            Some(sender_events2.clone()),
        )
        .await?;
        live_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        let ep2 = share2.router.endpoint();
        let addr2 = EndpointAddr::new(ep2.id()).with_ip_addr(
            ep2.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket2 = BlobTicket::new(addr2, share2.temp_tag.hash(), BlobFormat::HashSeq).to_string();
        download(
            ticket2,
            ReceiveOptions {
                output_dir: Some(dir.path().join("recv-2")),
                blob_dir: Some(dir.path().join("cache-2")),
                relay_mode: RelayModeOption::Disabled,
                local_vpn: true,
                ..Default::default()
            },
            Some(recv_events2.clone()),
        )
        .await?;
        assert!(
            sender_events2.0.lock().unwrap().iter().any(|(k, v)| k == "peer-vpn" && v == "true"),
            "sender must receive peer-vpn=true from VPN receiver"
        );
        assert!(
            recv_events2.0.lock().unwrap().iter().any(|(k, v)| k == "peer-vpn" && v == "true"),
            "receiver must receive updated live peer-vpn=true"
        );
        share2.router.shutdown().await?;

        // Case 3: Vanilla iroh_blobs server without PEER_STATUS_ALPN still transfers cleanly.
        let endpoint = Endpoint::builder(presets::N0)
            .alpns(vec![iroh_blobs::protocol::ALPN.to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddrV4>()?)?
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await?;
        let store = iroh_blobs::store::fs::FsStore::load(dir.path().join("vanilla-store")).await?;
        let tag = store.blobs().add_bytes(b"vanilla sendme".to_vec()).await?;
        let router = iroh::protocol::Router::builder(endpoint)
            .accept(iroh_blobs::ALPN, iroh_blobs::BlobsProtocol::new(&store, None))
            .spawn();
        let v_ep = router.endpoint();
        let v_addr = EndpointAddr::new(v_ep.id()).with_ip_addr(
            v_ep.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let v_ticket = BlobTicket::new(v_addr.clone(), tag.hash, BlobFormat::Raw).to_string();
        let connection = Endpoint::builder(presets::N0)
            .alpns(vec![])
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await?;
        // Ensure our helper returns None cleanly on ALPN mismatch.
        assert_eq!(
            super::peer_status::exchange_peer_vpn(
                connection.clone(),
                v_ticket.parse::<BlobTicket>()?.addr().clone(),
                true,
                None,
            )
            .await,
            None
        );
        let dl_conn = connection.connect(v_addr, iroh_blobs::protocol::ALPN).await?;
        let _ = dl_conn.remote_id();
        connection.close().await;
        router.shutdown().await?;
        let _ = store.shutdown().await;
        anyhow::Ok(())
    })
    .await?
}

#[tokio::test]
async fn poisoned_moved_out_cache_is_cleared_and_redownloaded() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("payload.bin");
        let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
        std::fs::write(&source, &payload)?;

        let share = start_share(
            vec![source],
            "wrap".into(),
            SendOptions {
                relay_mode: RelayModeOption::Disabled,
                magic_ipv4_addr: Some("127.0.0.1:0".parse()?),
                blob_dir: Some(dir.path().join("sender-cache")),
                ..Default::default()
            },
            None,
        )
        .await?;
        let ep = share.router.endpoint();
        let addr = EndpointAddr::new(ep.id()).with_ip_addr(
            ep.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap(),
        );
        let ticket = BlobTicket::new(addr, share.temp_tag.hash(), BlobFormat::HashSeq).to_string();

        let output_dir = dir.path().join("recv-out");
        std::fs::create_dir_all(&output_dir)?;
        let first = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(output_dir.clone()),
                blob_dir: Some(output_dir.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(first.file_path.join("payload.bin"))?, payload);

        // Simulate publishing & removing the exported file while leaving the moved-out
        // `.sendme-recv-<hash>` store behind (DataLocation::External now dangles).
        std::fs::remove_dir_all(&first.file_path)?;
        let store_dir = output_dir.join(format!(".sendme-recv-{}", share.temp_tag.hash().to_hex()));
        assert!(store_dir.is_dir());
        assert!(super::cache::inspect(&ticket, &output_dir).await?.is_none());

        // Calling download() again must clear the poisoned store and re-download cleanly.
        let second = download(
            ticket.clone(),
            ReceiveOptions {
                output_dir: Some(output_dir.clone()),
                blob_dir: Some(output_dir.clone()),
                relay_mode: RelayModeOption::Disabled,
                ..Default::default()
            },
            None,
        )
        .await?;
        assert_eq!(std::fs::read(second.file_path.join("payload.bin"))?, payload);

        // check_and_export_local_in must also clear a dangling moved-out store and return Ok(false).
        std::fs::remove_dir_all(&second.file_path)?;
        assert!(store_dir.is_dir());
        assert!(!super::receive::check_and_export_local_in(
            &ticket,
            Some(output_dir.clone()),
            None,
            Some(output_dir),
            false,
            None,
        )
        .await?);
        assert!(!store_dir.exists());

        share.router.shutdown().await?;
        anyhow::Ok(())
    })
    .await?
}
