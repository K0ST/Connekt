use crate::connection::{ConnectionPolicy, PathInfo, TransportPath, CAP_CONNECTION_POLICY};
use crate::error::{ConnektError, ErrorCode, Result};
use crate::multipath::{
    connection_group, decode_pong_rtt_ms, encode_ping_probe, frame_domain, physical_group,
    LinkScheduler, MultipathReliableState,
};
use crate::pairing::{
    IncomingPairingRequest, PairingCodeInfo, PairingCodeOptions, PairingConfig, PairingMethod,
    PairingMode, PairingRequestSubscription,
};
use crate::protocol::{
    AppHeader, Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader,
    RouteHeader, TransportKind, CAP_MULTIPATH_V1, CAP_PARALLEL_LINKS, CAP_RELIABLE_FAILOVER,
    DEFAULT_MAX_PAYLOAD_LEN, FLAG_IS_ERROR, PEER_BROADCAST, PEER_PC,
};
use crate::registry::{
    is_high_priority_frame, link_channel_with_byte_limit, now_ms, LinkKey, LinkRx, LinkSet, LinkTx,
    PeerRegistry, RegisterOutcome, UnregisterOutcome, DEFAULT_BULK_QUEUE_CAPACITY,
    DEFAULT_BULK_QUEUE_MAX_BYTES, DEFAULT_HIGH_PRIORITY_BURST_LIMIT,
    DEFAULT_PRIORITY_PAYLOAD_THRESHOLD,
};
use crate::session::{
    frame_accounted_bytes, InboundReorderBuffer, OutboundReplayBuffer, ReceivedFrame,
    ACK_FLUSH_INTERVAL, DEFAULT_ACK_STALL_TIMEOUT, DEFAULT_REPLAY_MAX_BYTES,
    DEFAULT_SESSION_RESUME_TIMEOUT,
};
use crate::stream::{
    build_chunk_frame, build_close_frame, DownstreamRemoveResult, DownstreamTarget,
    InboundAbortState, InboundStream, OutboundCloseState, OutboundStream, StreamHandler,
    StreamItem, StreamMeta, StreamRelayItem, StreamRoute, StreamTable, UpstreamOwner,
    DEFAULT_MAX_ACTIVE_STREAMS, DEFAULT_STREAM_BUFFER_CHUNKS, DEFAULT_STREAM_CHUNK_SIZE,
};
use crate::transport::{
    bound_lan_ws_urls, AdbConfig, AdbTransport, FrameWriter, InboundConnection, LanWsConfig,
    LanWsTransport, Transport, UsbmuxConfig, UsbmuxTransport,
};
use bytes::Bytes;
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex, Notify, OwnedSemaphorePermit, RwLock, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const RELAY_POLICY_MISMATCH: &str =
    "POLICY_MISMATCH: both Clients must allow the same connection types";
const HUB_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Maximum echoed payload length for `PING` -> `PONG` heartbeats to prevent amplification/OOM.
const MAX_PING_PAYLOAD_BYTES: usize = 256;
/// Maximum distinct physical pipe IDs tracked in a session's coalesced pending `PONG` map.
const MAX_PENDING_PONG_ENTRIES: usize = 16;
/// Maximum total unread payload bytes retained in `events_tx` broadcast ring (32 MiB) so a slow
/// or abandoned `subscribe_events()` listener cannot pin gigabytes of `Bytes` payloads in RAM.
const MAX_EVENT_BROADCAST_BYTES: usize = 32 * 1024 * 1024;

/// Generates a unique per-instance Hub identifier (`hub-<32 lowercase hex chars>`, 128-bit entropy)
/// advertised in `HELLO_ACK.hub_id` so multi-link clients distinguish distinct Hub instances.
fn generate_hub_id() -> String {
    let mut bytes = [0u8; 16];
    if fill_os_random(&mut bytes).is_err() {
        static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);
        let c = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id() as u64;
        let ts = now_ms();
        bytes[..8].copy_from_slice(&(ts ^ pid.rotate_left(17)).to_be_bytes());
        bytes[8..].copy_from_slice(&(c.wrapping_mul(0x9E37_79B9_7F4A_7C15)).to_be_bytes());
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(4 + bytes.len() * 2);
    out.push_str("hub-");
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(unix)]
pub(crate) fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::Read;
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(buf)
}

#[cfg(windows)]
pub(crate) fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut core::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            core::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status >= 0 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "BCryptGenRandom failed: 0x{:08x}",
            status as u32
        )))
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn fill_os_random(_buf: &mut [u8]) -> std::io::Result<()> {
    Err(std::io::Error::other("unsupported platform RNG"))
}

#[inline]
fn validate_payload_len(payload: &Bytes) -> Result<()> {
    if payload.len() > DEFAULT_MAX_PAYLOAD_LEN {
        return Err(ConnektError::InvalidArgument(format!(
            "payload length {} exceeds max frame payload limit {}",
            payload.len(),
            DEFAULT_MAX_PAYLOAD_LEN
        )));
    }
    Ok(())
}

#[inline]
fn is_valid_outbound_frame(frame: &Frame) -> bool {
    frame.header.len() <= u16::MAX as usize && frame.payload.len() <= DEFAULT_MAX_PAYLOAD_LEN
}

/// Builds a sanitized `PONG` control frame echoing at most `MAX_PING_PAYLOAD_BYTES` of payload
/// with clean flags/seq/header (never amplifying huge payloads or copying session flags).
fn build_pong_frame(ping: &Frame) -> Frame {
    let payload = if ping.payload.len() <= MAX_PING_PAYLOAD_BYTES {
        ping.payload.clone()
    } else {
        Bytes::new()
    };
    Frame {
        payload,
        ..Frame::new(FrameType::Pong)
    }
}

/// Configuration for [`ConnektHub`].
#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Maximum time allowed for a newly accepted connection to send its `HELLO` frame.
    pub handshake_timeout: Duration,
    /// Heartbeat interval advertised to clients in `HELLO_ACK`.
    pub heartbeat_interval: Duration,
    /// Idle timeout after which a silent connection is closed.
    pub idle_timeout: Duration,
    /// Timeout for a single outbound frame write before treating the physical link as stalled.
    pub write_timeout: Duration,
    /// Timeout for forwarded `Peer -> Peer` requests before cleaning up pending entries.
    pub forward_request_timeout: Duration,
    /// Capacity of per-link high-priority outbound frame queue (control, RPC, small DATA).
    pub outbound_queue_capacity: usize,
    /// Capacity of per-link bulk outbound frame queue (`STREAM_*` and large DATA/RPC payloads).
    pub bulk_queue_capacity: usize,
    /// Maximum total queued bytes in per-link bulk outbound queue (default 4 MiB).
    pub bulk_queue_max_bytes: usize,
    /// Maximum payload bytes for `DATA`/`REQ`/`RESP` to use the high-priority lane (default 16 KiB).
    pub priority_payload_threshold: usize,
    /// Max consecutive high-priority frames sent before yielding 1 slot to waiting bulk traffic.
    pub high_priority_burst_limit: usize,
    /// Max wait on a full queue for messages and stream operations. Requests use their own deadline.
    pub slow_consumer_timeout: Duration,
    /// Capacity of the [`HubEvent`] broadcast channel.
    pub event_channel_capacity: usize,
    /// Maximum payload bytes per `STREAM_CHUNK` frame (default 64 KiB).
    pub stream_chunk_size: usize,
    /// Per-stream inbound bounded channel capacity in chunks (default 32).
    pub stream_buffer_chunks: usize,
    /// Maximum concurrent active streams allowed on this hub (default 64).
    pub max_active_streams: usize,
    /// Maximum unacknowledged bytes retained per reliable peer session for zero-loss failover (default 4 MiB).
    pub replay_max_bytes: usize,
    /// Grace window to keep a reliable session and its active streams alive after its last physical link closes (default 10s).
    pub session_resume_timeout: Duration,
    /// ACK progress interval (default 800 ms). Multipath probes the last link once before recovery.
    pub ack_stall_timeout: Duration,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(5),
            heartbeat_interval: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(10),
            forward_request_timeout: Duration::from_secs(30),
            outbound_queue_capacity: 256,
            bulk_queue_capacity: DEFAULT_BULK_QUEUE_CAPACITY,
            bulk_queue_max_bytes: DEFAULT_BULK_QUEUE_MAX_BYTES,
            priority_payload_threshold: DEFAULT_PRIORITY_PAYLOAD_THRESHOLD,
            high_priority_burst_limit: DEFAULT_HIGH_PRIORITY_BURST_LIMIT,
            slow_consumer_timeout: Duration::from_secs(10),
            event_channel_capacity: 512,
            stream_chunk_size: DEFAULT_STREAM_CHUNK_SIZE,
            stream_buffer_chunks: DEFAULT_STREAM_BUFFER_CHUNKS,
            max_active_streams: DEFAULT_MAX_ACTIVE_STREAMS,
            replay_max_bytes: DEFAULT_REPLAY_MAX_BYTES,
            session_resume_timeout: DEFAULT_SESSION_RESUME_TIMEOUT,
            ack_stall_timeout: DEFAULT_ACK_STALL_TIMEOUT,
        }
    }
}

/// A unidirectional data message received by the PC Hub.
#[derive(Debug, Clone)]
pub struct IncomingMessage {
    pub src: String,
    pub dst: String,
    pub channel: String,
    pub payload: Bytes,
    pub ts_ms: u64,
}

/// An incoming `REQ` frame addressed to `"pc"`.
#[derive(Debug, Clone)]
pub struct IncomingRequest {
    pub req_id: u32,
    pub src: String,
    pub channel: String,
    pub payload: Bytes,
    pub ts_ms: u64,
}

/// Frame category for lightweight hub traffic telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficKind {
    Data,
    Req,
    Resp,
    Stream,
}

/// Zero-allocation routing destination(s) for unidirectional [`ConnektHub::send_to`].
#[derive(Debug, Clone)]
pub enum Targets<'a> {
    /// Single `peer_id` or `PEER_BROADCAST` (`"*"`). Zero heap allocation.
    One(&'a str),
    /// Owned single `peer_id`.
    OneOwned(String),
    /// Borrowed slice of `peer_id` references (`&[&str]`, `&[&str; N]`). Zero heap allocation.
    ManyRef(&'a [&'a str]),
    /// Owned small vector of borrowed `peer_id` references (e.g. `[&str; N]`).
    ManyBorrowed(Vec<&'a str>),
    /// Borrowed slice of `String` peer IDs (`&[String]`, `&Vec<String>`). Zero heap allocation.
    ManyStrings(&'a [String]),
    /// Owned `Vec<String>` peer IDs.
    ManyOwned(Vec<String>),
}

/// Converts a single target or a collection of targets into [`Targets`] for [`ConnektHub::send_to`].
pub trait IntoTargets<'a> {
    fn into_targets(self) -> Targets<'a>;
}

impl<'a> IntoTargets<'a> for Targets<'a> {
    fn into_targets(self) -> Targets<'a> {
        self
    }
}

impl<'a> IntoTargets<'a> for &'a str {
    fn into_targets(self) -> Targets<'a> {
        Targets::One(self)
    }
}

impl<'a> IntoTargets<'a> for &'a String {
    fn into_targets(self) -> Targets<'a> {
        Targets::One(self.as_str())
    }
}

impl<'a> IntoTargets<'a> for String {
    fn into_targets(self) -> Targets<'a> {
        Targets::OneOwned(self)
    }
}

impl<'a> IntoTargets<'a> for &'a [&'a str] {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyRef(self)
    }
}

impl<'a, const N: usize> IntoTargets<'a> for &'a [&'a str; N] {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyRef(self.as_slice())
    }
}

impl<'a, const N: usize> IntoTargets<'a> for [&'a str; N] {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyBorrowed(self.into_iter().collect())
    }
}

impl<'a> IntoTargets<'a> for &'a [String] {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyStrings(self)
    }
}

impl<'a> IntoTargets<'a> for &'a Vec<String> {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyStrings(self.as_slice())
    }
}

impl<'a> IntoTargets<'a> for Vec<String> {
    fn into_targets(self) -> Targets<'a> {
        Targets::ManyOwned(self)
    }
}

/// Payload-free routing telemetry event emitted whenever a frame flows through [`ConnektHub`].
#[derive(Debug, Clone)]
pub struct TrafficEvent {
    pub kind: TrafficKind,
    pub src: String,
    pub dst: String,
    pub dsts: Vec<String>,
    pub channel: String,
    pub bytes: usize,
    pub ok: bool,
    pub transport: Option<TransportKind>,
    pub ts_ms: u64,
}

/// Real-time events emitted by [`ConnektHub`] (consumed by Rust callers and the Control API).
#[derive(Debug, Clone)]
pub enum HubEvent {
    PeerOnline(PeerInfo),
    PeerUpdated(PeerInfo),
    PeerOffline { peer_id: String },
    Message(IncomingMessage),
    Request(IncomingRequest),
    Traffic(TrafficEvent),
}

pub type MessageHandler = Arc<dyn Fn(IncomingMessage) + Send + Sync + 'static>;

// Each channel drains in arrival order on the blocking pool. Bounded queues
// and a shared byte budget bound retained DATA. Reject excess local callback
// deliveries explicitly so control traffic can continue on the same connection.
struct MessageJob {
    handlers: Arc<Vec<MessageHandler>>,
    message: IncomingMessage,
    _budget: OwnedSemaphorePermit,
}

#[derive(Clone)]
struct MessageLane {
    handlers: Arc<Vec<MessageHandler>>,
    tx: mpsc::Sender<MessageJob>,
    rejections: Arc<AtomicU64>,
}

impl MessageLane {
    fn new() -> Self {
        let (tx, mut rx) = mpsc::channel::<MessageJob>(64);
        tokio::spawn(async move {
            loop {
                let mut batch = Vec::new();
                if rx.recv_many(&mut batch, 32).await == 0 {
                    return;
                }
                let _ = tokio::task::spawn_blocking(move || {
                    for job in batch {
                        for handler in job.handlers.iter() {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    handler(job.message.clone());
                                }));
                            if result.is_err() {
                                warn!(channel = %job.message.channel, "message handler panicked");
                            }
                        }
                    }
                })
                .await;
            }
        });
        Self {
            handlers: Arc::default(),
            rejections: Arc::default(),
            tx,
        }
    }
}

pub type BoxRequestFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static>>;
pub type RequestHandler = Arc<dyn Fn(IncomingRequest) -> BoxRequestFuture + Send + Sync + 'static>;

/// Session-bound response target ensuring late responses (from async `on_request` handlers,
/// external `reply_to_request`, or forwarded P2P replies) are delivered ONLY to the exact
/// originating peer session (supporting same-session failover, forbidding cross-session leakage).
#[derive(Clone)]
enum ReplyTarget {
    Reliable {
        peer_id: String,
        session: Arc<ReliablePeerSession>,
    },
    Legacy {
        peer_id: String,
        peer_epoch: u64,
        link_id: u64,
    },
}

impl ReplyTarget {
    fn same_origin(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Reliable { session: a, .. }, Self::Reliable { session: b, .. }) => {
                Arc::ptr_eq(a, b)
            }
            (Self::Legacy { link_id: a, .. }, Self::Legacy { link_id: b, .. }) => a == b,
            _ => false,
        }
    }

    fn peer_id(&self) -> &str {
        match self {
            Self::Reliable { peer_id, .. } | Self::Legacy { peer_id, .. } => peer_id,
        }
    }
}

const MAX_INBOUND_RPC_PER_PEER: usize = 64;
const MAX_INBOUND_RPC: usize = 256;

struct InboundCall {
    target: ReplyTarget,
    replied: AtomicBool,
    cancel: CancellationToken,
}

impl InboundCall {
    fn claim(&self) -> bool {
        !self.cancel.is_cancelled() && !self.replied.swap(true, Ordering::AcqRel)
    }
}

// Retain the entry through the reply write. A later session may reuse its key.
struct InboundPcReqGuard {
    inner: Arc<HubInner>,
    key: (String, u32),
    call: Arc<InboundCall>,
}

impl Drop for InboundPcReqGuard {
    fn drop(&mut self) {
        let mut map = self.inner.inbound_pc_reqs.lock().unwrap();
        if map
            .get(&self.key)
            .is_some_and(|current| Arc::ptr_eq(current, &self.call))
        {
            map.remove(&self.key);
        }
    }
}

#[derive(Default)]
struct CloseDeliverySummary {
    succeeded: usize,
    timed_out: usize,
    closed: usize,
}

struct PcPending {
    dst_peer_id: String,
    responder: LinkTx,
    deadline: tokio::time::Instant,
    tx: oneshot::Sender<Result<Bytes>>,
}

struct ForwardPending {
    // A peer id can be reused by another session with different limits.
    responder: Option<LinkTx>,
    file_offer: Option<crate::file::admission::Slot>,
    orig_src: String,
    orig_reply_target: ReplyTarget,
    dst_peer_id: String,
    orig_req_id: u32,
    channel: String,
    deadline: tokio::time::Instant,
    timeout_abort: Option<tokio::task::AbortHandle>,
}

impl Drop for ForwardPending {
    fn drop(&mut self) {
        if let Some(handle) = self.timeout_abort.take() {
            handle.abort();
        }
    }
}

struct QueuedForwardReq {
    hub_req_id: u32,
    orig_reply_target: ReplyTarget,
    orig_req_id: u32,
    channel: String,
}

struct QueuedForward {
    // Never resolve queued data or requests to a replacement session whose
    // allow list may differ. Reliable failover keeps the same sender.
    original_sender: LinkTx,
    frame: Frame,
    bytes: usize,
    enqueued_at: tokio::time::Instant,
    req_context: Option<QueuedForwardReq>,
    dst_reply_target: Option<ReplyTarget>,
}

#[derive(Default)]
struct LaneBacklog {
    queue: VecDeque<QueuedForward>,
    worker_running: bool,
}

#[derive(Default)]
struct PeerBacklogState {
    high: LaneBacklog,
    bulk: LaneBacklog,
    queued_frames: usize,
    queued_bytes: usize,
}

struct PeerForwardBacklog {
    dst_peer_id: String,
    max_frames: usize,
    max_bytes: usize,
    state: StdMutex<PeerBacklogState>,
    cancel: CancellationToken,
}

enum ForwardEnqueueResult {
    Sent,
    Queued,
    Offline,
    BacklogFull,
}

struct PhysicalPipe {
    link_id: u64,
    group: String,
    transport: TransportKind,
    /// Shared per-pipe writer mutex strictly serializing active traffic and isolated standby PONGs
    /// on the same physical link without letting a stalled standby link block healthy active links.
    writer: Arc<Mutex<Option<Box<dyn FrameWriter>>>>,
    standby_pong_pending: Arc<StdMutex<Option<Frame>>>,
    standby_pong_running: Arc<AtomicBool>,
    queued_bytes: Arc<AtomicU64>,
    cancel: CancellationToken,
    disconnect: CancellationToken,
}

pub(crate) struct FileStreamAcks {
    controller: Arc<MultipathController>,
    domain: u32,
}

impl FileStreamAcks {
    pub(crate) fn received_seq(&self) -> u64 {
        self.controller.state.lock().unwrap().stream_acked_seq(self.domain)
    }
}

struct MultipathController {
    state: StdMutex<MultipathReliableState>,
    scheduler: StdMutex<LinkScheduler>,
    ping_origin: Instant,
}

enum PipeCommand {
    Attach {
        key: LinkKey,
        pipe: PhysicalPipe,
        remote_last_rx_seq: u64,
        remote_stream_rx_seqs: BTreeMap<u32, u64>,
        session_resumed: bool,
    },
    Detach {
        link_id: u64,
    },
}

struct ReliablePeerSession {
    high_priority_burst_limit: usize,
    peer_id: String,
    policy: SessionPolicy,
    parallel_links: bool,
    session_id: String,
    session_epoch: u64,
    /// Becomes `true` once any USB transport (`adb`, `aoa`, or `usbmux`) authenticates into this session,
    /// extending USB trust protection across temporary offline grace windows and Wi-Fi failover
    /// until the session expires (`PeerOffline`).
    usb_authenticated: AtomicBool,
    tx: LinkTx,
    replay: StdMutex<OutboundReplayBuffer>,
    inbound: StdMutex<InboundReorderBuffer>,
    multipath: Option<Arc<MultipathController>>,
    /// Serializes `on_frame` + `handle_inbound_frame` across concurrent physical pipe readers
    /// (e.g. overlapping USB + LAN switchback) so ordered frames are never dispatched out of order.
    inbound_dispatch: Mutex<()>,
    stream_dispatch: StdMutex<HashMap<u32, std::sync::Weak<Mutex<()>>>>,
    pipe_cmd_tx: mpsc::UnboundedSender<PipeCommand>,
    /// Coalesced per-pipe pending `PONG` replies in FIFO round-robin order (at most 1 pending
    /// `PONG` per `link_id`, capped at `MAX_PENDING_PONG_ENTRIES`) so heartbeat bursts never grow
    /// unbounded, starve business traffic, or starve sibling pipes.
    pending_pongs: StdMutex<VecDeque<(u64, Frame)>>,
    wake_notify: Arc<Notify>,
    /// Notified whenever an inbound `ACK` frees >= 1 frame so mid-write stall timers re-check progress.
    ack_progress_notify: Arc<Notify>,
    immediate_ack_needed: AtomicBool,
    active_pipes: AtomicUsize,
    session_cancel: CancellationToken,
    grace_cancel: StdMutex<Option<CancellationToken>>,
}

impl ReliablePeerSession {
    fn cancel_grace_timer(&self) {
        if let Some(tok) = self.grace_cancel.lock().unwrap().take() {
            tok.cancel();
        }
    }

    fn arm_grace_timer(&self) -> CancellationToken {
        let mut guard = self.grace_cancel.lock().unwrap();
        if let Some(old) = guard.take() {
            old.cancel();
        }
        let next = CancellationToken::new();
        *guard = Some(next.clone());
        next
    }

    fn queue_pong(&self, link_id: u64, pong: Frame) {
        let mut queue = self.pending_pongs.lock().unwrap();
        if let Some((_, existing)) = queue.iter_mut().find(|(id, _)| *id == link_id) {
            *existing = pong;
        } else if queue.len() < MAX_PENDING_PONG_ENTRIES {
            queue.push_back((link_id, pong));
        }
    }

    fn pop_one_pong(&self) -> Option<(u64, Frame)> {
        self.pending_pongs.lock().unwrap().pop_front()
    }

    fn has_pending_pongs(&self) -> bool {
        !self.pending_pongs.lock().unwrap().is_empty()
    }

    fn remove_pong(&self, link_id: u64) {
        self.pending_pongs
            .lock()
            .unwrap()
            .retain(|(id, _)| *id != link_id);
    }

    fn clear_pongs(&self) {
        self.pending_pongs.lock().unwrap().clear();
    }
}

/// Returns `true` when `peer_id` is currently protected by USB transport trust:
/// either an active USB (`adb`, `aoa`, or `usbmux`) link is connected, OR the live reliable session
/// (including while suspended in its offline resume grace window or failed over to Wi-Fi)
/// was authenticated over USB.
fn is_usb_protected(
    sessions: &HashMap<String, Arc<ReliablePeerSession>>,
    reg: &PeerRegistry,
    peer_id: &str,
) -> bool {
    if reg.has_active_usb_link(peer_id) {
        return true;
    }
    sessions.get(peer_id).is_some_and(|s| {
        !s.session_cancel.is_cancelled() && s.usb_authenticated.load(Ordering::Acquire)
    })
}

// Serialize only the handshakes for one peer. No registry lock spans socket I/O.
struct PeerHandshake<'a> {
    hub: &'a HubInner,
    peer: &'a str,
    gate: Arc<Mutex<()>>,
}

impl Drop for PeerHandshake<'_> {
    fn drop(&mut self) {
        let mut gates = self.hub.handshakes.lock().unwrap();
        // The map and this handle are the last two owners, with no queued handshake.
        if Arc::strong_count(&self.gate) == 2 {
            gates.remove(self.peer);
        }
    }
}

// Each event is added and removed once, even when a subscriber falls far behind.
#[derive(Default)]
struct EventBudget {
    sizes: VecDeque<usize>,
    bytes: usize,
}

impl EventBudget {
    fn retain_latest(&mut self, count: usize) {
        while self.sizes.len() > count {
            self.bytes -= self.sizes.pop_front().unwrap();
        }
    }
}

pub(crate) struct HubInner {
    pairing: Option<Arc<crate::pairing::Pairing>>,
    pairing_mode: PairingMode,
    pairing_methods: Vec<PairingMethod>,
    adb_server: Option<String>,
    android_usb: Option<crate::AndroidUsbConfig>,
    connection: Option<ConnectionPolicy>,
    app_id: String,
    hub_id: String,
    config: HubConfig,
    started_at: Instant,
    transport_names: Vec<String>,
    lan_ws_endpoint: RwLock<Option<(std::net::SocketAddr, String)>>,
    registry: RwLock<PeerRegistry>,
    handshakes: StdMutex<HashMap<String, Arc<Mutex<()>>>>,
    peer_sessions: RwLock<HashMap<String, Arc<ReliablePeerSession>>>,
    forward_backlogs: StdMutex<HashMap<String, Arc<PeerForwardBacklog>>>,
    events_tx: broadcast::Sender<HubEvent>,
    event_budget: StdMutex<EventBudget>,
    message_handlers: RwLock<HashMap<String, MessageLane>>,
    handler_budget: Arc<Semaphore>,
    request_handlers: RwLock<HashMap<String, RequestHandler>>,
    fallback_request_handler: RwLock<Option<RequestHandler>>,
    stream_handlers: RwLock<HashMap<String, StreamHandler>>,
    fallback_stream_handler: RwLock<Option<StreamHandler>>,
    stream_table: RwLock<StreamTable>,
    file_admission: crate::file::admission::Admission,
    file_prepare_slots: Arc<Semaphore>,
    file_prepare_queue: Arc<Semaphore>,
    inboxes: StdMutex<HashMap<String, Arc<crate::file::Inbox>>>,
    pc_pending: StdMutex<HashMap<u32, PcPending>>,
    forward_pending: StdMutex<HashMap<u32, ForwardPending>>,
    /// Active peer -> PC inbound requests bound to their originating session (`ReplyTarget`)
    /// so `reply_to_request` and async handlers can never leak late responses into a newer session.
    inbound_pc_reqs: StdMutex<HashMap<(String, u32), Arc<InboundCall>>>,
    inbound_rpc_slots: Arc<Semaphore>,
    next_req_id: AtomicU32,
    next_stream_id: AtomicU32,
    next_link_id: AtomicU64,
    transport_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    shutdown: CancellationToken,
}

impl HubInner {
    async fn browser_urls(&self) -> Vec<String> {
        let endpoint = self.lan_ws_endpoint.read().await.clone();
        endpoint.map_or_else(Vec::new, |(addr, path)| bound_lan_ws_urls(addr, &path))
    }

    async fn mobile_lan_hints(&self) -> Vec<String> {
        if self.pairing_mode == PairingMode::Required {
            Vec::new()
        } else {
            self.browser_urls().await
        }
    }

    fn handshake_for<'a>(&'a self, peer: &'a str) -> PeerHandshake<'a> {
        let gate = self
            .handshakes
            .lock()
            .unwrap()
            .entry(peer.to_owned())
            .or_default()
            .clone();
        PeerHandshake {
            hub: self,
            peer,
            gate,
        }
    }

