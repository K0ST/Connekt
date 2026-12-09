use super::multipath::{
    choose_block_size, encode_block_header, fast_fingerprint_file, missing_ranges, sha256_file,
    FileSegment, MultipathJobQueue, NextBlock, PathTransferStats, RangeTracker, RateLimiter,
    BLOCK_HEADER_LEN, MULTIPATH_MIN_FILE_BYTES, RESUME_MIN_FILE_BYTES,
};
use super::{invalid, random_id, valid_id, valid_name, FileReceipt, IDLE, PREFIX, WINDOW};
use crate::{
    ChannelHandle, ConnektError, Result, DEFAULT_STREAM_CHUNK_SIZE, PEER_BROADCAST, PEER_PC,
};
use bytes::Bytes;
use futures_util::future::join_all;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant as StdInstant},
};
use tokio::{
    fs,
    io::AsyncReadExt,
    sync::Notify,
    time::{sleep, timeout, Instant},
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
fn read_exact_at(file: &std::fs::File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
fn read_exact_at(
    file: &std::fs::File,
    mut offset: u64,
    mut buf: &mut [u8],
) -> std::io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, buf, offset) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer",
                ));
            }
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn read_exact_at(file: &std::fs::File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read_exact(buf)
}

/// Bounds all locally queued and unacknowledged file bytes on one worker stream.
struct FileWindow {
    pending: VecDeque<(u64, u64, u32, StdInstant)>,
    bytes: u32,
    limit: u32,
    shortest_ack: Duration,
}

impl FileWindow {
    const MIN: u32 = 128 * 1024;
    const MAX: u32 = 2 * 1024 * 1024;

    fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            bytes: 0,
            limit: Self::MIN,
            shortest_ack: Duration::MAX,
        }
    }

    fn block_limit(&self, negotiated: u32, only_worker: bool) -> Option<u32> {
        // A sole path can use the whole pipe. Keep charging its existing bytes
        // if a second path joins and starts competing for new blocks.
        let limit = if only_worker { Self::MAX } else { self.limit };
        let slice = negotiated.min(limit / 2);
        (limit.saturating_sub(self.bytes) >= slice).then_some(slice)
    }

    fn push(&mut self, last_seq: u64, offset: u64, len: u32, started: StdInstant) {
        self.pending.push_back((last_seq, offset, len, started));
        self.bytes += len;
    }

    fn pop_received(&mut self, ack: u64, now: StdInstant) -> Option<(u64, u32, StdInstant)> {
        let &(seq, offset, len, started) = self.pending.front()?;
        if seq > ack {
            return None;
        }
        self.pending.pop_front();
        self.bytes -= len;
        // Grow only on promptly delivered bytes. Delayed ACKs include time spent
        // in the shared queue, the physical pipe and the receiver's ACK timer.
        let elapsed = now.duration_since(started);
        self.shortest_ack = self.shortest_ack.min(elapsed);
        let added_delay = elapsed - self.shortest_ack;
        if added_delay <= Duration::from_millis(30) {
            self.limit = (self.limit + len).min(Self::MAX);
        } else if added_delay >= Duration::from_millis(70) {
            self.limit = (self.limit / 2).max(Self::MIN);
        }
        Some((offset, len, started))
    }
}

// At most two short transfers can overlap verification. A busy process uses the
// regular verification stage instead of queuing another background read.
static SHORT_FILE_HASH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn hash_short_file(
    path: PathBuf,
    verified: Arc<AtomicU64>,
    _slot: tokio::sync::SemaphorePermit<'static>,
) -> Result<(u64, String)> {
    let mut file = fs::File::open(path).await?;
    let mut digest = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut bytes = 0;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            return Ok((bytes, format!("{:x}", digest.finalize())));
        }
        digest.update(&buf[..n]);
        bytes += n as u64;
        verified.store(bytes, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStage {
    Queued,
    /// Active byte transfer in progress (in either send or receive direction).
    Sending,
    Confirming,
    Saved,
}

#[derive(Debug, Clone)]
pub struct FileProgress {
    pub peer_id: String,
    pub stage: FileStage,
    pub bytes: u64,
    /// Total expected size in bytes, or `None` when unknown (for example, an unsized receive offer).
    pub total_bytes: Option<u64>,
    pub resumed_bytes: u64,
    pub by_path: BTreeMap<String, PathTransferStats>,
    pub segments: Vec<FileSegment>,
    cancellation: CancellationToken,
}

impl FileProgress {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        peer_id: String,
        stage: FileStage,
        bytes: u64,
        total_bytes: Option<u64>,
        resumed_bytes: u64,
        by_path: BTreeMap<String, PathTransferStats>,
        segments: Vec<FileSegment>,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            peer_id,
            stage,
            bytes,
            total_bytes,
            resumed_bytes,
            by_path,
            segments,
            cancellation,
        }
    }

    /// Stop only this recipient's transfer. A retained or cloned progress
    /// event refers to the same attempt. A confirmed save is never undone.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }
}

#[derive(Clone)]
pub struct FileSendOptions {
    /// Custom identifier, up to 256 UTF-8 bytes. Use a new ID for a new file.
    pub id: Option<String>,
    pub name: Option<String>,
    pub mime: Option<String>,
    /// Application metadata included in the offer. At most 8192 bytes of compact UTF-8 JSON.
    pub meta: BTreeMap<String, String>,
    pub timeout: Duration,
    /// Optional transfer rate cap in bytes/sec across all paths (`0` = unlimited).
    pub max_bytes_per_sec: u64,
    /// Cancel all recipients of this send. Use FileProgress::cancel for one.
    pub cancellation: CancellationToken,
    pub on_progress: Option<Arc<dyn Fn(FileProgress) + Send + Sync>>,
}

