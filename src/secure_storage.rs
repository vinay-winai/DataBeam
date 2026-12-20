use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use zeroize::{Zeroize, Zeroizing};

const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_ALG: &str = "aes-256-gcm";
#[cfg_attr(not(windows), allow(dead_code))]
const DPAPI_ENTROPY: &[u8] = b"DataBeam-Storage-Master-v1";
#[cfg_attr(any(not(any(target_os = "macos", target_os = "linux")), test), allow(dead_code))]
const KEYRING_SERVICE: &str = "com.vinaywinai.databeam";
#[cfg_attr(any(not(any(target_os = "macos", target_os = "linux")), test), allow(dead_code))]
const KEYRING_ACCOUNT: &str = "storage-master-key-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedEnvelope {
    databeam_enc: u8,
    alg: String,
    nonce: String,
    ciphertext: String,
}

static KEY_CACHE: OnceLock<Mutex<HashMap<PathBuf, Zeroizing<[u8; 32]>>>> = OnceLock::new();

fn key_cache() -> &'static Mutex<HashMap<PathBuf, Zeroizing<[u8; 32]>>> {
    KEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn clear_cached_keys_for_tests() {
    key_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// Per-directory record of filenames confirmed encrypted (one per line).
/// read_encrypted_or_legacy_json refuses legacy plaintext only for a file
/// recorded here (B7): when this marker is intact, a stripped/corrupted
/// plaintext replacement of an already-migrated file is rejected while
/// not-yet-migrated legacy siblings in the same directory still migrate on
/// load. This is accidental-downgrade / partial-migration protection, not
/// defense against an attacker who already has write access to the storage
/// directory (they could delete or truncate `.databeam-storage-v1`).
fn storage_migration_marker(dir: &Path) -> PathBuf {
    dir.join(".databeam-storage-v1")
}

fn record_storage_migrated(dir: &Path, file_name: &str) {
    if file_name.is_empty() || storage_file_migrated(dir, file_name) {
        return;
    }
    use std::io::Write;
    if let Ok(mut marker) = fs::OpenOptions::new().create(true).append(true).open(storage_migration_marker(dir)) {
        let _ = writeln!(marker, "{file_name}");
    }
}

fn storage_file_migrated(dir: &Path, file_name: &str) -> bool {
    fs::read_to_string(storage_migration_marker(dir))
        .map(|contents| contents.lines().any(|line| line.trim() == file_name))
        .unwrap_or(false)
}

pub(crate) fn write_bytes_atomic(dir: &Path, target: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    use std::io::Write;
    temp.write_all(bytes)?;
    if sync {
        temp.as_file().sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o600));
    }
    temp.persist(target).map_err(|error| error.error)?;
    if let Some(file_name) = target.file_name().and_then(|name| name.to_str()) {
        record_storage_migrated(dir, file_name);
    }
    if sync {
        // Fsync the directory so the rename (and marker) survive power loss.
        if let Ok(dir_file) = fs::File::open(dir) {
            let _ = dir_file.sync_all();
        }
    }
    Ok(())
}

pub(crate) fn write_encrypted_json_atomic<T: Serialize>(
    key_dir: &Path,
    dir: &Path,
    target: &Path,
    value: &T,
    context: &[u8],
    sync: bool,
    pretty: bool,
) -> io::Result<()> {
    let key = master_key_for_dir(key_dir, true)?;
    let plain = Zeroizing::new(if pretty {
        serde_json::to_vec_pretty(value).map_err(io::Error::other)?
    } else {
        serde_json::to_vec(value).map_err(io::Error::other)?
    });
    let envelope = encrypt_bytes_to_envelope(&key, context, &plain)?;
    let encoded = serde_json::to_vec(&envelope).map_err(io::Error::other)?;
    write_bytes_atomic(dir, target, &encoded, sync)
}

