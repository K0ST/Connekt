use super::checkpoint_lease::{self, CheckpointLease};
use super::multipath::{
    checkpoint_paths, choose_block_size, cleanup_expired_checkpoints, decode_block_header,
    load_resume_checkpoint, save_resume_checkpoint, sha256_file, RangeTracker, BLOCK_HEADER_LEN,
    RESUME_MAX_AGE, RESUME_MIN_FILE_BYTES,
};
use super::{
    invalid, random_id, valid_id, valid_name, FileProgress, FileReceipt, FileStage, IDLE, PREFIX,
    WINDOW,
};
use crate::{
    ChannelHandle, ConnektError, InboundStream, IncomingRequest, Result, DEFAULT_STREAM_CHUNK_SIZE,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant as StdInstant},
};
use tokio::{
    fs,
    io::AsyncWriteExt,
    sync::{mpsc, oneshot, watch},
    time::{timeout, Instant},
};
use tokio_util::sync::CancellationToken;

const RETENTION: Duration = Duration::from_secs(120);
const MAX_RECORDS: usize = 256;
// Shared across the sender's streams. Even one busy path fits in the
// multipath relay while the local receiver is briefly delayed by disk I/O.
const RECEIVER_WINDOW_BYTES: u64 = 2 * 1024 * 1024;
type Key = (String, String, String); // authenticated source / id / attempt
type Handler =
    dyn Fn(IncomingFile) -> Pin<Box<dyn Future<Output = Result<FileReceipt>> + Send>> + Send + Sync;

#[derive(Default, Clone)]
pub struct FileSaveOptions {
    /// A specific local name fails on collision. Default names get a numbered suffix (e.g. `photo (1).png`).
    pub name: Option<String>,
    /// Checked against both the offered size and every write.
    pub max_bytes: Option<u64>,
    /// Optional receiver-side progress callback with per-path stats and merged segments.
    pub on_progress: Option<Arc<dyn Fn(FileProgress) + Send + Sync>>,
}

impl std::fmt::Debug for FileSaveOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSaveOptions")
            .field("name", &self.name)
            .field("max_bytes", &self.max_bytes)
            .field("on_progress", &self.on_progress.is_some())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Commit {
    size: u64,
    sha256: String,
}

/// Physical paths of buffered bytes. Adjacent fragments normally share a path.
#[derive(Default)]
struct ChunkSources(VecDeque<(usize, Arc<str>)>);

impl ChunkSources {
    fn push(&mut self, size: usize, group: Arc<str>) {
        if size == 0 {
            return;
        }
        if let Some((len, previous)) = self.0.back_mut() {
            if *previous == group {
                *len += size;
                return;
            }
        }
        // Keep bookkeeping bounded even for one-byte fragments alternating media.
        // Report exceptionally fragmented tails as mixed instead of guessing a path.
        if self.0.len() >= 4096 {
            let (length, last_group) = self.0.back_mut().unwrap();
            *last_group = Arc::from("mixed");
            *length += size;
        } else {
            self.0.push_back((size, group));
        }
    }

    fn consume(&mut self, mut size: usize, mut on_fragment: impl FnMut(usize, &str)) {
        while size > 0 {
            let (available, group) = self.0.front_mut().expect("source for buffered file bytes");
            let length = size.min(*available);
            on_fragment(length, group);
            size -= length;
            *available -= length;
            if *available == 0 {
                self.0.pop_front();
            }
        }
    }
}

struct VerificationProgress {
    size: u64,
    sender_bytes: u64,
    receiver_bytes: Arc<AtomicU64>,
    last_activity: Arc<Mutex<Instant>>,
}

struct Record {
    verify: Option<VerificationProgress>,
    stream: Option<oneshot::Sender<InboundStream>>,
    mp_streams: Option<mpsc::UnboundedSender<InboundStream>>,
    completion: Option<oneshot::Sender<Commit>>,
    expected: Option<Commit>,
    bytes: u64,
    committing: bool,
    cancelled_explicitly: bool,
    done: Option<(Instant, Value)>,
    cancel: CancellationToken,
}

impl Record {
    fn is_saved(&self) -> bool {
        self.done
            .as_ref()
            .is_some_and(|(_, reply)| reply["status"] == "saved")
    }

    fn is_finished_or_committing(&self) -> bool {
        self.committing
            || self.cancelled_explicitly
            || self
                .done
                .as_ref()
                .is_some_and(|(_, reply)| reply["status"] != "cancelled")
    }

    fn finish(&mut self, reply: Value) {
        if self.done.is_none() {
            self.done = Some((Instant::now(), reply));
            self.stream.take();
            self.mp_streams.take();
            self.completion.take();
        }
    }

    fn cancel(&mut self, explicit: bool) {
        if self.done.is_none() && !self.committing {
            if explicit {
                self.cancelled_explicitly = true;
            }
            self.cancel.cancel();
            self.finish(json!({"status":"cancelled"}));
        }
    }

    fn respond(&mut self, request: Value) -> Value {
        let failure = || json!({"status":"failed","reason":"Invalid file commit"});
        if matches!(request["op"].as_str(), Some("cancel" | "interrupt")) {
            self.cancel(request["op"] == "cancel");
        } else if request["op"] == "commit" {
            let Ok(commit) = serde_json::from_value::<Commit>(request) else {
                return failure();
            };
            if let Some(previous) = &self.expected {
                if previous != &commit {
                    return failure();
                }
            } else if let Some(tx) = self.completion.take() {
                self.expected = Some(commit.clone());
                let _ = tx.send(commit);
            }
        } else if request["op"] == "progress" {
            if let (Some(state), Some(bytes)) =
                (&mut self.verify, request["verified_bytes"].as_u64())
            {
                if bytes > state.sender_bytes && bytes <= state.size {
                    state.sender_bytes = bytes;
                    *state.last_activity.lock().unwrap() = Instant::now();
                }
            }
        } else {
            return json!({"status":"unknown"});
        }
        if let Some((_, reply)) = &self.done {
            return reply.clone();
        }
        let mut reply = json!({"status":"receiving","bytes": self.bytes});
        if let Some(state) = &self.verify {
            reply["verified_bytes"] = state.receiver_bytes.load(Ordering::Relaxed).into();
        }
        reply
    }
}

pub(crate) struct Inbox {
    channel: String,
    handler: Arc<Handler>,
    entries: Mutex<HashMap<Key, Arc<Mutex<Record>>>>,
}

impl ChannelHandle {
    /// Register a single file receiver. The handler must save or reject the offer.
    ///
    /// ```no_run
    /// # async fn run(hub: connekt_hub::ConnektHub) -> connekt_hub::Result<()> {
    /// hub.channel("photos").on_file(|file| async move {
    ///     file.save_to("./inbox").await
    /// }).await?;
    /// # Ok(()) }
    /// ```
    pub async fn on_file<F, Fut>(&self, handler: F) -> Result<()>
    where
        F: Fn(IncomingFile) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<FileReceipt>> + Send + 'static,
    {
        let inbox = Inbox {
            channel: self.name().to_owned(),
            handler: Arc::new(move |file| Box::pin(handler(file))),
            entries: Mutex::default(),
        };
        self.hub
            .register_files(format!("{PREFIX}{}", self.name()), Arc::new(inbox))
            .await
    }
}

impl Inbox {
    pub(crate) fn disconnect(&self, peer: Option<&str>) {
        self.entries.lock().unwrap().retain(|(src, _, _), record| {
            if peer.is_some_and(|p| p != src) {
                return true;
            }
            let mut guard = record.lock().unwrap();
            if guard.committing || guard.is_saved() {
                return true;
            }
            guard.cancel(false);
            false
        });
    }

    fn get(&self, key: &Key) -> Option<Arc<Mutex<Record>>> {
        let mut entries = self.entries.lock().unwrap();
        let expired = entries
            .get(key)?
            .lock()
            .unwrap()
            .done
            .as_ref()
            .is_some_and(|(t, _)| t.elapsed() >= RETENTION);
        if expired {
            entries.remove(key);
            return None;
        }
        entries.get(key).cloned()
    }

    pub(crate) async fn request(&self, req: IncomingRequest) -> Bytes {
        let body = serde_json::from_slice::<Value>(&req.payload).unwrap_or_default();
        let key = (
            req.src,
            body["id"].as_str().unwrap_or_default().to_owned(),
            body["attempt"].as_str().unwrap_or_default().to_owned(),
        );
        let reply = if body["op"] == "offer" {
            self.offer(key, body).await
        } else if let Some(entry) = self.get(&key) {
            entry.lock().unwrap().respond(body)
        } else {
            json!({"status":"unknown"})
        };
        reply.to_string().into()
    }

