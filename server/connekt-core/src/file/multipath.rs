//! Multipath file chunking (`file_multipath_v1`), fast sampling fingerprints,
//! segmented progress tracking, resumable checkpoints, work-stealing with
//! tail-end takeover, and adaptive gain protection.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

pub(crate) const FINGERPRINT_SAMPLE_BYTES: usize = 64 * 1024;
pub(crate) const MULTIPATH_MIN_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const RESUME_MIN_FILE_BYTES: u64 = 256 * 1024;
pub(crate) const DEFAULT_BLOCK_SIZE_LARGE: u32 = 1024 * 1024;
pub(crate) const DEFAULT_BLOCK_SIZE_MEDIUM: u32 = 256 * 1024;
pub(crate) const BLOCK_HEADER_LEN: usize = 12;
pub(crate) const RESUME_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const GAIN_PROTECTION_WARMUP: Duration = Duration::from_secs(3);
const GAIN_PROTECTION_MIN_RATIO: f64 = 0.15;
const TAIL_TAKEOVER_MIN_ELAPSED: Duration = Duration::from_millis(400);

/// Per-transport-group transfer stats included in [`super::FileProgress`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathTransferStats {
    pub bytes: u64,
    pub bytes_per_sec: u64,
}

/// Visual state of a merged byte range in [`FileSegment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSegmentState {
    Resumed,
    Done,
    Active,
}

/// Merged byte range `[start, end)` for multi-threaded-downloader style progress bars.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSegment {
    pub start: u64,
    pub end: u64,
    pub transport: String,
    pub state: FileSegmentState,
}

/// Computes the deterministic fast sampling fingerprint (`"fp1:<64-hex>"`) from file size
/// and up to 3 sample slices (first 64 KiB, middle 64 KiB, last 64 KiB).
pub(crate) fn compute_fast_fingerprint(size: u64, head: &[u8], mid: &[u8], tail: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"ckfp1:");
    hasher.update(size.to_be_bytes());
    hasher.update(head);
    hasher.update(mid);
    hasher.update(tail);
    format!("fp1:{:x}", hasher.finalize())
}

/// Computes the fast sampling fingerprint of a regular file on disk (<5ms regardless of size).
#[doc(hidden)]
pub fn fast_fingerprint_file(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size <= FINGERPRINT_SAMPLE_BYTES as u64 {
        let mut buf = vec![0u8; size as usize];
        file.read_exact(&mut buf)?;
        return Ok((size, compute_fast_fingerprint(size, &buf, &[], &[])));
    }
    let sample_len = FINGERPRINT_SAMPLE_BYTES;
    let mut head = vec![0u8; sample_len];
    file.read_exact(&mut head)?;

    let mid_offset = (size - sample_len as u64) / 2;
    let mut mid = vec![0u8; sample_len];
    file.seek(SeekFrom::Start(mid_offset))?;
    file.read_exact(&mut mid)?;

    let tail_offset = size - sample_len as u64;
    let mut tail = vec![0u8; sample_len];
    file.seek(SeekFrom::Start(tail_offset))?;
    file.read_exact(&mut tail)?;

    Ok((size, compute_fast_fingerprint(size, &head, &mid, &tail)))
}

/// Computes full-file SHA-256 hex digest sequentially.
pub(crate) fn sha256_file(
    path: &Path,
    mut progress: impl FnMut(u64) -> std::io::Result<()>,
) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
        progress(total)?;
    }
    Ok((total, format!("{:x}", hasher.finalize())))
}

/// Selects an appropriate block size based on total file size.
pub(crate) fn choose_block_size(total_size: u64) -> u32 {
    if total_size >= 8 * 1024 * 1024 {
        DEFAULT_BLOCK_SIZE_LARGE
    } else if total_size >= 1024 * 1024 {
        DEFAULT_BLOCK_SIZE_MEDIUM
    } else {
        crate::DEFAULT_STREAM_CHUNK_SIZE as u32
    }
}