    fn alloc_req_id(&self) -> u32 {
        loop {
            let id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    /// Allocation and close dispatch share the same disjoint direction ranges.
    pub(crate) fn alloc_stream_id(&self) -> u32 {
        crate::protocol::hub_stream_id(self.next_stream_id.fetch_add(1, Ordering::Relaxed))
    }

    // Both directions commit the capacity check and all routing indexes together.
    // No STREAM_OPEN has been sent yet, so failures require no remote rollback.
    async fn register_stream(&self, src: &str, id: u32, route: StreamRoute) -> Result<()> {
        let mut table = self.stream_table.write().await;
        if route.file_slot.as_ref().is_some_and(|s| s.revoked()) {
            return Err(ConnektError::FileCancelled);
        }
        if table.active_count() >= self.config.max_active_streams {
            return Err(ConnektError::InvalidArgument(format!(
                "max active streams limit ({}) reached",
                self.config.max_active_streams
            )));
        }
        if table.has_stream_id_for_peer(src, id) {
            return Err(ConnektError::InvalidArgument(format!(
                "duplicate stream ID {id}"
            )));
        }
        table.insert_route(src.to_owned(), id, route);
        Ok(())
    }

    async fn alloc_stream_id_for_peer(&self, peer_id: &str) -> u32 {
        let table = self.stream_table.read().await;
        for _ in 0..1024 {
            let id = self.alloc_stream_id();
            if !table.has_stream_id_for_peer(peer_id, id) {
                return id;
            }
        }
        self.alloc_stream_id()
    }

    fn alloc_link_id(&self) -> u64 {
        self.next_link_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Returns `true` if an outbound `REQ` with `req_id` targeting `peer_id` is still active
    /// (not timed out, not cancelled, and not already completed).
    fn is_outbound_req_active(&self, peer_id: &str, req_id: u32) -> bool {
        let now = tokio::time::Instant::now();
        {
            let pc = self.pc_pending.lock().unwrap();
            if let Some(p) = pc.get(&req_id) {
                return p.dst_peer_id == peer_id && !p.tx.is_closed() && now < p.deadline;
            }
        }
        {
            let fwd = self.forward_pending.lock().unwrap();
            if let Some(p) = fwd.get(&req_id) {
                return p.dst_peer_id == peer_id && now < p.deadline;
            }
        }
        false
    }

    async fn enrich_peer_info(&self, info: &mut PeerInfo) {
        let now = Instant::now();
        let sessions = self.peer_sessions.read().await;
        if let Some(session) = sessions.get(&info.peer_id) {
            if let Some(mp) = &session.multipath {
                let paths = mp.scheduler.lock().unwrap().path_infos(now);
                if !paths.is_empty() {
                    info.connection.paths = paths;
                    return;
                }
            }
        }
        drop(sessions);
        if info.connection.paths.is_empty() && !info.transports.is_empty() {
            info.connection.paths = info
                .transports
                .iter()
                .map(|t| PathInfo {
                    transport: t.clone(),
                    group: physical_group(t).to_string(),
                    healthy: info.connection.status == "connected",
                    rtt_ms: None,
                    jitter_ms: None,
                    tx_bytes_per_sec: 0,
                    rx_bytes_per_sec: 0,
                    queued_bytes: 0,
                })
                .collect();
        }
    }

    fn enrich_peer_list_with_sessions(
        peers: &mut [PeerInfo],
        sessions: &HashMap<String, Arc<ReliablePeerSession>>,
    ) {
        let now = Instant::now();
        for info in peers.iter_mut() {
            if let Some(session) = sessions.get(&info.peer_id) {
                if let Some(mp) = &session.multipath {
                    let paths = mp.scheduler.lock().unwrap().path_infos(now);
                    if !paths.is_empty() {
                        info.connection.paths = paths;
                        continue;
                    }
                }
            }
            if info.connection.paths.is_empty() && !info.transports.is_empty() {
                info.connection.paths = info
                    .transports
                    .iter()
                    .map(|t| PathInfo {
                        transport: t.clone(),
                        group: physical_group(t).to_string(),
                        healthy: info.connection.status == "connected",
                        rtt_ms: None,
                        jitter_ms: None,
                        tx_bytes_per_sec: 0,
                        rx_bytes_per_sec: 0,
                        queued_bytes: 0,
                    })
                    .collect();
            }
        }
    }

    async fn enrich_peer_list(&self, peers: &mut [PeerInfo]) {
        let sessions = self.peer_sessions.read().await;
        Self::enrich_peer_list_with_sessions(peers, &sessions);
    }

    async fn broadcast_peer_list(&self) {
        // Strict lock order: `peer_sessions` -> `registry`. Holding the read lock across
        // non-blocking publication prevents a stale snapshot from overtaking a newer one.
        let sessions = self.peer_sessions.read().await;
        let reg = self.registry.read().await;
        let mut peers = reg.list_peers();
        let senders = reg.all_active_senders(None);
        Self::enrich_peer_list_with_sessions(&mut peers, &sessions);
        let encoded = match serde_json::to_vec(&PeerListHeader { peers }) {
            Ok(bytes) if bytes.len() <= DEFAULT_MAX_PAYLOAD_LEN => Bytes::from(bytes),
            Ok(bytes) => {
                warn!(bytes = bytes.len(), "peer list exceeds maximum frame size");
                return;
            }
            Err(err) => {
                warn!(error = %err, "failed to encode PEER_LIST");
                return;
            }
        };
        let mut frame = Frame::new(FrameType::PeerList);
        let large = encoded.len() > u16::MAX as usize;
        if large {
            frame.header = Bytes::from_static(br#"{"body":"peers_json_v1"}"#);
            frame.payload = encoded;
        } else {
            frame.header = encoded;
        }
        for (peer_id, tx) in senders {
            if !large || reg.accepts_peer_list_payload(&peer_id) {
                tx.send_latest_peers(frame.clone());
            } else {
                debug!(%peer_id, "peer needs payload support for this oversized peer list");
            }
        }
    }

    fn emit_traffic(
        &self,
        kind: TrafficKind,
        src: impl Into<String>,
        dst: impl Into<String>,
        channel: impl Into<String>,
        bytes: usize,
        ok: bool,
        transport: Option<TransportKind>,
    ) {
        self.emit_traffic_with_dsts(kind, src, dst, Vec::new(), channel, bytes, ok, transport);
    }

    fn emit_hub_event(&self, event: HubEvent) {
        if self.events_tx.receiver_count() == 0 {
            return;
        }
        let payload_bytes = match &event {
            HubEvent::Message(m) => m.payload.len(),
            HubEvent::Request(r) => r.payload.len(),
            HubEvent::PeerOnline(_)
            | HubEvent::PeerUpdated(_)
            | HubEvent::PeerOffline { .. }
            | HubEvent::Traffic(_) => 0,
        };
        let cap = self.config.event_channel_capacity.max(1).next_power_of_two();
        let mut budget = self.event_budget.lock().unwrap();
        if payload_bytes > 0 {
            budget.retain_latest(self.events_tx.len());
            let evicted = if budget.sizes.len() == cap {
                budget.sizes[0]
            } else {
                0
            };
            let pinned_bytes = budget.bytes - evicted;
            if pinned_bytes + payload_bytes > MAX_EVENT_BROADCAST_BYTES {
                warn!(
                    pinned_bytes,
                    payload_bytes,
                    max_bytes = MAX_EVENT_BROADCAST_BYTES,
                    "skipping HubEvent payload broadcast because slow event subscriber exceeded byte budget"
                );
                return;
            }
        }
        if self.events_tx.send(event).is_ok() {
            budget.retain_latest(cap - 1);
            budget.sizes.push_back(payload_bytes);
            budget.bytes += payload_bytes;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_traffic_with_dsts(
        &self,
        kind: TrafficKind,
        src: impl Into<String>,
        dst: impl Into<String>,
        dsts: Vec<String>,
        channel: impl Into<String>,
        bytes: usize,
        ok: bool,
        transport: Option<TransportKind>,
    ) {
        self.emit_hub_event(HubEvent::Traffic(TrafficEvent {
            kind,
            src: src.into(),
            dst: dst.into(),
            dsts,
            channel: channel.into(),
            bytes,
            ok,
            transport,
            ts_ms: now_ms(),
        }));
    }

    async fn send_frame_to_peer(&self, peer_id: &str, frame: Frame) -> Result<TransportKind> {
        let target = {
            let reg = self.registry.read().await;
            reg.active_sender_with_transport(peer_id)
        };
        let Some((transport, tx)) = target else {
            return Err(ConnektError::PeerOffline(peer_id.to_string()));
        };
        tx.send(frame)
            .await
            .map_err(|_| ConnektError::PeerOffline(peer_id.to_string()))?;
        Ok(transport)
    }

    /// Delivers `frame` strictly to the exact originating peer session bound in `target`.
    ///
    /// For reliable sessions, verifies `session_epoch` and sends directly on `session.tx` so a
    /// late response can never leak across a `resumed=false` session boundary (zero TOCTOU race),
    /// while seamlessly following same-session USB <-> Wi-Fi failover.
    async fn send_frame_to_reply_target(
        &self,
        target: &ReplyTarget,
        frame: Frame,
    ) -> Result<TransportKind> {
        match target {
            ReplyTarget::Reliable { peer_id, session } => {
                let transport = {
                    let sessions = self.peer_sessions.read().await;
                    let reg = self.registry.read().await;
                    let still_current = !session.session_cancel.is_cancelled()
                        && sessions
                            .get(peer_id)
                            .is_some_and(|cur| cur.session_epoch == session.session_epoch);
                    if !still_current {
                        return Err(ConnektError::PeerOffline(peer_id.clone()));
                    }
                    reg.active_sender_with_transport(peer_id)
                        .map(|(t, _)| t)
                        .unwrap_or(TransportKind::Lan)
                };
                tokio::select! {
                    biased;
                    _ = session.session_cancel.cancelled() => {
                        Err(ConnektError::PeerOffline(peer_id.clone()))
                    }
                    res = session.tx.send(frame) => {
                        res.map_err(|_| ConnektError::PeerOffline(peer_id.clone()))?;
                        Ok(transport)
                    }
                }
            }
            ReplyTarget::Legacy {
                peer_id,
                peer_epoch,
                link_id,
            } => {
                let resolved = {
                    let sessions = self.peer_sessions.read().await;
                    let reg = self.registry.read().await;
                    if sessions.contains_key(peer_id) || reg.peer_epoch(peer_id) != Some(*peer_epoch)
                    {
                        return Err(ConnektError::PeerOffline(peer_id.clone()));
                    }
                    reg.sender_for_link(peer_id, *link_id)
                };
                let Some((transport, tx)) = resolved else {
                    return Err(ConnektError::PeerOffline(peer_id.clone()));
                };
                tx.send(frame)
                    .await
                    .map_err(|_| ConnektError::PeerOffline(peer_id.clone()))?;
                Ok(transport)
            }
        }
    }

    /// Atomically resolves the target outbound `LinkTx` for `target` under `peer_sessions` +
    /// `registry` read locks so a reply can never be delivered to a newer reliable session or
    /// replacement legacy connection epoch (zero TOCTOU between target check and sender lookup).
    async fn resolve_reply_target_sender(
        &self,
        target: &ReplyTarget,
    ) -> Option<(LinkTx, Option<CancellationToken>)> {
        let sessions = self.peer_sessions.read().await;
        let reg = self.registry.read().await;
        match target {
            ReplyTarget::Reliable { peer_id, session } => {
                if session.session_cancel.is_cancelled()
                    || sessions
                        .get(peer_id)
                        .is_none_or(|cur| cur.session_epoch != session.session_epoch)
                {
                    return None;
                }
                Some((session.tx.clone(), Some(session.session_cancel.clone())))
            }
            ReplyTarget::Legacy {
                peer_id,
                peer_epoch,
                link_id,
            } => {
                if sessions.contains_key(peer_id) || reg.peer_epoch(peer_id) != Some(*peer_epoch) {
                    return None;
                }
                reg.sender_for_link(peer_id, *link_id).map(|(_, tx)| (tx, None))
            }
        }
    }

    async fn forward_frame_to_reply_target(
        self: &Arc<Self>,
        target: &ReplyTarget,
        frame: Frame,
    ) -> bool {
        let sender = self
            .resolve_reply_target_sender(target)
            .await
            .map(|(tx, _)| tx);
        match self.enqueue_forward(target.peer_id(), sender, frame, None, Some(target.clone())) {
            ForwardEnqueueResult::Sent | ForwardEnqueueResult::Queued => true,
            ForwardEnqueueResult::Offline => {
                debug!(
                    peer_id = %target.peer_id(),
                    "dropping late forwarded reply for expired/replaced session"
                );
                false
            }
            ForwardEnqueueResult::BacklogFull => {
                warn!(
                    dst = %target.peer_id(),
                    "dropping forwarded reply because peer forwarding backlog is full"
                );
                false
            }
        }
    }

    /// Fast-path non-blocking forward to `peer_id`.
    ///
    /// When `dst_reply_target` is `Some`, target resolution is pinned to the originating session or
    /// legacy peer epoch both on the fast path and inside the per-peer backlog worker.
    ///
    /// When the target's outbound lane is temporarily full, enqueues into a strictly-FIFO,
    /// per-peer bounded forwarding backlog drained by at most one background worker per lane
    /// (never spawning unbounded tasks, never exceeding per-peer frame/byte budgets, and never
    /// letting later frames overtake queued ones).
    fn enqueue_forward(
        self: &Arc<Self>,
        peer_id: &str,
        target: Option<LinkTx>,
        frame: Frame,
        req_ctx: Option<QueuedForwardReq>,
        dst_reply_target: Option<ReplyTarget>,
    ) -> ForwardEnqueueResult {
        let Some(tx) = target else {
            return ForwardEnqueueResult::Offline;
        };

        let is_high = is_high_priority_frame(&frame, self.config.priority_payload_threshold);
        let lane_has_backlog = {
            let backlogs = self.forward_backlogs.lock().unwrap();
            backlogs.get(peer_id).is_some_and(|b| {
                let st = b.state.lock().unwrap();
                let lane = if is_high { &st.high } else { &st.bulk };
                lane.worker_running || !lane.queue.is_empty()
            })
        };

        let frame_to_queue = if !lane_has_backlog {
            match tx.try_send(frame) {
                Ok(()) => return ForwardEnqueueResult::Sent,
                Err(mpsc::error::TrySendError::Closed(_)) => return ForwardEnqueueResult::Offline,
                Err(mpsc::error::TrySendError::Full(returned)) => returned,
            }
        } else {
            frame
        };

        let bytes = frame_accounted_bytes(&frame_to_queue);
        let max_frames = self
            .config
            .outbound_queue_capacity
            .saturating_add(self.config.bulk_queue_capacity)
            .max(2);
        let max_bytes = self.config.bulk_queue_max_bytes.max(64 * 1024);

        let spawn_backlog = {
            let mut backlogs = self.forward_backlogs.lock().unwrap();
            let backlog = backlogs
                .entry(peer_id.to_string())
                .or_insert_with(|| {
                    Arc::new(PeerForwardBacklog {
                        dst_peer_id: peer_id.to_string(),
                        max_frames,
                        max_bytes,
                        state: StdMutex::new(PeerBacklogState::default()),
                        cancel: self.shutdown.child_token(),
                    })
                })
                .clone();

            let mut st = backlog.state.lock().unwrap();
            let fits_frames = st.queued_frames < backlog.max_frames;
            let fits_bytes = st.queued_frames == 0
                || st.queued_bytes.saturating_add(bytes) <= backlog.max_bytes;
            if !fits_frames || !fits_bytes {
                // Clean up empty newly-created map entry if nothing is queued/running.
                if st.queued_frames == 0 && !st.high.worker_running && !st.bulk.worker_running {
                    drop(st);
                    backlogs.remove(peer_id);
                }
                return ForwardEnqueueResult::BacklogFull;
            }

            st.queued_frames += 1;
            st.queued_bytes = st.queued_bytes.saturating_add(bytes);
            let lane = if is_high { &mut st.high } else { &mut st.bulk };
            lane.queue.push_back(QueuedForward {
                original_sender: tx,
                frame: frame_to_queue,
                bytes,
                enqueued_at: tokio::time::Instant::now(),
                req_context: req_ctx,
                dst_reply_target,
            });
            let need_spawn = !lane.worker_running;
            if need_spawn {
                lane.worker_running = true;
            }
            drop(st);
            if need_spawn {
                Some(backlog)
            } else {
                None
            }
        };

        if let Some(backlog) = spawn_backlog {
            let worker_inner = self.clone();
            tokio::spawn(async move {
                run_peer_forward_lane_worker(worker_inner, backlog, is_high).await;
            });
        }
        ForwardEnqueueResult::Queued
    }

    fn forward_data(self: &Arc<Self>, peer_id: &str, tx: Option<LinkTx>, frame: Frame) -> bool {
        let reason = match self.enqueue_forward(peer_id, tx, frame, None, None) {
            ForwardEnqueueResult::Sent | ForwardEnqueueResult::Queued => return true,
            ForwardEnqueueResult::Offline => "peer offline",
            ForwardEnqueueResult::BacklogFull => "forwarding backlog full",
        };
        warn!(peer_id, reason, "could not queue forwarded DATA");
        false
    }

    fn cancel_forward_backlog(&self, peer_id: &str) {
        let removed = self.forward_backlogs.lock().unwrap().remove(peer_id);
        if let Some(backlog) = removed {
            backlog.cancel.cancel();
        }
    }

    async fn send_high_frame_to_peer(&self, peer_id: &str, frame: Frame) -> Result<TransportKind> {
        let target = {
            let reg = self.registry.read().await;
            reg.active_sender_with_transport(peer_id)
        };
        let Some((transport, tx)) = target else {
            return Err(ConnektError::PeerOffline(peer_id.to_string()));
        };
        match tokio::time::timeout(self.config.slow_consumer_timeout, tx.send_high(frame)).await {
            Ok(Ok(())) => Ok(transport),
            Ok(Err(_)) => Err(ConnektError::PeerOffline(peer_id.to_string())),
            Err(_) => Err(ConnektError::Timeout(self.config.slow_consumer_timeout)),
        }
    }

    async fn send_error_resp_to_target(
        self: &Arc<Self>,
        target: &ReplyTarget,
        req_id: u32,
        channel: &str,
        code: ErrorCode,
        message: impl Into<String>,
    ) {
        // A full requester queue must never block the reader or another peer's
        // reconnect. Use the same bounded, session-bound queue as forwarded replies.
        let result = Err((code, message.into()));
        if let Ok(frame) = Self::reply_frame(target, req_id, channel, result) {
            if self.forward_frame_to_reply_target(target, frame).await {
                self.emit_traffic(
                    TrafficKind::Resp,
                    PEER_PC,
                    target.peer_id(),
                    channel,
                    0,
                    false,
                    None,
                );
            }
        }
    }

    fn reply_frame(
        target: &ReplyTarget,
        req_id: u32,
        channel: &str,
        result: std::result::Result<Bytes, (ErrorCode, String)>,
    ) -> Result<Frame> {
        let (payload, err_code, err_msg) = match result {
            Ok(payload) => (payload, None, None),
            Err((code, msg)) => (Bytes::new(), Some(code), Some(msg)),
        };
        let ok = err_code.is_none();
        let header = RouteHeader {
            src: PEER_PC.to_string(),
            dst: target.peer_id().to_string(),
            dsts: Vec::new(),
            ch: channel.to_string(),
            meta: BTreeMap::new(),
            err_code,
            err_msg,
        };
        let frame = Frame::with_json_header(FrameType::Resp, &header, payload)?
            .with_req_id(req_id)
            .with_flags(if ok { 0 } else { FLAG_IS_ERROR });
        Ok(frame)
    }

    async fn send_reply(
        &self,
        target: &ReplyTarget,
        req_id: u32,
        channel: &str,
        result: std::result::Result<Bytes, (ErrorCode, String)>,
    ) -> Result<()> {
        let frame = Self::reply_frame(target, req_id, channel, result)?;
        let bytes = frame.payload.len();
        let ok = !frame.is_error();
        let transport = self.send_frame_to_reply_target(target, frame).await?;
        self.emit_traffic(
            TrafficKind::Resp,
            PEER_PC,
            target.peer_id(),
            channel,
            bytes,
            ok,
            Some(transport),
        );
        Ok(())
    }

    /// Fails all in-flight PC and forwarded requests targeting a peer that just went offline,
    /// prunes its pending inbound PC request targets, and cancels any bounded forwarding backlog.
    async fn fail_pending_for_peer(self: &Arc<Self>, offline_peer_id: &str) {
        self.file_admission.disconnect(offline_peer_id);
        for inbox in self.inboxes.lock().unwrap().values() {
            inbox.disconnect(Some(offline_peer_id));
        }
        self.cancel_forward_backlog(offline_peer_id);
        {
            let mut inbound = self.inbound_pc_reqs.lock().unwrap();
            inbound.retain(|(peer_id, _), call| {
                if peer_id != offline_peer_id {
                    return true;
                }
                call.cancel.cancel();
                false
            });
        }

        let pc_failed: Vec<PcPending> = {
            let mut map = self.pc_pending.lock().unwrap();
            let keys: Vec<u32> = map
                .iter()
                .filter(|(_, p)| p.dst_peer_id == offline_peer_id)
                .map(|(k, _)| *k)
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for pending in pc_failed {
            let _ = pending
                .tx
                .send(Err(ConnektError::PeerOffline(offline_peer_id.to_string())));
        }

        let fwd_failed: Vec<ForwardPending> = {
            let mut map = self.forward_pending.lock().unwrap();
            // Requests whose caller left no longer need a timer or a queued send.
            map.retain(|_, pending| pending.orig_src != offline_peer_id);
            let keys: Vec<u32> = map
                .iter()
                .filter(|(_, p)| p.dst_peer_id == offline_peer_id)
                .map(|(k, _)| *k)
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for pending in fwd_failed {
            self.send_error_resp_to_target(
                &pending.orig_reply_target,
                pending.orig_req_id,
                &pending.channel,
                ErrorCode::PeerOffline,
                format!("target peer '{offline_peer_id}' went offline"),
            )
            .await;
        }
    }

    async fn prune_stalled_local_pc(
        &self,
        local_stream_id: u32,
        abort_state: &Arc<InboundAbortState>,
        code: ErrorCode,
        reason: String,
    ) {
        abort_state.abort(code.clone(), reason.clone());
        let exhausted = {
            let mut table = self.stream_table.write().await;
            table.remove_downstream(PEER_PC, local_stream_id)
        };
        if let Some((src_id, upstream_stream_id, route)) = exhausted {
            self.notify_upstream_close(&src_id, upstream_stream_id, route, code, reason)
                .await;
        }
    }

    async fn prune_dead_downstream(&self, peer_id: &str, downstream_stream_id: u32) {
        let exhausted = {
            let mut table = self.stream_table.write().await;
            table.remove_downstream(peer_id, downstream_stream_id)
        };
        if let Some((src_id, upstream_stream_id, route)) = exhausted {
            self.notify_upstream_close(
                &src_id,
                upstream_stream_id,
                route,
                ErrorCode::PeerOffline,
                format!("downstream peer '{peer_id}' link closed mid-stream"),
            )
            .await;
        }
    }

    async fn prune_stalled_downstream(&self, peer_id: &str, downstream_stream_id: u32, tx: &LinkTx) {
        let (channel, exhausted) = {
            let mut table = self.stream_table.write().await;
            let ch = table
                .downstream_index
                .get(&(peer_id.to_string(), downstream_stream_id))
                .and_then(|k| table.routes.get(k))
                .map(|r| r.channel.clone())
                .unwrap_or_default();
            let ex = table.remove_downstream(peer_id, downstream_stream_id);
            (ch, ex)
        };
        let err_frame = build_close_frame(
            downstream_stream_id,
            &channel,
            Some((
                ErrorCode::StreamCancelled,
                "stream pruned due to slow consumer timeout".to_string(),
            )),
        );
        // The receiver must see OPEN and all queued chunks before this cancellation.
        let _ = tx.try_send_bulk_tail(err_frame);
        if let Some((src_id, upstream_stream_id, route)) = exhausted {
            self.notify_upstream_close(
                &src_id,
                upstream_stream_id,
                route,
                ErrorCode::StreamCancelled,
                format!("downstream peer '{peer_id}' timed out reading stream"),
            )
            .await;
        }
    }

    /// Atomically reserves bulk queue slots and byte budget across ALL live targets of a PC
    /// outbound stream before committing any chunk, preventing partial multicast / multi-chunk
    /// duplicates when callers retry after `Ok(false)`.
    pub(crate) async fn try_write_pc_stream_chunks(
        &self,
        pc_stream_id: u32,
        bytes: Bytes,
        chunk_size: usize,
    ) -> Result<bool> {
        // Reject impossible batches before allocating a slice for every chunk.
        if bytes.len().div_ceil(chunk_size) > self.config.bulk_queue_capacity.max(1) {
            return Ok(false);
        }
        let peer_targets: Vec<(String, u32, LinkTx)> = {
            let table = self.stream_table.read().await;
            let Some(route) = table.routes.get(&(PEER_PC.to_string(), pc_stream_id)) else {
                return Ok(false);
            };
            route
                .targets
                .iter()
                .filter_map(|t| match t {
                    DownstreamTarget::Peer {
                        peer_id,
                        downstream_stream_id,
                        tx,
                        ..
                    } => Some((peer_id.clone(), *downstream_stream_id, tx.clone())),
                    DownstreamTarget::LocalPc { .. } => None,
                })
                .collect()
        };

        if peer_targets.is_empty() {
            return Ok(false);
        }

        let chunk_sizes: Vec<usize> = bytes.chunks(chunk_size).map(<[u8]>::len).collect();
        let mut dead_targets: Vec<(String, u32)> = Vec::new();

        // Phase 1: check & reserve atomically across all live targets.
        let mut reservations = Vec::with_capacity(peer_targets.len());
        let mut any_full = false;
        for (peer_id, downstream_id, tx) in &peer_targets {
            match tx.try_reserve_bulk_batch(&chunk_sizes) {
                Ok(res) => {
                    reservations.push((res, *downstream_id));
                }
                Err(mpsc::error::TrySendError::Full(())) => {
                    any_full = true;
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(())) => {
                    dead_targets.push((peer_id.clone(), *downstream_id));
                }
            }
        }

        if any_full || reservations.is_empty() {
            // Drop all reservations without sending anything to any target.
            drop(reservations);
            for (peer_id, downstream_id) in dead_targets {
                self.prune_dead_downstream(&peer_id, downstream_id).await;
            }
            return Ok(false);
        }

        // No target sees any data until every reservation succeeds.
        for (res, downstream_id) in reservations {
            let frames = (0..bytes.len())
                .step_by(chunk_size)
                .map(|start| {
                    let end = (start + chunk_size).min(bytes.len());
                    build_chunk_frame(downstream_id, bytes.slice(start..end))
                })
                .collect();
            res.commit(frames);
        }

        for (peer_id, downstream_id) in dead_targets {
            self.prune_dead_downstream(&peer_id, downstream_id).await;
        }
        Ok(true)
    }

    pub(crate) async fn write_pc_stream_chunk(
        &self,
        pc_stream_id: u32,
        payload: Bytes,
    ) -> Result<bool> {
        // Clone lightweight LinkTx handles under a brief read lock; never hold lock across await.
        let pace_file;
        let peer_targets: Vec<(String, u32, LinkTx)> = {
            let table = self.stream_table.read().await;
            let Some(route) = table.routes.get(&(PEER_PC.to_string(), pc_stream_id)) else {
                return Ok(false);
            };
            pace_file = route
                .file_slot
                .as_ref()
                .is_some_and(|slot| !slot.is_multipath());
            if let Some(slot) = &route.file_slot {
                slot.activity();
            }
            route
                .targets
                .iter()
                .filter_map(|t| match t {
                    DownstreamTarget::Peer {
                        peer_id,
                        downstream_stream_id,
                        tx,
                        ..
                    } => Some((peer_id.clone(), *downstream_stream_id, tx.clone())),
                    DownstreamTarget::LocalPc { .. } => None,
                })
                .collect()
        };

        if peer_targets.is_empty() {
            return Ok(false);
        }

        // Pass 1: non-blocking fast delivery so ready receivers never wait behind slow peers.
        let mut sent_any = false;
        let mut deferred: Vec<(String, u32, LinkTx, Frame)> = Vec::new();
        let mut dead: Vec<(String, u32)> = Vec::new();
        for (peer_id, downstream_id, tx) in peer_targets {
            if pace_file {
                tx.pace_file().await;
            }
            let frame = build_chunk_frame(downstream_id, payload.clone());
            match tx.try_send_bulk(frame) {
                Ok(()) => sent_any = true,
                Err(mpsc::error::TrySendError::Full(returned)) => {
                    deferred.push((peer_id, downstream_id, tx, returned));
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    dead.push((peer_id, downstream_id));
                }
            }
        }

        for (peer_id, downstream_id) in dead {
            self.prune_dead_downstream(&peer_id, downstream_id).await;
        }

        // Pass 2: wait for all slower peers IN PARALLEL with a shared slow_consumer_timeout bound.
        if !deferred.is_empty() {
            let timeout = self.config.slow_consumer_timeout;
            let mut set = tokio::task::JoinSet::new();
            for (peer_id, downstream_id, tx, frame) in deferred {
                set.spawn(async move {
                    let res = tokio::time::timeout(timeout, tx.send_bulk(frame)).await;
                    (peer_id, downstream_id, tx, res)
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok((peer_id, downstream_id, tx, res)) = joined {
                    match res {
                        Ok(Ok(())) => sent_any = true,
                        Ok(Err(_)) => {
                            self.prune_dead_downstream(&peer_id, downstream_id).await;
                        }
                        Err(_) => {
                            warn!(
                                peer_id = %peer_id,
                                stream_id = downstream_id,
                                "pruning stalled downstream peer on PC stream"
                            );
                            self.prune_stalled_downstream(&peer_id, downstream_id, &tx)
                                .await;
                        }
                    }
                }
            }
        }
        Ok(sent_any)
    }

    pub(crate) async fn close_pc_outbound_stream(
        &self,
        pc_stream_id: u32,
        error: Option<(ErrorCode, String)>,
    ) -> Result<()> {
        let removed = {
            let mut table = self.stream_table.write().await;
            table.remove_upstream(PEER_PC, pc_stream_id)
        };
        if let Some(route) = removed {
            let is_clean_close = error.is_none();
            let summary = self
                .deliver_stream_close_to_targets(&route.channel, route.targets, error)
                .await;
            if is_clean_close {
                if summary.timed_out > 0 {
                    return Err(ConnektError::Timeout(self.config.slow_consumer_timeout));
                }
                if summary.succeeded == 0 && summary.closed > 0 {
                    return Err(ConnektError::PeerOffline(
                        "stream target disconnected before EOF could be delivered".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn cancel_pc_inbound_stream(
        &self,
        local_stream_id: u32,
        code: ErrorCode,
        reason: String,
    ) {
        let exhausted = {
            let mut table = self.stream_table.write().await;
            table.remove_downstream(PEER_PC, local_stream_id)
        };
        if let Some((src_id, upstream_stream_id, route)) = exhausted {
            self.notify_upstream_close(&src_id, upstream_stream_id, route, code, reason)
                .await;
        }
    }

    async fn deliver_stream_close_to_targets(
        &self,
        channel: &str,
        targets: Vec<DownstreamTarget>,
        error: Option<(ErrorCode, String)>,
    ) -> CloseDeliverySummary {
        enum TargetCloseResult {
            Succeeded,
            TimedOut,
            Closed,
        }

        let timeout = self.config.slow_consumer_timeout;
        let mut set = tokio::task::JoinSet::new();
        for target in targets {
            let channel = channel.to_string();
            let error = error.clone();
            set.spawn(async move {
                match target {
                    DownstreamTarget::LocalPc {
                        tx,
                        abort_state,
                        relay_tx,
                        ..
                    } => {
                        if let Some(rtx) = relay_tx {
                            if tokio::time::timeout(
                                timeout,
                                rtx.send(StreamRelayItem::Closed(error.clone())),
                            )
                            .await
                            .is_err()
                            {
                                let (code, msg) = error.unwrap_or((
                                    ErrorCode::Timeout,
                                    "PC stream receiver timed out waiting for EOF".to_string(),
                                ));
                                abort_state.abort(code, msg);
                                return TargetCloseResult::TimedOut;
                            }
                        } else if let Some((code, msg)) = error.clone() {
                            if tx
                                .try_send(StreamItem::Closed(Some((code.clone(), msg.clone()))))
                                .is_err()
                            {
                                abort_state.abort(code, msg);
                            }
                        } else if tokio::time::timeout(timeout, tx.send(StreamItem::Closed(None)))
                            .await
                            .is_err()
                        {
                            abort_state.abort(
                                ErrorCode::Timeout,
                                "PC stream receiver timed out waiting for EOF".to_string(),
                            );
                            return TargetCloseResult::TimedOut;
                        }
                        TargetCloseResult::Succeeded
                    }
                    DownstreamTarget::Peer {
                        downstream_stream_id,
                        tx,
                        relay_tx,
                        ..
                    } => {
                        if let Some(rtx) = relay_tx {
                            match tokio::time::timeout(
                                timeout,
                                rtx.send(StreamRelayItem::Closed(error.clone())),
                            )
                            .await
                            {
                                Ok(Ok(())) => TargetCloseResult::Succeeded,
                                Ok(Err(_)) => TargetCloseResult::Closed,
                                Err(_) => {
                                    // A downstream error must follow every chunk already sent.
                                    let fallback_err = error.unwrap_or((
                                        ErrorCode::Timeout,
                                        "stream close timed out on full relay queue".to_string(),
                                    ));
                                    let err_frame = build_close_frame(
                                        downstream_stream_id,
                                        &channel,
                                        Some(fallback_err),
                                    );
                                    let _ = tx.try_send_bulk_tail(err_frame);
                                    TargetCloseResult::TimedOut
                                }
                            }
                        } else {
                            let is_abort = error.is_some();
                            let frame =
                                build_close_frame(downstream_stream_id, &channel, error.clone());
                            match tokio::time::timeout(timeout, tx.send_bulk(frame)).await {
                                Ok(Ok(())) => TargetCloseResult::Succeeded,
                                Ok(Err(_)) => TargetCloseResult::Closed,
                                Err(_) => {
                                    // Keep the error behind any earlier stream chunks.
                                    let terminal_err = error.unwrap_or((
                                        ErrorCode::Timeout,
                                        "stream close timed out on full outbound queue".to_string(),
                                    ));
                                    let err_frame = build_close_frame(
                                        downstream_stream_id,
                                        &channel,
                                        Some(terminal_err),
                                    );
                                    let tail_ok = tx.try_send_bulk_tail(err_frame).is_ok();
                                    if is_abort && tail_ok {
                                        TargetCloseResult::Succeeded
                                    } else {
                                        TargetCloseResult::TimedOut
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }
        let mut summary = CloseDeliverySummary::default();
        while let Some(joined) = set.join_next().await {
            if let Ok(res) = joined {
                match res {
                    TargetCloseResult::Succeeded => summary.succeeded += 1,
                    TargetCloseResult::TimedOut => summary.timed_out += 1,
                    TargetCloseResult::Closed => summary.closed += 1,
                }
            }
        }
        summary
    }

    // Aborting a file must not hold the shared reader while a slow writer drains.
    fn abort_file_route(
        self: &Arc<Self>,
        src: String,
        id: u32,
        mut route: StreamRoute,
        code: ErrorCode,
        reason: &'static str,
    ) {
        warn!(target: "connekt_file_relay", stream_id = id, ?code, reason, "Aborting file stream");
        let inner = self.clone();
        let targets = std::mem::take(&mut route.targets);
        let channel = route.channel.clone();
        drop(route.file_slot.take());
        tokio::spawn(async move {
            let error = Some((code.clone(), reason.to_string()));
            tokio::join!(
                inner.notify_upstream_close(&src, id, route, code, reason.into()),
                inner.deliver_stream_close_to_targets(&channel, targets, error),
            );
        });
    }

    async fn expire_file_routes(self: &Arc<Self>) {
        let mut table = self.stream_table.write().await;
        let expired: Vec<_> = table
            .routes
            .iter()
            .filter(|(_, route)| {
                route
                    .file_slot
                    .as_ref()
                    .is_some_and(|slot| slot.stalled() || slot.revoked())
            })
            .map(|(key, _)| key.clone())
            .collect();
        for (src, id) in expired {
            if let Some(route) = table.remove_upstream(&src, id) {
                if route.file_slot.as_ref().is_some_and(|slot| slot.revoked()) {
                    self.abort_file_route(
                        src,
                        id,
                        route,
                        ErrorCode::StreamCancelled,
                        "File transfer cancelled",
                    );
                } else {
                    self.abort_file_route(
                        src,
                        id,
                        route,
                        ErrorCode::Timeout,
                        "File stream stalled",
                    );
                }
            }
        }
    }

    async fn notify_upstream_close(
        &self,
        src_id: &str,
        upstream_stream_id: u32,
        route: StreamRoute,
        code: ErrorCode,
        reason: String,
    ) {
        match route.upstream {
            UpstreamOwner::LocalPc { close_state } => {
                close_state.terminate_remote(code, reason);
            }
            UpstreamOwner::Peer { tx, .. } => {
                let frame =
                    build_close_frame(upstream_stream_id, &route.channel, Some((code, reason)));
                let _ =
                    tokio::time::timeout(self.config.slow_consumer_timeout, tx.send_high(frame))
                        .await;
            }
        }
        debug!(
            src = %src_id,
            stream_id = upstream_stream_id,
            channel = %route.channel,
            "notified upstream of stream termination"
        );
    }

    /// Cleans up all streams whose upstream or downstream leg was bound to a closed physical link
    /// `(peer_id, link_id)` (e.g. USB disconnected while Wi-Fi remained active).
    async fn fail_streams_for_link(&self, peer_id: &str, link_id: u64) {
        let (upstream_removed, pruned_downstreams, downstream_exhausted) = {
            let mut table = self.stream_table.write().await;
            table.remove_streams_for_link(peer_id, link_id)
        };

        let link_err = (
            ErrorCode::PeerOffline,
            format!("transport link for peer '{peer_id}' disconnected mid-stream"),
        );
        for route in upstream_removed {
            self.deliver_stream_close_to_targets(
                &route.channel,
                route.targets,
                Some(link_err.clone()),
            )
            .await;
        }
        // Explicitly notify the peer over any surviving failover transport so its InboundStream
        // receives an error immediately instead of waiting forever on the dead link.
        for (channel, downstream_stream_id) in pruned_downstreams {
            let frame = build_close_frame(
                downstream_stream_id,
                &channel,
                Some(link_err.clone()),
            );
            let _ = self.send_high_frame_to_peer(peer_id, frame).await;
        }
        for (src_id, upstream_stream_id, route) in downstream_exhausted {
            self.notify_upstream_close(
                &src_id,
                upstream_stream_id,
                route,
                ErrorCode::PeerOffline,
                format!("target peer '{peer_id}' transport link disconnected"),
            )
            .await;
        }
    }

    /// Cleans up all streams originated by or targeting a peer that just went offline.
    async fn fail_streams_for_peer(self: &Arc<Self>, offline_peer_id: &str) {
        let (upstream_removed, downstream_exhausted) = {
            let mut table = self.stream_table.write().await;

            // 1. Streams where offline_peer_id was the sender.
            let sender_keys: Vec<(String, u32)> = table
                .routes
                .keys()
                .filter(|(src, _)| src == offline_peer_id)
                .cloned()
                .collect();
            let mut up_removed = Vec::with_capacity(sender_keys.len());
            for (src, sid) in sender_keys {
                if let Some(route) = table.remove_upstream(&src, sid) {
                    up_removed.push(route);
                }
            }

            // 2. Streams where offline_peer_id was one of the receivers.
            let receiver_keys: Vec<(String, u32)> = table
                .downstream_index
                .keys()
                .filter(|(dst, _)| dst == offline_peer_id)
                .cloned()
                .collect();
            let mut down_exhausted = Vec::new();
            for (dst, dsid) in receiver_keys {
                if let Some(item) = table.remove_downstream(&dst, dsid) {
                    down_exhausted.push(item);
                }
            }

            (up_removed, down_exhausted)
        };

        // Remove routes and release local senders before permitting a new handshake.
        // Remote notifications use the original queues and can finish independently.
        let reason = format!("target peer '{offline_peer_id}' disconnected");
        let mut remote = Vec::new();
        for (src, id, route) in downstream_exhausted {
            if let UpstreamOwner::LocalPc { close_state } = &route.upstream {
                close_state.terminate_remote(ErrorCode::PeerOffline, reason.clone());
            } else {
                remote.push((src, id, route));
            }
        }
        if upstream_removed.is_empty() && remote.is_empty() {
            return;
        }
        let inner = self.clone();
        let error = (
            ErrorCode::PeerOffline,
            format!("peer '{offline_peer_id}' disconnected mid-stream"),
        );
        tokio::spawn(async move {
            let downstream = upstream_removed.into_iter().map(|route| {
                let inner = &inner;
                let error = error.clone();
                async move {
                    inner
                        .deliver_stream_close_to_targets(&route.channel, route.targets, Some(error))
                        .await
                }
            });
            let upstream = remote.into_iter().map(|(src, id, route)| {
                let inner = &inner;
                let reason = reason.clone();
                async move {
                    inner
                        .notify_upstream_close(&src, id, route, ErrorCode::PeerOffline, reason)
                        .await
                }
            });
            tokio::join!(
                futures_util::future::join_all(downstream),
                futures_util::future::join_all(upstream)
            );
        });
    }
}

/// Builder for configuring and starting a [`ConnektHub`].
pub struct ConnektHubBuilder {
    pairing: crate::pairing::Settings,
    pairing_config: Option<PairingConfig>,
    desktop_defaults: bool,
    adb_server: Option<String>,
    android_usb: Option<crate::AndroidUsbConfig>,
    android_usb_explicit: bool,
    transports_policy: Option<Vec<TransportPath>>,
    app_id: String,
    config: HubConfig,
    transports: Vec<Box<dyn Transport>>,
}

impl Default for ConnektHubBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnektHubBuilder {
    /// Creates a new builder with no transports registered.
    pub fn new() -> Self {
        Self {
            pairing: crate::pairing::Settings {
                discovery_port: Some(crate::transport::DEFAULT_LAN_DISCOVERY_PORT),
                bonjour: true,
                ..Default::default()
            },
            pairing_config: None,
            adb_server: None,
            desktop_defaults: false,
            android_usb: None,
            android_usb_explicit: false,
            transports_policy: None,
            app_id: String::new(),
            config: HubConfig::default(),
            transports: Vec::new(),
        }
    }

    /// Accept only peers from this product. Empty or whitespace selects the default group.
    pub fn with_app_id(mut self, app_id: impl AsRef<str>) -> Self {
        self.app_id = app_id.as_ref().trim().to_owned();
        self
    }

    /// Set allowed transport paths (`usb`, `lan`) in priority order.
    pub fn with_transports(mut self, transports: impl IntoIterator<Item = TransportPath>) -> Self {
        self.transports_policy = Some(transports.into_iter().collect());
        self
    }

    /// Configure LAN pairing policy, allowed methods, and optional storage directory.
    pub fn with_pairing(mut self, config: PairingConfig) -> Self {
        self.pairing_config = Some(config);
        self
    }

    /// Configures UDP broadcast and Bonjour/mDNS discovery for the paired LAN TLS endpoint.
    pub fn with_pairing_discovery(mut self, udp_port: Option<u16>, bonjour: bool) -> Self {
        self.pairing.discovery_port = udp_port;
        self.pairing.bonjour = bonjour;
        self
    }

    /// Sets custom low-level [`HubConfig`] tuning parameters.
    pub fn with_config(mut self, config: HubConfig) -> Self {
        self.config = config;
        self
    }

    /// Registers any custom or built-in [`Transport`] implementation.
    pub fn with_transport<T: Transport>(mut self, transport: T) -> Self {
        self.transports.push(Box::new(transport));
        self
    }

    /// Enable Android USB. ADB is automatic. Accessory mode requires selecting a device.
    pub fn with_android_usb(mut self, config: crate::AndroidUsbConfig) -> Self {
        self.android_usb = Some(config);
        self.android_usb_explicit = true;
        self
    }

    /// Convenience helper to enable the default [`AdbTransport`].
    pub fn with_adb(self, config: AdbConfig) -> Self {
        self.with_adb_transport(AdbTransport::new(config))
    }

    /// Register a configured ADB transport and use its tracker for USB selection.
    pub fn with_adb_transport(mut self, transport: AdbTransport) -> Self {
        self.adb_server = Some(transport.server_addr().into());
        self.with_transport(transport)
    }

    /// Convenience helper to enable the iOS [`UsbmuxTransport`].
    pub fn with_usbmux(self, config: UsbmuxConfig) -> Self {
        self.with_transport(UsbmuxTransport::new(config))
    }

    /// Convenience helper to enable the standalone [`LanWsTransport`].
    pub fn with_lan_ws(self, config: LanWsConfig) -> Self {
        self.with_transport(LanWsTransport::new(config))
    }

    /// Starts the hub and all registered transports.
    pub async fn start(mut self) -> Result<ConnektHub> {
        let connection = match &self.transports_policy {
            Some(paths) => Some(ConnectionPolicy::from_transports(paths)?),
            None => None,
        };
        let allow_usb = connection.as_ref().is_none_or(|p| p.allows("usb"));
        let allow_lan = connection.as_ref().is_none_or(|p| p.allows("lan"));
        if self.android_usb_explicit && !allow_usb {
            return Err(ConnektError::InvalidArgument(
                "androidUsb requires 'usb' in transports".into(),
            ));
        }
        if self.pairing_config.is_some() && !allow_lan {
            return Err(ConnektError::InvalidArgument(
                "pairing requires 'lan' in transports".into(),
            ));
        }
        if connection.is_some() {
            if let Some(transport) = self
                .transports
                .iter()
                .find(|t| t.kind().and_then(|k| k.policy_path()).is_none())
            {
                return Err(ConnektError::InvalidArgument(format!(
                    "custom transport '{}' cannot be combined with with_transports(); with_transports() only allows built-in usb and lan paths",
                    transport.name()
                )));
            }
        }
        let explicit_pairing = self.pairing_config.is_some();
        let pairing_cfg = self.pairing_config.clone().unwrap_or_default();
        let pairing_methods = if allow_lan {
            pairing_cfg.resolve_methods(allow_usb)?
        } else {
            Vec::new()
        };
        if !allow_usb {
            self.android_usb = None;
        }
        if let Some(cfg) = &self.android_usb {
            cfg.validate()?;
            if cfg.mode == crate::AndroidUsbMode::Aoa {
                self.transports
                    .retain(|t| t.kind() != Some(TransportKind::Adb));
            } else if !self
                .transports
                .iter()
                .any(|t| t.kind() == Some(TransportKind::Adb))
            {
                let adb = AdbConfig::default();
                self.adb_server = Some(adb.adb_server_addr.clone());
                self.transports.push(Box::new(AdbTransport::new(adb)));
            }
        }
        if self.desktop_defaults
            && allow_usb
            && !self
                .transports
                .iter()
                .any(|t| t.kind() == Some(TransportKind::Usbmux))
        {
            self = self.with_usbmux(UsbmuxConfig::default());
        }
        if self.desktop_defaults
            && allow_lan
            && pairing_cfg.mode == PairingMode::Optional
            && !self
                .transports
                .iter()
                .any(|t| t.kind() == Some(TransportKind::Lan))
        {
            self = self.with_lan_ws(LanWsConfig {
                listen_addr: "0.0.0.0:0".into(),
                enable_udp_discovery: false,
                ..LanWsConfig::default()
            });
        }
        if let Some(policy) = &connection {
            self.transports.retain(|transport| {
                transport
                    .kind()
                    .is_some_and(|kind| policy.allows_kind(&kind))
            });
        }
        let has_usb = self.android_usb.is_some()
            || self
                .transports
                .iter()
                .any(|t| t.kind().is_some_and(|k| k.is_usb()));
        let enable_pairing_store = allow_lan && (self.desktop_defaults || explicit_pairing || has_usb);
        let pairing_mode = if enable_pairing_store {
            pairing_cfg.mode
        } else {
            PairingMode::Optional
        };
        self.pairing.directory = pairing_cfg.dir.clone();

        let mut lan_ws_endpoint = None;
        for transport in &mut self.transports {
            transport.configure_app(&self.app_id);
            if enable_pairing_store {
                transport.restrict_unpaired_lan(pairing_mode == PairingMode::Optional);
            }
            if let Some(endpoint) = transport.prepare().await? {
                lan_ws_endpoint = Some(endpoint);
            }
        }
        let event_cap = self.config.event_channel_capacity.max(1).next_power_of_two();
        let (events_tx, _) = broadcast::channel(event_cap);
        let shutdown = CancellationToken::new();
        let mut transport_names: Vec<String> = self
            .transports
            .iter()
            .map(|t| t.name().to_string())
            .collect();

        if self
            .android_usb
            .as_ref()
            .is_some_and(|cfg| cfg.mode != crate::AndroidUsbMode::Adb)
        {
            transport_names.push("aoa".into());
        }
        let (pairing, secure_listener) = if enable_pairing_store {
            let prepare = async {
                let listener = tokio::net::TcpListener::bind(("0.0.0.0", 0)).await?;
                let state = crate::pairing::Pairing::open(
                    &self.pairing,
                    &self.app_id,
                    listener.local_addr()?,
                    pairing_methods.clone(),
                )?;
                Ok::<_, ConnektError>((state, listener))
            };
            match prepare.await {
                Ok((state, listener)) => (Some(Arc::new(state)), Some(listener)),
                Err(error) if self.pairing.directory.is_none() => {
                    warn!(%error, "paired wireless endpoint unavailable; USB and local connections can continue");
                    (None, None)
                }
                Err(error) => return Err(error),
            }
        } else {
            (None, None)
        };
        let inner = Arc::new(HubInner {
            pairing: pairing.clone(),
            pairing_mode,
            pairing_methods,
            android_usb: self.android_usb,
            adb_server: self.adb_server,
            connection,
            app_id: self.app_id,
            hub_id: generate_hub_id(),
            config: self.config,
            started_at: Instant::now(),
            transport_names,
            lan_ws_endpoint: RwLock::new(lan_ws_endpoint),
            registry: RwLock::new(PeerRegistry::new()),
            handshakes: StdMutex::new(HashMap::new()),
            peer_sessions: RwLock::new(HashMap::new()),
            forward_backlogs: StdMutex::new(HashMap::new()),
            events_tx,
            event_budget: StdMutex::default(),
            message_handlers: RwLock::new(HashMap::new()),
            handler_budget: Arc::new(Semaphore::new(MAX_EVENT_BROADCAST_BYTES)),
            request_handlers: RwLock::new(HashMap::new()),
            fallback_request_handler: RwLock::new(None),
            stream_handlers: RwLock::new(HashMap::new()),
            fallback_stream_handler: RwLock::new(None),
            stream_table: RwLock::new(StreamTable::default()),
            file_admission: Default::default(),
            file_prepare_slots: Arc::new(Semaphore::new(crate::file::admission::ACTIVE)),
            file_prepare_queue: Arc::new(Semaphore::new(crate::file::admission::CAPACITY)),
            inboxes: StdMutex::default(),
            pc_pending: StdMutex::new(HashMap::new()),
            forward_pending: StdMutex::new(HashMap::new()),
            inbound_pc_reqs: StdMutex::new(HashMap::new()),
            inbound_rpc_slots: Arc::new(Semaphore::new(MAX_INBOUND_RPC)),
            next_req_id: AtomicU32::new(1),
            next_stream_id: AtomicU32::new(1),
            next_link_id: AtomicU64::new(1),
            transport_tasks: Mutex::new(Vec::new()),
            shutdown: shutdown.clone(),
        });

        let (inbound_tx, mut inbound_rx) = mpsc::channel::<InboundConnection>(128);
        let (custom_tx, mut custom_rx) = mpsc::channel::<InboundConnection>(128);

        // Spawn all configured transports and retain handles for graceful shutdown cleanup.
        let mut transport_handles = Vec::with_capacity(self.transports.len());
        for transport in self.transports {
            // A third-party adapter can describe its link, but metadata supplied by
            // an adapter is never evidence for issuing a persistent credential.
            let adapter = std::any::Any::type_id(transport.as_ref());
            let physical = adapter == std::any::TypeId::of::<AdbTransport>()
                || adapter == std::any::TypeId::of::<UsbmuxTransport>();
            let tx = if physical {
                inbound_tx.clone()
            } else {
                custom_tx.clone()
            };
            let token = shutdown.clone();
            let name = transport.name().to_string();
            let declared_group = match (transport.kind(), transport.physical_group()) {
                (Some(kind @ TransportKind::Custom(_)), Some(group))
                    if !group.is_empty()
                        && group.len() <= 64
                        && group.bytes().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_')
                        }) =>
                {
                    Some((kind, format!("custom:{group}")))
                }
                _ => None,
            };
            let group_inner = inner.clone();
            let handle = tokio::spawn(async move {
                info!(transport = %name, "starting transport");
                if let Some((kind, group)) = declared_group {
                    let (driver_tx, mut driver_rx) = mpsc::channel::<InboundConnection>(128);
                    let stop = token.clone();
                    let accept = async {
                        loop {
                            let conn = tokio::select! {
                                _ = stop.cancelled() => break,
                                conn = driver_rx.recv() => match conn { Some(conn) => conn, None => break },
                            };
                            if conn.meta.transport != kind {
                                warn!(transport = %name, "custom driver supplied a different transport kind");
                                continue;
                            }
                            tokio::spawn(handle_connection(
                                group_inner.clone(),
                                conn,
                                HandshakeSource::Other,
                                Some(group.clone()),
                            ));
                        }
                    };
                    let (result, ()) = tokio::join!(transport.run(driver_tx, token), accept);
                    if let Err(err) = result {
                        warn!(transport = %name, error = %err, "transport exited with error");
                    }
                    return;
                }

                if let Err(err) = transport.run(tx, token).await {
                    warn!(transport = %name, error = %err, "transport exited with error");
                }
            });
            transport_handles.push(handle);
        }
        if let (Some(state), Some(listener)) = (pairing, secure_listener) {
            let addr = state.addr;
            if let Some(port) = self.pairing.discovery_port {
                crate::transport::ws::spawn_discovery(
                    addr,
                    "/ws".into(),
                    crate::transport::default_hub_name(),
                    port,
                    Duration::from_secs(2),
                    shutdown.clone(),
                    &inner.app_id,
                    Some(state.clone()),
                );
            }
            if self.pairing.bonjour {
                let mut bonjour = crate::BonjourConfig::new(
                    addr.port(),
                    crate::transport::default_hub_name(),
                    crate::pairing::secure_urls(addr),
                );
                bonjour.pairing_hub_id = Some(state.id.clone());
                transport_handles.push(crate::transport::bonjour::spawn_bonjour_for_pairing(
                    bonjour,
                    shutdown.clone(),
                    &inner.app_id,
                    state.clone(),
                ));
            }
            transport_handles.push(tokio::spawn(serve_paired_lan(
                listener,
                state,
                inner.clone(),
            )));
        }
        *inner.transport_tasks.lock().await = transport_handles;

        // Spawn inbound connection acceptor loop.
        let accept_inner = inner.clone();
        let accept_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let mut file_cleanup = tokio::time::interval(Duration::from_secs(10));
            loop {
                tokio::select! {
                    _ = accept_shutdown.cancelled() => break,
                    _ = file_cleanup.tick() => accept_inner.expire_file_routes().await,
                    _ = accept_inner.file_admission.cancelled() => accept_inner.expire_file_routes().await,
                    maybe_conn = custom_rx.recv() => {
                        let Some(conn) = maybe_conn else { break; };
                        tokio::spawn(handle_connection(accept_inner.clone(),conn,HandshakeSource::Other,None));
                    }
                    maybe_conn = inbound_rx.recv() => {
                        let Some(conn) = maybe_conn else {
                            break;
                        };
                        let session_inner = accept_inner.clone();
                        tokio::spawn(async move {
                            handle_connection(session_inner, conn, HandshakeSource::UsbAdapter, None).await;
                        });
                    }
                }
            }
        });

        Ok(ConnektHub {
            inner,
            inbound_tx,
            custom_tx,
        })
    }
}

/// Central PC Hub managing transports, online peers, bidirectional messages, and peer-to-peer routing.
#[derive(Clone)]
pub struct ConnektHub {
    custom_tx: mpsc::Sender<InboundConnection>,
    inner: Arc<HubInner>,
    inbound_tx: mpsc::Sender<InboundConnection>,
}

impl ConnektHub {
    /// Starts the Hub with desktop defaults: Android USB (ADB and AOA), iOS USB (`usbmux`),
    /// and a paired LAN TLS listener for encrypted wireless reconnects and pairing.
    pub async fn create() -> Result<Self> {
        Self::configure().start().await
    }

    /// Customizes the same Android USB (ADB and AOA), iOS `usbmux`, and paired LAN TLS
    /// defaults as [`ConnektHub::create`].
    pub fn configure() -> ConnektHubBuilder {
        ConnektHubBuilder {
            desktop_defaults: true,
            android_usb: Some(crate::AndroidUsbConfig::default()),
            ..ConnektHubBuilder::new()
        }
    }

    /// Start with an empty list of transports for a custom integration.
    pub fn builder() -> ConnektHubBuilder {
        ConnektHubBuilder::new()
    }

    /// Effective LAN pairing mode (`required` or `optional`).
    pub fn pairing_mode(&self) -> PairingMode {
        self.inner.pairing_mode
    }

    /// True when non-loopback plaintext LAN connections are rejected until paired.
    pub fn requires_paired_lan(&self) -> bool {
        self.inner.pairing_mode == PairingMode::Required
            && self.inner.connection.as_ref().is_none_or(|p| p.allows("lan"))
    }

    /// Returns `true` if the paired LAN TLS listener and pairing store are active.
    pub fn paired_lan_enabled(&self) -> bool {
        self.inner.pairing.is_some()
    }

    /// Returns the bound TCP port of the paired LAN TLS listener, if enabled.
    pub fn paired_lan_port(&self) -> Option<u16> {
        self.inner.pairing.as_ref().map(|p| p.addr.port())
    }

    /// Returns the Hub's pinned TLS certificate SHA-256 hex identifier used for pairing, if enabled.
    pub fn pairing_hub_id(&self) -> Option<String> {
        self.inner.pairing.as_ref().map(|p| p.id.clone())
    }

    /// Generates a time-limited 6-digit wireless pairing code and QR URI.
    pub fn create_pairing_code(&self, options: PairingCodeOptions) -> Result<PairingCodeInfo> {
        if self.inner.shutdown.is_cancelled() {
            return Err(ConnektError::Closed);
        }
        let Some(store) = &self.inner.pairing else {
            return Err(ConnektError::InvalidArgument(
                "wireless pairing requires LAN pairing storage to be enabled".into(),
            ));
        };
        store.create_pairing_code(options)
    }

    /// Cancels an active wireless pairing code by ID, returning `true` if it was active.
    pub fn cancel_pairing_code(&self, id: &str) -> Result<bool> {
        if self.inner.shutdown.is_cancelled() {
            return Err(ConnektError::Closed);
        }
        let Some(store) = &self.inner.pairing else {
            return Ok(false);
        };
        store.cancel_pairing_code(id)
    }

    /// Subscribes to inbound wireless approval pairing requests via a channel receiver.
    pub fn subscribe_pairing_requests(
        &self,
    ) -> Result<(
        PairingRequestSubscription,
        mpsc::Receiver<IncomingPairingRequest>,
    )> {
        if self.inner.shutdown.is_cancelled() {
            return Err(ConnektError::Closed);
        }
        let Some(store) = &self.inner.pairing else {
            return Err(ConnektError::InvalidArgument(
                "wireless pairing requires LAN pairing storage to be enabled".into(),
            ));
        };
        let (listener_id, rx) = store.register_approval_listener()?;
        let cancel_task = self.inner.shutdown.child_token();
        Ok((
            PairingRequestSubscription::new(store.clone(), listener_id, cancel_task),
            rx,
        ))
    }

    /// Registers an async callback to approve or reject inbound wireless pairing requests.
    pub fn on_pairing_request<F, Fut>(&self, handler: F) -> Result<PairingRequestSubscription>
    where
        F: Fn(IncomingPairingRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (sub, mut rx) = self.subscribe_pairing_requests()?;
        let shutdown = self.inner.shutdown.child_token();
        let sub_for_loop = sub.clone();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    maybe_req = rx.recv() => {
                        let Some(req) = maybe_req else { break; };
                        let h = handler.clone();
                        tokio::spawn(async move { h(req).await; });
                    }
                }
            }
            sub_for_loop.cancel();
        });
        Ok(sub)
    }

    /// Returns candidate `wss://` URLs for the paired LAN TLS listener.
    pub fn paired_lan_urls(&self) -> Vec<String> {
        self.inner
            .pairing
            .as_ref()
            .map(|p| crate::pairing::secure_urls(p.addr))
            .unwrap_or_default()
    }

    /// Returns the peer IDs currently trusted in this Hub's pairing store.
    pub fn paired_peers(&self) -> Vec<String> {
        self.inner
            .pairing
            .as_ref()
            .map(|p| p.peers())
            .unwrap_or_default()
    }

    /// Revokes a paired peer's credentials and disconnects any active paired LAN session.
    pub fn forget_peer(&self, peer_id: &str) -> Result<bool> {
        match &self.inner.pairing {
            Some(store) => store.forget(peer_id),
            None => Ok(false),
        }
    }

    /// Returns `true` if Android Open Accessory (AOA) USB mode is enabled on this Hub.
    pub fn aoa_enabled(&self) -> bool {
        self.inner
            .android_usb
            .as_ref()
            .is_some_and(|cfg| cfg.mode != crate::AndroidUsbMode::Adb)
    }

    /// Lists candidate Android USB devices for AOA without opening them or changing USB configuration.
    pub async fn android_usb_devices(&self) -> Result<Vec<crate::AndroidUsbDevice>> {
        if self.inner.shutdown.is_cancelled() {
            return Err(ConnektError::Closed);
        }
        if !self.aoa_enabled() {
            return Ok(Vec::new());
        }
        crate::transport::aoa::devices().await
    }

    /// Connects to an Android USB device by its ID from [`ConnektHub::android_usb_devices`]
    /// (switching into AOA accessory mode if needed).
    pub async fn connect_android_usb(&self, id: &str) -> Result<crate::AndroidUsbMode> {
        if self.inner.shutdown.is_cancelled() {
            return Err(ConnektError::Closed);
        }
        if !self.aoa_enabled() {
            return Err(ConnektError::InvalidArgument(
                "Android accessory mode is disabled".into(),
            ));
        }
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ConnektError::InvalidArgument(
                "Expected a device id from the current Android USB list".into(),
            ));
        }
        let cfg = self.inner.android_usb.as_ref().unwrap();
        let task = crate::transport::aoa::connect(
            cfg,
            id,
            self.inner.adb_server.as_deref(),
            self.hub_id(),
            self.app_id(),
            self.inbound_tx.clone(),
            self.inner.shutdown.child_token(),
        );
        tokio::select! {
            biased;
            _ = self.inner.shutdown.cancelled() => Err(ConnektError::Closed),
            result = task => result,
        }
    }

    /// Manually injects an [`InboundConnection`] into the hub (useful for tests or custom adapters).
    pub async fn accept_connection(&self, conn: InboundConnection) -> Result<()> {
        self.custom_tx
            .send(conn)
            .await
            .map_err(|_| ConnektError::Closed)
    }

    /// Returns a snapshot of all currently online peers sorted by `peer_id`.
    pub async fn list_peers(&self) -> Vec<PeerInfo> {
        let mut peers = self.inner.registry.read().await.list_peers();
        self.inner.enrich_peer_list(&mut peers).await;
        peers
    }

    pub(crate) async fn peer_group_inflight_bytes(&self, peer_id: &str, group: &str) -> u64 {
        let mp = {
            let sessions = self.inner.peer_sessions.read().await;
            sessions
                .get(peer_id)
                .and_then(|s| s.multipath.clone())
        };
        let Some(mp) = mp else {
            return 0;
        };
        let (queued, link_ids) = {
            let sched = mp.scheduler.lock().unwrap();
            (sched.group_queued_bytes(group), sched.group_link_ids(group))
        };
        let unacked = mp.state.lock().unwrap().link_unacked_bytes(&link_ids);
        queued.max(unacked)
    }

    pub(crate) async fn peer_healthy_groups(&self, peer_id: &str) -> Vec<String> {
        let mp = {
            let sessions = self.inner.peer_sessions.read().await;
            sessions
                .get(peer_id)
                .and_then(|s| s.multipath.clone())
        };
        let Some(mp) = mp else {
            return Vec::new();
        };
        let sched = mp.scheduler.lock().unwrap();
        let mut out = Vec::new();
        for p in sched.healthy_groups() {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }

    /// Bind a file worker to its on-wire stream ID and the session which owns it.
    /// The PC-side ID can differ, including for single-recipient sends.
    pub(crate) async fn file_stream_acks(&self, peer: &str, local_id: u32) -> Option<FileStreamAcks> {
        let session = self.inner.peer_sessions.read().await.get(peer)?.clone();
        let controller = session.multipath.as_ref()?.clone();
        let streams = self.inner.stream_table.read().await;
        let route = streams.routes.get(&(PEER_PC.to_owned(), local_id))?;
        route.targets.iter().find_map(|target| match target {
            DownstreamTarget::Peer { peer_id, downstream_stream_id, tx, .. }
                if peer_id == peer && tx.same_sender(&session.tx) => Some(FileStreamAcks {
                    controller: controller.clone(),
                    domain: *downstream_stream_id,
                }),
            _ => None,
        })
    }

    pub(crate) async fn peer_ack_notify(&self, peer_id: &str) -> Option<Arc<Notify>> {
        let sessions = self.inner.peer_sessions.read().await;
        sessions.get(peer_id).map(|s| s.ack_progress_notify.clone())
    }

    /// Returns metadata for a single online peer, if present.
    pub async fn get_peer(&self, peer_id: &str) -> Option<PeerInfo> {
        let mut info = self.inner.registry.read().await.get_peer(peer_id)?;
        self.inner.enrich_peer_info(&mut info).await;
        Some(info)
    }

    /// Counts registered peers, including sessions within their reconnect window.
    pub async fn peer_count(&self) -> usize {
        self.inner.registry.read().await.peer_count()
    }

    /// Returns (connected, waiting for reconnection) from one registry snapshot.
    #[doc(hidden)]
    pub async fn peer_connection_counts(&self) -> (usize, usize) {
        self.inner.registry.read().await.connection_counts()
    }

    /// Returns the hub uptime in milliseconds since [`ConnektHubBuilder::start`].
    pub fn uptime_ms(&self) -> u64 {
        self.inner.started_at.elapsed().as_millis() as u64
    }

    /// Product common to every connection of this Hub, or empty for zero configuration.
    pub fn app_id(&self) -> &str {
        &self.inner.app_id
    }

    /// Returns this Hub instance's unique `hub_id` advertised in `HELLO_ACK.hub_id`.
    pub fn hub_id(&self) -> &str {
        &self.inner.hub_id
    }

    /// Returns the names of transports registered on this hub.
    pub fn transport_names(&self) -> &[String] {
        &self.inner.transport_names
    }

    /// Configures the LAN WebSocket port and path advertised in `HELLO_ACK.lan_urls`
    /// so USB-connected clients automatically learn this PC's Wi-Fi endpoints for failover.
    #[doc(hidden)]
    pub async fn set_lan_ws_endpoint(&self, port: u16, path: impl Into<String>) {
        self.set_lan_ws_listener(([0, 0, 0, 0], port).into(), path)
            .await;
    }

    /// Configures the actual listener used for USB failover hints and LAN discovery.
    #[doc(hidden)]
    pub async fn set_lan_ws_listener(&self, addr: std::net::SocketAddr, path: impl Into<String>) {
        *self.inner.lan_ws_endpoint.write().await = Some((addr, path.into()));
    }

    /// Returns freshly detected candidate LAN WebSocket URLs (`ws://<ip>:<port><path>`),
    /// or empty if LAN WebSocket is not configured.
    pub async fn lan_ws_urls(&self) -> Vec<String> {
        if self.requires_paired_lan() {
            return Vec::new();
        }
        self.inner.browser_urls().await
    }

    /// Returns `true` if [`ConnektHub::shutdown`] has been triggered.
    pub fn is_shutdown(&self) -> bool {
        self.inner.shutdown.is_cancelled()
    }

    /// Subscribes to real-time [`HubEvent`] notifications.
    pub fn subscribe_events(&self) -> broadcast::Receiver<HubEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Registers a handler for unidirectional `DATA` frames received on `channel`.
    pub async fn on_message<F>(&self, channel: impl Into<String>, handler: F)
    where
        F: Fn(IncomingMessage) + Send + Sync + 'static,
    {
        let mut map = self.inner.message_handlers.write().await;
        let lane = map.entry(channel.into()).or_insert_with(MessageLane::new);
        Arc::make_mut(&mut lane.handlers).push(Arc::new(handler));
    }

    /// Messages that could not be submitted to a full local callback queue or
    /// shared byte budget. Each such delivery also emits a failed traffic event.
    /// The counter covers the current registration and can be read even if the
    /// event subscriber fell behind. Accepted callbacks continue in order.
    #[doc(hidden)]
    pub async fn message_handler_rejections(&self, channel: &str) -> u64 {
        self.inner
            .message_handlers
            .read()
            .await
            .get(channel)
            .map_or(0, |lane| lane.rejections.load(Ordering::Relaxed))
    }

    /// Removes all message handlers registered for `channel`.
    pub async fn clear_message_handlers(&self, channel: &str) {
        self.inner.message_handlers.write().await.remove(channel);
    }

    /// Registers an async handler for `REQ` frames addressed to `"pc"` on `channel`.
    pub async fn on_request<F, Fut>(&self, channel: impl Into<String>, handler: F)
    where
        F: Fn(IncomingRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static,
    {
        let wrapped: RequestHandler = Arc::new(move |req| Box::pin(handler(req)));
        let mut map = self.inner.request_handlers.write().await;
        map.insert(channel.into(), wrapped);
    }

    /// Removes the request handler registered for `channel`, returning `true` if one existed.
    pub async fn remove_request_handler(&self, channel: &str) -> bool {
        self.inner
            .request_handlers
            .write()
            .await
            .remove(channel)
            .is_some()
    }

    /// Registers a fallback async handler invoked when no channel-specific `on_request` handler exists.
    /// Useful for forwarding incoming requests to external Control API clients.
    #[doc(hidden)]
    pub async fn set_fallback_request_handler<F, Fut>(&self, handler: F)
    where
        F: Fn(IncomingRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static,
    {
        let wrapped: RequestHandler = Arc::new(move |req| Box::pin(handler(req)));
        *self.inner.fallback_request_handler.write().await = Some(wrapped);
    }

    /// Registers an async handler for incoming unidirectional streams addressed to `"pc"` on `channel`.
    pub async fn on_stream<F, Fut>(&self, channel: impl Into<String>, handler: F)
    where
        F: Fn(InboundStream) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let wrapped: StreamHandler = Arc::new(move |stream| Box::pin(handler(stream)));
        self.inner
            .stream_handlers
            .write()
            .await
            .insert(channel.into(), wrapped);
    }

    /// Removes the stream handler registered for `channel`, returning `true` if one existed.
    pub async fn remove_stream_handler(&self, channel: &str) -> bool {
        self.inner
            .stream_handlers
            .write()
            .await
            .remove(channel)
            .is_some()
    }

    /// Registers a fallback async handler invoked when no channel-specific `on_stream` handler exists.
    #[doc(hidden)]
    pub async fn set_fallback_stream_handler<F, Fut>(&self, handler: F)
    where
        F: Fn(InboundStream) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let wrapped: StreamHandler = Arc::new(move |stream| Box::pin(handler(stream)));
        *self.inner.fallback_stream_handler.write().await = Some(wrapped);
    }

    pub(crate) fn file_prepare_limits(&self) -> (&Arc<Semaphore>, &Arc<Semaphore>) {
        (
            &self.inner.file_prepare_queue,
            &self.inner.file_prepare_slots,
        )
    }

    pub(crate) fn file_shutdown(&self) -> CancellationToken {
        self.inner.shutdown.clone()
    }

    pub(crate) async fn register_files(
        &self,
        channel: String,
        inbox: Arc<crate::file::Inbox>,
    ) -> Result<()> {
        let mut requests = self.inner.request_handlers.write().await;
        let mut streams = self.inner.stream_handlers.write().await;
        if requests.contains_key(&channel) || streams.contains_key(&channel) {
            return Err(ConnektError::InvalidArgument(
                "file channel already in use".into(),
            ));
        }
        self.inner
            .inboxes
            .lock()
            .unwrap()
            .insert(channel.clone(), inbox.clone());
        let receiver = inbox.clone();
        requests.insert(
            channel.clone(),
            Arc::new(move |req| {
                let inbox = receiver.clone();
                Box::pin(async move { Ok(inbox.request(req).await) })
            }),
        );
        streams.insert(
            channel,
            Arc::new(move |stream| {
                let inbox = inbox.clone();
                Box::pin(async move { inbox.stream(stream).await })
            }),
        );
        Ok(())
    }

    /// Stop accepting files on this channel and cancel pending saves.
    pub async fn remove_file_handler(&self, channel: &str) -> bool {
        let channel = format!("{}{channel}", crate::file::PREFIX);
        let mut requests = self.inner.request_handlers.write().await;
        let mut streams = self.inner.stream_handlers.write().await;
        let Some(inbox) = self.inner.inboxes.lock().unwrap().remove(&channel) else {
            return false;
        };
        inbox.disconnect(None);
        requests.remove(&channel);
        streams.remove(&channel);
        true
    }

    /// Returns the number of currently active stream routes held in the hub table.
    pub async fn active_stream_count(&self) -> usize {
        self.inner.stream_table.read().await.active_count()
    }

    /// Opens a 0-RTT unidirectional outbound stream to a single peer, a subset of peers (multicast),
    /// or `PEER_BROADCAST` (`"*"`).
    pub async fn open_stream<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        channel: &str,
        meta: StreamMeta,
    ) -> Result<OutboundStream> {
        let targets = dst.into_targets();
        self.open_stream_targets(targets, channel, meta).await
    }

    async fn open_stream_targets(
        &self,
        targets: Targets<'_>,
        channel: &str,
        meta: StreamMeta,
    ) -> Result<OutboundStream> {
        // Resolve target peer links under a single registry read lock.
        let resolved: Vec<(String, u64, TransportKind, LinkTx)> = {
            let reg = self.inner.registry.read().await;
            match &targets {
                Targets::One(PEER_BROADCAST) => reg.all_active_links(None),
                Targets::One(single) => {
                    if *single == PEER_PC || single.is_empty() {
                        return Err(ConnektError::InvalidArgument(format!(
                            "invalid stream destination: '{single}'"
                        )));
                    }
                    match reg.active_link_with_transport(single) {
                        Some((lid, t, tx)) => vec![((*single).to_string(), lid, t, tx)],
                        None => return Err(ConnektError::PeerOffline((*single).to_string())),
                    }
                }
                Targets::OneOwned(single) => {
                    if single == PEER_BROADCAST {
                        reg.all_active_links(None)
                    } else if single == PEER_PC || single.is_empty() {
                        return Err(ConnektError::InvalidArgument(format!(
                            "invalid stream destination: '{single}'"
                        )));
                    } else {
                        match reg.active_link_with_transport(single) {
                            Some((lid, t, tx)) => vec![(single.clone(), lid, t, tx)],
                            None => return Err(ConnektError::PeerOffline(single.clone())),
                        }
                    }
                }
                Targets::ManyRef(slice) => {
                    if slice.contains(&PEER_BROADCAST) {
                        reg.all_active_links(None)
                    } else {
                        reg.links_for_peers(slice.iter().copied(), None)
                    }
                }
                Targets::ManyBorrowed(vec) => {
                    if vec.contains(&PEER_BROADCAST) {
                        reg.all_active_links(None)
                    } else {
                        reg.links_for_peers(vec.iter().copied(), None)
                    }
                }
                Targets::ManyStrings(slice) => {
                    if slice.iter().any(|s| s == PEER_BROADCAST) {
                        reg.all_active_links(None)
                    } else {
                        reg.links_for_peers(slice.iter().map(String::as_str), None)
                    }
                }
                Targets::ManyOwned(vec) => {
                    if vec.iter().any(|s| s == PEER_BROADCAST) {
                        reg.all_active_links(None)
                    } else {
                        reg.links_for_peers(vec.iter().map(String::as_str), None)
                    }
                }
            }
        };

        if resolved.is_empty() {
            return Err(ConnektError::PeerOffline(
                "no online target peers for stream".to_string(),
            ));
        }

        if channel.starts_with(crate::file::PREFIX) && resolved.len() != 1 {
            return Err(ConnektError::InvalidArgument(
                "file streams require one target".into(),
            ));
        }
        let file_slot = self
            .inner
            .file_admission
            .open(PEER_PC, &resolved[0].0, channel, &meta)?;
        let pc_stream_id = self.inner.alloc_stream_id();
        let close_state = Arc::new(OutboundCloseState::new());
        let mut downstream_targets = Vec::with_capacity(resolved.len());
        let mut pending_opens: Vec<(String, u32, LinkTx, Frame)> = Vec::with_capacity(resolved.len());
        let single_transport = if resolved.iter().all(|(_, _, t, _)| *t == resolved[0].2) {
            Some(resolved[0].2.clone())
        } else {
            None
        };

        for (peer_id, link_id, _, tx) in resolved {
            let downstream_stream_id = self.inner.alloc_stream_id_for_peer(&peer_id).await;
            let header = RouteHeader {
                src: PEER_PC.to_string(),
                dst: peer_id.clone(),
                dsts: Vec::new(),
                ch: channel.to_string(),
                meta: meta.clone(),
                err_code: None,
                err_msg: None,
            };
            let open_frame = Frame::with_json_header(FrameType::StreamOpen, &header, Bytes::new())?
                .with_stream_id(downstream_stream_id);
            downstream_targets.push(DownstreamTarget::Peer {
                peer_id: peer_id.clone(),
                link_id,
                downstream_stream_id,
                tx: tx.clone(),
                relay_tx: None,
            });
            pending_opens.push((peer_id, downstream_stream_id, tx, open_frame));
        }

        // Register route BEFORE emitting any STREAM_OPEN so an immediate receiver `reject()`
        // always matches `stream_table` without racing.
        // RAII guard ensures cancelling/dropping `open_stream(...).await` while queued NEVER
        // leaks a `stream_table` route and aborts any multicast targets that already got STREAM_OPEN.
        struct OpenStreamGuard {
            inner: Arc<HubInner>,
            pc_stream_id: u32,
            channel: String,
            opened_targets: Vec<(String, u32, LinkTx)>,
            armed: bool,
        }

        impl Drop for OpenStreamGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let inner = self.inner.clone();
                let pc_stream_id = self.pc_stream_id;
                let channel = std::mem::take(&mut self.channel);
                let opened = std::mem::take(&mut self.opened_targets);
                if let Ok(mut table) = inner.stream_table.try_write() {
                    let _ = table.remove_upstream(PEER_PC, pc_stream_id);
                } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let inner_rm = inner.clone();
                    handle.spawn(async move {
                        let _ = inner_rm
                            .stream_table
                            .write()
                            .await
                            .remove_upstream(PEER_PC, pc_stream_id);
                    });
                }
                if !opened.is_empty() {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let err = Some((
                                ErrorCode::StreamCancelled,
                                "open_stream cancelled before completion".to_string(),
                            ));
                            for (_, downstream_stream_id, tx) in opened {
                                let frame =
                                    build_close_frame(downstream_stream_id, &channel, err.clone());
                                let _ = tx.try_send_bulk_tail(frame);
                            }
                        });
                    }
                }
            }
        }

        self.inner
            .register_stream(
                PEER_PC,
                pc_stream_id,
                StreamRoute {
                    file_slot: file_slot.map(Box::new),
                    channel: channel.to_string(),
                    upstream: UpstreamOwner::LocalPc {
                        close_state: close_state.clone(),
                    },
                    targets: downstream_targets,
                },
            )
            .await?;

        let mut open_guard = OpenStreamGuard {
            inner: self.inner.clone(),
            pc_stream_id,
            channel: channel.to_string(),
            opened_targets: Vec::with_capacity(pending_opens.len()),
            armed: true,
        };

        let mut opened_peer_ids = Vec::with_capacity(pending_opens.len());
        let mut timed_out = false;
        let deadline = tokio::time::Instant::now() + self.inner.config.slow_consumer_timeout;
        let mut pending = FuturesUnordered::new();
        for (peer_id, id, tx, frame) in pending_opens {
            pending.push(async move {
                let result = tokio::time::timeout_at(deadline, tx.send_bulk(frame)).await;
                (peer_id, id, tx, result)
            });
        }
        // Poll sends here, without detached tasks. Record each success before the next
        // await so dropping this future cancels every OPEN that reached a receiver.
        while let Some((peer_id, id, tx, result)) = pending.next().await {
            if matches!(result, Ok(Ok(()))) {
                opened_peer_ids.push(peer_id.clone());
                open_guard.opened_targets.push((peer_id, id, tx));
            } else {
                timed_out |= result.is_err();
                let exhausted = self
                    .inner
                    .stream_table
                    .write()
                    .await
                    .remove_downstream(&peer_id, id);
                // Another receiver can reject its OPEN while this send is waiting.
                if exhausted.is_some() {
                    let code = if result.is_err() {
                        ErrorCode::Timeout
                    } else {
                        ErrorCode::PeerOffline
                    };
                    close_state
                        .terminate_remote(code, format!("failed to open stream on '{peer_id}'"));
                }
            }
        }

        if opened_peer_ids.is_empty() {
            let _ = self
                .inner
                .stream_table
                .write()
                .await
                .remove_upstream(PEER_PC, pc_stream_id);
            open_guard.armed = false;
            if timed_out {
                return Err(ConnektError::Timeout(self.inner.config.slow_consumer_timeout));
            }
            return Err(ConnektError::PeerOffline(
                "failed to open stream on target peers".to_string(),
            ));
        }

        open_guard.armed = false;

        if opened_peer_ids.len() == 1 {
            self.inner.emit_traffic(
                TrafficKind::Stream,
                PEER_PC,
                opened_peer_ids[0].clone(),
                channel,
                0,
                true,
                single_transport,
            );
        } else {
            self.inner.emit_traffic_with_dsts(
                TrafficKind::Stream,
                PEER_PC,
                "",
                opened_peer_ids,
                channel,
                0,
                true,
                single_transport,
            );
        }

        Ok(OutboundStream::new(
            self.inner.clone(),
            pc_stream_id,
            channel.to_string(),
            self.inner.config.stream_chunk_size,
            close_state,
        ))
    }

    /// Sends a unidirectional `DATA` frame to a single `peer_id`, a subset of peers (multicast),
    /// or broadcasts to `"*"`.
    ///
    /// Serializes the frame header once and fans out with zero-copy `Bytes` cloning.
    /// Returns the number of peers that accepted the frame. A queue that stays full past
    /// `HubConfig::slow_consumer_timeout` produces a timeout for a single target and is
    /// skipped for broadcast or multicast.
    pub async fn send_to<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        channel: &str,
        payload: impl Into<Bytes>,
    ) -> Result<usize> {
        let payload = payload.into();
        validate_payload_len(&payload)?;
        let targets = dst.into_targets();
        match targets {
            Targets::One(single) => self.send_single_or_broadcast(single, channel, payload).await,
            Targets::OneOwned(single) => {
                self.send_single_or_broadcast(&single, channel, payload)
                    .await
            }
            many => self.send_many(many, channel, payload).await,
        }
    }

    /// Queues a message for all connected peers. Returns the number of accepted deliveries.
    pub async fn broadcast(&self, channel: &str, payload: impl Into<Bytes>) -> Result<usize> {
        self.send_to(PEER_BROADCAST, channel, payload).await
    }

    async fn send_single_or_broadcast(
        &self,
        dst: &str,
        channel: &str,
        payload: Bytes,
    ) -> Result<usize> {
        let bytes = payload.len();
        let header = RouteHeader {
            src: PEER_PC.to_string(),
            dst: dst.to_string(),
            dsts: Vec::new(),
            ch: channel.to_string(),
            meta: BTreeMap::new(),
            err_code: None,
            err_msg: None,
        };
        let frame = Frame::with_json_header(FrameType::Data, &header, payload)?;

        if dst == PEER_BROADCAST {
            let senders = self.inner.registry.read().await.all_active_senders(None);
            let delivered = self.send_group(senders, frame).await.len();
            if delivered > 0 {
                self.inner.emit_traffic(
                    TrafficKind::Data,
                    PEER_PC,
                    PEER_BROADCAST,
                    channel,
                    bytes,
                    true,
                    None,
                );
            }
            Ok(delivered)
        } else {
            let limit = self.inner.config.slow_consumer_timeout;
            let transport = tokio::time::timeout(limit, self.inner.send_frame_to_peer(dst, frame))
                .await
                .map_err(|_| ConnektError::Timeout(limit))??;
            self.inner.emit_traffic(
                TrafficKind::Data,
                PEER_PC,
                dst,
                channel,
                bytes,
                true,
                Some(transport),
            );
            Ok(1)
        }
    }

    async fn send_group(
        &self,
        senders: impl IntoIterator<Item = (String, LinkTx)>,
        frame: Frame,
    ) -> Vec<String> {
        let senders = senders.into_iter();
        let mut delivered = Vec::with_capacity(senders.size_hint().0);
        let mut pending = Vec::new();
        let deadline = tokio::time::Instant::now() + self.inner.config.slow_consumer_timeout;
        for (id, tx) in senders {
            match tx.try_send(frame.clone()) {
                Ok(()) => delivered.push(id),
                Err(mpsc::error::TrySendError::Closed(_)) => {}
                Err(mpsc::error::TrySendError::Full(frame)) => {
                    pending.push(async move {
                        let result = tokio::time::timeout_at(deadline, tx.send(frame)).await;
                        matches!(result, Ok(Ok(()))).then_some(id)
                    });
                }
            }
        }
        // Ready links never wait behind a full queue. Only stalled links need futures.
        if !pending.is_empty() {
            delivered.extend(
                futures_util::future::join_all(pending)
                    .await
                    .into_iter()
                    .flatten(),
            );
        }
        delivered
    }

    async fn send_many(&self, targets: Targets<'_>, channel: &str, payload: Bytes) -> Result<usize> {
        let mut is_broadcast = false;
        let mut count = 0usize;
        let mut first_single: Option<&str> = None;

        fn inspect<'b>(
            s: &'b str,
            is_broadcast: &mut bool,
            count: &mut usize,
            first_single: &mut Option<&'b str>,
        ) {
            let t = s.trim();
            if t.is_empty() || t == PEER_PC {
                return;
            }
            if t == PEER_BROADCAST {
                *is_broadcast = true;
            }
            if *count == 0 {
                *first_single = Some(t);
            }
            *count += 1;
        }

        match &targets {
            Targets::ManyRef(slice) => {
                for s in *slice {
                    inspect(s, &mut is_broadcast, &mut count, &mut first_single);
                }
            }
            Targets::ManyBorrowed(vec) => {
                for s in vec {
                    inspect(s, &mut is_broadcast, &mut count, &mut first_single);
                }
            }
            Targets::ManyStrings(slice) => {
                for s in *slice {
                    inspect(s.as_str(), &mut is_broadcast, &mut count, &mut first_single);
                }
            }
            Targets::ManyOwned(vec) => {
                for s in vec {
                    inspect(s.as_str(), &mut is_broadcast, &mut count, &mut first_single);
                }
            }
            Targets::One(s) => {
                return self.send_single_or_broadcast(s, channel, payload).await;
            }
            Targets::OneOwned(s) => {
                return self.send_single_or_broadcast(s, channel, payload).await;
            }
        }

        if is_broadcast {
            return self
                .send_single_or_broadcast(PEER_BROADCAST, channel, payload)
                .await;
        }
        if count == 0 {
            return Err(ConnektError::InvalidArgument(
                "multicast destination list is empty".to_string(),
            ));
        }
        if count == 1 {
            if let Some(single) = first_single {
                return self.send_single_or_broadcast(single, channel, payload).await;
            }
        }

        let bytes = payload.len();
        // Single RwLock read for all targets + automatic dedup, zero extra Vec allocation.
        let resolved = {
            let reg = self.inner.registry.read().await;
            match &targets {
                Targets::ManyRef(slice) => reg.senders_for_peers(slice.iter().copied(), None),
                Targets::ManyBorrowed(vec) => reg.senders_for_peers(vec.iter().copied(), None),
                Targets::ManyStrings(slice) => {
                    reg.senders_for_peers(slice.iter().map(String::as_str), None)
                }
                Targets::ManyOwned(vec) => {
                    reg.senders_for_peers(vec.iter().map(String::as_str), None)
                }
                Targets::One(_) | Targets::OneOwned(_) => Vec::new(),
            }
        };
        if resolved.is_empty() {
            return Ok(0);
        }

        let dst_ids: Vec<String> = resolved.iter().map(|(id, _, _)| id.clone()).collect();
        let single_transport = if resolved.iter().all(|(_, t, _)| *t == resolved[0].1) {
            Some(resolved[0].1.clone())
        } else {
            None
        };

        // Serialize header ONCE; `frame.clone()` bumps Bytes Arc refcount with zero payload copy.
        let header = RouteHeader {
            src: PEER_PC.to_string(),
            dst: String::new(),
            dsts: dst_ids,
            ch: channel.to_string(),
            meta: BTreeMap::new(),
            err_code: None,
            err_msg: None,
        };
        let frame = Frame::with_json_header(FrameType::Data, &header, payload)?;

        let senders = resolved.into_iter().map(|(id, _, tx)| (id, tx));
        let delivered_ids = self.send_group(senders, frame).await;
        let delivered = delivered_ids.len();
        if delivered > 0 {
            self.inner.emit_traffic_with_dsts(
                TrafficKind::Data,
                PEER_PC,
                "",
                delivered_ids,
                channel,
                bytes,
                true,
                single_transport,
            );
        }
        Ok(delivered)
    }

    /// Sends a `REQ` frame to `dst` and awaits the matching `RESP` within `timeout`.
    pub async fn request_to(
        &self,
        dst: &str,
        channel: &str,
        payload: impl Into<Bytes>,
        timeout: Duration,
    ) -> Result<Bytes> {
        if dst == PEER_BROADCAST || dst == PEER_PC || dst.is_empty() {
            return Err(ConnektError::InvalidArgument(format!(
                "invalid request destination: '{dst}'"
            )));
        }

        let payload = payload.into();
        validate_payload_len(&payload)?;
        let bytes = payload.len();
        let file_offer = match self
            .inner
            .file_admission
            .request(PEER_PC, dst, channel, &payload)
        {
            Ok(slot) => slot,
            Err(reply) => return Ok(reply),
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let req_id = self.inner.alloc_req_id();
        let header = RouteHeader {
            src: PEER_PC.to_string(),
            dst: dst.to_string(),
            dsts: Vec::new(),
            ch: channel.to_string(),
            meta: BTreeMap::new(),
            err_code: None,
            err_msg: None,
        };
        let frame = Frame::with_json_header(FrameType::Req, &header, payload)?.with_req_id(req_id);

        struct PcPendingGuard<'a> {
            inner: &'a HubInner,
            req_id: u32,
            armed: bool,
        }
        impl Drop for PcPendingGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.inner.pc_pending.lock().unwrap().remove(&self.req_id);
                }
            }
        }

        let (tx, rx) = oneshot::channel();
        // A second legacy link may have the same peer id. Pin the pending
        // request to its actual sender. Reliable links share this sender across
        // handover, so their replies can arrive over any resumed connection.
        let (transport, responder) = {
            let registry = tokio::time::timeout_at(deadline, self.inner.registry.read())
                .await
                .map_err(|_| ConnektError::Timeout(timeout))?;
            let (transport, responder) = registry
                .active_sender_with_transport(dst)
                .ok_or_else(|| ConnektError::PeerOffline(dst.to_string()))?;
            self.inner.pc_pending.lock().unwrap().insert(
                req_id,
                PcPending {
                    dst_peer_id: dst.to_string(),
                    responder: responder.clone(),
                    deadline,
                    tx,
                },
            );
            (transport, responder)
        };
        let mut guard = PcPendingGuard {
            inner: &self.inner,
            req_id,
            armed: true,
        };

        tokio::time::timeout_at(deadline, responder.send(frame))
            .await
            .map_err(|_| ConnektError::Timeout(timeout))?
            .map_err(|_| ConnektError::PeerOffline(dst.to_string()))?;
        self.inner.emit_traffic(
            TrafficKind::Req,
            PEER_PC,
            dst,
            channel,
            bytes,
            true,
            Some(transport),
        );

        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(res)) => {
                guard.armed = false;
                if let (Some(offer), Ok(bytes)) = (file_offer, &res) {
                    offer.response(bytes);
                }
                res
            }
            Ok(Err(_)) => Err(ConnektError::Closed),
            Err(_) => Err(ConnektError::Timeout(timeout)),
        }
    }

    /// Sends an explicit `RESP` back to the originating session of `(dst_peer_id, req_id)`
    /// (useful for external Control API integrations).
    ///
    /// Enforces session isolation: if the originating session already ended or was replaced by a
    /// new session (`resumed=false`), returns `PeerOffline` and never delivers across sessions.
    #[doc(hidden)]
    pub async fn reply_to_request(
        &self,
        dst_peer_id: &str,
        req_id: u32,
        channel: &str,
        result: std::result::Result<Bytes, (ErrorCode, String)>,
    ) -> Result<()> {
        if let Ok(ref payload) = result {
            validate_payload_len(payload)?;
        }
        let call = self
            .inner
            .inbound_pc_reqs
            .lock()
            .unwrap()
            .get(&(dst_peer_id.to_owned(), req_id))
            .cloned();
        let Some(call) = call.filter(|call| call.claim()) else {
            return Err(ConnektError::PeerOffline(dst_peer_id.to_owned()));
        };
        call.cancel.cancel();
        self.inner
            .send_reply(&call.target, req_id, channel, result)
            .await
    }

    /// Stops this Hub and gives USB connections up to two seconds to clean up.
    /// Closing a cloned handle stops the same Hub. Repeated calls are safe.
    pub async fn close(&self) {
        self.shutdown_and_wait(Duration::from_secs(2)).await;
    }

    /// Gracefully shuts down the hub, all transports, and all active peer sessions.
    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        if let Some(store) = &self.inner.pairing {
            store.release();
        }
        for inbox in self.inner.inboxes.lock().unwrap().values() {
            inbox.disconnect(None);
        }
    }