pub(crate) fn read_encrypted_or_legacy_json<T: DeserializeOwned>(
    key_dir: &Path,
    path: &Path,
    context: &[u8],
) -> io::Result<(T, bool)> {
    let bytes = fs::read(path)?;
    if let Some(envelope) = try_parse_envelope_checked(&bytes)? {
        let key = master_key_for_dir(key_dir, false).map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Encrypted file exists but storage key is missing ({err})"),
                )
            } else {
                err
            }
        })?;
        let plain = decrypt_envelope_bytes(&key, context, &envelope)?;
        let value = serde_json::from_slice::<T>(&plain)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        // Record this file as migrated so a later plaintext replacement
        // of the same file is rejected (also covers files encrypted by
        // older builds that predate the record).
        if let (Some(parent), Some(file_name)) = (
            path.parent(),
            path.file_name().and_then(|name| name.to_str()),
        ) {
            record_storage_migrated(parent, file_name);
        }
        return Ok((value, false));
    }
    // Legacy plaintext is accepted only for files not yet recorded as
    // migrated. A stripped/crafted plaintext replacement of a migrated
    // file is rejected; unmigrated legacy siblings still migrate on load.
    if let (Some(parent), Some(file_name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) {
        if storage_file_migrated(parent, file_name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Legacy plaintext storage file rejected after encrypted-storage migration",
            ));
        }
    }
    let value = serde_json::from_slice::<T>(&bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok((value, true))
}

#[cfg(test)]
pub(crate) fn is_encrypted_file(path: &Path) -> bool {
    fs::read(path)
        .ok()
        .is_some_and(|bytes| try_parse_envelope_checked(&bytes).ok().flatten().is_some())
}

#[derive(Deserialize)]
struct EnvelopeKeyProbe {
    #[serde(default, deserialize_with = "deserialize_key_present")]
    databeam_enc: bool,
}

fn deserialize_key_present<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(true)
}

fn contains_envelope_key(bytes: &[u8]) -> bool {
    // Fast path: our writer always emits a literal "databeam_enc" key. If the
    // bytes parse as valid JSON where "databeam_enc" is only a string value
    // (not a top-level key), keep it as legacy plaintext; invalid JSON fails closed.
    if bytes.windows(14).any(|w| w == b"\"databeam_enc\"") {
        return serde_json::from_slice::<EnvelopeKeyProbe>(bytes)
            .map_or(true, |probe| probe.databeam_enc);
    }
    // JSON string escapes require '\' (e.g. "\u0064atabeam_enc"). Without one,
    // the literal byte probe above is exact; with one, probe with serde so
    // escaped keys are decoded without allocating a DOM (including null values).
    if !bytes.contains(&b'\\') || !bytes.contains(&b'{') {
        return false;
    }
    serde_json::from_slice::<EnvelopeKeyProbe>(bytes).is_ok_and(|probe| probe.databeam_enc)
}

fn try_parse_envelope_checked(bytes: &[u8]) -> io::Result<Option<EncryptedEnvelope>> {
    if !contains_envelope_key(bytes) {
        return Ok(None);
    }
    let env = serde_json::from_slice::<EncryptedEnvelope>(bytes).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Malformed encrypted storage envelope: {e}"),
        )
    })?;
    if env.databeam_enc != ENVELOPE_VERSION || env.alg != ENVELOPE_ALG {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Unsupported encrypted storage envelope: v{} ({})",
                env.databeam_enc, env.alg
            ),
        ));
    }
    Ok(Some(env))
}

fn encrypt_bytes_to_envelope(
    key_bytes: &[u8; 32],
    aad: &[u8],
    plaintext: &[u8],
) -> io::Result<EncryptedEnvelope> {
    let nonce_bytes: [u8; 12] = rand::random();
    let key = Key::<Aes256Gcm>::from_slice(key_bytes);
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, Payload { msg: plaintext, aad })
        .map_err(|_| io::Error::other("Encryption failed"))?;
    Ok(EncryptedEnvelope {
        databeam_enc: ENVELOPE_VERSION,
        alg: ENVELOPE_ALG.to_string(),
        nonce: BASE64.encode(nonce_bytes),
        ciphertext: BASE64.encode(ciphertext),
    })
}

fn decrypt_envelope_bytes(
    key_bytes: &[u8; 32],
    aad: &[u8],
    envelope: &EncryptedEnvelope,
) -> io::Result<Zeroizing<Vec<u8>>> {
    let nonce_vec = BASE64
        .decode(&envelope.nonce)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid nonce encoding: {e}")))?;
    if nonce_vec.len() != 12 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid nonce length"));
    }
    let ct = BASE64
        .decode(&envelope.ciphertext)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid ciphertext encoding: {e}")))?;
    let key = Key::<Aes256Gcm>::from_slice(key_bytes);
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(&nonce_vec);
    let plain = cipher
        .decrypt(nonce, Payload { msg: &ct, aad })
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Decryption failed or tampered data"))?;
    Ok(Zeroizing::new(plain))
}