/// Normalizes and merges a list of `[start, end)` intervals clipped to `[0, total_size]`.
pub(crate) fn merge_ranges(ranges: &[(u64, u64)], total_size: u64) -> Vec<(u64, u64)> {
    let mut valid: Vec<(u64, u64)> = ranges
        .iter()
        .filter_map(|&(s, e)| {
            let s = s.min(total_size);
            let e = e.min(total_size);
            (s < e).then_some((s, e))
        })
        .collect();
    valid.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(valid.len());
    for (s, e) in valid {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

/// Returns the missing `[start, end)` byte intervals within `[0, total_size]`.
pub(crate) fn missing_ranges(completed: &[(u64, u64)], total_size: u64) -> Vec<(u64, u64)> {
    let merged = merge_ranges(completed, total_size);
    let mut out = Vec::new();
    let mut cursor = 0u64;
    for (s, e) in merged {
        if cursor < s {
            out.push((cursor, s));
        }
        cursor = cursor.max(e);
    }
    if cursor < total_size {
        out.push((cursor, total_size));
    }
    out
}

#[derive(Debug)]
struct PathMeter {
    total_bytes: u64,
    window_bytes: u64,
    window_start: Instant,
    ewma_bps: f64,
}

impl PathMeter {
    fn new(now: Instant) -> Self {
        Self {
            total_bytes: 0,
            window_bytes: 0,
            window_start: now,
            ewma_bps: 0.0,
        }
    }

    fn record(&mut self, bytes: u64, now: Instant) {
        self.roll(now);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.window_bytes = self.window_bytes.saturating_add(bytes);
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        if elapsed >= 0.2 {
            let inst = self.window_bytes as f64 / elapsed;
            self.ewma_bps = if self.ewma_bps == 0.0 {
                inst
            } else {
                0.5 * self.ewma_bps + 0.5 * inst
            };
        }
    }

    fn roll(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        if elapsed >= 1.0 {
            let sample = self.window_bytes as f64 / elapsed;
            self.ewma_bps = if self.ewma_bps == 0.0 {
                sample
            } else {
                0.65 * self.ewma_bps + 0.35 * sample
            };
            self.window_bytes = 0;
            self.window_start = now;
        }
    }

    fn snapshot(&mut self, now: Instant) -> PathTransferStats {
        self.roll(now);
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        let bps = if self.ewma_bps > 0.0 {
            self.ewma_bps.round() as u64
        } else if self.window_bytes > 0 && elapsed > 0.001 {
            (self.window_bytes as f64 / elapsed).round() as u64
        } else {
            0
        };
        PathTransferStats {
            bytes: self.total_bytes,
            bytes_per_sec: bps,
        }
    }
}

/// Tracks resumed, completed, and in-flight byte ranges along with per-path speed stats,
/// producing compact merged [`FileSegment`] lists for UI progress bars.
#[derive(Debug)]
pub(crate) struct RangeTracker {
    total_size: u64,
    resumed_bytes: u64,
    completed_bytes: u64,
    /// Completed non-overlapping intervals keyed by start offset -> `(end, transport, state)`.
    /// Adjacent intervals with the same `(transport, state)` are coalesced on insert.
    done: BTreeMap<u64, (u64, String, FileSegmentState)>,
    /// Currently active in-flight blocks keyed by `(start, transport)` -> `end`.
    active: HashMap<(u64, String), u64>,
    meters: HashMap<String, PathMeter>,
}

impl RangeTracker {
    pub(crate) fn new(total_size: u64, resumed_ranges: &[(u64, u64)]) -> Self {
        let merged = merge_ranges(resumed_ranges, total_size);
        let mut done = BTreeMap::new();
        let mut resumed_bytes = 0u64;
        for (s, e) in merged {
            resumed_bytes += e - s;
            done.insert(s, (e, "resumed".to_string(), FileSegmentState::Resumed));
        }
        Self {
            total_size,
            resumed_bytes,
            completed_bytes: resumed_bytes,
            done,
            active: HashMap::new(),
            meters: HashMap::new(),
        }
    }

    pub(crate) fn mark_active(&mut self, start: u64, end: u64, transport: &str) {
        if start < end {
            self.active.insert((start, transport.to_string()), end.min(self.total_size));
        }
    }

    pub(crate) fn clear_active(&mut self, start: u64, group: &str) {
        self.active.remove(&(start, group.to_owned()));
    }

    pub(crate) fn clear_all_active_for(&mut self, transport: &str) {
        self.active.retain(|(_, t), _| t != transport);
    }

    /// Marks `[start, end)` as completed by `transport` and records throughput.
    /// Returns newly completed bytes (0 if already completed by a duplicate/takeover block).
    pub(crate) fn mark_done(&mut self, start: u64, end: u64, transport: &str, now: Instant) -> u64 {
        let end = end.min(self.total_size);
        if start >= end {
            return 0;
        }
        self.active.remove(&(start, transport.to_string()));
        let gaps = self.uncovered_subranges(start, end);
        let newly_added: u64 = gaps.iter().map(|&(s, e)| e - s).sum();
        if newly_added > 0 {
            for (gs, ge) in gaps {
                self.insert_coalesced(gs, ge, transport, FileSegmentState::Done);
            }
            self.completed_bytes = self.completed_bytes.saturating_add(newly_added);
            self.meters
                .entry(transport.to_string())
                .or_insert_with(|| PathMeter::new(now))
                .record(newly_added, now);
        }
        newly_added
    }

    /// Returns uncovered sub-intervals within `[start, end)` in O(log M + K) where M is the
    /// number of coalesced segments and K is the number intersecting `[start, end)`.
    fn uncovered_subranges(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        let mut gaps = Vec::new();
        let mut cursor = start;
        if let Some((&_s, &(e, _, _))) = self.done.range(..=start).next_back() {
            if e > cursor {
                cursor = e;
                if cursor >= end {
                    return gaps;
                }
            }
        }
        for (&s, &(e, _, _)) in self.done.range(start..end) {
            if cursor < s {
                gaps.push((cursor, s));
            }
            if e > cursor {
                cursor = e;
                if cursor >= end {
                    return gaps;
                }
            }
        }
        if cursor < end {
            gaps.push((cursor, end));
        }
        gaps
    }

    fn has_uncovered(&self, start: u64, end: u64) -> bool {
        let mut cursor = start;
        if let Some((&_s, &(e, _, _))) = self.done.range(..=start).next_back() {
            if e > cursor {
                cursor = e;
                if cursor >= end {
                    return false;
                }
            }
        }
        for (&s, &(e, _, _)) in self.done.range(start..end) {
            if cursor < s {
                return true;
            }
            if e > cursor {
                cursor = e;
                if cursor >= end {
                    return false;
                }
            }
        }
        cursor < end
    }

    /// Inserts a disjoint interval `[start, end)` into `self.done`, coalescing with adjacent
    /// left and/or right segments that share the same `(transport, state)`.
    fn insert_coalesced(
        &mut self,
        mut start: u64,
        mut end: u64,
        transport: &str,
        state: FileSegmentState,
    ) {
        let merge_left_key = self
            .done
            .range(..start)
            .next_back()
            .and_then(|(&ps, (pe, pt, pst))| {
                (*pe == start && pt == transport && *pst == state).then_some(ps)
            });
        let merge_right_end = self
            .done
            .get(&end)
            .and_then(|(ne, nt, nst)| (nt == transport && *nst == state).then_some(*ne));

        if let Some(ne) = merge_right_end {
            self.done.remove(&end);
            end = ne;
        }
        if let Some(ps) = merge_left_key {
            if let Some(entry) = self.done.get_mut(&ps) {
                entry.0 = end;
                return;
            }
            start = ps;
        }
        self.done
            .insert(start, (end, transport.to_string(), state));
    }

    pub(crate) fn resumed_bytes(&self) -> u64 {
        self.resumed_bytes
    }

    pub(crate) fn completed_ranges(&self) -> Vec<(u64, u64)> {
        // Many differently colored runs can represent one contiguous file range.
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (&s, &(e, _, _)) in &self.done {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 {
                    if e > last.1 {
                        last.1 = e;
                    }
                    continue;
                }
            }
            merged.push((s, e));
        }
        merged
    }

    pub(crate) fn total_completed_bytes(&self) -> u64 {
        self.completed_bytes
    }

    pub(crate) fn by_path_stats(&mut self, now: Instant) -> BTreeMap<String, PathTransferStats> {
        self.meters
            .iter_mut()
            .map(|(k, m)| (k.clone(), m.snapshot(now)))
            .collect()
    }

    /// Produces a compact, sorted list of merged [`FileSegment`] ranges.
    pub(crate) fn merged_segments(&self) -> Vec<FileSegment> {
        let mut raw: Vec<FileSegment> = Vec::with_capacity(self.done.len() + self.active.len());
        for (&start, (end, transport, state)) in &self.done {
            raw.push(FileSegment {
                start,
                end: *end,
                transport: transport.clone(),
                state: *state,
            });
        }
        for ((start, transport), end) in &self.active {
            if self.has_uncovered(*start, *end) {
                raw.push(FileSegment {
                    start: *start,
                    end: *end,
                    transport: transport.clone(),
                    state: FileSegmentState::Active,
                });
            }
        }
        raw.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
        raw.dedup_by(|next, previous| {
            if previous.transport == next.transport && previous.state == next.state
                && next.start <= previous.end
            {
                previous.end = previous.end.max(next.end);
                true
            } else {
                false
            }
        });
        raw
    }
}

const RESUME_CHECKPOINT_VERSION: u32 = 1;

fn default_checkpoint_version() -> u32 {
    RESUME_CHECKPOINT_VERSION
}

/// Persisted checkpoint metadata stored alongside a resumable `.part` file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ResumeCheckpoint {
    #[serde(default = "default_checkpoint_version")]
    pub(crate) version: u32,
    pub(crate) src: String,
    pub(crate) channel: String,
    pub(crate) fingerprint: String,
    pub(crate) size: u64,
    pub(crate) completed_ranges: Vec<(u64, u64)>,
    pub(crate) updated_at_ms: u64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn checkpoint_key(
    src: &str,
    channel: &str,
    name: &str,
    fingerprint: &str,
    size: u64,
) -> String {
    let mut h = Sha256::new();
    h.update(src.as_bytes());
    h.update(b"\0");
    h.update(channel.as_bytes());
    h.update(b"\0");
    h.update(name.as_bytes());
    h.update(b"\0");
    h.update(fingerprint.as_bytes());
    h.update(b"\0");
    h.update(size.to_be_bytes());
    let key = format!("{:x}", h.finalize());
    key[..24].to_owned()
}

pub(crate) fn checkpoint_paths(
    dir: &Path,
    src: &str,
    channel: &str,
    name: &str,
    fingerprint: &str,
    size: u64,
) -> (PathBuf, PathBuf) {
    let prefix = checkpoint_key(src, channel, name, fingerprint, size);
    (
        dir.join(format!(".connekt-resume-{prefix}.part")),
        dir.join(format!(".connekt-resume-{prefix}.ckresume.json")),
    )
}

// Do not sweep the application destination. An existing directory with the
// same name is usable only if a previous SDK instance created its marker.
pub(crate) fn resume_directory(destination: &Path) -> std::io::Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    const OWNER: &[u8] = b"Connekt file receiver checkpoint directory v1\n";
    let _create = super::checkpoint_lease::directory_lock(destination)?;
    for suffix in 0..64 {
        let label = if suffix == 0 {
            ".connekt-file-state".into()
        } else {
            format!(".connekt-file-state-{suffix}")
        };
        let directory = destination.join(label);
        let marker = directory.join("owner");
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&directory) {
            Ok(()) => {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(marker)?
                    .write_all(OWNER)?;
                return Ok(directory);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if std::fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir())
                    && std::fs::symlink_metadata(&marker)
                        .is_ok_and(|m| m.is_file() && m.len() == OWNER.len() as u64)
                    && std::fs::read(marker).is_ok_and(|bytes| bytes == OWNER)
                {
                    return Ok(directory);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        ErrorKind::AlreadyExists,
        "Cannot create checkpoint directory",
    ))
}