    /// Triggers [`ConnektHub::shutdown`] and waits up to `timeout` for all background transport
    /// tasks (such as ADB reverse bridge cleanup) to finish tearing down cleanly.
    pub async fn shutdown_and_wait(&self, timeout: Duration) {
        self.shutdown();
        let handles = std::mem::take(&mut *self.inner.transport_tasks.lock().await);
        let rpc_slots = self.inner.inbound_rpc_slots.clone();
        let _ = tokio::time::timeout(timeout, async move {
            for handle in handles {
                let _ = handle.await;
            }
            let _ = rpc_slots.acquire_many(MAX_INBOUND_RPC as u32).await;
        })
        .await;
    }

    /// Returns a channel-scoped helper for sending messages, making requests and receiving data.
    pub fn channel(&self, name: impl Into<String>) -> ChannelHandle {
        ChannelHandle {
            hub: self.clone(),
            name: name.into(),
        }
    }
}

/// Channel-scoped facade returned by [`ConnektHub::channel`].
#[derive(Clone)]
pub struct ChannelHandle {
    pub(crate) hub: ConnektHub,
    name: String,
}

impl ChannelHandle {
    /// Returns the channel name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Sends unidirectional `DATA` to a single `peer_id`, a slice/vec of peers (multicast),
    /// or `PEER_BROADCAST` (`"*"`).
    pub async fn send_to<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        payload: impl Into<Bytes>,
    ) -> Result<usize> {
        self.hub.send_to(dst, &self.name, payload).await
    }

    /// Sends to all peers and returns the number that accepted the message.
    pub async fn broadcast(&self, payload: impl Into<Bytes>) -> Result<usize> {
        self.hub.broadcast(&self.name, payload).await
    }

    /// Sends a `REQ` command to `dst` and awaits the response bytes.
    pub async fn request_to(
        &self,
        dst: &str,
        payload: impl Into<Bytes>,
        timeout: Duration,
    ) -> Result<Bytes> {
        self.hub.request_to(dst, &self.name, payload, timeout).await
    }

    /// Registers a handler for unidirectional `DATA` messages on this channel.
    pub async fn on_message<F>(&self, handler: F)
    where
        F: Fn(IncomingMessage) + Send + Sync + 'static,
    {
        self.hub.on_message(self.name.clone(), handler).await;
    }

    /// Removes all message handlers registered on this channel.
    pub async fn clear_message_handlers(&self) {
        self.hub.clear_message_handlers(&self.name).await;
    }

    /// Registers an async handler for `REQ` commands on this channel.
    pub async fn on_request<F, Fut>(&self, handler: F)
    where
        F: Fn(IncomingRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static,
    {
        self.hub.on_request(self.name.clone(), handler).await;
    }

    /// Removes the request handler registered on this channel, returning `true` if one existed.
    pub async fn remove_request_handler(&self) -> bool {
        self.hub.remove_request_handler(&self.name).await
    }

    /// Opens a 0-RTT unidirectional outbound stream to a single peer, a subset of peers, or `"*"`.
    pub async fn open_stream<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        meta: StreamMeta,
    ) -> Result<OutboundStream> {
        self.hub.open_stream(dst, &self.name, meta).await
    }

    /// Registers an async handler for incoming streams on this channel.
    pub async fn on_stream<F, Fut>(&self, handler: F)
    where
        F: Fn(InboundStream) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.hub.on_stream(self.name.clone(), handler).await;
    }

    /// Removes the stream handler registered on this channel, returning `true` if one existed.
    pub async fn remove_stream_handler(&self) -> bool {
        self.hub.remove_stream_handler(&self.name).await
    }

    /// Stops accepting files on this channel and cancels pending saves, returning `true` if one existed.
    pub async fn remove_file_handler(&self) -> bool {
        self.hub.remove_file_handler(&self.name).await
    }
}

