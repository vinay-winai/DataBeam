//! Bounded, authenticated control-channel protocol for Paired Devices.
//!
//! Only small JSON offers (~64 KB max) and pairing handshake messages cross this layer.
//! Actual file/text bytes always move over Croc, EasySendMe, or Sendme.

use crate::pairing::identity::{
    ct_eq, hex_decode, hex_encode, hkdf_sha256, hmac_sha256, unix_now_secs,
};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

pub const PAIR_ALPN: &[u8] = b"databeam-pair/1";
pub const OFFER_ALPN: &[u8] = b"databeam-offer/1";
pub const SERVICE_TYPE_LOCAL: &str = "_databeam._udp.local.";

pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_CONTROL_MSG_BYTES: usize = 65_536;
pub const MAX_NAME_CHARS: usize = 48;
pub const MAX_NAME_BYTES: usize = 256;
pub const MAX_SUMMARY_CHARS: usize = 160;
pub const MAX_CODE_CHARS: usize = 256;
pub const MAX_TICKET_CHARS: usize = 4_096;
pub const MAX_OFFER_SKEW_SECS: i64 = 120;
pub const PAIRING_TTL_SECS: u64 = 180;
pub const EVERYONE_ON_LAN_TTL_SECS: u64 = 900;
pub const PAIRING_CODE_PREFIX: &str = "dbpair1:";
pub const MAX_PAIRING_CODE_CHARS: usize = 1024;
pub const MAX_SEEN_NONCES_PER_PEER: usize = 256;
pub const MAX_UNPAIRED_NONCES: usize = 256;
pub const DEFAULT_FRAME_TIMEOUT: Duration = Duration::from_secs(10);

const TLS_EXPORT_PAIR_LABEL: &[u8] = b"databeam-pair-handshake-v1";
const TLS_EXPORT_OFFER_LABEL: &[u8] = b"databeam-offer-handshake-v1";

fn export_tls_secret(conn: &iroh::endpoint::Connection, label: &[u8]) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, label, &[])
        .map_err(|e| format!("TLS exporter failed: {e:?}"))?;
    Ok(out)
}

pub fn export_pair_tls_secret(conn: &iroh::endpoint::Connection) -> Result<[u8; 32], String> {
    export_tls_secret(conn, TLS_EXPORT_PAIR_LABEL)
}

pub fn export_offer_tls_secret(conn: &iroh::endpoint::Connection) -> Result<[u8; 32], String> {
    export_tls_secret(conn, TLS_EXPORT_OFFER_LABEL)
}

/// Strips control chars and BiDi override runes, collapses whitespace, and caps length.
pub fn sanitize_display_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars * 4));
    let mut prev_space = true;
    let mut count = 0usize;
    for ch in input.chars() {
        if matches!(
            ch,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{061c}'
        ) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && count < max_chars {
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }
    out.trim_end().to_string()
}

pub fn is_valid_hex_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_offer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn decode_fixed_b64<const N: usize>(raw: &str, label: &str) -> Result<[u8; N], String> {
    B64URL
        .decode(raw.trim())
        .map_err(|_| format!("Invalid {label} encoding."))?
        .try_into()
        .map_err(|_| format!("Invalid {label} length."))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfferEngine {
    Croc,
    Sendme,
    EasySendMe,
}

impl OfferEngine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Croc => "Croc",
            Self::Sendme => "Sendme",
            Self::EasySendMe => "EasySendMe",
        }
    }
}

/// Optional direct Wi-Fi hotspot credentials shared ONLY inside paired offers.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalWifiInfo {
    pub ssid: String,
    pub password: String,
    pub host_ip: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_pass: Option<String>,
}

impl std::fmt::Debug for LocalWifiInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalWifiInfo")
            .field("ssid", &self.ssid)
            .field("password", &"<redacted>")
            .field("host_ip", &self.host_ip)
            .field("relay_pass", &self.relay_pass.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Optional sender LAN IP shared in offline-LAN Croc offers so receivers can
/// connect directly to `:9009` even on routers that drop multicast discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLanInfo {
    pub host_ip: String,
}

fn validate_private_local_ip(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_string();
    let ip: IpAddr = trimmed
        .parse()
        .map_err(|_| format!("Invalid {label} host IP."))?;
    let allowed = match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local() || v6.is_unique_local(),
    };
    if !allowed {
        return Err(format!("{label} host IP must be a private local address."));
    }
    Ok(trimmed)
}

