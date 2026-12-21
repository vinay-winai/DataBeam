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
pub const SERVICE_TYPE_NSD: &str = "_databeam._udp.";

pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_CONTROL_MSG_BYTES: usize = 65_536;
pub const MAX_NAME_CHARS: usize = 48;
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

const TLS_EXPORT_PAIR_LABEL: &[u8] = b"databeam-pair-handshake-v1";
const TLS_EXPORT_OFFER_LABEL: &[u8] = b"databeam-offer-handshake-v1";

pub fn export_pair_tls_secret(conn: &iroh::endpoint::Connection) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, TLS_EXPORT_PAIR_LABEL, &[])
        .map_err(|e| format!("TLS exporter failed: {e:?}"))?;
    Ok(out)
}

pub fn export_offer_tls_secret(conn: &iroh::endpoint::Connection) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    conn.export_keying_material(&mut out, TLS_EXPORT_OFFER_LABEL, &[])
        .map_err(|e| format!("TLS exporter failed: {e:?}"))?;
    Ok(out)
}

/// Strips control chars and BiDi override runes, collapses whitespace, and caps length.
pub fn sanitize_display_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars * 4));
    let mut prev_space = true;
    let mut count = 0usize;
    for ch in input.chars() {
        let is_bidi = matches!(
            ch,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{061c}'
        );
        if is_bidi {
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

    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "croc" => Some(Self::Croc),
            "sendme" => Some(Self::Sendme),
            "easysendme" | "easy_send_me" | "eazysendme" => Some(Self::EasySendMe),
            _ => None,
        }
    }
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
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\0')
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
            let Some(base) = lower.strip_suffix("-esm") else {
                return Err("EasySendMe offer code must end with -esm.".into());
            };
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
    if offer.offer_id.is_empty()
        || offer.offer_id.len() > 64
        || !offer
            .offer_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid offer ID.".into());
    }
    let nonce_bytes = B64URL
        .decode(offer.nonce.trim())
        .map_err(|_| "Invalid offer nonce encoding.".to_string())?;
    if nonce_bytes.len() != 16 {
        return Err("Invalid offer nonce length.".into());
    }
    offer.sender_name = sanitize_display_text(&offer.sender_name, MAX_NAME_CHARS);
    if offer.sender_name.is_empty() {
        offer.sender_name = "Unknown device".to_string();
    }
    offer.summary = sanitize_display_text(&offer.summary, MAX_SUMMARY_CHARS);
    if offer.summary.is_empty() {
        offer.summary = if offer.is_text {
            "Text message".to_string()
        } else {
            "Shared files".to_string()
        };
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
    if let Some(replaces) = &offer.replaces_offer_id {
        if replaces.is_empty()
            || replaces.len() > 64
            || !replaces
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("Invalid replacement offer ID.".into());
        }
    }
    Ok(())
}

/// Hijack protection for replacement offers: requires both authentication under the exact same
/// `pair_psk` (same verified peer ID) AND a matching 64-hex content hash.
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
    let a = a.trim().to_ascii_lowercase();
    let b = b.trim().to_ascii_lowercase();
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
    let mac = hmac_sha256(psk, &msg);
    hex_encode(&mac[..16])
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
    let key = hkdf_sha256(psk, tls_exporter, b"databeam-offer-aead-v1");
    let nonce_bytes: [u8; 12] = rand::random();
    let mut aad = Vec::with_capacity(18 + peer_tag.len());
    aad.extend_from_slice(b"databeam-offer-v1\0");
    aad.extend_from_slice(peer_tag.as_bytes());
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&*key));
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), Payload { msg: &plain, aad: &aad })
        .map_err(|_| "Offer encryption failed.".to_string())?;
    let env = WireControlEnvelope::Paired {
        peer_tag: peer_tag.clone(),
        nonce: B64URL.encode(nonce_bytes),
        ciphertext: B64URL.encode(ct),
    };
    Ok((env, peer_tag))
}