async fn run_peer_forward_lane_worker(
    inner: Arc<HubInner>,
    backlog: Arc<PeerForwardBacklog>,
    is_high: bool,
) {
    loop {
        let next_item = {
            let mut backlogs = inner.forward_backlogs.lock().unwrap();
            let mut st = backlog.state.lock().unwrap();
            let lane = if is_high { &mut st.high } else { &mut st.bulk };
            if let Some(item) = lane.queue.pop_front() {
                Some(item)
            } else {
                lane.worker_running = false;
                if !st.high.worker_running
                    && !st.bulk.worker_running
                    && st.high.queue.is_empty()
                    && st.bulk.queue.is_empty()
                    && backlogs
                        .get(&backlog.dst_peer_id)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &backlog))
                {
                    backlogs.remove(&backlog.dst_peer_id);
                }
                None
            }
        };

        let Some(item) = next_item else {
            break;
        };

        let bytes = item.bytes;
        let finish_item = |backlog: &PeerForwardBacklog| {
            let mut st = backlog.state.lock().unwrap();
            st.queued_frames = st.queued_frames.saturating_sub(1);
            st.queued_bytes = st.queued_bytes.saturating_sub(bytes);
        };

        if backlog.cancel.is_cancelled() || inner.shutdown.is_cancelled() {
            finish_item(&backlog);
            if let Some(ctx) = item.req_context {
                if inner
                    .forward_pending
                    .lock()
                    .unwrap()
                    .remove(&ctx.hub_req_id)
                    .is_some()
                {
                    inner
                        .send_error_resp_to_target(
                            &ctx.orig_reply_target,
                            ctx.orig_req_id,
                            &ctx.channel,
                            ErrorCode::PeerOffline,
                            format!("target peer '{}' is offline", backlog.dst_peer_id),
                        )
                        .await;
                }
            }
            continue;
        }

        let mut deadline = item.enqueued_at + inner.config.slow_consumer_timeout;
        if let Some(ref ctx) = item.req_context {
            let req_dl = {
                let map = inner.forward_pending.lock().unwrap();
                map.get(&ctx.hub_req_id)
                    .filter(|p| p.dst_peer_id == backlog.dst_peer_id)
                    .map(|p| p.deadline)
            };
            let Some(req_dl) = req_dl else {
                finish_item(&backlog);
                continue;
            };
            if req_dl < deadline {
                deadline = req_dl;
            }
        }

        if tokio::time::Instant::now() >= deadline {
            finish_item(&backlog);
            warn!(
                peer_id = %backlog.dst_peer_id,
                "dropped forwarded frame after slow_consumer_timeout in backlog"
            );
            if let Some(ctx) = item.req_context {
                if inner
                    .forward_pending
                    .lock()
                    .unwrap()
                    .remove(&ctx.hub_req_id)
                    .is_some()
                {
                    inner
                        .send_error_resp_to_target(
                            &ctx.orig_reply_target,
                            ctx.orig_req_id,
                            &ctx.channel,
                            ErrorCode::Timeout,
                            format!(
                                "target peer '{}' outbound queue timed out",
                                backlog.dst_peer_id
                            ),
                        )
                        .await;
                }
            }
            continue;
        }

        let target_tx = match item.dst_reply_target.as_ref() {
            Some(reply_target) => inner.resolve_reply_target_sender(reply_target).await,
            None => {
                let reg = inner.registry.read().await;
                reg.active_sender(&backlog.dst_peer_id)
                    .filter(|tx| tx.same_sender(&item.original_sender))
                    .map(|tx| (tx, None))
            }
        };
        let Some((tx, session_cancel)) = target_tx else {
            finish_item(&backlog);
            if item.dst_reply_target.is_some() {
                debug!(
                    peer_id = %backlog.dst_peer_id,
                    "dropping queued forwarded reply for expired/replaced session"
                );
            }
            if let Some(ctx) = item.req_context {
                if inner
                    .forward_pending
                    .lock()
                    .unwrap()
                    .remove(&ctx.hub_req_id)
                    .is_some()
                {
                    inner
                        .send_error_resp_to_target(
                            &ctx.orig_reply_target,
                            ctx.orig_req_id,
                            &ctx.channel,
                            ErrorCode::PeerOffline,
                            format!("target peer '{}' is offline", backlog.dst_peer_id),
                        )
                        .await;
                }
            }
            continue;
        };

        enum LaneSendOutcome {
            Ok,
            Closed,
            Timeout,
            Cancelled,
        }

        let outcome = tokio::select! {
            biased;
            _ = backlog.cancel.cancelled() => LaneSendOutcome::Cancelled,
            _ = inner.shutdown.cancelled() => LaneSendOutcome::Cancelled,
            _ = async {
                match &session_cancel {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => LaneSendOutcome::Cancelled,
            res = tokio::time::timeout_at(deadline, async {
                if is_high {
                    tx.send_high(item.frame).await
                } else {
                    tx.send_bulk(item.frame).await
                }
            }) => match res {
                Ok(Ok(())) => LaneSendOutcome::Ok,
                Ok(Err(_)) => LaneSendOutcome::Closed,
                Err(_) => LaneSendOutcome::Timeout,
            }
        };

        finish_item(&backlog);

        match outcome {
            LaneSendOutcome::Ok => {}
            LaneSendOutcome::Closed | LaneSendOutcome::Cancelled => {
                if let Some(ctx) = item.req_context {
                    if inner
                        .forward_pending
                        .lock()
                        .unwrap()
                        .remove(&ctx.hub_req_id)
                        .is_some()
                    {
                        inner
                            .send_error_resp_to_target(
                                &ctx.orig_reply_target,
                                ctx.orig_req_id,
                                &ctx.channel,
                                ErrorCode::PeerOffline,
                                format!("target peer '{}' is offline", backlog.dst_peer_id),
                            )
                            .await;
                    }
                }
            }
            LaneSendOutcome::Timeout => {
                warn!(
                    peer_id = %backlog.dst_peer_id,
                    "dropped forwarded frame after slow_consumer_timeout"
                );
                if let Some(ctx) = item.req_context {
                    if inner
                        .forward_pending
                        .lock()
                        .unwrap()
                        .remove(&ctx.hub_req_id)
                        .is_some()
                    {
                        inner
                            .send_error_resp_to_target(
                                &ctx.orig_reply_target,
                                ctx.orig_req_id,
                                &ctx.channel,
                                ErrorCode::Timeout,
                                format!(
                                    "target peer '{}' outbound queue timed out",
                                    backlog.dst_peer_id
                                ),
                            )
                            .await;
                    }
                }
            }
        }
    }
}

// Optional fields are absent on the default path. Explicit null, an empty string,
// and a partial join must never silently become a regular replacement handshake.
#[derive(serde::Deserialize)]
struct IncomingHello {
    #[serde(default, deserialize_with = "present_string")]
    pairing_public_key: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    pairing_token: Option<String>,
    #[serde(default)]
    connection: RequestedPolicy,
    #[serde(default, deserialize_with = "present_string")]
    path_id: Option<String>,
    #[serde(default, deserialize_with = "present_string")]
    join_hub_id: Option<String>,
    #[serde(flatten)]
    scoped: AppHeader<HelloHeader>,
}

fn present_string<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<String>, D::Error> {
    serde::Deserialize::deserialize(input).map(Some)
}

// Preserve the distinction between omission and malformed input (including null).
#[derive(Default, serde::Deserialize)]
#[serde(untagged)]
enum RequestedPolicy {
    Valid(ConnectionPolicy),
    Invalid(serde::de::IgnoredAny),
    #[default]
    #[serde(skip)]
    Absent,
}

#[derive(PartialEq, Eq)]
struct SessionPolicy {
    capable: bool,
    requested: Option<ConnectionPolicy>,
    effective: Option<ConnectionPolicy>,
}

impl SessionPolicy {
    fn negotiate(
        hub: Option<&ConnectionPolicy>,
        hello: &HelloHeader,
        request: RequestedPolicy,
        meta: &crate::ConnectionMeta,
    ) -> std::result::Result<Self, &'static str> {
        let capable = hello.caps.iter().any(|c| c == CAP_CONNECTION_POLICY);
        let requested = match request {
            RequestedPolicy::Absent => None,
            RequestedPolicy::Valid(mut policy)
                if capable && hello.supports_reliable_failover() && policy.validate().is_ok() =>
            {
                // allow is a set, prefer is ordered.
                policy.allow.sort();
                Some(policy)
            }
            _ => return Err("INVALID_CONNECTION_POLICY"),
        };
        let effective = ConnectionPolicy::negotiate(hub, requested.as_ref())?;
        if let Some(policy) = &effective {
            policy.check_transport(&meta.transport, meta.wired_usb)?;
        }
        Ok(Self {
            capable,
            requested,
            effective,
        })
    }

    fn ack<'a>(
        &'a self,
        app_id: &str,
        mut ack: HelloAckHeader,
        meta: &crate::ConnectionMeta,
    ) -> PolicyAck<'a> {
        if self.capable {
            ack.caps.push(CAP_CONNECTION_POLICY.into());
        }
        if self.effective.as_ref().is_some_and(|p| !p.allows("lan")) {
            ack.lan_urls.clear();
        }
        PolicyAck {
            scoped: AppHeader::new(app_id, ack),
            pairing: None,
            connection: self.effective.as_ref().filter(|_| self.capable),
            wired_usb: (self.capable && meta.transport.is_usb() && meta.wired_usb).then_some(true),
        }
    }
}

#[derive(serde::Serialize)]
struct PolicyAck<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pairing: Option<crate::pairing::Offer>,
    #[serde(flatten)]
    scoped: AppHeader<HelloAckHeader>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection: Option<&'a ConnectionPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wired_usb: Option<bool>,
}

enum HandshakePairing {
    None,
    WiredKey {
        public_key: String,
        previous: Option<CancellationToken>,
    },
    AuthenticatedLan,
}

// Called under the per-peer handshake gate immediately before HELLO_ACK. A
// second USB or loopback client cannot take an enrolled peer's existing session
// by omitting the pairing capability, public key, or challenge response.
fn authorize_pairing(
    inner: &HubInner,
    hello: &HelloHeader,
    meta: &crate::ConnectionMeta,
    policy: &SessionPolicy,
    proof: &HandshakePairing,
    ack: &mut PolicyAck<'_>,
) -> bool {
    let Some(store) = &inner.pairing else {
        return true;
    };
    let (key, previous) = match proof {
        HandshakePairing::AuthenticatedLan => return true,
        HandshakePairing::WiredKey {
            public_key,
            previous,
        } => (Some(public_key.as_str()), previous.as_ref()),
        HandshakePairing::None => (None, None),
    };
    let allow_lan = policy.effective.as_ref().is_none_or(|p| p.allows("lan"))
        && inner.pairing_methods.contains(&PairingMethod::Usb);
    match store.accept_usb_identity(hello, key, previous, meta.serial.as_deref(), allow_lan) {
        Ok(Some(offer)) => {
            ack.pairing = Some(offer);
            ack.wired_usb = Some(true);
            true
        }
        Ok(None) => true,
        Err(ConnektError::Protocol(_) | ConnektError::Closed) => false,
        Err(err) => {
            warn!(%err, "cannot save wireless pairing; continuing over USB");
            true
        }
    }
}