pub(crate) fn load_resume_checkpoint(
    dir: &Path,
    src: &str,
    channel: &str,
    name: &str,
    fingerprint: &str,
    size: u64,
) -> Option<(PathBuf, PathBuf, Vec<(u64, u64)>)> {
    let (part_path, meta_path) = checkpoint_paths(dir, src, channel, name, fingerprint, size);
    if !std::fs::symlink_metadata(&meta_path).ok()?.is_file()
        || !std::fs::symlink_metadata(&part_path).ok()?.is_file()
    {
        return None;
    }
    let raw = std::fs::read(&meta_path).ok()?;
    let cp: ResumeCheckpoint = serde_json::from_slice(&raw).ok()?;
    if cp.version != RESUME_CHECKPOINT_VERSION {
        return None;
    }
    let age_ms = now_epoch_ms().saturating_sub(cp.updated_at_ms);
    if age_ms > RESUME_MAX_AGE.as_millis() as u64 {
        return None;
    }
    if cp.src != src || cp.channel != channel || cp.fingerprint != fingerprint || cp.size != size {
        return None;
    }
    let part_len = std::fs::metadata(&part_path).ok()?.len();
    if part_len > size {
        return None;
    }
    let valid_ranges = merge_ranges(&cp.completed_ranges, part_len);
    Some((part_path, meta_path, valid_ranges))
}