pub fn validate_local_lan_info(info: &mut LocalLanInfo) -> Result<(), String> {
    info.host_ip = validate_private_local_ip(&info.host_ip, "Direct LAN")?;
    Ok(())
}

pub fn validate_local_wifi_info(info: &mut LocalWifiInfo) -> Result<(), String> {
    if info.ssid.is_empty()
        || info.ssid.starts_with('-')
        || info.ssid.len() > 32
        || info.ssid.chars().any(|c| c.is_control())
    {
        return Err("Invalid direct Wi-Fi network name.".into());
    }
    if info.password.len() < 8
        || info.password.len() > 63
        || info.password.chars().any(|c| c.is_control())
    {
        return Err("Invalid direct Wi-Fi password length.".into());
    }
    if let Some(rp) = info.relay_pass.as_deref() {
        if rp.len() < 8
            || rp.len() > 128
            || rp.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("Invalid direct Wi-Fi relay password.".into());
        }
    }
    info.host_ip = validate_private_local_ip(&info.host_ip, "Direct Wi-Fi")?;
    Ok(())
}

/// Bounded transfer offer sent over the control channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfferPayload {
    pub v: u8,
    pub offer_id: String,
    pub sender_name: String,
    pub engine: OfferEngine,
    #[serde(default)]
    pub is_text: bool,
    pub secret_value: String,
    pub summary: String,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub item_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces_offer_id: Option<String>,
    #[serde(default)]
    pub peer_vpn: bool,
    #[serde(default)]
    pub uses_custom_relay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_wifi: Option<LocalWifiInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_lan: Option<LocalLanInfo>,
    pub timestamp_secs: u64,
    #[serde(default)]
    pub counter: u64,
    pub nonce: String,
}

pub fn validate_secret_value(engine: OfferEngine, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("Offer is missing a transfer code or ticket.".into());
    }
    if value.contains("://")
        || value.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\0')
    {
        return Err("Offer contains invalid characters in transfer code or ticket.".into());
    }
    match engine {
        OfferEngine::Croc => {
            if value.chars().count() < 7 || value.len() > MAX_CODE_CHARS {
                return Err("Croc offer code length is out of bounds.".into());
            }
            if value.to_ascii_lowercase().ends_with("esm") {
                return Err("Croc offer code cannot end with esm.".into());
            }
        }
        OfferEngine::EasySendMe => {
            if value.len() > MAX_CODE_CHARS {
                return Err("EasySendMe offer code is too long.".into());
            }
            let lower = value.to_ascii_lowercase();
            let base = lower
                .strip_suffix("-esm")
                .ok_or_else(|| "EasySendMe offer code must end with -esm.".to_string())?;
            if base.chars().count() < 7 {
                return Err("EasySendMe offer code is too short.".into());
            }
        }
        OfferEngine::Sendme => {
            if !value.starts_with("blob") || value.len() < 7 || value.len() > MAX_TICKET_CHARS {
                return Err("Sendme offer ticket is invalid or too long.".into());
            }
        }
    }
    Ok(())
}

pub fn validate_offer_payload(offer: &mut OfferPayload) -> Result<(), String> {
    if offer.v != PROTOCOL_VERSION {
        return Err(format!("Unsupported offer version: {}", offer.v));
    }
    if !is_valid_offer_id(&offer.offer_id) {
        return Err("Invalid offer ID.".into());
    }
    let _ = decode_fixed_b64::<16>(&offer.nonce, "offer nonce")?;
    offer.sender_name = sanitize_display_text(&offer.sender_name, MAX_NAME_CHARS);
    if offer.sender_name.is_empty() {
        offer.sender_name = "Unknown device".into();
    }
    offer.summary = sanitize_display_text(&offer.summary, MAX_SUMMARY_CHARS);
    if offer.summary.is_empty() {
        offer.summary = if offer.is_text { "Text message" } else { "Shared files" }.into();
    }
    offer.secret_value = offer.secret_value.trim().to_string();
    validate_secret_value(offer.engine, &offer.secret_value)?;
    if let Some(hash) = &mut offer.content_hash {
        let lower = hash.trim().to_ascii_lowercase();
        if !is_valid_hex_hash(&lower) {
            return Err("Invalid content hash format in offer.".into());
        }
        *hash = lower;
    }
    if offer.replaces_offer_id.as_deref().is_some_and(|r| !is_valid_offer_id(r)) {
        return Err("Invalid replacement offer ID.".into());
    }
    if let Some(wifi) = &mut offer.local_wifi {
        validate_local_wifi_info(wifi)?;
    }
    if let Some(lan) = &mut offer.local_lan {
        validate_local_lan_info(lan)?;
    }
    Ok(())
}

