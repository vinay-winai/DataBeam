use crate::backend::{
    available_disk_space, croc_receive_working_with_network_timeouts, format_size_unit,
    parse_croc_direction, CrocNetworkWatch, CrocOfferAction, CrocPartialDecision,
    CrocReceiveOptions, CrocRoute, ProcessHandle, TransferMsg,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum ReceiveMode {
    #[default]
    Croc,
    Sendme,
    EasySendMe,
}

pub type TransferEngine = ReceiveMode;

impl ReceiveMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Croc => "Croc",
            Self::Sendme => "Sendme",
            Self::EasySendMe => "EasySendMe",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryDirection {
    #[default]
    Receive,
    Send,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryStatusFilter {
    #[default]
    All,
    Partial,
    Complete,
}

impl HistoryStatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Partial => "Partial",
            Self::Complete => "Complete",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryEngineFilter {
    #[default]
    All,
    Croc,
    Sendme,
    EasySendMe,
}

impl HistoryEngineFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All engines",
            Self::Croc => "Croc",
            Self::Sendme => "Sendme",
            Self::EasySendMe => "EasySendMe",
        }
    }

    pub fn matches(self, engine: TransferEngine) -> bool {
        match self {
            Self::All => true,
            Self::Croc => engine == TransferEngine::Croc,
            Self::Sendme => engine == TransferEngine::Sendme,
            Self::EasySendMe => engine == TransferEngine::EasySendMe,
        }
    }
}

pub trait HistoryItem {
    fn engine(&self) -> TransferEngine;
    fn is_complete(&self) -> bool;
}

impl HistoryItem for ReceiveEntry {
    fn engine(&self) -> TransferEngine {
        self.mode
    }

    fn is_complete(&self) -> bool {
        self.complete
    }
}

impl HistoryItem for SendEntry {
    fn engine(&self) -> TransferEngine {
        self.mode
    }

    fn is_complete(&self) -> bool {
        self.complete
    }
}

pub fn item_matches<T: HistoryItem>(
    item: &T,
    status: HistoryStatusFilter,
    engine: HistoryEngineFilter,
) -> bool {
    let status_ok = match status {
        HistoryStatusFilter::All => true,
        HistoryStatusFilter::Partial => !item.is_complete(),
        HistoryStatusFilter::Complete => item.is_complete(),
    };
    status_ok && engine.matches(item.engine())
}

pub fn filter_history<'a, T: HistoryItem>(
    items: &'a [T],
    status: HistoryStatusFilter,
    engine: HistoryEngineFilter,
) -> Vec<&'a T> {
    items
        .iter()
        .filter(|item| item_matches(*item, status, engine))
        .collect()
}

pub const MAX_HISTORY_TEXT_BYTES: usize = 8 * 1024 * 1024;

pub fn text_history_title(text: &str) -> Option<String> {
    let mut snippet = String::with_capacity(44);
    let mut count = 0usize;
    let mut truncated = false;
    for word in text.split_whitespace() {
        if count > 0 {
            if count >= 40 {
                truncated = true;
                break;
            }
            snippet.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= 40 {
                truncated = true;
                break;
            }
            snippet.push(ch);
            count += 1;
        }
        if truncated {
            break;
        }
    }
    if count == 0 {
        return None;
    }
    if truncated {
        snippet.push('…');
    }
    Some(format!("Text: {snippet}"))
}