pub(crate) fn save_resume_checkpoint(
    meta_path: &Path,
    src: &str,
    channel: &str,
    fingerprint: &str,
    size: u64,
    completed_ranges: &[(u64, u64)],
) -> std::io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let cp = ResumeCheckpoint {
        version: RESUME_CHECKPOINT_VERSION,
        src: src.to_string(),
        channel: channel.to_string(),
        fingerprint: fingerprint.to_string(),
        size,
        completed_ranges: completed_ranges.to_vec(),
        updated_at_ms: now_epoch_ms(),
    };
    let bytes = serde_json::to_vec(&cp)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut tmp_name = meta_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    tmp_name.push(format!(".{pid}.{seq}.tmp"));
    let tmp = meta_path.with_file_name(tmp_name);
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut file = open.open(&tmp)?;
    let written = std::io::Write::write_all(&mut file, &bytes);
    drop(file);
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, meta_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Only called for a verified SDK-owned directory. Orphaned partial files
/// (a crash before the first checkpoint) expire according to their own age.
pub(crate) fn cleanup_expired_checkpoints(dir: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_prefix(".connekt-resume-") else {
            continue;
        };
        let Some((key, extension)) = stem.split_once('.') else {
            continue;
        };
        if key.len() != 24
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(extension, "part" | "ckresume.json")
            || !entry.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let age = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok());
        if age.is_none_or(|age| age <= max_age) {
            continue;
        }
        let Ok(_lease) = super::checkpoint_lease::acquire(dir, key) else {
            continue;
        };
        let meta = dir.join(format!(".connekt-resume-{key}.ckresume.json"));
        let part = dir.join(format!(".connekt-resume-{key}.part"));
        // A just-updated checkpoint can own a partial file whose last data write was earlier.
        if [meta.as_path(), part.as_path()].into_iter().any(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| {
                !m.is_file()
                    || m.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_none_or(|t| t <= max_age)
            })
        }) {
            continue;
        }
        let _ = std::fs::remove_file(meta);
        let _ = std::fs::remove_file(part);
    }
}

/// Encodes a 12-byte big-endian block header (`offset: u64`, `len: u32`) for multipath file streams.
pub(crate) fn encode_block_header(offset: u64, len: u32) -> [u8; BLOCK_HEADER_LEN] {
    let mut out = [0u8; BLOCK_HEADER_LEN];
    out[0..8].copy_from_slice(&offset.to_be_bytes());
    out[8..12].copy_from_slice(&len.to_be_bytes());
    out
}

pub(crate) fn decode_block_header(bytes: &[u8]) -> Option<(u64, u32)> {
    if bytes.len() < BLOCK_HEADER_LEN {
        return None;
    }
    let mut off = [0u8; 8];
    off.copy_from_slice(&bytes[0..8]);
    let mut len = [0u8; 4];
    len.copy_from_slice(&bytes[8..12]);
    Some((u64::from_be_bytes(off), u32::from_be_bytes(len)))
}

#[derive(Debug)]
struct InFlightBlock {
    offset: u64,
    len: u32,
    owner: String,
    started_at: Instant,
    stolen: bool,
}

#[derive(Debug, Default)]
struct WorkerPerf {
    started_at: Option<Instant>,
    completed_blocks: u64,
    completed_bytes: u64,
    avg_block_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NextBlock {
    Block {
        offset: u64,
        len: u32,
        takeover: bool,
    },
    Wait(Duration),
    Done,
}

/// Dynamic work-stealing block scheduler with tail-end takeover and `< 1.15x` gain protection.
#[derive(Debug)]
pub(crate) struct MultipathJobQueue {
    unassigned: VecDeque<(u64, u32)>,
    retries: VecDeque<(u64, u32)>,
    in_flight: Vec<InFlightBlock>,
    completed: HashSet<u64>,
    perf: HashMap<String, WorkerPerf>,
    paused_groups: HashSet<String>,
    total_blocks: usize,
    receiver: Option<ReceiverWindow>,
}

// The receiver counts unique file bytes already on disk, including resumed ranges.
// Retries and tail takeovers reuse their original allocation.
#[derive(Debug)]
struct ReceiverWindow {
    capacity: u64,
    assigned: u64,
    written: u64,
}

impl MultipathJobQueue {
    pub(crate) fn new(missing: &[(u64, u64)], block_size: u32) -> Self {
        let bs = (block_size as u64).max(16 * 1024);
        let mut unassigned = VecDeque::new();
        for &(s, e) in missing {
            let mut cur = s;
            while cur < e {
                let len = (e - cur).min(bs) as u32;
                unassigned.push_back((cur, len));
                cur += len as u64;
            }
        }
        let total_blocks = unassigned.len();
        Self {
            unassigned,
            retries: VecDeque::new(),
            in_flight: Vec::new(),
            completed: HashSet::with_capacity(total_blocks),
            perf: HashMap::new(),
            paused_groups: HashSet::new(),
            total_blocks,
            receiver: None,
        }
    }

    pub(crate) fn set_receiver_window(&mut self, capacity: u64, resumed: u64) {
        self.receiver = Some(ReceiverWindow {
            capacity,
            assigned: resumed,
            written: resumed,
        });
    }

    pub(crate) fn should_poll_receiver(&self) -> bool {
        self.receiver.as_ref().is_some_and(|r| {
            !self.unassigned.is_empty() && r.assigned - r.written >= r.capacity.div_ceil(2)
        })
    }