impl std::fmt::Debug for FileSendOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSendOptions")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("mime", &self.mime)
            .field("meta", &self.meta)
            .field("timeout", &self.timeout)
            .field("max_bytes_per_sec", &self.max_bytes_per_sec)
            .field("cancellation", &self.cancellation)
            .field("on_progress", &self.on_progress.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

impl Default for FileSendOptions {
    fn default() -> Self {
        Self {
            id: None,
            name: None,
            mime: None,
            meta: BTreeMap::new(),
            timeout: IDLE,
            max_bytes_per_sec: 0,
            cancellation: CancellationToken::new(),
            on_progress: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Saved,
    Rejected,
    Failed,
    Cancelled,
    Unconfirmed,
}

#[derive(Debug)]
pub struct FileResult {
    pub peer_id: String,
    pub status: FileStatus,
    pub result: Result<FileReceipt>,
}

impl FileResult {
    fn new(peer_id: String, result: Result<FileReceipt>) -> Self {
        let status = match &result {
            Ok(_) => FileStatus::Saved,
            Err(ConnektError::FileRejected(_)) => FileStatus::Rejected,
            Err(ConnektError::FileCancelled) => FileStatus::Cancelled,
            Err(ConnektError::ConfirmationUnknown(_)) => FileStatus::Unconfirmed,
            Err(_) => FileStatus::Failed,
        };
        Self {
            peer_id,
            status,
            result,
        }
    }
}

/// A single address returns a verified receipt. A collection returns one
/// independent outcome per distinct address, in the caller's order.
pub trait FileTargets {
    type Output;
    #[doc(hidden)]
    fn addresses(self) -> Vec<String>;
    #[doc(hidden)]
    fn finish(results: Vec<FileResult>) -> Result<Self::Output>;
}

macro_rules! single {
    ($ty:ty) => {
        impl FileTargets for $ty {
            type Output = FileReceipt;
            fn addresses(self) -> Vec<String> {
                vec![self.to_string()]
            }
            fn finish(mut results: Vec<FileResult>) -> Result<FileReceipt> {
                results.remove(0).result
            }
        }
    };
}
single!(String);
single!(&String);
single!(&str);

macro_rules! group {
    () => {
        type Output = Vec<FileResult>;
        fn addresses(self) -> Vec<String> {
            self.iter().map(|s| s.as_ref().to_string()).collect()
        }
        fn finish(results: Vec<FileResult>) -> Result<Vec<FileResult>> {
            Ok(results)
        }
    };
}
impl<T: AsRef<str>> FileTargets for Vec<T> {
    group!();
}
impl<T: AsRef<str>> FileTargets for &Vec<T> {
    group!();
}
impl<T: AsRef<str>> FileTargets for &[T] {
    group!();
}
impl<T: AsRef<str>, const N: usize> FileTargets for [T; N] {
    group!();
}
impl<T: AsRef<str>, const N: usize> FileTargets for &[T; N] {
    group!();
}

impl ChannelHandle {
    /// Send a file to one client or a collection of clients.
    ///
    /// ```no_run
    /// # async fn run(hub: connekt_hub::ConnektHub) -> connekt_hub::Result<()> {
    /// let ch = hub.channel("assets");
    /// let receipt = ch.send_file_to("phone-a", "./poster.png").await?;
    /// let results = ch.send_file_to(["phone-a", "phone-b"], "./poster.png").await?;
    /// # Ok(()) }
    /// ```
    pub async fn send_file_to<T: FileTargets>(
        &self,
        targets: T,
        path: impl AsRef<Path>,
    ) -> Result<T::Output> {
        self.send_file_to_with(targets, path, FileSendOptions::default())
            .await
    }

    pub async fn send_file_to_with<T: FileTargets>(
        &self,
        targets: T,
        path: impl AsRef<Path>,
        options: FileSendOptions,
    ) -> Result<T::Output> {
        if !super::valid_meta_size(&options.meta) {
            return Err(invalid("File metadata exceeds 8192 bytes"));
        }
        let mut peers = targets.addresses();
        if peers.is_empty()
            || peers
                .iter()
                .any(|p| matches!(p.trim(), "" | PEER_BROADCAST | PEER_PC))
        {
            return Err(invalid("Expected one or more client addresses"));
        }
        let mut seen = HashSet::new();
        peers.retain(|p| seen.insert(p.clone()));
        let path = path.as_ref().to_path_buf();
        let name = options
            .name
            .clone()
            .or_else(|| path.file_name()?.to_str().map(str::to_owned))
            .unwrap_or_default();
        let id = match &options.id {
            Some(id) => id.clone(),
            None => random_id()?,
        };
        if !valid_name(&name) || !valid_id(&id) || options.timeout.is_zero() {
            return Err(invalid("Invalid file name, id or timeout"));
        }
        if options.cancellation.is_cancelled() {
            return T::finish(
                peers
                    .into_iter()
                    .map(|p| FileResult::new(p, Err(ConnektError::FileCancelled)))
                    .collect(),
            );
        }
        let (queue, workers) = self.hub.file_prepare_limits();
        let Ok(ticket) = queue.clone().try_acquire_owned() else {
            return T::finish(
                peers
                    .into_iter()
                    .map(|p| FileResult::new(p, Err(ConnektError::FileQueueFull)))
                    .collect(),
            );
        };
        let shutdown = self.hub.file_shutdown();
        let source = path.clone();
        let checked = async {
            let permit = workers
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| ConnektError::Closed)?;
            let cancellation = options.cancellation.clone();
            // The I/O thread keeps the permit even if its awaiting caller cancels.
            tokio::task::spawn_blocking(move || -> Result<_> {
                let _permit = permit;
                if cancellation.is_cancelled() {
                    return Err(ConnektError::FileCancelled);
                }
                let meta = std::fs::metadata(&source)?;
                if !meta.is_file() {
                    return Err(invalid("Not a regular file"));
                }
                let fingerprint = if meta.len() >= RESUME_MIN_FILE_BYTES {
                    if cancellation.is_cancelled() {
                        return Err(ConnektError::FileCancelled);
                    }
                    let (length, fingerprint) = fast_fingerprint_file(&source)?;
                    if length != meta.len() {
                        return Err(invalid("Source changed while preparing offer"));
                    }
                    Some(fingerprint)
                } else {
                    None
                };
                Ok((meta, fingerprint))
            })
            .await
            .map_err(|_| ConnektError::Closed)?
        };
        let (meta, fingerprint) = tokio::select! {
            biased;
            _ = options.cancellation.cancelled() => return T::finish(peers.into_iter().map(|p| FileResult::new(p, Err(ConnektError::FileCancelled))).collect()),
            _ = shutdown.cancelled() => return Err(ConnektError::Closed),
            result = checked => result?,
        };
        drop(ticket);
        // Every recipient gets a fresh fixed-width hex attempt. Check the
        // entire encoded offer once, including escapes, before queuing anyone.
        let mut offer = json!({
            "op":"offer", "id":id, "attempt":"0".repeat(super::RANDOM_ID_BYTES * 2),
            "name":name, "size":meta.len(), "mime":options.mime,
        });
        if let Some(fingerprint) = fingerprint {
            offer["fingerprint"] = json!(fingerprint);
            offer["multipath"] = json!(true);
            offer["verify_progress_v1"] = true.into();
            offer["chunk_size"] = json!(choose_block_size(meta.len()));
        }
        if !options.meta.is_empty() {
            offer["meta"] = json!(options.meta);
        }
        if serde_json::to_vec(&offer)?.len() > super::REQUEST_MAX_BYTES {
            return Err(invalid("File request exceeds 16384 bytes"));
        }
        let send = SendFile {
            wire: self.hub.channel(format!("{PREFIX}{}", self.name())),
            path,
            offer,
            options,
            id,
            size: meta.len(),
            modified: meta.modified().ok(),
        };
        // Bound live futures even if a caller passes thousands of addresses.
        let overflow = peers.split_off(peers.len().min(super::admission::CAPACITY));
        let mut results = join_all(peers.into_iter().map(|peer| send.one(peer))).await;
        results.extend(
            overflow
                .into_iter()
                .map(|peer| FileResult::new(peer, Err(ConnektError::FileQueueFull))),
        );
        T::finish(results)
    }

    pub async fn broadcast_file(&self, path: impl AsRef<Path>) -> Result<Vec<FileResult>> {
        self.broadcast_file_with(path, FileSendOptions::default())
            .await
    }

    pub async fn broadcast_file_with(
        &self,
        path: impl AsRef<Path>,
        options: FileSendOptions,
    ) -> Result<Vec<FileResult>> {
        let peers: Vec<_> = self
            .hub
            .list_peers()
            .await
            .into_iter()
            .filter(|p| !p.transports.is_empty())
            .map(|p| p.peer_id)
            .collect();
        if peers.is_empty() {
            if !super::valid_meta_size(&options.meta) {
                return Err(invalid("File metadata exceeds 8192 bytes"));
            }
            return Ok(Vec::new());
        }
        self.send_file_to_with(peers, path, options).await
    }
}

struct SendFile {
    wire: ChannelHandle,
    path: PathBuf,
    offer: Value,
    id: String,
    size: u64,
    modified: Option<std::time::SystemTime>,
    options: FileSendOptions,
}

// Also cancel if the caller drops the future during the offer or transfer.
// A dropped OutboundStream independently closes the binary route.
struct Attempt<'a> {
    file: &'a SendFile,
    peer: &'a str,
    attempt: String,
    cancellation: CancellationToken,
    started: bool,
    confirming: bool,
    interrupted: bool,
    verify_progress: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.cancellation.cancel();
        if !self.started || self.confirming {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let op = if self.interrupted {
                "interrupt"
            } else {
                "cancel"
            };
            let msg = json!({"op":op,"id":self.file.id,"attempt":self.attempt}).to_string();
            let channel = self.file.wire.clone();
            let peer = self.peer.to_owned();
            rt.spawn(async move {
                let _ = channel.request_to(&peer, msg, Duration::from_secs(2)).await;
            });
        }
    }
}