async fn reject_connection_policy(
    inner: &HubInner,
    mut conn: InboundConnection,
    hello: &HelloHeader,
    code: &'static str,
) {
    warn!(peer_id = %hello.peer_id, reason = code, "connection denied by policy");
    // Legacy clients might interpret any HELLO_ACK as success.
    if hello.caps.iter().any(|c| c == CAP_CONNECTION_POLICY) {
        let header = serde_json::json!({
            "app_id": inner.app_id, "hub_id": inner.hub_id, "hub_version": HUB_VERSION,
            "accepted_peer_id": hello.peer_id, "heartbeat_interval_ms": 0,
            "caps": [CAP_CONNECTION_POLICY], "connection_error": code,
        });
        if let Ok(frame) = Frame::with_json_header(FrameType::HelloAck, &header, Bytes::new()) {
            let _ = tokio::time::timeout(
                inner.config.handshake_timeout,
                conn.writer.write_frame(&frame),
            )
            .await;
        }
    }
    spawn_close_writer(conn.writer);
}

async fn serve_paired_lan(
    listener: tokio::net::TcpListener,
    pairing: Arc<crate::pairing::Pairing>,
    inner: Arc<HubInner>,
) {
    use std::sync::Mutex as StdMutex;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    use tokio_tungstenite::tungstenite::http::StatusCode;
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Route {
        Ws,
        Pair,
    }

    let capacity = Arc::new(Semaphore::new(128));
    let pair_capacity = Arc::new(Semaphore::new(
        crate::wireless_pairing::MAX_CONCURRENT_PAIR_CONNS,
    ));
    loop {
        let connection = tokio::select! {
            _ = inner.shutdown.cancelled() => break,
            next = listener.accept() => next,
        };
        let Ok((stream, remote)) = connection else {
            continue;
        };
        let Ok(permit) = capacity.clone().try_acquire_owned() else {
            continue;
        };
        let pairing = pairing.clone();
        let acceptor = pairing.acceptor.clone();
        let pair_capacity = pair_capacity.clone();
        let inner = inner.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = stream.set_nodelay(true);
            let route_slot = Arc::new(StdMutex::new(None::<Route>));
            let pair_permit_slot = Arc::new(StdMutex::new(None));
            let route_cb = route_slot.clone();
            let pair_permit_cb = pair_permit_slot.clone();
            let pairing_cb = pairing.clone();
            let pair_cap_cb = pair_capacity.clone();
            let upgrade = async {
                let tls = acceptor.accept(stream).await.ok()?;
                let callback = move |req: &Request, resp: Response| match req.uri().path() {
                    "/ws" => {
                        *route_cb.lock().unwrap() = Some(Route::Ws);
                        Ok(resp)
                    }
                    "/pair" => {
                        if !pairing_cb.accepts_wireless_pairing() {
                            let mut e =
                                ErrorResponse::new(Some("wireless pairing not active".into()));
                            *e.status_mut() = StatusCode::FORBIDDEN;
                            return Err(e);
                        }
                        let Ok(pair_permit) = pair_cap_cb.clone().try_acquire_owned() else {
                            let mut e =
                                ErrorResponse::new(Some("too many pairing connections".into()));
                            *e.status_mut() = StatusCode::TOO_MANY_REQUESTS;
                            return Err(e);
                        };
                        *pair_permit_cb.lock().unwrap() = Some(pair_permit);
                        *route_cb.lock().unwrap() = Some(Route::Pair);
                        Ok(resp)
                    }
                    _ => {
                        let mut e = ErrorResponse::new(Some("not found".into()));
                        *e.status_mut() = StatusCode::NOT_FOUND;
                        Err(e)
                    }
                };
                let config = WebSocketConfig::default()
                    .max_message_size(Some(32 * 1024 * 1024))
                    .max_frame_size(Some(32 * 1024 * 1024));
                tokio_tungstenite::accept_hdr_async_with_config(tls, callback, Some(config))
                    .await
                    .ok()
            };
            let ws = tokio::select! {
                _ = inner.shutdown.cancelled() => return,
                res = tokio::time::timeout(inner.config.handshake_timeout, upgrade) => {
                    let Ok(Some(ws)) = res else { return; }; ws
                }
            };
            let route = *route_slot.lock().unwrap();
            match route {
                Some(Route::Pair) => {
                    let _pair_permit = pair_permit_slot.lock().unwrap().take();
                    crate::wireless_pairing::handle_pair_connection(
                        ws,
                        pairing,
                        remote,
                        inner.shutdown.child_token(),
                    )
                    .await;
                }
                Some(Route::Ws) => {
                    let meta = crate::ConnectionMeta {
                        adb_pairing: false,
                        wired_usb: false,
                        transport: TransportKind::Lan,
                        serial: None,
                        remote_addr: Some(remote.to_string()),
                    };
                    let conn = crate::transport::into_ws_frame_connection(
                        ws,
                        meta,
                        inner.shutdown.child_token(),
                    );
                    handle_connection(inner, conn, HandshakeSource::Tls, None).await;
                }
                None => {}
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandshakeSource {
    UsbAdapter,
    Tls,
    Other,
}

async fn handle_connection(
    inner: Arc<HubInner>,
    mut conn: InboundConnection,
    source: HandshakeSource,
    custom_group: Option<String>,
) {
    let pinned_listener = source == HandshakeSource::Tls;
    // 1. Await HELLO handshake within `handshake_timeout`.
    let hello_frame = tokio::select! {
        _ = inner.shutdown.cancelled() => return,
        _ = conn.disconnect.cancelled() => return,
        res = tokio::time::timeout(inner.config.handshake_timeout, conn.reader.read_frame()) => {
            match res {
                Ok(Ok(Some(f))) => f,
                Ok(Ok(None)) => {
                    debug!("connection closed before HELLO");
                    return;
                }
                Ok(Err(err)) => {
                    warn!(error = %err, "read error during HELLO handshake");
                    return;
                }
                Err(_) => {
                    warn!("HELLO handshake timed out");
                    return;
                }
            }
        }
    };

    if hello_frame.frame_type != FrameType::Hello {
        warn!(frame_type = ?hello_frame.frame_type, "expected HELLO as first frame");
        return;
    }

    // Check the product before looking up peer ids or attempting session resume.
    let incoming = match hello_frame.parse_header::<IncomingHello>() {
        Ok(h) if h.scoped.app_id.trim() != inner.app_id => {
            debug!("rejecting HELLO for another app_id");
            spawn_close_writer(conn.writer);
            return;
        }
        Ok(h)
            if !matches!(
                h.scoped.header.peer_id.trim(),
                "" | PEER_PC | PEER_BROADCAST
            ) =>
        {
            h
        }
        Ok(_) => {
            warn!("invalid peer_id in HELLO");
            return;
        }
        Err(err) => {
            warn!(error = %err, "failed to parse HELLO header");
            return;
        }
    };
    let hello = incoming.scoped.header;
    let peer_id = hello.peer_id.clone();
    let transport_kind = conn.meta.transport.clone();
    if inner.android_usb.as_ref().is_some_and(|cfg| {
        matches!(
            (cfg.mode, &transport_kind),
            (crate::AndroidUsbMode::Adb, TransportKind::Aoa)
                | (crate::AndroidUsbMode::Aoa, TransportKind::Adb)
        )
    }) {
        return reject_connection_policy(&inner, conn, &hello, "TRANSPORT_NOT_ALLOWED").await;
    }
    let policy = match SessionPolicy::negotiate(
        inner.connection.as_ref(),
        &hello,
        incoming.connection,
        &conn.meta,
    ) {
        Ok(policy) => policy,
        Err(code) => return reject_connection_policy(&inner, conn, &hello, code).await,
    };
    let physical =
        source == HandshakeSource::UsbAdapter && conn.meta.wired_usb && transport_kind.is_usb();
    let verified_usb = physical
        && hello.transport == transport_kind
        && (transport_kind != TransportKind::Adb || conn.meta.adb_pairing);
    if !pinned_listener && incoming.pairing_token.is_some() {
        return reject_connection_policy(&inner, conn, &hello, "TLS_REQUIRED").await;
    }
    let lan_is_loopback = conn.meta.remote_addr.as_deref()
        .filter(|_| transport_kind == TransportKind::Lan)
        .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
        .map(|addr| addr.ip().to_canonical().is_loopback());
    let proof = if pinned_listener {
        let granted = inner.pairing.as_ref().and_then(|store| {
            (hello.supports_reliable_failover()
                && hello.transport == TransportKind::Lan
                && hello.caps.iter().any(|c| c == crate::pairing::CAP))
            .then(|| store.authenticate(&hello, incoming.pairing_token.as_deref().unwrap_or("")))
            .flatten()
        });
        let Some(cancel) = granted else {
            return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
        };
        conn.disconnect = cancel;
        HandshakePairing::AuthenticatedLan
    } else if verified_usb {
        if let (Some(store), Some(public_key)) = (&inner.pairing, incoming.pairing_public_key) {
            if inner.pairing_methods.contains(&PairingMethod::Usb)
                && hello.caps.iter().any(|c| c == crate::pairing::CAP)
                && (store.has_peer(&hello.peer_id)
                    || policy.effective.as_ref().is_none_or(|p| p.allows("lan")))
            {
                let previous = store.current_enrollment(&hello.peer_id);
                let disconnected = conn.disconnect.clone();
                let result = tokio::select! {
                    _=inner.shutdown.cancelled() => return,
                    _=disconnected.cancelled() => return,
                    r=tokio::time::timeout(inner.config.handshake_timeout,crate::pairing::prove_installation(&store.id,&public_key,&mut conn)) => r,
                };
                match result {
                    Ok(Ok(true)) => HandshakePairing::WiredKey {
                        public_key,
                        previous,
                    },
                    Ok(Ok(false)) => HandshakePairing::None,
                    _ => return,
                }
            } else {
                HandshakePairing::None
            }
        } else {
            HandshakePairing::None
        }
    } else {
        if !physical && hello.caps.iter().any(|c| c == crate::pairing::CAP) {
            return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
        }
        if inner.pairing_mode == PairingMode::Required
            && !physical
            && lan_is_loopback != Some(true)
        {
            return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
        }
        HandshakePairing::None
    };
    if matches!(proof, HandshakePairing::None)
        && inner
            .pairing
            .as_ref()
            .is_some_and(|store| store.has_peer(&hello.peer_id))
    {
        return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
    }
    let secondary = match (incoming.path_id.as_deref(), incoming.join_hub_id.as_deref()) {
        (None, None) => false,
        (Some("secondary"), Some(hub))
            if hub == inner.hub_id
                && transport_kind == TransportKind::Lan
                && hello.transport == TransportKind::Lan
                && hello.supports_reliable_failover()
                && hello.caps.iter().any(|c| c == CAP_PARALLEL_LINKS) =>
        {
            true
        }
        _ => {
            spawn_close_writer(conn.writer);
            return;
        }
    };

    let group = connection_group(
        &transport_kind,
        conn.meta.wired_usb,
        custom_group.as_deref(),
    );
    if hello.supports_reliable_failover() {
        handle_reliable_connection(
            inner,
            conn,
            hello,
            transport_kind,
            group,
            secondary,
            policy,
            proof,
        )
        .await;
        return;
    }

    let link_id = inner.alloc_link_id();
    let handshake = inner.handshake_for(&peer_id);
    let gate = handshake.gate.lock().await;

    if !pinned_listener
        && !physical
        && lan_is_loopback == Some(false)
        && inner.pairing.is_some()
        && inner.registry.read().await.contains_peer(&peer_id)
    {
        spawn_close_writer(conn.writer);
        return;
    }

    // A legacy reconnect cannot silently discard a policy supplied by the Client.
    if inner
        .peer_sessions
        .read()
        .await
        .get(&peer_id)
        .is_some_and(|s| s.policy.requested.is_some())
    {
        return reject_connection_policy(&inner, conn, &hello, "POLICY_MISMATCH").await;
    }

    // S2 Part 2 + A3: Transport trust precedence -- a lower-trust transport (`lan`/`relay`/custom)
    // sending a legacy (non-reliable) HELLO must never hijack or attach to a `peer_id` that is
    // currently USB-protected (active USB link OR USB-authenticated reliable session in grace/failover).
    if !transport_kind.is_usb() {
        let sessions = inner.peer_sessions.read().await;
        let reg = inner.registry.read().await;
        if is_usb_protected(&sessions, &reg, &peer_id) {
            warn!(
                peer_id = %peer_id,
                transport = %transport_kind.as_str(),
                "rejecting lower-trust legacy HELLO while USB trust protection is active"
            );
            spawn_close_writer(conn.writer);
            return;
        }
    }

    // Send HELLO_ACK BEFORE touching any existing session or registry so a failed/aborted
    // handshake can never tear down an active peer connection.
    let lan_urls = inner.mobile_lan_hints().await;
    let ack = HelloAckHeader {
        hub_id: inner.hub_id.clone(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps: Vec::new(),
        last_rx_seq: 0,
        stream_rx_seqs: BTreeMap::new(),
        resumed: false,
    };
    let mut ack = policy.ack(&inner.app_id, ack, &conn.meta);
    if (matches!(proof, HandshakePairing::AuthenticatedLan) && conn.disconnect.is_cancelled())
        || !authorize_pairing(&inner, &hello, &conn.meta, &policy, &proof, &mut ack)
    {
        return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
    }
    let ack_frame = match Frame::with_json_header(FrameType::HelloAck, &ack, Bytes::new()) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "failed to build HELLO_ACK");
            return;
        }
    };
    if let Err(err) = tokio::time::timeout(
        inner.config.handshake_timeout,
        conn.writer.write_frame(&ack_frame),
    )
    .await
    .map_err(|_| ConnektError::Timeout(inner.config.handshake_timeout))
    .and_then(|r| r)
    {
        warn!(peer_id = %peer_id, error = %err, "failed to send HELLO_ACK");
        return;
    }

    // If this peer_id had a reliable session, cleanly tear it down only AFTER HELLO_ACK succeeds.
    // Re-check USB transport trust precedence atomically under `peer_sessions -> registry` so a
    // racing higher-trust USB session is never displaced by a lower-trust legacy connection.
    let stale_reliable_tokens: Option<Vec<CancellationToken>> = {
        let mut sessions = inner.peer_sessions.write().await;
        let mut reg = inner.registry.write().await;
        if !transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id) {
            warn!(
                peer_id = %peer_id,
                transport = %transport_kind.as_str(),
                "rejecting lower-trust legacy commit because USB trust protection became active"
            );
            spawn_close_writer(conn.writer);
            return;
        }
        if let Some(old) = sessions.remove(&peer_id) {
            old.cancel_grace_timer();
            old.session_cancel.cancel();
            let old_tokens = reg.force_remove_peer(&peer_id);
            Some(old_tokens)
        } else {
            None
        }
    };
    if let Some(old_tokens) = stale_reliable_tokens {
        for tok in old_tokens {
            tok.cancel();
        }
        inner.fail_pending_for_peer(&peer_id).await;
        inner.fail_streams_for_peer(&peer_id).await;
    }

    // Spawn dedicated dual-lane prioritized writer task for this link.
    let (out_tx, mut out_rx) = link_channel_with_byte_limit(
        inner.config.outbound_queue_capacity,
        inner.config.bulk_queue_capacity,
        inner.config.bulk_queue_max_bytes,
        inner.config.priority_payload_threshold,
        inner.config.high_priority_burst_limit,
    );
    let link_cancel = inner.shutdown.child_token();
    let writer_cancel = link_cancel.clone();
    let transport_disconnect = conn.disconnect.clone();
    let write_timeout = inner.config.write_timeout;
    let writer_inner = Arc::downgrade(&inner);
    let writer_peer_id = peer_id.clone();
    let mut writer = conn.writer;
    let writer_group = group.clone();

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = writer_cancel.cancelled() => break,
                _ = transport_disconnect.cancelled() => break,
                maybe_frame = out_rx.recv() => {
                    let Some(mut frame) = maybe_frame else { break; };
                    stamp_file_open_group(&mut frame, &writer_group);
                    if !is_valid_outbound_frame(&frame) {
                        warn!(
                            peer_id = %writer_peer_id,
                            header_len = frame.header.len(),
                            payload_len = frame.payload.len(),
                            "dropping invalid oversized outbound frame before write"
                        );
                        continue;
                    }
                    if frame.frame_type == FrameType::Req
                        && !writer_inner
                            .upgrade()
                            .is_some_and(|h| h.is_outbound_req_active(&writer_peer_id, frame.req_id))
                    {
                        debug!(
                            peer_id = %writer_peer_id,
                            req_id = frame.req_id,
                            "skipping expired unsent REQ before write"
                        );
                        continue;
                    }
                    let write_res = tokio::select! {
                        _ = writer_cancel.cancelled() => break,
                        _ = transport_disconnect.cancelled() => break,
                        res = tokio::time::timeout(write_timeout, writer.write_frame(&frame)) => res,
                    };
                    match write_res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            debug!(error = %err, "frame write failed; closing link writer");
                            writer_cancel.cancel();
                            break;
                        }
                        Err(_) => {
                            warn!(?write_timeout, "frame write timed out; tearing down stalled link");
                            writer_cancel.cancel();
                            break;
                        }
                    }
                }
            }
        }
        let _ = tokio::time::timeout(Duration::from_millis(500), writer.close()).await;
    });

    // Register link in PeerRegistry (verify no newer reliable session or higher-trust USB link raced in).
    let (register_outcome, legacy_peer_epoch) = {
        let sessions = inner.peer_sessions.read().await;
        let mut reg = inner.registry.write().await;
        if sessions.contains_key(&peer_id)
            || (!transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id))
        {
            link_cancel.cancel();
            drop(out_tx);
            return;
        }
        let key = reg
            .link_key(&peer_id, transport_kind.clone(), link_id, false)
            .with_policy(policy.effective.as_ref())
            .with_group(&group);
        let outcome = reg.register_path(
            hello,
            key,
            conn.meta.serial.clone(),
            out_tx.clone(),
            link_cancel.clone(),
        );
        let epoch = reg.peer_epoch(&peer_id).unwrap_or(0);
        (outcome, epoch)
    };
    let reply_target = ReplyTarget::Legacy {
        peer_id: peer_id.clone(),
        peer_epoch: legacy_peer_epoch,
        link_id,
    };

    drop(gate);
    drop(handshake);

    match register_outcome {
        RegisterOutcome::Online(info) => {
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                serial = ?info.serial,
                "peer online"
            );
            inner.emit_hub_event(HubEvent::PeerOnline(info));
        }
        RegisterOutcome::Updated {
            info,
            replaced_link_cancel,
        } => {
            if let Some(old_cancel) = replaced_link_cancel {
                old_cancel.cancel();
            }
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                active = %info.active_transport.as_str(),
                "peer links updated"
            );
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
        }
    }

    // Push fresh PEER_LIST snapshot to all peers.
    inner.broadcast_peer_list().await;

    // 2. Main session read loop with idle timeout.
    let observed_group: Arc<str> = Arc::from(group.as_str());
    let mut reader = conn.reader;
    loop {
        let mut next_frame = tokio::select! {
            _ = link_cancel.cancelled() => break,
            _ = conn.disconnect.cancelled() => break,
            res = tokio::time::timeout(inner.config.idle_timeout, reader.read_frame()) => {
                match res {
                    Ok(Ok(Some(f))) => f,
                    Ok(Ok(None)) => {
                        debug!(peer_id = %peer_id, transport = %transport_kind.as_str(), "peer closed connection");
                        break;
                    }
                    Ok(Err(err)) => {
                        debug!(peer_id = %peer_id, error = %err, "peer read error");
                        break;
                    }
                    Err(_) => {
                        warn!(peer_id = %peer_id, "peer idle timeout exceeded; closing link");
                        break;
                    }
                }
            }
        };

        stamp_file_open_group(&mut next_frame, &group);
        let source_group =
            (next_frame.frame_type == FrameType::StreamChunk).then(|| observed_group.clone());
        handle_inbound_frame(
            &inner,
            link_id,
            &transport_kind,
            &out_tx,
            &reply_target,
            source_group,
            next_frame,
        )
        .await;
    }

    // 3. Cleanup link & update registry IMMEDIATELY without blocking on a wedged socket writer.
    link_cancel.cancel();
    drop(out_tx);

    let handshake = inner.handshake_for(&peer_id);
    let gate = handshake.gate.lock().await;
    let unregister_outcome = inner
        .registry
        .write()
        .await
        .unregister_link(&peer_id, &transport_kind, link_id);

    // Give the writer task a brief window to close cleanly, then abort if still stuck in write().
    let writer_abort = writer_task.abort_handle();
    tokio::spawn(async move {
        if tokio::time::timeout(Duration::from_millis(200), writer_task)
            .await
            .is_err()
        {
            writer_abort.abort();
        }
    });

    if !matches!(unregister_outcome, UnregisterOutcome::Offline { .. }) {
        drop(gate);
    }
    match unregister_outcome {
        UnregisterOutcome::Noop => {
            inner.fail_streams_for_link(&peer_id, link_id).await;
        }
        UnregisterOutcome::Updated(info) => {
            info!(
                peer_id = %info.peer_id,
                active = %info.active_transport.as_str(),
                "peer link closed; failed over to remaining transport"
            );
            inner.fail_streams_for_link(&peer_id, link_id).await;
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Suspended(_) => {}
        UnregisterOutcome::Offline { peer_id } => {
            info!(peer_id = %peer_id, "peer offline");
            inner.fail_pending_for_peer(&peer_id).await;
            inner.fail_streams_for_peer(&peer_id).await;
            inner.emit_hub_event(HubEvent::PeerOffline { peer_id });
            inner.broadcast_peer_list().await;
        }
    }
}

fn spawn_close_writer(mut writer: Box<dyn FrameWriter>) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_millis(300), writer.close()).await;
    });
}

fn spawn_close_pipe_writer(writer: Arc<Mutex<Option<Box<dyn FrameWriter>>>>) {
    tokio::spawn(async move {
        if let Ok(mut guard) =
            tokio::time::timeout(Duration::from_millis(300), writer.lock()).await
        {
            if let Some(mut w) = guard.take() {
                let _ = tokio::time::timeout(Duration::from_millis(300), w.close()).await;
            }
        }
    });
}

/// Waits until `session.replay.stall_deadline(ack_stall_timeout)` truly elapses without ACK progress.
///
/// Re-evaluates `stall_deadline` whenever mid-write ACK progress arrives (`ack_progress_notify`)
/// OR when a timer expires, preventing false failover on slow healthy links that made ACK progress
/// while a subsequent write was blocked.
async fn wait_until_ack_stalled(session: &ReliablePeerSession, ack_stall_timeout: Duration) {
    loop {
        let next_deadline = {
            session
                .replay
                .lock()
                .unwrap()
                .stall_deadline(ack_stall_timeout)
                .map(tokio::time::Instant::from_std)
        };
        match next_deadline {
            None => {
                session.ack_progress_notify.notified().await;
            }
            Some(dl) => {
                if tokio::time::Instant::now() >= dl {
                    return;
                }
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(dl) => {}
                    _ = session.ack_progress_notify.notified() => {}
                }
            }
        }
    }
}

/// Spawns (at most one per pipe) background drainer for standby-pipe `PONG` heartbeats so a
/// stalled standby link NEVER blocks healthy active USB traffic, while sharing `pipe.writer`
/// mutex to preserve strict per-pipe write ordering if the standby pipe is promoted on failover.
fn enqueue_standby_pong(
    pipe: &PhysicalPipe,
    frame: Frame,
    session: &Arc<ReliablePeerSession>,
    write_timeout: Duration,
) {
    *pipe.standby_pong_pending.lock().unwrap() = Some(frame);
    if pipe
        .standby_pong_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let writer = pipe.writer.clone();
    let pending = pipe.standby_pong_pending.clone();
    let running = pipe.standby_pong_running.clone();
    let pipe_cancel = pipe.cancel.clone();
    let pipe_disconnect = pipe.disconnect.clone();
    let link_id = pipe.link_id;
    let transport = pipe.transport.clone();
    let session = session.clone();

    tokio::spawn(async move {
        loop {
            let next_pong = pending.lock().unwrap().take();
            let Some(pong_frame) = next_pong else {
                running.store(false, Ordering::Release);
                if pending.lock().unwrap().is_some()
                    && running
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            };

            let write_fut = async {
                let mut guard = writer.lock().await;
                let Some(w) = guard.as_mut() else {
                    return Err(ConnektError::Closed);
                };
                w.write_frame(&pong_frame).await
            };

            let write_ok = tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                _ = pipe_cancel.cancelled() => break,
                _ = pipe_disconnect.cancelled() => break,
                res = tokio::time::timeout(write_timeout, write_fut) => {
                    matches!(res, Ok(Ok(())))
                }
            };

            if !write_ok {
                warn!(
                    peer_id = %session.peer_id,
                    transport = %transport.as_str(),
                    ?write_timeout,
                    "standby pipe PONG write failed or timed out; detaching stalled standby link"
                );
                pipe_cancel.cancel();
                let _ = session.pipe_cmd_tx.send(PipeCommand::Detach { link_id });
                running.store(false, Ordering::Release);
                break;
            }
        }
    });
}

fn evict_pipe(pipes: &mut LinkSet<PhysicalPipe>, link_id: u64, session: &ReliablePeerSession) {
    let was_active = pipes.active().is_some_and(|p| p.link_id == link_id);
    session.remove_pong(link_id);
    let Some(removed) = pipes.remove(link_id) else {
        return; // A delayed close from a replaced connection.
    };
    removed.cancel.cancel();
    spawn_close_pipe_writer(removed.writer);
    session.active_pipes.store(pipes.len(), Ordering::Release);
    if was_active {
        let mut replay = session.replay.lock().unwrap();
        let acked = replay.acked_seq();
        replay.prepare_replay(acked);
        drop(replay);
        session.immediate_ack_needed.store(true, Ordering::Release);
    }
}

enum PipeWriteOutcome {
    Ok,
    PipeEvicted,
    SessionCancelled,
}

async fn write_frame_on_active_pipe(
    pipes: &mut LinkSet<PhysicalPipe>,
    active_id: u64,
    frame: &Frame,
    session: &ReliablePeerSession,
    write_timeout: Duration,
    ack_stall_timeout: Duration,
) -> PipeWriteOutcome {
    let has_standby = pipes.len() >= 2;
    let Some(pipe) = pipes.get(active_id) else {
        return PipeWriteOutcome::PipeEvicted;
    };
    let pipe_writer = pipe.writer.clone();
    let pipe_cancel = pipe.cancel.clone();
    let pipe_disconnect = pipe.disconnect.clone();

    let write_fut = async {
        let mut guard = pipe_writer.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(ConnektError::Closed);
        };
        if frame.frame_type == FrameType::StreamOpen {
            let mut open = frame.clone();
            stamp_file_open_group(&mut open, &pipe.group);
            writer.write_frame(&open).await
        } else {
            writer.write_frame(frame).await
        }
    };

    let res = tokio::select! {
        biased;
        _ = session.session_cancel.cancelled() => return PipeWriteOutcome::SessionCancelled,
        _ = pipe_cancel.cancelled() => Err(()),
        _ = pipe_disconnect.cancelled() => Err(()),
        _ = wait_until_ack_stalled(session, ack_stall_timeout), if has_standby => {
            warn!(
                peer_id = %session.peer_id,
                transport = %pipe.transport.as_str(),
                "active link stalled without ACK during write; failing over to standby"
            );
            Err(())
        }
        io_res = tokio::time::timeout(write_timeout, write_fut) => {
            match io_res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => {
                    debug!(
                        peer_id = %session.peer_id,
                        transport = %pipe.transport.as_str(),
                        error = %err,
                        "reliable pipe write failed; failing over"
                    );
                    Err(())
                }
                Err(_) => {
                    warn!(
                        peer_id = %session.peer_id,
                        transport = %pipe.transport.as_str(),
                        ?write_timeout,
                        "reliable pipe write timed out; failing over"
                    );
                    Err(())
                }
            }
        }
    };

    if res.is_err() {
        evict_pipe(pipes, active_id, session);
        PipeWriteOutcome::PipeEvicted
    } else {
        PipeWriteOutcome::Ok
    }
}

fn apply_pipe_command(
    cmd: PipeCommand,
    pipes: &mut LinkSet<PhysicalPipe>,
    session: &ReliablePeerSession,
) {
    match cmd {
        PipeCommand::Attach {
            key,
            pipe,
            remote_last_rx_seq,
            remote_stream_rx_seqs: _,
            session_resumed,
        } => {
            let prev_active_link_id = pipes.active().map(|p| p.link_id);
            if let Some(old) = pipes.insert(key, pipe) {
                session.remove_pong(old.link_id);
                old.cancel.cancel();
                spawn_close_pipe_writer(old.writer);
            }
            session.active_pipes.store(pipes.len(), Ordering::Release);
            let new_active_link_id = pipes.active().map(|p| p.link_id);
            let active_pipe_changed = prev_active_link_id != new_active_link_id;
            let mut replay = session.replay.lock().unwrap();
            if session_resumed {
                if remote_last_rx_seq > replay.last_sent_seq() {
                    warn!(
                        peer_id = %session.peer_id,
                        remote_last_rx_seq,
                        last_sent_seq = replay.last_sent_seq(),
                        "ignoring out-of-range last_rx_seq during session resume"
                    );
                }
                if active_pipe_changed {
                    replay.prepare_replay(remote_last_rx_seq);
                    session.immediate_ack_needed.store(true, Ordering::Release);
                } else {
                    replay.on_ack(remote_last_rx_seq);
                }
            } else if active_pipe_changed && prev_active_link_id.is_some() {
                let acked = replay.acked_seq();
                replay.prepare_replay(acked);
                session.immediate_ack_needed.store(true, Ordering::Release);
            }
        }
        PipeCommand::Detach { link_id } => evict_pipe(pipes, link_id, session),
    }
}