    pub(crate) async fn stream(&self, stream: InboundStream) {
        let key = (
            stream.src().to_owned(),
            stream.meta().get("id").cloned().unwrap_or_default(),
            stream.meta().get("attempt").cloned().unwrap_or_default(),
        );
        let is_mp = stream.meta().get("mp").is_some_and(|v| v == "1");
        if is_mp {
            let mp_tx = self
                .get(&key)
                .and_then(|record| record.lock().unwrap().mp_streams.clone());
            if let Some(tx) = mp_tx {
                if let Err(err) = tx.send(stream) {
                    err.0.reject("expired multipath file offer").await;
                }
            } else {
                stream.reject("unknown multipath file offer").await;
            }
            return;
        }
        let tx = self
            .get(&key)
            .and_then(|record| record.lock().unwrap().stream.take());
        if let Some(tx) = tx {
            if let Err(stream) = tx.send(stream) {
                stream.reject("expired file offer").await;
            }
        } else {
            stream.reject("unknown file offer").await;
        }
    }

    async fn offer(&self, key: Key, body: Value) -> Value {
        #[derive(Deserialize)]
        struct Offer {
            name: String,
            size: Option<u64>,
            mime: Option<String>,
            #[serde(default)]
            meta: BTreeMap<String, String>,
            #[serde(default)]
            fingerprint: Option<String>,
            #[serde(default)]
            multipath: Option<bool>,
            #[serde(default)]
            chunk_size: Option<u32>,
            #[serde(default)]
            verify_progress_v1: bool,
        }
        let reject = |reason: &str| json!({"status":"rejected","reason":reason});
        let Ok(offer) = serde_json::from_value::<Offer>(body) else {
            return reject("Invalid offer");
        };
        if !super::valid_meta_size(&offer.meta) {
            return reject("Invalid file metadata");
        }
        if !valid_name(&offer.name) || !valid_id(&key.1) || !valid_id(&key.2) {
            return reject("Invalid name or identifier");
        }
        let (ready, decision) = oneshot::channel();
        let (tx, stream) = oneshot::channel();
        let (mp_tx, mp_rx) = mpsc::unbounded_channel();
        let (commit, completion) = oneshot::channel();
        let cancel = CancellationToken::new();
        let record = Arc::new(Mutex::new(Record {
            verify: None,
            stream: Some(tx),
            mp_streams: Some(mp_tx),
            completion: Some(commit),
            bytes: 0,
            expected: None,
            committing: false,
            cancelled_explicitly: false,
            done: None,
            cancel: cancel.clone(),
        }));
        {
            let mut entries = self.entries.lock().unwrap();
            entries.retain(|_, r| {
                r.lock()
                    .unwrap()
                    .done
                    .as_ref()
                    .is_none_or(|(at, _)| at.elapsed() < RETENTION)
            });
            if entries.contains_key(&key) {
                return reject("Duplicate offer");
            }
            // This inbox is scoped to a channel. A fresh attempt must not save
            // a second copy if the original receipt went missing.
            for ((src, id, _), existing) in entries.iter() {
                if src == &key.0 && id == &key.1 {
                    match &existing.lock().unwrap().done {
                        Some((_, reply)) if reply["status"] == "saved" => {
                            return reject("File ID already saved");
                        }
                        // The stream can close before the receiver commits it.
                        None => return json!({"status": "queued"}),
                        _ => {}
                    }
                }
            }
            if entries.len() >= MAX_RECORDS {
                let oldest = entries
                    .iter()
                    .filter_map(|(k, r)| {
                        r.lock()
                            .unwrap()
                            .done
                            .as_ref()
                            .map(|(t, _)| (*t, k.clone()))
                    })
                    .min();
                if let Some((_, key)) = oldest {
                    entries.remove(&key);
                } else {
                    return reject("Receiver busy");
                }
            }
            entries.insert(key.clone(), record.clone());
        }
        let file = IncomingFile {
            id: key.1,
            src: key.0,
            channel: self.channel.clone(),
            name: offer.name,
            size: offer.size,
            mime: offer.mime,
            meta: offer.meta,
            fingerprint: offer.fingerprint,
            multipath: offer.multipath == Some(true),
            chunk_size: offer.chunk_size,
            verify_progress: offer.verify_progress_v1,
            ready,
            stream,
            mp_streams: mp_rx,
            completion,
            record: record.clone(),
            cancel: cancel.clone(),
        };
        let handler = self.handler.clone();
        let worker = record.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => (),
                _ = handler(file) => (),
            }
            worker
                .lock()
                .unwrap()
                .finish(json!({"status":"failed","reason":"Receiver did not save the file"}));
        });
        match timeout(IDLE, decision).await {
            Ok(Ok(reply)) => reply,
            _ => {
                record.lock().unwrap().cancel(false);
                reject("Receiver did not accept")
            }
        }
    }
}

/// A pending offer scoped to its original peer and channel. Consumed by one decision.
pub struct IncomingFile {
    pub src: String,
    pub id: String,
    channel: String,
    pub name: String,
    pub size: Option<u64>,
    pub mime: Option<String>,
    /// Untrusted application metadata. Missing metadata is an empty map.
    pub meta: BTreeMap<String, String>,
    fingerprint: Option<String>,
    multipath: bool,
    chunk_size: Option<u32>,
    verify_progress: bool,
    ready: oneshot::Sender<Value>,
    stream: oneshot::Receiver<InboundStream>,
    mp_streams: mpsc::UnboundedReceiver<InboundStream>,
    completion: oneshot::Receiver<Commit>,
    record: Arc<Mutex<Record>>,
    cancel: CancellationToken,
}

// The name is generated locally in the destination directory. Linking the
// completed file is atomic and never follows or replaces an existing target.
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// Never send the OS error string or a receiver-local path over the wire.
fn storage_code(error: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "PERMISSION_DENIED",
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "INSUFFICIENT_STORAGE",
        ErrorKind::Unsupported | ErrorKind::CrossesDevices => "STORAGE_UNSUPPORTED",
        ErrorKind::NotFound
        | ErrorKind::NotADirectory
        | ErrorKind::IsADirectory
        | ErrorKind::ResourceBusy
        | ErrorKind::AlreadyExists => "DESTINATION_UNAVAILABLE",
        _ => "FILE_ERROR",
    }
}

fn fail_record(record: &Mutex<Record>, reason: &str) {
    record
        .lock()
        .unwrap()
        .finish(json!({"status":"failed","reason":reason}));
}

fn storage_failure(record: &Mutex<Record>, error: std::io::Error) -> ConnektError {
    let code = storage_code(&error);
    fail_record(record, code);
    ConnektError::FileTransfer(code.into())
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn collision_candidate(name: &str, n: u32) -> Option<String> {
    if n == 0 {
        return valid_name(name).then(|| name.to_owned());
    }
    let suffix = format!(" ({n})");
    let (stem, extension) = name
        .rfind('.')
        .filter(|&dot| dot > 0 && dot < name.len() - 1)
        .map_or((name, ""), |dot| name.split_at(dot));
    if suffix.len() + extension.len() < 255 {
        let stem = truncate_utf8_bytes(stem, 255 - suffix.len() - extension.len());
        let candidate = if stem.is_empty() {
            format!("({n}){extension}")
        } else {
            format!("{stem}{suffix}{extension}")
        };
        if valid_name(&candidate) {
            return Some(candidate);
        }
    }
    let candidate = format!("{}{suffix}", truncate_utf8_bytes(name, 255 - suffix.len()));
    Some(if valid_name(&candidate) {
        candidate
    } else {
        format!("({n})")
    })
}

fn publish_exclusive(src: &Path, dest: &Path) -> std::io::Result<()> {
    // The receiver owns cleanup. A name collision must leave the completed
    // source intact so the caller can try the next numbered filename.
    let mut source = tempfile::TempPath::try_from_path(src)?;
    source.disable_cleanup(true);
    match source.persist_noclobber(dest) {
        Ok(()) => Ok(()),
        Err(err) if err.error.kind() == std::io::ErrorKind::CrossesDevices => {
            let directory = dest.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            let mut staged = tempfile::NamedTempFile::new_in(directory)?;
            std::io::copy(&mut std::fs::File::open(src)?, staged.as_file_mut())?;
            staged.as_file().sync_all()?;
            staged.persist_noclobber(dest).map_err(|e| e.error)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
        Err(err) => Err(err.error),
    }
}

/// Used only by the local runtime's one-shot Node file publisher.
#[doc(hidden)]
pub fn publish_node_temp(
    source: &Path,
    target: &Path,
    size: u64,
    dev: u64,
    ino: u64,
) -> std::io::Result<()> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    let uuid = name
        .strip_prefix(".connekt-")
        .and_then(|s| s.strip_suffix(".part"))
        .ok_or_else(invalid)?;
    if !source.is_absolute()
        || source.parent() != target.parent()
        || source == target
        || !target
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(valid_name)
        || uuid.len() != 36
        || !uuid.bytes().enumerate().all(|(index, c)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return Err(invalid());
    }
    let metadata = std::fs::symlink_metadata(source)?;
    if !metadata.is_file() || metadata.len() != size {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 || metadata.dev() != dev || metadata.ino() != ino {
            return Err(invalid());
        }
    }
    #[cfg(not(unix))]
    let _ = (dev, ino);
    publish_exclusive(source, target)
}

async fn commit_temp_to_directory(
    temp_path: &Path,
    directory: &Path,
    name: &str,
    exact: bool,
    lease: Option<CheckpointLease>,
) -> std::io::Result<String> {
    let temp_path = temp_path.to_path_buf();
    let directory = directory.to_path_buf();
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || {
        let _lease = lease;
        for n in 0..1000u32 {
            let Some(local) = collision_candidate(&name, n) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid collision filename",
                ));
            };
            let dest = directory.join(&local);
            match publish_exclusive(&temp_path, &dest) {
                Ok(()) => return Ok(local),
                Err(err) if !exact && err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "join error"))?
}