pub fn open_paired_offer(
    psk: &[u8; 32],
    tls_exporter: &[u8; 32],
    peer_tag: &str,
    nonce_b64: &str,
    ciphertext_b64: &str,
) -> Result<OfferPayload, String> {
    let expected_tag = compute_offer_peer_tag(psk, tls_exporter);
    let (Some(got), Some(exp)) = (hex_decode(peer_tag), hex_decode(&expected_tag)) else {
        return Err("Invalid offer peer tag encoding.".into());
    };
    if !ct_eq(&got, &exp) {
        return Err("Peer tag mismatch.".into());
    }
    let nonce_vec = B64URL
        .decode(nonce_b64.trim())
        .map_err(|_| "Invalid offer AEAD nonce.".to_string())?;
    if nonce_vec.len() != 12 {
        return Err("Invalid offer AEAD nonce length.".into());
    }
    let ct = B64URL
        .decode(ciphertext_b64.trim())
        .map_err(|_| "Invalid offer ciphertext.".to_string())?;
    if ct.len() > MAX_CONTROL_MSG_BYTES {
        return Err("Offer ciphertext too large.".into());
    }
    let key = hkdf_sha256(psk, tls_exporter, b"databeam-offer-aead-v1");
    let mut aad = Vec::with_capacity(18 + expected_tag.len());
    aad.extend_from_slice(b"databeam-offer-v1\0");
    aad.extend_from_slice(expected_tag.as_bytes());
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&*key));
    let plain = cipher
        .decrypt(Nonce::from_slice(&nonce_vec), Payload { msg: &ct, aad: &aad })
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
    let Some(mac_hex) = ack.mac.as_deref() else {
        return false;
    };
    let expected = sign_offer_ack(psk, tls_exporter, offer_nonce, ack.accepted, &ack.reason);
    match (hex_decode(mac_hex), hex_decode(&expected)) {
        (Some(a), Some(b)) => ct_eq(&a, &b),
        _ => false,
    }
}

/// Replay protection: short timestamp window + bounded seen-nonce cache + monotonic counter for paired peers.
#[derive(Default)]
pub struct ReplayGuard {
    peer_nonces: HashMap<String, VecDeque<String>>,
    peer_counters: HashMap<String, u64>,
    unpaired_nonces: VecDeque<String>,
}

impl ReplayGuard {
    pub fn seed_peer_counter(&mut self, peer_id: &str, last_rx_counter: u64) {
        let entry = self.peer_counters.entry(peer_id.to_string()).or_insert(0);
        if last_rx_counter > *entry {
            *entry = last_rx_counter;
        }
    }

    pub fn check_and_record_paired(
        &mut self,
        peer_id: &str,
        timestamp_secs: u64,
        counter: u64,
        nonce: &str,
        now_secs: u64,
    ) -> Result<(), String> {
        let skew = (now_secs as i128 - timestamp_secs as i128).abs();
        if skew > MAX_OFFER_SKEW_SECS as i128 {
            return Err("Offer timestamp is outside the allowed clock window.".into());
        }
        let last = self.peer_counters.get(peer_id).copied().unwrap_or(0);
        if counter == 0 || counter <= last {
            return Err("Replayed or out-of-order offer counter rejected.".into());
        }
        let ring = self.peer_nonces.entry(peer_id.to_string()).or_default();
        if ring.iter().any(|seen| seen == nonce) {
            return Err("Replayed offer nonce rejected.".into());
        }
        if ring.len() >= MAX_SEEN_NONCES_PER_PEER {
            ring.pop_front();
        }
        ring.push_back(nonce.to_string());
        self.peer_counters.insert(peer_id.to_string(), counter);
        Ok(())
    }