fn canonical_key_dir(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()))
}

static KEY_LOAD_LOCKS: OnceLock<Mutex<HashMap<PathBuf, std::sync::Arc<Mutex<()>>>>> = OnceLock::new();

fn key_load_lock(cache_id: &Path) -> std::sync::Arc<Mutex<()>> {
    KEY_LOAD_LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(cache_id.to_path_buf())
        .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
        .clone()
}

fn cached_master_key(cache_id: &Path) -> Option<Zeroizing<[u8; 32]>> {
    key_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(cache_id)
        .cloned()
}

fn master_key_for_dir(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    let cache_id = canonical_key_dir(key_dir);
    // Fast path: cache hit before any create/permissions syscalls, and the
    // global key-cache mutex is never held across platform key loading
    // (DPAPI/Keychain/D-Bus can take seconds and may prompt).
    if let Some(existing) = cached_master_key(&cache_id) {
        return Ok(existing);
    }
    // Serialize loaders per directory only; other directories proceed.
    let load_lock = key_load_lock(&cache_id);
    let _load_guard = load_lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = cached_master_key(&cache_id) {
        return Ok(existing);
    }
    if create_if_missing {
        fs::create_dir_all(key_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(key_dir, fs::Permissions::from_mode(0o700));
        }
    }
    let loaded = load_or_create_platform_key(key_dir, create_if_missing)?;
    let canonical_after = canonical_key_dir(key_dir);
    let mut cache = key_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.entry(cache_id).or_insert_with(|| loaded.clone());
    cache.entry(canonical_after).or_insert_with(|| loaded.clone());
    Ok(loaded)
}

#[cfg_attr(windows, allow(dead_code))]
fn encode_key_hex(key: &[u8; 32]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(64));
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in key {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    out
}

#[cfg_attr(windows, allow(dead_code))]
fn decode_key_hex(raw: &[u8]) -> io::Result<Zeroizing<[u8; 32]>> {
    if raw.len() == 32 {
        let mut arr = Zeroizing::new([0u8; 32]);
        arr.copy_from_slice(raw);
        return Ok(arr);
    }
    let trimmed = std::str::from_utf8(raw)
        .map_err(|_| io::Error::other("Invalid key encoding"))?
        .trim();
    if trimmed.len() != 64 {
        return Err(io::Error::other("Invalid stored key length"));
    }
    let mut arr = Zeroizing::new([0u8; 32]);
    let bytes = trimmed.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        arr[i] = (hi << 4) | lo;
    }
    Ok(arr)
}

#[cfg_attr(windows, allow(dead_code))]
fn hex_nibble(b: u8) -> io::Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(io::Error::other("Invalid hex digit in stored key")),
    }
}

