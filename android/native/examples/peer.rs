use std::{io::BufRead, path::PathBuf, sync::{atomic::{AtomicBool, Ordering}, Arc}, time::Duration};
struct Events;
impl sendme::EventEmitter for Events {
    fn emit_event(&self, _: &str) -> Result<(), String> { Ok(()) }
    fn emit_event_with_payload(&self, name: &str, value: &str) -> Result<(), String> {
        if name.contains("route") || name.contains("paths") || name == "receive-progress" { eprintln!("{name} {value}"); }
        Ok(())
    }
}
fn main() -> anyhow::Result<()> {
    if let Ok(filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).with_ansi(false).init();
    }
    let a: Vec<_> = std::env::args().collect();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        if a[1] == "ticket-ips" {
            for addr in sendme::ticket_ip_addrs(&a[2])? {
                println!("{addr}");
            }
        } else if a[1] == "send" {
            let share = sendme::start_share(
                vec![PathBuf::from(&a[2])],
                "DataBeam_databeam".into(),
                sendme::SendOptions {
                    blob_dir: Some(PathBuf::from(&a[3])),
                    ticket_type: sendme::AddrInfoOptions::RelayAndAddresses,
                    ..Default::default()
                },
                Some(Arc::new(Events)),
            )
            .await?;
            println!("TICKET={}", share.ticket);
            tokio::time::sleep(Duration::from_secs(150)).await;
            share.router.shutdown().await?;
        } else {
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_reader = Arc::clone(&cancel);
            std::thread::spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines().map_while(Result::ok) {
                    if line.trim().eq_ignore_ascii_case("cancel") {
                        cancel_reader.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            });
            let (ticket, relay_mode, magic_ipv4_addr) = match std::env::var("DATABEAM_TEST_DIRECT_ADDR") {
                Ok(raw) if !raw.trim().is_empty() => (
                    sendme::rewrite_ticket_direct_addr(&a[2], raw.trim().parse()?)?,
                    sendme::RelayModeOption::Disabled,
                    Some("127.0.0.1:0".parse()?),
                ),
                _ => (a[2].clone(), sendme::RelayModeOption::Default, None),
            };
            let result = sendme::download(
                ticket,
                sendme::ReceiveOptions {
                    output_dir: Some(PathBuf::from(&a[3])),
                    blob_dir: Some(PathBuf::from(&a[4])),
                    relay_mode,
                    magic_ipv4_addr,
                    cancel: Some(cancel),
                    ..Default::default()
                },
                Some(Arc::new(Events)),
            )
            .await?;
            println!("RECEIVED={}", result.file_path.display());
        }
        anyhow::Ok(())
    })
}
