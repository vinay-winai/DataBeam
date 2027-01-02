//! Paired device identities, rotating LAN HMAC tags, and per-pair rotating WAN keys.
//!
//! No global persistent `iroh` `SecretKey` or `EndpointId` is ever stored here. Each paired
//! peer gets an independent 32-byte `pair_psk` stored encrypted at rest by the host platform.

use crate::pairing::protocol::{sanitize_display_text, MAX_NAME_CHARS};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::Zeroizing;

pub const LAN_BUCKET_SECS: u64 = 300;
pub const WAN_BUCKET_SECS: u64 = 86_400;
pub const WAN_ROLLOVER_OVERLAP_SECS: u64 = 600;
pub const MAX_WAN_LISTENER_SLOTS: usize = 10;
pub const MAX_LAN_TXT_TAGS: usize = 36;
pub const LAN_TAGS_PER_TXT_ENTRY: usize = 12;

/// Controls incoming pairing/offer reachability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryMode {
    Off,
    #[default]
    PairedOnly,
    EveryoneOnLan,
}

impl DiscoveryMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::PairedOnly, Self::EveryoneOnLan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::PairedOnly => "Paired only",
            Self::EveryoneOnLan => "Everyone on LAN (Accept/Decline)",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::PairedOnly => "paired_only",
            Self::EveryoneOnLan => "everyone_on_lan",
        }
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "everyone_on_lan" | "everyone" => Self::EveryoneOnLan,
            _ => Self::PairedOnly,
        }
    }
}

/// Per-paired-device receive handling policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PeerPolicy {
    #[default]
    Ask,
    AutoAccept,
}

/// Role assigned during QR pairing so both sides derive distinct directional WAN keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairRole {
    /// Device that displayed the pairing QR / code.
    Initiator,
    /// Device that scanned or pasted the pairing QR / code.
    Responder,
}

impl PairRole {
    pub fn peer_role(self) -> Self {
        match self {
            Self::Initiator => Self::Responder,
            Self::Responder => Self::Initiator,
        }
    }

    pub fn byte(self) -> u8 {
        match self {
            Self::Initiator => 0,
            Self::Responder => 1,
        }
    }
}

mod psk_serde {
    use super::*;

    pub fn serialize<S: Serializer>(val: &Zeroizing<[u8; 32]>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&B64URL.encode(&**val))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<[u8; 32]>, D::Error> {
        let raw = String::deserialize(d)?;
        let bytes = B64URL.decode(raw.trim()).map_err(serde::de::Error::custom)?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("pair_psk must be 32 bytes"))?;
        Ok(Zeroizing::new(arr))
    }
}

/// Persisted paired peer record (always stored inside platform encrypted storage).
#[derive(Clone, Serialize, Deserialize)]
pub struct PairedPeer {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(with = "psk_serde")]
    pub pair_psk: Zeroizing<[u8; 32]>,
    pub role: PairRole,
    #[serde(default)]
    pub policy: PeerPolicy,
    #[serde(default)]
    pub pinned: bool,
    pub paired_at_secs: u64,
    #[serde(default)]
    pub last_wan_used_secs: u64,
    #[serde(default)]
    pub last_rx_counter: u64,
    #[serde(default)]
    pub last_tx_counter: u64,
}

impl fmt::Debug for PairedPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairedPeer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("nickname", &self.nickname)
            .field("pair_psk", &"[redacted]")
            .field("role", &self.role)
            .field("policy", &self.policy)
            .field("pinned", &self.pinned)
            .field("paired_at_secs", &self.paired_at_secs)
            .field("last_wan_used_secs", &self.last_wan_used_secs)
            .field("last_rx_counter", &self.last_rx_counter)
            .field("last_tx_counter", &self.last_tx_counter)
            .finish()
    }
}

impl PairedPeer {
    /// Display label: local nickname if set, otherwise the peer's original device name.
    pub fn display_name(&self) -> &str {
        self.nickname
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.name)
    }

    pub fn effective_mru_secs(&self) -> u64 {
        self.last_wan_used_secs.max(self.paired_at_secs)
    }

    pub fn next_tx_counter(&mut self, now_ms: u64) -> u64 {
        let next = now_ms.max(self.last_tx_counter.saturating_add(1)).max(1);
        self.last_tx_counter = next;
        next
    }
}