#[cfg_attr(windows, allow(dead_code))]
fn load_or_create_owner_keyfile(path: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    match fs::read(path) {
        Ok(mut raw) => {
            let parsed = decode_key_hex(&raw);
            raw.zeroize();
            parsed
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Err(err);
            }
            let fresh = Zeroizing::new(rand::random::<[u8; 32]>());
            let hex_bytes = encode_key_hex(&fresh);
            let parent = path.parent().ok_or_else(|| io::Error::other("Missing key directory"))?;
            write_bytes_atomic(parent, path, &hex_bytes, true)?;
            Ok(fresh)
        }
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    let key_path = key_dir.join("storage.key.dpapi");
    match fs::read(&key_path) {
        Ok(protected) => dpapi_unprotect(&protected),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Err(err);
            }
            let fresh = Zeroizing::new(rand::random::<[u8; 32]>());
            let protected = dpapi_protect(&*fresh)?;
            write_bytes_atomic(key_dir, &key_path, &protected, true)?;
            Ok(fresh)
        }
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let data_in = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plain.len()).map_err(|_| io::Error::other("Key too large for DPAPI"))?,
        pbData: plain.as_ptr().cast_mut(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut data_out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &data_in,
            std::ptr::null(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if data_out.pbData.is_null() || data_out.cbData == 0 {
        if !data_out.pbData.is_null() {
            unsafe {
                LocalFree(data_out.pbData.cast());
            }
        }
        return Err(io::Error::other("Empty DPAPI output"));
    }
    let slice = unsafe { std::slice::from_raw_parts(data_out.pbData, data_out.cbData as usize) };
    let out = slice.to_vec();
    unsafe {
        LocalFree(data_out.pbData.cast());
    }
    Ok(out)
}

#[cfg(windows)]
fn dpapi_unprotect(protected: &[u8]) -> io::Result<Zeroizing<[u8; 32]>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let data_in = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(protected.len())
            .map_err(|_| io::Error::other("Protected key blob too large"))?,
        pbData: protected.as_ptr().cast_mut(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut data_out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &data_in,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut data_out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Zeroizing::new([0u8; 32]);
    let res = if data_out.cbData as usize == 32 && !data_out.pbData.is_null() {
        let slice = unsafe { std::slice::from_raw_parts(data_out.pbData, 32) };
        out.copy_from_slice(slice);
        Ok(())
    } else {
        Err(io::Error::other("Unexpected DPAPI key length"))
    };
    if !data_out.pbData.is_null() {
        let raw_slice =
            unsafe { std::slice::from_raw_parts_mut(data_out.pbData, data_out.cbData as usize) };
        raw_slice.zeroize();
        unsafe {
            LocalFree(data_out.pbData.cast());
        }
    }
    res?;
    Ok(out)
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux", test)), allow(dead_code))]
fn file_has_encrypted_envelope(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return path.exists();
    };
    contains_envelope_key(&bytes)
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux", test)), allow(dead_code))]
fn dir_has_encrypted_json(key_dir: &Path) -> bool {
    let mut stack = vec![key_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("json")
                && file_has_encrypted_envelope(&path)
            {
                return true;
            }
        }
    }
    false
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux", test)), allow(dead_code))]
fn load_or_create_guarded_fallback_key(
    key_dir: &Path,
    fallback_path: &Path,
    create_if_missing: bool,
) -> io::Result<Zeroizing<[u8; 32]>> {
    if fallback_path.exists() {
        return load_or_create_owner_keyfile(fallback_path, false);
    }
    if !create_if_missing {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Platform keyring unavailable and fallback storage key not found",
        ));
    }
    if dir_has_encrypted_json(key_dir) {
        return Err(io::Error::other(
            "Platform keyring unavailable while encrypted storage files already exist",
        ));
    }
    load_or_create_owner_keyfile(fallback_path, true)
}

#[cfg(all(target_os = "macos", test))]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    load_or_create_owner_keyfile(&key_dir.join("storage.key.test"), create_if_missing)
}

#[cfg(all(target_os = "macos", not(test)))]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
    const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;

    let fallback_path = key_dir.join("storage.key.fallback");
    if fallback_path.exists() {
        return load_or_create_owner_keyfile(&fallback_path, false);
    }

    match get_generic_password(KEYRING_SERVICE, KEYRING_ACCOUNT) {
        Ok(mut raw) => {
            let parsed = decode_key_hex(&raw);
            raw.zeroize();
            parsed
        }
        Err(err) if err.code() == ERR_SEC_ITEM_NOT_FOUND => {
            if !create_if_missing {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Storage encryption key not found in macOS Keychain",
                ));
            }
            let fresh = Zeroizing::new(rand::random::<[u8; 32]>());
            let hex_bytes = encode_key_hex(&fresh);
            match set_generic_password(KEYRING_SERVICE, KEYRING_ACCOUNT, &hex_bytes) {
                Ok(()) => Ok(fresh),
                Err(save_err) if save_err.code() == ERR_SEC_DUPLICATE_ITEM => {
                    let mut raw = get_generic_password(KEYRING_SERVICE, KEYRING_ACCOUNT).map_err(
                        |read_err| io::Error::other(format!("macOS Keychain error: {read_err}")),
                    )?;
                    let parsed = decode_key_hex(&raw);
                    raw.zeroize();
                    parsed
                }
                Err(save_err) if save_err.code() == ERR_SEC_INTERACTION_NOT_ALLOWED => {
                    load_or_create_guarded_fallback_key(key_dir, &fallback_path, create_if_missing)
                }
                Err(save_err) => Err(io::Error::other(format!("Keychain error: {save_err}"))),
            }
        }
        Err(err) if err.code() == ERR_SEC_INTERACTION_NOT_ALLOWED => {
            Err(io::Error::other("macOS Keychain interaction is locked/disallowed"))
        }
        Err(err) => Err(io::Error::other(format!("macOS Keychain error: {err}"))),
    }
}