/// Hijack protection for replacement offers: same verified peer ID AND matching 64-hex content hash.
pub fn matches_replacement_offer(
    existing_peer_id: &str,
    existing_hash: Option<&str>,
    authenticated_peer_id: &str,
    incoming_hash: Option<&str>,
) -> bool {
    if existing_peer_id.is_empty() || existing_peer_id != authenticated_peer_id {
        return false;
    }
    let (Some(a), Some(b)) = (existing_hash, incoming_hash) else {
        return false;
    };
    let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    is_valid_hex_hash(&a) && is_valid_hex_hash(&b) && ct_eq(a.as_bytes(), b.as_bytes())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireControlEnvelope {
    Paired {
        peer_tag: String,
        nonce: String,
        ciphertext: String,
    },
    Unpaired {
        offer: OfferPayload,
    },
}

pub fn compute_offer_peer_tag(psk: &[u8; 32], tls_exporter: &[u8; 32]) -> String {
    let mut msg = [0u8; 22 + 32];
    msg[..22].copy_from_slice(b"databeam-offer-tag-v1\0");
    msg[22..].copy_from_slice(tls_exporter);
    hex_encode(&hmac_sha256(psk, &msg)[..16])
}

fn offer_aead_and_aad(psk: &[u8; 32], tls_exporter: &[u8; 32], peer_tag: &str) -> (Aes256Gcm, Vec<u8>) {
    let key = hkdf_sha256(psk, tls_exporter, b"databeam-offer-aead-v1");
    let mut aad = Vec::with_capacity(18 + peer_tag.len());
    aad.extend_from_slice(b"databeam-offer-v1\0");
    aad.extend_from_slice(peer_tag.as_bytes());
    (Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&*key)), aad)
}

pub fn seal_paired_offer(
    psk: &[u8; 32],
    tls_exporter: &[u8; 32],
    offer: &OfferPayload,
) -> Result<(WireControlEnvelope, String), String> {
    let plain = serde_json::to_vec(offer).map_err(|e| format!("Serialize offer failed: {e}"))?;
    if plain.len() > MAX_CONTROL_MSG_BYTES - 1024 {
        return Err("Offer exceeds control message size limit.".into());
    }
    let peer_tag = compute_offer_peer_tag(psk, tls_exporter);
    let (cipher, aad) = offer_aead_and_aad(psk, tls_exporter, &peer_tag);
    let nonce_bytes: [u8; 12] = rand::random();
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), Payload { msg: &plain, aad: &aad })
        .map_err(|_| "Offer encryption failed.".to_string())?;
    Ok((
        WireControlEnvelope::Paired {
            peer_tag: peer_tag.clone(),
            nonce: B64URL.encode(nonce_bytes),
            ciphertext: B64URL.encode(ct),
        },
        peer_tag,
    ))
}