fn truncate_utf8_prefix(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ReceiveEntry {
    pub id: String,
    #[serde(default)]
    pub mode: ReceiveMode,
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub blob_root: Option<PathBuf>,
    pub destination: PathBuf,
    pub original_code: Option<String>,
    pub code: Option<String>,
    pub wrapper: Option<PathBuf>,
    pub done: u64,
    pub total: u64,
    pub complete: bool,
    pub ready_to_save: bool,
    #[serde(default)]
    unwrap_on_save: bool,
    #[serde(default)]
    pub is_text: bool,
    pub updated: u64,
    #[serde(default)]
    pub completed_at: Option<u64>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub route: Option<CrocRoute>,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sas_resume_token: Option<String>,
    #[serde(default)]
    pub error: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
struct OfferEntry {
    path: String,
    size: u64,
    kind: String,
    #[serde(default)]
    digest: String,
}

#[derive(Clone, Debug, Deserialize)]
struct Offer {
    wrapper: String,
    #[serde(default)]
    algorithm: String,
    total: u64,
    strong: bool,
    #[serde(default)]
    entries: Vec<OfferEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendEntry {
    pub id: String,
    pub mode: TransferEngine,
    pub title: String,
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub broadcast: bool,
    #[serde(default)]
    pub browser: bool,
    pub total: u64,
    pub complete: bool,
    pub updated: u64,
    #[serde(default)]
    pub updated_subsec_nanos: u32,
    #[serde(default)]
    pub completed_at: Option<u64>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub route: Option<CrocRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sas_resume_token: Option<String>,
    #[serde(default)]
    pub error: String,
}

impl SendEntry {
    pub fn can_resend(&self) -> bool {
        self.text.as_deref().is_some_and(|text| !text.is_empty()) || !self.paths.is_empty()
    }
}

fn key_dir_for_history(dir: &Path) -> &Path {
    if dir.file_name().is_some_and(|n| n == "send")
        && dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "croc-receives")
    {
        return dir
            .parent()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
    }
    if dir.file_name().is_some_and(|n| n == "croc-receives") {
        return dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
    }
    if dir.as_os_str().is_empty() {
        return Path::new(".");
    }
    dir
}

#[cfg(test)]
pub(crate) fn write_json_atomic<T: Serialize>(dir: &Path, target: &Path, value: &T) -> io::Result<()> {
    write_json_atomic_with_sync(dir, target, value, true, false)
}

#[cfg(test)]
fn write_json_atomic_with_sync<T: Serialize>(
    dir: &Path,
    target: &Path,
    value: &T,
    sync: bool,
    pretty: bool,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    if pretty {
        serde_json::to_writer_pretty(temp.as_file_mut(), value).map_err(io::Error::other)?;
    } else {
        serde_json::to_writer(temp.as_file_mut(), value).map_err(io::Error::other)?;
    }
    if sync {
        temp.as_file().sync_all()?;
    }
    temp.persist(target).map_err(|error| error.error)?;
    Ok(())
}

fn load_json_entries<T: Serialize + for<'de> Deserialize<'de>>(
    dir: &Path,
    kind: &str,
    entry_id: impl Fn(&T) -> &str,
) -> Vec<T> {
    let Ok(files) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let key_dir = key_dir_for_history(dir);
    files
        .flatten()
        .filter_map(|file| {
            let path = file.path();
            if path.extension()?.to_str()? != "json" {
                return None;
            }
            let id = path.file_stem()?.to_str()?;
            if !valid_id(id) {
                return None;
            }
            let aad = format!("databeam:history-{kind}:{id}");
            let (entry, was_legacy) = match crate::secure_storage::read_encrypted_or_legacy_json::<T>(
                key_dir,
                &path,
                aad.as_bytes(),
            ) {
                Ok(pair) => pair,
                Err(error) => {
                    // Surface corrupt/legacy-rejected entries instead of
                    // silently dropping history (B7).
                    eprintln!("warning: skipping unreadable history entry {}: {error}", path.display());
                    return None;
                }
            };
            if entry_id(&entry) != id {
                return None;
            }
            if was_legacy {
                let _ = crate::secure_storage::write_encrypted_json_atomic(
                    key_dir,
                    dir,
                    &path,
                    &entry,
                    aad.as_bytes(),
                    false,
                    false,
                );
            }
            Some(entry)
        })
        .collect()
}

pub fn save_send(send_dir: &Path, entry: &mut SendEntry) -> io::Result<()> {
    if !valid_id(&entry.id) {
        return Err(io::Error::other("Invalid send record"));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    entry.updated = now.as_secs();
    entry.updated_subsec_nanos = now.subsec_nanos();
    let aad = format!("databeam:history-send:{}", entry.id);
    crate::secure_storage::write_encrypted_json_atomic(
        key_dir_for_history(send_dir),
        send_dir,
        &send_dir.join(format!("{}.json", entry.id)),
        entry,
        aad.as_bytes(),
        true,
        false,
    )
}

pub fn send_entries(send_dir: &Path) -> Vec<SendEntry> {
    let mut entries = load_json_entries(send_dir, "send", |entry: &SendEntry| &entry.id);
    entries.sort_by(|a, b| {
        (b.updated, b.updated_subsec_nanos, &b.id).cmp(&(a.updated, a.updated_subsec_nanos, &a.id))
    });
    entries
}

pub fn discard_send(send_dir: &Path, id: &str) -> io::Result<()> {
    if !valid_id(id) {
        return Err(io::Error::other("Invalid send record"));
    }
    remove_if_present(&send_dir.join(format!("{id}.json")))
}

pub fn clear_completed_send(send_dir: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for entry in send_entries(send_dir) {
        if entry.complete {
            discard_send(send_dir, &entry.id)?;
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn clear_expired_sends(send_dir: &Path, cutoff: u64) {
    for entry in send_entries(send_dir) {
        let age_from = entry.completed_at.unwrap_or(entry.updated);
        if age_from != 0 && age_from <= cutoff {
            let _ = discard_send(send_dir, &entry.id);
        }
    }
}

pub fn cap_sends(send_dir: &Path, limit: usize, exclude_id: Option<&str>) {
    for entry in send_entries(send_dir).into_iter().skip(limit) {
        if exclude_id == Some(entry.id.as_str()) {
            continue;
        }
        let _ = discard_send(send_dir, &entry.id);
    }
}

#[derive(Deserialize)]
pub struct BatchReview {
    pub id: String,
    pub replaced: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

pub fn pending_review(history: &Path, entry_id: &str) -> Option<BatchReview> {
    if !valid_id(entry_id) {
        return None;
    }
    let input = fs::File::open(history.join(format!("{entry_id}.offer.review"))).ok()?;
    let review: BatchReview = serde_json::from_reader(input).ok()?;
    if !valid_id(&review.id) {
        return None;
    }
    let answer = fs::read_to_string(history.join(format!("{entry_id}.offer.decision"))).ok();
    if answer.as_deref().and_then(|answer| answer.split_once(' ')).is_some_and(|(_, id)| id == review.id) {
        return None;
    }
    Some(review)
}

pub fn answer_review(history: &Path, entry_id: &str, review_id: &str, apply: bool) -> io::Result<()> {
    if !pending_review(history, entry_id).is_some_and(|review| review.id == review_id) {
        return Err(io::Error::other("The file review has ended. Open Receive history to resume again."));
    }
    let mut file = tempfile::NamedTempFile::new_in(history)?;
    write!(file, "{} {review_id}", if apply { "apply" } else { "keep" })?;
    file.as_file().sync_all()?;
    file.persist(history.join(format!("{entry_id}.offer.decision"))).map_err(|error| error.error)?;
    Ok(())
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl ReceiveEntry {
    pub fn native_cache(&self) -> Option<PathBuf> {
        let hash = crate::backend::native_ticket_to_hex_hash(self.ticket.as_deref()?)?;
        Some(self.blob_root.as_ref()?.join(format!(".sendme-recv-{hash}")))
    }

    fn work(&self) -> PathBuf {
        self.destination.join(format!(".databeam-croc-{}", self.id))
    }
    fn offer(&self, history: &Path) -> PathBuf {
        history.join(format!("{}.offer", self.id))
    }
    fn receipt(&self, history: &Path) -> PathBuf {
        history.join(format!("{}.json", self.id))
    }
    fn text_file(&self, history: &Path) -> PathBuf {
        history.join(format!("{}.text", self.id))
    }
    pub fn save(&mut self, history: &Path) -> io::Result<()> {
        if !valid_id(&self.id) {
            return Err(io::Error::other("Invalid receive record"));
        }
        self.updated = now_seconds();
        let aad = format!("databeam:history-recv:{}", self.id);
        crate::secure_storage::write_encrypted_json_atomic(
            key_dir_for_history(history),
            history,
            &self.receipt(history),
            self,
            aad.as_bytes(),
            true,
            false,
        )
    }
    pub fn save_progress(&mut self, history: &Path) -> io::Result<()> {
        if !valid_id(&self.id) {
            return Err(io::Error::other("Invalid receive record"));
        }
        self.updated = now_seconds();
        let aad = format!("databeam:history-recv:{}", self.id);
        crate::secure_storage::write_encrypted_json_atomic(
            key_dir_for_history(history),
            history,
            &self.receipt(history),
            self,
            aad.as_bytes(),
            false,
            false,
        )
    }
    pub fn title(&self, history: &Path) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        self.wrapper
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| {
                read_offer(&self.offer(history))
                    .ok()
                    .map(|offer| offer.wrapper)
            })
            .unwrap_or_else(|| format!("{} receive", self.mode.label()))
    }
    pub fn location(&self) -> &Path {
        self.wrapper.as_deref().unwrap_or(&self.destination)
    }

    pub fn can_change_code(&self, history: &Path) -> bool {
        read_offer(&self.offer(history)).is_ok_and(|offer| offer.strong)
    }
}

pub fn remember_native(
    history: &Path,
    mode: ReceiveMode,
    ticket: String,
    code: Option<String>,
    destination: PathBuf,
    blob_root: PathBuf,
) -> io::Result<ReceiveEntry> {
    let hash = crate::backend::native_ticket_to_hex_hash(&ticket)
        .ok_or_else(|| io::Error::other("Invalid Sendme ticket"))?;
    fs::create_dir_all(history)?;
    let cache = blob_root.join(format!(".sendme-recv-{hash}"));
    let mut entry = read_entries(history).into_iter().find(|entry| {
        !entry.complete && entry.mode == mode && entry.destination == destination
            && entry.native_cache().as_ref() == Some(&cache)
    }).unwrap_or_else(|| ReceiveEntry {
        id: format!("{:032x}", rand::random::<u128>()),
        mode,
        ticket: None,
        blob_root: Some(blob_root),
        destination,
        original_code: None,
        code: None,
        wrapper: None,
        done: 0,
        total: 0,
        complete: false,
        ready_to_save: false,
        unwrap_on_save: false,
        is_text: false,
        updated: 0,
        completed_at: None,
        elapsed_ms: None,
        route: None,
        name: String::new(),
        sas_resume_token: None,
        error: String::new(),
    });
    entry.ticket = Some(ticket);
    entry.code = code;
    entry.error.clear();
    entry.save(history)?;
    Ok(entry)
}

pub fn finish_native(history: &Path, entry: &mut ReceiveEntry, output: PathBuf, wrapped: bool, unwrap_on_save: bool) -> io::Result<()> {
    entry.destination = if wrapped {
        output.parent().ok_or_else(|| io::Error::other("Missing receive destination"))?.to_owned()
    } else {
        output.clone()
    };
    if wrapped {
        entry.name = output.file_name().unwrap_or_default().to_string_lossy().into_owned();
    }
    entry.wrapper = wrapped.then_some(output);
    entry.complete = true;
    entry.completed_at = Some(now_seconds());
    entry.ticket = None;
    entry.code = None;
    entry.save(history)?;
    if unwrap_on_save && entry.wrapper.is_some() {
        unwrap(history, entry)?;
    }
    Ok(())
}

fn now_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn read_offer(path: &Path) -> io::Result<Offer> {
    serde_json::from_reader(fs::File::open(path)?).map_err(io::Error::other)
}

pub fn entries(history: &Path) -> Vec<ReceiveEntry> {
    filter_present_receive_entries(read_entries(history))
}

pub fn filter_present_receive_entries(entries: Vec<ReceiveEntry>) -> Vec<ReceiveEntry> {
    entries.into_iter().filter(|entry| {
        entry.complete || if entry.mode == ReceiveMode::Croc {
            entry.work().is_dir()
        } else {
            entry.native_cache().is_some_and(|path| path.is_dir())
        }
    }).collect()
}

fn read_entries(history: &Path) -> Vec<ReceiveEntry> {
    let mut entries = load_json_entries(history, "recv", |entry: &ReceiveEntry| &entry.id);
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated));
    entries
}

pub fn discard(history: &Path, entry: &ReceiveEntry) -> io::Result<()> {
    if !valid_id(&entry.id) {
        return Err(io::Error::other("Invalid receive record"));
    }
    if entry.mode != ReceiveMode::Croc {
        if !entry.complete {
            if let (Some(path), Some(root)) = (entry.native_cache(), &entry.blob_root) {
                if fs::symlink_metadata(&path).is_ok_and(|info| info.file_type().is_dir())
                    && path.canonicalize()?.parent() == Some(root.canonicalize()?.as_path())
                {
                    fs::remove_dir_all(path)?;
                }
            }
        }
        return remove_if_present(&entry.receipt(history));
    }
    let work = entry.work();
    if !entry.complete && work.exists() {
        let destination = entry.destination.canonicalize()?;
        if !fs::symlink_metadata(&work)?.file_type().is_dir()
            || work.canonicalize()?.parent() != Some(destination.as_path())
        {
            return Err(io::Error::other("The private receive folder changed"));
        }
        fs::remove_dir_all(work)?;
    }
    remove_if_present(&entry.offer(history))?;
    remove_if_present(&entry.text_file(history))?;
    for suffix in ["review", "review.tmp", "decision", "revision", "revision.tmp", "tmp"] {
        remove_if_present(&history.join(format!("{}.offer.{suffix}", entry.id)))?;
    }
    remove_if_present(&entry.receipt(history))
}

fn text_file_for(history: &Path, id: &str) -> io::Result<PathBuf> {
    if !valid_id(id) {
        return Err(io::Error::other("Invalid receive record"));
    }
    Ok(history.join(format!("{id}.text")))
}

pub fn read_received_text(history: &Path, id: &str) -> io::Result<String> {
    let path = text_file_for(history, id)?;
    let aad = format!("databeam:history-recv-text:{id}");
    let (text, was_legacy) = crate::secure_storage::read_encrypted_or_legacy_json::<String>(
        key_dir_for_history(history),
        &path,
        aad.as_bytes(),
    )?;
    if was_legacy {
        let _ = crate::secure_storage::write_encrypted_json_atomic(
            key_dir_for_history(history),
            history,
            &path,
            &text,
            aad.as_bytes(),
            false,
            false,
        );
    }
    Ok(text)
}

pub fn finish_text_receive(
    history: &Path,
    entry: &mut ReceiveEntry,
    text: &str,
) -> io::Result<()> {
    if !valid_id(&entry.id) {
        return Err(io::Error::other("Invalid receive record"));
    }
    fs::create_dir_all(history)?;
    let stored = truncate_utf8_prefix(text, MAX_HISTORY_TEXT_BYTES);
    let text_path = text_file_for(history, &entry.id)?;
    let aad = format!("databeam:history-recv-text:{}", entry.id);
    crate::secure_storage::write_encrypted_json_atomic(
        key_dir_for_history(history),
        history,
        &text_path,
        &stored,
        aad.as_bytes(),
        true,
        false,
    )?;
    entry.mode = ReceiveMode::Croc;
    entry.is_text = true;
    entry.complete = true;
    entry.completed_at = Some(now_seconds());
    entry.ready_to_save = false;
    entry.wrapper = None;
    entry.done = text.len() as u64;
    entry.total = entry.done;
    entry.name = text_history_title(stored).unwrap_or_else(|| "Text message".into());
    entry.code = None;
    entry.original_code = None;
    entry.sas_resume_token = None;
    entry.elapsed_ms.get_or_insert(0);
    entry.error.clear();
    if let Err(err) = entry.save(history) {
        let _ = remove_if_present(&text_path);
        return Err(err);
    }
    let _ = fs::remove_dir(entry.work());
    Ok(())
}

pub fn clear_completed_receive(history: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for entry in entries(history) {
        if entry.complete {
            discard(history, &entry)?;
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn clear_all_receive_sas_tokens(history: &Path) -> io::Result<()> {
    for mut entry in read_entries(history) {
        if entry.sas_resume_token.take().is_some() {
            let aad = format!("databeam:history-recv:{}", entry.id);
            crate::secure_storage::write_encrypted_json_atomic(
                key_dir_for_history(history),
                history,
                &entry.receipt(history),
                &entry,
                aad.as_bytes(),
                true,
                false,
            )?;
        }
    }
    Ok(())
}

pub fn clear_all_send_sas_tokens(send_dir: &Path) -> io::Result<()> {
    for mut entry in send_entries(send_dir) {
        if entry.sas_resume_token.take().is_some() {
            let aad = format!("databeam:history-send:{}", entry.id);
            crate::secure_storage::write_encrypted_json_atomic(
                key_dir_for_history(send_dir),
                send_dir,
                &send_dir.join(format!("{}.json", entry.id)),
                &entry,
                aad.as_bytes(),
                true,
                false,
            )?;
        }
    }
    Ok(())
}

pub fn clear_all_for_compat_break(history: &Path, send_dir: &Path, receive_dests: &[PathBuf]) {
    for entry in entries(history) {
        let _ = discard(history, &entry);
    }
    for entry in send_entries(send_dir) {
        let _ = discard_send(send_dir, &entry.id);
    }
    for dest in receive_dests {
        let Ok(children) = fs::read_dir(dest) else {
            continue;
        };
        for child in children.flatten() {
            let path = child.path();
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|name| name.strip_prefix(".databeam-croc-"))
            else {
                continue;
            };
            if valid_id(id)
                && fs::symlink_metadata(&path)
                    .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.file_type().is_dir())
            {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    if let Ok(files) = fs::read_dir(history) {
        for file in files.flatten() {
            let path = file.path();
            if path.is_file() {
                let _ = remove_if_present(&path);
            }
        }
    }
    if let Ok(files) = fs::read_dir(send_dir) {
        for file in files.flatten() {
            let path = file.path();
            if path.is_file() {
                let _ = remove_if_present(&path);
            }
        }
    }
}

pub fn clear_expired(history: &Path, cutoff: u64) {
    for entry in read_entries(history) {
        let age_from = entry.completed_at.unwrap_or(entry.updated);
        if !entry.ready_to_save && age_from != 0 && age_from <= cutoff {
            let _ = if entry.mode == ReceiveMode::Croc {
                discard(history, &entry)
            } else {
                remove_if_present(&entry.receipt(history))
            };
        }
    }
}

pub fn cap_receives(history: &Path, limit: usize, exclude_id: Option<&str>) {
    for entry in entries(history).into_iter().skip(limit) {
        if entry.ready_to_save || exclude_id == Some(entry.id.as_str()) {
            continue;
        }
        let _ = discard(history, &entry);
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn next_name(name: &str, number: u32) -> String {
    if number == 0 {
        name.to_owned()
    } else {
        format!("{name} ({number})")
    }
}

fn move_name(name: &OsStr, is_file: bool, number: u32) -> OsString {
    if number == 0 {
        return name.to_owned();
    }
    let path = Path::new(name);
    let mut renamed = if is_file {
        path.file_stem().unwrap_or(name)
    } else {
        name
    }
    .to_owned();
    renamed.push(format!(" ({number})"));
    if let Some(extension) = path.extension().filter(|_| is_file) {
        renamed.push(".");
        renamed.push(extension);
    }
    renamed
}

fn publish(history: &Path, entry: &mut ReceiveEntry) -> io::Result<()> {
    if entry.wrapper.is_none() {
        let offer = read_offer(&entry.offer(history))?;
        if offer.wrapper.is_empty()
            || !offer.wrapper.ends_with("_databeam")
            || offer.wrapper.contains(['/', '\\', ':', '\0'])
        {
            return Err(io::Error::other("Invalid Croc save folder name"));
        }
        if entry.unwrap_on_save {
            entry.name = offer
                .wrapper
                .strip_suffix("_databeam")
                .unwrap_or(&offer.wrapper)
                .to_owned();
        } else {
            let mut chosen = None;
            for number in 0..1000 {
                let path = entry.destination.join(next_name(&offer.wrapper, number));
                match fs::create_dir(&path) {
                    Ok(()) => {
                        chosen = Some(path);
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
            entry.wrapper =
                Some(chosen.ok_or_else(|| io::Error::other("Too many matching folders"))?);
            entry.save(history)?;
        }
    }
    if let Some(name) = entry.wrapper.as_deref().and_then(Path::file_name) {
        entry.name = name.to_string_lossy().into_owned();
    }
    let target = entry.location();
    let root = fs::symlink_metadata(target)?;
    if !root.file_type().is_dir() {
        return Err(io::Error::other("Save folder changed during transfer"));
    }
    let work = entry.work();
    match fs::symlink_metadata(&work) {
        Ok(info) if info.file_type().is_dir() => move_children(&work, target)?,
        // Older versions removed the empty work folder before saving the completion record.
        Err(error) if error.kind() == io::ErrorKind::NotFound && entry.wrapper.is_some() => {}
        Ok(_) => return Err(io::Error::other("The private receive folder changed")),
        Err(error) => return Err(error),
    }
    entry.complete = true;
    entry.completed_at = Some(now_seconds());
    entry.ready_to_save = false;
    entry.done = entry.total;
    entry.code = None;
    entry.original_code = None;
    entry.error.clear();
    entry.save(history)?;
    let _ = fs::remove_dir(work);
    remove_if_present(&entry.offer(history))
}

fn move_children(source: &Path, target: &Path) -> io::Result<()> {
    for child in fs::read_dir(source)? {
        let child = child?;
        let original = child.file_name();
        let is_file = child.file_type()?.is_file();
        let mut moved = false;
        for number in 0..1000 {
            let destination = target.join(move_name(&original, is_file, number));
            match move_exclusive(&child.path(), &destination) {
                Ok(()) => {
                    moved = true;
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        if !moved {
            return Err(io::Error::other("Too many matching names"));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn move_exclusive(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(old: *const u16, new: *const u16) -> i32;
    }
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    if unsafe { MoveFileW(wide(source).as_ptr(), wide(target).as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn move_exclusive(source: &Path, target: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let old = CString::new(source.as_os_str().as_bytes())?;
    let new = CString::new(target.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::AT_FDCWD,
            new.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Safe folder move unavailable",
    ));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn unwrap(history: &Path, entry: &mut ReceiveEntry) -> io::Result<()> {
    let Some(wrapper) = entry.wrapper.clone() else {
        return Ok(());
    };
    if !entry.complete
        || wrapper.parent() != Some(entry.destination.as_path())
        || !fs::symlink_metadata(&wrapper)?.file_type().is_dir()
    {
        return Err(io::Error::other("Saved folder changed"));
    }
    move_children(&wrapper, &entry.destination)?;
    fs::remove_dir(&wrapper)?;
    entry.wrapper = None;
    entry.save(history)
}

fn croc_work_existing_bytes(work: &Path, entries: &[OfferEntry]) -> u64 {
    entries
        .iter()
        .filter(|entry| entry.kind == "file" && entry.size > 0)
        .filter_map(|entry| {
            // Sender-supplied offer paths: never let `..`/absolute components
            // escape the work dir (accounting only, but keep it honest).
            let mut candidate = work.to_path_buf();
            for part in entry.path.split('/') {
                if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                    return None;
                }
                candidate.push(part);
            }
            let meta = fs::symlink_metadata(candidate).ok()?;
            if !meta.file_type().is_file() {
                return None;
            }
            #[cfg(unix)]
            let used = {
                use std::os::unix::fs::MetadataExt;
                meta.blocks().saturating_mul(512)
            };
            #[cfg(not(unix))]
            let used = meta.len();
            Some(used.min(entry.size))
        })
        .fold(0u64, u64::saturating_add)
}

fn check_croc_offer_storage(destination: &Path, work: &Path, offer: &Offer) -> Result<(), String> {
    if offer.total == 0 {
        return Ok(());
    }
    let existing = croc_work_existing_bytes(work, &offer.entries);
    let needed = offer.total.saturating_sub(existing);
    if needed == 0 {
        return Ok(());
    }
    let Ok(free) = available_disk_space(destination) else {
        return Ok(());
    };
    if free < needed {
        return Err(format!(
            "Not enough free space to receive (needs {}; {} available). Free up space and try again.",
            format_size_unit(needed),
            format_size_unit(free),
        ));
    }
    Ok(())
}

fn has_full_payload_hashes(offer: &Offer) -> bool {
    if offer.total == 0 || offer.entries.is_empty() {
        return false;
    }
    let full_algo = (offer.strong && offer.algorithm == "sha256")
        || matches!(offer.algorithm.as_str(), "xxhash" | "md5" | "highway");
    if !full_algo {
        return false;
    }
    offer
        .entries
        .iter()
        .all(|entry| entry.kind != "file" || entry.size == 0 || !entry.digest.is_empty())
}

fn normalized_offer_entries(offer: &Offer) -> Vec<(&str, u64, &str, &str)> {
    let mut items: Vec<_> = offer
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.size, e.kind.as_str(), e.digest.as_str()))
        .collect();
    items.sort_unstable();
    items
}

fn offers_match_payload(a: &Offer, b: &Offer) -> bool {
    if !has_full_payload_hashes(a) || !has_full_payload_hashes(b) {
        return false;
    }
    a.total == b.total
        && a.algorithm == b.algorithm
        && normalized_offer_entries(a) == normalized_offer_entries(b)
}

fn matching_partial_croc(
    history: &Path,
    offer: &Offer,
    ignore_id: &str,
    code: &str,
) -> Option<(ReceiveEntry, u64)> {
    if !has_full_payload_hashes(offer) {
        return None;
    }
    for entry in entries(history) {
        if entry.id == ignore_id || entry.complete || entry.mode != ReceiveMode::Croc {
            continue;
        }
        let Ok(old_offer) = read_offer(&entry.offer(history)) else {
            continue;
        };
        if !offers_match_payload(&old_offer, offer) {
            continue;
        }
        if entry.original_code.as_deref() != Some(code)
            && !(offer.strong && old_offer.strong && offer.algorithm == "sha256")
        {
            continue;
        }
        let saved = if entry.ready_to_save {
            entry.total
        } else {
            croc_work_existing_bytes(&entry.work(), &old_offer.entries)
        };
        if entry.ready_to_save || saved > 0 {
            return Some((entry, saved));
        }
    }
    None
}

enum SwitchedReceive {
    Resume(ReceiveEntry),
    PublishReady(ReceiveEntry),
    Cancelled,
}

fn wait_for_partial_decision(
    rx: &mpsc::Receiver<CrocPartialDecision>,
    cancel: &AtomicBool,
    child_exited: &AtomicBool,
) -> Option<CrocPartialDecision> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Some(CrocPartialDecision::Cancel);
        }
        if child_exited.load(Ordering::Relaxed) {
            return None;
        }
        let decision = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(decision) => decision,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => CrocPartialDecision::Cancel,
        };
        if cancel.load(Ordering::Relaxed) {
            return Some(CrocPartialDecision::Cancel);
        }
        if child_exited.load(Ordering::Relaxed) {
            return None;
        }
        return Some(decision);
    }
}

#[cfg(test)]
pub fn start(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas(history, destination, code, binary, previous, unwrap_on_save, relay, false)
}

fn effective_receive_sas_resume_token(confirm_sas: bool, token: &Option<String>) -> Option<String> {
    if confirm_sas {
        token.clone()
    } else {
        None
    }
}

pub fn start_with_sas(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    confirm_sas: bool,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas_and_wait(
        history,
        destination,
        code,
        binary,
        previous,
        unwrap_on_save,
        relay,
        confirm_sas,
        std::time::Duration::from_secs(6),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_with_sas_and_wait(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: std::time::Duration,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas_and_timeouts(
        history,
        destination,
        code,
        binary,
        previous,
        unwrap_on_save,
        relay,
        confirm_sas,
        alternate_relay_wait,
        Duration::from_secs(30),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_with_sas_and_timeouts(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: std::time::Duration,
    connection_wait: std::time::Duration,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas_and_vpn_timeouts(
        history,
        destination,
        code,
        binary,
        previous,
        unwrap_on_save,
        relay,
        confirm_sas,
        alternate_relay_wait,
        connection_wait,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_with_sas_and_vpn_timeouts(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: std::time::Duration,
    connection_wait: std::time::Duration,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas_vpn_and_network_timeouts(
        history,
        destination,
        code,
        binary,
        previous,
        unwrap_on_save,
        relay,
        confirm_sas,
        alternate_relay_wait,
        connection_wait,
        local_vpn,
        allow_peer_vpn_wait,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_with_sas_vpn_and_network_timeouts(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: std::time::Duration,
    connection_wait: std::time::Duration,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
    network_watch: Option<CrocNetworkWatch>,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    start_with_sas_vpn_network_and_relay_password(
        history,
        destination,
        code,
        binary,
        previous,
        unwrap_on_save,
        relay,
        None,
        confirm_sas,
        alternate_relay_wait,
        connection_wait,
        local_vpn,
        allow_peer_vpn_wait,
        network_watch,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_with_sas_vpn_network_and_relay_password(
    history: PathBuf,
    destination: PathBuf,
    code: String,
    binary: &str,
    previous: Option<ReceiveEntry>,
    unwrap_on_save: bool,
    relay: Option<String>,
    relay_password: Option<String>,
    confirm_sas: bool,
    alternate_relay_wait: std::time::Duration,
    connection_wait: std::time::Duration,
    local_vpn: bool,
    allow_peer_vpn_wait: bool,
    network_watch: Option<CrocNetworkWatch>,
) -> io::Result<(mpsc::Receiver<TransferMsg>, ProcessHandle)> {
    fs::create_dir_all(&history)?;
    let is_fresh = previous.is_none();
    let review_changes = previous.as_ref().is_some_and(|entry| entry.can_change_code(&history));
    let mut entry = match previous {
        Some(mut entry) if valid_id(&entry.id) && !entry.complete => {
            if !entry.ready_to_save {
                entry.unwrap_on_save = unwrap_on_save;
            }
            entry
        }
        Some(_) => return Err(io::Error::other("Cannot resume this receive")),
        None => {
            let destination = destination.canonicalize()?;
            let entry = ReceiveEntry {
                id: format!("{:032x}", rand::random::<u128>()),
                mode: ReceiveMode::Croc,
                ticket: None,
                blob_root: None,
                destination,
                original_code: Some(code.clone()),
                code: Some(code.clone()),
                wrapper: None,
                done: 0,
                total: 0,
                complete: false,
                ready_to_save: false,
                unwrap_on_save,
                is_text: false,
                updated: 0,
                completed_at: None,
                elapsed_ms: None,
                route: None,
                name: String::new(),
                sas_resume_token: None,
                error: String::new(),
            };
            fs::create_dir(entry.work())?;
            entry
        }
    };
    for suffix in ["review", "decision"] {
        remove_if_present(&history.join(format!("{}.offer.{suffix}", entry.id)))?;
    }
    entry.save(&history)?;
    let (tx, rx) = mpsc::channel();
    let switched = Arc::new(OnceLock::new());
    let (events, handle) = if entry.ready_to_save {
        let (_unused, receiver) = mpsc::channel();
        (
            receiver,
            ProcessHandle {
                cancel: Default::default(),
                child_pid: Default::default(),
                receive_shutdown: None,
            },
        )
    } else {
        let work = entry.work();
        if !fs::symlink_metadata(&work)?.file_type().is_dir() {
            return Err(io::Error::other("The private receive folder is missing"));
        }
        let changed = entry.original_code.as_deref() != Some(code.as_str());
        let gate_destination = entry.destination.clone();
        let gate_work = work.clone();
        let gate_history = history.clone();
        let gate_new_entry = entry.clone();
        let gate_code = code.clone();
        let gate_tx = tx.clone();
        let gate_switched = Arc::clone(&switched);
        let find_partial = AtomicBool::new(is_fresh);
        let offer_gate = Arc::new(move |offer_path: &Path, cancel: &AtomicBool, child_exited: &AtomicBool| {
            let offer = read_offer(offer_path).map_err(|error| format!("Read Croc offer: {error}"))?;
            if let Some(SwitchedReceive::Resume(old_entry)) = gate_switched.get() {
                return check_croc_offer_storage(&old_entry.destination, &old_entry.work(), &offer)
                    .map(|()| CrocOfferAction::Ready);
            }
            if find_partial.swap(false, Ordering::Relaxed) {
                if let Some((mut old_entry, saved_bytes)) =
                    matching_partial_croc(&gate_history, &offer, &gate_new_entry.id, &gate_code)
                {
                    let (resp_tx, resp_rx) = mpsc::channel();
                    let _ = gate_tx.send(TransferMsg::CrocPartialPrompt {
                        summary: old_entry.title(&gate_history),
                        total_bytes: offer.total,
                        saved_bytes,
                        ready_to_save: old_entry.ready_to_save,
                        created_at_epoch_secs: old_entry.updated,
                        responder: Arc::new(Mutex::new(Some(resp_tx))),
                    });
                    match wait_for_partial_decision(&resp_rx, cancel, child_exited) {
                        Some(CrocPartialDecision::ContinuePrevious) => {
                            if old_entry.ready_to_save {
                                let _ = gate_switched.set(SwitchedReceive::PublishReady(old_entry));
                                return Ok(CrocOfferAction::AbortSilent);
                            }
                            check_croc_offer_storage(
                                &old_entry.destination,
                                &old_entry.work(),
                                &offer,
                            )?;
                            old_entry.unwrap_on_save = unwrap_on_save;
                            old_entry.code = Some(gate_code.clone());
                            old_entry.error.clear();
                            old_entry.save(&gate_history).map_err(|error| error.to_string())?;
                            let old_work = old_entry.work();
                            let _ = gate_switched.set(SwitchedReceive::Resume(old_entry));
                            return Ok(CrocOfferAction::Switch(old_work));
                        }
                        Some(CrocPartialDecision::StartNew) => {}
                        Some(CrocPartialDecision::Cancel) => {
                            let _ = gate_switched.set(SwitchedReceive::Cancelled);
                            return Ok(CrocOfferAction::AbortSilent);
                        }
                        None => return Ok(CrocOfferAction::Ready),
                    }
                }
            }
            check_croc_offer_storage(&gate_destination, &gate_work, &offer)
                .map(|()| CrocOfferAction::Ready)
        });
        croc_receive_working_with_network_timeouts(
            CrocReceiveOptions {
                code: code.clone(),
                output_dir: Some(work),
                confirm_sas,
                sas_resume_token: effective_receive_sas_resume_token(
                    confirm_sas,
                    &entry.sas_resume_token,
                ),
                local_vpn,
                allow_peer_vpn_wait,
                relay_password,
                easy_sendme: false,
            },
            binary,
            entry.offer(&history),
            changed,
            review_changes,
            relay,
            Some(offer_gate),
            alternate_relay_wait,
            Some(connection_wait),
            network_watch,
        )
    };
    let connect_handle = ProcessHandle {
        cancel: handle.cancel.clone(),
        child_pid: handle.child_pid.clone(),
        receive_shutdown: None,
    };
    crate::backend::spawn_worker(move || {
        let probe = entry.clone();
        let result = (|| -> io::Result<()> {
            if !entry.ready_to_save {
                let mut last = Instant::now();
                let mut last_progress = None;
                let mut payload_started = None::<Instant>;
                let mut elapsed_before = entry.elapsed_ms.unwrap_or(0);
                let mut received_text = None::<String>;
                let mut connect_deadline = (!is_fresh).then(|| Instant::now() + connection_wait);
                loop {
                    let event = if let Some(deadline) = connect_deadline {
                        let next = deadline.checked_duration_since(Instant::now())
                            .ok_or(mpsc::RecvTimeoutError::Timeout)
                            .and_then(|remaining| events.recv_timeout(remaining));
                        match next {
                            Ok(event) => Some(event),
                            Err(mpsc::RecvTimeoutError::Disconnected) => None,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                connect_handle.request_cancel();
                                let message = "Croc could not reconnect. Ask the sender to restart sharing the same files, then resume with their current code.";
                                entry.error = message.into();
                                let _ = entry.save(&history);
                                let _ = tx.send(TransferMsg::Error(message.into()));
                                return Ok(());
                            }
                        }
                    } else {
                        events.recv().ok()
                    };
                    if let Some(decision) = switched.get().filter(|_| entry.id == probe.id) {
                        match decision {
                            SwitchedReceive::Resume(old) => {
                                let fresh_token = entry.sas_resume_token.take();
                                entry = old.clone();
                                if let Some(tok) = fresh_token {
                                    entry.sas_resume_token = Some(tok);
                                    let _ = entry.save(&history);
                                }
                                elapsed_before = entry.elapsed_ms.unwrap_or(0);
                                let _ = tx.send(TransferMsg::Output(
                                    "Continuing previous partial Croc transfer...".into(),
                                ));
                            }
                            SwitchedReceive::PublishReady(old) => {
                                // The probe's process still owns its initial directory until it exits.
                                while events.recv().is_ok() {}
                                entry = old.clone();
                                break;
                            }
                            SwitchedReceive::Cancelled => {
                                while events.recv().is_ok() {}
                                return Ok(());
                            }
                        }
                    }
                    let Some(event) = event else { break };
                    if let Some(started) = payload_started {
                        entry.elapsed_ms = Some(elapsed_before.saturating_add(started.elapsed().as_millis() as u64));
                    }
                    match event {
                        TransferMsg::ReceivedText(text) => {
                            received_text = Some(text.clone());
                            let _ = tx.send(TransferMsg::ReceivedText(text));
                        }
                        TransferMsg::Completed => {
                            let offer = entry.offer(&history);
                            if !offer.is_file() {
                                if matches!(switched.get(), Some(SwitchedReceive::Resume(_))) {
                                    return Err(io::Error::other("The previous Croc offer is missing"));
                                }
                                if let Some(text) = received_text.take() {
                                    if finish_text_receive(&history, &mut entry, &text).is_err() {
                                        let _ = discard(&history, &entry);
                                    }
                                    let _ = tx.send(TransferMsg::Completed);
                                    return Ok(());
                                }
                                // No offer or text arrived; clean up the empty tentative record.
                                discard(&history, &entry)?;
                                let _ = tx.send(TransferMsg::Completed);
                                return Ok(());
                            }
                            entry.total = read_offer(&offer)?.total;
                            if entry.total == 0 && entry.elapsed_ms.is_none() { entry.elapsed_ms = Some(0); }
                            entry.ready_to_save = true;
                            entry.save(&history)?;
                            break;
                        }
                        TransferMsg::CrocSasPrompt { .. } => {
                            connect_deadline = None;
                            let _ = tx.send(event);
                        }
                        TransferMsg::CrocSasResumeToken(token) => {
                            entry.sas_resume_token = Some(token);
                            let _ = entry.save(&history);
                        }
                        TransferMsg::CrocRoute(route) => {
                            if let Some(route) = route {
                                entry.route = Some(route);
                            }
                            let _ = tx.send(event);
                        }
                        TransferMsg::PeerVpn(active) => {
                            if active && allow_peer_vpn_wait {
                                if let Some(deadline) = &mut connect_deadline {
                                    *deadline = (*deadline).max(
                                        Instant::now() + std::time::Duration::from_secs(30),
                                    );
                                }
                            }
                            let _ = tx.send(event);
                        }
                        TransferMsg::Error(message) => {
                            entry.error.clone_from(&message);
                            let _ = entry.save(&history);
                            let _ = tx.send(TransferMsg::Error(message));
                            return Ok(());
                        }
                        TransferMsg::CrocProgress(progress) => {
                            if last_progress.is_some_and(|previous| progress.done > previous) {
                                payload_started.get_or_insert_with(Instant::now);
                            }
                            last_progress = Some(progress.done);
                            entry.done = progress.done;
                            entry.total = progress.total;
                            if entry.code.as_deref() != Some(code.as_str()) {
                                entry.code = Some(code.clone());
                            }
                            if last.elapsed().as_secs() >= 1 {
                                // Periodic progress: non-sync write. The sync
                                // save() stays for terminal transitions below.
                                entry.save_progress(&history)?;
                                last = Instant::now();
                            }
                            let _ = tx.send(event);
                        }
                        TransferMsg::Output(line)
                            if line.trim().starts_with("DATABEAM_OFFER_V1 ") =>
                        {
                            let offer = read_offer(&entry.offer(&history))?;
                            connect_deadline = None;
                            entry.code = Some(code.clone());
                            entry.total = offer.total;
                            entry.error.clear();
                            entry.save(&history)?;
                        }
                        TransferMsg::Output(ref line) => {
                            let status = line.trim();
                            if status.eq_ignore_ascii_case("Waiting for file preparation...")
                                || status.starts_with("DATABEAM_REVIEW_V1 ")
                            {
                                connect_deadline = None;
                            }
                            if let Some(route) = parse_croc_direction(line) {
                                entry.route = Some(route);
                            }
                            let _ = tx.send(event);
                        }
                        _ => {
                            let _ = tx.send(event);
                        }
                    }
                }
                if !entry.ready_to_save {
                    entry.save(&history)?;
                }
            }
            if entry.ready_to_save {
                entry.sas_resume_token = None;
                publish(&history, &mut entry)?;
                let _ = tx.send(TransferMsg::Completed);
            }
            Ok(())
        })();
        if switched.get().is_some() {
            let _ = discard(&history, &probe);
        }
        if let Err(error) = result {
            let _ = tx.send(TransferMsg::Error(error.to_string()));
        }
    });
    Ok((rx, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_unwrap_saves_in_destination_and_preserves_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let history = temp.path().join("history");
        fs::create_dir(&history).unwrap();
        let mut entry = ReceiveEntry {
            id: format!("{:032x}", 1),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: temp.path().to_owned(),
            original_code: Some("example-code".into()),
            code: Some("example-code".into()),
            wrapper: None,
            done: 0,
            total: 10,
            complete: false,
            ready_to_save: true,
            unwrap_on_save: true,
            is_text: false,
            updated: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: String::new(),
            sas_resume_token: None,
            error: String::new(),
        };
        let work = entry.work();
        fs::create_dir_all(work.join("Photos/empty")).unwrap();
        fs::write(work.join("report.pdf"), b"new report").unwrap();
        fs::write(temp.path().join("report.pdf"), b"previous report").unwrap();
        fs::create_dir(temp.path().join("Photos")).unwrap();
        fs::write(
            entry.offer(&history),
            r#"{"wrapper":"report.pdf_and_more_databeam","total":10,"strong":true}"#,
        )
        .unwrap();

        publish(&history, &mut entry).unwrap();

        assert!(entry.complete && !entry.ready_to_save);
        assert!(entry.wrapper.is_none() && !work.exists() && !entry.offer(&history).exists());
        assert_eq!(entry.location(), temp.path());
        assert_eq!(
            fs::read(temp.path().join("report.pdf")).unwrap(),
            b"previous report"
        );
        assert_eq!(
            fs::read(temp.path().join("report (1).pdf")).unwrap(),
            b"new report"
        );
        assert!(temp.path().join("Photos (1)/empty").is_dir());
        assert!(!temp.path().join("report.pdf_and_more_databeam").exists());
    }

    #[test]
    fn native_history_unwrap_preserves_existing_files_and_drops_the_ticket() {
        let temp = tempfile::tempdir().unwrap();
        let history = temp.path().join("history");
        let destination = temp.path().join("downloads");
        let blobs = temp.path().join("blobs");
        let ticket = "blobacxfr74igmsbvsbnn73wcecg5vt3kbzncqwfrdiampuufwnhkublmaaaaafyju2y4tel43bymjvsdax7k5mbrotl2p2lsbdetff6ctftksqhe";
        let mut entry = remember_native(&history, ReceiveMode::Sendme, ticket.into(), None, destination.clone(), blobs).unwrap();
        fs::create_dir_all(entry.native_cache().unwrap()).unwrap();
        assert!(entries(&history).iter().any(|saved| saved.ticket.as_deref() == Some(ticket)));
        let wrapper = destination.join("report.txt_databeam");
        fs::create_dir_all(wrapper.join("empty")).unwrap();
        fs::write(wrapper.join("report.txt"), "received").unwrap();
        fs::write(destination.join("report.txt"), "existing").unwrap();
        finish_native(&history, &mut entry, wrapper.clone(), true, true).unwrap();
        assert_eq!(fs::read_to_string(destination.join("report.txt")).unwrap(), "existing");
        assert_eq!(fs::read_to_string(destination.join("report (1).txt")).unwrap(), "received");
        assert!(destination.join("empty").is_dir());
        assert!(!wrapper.exists());
        let saved = entries(&history).pop().unwrap();
        assert!(saved.complete && saved.ticket.is_none() && saved.wrapper.is_none());
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY and a reachable Croc relay"]
    fn managed_croc_round_trip_and_move_out() {
        use crate::backend::{croc_send, CrocSendOptions};
        use sha2::{Digest, Sha256};
        use std::time::Duration;

        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
        let root = tempfile::tempdir().unwrap();
        let history = root.path().join("history");
        let destination = root.path().join("destination");
        let source = root.path().join("Photos");
        fs::create_dir_all(source.join("nested/empty")).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(
            destination.join("Photos_databeam"),
            b"existing wrapper name",
        )
        .unwrap();
        fs::create_dir(destination.join("Photos")).unwrap();
        fs::write(destination.join("Photos/existing.txt"), b"existing folder").unwrap();
        let data: Vec<u8> = (0..524288).map(|_| rand::random()).collect();
        fs::write(source.join("nested/image.bin"), &data).unwrap();
        fs::write(source.join("zero.txt"), b"").unwrap();

        let code =
            std::iter::repeat_with(|| format!("managed-test-{:016x}", rand::random::<u64>()))
                .find(|code| Sha256::digest(code.as_bytes())[31] % 4 == 0)
                .unwrap();
        let (_send_events, sender) = croc_send(
            CrocSendOptions {
                paths: vec![source],
                custom_code: Some(code.clone()),
                text_mode: false,
                text_value: None,
                route_preference: Default::default(),
                ..Default::default()
            },
            &binary,
        );
        struct CancelOnDrop(ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.request_cancel();
            }
        }
        let _sender = CancelOnDrop(sender);
        let (events, receiver) = start(
            history.clone(),
            destination.clone(),
            code,
            &binary,
            None,
            false,
            None,
        )
        .unwrap();
        let _receiver = CancelOnDrop(receiver);
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            match events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                TransferMsg::Completed => break,
                TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        let mut entry = entries(&history).pop().unwrap();
        assert!(entry.complete);
        assert!(!entry.work().exists() && !entry.offer(&history).exists());
        assert_eq!(entry.location().file_name().unwrap(), "Photos_databeam (1)");
        assert_eq!(
            fs::read(entry.location().join("Photos/nested/image.bin")).unwrap(),
            data
        );
        assert!(entry.location().join("Photos/nested/empty").is_dir());
        assert_eq!(
            fs::metadata(entry.location().join("Photos/zero.txt"))
                .unwrap()
                .len(),
            0
        );
        unwrap(&history, &mut entry).unwrap();
        assert_eq!(
            fs::read(destination.join("Photos (1)/nested/image.bin")).unwrap(),
            data
        );
        assert_eq!(
            fs::read(destination.join("Photos/existing.txt")).unwrap(),
            b"existing folder"
        );
        assert_eq!(
            fs::read(destination.join("Photos_databeam")).unwrap(),
            b"existing wrapper name"
        );
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY and a reachable Croc relay"]
    fn managed_croc_text_round_trip() {
        use crate::backend::{croc_send, CrocSendOptions};
        use sha2::{Digest, Sha256};

        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
        let root = tempfile::tempdir().unwrap();
        let history = root.path().join("history");
        let destination = root.path().join("destination");
        fs::create_dir_all(&destination).unwrap();
        let text = "--leading-dash\nLine two ☕ 日本語\nsecret-payload-pc-e2e";
        let code =
            std::iter::repeat_with(|| format!("managed-text-{:016x}", rand::random::<u64>()))
                .find(|code| Sha256::digest(code.as_bytes())[31] % 4 == 0)
                .unwrap();
        let (_send_events, sender) = croc_send(
            CrocSendOptions {
                paths: vec![],
                custom_code: Some(code.clone()),
                text_mode: true,
                text_value: Some(text.to_string()),
                route_preference: Default::default(),
                ..Default::default()
            },
            &binary,
        );
        struct CancelOnDrop(ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.request_cancel();
            }
        }
        let _sender = CancelOnDrop(sender);
        let (events, receiver) = start(
            history.clone(),
            destination,
            code,
            &binary,
            None,
            false,
            None,
        )
        .unwrap();
        let _receiver = CancelOnDrop(receiver);
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut received = None;
        loop {
            match events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                TransferMsg::ReceivedText(body) => received = Some(body),
                TransferMsg::Completed => break,
                TransferMsg::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
        assert_eq!(received.as_deref(), Some(text));
        let saved = entries(&history);
        assert_eq!(saved.len(), 1);
        let entry = &saved[0];
        assert!(entry.complete && entry.is_text);
        assert!(!entry.work().exists() && !entry.offer(&history).exists());
        assert_eq!(read_received_text(&history, &entry.id).unwrap(), text);
        let json_raw = fs::read_to_string(entry.receipt(&history)).unwrap();
        let text_raw = fs::read_to_string(entry.text_file(&history)).unwrap();
        assert!(json_raw.contains("databeam_enc") && !json_raw.contains("secret-payload-pc-e2e"));
        assert!(text_raw.contains("databeam_enc") && !text_raw.contains("secret-payload-pc-e2e"));
        assert_eq!(clear_completed_receive(&history).unwrap(), 1);
        assert!(!entry.text_file(&history).exists());
        assert!(entries(&history).is_empty());
    }

    #[test]
    #[ignore = "requires DATABEAM_CROC_TEST_BINARY and a reachable Croc relay"]
    fn managed_croc_resume_changed_payload_with_sas() {
        use crate::backend::{croc_send, CrocSendOptions};
        use sha2::{Digest, Sha256};
        use std::time::Duration;

        let binary = std::env::var("DATABEAM_CROC_TEST_BINARY").unwrap();
        let root = tempfile::tempdir().unwrap();
        let history = root.path().join("history");
        let destination = root.path().join("destination");
        let src_dir = root.path().join("src1");
        fs::create_dir_all(&destination).unwrap();
        fs::create_dir_all(&src_dir).unwrap();
        let keep_data: Vec<u8> = (0..131072).map(|_| rand::random()).collect();
        let big_data: Vec<u8> = (0..8 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        let keep_file = src_dir.join("keep.bin");
        let big_file = src_dir.join("big.bin");
        fs::write(&keep_file, &keep_data).unwrap();
        fs::write(&big_file, &big_data).unwrap();

        let code1 = std::iter::repeat_with(|| format!("rev-sas1-{:016x}", rand::random::<u64>()))
            .find(|c| Sha256::digest(c.as_bytes())[31] % 4 == 0)
            .unwrap();
        let (s1_rx, s1) = croc_send(
            CrocSendOptions {
                paths: vec![keep_file.clone(), big_file],
                custom_code: Some(code1.clone()),
                confirm_sas: true,
                ..Default::default()
            },
            &binary,
        );
        std::thread::spawn(move || {
            for msg in s1_rx {
                if let TransferMsg::CrocSasPrompt { responder, .. } = msg {
                    if let Some(tx) = responder.lock().unwrap().take() {
                        let _ = tx.send(true);
                    }
                }
            }
        });
        struct CancelOnDrop(ProcessHandle);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.request_cancel();
            }
        }
        let s1_guard = CancelOnDrop(s1);
        let (r1_rx, r1) = start_with_sas(
            history.clone(),
            destination.clone(),
            code1,
            &binary,
            None,
            true,
            None,
            true,
        )
        .unwrap();
        let r1_guard = CancelOnDrop(r1);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut saw_progress = false;
        while Instant::now() < deadline {
            match r1_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(TransferMsg::CrocSasPrompt { responder, .. }) => {
                    if let Some(tx) = responder.lock().unwrap().take() {
                        let _ = tx.send(true);
                    }
                }
                Ok(TransferMsg::CrocProgress(p)) if p.done > 0 => {
                    saw_progress = true;
                    break;
                }
                Ok(TransferMsg::Error(e)) => panic!("attempt 1 error: {e}"),
                Ok(_) => {}
                Err(_) => {}
            }
        }
        assert!(saw_progress || !entries(&history).is_empty());
        // Stop both sides cleanly before completion, saving partial entry with offer.
        drop(r1_guard);
        drop(s1_guard);
        while r1_rx.recv_timeout(Duration::from_secs(2)).is_ok() {}
        let partial = entries(&history).into_iter().find(|e| !e.complete).expect("partial entry saved");
        assert!(partial.can_change_code(&history), "strong SHA256 offer must allow payload change");

        // Second attempt: changed payload (dropped big.bin, added extra.bin) + 2FA enabled on receiver.
        let extra_file = src_dir.join("extra.bin");
        let extra_data = b"updated-payload-after-2fa".to_vec();
        fs::write(&extra_file, &extra_data).unwrap();
        let code2 = std::iter::repeat_with(|| format!("rev-sas2-{:016x}", rand::random::<u64>()))
            .find(|c| Sha256::digest(c.as_bytes())[31] % 4 == 0)
            .unwrap();
        let (s2_rx, s2) = croc_send(
            CrocSendOptions {
                paths: vec![keep_file, extra_file],
                custom_code: Some(code2.clone()),
                ..Default::default()
            },
            &binary,
        );
        std::thread::spawn(move || {
            for msg in s2_rx {
                if let TransferMsg::CrocSasPrompt { responder, .. } = msg {
                    if let Some(tx) = responder.lock().unwrap().take() {
                        let _ = tx.send(true);
                    }
                }
            }
        });
        let _s2_guard = CancelOnDrop(s2);
        let entry_id = partial.id.clone();
        let (r2_rx, r2) = start_with_sas(
            history.clone(),
            destination.clone(),
            code2,
            &binary,
            Some(partial),
            true,
            None,
            true,
        )
        .unwrap();
        let _r2_guard = CancelOnDrop(r2);
        let mut saw_sas = false;
        let mut saw_review = false;
        let deadline2 = Instant::now() + Duration::from_secs(90);
        while Instant::now() < deadline2 {
            if let Some(review) = pending_review(&history, &entry_id) {
                saw_review = true;
                assert!(review.removed.contains(&"big.bin".to_string()), "{:?}", review.removed);
                assert!(review.added.contains(&"extra.bin".to_string()), "{:?}", review.added);
                answer_review(&history, &entry_id, &review.id, true).unwrap();
            }
            match r2_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(TransferMsg::CrocSasPrompt { responder, .. }) => {
                    saw_sas = true;
                    if let Some(tx) = responder.lock().unwrap().take() {
                        let _ = tx.send(true);
                    }
                }
                Ok(TransferMsg::Completed) => break,
                Ok(TransferMsg::Error(e)) => panic!("resume error: {e}"),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("unexpected disconnect"),
            }
        }
        assert!(saw_sas, "expected 2FA SAS prompt on resumed session");
        assert!(saw_review, "expected DATABEAM_REVIEW_V1 prompt after SAS when payload changed");
        assert_eq!(fs::read(destination.join("keep.bin")).unwrap(), keep_data);
        assert_eq!(fs::read(destination.join("extra.bin")).unwrap(), extra_data);
    }

    #[test]
    fn croc_work_existing_bytes_subtracts_saved_partial_data() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("part.bin"), vec![0u8; 4096]).unwrap();
        let offer = Offer {
            wrapper: "part_databeam".into(),
            algorithm: "sha256".into(),
            total: 10_000,
            strong: true,
            entries: vec![OfferEntry {
                path: "part.bin".into(),
                size: 10_000,
                kind: "file".into(),
                digest: "abc".into(),
            }],
        };
        let existing = croc_work_existing_bytes(&work, &offer.entries);
        assert!(existing <= 10_000 && existing >= 4096 || cfg!(unix), "existing={existing}");
        let free = crate::backend::available_disk_space(dir.path()).unwrap();
        assert!(free > 0);
        check_croc_offer_storage(dir.path(), &work, &offer).unwrap();

        // Exercise the rejection against actual free space without filling the drive.
        let mut oversized = offer;
        oversized.total = free.saturating_add(1024 * 1024 * 1024);
        oversized.entries[0].size = oversized.total;
        let error = check_croc_offer_storage(dir.path(), &work, &oversized).unwrap_err();
        assert!(error.starts_with("Not enough free space to receive"), "{error}");
    }

    #[test]
    fn payload_hash_matching_ignores_code_and_wrapper_and_requires_full_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&history).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let make_entry = |id: &str, code: &str, total: u64, ready_to_save: bool| ReceiveEntry {
            id: id.into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: Some(code.into()),
            code: Some(code.into()),
            wrapper: None,
            done: if ready_to_save { total } else { 4096 },
            total,
            complete: false,
            ready_to_save,
            unwrap_on_save: false,
            is_text: false,
            updated: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: String::new(),
            sas_resume_token: None,
            error: String::new(),
        };

        let id1 = format!("{:032x}", 1);
        let mut entry1 = make_entry(&id1, "old-code-111", 10_000, false);
        fs::create_dir_all(entry1.work()).unwrap();
        fs::write(entry1.work().join("movie.mkv"), vec![1u8; 4096]).unwrap();
        fs::write(
            entry1.offer(&history),
            r#"{"wrapper":"movie_databeam","algorithm":"sha256","total":10000,"strong":true,"entries":[{"path":"movie.mkv","size":10000,"kind":"file","digest":"Zm9v"}]}"#,
        )
        .unwrap();
        entry1.save(&history).unwrap();

        // Zero-byte partial should not be matched.
        let id2 = format!("{:032x}", 2);
        let mut entry2 = make_entry(&id2, "empty-code-222", 10_000, false);
        fs::create_dir_all(entry2.work()).unwrap();
        fs::write(
            entry2.offer(&history),
            r#"{"wrapper":"other_databeam","algorithm":"sha256","total":10000,"strong":true,"entries":[{"path":"other.mkv","size":10000,"kind":"file","digest":"YmFy"}]}"#,
        )
        .unwrap();
        entry2.save(&history).unwrap();

        // Incoming offer uses a DIFFERENT Croc code and entry order, same payload digest.
        let incoming = Offer {
            wrapper: "renamed_wrapper_databeam".into(),
            algorithm: "sha256".into(),
            total: 10_000,
            strong: true,
            entries: vec![OfferEntry {
                path: "movie.mkv".into(),
                size: 10_000,
                kind: "file".into(),
                digest: "Zm9v".into(),
            }],
        };
        let matched = matching_partial_croc(&history, &incoming, "ignore-new-id", "new-code-333").unwrap();
        assert_eq!(matched.0.id, id1);
        assert!(matched.1 >= 4096);

        // Weak imohash offer must not match even if hashes look identical.
        let weak = Offer {
            algorithm: "imohash".into(),
            strong: false,
            ..incoming.clone()
        };
        assert!(!has_full_payload_hashes(&weak));
        assert!(matching_partial_croc(&history, &weak, "ignore-new-id", "new-code-333").is_none());

        // Different digest must not match.
        let mut different = incoming.clone();
        different.entries[0].digest = "ZGlmZg==".into();
        assert!(matching_partial_croc(&history, &different, "ignore-new-id", "new-code-333").is_none());

        // Older full hashes still work under the original code, but cannot
        // authorize attaching the saved work to a replacement code.
        let mut legacy = incoming;
        legacy.strong = false;
        legacy.algorithm = "xxhash".into();
        fs::write(entry1.offer(&history), serde_json::json!({
            "wrapper": "movie_databeam",
            "algorithm": "xxhash",
            "total": 10000,
            "strong": false,
            "entries": [{"path": "movie.mkv", "size": 10000, "kind": "file", "digest": "Zm9v"}]
        }).to_string()).unwrap();
        assert!(matching_partial_croc(&history, &legacy, "ignore-new-id", "new-code-333").is_none());
        assert!(matching_partial_croc(&history, &legacy, "ignore-new-id", "old-code-111").is_some());
    }

    #[test]
    fn send_history_and_shared_filters_work() {
        let dir = tempfile::tempdir().unwrap();
        let send_dir = dir.path().join("send");
        let id_partial = format!("{:032x}", 10);
        let id_complete = format!("{:032x}", 11);

        let mut e1 = SendEntry {
            id: id_partial.clone(),
            mode: TransferEngine::Croc,
            title: "clip.mp4".into(),
            paths: vec![dir.path().join("clip.mp4")],
            text: None,
            code: Some("1234-alpha-beta".into()),
            ticket: None,
            broadcast: false,
            browser: false,
            total: 5000,
            complete: false,
            updated: 0,
            updated_subsec_nanos: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            sas_resume_token: None,
            error: "Stopped".into(),
        };
        let mut e2 = SendEntry {
            id: id_complete.clone(),
            mode: TransferEngine::Sendme,
            title: "notes.txt".into(),
            paths: vec![],
            text: Some("hello world".into()),
            code: None,
            ticket: Some("blob123".into()),
            broadcast: false,
            browser: false,
            total: 11,
            complete: true,
            updated: 0,
            updated_subsec_nanos: 0,
            completed_at: Some(100),
            elapsed_ms: Some(250),
            route: Some(CrocRoute::Direct),
            sas_resume_token: None,
            error: String::new(),
        };
        save_send(&send_dir, &mut e1).unwrap();
        save_send(&send_dir, &mut e2).unwrap();

        // Older records only have seconds. Reads preserve their order relative
        // to subsecond updates made in the same second.
        e1.updated_subsec_nanos = 500;
        e2.updated = e1.updated;
        let older_path = send_dir.join(format!("{id_complete}.json"));
        let mut older = serde_json::to_value(&e2).unwrap();
        older.as_object_mut().unwrap().remove("updated_subsec_nanos");
        write_json_atomic(&send_dir, &older_path, &older).unwrap();
        write_json_atomic(&send_dir, &send_dir.join(format!("{id_partial}.json")), &e1).unwrap();
        // Simulate a pre-migration install: plaintext records that were
        // never encrypted have no migrated-file record (B7 per-file marker).
        let _ = fs::remove_file(send_dir.join(".databeam-storage-v1"));

        let all = send_entries(&send_dir);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, id_partial);
        assert_eq!(all[1].updated_subsec_nanos, 0);
        assert_eq!(
            filter_history(&all, HistoryStatusFilter::Partial, HistoryEngineFilter::All)
                .into_iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            vec![id_partial.as_str()]
        );
        assert_eq!(
            filter_history(&all, HistoryStatusFilter::Complete, HistoryEngineFilter::Sendme)
                .into_iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            vec![id_complete.as_str()]
        );

        clear_expired_sends(&send_dir, 150);
        assert_eq!(send_entries(&send_dir).len(), 1);
        discard_send(&send_dir, &id_partial).unwrap();
        assert!(send_entries(&send_dir).is_empty());
    }

    #[test]
    fn cap_sends_and_receives_keep_newest_entries_and_preserve_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let send_dir = dir.path().join("send");
        let recv_dir = dir.path().join("receive");
        let dest = dir.path().join("downloads");
        fs::create_dir_all(&dest).unwrap();

        let protected_send = format!("{:032x}", 1);
        for index in 1..=25u32 {
            let id = format!("{:032x}", index);
            let mut entry = SendEntry {
                id,
                mode: TransferEngine::Croc,
                title: format!("file-{index}.bin"),
                paths: vec![],
                text: None,
                code: Some("alpha-beta-gamma".into()),
                ticket: None,
                broadcast: false,
                browser: false,
                total: 100,
                complete: true,
                updated: 0,
                updated_subsec_nanos: 0,
                completed_at: Some(1_000 + u64::from(index)),
                elapsed_ms: Some(10),
                route: Some(CrocRoute::Direct),
                sas_resume_token: None,
                error: String::new(),
            };
            save_send(&send_dir, &mut entry).unwrap();
            entry.updated = 1_000 + u64::from(index);
            write_json_atomic(&send_dir, &send_dir.join(format!("{}.json", entry.id)), &entry).unwrap();
        }
        // Simulate pre-migration legacy records (see B7 per-file marker).
        let _ = fs::remove_file(send_dir.join(".databeam-storage-v1"));
        cap_sends(&send_dir, 20, Some(&protected_send));
        let kept_sends: Vec<_> = send_entries(&send_dir).into_iter().map(|e| e.id).collect();
        assert_eq!(kept_sends.len(), 21);
        assert!(kept_sends.contains(&protected_send));
        assert!(kept_sends.contains(&format!("{:032x}", 25)));
        assert!(!kept_sends.contains(&format!("{:032x}", 2)));

        let protected_recv = format!("{:032x}", 101);
        for index in 1..=23u32 {
            let id = format!("{:032x}", 100 + index);
            let entry = ReceiveEntry {
                id: id.clone(),
                mode: ReceiveMode::Sendme,
                destination: dest.clone(),
                original_code: None,
                code: None,
                ticket: Some(format!("ticket-{index}")),
                blob_root: None,
                wrapper: None,
                complete: true,
                ready_to_save: index == 2,
                unwrap_on_save: false,
                is_text: false,
                updated: 2_000 + u64::from(index),
                completed_at: Some(2_000 + u64::from(index)),
                elapsed_ms: Some(10),
                route: Some(CrocRoute::Relay),
                done: 100,
                total: 100,
                name: String::new(),
                sas_resume_token: None,
                error: String::new(),
            };
            write_json_atomic(&recv_dir, &entry.receipt(&recv_dir), &entry).unwrap();
        }
        cap_receives(&recv_dir, 20, Some(&protected_recv));
        let kept_recvs: Vec<_> = entries(&recv_dir).into_iter().map(|e| e.id).collect();
        assert_eq!(kept_recvs.len(), 22);
        assert!(kept_recvs.contains(&protected_recv));
        assert!(kept_recvs.contains(&format!("{:032x}", 102)));
        assert!(!kept_recvs.contains(&format!("{:032x}", 103)));
    }

    #[test]
    fn wait_for_partial_decision_handles_child_exit_cancel_and_disconnect() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;

        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let child_exited = AtomicBool::new(true);
        assert_eq!(wait_for_partial_decision(&rx, &cancel, &child_exited), None);

        let child_exited = AtomicBool::new(false);
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            wait_for_partial_decision(&rx, &cancel, &child_exited),
            Some(CrocPartialDecision::Cancel)
        );

        let cancel = AtomicBool::new(false);
        tx.send(CrocPartialDecision::ContinuePrevious).unwrap();
        assert_eq!(
            wait_for_partial_decision(&rx, &cancel, &child_exited),
            Some(CrocPartialDecision::ContinuePrevious)
        );

        drop(tx);
        assert_eq!(
            wait_for_partial_decision(&rx, &cancel, &child_exited),
            Some(CrocPartialDecision::Cancel)
        );
    }

    #[test]
    fn croc_resume_failure_guards_and_ready_to_save_matching() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&history).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let id_ready = format!("{:032x}", 20);
        let mut ready = ReceiveEntry {
            id: id_ready.clone(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: Some("ready-code-1".into()),
            code: Some("ready-code-1".into()),
            wrapper: Some("bundle_databeam".into()),
            done: 4096,
            total: 4096,
            complete: false,
            ready_to_save: true,
            unwrap_on_save: false,
            is_text: false,
            updated: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: String::new(),
            sas_resume_token: None,
            error: String::new(),
        };
        fs::create_dir_all(ready.work()).unwrap();
        fs::write(ready.work().join("clip.bin"), vec![9u8; 4096]).unwrap();
        fs::write(
            ready.offer(&history),
            r#"{"wrapper":"bundle_databeam","algorithm":"sha256","total":4096,"strong":true,"entries":[{"path":"clip.bin","size":4096,"kind":"file","digest":"cmVhZHk="}]}"#,
        )
        .unwrap();
        ready.save(&history).unwrap();

        let incoming = Offer {
            wrapper: "new_bundle_databeam".into(),
            algorithm: "sha256".into(),
            total: 4096,
            strong: true,
            entries: vec![OfferEntry {
                path: "clip.bin".into(),
                size: 4096,
                kind: "file".into(),
                digest: "cmVhZHk=".into(),
            }],
        };
        let matched = matching_partial_croc(&history, &incoming, "new-probe", "other-code").unwrap();
        assert_eq!(matched.0.id, id_ready);
        assert!(matched.0.ready_to_save);

        // Completed entries and entries missing working files cannot be resumed or reused.
        ready.complete = true;
        ready.save(&history).unwrap();
        assert!(matching_partial_croc(&history, &incoming, "new-probe", "other-code").is_none());

        let Err(err) = start(history.clone(), dest.clone(), "other-code".into(), "croc", Some(ready), false, None) else {
            panic!("completed entry should not resume");
        };
        assert!(err.to_string().contains("Cannot resume"), "{err}");

        let invalid = ReceiveEntry {
            id: "../bad-id".into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: None,
            code: Some("c".into()),
            wrapper: None,
            done: 0,
            total: 0,
            complete: false,
            ready_to_save: false,
            unwrap_on_save: false,
            is_text: false,
            updated: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: String::new(),
            sas_resume_token: None,
            error: String::new(),
        };
        let Err(err) = start(history, dest, "c".into(), "croc", Some(invalid), false, None) else {
            panic!("invalid id should not resume");
        };
        assert!(err.to_string().contains("Cannot resume"), "{err}");
    }

    #[test]
    fn clear_completed_removes_only_completed_records() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        let send_dir = history.join("send");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();

        let make_recv = |id: &str, complete: bool| ReceiveEntry {
            id: id.into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: None,
            code: Some("code".into()),
            wrapper: None,
            done: if complete { 10 } else { 5 },
            total: 10,
            complete,
            ready_to_save: false,
            unwrap_on_save: true,
            is_text: false,
            updated: 1,
            completed_at: complete.then_some(2),
            elapsed_ms: None,
            route: None,
            name: "item.bin".into(),
            sas_resume_token: None,
            error: String::new(),
        };
        let done_id = "11111111111141118111111111111111";
        let part_id = "22222222222242228222222222222222";
        fs::create_dir_all(dest.join(format!(".databeam-croc-{part_id}"))).unwrap();
        make_recv(done_id, true).save(&history).unwrap();
        make_recv(part_id, false).save(&history).unwrap();
        assert_eq!(clear_completed_receive(&history).unwrap(), 1);
        assert_eq!(entries(&history).iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec![part_id]);

        let make_send = |id: &str, complete: bool| SendEntry {
            id: id.into(),
            mode: ReceiveMode::Sendme,
            title: "sent.bin".into(),
            total: 10,
            paths: Vec::new(),
            text: None,
            code: None,
            ticket: None,
            broadcast: false,
            browser: false,
            updated: 1,
            updated_subsec_nanos: 0,
            completed_at: complete.then_some(2),
            elapsed_ms: None,
            route: None,
            sas_resume_token: None,
            complete,
            error: String::new(),
        };
        let mut s_done = make_send(done_id, true);
        let mut s_part = make_send(part_id, false);
        save_send(&send_dir, &mut s_done).unwrap();
        save_send(&send_dir, &mut s_part).unwrap();
        assert_eq!(clear_completed_send(&send_dir).unwrap(), 1);
        assert_eq!(send_entries(&send_dir).iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec![part_id]);
    }

    #[test]
    fn key_dir_for_history_handles_bare_relative_paths() {
        assert_eq!(key_dir_for_history(Path::new("croc-receives")), Path::new("."));
        assert_eq!(
            key_dir_for_history(Path::new("croc-receives/send")),
            Path::new(".")
        );
        assert_eq!(key_dir_for_history(Path::new("")), Path::new("."));
        assert_eq!(
            key_dir_for_history(Path::new("/tmp/app/croc-receives/send")),
            Path::new("/tmp/app")
        );
    }

    #[test]
    fn load_json_entries_reencrypts_legacy_plaintext_records() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let send_dir = history.join("send");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&send_dir).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let id = "33333333333343338333333333333333";
        fs::create_dir_all(dest.join(format!(".databeam-croc-{id}"))).unwrap();
        let recv = ReceiveEntry {
            id: id.into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest,
            original_code: None,
            code: Some("123-alpha-beta".into()),
            wrapper: None,
            done: 0,
            total: 10,
            complete: false,
            ready_to_save: false,
            unwrap_on_save: true,
            is_text: false,
            updated: 1,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: "item.bin".into(),
            sas_resume_token: Some("legacy-tok".into()),
            error: String::new(),
        };
        let recv_path = recv.receipt(&history);
        write_json_atomic(&history, &recv_path, &recv).unwrap();
        assert!(!fs::read_to_string(&recv_path).unwrap().contains("databeam_enc"));

        let loaded = entries(&history);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].sas_resume_token.as_deref(), Some("legacy-tok"));
        assert!(fs::read_to_string(&recv_path).unwrap().contains("databeam_enc"));

        let send = SendEntry {
            id: id.into(),
            mode: ReceiveMode::Croc,
            title: "sent.bin".into(),
            total: 10,
            paths: Vec::new(),
            text: Some("secret".into()),
            code: Some("123-alpha-beta".into()),
            ticket: None,
            broadcast: false,
            browser: false,
            updated: 1,
            updated_subsec_nanos: 0,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            sas_resume_token: Some("send-tok".into()),
            complete: false,
            error: String::new(),
        };
        let send_path = send_dir.join(format!("{id}.json"));
        write_json_atomic(&send_dir, &send_path, &send).unwrap();
        assert!(!fs::read_to_string(&send_path).unwrap().contains("databeam_enc"));

        let loaded_sends = send_entries(&send_dir);
        assert_eq!(loaded_sends.len(), 1);
        assert_eq!(loaded_sends[0].sas_resume_token.as_deref(), Some("send-tok"));
        assert!(fs::read_to_string(&send_path).unwrap().contains("databeam_enc"));
    }

    #[test]
    fn start_with_sas_ignores_resume_token_unless_confirm_sas_enabled() {
        let token = Some("sas-resume".to_string());
        assert_eq!(effective_receive_sas_resume_token(false, &token), None);
        assert_eq!(
            effective_receive_sas_resume_token(true, &token).as_deref(),
            Some("sas-resume")
        );
    }

    #[test]
    fn clear_all_for_compat_break_removes_partials_and_undecryptable_files() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let send_dir = history.join("send");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&send_dir).unwrap();

        let id = "44444444444444448444444444444444";
        let work = dest.join(format!(".databeam-croc-{id}"));
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("part.bin"), b"partial").unwrap();

        ReceiveEntry {
            id: id.into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: None,
            code: Some("code".into()),
            wrapper: None,
            done: 5,
            total: 10,
            complete: false,
            ready_to_save: false,
            unwrap_on_save: true,
            is_text: false,
            updated: 1,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: "item.bin".into(),
            sas_resume_token: None,
            error: String::new(),
        }
        .save(&history)
        .unwrap();

        let orphan_id = "55555555555555558555555555555555";
        let orphan_work = dest.join(format!(".databeam-croc-{orphan_id}"));
        fs::create_dir_all(&orphan_work).unwrap();
        fs::write(orphan_work.join("orphan.bin"), b"orphan").unwrap();
        let unrelated = dest.join(".databeam-croc-keep-nonhex");
        fs::create_dir_all(&unrelated).unwrap();

        fs::write(history.join("corrupt.json"), b"{bad").unwrap();
        fs::write(send_dir.join("corrupt-send.json"), b"{bad").unwrap();

        clear_all_for_compat_break(&history, &send_dir, &[dest]);
        assert!(!work.exists());
        assert!(!orphan_work.exists());
        assert!(unrelated.exists());
        assert!(entries(&history).is_empty());
        assert!(send_entries(&send_dir).is_empty());
        assert!(!history.join("corrupt.json").exists());
        assert!(!send_dir.join("corrupt-send.json").exists());
    }

    #[test]
    fn clear_all_sas_tokens_preserves_updated_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let send_dir = history.join("send");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&send_dir).unwrap();

        let token = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        let recv_id = "66666666666666668666666666666666";
        let recv = ReceiveEntry {
            id: recv_id.into(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest,
            original_code: Some("old-code".into()),
            code: Some("old-code".into()),
            wrapper: None,
            done: 12,
            total: 24,
            complete: false,
            ready_to_save: false,
            unwrap_on_save: true,
            is_text: false,
            updated: 111_222,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: "part.bin".into(),
            sas_resume_token: Some(token.into()),
            error: String::new(),
        };
        fs::create_dir_all(recv.work()).unwrap();
        let aad_r = format!("databeam:history-recv:{recv_id}");
        crate::secure_storage::write_encrypted_json_atomic(
            key_dir_for_history(&history),
            &history,
            &recv.receipt(&history),
            &recv,
            aad_r.as_bytes(),
            true,
            false,
        )
        .unwrap();

        let send_id = "77777777777777778777777777777777";
        let send = SendEntry {
            id: send_id.into(),
            mode: TransferEngine::Croc,
            title: "file.bin".into(),
            paths: vec![dir.path().join("file.bin")],
            text: None,
            code: Some("send-code".into()),
            ticket: None,
            broadcast: false,
            browser: false,
            total: 24,
            complete: false,
            updated: 333_444,
            updated_subsec_nanos: 555_666,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            sas_resume_token: Some(token.into()),
            error: String::new(),
        };
        let aad_s = format!("databeam:history-send:{send_id}");
        crate::secure_storage::write_encrypted_json_atomic(
            key_dir_for_history(&send_dir),
            &send_dir,
            &send_dir.join(format!("{send_id}.json")),
            &send,
            aad_s.as_bytes(),
            true,
            false,
        )
        .unwrap();

        clear_all_receive_sas_tokens(&history).unwrap();
        clear_all_send_sas_tokens(&send_dir).unwrap();

        let reloaded_recv = entries(&history);
        assert_eq!(reloaded_recv.len(), 1);
        assert_eq!(reloaded_recv[0].updated, 111_222);
        assert!(reloaded_recv[0].sas_resume_token.is_none());

        let reloaded_send = send_entries(&send_dir);
        assert_eq!(reloaded_send.len(), 1);
        assert_eq!(reloaded_send[0].updated, 333_444);
        assert_eq!(reloaded_send[0].updated_subsec_nanos, 555_666);
        assert!(reloaded_send[0].sas_resume_token.is_none());
    }

    #[test]
    fn text_history_title_bounds_and_collapses_whitespace() {
        assert_eq!(text_history_title("   \n\t "), None);
        assert_eq!(text_history_title("hello\n  world\t!"), Some("Text: hello world !".into()));
        let long_word = "a".repeat(60);
        let title = text_history_title(&long_word).unwrap();
        assert_eq!(title, format!("Text: {}…", "a".repeat(40)));
    }

    #[test]
    fn start_with_sas_persists_encrypted_text_receive_sidecar_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();

        let payload = "Line one\nLine two with unicode ☕ and secret-token-123";
        let payload_file = dir.path().join("payload.txt");
        fs::write(&payload_file, payload).unwrap();

        #[cfg(windows)]
        let script = {
            let path = dir.path().join("mock-croc-text.cmd");
            let body = format!(
                "@echo off\r\necho Receiving text message (53 B) 1>&2\r\npowershell -NoProfile -Command \"$b=[IO.File]::ReadAllBytes('{}'); [Console]::OpenStandardOutput().Write($b,0,$b.Length)\"\r\n",
                payload_file.to_string_lossy().replace('\'', "''")
            );
            fs::write(&path, body).unwrap();
            path
        };
        #[cfg(not(windows))]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join("mock-croc-text.sh");
            let escaped = payload_file.to_string_lossy().replace('\'', "'\\''");
            let body = format!(
                "#!/bin/sh\nprintf 'Receiving text message (53 B)\\n' >&2\ncat '{escaped}'\n"
            );
            fs::write(&path, body).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };

        let (rx, _handle) = start_with_sas(
            history.clone(),
            dest.clone(),
            "test-word-code".into(),
            script.to_str().unwrap(),
            None,
            true,
            None,
            false,
        )
        .unwrap();

        let mut received = None;
        let mut completed = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(TransferMsg::ReceivedText(text)) => received = Some(text),
                Ok(TransferMsg::Completed) => {
                    completed = true;
                    break;
                }
                Ok(TransferMsg::Error(err)) => panic!("unexpected error: {err}"),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(completed, "text receive did not complete");
        assert_eq!(received.as_deref(), Some(payload));

        let saved = entries(&history);
        assert_eq!(saved.len(), 1);
        let entry = &saved[0];
        assert!(entry.is_text);
        assert!(entry.complete);
        assert_eq!(entry.mode, ReceiveMode::Croc);
        assert_eq!(entry.total, payload.len() as u64);
        assert_eq!(entry.done, payload.len() as u64);
        assert!(entry.code.is_none());
        assert!(entry.original_code.is_none());
        assert!(entry.sas_resume_token.is_none());
        assert!(!entry.work().exists());
        assert_eq!(entry.title(&history), "Text: Line one Line two with unicode ☕ and sec…");

        let receipt_raw = fs::read_to_string(entry.receipt(&history)).unwrap();
        assert!(receipt_raw.contains("databeam_enc"));
        assert!(!receipt_raw.contains("secret-token-123"));

        let text_raw = fs::read_to_string(entry.text_file(&history)).unwrap();
        assert!(text_raw.contains("databeam_enc"));
        assert!(!text_raw.contains("secret-token-123"));
        assert_eq!(read_received_text(&history, &entry.id).unwrap(), payload);

        // Verify clear_completed removes both .json and .text sidecar.
        assert_eq!(clear_completed_receive(&history).unwrap(), 1);
        assert!(entries(&history).is_empty());
        assert!(!entry.text_file(&history).exists());
        assert!(read_received_text(&history, &entry.id).is_err());
    }

    #[test]
    fn text_receive_truncates_oversized_history_and_caps_or_clears_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("croc-receives");
        let send_dir = history.join("send");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&send_dir).unwrap();
        fs::create_dir_all(&dest).unwrap();

        let id = format!("{:032x}", 901);
        let mut entry = ReceiveEntry {
            id: id.clone(),
            mode: ReceiveMode::Croc,
            ticket: None,
            blob_root: None,
            destination: dest.clone(),
            original_code: Some("1234-secret".into()),
            code: Some("1234-secret".into()),
            wrapper: None,
            done: 0,
            total: 0,
            complete: false,
            ready_to_save: false,
            unwrap_on_save: false,
            is_text: false,
            updated: 1,
            completed_at: None,
            elapsed_ms: None,
            route: None,
            name: String::new(),
            sas_resume_token: Some("tok".into()),
            error: String::new(),
        };
        let huge = format!("{}☕{}", "x".repeat(MAX_HISTORY_TEXT_BYTES - 1), "tail");
        finish_text_receive(&history, &mut entry, &huge).unwrap();
        assert_eq!(entry.total, huge.len() as u64);
        let stored = read_received_text(&history, &id).unwrap();
        assert!(stored.len() <= MAX_HISTORY_TEXT_BYTES);
        assert!(stored.ends_with('x'));

        clear_all_for_compat_break(&history, &send_dir, &[dest]);
        assert!(entries(&history).is_empty());
        assert!(!entry.text_file(&history).exists());
    }
}