#[cfg(all(target_os = "linux", test))]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    load_or_create_owner_keyfile(&key_dir.join("storage.key.test"), create_if_missing)
}

#[cfg(all(target_os = "linux", not(test)))]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    let fallback_path = key_dir.join("storage.key.fallback");
    if fallback_path.exists() {
        return load_or_create_owner_keyfile(&fallback_path, false);
    }
    match linux_secret_service_key(create_if_missing) {
        Ok(key) => Ok(key),
        Err(LinuxKeyringError::Unavailable) => {
            load_or_create_guarded_fallback_key(key_dir, &fallback_path, create_if_missing)
        }
        Err(LinuxKeyringError::Other(err)) => Err(err),
    }
}

#[cfg(all(target_os = "linux", not(test)))]
enum LinuxKeyringError {
    Unavailable,
    Other(io::Error),
}

#[cfg(all(target_os = "linux", not(test)))]
fn linux_secret_service_key(create_if_missing: bool) -> Result<Zeroizing<[u8; 32]>, LinuxKeyringError> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Zeroizing<[u8; 32]>, LinuxKeyringError> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?;
            rt.block_on(linux_secret_service_async(create_if_missing))
        })();
        let _ = tx.send(result);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(res) => res,
        Err(_) => Err(LinuxKeyringError::Unavailable),
    }
}