pub fn open_paired_offer(
    psk: &[u8; 32],
    tls_exporter: &[u8; 32],
    peer_tag: &str,
    nonce_b64: &str,
    ciphertext_b64: &str,
) -> Result<OfferPayload, String> {
    let expected_tag = compute_offer_peer_tag(psk, tls_exporter);
    if !verify_hex_mac(peer_tag, &expected_tag) {
        return Err("Peer tag mismatch.".into());
    }
    let nonce = decode_fixed_b64::<12>(nonce_b64, "offer AEAD nonce")?;
    let ct = B64URL
        .decode(ciphertext_b64.trim())
        .map_err(|_| "Invalid offer ciphertext.".to_string())?;
    if ct.len() > MAX_CONTROL_MSG_BYTES {
        return Err("Offer ciphertext too large.".into());
    }
    let (cipher, aad) = offer_aead_and_aad(psk, tls_exporter, &expected_tag);
    let plain = cipher
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: &ct, aad: &aad })
        .map_err(|_| "Offer authentication failed.".to_string())?;
    if plain.len() > MAX_CONTROL_MSG_BYTES {
        return Err("Decrypted offer exceeds size cap.".into());
    }
    let mut offer: OfferPayload =
        serde_json::from_slice(&plain).map_err(|e| format!("Malformed offer JSON: {e}"))?;
    validate_offer_payload(&mut offer)?;
    Ok(offer)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfferAck {
    pub v: u8,
    pub accepted: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

pub fn sign_offer_ack(
    psk: &[u8; 32],
    tls_exporter: &[u8; 32],
    offer_nonce: &str,
    accepted: bool,
    reason: &str,
) -> String {
    let mut msg = Vec::with_capacity(22 + 32 + offer_nonce.len() + 2 + reason.len());
    msg.extend_from_slice(b"databeam-offer-ack-v1\0");
    msg.extend_from_slice(tls_exporter);
    msg.extend_from_slice(offer_nonce.as_bytes());
    msg.push(u8::from(accepted));
    msg.push(0);
    msg.extend_from_slice(reason.as_bytes());
    hex_encode(&hmac_sha256(psk, &msg))
}

pub fn verify_offer_ack(
    psk: &[u8; 32],
    tls_exporter: &[u8; 32],
    offer_nonce: &str,
    ack: &OfferAck,
) -> bool {
    ack.mac.as_deref().is_some_and(|mac| {
        verify_hex_mac(mac, &sign_offer_ack(psk, tls_exporter, offer_nonce, ack.accepted, &ack.reason))
    })
}

/// Replay protection: short timestamp window + bounded seen-nonce cache + monotonic paired counter.
#[derive(Default)]
pub struct ReplayGuard {
    peer_nonces: HashMap<String, VecDeque<String>>,
    peer_counters: HashMap<String, u64>,
    unpaired_nonces: VecDeque<String>,
}

impl ReplayGuard {
    pub fn seed_peer_counter(&mut self, peer_id: &str, last_rx_counter: u64) {
        let entry = self.peer_counters.entry(peer_id.to_string()).or_insert(0);
        *entry = (*entry).max(last_rx_counter);
    }

    fn check_window(timestamp_secs: u64, now_secs: u64) -> Result<(), String> {
        if (now_secs as i128 - timestamp_secs as i128).abs() > MAX_OFFER_SKEW_SECS as i128 {
            return Err("Offer timestamp is outside the allowed clock window.".into());
        }
        Ok(())
    }

    fn record_nonce(ring: &mut VecDeque<String>, nonce: &str, cap: usize) -> Result<(), String> {
        if ring.iter().any(|seen| seen == nonce) {
            return Err("Replayed offer nonce rejected.".into());
        }
        if ring.len() >= cap {
            ring.pop_front();
        }
        ring.push_back(nonce.to_string());
        Ok(())
    }

    pub fn check_and_record_paired(
        &mut self,
        peer_id: &str,
        timestamp_secs: u64,
        counter: u64,
        nonce: &str,
        now_secs: u64,
    ) -> Result<(), String> {
        Self::check_window(timestamp_secs, now_secs)?;
        let last = self.peer_counters.get(peer_id).copied().unwrap_or(0);
        if counter == 0 || counter <= last {
            return Err("Replayed or out-of-order offer counter rejected.".into());
        }
        let ring = self.peer_nonces.entry(peer_id.to_string()).or_default();
        Self::record_nonce(ring, nonce, MAX_SEEN_NONCES_PER_PEER)?;
        self.peer_counters.insert(peer_id.to_string(), counter);
        Ok(())
    }

    pub fn check_and_record_unpaired(
        &mut self,
        timestamp_secs: u64,
        nonce: &str,
        now_secs: u64,
    ) -> Result<(), String> {
        Self::check_window(timestamp_secs, now_secs)?;
        Self::record_nonce(&mut self.unpaired_nonces, nonce, MAX_UNPAIRED_NONCES)
    }

    pub fn revoke_peer(&mut self, peer_id: &str) {
        self.peer_nonces.remove(peer_id);
        self.peer_counters.remove(peer_id);
    }

    pub fn clear_all(&mut self) {
        self.peer_nonces.clear();
        self.peer_counters.clear();
        self.unpaired_nonces.clear();
    }
}

/// Rate limiter for incoming unpaired prompts (per IP + global).
pub struct UnpairedRateLimiter {
    per_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global: VecDeque<Instant>,
    window: Duration,
    max_per_ip: usize,
    max_global: usize,
}

impl Default for UnpairedRateLimiter {
    fn default() -> Self {
        Self {
            per_ip: HashMap::new(),
            global: VecDeque::new(),
            window: Duration::from_secs(30),
            max_per_ip: 3,
            max_global: 6,
        }
    }
}

impl UnpairedRateLimiter {
    pub fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        let cutoff = now.checked_sub(self.window).unwrap_or(now);
        while self.global.front().is_some_and(|&t| t < cutoff) {
            self.global.pop_front();
        }
        if self.global.len() >= self.max_global {
            return false;
        }
        self.per_ip.retain(|_, list| {
            while list.front().is_some_and(|&t| t < cutoff) {
                list.pop_front();
            }
            !list.is_empty()
        });
        let ip_list = self.per_ip.entry(ip).or_default();
        if ip_list.len() >= self.max_per_ip {
            return false;
        }
        ip_list.push_back(now);
        self.global.push_back(now);
        true
    }
}

