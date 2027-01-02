use super::cleanup_sendme_send_dirs;
use super::{Arc, Ordering, Duration};

/// Serializes tests that read or write the process-wide slow-link marker.
static SLOW_LINK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn croc_conflict_prompt_keeps_the_complete_item_name() {
    use super::*;
    for prompt in [
        "\x1b[33mOverwrite\x1b[0m 'folder/John's report.txt'? (y/N) (use --overwrite to omit) ",
        "Resume 'folder/John's report.txt' (50.0%)? (y/N)   (use --overwrite to omit) ",
        "destination already exists (use --overwrite): folder/John's report.txt\n",
    ] {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        read_lines_cr_aware(std::io::Cursor::new(prompt.as_bytes().to_vec()), tx,
            |line, _, tx, cancel| parse_croc_output(line, tx, cancel, true), cancel.clone());
        let errors: Vec<_> = rx.try_iter().filter_map(|event| match event {
            TransferMsg::Error(message) => Some(message), _ => None,
        }).collect();
        assert_eq!(errors, ["conflict-detected: folder/John's report.txt"]);
        assert!(cancel.load(Ordering::Relaxed));
    }
}

const CROC_DNS_ERROR: &str = "could not connect to 1.getcroc.com:9009: 1.getcroc.com:9009: comm.NewConnection failed: dial tcp: lookup 1.getcroc.com: i/o timeout";

fn assert_croc_word_code(code: &str) {
    let mut remaining = code;
    for index in 0..3 {
        let word = super::CROC_CODE_WORDS.iter().find(|word| {
            remaining == **word || remaining.strip_prefix(**word).is_some_and(|tail| tail.starts_with('-'))
        }).expect("code must use the upstream croc word list");
        remaining = remaining.strip_prefix(*word).unwrap();
        if index < 2 { remaining = remaining.strip_prefix('-').expect("three words are required"); }
    }
    assert!(remaining.is_empty(), "code must contain exactly three words");
}

#[test]
fn croc_random_codes_match_the_cli_word_format() {
    use sha2::Digest;
    assert_eq!(super::CROC_CODE_WORDS.len(), 7223);
    let canonical = super::CROC_CODE_WORDS.join("\n") + "\n";
    let checksum: String = super::Sha256::digest(canonical.as_bytes()).iter()
        .map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(checksum,
        "b407eaf72beeecb8d51a234492c132688fdd562128d9bf2405199e1c50aef2c3");
    let fixed = format!("{}-{}-{}", super::CROC_CODE_WORDS[0], super::CROC_CODE_WORDS[1], super::CROC_CODE_WORDS[2]);
    assert_croc_word_code(&fixed);
    for _ in 0..100 { assert_croc_word_code(&super::random_croc_code()); }
}

#[test]
fn generated_random_code_detector_skips_custom_codes() {
    for _ in 0..50 {
        let random = super::random_croc_code();
        assert!(super::is_generated_random_code(&random), "{random} should be detected as random");
        assert!(
            super::is_generated_random_code(&format!("{random}-esm")),
            "{random}-esm should be detected as random"
        );
        assert!(
            super::is_generated_random_code(&format!("{}-ESM", random.to_ascii_uppercase())),
            "{random}-ESM should be detected case-insensitively"
        );
    }
    for custom in ["my-custom-code", "doggydog", "doggydog-esm", "preserve-this-recent-code", "room-42"] {
        assert!(!super::is_generated_random_code(custom), "{custom} should count as custom");
    }
}

#[test]
fn croc_codes_match_current_web_relay_routing() {
    let pool = crate::croc_relays::CrocRelayPool::default();
    for code in [
        "stew-skate-blog",
        "maker-decal-from",
        "databeam-test-60787ae3cac17f94",
    ] {
        let candidates = pool.receive_candidates(code);
        assert!(
            candidates.contains(&pool.primary_relay(code).to_string()),
            "{code} receive candidates {candidates:?} missed primary {}",
            pool.primary_relay(code)
        );
        assert_eq!(
            super::croc_relay_for_code(code),
            pool.primary_relay(code),
        );
    }
    // Auto-generated random codes satisfy 8- and 9-relay routing.
    for _ in 0..25 {
        let code = super::random_croc_code();
        assert!(pool.is_compat_intersection_code(&code), "expected cross-pool compat for {code}");
        assert_eq!(pool.receive_candidates(&code).len(), 1);
    }

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fast_code = super::fastest_browser_croc_code_with_probe(&cancel, |_| Some("2.getcroc.com:9009".to_string()));
    assert_eq!(pool.primary_relay(&fast_code), "2.getcroc.com:9009");
    assert!(pool.is_compat_intersection_code(&fast_code));

    let fallback_code = super::fastest_browser_croc_code_with_probe(&cancel, |_| None);
    assert!(pool.is_compat_intersection_code(&fallback_code));
}

#[test]
fn croc_receive_rotates_to_alternate_compat_relay_when_waiting_for_sender() {
    // Pick a code whose 5-relay primary differs from its 4-relay legacy endpoint.
    for wait_line in ["waiting for sender...", "looking for sender..."] {
        let pool = crate::croc_relays::CrocRelayPool::default();
        let code = (0..200)
            .map(|i| format!("compat-rotate-{i}-test"))
            .find(|c| pool.receive_candidates(c).len() == 2)
            .unwrap();
        let candidates = pool.receive_candidates(&code);
        let calls = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let observed = calls.clone();
        let (rx, _) = super::spawn_prepared_croc_transfer(
            super::CrocSpawnConfig {
                initial_code: Some(code),
                alternate_relay_wait: Duration::from_millis(80),
                ..Default::default()
            },
            move |_, _| {
                let observed = observed.clone();
                let wait_line = wait_line.to_string();
                Ok(move |_: Option<&str>, relay: Option<&str>| {
                    let mut list = observed.lock().unwrap();
                    list.push(relay.map(str::to_owned));
                    if list.len() == 1 {
                        // First relay parks in "waiting/looking for sender..." with no peer.
                        shell_cmd(
                            &format!("[Console]::Error.WriteLine('{wait_line}'); Start-Sleep -Seconds 10"),
                            &format!("echo '{wait_line}' >&2; sleep 10"),
                            false,
                        )
                    } else {
                        // Second attempt finds the sender on the alternate relay.
                        fake_croc(&["authenticating code...", "Receiving (<-203.0.113.7)"], 0)
                    }
                })
            },
            |endpoint| Some(format!("resolved-{endpoint}")),
            |_| vec!["1.getcroc.com:9009".to_string()],
            None,
        );
        let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
        let saw_rotation_notice = events.iter().any(|msg| {
            matches!(msg, super::TransferMsg::Output(line) if line.contains("checking compatible relay"))
        });
        match terminal {
            super::TransferMsg::Completed => {}
            other => panic!(
                "expected Completed after relay rotation for {wait_line}, got {other:?}"
            ),
        }
        assert!(saw_rotation_notice, "expected relay rotation log notice");
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], None);
        assert_eq!(recorded[1], Some(format!("resolved-{}", candidates[1])));
    }
}

#[test]
fn croc_alternate_relay_wait_scales_for_vpn_and_easysendme() {
    assert_eq!(
        super::croc_alternate_relay_wait(false, Duration::from_secs(7)),
        Duration::from_secs(6)
    );
    assert_eq!(
        super::croc_alternate_relay_wait(true, Duration::from_secs(7)),
        Duration::from_millis(3500)
    );
    assert_eq!(
        super::croc_alternate_relay_wait(false, Duration::from_secs(30)),
        Duration::from_secs(10)
    );
    assert_eq!(
        super::croc_alternate_relay_wait(true, Duration::from_secs(30)),
        Duration::from_secs(10)
    );
}

#[test]
fn receive_rotation_budget_bounds_normal_and_vpn_waits() {
    assert_eq!(
        super::receive_rotation_budget(Some(Duration::from_secs(7)), Duration::from_secs(6), 2),
        Duration::from_secs(14)
    );
    assert_eq!(
        super::receive_rotation_budget(Some(Duration::from_secs(7)), Duration::from_secs(6), 3),
        Duration::from_secs(20)
    );
    assert_eq!(
        super::receive_rotation_budget(Some(Duration::from_secs(7)), Duration::from_secs(6), 10),
        Duration::from_secs(26)
    );
    assert_eq!(
        super::receive_rotation_budget(Some(Duration::from_secs(7)), Duration::from_millis(3500), 3),
        Duration::from_millis(12_500)
    );
    assert_eq!(
        super::receive_rotation_budget(Some(Duration::from_secs(30)), Duration::from_secs(10), 3),
        Duration::from_secs(30)
    );
    assert_eq!(
        super::receive_rotation_budget(None, Duration::from_secs(6), 2),
        Duration::from_secs(14)
    );
}

#[test]
fn croc_receive_skips_duplicate_resolved_relay_ips() {
    let mut tried = std::collections::HashSet::from(["144.225.80.238:9009".to_string()]);
    let same_ip = vec![
        "croc.fyrastack.com:9009".to_string(),
        "4.getcroc.com:9009".to_string(),
    ];
    assert_eq!(
        super::next_distinct_relay_candidate(
            &same_ip,
            0,
            &tried,
            Some("144.225.80.238:9009"),
            |_| Some("144.225.80.238:9009".to_string()),
        ),
        None
    );

    let mixed = vec![
        "croc.fyrastack.com:9009".to_string(),
        "4.getcroc.com:9009".to_string(),
        "1.getcroc.com:9009".to_string(),
    ];
    assert_eq!(
        super::next_distinct_relay_candidate(
            &mixed,
            0,
            &tried,
            Some("144.225.80.238:9009"),
            |ep| Some(if ep.starts_with("1.") { "142.132.189.179:9009" } else { "144.225.80.238:9009" }.to_string()),
        ),
        Some((2, "142.132.189.179:9009".to_string()))
    );

    tried.insert("142.132.189.179:9009".to_string());
    assert_eq!(
        super::next_distinct_relay_candidate(
            &mixed,
            2,
            &tried,
            Some("142.132.189.179:9009"),
            |ep| Some(if ep.starts_with("1.") { "142.132.189.179:9009" } else { "144.225.80.238:9009" }.to_string()),
        ),
        Some((0, "144.225.80.238:9009".to_string()))
    );
}

#[test]
fn croc_receive_never_rotates_after_peer_joins() {
    let pool = crate::croc_relays::CrocRelayPool::default();
    let code = (0..200)
        .map(|i| format!("compat-joined-{i}-test"))
        .find(|c| pool.receive_candidates(c).len() == 2)
        .unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let (rx, _) = super::spawn_prepared_croc_transfer(
        super::CrocSpawnConfig {
            initial_code: Some(code),
            alternate_relay_wait: Duration::from_millis(80),
            ..Default::default()
        },
        move |_, _| {
            let count = count.clone();
            Ok(move |_: Option<&str>, _: Option<&str>| {
                count.fetch_add(1, Ordering::Relaxed);
                shell_cmd(
                    "[Console]::Error.WriteLine('waiting for sender...'); [Console]::Error.WriteLine('authenticating code...'); Start-Sleep -Milliseconds 300; exit 0",
                    "echo 'waiting for sender...' >&2; echo 'authenticating code...' >&2; sleep 0.3; exit 0",
                    false,
                )
            })
        },
        |endpoint| Some(endpoint.to_string()),
        |_| vec!["1.getcroc.com:9009".to_string()],
        None,
    );
    match croc_terminal_message(rx) {
        super::TransferMsg::Completed => {}
        other => panic!("expected Completed without rotation, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn managed_croc_pin_cannot_be_undone_by_self_update() {
    assert_eq!(
        super::croc_update_check("unused").unwrap(),
        super::CrocUpdateCheck::Pinned {
            version: super::SUPPORTED_CROC_VERSION.to_string()
        }
    );
    assert!(super::croc_update_apply("unused")
        .unwrap_err()
        .contains("pinned"));
    assert!(super::managed_binary_path(&super::Tool::Croc)
        .to_string_lossy()
        .contains(&format!("croc-{}", super::SUPPORTED_CROC_VERSION)));
}

#[test]
fn croc_dns_recovery_requires_the_failed_relay_endpoint() {
    assert_eq!(
        super::relay_dns_endpoint(CROC_DNS_ERROR).as_deref(),
        Some("1.getcroc.com:9009")
    );
    assert_eq!(
        super::relay_dns_endpoint(&CROC_DNS_ERROR.replace(":9009", ":9011")).as_deref(),
        Some("1.getcroc.com:9011")
    );
    for line in [
        "dial tcp: lookup 1.getcroc.com: i/o timeout",
        "could not connect to 2.getcroc.com:9009: lookup 1.getcroc.com: i/o timeout",
        "could not connect to custom.example:9009: lookup custom.example: i/o timeout",
        "could not connect to 1.getcroc.com:9009: connection refused",
        "decompress data: flate: corrupt input before offset 6",
    ] {
        assert_eq!(super::relay_dns_endpoint(line), None, "{line}");
    }
}

#[test]
fn croc_final_compression_error_wins_over_earlier_dns_warning() {
    let mut output = super::CrocAttemptOutput::default();
    output.observe(CROC_DNS_ERROR, false);
    assert!(output.dns_relay().is_some());
    let error = "decompress data: flate: corrupt input before offset 6";
    output.observe(error, true);
    // A stderr reader can drain an old warning after the final stdout error.
    output.observe(CROC_DNS_ERROR, false);
    assert_eq!(output.error.as_deref(), Some(error));
    assert_eq!(output.dns_relay(), None);
}

fn shell_cmd(ps_script: &str, sh_script: &str, piped_stdin: bool) -> std::process::Command {
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = super::new_hidden_command("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script]);
        let _ = sh_script;
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = super::new_hidden_command("sh");
        cmd.args(["-c", sh_script]);
        let _ = ps_script;
        cmd
    };
    cmd.stdin(if piped_stdin {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    })
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    cmd
}

fn fake_croc(lines: &[&str], exit_code: i32) -> std::process::Command {
    let ps = lines
        .iter()
        .map(|line| format!("Write-Output '{}';", line.replace('\'', "''")))
        .collect::<String>()
        + &format!("exit {exit_code}");
    let sh = lines
        .iter()
        .map(|line| format!("printf '%s\\n' '{}';", line.replace('\'', "'\\''")))
        .collect::<String>()
        + &format!("exit {exit_code}");
    shell_cmd(&ps, &sh, false)
}

#[test]
fn croc_offer_gate_can_finish_when_the_child_exits() {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use std::time::{Duration, Instant};

    let noticed_exit = Arc::new(AtomicBool::new(false));
    let gate_noticed_exit = noticed_exit.clone();
    let gate: super::CrocOfferGate = Some(Arc::new(move |_, _, child_exited| {
        let start = Instant::now();
        while !child_exited.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(20));
        }
        gate_noticed_exit.store(child_exited.load(Ordering::Relaxed), Ordering::Relaxed);
        Ok(super::CrocOfferAction::Ready)
    }));
    let (rx, _handle) = super::spawn_prepared_croc_transfer(
        super::CrocSpawnConfig {
            offer_gate: gate,
            ..Default::default()
        },
        |_, _| Ok(|_: Option<&str>, _: Option<&str>| {
            shell_cmd(
                "[Console]::Error.WriteLine('DATABEAM_OFFER_V1 offer'); Start-Sleep -Milliseconds 250; exit 1",
                "printf 'DATABEAM_OFFER_V1 offer\\n' >&2; sleep 0.25; exit 1",
                true,
            )
        }),
        |_| None,
        |_| Vec::new(),
        None,
    );
    let timeout = Duration::from_secs(10);
    assert!(matches!(rx.recv_timeout(timeout), Ok(super::TransferMsg::Started)));
    assert!(matches!(rx.recv_timeout(timeout), Ok(super::TransferMsg::Error(_))));
    assert!(noticed_exit.load(Ordering::Relaxed));
}

#[test]
fn croc_received_text_preserves_large_multiline_stdout_verbatim() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("message.txt");
    let mut expected = "\n  \"Quoted text\"\r\n\nUnicode: café — नमस्ते 🙂\nerror: failed --overwrite file receiving\n".to_string();
    expected.push_str(&"long-unbroken-text".repeat(700));
    expected.push_str("\n\n");
    expected.push_str(&"Paragraph with indentation.\n  second line\n\n".repeat(1000));
    expected.push_str(&"x".repeat(1024 * 1024 - expected.len() - 8));
    expected.push_str("  END\n\n\n");
    std::fs::write(&path, &expected).unwrap();
    let (rx, handle) = super::spawn_croc_transfer(None, false, move |_, _| {
        let ps = format!(
            "[Console]::Error.WriteLine('Receiving text message (1.0 MiB)'); $payload=[IO.File]::ReadAllBytes('{}'); [Console]::OpenStandardOutput().Write($payload,0,$payload.Length); exit 0",
            path.to_string_lossy().replace('\'', "''")
        );
        #[cfg_attr(windows, allow(unused_mut))]
        let mut cmd = shell_cmd(&ps, "printf 'Receiving text message (1.0 MiB)\\n' >&2; cat \"$1\"", false);
        #[cfg(not(windows))]
        cmd.args(["sh"]).arg(&path);
        cmd
    }, |_| None);
    let mut received = None;
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap() {
            super::TransferMsg::ReceivedText(text) => {
                assert!(received.is_none(), "payload must arrive as one complete message");
                received = Some(text);
            }
            super::TransferMsg::Completed => break,
            super::TransferMsg::Error(error) => panic!("payload was mistaken for a log: {error}"),
            _ => {}
        }
    }
    handle.request_cancel();
    let received = received.expect("complete text payload event");
    assert_eq!(received.len(), expected.len(), "payload byte count changed");
    assert!(received == expected, "payload bytes changed");
}