async fn prepare(directory: &Path) -> Result<(PathBuf, std::fs::File, TempFile)> {
    fs::create_dir_all(directory).await?;
    let directory = fs::canonicalize(directory).await?;
    let temp_path = directory.join(format!(".connekt-{}.part", random_id()?));
    // Create the cleanup guard in the blocking worker too. If cancellation
    // races the open operation, dropping its result still removes the file.
    let (output, temp) = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        Ok((open.open(&temp_path)?, TempFile(temp_path)))
    })
    .await
    .map_err(|_| ConnektError::Closed)??;
    Ok((directory, output, temp))
}

struct CheckpointData {
    file: std::fs::File,
    lease: CheckpointLease,
}

struct OpenedCheckpoint {
    part_path: PathBuf,
    meta_path: PathBuf,
    data: Arc<CheckpointData>,
    ranges: Vec<(u64, u64)>,
}

fn open_checkpoint(
    directory: &Path,
    src: &str,
    channel: &str,
    name: &str,
    fingerprint: &str,
    total_size: u64,
) -> std::io::Result<OpenedCheckpoint> {
    let owned = super::multipath::resume_directory(directory)?;
    cleanup_expired_checkpoints(&owned, RESUME_MAX_AGE);
    let key = super::multipath::checkpoint_key(src, channel, name, fingerprint, total_size);
    let lease = checkpoint_lease::acquire(&owned, &key)?;
    // Recognize existing releases only by the exact key, identity and
    // validated metadata. Never scan, truncate or clean the legacy directory.
    let resumed = load_resume_checkpoint(&owned, src, channel, name, fingerprint, total_size)
        .or_else(|| load_resume_checkpoint(directory, src, channel, name, fingerprint, total_size));
    if let Some((part_path, meta_path, ranges)) = resumed {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part_path)?;
        return Ok(OpenedCheckpoint {
            part_path,
            meta_path,
            data: Arc::new(CheckpointData { file, lease }),
            ranges,
        });
    }
    let (part_path, meta_path) =
        checkpoint_paths(&owned, src, channel, name, fingerprint, total_size);
    let mut open = std::fs::OpenOptions::new();
    open.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let file = match open.open(&part_path) {
        Ok(file) => file,
        // A process can exit between exclusive creation and the first checkpoint.
        // Only reclaim its empty SDK-owned partial with no metadata.
        Err(e)
            if e.kind() == std::io::ErrorKind::AlreadyExists
                && std::fs::symlink_metadata(&part_path)
                    .is_ok_and(|m| m.is_file() && m.len() == 0)
                && std::fs::symlink_metadata(&meta_path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&part_path)?
        }
        Err(e) => return Err(e),
    };
    save_resume_checkpoint(&meta_path, src, channel, fingerprint, total_size, &[])?;
    Ok(OpenedCheckpoint {
        part_path,
        meta_path,
        data: Arc::new(CheckpointData { file, lease }),
        ranges: Vec::new(),
    })
}

impl IncomingFile {
    /// Returns the logical channel name on which this file was offered.
    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// Numbered suffix collision naming (`photo (1).png`) is now the default.
    /// Kept as a backwards-compatible no-op.
    #[doc(hidden)]
    pub fn with_numbered_suffix(self) -> Self {
        self
    }