/// Validate a local nickname for `peer_id` against all other paired peers' effective
/// display names (case-insensitive). Blank input clears the nickname (`Ok(None)`).
/// Matching this peer's own original name also normalizes to `Ok(None)`.
pub fn validate_peer_nickname(
    peers: &[PairedPeer],
    peer_id: &str,
    raw: &str,
) -> Result<Option<String>, String> {
    let cleaned = sanitize_display_text(raw, MAX_NAME_CHARS);
    if cleaned.is_empty() {
        return Ok(None);
    }
    let cleaned_lower = cleaned.to_lowercase();
    if let Some(self_peer) = peers.iter().find(|p| p.id == peer_id) {
        if self_peer.name.trim().to_lowercase() == cleaned_lower {
            return Ok(None);
        }
    }
    if peers.iter().any(|p| {
        p.id != peer_id
            && (p.display_name().trim().to_lowercase() == cleaned_lower
                || p.nickname
                    .as_deref()
                    .is_some_and(|n| n.trim().to_lowercase() == cleaned_lower))
    }) {
        return Err("Another paired device already uses that name.".to_string());
    }
    Ok(Some(cleaned))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDevicesStore {
    #[serde(default = "default_store_version")]
    pub version: u8,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub discovery_mode: DiscoveryMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everyone_until_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub wan_enabled: bool,
    #[serde(default)]
    pub peers: Vec<PairedPeer>,
}

fn default_store_version() -> u8 {
    1
}

fn default_true() -> bool {
    true
}

impl Default for PairedDevicesStore {
    fn default() -> Self {
        Self {
            version: 1,
            device_name: default_device_name(),
            discovery_mode: DiscoveryMode::PairedOnly,
            everyone_until_secs: None,
            wan_enabled: true,
            peers: Vec::new(),
        }
    }
}

pub fn default_device_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| {
            #[cfg(target_os = "android")]
            { "Android".into() }
            #[cfg(target_os = "windows")]
            { "Windows PC".into() }
            #[cfg(target_os = "macos")]
            { "Mac".into() }
            #[cfg(all(unix, not(any(target_os = "android", target_os = "macos"))))]
            { "Linux PC".into() }
        });
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "DataBeam device".into()
    } else {
        trimmed.chars().take(48).collect()
    }
}

pub fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn unix_now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn generate_random_id_hex() -> String {
    hex_encode(&rand::random::<[u8; 16]>())
}

pub fn generate_psk() -> Zeroizing<[u8; 32]> {
    Zeroizing::new(rand::random::<[u8; 32]>())
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for c in bytes.chunks_exact(2) {
        out.push((nibble(c[0])? << 4) | nibble(c[1])?);
    }
    Some(out)
}

/// Constant-time byte slice equality.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (&x, &y)| acc | (x ^ y)) == 0
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_LEN: usize = 64;
    let mut key_block = Zeroizing::new([0u8; BLOCK_LEN]);
    if key.len() > BLOCK_LEN {
        key_block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Zeroizing::new([0x36u8; BLOCK_LEN]);
    let mut opad = Zeroizing::new([0x5cu8; BLOCK_LEN]);
    for i in 0..BLOCK_LEN {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(&*ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&*opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// RFC 5869 HKDF-SHA256 (extract + single 32-byte expand block).
pub fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    let prk = Zeroizing::new(hmac_sha256(if salt.is_empty() { &[0u8; 32] } else { salt }, ikm));
    let mut buf = Vec::with_capacity(info.len() + 1);
    buf.extend_from_slice(info);
    buf.push(1);
    Zeroizing::new(hmac_sha256(&*prk, &buf))
}

pub fn lan_bucket(now_secs: u64) -> u64 {
    now_secs / LAN_BUCKET_SECS
}

fn lan_tag_mac(psk: &[u8; 32], bucket: u64) -> [u8; 8] {
    let mut msg = [0u8; 20 + 8];
    msg[..20].copy_from_slice(b"databeam-pair-lan-v1");
    msg[20..].copy_from_slice(&bucket.to_be_bytes());
    let mac = hmac_sha256(psk, &msg);
    mac[..8].try_into().expect("8-byte prefix")
}

/// 64-bit truncated rotating HMAC tag (16 hex chars) for mDNS/NSD discovery.
pub fn lan_tag_hex(psk: &[u8; 32], bucket: u64) -> String {
    hex_encode(&lan_tag_mac(psk, bucket))
}

/// Matches a LAN tag against `[bucket - 1, bucket, bucket + 1]` in constant time.
pub fn lan_tag_matches(psk: &[u8; 32], candidate_hex: &str, now_secs: u64) -> bool {
    let Some(candidate) = hex_decode(candidate_hex).filter(|b| b.len() == 8) else {
        return false;
    };
    let cur = lan_bucket(now_secs);
    let mut matched = 0u8;
    for bucket in [cur.saturating_sub(1), cur, cur.saturating_add(1)] {
        if ct_eq(&lan_tag_mac(psk, bucket), &candidate) {
            matched = 1;
        }
    }
    matched == 1
}

fn sort_peers_pin_mru<'a>(peers: &'a [PairedPeer]) -> Vec<&'a PairedPeer> {
    let mut ordered: Vec<&PairedPeer> = peers.iter().collect();
    ordered.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.effective_mru_secs().cmp(&a.effective_mru_secs()))
            .then_with(|| a.id.cmp(&b.id))
    });
    ordered
}