async fn run_reliable_session_pump(
    inner: Weak<HubInner>,
    session: Arc<ReliablePeerSession>,
    mut out_rx: LinkRx,
    mut pipe_cmd_rx: mpsc::UnboundedReceiver<PipeCommand>,
    write_timeout: Duration,
    ack_stall_timeout: Duration,
) {
    let mut pipes = LinkSet::<PhysicalPipe>::new();
    let mut ack_flush_deadline: Option<tokio::time::Instant> = None;
    let mut deferred_high: Option<Frame> = None;
    let mut deferred_bulk: Option<Frame> = None;

    let should_skip_frame = |frame: &Frame| -> bool {
        if !is_valid_outbound_frame(frame) {
            warn!(
                peer_id = %session.peer_id,
                header_len = frame.header.len(),
                payload_len = frame.payload.len(),
                "dropping invalid oversized outbound frame before replay buffer"
            );
            return true;
        }
        if frame.frame_type == FrameType::Req
            && !inner
                .upgrade()
                .is_some_and(|h| h.is_outbound_req_active(&session.peer_id, frame.req_id))
        {
            debug!(
                peer_id = %session.peer_id,
                req_id = frame.req_id,
                "skipping expired unsent REQ before sequencing"
            );
            return true;
        }
        false
    };

    loop {
        if session.session_cancel.is_cancelled() {
            break;
        }

        // 1. Drain any pending attach/detach commands immediately.
        while let Ok(cmd) = pipe_cmd_rx.try_recv() {
            apply_pipe_command(cmd, &mut pipes, &session);
        }

        // 2. If suspended (0 physical pipes), park without pulling from `out_rx` or replay queue.
        if pipes.is_empty() {
            session.clear_pongs();
            ack_flush_deadline = None;
            tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                maybe_cmd = pipe_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => apply_pipe_command(cmd, &mut pipes, &session),
                        None => break,
                    }
                }
            }
            continue;
        }

        let active_pipe = pipes.active().unwrap();
        let active_id = active_pipe.link_id;

        // 3. Proactive half-open blackhole detection when a standby backup pipe is available.
        let has_standby = pipes.len() >= 2;
        if has_standby {
            let stalled = session
                .replay
                .lock()
                .unwrap()
                .stall_duration()
                .is_some_and(|d| d >= ack_stall_timeout);
            if stalled {
                warn!(
                    peer_id = %session.peer_id,
                    transport = %active_pipe.transport.as_str(),
                    ?ack_stall_timeout,
                    "active transport made no ACK progress while standby is available; failing over"
                );
                evict_pipe(&mut pipes, active_id, &session);
                continue;
            }
        }

        // 4. Priority 0a: Immediate cumulative ACK or elapsed 20ms periodic ACK flush.
        //    Runs before targeted PONGs so heartbeat bursts can never starve ACKs.
        let ack_to_send = if session.immediate_ack_needed.swap(false, Ordering::AcqRel) {
            let mut inbound = session.inbound.lock().unwrap();
            let seq = inbound.last_contiguous_seq();
            inbound.mark_ack_sent(seq);
            ack_flush_deadline = None;
            Some(seq)
        } else {
            let has_pending = session.inbound.lock().unwrap().has_pending_ack();
            if has_pending {
                let now = tokio::time::Instant::now();
                let dl = *ack_flush_deadline.get_or_insert(now + ACK_FLUSH_INTERVAL);
                if now >= dl {
                    ack_flush_deadline = None;
                    session.inbound.lock().unwrap().take_pending_periodic_ack()
                } else {
                    None
                }
            } else {
                ack_flush_deadline = None;
                None
            }
        };

        if let Some(ack_seq) = ack_to_send {
            let ack_frame = Frame::ack(ack_seq);
            match write_frame_on_active_pipe(
                &mut pipes,
                active_id,
                &ack_frame,
                &session,
                write_timeout,
                ack_stall_timeout,
            )
            .await
            {
                PipeWriteOutcome::Ok => {}
                PipeWriteOutcome::PipeEvicted => {
                    session.immediate_ack_needed.store(true, Ordering::Release);
                    continue;
                }
                PipeWriteOutcome::SessionCancelled => break,
            }
        }

        // 5. Flush at most ONE coalesced targeted PONG per loop turn onto the exact physical pipe
        //    that sent PING. Standby-pipe PONGs run on an isolated per-pipe background task (sharing
        //    the pipe's writer lock for ordering) so a stalled standby Wi-Fi link NEVER blocks
        //    healthy active USB business traffic.
        if let Some((target_link_id, frame)) = session.pop_one_pong() {
            if let Some(target) = pipes.get(target_link_id) {
                if target_link_id == active_id {
                    match write_frame_on_active_pipe(
                        &mut pipes,
                        active_id,
                        &frame,
                        &session,
                        write_timeout,
                        ack_stall_timeout,
                    )
                    .await
                    {
                        PipeWriteOutcome::Ok => {}
                        PipeWriteOutcome::PipeEvicted => continue,
                        PipeWriteOutcome::SessionCancelled => break,
                    }
                } else {
                    enqueue_standby_pong(target, frame, &session, write_timeout);
                }
            }
        }

        let active_pipe = pipes.active().unwrap();
        let active_id = active_pipe.link_id;

        // 6. Priority 0b: Drain unacknowledged replay frames in strict ascending seq order BEFORE
        //    pulling any new frames from `out_rx`.
        let next_replay = session.replay.lock().unwrap().pop_replay();
        if let Some(replay_frame) = next_replay {
            match write_frame_on_active_pipe(
                &mut pipes,
                active_id,
                &replay_frame,
                &session,
                write_timeout,
                ack_stall_timeout,
            )
            .await
            {
                PipeWriteOutcome::Ok => {}
                PipeWriteOutcome::PipeEvicted => {}
                PipeWriteOutcome::SessionCancelled => break,
            }
            continue;
        }

        // 7. Priority 1: Check deferred next-frame candidates (respecting exact next-frame byte
        //    budget in OutboundReplayBuffer) before pulling from `out_rx`.
        if let Some(ref f) = deferred_high {
            if should_skip_frame(f) {
                deferred_high = None;
                continue;
            }
        }
        if let Some(ref f) = deferred_bulk {
            if should_skip_frame(f) {
                deferred_bulk = None;
                continue;
            }
        }

        let ready_deferred = {
            let replay = session.replay.lock().unwrap();
            if deferred_high
                .as_ref()
                .is_some_and(|f| replay.can_fit_new_high(frame_accounted_bytes(f)))
            {
                deferred_high.take().map(|frame| (frame, true))
            } else if deferred_bulk
                .as_ref()
                .is_some_and(|f| replay.can_fit_new_bulk(frame_accounted_bytes(f)))
            {
                deferred_bulk.take().map(|frame| (frame, false))
            } else {
                None
            }
        };

        let (can_bulk, can_high) = {
            let replay = session.replay.lock().unwrap();
            (replay.can_send_new_bulk(), replay.can_send_new_high())
        };
        let allow_high = deferred_high.is_none() && can_high;
        let allow_bulk = deferred_bulk.is_none() && can_bulk;

        // Non-blocking fast pull from `out_rx` BEFORE checking `has_pending_pongs()` or entering
        // the biased `select!` (where stored `wake_notify` permits from incoming `PING`s sit ahead
        // of `out_rx`). Guarantees strict 1:1 PONG-to-business interleaving under sustained or
        // dual-pipe `PING` floods while still flushing all pending PONGs immediately when idle.
        let fast_pulled = if ready_deferred.is_some() {
            ready_deferred
        } else if allow_high {
            loop {
                let candidate = if allow_bulk {
                    out_rx.try_recv_with_priority()
                } else {
                    out_rx.try_recv_high().map(|frame| (frame, true))
                };
                match candidate {
                    Some((frame, _)) if should_skip_frame(&frame) => continue,
                    other => break other,
                }
            }
        } else {
            None
        };

        let (raw_frame, is_high) = if let Some(frame) = fast_pulled {
            frame
        } else {
            if session.has_pending_pongs() {
                continue;
            }

            let active_cancel = active_pipe.cancel.clone();
            let active_disconnect = active_pipe.disconnect.clone();

            let next_frame: Option<(Frame, bool)> = tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                maybe_cmd = pipe_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => apply_pipe_command(cmd, &mut pipes, &session),
                        None => break,
                    }
                    continue;
                }
                _ = active_cancel.cancelled() => {
                    evict_pipe(&mut pipes, active_id, &session);
                    continue;
                }
                _ = active_disconnect.cancelled() => {
                    evict_pipe(&mut pipes, active_id, &session);
                    continue;
                }
                _ = session.wake_notify.notified() => {
                    continue;
                }
                _ = wait_until_ack_stalled(&session, ack_stall_timeout), if has_standby => {
                    warn!(
                        peer_id = %session.peer_id,
                        transport = %active_pipe.transport.as_str(),
                        ?ack_stall_timeout,
                        "active transport idle-stalled without ACK; failing over to standby"
                    );
                    evict_pipe(&mut pipes, active_id, &session);
                    continue;
                }
                _ = async {
                    if let Some(dl) = ack_flush_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if ack_flush_deadline.is_some() => {
                    continue;
                }
                maybe_frame = async {
                    if allow_bulk {
                        out_rx.recv_with_priority().await
                    } else {
                        out_rx.recv_high_only().await.map(|frame| (frame, true))
                    }
                }, if allow_high => maybe_frame,
            };

            let Some((frame, high)) = next_frame else {
                break;
            };
            if should_skip_frame(&frame) {
                continue;
            }
            (frame, high)
        };

        // Stamp monotonic `seq` and record in bounded replay buffer BEFORE writing to socket,
        // checking exact next-frame byte budget so a large frame cannot overshoot `max_replay_bytes`.
        let wire_frame = if raw_frame.is_reliable_business_frame() {
            let bytes = frame_accounted_bytes(&raw_frame);
            let mut replay = session.replay.lock().unwrap();
            if is_high && !replay.can_fit_new_high(bytes) {
                drop(replay);
                deferred_high = Some(raw_frame);
                continue;
            }
            if !is_high && !replay.can_fit_new_bulk(bytes) {
                drop(replay);
                deferred_bulk = Some(raw_frame);
                continue;
            }
            replay.stamp_and_record(raw_frame)
        } else {
            raw_frame
        };

        match write_frame_on_active_pipe(
            &mut pipes,
            active_id,
            &wire_frame,
            &session,
            write_timeout,
            ack_stall_timeout,
        )
        .await
        {
            PipeWriteOutcome::Ok => {}
            PipeWriteOutcome::PipeEvicted => {}
            PipeWriteOutcome::SessionCancelled => break,
        }
    }

    // Session terminated: close all remaining physical pipes cleanly.
    session.clear_pongs();
    for pipe in pipes.into_values() {
        pipe.cancel.cancel();
        spawn_close_pipe_writer(pipe.writer);
    }
    session.active_pipes.store(0, Ordering::Release);
}

const MULTIPATH_WORKER_STREAM_CAPACITY: usize = 64;
const MULTIPATH_PING_PROBE_INTERVAL: Duration = Duration::from_secs(2);

struct PipeWorker {
    link_id: u64,
    transport: TransportKind,
    ctrl_tx: mpsc::UnboundedSender<Frame>,
    lane0_tx: mpsc::UnboundedSender<(Frame, usize)>,
    stream_tx: mpsc::Sender<(Frame, usize)>,
    queued_bytes: Arc<AtomicU64>,
    cancel: CancellationToken,
}

fn spawn_multipath_pipe_worker(
    pipe: PhysicalPipe,
    session: &Arc<ReliablePeerSession>,
    mp: &Arc<MultipathController>,
    write_timeout: Duration,
    worker_ready: Arc<Notify>,
) -> PipeWorker {
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<Frame>();
    let (lane0_tx, mut lane0_rx) = mpsc::unbounded_channel::<(Frame, usize)>();
    let (stream_tx, mut stream_rx) =
        mpsc::channel::<(Frame, usize)>(MULTIPATH_WORKER_STREAM_CAPACITY);

    let link_id = pipe.link_id;
    let transport = pipe.transport.clone();
    let queued_bytes = pipe.queued_bytes.clone();
    let cancel = pipe.cancel.clone();
    let disconnect = pipe.disconnect.clone();

    let burst_limit = session.high_priority_burst_limit;
    let worker_peer_id = session.peer_id.clone();
    let worker_transport = transport.clone();
    let worker_group = pipe.group;
    let worker_queued = queued_bytes.clone();
    let worker_cancel = cancel.clone();
    let worker_disconnect = disconnect.clone();
    let worker_writer = pipe.writer;
    let worker_pipe_cmd = session.pipe_cmd_tx.clone();
    let worker_wake = session.wake_notify.clone();
    let worker_mp = mp.clone();

    tokio::spawn(async move {
        let mut writer_opt = {
            let mut guard = worker_writer.lock().await;
            guard.take()
        };
        let Some(mut writer) = writer_opt.take() else {
            return;
        };
        let mut failed = false;
        let mut ordinary_streak = 0usize;
        loop {
            let yield_to_stream =
                burst_limit > 0 && ordinary_streak >= burst_limit && !stream_rx.is_empty();
            let next_item: Option<(Frame, usize, bool)> = tokio::select! {
                biased;
                _ = worker_cancel.cancelled() => None,
                _ = worker_disconnect.cancelled() => None,
                ctrl = ctrl_rx.recv() => ctrl.map(|f| (f, 0, false)),
                l0 = lane0_rx.recv(), if !yield_to_stream => l0.map(|(f, b)| (f, b, false)),
                st = stream_rx.recv() => st.map(|(f, b)| (f, b, true)),
            };
            let Some((mut frame, bytes, is_stream)) = next_item else {
                break;
            };
            stamp_file_open_group(&mut frame, &worker_group);
            if is_stream {
                ordinary_streak = 0;
                worker_ready.notify_one();
            } else if bytes > 0 {
                ordinary_streak = ordinary_streak.saturating_add(1);
            }
            let write_res = tokio::select! {
                biased;
                _ = worker_cancel.cancelled() => Err(ConnektError::Closed),
                _ = worker_disconnect.cancelled() => Err(ConnektError::Closed),
                res = tokio::time::timeout(write_timeout, writer.write_frame(&frame)) => {
                    res.map_err(|_| ConnektError::Timeout(write_timeout)).and_then(|r| r)
                }
            };
            if bytes > 0 {
                let _ = worker_queued.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    Some(cur.saturating_sub(bytes as u64))
                });
            }
            if let Err(err) = write_res {
                debug!(
                    peer_id = %worker_peer_id,
                    transport = %worker_transport.as_str(),
                    error = %err,
                    "multipath pipe write failed; detaching link"
                );
                failed = true;
                break;
            }
            worker_mp.scheduler.lock().unwrap().record_wire_tx(
                link_id,
                frame.wire_len(),
                Instant::now(),
            );
        }
        worker_queued.store(0, Ordering::Release);
        spawn_close_writer(writer);
        if failed {
            worker_mp.scheduler.lock().unwrap().set_healthy(link_id, false);
            worker_cancel.cancel();
            let _ = worker_pipe_cmd.send(PipeCommand::Detach { link_id });
            worker_wake.notify_one();
        }
    });

    PipeWorker {
        link_id,
        transport,
        ctrl_tx,
        lane0_tx,
        stream_tx,
        queued_bytes,
        cancel,
    }
}

fn evict_multipath_worker(
    workers: &mut LinkSet<PipeWorker>,
    link_id: u64,
    session: &Arc<ReliablePeerSession>,
    mp: &Arc<MultipathController>,
) {
    if let Some(removed) = workers.remove(link_id) {
        session.remove_pong(removed.link_id);
        removed.cancel.cancel();
        removed.queued_bytes.store(0, Ordering::Release);
        session.active_pipes.store(workers.len(), Ordering::Release);
        mp.scheduler.lock().unwrap().remove_link(link_id);
        let replayed = {
            let mut st = mp.state.lock().unwrap();
            let count = st.prepare_replays_for_evicted_link(link_id);
            if !workers.is_empty() {
                // Re-transmit cumulative ACKs for every open domain on surviving link(s) so any
                // ACK that was lost in flight on the evicted link recovers immediately.
                st.queue_all_immediate_acks();
            }
            count
        };
        if replayed > 0 && !workers.is_empty() {
            debug!(
                peer_id = %session.peer_id,
                transport = %removed.transport.as_str(),
                replayed,
                remaining_links = workers.len(),
                "evicted multipath link; scheduled replay on surviving links"
            );
        }
    }
}

fn apply_multipath_pipe_command(
    cmd: PipeCommand,
    workers: &mut LinkSet<PipeWorker>,
    session: &Arc<ReliablePeerSession>,
    mp: &Arc<MultipathController>,
    write_timeout: Duration,
    worker_ready: &Arc<Notify>,
) {
    match cmd {
        PipeCommand::Attach {
            key,
            pipe,
            remote_last_rx_seq,
            remote_stream_rx_seqs,
            session_resumed,
        } => {
            let was_empty = workers.is_empty();
            let link_id = pipe.link_id;
            let transport = pipe.transport.clone();
            let queued = pipe.queued_bytes.clone();
            mp.scheduler
                .lock()
                .unwrap()
                .add_link(link_id, transport, pipe.group.clone(), queued);
            let worker =
                spawn_multipath_pipe_worker(pipe, session, mp, write_timeout, worker_ready.clone());
            if let Some(old) = workers.insert(key, worker) {
                session.remove_pong(old.link_id);
                old.cancel.cancel();
                old.queued_bytes.store(0, Ordering::Release);
                mp.scheduler.lock().unwrap().remove_link(old.link_id);
                mp.state
                    .lock()
                    .unwrap()
                    .prepare_replays_for_evicted_link(old.link_id);
            }
            session.active_pipes.store(workers.len(), Ordering::Release);
            if session_resumed {
                let now = Instant::now();
                let mut finished_streams = Vec::new();
                {
                    let mut state = mp.state.lock().unwrap();
                    if was_empty {
                        state.prepare_all_replays(remote_last_rx_seq, &remote_stream_rx_seqs);
                        state.queue_all_immediate_acks();
                    } else {
                        let _ = state.on_ack(0, remote_last_rx_seq, now);
                        for (&sid, &seq) in &remote_stream_rx_seqs {
                            let (_, _, _, _, finished_stream) = state.on_ack(sid, seq, now);
                            if let Some(finished_sid) = finished_stream {
                                finished_streams.push(finished_sid);
                            }
                        }
                    }
                }
                if !finished_streams.is_empty() {
                    let mut sched = mp.scheduler.lock().unwrap();
                    for finished_sid in finished_streams {
                        sched.remove_stream(finished_sid);
                    }
                }
            }
        }
        PipeCommand::Detach { link_id } => evict_multipath_worker(workers, link_id, session, mp),
    }
}

async fn run_multipath_session_pump(
    inner: Weak<HubInner>,
    session: Arc<ReliablePeerSession>,
    mp: Arc<MultipathController>,
    mut out_rx: LinkRx,
    mut pipe_cmd_rx: mpsc::UnboundedReceiver<PipeCommand>,
    write_timeout: Duration,
    ack_stall_timeout: Duration,
) {
    const MAX_DEFERRED_BULK_PER_DOMAIN: usize = 4;
    const MAX_DEFERRED_BULK_TOTAL: usize = 16;

    let mut workers = LinkSet::<PipeWorker>::new();
    let worker_ready = Arc::new(Notify::new());
    let mut ack_flush_deadline: Option<tokio::time::Instant> = None;
    let mut last_probe: Option<(u64, Option<Instant>, Instant)> = None;
    let mut deferred_replay = BTreeMap::<u32, Frame>::new();
    let mut deferred_high: Option<Frame> = None;
    let mut deferred_bulk_by_domain: BTreeMap<u32, VecDeque<Frame>> = BTreeMap::new();
    let mut deferred_bulk_total: usize = 0;
    let mut deferred_bulk_rr_cursor: u32 = 0;
    let mut ping_probe_interval = tokio::time::interval(MULTIPATH_PING_PROBE_INTERVAL);
    ping_probe_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let push_deferred_bulk =
        |map: &mut BTreeMap<u32, VecDeque<Frame>>,
         total: &mut usize,
         domain: u32,
         frame: Frame,
         to_front: bool| {
            let entry = map.entry(domain).or_default();
            if to_front {
                entry.push_front(frame);
            } else {
                entry.push_back(frame);
            }
            *total += 1;
        };

    let should_skip_frame = |frame: &Frame| -> bool {
        if !is_valid_outbound_frame(frame) {
            warn!(
                peer_id = %session.peer_id,
                header_len = frame.header.len(),
                payload_len = frame.payload.len(),
                "dropping invalid oversized outbound frame before multipath replay buffer"
            );
            return true;
        }
        if frame.frame_type == FrameType::Req
            && !inner
                .upgrade()
                .is_some_and(|h| h.is_outbound_req_active(&session.peer_id, frame.req_id))
        {
            debug!(
                peer_id = %session.peer_id,
                req_id = frame.req_id,
                "skipping expired unsent REQ before sequencing"
            );
            return true;
        }
        false
    };

    loop {
        if session.session_cancel.is_cancelled() {
            break;
        }

        // 1. Drain any pending attach/detach commands immediately.
        while let Ok(cmd) = pipe_cmd_rx.try_recv() {
            apply_multipath_pipe_command(
                cmd,
                &mut workers,
                &session,
                &mp,
                write_timeout,
                &worker_ready,
            );
        }

        // 2. If suspended (0 physical pipes), park without pulling from `out_rx` or replay queues.
        if workers.is_empty() {
            session.clear_pongs();
            ack_flush_deadline = None;
            tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                maybe_cmd = pipe_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => apply_multipath_pipe_command(
                            cmd,
                            &mut workers,
                            &session,
                            &mp,
                            write_timeout,
                            &worker_ready,
                        ),
                        None => break,
                    }
                }
            }
            continue;
        }

        let now = Instant::now();

        // Check ACK progress even on the last link. A dropped final ACK gets a
        // replay probe before detaching; subsequent recovery uses the same session.
        let active_ids = workers.link_ids();
        let stalled = mp
            .state
            .lock()
            .unwrap()
            .stalled_links(ack_stall_timeout, &active_ids);
        let mut evicted = false;
        for link_id in stalled {
            if workers.len() == 1 {
                let mut state = mp.state.lock().unwrap();
                let progress = state.last_ack_at(link_id);
                match last_probe {
                    Some((id, ack, retry_at)) if id == link_id && ack == progress => {
                        if now < retry_at {
                            continue;
                        }
                    }
                    _ => {
                        state.probe_unacknowledged();
                        last_probe = Some((link_id, progress, now + ack_stall_timeout));
                        continue;
                    }
                }
            }
            warn!(peer_id = %session.peer_id, link_id, ?ack_stall_timeout, "link stopped acknowledging business data; detaching");
            evict_multipath_worker(&mut workers, link_id, &session, &mp);
            evicted = true;
        }
        if evicted {
            continue;
        }

        // 4. Priority 0a: Immediate and periodic domain-scoped ACKs on the lowest-latency link.
        let acks_to_send = {
            let mut st = mp.state.lock().unwrap();
            let mut acks = st.take_immediate_acks();
            if st.has_pending_periodic_ack() {
                let t_now = tokio::time::Instant::now();
                let dl = *ack_flush_deadline.get_or_insert(t_now + ACK_FLUSH_INTERVAL);
                if t_now >= dl {
                    ack_flush_deadline = None;
                    acks.extend(st.take_pending_periodic_acks());
                }
            } else {
                ack_flush_deadline = None;
            }
            acks
        };
        if !acks_to_send.is_empty() {
            let fallback_link = mp
                .scheduler
                .lock()
                .unwrap()
                .select_lane0_link(now)
                .or_else(|| workers.active().map(|w| w.link_id));
            for (domain, ack_seq, preferred_link) in acks_to_send {
                let target_link = preferred_link
                    .filter(|id| workers.get(*id).is_some())
                    .or(fallback_link);
                if let Some(worker) = target_link.and_then(|id| workers.get(id)) {
                    let ack_frame = Frame::ack_for_stream(domain, ack_seq);
                    let _ = worker.ctrl_tx.send(ack_frame);
                }
            }
        }

        // 5. Flush pending targeted PONGs onto their exact physical link (non-blocking).
        while let Some((target_link_id, pong_frame)) = session.pop_one_pong() {
            if let Some(worker) = workers.get(target_link_id) {
                let _ = worker.ctrl_tx.send(pong_frame);
            }
        }

        // 6. Priority 0b: Drain replay frames (Lane 0 first, then streams) without blocking Lane 0
        //    if a stream worker queue is temporarily saturated.
        let mut blocked_replays = HashSet::new();
        loop {
            let parked = deferred_replay.keys().copied().find(|id| !blocked_replays.contains(id));
            let candidate = match parked {
                Some(id) => deferred_replay.remove(&id).map(|frame| (id, frame)),
                None => mp.state.lock().unwrap().pop_next_replay(&blocked_replays),
            };
            let Some((domain, replay_frame)) = candidate else {
                break;
            };
            let target_id = if domain == 0 {
                mp.scheduler
                    .lock()
                    .unwrap()
                    .select_lane0_link(now)
                    .or_else(|| workers.active().map(|w| w.link_id))
            } else {
                mp.scheduler
                    .lock()
                    .unwrap()
                    .select_stream_link(domain, now)
                    .map(|(id, _)| id)
                    .or_else(|| workers.active().map(|w| w.link_id))
            };
            let Some(link_id) = target_id else {
                deferred_replay.insert(domain, replay_frame);
                blocked_replays.insert(domain);
                continue;
            };
            let Some(worker) = workers.get(link_id) else {
                deferred_replay.insert(domain, replay_frame);
                blocked_replays.insert(domain);
                continue;
            };
            let bytes = frame_accounted_bytes(&replay_frame);
            let replay_seq = replay_frame.seq;
            let replay_now = Instant::now();
            if domain == 0 {
                worker
                    .queued_bytes
                    .fetch_add(bytes as u64, Ordering::AcqRel);
                if worker.lane0_tx.send((replay_frame, bytes)).is_err() {
                    let _ = worker.queued_bytes.fetch_update(
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(bytes as u64)),
                    );
                    mp.state
                        .lock()
                        .unwrap()
                        .record_replay_sent(0, replay_seq, link_id, replay_now);
                    evict_multipath_worker(&mut workers, link_id, &session, &mp);
                    break;
                }
                mp.state
                    .lock()
                    .unwrap()
                    .record_replay_sent(0, replay_seq, link_id, replay_now);
            } else {
                match worker.stream_tx.clone().try_reserve_owned() {
                    Ok(permit) => {
                        worker.queued_bytes.fetch_add(bytes as u64, Ordering::AcqRel);
                        permit.send((replay_frame, bytes));
                        mp.state
                            .lock()
                            .unwrap()
                            .record_replay_sent(domain, replay_seq, link_id, replay_now);
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        deferred_replay.insert(domain, replay_frame);
                        blocked_replays.insert(domain);
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        mp.state
                            .lock()
                            .unwrap()
                            .record_replay_sent(domain, replay_seq, link_id, replay_now);
                        evict_multipath_worker(&mut workers, link_id, &session, &mp);
                        break;
                    }
                }
            }
        }
        if workers.is_empty() {
            continue;
        }

        // 7. Priority 1: Check deferred candidates & pull next frame from `out_rx`.
        if let Some(ref f) = deferred_high {
            if should_skip_frame(f) {
                deferred_high = None;
                continue;
            }
        }
        if deferred_bulk_total > 0 {
            deferred_bulk_by_domain.retain(|_, q| {
                let before = q.len();
                q.retain(|f| !should_skip_frame(f));
                deferred_bulk_total = deferred_bulk_total.saturating_sub(before - q.len());
                !q.is_empty()
            });
        }

        let ready_deferred: Option<(Frame, bool, bool)> = {
            let active_links = workers.len().max(1);
            let st = mp.state.lock().unwrap();
            if deferred_high
                .as_ref()
                .is_some_and(|f| st.can_fit_new_high(frame_accounted_bytes(f)))
            {
                deferred_high.take().map(|frame| (frame, true, true))
            } else if deferred_bulk_total > 0 {
                let sched = mp.scheduler.lock().unwrap();
                let is_domain_ready = |&dom: &u32, q: &VecDeque<Frame>| -> bool {
                    let Some(f) = q.front() else {
                        return false;
                    };
                    if deferred_replay.contains_key(&dom)
                        || st.has_pending_replay_for(dom)
                    {
                        return false;
                    }
                    if !st.can_fit_new_bulk(dom, frame_accounted_bytes(f), active_links) {
                        return false;
                    }
                    if dom == 0 {
                        return true;
                    }
                    // Ensure the target link's stream queue actually has capacity before
                    // taking a deferred frame, without mutating stream affinity.
                    let target_link = sched.peek_stream_link(dom);
                    target_link
                        .and_then(|id| workers.get(id))
                        .is_none_or(|w| w.stream_tx.capacity() > 0)
                };
                let chosen_dom = deferred_bulk_by_domain
                    .range((
                        std::ops::Bound::Excluded(deferred_bulk_rr_cursor),
                        std::ops::Bound::Unbounded,
                    ))
                    .find(|(dom, q)| is_domain_ready(dom, q))
                    .or_else(|| {
                        deferred_bulk_by_domain
                            .range(..=deferred_bulk_rr_cursor)
                            .find(|(dom, q)| is_domain_ready(dom, q))
                    })
                    .map(|(&dom, _)| dom);
                drop(sched);
                if let Some(dom) = chosen_dom {
                    deferred_bulk_rr_cursor = dom;
                    let frame = deferred_bulk_by_domain
                        .get_mut(&dom)
                        .and_then(|q| q.pop_front());
                    if deferred_bulk_by_domain
                        .get(&dom)
                        .is_some_and(|q| q.is_empty())
                    {
                        deferred_bulk_by_domain.remove(&dom);
                    }
                    frame.map(|f| {
                        deferred_bulk_total = deferred_bulk_total.saturating_sub(1);
                        (f, false, true)
                    })
                } else {
                    None
                }
            } else {
                None
            }
        };

        let (can_high, can_bulk) = {
            let active_links = workers.len().max(1);
            let st = mp.state.lock().unwrap();
            let high_ok = st.can_fit_new_high(1);
            let bulk_ok = st.can_fit_new_bulk(0, 1, active_links);
            (high_ok, bulk_ok)
        };
        let allow_high = deferred_high.is_none() && can_high;
        let allow_bulk = deferred_bulk_total < MAX_DEFERRED_BULK_TOTAL && can_bulk;
        let eligible = |frame: &Frame| {
            deferred_bulk_by_domain
                .get(&frame_domain(frame))
                .is_none_or(|queue| queue.len() < MAX_DEFERRED_BULK_PER_DOMAIN)
        };

        let fast_pulled = if ready_deferred.is_some() {
            ready_deferred
        } else if allow_high || allow_bulk {
            loop {
                let candidate = out_rx.try_recv_eligible(allow_high, allow_bulk, eligible);
                match candidate {
                    Some((frame, _)) if should_skip_frame(&frame) => continue,
                    Some((frame, high)) => break Some((frame, high, false)),
                    None => break None,
                }
            }
        } else {
            None
        };

        let (raw_frame, is_high, from_deferred) = if let Some(frame) = fast_pulled {
            frame
        } else {
            let active_ids = workers.link_ids();
            let stall_deadline = {
                let state = mp.state.lock().unwrap();
                state
                    .next_stall_deadline(ack_stall_timeout, &active_ids)
                    .map(|deadline| {
                        let next = if let Some((id, ack, retry_at)) = last_probe {
                            if active_ids.as_slice() == [id] && state.last_ack_at(id) == ack {
                                deadline.max(retry_at)
                            } else {
                                deadline
                            }
                        } else {
                            deadline
                        };
                        tokio::time::Instant::from_std(next)
                    })
            };
            let wait_worker_ready = !deferred_replay.is_empty() || deferred_bulk_total > 0;

            let next_frame: Option<(Frame, bool)> = tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                maybe_cmd = pipe_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => apply_multipath_pipe_command(
                            cmd,
                            &mut workers,
                            &session,
                            &mp,
                            write_timeout,
                            &worker_ready,
                        ),
                        None => break,
                    }
                    continue;
                }
                _ = session.wake_notify.notified() => {
                    continue;
                }
                _ = worker_ready.notified(), if wait_worker_ready => {
                    continue;
                }
                _ = async {
                    if let Some(dl) = stall_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if stall_deadline.is_some() => {
                    continue;
                }
                _ = async {
                    if let Some(dl) = ack_flush_deadline {
                        tokio::time::sleep_until(dl).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if ack_flush_deadline.is_some() => {
                    continue;
                }
                _ = ping_probe_interval.tick() => {
                    let probe_now = Instant::now();
                    let need_probe = mp
                        .scheduler
                        .lock()
                        .unwrap()
                        .links_needing_probe(probe_now, MULTIPATH_PING_PROBE_INTERVAL);
                    for link_id in need_probe {
                        if let Some(worker) = workers.get(link_id) {
                            let ping = Frame {
                                payload: encode_ping_probe(mp.ping_origin, probe_now),
                                ..Frame::new(FrameType::Ping)
                            };
                            let _ = worker.ctrl_tx.send(ping);
                        }
                    }
                    continue;
                }
                maybe_frame = out_rx.recv_eligible(allow_high, allow_bulk, eligible),
                    if allow_high || allow_bulk => maybe_frame,
            };

            let Some((frame, high)) = next_frame else {
                break;
            };
            if should_skip_frame(&frame) {
                continue;
            }
            (frame, high, false)
        };

        // 8. Select physical link, check exact replay/queue budget, stamp domain seq, and dispatch.
        let domain = frame_domain(&raw_frame);
        let bytes = frame_accounted_bytes(&raw_frame);
        let dispatch_now = Instant::now();

        // Preserve strict per-domain FIFO: a fresh bulk frame must queue behind any earlier
        // deferred frames already waiting for the same domain.
        if !is_high && !from_deferred && deferred_bulk_by_domain.contains_key(&domain) {
            push_deferred_bulk(
                &mut deferred_bulk_by_domain,
                &mut deferred_bulk_total,
                domain,
                raw_frame,
                false,
            );
            continue;
        }

        if domain == 0 {
            let link_id = mp
                .scheduler
                .lock()
                .unwrap()
                .select_lane0_link(dispatch_now)
                .filter(|id| workers.get(*id).is_some())
                .or_else(|| workers.active().map(|w| w.link_id));
            let Some(link_id) = link_id else {
                if is_high {
                    deferred_high = Some(raw_frame);
                } else {
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        0,
                        raw_frame,
                        from_deferred,
                    );
                }
                continue;
            };
            // Verify worker exists BEFORE stamping sequence so frames are never dropped.
            if workers.get(link_id).is_none() {
                if is_high {
                    deferred_high = Some(raw_frame);
                } else {
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        0,
                        raw_frame,
                        from_deferred,
                    );
                }
                continue;
            }
            let wire_frame = if raw_frame.is_reliable_business_frame() {
                let mut st = mp.state.lock().unwrap();
                if is_high && !st.can_fit_new_high(bytes) {
                    drop(st);
                    deferred_high = Some(raw_frame);
                    continue;
                }
                if !is_high
                    && (deferred_replay.contains_key(&0)
                        || st.has_pending_replay_for(0)
                        || !st.can_fit_new_bulk(0, bytes, workers.len().max(1)))
                {
                    drop(st);
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        0,
                        raw_frame,
                        from_deferred,
                    );
                    continue;
                }
                st.stamp_and_record(raw_frame, link_id, dispatch_now)
            } else {
                raw_frame
            };
            if let Some(worker) = workers.get(link_id) {
                worker
                    .queued_bytes
                    .fetch_add(bytes as u64, Ordering::AcqRel);
                if worker.lane0_tx.send((wire_frame, bytes)).is_err() {
                    let _ = worker.queued_bytes.fetch_update(
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(bytes as u64)),
                    );
                    evict_multipath_worker(&mut workers, link_id, &session, &mp);
                }
            }
        } else {
            // Stream frame (`STREAM_OPEN` / `STREAM_CHUNK` / `STREAM_CLOSE`)
            if deferred_replay.contains_key(&domain)
                || mp.state.lock().unwrap().has_pending_replay_for(domain)
            {
                push_deferred_bulk(
                    &mut deferred_bulk_by_domain,
                    &mut deferred_bulk_total,
                    domain,
                    raw_frame,
                    from_deferred,
                );
                continue;
            }
            if raw_frame.frame_type == FrameType::StreamOpen {
                if let Ok(route) = raw_frame.parse_header::<RouteHeader>() {
                    if let Some(group) = route.meta.get("_mp_group") {
                        mp.scheduler
                            .lock()
                            .unwrap()
                            .pin_stream_group(domain, group.clone());
                    }
                }
            }
            let selection = mp
                .scheduler
                .lock()
                .unwrap()
                .select_stream_link(domain, dispatch_now);
            let Some((link_id, migrated)) = selection else {
                push_deferred_bulk(
                    &mut deferred_bulk_by_domain,
                    &mut deferred_bulk_total,
                    domain,
                    raw_frame,
                    from_deferred,
                );
                continue;
            };
            if migrated {
                let replayed = mp
                    .state
                    .lock()
                    .unwrap()
                    .prepare_domain_replay_from_acked(domain);
                if replayed > 0 {
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        domain,
                        raw_frame,
                        from_deferred,
                    );
                    continue;
                }
            }
            // Reserve a slot in the target worker BEFORE stamping seq so we never assign a seq
            // to a frame that gets backpressured into `deferred_bulk_by_domain`.
            let reserve_outcome = match workers.get(link_id) {
                Some(worker) => match worker.stream_tx.clone().try_reserve_owned() {
                    Ok(permit) => Ok((permit, worker.queued_bytes.clone())),
                    Err(mpsc::error::TrySendError::Full(_)) => Err(false),
                    Err(mpsc::error::TrySendError::Closed(_)) => Err(true),
                },
                None => Err(false),
            };
            let (permit, queued) = match reserve_outcome {
                Ok(p) => p,
                Err(closed) => {
                    if closed {
                        evict_multipath_worker(&mut workers, link_id, &session, &mp);
                    }
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        domain,
                        raw_frame,
                        from_deferred,
                    );
                    continue;
                }
            };
            let wire_frame = {
                let mut st = mp.state.lock().unwrap();
                if !st.can_fit_new_bulk(domain, bytes, workers.len().max(1)) {
                    drop(st);
                    drop(permit);
                    push_deferred_bulk(
                        &mut deferred_bulk_by_domain,
                        &mut deferred_bulk_total,
                        domain,
                        raw_frame,
                        from_deferred,
                    );
                    continue;
                }
                st.stamp_and_record(raw_frame, link_id, dispatch_now)
            };
            queued.fetch_add(bytes as u64, Ordering::AcqRel);
            permit.send((wire_frame, bytes));
        }
    }

    // Session terminated: cancel all remaining workers cleanly.
    session.clear_pongs();
    for worker in workers.into_values() {
        worker.cancel.cancel();
        worker.queued_bytes.store(0, Ordering::Release);
    }
    session.active_pipes.store(0, Ordering::Release);
}