// ── Pairing QR payload & handshake messages ────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingQrPayload {
    pub v: u8,
    pub k: String,
    pub t: String,
    pub e: u64,
    pub n: String,
    pub i: String,
    #[serde(default)]
    pub a: Vec<String>,
    #[serde(default)]
    pub w: u8,
}

#[derive(Debug, Clone)]
pub struct DecodedPairingQr {
    pub pair_psk: [u8; 32],
    pub token: [u8; 16],
    #[cfg_attr(not(test), allow(dead_code))]
    pub expires_at_secs: u64,
    pub host_name: String,
    pub pairing_endpoint_id: [u8; 32],
    pub lan_addrs: Vec<SocketAddr>,
    pub allow_wan: bool,
}

pub fn encode_pairing_qr(
    psk: &[u8; 32],
    token: &[u8; 16],
    expires_at_secs: u64,
    host_name: &str,
    pairing_endpoint_id: &[u8; 32],
    lan_addrs: &[SocketAddr],
    allow_wan: bool,
) -> Result<String, String> {
    let payload = PairingQrPayload {
        v: PROTOCOL_VERSION,
        k: B64URL.encode(psk),
        t: B64URL.encode(token),
        e: expires_at_secs,
        n: sanitize_display_text(host_name, 32),
        i: B64URL.encode(pairing_endpoint_id),
        a: lan_addrs.iter().take(6).map(|a| a.to_string()).collect(),
        w: u8::from(allow_wan),
    };
    let json = serde_json::to_vec(&payload).map_err(|e| format!("Encode pairing QR failed: {e}"))?;
    let encoded = format!("{PAIRING_CODE_PREFIX}{}", B64URL.encode(json));
    if encoded.len() > MAX_PAIRING_CODE_CHARS {
        return Err("Pairing code exceeds size limit.".into());
    }
    Ok(encoded)
}

pub fn decode_pairing_qr(raw: &str, now_secs: u64) -> Result<DecodedPairingQr, String> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_PAIRING_CODE_CHARS {
        return Err("Pairing code is too large.".into());
    }
    let b64 = trimmed
        .strip_prefix(PAIRING_CODE_PREFIX)
        .ok_or_else(|| "Not a DataBeam pairing code.".to_string())?;
    let bytes = B64URL
        .decode(b64)
        .map_err(|_| "Invalid pairing code encoding.".to_string())?;
    let payload: PairingQrPayload =
        serde_json::from_slice(&bytes).map_err(|_| "Malformed pairing code.".to_string())?;
    if payload.v != PROTOCOL_VERSION {
        return Err(format!("Unsupported pairing version: {}", payload.v));
    }
    if now_secs > payload.e {
        return Err("This pairing code has expired. Generate a new QR on the other device.".into());
    }
    let host_name = sanitize_display_text(&payload.n, MAX_NAME_CHARS);
    Ok(DecodedPairingQr {
        pair_psk: decode_fixed_b64(&payload.k, "pairing key")?,
        token: decode_fixed_b64(&payload.t, "pairing token")?,
        expires_at_secs: payload.e,
        host_name: if host_name.is_empty() { "DataBeam device".into() } else { host_name },
        pairing_endpoint_id: decode_fixed_b64(&payload.i, "pairing endpoint ID")?,
        lan_addrs: payload
            .a
            .iter()
            .take(8)
            .filter_map(|s| s.parse::<SocketAddr>().ok())
            .filter(|a| !a.ip().is_unspecified())
            .collect(),
        allow_wan: payload.w != 0,
    })
}

pub fn pair_confirm_code(psk: &[u8; 32], token: &[u8; 16], tls_exporter: &[u8; 32]) -> String {
    let mut salt = [0u8; 48];
    salt[..16].copy_from_slice(token);
    salt[16..].copy_from_slice(tls_exporter);
    let derived = hkdf_sha256(psk, &salt, b"databeam-pair-sas-v1");
    let num = u32::from_be_bytes([derived[0], derived[1], derived[2], derived[3]]) % 1_000_000;
    format!("{:03}-{:03}", num / 1000, num % 1000)
}