    pub fn check_and_record_unpaired(
        &mut self,
        timestamp_secs: u64,
        nonce: &str,
        now_secs: u64,
    ) -> Result<(), String> {
        let skew = (now_secs as i128 - timestamp_secs as i128).abs();
        if skew > MAX_OFFER_SKEW_SECS as i128 {
            return Err("Offer timestamp is outside the allowed clock window.".into());
        }
        if self.unpaired_nonces.iter().any(|seen| seen == nonce) {
            return Err("Replayed offer nonce rejected.".into());
        }
        if self.unpaired_nonces.len() >= MAX_UNPAIRED_NONCES {
            self.unpaired_nonces.pop_front();
        }
        self.unpaired_nonces.push_back(nonce.to_string());
        Ok(())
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
        a: lan_addrs
            .iter()
            .take(6)
            .map(|addr| addr.to_string())
            .collect(),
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
    let pair_psk: [u8; 32] = B64URL
        .decode(payload.k.trim())
        .map_err(|_| "Invalid pairing key encoding.".to_string())?
        .try_into()
        .map_err(|_| "Invalid pairing key length.".to_string())?;
    let token: [u8; 16] = B64URL
        .decode(payload.t.trim())
        .map_err(|_| "Invalid pairing token encoding.".to_string())?
        .try_into()
        .map_err(|_| "Invalid pairing token length.".to_string())?;
    let pairing_endpoint_id: [u8; 32] = B64URL
        .decode(payload.i.trim())
        .map_err(|_| "Invalid pairing endpoint ID encoding.".to_string())?
        .try_into()
        .map_err(|_| "Invalid pairing endpoint ID length.".to_string())?;
    let lan_addrs: Vec<SocketAddr> = payload
        .a
        .iter()
        .take(8)
        .filter_map(|s| s.parse::<SocketAddr>().ok())
        .filter(|addr| !addr.ip().is_unspecified())
        .collect();
    let host_name = {
        let s = sanitize_display_text(&payload.n, MAX_NAME_CHARS);
        if s.is_empty() {
            "DataBeam device".to_string()
        } else {
            s
        }
    };
    Ok(DecodedPairingQr {
        pair_psk,
        token,
        expires_at_secs: payload.e,
        host_name,
        pairing_endpoint_id,
        lan_addrs,
        allow_wan: payload.w != 0,
    })
}

pub fn pair_confirm_code(psk: &[u8; 32], token: &[u8; 16], tls_exporter: &[u8; 32]) -> String {
    let mut salt = [0u8; 16 + 32];
    salt[..16].copy_from_slice(token);
    salt[16..].copy_from_slice(tls_exporter);
    let derived = hkdf_sha256(psk, &salt, b"databeam-pair-sas-v1");
    let num = u32::from_be_bytes([derived[0], derived[1], derived[2], derived[3]]) % 1_000_000;
    format!("{:03}-{:03}", num / 1000, num % 1000)
}

pub fn pair_request_proof(
    psk: &[u8; 32],
    token: &[u8; 16],
    tls_exporter: &[u8; 32],
    peer_name: &str,
) -> String {
    let mut msg = Vec::with_capacity(9 + 16 + 32 + peer_name.len());
    msg.extend_from_slice(b"pair-req\0");
    msg.extend_from_slice(token);
    msg.extend_from_slice(tls_exporter);
    msg.extend_from_slice(peer_name.as_bytes());
    hex_encode(&hmac_sha256(psk, &msg))
}

pub fn pair_challenge_proof(
    psk: &[u8; 32],
    token: &[u8; 16],
    tls_exporter: &[u8; 32],
    host_name: &str,
) -> String {
    let mut msg = Vec::with_capacity(10 + 16 + 32 + host_name.len());
    msg.extend_from_slice(b"pair-chal\0");
    msg.extend_from_slice(token);
    msg.extend_from_slice(tls_exporter);
    msg.extend_from_slice(host_name.as_bytes());
    hex_encode(&hmac_sha256(psk, &msg))
}

pub fn pair_decision_proof(
    psk: &[u8; 32],
    token: &[u8; 16],
    tls_exporter: &[u8; 32],
    accepted: bool,
) -> String {
    let mut msg = Vec::with_capacity(9 + 16 + 32 + 1);
    msg.extend_from_slice(b"pair-dec\0");
    msg.extend_from_slice(token);
    msg.extend_from_slice(tls_exporter);
    msg.push(u8::from(accepted));
    hex_encode(&hmac_sha256(psk, &msg))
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
    match (hex_decode(got_hex), hex_decode(expected_hex)) {
        (Some(a), Some(b)) => ct_eq(&a, &b),
        _ => false,
    }
}

pub fn new_offer_nonce_b64() -> String {
    let bytes: [u8; 16] = rand::random();
    B64URL.encode(bytes)
}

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
        timestamp_secs: unix_now_secs(),
        counter,
        nonce: new_offer_nonce_b64(),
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
    tokio::time::timeout(Duration::from_secs(10), async {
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

pub async fn read_bounded_frame(
    recv: &mut iroh::endpoint::RecvStream,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let cap = max_bytes.min(MAX_CONTROL_MSG_BYTES);
    tokio::time::timeout(Duration::from_secs(10), async {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_offer(ts: u64, counter: u64) -> OfferPayload {
        OfferPayload {
            v: 1,
            offer_id: "offer-01".into(),
            sender_name: "Alice \u{202e}PC\n".into(),
            engine: OfferEngine::Sendme,
            is_text: false,
            secret_value: "blobabc123456".into(),
            summary: "notes.txt\x07\t(+1 more)".into(),
            total_bytes: 1024,
            item_count: 2,
            content_hash: Some("a".repeat(64)),
            replaces_offer_id: None,
            peer_vpn: false,
            uses_custom_relay: false,
            timestamp_secs: ts,
            counter,
            nonce: new_offer_nonce_b64(),
        }
    }

    #[test]
    fn seal_open_paired_offer_and_ack_binding() {
        let psk = [0x11u8; 32];
        let other = [0x22u8; 32];
        let exporter = [0x33u8; 32];
        let wrong_exporter = [0x44u8; 32];
        let offer = sample_offer(unix_now_secs(), 10);
        let (env, _tag) = seal_paired_offer(&psk, &exporter, &offer).unwrap();
        let WireControlEnvelope::Paired { peer_tag, nonce, ciphertext } = env else {
            panic!("expected Paired");
        };
        let opened = open_paired_offer(&psk, &exporter, &peer_tag, &nonce, &ciphertext).unwrap();
        assert_eq!(opened.sender_name, "Alice PC");
        assert_eq!(opened.summary, "notes.txt (+1 more)");
        assert!(open_paired_offer(&other, &exporter, &peer_tag, &nonce, &ciphertext).is_err());
        assert!(open_paired_offer(&psk, &wrong_exporter, &peer_tag, &nonce, &ciphertext).is_err());

        let ack = OfferAck {
            v: 1,
            accepted: true,
            reason: "queued".into(),
            mac: Some(sign_offer_ack(&psk, &exporter, &offer.nonce, true, "queued")),
        };
        assert!(verify_offer_ack(&psk, &exporter, &offer.nonce, &ack));
        assert!(!verify_offer_ack(&other, &exporter, &offer.nonce, &ack));
        assert!(!verify_offer_ack(&psk, &wrong_exporter, &offer.nonce, &ack));
    }

    #[test]
    fn replay_guard_rejects_expired_duplicate_and_out_of_order() {
        let mut g = ReplayGuard::default();
        let now = 1_700_000_000;
        assert!(g.check_and_record_paired("p1", now, 100, "n1", now).is_ok());
        // Duplicate nonce
        assert!(g.check_and_record_paired("p1", now, 101, "n1", now).is_err());
        // Out of order / replayed counter
        assert!(g.check_and_record_paired("p1", now, 100, "n2", now).is_err());
        // Expired timestamp
        assert!(g.check_and_record_paired("p1", now - 200, 102, "n3", now).is_err());
        // Revoking removes state cleanly without touching p2
        assert!(g.check_and_record_paired("p2", now, 5, "m1", now).is_ok());
        g.revoke_peer("p1");
        assert!(g.check_and_record_paired("p2", now, 5, "m2", now).is_err());
        assert!(g.check_and_record_paired("p1", now, 1, "n1", now).is_ok());
    }

    #[test]
    fn replacement_offer_requires_same_peer_and_matching_hash() {
        let h1 = "a".repeat(64);
        let h2 = "b".repeat(64);
        assert!(matches_replacement_offer("p1", Some(&h1), "p1", Some(&h1)));
        assert!(!matches_replacement_offer("p1", Some(&h1), "p2", Some(&h1)));
        assert!(!matches_replacement_offer("p1", Some(&h1), "p1", Some(&h2)));
        assert!(!matches_replacement_offer("p1", None, "p1", Some(&h1)));
        assert!(!matches_replacement_offer("p1", Some(&h1), "p1", None));
    }

    #[test]
    fn validation_rejects_oversized_or_malformed_secret_values() {
        assert!(validate_secret_value(OfferEngine::Croc, "1234-word-cat").is_ok());
        assert!(validate_secret_value(OfferEngine::Croc, "1234-word-esm").is_err());
        assert!(validate_secret_value(OfferEngine::Croc, "https://evil.test/x").is_err());
        assert!(validate_secret_value(OfferEngine::EasySendMe, "1234-word-esm").is_ok());
        assert!(validate_secret_value(OfferEngine::EasySendMe, "short-esm").is_err());
        assert!(validate_secret_value(OfferEngine::Sendme, "blobabcdefg").is_ok());
        assert!(validate_secret_value(OfferEngine::Sendme, "notablob123").is_err());
        let huge = format!("blob{}", "a".repeat(MAX_TICKET_CHARS + 1));
        assert!(validate_secret_value(OfferEngine::Sendme, &huge).is_err());
    }

    #[test]
    fn pairing_qr_roundtrip_and_expiry() {
        let now = 1_700_000_000;
        let psk = [7u8; 32];
        let tok = [8u8; 16];
        let eid = [9u8; 32];
        let addrs: Vec<SocketAddr> = vec!["192.168.1.5:42424".parse().unwrap()];
        let qr = encode_pairing_qr(&psk, &tok, now + 180, "My\u{202e}PC", &eid, &addrs, true).unwrap();
        assert!(qr.starts_with(PAIRING_CODE_PREFIX));
        let dec = decode_pairing_qr(&qr, now + 10).unwrap();
        assert_eq!(dec.pair_psk, psk);
        assert_eq!(dec.token, tok);
        assert_eq!(dec.host_name, "MyPC");
        assert_eq!(dec.pairing_endpoint_id, eid);
        assert_eq!(dec.lan_addrs, addrs);
        assert!(dec.allow_wan);
        assert!(decode_pairing_qr(&qr, now + 181).is_err());
        assert!(decode_pairing_qr("invalid", now).is_err());
    }

    #[test]
    fn rate_limiter_caps_per_ip_and_global() {
        let mut rl = UnpairedRateLimiter::default();
        let now = Instant::now();
        let ip1: IpAddr = "192.168.1.10".parse().unwrap();
        let ip2: IpAddr = "192.168.1.11".parse().unwrap();
        let ip3: IpAddr = "192.168.1.12".parse().unwrap();
        assert!(rl.allow(ip1, now));
        assert!(rl.allow(ip1, now));
        assert!(rl.allow(ip1, now));
        assert!(!rl.allow(ip1, now));
        assert!(rl.allow(ip2, now));
        assert!(rl.allow(ip2, now));
        assert!(rl.allow(ip2, now));
        assert!(!rl.allow(ip3, now));
        assert!(rl.allow(ip1, now + Duration::from_secs(31)));
    }
}