fn recv_croc_events_until_terminal(
    rx: std::sync::mpsc::Receiver<super::TransferMsg>,
    timeout: std::time::Duration,
) -> (Vec<super::TransferMsg>, super::TransferMsg) {
    let deadline = std::time::Instant::now() + timeout;
    let mut events = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let msg = rx.recv_timeout(remaining).expect("croc terminated");
        if matches!(
            msg,
            super::TransferMsg::Completed | super::TransferMsg::Error(_)
        ) {
            return (events, msg);
        }
        events.push(msg);
    }
}

fn croc_terminal_message(
    rx: std::sync::mpsc::Receiver<super::TransferMsg>,
) -> super::TransferMsg {
    recv_croc_events_until_terminal(rx, std::time::Duration::from_secs(15)).1
}

fn wait_sendme_ticket(
    rx: &std::sync::mpsc::Receiver<super::TransferMsg>,
    timeout: std::time::Duration,
    label: &str,
) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect(label)
        {
            super::TransferMsg::Code(ticket) => return ticket,
            super::TransferMsg::Error(error) => panic!("{label}: {error}"),
            _ => {}
        }
    }
}

fn wait_sendme_disconnect(
    rx: &std::sync::mpsc::Receiver<super::TransferMsg>,
    timeout: std::time::Duration,
    err_msg: &str,
) {
    loop {
        match rx.recv_timeout(timeout) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(error) => panic!("{err_msg}: {error}"),
            _ => {}
        }
    }
}

fn wait_sendme_resume_completion(
    rx: &std::sync::mpsc::Receiver<super::TransferMsg>,
    timeout: std::time::Duration,
    fail_label: &str,
) -> Option<f32> {
    let deadline = std::time::Instant::now() + timeout;
    let mut first_progress = None;
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(super::TransferMsg::Progress(progress)) => {
                first_progress.get_or_insert(progress);
            }
            Ok(super::TransferMsg::Completed) => return first_progress,
            Ok(super::TransferMsg::Error(error)) => panic!("{fail_label}: {error}"),
            _ => {}
        }
    }
    panic!("{fail_label}: did not complete");
}

#[test]
fn croc_sender_announces_its_code_without_cli_code_output() {
    for sender in [true, false] {
        let code = "lip-swab-jab";
        let (rx, _) = super::spawn_croc_transfer(
            Some(code.to_string()),
            sender,
            |_, _| fake_croc(&["Sending 1 files (1 kB)"], 0),
            |_| panic!("successful child must not retry"),
        );
        let next = || rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap();
        assert!(matches!(next(), super::TransferMsg::Started));
        if sender {
            assert!(matches!(next(), super::TransferMsg::Code(actual) if actual == code));
        }
        assert!(
            matches!(next(), super::TransferMsg::Output(line) if line == "Sending 1 files (1 kB)")
        );
        assert!(matches!(next(), super::TransferMsg::Completed));
    }
}

#[test]
fn croc_sender_hides_early_code_and_never_announces_failed_preparation() {
    for prepared in [false, true] {
        let (rx, _) = super::spawn_croc_transfer(
            Some("supa677".into()),
            true,
            move |_, _| {
                let mut lines = vec![
                    "croc supa677 (code copied to clipboard)",
                    "https://getcroc.com/?code=supa677",
                    "Hashing large.bin  50% |████    | (1/2 GB, 10 MB/s)",
                ];
                if prepared {
                    lines.push("Sending 691 files and 15 folders (26.8 GB)");
                } else {
                    lines.push("error: failed to read source file");
                }
                fake_croc(&lines, if prepared { 0 } else { 1 })
            },
            |_| panic!("source errors must not retry"),
        );
        let mut codes = Vec::new();
        let mut saw_hashing = false;
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap() {
                super::TransferMsg::Code(code) => {
                    assert!(saw_hashing, "code was announced before preparation");
                    codes.push(code);
                }
                super::TransferMsg::Output(line) => {
                    assert!(!line.contains("supa677"), "early secret leaked to the log");
                    saw_hashing |= line.starts_with("Hashing ");
                }
                super::TransferMsg::Completed | super::TransferMsg::Error(_) => break,
                _ => {}
            }
        }
        assert_eq!(codes, if prepared { vec!["supa677"] } else { vec![] });
    }
}

#[test]
fn croc_exact_preparation_and_current_rate_events_are_not_upload_progress() {
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    super::parse_croc_output("DATABEAM_PREPARE_V1 {\"done\":750000000,\"total\":4000000000,\"speed_bps\":25000000}", &tx, &cancel, false);
    assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::PreparationProgress(progress) if progress.done == 750_000_000 && progress.total == 4_000_000_000));
    super::parse_croc_output("DATABEAM_RATE_V1 {\"speed_bps\":1000}", &tx, &cancel, false);
    assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::CrocRate(1000.0)));
    for line in ["DATABEAM_PREPARE_V1 {\"done\":2,\"total\":1,\"speed_bps\":0}", "DATABEAM_RATE_V1 {\"speed_bps\":-1}", "DATABEAM_PREPARE_V1 invalid"] {
        super::parse_croc_output(line, &tx, &cancel, false);
    }
    assert!(rx.try_recv().is_err());
    super::parse_croc_output("DATABEAM_TRANSFER_V1 {\"done\":250,\"total\":400,\"speed_bps\":50,\"files_done\":1,\"files_total\":3}", &tx, &cancel, false);
    assert!(matches!(rx.try_recv().unwrap(), super::TransferMsg::CrocProgress(progress) if progress.done == 250 && progress.total == 400 && progress.files_done == 1));
    super::parse_croc_output("DATABEAM_TRANSFER_V1 {\"done\":401,\"total\":400,\"speed_bps\":50,\"files_done\":1,\"files_total\":3}", &tx, &cancel, false);
    assert!(rx.try_recv().is_err());
}

#[test]
fn croc_structured_preparation_requires_explicit_ready_event() {
    let mut output = super::CrocAttemptOutput::default();
    output.observe("DATABEAM_PREPARE_V1 {\"done\":0,\"total\":524288,\"speed_bps\":0}", false);
    for line in [
        "Sending 0 files (0 B)",
        "Sending 2 files (524 kB)",
        "DATABEAM_PREPARE_V1 {\"done\":524288,\"total\":524288,\"speed_bps\":1000}",
    ] {
        output.observe(line, false);
        assert!(!output.preparation_ready(line, true));
    }
    assert!(output.preparation_ready("DATABEAM_PREPARED_V1", true));
    let legacy = super::CrocAttemptOutput::default();
    assert!(legacy.preparation_ready("Sending 2 files (524 kB)", true));
    assert!(!legacy.preparation_ready("Sending 2 files (524 kB)", false));
}

#[test]
fn croc_preparation_summary_requires_final_newline_not_count_redraws() {
    use std::sync::{atomic::AtomicBool, Arc, Mutex};
    let (tx, _rx) = std::sync::mpsc::channel();
    let summaries = Arc::new(Mutex::new(Vec::new()));
    let captured = summaries.clone();
    super::read_lines_cr_aware(
        std::io::Cursor::new(b"Sending 688 files (26.8 GB)\rSending 690 files (26.8 GB)\rSending 691 files and 15 folders (26.8 GB)\r\nSending 'one file.bin' (42 B)\n".to_vec()),
        tx, move |line, newline, _, _| {
            if newline && super::croc_preparation_summary(line) {
                captured.lock().unwrap().push(line.to_string());
            }
        }, Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(
        *summaries.lock().unwrap(),
        [
            "Sending 691 files and 15 folders (26.8 GB)",
            "Sending 'one file.bin' (42 B)"
        ]
    );
    for summary in [
        "Sending 'one file.bin' (42 B)",
        "Sending 0 files and 1 folders (0 B)",
        "Sending text (1.0 kB)",
    ] {
        assert!(super::croc_preparation_summary(summary));
    }
    for status in [
        "Sending (->192.168.1.1:9009)",
        "Hashing big.bin 75% |████  | (3/4 GB)",
        "Sending 1 files (NaN GB)",
    ] {
        assert!(!super::croc_preparation_summary(status));
    }
}

const RELAY_CONNECT_ERROR: &str = "could not connect to 3.getcroc.com:9009: dial tcp 165.227.90.189:9009: i/o timeout";

#[test]
fn configured_croc_relay_keeps_the_endpoint_and_code_on_failure() {
    let endpoint = "3.getcroc.com:9009";
    let (rx, _) = super::spawn_prepared_croc_transfer(
        super::CrocSpawnConfig {
            initial_code: Some("original-code".into()),
            announce_code: true,
            configured_relay: Some(endpoint.into()),
            ..Default::default()
        },
        move |_, _| Ok(move |code: Option<&str>, relay: Option<&str>| {
            assert_eq!(code, Some("original-code"));
            assert_eq!(relay, Some(endpoint));
            let command = super::test_croc_cmd("croc", code, relay);
            let args: Vec<_> = command.get_args().collect();
            assert!(args.windows(2).any(|pair| pair == ["--relay", endpoint]));
            fake_croc(&[RELAY_CONNECT_ERROR], 1)
        }),
        |_| panic!("must not replace the configured relay"),
        |_| panic!("must not probe the public pool for a configured relay"),
        None,
    );
    assert!(matches!(
        croc_terminal_message(rx),
        super::TransferMsg::Error(error) if error.contains("i/o timeout")
    ));
}

#[test]
fn croc_relay_recovery_replaces_sender_code_and_retries_once() {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(
        Some("custom-failed-code".into()), true,
        move |code, _| {
            let mut calls = observed.lock().unwrap(); calls.push(code.unwrap().to_string());
            if calls.len() == 1 { fake_croc(&[RELAY_CONNECT_ERROR], 1) }
            else { assert_eq!(super::croc_relay_for_code(code.unwrap()), "1.getcroc.com:9009"); fake_croc(&["DATABEAM_PREPARED_V1"], 0) }
        }, |_| None, |_| vec!["1.getcroc.com:9009".to_string()],
    );
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    assert!(matches!(terminal, super::TransferMsg::Completed));
    let mut checking = false;
    let mut replacement = None;
    let mut announced = None;
    for msg in events {
        match msg {
            super::TransferMsg::CrocRelayStatus { message, replacement: next, .. } => {
                checking |= message.contains("Auto troubleshooting");
                if next.is_some() { replacement = next; }
            }
            super::TransferMsg::Code(code) => announced = Some(code),
            _ => {}
        }
    }
    assert!(checking); assert_eq!(replacement, announced); assert_ne!(replacement.as_deref(), Some("custom-failed-code"));
    assert_eq!(calls.lock().unwrap().len(), 2);
}

#[test]
fn croc_unreachable_relays_prompt_sendme_without_retrying() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = calls.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(Some("failed-code".into()), true,
        move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None, |_| vec![]);
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    assert!(matches!(terminal, super::TransferMsg::Error(error) if error.contains("Use Sendme")));
    let suggest = events.iter().any(|msg| match msg {
        super::TransferMsg::CrocRelayStatus { suggest_sendme, replacement, .. } => {
            assert!(replacement.is_none());
            *suggest_sendme
        }
        _ => false,
    });
    assert!(suggest); assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn croc_receiver_never_invents_a_replacement_secret() {
    let (rx, _) = super::spawn_croc_transfer_with_probe(Some("sender-owned-code".into()), false,
        |code, _| { assert_eq!(code, Some("sender-owned-code")); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None, |_| vec!["1.getcroc.com:9009".to_string()]);
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    assert!(matches!(terminal, super::TransferMsg::Error(error) if error.contains("Ask the sender")));
    for msg in events {
        match msg {
            super::TransferMsg::CrocRelayStatus { replacement, .. } => assert!(replacement.is_none()),
            super::TransferMsg::Code(_) => panic!("receiver changed the secret"),
            _ => {}
        }
    }
}

#[test]
fn croc_relay_recovery_does_not_replay_payload_or_authentication_errors() {
    for lines in [vec!["Sending (127.0.0.1->192.0.2.1)", RELAY_CONNECT_ERROR], vec!["error: incorrect passphrase"], vec!["error: room not found"], vec!["decompress data: corrupt input"]] {
        let (rx, _) = super::spawn_croc_transfer_with_probe(Some("original-code".into()), true,
            move |_, _| fake_croc(&lines, 1), |_| None, |_| panic!("must not probe/replay this failure"));
        assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(_)));
    }
}

#[test]
fn croc_relay_replacement_is_bounded_even_if_next_attempt_fails() {
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = attempts.clone();
    let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let checks = probes.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(Some("failed-code".into()), true,
        move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None,
        move |_| { checks.fetch_add(1, Ordering::Relaxed); vec!["1.getcroc.com:9009".to_string()] });
    assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(_)));
    assert_eq!(attempts.load(Ordering::Relaxed), 2); assert_eq!(probes.load(Ordering::Relaxed), 1);
}

#[test]
fn croc_relay_admission_rejected_triggers_esm_replacement_and_avoids_retrying_same_relay() {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let initial_code = "custom-failed-code-esm".to_string();
    let primary = super::croc_relay_for_code(&initial_code);
    let alternate = super::public_croc_relays()
        .into_iter()
        .find(|relay| *relay != primary)
        .unwrap();
    let alt_for_probe = alternate.clone();
    let alt_for_assert = alternate.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(
        Some(initial_code.clone()),
        true,
        move |code, _| {
            let mut calls = observed.lock().unwrap();
            calls.push(code.unwrap().to_string());
            if calls.len() == 1 {
                fake_croc(
                    &["relay connection failed: could not connect to relay.crocapp.dev:9009: relay admission rejected"],
                    1,
                )
            } else {
                assert!(code.unwrap().ends_with("-esm"));
                assert_eq!(super::croc_relay_for_code(code.unwrap()), alt_for_assert);
                fake_croc(&["DATABEAM_PREPARED_V1"], 0)
            }
        },
        |_| None,
        move |_| vec![primary.clone(), alt_for_probe.clone()],
    );
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    assert!(matches!(terminal, super::TransferMsg::Completed));
    let replacement = events.into_iter().rev().find_map(|msg| match msg {
        super::TransferMsg::CrocRelayStatus { replacement: next, .. } if next.is_some() => next,
        _ => None,
    });
    assert!(replacement.is_some());
    assert_eq!(calls.lock().unwrap().len(), 2);

    // If only the rejecting relay responds to TCP probes, do not loop back to the same rejecting relay.
    let single_code = "failed-code".to_string();
    let only_primary = super::croc_relay_for_code(&single_code);
    let only_primary_probe = only_primary.clone();
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = attempts.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(
        Some(single_code),
        true,
        move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            fake_croc(&["relay connection failed: could not connect to 3.getcroc.com:9009: relay admission rejected"], 1)
        },
        |_| None,
        move |_| vec![only_primary_probe.clone()],
    );
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    assert!(matches!(terminal, super::TransferMsg::Error(error) if error.contains("relay admission rejected")));
    let suggested = events.iter().any(|msg| match msg {
        super::TransferMsg::CrocRelayStatus { suggest_sendme, replacement, .. } => {
            assert!(replacement.is_none());
            *suggest_sendme
        }
        _ => false,
    });
    assert!(suggested);
    assert_eq!(attempts.load(Ordering::Relaxed), 1);
}

#[test]
fn croc_receive_mismatch_triggers_early_refresh_and_tries_new_relay_once() {
    let code = "early-refresh-code-test".to_string();
    let initial_candidates = crate::croc_relays::current_pool().receive_candidates(&code);
    let calls = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
    let observed = calls.clone();
    let refresh_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let refreshes = refresh_count.clone();

    let (rx, _) = super::spawn_prepared_croc_transfer(
        super::CrocSpawnConfig {
            initial_code: Some(code),
            ..Default::default()
        },
        move |_, _| {
            let observed = observed.clone();
            Ok(move |_: Option<&str>, relay: Option<&str>| {
                let mut list = observed.lock().unwrap();
                list.push(relay.map(str::to_owned));
                if list.len() == 1 {
                    fake_croc(&["error: room not found"], 1)
                } else {
                    fake_croc(&["authenticating code...", "Receiving (<-203.0.113.7)"], 0)
                }
            })
        },
        |endpoint| Some(format!("resolved-{endpoint}")),
        |_| panic!("mismatch must not trigger health probe"),
        Some(Box::new(move |_| {
            refreshes.fetch_add(1, Ordering::Relaxed);
            let mut grown = initial_candidates.clone();
            grown.insert(0, "7.example.org:9009".to_string());
            Some(grown)
        })),
    );
    let (events, terminal) = recv_croc_events_until_terminal(rx, Duration::from_secs(15));
    let completed = matches!(terminal, super::TransferMsg::Completed);
    let saw_notice = events.iter().any(|msg| matches!(
        msg,
        super::TransferMsg::Output(line)
            if line.contains("Updated public relay directory; checking relay 7.example.org:9009")
    ));
    assert!(completed && saw_notice);
    assert_eq!(refresh_count.load(Ordering::Relaxed), 1);
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        &[None, Some("resolved-7.example.org:9009".to_string())]
    );

    // Sender or custom relay failures must not invoke early public-pool refresh.
    let custom_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let custom_ref = custom_calls.clone();
    let (rx2, _) = super::spawn_prepared_croc_transfer(
        super::CrocSpawnConfig {
            initial_code: Some("custom-code".to_string()),
            configured_relay: Some("my.relay:9009".to_string()),
            ..Default::default()
        },
        |_, _| Ok(|_: Option<&str>, _: Option<&str>| fake_croc(&["error: room not found"], 1)),
        |_| None,
        |_| Vec::new(),
        Some(Box::new(move |_| {
            custom_ref.fetch_add(1, Ordering::Relaxed);
            None
        })),
    );
    assert!(matches!(croc_terminal_message(rx2), super::TransferMsg::Error(e) if e.contains("room not found")));
    assert_eq!(custom_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn croc_cancel_during_relay_checks_never_starts_a_new_attempt() {
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0)); let count = attempts.clone();
    let (rx, _) = super::spawn_croc_transfer_with_probe(Some("original-code".into()), true,
        move |_, _| { count.fetch_add(1, Ordering::Relaxed); fake_croc(&[RELAY_CONNECT_ERROR], 1) }, |_| None,
        |cancel| { cancel.store(true, Ordering::Relaxed); vec!["1.getcroc.com:9009".to_string()] });
    assert!(matches!(croc_terminal_message(rx), super::TransferMsg::Error(error) if error == "Transfer cancelled"));
    assert_eq!(attempts.load(Ordering::Relaxed), 1);
}