    /// Cancel this offer or an in-progress save. A committed file is preserved.
    pub fn cancellation_handle(&self) -> impl Fn() + Send + Sync + 'static {
        let record = self.record.clone();
        move || record.lock().unwrap().cancel(true)
    }

    pub fn reject(self, reason: impl Into<String>) -> Result<FileReceipt> {
        let reason = reason.into();
        let reply = json!({"status":"rejected","reason":reason});
        self.record.lock().unwrap().finish(reply.clone());
        let _ = self.ready.send(reply);
        Err(ConnektError::FileRejected(reason))
    }

    /// Save the incoming file into `directory`, adding a numbered suffix on name collisions.
    pub async fn save_to(self, directory: impl AsRef<Path>) -> Result<FileReceipt> {
        self.save_to_with(directory, FileSaveOptions::default())
            .await
    }

    /// Save the incoming file to an exact target file path without overwriting existing files.
    pub async fn save_as(self, path: impl AsRef<Path>) -> Result<FileReceipt> {
        self.save_as_with(path, FileSaveOptions::default()).await
    }

    /// Save the incoming file to an exact target file path with custom options.
    ///
    /// The parent directory and filename are taken from `path` (overriding `options.name`).
    /// Fails without overwriting if a file already exists at `path`.
    pub async fn save_as_with(
        self,
        path: impl AsRef<Path>,
        mut options: FileSaveOptions,
    ) -> Result<FileReceipt> {
        let path = path.as_ref();
        let ends_with_sep = path
            .as_os_str()
            .to_str()
            .is_some_and(|s| s.ends_with('/') || s.ends_with('\\'));
        let Some(file_name) = (!ends_with_sep)
            .then(|| path.file_name().and_then(|n| n.to_str()))
            .flatten()
            .map(str::to_owned)
        else {
            return self.reject("Invalid local file name");
        };
        let dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        options.name = Some(file_name);
        self.save_to_with(dir, options).await
    }

    pub async fn save_to_with(
        self,
        directory: impl AsRef<Path>,
        options: FileSaveOptions,
    ) -> Result<FileReceipt> {
        if self
            .size
            .zip(options.max_bytes)
            .is_some_and(|(s, limit)| s > limit)
        {
            return self.reject("File exceeds receiver limit");
        }
        let exact = options.name.is_some();
        let name = options.name.clone().unwrap_or_else(|| self.name.clone());
        if !valid_name(&name) {
            return self.reject("Invalid local file name");
        }
        if self.multipath
            && self.fingerprint.is_some()
            && self.size.is_some_and(|s| s >= RESUME_MIN_FILE_BYTES)
        {
            return self
                .save_multipath(directory.as_ref(), name, exact, options)
                .await;
        }
        let (directory, output, temp) = match prepare(directory.as_ref()).await {
            Ok(prepared) => prepared,
            Err(ConnektError::Io(err)) => {
                let code = storage_code(&err);
                let _ = self.ready.send(json!({"status":"failed","reason":code}));
                return Err(storage_failure(&self.record, err));
            }
            Err(err) => {
                fail_record(&self.record, "FILE_ERROR");
                let _ = self
                    .ready
                    .send(json!({"status":"failed","reason":"FILE_ERROR"}));
                return Err(err);
            }
        };
        let mut output = fs::File::from_std(output);
        self.ready
            .send(json!({"status":"accepted","window":WINDOW}))
            .map_err(|_| ConnektError::FileCancelled)?;
        let mut input = timeout(IDLE, self.stream)
            .await
            .map_err(|_| {
                fail_record(&self.record, "Transfer timed out");
                ConnektError::Timeout(IDLE)
            })?
            .map_err(|_| ConnektError::FileCancelled)?;
        let mut hash = Sha256::new();
        let mut size = 0u64;
        while let Some(chunk) = timeout(IDLE, input.recv()).await.map_err(|_| {
            fail_record(&self.record, "Transfer timed out");
            ConnektError::Timeout(IDLE)
        })? {
            let chunk = match chunk {
                Ok(c) => c,
                Err(err) => {
                    fail_record(&self.record, "File stream interrupted");
                    return Err(err);
                }
            };
            size += chunk.len() as u64;
            if chunk.len() > DEFAULT_STREAM_CHUNK_SIZE
                || self.size.is_some_and(|s| size > s)
                || options.max_bytes.is_some_and(|limit| size > limit)
            {
                fail_record(&self.record, "File exceeds receiver limit");
                return Err(invalid("File exceeds receiver limit"));
            }
            timeout(IDLE, output.write_all(&chunk))
                .await
                .map_err(|_| {
                    fail_record(&self.record, "Transfer timed out");
                    ConnektError::Timeout(IDLE)
                })?
                .map_err(|e| storage_failure(&self.record, e))?;
            timeout(IDLE, output.flush())
                .await
                .map_err(|_| {
                    fail_record(&self.record, "Transfer timed out");
                    ConnektError::Timeout(IDLE)
                })?
                .map_err(|e| storage_failure(&self.record, e))?;
            hash.update(&chunk);
            self.record.lock().unwrap().bytes = size;
            if let Some(cb) = &options.on_progress {
                let ev = FileProgress::new(
                    self.src.clone(),
                    FileStage::Sending,
                    size,
                    self.size,
                    0,
                    BTreeMap::new(),
                    Vec::new(),
                    self.cancel.clone(),
                );
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(ev)));
            }
        }
        let commit = timeout(IDLE, self.completion)
            .await
            .map_err(|_| {
                fail_record(&self.record, "Transfer timed out");
                ConnektError::Timeout(IDLE)
            })?
            .map_err(|_| ConnektError::FileCancelled)?;
        let sha256 = format!("{:x}", hash.finalize());
        if self.size.is_some_and(|s| size != s) || commit.size != size || commit.sha256 != sha256 {
            fail_record(&self.record, "File size or digest mismatch");
            return Err(ConnektError::FileTransfer(
                "File size or digest mismatch".into(),
            ));
        }
        timeout(IDLE, output.sync_all())
            .await
            .map_err(|_| {
                fail_record(&self.record, "Transfer timed out");
                ConnektError::Timeout(IDLE)
            })?
            .map_err(|e| storage_failure(&self.record, e))?;
        drop(output);
        {
            let mut guard = self.record.lock().unwrap();
            if self.cancel.is_cancelled() {
                return Err(ConnektError::FileCancelled);
            }
            guard.committing = true;
        }
        match commit_temp_to_directory(&temp.0, &directory, &name, exact, None).await {
            Ok(local) => {
                let receipt = FileReceipt {
                    id: self.id,
                    name: local,
                    size,
                    sha256,
                };
                let mut reply = json!(receipt);
                reply["status"] = "saved".into();
                self.record.lock().unwrap().finish(reply);
                Ok(receipt)
            }
            Err(err) => Err(storage_failure(&self.record, err)),
        }
    }

    async fn save_multipath(
        mut self,
        dir_in: &Path,
        name: String,
        exact: bool,
        options: FileSaveOptions,
    ) -> Result<FileReceipt> {
        let total_size = self.size.unwrap();
        let fingerprint = self.fingerprint.clone().unwrap();
        let block_size = self
            .chunk_size
            .map(|v| v.clamp(16 * 1024, 4 * 1024 * 1024))
            .unwrap_or_else(|| choose_block_size(total_size));

        if let Err(err) = fs::create_dir_all(dir_in).await {
            let code = storage_code(&err);
            let _ = self.ready.send(json!({"status":"failed","reason":code}));
            return Err(storage_failure(&self.record, err));
        }
        let directory = match fs::canonicalize(dir_in).await {
            Ok(dir) => dir,
            Err(err) => {
                let code = storage_code(&err);
                let _ = self.ready.send(json!({"status":"failed","reason":code}));
                return Err(storage_failure(&self.record, err));
            }
        };


        let src_key = self.src.clone();
        let ch_key = self.channel.clone();
        let name_key = name.clone();
        let fp_key = fingerprint.clone();
        let open_dir = directory.clone();
        let open_res = match tokio::task::spawn_blocking(move || {
            open_checkpoint(&open_dir, &src_key, &ch_key, &name_key, &fp_key, total_size)
        })
        .await
        {
            Ok(res) => res,
            Err(_) => {
                fail_record(&self.record, "FILE_ERROR");
                let _ = self
                    .ready
                    .send(json!({"status":"failed","reason":"FILE_ERROR"}));
                return Err(ConnektError::Closed);
            }
        };

        let OpenedCheckpoint {
            part_path,
            meta_path,
            data: file_handle,
            ranges: initial_ranges,
        } = match open_res {
            Ok(v) => v,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                let reply =
                    json!({"status":"failed","reason":"QUEUE_FULL","detail":"checkpoint busy"});
                self.record.lock().unwrap().finish(reply.clone());
                let _ = self.ready.send(reply);
                return Err(ConnektError::FileQueueFull);
            }
            Err(err) => {
                let code = storage_code(&err);
                let _ = self.ready.send(json!({"status":"failed","reason":code}));
                return Err(storage_failure(&self.record, err));
            }
        };

        let checkpoint_lock = file_handle.lease.clone();
        let tracker = Arc::new(Mutex::new(RangeTracker::new(total_size, &initial_ranges)));
        let resumed_now = tracker.lock().unwrap().total_completed_bytes();
        let last_activity = Arc::new(Mutex::new(Instant::now()));
        let receiver_verified = Arc::new(AtomicU64::new(0));
        {
            let mut record = self.record.lock().unwrap();
            record.bytes = resumed_now;
            if self.verify_progress {
                record.verify = Some(VerificationProgress {
                    size: total_size,
                    sender_bytes: 0,
                    receiver_bytes: receiver_verified.clone(),
                    last_activity: last_activity.clone(),
                });
            }
        }

        let ranges_json: Vec<Value> = initial_ranges
            .iter()
            .map(|&(s, e)| json!([s, e]))
            .collect();
        let mut accepted = json!({
            "status": "accepted", "window": WINDOW, "multipath": true,
            "receiver_window": RECEIVER_WINDOW_BYTES,
            "chunk_size": block_size, "completed_ranges": ranges_json,
        });
        if self.verify_progress {
            accepted["verify_progress_v1"] = true.into();
        }
        self.ready
            .send(accepted)
            .map_err(|_| ConnektError::FileCancelled)?;

        let emit_progress = |stage: FileStage, tracker: &Mutex<RangeTracker>| {
            if let Some(cb) = &options.on_progress {
                let now = StdInstant::now();
                let (bytes, resumed, by_path, segs) = {
                    let mut t = tracker.lock().unwrap();
                    (
                        t.total_completed_bytes(),
                        t.resumed_bytes(),
                        t.by_path_stats(now),
                        t.merged_segments(),
                    )
                };
                let ev = FileProgress::new(
                    self.src.clone(),
                    stage,
                    bytes,
                    Some(total_size),
                    resumed,
                    by_path,
                    segs,
                    self.cancel.clone(),
                );
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(ev)));
            }
        };
        emit_progress(FileStage::Sending, &tracker);

        let last_cp_flush = Arc::new(Mutex::new((StdInstant::now() - Duration::from_secs(1), resumed_now)));
        let last_prog_emit = Arc::new(Mutex::new(StdInstant::now() - Duration::from_secs(1)));
        let fatal_err: Arc<Mutex<Option<ConnektError>>> = Arc::new(Mutex::new(None));
        let (done_tx, mut done_rx) = watch::channel(resumed_now);

        // Guard ensures that even if `tokio::select!` aborts `handler(file)` immediately on
        // disconnect, any already-written blocks are persisted to `.ckresume.json` (or cleaned
        // up on explicit cancel).
        struct CheckpointGuard {
            active: bool,
            part_path: PathBuf,
            meta_path: PathBuf,
            src: String,
            channel: String,
            fingerprint: String,
            total_size: u64,
            tracker: Arc<Mutex<RangeTracker>>,
            record: Arc<Mutex<Record>>,
            checkpoint_lock: CheckpointLease,
        }
        impl Drop for CheckpointGuard {
            fn drop(&mut self) {
                if !self.active {
                    return;
                }
                let _cp = self.checkpoint_lock.lock().unwrap();
                let (explicit, suppress) = {
                    let g = self.record.lock().unwrap();
                    (g.cancelled_explicitly, g.is_finished_or_committing())
                };
                if explicit {
                    let _ = std::fs::remove_file(&self.part_path);
                    let _ = std::fs::remove_file(&self.meta_path);
                    return;
                }
                if suppress {
                    return;
                }
                let ranges = self.tracker.lock().unwrap().completed_ranges();
                if !ranges.is_empty() {
                    let _ = save_resume_checkpoint(
                        &self.meta_path,
                        &self.src,
                        &self.channel,
                        &self.fingerprint,
                        self.total_size,
                        &ranges,
                    );
                } else {
                    let _ = std::fs::remove_file(&self.part_path);
                    let _ = std::fs::remove_file(&self.meta_path);
                }
            }
        }
        let mut cp_guard = CheckpointGuard {
            active: true,
            part_path: part_path.clone(),
            meta_path: meta_path.clone(),
            src: self.src.clone(),
            channel: self.channel.clone(),
            fingerprint: fingerprint.clone(),
            total_size,
            tracker: tracker.clone(),
            record: self.record.clone(),
            checkpoint_lock: checkpoint_lock.clone(),
        };

        // Declared after `cp_guard` so on future drop workers abort first, then `cp_guard` persists.
        struct WorkerHandlesGuard(Vec<tokio::task::JoinHandle<()>>);
        impl Drop for WorkerHandlesGuard {
            fn drop(&mut self) {
                for h in &self.0 {
                    h.abort();
                }
            }
        }
        let mut worker_handles = WorkerHandlesGuard(Vec::new());
        // Internal failures stop sibling stream readers. Keep the offer handler
        // alive to clean up and report the specific error to the application.
        let stop_workers = self.cancel.child_token();
        // Optional counters distinguish a quiet sender from partial blocks or
        // delayed storage. The normal transfer path does not touch these atomics.
        #[derive(Default)]
        struct ReceiveTrace {
            wire_bytes: AtomicU64,
            blocks_started: AtomicU64,
            blocks_written: AtomicU64,
            bytes_written: AtomicU64,
            checkpoints_in_progress: AtomicU64,
            progress_callbacks: AtomicU64,
        }
        let trace = tracing::enabled!(target: "connekt_file_receive", tracing::Level::DEBUG)
            .then(|| Arc::new(ReceiveTrace::default()));
        let period = Duration::from_secs(5);
        let mut trace_tick = tokio::time::interval_at(Instant::now() + period, period);
        trace_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut pending_commit: Option<Commit> = None;
        let mut mp_streams_closed = false;
        let commit = loop {
            if let Some(c) = pending_commit.as_ref() {
                if tracker.lock().unwrap().total_completed_bytes() >= total_size {
                    break Ok(c.clone());
                }
            }
            let idle_deadline = *last_activity.lock().unwrap() + IDLE;
            tokio::select! {
                biased;
                _ = stop_workers.cancelled() => {
                    break Err(ConnektError::FileCancelled);
                }
                _ = trace_tick.tick(), if trace.is_some() => {
                    let trace = trace.as_ref().unwrap();
                    tracing::debug!(target: "connekt_file_receive",
                        wire_bytes = trace.wire_bytes.load(Ordering::Relaxed),
                        blocks_started = trace.blocks_started.load(Ordering::Relaxed),
                        blocks_written = trace.blocks_written.load(Ordering::Relaxed),
                        bytes_written = trace.bytes_written.load(Ordering::Relaxed),
                        unique_bytes = ?self.record.try_lock().ok().map(|r| r.bytes),
                        open_workers = worker_handles.0.iter().filter(|h| !h.is_finished()).count(),
                        checkpoints = trace.checkpoints_in_progress.load(Ordering::Relaxed),
                        progress_callbacks = trace.progress_callbacks.load(Ordering::Relaxed),
                        idle_ms = last_activity.lock().unwrap().elapsed().as_millis(),
                        "Multipath file receive progress");
                }
                c = &mut self.completion, if pending_commit.is_none() => {
                    match c {
                        Ok(cv) => {
                            *last_activity.lock().unwrap() = Instant::now();
                            if tracker.lock().unwrap().total_completed_bytes() >= total_size {
                                break Ok(cv);
                            }
                            pending_commit = Some(cv);
                        }
                        Err(_) => break Err(ConnektError::FileCancelled),
                    }
                }
                res = done_rx.changed(), if pending_commit.is_some() => {
                    if res.is_ok() {
                        if let Some(c) = pending_commit.as_ref() {
                            if tracker.lock().unwrap().total_completed_bytes() >= total_size {
                                break Ok(c.clone());
                            }
                        }
                    }
                }
                maybe_stream = self.mp_streams.recv(), if !mp_streams_closed => {
                    let Some(mut stream) = maybe_stream else {
                        mp_streams_closed = true;
                        if let Some(c) = pending_commit.as_ref() {
                            if tracker.lock().unwrap().total_completed_bytes() >= total_size {
                                break Ok(c.clone());
                            }
                        }
                        continue;
                    };
                    *last_activity.lock().unwrap() = Instant::now();
                    let group = stream
                        .meta()
                        .get("_mp_group")
                        .cloned()
                        .unwrap_or_else(|| "single".to_string());
                    let fh = file_handle.clone();
                    let tr = tracker.clone();
                    let rec = self.record.clone();
                    let mp_path = meta_path.clone();
                    let src_s = self.src.clone();
                    let ch_s = self.channel.clone();
                    let fp_s = fingerprint.clone();
                    let max_b = options.max_bytes;
                    let on_prog = options.on_progress.clone();
                    let cancel_tok = stop_workers.clone();
                    let cancel_file = self.cancel.clone();
                    let last_cp = last_cp_flush.clone();
                    let last_pe = last_prog_emit.clone();
                    let last_act = last_activity.clone();
                    let cp_lock = checkpoint_lock.clone();
                    let fatal = fatal_err.clone();
                    let done_sender = done_tx.clone();
                    let trace = trace.clone();

                    worker_handles.0.push(tokio::spawn(async move {
                        let stream_id = stream.stream_id();
                        let mut buf: Vec<u8> = Vec::new();
                        let mut sources = ChunkSources::default();
                        let default_group = Arc::<str>::from(group.as_str());
                        let mut cur_block: Option<(u64, usize)> = None;
                        loop {
                            let recv_res = tokio::select! {
                                biased;
                                _ = cancel_tok.cancelled() => break,
                                res = timeout(IDLE, stream.recv_with_group()) => res,
                            };
                            let (chunk, source_group) = match recv_res {
                                Ok(Some(Ok(chunk))) => chunk,
                                other => {
                                    let reason = match other {
                                        Err(_) => "timed out",
                                        Ok(None) => "EOF",
                                        _ => "stream error",
                                    };
                                    tracing::debug!(target: "connekt_file_receive", stream_id, %group, reason,
                                        pending_block = ?cur_block, buffered_bytes = buf.len(), "File reader stopped");
                                    break;
                                }
                            };
                            if let Some(t) = &trace {
                                t.wire_bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            }
                            if !chunk.is_empty() {
                                *last_act.lock().unwrap() = Instant::now();
                            }
                            if chunk.len() > DEFAULT_STREAM_CHUNK_SIZE {
                                fail_record(&rec, "File exceeds receiver limit");
                                *fatal.lock().unwrap() = Some(invalid("File exceeds receiver limit"));
                                cancel_tok.cancel();
                                break;
                            }
                            sources.push(chunk.len(), source_group.unwrap_or_else(|| default_group.clone()));
                            buf.extend_from_slice(&chunk);
                            loop {
                                if cancel_tok.is_cancelled() {
                                    break;
                                }
                                if cur_block.is_none() {
                                    if buf.len() < BLOCK_HEADER_LEN {
                                        break;
                                    }
                                    let Some((off, len)) = decode_block_header(&buf[..BLOCK_HEADER_LEN]) else {
                                        break;
                                    };
                                    let end = off.saturating_add(len as u64);
                                    if len == 0
                                        || len > 8 * 1024 * 1024
                                        || end > total_size
                                        || max_b.is_some_and(|lim| end > lim)
                                    {
                                        fail_record(&rec, "File exceeds receiver limit");
                                        *fatal.lock().unwrap() = Some(invalid("File exceeds receiver limit"));
                                        cancel_tok.cancel();
                                        return;
                                    }
                                    buf.drain(..BLOCK_HEADER_LEN);
                                    sources.consume(BLOCK_HEADER_LEN, |_, _| {});
                                    cur_block = Some((off, len as usize));
                                    tr.lock().unwrap().mark_active(off, end, &group);
                                }
                                let (off, need) = cur_block.unwrap();
                                if buf.len() < need {
                                    break;
                                }
                                let block_bytes: Vec<u8> = buf.drain(..need).collect();
                                cur_block = None;

                                let write_fh = fh.clone();
                                if let Some(t) = &trace {
                                    t.blocks_started.fetch_add(1, Ordering::Relaxed);
                                }
                                let write_res = tokio::task::spawn_blocking(move || write_all_at(&write_fh.file, off, &block_bytes))
                                    .await
                                    .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "join error"))
                                    .and_then(|r| r);
                                if let Err(io_err) = write_res {
                                    *fatal.lock().unwrap() = Some(storage_failure(&rec, io_err));
                                    cancel_tok.cancel();
                                    return;
                                }

                                *last_act.lock().unwrap() = Instant::now();
                                if let Some(t) = &trace {
                                    t.blocks_written.fetch_add(1, Ordering::Relaxed);
                                    t.bytes_written.fetch_add(need as u64, Ordering::Relaxed);
                                }
                                let now = StdInstant::now();
                                let completed_bytes = {
                                    let mut t = tr.lock().unwrap();
                                    t.clear_active(off, &group);
                                    let mut at = off;
                                    sources.consume(need, |len, actual_group| {
                                        t.mark_done(at, at + len as u64, actual_group, now);
                                        at += len as u64;
                                    });
                                    t.total_completed_bytes()
                                };
                                {
                                    let mut record = rec.lock().unwrap();
                                    record.bytes = record.bytes.max(completed_bytes);
                                }
                                if completed_bytes >= total_size {
                                    let _ = done_sender.send(completed_bytes);
                                }

                                let flush_cp = {
                                    let mut last = last_cp.lock().unwrap();
                                    if now.duration_since(last.0) >= Duration::from_millis(250)
                                        || completed_bytes.saturating_sub(last.1) >= 4 * 1024 * 1024
                                    {
                                        *last = (now, completed_bytes);
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if flush_cp {
                                    if let Some(t) = &trace {
                                        t.checkpoints_in_progress.fetch_add(1, Ordering::Relaxed);
                                    }
                                    let cp_lock_b = cp_lock.clone();
                                    let rec_b = rec.clone();
                                    let tr_b = tr.clone();
                                    let mp_path_b = mp_path.clone();
                                    let src_b = src_s.clone();
                                    let ch_b = ch_s.clone();
                                    let fp_b = fp_s.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        // A periodic snapshot may be skipped if the other
                                        // path is already saving one. Both data readers must
                                        // not wait behind the same filesystem operation.
                                        let Ok(_guard) = cp_lock_b.try_lock() else { return };
                                        let allow = !rec_b.lock().unwrap().is_finished_or_committing();
                                        if allow {
                                            let ranges = tr_b.lock().unwrap().completed_ranges();
                                            if !ranges.is_empty() {
                                                let _ = save_resume_checkpoint(
                                                    &mp_path_b,
                                                    &src_b,
                                                    &ch_b,
                                                    &fp_b,
                                                    total_size,
                                                    &ranges,
                                                );
                                            }
                                        }
                                    })
                                    .await;
                                    if let Some(t) = &trace {
                                        t.checkpoints_in_progress.fetch_sub(1, Ordering::Relaxed);
                                    }
                                }

                                if let Some(cb) = &on_prog {
                                    let do_emit = {
                                        let mut last = last_pe.lock().unwrap();
                                        if now.duration_since(*last) >= Duration::from_millis(60)
                                            || completed_bytes >= total_size
                                        {
                                            *last = now;
                                            true
                                        } else {
                                            false
                                        }
                                    };
                                    if do_emit {
                                        if let Some(t) = &trace {
                                            t.progress_callbacks.fetch_add(1, Ordering::Relaxed);
                                        }
                                        let (bytes, resumed, by_path, segs) = {
                                            let mut t = tr.lock().unwrap();
                                            (
                                                t.total_completed_bytes(),
                                                t.resumed_bytes(),
                                                t.by_path_stats(now),
                                                t.merged_segments(),
                                            )
                                        };
                                        let ev = FileProgress::new(
                                            src_s.clone(),
                                            FileStage::Sending,
                                            bytes,
                                            Some(total_size),
                                            resumed,
                                            by_path,
                                            segs,
                                            cancel_file.clone(),
                                        );
                                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(ev)));
                                        if let Some(t) = &trace {
                                            t.progress_callbacks.fetch_sub(1, Ordering::Relaxed);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some((off,_)) = cur_block {
                            tr.lock().unwrap().clear_active(off, &group);
                        }
                        // Flush checkpoint on stream exit if not explicitly cancelled, finished, or committing.
                        let cp_lock_b = cp_lock.clone();
                        let rec_b = rec.clone();
                        let tr_b = tr.clone();
                        let mp_path_b = mp_path.clone();
                        let src_b = src_s.clone();
                        let ch_b = ch_s.clone();
                        let fp_b = fp_s.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _guard = cp_lock_b.lock().unwrap();
                            let should_flush = !rec_b.lock().unwrap().is_finished_or_committing();
                            if should_flush {
                                let ranges = tr_b.lock().unwrap().completed_ranges();
                                if !ranges.is_empty() {
                                    let _ = save_resume_checkpoint(
                                        &mp_path_b,
                                        &src_b,
                                        &ch_b,
                                        &fp_b,
                                        total_size,
                                        &ranges,
                                    );
                                }
                            }
                        })
                        .await;
                    }));
                }
                _ = tokio::time::sleep_until(idle_deadline) => {
                    if last_activity.lock().unwrap().elapsed() >= IDLE {
                        if let Some(c) = pending_commit.as_ref() {
                            if tracker.lock().unwrap().total_completed_bytes() >= total_size {
                                break Ok(c.clone());
                            }
                        }
                        break Err(ConnektError::Timeout(IDLE));
                    }
                }
            }
        };

        if commit.is_err() {
            stop_workers.cancel();
        }
        // Drain worker tasks with a bounded 500ms budget and abort any stragglers.
        let drain_deadline = Instant::now() + Duration::from_millis(500);
        for mut h in std::mem::take(&mut worker_handles.0) {
            let rem = drain_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                h.abort();
                continue;
            }
            if timeout(rem, &mut h).await.is_err() {
                h.abort();
            }
        }

        let remove_checkpoint_files = |cp_lock: CheckpointLease, part: PathBuf, meta: PathBuf| async move {
            let _ = tokio::task::spawn_blocking(move || {
                let _guard = cp_lock.lock().unwrap();
                let _ = std::fs::remove_file(&part);
                let _ = std::fs::remove_file(&meta);
            })
            .await;
        };

        let explicit_cancel = self.record.lock().unwrap().cancelled_explicitly;
        let fatal = fatal_err.lock().unwrap().take();
        if let Some(err) = fatal {
            cp_guard.active = false;
            remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
            return Err(err);
        }

        let commit = match commit {
            Ok(c) => c,
            Err(err) => {
                cp_guard.active = false;
                let cp_lock_b = checkpoint_lock.clone();
                let part_b = part_path.clone();
                let meta_b = meta_path.clone();
                let src_b = self.src.clone();
                let ch_b = self.channel.clone();
                let fp_b = fingerprint.clone();
                let ranges = if explicit_cancel {
                    Vec::new()
                } else {
                    tracker.lock().unwrap().completed_ranges()
                };
                let _ = tokio::task::spawn_blocking(move || {
                    let _guard = cp_lock_b.lock().unwrap();
                    if explicit_cancel || ranges.is_empty() {
                        let _ = std::fs::remove_file(&part_b);
                        let _ = std::fs::remove_file(&meta_b);
                    } else {
                        let _ = save_resume_checkpoint(
                            &meta_b, &src_b, &ch_b, &fp_b, total_size, &ranges,
                        );
                    }
                })
                .await;
                if matches!(err, ConnektError::Timeout(_)) {
                    fail_record(&self.record, "Transfer timed out");
                }
                return Err(err);
            }
        };

        let completed_total = tracker.lock().unwrap().total_completed_bytes();
        if completed_total != total_size || commit.size != total_size {
            fail_record(&self.record, "File size or digest mismatch");
            cp_guard.active = false;
            remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
            return Err(ConnektError::FileTransfer(
                "File size or digest mismatch".into(),
            ));
        }

        emit_progress(FileStage::Confirming, &tracker);
        let sync_fh = file_handle.clone();
        let hash_path = part_path.clone();
        let stop_hash = self.cancel.clone();
        let hash_res = tokio::task::spawn_blocking(move || -> std::io::Result<(u64, String)> {
            sync_fh.file.sync_all()?;
            sha256_file(&hash_path, |bytes| {
                if stop_hash.is_cancelled() {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                receiver_verified.store(bytes, Ordering::Relaxed);
                Ok(())
            })
        })
        .await;
        let (hashed_len, sha256) = match hash_res {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let err = storage_failure(&self.record, e);
                cp_guard.active = false;
                remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
                return Err(err);
            }
            Err(_) => {
                fail_record(&self.record, "FILE_ERROR");
                cp_guard.active = false;
                remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
                return Err(ConnektError::Closed);
            }
        };

        drop(file_handle);
        if hashed_len != total_size || commit.sha256 != sha256 {
            fail_record(&self.record, "File size or digest mismatch");
            cp_guard.active = false;
            remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
            return Err(ConnektError::FileTransfer(
                "File size or digest mismatch".into(),
            ));
        }

        let cancelled_before_commit = {
            let mut guard = self.record.lock().unwrap();
            if self.cancel.is_cancelled() {
                true
            } else {
                guard.committing = true;
                false
            }
        };
        if cancelled_before_commit {
            cp_guard.active = false;
            remove_checkpoint_files(checkpoint_lock.clone(), part_path.clone(), meta_path.clone()).await;
            return Err(ConnektError::FileCancelled);
        }

        cp_guard.active = false;

        match commit_temp_to_directory(
            &part_path,
            &directory,
            &name,
            exact,
            Some(checkpoint_lock.clone()),
        )
        .await
        {
            Ok(local) => {
                remove_checkpoint_files(
                    checkpoint_lock.clone(),
                    part_path.clone(),
                    meta_path.clone(),
                )
                .await;
                let receipt = FileReceipt {
                    id: self.id,
                    name: local,
                    size: total_size,
                    sha256,
                };
                let mut reply = json!(receipt);
                reply["status"] = "saved".into();
                self.record.lock().unwrap().finish(reply);
                emit_progress(FileStage::Saved, &tracker);
                Ok(receipt)
            }
            Err(err) => {
                let err = storage_failure(&self.record, err);
                remove_checkpoint_files(checkpoint_lock, part_path, meta_path).await;
                Err(err)
            }
        }
    }
}

