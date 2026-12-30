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

/// Establish the same Iroh public-relay connection used by ordinary transfers.
/// The result describes this endpoint's selected relay, not global service health.
pub async fn check_public_relay() -> anyhow::Result<Vec<String>> {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .dns_resolver(super::network::build_resilient_dns_resolver())
        .bind()
        .await?;
    let connected = tokio::time::timeout(Duration::from_secs(20), endpoint.online()).await;
    let relays = endpoint.addr().relay_urls().map(ToString::to_string).collect::<Vec<_>>();
    endpoint.close().await;
    anyhow::ensure!(connected.is_ok() && !relays.is_empty(), "No Sendme public relay connection established within 20 seconds from this device");
    Ok(relays)
}

/// Establish a connection strictly to the configured custom Iroh relay without n0 DNS/pkarr.
pub async fn check_custom_relay(raw: &str) -> anyhow::Result<String> {
    let parsed = parse_custom_relay_url(raw)?;
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .dns_resolver(super::network::build_resilient_dns_resolver())
        .relay_mode(iroh::RelayMode::Custom(parsed.clone().into()))
        .bind()
        .await?;
    let connected = tokio::time::timeout(Duration::from_secs(15), endpoint.online()).await;
    let relays = endpoint.addr().relay_urls().map(ToString::to_string).collect::<Vec<_>>();
    endpoint.close().await;
    anyhow::ensure!(
        connected.is_ok() && !relays.is_empty(),
        "Could not connect to custom Iroh relay ({parsed}) within 15 seconds."
    );
    Ok(parsed.to_string())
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
}