#[test]
fn croc_dns_recovery_preserves_generated_code_and_only_retries_once() {
    use std::sync::{Arc, Mutex};
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let (rx, handle) = super::spawn_croc_transfer(
        None,
        true,
        move |code, relay| {
            let mut calls = recorded.lock().unwrap();
            calls.push((code.map(str::to_owned), relay.map(str::to_owned)));
            if calls.len() == 1 {
                fake_croc(
                    &[
                        "croc birch-coral-otter (code copied to clipboard)",
                        CROC_DNS_ERROR,
                    ],
                    1,
                )
            } else {
                fake_croc(&[CROC_DNS_ERROR], 1)
            }
        },
        |endpoint| {
            assert_eq!(endpoint, "1.getcroc.com:9009");
            Some("127.0.0.2:9009".to_string())
        },
    );
    assert!(
        matches!(croc_terminal_message(rx), super::TransferMsg::Error(error) if error == CROC_DNS_ERROR)
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            (None, None),
            (
                Some("birch-coral-otter".to_string()),
                Some("127.0.0.2:9009".to_string())
            ),
        ]
    );
    assert!(handle.child_pid.lock().unwrap().is_none());
}

#[test]
fn croc_probe_failure_can_recover_then_use_the_same_code_for_dns_recovery() {
    use std::sync::{Arc, Mutex};
    let codes = Arc::new(Mutex::new(Vec::new()));
    let recorded = codes.clone();
    let (rx, _) = super::spawn_croc_transfer(
        None,
        true,
        move |code, relay| {
            let mut codes = recorded.lock().unwrap();
            codes.push(code.map(str::to_owned));
            match codes.len() {
                1 => fake_croc(&["no public relay available"], 1),
                2 => fake_croc(&[CROC_DNS_ERROR], 1),
                3 => {
                    assert_eq!(relay, Some("127.0.0.2:9009"));
                    fake_croc(&["sent"], 0)
                }
                _ => panic!("unbounded retry"),
            }
        },
        |_| Some("127.0.0.2:9009".to_string()),
    );
    assert!(matches!(
        croc_terminal_message(rx),
        super::TransferMsg::Completed
    ));
    let codes = codes.lock().unwrap();
    assert_eq!(codes[0], None);
    assert_croc_word_code(codes[1].as_deref().unwrap());
    assert_eq!(codes[1], codes[2]);
}

#[test]
fn croc_never_replays_compression_errors_or_a_started_payload() {
    for lines in [
        vec!["decompress data: flate: corrupt input before offset 6"],
        vec!["Receiving (<-142.132.189.179)", CROC_DNS_ERROR],
    ] {
        let (rx, _) = super::spawn_croc_transfer(
            Some("test-secret".to_string()),
            false,
            move |_, relay| {
                assert!(relay.is_none());
                fake_croc(&lines, 1)
            },
            |_| panic!("must not retry after payload begins or for compression errors"),
        );
        assert!(matches!(
            croc_terminal_message(rx),
            super::TransferMsg::Error(_)
        ));
    }
}