impl SendFile {
    async fn one(&self, peer: String) -> FileResult {
        let attempt = match random_id() {
            Ok(id) => id,
            Err(e) => return FileResult::new(peer, Err(e)),
        };
        let result = {
            let cancellation = self.options.cancellation.child_token();
            let mut task = Attempt {
                file: self,
                peer: &peer,
                attempt,
                cancellation: cancellation.clone(),
                started: false,
                confirming: false,
                interrupted: false,
                verify_progress: false,
            };
            let shutdown = self.wire.hub.file_shutdown();
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(if task.confirming { ConnektError::ConfirmationUnknown(self.id.clone()) } else { ConnektError::FileCancelled }),
                _ = shutdown.cancelled() => Err(if task.confirming { ConnektError::ConfirmationUnknown(self.id.clone()) } else { ConnektError::Closed }),
                reply = task.run() => reply,
            }
        };
        FileResult::new(peer, result)
    }
}

impl Attempt<'_> {
    fn progress_rich(
        &self,
        stage: FileStage,
        bytes: u64,
        resumed_bytes: u64,
        by_path: BTreeMap<String, PathTransferStats>,
        segments: Vec<FileSegment>,
    ) {
        if let Some(h) = &self.file.options.on_progress {
            let event = FileProgress {
                peer_id: self.peer.into(),
                stage,
                bytes,
                total_bytes: Some(self.file.size),
                resumed_bytes,
                by_path,
                segments,
                cancellation: self.cancellation.clone(),
            };
            // UI updates cannot invalidate an already verified receipt.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(event)));
        }
    }

    fn progress(&self, stage: FileStage, bytes: u64) {
        self.progress_rich(stage, bytes, 0, BTreeMap::new(), Vec::new());
    }

    fn sending_progress(&self, stage: FileStage, bytes: u64) -> Result<()> {
        self.progress(stage, bytes);
        // A callback can cancel synchronously before the next await yields.
        if self.cancellation.is_cancelled() {
            return Err(ConnektError::FileCancelled);
        }
        Ok(())
    }

    fn sending_progress_from_tracker(&self, stage: FileStage, tracker: &StdMutex<RangeTracker>) -> Result<()> {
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
        self.progress_rich(stage, bytes, resumed, by_path, segs);
        if self.cancellation.is_cancelled() {
            return Err(ConnektError::FileCancelled);
        }
        Ok(())
    }

    async fn request(&self, mut request: Value, wait: Duration) -> Result<Value> {
        request["id"] = self.file.id.clone().into();
        request["attempt"] = self.attempt.clone().into();
        let response = self
            .file
            .wire
            .request_to(self.peer, request.to_string(), wait)
            .await?;
        Ok(serde_json::from_slice(&response)?)
    }

    async fn run(&mut self) -> Result<FileReceipt> {
        let f = self.file;
        let idle = f.options.timeout;
        self.sending_progress(FileStage::Queued, 0)?;
        self.started = true;
        let queue_cap = idle.saturating_mul(10);
        let queue_deadline = Instant::now() + queue_cap;
        let (window, accepted_reply) = loop {
            let remaining = queue_deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(ConnektError::Timeout(queue_cap))?;
            let reply = self.request(f.offer.clone(), idle.min(remaining)).await?;
            match reply["status"].as_str() {
                Some("queued") => {
                    let remaining = queue_deadline
                        .checked_duration_since(Instant::now())
                        .filter(|d| !d.is_zero())
                        .ok_or(ConnektError::Timeout(queue_cap))?;
                    sleep(Duration::from_millis(100).min(remaining)).await;
                }
                Some("accepted") => {
                    let w = reply["window"]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| invalid("Invalid transfer window"))?
                        .min(WINDOW);
                    break (w, reply);
                }
                _ => {
                    self.started = false;
                    return Err(remote_error(&reply));
                }
            }
        };
        let unchanged = |meta: std::fs::Metadata| {
            meta.is_file() && meta.len() == f.size && meta.modified().ok() == f.modified
        };
        let use_multipath = accepted_reply["multipath"].as_bool() == Some(true)
            && f.size >= RESUME_MIN_FILE_BYTES;
        if use_multipath {
            self.verify_progress = accepted_reply["verify_progress_v1"] == true;
            let outcome = self.run_multipath(accepted_reply, idle, unchanged).await;
            self.interrupted = !self.cancellation.is_cancelled()
                && (matches!(
                    &outcome,
                    Err(ConnektError::Timeout(_)
                        | ConnektError::Closed
                        | ConnektError::PeerOffline(_))
                        | Err(ConnektError::Remote {
                            code: crate::ErrorCode::StreamCancelled
                                | crate::ErrorCode::HandlerError
                                | crate::ErrorCode::PeerOffline
                                | crate::ErrorCode::Timeout,
                            ..
                        })
                ) || matches!(&outcome, Err(ConnektError::FileTransfer(reason)) if reason == "Incomplete multipath transfer"));
            return outcome;
        }
        let mut source = fs::File::open(&f.path).await?;
        if !unchanged(source.metadata().await?) {
            return Err(invalid("Source changed while queued"));
        }
        let meta = [
            ("file".into(), "1".into()),
            ("id".into(), f.id.clone()),
            ("attempt".into(), self.attempt.clone()),
        ]
        .into_iter()
        .collect();
        let stream = timeout(idle, f.wire.open_stream(self.peer, meta))
            .await
            .map_err(|_| ConnektError::Timeout(idle))??;
            let limiter = RateLimiter::new(f.options.max_bytes_per_sec);
            let mut buffer = vec![0u8; DEFAULT_STREAM_CHUNK_SIZE];
            let mut hash = Sha256::new();
            let mut sent = 0;
            let mut written = 0;
            let mut changed = Instant::now();
            let mut budget = window;
            let active_group = self
                .file
                .wire
                .hub
                .get_peer(self.peer)
                .await
                .and_then(|p| p.connection.paths.first().map(|pi| pi.group.clone()))
                .unwrap_or_else(|| "single".to_string());
            let single_tracker = StdMutex::new(RangeTracker::new(f.size, &[]));
            self.sending_progress_from_tracker(FileStage::Sending, &single_tracker)?;
            let mut last_progress_emit: Option<StdInstant> = None;
            while sent < f.size {
                let n = (f.size - sent).min(window).min(buffer.len() as u64);
                let poll_started = Instant::now();
                while sent + n - written > budget {
                    let wait = idle
                        .checked_sub(changed.elapsed())
                        .ok_or(ConnektError::Timeout(idle))?;
                    let reply = self.request(json!({"op":"progress"}), wait).await?;
                    if reply["status"] != "receiving" {
                        return Err(remote_error(&reply));
                    }
                    let next = reply["bytes"]
                        .as_u64()
                        .filter(|p| *p <= sent && *p >= written)
                        .ok_or_else(|| invalid("Invalid receiver progress"))?;
                    if next > written {
                        written = next;
                        changed = Instant::now();
                        budget = if poll_started.elapsed() > Duration::from_millis(80) {
                            (budget / 2).max(window.min(DEFAULT_STREAM_CHUNK_SIZE as u64))
                        } else {
                            window.min(budget + DEFAULT_STREAM_CHUNK_SIZE as u64)
                        };
                    } else {
                        sleep(Duration::from_millis(5)).await;
                    }
                }
                let chunk = &mut buffer[..n as usize];
                timeout(idle, source.read_exact(chunk))
                    .await
                    .map_err(|_| ConnektError::Timeout(idle))??;
                if !limiter.acquire(chunk.len(), &self.cancellation).await {
                    return Err(ConnektError::FileCancelled);
                }
                hash.update(&*chunk);
                if let Err(err) = timeout(idle, stream.write(Bytes::copy_from_slice(chunk)))
                    .await
                    .map_err(|_| ConnektError::Timeout(idle))
                    .and_then(|r| r)
                {
                    if matches!(
                        err,
                        ConnektError::Remote {
                            code: crate::ErrorCode::StreamCancelled,
                            ..
                        }
                    ) && !self.cancellation.is_cancelled()
                    {
                        if let Ok(reply) = self
                            .request(json!({"op":"progress"}), idle.min(Duration::from_secs(2)))
                            .await
                        {
                            if reply["status"] != "receiving" {
                                return Err(remote_error(&reply));
                            }
                        }
                    }
                    return Err(err);
                }
                let now = StdInstant::now();
                single_tracker
                    .lock()
                    .unwrap()
                    .mark_done(sent, sent + n, &active_group, now);
                sent += n;
                let should_emit = last_progress_emit
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(60))
                    || sent == f.size;
                if should_emit {
                    last_progress_emit = Some(now);
                    self.sending_progress_from_tracker(FileStage::Sending, &single_tracker)?;
                }
            }
            if !unchanged(source.metadata().await?) {
                return Err(invalid("Source changed during transfer"));
            }
            timeout(idle, stream.close())
                .await
                .map_err(|_| ConnektError::Timeout(idle))??;
            self.sending_progress_from_tracker(FileStage::Confirming, &single_tracker)?;
            self.confirming = true;
            let sha256 = format!("{:x}", hash.finalize());
            self.commit_transfer(sent, sha256, idle, Some(&single_tracker))
                .await
        }

    async fn run_multipath<F>(&mut self, accepted: Value, idle: Duration, unchanged: F) -> Result<FileReceipt>
    where
        F: Fn(std::fs::Metadata) -> bool,
    {
        let f = self.file;
        let open_path = f.path.clone();
        let (opened_file, opened_meta) = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&open_path)?;
            let meta = file.metadata()?;
            Ok::<_, std::io::Error>((file, meta))
        })
        .await
        .map_err(|_| ConnektError::Closed)??;
        if !unchanged(opened_meta) {
            return Err(invalid("Source changed while queued"));
        }
        let source_file = Arc::new(opened_file);

        let completed_ranges: Vec<(u64, u64)> = accepted["completed_ranges"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let pair = item.as_array()?;
                        Some((pair.first()?.as_u64()?, pair.get(1)?.as_u64()?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let block_size = accepted["chunk_size"]
            .as_u64()
            .map(|v| v.clamp(16 * 1024, 4 * 1024 * 1024) as u32)
            .unwrap_or_else(|| choose_block_size(f.size));

        let tracker = Arc::new(StdMutex::new(RangeTracker::new(f.size, &completed_ranges)));
        self.sending_progress_from_tracker(FileStage::Sending, &tracker)?;

        let verified = Arc::new(AtomicU64::new(0));
        let mut short_hash = if f.size < 64 * 1024 * 1024 {
            SHORT_FILE_HASH_SLOTS.try_acquire().ok()
                .map(|slot| Box::pin(hash_short_file(f.path.clone(), verified.clone(), slot)))
        } else {
            None
        };
        let mut early_digest = None;
        let missing = missing_ranges(&completed_ranges, f.size);
        if !missing.is_empty() {
            let max_groups = if f.size < MULTIPATH_MIN_FILE_BYTES {
                1
            } else {
                3
            };
            let mut groups: Vec<String> = Vec::new();
            if let Some(peer_info) = self.file.wire.hub.get_peer(self.peer).await {
                for p in &peer_info.connection.paths {
                    if p.healthy && !groups.contains(&p.group) {
                        groups.push(p.group.clone());
                    }
                }
            }
            if groups.is_empty() {
                groups.push("single".to_string());
            } else if groups.len() > max_groups {
                groups.truncate(max_groups);
            }

            let mut queue = MultipathJobQueue::new(&missing, block_size);
            let receiver_window = accepted.get("receiver_window");
            if let Some(value) = receiver_window {
                let bytes = value.as_u64().filter(|n| *n > 0)
                    .ok_or_else(|| invalid("Invalid receiver window"))?;
                queue.set_receiver_window(bytes.min(8 * 1024 * 1024), tracker.lock().unwrap().resumed_bytes());
            }
            let queue = Arc::new(StdMutex::new(queue));
            let worker_cancel = self.cancellation.child_token();
            let (written_tx, written_rx) = tokio::sync::watch::channel(0u64);
            let track_receiver = receiver_window.is_some();
            let limiter = Arc::new(RateLimiter::new(f.options.max_bytes_per_sec));
            let last_emit = Arc::new(StdMutex::new(StdInstant::now() - Duration::from_secs(1)));
            let active_groups: Arc<StdMutex<HashSet<String>>> =
                Arc::new(StdMutex::new(groups.iter().cloned().collect()));
            let ack_notify = f.wire.hub.peer_ack_notify(self.peer).await;

            async fn pace_group(
                wire: &ChannelHandle,
                peer: &str,
                group: &str,
                idle: Duration,
                cancel: &CancellationToken,
                queue: &StdMutex<MultipathJobQueue>,
                ack_notify: &Option<Arc<Notify>>,
            ) -> Result<bool> {
                const MAX_GROUP_INFLIGHT: u64 = 2 * 1024 * 1024;
                let pace_deadline = Instant::now() + idle;
                let mut backoff = Duration::from_millis(1);
                loop {
                    let notified = ack_notify.as_ref().map(|n| n.notified());
                    if wire.hub.peer_group_inflight_bytes(peer, group).await < MAX_GROUP_INFLIGHT {
                        return Ok(false);
                    }
                    if cancel.is_cancelled() {
                        return Err(ConnektError::FileCancelled);
                    }
                    if queue.lock().unwrap().is_finished() {
                        return Ok(true);
                    }
                    if Instant::now() >= pace_deadline {
                        return Err(ConnektError::Timeout(idle));
                    }
                    if let Some(fut) = notified {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(ConnektError::FileCancelled),
                            _ = fut => {
                                backoff = Duration::from_millis(1);
                            }
                            _ = sleep(backoff) => {
                                backoff = (backoff * 2).min(Duration::from_millis(4));
                            }
                        }
                    } else {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(ConnektError::FileCancelled),
                            _ = sleep(backoff) => {
                                backoff = (backoff * 2).min(Duration::from_millis(4));
                            }
                        }
                    }
                }
            }

            struct SenderWorkersGuard {
                cancel: CancellationToken,
                join_set: tokio::task::JoinSet<Result<()>>,
                active: bool,
            }
            impl Drop for SenderWorkersGuard {
                fn drop(&mut self) {
                    if self.active {
                        self.cancel.cancel();
                        self.join_set.abort_all();
                    }
                }
            }

            let spawn_worker = |join_set: &mut tokio::task::JoinSet<Result<()>>, group: String| {
                let wire = f.wire.clone();
                let peer = self.peer.to_string();
                let file_id = f.id.clone();
                let attempt = self.attempt.clone();
                let source_file = source_file.clone();
                let queue = queue.clone();
                let tracker = tracker.clone();
                let limiter = limiter.clone();
                let cancel = worker_cancel.clone();
                let transfer_cancel = self.cancellation.clone();
                let mut written_rx = written_rx.clone();
                let on_progress = f.options.on_progress.clone();
                let total_size = f.size;
                let last_emit = last_emit.clone();
                let active_groups = active_groups.clone();
                let ack_notify = ack_notify.clone();
                join_set.spawn(async move {
                    let meta: BTreeMap<String, String> = [
                        ("file".into(), "1".into()),
                        ("mp".into(), "1".into()),
                        ("id".into(), file_id),
                        ("attempt".into(), attempt),
                        ("_mp_group".into(), group.clone()),
                    ]
                    .into_iter()
                    .collect();
                    let stream = match timeout(idle, wire.open_stream(&peer, meta)).await {
                        Ok(Ok(s)) => s,
                        _ => {
                            active_groups.lock().unwrap().remove(&group);
                            queue.lock().unwrap().return_inflight(&group);
                            return Err(ConnektError::FileTransfer(
                                "Failed to open multipath stream".into(),
                            ));
                        }
                    };

                    let acks = if total_size >= MULTIPATH_MIN_FILE_BYTES {
                        wire.hub.file_stream_acks(&peer, stream.stream_id()).await
                    } else {
                        None
                    };
                    let mut window = FileWindow::new();
                    let mut last_seq = 1u64; // STREAM_OPEN is the first frame in this domain.
                    let mut last_ack = 0;
                    let mut last_ack_progress = StdInstant::now();
                    let finish_block = |offset: u64, len: u32, started: StdInstant, now: StdInstant| {
                        queue
                            .lock()
                            .unwrap()
                            .mark_done(offset, len, &group, now.duration_since(started));
                        tracker
                            .lock()
                            .unwrap()
                            .mark_done(offset, offset + len as u64, &group, now);

                        if let Some(h) = &on_progress {
                            let should_emit = {
                                let mut last = last_emit.lock().unwrap();
                                if now.duration_since(*last) >= Duration::from_millis(60)
                                    || queue.lock().unwrap().is_finished()
                                {
                                    *last = now;
                                    true
                                } else {
                                    false
                                }
                            };
                            if should_emit {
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
                                    peer.clone(),
                                    FileStage::Sending,
                                    bytes,
                                    Some(total_size),
                                    resumed,
                                    by_path,
                                    segs,
                                    transfer_cancel.clone(),
                                );
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                    || h(ev),
                                ));
                            }
                        }
                    };
                    let mut worker_err: Option<ConnektError> = None;
                    let mut aborted_mid_block = false;
                    loop {
                        if cancel.is_cancelled() {
                            worker_err = Some(ConnektError::FileCancelled);
                            break;
                        }
                        if queue.lock().unwrap().is_finished() {
                            break;
                        }
                        // Subscribe before reading the watermark so an advancing ACK cannot be lost.
                        let notified = ack_notify.as_ref().map(|n| n.notified());
                        let limit = if let Some(acks) = &acks {
                            let received = acks.received_seq();
                            let now = StdInstant::now();
                            if received > last_ack {
                                last_ack = received;
                                last_ack_progress = now;
                            }
                            while let Some((offset, len, started)) = window.pop_received(received, now) {
                                finish_block(offset, len, started, now);
                            }
                            if queue.lock().unwrap().is_finished() {
                                break;
                            }
                            if stream.is_closed() {
                                worker_err = Some(ConnektError::Closed);
                                break;
                            }
                            if !window.pending.is_empty() && now.duration_since(last_ack_progress) >= idle {
                                worker_err = Some(ConnektError::Timeout(idle));
                                break;
                            }
                            window.block_limit(block_size, active_groups.lock().unwrap().len() == 1)
                        } else {
                            Some(block_size)
                        };
                        // If this worker's physical path group disappeared while another active
                        // worker's group is healthy, cleanly retire so remaining blocks flow over
                        // the surviving worker with accurate per-path pacing and statistics.
                        {
                            let healthy = wire.hub.peer_healthy_groups(&peer).await;
                            if !healthy.is_empty() && !healthy.iter().any(|g| g == &group) {
                                let mut ag = active_groups.lock().unwrap();
                                if ag
                                    .iter()
                                    .any(|other| other != &group && healthy.iter().any(|h| h == other))
                                {
                                    ag.remove(&group);
                                    queue.lock().unwrap().return_inflight(&group);
                                    tracker.lock().unwrap().clear_all_active_for(&group);
                                    break;
                                }
                            }
                        }
                        // Per-link pacing: keep each physical group's in-flight bytes under 2 MiB
                        // so a slower path (e.g. Wi-Fi) never backpressures the shared outbound queue
                        // and stalls a faster path (e.g. USB).
                        match pace_group(
                            &wire,
                            &peer,
                            &group,
                            idle,
                            &cancel,
                            &queue,
                            &ack_notify,
                        )
                        .await
                        {
                            Ok(true) => break,
                            Ok(false) => {}
                            Err(e) => {
                                worker_err = Some(e);
                                break;
                            }
                        }
                        let active_count = active_groups.lock().unwrap().len();
                        let next_job = match limit {
                            Some(limit) => queue.lock().unwrap().next_block_with_limit(
                                &group, active_count, StdInstant::now(), limit,
                            ),
                            None => NextBlock::Wait(Duration::from_millis(50)),
                        };
                        let (offset, len, _takeover) = match next_job {
                            NextBlock::Block {
                                offset,
                                len,
                                takeover,
                            } => (offset, len, takeover),
                            NextBlock::Wait(delay) => {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => {
                                        worker_err = Some(ConnektError::FileCancelled);
                                        break;
                                    }
                                    _ = async {
                                        if let Some(notified) = notified {
                                            notified.await
                                        } else {
                                            std::future::pending().await
                                        }
                                    }, if !window.pending.is_empty() => {}
                                    _ = written_rx.changed(), if track_receiver => {}
                                    _ = sleep(delay) => {}
                                }
                                continue;
                            }
                            NextBlock::Done => break,
                        };
                        let started = StdInstant::now();
                        tracker
                            .lock()
                            .unwrap()
                            .mark_active(offset, offset + len as u64, &group);

                        // Read block from the shared file handle on the blocking pool, with the
                        // 12-byte range header prepended so all 64 KiB stream chunks are zero-copy slices.
                        let read_file = source_file.clone();
                        let block_res =
                            tokio::task::spawn_blocking(move || -> std::io::Result<Bytes> {
                                let mut buf = vec![0u8; BLOCK_HEADER_LEN + len as usize];
                                buf[..BLOCK_HEADER_LEN]
                                    .copy_from_slice(&encode_block_header(offset, len));
                                read_exact_at(&read_file, offset, &mut buf[BLOCK_HEADER_LEN..])?;
                                Ok(Bytes::from(buf))
                            })
                            .await;
                        let block = match block_res {
                            Ok(Ok(b)) => b,
                            Ok(Err(e)) => {
                                worker_err = Some(ConnektError::Io(e));
                                break;
                            }
                            Err(_) => {
                                worker_err = Some(ConnektError::Closed);
                                break;
                            }
                        };

                        // Send 12-byte range header + block payload in zero-copy 64 KiB stream chunks.
                        let mut pos = 0usize;
                        let mut chunks_written = 0usize;
                        let check_mid_block_pace = block.len() > 256 * 1024;
                        while pos < block.len() {
                            if cancel.is_cancelled() {
                                worker_err = Some(ConnektError::FileCancelled);
                                break;
                            }
                            if check_mid_block_pace
                                && chunks_written > 0
                                && chunks_written % 4 == 0
                            {
                                match pace_group(
                                    &wire,
                                    &peer,
                                    &group,
                                    idle,
                                    &cancel,
                                    &queue,
                                    &ack_notify,
                                )
                                .await
                                {
                                    Ok(true) => {
                                        aborted_mid_block = true;
                                        break;
                                    }
                                    Ok(false) => {}
                                    Err(e) => {
                                        worker_err = Some(e);
                                        break;
                                    }
                                }
                            }
                            let end = (pos + DEFAULT_STREAM_CHUNK_SIZE).min(block.len());
                            if !limiter.acquire(end - pos, &cancel).await {
                                worker_err = Some(ConnektError::FileCancelled);
                                break;
                            }
                            match timeout(idle, stream.write_counted(block.slice(pos..end)))
                                .await
                                .map_err(|_| ConnektError::Timeout(idle))
                                .and_then(|r| r)
                            {
                                Ok(frames) => last_seq += frames,
                                Err(e) => {
                                    worker_err = Some(e);
                                    break;
                                }
                            }
                            pos = end;
                            chunks_written += 1;
                        }
                        if worker_err.is_some() || aborted_mid_block {
                            break;
                        }

                        if acks.is_some() {
                            if window.pending.is_empty() {
                                last_ack_progress = StdInstant::now();
                            }
                            window.push(last_seq, offset, len, started);
                        } else {
                            finish_block(offset, len, started, StdInstant::now());
                        }
                    }

                    active_groups.lock().unwrap().remove(&group);
                    if let Some(err) = worker_err {
                        queue.lock().unwrap().return_inflight(&group);
                        tracker.lock().unwrap().clear_all_active_for(&group);
                        let _ = stream.abort("multipath worker failed").await;
                        return Err(err);
                    }
                    if aborted_mid_block {
                        tracker.lock().unwrap().clear_all_active_for(&group);
                        let _ = stream.abort("multipath transfer already completed").await;
                        return Ok(());
                    }
                    if let Err(close_err) = timeout(idle, stream.close())
                        .await
                        .map_err(|_| ConnektError::Timeout(idle))
                        .and_then(|r| r)
                    {
                        if !queue.lock().unwrap().is_finished() {
                            return Err(close_err);
                        }
                        tracing::debug!(
                            peer_id = %peer,
                            group = %group,
                            error = %close_err,
                            "multipath worker stream close returned error after transfer completed"
                        );
                    }
                    Ok(())
                });
            };

            let mut workers_guard = SenderWorkersGuard {
                cancel: worker_cancel.clone(),
                join_set: tokio::task::JoinSet::new(),
                active: true,
            };
            let mut last_spawn_at: HashMap<String, StdInstant> = HashMap::new();
            let spawn_now = StdInstant::now();
            for group in groups {
                last_spawn_at.insert(group.clone(), spawn_now);
                spawn_worker(&mut workers_guard.join_set, group);
            }

            let mut join_poll = tokio::time::interval(Duration::from_millis(250));
            join_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            join_poll.tick().await;
            let mut outcomes = Vec::new();
            let poll_period = (idle / 4).clamp(Duration::from_millis(1), Duration::from_millis(15));
            let mut credit_poll = tokio::time::interval(poll_period);
            credit_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut last_write = Instant::now();
            while !workers_guard.join_set.is_empty() {
                tokio::select! {
                    biased;
                    joined = workers_guard.join_set.join_next() => {
                        if let Some(outcome) = joined {
                            outcomes.push(outcome);
                        }
                    }
                    result = async { short_hash.as_mut().unwrap().await }, if short_hash.is_some() => {
                        early_digest = Some(result);
                        short_hash = None;
                    }
                    _ = credit_poll.tick(), if receiver_window.is_some() => {
                        let (should_poll, waiting) = {
                            let q = queue.lock().unwrap();
                            (q.should_poll_receiver(), q.waiting_for_receiver())
                        };
                        if !waiting {
                            last_write = Instant::now();
                        }
                        if !should_poll {
                            continue;
                        }
                        let wait = idle.checked_sub(last_write.elapsed())
                            .ok_or(ConnektError::Timeout(idle))?;
                        let reply = self.request(json!({"op":"progress"}), wait).await?;
                        if reply["status"] != "receiving" { return Err(remote_error(&reply)); }
                        let written = reply["bytes"].as_u64()
                            .ok_or_else(|| invalid("Invalid receiver progress"))?;
                        let advanced = queue.lock().unwrap().receiver_progress(written)
                            .ok_or_else(|| invalid("Invalid receiver progress"))?;
                        if advanced {
                            last_write = Instant::now();
                            written_tx.send_replace(written);
                        }
                    }
                    _ = join_poll.tick(), if !self.cancellation.is_cancelled() && !queue.lock().unwrap().is_finished() => {
                        let healthy = f.wire.hub.peer_healthy_groups(self.peer).await;
                        let now = StdInstant::now();
                        let mut to_spawn = Vec::new();
                        {
                            let mut ag = active_groups.lock().unwrap();
                            for g in healthy {
                                if ag.len() >= max_groups {
                                    break;
                                }
                                if last_spawn_at
                                    .get(&g)
                                    .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(2))
                                {
                                    continue;
                                }
                                if ag.insert(g.clone()) {
                                    last_spawn_at.insert(g.clone(), now);
                                    to_spawn.push(g);
                                }
                            }
                        }
                        for g in to_spawn {
                            spawn_worker(&mut workers_guard.join_set, g);
                        }
                    }
                }
            }
            workers_guard.active = false;
            if self.cancellation.is_cancelled() {
                return Err(ConnektError::FileCancelled);
            }
            if !queue.lock().unwrap().is_finished() {
                for outcome in outcomes {
                    match outcome {
                        Ok(Err(e)) => return Err(e),
                        Err(_) => return Err(ConnektError::Closed),
                        Ok(Ok(())) => {}
                    }
                }
                return Err(ConnektError::FileTransfer("Incomplete multipath transfer".into()));
            }
        }

        if !unchanged(fs::metadata(&f.path).await?) {
            return Err(invalid("Source changed during transfer"));
        }
        self.sending_progress_from_tracker(FileStage::Confirming, &tracker)?;
        let counter = verified.clone();
        let stop = self.cancellation.clone();
        let hash_path = f.path.clone();
        let hashing = async move {
            if let Some(digest) = early_digest {
                return digest;
            }
            if let Some(hash) = short_hash {
                return hash.await;
            }
            tokio::task::spawn_blocking(move || {
                sha256_file(&hash_path, |bytes| {
                    if stop.is_cancelled() {
                        return Err(std::io::ErrorKind::Interrupted.into());
                    }
                    counter.store(bytes, Ordering::Relaxed);
                    Ok(())
                })
            }).await.map_err(|_| ConnektError::Closed)?.map_err(ConnektError::Io)
        };
        tokio::pin!(hashing);
        let mut tick = tokio::time::interval(
            (idle / 3).clamp(Duration::from_millis(20), Duration::from_secs(1)),
        );
        let mut previous = 0;
        let mut deadline = Instant::now() + idle;
        let (hashed_len, sha256) = loop {
            tokio::select! {
                biased;
                result = &mut hashing => break result?,
                _ = self.cancellation.cancelled() => return Err(ConnektError::FileCancelled),
                _ = tick.tick() => {
                    let bytes = verified.load(Ordering::Relaxed);
                    if bytes > previous {
                        previous = bytes;
                        deadline = Instant::now() + idle;
                        if self.verify_progress {
                            let _ = self.request(json!({"op":"progress","verified_bytes":bytes}), idle.min(Duration::from_secs(2))).await;
                        }
                    } else if Instant::now() >= deadline {
                        return Err(ConnektError::Timeout(idle));
                    }
                }
            }
        };
        if hashed_len != f.size {
            return Err(invalid("Source changed during transfer"));
        }
        if self.cancellation.is_cancelled() {
            return Err(ConnektError::FileCancelled);
        }
        self.confirming = true;
        self.commit_transfer(f.size, sha256, idle, Some(&tracker))
            .await
    }

    async fn commit_transfer(
        &self,
        sent: u64,
        sha256: String,
        idle: Duration,
        tracker: Option<&StdMutex<RangeTracker>>,
    ) -> Result<FileReceipt> {
        let f = self.file;
        let commit = json!({"op":"commit","size":sent,"sha256":sha256});
        // Leave time to repeat an identical commit when its response is lost,
        // even with a caller-specified deadline shorter than three seconds.
        let retry = (idle / 3).clamp(Duration::from_millis(20), Duration::from_secs(3));
        let mut deadline = Instant::now() + idle;
        let mut verified = 0;
        let unknown = || ConnektError::ConfirmationUnknown(f.id.clone());
        loop {
            let wait = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(unknown)?;
            let response = self.request(commit.clone(), wait.min(retry)).await;
            match response {
                Ok(reply) if reply["status"] == "saved" => {
                    let receipt: FileReceipt =
                        serde_json::from_value(reply).map_err(|_| unknown())?;
                    if receipt.id != f.id
                        || receipt.size != sent
                        || receipt.sha256 != sha256
                        || !valid_name(&receipt.name)
                    {
                        return Err(unknown());
                    }
                    if let Some(t) = tracker {
                        let now = StdInstant::now();
                        let (bytes, resumed, by_path, segs) = {
                            let mut guard = t.lock().unwrap();
                            (
                                guard.total_completed_bytes().max(sent),
                                guard.resumed_bytes(),
                                guard.by_path_stats(now),
                                guard.merged_segments(),
                            )
                        };
                        self.progress_rich(FileStage::Saved, bytes, resumed, by_path, segs);
                    } else {
                        self.progress(FileStage::Saved, sent);
                    }
                    return Ok(receipt);
                }
                Ok(reply) if reply["status"] == "receiving" => {
                    if self.verify_progress {
                        if let Some(bytes) = reply["verified_bytes"]
                            .as_u64()
                            .filter(|&n| n > verified && n <= sent)
                        {
                            verified = bytes;
                            deadline = Instant::now() + idle;
                        }
                    }
                    sleep(Duration::from_millis(10)).await
                }
                Ok(reply)
                    if matches!(
                        reply["status"].as_str(),
                        Some("failed" | "rejected" | "cancelled")
                    ) =>
                {
                    return Err(remote_error(&reply))
                }
                Err(
                    ConnektError::Timeout(_)
                    | ConnektError::Remote {
                        code: crate::ErrorCode::Timeout,
                        ..
                    },
                ) => sleep(Duration::from_millis(10)).await,
                _ => return Err(unknown()),
            }
        }
    }
}