    pub(crate) fn waiting_for_receiver(&self) -> bool {
        !self.unassigned.is_empty() && self.retries.is_empty() && self.receiver.as_ref()
            .is_some_and(|r| r.assigned - r.written == r.capacity)
    }

    pub(crate) fn receiver_progress(&mut self, written: u64) -> Option<bool> {
        let r = self.receiver.as_mut()?;
        if written > r.assigned {
            return None;
        }
        let advanced = written > r.written;
        r.written = r.written.max(written);
        Some(advanced)
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.completed.len() >= self.total_blocks
    }

    fn update_gain_protection(&mut self, now: Instant) {
        // Recompute the set together. A path that was slow at the previous
        // sample can be the only suitable path after a delayed ACK arrives.
        self.paused_groups.clear();
        if self.perf.len() < 2 {
            return;
        }
        let mut rates: Vec<(String, f64)> = Vec::new();
        for (group, p) in &self.perf {
            if p.completed_blocks < 2 {
                return;
            }
            let Some(start) = p.started_at else {
                return;
            };
            let elapsed = now.duration_since(start);
            if elapsed < GAIN_PROTECTION_WARMUP {
                return;
            }
            rates.push((group.clone(), p.completed_bytes as f64 / elapsed.as_secs_f64()));
        }
        rates.sort_by(|a, b| b.1.total_cmp(&a.1));
        if let Some((_, fastest)) = rates.first().cloned() {
            if fastest > 0.0 {
                for (group, rate) in rates.into_iter().skip(1) {
                    if rate < fastest * GAIN_PROTECTION_MIN_RATIO {
                        self.paused_groups.insert(group);
                    }
                }
            }
        }
    }

    /// Assigns the next block to `worker_group`, instructs the worker to wait for
    /// tail-end takeover / gain-protection failover, or signals completion (`Done`).
    #[cfg(test)]
    fn next_block(&mut self, group: &str, active: usize, now: Instant) -> NextBlock {
        self.next_block_with_limit(group, active, now, u32::MAX)
    }

    pub(crate) fn next_block_with_limit(
        &mut self,
        worker_group: &str,
        active_group_count: usize,
        now: Instant,
        max_len: u32,
    ) -> NextBlock {
        if self.is_finished() {
            return NextBlock::Done;
        }
        if active_group_count <= 1 {
            self.paused_groups.clear();
        } else {
            self.update_gain_protection(now);
            if self.paused_groups.contains(worker_group) {
                return NextBlock::Wait(Duration::from_millis(100));
            }
        }
        self.perf
            .entry(worker_group.to_string())
            .or_default()
            .started_at
            .get_or_insert(now);

        while let Some((off, len)) = self.retries.pop_front().or_else(|| {
            let credit = self.receiver.as_ref().map_or(u64::MAX, |r| {
                r.capacity - (r.assigned - r.written)
            });
            if credit == 0 {
                return None;
            }
            let (off, remaining) = self.unassigned.pop_front()?;
            let len = u64::from(remaining.min(max_len.max(1))).min(credit) as u32;
            if let Some(r) = self.receiver.as_mut() {
                r.assigned += u64::from(len);
            }
            if len < remaining {
                self.unassigned.push_front((off + u64::from(len), remaining - len));
                self.total_blocks += 1;
            }
            Some((off, len))
        }) {
            if self.completed.contains(&off) {
                continue;
            }
            self.in_flight.push(InFlightBlock {
                offset: off,
                len,
                owner: worker_group.to_string(),
                started_at: now,
                stolen: false,
            });
            return NextBlock::Block {
                offset: off,
                len,
                takeover: false,
            };
        }

        if self.is_finished() {
            return NextBlock::Done;
        }

        // Tail-end takeover: if another worker is stuck on a slow trailing block, duplicate it.
        let my_avg_ms = self
            .perf
            .get(worker_group)
            .map(|p| p.avg_block_ms)
            .unwrap_or(100.0);
        let threshold = TAIL_TAKEOVER_MIN_ELAPSED
            .max(Duration::from_secs_f64((my_avg_ms * 2.0) / 1000.0));
        let mut min_remaining: Option<Duration> = None;
        for block in &mut self.in_flight {
            if !block.stolen
                && block.owner != worker_group
                && !self.completed.contains(&block.offset)
            {
                let elapsed = now.duration_since(block.started_at);
                if elapsed >= threshold {
                    block.stolen = true;
                    return NextBlock::Block {
                        offset: block.offset,
                        len: block.len,
                        takeover: true,
                    };
                }
                let rem = threshold - elapsed;
                min_remaining = Some(min_remaining.map_or(rem, |cur| cur.min(rem)));
            }
        }
        let wait = min_remaining
            .map(|rem| rem.clamp(Duration::from_millis(10), Duration::from_millis(50)))
            .unwrap_or_else(|| Duration::from_millis(25));
        NextBlock::Wait(wait)
    }

    /// Marks `(offset, len)` done. Returns `true` if this was the first completion.
    pub(crate) fn mark_done(
        &mut self,
        offset: u64,
        len: u32,
        worker_group: &str,
        elapsed: Duration,
    ) -> bool {
        let first = self.completed.insert(offset);
        self.in_flight.retain(|b| b.offset != offset);
        let p = self.perf.entry(worker_group.to_string()).or_default();
        p.completed_blocks += 1;
        p.completed_bytes += len as u64;
        let ms = elapsed.as_secs_f64() * 1000.0;
        p.avg_block_ms = if p.avg_block_ms == 0.0 {
            ms
        } else {
            0.7 * p.avg_block_ms + 0.3 * ms
        };
        first
    }