#[test]
#[ignore = "requires DATABEAM_CROC_TEST_BINARY; uses the configured croc relay"]
fn croc_real_text_and_file_round_trip() {
    use super::{croc_receive, CrocReceiveOptions, CrocSendOptions, TransferMsg};
    use std::time::{Duration, Instant};
    use super::CancelOnDrop;
    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
    let require_direct = std::env::var_os("DATABEAM_CROC_TEST_REQUIRE_DIRECT").is_some();
    let temp = tempfile::tempdir().unwrap();
    let text = "DataBeam live regression test — hello from croc";
    let random: Vec<u8> = (0..262144).map(|_| rand::random()).collect();
    let repeated = vec![b'x'; 262144];
    for (text_mode, receiver_first) in [(true, false), (true, true), (false, false), (false, true)] {
        let output = temp.path().join(format!("{}-{receiver_first}", if text_mode { "text" } else { "files" }));
        std::fs::create_dir(&output).unwrap();
        let source_a = temp.path().join("random.bin");
        let source_b = temp.path().join("compressed.txt");
        std::fs::write(&source_a, &random).unwrap();
        std::fs::write(&source_b, &repeated).unwrap();
        let code = super::random_croc_code();
        let opts = CrocSendOptions {
            paths: if text_mode {
                vec![]
            } else {
                vec![source_a, source_b]
            },
            custom_code: Some(code.clone()),
            text_mode,
            text_value: text_mode.then(|| text.to_string()),
            route_preference: Default::default(),
            ..Default::default()
        };
        let start_receiver = || croc_receive(
            CrocReceiveOptions { code: code.clone(), output_dir: Some(output.clone()), ..Default::default() }, &binary,
        );
        let waiting_receiver = if receiver_first {
            let receiver = start_receiver();
            // Leave time for the relay to deliver keepalives before the
            // sender joins: the timing missed by sender-first smoke tests.
            std::thread::sleep(Duration::from_secs(3));
            Some(receiver)
        } else { None };
        // Normally force relay coverage. Direct mode uses the production
        // sender unchanged and must prove a direct route on both peers.
        let sender_binary = binary.clone();
        let (sender, send_handle) = if require_direct {
            super::croc_send(opts, &binary)
        } else {
            super::spawn_croc_transfer(
                Some(code.clone()),
                true,
                move |code, relay| {
                    let mut cmd = super::test_croc_cmd(&sender_binary, code, relay);
                    // Croc 11.5.5 can also select Tailcat in auto mode;
                    // explicitly select relay for this relay-only trial.
                    cmd.args(["send", "--transport", "relay", "--no-local"]);
                    if let Some(text) = &opts.text_value {
                        cmd.arg("--text").arg(text);
                    } else {
                        cmd.arg("--").args(&opts.paths);
                    }
                    cmd
                },
                super::resolve_croc_relay,
            )
        };
        let (receiver, receive_handle) = waiting_receiver.unwrap_or_else(start_receiver);
        let send_handle = CancelOnDrop(send_handle);
        let receive_handle = CancelOnDrop(receive_handle);
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut sent = false;
        let mut received = false;
        let mut received_text = false;
        let mut announced_code = false;
        let mut prepared = 0;
        let expected_preparation = if text_mode { text.len() as u64 } else { (random.len() + repeated.len()) as u64 };
        let mut saw_live_rate = false;
        let mut routes = [None; 2];
        let mut error = None;
        while Instant::now() < deadline && error.is_none() && !(sent && received) {
            for (is_receiver, rx) in [(false, &sender), (true, &receiver)] {
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        TransferMsg::PreparationProgress(progress) if !is_receiver => {
                            assert_eq!(progress.total, expected_preparation);
                            assert!(progress.done >= prepared && progress.done <= progress.total);
                            prepared = progress.done;
                        }
                        TransferMsg::CrocRate(_) => saw_live_rate = true,
                        TransferMsg::Code(value) if !is_receiver => {
                            assert_eq!(prepared, expected_preparation, "code appeared before whole-selection preparation finished");
                            assert_eq!(value, code);
                            assert!(!sent, "code must reach the UI before completion");
                            announced_code = true;
                        }
                        TransferMsg::Completed if is_receiver => received = true,
                        TransferMsg::Completed => sent = true,
                        TransferMsg::Error(message) => error = Some(message),
                        TransferMsg::ReceivedText(text_value) if is_receiver => {
                            received_text = text_value == text;
                        }
                        TransferMsg::Output(line) => {
                            if let Some(route) = super::parse_croc_direction(&line) {
                                routes[is_receiver as usize] = Some(route);
                            }
                            eprintln!(
                                "{}: {line}",
                                if is_receiver { "receiver" } else { "sender" }
                            );
                            if is_receiver && line.contains(text) {
                                received_text = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_live_rate, "Croc did not report live-rate capability");
        send_handle.0.request_cancel();
        receive_handle.0.request_cancel();
        assert!(error.is_none(), "{error:?}");
        assert!(sent && received, "transfer timed out");
        assert!(announced_code, "sender did not publish the share code");
        let expected_route = if require_direct {
            super::CrocRoute::Direct
        } else {
            super::CrocRoute::Relay
        };
        assert_eq!(routes, [Some(expected_route); 2], "both peers must report the actual route");
        if text_mode {
            assert!(received_text, "text bytes did not arrive");
        } else {
            assert_eq!(std::fs::read(output.join("random.bin")).unwrap(), random);
            assert_eq!(
                std::fs::read(output.join("compressed.txt")).unwrap(),
                repeated
            );
        }
    }
}

#[test]
#[ignore = "requires DATABEAM_CROC_TEST_BINARY and a configured Croc relay"]
fn croc_real_overwrite_conflict_keeps_name_and_existing_file() {
    use super::*;
    use super::CancelOnDrop;
    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let name = "John's report copy.txt";
    let source = temp.path().join(name);
    let output = temp.path().join("received");
    fs::create_dir(&output).unwrap();
    fs::write(&source, b"new short payload").unwrap();
    let original = vec![b'o'; 4096];
    fs::write(output.join(name), &original).unwrap();
    let code = random_croc_code();
    let (receive_rx, receive_handle) = croc_receive(CrocReceiveOptions {
        code: code.clone(), output_dir: Some(output.clone()), ..Default::default()
    }, &binary);
    let _receiver = CancelOnDrop(receive_handle);
    let (_send_rx, send_handle) = croc_send(CrocSendOptions {
        paths: vec![source], custom_code: Some(code), text_mode: false, text_value: None,
        route_preference: CrocRoutePreference::Auto, ..Default::default()
    }, &binary);
    let _sender = CancelOnDrop(send_handle);
    let deadline = Instant::now() + Duration::from_secs(60);
    let error = loop {
        assert!(Instant::now() < deadline, "no real overwrite error");
        match receive_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(TransferMsg::Error(error)) => break error,
            Ok(TransferMsg::Completed) => panic!("collision was silently overwritten"),
            Ok(TransferMsg::Output(line)) => eprintln!("receiver: {line}"),
            _ => {}
        }
    };
    eprintln!("Real conflict result: {error}");
    assert!(error.starts_with("conflict-detected: "), "{error}");
    assert!(error.contains(name), "missing affected filename: {error}");
    let mut app = crate::DataBeamApp::default();
    app.selected_tool = crate::SelectedTool::Croc;
    app.view = crate::AppView::Receive;
    app.fail_transfer(error);
    assert!(matches!(app.transfer_state, crate::TransferState::Failed(ref message)
        if message.contains(name) && message.contains("Affected item:")));
    assert_eq!(fs::read(output.join(name)).unwrap(), original);
}

#[test]
#[ignore = "requires DATABEAM_CROC_TEST_BINARY and network access for real EasySendMe handoff"]
fn eazysendme_real_ticket_and_payload_round_trip() {
    use super::*;

    use super::CancelOnDrop;

    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("hybrid.bin");
    let bytes: Vec<u8> = (0..262144).map(|_| rand::random()).collect();
    fs::write(&source, &bytes).unwrap();
    let (share_rx, share_handle) = spawn_sendme_sender(SendmeSendOptions {
        paths: vec![source],
        one_shot: true,
        blob_dir: Some(temp.path().join("sender-cache")),
        ..Default::default()
    }, false, NativeRelayModeOption::Default);
    let _share_guard = CancelOnDrop(share_handle);
    let mut prepared_bytes = None;
    let ticket = loop {
        match share_rx
            .recv_timeout(Duration::from_secs(45))
            .expect("native share startup")
        {
            TransferMsg::PreparationProgress(progress) => {
                assert_eq!(progress.total, bytes.len() as u64);
                assert!(progress.done >= prepared_bytes.unwrap_or(0));
                prepared_bytes = Some(progress.done);
            }
            TransferMsg::Code(ticket) => {
                assert_eq!(
                    prepared_bytes,
                    Some(bytes.len() as u64),
                    "preparation must finish before publishing the ticket"
                );
                break ticket;
            }
            TransferMsg::Error(error) => panic!("native share failed: {error}"),
            _ => {}
        }
    };

    // Exercise the same receiver-first Croc text handoff used by the GUI.
    let code = random_croc_code();
    let (receive_rx, receive_handle) = croc_receive_ticket(
        CrocReceiveOptions { code: code.clone(), ..Default::default() },
        &binary,
    ).unwrap();
    let _receive_guard = CancelOnDrop(receive_handle);
    thread::sleep(Duration::from_secs(3));
    let (send_rx, send_handle) = croc_send(CrocSendOptions {
        paths: vec![], custom_code: Some(code), text_mode: true,
        text_value: Some(ticket.clone()),
        route_preference: CrocRoutePreference::Auto,
        ..Default::default()
    }, &binary);
    let _send_guard = CancelOnDrop(send_handle);
    let mut received_ticket = None;
    let (mut sent, mut received) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline && !(sent && received) {
        for (receiver, rx) in [(false, &send_rx), (true, &receive_rx)] {
            while let Ok(message) = rx.try_recv() {
                match message {
                    TransferMsg::Completed if receiver => received = true,
                    TransferMsg::Completed => sent = true,
                    TransferMsg::Error(error) => panic!("Croc ticket handoff failed: {error}"),
                    TransferMsg::ReceivedText(value) if receiver => {
                        received_ticket = Some(value);
                    }
                    TransferMsg::Output(line) if receiver => {
                        if let Some(value) = crate::normalize_sendme_ticket(&line) {
                            received_ticket = Some(value);
                        }
                    }
                    _ => {}
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(sent && received, "Croc ticket handoff timed out");
    assert_eq!(received_ticket.as_deref(), Some(ticket.as_str()));

    let output = temp.path().join("received");
    let (payload_rx, payload_handle) = sendme_receive(SendmeReceiveOptions {
        ticket: received_ticket.unwrap(), output_dir: Some(output.clone()),
        blob_dir: Some(temp.path().join("receiver-cache")), overwrite: false, verification_deadline: None,
        ..Default::default()
    }, "");
    let _payload_guard = CancelOnDrop(payload_handle);
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut completed = false;
    while Instant::now() < deadline && !completed {
        match payload_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(TransferMsg::Completed) => completed = true,
            Ok(TransferMsg::Error(error)) => {
                while let Ok(event) = share_rx.try_recv() { eprintln!("native sender: {event:?}"); }
                panic!("native receive failed: {error}");
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(completed, "native payload timed out");
    assert_eq!(fs::read(output.join("hybrid.bin_databeam/hybrid.bin")).unwrap(), bytes);
}

#[test]
fn sendme_stop_receiver_then_restart_sender_preserves_resume() {
    check_sendme_resume_after_receiver_stops(false, false);
}

#[test]
fn sendme_one_shot_receiver_can_resume_with_the_same_ticket_after_pause() {
    check_sendme_resume_after_receiver_stops(true, false);
}

#[test]
fn easy_sendme_receiver_can_resume_with_the_same_ticket_after_tray_exit() {
    check_sendme_resume_after_receiver_stops(true, true);
}

use super::CancelOnDrop as StopSendmeOnDrop;

#[test]
fn sendme_broadcast_remains_available_after_two_completed_downloads() {
    use super::*;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("broadcast.bin");
    let bytes = vec![0xb7; 512 * 1024];
    fs::write(&source, &bytes).unwrap();
    let (sender_rx, sender) = spawn_sendme_sender(SendmeSendOptions {
        paths: vec![source],
        one_shot: false,
        blob_dir: Some(temp.path().join("broadcast-sender")),
        ..Default::default()
    }, false, NativeRelayModeOption::Disabled);
    let _sender = StopSendmeOnDrop(sender);
    let ticket = wait_sendme_ticket(&sender_rx, Duration::from_secs(10), "start broadcast");
    while !matches!(sender_rx.recv_timeout(Duration::from_secs(5)).expect("broadcast waiting"), TransferMsg::WaitingForReceiver) {}
    for cycle in 1..=2 {
        let output = temp.path().join(format!("receive-{cycle}"));
        let (receiver_rx, receiver) = spawn_sendme_receiver(SendmeReceiveOptions {
            ticket: ticket.clone(),
            output_dir: Some(output.clone()),
            blob_dir: Some(temp.path().join(format!("receive-cache-{cycle}"))),
            overwrite: true,
            verification_deadline: None,
            ..Default::default()
        }, NativeRelayModeOption::Disabled);
        let _receiver = StopSendmeOnDrop(receiver);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match receiver_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("broadcast receive") {
                TransferMsg::Completed => break,
                TransferMsg::Error(error) | TransferMsg::SendmeSenderUnavailable(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert_eq!(fs::read(output.join("broadcast.bin_databeam/broadcast.bin")).unwrap(), bytes);
        let mut active = false;
        let mut completed = false;
        loop {
            match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("broadcast sender") {
                TransferMsg::SenderTransferActivity => active = true,
                TransferMsg::Output(line) if line == "finished sending to client" => completed = true,
                TransferMsg::WaitingForReceiver => break,
                TransferMsg::Error(error) => panic!("{error}"),
                TransferMsg::PeerDisconnected | TransferMsg::ReceiverDisconnected => panic!("broadcast stopped after download"),
                _ => {}
            }
        }
        assert!(active, "broadcast cycle {cycle} never became active");
        assert!(completed, "broadcast cycle {cycle} returned to waiting without confirming delivery");
    }
}

fn check_sendme_resume_after_receiver_stops(keep_sender: bool, tray_exit: bool) {
    use super::*;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("resume.bin");
    let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let mut file = fs::File::create(&source).unwrap();
    for _ in 0..256 { file.write_all(&chunk).unwrap(); }
    drop(file);
    let sender_options = || SendmeSendOptions {
        paths: vec![source.clone()], one_shot: true,
        blob_dir: Some(temp.path().join("sender-cache")),
        ..Default::default()
    };
    let receive_options = |ticket| SendmeReceiveOptions {
        ticket, output_dir: Some(temp.path().join("received")),
        blob_dir: Some(temp.path().join("receiver-cache")), overwrite: true, verification_deadline: None,
        ..Default::default()
    };
    let (sender_rx, sender) = spawn_sendme_sender(sender_options(), false, NativeRelayModeOption::Disabled);
    let sender = StopSendmeOnDrop(sender);
    let first_ticket = wait_sendme_ticket(&sender_rx, Duration::from_secs(45), "sender startup");
    let (receiver_rx, receiver) = spawn_sendme_receiver(receive_options(first_ticket.clone()), NativeRelayModeOption::Disabled);
    let mut receiving_app = crate::DataBeamApp::default();
    receiving_app.transfer_handle = Some(receiver);
    receiving_app.transfer_state = crate::TransferState::Running;
    receiving_app.selected_tool = if tray_exit { crate::SelectedTool::EazySendme } else { crate::SelectedTool::Sendme };
    receiving_app.view = crate::AppView::Receive;
    let deadline = Instant::now() + Duration::from_secs(45);
    let stopped_at = loop {
        assert!(Instant::now() < deadline, "no partial receive progress");
        match receiver_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(TransferMsg::Progress(progress)) if progress > 0.0 && progress < 1.0 => {
                if tray_exit {
                    receiving_app.apply_tray_action(&egui::Context::default(), crate::tray::TrayAction::Quit);
                } else {
                    receiving_app.cancel_transfer();
                }
                drop(receiving_app);
                break progress;
            }
            Ok(TransferMsg::Error(error)) => panic!("first receive: {error}"),
            Ok(TransferMsg::Completed) => panic!("test failed to interrupt a partial receive"),
            _ => {}
        }
    };
    wait_sendme_disconnect(&receiver_rx, Duration::from_secs(3), "receiver worker remained active after interruption");
    let cached = get_sendme_blob_directory_size(&first_ticket, Some(&temp.path().join("receiver-cache")));
    eprintln!("Stopped receiver at {stopped_at:.3}; cache contains {cached} bytes");
    assert!(cached > 0, "Stop discarded the partial receiver store");
    let (sender_rx, _sender, second_ticket) = if keep_sender {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(TransferMsg::ReceiverDisconnected) => break,
                Ok(TransferMsg::Error(error)) => panic!("sender stopped after disconnect: {error}"),
                Ok(TransferMsg::PeerDisconnected) => panic!("sender reported success after interruption"),
                Ok(_) => {},
                Err(error) => panic!("sender did not report receiver interruption: {error}"),
            }
        }
        (sender_rx, sender, first_ticket.clone())
    } else {
        sender.0.request_cancel();
        wait_sendme_disconnect(&sender_rx, Duration::from_secs(5), "sender worker did not stop");
        let (rx, sender) = spawn_sendme_sender(sender_options(), false, NativeRelayModeOption::Disabled);
        let ticket = wait_sendme_ticket(&rx, Duration::from_secs(45), "sender startup");
        (rx, StopSendmeOnDrop(sender), ticket)
    };
    assert_eq!(native_ticket_to_hex_hash(&first_ticket), native_ticket_to_hex_hash(&second_ticket), "same payload must keep the collection hash");
    let (receiver_rx, second_receiver) = spawn_sendme_receiver(receive_options(second_ticket), NativeRelayModeOption::Disabled);
    let _second_receiver = StopSendmeOnDrop(second_receiver);
    let resumed = wait_sendme_resume_completion(&receiver_rx, Duration::from_secs(60), "resumed receive");
    assert!(resumed.unwrap_or(0.0) > 0.0, "receiver restarted at zero despite {cached} cached bytes");
    let sender_baseline = sender_rx.try_iter().find_map(|event| match event {
        TransferMsg::SendmeSenderProgress { done, total, speed_bps } if done > 0 => Some((done, total, speed_bps)),
        _ => None,
    }).expect("no resumed sender progress");
    eprintln!("Resumed receiver at {:.6}; sender at {} / {} bytes, {} B/s", resumed.unwrap(), sender_baseline.0, sender_baseline.1, sender_baseline.2);
    assert!(sender_baseline.0 > 0 && sender_baseline.0 < sender_baseline.1);
    assert_eq!(sender_baseline.2, 0.0, "cached data must not count as new upload speed");
    let received = fs::read(temp.path().join("received/resume.bin_databeam/resume.bin")).unwrap();
    assert_eq!(received.len(), chunk.len() * 256);
    assert!(received.chunks(chunk.len()).all(|part| part == chunk.as_slice()));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match sender_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(TransferMsg::PeerDisconnected) => break,
            Ok(TransferMsg::ReceiverDisconnected) => panic!("sender reported a disconnect after successful resume"),
            Ok(TransferMsg::Error(error)) => panic!("sender failed after receiver saved files: {error}"),
            Ok(_) => {},
            Err(error) => panic!("sender did not confirm resumed transfer: {error}"),
        }
    }
}

#[test]
fn sendme_verification_timeout_preserves_partial_cache_and_can_resume_later() {
    use super::*;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("timeout-resume.bin");
    let chunk: Vec<u8> = (0..1024 * 1024).map(|i| (i % 241) as u8).collect();
    {
        let mut file = fs::File::create(&source).unwrap();
        for _ in 0..128 {
            file.write_all(&chunk).unwrap();
        }
    }
    let sender_cache = temp.path().join("sender-cache");
    let receiver_cache = temp.path().join("receiver-cache");
    let output = temp.path().join("received");

    let (sender_rx, sender) = spawn_sendme_sender(
        SendmeSendOptions {
            paths: vec![source.clone()],
            one_shot: true,
            blob_dir: Some(sender_cache.clone()),
            ..Default::default()
        },
        false,
        NativeRelayModeOption::Disabled,
    );
    let sender = StopSendmeOnDrop(sender);
    let first_ticket = wait_sendme_ticket(&sender_rx, Duration::from_secs(30), "sender startup");

    let (receiver_rx, receiver) = spawn_sendme_receiver(
        SendmeReceiveOptions {
            ticket: first_ticket.clone(),
            output_dir: Some(output.clone()),
            blob_dir: Some(receiver_cache.clone()),
            overwrite: true,
            verification_deadline: None,
            ..Default::default()
        },
        NativeRelayModeOption::Disabled,
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        match receiver_rx.recv_timeout(Duration::from_secs(1)) {
            Ok(TransferMsg::Progress(p)) if p > 0.0 && p < 1.0 => {
                receiver.request_cancel();
                break;
            }
            Ok(TransferMsg::Error(error)) => panic!("initial receive failed: {error}"),
            Ok(TransferMsg::Completed) => panic!("expected partial receive before cancel"),
            _ => {}
        }
    }
    wait_sendme_disconnect(&receiver_rx, Duration::from_secs(3), "receiver worker remained active");

    // Stop sender so resume hits the verification deadline against an offline endpoint.
    sender.0.request_cancel();
    wait_sendme_disconnect(&sender_rx, Duration::from_secs(5), "sender worker did not stop");
    drop(sender);

    fn partial_payload_bytes(root: &Path) -> u64 {
        fs::read_dir(root)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".sendme-recv-"))
            .map(|e| {
                fs::read_dir(e.path().join("data"))
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f.ok())
                    .filter_map(|f| f.metadata().ok().map(|m| m.len()))
                    .sum::<u64>()
            })
            .sum()
    }

    let cached_before = get_sendme_blob_directory_size(&first_ticket, Some(&receiver_cache));
    let payload_before = partial_payload_bytes(&receiver_cache);
    assert!(cached_before > 0 && payload_before > 0, "expected partial cache bytes before failed resume");

    let (timeout_rx, timeout_handle) = spawn_sendme_receiver(
        SendmeReceiveOptions {
            ticket: first_ticket.clone(),
            output_dir: Some(output.clone()),
            blob_dir: Some(receiver_cache.clone()),
            overwrite: true,
            verification_deadline: Some(Instant::now() + Duration::from_millis(600)),
            ..Default::default()
        },
        NativeRelayModeOption::Disabled,
    );
    let _timeout_guard = StopSendmeOnDrop(timeout_handle);
    let timeout_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_error = false;
    while Instant::now() < timeout_deadline {
        match timeout_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(TransferMsg::SendmeSenderUnavailable(_)) | Ok(TransferMsg::Error(_)) => {
                saw_error = true;
            }
            Ok(TransferMsg::Completed) => panic!("offline resume unexpectedly completed"),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    drop(_timeout_guard);
    assert!(saw_error, "offline resume did not report a verification timeout or unavailability");
    let cached_after = get_sendme_blob_directory_size(&first_ticket, Some(&receiver_cache));
    let payload_after = partial_payload_bytes(&receiver_cache);
    assert!(
        cached_after > 0 && payload_after >= payload_before,
        "failed resume shrank partial payload cache: payload_before={payload_before} payload_after={payload_after} total_before={cached_before} total_after={cached_after}"
    );

    // Restart sender and verify cached bytes still complete the transfer cleanly.
    let (sender2_rx, sender2) = spawn_sendme_sender(
        SendmeSendOptions {
            paths: vec![source],
            one_shot: true,
            blob_dir: Some(sender_cache),
            ..Default::default()
        },
        false,
        NativeRelayModeOption::Disabled,
    );
    let _sender2 = StopSendmeOnDrop(sender2);
    let second_ticket = wait_sendme_ticket(&sender2_rx, Duration::from_secs(30), "sender startup");
    let (resume_rx, resume_handle) = spawn_sendme_receiver(
        SendmeReceiveOptions {
            ticket: second_ticket,
            output_dir: Some(output.clone()),
            blob_dir: Some(receiver_cache),
            overwrite: true,
            verification_deadline: Some(Instant::now() + Duration::from_secs(20)),
            ..Default::default()
        },
        NativeRelayModeOption::Disabled,
    );
    let _resume = StopSendmeOnDrop(resume_handle);
    let first_progress = wait_sendme_resume_completion(&resume_rx, Duration::from_secs(45), "recovery after timeout");
    assert!(first_progress.unwrap_or(0.0) > 0.0);
    let received = fs::read(output.join("timeout-resume.bin_databeam/timeout-resume.bin")).unwrap();
    assert_eq!(received.len(), chunk.len() * 128);
}

#[test]
#[ignore = "manual croc web interop: DATABEAM_CROC_TEST_BINARY, DATABEAM_CROC_WEB_CODE, DATABEAM_CROC_WEB_MODE"]
fn croc_web_text_interop() {
    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
    let code = std::env::var("DATABEAM_CROC_WEB_CODE").unwrap();
    let mode = std::env::var("DATABEAM_CROC_WEB_MODE").unwrap();
    let file = std::env::var_os("DATABEAM_CROC_WEB_FILE").map(std::path::PathBuf::from);
    let text = "DataBeam croc regression test — text 2026-10-23";
    let output = tempfile::tempdir().unwrap();
    let (rx, handle) = if mode == "receive" {
        super::croc_receive(
            super::CrocReceiveOptions {
                code,
                output_dir: Some(output.path().to_owned()),
                ..Default::default()
            },
            &binary,
        )
    } else {
        assert_eq!(mode, "send");
        super::croc_send(
            super::CrocSendOptions {
                paths: file.clone().into_iter().collect(),
                custom_code: Some(code),
                text_mode: file.is_none(),
                text_value: file.is_none().then(|| text.to_owned()),
                route_preference: Default::default(),
                ..Default::default()
            },
            &binary,
        )
    };
    let mut received = false;
    let result = loop {
        match rx.recv_timeout(std::time::Duration::from_secs(60)) {
            Ok(super::TransferMsg::Output(line)) => {
                received |= line.contains(text);
                eprintln!("{line}");
            }
            Ok(super::TransferMsg::ReceivedText(value)) => {
                received = value == text;
            }
            Ok(super::TransferMsg::Completed) => break Ok(()),
            Ok(super::TransferMsg::Error(error)) => break Err(error),
            Ok(_) => {}
            Err(error) => break Err(error.to_string()),
        }
    };
    handle.request_cancel();
    result.unwrap();
    if mode == "receive" {
        if let Some(source) = file {
            assert_eq!(std::fs::read(output.path().join(source.file_name().unwrap())).unwrap(),
                std::fs::read(source).unwrap(), "web file bytes did not match");
        } else {
            assert!(received, "text did not arrive intact");
        }
    }
}

#[test]
fn croc_bundled_engine_extracts_and_reports_patched_version() {
    if super::CROC_GZ.is_empty() { return; } // unbundled development builds
    let temp = tempfile::tempdir().unwrap();
    let binary = temp.path().join(super::managed_binary_name(&super::Tool::Croc));
    super::restore_bundled_croc_to(&binary, super::CROC_GZ, super::CROC_BINARY_SHA256).unwrap();
    assert!(super::verify_croc_version(&super::croc_version_string(&binary.to_string_lossy()).unwrap(),
        super::SUPPORTED_CROC_VERSION).is_ok());
    assert!(super::verify_croc_version("croc version 11.2.5", super::SUPPORTED_CROC_VERSION).is_err());
    assert!(super::verify_croc_version("croc version 11.5.5", super::SUPPORTED_CROC_VERSION).is_err());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn croc_bundle_repairs_bad_cache_and_preserves_it_on_invalid_payload() {
    use std::io::Write;
    use sha2::{Digest, Sha256};
    let bytes = b"patched Croc fixture";
    let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    let gzip = encoder.finish().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let binary = temp.path().join("croc");
    std::fs::write(&binary, b"old unpatched copy").unwrap();
    super::restore_bundled_croc_to(&binary, &gzip, &hash).unwrap();
    assert_eq!(std::fs::read(&binary).unwrap(), bytes);
    assert!(super::restore_bundled_croc_to(&binary, &gzip, "wrong hash").is_err());
    assert_eq!(std::fs::read(&binary).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    assert!(super::restore_bundled_croc_to(&binary, &[], &hash).is_err());
}

#[test]
fn croc_prune_stale_cache_removes_old_versions_and_legacy_binary_only() {
    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path();
    let active_dir_name = super::active_croc_cache_dir_name();
    let active_dir = bin_dir.join(&active_dir_name);
    let old_dir_a = bin_dir.join("croc-11.2.5-x86_64");
    let old_dir_b = bin_dir.join("croc-11.5.5-x86_64");
    let sendme_dir = bin_dir.join("sendme-keep");
    fs::create_dir_all(&active_dir).unwrap();
    fs::create_dir_all(&old_dir_a).unwrap();
    fs::create_dir_all(&old_dir_b).unwrap();
    fs::create_dir_all(&sendme_dir).unwrap();
    let active_bin = active_dir.join(super::managed_binary_name(&super::Tool::Croc));
    let old_bin = old_dir_a.join(super::managed_binary_name(&super::Tool::Croc));
    let legacy_bin = bin_dir.join(super::managed_binary_name(&super::Tool::Croc));
    let unrelated_file = bin_dir.join("sendme.note");
    fs::write(&active_bin, b"current").unwrap();
    fs::write(&old_bin, b"stale").unwrap();
    fs::write(&legacy_bin, b"legacy").unwrap();
    fs::write(&unrelated_file, b"keep").unwrap();

    super::prune_stale_croc_cache(bin_dir, &active_dir_name);

    assert!(active_bin.is_file());
    assert!(!old_dir_a.exists());
    assert!(!old_dir_b.exists());
    assert!(!legacy_bin.exists());
    assert!(sendme_dir.is_dir());
    assert!(unrelated_file.is_file());
}

#[test]
fn croc_transfer_command_isolates_config_dir_from_user_home() {
    let cmd = super::test_croc_cmd("croc", Some("code-123"), None);
    let expected = super::croc_config_dir();
    let configured = cmd
        .get_envs()
        .find_map(|(k, v)| (k == std::ffi::OsStr::new("CROC_CONFIG_DIR")).then_some(v))
        .flatten()
        .expect("CROC_CONFIG_DIR must be explicitly set");
    assert_eq!(std::path::Path::new(configured), expected.as_path());
    assert!(expected.ends_with(std::path::Path::new("databeam").join("croc-config")));
    assert!(expected.is_dir());
}

#[test]
#[ignore = "requires DATABEAM_CROC_TEST_BINARY; uses the configured croc relay"]
fn croc_real_transfer_ignores_seeded_user_croc_config() {
    use super::{CrocReceiveOptions, CrocSendOptions, TransferMsg};
    use std::time::{Duration, Instant};
    use super::CancelOnDrop;
    let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").expect("explicit test binary");
    let temp = tempfile::tempdir().unwrap();
    let fake_home = temp.path().join("home");
    let fake_xdg = temp.path().join("xdg");
    for root in [fake_home.join(".config").join("croc"), fake_xdg.join("croc")] {
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("send.json"),
            r#"{"Quiet":true,"Ask":true,"OnlyLocal":true,"Transport":"tcp"}"#,
        )
        .unwrap();
        fs::write(
            root.join("receive.json"),
            r#"{"Stdout":true,"Quiet":true,"Ask":true,"Confirm":true,"OnlyLocal":true}"#,
        )
        .unwrap();
    }
    let source = temp.path().join("seeded-config-check.txt");
    let payload = b"DataBeam CROC_CONFIG_DIR isolation check";
    fs::write(&source, payload).unwrap();
    let output = temp.path().join("received");
    fs::create_dir_all(&output).unwrap();
    let code = super::random_croc_code();

    let sender_bin = binary.clone();
    let send_home = fake_home.clone();
    let send_xdg = fake_xdg.clone();
    let send_opts = CrocSendOptions {
        paths: vec![source.clone()],
        custom_code: Some(code.clone()),
        ..Default::default()
    };
    let (sender, send_handle) = super::spawn_croc_transfer(
        Some(code.clone()),
        true,
        move |code, relay| {
            let mut cmd = super::test_croc_cmd(&sender_bin, code, relay);
            cmd.env("HOME", &send_home)
                .env("USERPROFILE", &send_home)
                .env("XDG_CONFIG_HOME", &send_xdg);
            cmd.args(["send", "--transport", "relay", "--no-local", "--"])
                .args(&send_opts.paths);
            cmd
        },
        super::resolve_croc_relay,
    );

    let recv_bin = binary.clone();
    let recv_home = fake_home;
    let recv_xdg = fake_xdg;
    let recv_out = output.clone();
    let recv_opts = CrocReceiveOptions {
        code: code.clone(),
        output_dir: Some(recv_out.clone()),
        ..Default::default()
    };
    let (receiver, receive_handle) = super::spawn_croc_transfer(
        Some(recv_opts.code.clone()),
        false,
        move |code, relay| {
            let mut cmd = super::test_croc_cmd(&recv_bin, code, relay);
            cmd.env("HOME", &recv_home)
                .env("USERPROFILE", &recv_home)
                .env("XDG_CONFIG_HOME", &recv_xdg);
            cmd.arg("--out").arg(&recv_out);
            cmd
        },
        super::resolve_croc_relay,
    );
    let send_handle = CancelOnDrop(send_handle);
    let receive_handle = CancelOnDrop(receive_handle);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut sent = false;
    let mut received = false;
    let mut error = None;
    while Instant::now() < deadline && error.is_none() && !(sent && received) {
        for (is_receiver, rx) in [(false, &sender), (true, &receiver)] {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    TransferMsg::Completed if is_receiver => received = true,
                    TransferMsg::Completed => sent = true,
                    TransferMsg::Error(message) => error = Some(message),
                    _ => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    send_handle.0.request_cancel();
    receive_handle.0.request_cancel();
    assert!(error.is_none(), "{error:?}");
    assert!(sent && received, "seeded config interfered with transfer");
    assert_eq!(fs::read(output.join("seeded-config-check.txt")).unwrap(), payload);
}
use std::fs;

#[test]
fn sender_preparation_cancel_does_not_publish_ticket() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("payload");
    fs::create_dir(&source).unwrap();
    for index in 0..100 {
        fs::write(
            source.join(format!("file-{index}")),
            b"cancellation fixture",
        )
        .unwrap();
    }
    let cache = directory.path().join("cache");
    let (rx, handle) = super::spawn_sendme_sender(
        super::SendmeSendOptions {
            paths: vec![source],
            one_shot: true,
            blob_dir: Some(cache.clone()),
            ..Default::default()
        },
        false,
        super::NativeRelayModeOption::Default,
    );
    assert!(matches!(
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap(),
        super::TransferMsg::Started
    ));
    handle.request_cancel();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut cancelled = false;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(super::TransferMsg::Code(_)) => {
                panic!("cancelled preparation published a ticket")
            }
            Ok(super::TransferMsg::Error(message)) => {
                assert_eq!(message, "Transfer cancelled");
                cancelled = true;
            }
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(error) => {
                handle.request_cancel();
                panic!("cancelled preparation worker did not stop: {error}");
            }
        }
    }
    assert!(cancelled);
    let base = super::sender_blob_base_dir(Some(&cache)).unwrap();
    if base.exists() {
        assert_eq!(
            fs::read_dir(base).unwrap().count(),
            0,
            "preparation cache leaked"
        );
    }
}

#[test]
fn sender_preparation_scan_checks_cancel_before_reading_paths() {
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let error =
        super::derive_payload_root_name(&[std::path::PathBuf::from("missing")], &cancel)
            .unwrap_err();
    assert_eq!(error, "Transfer cancelled");
}

#[test]
fn cleanup_removes_only_sendme_send_dirs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path();

    let sendme_a = base.join(".sendme-send-a");
    let sendme_b = base.join(".sendme-send-b");
    let keep_dir = base.join("keep-dir");
    let keep_file = base.join(".sendme-recv-a");

    fs::create_dir_all(&sendme_a).expect("mkdir sendme a");
    fs::create_dir_all(&sendme_b).expect("mkdir sendme b");
    fs::create_dir_all(&keep_dir).expect("mkdir keep dir");
    fs::write(&keep_file, b"keep").expect("write keep file");

    cleanup_sendme_send_dirs(base);

    assert!(!sendme_a.exists());
    assert!(!sendme_b.exists());
    assert!(keep_dir.exists());
    assert!(keep_file.exists());
}

#[test]
fn managed_croc_path_roundtrip() {
    use super::{is_managed_croc_binary, managed_binary_path, Tool};

    // Whatever the platform cache dir is, the managed path must
    // recognize itself and reject foreign locations.
    let managed = managed_binary_path(&Tool::Croc)
        .to_string_lossy()
        .to_string();
    assert!(is_managed_croc_binary(&managed));
    assert!(!is_managed_croc_binary("/usr/local/bin/croc"));
    assert!(!is_managed_croc_binary(""));
}

#[test]
fn croc_update_check_output_parses() {
    use super::{parse_croc_update_check_output, CrocUpdateCheck};
    assert!(matches!(
        parse_croc_update_check_output("croc v11.5.0 is up to date.\n"),
        CrocUpdateCheck::UpToDate { .. }
    ));
    match parse_croc_update_check_output("croc v11.5.0 is available (current: v11.2.5).\n") {
        CrocUpdateCheck::Available { current, latest, .. } => {
            assert_eq!(current, "v11.2.5");
            assert_eq!(latest, "v11.5.0");
        }
        other => panic!("expected Available, got {other:?}"),
    }
    // Legacy binary without the update subcommand surfaces a receive-code
    // prompt instead of update output.
    assert!(matches!(
        parse_croc_update_check_output("Enter receive code: could not read receive code: EOF"),
        CrocUpdateCheck::Unsupported { .. }
    ));
    // Package-managed installs print guidance instead of self-updating.
    assert!(matches!(
        parse_croc_update_check_output(
            "croc v11.5.0 is available (current: v11.2.5).\nUpgrade with Scoop: scoop update croc"
        ),
        CrocUpdateCheck::NotWritable { .. }
    ));
    // Unrecognized output stays Unknown (retried later, never acted on).
    assert!(matches!(
        parse_croc_update_check_output("something unexpected"),
        CrocUpdateCheck::Unknown { .. }
    ));
}

#[test]
fn croc_update_apply_output_parses() {
    use super::parse_croc_update_apply_output;

    let ok = parse_croc_update_apply_output(
        "croc v11.5.0 is available (current: v11.2.5).\nUpdated croc from v11.2.5 to v11.5.0.\n",
    );
    assert!(ok.updated);
    assert_eq!(ok.new_version.as_deref(), Some("v11.5.0"));

    let cancelled =
        parse_croc_update_apply_output("croc v11.5.0 is available (current: v11.2.5).\nUpdate cancelled.\n");
    assert!(!cancelled.updated);

    let up_to_date = parse_croc_update_apply_output("croc v11.5.0 is up to date.\n");
    assert!(!up_to_date.updated);
    assert!(up_to_date.already_up_to_date);

    // Live Windows refusal: self-update can never apply in place.
    let refused = parse_croc_update_apply_output(
        "croc v11.5.1 is available (current: v11.5.0).\nThis platform cannot safely replace the running executable in place.\n",
    );
    assert!(!refused.updated);
    assert!(!refused.already_up_to_date);
    assert!(refused.needs_redownload);

    // Unix refusal without official-installer registration.
    let unregistered = parse_croc_update_apply_output(
        "This installation is not registered as an official standalone install.\n",
    );
    assert!(!unregistered.updated);
    assert!(unregistered.needs_redownload);
}

#[test]
fn standalone_refusal_with_installer_guidance_reaches_download_fallback() {
    for reason in [
        "This installation is not registered as an official standalone install.",
        "The official installer registration does not match the running executable.",
        "This platform cannot safely replace the running executable in place.",
    ] {
        let output = format!("croc v11.5.1 is available (current: v11.5.0).\n{reason}\nUpgrade with the official installer: curl https://getcroc.com | bash\n");
        let outcome = super::parse_croc_update_apply_output(&output);
        assert!(outcome.needs_redownload, "{output}");
        assert!(!outcome.not_writable, "{output}");
    }
    let package = super::parse_croc_update_apply_output(
        "The running croc command resolves through a symlink and will not be overwritten.\nUpgrade with Homebrew: brew upgrade croc"
    );
    assert!(package.not_writable);
    assert!(!package.needs_redownload);
}

#[test]
fn unchanged_installed_version_cannot_report_update_success() {
    assert!(super::verify_croc_version("croc version 11.5.0", "v11.5.1").is_err());
    assert!(super::verify_croc_version("croc version 11.5.1\n", "v11.5.1").is_ok());
    assert!(super::verify_croc_version("", "v11.5.1").is_err());
}

#[test]
fn managed_asset_digest_verification() {
    use sha2::{Digest, Sha256};
    let bytes = b"asset-bytes";
    let good: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    assert!(super::verify_asset_digest(bytes, Some(&format!("sha256:{good}"))).is_ok());
    assert!(super::verify_asset_digest(bytes, Some(&format!("sha256:{}", "0".repeat(64)))).is_err());
    assert!(super::verify_asset_digest(bytes, None).is_ok());
    assert!(super::verify_asset_digest(bytes, Some("md5:whatever")).is_ok());
}

#[test]
fn failed_managed_extraction_preserves_working_binary() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join(super::managed_binary_name(&super::Tool::Croc));
    std::fs::write(&binary, b"working binary").unwrap();
    assert!(super::stage_managed_binary(
        &super::Tool::Croc, "croc.zip", b"invalid archive", "v11.5.1", &binary
    ).is_err());
    assert_eq!(std::fs::read(&binary).unwrap(), b"working binary");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn staged_archive_replaces_binary_after_extraction() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let name = super::managed_binary_name(&super::Tool::Sendme);
    let binary = dir.path().join(&name);
    std::fs::write(&binary, b"previous binary").unwrap();
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive.start_file(&name, zip::write::FileOptions::default()).unwrap();
    archive.write_all(b"replacement binary").unwrap();
    let archive = archive.finish().unwrap().into_inner();
    super::stage_managed_binary(&super::Tool::Sendme, "sendme.zip", &archive, "v1.0.0", &binary).unwrap();
    assert_eq!(std::fs::read(&binary).unwrap(), b"replacement binary");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn croc_command_surfaces_nonzero_exit_status() {
    let error = super::run_croc_command("cmd.exe", &["/D", "/C", "echo network unavailable & exit /B 7"], None).unwrap_err();
    assert!(error.contains("network unavailable"), "{error}");
    assert!(error.contains("7"), "{error}");
}

#[test]
fn test_extract_croc_code_sender_shapes() {
    use super::extract_croc_code;

    // croc 11.5.0 generated/custom sender line (Eazy + Croc modes).
    assert_eq!(
        extract_croc_code("croc asdfasdf (code copied to clipboard)"),
        Some("asdfasdf".to_string())
    );
    assert_eq!(
        extract_croc_code("croc coach-wasp-quill (code copied to clipboard)"),
        Some("coach-wasp-quill".to_string())
    );
    for line in [
        "croc --relay 142.132.189.179:9009 lip-swab-jab (code copied to clipboard)",
        "croc --relay relay.example:9009 lip-swab-jab (code copied to clipboard)",
        "[Croc] croc --relay6 [::1]:9009 lip-swab-jab (code copied to clipboard)",
        "croc --relay 127.0.0.1:9009 --relay6 [::1]:9009 lip-swab-jab (code copied to clipboard)",
    ] {
        assert_eq!(extract_croc_code(line).as_deref(), Some("lip-swab-jab"), "{line}");
    }
    // Tolerate a log-level tag prefix.
    assert_eq!(
        extract_croc_code("[Croc] croc asdfasdf (code copied to clipboard)"),
        Some("asdfasdf".to_string())
    );
    // Legacy shapes keep working.
    assert_eq!(
        extract_croc_code("Code is: ocean-monkey-42"),
        Some("ocean-monkey-42".to_string())
    );
    assert_eq!(
        extract_croc_code("CROC_SECRET=\"asdfasdf\" croc"),
        Some("asdfasdf".to_string())
    );
    // Must not fire on subcommand echoes, progress, or links.
    assert_eq!(extract_croc_code("croc send file.txt"), None);
    assert_eq!(extract_croc_code("croc relay"), None);
    assert_eq!(extract_croc_code("croc --relay"), None);
    assert_eq!(extract_croc_code("croc --relay relay.example:9009"), None);
    assert_eq!(extract_croc_code("croc --relay relay.example:9009 send file.txt (example)"), None);
    assert_eq!(extract_croc_code("Sending (->192.168.1.60:56052)"), None);
    assert_eq!(
        extract_croc_code("Or open: https://getcroc.com/?code=asdfasdf"),
        None
    );
    assert_eq!(extract_croc_code("Sending 'text' (222 B)"), None);
    assert_eq!(extract_croc_code(""), None);
}

#[test]
fn croc_network_change_watch_fast_fails_only_stalled_relay_or_direct_payloads() {
    use super::{CrocRoute, CrocTransferWatch};
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let mut watch = CrocTransferWatch::new(true, 10);
    watch.observe_line("Sending (->1.getcroc.com:9009)", start);
    watch.observe_line("DATABEAM_ROUTE_V1 relay", start);
    watch.observe_line(
        r#"DATABEAM_TRANSFER_V1 {"done":1024,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
        start,
    );
    // No network change: slow transfer must never fast-fail even after 30s.
    assert!(!watch.poll_epoch(10, start + Duration::from_secs(30)));

    // Network changes at t=31s while progress is stalled.
    let changed = start + Duration::from_secs(31);
    assert!(!watch.poll_epoch(11, changed));
    // A buffered flush 150ms after the network change must NOT clear pending_change_at.
    watch.observe_line(
        r#"DATABEAM_TRANSFER_V1 {"done":1536,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
        changed + Duration::from_millis(150),
    );
    assert!(!watch.poll_epoch(11, changed + Duration::from_secs(4)));
    assert!(!watch.poll_epoch(11, changed + Duration::from_millis(5149)));
    assert!(watch.poll_epoch(11, changed + Duration::from_millis(5150)));

    // Sustained progress resuming >=2s after change clears the pending fast-fail.
    watch.observe_line(
        r#"DATABEAM_TRANSFER_V1 {"done":2048,"total":10240,"speed_bps":1024.0,"files_done":0,"files_total":1}"#,
        changed + Duration::from_secs(3),
    );
    assert!(!watch.poll_epoch(11, changed + Duration::from_secs(10)));

    // Receiver at 100% (all files done) enters verifying_or_saving protection before explicit SAVING line.
    let mut completed_rx = CrocTransferWatch::new(true, 1);
    completed_rx.observe_line("Receiving (<-1.getcroc.com:9009)", start);
    completed_rx.observe_line(
        r#"DATABEAM_TRANSFER_V1 {"done":10240,"total":10240,"speed_bps":1024.0,"files_done":1,"files_total":1}"#,
        start + Duration::from_secs(1),
    );
    assert!(!completed_rx.poll_epoch(2, start + Duration::from_secs(2)));
    assert!(!completed_rx.poll_epoch(2, start + Duration::from_secs(15)));

    // Active SAS/offer gate or verify phase suppresses fast-fail.
    assert!(!watch.poll_epoch(12, changed + Duration::from_secs(11)));
    watch.enter_gate();
    assert!(!watch.poll_epoch(12, changed + Duration::from_secs(20)));
    watch.exit_gate();
    watch.observe_line("DATABEAM_VERIFY_V1", changed + Duration::from_secs(21));
    assert!(!watch.poll_epoch(12, changed + Duration::from_secs(30)));

    // Direct LAN route is fast-failed too, whereas Tailcat (derp or %Tailscale direct) is excluded.
    let mut direct_lan = CrocTransferWatch::new(true, 1);
    direct_lan.observe_line("Receiving (192.168.1.50:9009<-192.168.1.10)", start);
    assert_eq!(direct_lan.route, Some(CrocRoute::Direct));
    assert!(!direct_lan.tailcat_active);
    assert!(!direct_lan.poll_epoch(2, start + Duration::from_secs(1)));
    assert!(direct_lan.poll_epoch(2, start + Duration::from_secs(6)));

    let mut tailcat_derp = CrocTransferWatch::new(true, 1);
    tailcat_derp.observe_line("DATABEAM_ROUTE_V1 derp", start);
    tailcat_derp.observe_line("Receiving (->10.0.0.1)", start);
    assert!(!tailcat_derp.poll_epoch(2, start + Duration::from_secs(1)));
    assert!(!tailcat_derp.poll_epoch(2, start + Duration::from_secs(20)));

    let mut tailcat_direct = CrocTransferWatch::new(true, 1);
    tailcat_direct.observe_line("Sending (10.0.0.2->169.254.83.107%Tailscale)", start);
    assert!(!tailcat_direct.poll_epoch(2, start + Duration::from_secs(1)));
    assert!(!tailcat_direct.poll_epoch(2, start + Duration::from_secs(20)));
}

#[test]
fn croc_route_preference_file_arguments_cover_all_four_modes() {
    use super::CrocRoutePreference;
    assert_eq!(CrocRoutePreference::Auto.file_arguments(), &[] as &[&str]);
    assert_eq!(
        CrocRoutePreference::PreferDirect.file_arguments(),
        &["--transport", "auto", "--prefer-direct"]
    );
    assert_eq!(
        CrocRoutePreference::PreferRelayKeepLan.file_arguments(),
        &["--transport", "relay"]
    );
    assert_eq!(
        CrocRoutePreference::AlwaysRelay.file_arguments(),
        &["--transport", "relay", "--no-local"]
    );
}

#[test]
fn croc_route_event_is_separate_from_payload_start() {
    use super::{parse_croc_direction, parse_croc_route_event, CrocRoute};
    let line = "\u{1b}[32mDATABEAM_ROUTE_V1 direct\u{1b}[0m";
    assert_eq!(parse_croc_route_event(line), Some(CrocRoute::Direct));
    assert_eq!(parse_croc_direction(line), None);
    assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 derp"), Some(CrocRoute::Derp));
    assert_eq!(CrocRoute::Derp.label(), "via DERP relay");
    assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 relay"), Some(CrocRoute::Relay));
    assert_eq!(CrocRoute::Relay.label(), "via relay");
    assert_eq!(parse_croc_route_event("DATABEAM_ROUTE_V1 direct relay"), None);
}

#[test]
fn test_parse_croc_direction_shapes() {
    use super::{parse_croc_direction, CrocRoute};

    // Relay shape: arrow first (upstream `!peerToPeer || local == ""`).
    assert_eq!(
        parse_croc_direction("Sending (->203.0.113.7)"),
        Some(CrocRoute::Relay)
    );
    assert_eq!(
        parse_croc_direction("Receiving (<-203.0.113.7)"),
        Some(CrocRoute::Relay)
    );
    // Direct shape: local->peer pair (LAN or Tailcat-direct — the
    // format does not split those, so neither do we).
    assert_eq!(
        parse_croc_direction("Sending (10.0.0.2->169.254.83.107%Tailscale)"),
        Some(CrocRoute::Direct)
    );
    assert_eq!(
        parse_croc_direction("Receiving (10.0.0.2<-169.254.83.107)"),
        Some(CrocRoute::Direct)
    );
    // Case-insensitive, like the rest of the log parsing.
    assert_eq!(
        parse_croc_direction("SENDING (10.0.0.2->169.254.83.107)"),
        Some(CrocRoute::Direct)
    );
    // File announcements share the prefix but quote the name.
    assert_eq!(parse_croc_direction("Sending 'payload.bin' (1.0 MB)"), None);
    assert_eq!(parse_croc_direction("Sending 'text' (222 B)"), None);
    // Inventory lines, progress, errors, and blanks stay silent.
    assert_eq!(parse_croc_direction("Sending 0 files (1.0 MB)"), None);
    assert_eq!(
        parse_croc_direction("Sending (->192.168.1.60:56052)"),
        Some(CrocRoute::Relay)
    );
    assert_eq!(parse_croc_direction("relay connection failed: nope"), None);
    assert_eq!(parse_croc_direction(""), None);
}

#[test]
fn sendme_storage_check_recommends_croc_only_when_1x_fits() {
    use super::evaluate_sendme_storage;

    let size = 100 * 1024 * 1024;
    // Zero-copy same volume needs 1x (100 MB). With 150 MB free -> passes!
    evaluate_sendme_storage(true, true, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 0).unwrap();

    // Zero-copy same volume with < 1x (50 MB): fails without recommending Croc.
    let err = evaluate_sendme_storage(true, true, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 0).unwrap_err();
    assert!(!err.recommend_croc, "{}", err.message);

    // Zero-copy resuming with 60 MB cached only needs 40 MB -> passes with 50 MB free.
    evaluate_sendme_storage(true, true, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 60 * 1024 * 1024).unwrap();

    // Copy mode on same volume needs 2x (200 MB). With 150 MB free, 1x fits -> recommend Croc.
    let err = evaluate_sendme_storage(true, false, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 0).unwrap_err();
    assert!(err.recommend_croc, "{}", err.message);
    assert!(err.message.contains("Croc"), "{}", err.message);

    // Copy mode under 1x (50 MB): neither fits -> do not recommend Croc.
    let err = evaluate_sendme_storage(true, false, 50 * 1024 * 1024, 50 * 1024 * 1024, size, 0).unwrap_err();
    assert!(!err.recommend_croc, "{}", err.message);

    // Copy mode resuming with 60 MB cached needs 40 MB + 100 MB = 140 MB -> passes with 150 MB free.
    evaluate_sendme_storage(true, false, 150 * 1024 * 1024, 150 * 1024 * 1024, size, 60 * 1024 * 1024).unwrap();

    // Separate drives: blob drive short (20 MB < 100 MB) while output drive has 1x (120 MB) -> recommend Croc.
    let err = evaluate_sendme_storage(false, false, 20 * 1024 * 1024, 120 * 1024 * 1024, size, 0).unwrap_err();
    assert!(err.recommend_croc, "{}", err.message);

    let err = evaluate_sendme_storage(false, false, 120 * 1024 * 1024, 20 * 1024 * 1024, size, 0).unwrap_err();
    assert!(!err.recommend_croc, "{}", err.message);
    assert!(err.message.contains("save folder"), "{}", err.message);
}

#[test]
fn sender_cycle_reset_clears_progress_throttle_for_immediate_resumed_baseline() {
    let mut cycle = super::SenderCycleState::default();
    cycle.activity_emitted = true;
    cycle.progress_max = 0.016;
    cycle.last_progress_emit = Some(std::time::Instant::now());
    cycle.last_logged_done = 5_000_000;
    cycle.last_seen_total = 256 * 1024 * 1024;
    cycle.last_seen_speed_bps = 40_000_000.0;

    // Without reset, an immediate update < 90 ms later is throttled.
    assert!(!cycle.should_emit_progress(0.02));

    cycle.reset();
    assert!(!cycle.activity_emitted);
    assert!(cycle.last_progress_emit.is_none());
    assert_eq!(cycle.progress_max, 0.0);
    // Zero baseline still waits for non-zero progress, while non-zero cached baseline emits immediately.
    assert!(!cycle.should_emit_progress(0.0));
    assert!(cycle.should_emit_progress(0.016));
}

#[test]
fn sender_route_tracker_handles_teardown_switches_and_broadcast_mix() {
    use std::sync::mpsc;
    use super::{
        NativeSendmeEmitter, NativeSendmeEvent, NativeSendmeEventEmitter, SendmeRoute,
        SenderRouteTracker,
    };

    let (tx, rx) = mpsc::channel();
    let emitter = NativeSendmeEmitter::new(tx);
    for (conn, route) in [
        ("1", "unknown"),
        ("1", "direct"),
        ("1", "unknown"),
        ("1", "closed"),
        ("2", "relay"),
        ("3", "direct"),
        ("2", "closed"),
        ("3", "closed"),
    ] {
        let payload = serde_json::json!({ "connection": conn, "route": route }).to_string();
        emitter.emit_event_with_payload("send-route", &payload).unwrap();
    }
    drop(emitter);

    let mut tracker = SenderRouteTracker::default();
    let mut observed = Vec::new();
    for event in rx {
        if let NativeSendmeEvent::SendRoute(route_evt) = event {
            if let Some(route) = tracker.update(route_evt) {
                observed.push(route);
            }
        }
    }
    assert_eq!(
        observed,
        vec![
            SendmeRoute::Direct,
            SendmeRoute::Relay,
            SendmeRoute::DirectAndRelay,
            SendmeRoute::Direct,
        ]
    );

    tracker.reset();
    let next = tracker.update(super::NativeSenderRouteEvent {
        connection: "4".into(),
        route: super::NativeSenderRouteValue::Relay,
    });
    assert_eq!(next, Some(SendmeRoute::Relay));
}

#[test]
fn sendme_sender_reports_direct_route_on_loopback_one_shot() {
    use super::*;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("sender-route.bin");
    let bytes = vec![0x5a; 256 * 1024];
    fs::write(&source, &bytes).unwrap();
    let (sender_rx, sender) = spawn_sendme_sender(
        SendmeSendOptions {
            paths: vec![source],
            one_shot: true,
            blob_dir: Some(temp.path().join("sender-cache")),
            ..Default::default()
        },
        false,
        NativeRelayModeOption::Disabled,
    );
    let _sender = StopSendmeOnDrop(sender);
    let ticket = loop {
        match sender_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("sender ticket")
        {
            TransferMsg::Code(ticket) => break ticket,
            TransferMsg::Error(error) => panic!("{error}"),
            _ => {}
        }
    };

    let output = temp.path().join("received");
    let (receiver_rx, receiver) = spawn_sendme_receiver(
        SendmeReceiveOptions {
            ticket,
            output_dir: Some(output.clone()),
            blob_dir: Some(temp.path().join("receiver-cache")),
            overwrite: true,
            verification_deadline: None,
            ..Default::default()
        },
        NativeRelayModeOption::Disabled,
    );
    let _receiver = StopSendmeOnDrop(receiver);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match receiver_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("loopback receive")
        {
            TransferMsg::Completed => break,
            TransferMsg::Error(error) | TransferMsg::SendmeSenderUnavailable(error) => {
                panic!("{error}")
            }
            _ => {}
        }
    }
    assert_eq!(
        fs::read(output.join("sender-route.bin_databeam/sender-route.bin")).unwrap(),
        bytes
    );

    let mut sender_route = None;
    loop {
        match sender_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("loopback sender finish")
        {
            TransferMsg::SendmeRoute(route) => sender_route = route,
            TransferMsg::PeerDisconnected => break,
            TransferMsg::Error(error) => panic!("{error}"),
            _ => {}
        }
    }
    assert_eq!(sender_route, Some(SendmeRoute::Direct));
}

#[test]
fn croc_sas_event_and_resume_token_parse_and_refusal_skips_recovery() {
    use super::{
        is_sas_failure_line, parse_croc_sas_event, parse_croc_sas_resume_token,
        spawn_croc_transfer_with_probe, TransferMsg,
    };

    let line = "\u{1b}[32mDATABEAM_SAS_V1 {\"format\":\"eff-2\",\"session\":\"deadbeef\",\"words\":[\"anchor\",\"beacon\"]}\u{1b}[0m";
    assert_eq!(
        parse_croc_sas_event(line),
        Some((["anchor".into(), "beacon".into()], "deadbeef".into()))
    );
    assert_eq!(parse_croc_sas_event("DATABEAM_SAS_V1 {\"words\":[\"\",\"b\"]}"), None);

    let token_hex = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    assert_eq!(
        parse_croc_sas_resume_token(&format!("DATABEAM_SAS_RESUME_TOKEN_V1 {token_hex}")),
        Some(token_hex.to_string())
    );
    assert_eq!(parse_croc_sas_resume_token("DATABEAM_SAS_RESUME_TOKEN_V1 tooshort"), None);

    assert!(is_sas_failure_line("SAS verification refused"));
    assert!(is_sas_failure_line("peer refused SAS verification"));
    assert!(is_sas_failure_line("SAS commitment mismatch"));
    assert!(!is_sas_failure_line("could not connect to 1.getcroc.com:9009"));

    let mut observed = super::CrocAttemptOutput::default();
    observed.observe("SAS commitment mismatch", true);
    assert_eq!(observed.error.as_deref(), Some("SAS commitment mismatch"));

    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let (rx, _handle) = spawn_croc_transfer_with_probe(
        Some("1234-test-sas".into()),
        false,
        move |_, _| {
            attempts_cb.fetch_add(1, Ordering::Relaxed);
            fake_croc(&["SAS verification refused"], 1)
        },
        |_| None,
        |_| vec!["1.getcroc.com:9009".to_string()],
    );
    let events: Vec<_> = rx.iter().collect();
    assert_eq!(attempts.load(Ordering::Relaxed), 1, "SAS refusal must never retry");
    assert!(events.iter().any(|m| matches!(m, TransferMsg::Error(e) if e.contains("SAS verification refused"))));
}

#[test]
fn native_sendme_version_matches_manifest() {
    let status = super::detect_native_sendme();
    let label = status.version.expect("native sendme version");
    assert!(label.contains(&format!("iroh {}", super::native_iroh_version())), "label={label}");
    assert!(!label.contains("1.4.1"), "stale iroh version in {label}");
}

#[test]
fn parse_doh_ip_answers_handles_v4_v6_and_skips_cname() {
    let v4_json = r#"{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":5,"data":"relay.example."},{"name":"relay.example.","type":1,"data":"142.132.189.179"}]}"#;
    assert_eq!(
        super::parse_doh_ip_answers(v4_json, 1),
        vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179))]
    );
    let v6_json = r#"{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":28,"data":"2a01:4f8:1c1e:621a::1"}]}"#;
    assert_eq!(
        super::parse_doh_ip_answers(v6_json, 28),
        vec!["2a01:4f8:1c1e:621a::1".parse::<std::net::IpAddr>().unwrap()]
    );
    assert_eq!(super::parse_endpoint_host_port("[2a01:4f8::1]:9009"), Some(("2a01:4f8::1".into(), 9009)));
    assert_eq!(super::format_socket_endpoint("2a01:4f8::1".parse().unwrap(), 9009), "[2a01:4f8::1]:9009");
}