async fn handle_reliable_connection(
    inner: Arc<HubInner>,
    mut conn: InboundConnection,
    hello: HelloHeader,
    transport_kind: TransportKind,
    group: String,
    secondary: bool,
    policy: SessionPolicy,
    proof: HandshakePairing,
) {
    let peer_id = hello.peer_id.clone();
    let session_id = hello.session_id.clone();
    let remote_last_rx_seq = hello.last_rx_seq;
    let remote_stream_rx_seqs = hello.stream_rx_seqs.clone();
    let authenticated_lan = matches!(proof, HandshakePairing::AuthenticatedLan);

    let handshake = inner.handshake_for(&peer_id);
    let gate = handshake.gate.lock().await;

    let link_id = inner.alloc_link_id();
    let client_supports_parallel = hello.caps.iter().any(|cap| cap == CAP_PARALLEL_LINKS);
    let client_supports_multipath = hello.supports_multipath();

    // 1. Read-only peek BEFORE writing HELLO_ACK: do NOT cancel any grace timer, do NOT spawn a
    //    pump, and do NOT tear down any existing live session until the handshake write succeeds.
    //    Also enforce S2 Part 2 + A3 (USB transport trust precedence): when `peer_id` is
    //    USB-protected (active USB link OR USB-authenticated reliable session in grace/failover),
    //    reject any lower-trust transport (`lan`/`relay`/custom) whose `session_id` does not match
    //    the active reliable session.
    let (planned_existing, resumed, last_rx_seq, stream_rx_seqs, key) = {
        let sessions = inner.peer_sessions.read().await;
        let reg = inner.registry.read().await;
        let key = reg
            .link_key(&peer_id, transport_kind.clone(), link_id, secondary)
            .with_policy(policy.effective.as_ref())
            .with_group(&group);
        // A connection without a policy is allowed to use wireless ADB by
        // default, but cannot rely on it to displace a protected session.
        if transport_kind.is_usb()
            && !conn.meta.wired_usb
            && sessions
                .get(&peer_id)
                .is_some_and(|s| s.policy.effective.is_some())
        {
            drop(reg);
            drop(sessions);
            return reject_connection_policy(&inner, conn, &hello, "USB_NOT_VERIFIED").await;
        }
        match sessions.get(&peer_id).cloned() {
            Some(existing)
                if existing.session_id == session_id && !existing.session_cancel.is_cancelled() =>
            {
                if (existing.policy.effective.is_some() || policy.effective.is_some())
                    && (existing.policy != policy || !reg.matches_peer_identity(&hello))
                {
                    drop(reg);
                    drop(sessions);
                    return reject_connection_policy(&inner, conn, &hello, "POLICY_MISMATCH").await;
                }
                // Check the negotiated session, not this HELLO's advertised caps.
                // A default LAN reconnect must not change identity under a live spare.
                if (secondary && !existing.parallel_links)
                    || (existing.parallel_links
                        && transport_kind == TransportKind::Lan
                        && !reg.matches_peer_identity(&hello))
                {
                    spawn_close_writer(conn.writer);
                    return;
                }
                let (rx_seq, s_rx_seqs) = if let Some(mp) = &existing.multipath {
                    let st = mp.state.lock().unwrap();
                    (st.lane0_rx_seq(), st.stream_rx_seqs())
                } else {
                    (existing.inbound.lock().unwrap().last_contiguous_seq(), BTreeMap::new())
                };
                (Some(existing), true, rx_seq, s_rx_seqs, key)
            }
            // An explicit join may resume an existing session but never creates
            // one or tears down a different session, even on a LAN-only peer.
            _ if secondary => {
                spawn_close_writer(conn.writer);
                return;
            }
            _ => {
                if !authenticated_lan && !transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id) {
                    warn!(
                        peer_id = %peer_id,
                        transport = %transport_kind.as_str(),
                        "rejecting lower-trust HELLO with mismatched session_id while USB trust protection is active"
                    );
                    spawn_close_writer(conn.writer);
                    return;
                }
                (None, false, 0, BTreeMap::new(), key)
            }
        }
    };
    let parallel_links =
        client_supports_parallel && planned_existing.as_ref().is_none_or(|s| s.parallel_links);
    let multipath_enabled = client_supports_multipath
        && planned_existing
            .as_ref()
            .is_none_or(|s| s.multipath.is_some());
    let mut caps = vec![CAP_RELIABLE_FAILOVER.to_string()];
    if parallel_links {
        caps.push(CAP_PARALLEL_LINKS.to_string());
    }
    if multipath_enabled {
        caps.push(CAP_MULTIPATH_V1.to_string());
    }

    // 2. Send HELLO_ACK advertising unique `hub_id`, `reliable_failover`, `last_rx_seq`, and `resumed`.
    let lan_urls = inner.mobile_lan_hints().await;
    let ack = HelloAckHeader {
        hub_id: inner.hub_id.clone(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps,
        last_rx_seq,
        stream_rx_seqs,
        resumed,
    };
    let mut ack = policy.ack(&inner.app_id, ack, &conn.meta);
    if (matches!(proof, HandshakePairing::AuthenticatedLan) && conn.disconnect.is_cancelled())
        || !authorize_pairing(&inner, &hello, &conn.meta, &policy, &proof, &mut ack)
    {
        return reject_connection_policy(&inner, conn, &hello, "PAIRING_REQUIRED").await;
    }
    let ack_frame = match Frame::with_json_header(FrameType::HelloAck, &ack, Bytes::new()) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "failed to build reliable HELLO_ACK");
            return;
        }
    };
    if let Err(err) = tokio::time::timeout(
        inner.config.handshake_timeout,
        conn.writer.write_frame(&ack_frame),
    )
    .await
    .map_err(|_| crate::error::ConnektError::Timeout(inner.config.handshake_timeout))
    .and_then(|r| r)
    {
        warn!(peer_id = %peer_id, error = %err, "failed to send reliable HELLO_ACK");
        return;
    }

    // 3. Commit session and register link ONLY after HELLO_ACK succeeded.
    //    Lock order is strictly `peer_sessions` -> `registry` (matching grace-window expiry).
    let (session, link_cancel, register_outcome, attach_resumed) = if resumed {
        let existing = planned_existing.expect("resumed implies existing session");
        let link_cancel = existing.session_cancel.child_token();
        let reg_outcome = {
            let sessions = inner.peer_sessions.write().await;
            let still_current = sessions.get(&peer_id).is_some_and(|s| {
                s.session_epoch == existing.session_epoch && !s.session_cancel.is_cancelled()
            });
            if !still_current {
                spawn_close_writer(conn.writer);
                return;
            }
            let mut reg = inner.registry.write().await;
            if !reg.contains_peer(&peer_id) {
                spawn_close_writer(conn.writer);
                return;
            }
            existing.cancel_grace_timer();
            if transport_kind.is_usb() {
                existing.usb_authenticated.store(true, Ordering::Release);
            }
            reg.register_path(
                hello,
                key.clone(),
                conn.meta.serial.clone(),
                existing.tx.clone(),
                link_cancel.clone(),
            )
        };
        (existing, link_cancel, reg_outcome, true)
    } else {
        enum NewSessionCommit {
            Rejected,
            Ready(Arc<ReliablePeerSession>, CancellationToken, RegisterOutcome),
            ReplacedOld {
                session: Arc<ReliablePeerSession>,
                link_cancel: CancellationToken,
                old_epoch: u64,
                old_tokens: Vec<CancellationToken>,
            },
        }

        let mut hello_opt = Some(hello);
        let commit = {
            let mut sessions = inner.peer_sessions.write().await;
            let mut reg = inner.registry.write().await;
            match sessions.get(&peer_id).cloned() {
                // A fresh ACK can never attach to a live session as a resume.
                Some(existing)
                    if existing.session_id == session_id
                        && !existing.session_cancel.is_cancelled() =>
                {
                    NewSessionCommit::Rejected
                }
                maybe_old => {
                    if !authenticated_lan && !transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id) {
                        warn!(
                            peer_id = %peer_id,
                            transport = %transport_kind.as_str(),
                            "rejecting lower-trust HELLO commit because USB trust protection became active"
                        );
                        NewSessionCommit::Rejected
                    } else {
                        let (session_tx, session_rx) = link_channel_with_byte_limit(
                            inner.config.outbound_queue_capacity,
                            inner.config.bulk_queue_capacity,
                            inner.config.bulk_queue_max_bytes,
                            inner.config.priority_payload_threshold,
                            inner.config.high_priority_burst_limit,
                        );
                        let (pipe_cmd_tx, pipe_cmd_rx) = mpsc::unbounded_channel();
                        let multipath = if multipath_enabled {
                            let prefer = policy
                                .effective
                                .as_ref()
                                .map(|p| p.prefer.clone())
                                .unwrap_or_default();
                            Some(Arc::new(MultipathController {
                                state: StdMutex::new(MultipathReliableState::new(
                                    inner.config.replay_max_bytes,
                                )),
                                scheduler: StdMutex::new(LinkScheduler::new(prefer)),
                                ping_origin: Instant::now(),
                            }))
                        } else {
                            None
                        };
                        let new_session = Arc::new(ReliablePeerSession {
                            high_priority_burst_limit: inner.config.high_priority_burst_limit,
                            peer_id: peer_id.clone(),
                            parallel_links,
                            policy,
                            session_id: session_id.clone(),
                            session_epoch: inner.alloc_link_id(),
                            usb_authenticated: AtomicBool::new(transport_kind.is_usb()),
                            tx: session_tx,
                            replay: StdMutex::new(OutboundReplayBuffer::new(
                                inner.config.replay_max_bytes,
                            )),
                            inbound: StdMutex::new(InboundReorderBuffer::new()),
                            multipath: multipath.clone(),
                            inbound_dispatch: Mutex::new(()),
                            stream_dispatch: StdMutex::new(HashMap::new()),
                            pipe_cmd_tx,
                            pending_pongs: StdMutex::new(VecDeque::new()),
                            wake_notify: Arc::new(Notify::new()),
                            ack_progress_notify: Arc::new(Notify::new()),
                            immediate_ack_needed: AtomicBool::new(false),
                            active_pipes: AtomicUsize::new(0),
                            session_cancel: inner.shutdown.child_token(),
                            grace_cancel: StdMutex::new(None),
                        });
                        sessions.insert(peer_id.clone(), new_session.clone());
                        let pump_inner = Arc::downgrade(&inner);
                        let pump_session = new_session.clone();
                        let write_timeout = inner.config.write_timeout;
                        let ack_stall_timeout = inner.config.ack_stall_timeout;
                        if let Some(mp) = multipath {
                            tokio::spawn(async move {
                                run_multipath_session_pump(
                                    pump_inner,
                                    pump_session,
                                    mp,
                                    session_rx,
                                    pipe_cmd_rx,
                                    write_timeout,
                                    ack_stall_timeout,
                                )
                                .await;
                            });
                        } else {
                            tokio::spawn(async move {
                                run_reliable_session_pump(
                                    pump_inner,
                                    pump_session,
                                    session_rx,
                                    pipe_cmd_rx,
                                    write_timeout,
                                    ack_stall_timeout,
                                )
                                .await;
                            });
                        }
                        let link_cancel = new_session.session_cancel.child_token();
                        if let Some(old_session) = maybe_old {
                            old_session.cancel_grace_timer();
                            old_session.session_cancel.cancel();
                            let old_tokens = reg.force_remove_peer(&peer_id);
                            NewSessionCommit::ReplacedOld {
                                session: new_session,
                                link_cancel,
                                old_epoch: old_session.session_epoch,
                                old_tokens,
                            }
                        } else if let Some(old_epoch) = reg.peer_epoch(&peer_id) {
                            // A reliable session may replace a same-id legacy client, but
                            // must never inherit its unnegotiated links or queued work.
                            NewSessionCommit::ReplacedOld {
                                session: new_session,
                                link_cancel,
                                old_epoch,
                                old_tokens: reg.force_remove_peer(&peer_id),
                            }
                        } else {
                            let outcome = reg.register_path(
                                hello_opt.take().unwrap(),
                                key.clone(),
                                conn.meta.serial.clone(),
                                new_session.tx.clone(),
                                link_cancel.clone(),
                            );
                            NewSessionCommit::Ready(new_session, link_cancel, outcome)
                        }
                    }
                }
            }
        };

        match commit {
            NewSessionCommit::Rejected => {
                spawn_close_writer(conn.writer);
                return;
            }
            NewSessionCommit::Ready(session, link_cancel, outcome) => {
                (session, link_cancel, outcome, false)
            }
            NewSessionCommit::ReplacedOld {
                session,
                link_cancel,
                old_epoch,
                old_tokens,
            } => {
                info!(
                    peer_id = %peer_id,
                    old_epoch,
                    new_epoch = session.session_epoch,
                    "peer reconnected with new session_id; tearing down previous session"
                );
                for tok in old_tokens {
                    tok.cancel();
                }
                inner.fail_pending_for_peer(&peer_id).await;
                inner.fail_streams_for_peer(&peer_id).await;

                let reg_outcome = {
                    let sessions = inner.peer_sessions.write().await;
                    let still_current = sessions.get(&peer_id).is_some_and(|s| {
                        s.session_epoch == session.session_epoch && !s.session_cancel.is_cancelled()
                    });
                    if !still_current {
                        spawn_close_writer(conn.writer);
                        return;
                    }
                    inner.registry.write().await.register_path(
                        hello_opt.take().unwrap(),
                        key.clone(),
                        conn.meta.serial.clone(),
                        session.tx.clone(),
                        link_cancel.clone(),
                    )
                };
                (session, link_cancel, reg_outcome, false)
            }
        }
    };

    // 4. Attach physical pipe writer to session pump before entering the read loop.
    //    `apply_multipath_pipe_command` registers the link in `mp.scheduler` atomically
    //    alongside inserting the `PipeWorker` into `workers`.
    let queued_bytes = Arc::new(AtomicU64::new(0));
    let pipe = PhysicalPipe {
        link_id,
        group: group.clone(),
        transport: transport_kind.clone(),
        writer: Arc::new(Mutex::new(Some(conn.writer))),
        standby_pong_pending: Arc::new(StdMutex::new(None)),
        standby_pong_running: Arc::new(AtomicBool::new(false)),
        queued_bytes,
        cancel: link_cancel.clone(),
        disconnect: conn.disconnect.clone(),
    };
    if session
        .pipe_cmd_tx
        .send(PipeCommand::Attach {
            key,
            pipe,
            remote_last_rx_seq,
            remote_stream_rx_seqs,
            session_resumed: attach_resumed,
        })
        .is_err()
    {
        let _ = inner
            .registry
            .write()
            .await
            .unregister_link(&peer_id, &transport_kind, link_id);
        return;
    }
    session.wake_notify.notify_one();

    drop(gate);
    drop(handshake);

    match register_outcome {
        RegisterOutcome::Online(mut info) => {
            inner.enrich_peer_info(&mut info).await;
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                serial = ?info.serial,
                epoch = session.session_epoch,
                "reliable peer online"
            );
            inner.emit_hub_event(HubEvent::PeerOnline(info));
        }
        RegisterOutcome::Updated {
            mut info,
            replaced_link_cancel,
        } => {
            if let Some(old_cancel) = replaced_link_cancel {
                old_cancel.cancel();
            }
            inner.enrich_peer_info(&mut info).await;
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                active = %info.active_transport.as_str(),
                resumed,
                "reliable peer links updated"
            );
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
        }
    }
    inner.broadcast_peer_list().await;

    // 5. Physical pipe read loop: routes ACK/PING directly and passes sequenced frames through the
    //    session's InboundReorderBuffer for exact-once strictly-ordered delivery.
    let reply_target = ReplyTarget::Reliable {
        peer_id: peer_id.clone(),
        session: session.clone(),
    };
    let observed_group: Arc<str> = Arc::from(group.as_str());
    let mut reader = conn.reader;
    loop {
        let mut next_frame = tokio::select! {
            _ = link_cancel.cancelled() => break,
            _ = conn.disconnect.cancelled() => break,
            res = tokio::time::timeout(inner.config.idle_timeout, reader.read_frame()) => {
                match res {
                    Ok(Ok(Some(f))) => f,
                    Ok(Ok(None)) => {
                        debug!(peer_id = %peer_id, transport = %transport_kind.as_str(), "reliable peer pipe closed");
                        break;
                    }
                    Ok(Err(err)) => {
                        debug!(peer_id = %peer_id, transport = %transport_kind.as_str(), error = %err, "reliable peer read error");
                        break;
                    }
                    Err(_) => {
                        warn!(peer_id = %peer_id, transport = %transport_kind.as_str(), "reliable peer idle timeout exceeded; closing pipe");
                        break;
                    }
                }
            }
        };

        if let Some(mp) = &session.multipath {
            mp.scheduler.lock().unwrap().record_wire_rx(
                link_id,
                next_frame.wire_len(),
                Instant::now(),
            );
        }
        stamp_file_open_group(&mut next_frame, &group);
        match next_frame.frame_type {
            FrameType::Ack => {
                if let Some(ack_seq) = next_frame.ack_seq() {
                    if let Some(mp) = &session.multipath {
                        let domain = next_frame.stream_id;
                        let now = Instant::now();
                        let (freed, out_of_range, acked_bytes, rtt_samples, finished_stream) =
                            mp.state.lock().unwrap().on_ack(domain, ack_seq, now);
                        if out_of_range {
                            warn!(
                                peer_id = %peer_id,
                                domain,
                                ack_seq,
                                "ignoring out-of-range multipath ACK frame"
                            );
                        } else {
                            if !acked_bytes.is_empty()
                                || !rtt_samples.is_empty()
                                || finished_stream.is_some()
                            {
                                let mut sched = mp.scheduler.lock().unwrap();
                                for (lid, bytes) in acked_bytes {
                                    sched.record_tx_acked(lid, bytes, now);
                                }
                                for (lid, rtt_ms) in rtt_samples {
                                    sched.record_rtt_ms(lid, rtt_ms, now);
                                }
                                if let Some(sid) = finished_stream {
                                    sched.remove_stream(sid);
                                }
                            }
                            if freed > 0 {
                                session.wake_notify.notify_one();
                                session.ack_progress_notify.notify_waiters();
                            }
                        }
                    } else {
                        let (freed, out_of_range, last_sent) = {
                            let mut replay = session.replay.lock().unwrap();
                            let last_sent = replay.last_sent_seq();
                            if ack_seq > last_sent {
                                (0, true, last_sent)
                            } else {
                                (replay.on_ack(ack_seq), false, last_sent)
                            }
                        };
                        if out_of_range {
                            warn!(
                                peer_id = %peer_id,
                                ack_seq,
                                last_sent,
                                "ignoring out-of-range ACK frame"
                            );
                        } else if freed > 0 {
                            session.wake_notify.notify_one();
                            session.ack_progress_notify.notify_waiters();
                        }
                    }
                }
            }
            FrameType::Ping => {
                let pong = build_pong_frame(&next_frame);
                session.queue_pong(link_id, pong);
                session.wake_notify.notify_one();
            }
            FrameType::Pong => {
                if let Some(mp) = &session.multipath {
                    let now = Instant::now();
                    if let Some(rtt_ms) =
                        decode_pong_rtt_ms(mp.ping_origin, now, &next_frame.payload)
                    {
                        mp.scheduler.lock().unwrap().record_rtt_ms(link_id, rtt_ms, now);
                    }
                }
            }
            _ => {
                // Legacy sessions share an ordered lane. Negotiated multipath streams
                // each have their own sequence space; a blocked stream or message
                // consumer cannot own a different domain's delivery lock.
                let domain = if session.multipath.is_some() {
                    crate::multipath::frame_domain(&next_frame)
                } else {
                    0
                };
                let stream_gate = if domain == 0 {
                    None
                } else {
                    let mut gates = session.stream_dispatch.lock().unwrap();
                    Some(
                        match gates.get(&domain).and_then(std::sync::Weak::upgrade) {
                            Some(gate) => gate,
                            None => {
                                gates.retain(|_, gate| gate.strong_count() > 0);
                                let gate = Arc::new(Mutex::new(()));
                                gates.insert(domain, Arc::downgrade(&gate));
                                gate
                            }
                        },
                    )
                };
                let gate = stream_gate.as_deref().unwrap_or(&session.inbound_dispatch);
                let _dispatch_guard = tokio::select! {
                    biased;
                    _ = session.session_cancel.cancelled() => break,
                    _ = inner.shutdown.cancelled() => break,
                    guard = gate.lock() => guard,
                };
                let received = ReceivedFrame {
                    group: (next_frame.frame_type == FrameType::StreamChunk)
                        .then(|| observed_group.clone()),
                    frame: next_frame,
                };
                let ready_frames = if let Some(mp) = &session.multipath {
                    let (ready, wake) = {
                        let mut st = mp.state.lock().unwrap();
                        let ready = st.on_received(received, link_id);
                        let wake = st.has_immediate_acks() || st.has_pending_periodic_ack();
                        (ready, wake)
                    };
                    if wake {
                        session.wake_notify.notify_one();
                    }
                    ready
                } else {
                    let (ready, should_ack, has_pending_ack) = {
                        let mut inbound = session.inbound.lock().unwrap();
                        let (ready, ack_now) = inbound.on_received(received);
                        let pending = inbound.has_pending_ack();
                        (ready, ack_now, pending)
                    };
                    if should_ack {
                        session.immediate_ack_needed.store(true, Ordering::Release);
                        session.wake_notify.notify_one();
                    } else if has_pending_ack {
                        // Wake pump once so it arms the 20ms periodic ACK flush timer if idle.
                        session.wake_notify.notify_one();
                    }
                    ready
                };

                for ordered_frame in ready_frames {
                    handle_inbound_frame(
                        &inner,
                        session.session_epoch,
                        &transport_kind,
                        &session.tx,
                        &reply_target,
                        ordered_frame.group,
                        ordered_frame.frame,
                    )
                    .await;
                }
            }
        }
    }

    // 6. Detach closed pipe immediately; keep session + streams alive on surviving pipe or grace window!
    link_cancel.cancel();
    if let Some(mp) = &session.multipath {
        mp.scheduler.lock().unwrap().remove_link(link_id);
    }
    let _ = session.pipe_cmd_tx.send(PipeCommand::Detach { link_id });

    // Unregistering the last pipe and arming its grace timer must be atomic
    // with respect to a new HELLO from the same peer.
    let handshake = inner.handshake_for(&peer_id);
    let _gate = handshake.gate.lock().await;
    let keep_suspended = !session.session_cancel.is_cancelled()
        && !inner.shutdown.is_cancelled()
        && !inner.config.session_resume_timeout.is_zero();
    let unregister_outcome = inner
        .registry
        .write()
        .await
        .unregister_link_with_grace(&peer_id, &transport_kind, link_id, keep_suspended);

    match unregister_outcome {
        UnregisterOutcome::Noop => {}
        UnregisterOutcome::Updated(mut info) => {
            inner.enrich_peer_info(&mut info).await;
            info!(
                peer_id = %info.peer_id,
                active = %info.active_transport.as_str(),
                "reliable peer pipe closed; seamlessly migrated to remaining transport"
            );
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Suspended(mut info) => {
            inner.enrich_peer_info(&mut info).await;
            let grace_timeout = inner.config.session_resume_timeout;
            info!(
                peer_id = %info.peer_id,
                ?grace_timeout,
                "reliable peer last pipe closed; holding session in resume grace window"
            );
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
            let grace_token = session.arm_grace_timer();
            let grace_inner = inner.clone();
            let grace_session = session.clone();
            let grace_peer_id = peer_id.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = grace_token.cancelled() => return,
                    // On shutdown there is no live reader left to clean up a suspended peer.
                    _ = grace_session.session_cancel.cancelled() => {},
                    _ = tokio::time::sleep(grace_timeout) => {}
                }
                // Keep a reconnect from registering new streams while the old ones are removed.
                let handshake = grace_inner.handshake_for(&grace_peer_id);
                let _gate = handshake.gate.lock().await;
                let removed = {
                    let mut sessions = grace_inner.peer_sessions.write().await;
                    let removed = grace_inner
                        .registry
                        .write()
                        .await
                        .remove_peer_if_suspended(&grace_peer_id, link_id);
                    if removed {
                        if sessions
                            .get(&grace_peer_id)
                            .is_some_and(|s| s.session_epoch == grace_session.session_epoch)
                        {
                            sessions.remove(&grace_peer_id);
                        }
                        grace_session.session_cancel.cancel();
                    }
                    removed
                };
                if removed {
                    info!(
                        peer_id = %grace_peer_id,
                        "reliable session grace window expired; marking peer offline"
                    );
                    grace_inner.fail_pending_for_peer(&grace_peer_id).await;
                    grace_inner.fail_streams_for_peer(&grace_peer_id).await;
                    grace_inner.emit_hub_event(HubEvent::PeerOffline {
                        peer_id: grace_peer_id.clone(),
                    });
                    grace_inner.broadcast_peer_list().await;
                }
            });
        }
        UnregisterOutcome::Offline { peer_id } => {
            {
                let mut sessions = inner.peer_sessions.write().await;
                if sessions
                    .get(&peer_id)
                    .is_some_and(|s| s.session_epoch == session.session_epoch)
                {
                    sessions.remove(&peer_id);
                }
            }
            session.session_cancel.cancel();
            info!(peer_id = %peer_id, "reliable peer offline");
            inner.fail_pending_for_peer(&peer_id).await;
            inner.fail_streams_for_peer(&peer_id).await;
            inner.emit_hub_event(HubEvent::PeerOffline { peer_id });
            inner.broadcast_peer_list().await;
        }
    }
}

async fn deliver_pc_message(
    inner: &Arc<HubInner>,
    src: &str,
    dst: &str,
    channel: &str,
    payload: &Bytes,
) -> bool {
    let msg = IncomingMessage {
        src: src.to_string(),
        dst: dst.to_string(),
        channel: channel.to_string(),
        payload: payload.clone(),
        ts_ms: now_ms(),
    };
    inner.emit_hub_event(HubEvent::Message(msg.clone()));
    let Some(lane) = inner.message_handlers.read().await.get(channel).cloned() else {
        return true;
    };
    let cost = msg.payload.len().clamp(1, MAX_EVENT_BROADCAST_BYTES) as u32;
    let queued = inner
        .handler_budget
        .clone()
        .try_acquire_many_owned(cost)
        .is_ok_and(|budget| {
            lane.tx
                .try_send(MessageJob {
                    handlers: lane.handlers,
                    message: msg,
                    _budget: budget,
                })
                .is_ok()
        });
    if !queued {
        lane.rejections.fetch_add(1, Ordering::Relaxed);
    }
    queued
}

