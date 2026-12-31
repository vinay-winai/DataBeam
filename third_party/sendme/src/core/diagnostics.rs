use std::{net::IpAddr, str::FromStr, time::Duration};

/// Returns `true` when `host` is loopback, private RFC1918/ULA, link-local, or `.local`
/// (allowing `http://` for local test or LAN Iroh relays without TLS).
pub fn is_local_relay_host(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return false;
    }
    if clean == "localhost"
        || clean.ends_with(".local")
        || clean.ends_with(".lan")
        || clean.ends_with(".internal")
        || clean.ends_with(".home.arpa")
    {
        return true;
    }
    match clean.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
        Err(_) => false,
    }
}

/// Validates and normalizes a custom Iroh relay URL.
/// Requires `https://` for remote hosts; allows `http://` only for loopback/LAN hosts.
pub fn parse_custom_relay_url(raw: &str) -> anyhow::Result<iroh::RelayUrl> {
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "Enter a custom Iroh relay URL.");
    anyhow::ensure!(
        !trimmed.chars().any(|ch| ch.is_whitespace() || ch.is_control()),
        "Custom Iroh relay URL cannot contain spaces or control characters."
    );
    let parsed = iroh::RelayUrl::from_str(trimmed)
        .map_err(|err| anyhow::anyhow!("Invalid custom Iroh relay URL: {err}"))?;
    anyhow::ensure!(!parsed.cannot_be_a_base(), "Invalid custom Iroh relay URL.");
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Custom Iroh relay URL is missing a host."))?;
    match parsed.scheme() {
        "https" => {}
        "http" => {
            anyhow::ensure!(
                is_local_relay_host(host),
                "Custom Iroh relay URL must use https:// (http:// is only allowed for loopback or local LAN hosts)."
            );
        }
        _ => {
            anyhow::bail!(
                "Custom Iroh relay URL must start with https:// (or http:// for loopback/LAN hosts)."
            );
        }
    }
    anyhow::ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "Custom Iroh relay URL cannot include credentials."
    );
    anyhow::ensure!(
        parsed.query().is_none() && parsed.fragment().is_none(),
        "Custom Iroh relay URL cannot include query parameters or fragments."
    );
    anyhow::ensure!(
        parsed.signature_canonical().is_some(),
        "Invalid custom Iroh relay URL."
    );
    Ok(parsed)
}