#[test]
fn doh_lookup_and_resolver_fallback_when_system_dns_stalls_or_ipv6_only() {
    let ips = super::doh_lookup_host_with("1.getcroc.com", Duration::from_secs(2), |url, record_type| {
        if url.contains("1.1.1.1") && record_type == 1 {
            std::thread::sleep(Duration::from_secs(3));
            Vec::new()
        } else if url.contains("8.8.8.8") && record_type == 28 {
            vec!["2a01:4f8::1".parse().unwrap()]
        } else {
            Vec::new()
        }
    });
    assert_eq!(ips, vec!["2a01:4f8::1".parse::<std::net::IpAddr>().unwrap()]);

    let addrs = super::resolve_endpoint_addrs_with(
        "1.getcroc.com:9009",
        Duration::from_millis(80),
        Duration::from_secs(2),
        |_host, _port| {
            std::thread::sleep(Duration::from_millis(400));
            Vec::new()
        },
        |_host| vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179))],
    );
    assert_eq!(
        addrs,
        vec![std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(142, 132, 189, 179)), 9009)]
    );
}

#[test]
fn receive_rotates_on_candidate_zero_connect_error_without_sticky_override() {
    let seen_relays = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_cb = std::sync::Arc::clone(&seen_relays);
    let code = "croc-fyr-candidate-rotation-test";
    let candidates = crate::croc_relays::current_pool().receive_candidates("android-compat-1-code");
    let compat_code = (0..500)
        .map(|i| format!("rust-compat-{i}-code"))
        .find(|c| crate::croc_relays::current_pool().receive_candidates(c).len() >= 2)
        .unwrap();
    let expected = crate::croc_relays::current_pool().receive_candidates(&compat_code);
    let _ = code;
    let _ = candidates;

    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts_cb = std::sync::Arc::clone(&attempts);
    let (rx, _handle) = super::spawn_croc_transfer_with_probe(
        Some(compat_code),
        false,
        move |_code, relay| {
            let idx = attempts_cb.fetch_add(1, Ordering::Relaxed);
            seen_cb.lock().unwrap().push(relay.unwrap_or("").to_string());
            if idx == 0 {
                fake_croc(&["could not connect to 1.getcroc.com:9009: dial tcp: i/o timeout"], 1)
            } else {
                fake_croc(&[], 0)
            }
        },
        |endpoint| Some(endpoint.to_owned()),
        |_| Vec::new(),
    );
    let events: Vec<_> = rx.iter().collect();
    assert!(events.iter().any(|e| matches!(e, super::TransferMsg::Completed)), "events={events:?}");
    let relays = seen_relays.lock().unwrap();
    assert_eq!(relays.len(), 2);
    assert_eq!(relays[1], expected[1]);
}