/// Encodes up to `MAX_LAN_TXT_TAGS` rotating peer tags into chunked TXT records (`t0`..`t2`)
/// so every TXT string stays well under RFC 6763's 255-byte limit.
pub fn encode_lan_tag_txt_entries(peers: &[PairedPeer], now_secs: u64) -> Vec<(String, String)> {
    let bucket = lan_bucket(now_secs);
    let tags: Vec<String> = sort_peers_pin_mru(peers)
        .into_iter()
        .take(MAX_LAN_TXT_TAGS)
        .map(|peer| lan_tag_hex(&peer.pair_psk, bucket))
        .collect();
    tags.chunks(LAN_TAGS_PER_TXT_ENTRY)
        .enumerate()
        .map(|(idx, chunk)| (format!("t{idx}"), chunk.join(",")))
        .collect()
}

pub fn match_lan_peer_by_tags<'a>(
    peers: &'a [PairedPeer],
    tags: &[String],
    now_secs: u64,
) -> Option<&'a PairedPeer> {
    (!tags.is_empty()).then(|| {
        peers
            .iter()
            .find(|peer| tags.iter().any(|tag| lan_tag_matches(&peer.pair_psk, tag, now_secs)))
    })?
}

pub fn wan_bucket(now_secs: u64) -> u64 {
    now_secs / WAN_BUCKET_SECS
}

/// Adjacent UTC day bucket only within `+/- WAN_ROLLOVER_OVERLAP_SECS` of midnight.
pub fn wan_adjacent_bucket(now_secs: u64) -> Option<u64> {
    let bucket = wan_bucket(now_secs);
    let into_day = now_secs % WAN_BUCKET_SECS;
    if into_day < WAN_ROLLOVER_OVERLAP_SECS {
        (bucket > 0).then_some(bucket - 1)
    } else if into_day >= WAN_BUCKET_SECS - WAN_ROLLOVER_OVERLAP_SECS {
        Some(bucket + 1)
    } else {
        None
    }
}

/// Derives a per-pair, per-role, daily UTC rotating `iroh` secret key seed.
pub fn derive_wan_secret_key(psk: &[u8; 32], role: PairRole, bucket: u64) -> Zeroizing<[u8; 32]> {
    let salt = bucket.to_be_bytes();
    let mut info = Vec::with_capacity(22);
    info.extend_from_slice(b"databeam-pair-wan-v1\0");
    info.push(role.byte());
    hkdf_sha256(psk, &salt, &info)
}