async fn connect_relay_once(
    url: iroh::RelayUrl,
    secret_key: iroh::SecretKey,
    dns_resolver: iroh::dns::DnsResolver,
    connect_deadline: tokio::time::Instant,
) -> anyhow::Result<(String, Option<u64>)> {
    use n0_future::{SinkExt, StreamExt};

    let tls_config = iroh_relay::tls::CaTlsConfig::default()
        .client_config(iroh_relay::tls::default_provider())
        .map_err(|err| anyhow::anyhow!("Could not initialize TLS for Iroh relay check: {err}"))?;
    let builder = iroh_relay::client::ClientBuilder::new(url.clone(), secret_key, dns_resolver)
        .tls_client_config(tls_config);
    let mut client = match tokio::time::timeout_at(connect_deadline, builder.connect()).await {
        Ok(Ok(client)) => client,
        Ok(Err(err)) => anyhow::bail!("Could not connect to Iroh relay ({url}): {err}"),
        Err(elapsed) => return Err(elapsed.into()),
    };
    let ping_budget = connect_deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .min(Duration::from_secs(2));
    let rtt_ms = if ping_budget.is_zero() {
        None
    } else {
        let ping: [u8; 8] = rand::random();
        tokio::time::timeout(ping_budget, async {
            let started = std::time::Instant::now();
            client
                .send(iroh_relay::protos::relay::ClientToRelayMsg::Ping(ping))
                .await
                .ok()?;
            while let Some(msg) = client.next().await {
                match msg {
                    Ok(iroh_relay::protos::relay::RelayToClientMsg::Pong(data)) if data == ping => {
                        return Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64);
                    }
                    Ok(_) => continue,
                    Err(_) => return None,
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
    };
    let close_budget = connect_deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .min(Duration::from_secs(1));
    if !close_budget.is_zero() {
        let _ = tokio::time::timeout(close_budget, client.close()).await;
    }
    Ok((url.to_string(), rtt_ms))
}

/// Race direct relay handshakes across the default public n0 relays without binding
/// an endpoint or running `net_report`/pkarr setup. Returns the first reachable relay
/// and its application-level ping/pong RTT in milliseconds (when answered).
pub async fn check_public_relay() -> anyhow::Result<(Vec<String>, Option<u64>)> {
    let urls: Vec<iroh::RelayUrl> = iroh::endpoint::default_relay_mode()
        .relay_map()
        .urls();
    anyhow::ensure!(
        !urls.is_empty(),
        "No Sendme public relay URLs are configured."
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let dns_resolver = super::network::build_resilient_dns_resolver();
    let secret_key = iroh::SecretKey::generate();
    let mut tasks = tokio::task::JoinSet::new();
    for url in urls {
        let dns_resolver = dns_resolver.clone();
        let secret_key = secret_key.clone();
        tasks.spawn(async move {
            connect_relay_once(url, secret_key, dns_resolver, deadline).await
        });
    }
    let mut last_err = None;
    let mut timed_out = false;
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(Ok((url, rtt_ms))) => {
                drop(tasks);
                return Ok((vec![url], rtt_ms));
            }
            Ok(Err(err)) => {
                if err.is::<tokio::time::error::Elapsed>() {
                    timed_out = true;
                } else {
                    last_err = Some(err);
                }
            }
            Err(err) => last_err = Some(anyhow::anyhow!("Sendme relay check task failed: {err}")),
        }
    }
    if let Some(err) = last_err {
        if !timed_out {
            return Err(err);
        }
    }
    anyhow::bail!("No Sendme public relay connection established within 20 seconds from this device")
}

/// Establish a single-attempt connection strictly to the configured custom Iroh relay
/// without n0 DNS/pkarr, failing fast on refused ports, DNS errors, TLS errors,
/// non-relay HTTP responses, auth denials, or protocol mismatches.
/// Returns `(normalized_url, rtt_ms)` where `rtt_ms` is the relay ping/pong latency.
pub async fn check_custom_relay(raw: &str) -> anyhow::Result<(String, Option<u64>)> {
    let parsed = parse_custom_relay_url(raw)?;
    let dns_resolver = super::network::build_resilient_dns_resolver();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    match connect_relay_once(parsed.clone(), iroh::SecretKey::generate(), dns_resolver, deadline).await {
        Ok(outcome) => Ok(outcome),
        Err(err) if err.is::<tokio::time::error::Elapsed>() => {
            anyhow::bail!("Could not connect to custom Iroh relay ({parsed}) within 15 seconds.");
        }
        Err(err) => anyhow::bail!(
            "{}",
            err.to_string()
                .replacen("Iroh relay", "custom Iroh relay", 1)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_https_and_local_http_custom_relay_urls() {
        let https = parse_custom_relay_url("https://relay.example.com").unwrap();
        assert_eq!(https.as_str(), "https://relay.example.com/");
        let subpath = parse_custom_relay_url("https://relay.example.com:8443/iroh").unwrap();
        assert_eq!(subpath.as_str(), "https://relay.example.com:8443/iroh/");
        assert!(parse_custom_relay_url("http://127.0.0.1:3340").is_ok());
        assert!(parse_custom_relay_url("http://[::1]:3340").is_ok());
        assert!(parse_custom_relay_url("http://192.168.1.25:3340").is_ok());
        assert!(parse_custom_relay_url("http://localhost:3340").is_ok());
        assert!(parse_custom_relay_url("http://mybox.local:3340").is_ok());
    }

    #[test]
    fn rejects_invalid_or_insecure_custom_relay_urls() {
        for bad in [
            "",
            "   ",
            "relay.example.com",
            "wss://relay.example.com",
            "ws://127.0.0.1:3340",
            "http://relay.example.com",
            "http://8.8.8.8:3340",
            "https://user:pass@relay.example.com",
            "https://relay.example.com?token=abc",
            "https://relay.example.com/#frag",
            "https://relay.example.com/a b",
        ] {
            assert!(parse_custom_relay_url(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[tokio::test]
    async fn check_custom_relay_fails_fast_on_refused_port() {
        let started = std::time::Instant::now();
        let err = check_custom_relay("https://127.0.0.1:1/")
            .await
            .expect_err("closed port must fail");
        let elapsed = started.elapsed();
        let msg = err.to_string();
        assert!(
            elapsed < Duration::from_secs(5),
            "expected fast failure on refused port, took {elapsed:?}: {msg}"
        );
        assert!(
            !msg.contains("within 15 seconds"),
            "expected real connection error instead of 15s timeout: {msg}"
        );
    }

    #[tokio::test]
    async fn check_custom_relay_fails_fast_on_non_relay_http_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        let started = std::time::Instant::now();
        let err = check_custom_relay(&format!("http://{addr}"))
            .await
            .expect_err("404 HTTP server must fail");
        let elapsed = started.elapsed();
        let msg = err.to_string();
        server.abort();
        assert!(
            elapsed < Duration::from_secs(5),
            "expected fast failure on 404 HTTP server, took {elapsed:?}: {msg}"
        );
        assert!(
            !msg.contains("within 15 seconds"),
            "expected HTTP/upgrade error instead of 15s timeout: {msg}"
        );
    }
}