#[test]
fn slow_network_link_observation_tracks_ttl_and_clears() {
    let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ttl = Duration::from_secs(180);
    assert!(!super::is_slow_network_link_recent_at(0, 10_000, ttl));
    assert!(super::is_slow_network_link_recent_at(1_000, 10_000, ttl));
    assert!(super::is_slow_network_link_recent_at(1_000, 180_999, ttl));
    assert!(!super::is_slow_network_link_recent_at(1_000, 181_000, ttl));
    assert!(!super::is_slow_network_link_recent_at(5_000, 4_000, ttl));

    super::clear_slow_network_link();
    assert!(!super::is_slow_network_link_recent());
    super::record_slow_network_link();
    assert!(super::is_slow_network_link_recent());
    super::clear_slow_network_link();
    assert!(!super::is_slow_network_link_recent());
}

#[test]
fn relay_check_probe_races_addresses_within_one_connect_budget() {
    use super::*;
    let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
    let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    let record = Arc::clone(&seen);
    let cancel = AtomicBool::new(false);
    let (reachable, elapsed) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(600),
        move |_| vec![first, second],
        move |_addr, timeout| {
            record.lock().unwrap().push(timeout);
            std::thread::sleep(Duration::from_millis(450));
            false
        },
    );
    assert!(!reachable);
    let timeouts = seen.lock().unwrap().clone();
    assert_eq!(timeouts.len(), 2, "both resolved addresses must be attempted");
    assert!(
        timeouts.iter().all(|timeout| *timeout <= Duration::from_millis(600) && !timeout.is_zero()),
        "every attempt must stay inside the one shared budget: {timeouts:?}"
    );
    assert!(
        elapsed <= Duration::from_millis(750),
        "raced attempts must finish inside one budget, not one per address: {elapsed:?}"
    );
}