async fn handle_inbound_frame(
    inner: &Arc<HubInner>,
    link_id: u64,
    transport_kind: &TransportKind,
    link_tx: &LinkTx,
    reply_target: &ReplyTarget,
    source_group: Option<Arc<str>>,
    frame: Frame,
) {
    let src_peer_id = reply_target.peer_id();
    match frame.frame_type {
        FrameType::Ping => {
            let pong = build_pong_frame(&frame);
            let _ = link_tx.try_send_high(pong);
        }
        FrameType::Pong => {}
        FrameType::Data => {
            let mut route: RouteHeader = match frame.parse_header() {
                Ok(h) => h,
                Err(err) => {
                    warn!(src = %src_peer_id, error = %err, "invalid DATA route header");
                    return;
                }
            };
            // Always overwrite `src` with the authenticated peer_id.
            route.src = src_peer_id.to_string();
            let bytes = frame.payload.len();

            let broadcast = route.dst == PEER_BROADCAST
                || route.dsts.iter().any(|id| id.trim() == PEER_BROADCAST);
            if !broadcast && route.dsts.is_empty() {
                let ok = if route.dst == PEER_PC {
                    deliver_pc_message(inner, &route.src, PEER_PC, &route.ch, &frame.payload).await
                } else if let Ok(fwd) =
                    Frame::with_json_header(FrameType::Data, &route, frame.payload)
                {
                    let tx = {
                        let reg = inner.registry.read().await;
                        reg.active_sender(&route.dst)
                            .filter(|_| reg.can_relay(src_peer_id, link_tx, &route.dst))
                    };
                    inner.forward_data(&route.dst, tx, fwd)
                } else {
                    false
                };
                inner.emit_traffic(
                    TrafficKind::Data,
                    route.src,
                    route.dst,
                    route.ch,
                    bytes,
                    ok,
                    Some(transport_kind.clone()),
                );
                return;
            }

            let deliver_to_pc = broadcast
                || route.dst == PEER_PC
                || route.dsts.iter().any(|id| id.trim() == PEER_PC);
            let mut delivered = Vec::new();
            let mut ok = true;
            if deliver_to_pc {
                let dst = if broadcast { PEER_BROADCAST } else { PEER_PC };
                ok = deliver_pc_message(inner, &route.src, dst, &route.ch, &frame.payload).await;
                if ok {
                    delivered.push(PEER_PC.to_string());
                }
            }

            // Resolve the whole group in one registry read, then queue independently.
            let targets = if broadcast {
                route.dst = PEER_BROADCAST.to_string();
                route.dsts.clear();
                let reg = inner.registry.read().await;
                let mut targets = reg.all_active_senders(Some(src_peer_id));
                targets.retain(|(id, _)| reg.can_relay(src_peer_id, link_tx, id));
                targets
            } else {
                let mut seen = std::collections::HashSet::new();
                let mut resolved = Vec::new();
                {
                    let registry = inner.registry.read().await;
                    for id in route.dsts.iter().map(|id| id.trim()) {
                        if id.is_empty() || id == PEER_PC || id == src_peer_id || !seen.insert(id) {
                            continue;
                        }
                        if let Some(tx) = registry
                            .active_sender(id)
                            .filter(|_| registry.can_relay(src_peer_id, link_tx, id))
                        {
                            resolved.push((id.to_owned(), tx));
                        } else {
                            debug!(peer_id = id, "multicast destination offline or disallowed");
                            ok = false;
                        }
                    }
                }
                route.dst.clear();
                route.dsts = resolved.iter().map(|(id, _)| id.clone()).collect();
                resolved
            };

            ok &= !targets.is_empty() || deliver_to_pc;
            if !targets.is_empty() {
                match Frame::with_json_header(FrameType::Data, &route, frame.payload) {
                    Ok(fwd) => {
                        for (id, tx) in targets {
                            if inner.forward_data(&id, Some(tx), fwd.clone()) {
                                delivered.push(id);
                            } else {
                                ok = false;
                            }
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "could not encode forwarded DATA");
                        ok = false;
                    }
                }
            }
            inner.emit_traffic_with_dsts(
                TrafficKind::Data,
                route.src,
                route.dst,
                delivered,
                route.ch,
                bytes,
                ok,
                Some(transport_kind.clone()),
            );
        }
        FrameType::Req => {
            let mut route: RouteHeader = match frame.parse_header() {
                Ok(h) => h,
                Err(err) => {
                    warn!(src = %src_peer_id, error = %err, "invalid REQ route header");
                    return;
                }
            };
            route.src = src_peer_id.to_string();
            let orig_req_id = frame.req_id;

            if orig_req_id == 0 {
                inner
                    .send_error_resp_to_target(
                        reply_target,
                        0,
                        &route.ch,
                        ErrorCode::InvalidRequest,
                        "REQ frame must use a non-zero req_id",
                    )
                    .await;
                return;
            }

            if let ReplyTarget::Reliable { session, .. } = reply_target {
                if let Some(mp) = &session.multipath {
                    if !mp.state.lock().unwrap().req_dedup.check_and_record(orig_req_id) {
                        debug!(
                            src = %src_peer_id,
                            req_id = orig_req_id,
                            "ignoring duplicate replayed REQ in multipath session"
                        );
                        return;
                    }
                }
            }

            if route.dst == PEER_BROADCAST {
                inner
                    .send_error_resp_to_target(
                        reply_target,
                        orig_req_id,
                        &route.ch,
                        ErrorCode::InvalidRequest,
                        "broadcast destination '*' is not allowed for REQ",
                    )
                    .await;
                return;
            }

            // Resolve and authorize as one operation before admitting a file
            // offer or enqueuing a request. Reply traffic is bound to this session.
            let target = if route.dst != PEER_PC {
                let reg = inner.registry.read().await;
                let sender = reg.active_sender(&route.dst);
                if sender.is_some() && !reg.can_relay(src_peer_id, link_tx, &route.dst) {
                    drop(reg);
                    inner
                        .send_error_resp_to_target(
                            reply_target,
                            orig_req_id,
                            &route.ch,
                            ErrorCode::InvalidRequest,
                            RELAY_POLICY_MISMATCH,
                        )
                        .await;
                    return;
                }
                sender
            } else {
                None
            };

            inner.emit_traffic(
                TrafficKind::Req,
                route.src.clone(),
                route.dst.clone(),
                route.ch.clone(),
                frame.payload.len(),
                true,
                Some(transport_kind.clone()),
            );

            let file_offer = match inner.file_admission.request(
                src_peer_id,
                &route.dst,
                &route.ch,
                &frame.payload,
            ) {
                Ok(slot) => slot,
                Err(reply) => {
                    // Bounded, non-blocking reply. A saturated receiver can retry the offer.
                    if let Ok(response) =
                        HubInner::reply_frame(reply_target, orig_req_id, &route.ch, Ok(reply))
                    {
                        let _ = link_tx.try_send_high(response);
                    }
                    return;
                }
            };
            if route.dst == PEER_PC {
                let incoming = IncomingRequest {
                    req_id: orig_req_id,
                    src: route.src.clone(),
                    channel: route.ch.clone(),
                    payload: frame.payload,
                    ts_ms: now_ms(),
                };

                let handler = {
                    let map = inner.request_handlers.read().await;
                    map.get(&route.ch).cloned()
                };
                let handler = match handler {
                    Some(h) => Some(h),
                    None => inner.fallback_request_handler.read().await.clone(),
                };

                match handler {
                    Some(h) => {
                        let key = (src_peer_id.to_owned(), orig_req_id);
                        let call = Arc::new(InboundCall {
                            target: reply_target.clone(),
                            replied: AtomicBool::new(false),
                            cancel: inner.shutdown.child_token(),
                        });
                        let slot = {
                            let mut calls = inner.inbound_pc_reqs.lock().unwrap();
                            if let Some(previous) = calls.get(&key) {
                                if previous.target.same_origin(reply_target) {
                                    return;
                                }
                                // A replacement session may reuse the wire request ID.
                                previous.cancel.cancel();
                                calls.remove(&key);
                            }
                            let peer_count =
                                calls.keys().filter(|(peer, _)| peer == src_peer_id).count();
                            let slot = if peer_count < MAX_INBOUND_RPC_PER_PEER {
                                inner.inbound_rpc_slots.clone().try_acquire_owned().ok()
                            } else {
                                None
                            };
                            if slot.is_some() {
                                calls.insert(key.clone(), call.clone());
                            }
                            slot
                        };
                        let Some(slot) = slot else {
                            inner
                                .send_error_resp_to_target(
                                    reply_target,
                                    orig_req_id,
                                    &route.ch,
                                    ErrorCode::HandlerError,
                                    "Too many active requests",
                                )
                                .await;
                            return;
                        };
                        let guard = InboundPcReqGuard {
                            inner: inner.clone(),
                            key,
                            call,
                        };
                        inner.emit_hub_event(HubEvent::Request(incoming.clone()));
                        tokio::spawn(async move {
                            let _slot = slot;
                            let mut result = tokio::select! {
                                biased;
                                _ = guard.call.cancel.cancelled() => return,
                                result = h(incoming) => result,
                            };
                            if !guard.call.claim() {
                                return;
                            }
                            if let Ok(payload) = &result {
                                if let Err(err) = validate_payload_len(payload) {
                                    result = Err((ErrorCode::InvalidRequest, err.to_string()));
                                }
                            }
                            if let (Some(offer), Ok(bytes)) = (file_offer, &result) {
                                offer.response(bytes);
                            }
                            let _ = guard
                                .inner
                                .send_reply(&guard.call.target, orig_req_id, &route.ch, result)
                                .await;
                        });
                    }
                    None => {
                        inner.emit_hub_event(HubEvent::Request(incoming));
                        inner
                            .send_error_resp_to_target(
                                reply_target,
                                orig_req_id,
                                &route.ch,
                                ErrorCode::NoHandler,
                                format!("no request handler registered for channel '{}'", route.ch),
                            )
                            .await;
                    }
                }
            } else {
                // Forward Peer A -> Peer B using a unique hub-allocated req_id to prevent collisions.
                let hub_req_id = inner.alloc_req_id();
                let fwd_frame =
                    match Frame::with_json_header(FrameType::Req, &route, frame.payload) {
                        Ok(f) => f.with_req_id(hub_req_id),
                        Err(_) => return,
                    };

                let timeout = inner.config.forward_request_timeout;
                let deadline = tokio::time::Instant::now() + timeout;
                {
                    inner.forward_pending.lock().unwrap().insert(
                        hub_req_id,
                        ForwardPending {
                            responder: target.clone(),
                            file_offer,
                            orig_src: src_peer_id.to_string(),
                            orig_reply_target: reply_target.clone(),
                            dst_peer_id: route.dst.clone(),
                            orig_req_id,
                            channel: route.ch.clone(),
                            deadline,
                            timeout_abort: None,
                        },
                    );
                }

                let req_ctx = QueuedForwardReq {
                    hub_req_id,
                    orig_reply_target: reply_target.clone(),
                    orig_req_id,
                    channel: route.ch.clone(),
                };
                match inner.enqueue_forward(&route.dst, target, fwd_frame, Some(req_ctx), None) {
                    ForwardEnqueueResult::Sent | ForwardEnqueueResult::Queued => {
                        // Spawn bounded timeout cleanup for forwarded requests so abandoned
                        // entries never leak; cancelled immediately when reply arrives.
                        let cleanup_inner = inner.clone();
                        let task = tokio::spawn(async move {
                            tokio::time::sleep_until(deadline).await;
                            let pending = cleanup_inner
                                .forward_pending
                                .lock()
                                .unwrap()
                                .remove(&hub_req_id);
                            if let Some(mut pending) = pending {
                                pending.timeout_abort = None;
                                cleanup_inner
                                    .send_error_resp_to_target(
                                        &pending.orig_reply_target,
                                        pending.orig_req_id,
                                        &pending.channel,
                                        ErrorCode::Timeout,
                                        format!("forwarded request timed out after {timeout:?}"),
                                    )
                                    .await;
                            }
                        });
                        let abort_handle = task.abort_handle();
                        let mut map = inner.forward_pending.lock().unwrap();
                        if let Some(entry) = map.get_mut(&hub_req_id) {
                            entry.timeout_abort = Some(abort_handle);
                        } else {
                            abort_handle.abort();
                        }
                    }
                    ForwardEnqueueResult::Offline => {
                        let _ = inner.forward_pending.lock().unwrap().remove(&hub_req_id);
                        inner
                            .send_error_resp_to_target(
                                reply_target,
                                orig_req_id,
                                &route.ch,
                                ErrorCode::PeerOffline,
                                format!("target peer '{}' is offline", route.dst),
                            )
                            .await;
                    }
                    ForwardEnqueueResult::BacklogFull => {
                        let _ = inner.forward_pending.lock().unwrap().remove(&hub_req_id);
                        warn!(
                            src = %src_peer_id,
                            dst = %route.dst,
                            "rejected forwarded REQ because target peer forwarding backlog is full"
                        );
                        inner
                            .send_error_resp_to_target(
                                reply_target,
                                orig_req_id,
                                &route.ch,
                                ErrorCode::Timeout,
                                format!("target peer '{}' outbound backlog is full", route.dst),
                            )
                            .await;
                    }
                }
            }
        }
        FrameType::Resp => {
            let req_id = frame.req_id;
            let route: RouteHeader = match frame.parse_header() {
                Ok(h) => h,
                Err(err) => {
                    warn!(src = %src_peer_id, error = %err, "invalid RESP route header");
                    return;
                }
            };

            // 1. Check if this RESP belongs to a PC-initiated `hub.request_to(...)`.
            //    Check both address and original sender before consuming the response.
            let pc_pending = {
                let mut map = inner.pc_pending.lock().unwrap();
                match map.get(&req_id) {
                    Some(p) if p.dst_peer_id == src_peer_id && p.responder.same_sender(link_tx) => {
                        map.remove(&req_id)
                    }
                    Some(p) => {
                        warn!(
                            req_id,
                            expected_peer = %p.dst_peer_id,
                            actual_peer = %src_peer_id,
                            "ignoring RESP from wrong responder for pending PC request"
                        );
                        return;
                    }
                    None => None,
                }
            };
            if let Some(pending) = pc_pending {
                let ok = !frame.is_error();
                inner.emit_traffic(
                    TrafficKind::Resp,
                    src_peer_id,
                    PEER_PC,
                    route.ch.clone(),
                    frame.payload.len(),
                    ok,
                    Some(transport_kind.clone()),
                );
                let res = if !ok {
                    Err(ConnektError::Remote {
                        code: route.err_code.unwrap_or(ErrorCode::InternalError),
                        message: route.err_msg.unwrap_or_default(),
                    })
                } else {
                    Ok(frame.payload)
                };
                let _ = pending.tx.send(res);
                return;
            }

            // 2. Otherwise check if this RESP belongs to a forwarded Peer -> Peer request.
            //    Verify `dst_peer_id == src_peer_id` BEFORE removing!
            let fwd_pending = {
                let mut map = inner.forward_pending.lock().unwrap();
                match map.get(&req_id) {
                    Some(p)
                        if p.dst_peer_id == src_peer_id
                            && p.responder
                                .as_ref()
                                .is_some_and(|tx| tx.same_sender(link_tx)) =>
                    {
                        map.remove(&req_id)
                    }
                    Some(p) => {
                        warn!(
                            req_id,
                            expected_peer = %p.dst_peer_id,
                            actual_peer = %src_peer_id,
                            "ignoring RESP from wrong responder for pending forwarded request"
                        );
                        return;
                    }
                    None => None,
                }
            };
            if let Some(mut pending) = fwd_pending {
                let ok = !frame.is_error();
                if let (true, Some(offer)) = (ok, pending.file_offer.take()) {
                    offer.response(&frame.payload);
                }
                inner.emit_traffic(
                    TrafficKind::Resp,
                    src_peer_id,
                    pending.orig_src.clone(),
                    pending.channel.clone(),
                    frame.payload.len(),
                    ok,
                    Some(transport_kind.clone()),
                );
                let mut fwd_route = route;
                fwd_route.src = src_peer_id.to_string();
                fwd_route.dst = pending.orig_src.clone();
                if let Ok(fwd_frame) =
                    Frame::with_json_header(FrameType::Resp, &fwd_route, frame.payload)
                {
                    // Propagate ONLY business flags (`FLAG_IS_ERROR`); never leak source-link
                    // session flags (`FLAG_HAS_SEQ`) onto the destination connection.
                    let fwd_frame = fwd_frame
                        .with_req_id(pending.orig_req_id)
                        .with_flags(frame.flags & FLAG_IS_ERROR);
                    inner
                        .forward_frame_to_reply_target(&pending.orig_reply_target, fwd_frame)
                        .await;
                }
            }
        }
        FrameType::StreamOpen => {
            handle_stream_open(inner, src_peer_id, link_id, transport_kind, link_tx, frame).await;
        }
        FrameType::StreamChunk => {
            handle_stream_chunk(inner, src_peer_id, link_tx, source_group, frame).await;
        }
        FrameType::StreamClose => {
            handle_stream_close(inner, src_peer_id, link_tx, frame).await;
        }
        other => {
            debug!(peer_id = %src_peer_id, frame_type = ?other, "ignoring unsupported frame type");
        }
    }
}

fn spawn_local_pc_relay(
    inner: Arc<HubInner>,
    local_stream_id: u32,
    pc_tx: mpsc::Sender<StreamItem>,
    abort_state: Arc<InboundAbortState>,
    mut relay_rx: mpsc::Receiver<StreamRelayItem>,
) {
    let timeout = inner.config.slow_consumer_timeout;
    tokio::spawn(async move {
        while let Some(item) = relay_rx.recv().await {
            match item {
                StreamRelayItem::Chunk(bytes, group) => {
                    match tokio::time::timeout(timeout, pc_tx.send(StreamItem::Chunk(bytes, group)))
                        .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) => break,
                        Err(_) => {
                            warn!(
                                stream_id = local_stream_id,
                                "pruning stalled PC inbound stream receiver"
                            );
                            inner
                                .prune_stalled_local_pc(
                                    local_stream_id,
                                    &abort_state,
                                    ErrorCode::Timeout,
                                    "PC stream receiver timed out; consumer too slow".to_string(),
                                )
                                .await;
                            break;
                        }
                    }
                }
                StreamRelayItem::Closed(err) => {
                    if let Some((code, msg)) = err {
                        if pc_tx
                            .try_send(StreamItem::Closed(Some((code.clone(), msg.clone()))))
                            .is_err()
                        {
                            abort_state.abort(code, msg);
                        }
                    } else if tokio::time::timeout(timeout, pc_tx.send(StreamItem::Closed(None)))
                        .await
                        .is_err()
                    {
                        abort_state.abort(
                            ErrorCode::Timeout,
                            "PC stream receiver timed out waiting for EOF".to_string(),
                        );
                    }
                    break;
                }
            }
        }
    });
}

fn spawn_peer_relay(
    inner: Arc<HubInner>,
    peer_id: String,
    downstream_stream_id: u32,
    channel: String,
    is_multipath: bool,
    tx: LinkTx,
    initial_open: Option<Frame>,
    mut relay_rx: mpsc::Receiver<StreamRelayItem>,
) {
    let timeout = inner.config.slow_consumer_timeout;
    tokio::spawn(async move {
        if let Some(open_frame) = initial_open {
            match tokio::time::timeout(timeout, tx.send_bulk(open_frame)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    inner
                        .prune_dead_downstream(&peer_id, downstream_stream_id)
                        .await;
                    return;
                }
                Err(_) => {
                    warn!(
                        peer_id = %peer_id,
                        stream_id = downstream_stream_id,
                        "pruning stalled downstream peer on STREAM_OPEN"
                    );
                    inner
                        .prune_stalled_downstream(&peer_id, downstream_stream_id, &tx)
                        .await;
                    return;
                }
            }
        }
        while let Some(item) = relay_rx.recv().await {
            match item {
                StreamRelayItem::Chunk(bytes, _) => {
                    if !is_multipath && channel.starts_with(crate::file::PREFIX) {
                        tx.pace_file().await;
                    }
                    let frame = build_chunk_frame(downstream_stream_id, bytes);
                    match tokio::time::timeout(timeout, tx.send_bulk(frame)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) => {
                            inner
                                .prune_dead_downstream(&peer_id, downstream_stream_id)
                                .await;
                            break;
                        }
                        Err(_) => {
                            warn!(
                                peer_id = %peer_id,
                                stream_id = downstream_stream_id,
                                "pruning stalled downstream peer on relayed stream"
                            );
                            inner
                                .prune_stalled_downstream(&peer_id, downstream_stream_id, &tx)
                                .await;
                            break;
                        }
                    }
                }
                StreamRelayItem::Closed(err) => {
                    let frame = build_close_frame(downstream_stream_id, &channel, err.clone());
                    match tokio::time::timeout(timeout, tx.send_bulk(frame)).await {
                        Ok(Ok(())) | Ok(Err(_)) => {}
                        Err(_) => {
                            let terminal_err = err.unwrap_or((
                                ErrorCode::Timeout,
                                "relayed stream close timed out on full outbound queue".to_string(),
                            ));
                            let err_frame = build_close_frame(
                                downstream_stream_id,
                                &channel,
                                Some(terminal_err),
                            );
                            let _ = tx.try_send_bulk_tail(err_frame);
                        }
                    }
                    break;
                }
            }
        }
    });
}

// File path statistics describe this hop. Stamp at read/write before reorder
// or after final link selection, so replay and failover use their actual link.
// An application stream's metadata remains opaque.
fn stamp_file_open_group(frame: &mut Frame, group: &str) {
    if frame.frame_type != FrameType::StreamOpen {
        return;
    }
    let Ok(mut route) = frame.parse_header::<RouteHeader>() else {
        return;
    };
    if !route.ch.starts_with(crate::file::PREFIX) || !route.meta.get("mp").is_some_and(|v| v == "1")
    {
        return;
    }
    route.meta.insert("_mp_group".into(), group.to_owned());
    if let Ok(header) = serde_json::to_vec(&route) {
        frame.header = header.into();
    }
}

async fn handle_stream_open(
    inner: &Arc<HubInner>,
    src_peer_id: &str,
    link_id: u64,
    transport_kind: &TransportKind,
    link_tx: &LinkTx,
    frame: Frame,
) {
    let upstream_stream_id = frame.stream_id;
    let route: RouteHeader = match frame.parse_header() {
        Ok(h) => h,
        Err(err) => {
            warn!(src = %src_peer_id, error = %err, "invalid STREAM_OPEN route header");
            return;
        }
    };
    if !crate::protocol::valid_client_stream_id(upstream_stream_id) {
        let close = build_close_frame(
            upstream_stream_id,
            &route.ch,
            Some((
                ErrorCode::InvalidRequest,
                "client STREAM_OPEN requires a nonzero odd ID".to_string(),
            )),
        );
        let _ = link_tx.try_send_high(close);
        return;
    }

    let file_slot = match inner
        .file_admission
        .open(src_peer_id, &route.dst, &route.ch, &route.meta)
    {
        Ok(slot) if slot.is_none() || route.dsts.is_empty() => slot,
        _ => {
            let error = (
                ErrorCode::InvalidRequest,
                "file stream needs one accepted offer".into(),
            );
            let _ = link_tx.try_send_high(build_close_frame(
                upstream_stream_id,
                &route.ch,
                Some(error),
            ));
            return;
        }
    };

    // Parse destination set (`dst` and/or `dsts`).
    let mut is_broadcast = route.dst == PEER_BROADCAST;
    let mut deliver_to_pc = route.dst == PEER_PC;
    let mut peer_targets: Vec<&str> = Vec::new();

    if !route.dsts.is_empty() {
        for t in &route.dsts {
            let s = t.trim();
            if s.is_empty() || s == src_peer_id {
                continue;
            }
            if s == PEER_BROADCAST {
                is_broadcast = true;
                deliver_to_pc = true;
            } else if s == PEER_PC {
                deliver_to_pc = true;
            } else {
                peer_targets.push(s);
            }
        }
    } else if !route.dst.is_empty() && route.dst != PEER_PC && route.dst != PEER_BROADCAST {
        if route.dst != src_peer_id {
            peer_targets.push(route.dst.as_str());
        }
    }
    if is_broadcast {
        deliver_to_pc = true;
    }

    let is_multipath_file = file_slot.as_ref().is_some_and(|s| s.is_multipath());
    let relay_cap = if is_multipath_file {
        inner.config.bulk_queue_capacity.clamp(64, 128)
    } else {
        inner.config.stream_buffer_chunks.clamp(4, 16)
    };
    let mut downstream_targets: Vec<DownstreamTarget> = Vec::new();
    let mut telemetry_dsts: Vec<String> = Vec::new();
    let mut pc_no_handler = false;

    // 1. Local PC target (if requested).
    let mut pending_pc_dispatch: Option<(
        StreamHandler,
        InboundStream,
        u32,
        mpsc::Sender<StreamItem>,
        Arc<InboundAbortState>,
        mpsc::Receiver<StreamRelayItem>,
    )> = None;
    if deliver_to_pc {
        let handler = {
            let map = inner.stream_handlers.read().await;
            map.get(&route.ch).cloned()
        };
        let handler = match handler {
            Some(h) => Some(h),
            None => inner.fallback_stream_handler.read().await.clone(),
        };

        if let Some(h) = handler {
            let local_stream_id = inner.alloc_stream_id();
            let (tx, rx) = mpsc::channel::<StreamItem>(inner.config.stream_buffer_chunks.max(1));
            let abort_state = Arc::new(InboundAbortState::new());
            let (relay_tx, relay_rx) = mpsc::channel::<StreamRelayItem>(relay_cap);
            let inbound = InboundStream::new(
                inner.clone(),
                local_stream_id,
                src_peer_id.to_string(),
                route.ch.clone(),
                route.meta.clone(),
                rx,
                abort_state.clone(),
            );
            downstream_targets.push(DownstreamTarget::LocalPc {
                local_stream_id,
                tx: tx.clone(),
                abort_state: abort_state.clone(),
                relay_tx: Some(relay_tx),
            });
            telemetry_dsts.push(PEER_PC.to_string());
            pending_pc_dispatch = Some((h, inbound, local_stream_id, tx, abort_state, relay_rx));
        } else {
            pc_no_handler = true;
        }
    }

    // 2. Remote peer targets (single, multicast subset, or broadcast).
    let (resolved_peers, blocked) = {
        let reg = inner.registry.read().await;
        let mut targets = if is_broadcast {
            reg.all_active_links(Some(src_peer_id))
        } else {
            reg.links_for_peers(peer_targets.iter().copied(), Some(src_peer_id))
        };
        let count = targets.len();
        targets.retain(|(id, ..)| reg.can_relay(src_peer_id, link_tx, id));
        let blocked = targets.len() != count;
        (targets, blocked)
    };

    let mut pending_peer_opens: Vec<(
        String,
        u32,
        LinkTx,
        Frame,
        mpsc::Receiver<StreamRelayItem>,
    )> = Vec::with_capacity(resolved_peers.len());

    for (target_peer_id, target_link_id, _, tx) in resolved_peers {
        let downstream_stream_id = inner.alloc_stream_id_for_peer(&target_peer_id).await;
        let mut fwd_hdr = RouteHeader {
            src: src_peer_id.to_string(),
            dst: target_peer_id.clone(),
            dsts: Vec::new(),
            ch: route.ch.clone(),
            meta: route.meta.clone(),
            err_code: None,
            err_msg: None,
        };
        if is_multipath_file {
            // An upstream resource cannot pin the downstream scheduler.
            fwd_hdr.meta.remove("_mp_group");
        }
        if let Ok(open_frame) =
            Frame::with_json_header(FrameType::StreamOpen, &fwd_hdr, Bytes::new())
        {
            let (relay_tx, relay_rx) = mpsc::channel::<StreamRelayItem>(relay_cap);
            downstream_targets.push(DownstreamTarget::Peer {
                peer_id: target_peer_id.clone(),
                link_id: target_link_id,
                downstream_stream_id,
                tx: tx.clone(),
                relay_tx: Some(relay_tx),
            });
            pending_peer_opens.push((
                target_peer_id,
                downstream_stream_id,
                tx,
                open_frame.with_stream_id(downstream_stream_id),
                relay_rx,
            ));
        }
    }

    if downstream_targets.is_empty() {
        let (code, msg) = if blocked {
            (
                ErrorCode::InvalidRequest,
                RELAY_POLICY_MISMATCH.into(),
            )
        } else if pc_no_handler && peer_targets.is_empty() && !is_broadcast {
            (
                ErrorCode::NoHandler,
                format!("no stream handler registered for channel '{}'", route.ch),
            )
        } else {
            (
                ErrorCode::PeerOffline,
                "no online target peers for stream".to_string(),
            )
        };
        let close = build_close_frame(upstream_stream_id, &route.ch, Some((code, msg)));
        let _ = link_tx.try_send_high(close);
        return;
    }

    // Register route BEFORE sending any STREAM_OPEN or spawning handlers so an immediate
    // receiver `reject()` always finds this route in `stream_table`.
    if let Err(err) = inner
        .register_stream(
            src_peer_id,
            upstream_stream_id,
            StreamRoute {
                file_slot: file_slot.map(Box::new),
                channel: route.ch.clone(),
                upstream: UpstreamOwner::Peer {
                    peer_id: src_peer_id.to_string(),
                    link_id,
                    tx: link_tx.clone(),
                },
                targets: downstream_targets,
            },
        )
        .await
    {
        let close = build_close_frame(
            upstream_stream_id,
            &route.ch,
            Some((ErrorCode::InvalidRequest, err.to_string())),
        );
        let _ = link_tx.try_send_high(close);
        return;
    }

    if let Some((handler, inbound, local_stream_id, pc_tx, abort_state, relay_rx)) =
        pending_pc_dispatch
    {
        spawn_local_pc_relay(inner.clone(), local_stream_id, pc_tx, abort_state, relay_rx);
        tokio::spawn(async move {
            handler(inbound).await;
        });
    }

    for (target_peer_id, downstream_stream_id, tx, open_frame, relay_rx) in pending_peer_opens {
        match tx.try_send_bulk(open_frame) {
            Ok(()) => {
                telemetry_dsts.push(target_peer_id.clone());
                spawn_peer_relay(
                    inner.clone(),
                    target_peer_id,
                    downstream_stream_id,
                    route.ch.clone(),
                    is_multipath_file,
                    tx,
                    None,
                    relay_rx,
                );
            }
            Err(mpsc::error::TrySendError::Full(returned_open)) => {
                telemetry_dsts.push(target_peer_id.clone());
                spawn_peer_relay(
                    inner.clone(),
                    target_peer_id,
                    downstream_stream_id,
                    route.ch.clone(),
                    is_multipath_file,
                    tx,
                    Some(returned_open),
                    relay_rx,
                );
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                inner
                    .prune_dead_downstream(&target_peer_id, downstream_stream_id)
                    .await;
            }
        }
    }

    if telemetry_dsts.len() == 1 {
        inner.emit_traffic(
            TrafficKind::Stream,
            src_peer_id,
            telemetry_dsts[0].clone(),
            route.ch,
            0,
            true,
            Some(transport_kind.clone()),
        );
    } else if !telemetry_dsts.is_empty() {
        inner.emit_traffic_with_dsts(
            TrafficKind::Stream,
            src_peer_id,
            "",
            telemetry_dsts,
            route.ch,
            0,
            true,
            Some(transport_kind.clone()),
        );
    }
}

// Reliable paths share one sender. A new session using the same peer and
// stream ids must not be able to inject bytes or finish an older stream.
fn owns_stream(route: &StreamRoute, sender: &LinkTx) -> bool {
    matches!(&route.upstream, UpstreamOwner::Peer { tx, .. } if tx.same_sender(sender))
}

async fn remove_client_stream(
    inner: &HubInner,
    peer_id: &str,
    stream_id: u32,
    sender: &LinkTx,
) -> Option<StreamRoute> {
    let mut table = inner.stream_table.write().await;
    let route = table.routes.get(&(peer_id.to_owned(), stream_id))?;
    if !owns_stream(route, sender) {
        return None;
    }
    table.remove_upstream(peer_id, stream_id)
}

async fn handle_stream_chunk(
    inner: &Arc<HubInner>,
    src_peer_id: &str,
    sender: &LinkTx,
    source_group: Option<Arc<str>>,
    frame: Frame,
) {
    let (targets, is_file, is_multipath_file) = {
        let table = inner.stream_table.read().await;
        match table
            .routes
            .get(&(src_peer_id.to_string(), frame.stream_id))
        {
            Some(route) if owns_stream(route, sender) => {
                if let Some(slot) = &route.file_slot {
                    slot.activity();
                }
                let is_file = route.file_slot.is_some();
                let is_mp = route.file_slot.as_ref().is_some_and(|s| s.is_multipath());
                (route.targets.clone(), is_file, is_mp)
            }
            _ => return, // Closed, rejected or replaced stream.
        }
    };

    if is_file && (frame.payload.len() > DEFAULT_STREAM_CHUNK_SIZE || frame.payload.is_empty()) {
        let route = remove_client_stream(inner, src_peer_id, frame.stream_id, sender).await;
        if let Some(route) = route {
            inner.abort_file_route(
                src_peer_id.into(),
                frame.stream_id,
                route,
                ErrorCode::InvalidRequest,
                "Invalid file chunk size",
            );
        }
        return;
    }

    enum DeferredTarget {
        LocalPc {
            local_stream_id: u32,
            abort_state: Arc<InboundAbortState>,
            relay_tx: mpsc::Sender<StreamRelayItem>,
            bytes: Bytes,
        },
        Peer {
            peer_id: String,
            downstream_stream_id: u32,
            tx: LinkTx,
            relay_tx: mpsc::Sender<StreamRelayItem>,
            bytes: Bytes,
        },
    }

    // Hot path: ZERO JSON serialization, ZERO payload memcpy (Bytes::clone bumps refcount).
    // Pass 1: non-blocking fast delivery into each target's independent ordered relay queue.
    let mut deferred: Vec<DeferredTarget> = Vec::new();
    for target in targets {
        match target {
            DownstreamTarget::LocalPc {
                local_stream_id,
                abort_state,
                relay_tx: Some(rtx),
                ..
            } => match rtx.try_send(StreamRelayItem::Chunk(
                frame.payload.clone(),
                source_group.clone(),
            )) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(StreamRelayItem::Chunk(bytes, _))) => {
                    deferred.push(DeferredTarget::LocalPc {
                        local_stream_id,
                        abort_state,
                        relay_tx: rtx,
                        bytes,
                    });
                }
                Err(_) => {}
            },
            DownstreamTarget::Peer {
                peer_id,
                downstream_stream_id,
                tx,
                relay_tx: Some(rtx),
                ..
            } => match rtx.try_send(StreamRelayItem::Chunk(
                frame.payload.clone(),
                source_group.clone(),
            )) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(StreamRelayItem::Chunk(bytes, _))) => {
                    deferred.push(DeferredTarget::Peer {
                        peer_id,
                        downstream_stream_id,
                        tx,
                        relay_tx: rtx,
                        bytes,
                    });
                }
                Err(_) => {}
            },
            DownstreamTarget::LocalPc {
                local_stream_id,
                tx,
                abort_state,
                relay_tx: None,
            } => {
                if tx
                    .try_send(StreamItem::Chunk(
                        frame.payload.clone(),
                        source_group.clone(),
                    ))
                    .is_err()
                {
                    inner
                        .prune_stalled_local_pc(
                            local_stream_id,
                            &abort_state,
                            ErrorCode::Timeout,
                            "PC stream receiver queue full".to_string(),
                        )
                        .await;
                }
            }
            DownstreamTarget::Peer {
                peer_id,
                downstream_stream_id,
                tx,
                relay_tx: None,
                ..
            } => {
                let fwd = build_chunk_frame(downstream_stream_id, frame.payload.clone());
                if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send_bulk(fwd) {
                    inner
                        .prune_dead_downstream(&peer_id, downstream_stream_id)
                        .await;
                }
            }
        }
    }

    // A disk write or checkpoint can briefly fill the bounded relay. Preserve
    // stream ordering while giving the consumer a short chance to make room.
    // A stuck file must not hold the shared reader for the ordinary RPC timeout.
    if is_file && !deferred.is_empty() {
        let grace = inner.config.slow_consumer_timeout.min(Duration::from_millis(100));
        let started = tokio::time::Instant::now();
        let delivered = tokio::time::timeout(grace, async {
            for item in deferred {
                let (relay, bytes) = match item {
                    DeferredTarget::LocalPc { relay_tx, bytes, .. }
                    | DeferredTarget::Peer { relay_tx, bytes, .. } => (relay_tx, bytes),
                };
                relay.send(StreamRelayItem::Chunk(bytes, source_group.clone())).await?;
            }
            Ok::<(), mpsc::error::SendError<StreamRelayItem>>(())
        }).await;
        let reason = match delivered {
            Ok(Ok(())) => {
                tracing::debug!(target: "connekt_file_relay", stream_id = frame.stream_id,
                    wait_ms = started.elapsed().as_millis(), "File relay resumed after backpressure");
                return;
            }
            Ok(Err(_)) => "File relay closed",
            Err(_) => "File relay queue full",
        };
        let route = remove_client_stream(inner, src_peer_id, frame.stream_id, sender).await;
        if let Some(route) = route {
            let code = if is_multipath_file {
                ErrorCode::StreamCancelled
            } else {
                ErrorCode::Timeout
            };
            inner.abort_file_route(
                src_peer_id.into(),
                frame.stream_id,
                route,
                code,
                reason,
            );
        }
        return;
    }
    // Ordinary stream targets retain the configured independent grace period.
    if !deferred.is_empty() {
        let timeout = inner.config.slow_consumer_timeout;
        let mut set = tokio::task::JoinSet::new();
        for item in deferred {
            let inner = inner.clone();
            let src = src_peer_id.to_string();
            let source_group = source_group.clone();
            set.spawn(async move {
                match item {
                    DeferredTarget::LocalPc {
                        local_stream_id,
                        abort_state,
                        relay_tx,
                        bytes,
                    } => {
                        if tokio::time::timeout(
                            timeout,
                            relay_tx.send(StreamRelayItem::Chunk(bytes, source_group)),
                        )
                        .await
                        .is_err()
                        {
                            warn!(
                                src = %src,
                                stream_id = local_stream_id,
                                "pruning stalled PC inbound stream receiver"
                            );
                            inner
                                .prune_stalled_local_pc(
                                    local_stream_id,
                                    &abort_state,
                                    ErrorCode::Timeout,
                                    "PC stream receiver timed out; consumer too slow".to_string(),
                                )
                                .await;
                        }
                    }
                    DeferredTarget::Peer {
                        peer_id,
                        downstream_stream_id,
                        tx,
                        relay_tx,
                        bytes,
                    } => {
                        if tokio::time::timeout(
                            timeout,
                            relay_tx.send(StreamRelayItem::Chunk(bytes, source_group)),
                        )
                        .await
                        .is_err()
                        {
                            warn!(
                                src = %src,
                                dst = %peer_id,
                                stream_id = downstream_stream_id,
                                "pruning stalled downstream peer on relayed stream"
                            );
                            inner
                                .prune_stalled_downstream(&peer_id, downstream_stream_id, &tx)
                                .await;
                        }
                    }
                }
            });
        }
        while set.join_next().await.is_some() {}
    }
}

async fn handle_stream_close(
    inner: &Arc<HubInner>,
    src_peer_id: &str,
    sender: &LinkTx,
    frame: Frame,
) {
    let is_error = frame.is_error();
    let error: Option<(ErrorCode, String)> = if is_error {
        let parsed = frame.parse_header::<RouteHeader>().ok();
        let code = parsed
            .as_ref()
            .and_then(|h| h.err_code.clone())
            .unwrap_or(ErrorCode::InternalError);
        let msg = parsed
            .as_ref()
            .and_then(|h| h.err_msg.clone())
            .unwrap_or_else(|| "stream closed with error".to_string());
        Some((code, msg))
    } else {
        None
    };

    // Only a sender can finish a stream normally. Either end can report an error.
    if crate::protocol::is_hub_stream_id(frame.stream_id) {
        if !is_error {
            return;
        }
        let exhausted = {
            let mut table = inner.stream_table.write().await;
            let key = (src_peer_id.to_owned(), frame.stream_id);
            let owns_target = table
                .downstream_index
                .get(&key)
                .and_then(|upstream| table.routes.get(upstream))
                .is_some_and(|route| {
                    route.targets.iter().any(|target| {
                        matches!(
                            target,
                            DownstreamTarget::Peer { downstream_stream_id, tx, .. }
                                if *downstream_stream_id == frame.stream_id && tx.same_sender(sender)
                        )
                    })
                });
            if !owns_target {
                return;
            }
            match table.remove_downstream_checked(src_peer_id, frame.stream_id) {
                DownstreamRemoveResult::RemovedExhausted(orig_src, upstream_stream_id, route) => {
                    Some((orig_src, upstream_stream_id, route))
                }
                DownstreamRemoveResult::RemovedRemaining | DownstreamRemoveResult::NotFound => None,
            }
        };
        if let Some((orig_src, upstream_stream_id, route)) = exhausted {
            let (code, msg) = error.unwrap_or((
                ErrorCode::StreamCancelled,
                "receiver closed stream".to_string(),
            ));
            inner
                .notify_upstream_close(&orig_src, upstream_stream_id, route, code, msg)
                .await;
        }
    } else {
        let upstream_removed =
            remove_client_stream(inner, src_peer_id, frame.stream_id, sender).await;
        if let Some(route) = upstream_removed {
            inner
                .deliver_stream_close_to_targets(&route.channel, route.targets, error)
                .await;
        }
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod pairing_tests;