fn remote_error(value: &Value) -> ConnektError {
    let reason = value["reason"].as_str().unwrap_or("Invalid file response");
    if value["status"] != "rejected"
        && matches!(
            reason,
            "PERMISSION_DENIED"
                | "INSUFFICIENT_STORAGE"
                | "DESTINATION_UNAVAILABLE"
                | "STORAGE_UNSUPPORTED"
        )
    {
        return ConnektError::FileTransfer(reason.into());
    }
    match value["status"].as_str() {
        Some("rejected") => ConnektError::FileRejected(reason.into()),
        Some("cancelled") => ConnektError::FileCancelled,
        Some("failed") if reason == "QUEUE_FULL" => ConnektError::FileQueueFull,
        _ => ConnektError::FileTransfer(reason.into()),
    }
}

#[cfg(test)]
mod file_window_tests {
    use super::*;

    #[test]
    fn sole_path_keeps_full_credit_and_constant_latency_allows_growth() {
        let mib = 1024 * 1024;
        let mut window = FileWindow::new();
        let start = StdInstant::now();
        assert_eq!(window.block_limit(mib, true), Some(mib));
        window.push(17, 0, mib, start);
        assert_eq!(window.block_limit(mib, false), None);
        assert!(window.pop_received(16, start + Duration::from_millis(85)).is_none());
        assert!(window.pop_received(17, start + Duration::from_millis(85)).is_some());
        // A high but stable ACK latency still permits a fast path to fill the pipe.
        let next = window.block_limit(mib, false).unwrap();
        assert!(next > 64 * 1024);
        window.push(32, u64::from(mib), next, start);
        window.pop_received(32, start + Duration::from_millis(85)).unwrap();
        assert!(window.block_limit(mib, false).unwrap() > next);
    }

    #[test]
    fn file_send_options_debug_formats_callback_cleanly() {
        let mut opts = FileSendOptions {
            id: Some("f1".into()),
            name: Some("photo.png".into()),
            ..Default::default()
        };
        let without_cb = format!("{opts:?}");
        assert!(without_cb.contains("FileSendOptions"));
        assert!(without_cb.contains("on_progress: None"));

        opts.on_progress = Some(Arc::new(|_| {}));
        let with_cb = format!("{opts:?}");
        assert!(with_cb.contains("on_progress: Some(\"<fn>\")"));
    }
}