#[cfg(all(target_os = "linux", not(test)))]
async fn linux_secret_service_async(
    create_if_missing: bool,
) -> Result<Zeroizing<[u8; 32]>, LinuxKeyringError> {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    let conn = zbus::Connection::session()
        .await
        .map_err(|_| LinuxKeyringError::Unavailable)?;

    let has_owner: bool = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &("org.freedesktop.secrets",),
        )
        .await
        .map_err(|_| LinuxKeyringError::Unavailable)?
        .body()
        .deserialize()
        .unwrap_or(false);
    if !has_owner {
        return Err(LinuxKeyringError::Unavailable);
    }

    let (_, session): (OwnedValue, OwnedObjectPath) = conn
        .call_method(
            Some("org.freedesktop.secrets"),
            "/org/freedesktop/secrets",
            Some("org.freedesktop.Secret.Service"),
            "OpenSession",
            &("plain", Value::from("")),
        )
        .await
        .map_err(|_| LinuxKeyringError::Unavailable)?
        .body()
        .deserialize()
        .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?;

    let result: Result<Zeroizing<[u8; 32]>, LinuxKeyringError> = async {
        let mut attrs: HashMap<&str, &str> = HashMap::new();
        attrs.insert("application", KEYRING_SERVICE);
        attrs.insert("account", KEYRING_ACCOUNT);

        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = conn
            .call_method(
                Some("org.freedesktop.secrets"),
                "/org/freedesktop/secrets",
                Some("org.freedesktop.Secret.Service"),
                "SearchItems",
                &(&attrs,),
            )
            .await
            .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?
            .body()
            .deserialize()
            .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?;

        let item_path = if let Some(first) = unlocked.into_iter().next() {
            Some(first)
        } else if let Some(first_locked) = locked.into_iter().next() {
            let (unsealed, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = conn
                .call_method(
                    Some("org.freedesktop.secrets"),
                    "/org/freedesktop/secrets",
                    Some("org.freedesktop.Secret.Service"),
                    "Unlock",
                    &(&[first_locked][..],),
                )
                .await
                .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?
                .body()
                .deserialize()
                .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?;
            if prompt.as_str() != "/" || unsealed.is_empty() {
                return Err(LinuxKeyringError::Other(io::Error::other(
                    "OS keyring requires interactive unlock",
                )));
            }
            unsealed.into_iter().next()
        } else {
            None
        };

        if let Some(item) = item_path {
            let secrets: HashMap<OwnedObjectPath, (OwnedObjectPath, Vec<u8>, Vec<u8>, String)> =
                conn.call_method(
                    Some("org.freedesktop.secrets"),
                    "/org/freedesktop/secrets",
                    Some("org.freedesktop.Secret.Service"),
                    "GetSecrets",
                    &(&[item.clone()][..], &session),
                )
                .await
                .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?
                .body()
                .deserialize()
                .map_err(|e| LinuxKeyringError::Other(io::Error::other(e)))?;
            if let Some((_, _, mut value, _)) = secrets.into_iter().next().map(|(_, s)| s) {
                let parsed = decode_key_hex(&value);
                value.zeroize();
                return parsed.map_err(LinuxKeyringError::Other);
            }
            return Err(LinuxKeyringError::Other(io::Error::other(
                "Keyring entry returned empty secret",
            )));
        }

        if !create_if_missing {
            return Err(LinuxKeyringError::Other(io::Error::new(
                io::ErrorKind::NotFound,
                "Storage encryption key not found in OS keyring",
            )));
        }

        let fresh = Zeroizing::new(rand::random::<[u8; 32]>());
        let hex_bytes = encode_key_hex(&fresh);
        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert("org.freedesktop.Secret.Item.Label", Value::from("DataBeam Storage Key"));
        props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));
        let secret = (&session, Vec::<u8>::new(), &*hex_bytes, "text/plain");
        let create_res: Result<(OwnedObjectPath, OwnedObjectPath), _> = async {
            conn.call_method(
                Some("org.freedesktop.secrets"),
                "/org/freedesktop/secrets/aliases/default",
                Some("org.freedesktop.Secret.Collection"),
                "CreateItem",
                &(props, secret, true),
            )
            .await?
            .body()
            .deserialize()
        }
        .await;
        match create_res {
            Ok((item, prompt)) if prompt.as_str() == "/" && item.as_str() != "/" => Ok(fresh),
            Ok(_) => Err(LinuxKeyringError::Unavailable),
            Err(zbus::Error::MethodError(name, _, _))
                if is_create_item_unavailable_dbus_error(name.as_str()) =>
            {
                Err(LinuxKeyringError::Unavailable)
            }
            Err(e) => Err(LinuxKeyringError::Other(io::Error::other(e))),
        }
    }
    .await;
    close_secret_session(&conn, &session).await;
    result
}

#[cfg(target_os = "linux")]
fn is_create_item_unavailable_dbus_error(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.Secret.Error.IsLocked"
    )
}