/// Hybrid Pin + MRU selection capping active WAN rendezvous listeners at `max_slots` (10).
pub fn select_wan_listener_peers(peers: &[PairedPeer], max_slots: usize) -> Vec<PairedPeer> {
    if max_slots == 0 || peers.is_empty() {
        return Vec::new();
    }
    sort_peers_pin_mru(peers)
        .into_iter()
        .take(max_slots)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_peer(id: &str, psk_byte: u8, role: PairRole, pinned: bool, paired: u64, used: u64) -> PairedPeer {
        PairedPeer {
            id: id.into(),
            name: format!("Peer {id}"),
            nickname: None,
            pair_psk: Zeroizing::new([psk_byte; 32]),
            role,
            policy: PeerPolicy::Ask,
            pinned,
            paired_at_secs: paired,
            last_wan_used_secs: used,
            last_rx_counter: 0,
            last_tx_counter: 0,
        }
    }

    #[test]
    fn lan_tag_rotates_and_matches_adjacent_window() {
        let psk = [0x42u8; 32];
        let t0 = 1_700_000_100;
        let tag = lan_tag_hex(&psk, lan_bucket(t0));
        assert_eq!(tag.len(), 16);
        assert!(lan_tag_matches(&psk, &tag, t0));
        assert!(lan_tag_matches(&psk, &tag, t0 + LAN_BUCKET_SECS));
        assert!(!lan_tag_matches(&psk, &tag, t0 + 2 * LAN_BUCKET_SECS + 5));
        assert!(!lan_tag_matches(&[0x99u8; 32], &tag, t0));
        assert_ne!(tag, lan_tag_hex(&psk, lan_bucket(t0 + LAN_BUCKET_SECS)));
    }

    #[test]
    fn wan_keys_rollover_and_slots() {
        let d1 = 20_000;
        let a_init = derive_wan_secret_key(&[1u8; 32], PairRole::Initiator, d1);
        assert_ne!(*a_init, *derive_wan_secret_key(&[1u8; 32], PairRole::Responder, d1));
        assert_ne!(*a_init, *derive_wan_secret_key(&[1u8; 32], PairRole::Initiator, d1 + 1));
        assert_ne!(*a_init, *derive_wan_secret_key(&[2u8; 32], PairRole::Initiator, d1));

        assert_eq!(wan_adjacent_bucket(d1 * WAN_BUCKET_SECS + 12_000), None);
        assert_eq!(wan_adjacent_bucket(d1 * WAN_BUCKET_SECS + 120), Some(d1 - 1));
        assert_eq!(wan_adjacent_bucket((d1 + 1) * WAN_BUCKET_SECS - 120), Some(d1 + 1));

        let mut peers: Vec<PairedPeer> = (0..14u8)
            .map(|i| mk_peer(&format!("p{i:02}"), i, PairRole::Initiator, i < 2, 100 + i as u64, 0))
            .collect();
        peers[2].last_wan_used_secs = 999;
        let selected = select_wan_listener_peers(&peers, MAX_WAN_LISTENER_SLOTS);
        assert_eq!(selected.len(), 10);
        for id in ["p00", "p01", "p02"] {
            assert!(selected.iter().any(|p| p.id == id));
        }
        assert!(!selected.iter().any(|p| p.id == "p03" || p.id == "p04"));
    }

    #[test]
    fn txt_encoding_debug_redaction_and_hmac_vector() {
        let peers: Vec<PairedPeer> = (0..40u8)
            .map(|i| mk_peer(&format!("p{i:02}"), i, PairRole::Initiator, false, i as u64, 0))
            .collect();
        let entries = encode_lan_tag_txt_entries(&peers, 1_700_000_000);
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|(k, v)| k.len() + 1 + v.len() < 255));

        let dbg = format!("{:?}", mk_peer("abc", 0xaa, PairRole::Initiator, false, 1, 1));
        assert!(dbg.contains("[redacted]") && !dbg.contains("qqqq"));

        assert_eq!(
            hex_encode(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn peer_nickname_validation_rejects_duplicates_and_normalizes_original() {
        let mut p1 = mk_peer("1", 1, PairRole::Initiator, false, 1, 1);
        p1.name = "Pixel 8".into();
        let mut p2 = mk_peer("2", 2, PairRole::Initiator, false, 2, 2);
        p2.name = "Work Laptop".into();
        p2.nickname = Some("Desk".into());
        let peers = vec![p1, p2];

        assert_eq!(validate_peer_nickname(&peers, "1", "   ").unwrap(), None);
        assert_eq!(validate_peer_nickname(&peers, "1", "pixel 8").unwrap(), None);
        assert_eq!(validate_peer_nickname(&peers, "1", "Home Phone").unwrap(), Some("Home Phone".into()));
        assert!(validate_peer_nickname(&peers, "1", "desk").is_err());
        assert!(validate_peer_nickname(&peers, "2", "PIXEL 8").is_err());
        assert_eq!(peers[0].display_name(), "Pixel 8");
        assert_eq!(peers[1].display_name(), "Desk");
    }
}