#[test]
fn relay_check_probe_falls_through_to_a_reachable_address() {
    use super::*;
    let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
    let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
    let cancel = AtomicBool::new(false);
    let (reachable, _) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(500),
        move |_| vec![first, second],
        move |addr, _| *addr == second,
    );
    assert!(reachable, "a reachable AAAA/A record must make the endpoint reachable");
}

#[test]
fn relay_check_probe_skips_addresses_when_cancelled() {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let cancel = AtomicBool::new(true);
    let (reachable, _) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(500),
        |_| vec!["203.0.113.10:9009".parse::<SocketAddr>().unwrap()],
        move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            true
        },
    );
    assert!(!reachable);
    assert_eq!(calls.load(Ordering::Relaxed), 0, "cancellation must skip connecting");
}

#[test]
fn relay_check_stagger_scales_then_caps() {
    use super::*;
    assert!(relay_check_stagger_delay(0).is_zero());
    assert_eq!(relay_check_stagger_delay(1), Duration::from_millis(80));
    assert_eq!(relay_check_stagger_delay(5), Duration::from_millis(400));
    assert_eq!(relay_check_stagger_delay(25), RELAY_CHECK_STAGGER_CAP);
    assert_eq!(relay_check_stagger_delay(usize::MAX), RELAY_CHECK_STAGGER_CAP);
}

#[test]
fn relay_check_pool_spaces_probe_starts() {
    use super::*;
    let endpoints: Vec<String> =
        (0..3).map(|index| format!("relay{index}.example:9009")).collect();
    let starts = Arc::new(std::sync::Mutex::new(Vec::<(String, Instant)>::new()));
    let record = Arc::clone(&starts);
    let cancel = Arc::new(AtomicBool::new(false));
    let healthy = relay_check_probe_pool_with(&endpoints, &cancel, move |endpoint, _| {
        record.lock().unwrap().push((endpoint.to_string(), Instant::now()));
        (true, Duration::ZERO)
    });
    assert_eq!(healthy, endpoints, "every reachable endpoint must be reported");
    let mut starts = starts.lock().unwrap().clone();
    starts.sort_by_key(|(_, at)| *at);
    assert_eq!(starts.len(), 3);
    for pair in starts.windows(2) {
        assert!(
            pair[1].1.duration_since(pair[0].1) >= Duration::from_millis(55),
            "probes must be staggered instead of fired together: {starts:?}"
        );
    }
}

#[test]
fn transfer_probe_races_addresses_within_one_connect_budget() {
    use super::*;
    let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
    let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    let record = Arc::clone(&seen);
    let cancel = AtomicBool::new(false);
    let (reachable, elapsed) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(400),
        move |_| vec![first, second],
        move |_addr, timeout| {
            record.lock().unwrap().push(timeout);
            std::thread::sleep(Duration::from_millis(150));
            false
        },
    );
    assert!(!reachable);
    let timeouts = seen.lock().unwrap().clone();
    assert_eq!(timeouts.len(), 2, "both resolved addresses must be attempted");
    assert!(
        timeouts.iter().all(|timeout| *timeout <= Duration::from_millis(400) && !timeout.is_zero()),
        "every attempt must stay inside the one shared budget: {timeouts:?}"
    );
    assert!(
        elapsed <= Duration::from_millis(550),
        "connect budget must not be spent per resolved address: {elapsed:?}"
    );
}

#[test]
fn transfer_probe_keeps_all_addresses_inside_one_shared_deadline() {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
    let second = "203.0.113.11:9009".parse::<SocketAddr>().unwrap();
    let third = "203.0.113.12:9009".parse::<SocketAddr>().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let cancel = AtomicBool::new(false);
    let (reachable, elapsed) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(300),
        move |_| vec![first, second, third],
        move |_addr, timeout| {
            counter.fetch_add(1, Ordering::Relaxed);
            // Each raced attempt spends its whole remaining window; none may
            // extend the endpoint past the one shared deadline.
            std::thread::sleep(timeout);
            false
        },
    );
    assert!(!reachable);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        3,
        "every address races inside the same budget instead of queueing behind it"
    );
    assert!(elapsed <= Duration::from_millis(450), "shared budget exceeded: {elapsed:?}");
}

#[test]
fn transfer_probe_succeeds_on_second_address_when_first_hangs() {
    use super::*;
    let first = "203.0.113.10:9009".parse::<SocketAddr>().unwrap();
    let second = "[2001:db8::1]:9009".parse::<SocketAddr>().unwrap();
    let cancel = AtomicBool::new(false);
    let (reachable, elapsed) = probe_endpoint_with(
        "relay.example:9009",
        &cancel,
        Duration::from_millis(200),
        move |_| vec![first, second],
        move |addr, _timeout| {
            if *addr == first {
                // Blackholed IPv4: hangs past the whole connect budget.
                std::thread::sleep(Duration::from_millis(250));
                false
            } else {
                true
            }
        },
    );
    assert!(reachable, "a reachable AAAA record must win while the A record hangs");
    assert!(
        elapsed < Duration::from_millis(150),
        "the probe must not wait for the hanging first address: {elapsed:?}"
    );
}

#[test]
fn transfer_probe_pools_keep_reachable_relays_past_the_old_deadlines() {
    use super::*;
    let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_slow_network_link();
    let cancel = Arc::new(AtomicBool::new(false));
    let slow = "slow.example:9009".to_string();
    let fast = "fast.example:9009".to_string();
    let dead = "dead.example:9009".to_string();
    let probe_delay = Duration::from_millis(10_300);

    let (healthy, fastest) = std::thread::scope(|scope| {
        let healthy_cancel = Arc::clone(&cancel);
        let healthy_slow = slow.clone();
        let healthy_fast = fast.clone();
        let healthy_scope = scope.spawn(move || {
            let relays = vec![healthy_slow.clone(), healthy_fast.clone()];
            let mut expected = relays.clone();
            let healthy = probe_public_croc_relays_with(
                relays,
                &healthy_cancel,
                CROC_TRANSFER_CONNECT_TIMEOUT,
                CROC_TRANSFER_POOL_DEADLINE,
                move |endpoint: &str, _: &AtomicBool, _: Duration| {
                    let started = Instant::now();
                    if endpoint == healthy_slow.as_str() {
                        // Longer than the old 10s pool deadline, inside 11.5s.
                        std::thread::sleep(probe_delay);
                    }
                    (true, started.elapsed())
                },
            );
            expected.sort_unstable();
            (healthy, expected)
        });
        let fastest_cancel = Arc::clone(&cancel);
        let fastest_slow = slow.clone();
        let fastest_dead = dead.clone();
        let fastest_scope = scope.spawn(move || {
            let candidates = vec![fastest_slow.clone(), fastest_dead];
            let expected = fastest_slow.clone();
            let fastest = fastest_public_compat_relay_with(
                candidates,
                &fastest_cancel,
                CROC_TRANSFER_CONNECT_TIMEOUT,
                CROC_TRANSFER_POOL_DEADLINE,
                move |endpoint: &str, _: &AtomicBool, _: Duration| {
                    let started = Instant::now();
                    if endpoint == fastest_slow.as_str() {
                        // Past the old 9s/10s deadlines, inside 11.5s.
                        std::thread::sleep(probe_delay);
                        (true, started.elapsed())
                    } else {
                        (false, started.elapsed())
                    }
                },
            );
            (fastest, expected)
        });
        (healthy_scope.join().unwrap(), fastest_scope.join().unwrap())
    });

    let (healthy, expected) = healthy;
    assert_eq!(
        healthy, expected,
        "a slow reachable relay must survive past the old 10s deadline"
    );
    assert_eq!(
        fastest.0,
        Some(fastest.1),
        "the fastest-relay probe must keep a slow candidate past the old 9s/10s deadline"
    );
    assert!(
        is_slow_network_link_recent(),
        "10.3s probes must record the slow path"
    );
    clear_slow_network_link();
}

#[test]
fn relay_check_pool_does_not_mark_the_network_slow() {
    use super::*;
    let _guard = SLOW_LINK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    clear_slow_network_link();
    let endpoints = vec!["relay0.example:9009".to_string()];
    let cancel = Arc::new(AtomicBool::new(false));
    let healthy = relay_check_probe_pool_with(&endpoints, &cancel, |_, _| {
        std::thread::sleep(Duration::from_millis(1_200));
        (true, Duration::from_millis(1_200))
    });
    assert_eq!(healthy, endpoints);
    assert!(
        !is_slow_network_link_recent(),
        "a Settings relay check must not record a slow network link"
    );
}

#[test]
fn relay_password_probe_classifies_bad_good_and_unreachable() {
    use super::classify_custom_relay_password_probe;
    // Wrong password: relay answers `bad password` and the process exits,
    // even if a `looking for sender` line was printed optimistically.
    let bad = classify_custom_relay_password_probe(
        &["connecting...".into(), "could not connect to relay: bad password".into()],
        true,
        "wrong-secret",
    );
    assert!(bad.unwrap_err().contains("rejected this password"));
    // Correct password with `--no-local`: `waiting for sender...` is only
    // reached after the password handshake and room join succeed —
    // decisive proof without waiting out the deadline.
    assert!(classify_custom_relay_password_probe(
        &["connecting...".into(), "waiting for sender...".into()],
        false,
        "right-secret",
    )
    .is_ok());
    // Control port: banner is the numeric data-port list, still verifies.
    assert!(classify_custom_relay_password_probe(
        &[
            "DATABEAM_RELAY_BANNER 39110,39111,39112".into(),
            "waiting for sender...".into(),
        ],
        false,
        "right-secret",
    )
    .is_ok());
    // Data port: banner is `ok`, so the entry is rejected as not-a-control-
    // port even though the password handshake and room join succeeded.
    let data_port = classify_custom_relay_password_probe(
        &["DATABEAM_RELAY_BANNER ok".into(), "waiting for sender...".into()],
        false,
        "right-secret",
    );
    let data_port_message = data_port.unwrap_err();
    assert!(
        data_port_message.contains("data port") && data_port_message.contains("control port"),
        "data port must be rejected with guidance: {data_port_message}"
    );
    // `looking for sender...` alone is optimistic (LAN discovery races the
    // dial), so it is never accepted as proof.
    assert!(classify_custom_relay_password_probe(
        &["connecting...".into(), "looking for sender...".into()],
        false,
        "right-secret",
    )
    .is_err());
    // Exited without any decisive marker: could-not-verify with the tail line, password redacted.
    let unreachable = classify_custom_relay_password_probe(
        &["could not connect to relay.example:9009: connection refused (hunter2)".into()],
        true,
        "hunter2",
    );
    let message = unreachable.unwrap_err();
    assert!(message.contains("Could not verify") && message.contains("connection refused"));
    assert!(!message.contains("hunter2"), "password must be redacted: {message}");
    // Still running but never joined a room: timeout is inconclusive, not success.
    let timed_out = classify_custom_relay_password_probe(&["connecting...".into()], false, "secret");
    assert!(timed_out.unwrap_err().contains("within 20 seconds"));
}

#[test]
fn croc_output_redacts_pass_flag_in_all_forms() {
    let cases = [
        (
            "croc --relay 127.0.0.1:9109 --pass hunter2 alpha-beta-gamma",
            "croc --relay 127.0.0.1:9109 --pass [redacted] alpha-beta-gamma",
        ),
        (
            "croc --pass=hunter2 alpha-beta-gamma",
            "croc --pass=[redacted] alpha-beta-gamma",
        ),
        (
            "croc --pass 'my secret' alpha-beta-gamma",
            "croc --pass [redacted] alpha-beta-gamma",
        ),
        (
            "croc --pass \"my \\\"secret\\\"\" alpha-beta-gamma",
            "croc --pass [redacted] alpha-beta-gamma",
        ),
        ("croc --password foo bar", "croc --password foo bar"),
        ("Sending 'text' (37 B)", "Sending 'text' (37 B)"),
        ("croc --pass", "croc --pass"),
    ];
    for (input, expected) in cases {
        assert_eq!(super::croc::redact_croc_pass_flag(input), expected, "input: {input}");
    }
}

#[test]
#[ignore = "live local relay probe; run with DATABEAM_CROC_BINARY pointing at a croc binary"]
fn relay_password_verification_against_local_relay() {
    use super::*;
    let binary = std::env::var("DATABEAM_CROC_BINARY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| cached_managed_binary(&Tool::Croc).map(|path| path.to_string_lossy().into_owned()))
        .expect("set DATABEAM_CROC_BINARY to a croc binary");
    let dir = tempfile::tempdir().unwrap();
    let mut relay = new_hidden_command(&binary);
    relay
        .args(["relay", "--host", "127.0.0.1", "--ports", "39109,39110,39111,39112,39113"])
        .env("CROC_PASS", "verify-secret")
        .env_remove("CROC_SECRET")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(dir.path());
    let mut relay = relay.spawn().expect("spawn local croc relay");
    std::thread::sleep(Duration::from_millis(700));
    let ok = verify_custom_croc_relay_password_blocking("127.0.0.1:39109", "verify-secret", &binary);
    // 39110 is a data port (only 39109, the first port, is control): the
    // password handshake succeeds there too, so verification must reject it
    // on the banner, not accept it.
    let data_port = verify_custom_croc_relay_password_blocking("127.0.0.1:39110", "verify-secret", &binary);
    // Single-label host: `--no-local` must give the same decisive verdict
    // path (previously only the full-window `looking` fallback applied).
    let local_ok = verify_custom_croc_relay_password_blocking("localhost:39109", "verify-secret", &binary);
    let _ = relay.kill();
    let _ = relay.wait();
    assert!(ok.is_ok(), "correct password must verify: {ok:?}");
    assert!(
        data_port.unwrap_err().contains("data port"),
        "data port must be rejected even with the correct password"
    );
    assert!(local_ok.is_ok(), "correct password must verify via localhost: {local_ok:?}");
    let mut relay = new_hidden_command(&binary);
    relay
        .args(["relay", "--host", "127.0.0.1", "--ports", "39109,39110,39111,39112,39113"])
        .env("CROC_PASS", "verify-secret")
        .env_remove("CROC_SECRET")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(dir.path());
    let mut relay = relay.spawn().expect("spawn local croc relay");
    std::thread::sleep(Duration::from_millis(700));
    let bad = verify_custom_croc_relay_password_blocking("127.0.0.1:39109", "wrong-secret", &binary);
    let _ = relay.kill();
    let _ = relay.wait();
    assert!(bad.unwrap_err().contains("rejected this password"));
}

#[test]
fn croc_peer_vpn_output_parses_and_suppresses_control_line() {
    use std::sync::atomic::AtomicBool;
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    super::parse_croc_output("DATABEAM_PEER_VPN_V1 1", &tx, &cancel, false);
    super::parse_croc_output("DATABEAM_PEER_VPN_V1 0", &tx, &cancel, false);
    super::parse_croc_output("DATABEAM_PEER_VPN_V1 invalid", &tx, &cancel, false);

    assert!(matches!(rx.try_recv(), Ok(super::TransferMsg::PeerVpn(true))));
    assert!(matches!(rx.try_recv(), Ok(super::TransferMsg::PeerVpn(false))));
    assert!(rx.try_recv().is_err(), "control lines must not leak as output");
    assert!(super::croc_line_means_peer_joined("DATABEAM_PEER_VPN_V1 1"));

    let cmd_on = super::croc_transfer_command(
        "croc",
        super::CrocCommandConfig {
            code: Some("1234-test-vpn"),
            reconnect_timeout: Some(Duration::from_secs(7)),
            local_vpn: true,
            allow_peer_vpn_wait: true,
            ..Default::default()
        },
    );
    let envs_on: Vec<_> = cmd_on
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.and_then(|s| s.to_str()).map(str::to_owned))))
        .collect();
    assert!(envs_on.iter().any(|(k, v)| k == "DATABEAM_LOCAL_VPN" && v.as_deref() == Some("1")));
    assert!(envs_on.iter().any(|(k, v)| k == "DATABEAM_ALLOW_PEER_VPN_WAIT" && v.as_deref() == Some("1")));

    let cmd_off = super::croc_transfer_command(
        "croc",
        super::CrocCommandConfig {
            code: Some("1234-test-vpn"),
            reconnect_timeout: Some(Duration::from_secs(7)),
            ..Default::default()
        },
    );
    let envs_off: Vec<_> = cmd_off
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.and_then(|s| s.to_str()).map(str::to_owned))))
        .collect();
    assert!(envs_off.iter().any(|(k, v)| k == "DATABEAM_LOCAL_VPN" && v.is_none()));
    assert!(envs_off.iter().any(|(k, v)| k == "DATABEAM_ALLOW_PEER_VPN_WAIT" && v.is_none()));
}