#[cfg(all(target_os = "linux", not(test)))]
async fn close_secret_session(conn: &zbus::Connection, session: &zbus::zvariant::OwnedObjectPath) {
    let _ = conn
        .call_method(
            Some("org.freedesktop.secrets"),
            session.as_str(),
            Some("org.freedesktop.Secret.Session"),
            "Close",
            &(),
        )
        .await;
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn load_or_create_platform_key(key_dir: &Path, create_if_missing: bool) -> io::Result<Zeroizing<[u8; 32]>> {
    load_or_create_owner_keyfile(&key_dir.join("storage.key.fallback"), create_if_missing)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::is_create_item_unavailable_dbus_error;

    #[test]
    fn linux_keyring_unavailable_errors_include_locked_collection() {
        assert!(is_create_item_unavailable_dbus_error(
            "org.freedesktop.DBus.Error.UnknownObject"
        ));
        assert!(is_create_item_unavailable_dbus_error(
            "org.freedesktop.DBus.Error.ServiceUnknown"
        ));
        assert!(is_create_item_unavailable_dbus_error(
            "org.freedesktop.Secret.Error.IsLocked"
        ));
        assert!(!is_create_item_unavailable_dbus_error(
            "org.freedesktop.DBus.Error.InvalidArgs"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct DefaultingRecord {
        secret: String,
    }

    #[test]
    fn rejects_unsupported_or_malformed_envelopes_without_legacy_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let future_path = dir.path().join("future.json");
        fs::write(
            &future_path,
            r#"{"databeam_enc":2,"alg":"aes-256-gcm","nonce":"AAAA","ciphertext":"BBBB"}"#,
        )
        .unwrap();
        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &future_path,
            b"databeam:test:v1",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let wrong_alg = dir.path().join("wrong_alg.json");
        fs::write(
            &wrong_alg,
            r#"{"databeam_enc":1,"alg":"chacha20-poly1305","nonce":"AAAA","ciphertext":"BBBB"}"#,
        )
        .unwrap();
        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &wrong_alg,
            b"databeam:test:v1",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        let malformed = dir.path().join("malformed.json");
        fs::write(&malformed, r#"{"databeam_enc":1}"#).unwrap();
        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &malformed,
            b"databeam:test:v1",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_tampered_ciphertext_and_aad_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("secret.json");
        let payload = DefaultingRecord {
            secret: "top-secret-token".to_string(),
        };
        write_encrypted_json_atomic(
            dir.path(),
            dir.path(),
            &file_path,
            &payload,
            b"databeam:ctx:a",
            false,
            false,
        )
        .unwrap();

        assert!(read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &file_path,
            b"databeam:ctx:b",
        )
        .is_err());

        let mut env: serde_json::Value =
            serde_json::from_slice(&fs::read(&file_path).unwrap()).unwrap();
        let mut ct = BASE64
            .decode(env["ciphertext"].as_str().unwrap())
            .unwrap();
        ct[0] ^= 0xff;
        env["ciphertext"] = serde_json::Value::String(BASE64.encode(ct));
        fs::write(&file_path, serde_json::to_vec(&env).unwrap()).unwrap();

        assert!(read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &file_path,
            b"databeam:ctx:a",
        )
        .is_err());
    }

    #[test]
    fn legacy_plaintext_accepted_only_before_migration_marker() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("record.json");
        // Before any encrypted write: legacy plaintext migrates in.
        fs::write(&file_path, r#"{"secret":"old"}"#).unwrap();
        let (value, was_legacy) =
            read_encrypted_or_legacy_json::<DefaultingRecord>(dir.path(), &file_path, b"databeam:test:v1").unwrap();
        assert!(was_legacy);
        assert_eq!(value.secret, "old");

        // First encrypted write creates the migration marker...
        write_encrypted_json_atomic(
            dir.path(),
            dir.path(),
            &file_path,
            &DefaultingRecord { secret: "new".into() },
            b"databeam:test:v1",
            false,
            false,
        )
        .unwrap();
        assert!(storage_migration_marker(dir.path()).exists());

        // ...after which a stripped/crafted plaintext file is rejected.
        fs::write(&file_path, r#"{"secret":"planted"}"#).unwrap();
        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &file_path,
            b"databeam:test:v1",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn guarded_fallback_blocks_new_keyfile_when_encrypted_json_exists() {
        let dir = tempfile::tempdir().unwrap();
        let key_dir = dir.path().join("cfg");
        fs::create_dir_all(key_dir.join("croc-receives")).unwrap();
        let fallback = key_dir.join("storage.key.fallback");

        fs::write(
            key_dir.join("croc-receives/rec.json"),
            r#"{"databeam_enc":1,"alg":"aes-256-gcm","nonce":"a","ciphertext":"b"}"#,
        )
        .unwrap();
        assert!(dir_has_encrypted_json(&key_dir));
        assert!(load_or_create_guarded_fallback_key(&key_dir, &fallback, true).is_err());
        assert!(!fallback.exists());

        let empty_dir = dir.path().join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let empty_fallback = empty_dir.join("storage.key.fallback");
        let created = load_or_create_guarded_fallback_key(&empty_dir, &empty_fallback, true)
            .unwrap();
        assert!(empty_fallback.exists());
        let reread = load_or_create_guarded_fallback_key(&empty_dir, &empty_fallback, false)
            .unwrap();
        assert_eq!(*created, *reread);
    }

    #[cfg(unix)]
    #[test]
    fn unix_keyfile_and_dir_use_strict_owner_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let key_dir = dir.path().join("restricted");
        let fallback = key_dir.join("storage.key.fallback");
        fs::create_dir_all(&key_dir).unwrap();
        let _ = load_or_create_guarded_fallback_key(&key_dir, &fallback, true).unwrap();

        let dir_mode = fs::metadata(&key_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&fallback).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    #[test]
    fn missing_key_for_encrypted_file_blocks_instead_of_not_found() {
        let dir_with_key = tempfile::tempdir().unwrap();
        let file_path = dir_with_key.path().join("settings.json");
        let payload = DefaultingRecord {
            secret: "preserve-me".to_string(),
        };
        write_encrypted_json_atomic(
            dir_with_key.path(),
            dir_with_key.path(),
            &file_path,
            &payload,
            b"databeam:settings:v1",
            false,
            true,
        )
        .unwrap();

        let dir_without_key = tempfile::tempdir().unwrap();
        let orphan_file = dir_without_key.path().join("settings.json");
        fs::copy(&file_path, &orphan_file).unwrap();

        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir_without_key.path(),
            &orphan_file,
            b"databeam:settings:v1",
        )
        .unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn guarded_fallback_detects_nested_depth2_and_corrupt_encrypted_json() {
        let dir = tempfile::tempdir().unwrap();
        let key_dir = dir.path().join("cfg");
        fs::create_dir_all(key_dir.join("croc-receives/send")).unwrap();
        let fallback = key_dir.join("storage.key.fallback");

        fs::write(
            key_dir.join("croc-receives/send/nested.json"),
            r#"{"databeam_enc":1,"alg":"aes-256-gcm","nonce":"a","ciphertext":"b"}"#,
        )
        .unwrap();
        assert!(dir_has_encrypted_json(&key_dir));
        assert!(load_or_create_guarded_fallback_key(&key_dir, &fallback, true).is_err());

        fs::remove_dir_all(key_dir.join("croc-receives")).unwrap();
        fs::create_dir_all(key_dir.join("croc-receives/send")).unwrap();
        fs::write(
            key_dir.join("croc-receives/send/truncated.json"),
            br#"{"databeam_enc":1,"alg":"aes"#,
        )
        .unwrap();
        assert!(dir_has_encrypted_json(&key_dir));
    }

    #[test]
    fn escaped_envelope_key_cannot_bypass_envelope_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            br#"{"\u0064atabeam_enc":2,"alg":"none","value":"spoof"}"#,
        )
        .unwrap();
        let err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &path,
            b"databeam:settings:v1",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            err.to_string().contains("envelope"),
            "escaped databeam_enc must fail as an envelope error: {err}"
        );

        let null_marker_path = dir.path().join("settings-null.json");
        fs::write(&null_marker_path, br#"{"\u0064atabeam_enc":null}"#).unwrap();
        let null_err = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir.path(),
            &null_marker_path,
            b"databeam:settings:v1",
        )
        .unwrap_err();
        assert_eq!(null_err.kind(), io::ErrorKind::InvalidData);
        assert!(
            null_err.to_string().contains("envelope"),
            "escaped null databeam_enc must fail as an envelope error: {null_err}"
        );
        assert!(file_has_encrypted_envelope(&null_marker_path));
        assert!(dir_has_encrypted_json(dir.path()));
        let fallback = dir.path().join("storage.key.fallback");
        assert!(load_or_create_guarded_fallback_key(dir.path(), &fallback, true).is_err());
        assert!(!fallback.exists());

        let dir_plain = tempfile::tempdir().unwrap();
        let plain_path = dir_plain.path().join("settings.json");
        fs::write(&plain_path, br#"{"secret":"C:\\Users\\demo"}"#).unwrap();
        let (record, was_legacy) = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir_plain.path(),
            &plain_path,
            b"databeam:settings:v1",
        )
        .unwrap();
        assert!(was_legacy);
        assert_eq!(record.secret, "C:\\Users\\demo");

        let value_only_path = dir_plain.path().join("value-only.json");
        fs::write(&value_only_path, br#"{"secret":"databeam_enc"}"#).unwrap();
        let (record, was_legacy) = read_encrypted_or_legacy_json::<DefaultingRecord>(
            dir_plain.path(),
            &value_only_path,
            b"databeam:settings:v1",
        )
        .unwrap();
        assert!(was_legacy);
        assert_eq!(record.secret, "databeam_enc");

        assert!(contains_envelope_key(br#"{"databeam_enc":1,"alg":"aes-256-gcm""#));
    }
}