#[cfg(unix)]
fn write_all_at(file: &std::fs::File, mut offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !data.is_empty() {
        let n = file.write_at(data, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write_at returned 0",
            ));
        }
        offset += n as u64;
        data = &data[n..];
    }
    Ok(())
}

#[cfg(windows)]
fn write_all_at(file: &std::fs::File, mut offset: u64, mut data: &[u8]) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let n = file.seek_write(data, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "seek_write returned 0",
            ));
        }
        offset += n as u64;
        data = &data[n..];
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn write_all_at(file: &std::fs::File, offset: u64, data: &[u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    static FALLBACK_WRITE_LOCK: Mutex<()> = Mutex::new(());
    let _guard = FALLBACK_WRITE_LOCK.lock().unwrap();
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::{collision_candidate, publish_exclusive, storage_code, valid_name, Inbox, Record};
    use crate::ConnektError;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::{Error, ErrorKind};
    use std::sync::{Arc, Mutex};
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn storage_failures_use_portable_codes_without_os_messages() {
        for (kind, expected) in [
            (ErrorKind::PermissionDenied, "PERMISSION_DENIED"),
            (ErrorKind::ReadOnlyFilesystem, "PERMISSION_DENIED"),
            (ErrorKind::QuotaExceeded, "INSUFFICIENT_STORAGE"),
            (ErrorKind::StorageFull, "INSUFFICIENT_STORAGE"),
            (ErrorKind::Unsupported, "STORAGE_UNSUPPORTED"),
            (ErrorKind::NotFound, "DESTINATION_UNAVAILABLE"),
            (ErrorKind::Other, "FILE_ERROR"),
        ] {
            assert_eq!(
                storage_code(&Error::new(kind, "sensitive local path")),
                expected
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn overlapping_file_blocks_and_resume_checkpoints_keep_offsets_above_four_gib() {
        use super::super::multipath::{decode_block_header, encode_block_header, RangeTracker};
        use std::os::unix::fs::FileExt;
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let boundary = 1u64 << 32;
        let size = 10u64 << 30;
        let open = || super::open_checkpoint(dir.path(), "peer", "files", "large.bin", "fp", size).unwrap();
        let checkpoint = open();
        let mut ranges = RangeTracker::new(size, &[]);
        // The two links deliver a duplicated middle range that crosses 32 bits.
        for (offset, payload, path) in [(boundary - 4, b"abcdefgh", "usb"), (boundary, b"efghijkl", "lan")] {
            let header = encode_block_header(offset, payload.len() as u32);
            let (offset, len) = decode_block_header(&header).unwrap();
            super::write_all_at(&checkpoint.data.file, offset, payload).unwrap();
            ranges.mark_done(offset, offset + u64::from(len), path, Instant::now());
        }
        assert_eq!(ranges.total_completed_bytes(), 12);
        super::save_resume_checkpoint(&checkpoint.meta_path, "peer", "files", "fp", size, &ranges.completed_ranges()).unwrap();
        drop(checkpoint);
        let resumed = open();
        assert_eq!(resumed.ranges, vec![(boundary - 4, boundary + 8)]);
        let mut bytes = [0; 12];
        resumed.data.file.read_exact_at(&mut bytes, boundary - 4).unwrap();
        assert_eq!(bytes, *b"abcdefghijkl");
        assert_eq!(resumed.data.file.metadata().unwrap().len(), boundary + 8);
    }

    #[test]
    fn active_checkpoint_survives_sweep_and_can_resume_after_process_exit() {
        use super::super::multipath::{
            checkpoint_paths, cleanup_expired_checkpoints, resume_directory, save_resume_checkpoint,
        };
        use std::io::ErrorKind;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        const CHILD_DEST: &str = "CONNEKT_TEST_CHECKPOINT_LEASE_CHILD";
        let open = |dir: &std::path::Path| {
            super::open_checkpoint(dir, "peer", "files", "data.bin", "fp", 128)
        };
        if let Some(dir) = std::env::var_os(CHILD_DEST) {
            let dir = std::path::Path::new(&dir);
            let opened = open(dir).unwrap();
            super::write_all_at(&opened.data.file, 0, b"first bytes").unwrap();
            save_resume_checkpoint(&opened.meta_path, "peer", "files", "fp", 128, &[(0, 11)])
                .unwrap();
            std::fs::write(dir.join("child-holds-lease"), b"ready").unwrap();
            // If the parent exits unexpectedly the test child still has a finite lifetime.
            std::thread::sleep(Duration::from_secs(15));
            return;
        }
        let dest = tempfile::tempdir().unwrap();
        let dir = dest.path();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "file::receive::tests::active_checkpoint_survives_sweep_and_can_resume_after_process_exit"])
            .env(CHILD_DEST, dir).stdout(Stdio::null()).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.join("child-holds-lease").exists() {
            assert!(
                child.try_wait().unwrap().is_none() && Instant::now() < deadline,
                "child did not obtain its checkpoint"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let owned = resume_directory(dir).unwrap();
        let (part, meta) = checkpoint_paths(&owned, "peer", "files", "data.bin", "fp", 128);
        let checkpoint_before = std::fs::read(&meta).unwrap();
        cleanup_expired_checkpoints(&owned, Duration::ZERO);
        assert_eq!(open(dir).err().unwrap().kind(), ErrorKind::WouldBlock);
        assert_eq!(std::fs::read(&part).unwrap(), b"first bytes");
        assert_eq!(std::fs::read(&meta).unwrap(), checkpoint_before);
        let other = super::open_checkpoint(dir, "peer", "files", "other.bin", "fp", 128).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let resumed = open(dir).unwrap();
        assert_eq!(resumed.ranges, vec![(0, 11)]);
        assert_eq!(std::fs::read(&resumed.part_path).unwrap(), b"first bytes");
        // A detached worker still holds the lock after the receive future drops.
        let worker = resumed.data.clone();
        drop(resumed);
        assert_eq!(open(dir).err().unwrap().kind(), ErrorKind::WouldBlock);
        drop(worker);
        assert!(open(dir).is_ok());
        drop(other);
        cleanup_expired_checkpoints(&owned, Duration::ZERO);
        assert!(!part.exists() && !meta.exists());
    }

    #[test]
    fn old_checkpoint_and_empty_startup_orphan_remain_recoverable() {
        use super::super::multipath::{checkpoint_paths, resume_directory, save_resume_checkpoint};
        use std::io::ErrorKind;
        let dest = tempfile::tempdir().unwrap();
        let dir = dest.path();
        let (part, meta) = checkpoint_paths(dir, "peer", "f", "legacy", "fp", 20);
        std::fs::write(&part, b"old").unwrap();
        save_resume_checkpoint(&meta, "peer", "f", "fp", 20, &[(0, 3)]).unwrap();
        let first = super::open_checkpoint(dir, "peer", "f", "legacy", "fp", 20).unwrap();
        assert_eq!(first.ranges, [(0, 3)]);
        assert_eq!(
            super::open_checkpoint(dir, "peer", "f", "legacy", "fp", 20)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(std::fs::read(part).unwrap(), b"old");
        let owned = resume_directory(dir).unwrap();
        let (empty, _) = checkpoint_paths(&owned, "peer", "f", "empty", "fp", 20);
        std::fs::write(&empty, b"").unwrap();
        assert!(super::open_checkpoint(dir, "peer", "f", "empty", "fp", 20)
            .unwrap()
            .ranges
            .is_empty());
        let (unknown, _) = checkpoint_paths(&owned, "peer", "f", "unknown", "fp", 20);
        std::fs::write(&unknown, b"retained").unwrap();
        assert!(super::open_checkpoint(dir, "peer", "f", "unknown", "fp", 20).is_err());
        assert_eq!(std::fs::read(unknown).unwrap(), b"retained");
    }

    #[test]
    fn inbox_disconnect_preserves_committing_and_saved_records() {
        let inbox = Inbox {
            channel: "files".to_string(),
            handler: Arc::new(|_| Box::pin(async { Err(ConnektError::FileCancelled) })),
            entries: Mutex::new(HashMap::new()),
        };

        let make_record = |committing: bool, done: Option<serde_json::Value>| {
            Arc::new(Mutex::new(Record {
                verify: None,
                stream: None,
                mp_streams: None,
                completion: None,
                expected: None,
                bytes: 0,
                committing,
                cancelled_explicitly: false,
                done: done.map(|v| (Instant::now(), v)),
                cancel: CancellationToken::new(),
            }))
        };

        let active_rec = make_record(false, None);
        let committing_rec = make_record(true, None);
        let saved_rec = make_record(false, Some(json!({"status": "saved"})));

        {
            let mut entries = inbox.entries.lock().unwrap();
            entries.insert(("peer1".into(), "id-active".into(), "a1".into()), active_rec.clone());
            entries.insert(("peer1".into(), "id-commit".into(), "a1".into()), committing_rec.clone());
            entries.insert(("peer1".into(), "id-saved".into(), "a1".into()), saved_rec.clone());
        }

        inbox.disconnect(Some("peer1"));

        let entries = inbox.entries.lock().unwrap();
        assert!(!entries.contains_key(&("peer1".into(), "id-active".into(), "a1".into())));
        assert!(active_rec.lock().unwrap().cancel.is_cancelled());
        assert!(entries.contains_key(&("peer1".into(), "id-commit".into(), "a1".into())));
        assert!(!committing_rec.lock().unwrap().cancel.is_cancelled());
        assert!(entries.contains_key(&("peer1".into(), "id-saved".into(), "a1".into())));
    }

    #[test]
    fn collision_candidate_uses_numbered_suffix_by_default() {
        assert_eq!(collision_candidate("photo.png", 0).as_deref(), Some("photo.png"));
        assert_eq!(collision_candidate("photo.png", 1).as_deref(), Some("photo (1).png"));
        assert_eq!(collision_candidate("photo.png", 2).as_deref(), Some("photo (2).png"));
        assert_eq!(collision_candidate("photo", 1).as_deref(), Some("photo (1)"));
        assert_eq!(collision_candidate(".hidden", 1).as_deref(), Some(".hidden (1)"));
        assert_eq!(collision_candidate("archive.tar.gz", 3).as_deref(), Some("archive.tar (3).gz"));
    }

    #[test]
    fn collision_candidate_truncates_255_byte_names_safely_preserving_extension() {
        let ascii_255 = format!("{}.txt", "a".repeat(251));
        assert_eq!(ascii_255.len(), 255);
        assert!(valid_name(&ascii_255));
        for n in [1u32, 9, 42, 999] {
            let candidate = collision_candidate(&ascii_255, n).expect("candidate");
            assert!(candidate.len() <= 255, "len {} > 255 for n={n}", candidate.len());
            assert!(candidate.ends_with(&format!(" ({n}).txt")), "got {candidate:?}");
            assert!(valid_name(&candidate), "invalid candidate: {candidate:?}");
        }

        // 85 CJK characters = 255 UTF-8 bytes without extension.
        let utf8_255 = "\u{6587}".repeat(85);
        assert_eq!(utf8_255.len(), 255);
        assert!(valid_name(&utf8_255));
        let cjk_candidate = collision_candidate(&utf8_255, 1).expect("utf8 candidate");
        assert!(cjk_candidate.len() <= 255);
        assert!(cjk_candidate.ends_with(" (1)"));
        assert!(valid_name(&cjk_candidate));

        // 83 CJK chars (249 bytes) + ".png" (4 bytes) = 253 bytes; suffix " (100)" needs truncation.
        let utf8_ext = format!("{}.png", "\u{6587}".repeat(83));
        assert_eq!(utf8_ext.len(), 253);
        let cjk_ext_candidate = collision_candidate(&utf8_ext, 100).expect("utf8 ext candidate");
        assert!(cjk_ext_candidate.len() <= 255);
        assert!(cjk_ext_candidate.ends_with(" (100).png"));
        assert!(valid_name(&cjk_ext_candidate));

        // Pathological 254-byte extension falls back cleanly without panicking.
        let huge_ext = format!("x.{}", "b".repeat(253));
        assert_eq!(huge_ext.len(), 255);
        let huge_candidate = collision_candidate(&huge_ext, 1).expect("huge ext candidate");
        assert!(huge_candidate.len() <= 255);
        assert!(valid_name(&huge_candidate));

        // Trailing space exposed by stem truncation must not fail valid_name.
        let spaced = format!("{}  z", "a".repeat(251));
        assert_eq!(spaced.len(), 254);
        assert!(valid_name(&spaced));
        let spaced_candidate = collision_candidate(&spaced, 10).expect("spaced candidate");
        assert!(spaced_candidate.len() <= 255);
        assert!(spaced_candidate.ends_with(" (10)"));
        assert!(valid_name(&spaced_candidate));
    }

    #[test]
    fn publishing_exclusively_preserves_collisions_and_never_exposes_an_incomplete_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join(".tmp.part");
        let existing = dir.path().join("target.bin");
        let fresh = dir.path().join("target (1).bin");

        std::fs::write(&src, b"payload-bytes").unwrap();
        std::fs::write(&existing, b"keep-me").unwrap();

        let err = publish_exclusive(&src, &existing).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep-me");
        assert!(src.exists(), "source temp file must survive AlreadyExists");

        publish_exclusive(&src, &fresh).expect("exclusive publish");
        assert_eq!(std::fs::read(&fresh).unwrap(), b"payload-bytes");
        assert!(!src.exists(), "source temp file should be removed after copy");
    }
    #[cfg(unix)]
    #[test]
    fn local_publisher_validates_private_temp_identity_and_directory() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let source = dir
            .path()
            .join(".connekt-12345678-abcd-1234-abcd-0123456789ab.part");
        let target = dir.path().join("final.txt");
        std::fs::write(&source, b"abc").unwrap();
        let meta = std::fs::metadata(&source).unwrap();
        for (dest, size, inode) in [
            (other.path().join("final.txt"), 3, meta.ino()),
            (target.clone(), 4, meta.ino()),
            (target.clone(), 3, meta.ino().wrapping_add(1)),
        ] {
            assert!(super::publish_node_temp(&source, &dest, size, meta.dev(), inode).is_err());
            assert!(!dest.exists());
            assert!(source.exists());
        }
        std::fs::hard_link(&source, dir.path().join("other")).unwrap();
        assert!(super::publish_node_temp(&source, &target, 3, meta.dev(), meta.ino()).is_err());
        assert!(!target.exists());
    }
}