#[test]
fn sendme_loopback_exchanges_peer_vpn_status() {
    use std::time::Instant;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("vpn-exchange.bin");
    let bytes = vec![0x3c; 128 * 1024];
    fs::write(&source, &bytes).unwrap();
    let (sender_rx, sender) = super::spawn_sendme_sender(
        super::SendmeSendOptions {
            paths: vec![source],
            one_shot: true,
            blob_dir: Some(temp.path().join("sender-cache")),
            local_vpn: true,
            local_vpn_flag: None,
        },
        false,
        super::NativeRelayModeOption::Disabled,
    );
    let _sender = StopSendmeOnDrop(sender);
    let ticket = loop {
        match sender_rx.recv_timeout(Duration::from_secs(10)).expect("sender ticket") {
            super::TransferMsg::Code(ticket) => break ticket,
            super::TransferMsg::Error(error) => panic!("{error}"),
            _ => {}
        }
    };

    let output = temp.path().join("received");
    let (receiver_rx, receiver) = super::spawn_sendme_receiver(
        super::SendmeReceiveOptions {
            ticket,
            output_dir: Some(output.clone()),
            blob_dir: Some(temp.path().join("receiver-cache")),
            overwrite: true,
            verification_deadline: None,
            local_vpn: false,
        },
        super::NativeRelayModeOption::Disabled,
    );
    let _receiver = StopSendmeOnDrop(receiver);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut recv_saw_peer_vpn = None;
    loop {
        match receiver_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("receiver complete")
        {
            super::TransferMsg::PeerVpn(v) => recv_saw_peer_vpn = Some(v),
            super::TransferMsg::Completed => break,
            super::TransferMsg::Error(error) | super::TransferMsg::SendmeSenderUnavailable(error) => {
                panic!("{error}")
            }
            _ => {}
        }
    }
    assert_eq!(recv_saw_peer_vpn, Some(true));

    let mut sender_saw_peer_vpn = None;
    loop {
        match sender_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("sender finish")
        {
            super::TransferMsg::PeerVpn(v) => sender_saw_peer_vpn = Some(v),
            super::TransferMsg::PeerDisconnected => break,
            super::TransferMsg::Error(error) => panic!("{error}"),
            _ => {}
        }
    }
    assert_eq!(sender_saw_peer_vpn, Some(false));
}

#[test]
fn worker_pool_reuses_threads_and_supports_nested_subtasks() {
    use std::{sync::mpsc, time::Instant};
    let pool = super::WorkerPool::new();
    let spawn_join = |pool: &Arc<super::WorkerPool>, f: Box<dyn FnOnce() -> usize + Send>| {
        let (tx, rx) = mpsc::sync_channel(1);
        pool.spawn(move || {
            let _ = tx.send(f());
        });
        rx
    };

    // 16 nested tasks that wait inside the outer task must not deadlock.
    let pool_inner = Arc::clone(&pool);
    let outer = spawn_join(
        &pool,
        Box::new(move || {
            let children: Vec<_> = (0..16)
                .map(|i| {
                    spawn_join(
                        &pool_inner,
                        Box::new(move || {
                            std::thread::sleep(Duration::from_millis(5));
                            i * 2
                        }),
                    )
                })
                .collect();
            children.into_iter().map(|rx| rx.recv().unwrap()).sum::<usize>()
        }),
    );
    assert_eq!(outer.recv().unwrap(), 240);

    let before = pool.total_workers();
    assert!(before >= 1);
    let deadline = Instant::now() + Duration::from_secs(2);
    while pool.idle_workers() < before {
        assert!(Instant::now() < deadline, "workers failed to return to idle state");
        std::thread::yield_now();
    }

    // Subsequent bursts within that capacity must reuse existing threads (0 new OS threads).
    let burst: Vec<_> = (0..before)
        .map(|i| spawn_join(&pool, Box::new(move || i + 1)))
        .collect();
    let sum: usize = burst.into_iter().map(|rx| rx.recv().unwrap()).sum();
    assert_eq!(sum, before * (before + 1) / 2);
    assert_eq!(pool.total_workers(), before, "worker pool spawned extra threads instead of reusing parked workers");
}

#[test]
fn worker_pool_spawns_parallel_workers_across_tight_burst_after_park() {
    use std::{sync::{mpsc, Barrier}, time::Instant};
    let pool = super::WorkerPool::new();
    let (tx, rx) = mpsc::sync_channel(1);
    pool.spawn(move || {
        let _ = tx.send(());
    });
    rx.recv().unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while pool.idle_workers() < 1 {
        assert!(Instant::now() < deadline, "initial worker failed to park");
        std::thread::yield_now();
    }

    // Two tasks pushed back-to-back while 1 worker is sleeping must both run concurrently;
    // if spawn() fails to reserve the waking worker, the barrier deadlocks on 1 thread.
    let barrier = Arc::new(Barrier::new(2));
    let (tx1, rx1) = mpsc::sync_channel(1);
    let (tx2, rx2) = mpsc::sync_channel(1);
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);
    pool.spawn(move || {
        b1.wait();
        let _ = tx1.send(1);
    });
    pool.spawn(move || {
        b2.wait();
        let _ = tx2.send(2);
    });

    assert_eq!(rx1.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
    assert_eq!(rx2.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
}

#[test]
fn worker_pool_caps_total_threads_and_queues_excess() {
    use std::{sync::{mpsc, Arc, Barrier}, time::Instant};
    let pool = super::WorkerPool::new();
    // Occupy every permitted worker, then submit one more: it must queue
    // (not spawn thread MAX+1) and run once a worker frees up.
    let barrier = Arc::new(Barrier::new(super::MAX_WORKER_THREADS + 1));
    for _ in 0..super::MAX_WORKER_THREADS {
        let b = Arc::clone(&barrier);
        pool.spawn(move || {
            b.wait();
        });
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while pool.total_workers() < super::MAX_WORKER_THREADS {
        assert!(Instant::now() < deadline, "workers failed to reach cap");
        std::thread::yield_now();
    }
    let (tx, rx) = mpsc::channel();
    pool.spawn(move || {
        let _ = tx.send(7);
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(pool.total_workers(), super::MAX_WORKER_THREADS, "pool exceeded its thread cap");
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty), "excess task ran without a free worker");
    barrier.wait();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 7);
}

#[test]
fn croc_send_command_passes_route_flags_for_text_and_skips_for_easy_sendme() {
    let mut opts = super::CrocSendOptions::default();
    opts.text_mode = true;
    opts.route_preference = super::CrocRoutePreference::AlwaysRelay;
    let text_file = std::path::Path::new("msg.txt");
    let args: Vec<String> = super::croc_send_command(
        "croc",
        &opts,
        &[],
        Some("code-123"),
        None,
        Some(text_file),
    )
    .get_args()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect();
    assert!(
        args.windows(2).any(|w| w == ["--transport", "relay"]),
        "AlwaysRelay text send must pass --transport relay: {args:?}"
    );
    assert!(
        args.iter().any(|a| a == "--no-local"),
        "AlwaysRelay text send must pass --no-local: {args:?}"
    );

    opts.easy_sendme = true;
    let esm_args: Vec<String> = super::croc_send_command(
        "croc",
        &opts,
        &[],
        Some("code-123"),
        None,
        Some(text_file),
    )
    .get_args()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect();
    assert!(
        !esm_args.iter().any(|a| a == "--transport" || a == "--no-local"),
        "EasySendMe handoff must not inherit Croc route flags: {esm_args:?}"
    );
}

#[test]
fn croc_send_command_passes_disable_clipboard_only_when_opted_out() {
    let mut opts = super::CrocSendOptions::default();
    let files = vec![std::path::PathBuf::from("sample.bin")];
    let default_args: Vec<String> = super::croc_send_command(
        "croc",
        &opts,
        &files,
        Some("code-123"),
        None,
        None,
    )
    .get_args()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect();
    assert!(
        !default_args.iter().any(|arg| arg == "--disable-clipboard"),
        "default send args should preserve Croc clipboard auto-copy: {default_args:?}"
    );

    opts.disable_clipboard = true;
    let disabled_args: Vec<String> = super::croc_send_command(
        "croc",
        &opts,
        &files,
        Some("code-123"),
        None,
        None,
    )
    .get_args()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect();
    let disable_pos = disabled_args
        .iter()
        .position(|arg| arg == "--disable-clipboard")
        .expect("expected --disable-clipboard global flag");
    let send_pos = disabled_args
        .iter()
        .position(|arg| arg == "send")
        .expect("expected send subcommand");
    assert!(
        disable_pos < send_pos,
        "--disable-clipboard must appear before `send`: {disabled_args:?}"
    );
}

#[test]
fn croc_send_command_sets_croc_pass_env_and_disables_croc_clipboard_when_password_set() {
    let mut opts = super::CrocSendOptions::default();
    opts.relay_password = Some("s3cr3t-pass".to_string());
    let files = vec![std::path::PathBuf::from("sample.bin")];
    let cmd = super::croc_send_command(
        "croc",
        &opts,
        &files,
        Some("code-123"),
        Some("10.0.0.5:9109"),
        None,
    );
    let args: Vec<String> = cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        args.iter().any(|arg| arg == "--disable-clipboard"),
        "custom relay password must disable croc's clipboard writer so CROC_PASS never leaks: {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "--pass" || arg == "s3cr3t-pass"),
        "relay password must never be passed as a CLI flag: {args:?}"
    );
    let has_env = cmd.get_envs().any(|(k, v)| {
        k == std::ffi::OsStr::new("CROC_PASS")
            && v == Some(std::ffi::OsStr::new("s3cr3t-pass"))
    });
    assert!(has_env, "expected CROC_PASS env var on custom relay command");
}

#[test]
fn croc_transfer_command_ignores_relay_password_when_no_explicit_relay() {
    let cmd = super::croc_transfer_command(
        "croc",
        super::CrocCommandConfig {
            code: Some("code-123"),
            relay_password: Some("should-not-send"),
            ..Default::default()
        },
    );
    let pass_entry = cmd
        .get_envs()
        .find(|(k, _)| *k == std::ffi::OsStr::new("CROC_PASS"));
    assert_eq!(
        pass_entry,
        Some((std::ffi::OsStr::new("CROC_PASS"), None)),
        "default public relay transfers must remove CROC_PASS from child env"
    );
}

#[test]
fn read_lines_cr_aware_emits_conflict_prompt_without_trailing_paren() {
    use std::io;
    use std::sync::{mpsc, Arc};
    use std::sync::atomic::AtomicBool;

    struct ChunkReader {
        chunks: std::collections::VecDeque<Vec<u8>>,
        sent: mpsc::Sender<()>,
        wait_eof: mpsc::Receiver<()>,
    }
    impl io::Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(chunk) = self.chunks.pop_front() {
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                if self.chunks.is_empty() {
                    let _ = self.sent.send(());
                }
                Ok(n)
            } else {
                let _ = self.wait_eof.recv();
                Ok(0)
            }
        }
    }

    for chunks in [
        vec![b"Overwrite a.txt? (y/N) (use --overwrite to omit) ".to_vec()],
        vec![
            b"Resume a.txt? (y/N".to_vec(),
            b") (use --overwrite to omit) ".to_vec(),
        ],
    ] {
        let (tx, _rx) = mpsc::channel();
        let (seen_tx, seen_rx) = mpsc::channel();
        let (sent_tx, sent_rx) = mpsc::channel();
        let (eof_tx, eof_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let reader = ChunkReader {
            chunks: chunks.into_iter().collect(),
            sent: sent_tx,
            wait_eof: eof_rx,
        };
        let handle = std::thread::spawn(move || {
            super::read_lines_cr_aware(
                reader,
                tx,
                move |line, newline, _, _| {
                    let _ = seen_tx.send((line.to_string(), newline));
                },
                cancel,
            );
        });
        sent_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let result = seen_rx.recv_timeout(Duration::from_secs(2));
        // Always release EOF and join before asserting so failure cleanup stays bounded.
        let _ = eof_tx.send(());
        handle.join().unwrap();
        let (line, newline) =
            result.expect("prompt must fire before EOF even without trailing ')'");
        assert!(!newline);
        assert!(line.contains("(y/N)"));
    }
}

#[test]
fn relay_password_probe_rejects_empty_banner_and_caps_output() {
    use super::{
        append_bounded_probe_output, classify_custom_relay_password_probe,
        contains_ascii_case_insensitive,
    };
    for banner_line in ["DATABEAM_RELAY_BANNER", "DATABEAM_RELAY_BANNER   "] {
        let err = classify_custom_relay_password_probe(
            &[banner_line.into(), "waiting for sender...".into()],
            false,
            "secret",
        )
        .unwrap_err();
        assert!(
            err.contains("data port"),
            "empty banner '{banner_line}' must be rejected: {err}"
        );
    }
    assert!(classify_custom_relay_password_probe(
        &["DATABEAM_RELAY_BANNERFOO".into(), "waiting for sender...".into()],
        false,
        "secret",
    )
    .is_ok());

    let mut buf = String::new();
    append_bounded_probe_output(&mut buf, "a😀b", 4);
    assert_eq!(buf, "a");
    append_bounded_probe_output(&mut buf, "😀", 10);
    assert_eq!(buf, "a😀");
    assert!(contains_ascii_case_insensitive("Error: BAD Password!", b"bad password"));
    assert!(!contains_ascii_case_insensitive("connecting...", b"bad password"));
}

#[test]
fn relay_check_pool_handles_more_than_concurrency_cap() {
    use super::*;
    let mut endpoints: Vec<String> =
        (0..40).map(|i| format!("relay-{i:02}.example:9009")).collect();
    let cancel = Arc::new(AtomicBool::new(false));
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let max_active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let a = Arc::clone(&active);
    let m = Arc::clone(&max_active);
    let healthy = relay_check_probe_pool_with(&endpoints, &cancel, move |_, _| {
        let now = a.fetch_add(1, Ordering::SeqCst) + 1;
        m.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(20));
        a.fetch_sub(1, Ordering::SeqCst);
        (true, Duration::from_millis(20))
    });
    endpoints.sort_unstable();
    assert_eq!(healthy, endpoints);
    assert!(
        max_active.load(Ordering::SeqCst) <= 32,
        "pool exceeded concurrency cap: {}",
        max_active.load(Ordering::SeqCst)
    );
}

#[test]
fn croc_send_uses_fastest_relay_only_for_random_public_croc_sends() {
    use super::croc::croc_send_uses_fastest_relay;
    assert!(croc_send_uses_fastest_relay(true, false, Some("custom-code"), Some("relay.example:9009"), true));
    assert!(croc_send_uses_fastest_relay(false, false, None, None, false));
    assert!(croc_send_uses_fastest_relay(false, false, Some("   "), None, false));
    assert!(!croc_send_uses_fastest_relay(false, false, Some("my-custom-code"), None, false));
    assert!(!croc_send_uses_fastest_relay(false, false, None, Some("relay.example:9009"), false));
    assert!(!croc_send_uses_fastest_relay(false, false, None, None, true));
    assert!(!croc_send_uses_fastest_relay(false, true, None, None, false));
}

#[test]
fn croc_startup_sending_lines_do_not_count_as_peer_joined_and_windows_refused_is_connection_error() {
    assert!(!super::croc_line_means_peer_joined("Sending 0 files (26 B)"));
    assert!(!super::croc_line_means_peer_joined("Sending 'text' (26 B)"));
    assert!(!super::croc_line_means_peer_joined("Sending 691 files and 15 folders (26.8 GB)"));
    assert!(super::croc_line_means_peer_joined("Sending (38.254.175.8->169.254.83.107)"));
    assert!(super::croc_line_means_peer_joined("Receiving (169.254.83.107<-38.254.175.8)"));

    assert!(super::relays::public_relay_connection_error(
        "could not connect to 127.0.0.1:60049: comm.NewConnection failed: dial tcp 127.0.0.1:60049: connectex: No connection could be made because the target machine actively refused it."
    ));
    assert!(super::relays::public_relay_connection_error(
        "relay connection failed: could not connect to 192.0.2.1:9009: dial tcp 192.0.2.1:9009: timed out"
    ));
}

#[test]
fn quick_probe_esm_relay_accepts_open_rejects_closed_and_caps_blackhole() {
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;
    let cancel = AtomicBool::new(false);

    let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let open_ep = open.local_addr().unwrap().to_string();
    assert!(super::relays::quick_probe_esm_relay(
        &open_ep,
        &cancel,
        Instant::now() + Duration::from_secs(2),
    ));
    drop(open);

    // `open_ep` is now closed.
    assert!(!super::relays::quick_probe_esm_relay(
        &open_ep,
        &cancel,
        Instant::now() + Duration::from_secs(2),
    ));

    let started = Instant::now();
    assert!(!super::relays::quick_probe_esm_relay(
        "192.0.2.1:9009",
        &cancel,
        Instant::now() + Duration::from_millis(600),
    ));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "blackhole quick probe exceeded deadline: {:?}",
        started.elapsed()
    );
}

#[test]
fn esm_fallback_probe_guards_and_ticket_extraction() {
    let relays = vec!["129.225.84.238:9009".to_owned()];
    assert!(super::croc::can_probe_esm_fallback("alpha-bravo-charlie", &relays));
    assert!(!super::croc::can_probe_esm_fallback("alpha-bravo-charlie", &[]));
    assert!(!super::croc::can_probe_esm_fallback("short", &relays));
    assert!(!super::croc::can_probe_esm_fallback("alpha bravo", &relays));
    assert!(!super::croc::can_probe_esm_fallback("https://getcroc.com/?code=abc1234", &relays));
    assert!(!super::croc::can_probe_esm_fallback("alpha-bravo-esm", &relays));
    assert!(!super::croc::can_probe_esm_fallback("ALPHA-BRAVO-ESM", &relays));

    let valid_ticket = format!("blob{}", "a1b2c3".repeat(6));
    assert_eq!(
        super::croc::extract_sendme_ticket_from_esm_probe(&valid_ticket),
        Some(valid_ticket.clone())
    );
    assert_eq!(
        super::croc::extract_sendme_ticket_from_esm_probe(&format!("sendme receive \"{valid_ticket}\";")),
        Some(valid_ticket)
    );
    assert_eq!(super::croc::extract_sendme_ticket_from_esm_probe("hello plain text"), None);
    assert_eq!(super::croc::extract_sendme_ticket_from_esm_probe("blobshort"), None);
    assert_eq!(super::croc::extract_sendme_ticket_from_esm_probe(&format!("blob{}", "ABC123".repeat(6))), None);
}