    /// Returns all unfinished blocks owned by a failed/disconnected worker back to the front of the queue.
    pub(crate) fn return_inflight(&mut self, worker_group: &str) {
        self.paused_groups.remove(worker_group);
        self.perf.remove(worker_group);
        if self.perf.len() <= 1 || self.perf.len() <= self.paused_groups.len() {
            self.paused_groups.clear();
        }
        let mut returned = Vec::new();
        self.in_flight.retain(|b| {
            if b.owner == worker_group && !self.completed.contains(&b.offset) {
                returned.push((b.offset, b.len));
                false
            } else {
                true
            }
        });
        for item in returned.into_iter().rev() {
            self.retries.push_front(item);
        }
    }
}

/// Smooth token-bucket rate limiter (`0` = unlimited).
#[derive(Debug)]
pub(crate) struct RateLimiter {
    bytes_per_sec: u64,
    state: Mutex<(f64, Instant)>,
}

impl RateLimiter {
    pub(crate) fn new(bytes_per_sec: u64) -> Self {
        let cap = bytes_per_sec as f64;
        Self {
            bytes_per_sec,
            state: Mutex::new((cap, Instant::now())),
        }
    }

    pub(crate) async fn acquire(&self, bytes: usize, cancel: &CancellationToken) -> bool {
        if self.bytes_per_sec == 0 || bytes == 0 {
            return !cancel.is_cancelled();
        }
        let need = bytes as f64;
        let rate = self.bytes_per_sec as f64;
        let wait = {
            let mut guard = self.state.lock().unwrap();
            let now = Instant::now();
            let dt = now.duration_since(guard.1).as_secs_f64();
            guard.1 = now;
            guard.0 = (guard.0 + dt * rate).min(rate);
            guard.0 -= need;
            if guard.0 < 0.0 {
                Duration::from_secs_f64((-guard.0) / rate)
            } else {
                Duration::ZERO
            }
        };
        if !wait.is_zero() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return false,
                _ = tokio::time::sleep(wait) => {}
            }
        }
        !cancel.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_fingerprint_is_deterministic_and_sensitive_to_head_mid_tail_size() {
        let a = compute_fast_fingerprint(10, b"0123456789", &[], &[]);
        let b = compute_fast_fingerprint(10, b"0123456789", &[], &[]);
        let c = compute_fast_fingerprint(10, b"0123456788", &[], &[]);
        let d = compute_fast_fingerprint(11, b"0123456789", &[], &[]);
        assert_eq!(a, b);
        assert!(a.starts_with("fp1:"));
        assert_eq!(a.len(), 68);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }

    #[test]
    fn range_tracker_merges_segments_and_computes_missing_ranges() {
        let t0 = Instant::now();
        let mut tracker = RangeTracker::new(1000, &[(0, 200), (150, 300)]);
        assert_eq!(tracker.resumed_bytes(), 300);
        assert_eq!(missing_ranges(&tracker.completed_ranges(), 1000), vec![(300, 1000)]);

        tracker.mark_done(300, 500, "usb", t0);
        tracker.mark_done(500, 700, "usb", t0);
        tracker.mark_done(700, 900, "lan", t0);
        tracker.mark_active(900, 1000, "lan");

        let segs = tracker.merged_segments();
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0], FileSegment { start: 0, end: 300, transport: "resumed".into(), state: FileSegmentState::Resumed });
        assert_eq!(segs[1], FileSegment { start: 300, end: 700, transport: "usb".into(), state: FileSegmentState::Done });
        assert_eq!(segs[2], FileSegment { start: 700, end: 900, transport: "lan".into(), state: FileSegmentState::Done });
        assert_eq!(segs[3], FileSegment { start: 900, end: 1000, transport: "lan".into(), state: FileSegmentState::Active });
    }

    #[test]
    fn range_tracker_coalesces_1000_contiguous_chunks_to_one_segment() {
        let t0 = Instant::now();
        let chunk = 64 * 1024u64;
        let total = 1000 * chunk;
        let mut tracker = RangeTracker::new(total, &[]);

        for i in 0..1000u64 {
            let start = i * chunk;
            let added = tracker.mark_done(start, start + chunk, "usb", t0);
            assert_eq!(added, chunk);
        }

        assert_eq!(tracker.done.len(), 1);
        assert_eq!(tracker.total_completed_bytes(), total);
        assert_eq!(tracker.completed_ranges(), vec![(0, total)]);
        let segs = tracker.merged_segments();
        assert_eq!(segs.len(), 1);
        assert_eq!(
            segs[0],
            FileSegment {
                start: 0,
                end: total,
                transport: "usb".into(),
                state: FileSegmentState::Done,
            }
        );

        // Duplicate/takeover re-completion returns 0 and preserves coalesced state.
        assert_eq!(tracker.mark_done(500 * chunk, 501 * chunk, "lan", t0), 0);
        assert_eq!(tracker.done.len(), 1);
        assert_eq!(tracker.total_completed_bytes(), total);
    }

    #[test]
    fn range_tracker_coalesces_out_of_order_and_hides_covered_active() {
        let t0 = Instant::now();
        let mut tracker = RangeTracker::new(1000, &[]);
        tracker.mark_active(400, 600, "lan");
        assert_eq!(tracker.mark_done(0, 400, "usb", t0), 400);
        assert_eq!(tracker.mark_done(600, 1000, "usb", t0), 400);
        assert_eq!(tracker.done.len(), 2);

        // Bridging interval merges both left and right into a single segment.
        assert_eq!(tracker.mark_done(400, 600, "usb", t0), 200);
        assert_eq!(tracker.done.len(), 1);
        assert_eq!(tracker.total_completed_bytes(), 1000);

        // Active takeover on "lan" for [400, 600) is fully covered by coalesced [0, 1000).
        let segs = tracker.merged_segments();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[0].end, 1000);
        assert_eq!(segs[0].state, FileSegmentState::Done);
    }

    #[test]
    fn failed_worker_returns_every_unacknowledged_block_at_its_original_size() {
        let now = Instant::now();
        let chunk = 64 * 1024u32;
        let mut q = MultipathJobQueue::new(&[(0, 4 * u64::from(chunk))], 4 * chunk);
        let first = q.next_block_with_limit("lan", 2, now, 2 * chunk);
        let second = q.next_block_with_limit("lan", 2, now, chunk);
        q.return_inflight("lan");
        for expected in [first, second] {
            let job = q.next_block_with_limit("usb", 1, now, chunk);
            assert_eq!(job, expected);
            let NextBlock::Block { offset, len, .. } = job else { panic!("missing retry") };
            q.mark_done(offset, len, "usb", Duration::from_millis(10));
        }
        let NextBlock::Block { offset, len, .. } = q.next_block_with_limit("usb", 1, now, chunk)
            else { panic!("missing tail") };
        assert_eq!(offset, 3 * u64::from(chunk));
        assert_eq!(len, chunk);
        q.mark_done(offset, len, "usb", Duration::from_millis(10));
        assert!(q.is_finished());
    }

    #[test]
    fn receiver_window_counts_retried_blocks_once_and_includes_resumed_bytes() {
        let now = Instant::now();
        let size = 64 * 1024;
        let mut jobs = MultipathJobQueue::new(&[(size, size * 4)], size as u32);
        jobs.set_receiver_window(size, size);
        let block = jobs.next_block("usb", 1, now);
        assert!(matches!(block, NextBlock::Block { offset, .. } if offset == size));
        assert!(matches!(jobs.next_block("usb", 1, now), NextBlock::Wait(_)));
        jobs.return_inflight("usb");
        assert_eq!(jobs.next_block("lan", 1, now), block);
        jobs.mark_done(size, size as u32, "lan", Duration::from_millis(1));
        assert!(matches!(jobs.next_block("lan", 1, now), NextBlock::Wait(_)));
        assert_eq!(jobs.receiver_progress(size * 3), None);
        assert_eq!(jobs.receiver_progress(size * 2), Some(true));
        assert_eq!(jobs.receiver_progress(size), Some(false));
        assert!(matches!(jobs.next_block("lan", 1, now), NextBlock::Block { offset, .. } if offset == size * 2));
    }

    #[test]
    fn job_queue_supports_tail_takeover_and_wait() {
        let t0 = Instant::now();
        let mut q = MultipathJobQueue::new(&[(0, 128 * 1024)], 64 * 1024);
        assert_eq!(
            q.next_block("usb", 2, t0),
            NextBlock::Block {
                offset: 0,
                len: 64 * 1024,
                takeover: false,
            }
        );
        assert_eq!(
            q.next_block("lan", 2, t0),
            NextBlock::Block {
                offset: 64 * 1024,
                len: 64 * 1024,
                takeover: false,
            }
        );

        // USB finishes quickly in 20ms; before 400ms takeover threshold, USB waits (not Done).
        assert!(q.mark_done(0, 64 * 1024, "usb", Duration::from_millis(20)));
        assert_eq!(
            q.next_block("usb", 2, t0 + Duration::from_millis(50)),
            NextBlock::Wait(Duration::from_millis(50))
        );
        assert_eq!(
            q.next_block("usb", 2, t0 + Duration::from_millis(380)),
            NextBlock::Wait(Duration::from_millis(20))
        );

        // Once threshold (400ms) elapses, USB steals LAN's block.
        assert_eq!(
            q.next_block("usb", 2, t0 + Duration::from_millis(500)),
            NextBlock::Block {
                offset: 64 * 1024,
                len: 64 * 1024,
                takeover: true,
            }
        );
        assert!(q.mark_done(64 * 1024, 64 * 1024, "usb", Duration::from_millis(20)));
        // Late completion from LAN is idempotent (returns false).
        assert!(!q.mark_done(64 * 1024, 64 * 1024, "lan", Duration::from_millis(600)));
        assert!(q.is_finished());
        assert_eq!(q.next_block("usb", 2, t0 + Duration::from_millis(620)), NextBlock::Done);
    }

    #[test]
    fn new_disk_credit_clears_the_stall_before_another_block_is_assigned() {
        let now = Instant::now();
        let mut jobs = MultipathJobQueue::new(&[(100, 200)], 16384);
        jobs.set_receiver_window(4, 100);
        assert!(matches!(jobs.next_block_with_limit("usb", 1, now, 3), NextBlock::Block { len: 3, .. }));
        assert!(jobs.should_poll_receiver());
        assert!(!jobs.waiting_for_receiver());
        assert!(matches!(jobs.next_block("usb", 1, now), NextBlock::Block { len: 1, .. }));
        assert!(jobs.waiting_for_receiver());
        assert_eq!(jobs.receiver_progress(103), Some(true));
        assert!(!jobs.waiting_for_receiver());
        assert!(matches!(jobs.next_block("lan", 1, now), NextBlock::Block { offset: 104, .. }));
    }

    #[test]
    fn gain_protection_switches_to_the_new_fastest_path_when_acks_reverse() {
        let t0 = Instant::now();
        let mut queue = MultipathJobQueue::new(&[(0, 32 * 1024 * 1024)], 8 * 1024 * 1024);
        let take = |q: &mut MultipathJobQueue, group, limit| {
            let NextBlock::Block { offset, len, .. } = q.next_block_with_limit(group, 2, t0, limit) else {
                panic!("expected work before the warmup finished");
            };
            (offset, len)
        };
        for _ in 0..2 {
            for (group, limit) in [("lan", 4096), ("usb", 65536)] {
                let (offset, len) = take(&mut queue, group, limit);
                queue.mark_done(offset, len, group, Duration::from_millis(10));
            }
        }
        let (offset, len) = take(&mut queue, "lan", 8 * 1024 * 1024);
        let now = t0 + Duration::from_secs(4);
        assert_eq!(queue.next_block("lan", 2, now), NextBlock::Wait(Duration::from_millis(100)));
        queue.mark_done(offset, len, "lan", Duration::from_millis(10));
        assert_eq!(queue.next_block("usb", 2, now), NextBlock::Wait(Duration::from_millis(100)));
        assert!(matches!(queue.next_block("lan", 2, now), NextBlock::Block { .. }));
    }

    #[test]
    fn job_queue_gain_protection_waits_and_auto_unpauses_on_failover() {
        let t0 = Instant::now();
        let block = 64 * 1024u32;
        let mut q = MultipathJobQueue::new(&[(0, 40 * block as u64)], block);

        // Simulate 3s+ warmup where USB is >10x faster than LAN.
        for i in 0..20u64 {
            let NextBlock::Block { offset, len, .. } =
                q.next_block("usb", 2, t0 + Duration::from_millis(i * 150))
            else {
                panic!("expected usb block");
            };
            q.mark_done(offset, len, "usb", Duration::from_millis(10));
        }
        for i in 0..2u64 {
            let NextBlock::Block { offset, len, .. } =
                q.next_block("lan", 2, t0 + Duration::from_millis(i * 1500))
            else {
                panic!("expected lan block");
            };
            q.mark_done(offset, len, "lan", Duration::from_millis(500));
        }

        // After warmup (4s), LAN is <15% of USB -> paused with Wait(100ms), NOT Done.
        let t_warm = t0 + Duration::from_secs(4);
        assert_eq!(
            q.next_block("lan", 2, t_warm),
            NextBlock::Wait(Duration::from_millis(100))
        );

        // USB takes a block and then disconnects -> return_inflight clears paused_groups.
        let NextBlock::Block { offset: usb_off, .. } = q.next_block("usb", 2, t_warm) else {
            panic!("expected usb block");
        };
        q.return_inflight("usb");

        // Surviving LAN worker immediately resumes and gets USB's returned block!
        assert_eq!(
            q.next_block("lan", 1, t_warm + Duration::from_millis(100)),
            NextBlock::Block {
                offset: usb_off,
                len: block,
                takeover: false,
            }
        );
    }

    #[test]
    fn resume_checkpoint_writes_version_and_0600_and_loads_legacy_without_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (part_path, meta_path) =
            checkpoint_paths(dir.path(), "peer-a", "files", "big.bin", "fp1:abc", 1024);
        std::fs::write(&part_path, vec![0u8; 512]).expect("write part");

        save_resume_checkpoint(
            &meta_path,
            "peer-a",
            "files",
            "fp1:abc",
            1024,
            &[(0, 512)],
        )
        .expect("save checkpoint");

        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&meta_path).expect("read meta"))
                .expect("valid json");
        assert_eq!(raw["version"], 1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&meta_path)
                .expect("meta stat")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = load_resume_checkpoint(
            dir.path(),
            "peer-a",
            "files",
            "big.bin",
            "fp1:abc",
            1024,
        )
        .expect("load v1 checkpoint");
        assert_eq!(loaded.2, vec![(0, 512)]);

        // Legacy checkpoint without "version" field must still load cleanly.
        let legacy = serde_json::json!({
            "src": "peer-a",
            "channel": "files",
            "fingerprint": "fp1:abc",
            "size": 1024,
            "completed_ranges": [[0, 256]],
            "updated_at_ms": now_epoch_ms(),
        });
        std::fs::write(&meta_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let loaded_legacy = load_resume_checkpoint(
            dir.path(),
            "peer-a",
            "files",
            "big.bin",
            "fp1:abc",
            1024,
        )
        .expect("load legacy checkpoint");
        assert_eq!(loaded_legacy.2, vec![(0, 256)]);

        // Future unsupported version must be ignored safely.
        let future = serde_json::json!({
            "version": 99,
            "src": "peer-a",
            "channel": "files",
            "fingerprint": "fp1:abc",
            "size": 1024,
            "completed_ranges": [[0, 256]],
            "updated_at_ms": now_epoch_ms(),
        });
        std::fs::write(&meta_path, serde_json::to_vec(&future).unwrap()).unwrap();
        assert!(
            load_resume_checkpoint(dir.path(), "peer-a", "files", "big.bin", "fp1:abc", 1024)
                .is_none()
        );
    }
    #[test]
    fn cleanup_only_scans_the_owned_directory_even_if_destination_names_collide() {
        let dir = tempfile::tempdir().unwrap();
        let occupied = dir.path().join(".connekt-file-state");
        std::fs::create_dir(&occupied).unwrap();
        let name = ".connekt-resume-0123456789abcdef01234567.part";
        std::fs::write(dir.path().join(name), b"application data").unwrap();
        std::fs::write(occupied.join(name), b"application data").unwrap();
        let owned = resume_directory(dir.path()).unwrap();
        assert_ne!(owned, occupied);
        assert_eq!(owned, resume_directory(dir.path()).unwrap());
        std::fs::write(owned.join(name), b"partial").unwrap();
        std::thread::sleep(Duration::from_millis(5));
        cleanup_expired_checkpoints(&owned, Duration::ZERO);
        assert!(!owned.join(name).exists());
        assert_eq!(
            std::fs::read(dir.path().join(name)).unwrap(),
            b"application data"
        );
        assert_eq!(
            std::fs::read(occupied.join(name)).unwrap(),
            b"application data"
        );
    }
}