fn pair_proof(
    psk: &[u8; 32],
    label: &[u8],
    token: &[u8; 16],
    tls_exporter: &[u8; 32],
    extra: &[u8],
) -> String {
    let mut msg = Vec::with_capacity(label.len() + 16 + 32 + extra.len());
    msg.extend_from_slice(label);
    msg.extend_from_slice(token);
    msg.extend_from_slice(tls_exporter);
    msg.extend_from_slice(extra);
    hex_encode(&hmac_sha256(psk, &msg))
}

pub fn pair_request_proof(psk: &[u8; 32], token: &[u8; 16], tls_exporter: &[u8; 32], peer_name: &str) -> String {
    pair_proof(psk, b"pair-req\0", token, tls_exporter, peer_name.as_bytes())
}

pub fn pair_challenge_proof(psk: &[u8; 32], token: &[u8; 16], tls_exporter: &[u8; 32], host_name: &str) -> String {
    pair_proof(psk, b"pair-chal\0", token, tls_exporter, host_name.as_bytes())
}

pub fn pair_decision_proof(psk: &[u8; 32], token: &[u8; 16], tls_exporter: &[u8; 32], accepted: bool) -> String {
    pair_proof(psk, b"pair-dec\0", token, tls_exporter, &[u8::from(accepted)])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingRequest {
    pub v: u8,
    pub token: String,
    pub peer_name: String,
    pub proof_hmac: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingChallenge {
    pub v: u8,
    pub host_name: String,
    pub proof_hmac: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingDecision {
    pub v: u8,
    pub accepted: bool,
    pub proof_hmac: String,
}

pub fn verify_hex_mac(got_hex: &str, expected_hex: &str) -> bool {
    matches!((hex_decode(got_hex), hex_decode(expected_hex)), (Some(a), Some(b)) if ct_eq(&a, &b))
}

#[allow(clippy::too_many_arguments)]
pub fn build_offer_payload(
    offer_id: String,
    sender_name: &str,
    engine: OfferEngine,
    is_text: bool,
    secret_value: String,
    summary: &str,
    total_bytes: u64,
    item_count: u32,
    content_hash: Option<String>,
    replaces_offer_id: Option<String>,
    peer_vpn: bool,
    uses_custom_relay: bool,
    counter: u64,
) -> OfferPayload {
    OfferPayload {
        v: PROTOCOL_VERSION,
        offer_id,
        sender_name: sanitize_display_text(sender_name, MAX_NAME_CHARS),
        engine,
        is_text,
        secret_value,
        summary: sanitize_display_text(summary, MAX_SUMMARY_CHARS),
        total_bytes,
        item_count,
        content_hash,
        replaces_offer_id,
        peer_vpn,
        uses_custom_relay,
        local_wifi: None,
        local_lan: None,
        timestamp_secs: unix_now_secs(),
        counter,
        nonce: B64URL.encode(rand::random::<[u8; 16]>()),
    }
}

// ── Bounded QUIC stream framing (<= 64 KB) ─────────────────────────

pub async fn write_bounded_frame(
    send: &mut iroh::endpoint::SendStream,
    bytes: &[u8],
) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_CONTROL_MSG_BYTES {
        return Err("Control message exceeds 64 KB limit.".into());
    }
    let len = (bytes.len() as u32).to_be_bytes();
    tokio::time::timeout(DEFAULT_FRAME_TIMEOUT, async {
        send.write_all(&len)
            .await
            .map_err(|e| format!("Write frame length failed: {e}"))?;
        send.write_all(bytes)
            .await
            .map_err(|e| format!("Write frame body failed: {e}"))?;
        Ok(())
    })
    .await
    .map_err(|_| "Timed out sending control message.".to_string())?
}

pub async fn read_bounded_frame_with_timeout(
    recv: &mut iroh::endpoint::RecvStream,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let cap = max_bytes.min(MAX_CONTROL_MSG_BYTES);
    tokio::time::timeout(timeout, async {
        let mut len_buf = [0u8; 4];
        recv.read_exact(&mut len_buf)
            .await
            .map_err(|e| format!("Read frame length failed: {e}"))?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > cap {
            return Err(format!("Control frame rejected (size {len} exceeds {cap} bytes)."));
        }
        let mut buf = vec![0u8; len];
        recv.read_exact(&mut buf)
            .await
            .map_err(|e| format!("Read frame body failed: {e}"))?;
        Ok(buf)
    })
    .await
    .map_err(|_| "Timed out reading control message.".to_string())?
}

pub async fn read_bounded_frame(
    recv: &mut iroh::endpoint::RecvStream,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    read_bounded_frame_with_timeout(recv, max_bytes, DEFAULT_FRAME_TIMEOUT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_offer(ts: u64, counter: u64) -> OfferPayload {
        build_offer_payload(
            "offer-01".into(),
            "Alice \u{202e}PC\n",
            OfferEngine::Sendme,
            false,
            "blobabc123456".into(),
            "notes.txt\x07\t(+1 more)",
            1024,
            2,
            Some("a".repeat(64)),
            None,
            false,
            false,
            counter,
        )
        .tap_ts(ts)
    }

    trait OfferTestExt {
        fn tap_ts(self, ts: u64) -> Self;
    }
    impl OfferTestExt for OfferPayload {
        fn tap_ts(mut self, ts: u64) -> Self {
            self.timestamp_secs = ts;
            self
        }
    }

    #[test]
    fn seal_open_paired_offer_and_ack_binding() {
        let (psk, other, exp, bad_exp) = ([0x11u8; 32], [0x22u8; 32], [0x33u8; 32], [0x44u8; 32]);
        let offer = sample_offer(unix_now_secs(), 10);
        let (WireControlEnvelope::Paired { peer_tag, nonce, ciphertext }, _) =
            seal_paired_offer(&psk, &exp, &offer).unwrap()
        else {
            panic!("expected Paired");
        };
        let opened = open_paired_offer(&psk, &exp, &peer_tag, &nonce, &ciphertext).unwrap();
        assert_eq!(opened.sender_name, "Alice PC");
        assert_eq!(opened.summary, "notes.txt (+1 more)");
        assert!(open_paired_offer(&other, &exp, &peer_tag, &nonce, &ciphertext).is_err());
        assert!(open_paired_offer(&psk, &bad_exp, &peer_tag, &nonce, &ciphertext).is_err());

        let ack = OfferAck {
            v: 1,
            accepted: true,
            reason: "queued".into(),
            mac: Some(sign_offer_ack(&psk, &exp, &offer.nonce, true, "queued")),
        };
        assert!(verify_offer_ack(&psk, &exp, &offer.nonce, &ack));
        assert!(!verify_offer_ack(&other, &exp, &offer.nonce, &ack));
        assert!(!verify_offer_ack(&psk, &bad_exp, &offer.nonce, &ack));
    }

    #[test]
    fn replay_replacement_validation_and_rate_limiter() {
        let now = 1_700_000_000;
        let mut g = ReplayGuard::default();
        assert!(g.check_and_record_paired("p1", now, 100, "n1", now).is_ok());
        assert!(g.check_and_record_paired("p1", now, 101, "n1", now).is_err());
        assert!(g.check_and_record_paired("p1", now, 100, "n2", now).is_err());
        assert!(g.check_and_record_paired("p1", now - 200, 102, "n3", now).is_err());
        assert!(g.check_and_record_paired("p2", now, 5, "m1", now).is_ok());
        g.revoke_peer("p1");
        assert!(g.check_and_record_paired("p2", now, 5, "m2", now).is_err());
        assert!(g.check_and_record_paired("p1", now, 1, "n1", now).is_ok());

        let (h1, h2) = ("a".repeat(64), "b".repeat(64));
        assert!(matches_replacement_offer("p1", Some(&h1), "p1", Some(&h1)));
        assert!(!matches_replacement_offer("p1", Some(&h1), "p2", Some(&h1)));
        assert!(!matches_replacement_offer("p1", Some(&h1), "p1", Some(&h2)));
        assert!(!matches_replacement_offer("p1", None, "p1", Some(&h1)));

        assert!(validate_secret_value(OfferEngine::Croc, "1234-word-cat").is_ok());
        assert!(validate_secret_value(OfferEngine::Croc, "1234-word-esm").is_err());
        assert!(validate_secret_value(OfferEngine::Croc, "https://evil.test/x").is_err());
        assert!(validate_secret_value(OfferEngine::EasySendMe, "1234-word-esm").is_ok());
        assert!(validate_secret_value(OfferEngine::EasySendMe, "short-esm").is_err());
        assert!(validate_secret_value(OfferEngine::Sendme, "blobabcdefg").is_ok());
        assert!(validate_secret_value(OfferEngine::Sendme, "notablob123").is_err());
        assert!(validate_secret_value(OfferEngine::Sendme, &format!("blob{}", "a".repeat(MAX_TICKET_CHARS + 1))).is_err());

        let mut rl = UnpairedRateLimiter::default();
        let t = Instant::now();
        let (ip1, ip2, ip3): (IpAddr, IpAddr, IpAddr) = (
            "192.168.1.10".parse().unwrap(),
            "192.168.1.11".parse().unwrap(),
            "192.168.1.12".parse().unwrap(),
        );
        assert!(rl.allow(ip1, t) && rl.allow(ip1, t) && rl.allow(ip1, t) && !rl.allow(ip1, t));
        assert!(rl.allow(ip2, t) && rl.allow(ip2, t) && rl.allow(ip2, t) && !rl.allow(ip3, t));
        assert!(rl.allow(ip1, t + Duration::from_secs(31)));
    }

    #[test]
    fn pairing_qr_roundtrip_and_expiry() {
        let now = 1_700_000_000;
        let addrs: Vec<SocketAddr> = vec!["192.168.1.5:42424".parse().unwrap()];
        let qr = encode_pairing_qr(&[7u8; 32], &[8u8; 16], now + 180, "My\u{202e}PC", &[9u8; 32], &addrs, true).unwrap();
        assert!(qr.starts_with(PAIRING_CODE_PREFIX));
        let dec = decode_pairing_qr(&qr, now + 10).unwrap();
        assert_eq!((dec.pair_psk, dec.token, dec.host_name.as_str(), dec.pairing_endpoint_id, dec.allow_wan), ([7u8; 32], [8u8; 16], "MyPC", [9u8; 32], true));
        assert_eq!(dec.lan_addrs, addrs);
        assert!(decode_pairing_qr(&qr, now + 181).is_err());
        assert!(decode_pairing_qr("invalid", now).is_err());
    }

    #[test]
    fn local_wifi_validation_and_redacted_debug() {
        let mut ok = LocalWifiInfo {
            ssid: "AndroidShare_4242".into(),
            password: "super-secret-password".into(),
            host_ip: " 192.168.49.1 ".into(),
            relay_pass: Some("ephemeral-relay-pass".into()),
        };
        assert!(validate_local_wifi_info(&mut ok).is_ok());
        assert_eq!(ok.host_ip, "192.168.49.1");
        let dbg = format!("{ok:?}");
        assert!(dbg.contains("<redacted>") && !dbg.contains("super-secret-password") && !dbg.contains("ephemeral-relay-pass"));

        for bad in [
            LocalWifiInfo { ssid: "".into(), password: "password123".into(), host_ip: "192.168.49.1".into(), relay_pass: None },
            LocalWifiInfo { ssid: "-leading-dash".into(), password: "password123".into(), host_ip: "192.168.49.1".into(), relay_pass: None },
            LocalWifiInfo { ssid: "bad\nssid".into(), password: "password123".into(), host_ip: "192.168.49.1".into(), relay_pass: None },
            LocalWifiInfo { ssid: "ok".into(), password: "short".into(), host_ip: "192.168.49.1".into(), relay_pass: None },
            LocalWifiInfo { ssid: "ok".into(), password: "password123".into(), host_ip: "127.0.0.1".into(), relay_pass: None },
            LocalWifiInfo { ssid: "ok".into(), password: "password123".into(), host_ip: "8.8.8.8".into(), relay_pass: None },
            LocalWifiInfo { ssid: "ok".into(), password: "password123".into(), host_ip: "0.0.0.0".into(), relay_pass: None },
            LocalWifiInfo { ssid: "ok".into(), password: "password123".into(), host_ip: "192.168.49.1".into(), relay_pass: Some("short".into()) },
            LocalWifiInfo { ssid: "ok".into(), password: "password123".into(), host_ip: "192.168.49.1".into(), relay_pass: Some("has space pass".into()) },
        ] {
            let mut bad = bad;
            assert!(validate_local_wifi_info(&mut bad).is_err(), "should reject {bad:?}");
        }

        let mut lan_ok = LocalLanInfo { host_ip: " 192.168.1.50 ".into() };
        assert!(validate_local_lan_info(&mut lan_ok).is_ok());
        assert_eq!(lan_ok.host_ip, "192.168.1.50");
        for bad_ip in ["", "127.0.0.1", "8.8.8.8", "0.0.0.0", "example.com"] {
            let mut bad = LocalLanInfo { host_ip: bad_ip.into() };
            assert!(validate_local_lan_info(&mut bad).is_err(), "should reject {bad_ip}");
        }
    }
}
