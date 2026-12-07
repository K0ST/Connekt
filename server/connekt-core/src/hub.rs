use crate::error::{ConnektError, ErrorCode, Result};
use crate::protocol::{
    AppHeader, Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader,
    RouteHeader, TransportKind, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN, FLAG_IS_ERROR,
    PEER_BROADCAST, PEER_PC,
};
use crate::registry::{
    is_high_priority_frame, link_channel_with_byte_limit, now_ms, LinkRx, LinkTx, PeerRegistry,
    RegisterOutcome, UnregisterOutcome, DEFAULT_BULK_QUEUE_CAPACITY, DEFAULT_BULK_QUEUE_MAX_BYTES,
    DEFAULT_HIGH_PRIORITY_BURST_LIMIT, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD,
};
use crate::session::{
    frame_accounted_bytes, InboundReorderBuffer, OutboundReplayBuffer, ACK_FLUSH_INTERVAL,
    DEFAULT_ACK_STALL_TIMEOUT, DEFAULT_REPLAY_MAX_BYTES, DEFAULT_SESSION_RESUME_TIMEOUT,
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
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex, Notify, OwnedSemaphorePermit, RwLock, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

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
fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
    use std::fs::File;
    use std::io::Read;
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(buf)
}

#[cfg(windows)]
fn fill_os_random(buf: &mut [u8]) -> std::io::Result<()> {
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
fn fill_os_random(_buf: &mut [u8]) -> std::io::Result<()> {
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
    /// Half-open link stall threshold without ACK progress when a standby backup link is available (default 800ms).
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
// and a shared byte budget backpressure producers instead of dropping DATA or
// creating one task per frame when a synchronous callback is slow.
struct MessageJob {
    handlers: Arc<Vec<MessageHandler>>,
    message: IncomingMessage,
    _budget: OwnedSemaphorePermit,
}

#[derive(Clone)]
struct MessageLane {
    handlers: Arc<Vec<MessageHandler>>,
    tx: mpsc::Sender<MessageJob>,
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
    },
}

impl ReplyTarget {
    fn peer_id(&self) -> &str {
        match self {
            Self::Reliable { peer_id, .. } | Self::Legacy { peer_id, .. } => peer_id,
        }
    }
}

// A manual reply, a handler completion, and cancellation compete for the same
// entry. An old handler must never remove an entry for a reused request ID.
struct InboundPcReqGuard {
    inner: Arc<HubInner>,
    key: (String, u32),
    target: Arc<ReplyTarget>,
    finished: bool,
}

impl InboundPcReqGuard {
    fn claim(&mut self) -> bool {
        self.finished = true;
        let mut map = self.inner.inbound_pc_reqs.lock().unwrap();
        if map
            .get(&self.key)
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.target))
        {
            map.remove(&self.key);
            return true;
        }
        false
    }
}

impl Drop for InboundPcReqGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.claim();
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
    deadline: tokio::time::Instant,
    tx: oneshot::Sender<Result<Bytes>>,
}

struct ForwardPending {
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
    transport: TransportKind,
    /// Shared per-pipe writer mutex strictly serializing active traffic and isolated standby PONGs
    /// on the same physical link without letting a stalled standby link block healthy active links.
    writer: Arc<Mutex<Option<Box<dyn FrameWriter>>>>,
    standby_pong_pending: Arc<StdMutex<Option<Frame>>>,
    standby_pong_running: Arc<AtomicBool>,
    cancel: CancellationToken,
    disconnect: CancellationToken,
}

enum PipeCommand {
    Attach {
        pipe: PhysicalPipe,
        remote_last_rx_seq: u64,
        session_resumed: bool,
    },
    Detach {
        link_id: u64,
        transport: TransportKind,
    },
}

struct ReliablePeerSession {
    peer_id: String,
    session_id: String,
    session_epoch: u64,
    /// Becomes `true` once any USB transport (`adb`/`usbmux`) authenticates into this session,
    /// extending USB trust protection across temporary offline grace windows and Wi-Fi failover
    /// until the session expires (`PeerOffline`).
    usb_authenticated: AtomicBool,
    tx: LinkTx,
    replay: StdMutex<OutboundReplayBuffer>,
    inbound: StdMutex<InboundReorderBuffer>,
    /// Serializes `on_frame` + `handle_inbound_frame` across concurrent physical pipe readers
    /// (e.g. overlapping USB + LAN switchback) so ordered frames are never dispatched out of order.
    inbound_dispatch: Mutex<()>,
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
/// either an active USB (`adb`/`usbmux`) link is connected, OR the live reliable session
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
    pc_pending: StdMutex<HashMap<u32, PcPending>>,
    forward_pending: StdMutex<HashMap<u32, ForwardPending>>,
    /// Active peer -> PC inbound requests bound to their originating session (`ReplyTarget`)
    /// so `reply_to_request` and async handlers can never leak late responses into a newer session.
    inbound_pc_reqs: StdMutex<HashMap<(String, u32), Arc<ReplyTarget>>>,
    next_req_id: AtomicU32,
    next_stream_id: AtomicU32,
    next_link_id: AtomicU64,
    transport_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    shutdown: CancellationToken,
}

impl HubInner {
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

    async fn broadcast_peer_list(&self) {
        let (peers, senders) = {
            let reg = self.registry.read().await;
            (reg.list_peers(), reg.all_active_senders(None))
        };
        let frame = match Frame::with_json_header(
            FrameType::PeerList,
            &PeerListHeader { peers },
            Bytes::new(),
        ) {
            Ok(f) => f,
            Err(err) => {
                warn!(error = %err, "failed to encode PEER_LIST frame");
                return;
            }
        };
        for (peer_id, tx) in senders {
            if tx.try_send_high(frame.clone()).is_err() {
                debug!(peer_id = %peer_id, "dropping PEER_LIST due to full/closed outbound queue");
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
            } => {
                let resolved = {
                    let sessions = self.peer_sessions.read().await;
                    let reg = self.registry.read().await;
                    if sessions.contains_key(peer_id) || reg.peer_epoch(peer_id) != Some(*peer_epoch)
                    {
                        return Err(ConnektError::PeerOffline(peer_id.clone()));
                    }
                    reg.active_sender_with_transport(peer_id)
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
            } => {
                if sessions.contains_key(peer_id) || reg.peer_epoch(peer_id) != Some(*peer_epoch) {
                    return None;
                }
                reg.active_sender(peer_id).map(|tx| (tx, None))
            }
        }
    }

    async fn forward_frame_to_reply_target(
        self: &Arc<Self>,
        target: &ReplyTarget,
        frame: Frame,
    ) -> bool {
        match self
            .forward_frame_to_peer(target.peer_id(), frame, None, Some(target.clone()))
            .await
        {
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
    async fn forward_frame_to_peer(
        self: &Arc<Self>,
        peer_id: &str,
        frame: Frame,
        req_ctx: Option<QueuedForwardReq>,
        dst_reply_target: Option<ReplyTarget>,
    ) -> ForwardEnqueueResult {
        let target = match dst_reply_target.as_ref() {
            Some(reply_target) => self
                .resolve_reply_target_sender(reply_target)
                .await
                .map(|(tx, _)| tx),
            None => {
                let reg = self.registry.read().await;
                reg.active_sender(peer_id)
            }
        };
        self.enqueue_forward(peer_id, target, frame, req_ctx, dst_reply_target)
    }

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
        self.cancel_forward_backlog(offline_peer_id);
        {
            let mut inbound = self.inbound_pc_reqs.lock().unwrap();
            inbound.retain(|(peer_id, _), _| peer_id != offline_peer_id);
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

        // Pass 1: non-blocking fast delivery so ready receivers never wait behind slow peers.
        let mut sent_any = false;
        let mut deferred: Vec<(String, u32, LinkTx, Frame)> = Vec::new();
        let mut dead: Vec<(String, u32)> = Vec::new();
        for (peer_id, downstream_id, tx) in peer_targets {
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
    pub fn new() -> Self {
        Self {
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

    pub fn with_config(mut self, config: HubConfig) -> Self {
        self.config = config;
        self
    }

    /// Registers any custom or built-in [`Transport`] implementation.
    pub fn with_transport<T: Transport>(mut self, transport: T) -> Self {
        self.transports.push(Box::new(transport));
        self
    }

    /// Convenience helper to enable the default [`AdbTransport`].
    pub fn with_adb(self, config: AdbConfig) -> Self {
        self.with_transport(AdbTransport::new(config))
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
        let mut lan_ws_endpoint = None;
        for transport in &mut self.transports {
            transport.configure_app(&self.app_id);
            if let Some(endpoint) = transport.prepare().await? {
                lan_ws_endpoint = Some(endpoint);
            }
        }
        let event_cap = self.config.event_channel_capacity.max(1).next_power_of_two();
        let (events_tx, _) = broadcast::channel(event_cap);
        let shutdown = CancellationToken::new();
        let transport_names: Vec<String> =
            self.transports.iter().map(|t| t.name().to_string()).collect();

        let inner = Arc::new(HubInner {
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
            pc_pending: StdMutex::new(HashMap::new()),
            forward_pending: StdMutex::new(HashMap::new()),
            inbound_pc_reqs: StdMutex::new(HashMap::new()),
            next_req_id: AtomicU32::new(1),
            next_stream_id: AtomicU32::new(1),
            next_link_id: AtomicU64::new(1),
            transport_tasks: Mutex::new(Vec::new()),
            shutdown: shutdown.clone(),
        });

        let (inbound_tx, mut inbound_rx) = mpsc::channel::<InboundConnection>(128);

        // Spawn all configured transports and retain handles for graceful shutdown cleanup.
        let mut transport_handles = Vec::with_capacity(self.transports.len());
        for transport in self.transports {
            let tx = inbound_tx.clone();
            let token = shutdown.clone();
            let name = transport.name().to_string();
            let handle = tokio::spawn(async move {
                info!(transport = %name, "starting transport");
                if let Err(err) = transport.run(tx, token).await {
                    warn!(transport = %name, error = %err, "transport exited with error");
                }
            });
            transport_handles.push(handle);
        }
        *inner.transport_tasks.lock().await = transport_handles;

        // Spawn inbound connection acceptor loop.
        let accept_inner = inner.clone();
        let accept_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_shutdown.cancelled() => break,
                    maybe_conn = inbound_rx.recv() => {
                        let Some(conn) = maybe_conn else {
                            break;
                        };
                        let session_inner = accept_inner.clone();
                        tokio::spawn(async move {
                            handle_connection(session_inner, conn).await;
                        });
                    }
                }
            }
        });

        Ok(ConnektHub { inner, inbound_tx })
    }
}

/// Central PC Hub managing transports, online peers, bidirectional messages, and peer-to-peer routing.
#[derive(Clone)]
pub struct ConnektHub {
    inner: Arc<HubInner>,
    inbound_tx: mpsc::Sender<InboundConnection>,
}

impl ConnektHub {
    /// Starts the Hub inside this app with USB support for Android and iOS.
    ///
    /// Device discovery runs in the background. No LAN listener is opened.
    /// Use [`Self::builder`] to add Wi-Fi or configure a product ID.
    pub async fn create() -> Result<Self> {
        Self::builder()
            .with_adb(AdbConfig::default())
            .with_usbmux(UsbmuxConfig::default())
            .start()
            .await
    }

    pub fn builder() -> ConnektHubBuilder {
        ConnektHubBuilder::new()
    }

    /// Manually injects an [`InboundConnection`] into the hub (useful for tests or custom adapters).
    pub async fn accept_connection(&self, conn: InboundConnection) -> Result<()> {
        self.inbound_tx
            .send(conn)
            .await
            .map_err(|_| ConnektError::Closed)
    }

    /// Returns a snapshot of all currently online peers sorted by `peer_id`.
    pub async fn list_peers(&self) -> Vec<PeerInfo> {
        self.inner.registry.read().await.list_peers()
    }

    /// Returns metadata for a single online peer, if present.
    pub async fn get_peer(&self, peer_id: &str) -> Option<PeerInfo> {
        self.inner.registry.read().await.get_peer(peer_id)
    }

    /// Counts registered peers, including sessions within their reconnect window.
    pub async fn peer_count(&self) -> usize {
        self.inner.registry.read().await.peer_count()
    }

    /// Returns (connected, waiting for reconnection) from one registry snapshot.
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
    pub async fn set_lan_ws_endpoint(&self, port: u16, path: impl Into<String>) {
        self.set_lan_ws_listener(([0, 0, 0, 0], port).into(), path)
            .await;
    }

    /// Configures the actual listener used for USB failover hints and LAN discovery.
    pub async fn set_lan_ws_listener(&self, addr: std::net::SocketAddr, path: impl Into<String>) {
        *self.inner.lan_ws_endpoint.write().await = Some((addr, path.into()));
    }

    /// Returns freshly detected candidate LAN WebSocket URLs (`ws://<ip>:<port><path>`),
    /// or empty if LAN WebSocket is not configured.
    pub async fn lan_ws_urls(&self) -> Vec<String> {
        let ep = self.inner.lan_ws_endpoint.read().await.clone();
        match ep {
            Some((addr, path)) => bound_lan_ws_urls(addr, &path),
            None => Vec::new(),
        }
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
    pub async fn set_fallback_stream_handler<F, Fut>(&self, handler: F)
    where
        F: Fn(InboundStream) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let wrapped: StreamHandler = Arc::new(move |stream| Box::pin(handler(stream)));
        *self.inner.fallback_stream_handler.write().await = Some(wrapped);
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
        self.inner.pc_pending.lock().unwrap().insert(
            req_id,
            PcPending {
                dst_peer_id: dst.to_string(),
                deadline,
                tx,
            },
        );
        let mut guard = PcPendingGuard {
            inner: &self.inner,
            req_id,
            armed: true,
        };

        let transport = match tokio::time::timeout_at(
            deadline,
            self.inner.send_frame_to_peer(dst, frame),
        )
        .await
        {
            Ok(Ok(t)) => t,
            Ok(Err(err)) => return Err(err),
            Err(_) => return Err(ConnektError::Timeout(timeout)),
        };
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
        let target = self
            .inner
            .inbound_pc_reqs
            .lock()
            .unwrap()
            .remove(&(dst_peer_id.to_string(), req_id));
        let Some(target) = target else {
            return Err(ConnektError::PeerOffline(dst_peer_id.to_string()));
        };
        self.inner
            .send_reply(&target, req_id, channel, result)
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
    }

    /// Triggers [`ConnektHub::shutdown`] and waits up to `timeout` for all background transport
    /// tasks (such as ADB reverse bridge cleanup) to finish tearing down cleanly.
    pub async fn shutdown_and_wait(&self, timeout: Duration) {
        self.shutdown();
        let handles = std::mem::take(&mut *self.inner.transport_tasks.lock().await);
        if handles.is_empty() {
            return;
        }
        let _ = tokio::time::timeout(timeout, async move {
            for handle in handles {
                let _ = handle.await;
            }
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
    hub: ConnektHub,
    name: String,
}

impl ChannelHandle {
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

    /// Registers an async handler for `REQ` commands on this channel.
    pub async fn on_request<F, Fut>(&self, handler: F)
    where
        F: Fn(IncomingRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static,
    {
        self.hub.on_request(self.name.clone(), handler).await;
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

async fn handle_connection(inner: Arc<HubInner>, mut conn: InboundConnection) {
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
    let hello = match hello_frame.parse_header::<AppHeader<HelloHeader>>() {
        Ok(scoped) if scoped.app_id.trim() != inner.app_id => {
            debug!("rejecting HELLO for another app_id");
            spawn_close_writer(conn.writer);
            return;
        }
        // Multicast routing trims destinations before checking reserved names.
        Ok(AppHeader { header: h, .. })
            if !matches!(h.peer_id.trim(), "" | PEER_PC | PEER_BROADCAST) =>
        {
            h
        }
        Ok(scoped) => {
            warn!(peer_id = %scoped.header.peer_id, "invalid peer_id in HELLO");
            return;
        }
        Err(err) => {
            warn!(error = %err, "failed to parse HELLO header");
            return;
        }
    };

    let peer_id = hello.peer_id.clone();
    let transport_kind = conn.meta.transport.clone();
    let link_id = inner.alloc_link_id();

    // Route peers advertising `reliable_failover` + non-empty `session_id` through the
    // zero-loss session migration engine; keep legacy peers on the exact original fast path.
    if hello.supports_reliable_failover() {
        handle_reliable_connection(inner, conn, hello, transport_kind, link_id).await;
        return;
    }

    let handshake = inner.handshake_for(&peer_id);
    let gate = handshake.gate.lock().await;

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
    let lan_urls = match inner.lan_ws_endpoint.read().await.clone() {
        Some((addr, path)) => bound_lan_ws_urls(addr, &path),
        None => Vec::new(),
    };
    let ack = HelloAckHeader {
        hub_id: inner.hub_id.clone(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps: Vec::new(),
        last_rx_seq: 0,
        resumed: false,
    };
    let ack = AppHeader::new(&inner.app_id, ack);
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

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = writer_cancel.cancelled() => break,
                _ = transport_disconnect.cancelled() => break,
                maybe_frame = out_rx.recv() => {
                    let Some(frame) = maybe_frame else { break; };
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
        let outcome = reg.register_link(
            hello,
            transport_kind.clone(),
            conn.meta.serial.clone(),
            link_id,
            out_tx.clone(),
            link_cancel.clone(),
        );
        let epoch = reg.peer_epoch(&peer_id).unwrap_or(0);
        (outcome, epoch)
    };
    let reply_target = ReplyTarget::Legacy {
        peer_id: peer_id.clone(),
        peer_epoch: legacy_peer_epoch,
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
    let mut reader = conn.reader;
    loop {
        let next_frame = tokio::select! {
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

        handle_inbound_frame(
            &inner,
            link_id,
            &transport_kind,
            &out_tx,
            &reply_target,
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
                let _ = session.pipe_cmd_tx.send(PipeCommand::Detach {
                    link_id,
                    transport,
                });
                running.store(false, Ordering::Release);
                break;
            }
        }
    });
}

fn best_pipe_transport(pipes: &HashMap<TransportKind, PhysicalPipe>) -> Option<TransportKind> {
    pipes
        .keys()
        .max_by(|a, b| {
            a.priority()
                .cmp(&b.priority())
                .then_with(|| b.as_str().cmp(a.as_str()))
        })
        .cloned()
}

fn evict_pipe(
    pipes: &mut HashMap<TransportKind, PhysicalPipe>,
    transport: &TransportKind,
    session: &ReliablePeerSession,
    was_active: bool,
) {
    if let Some(removed) = pipes.remove(transport) {
        session.remove_pong(removed.link_id);
        removed.cancel.cancel();
        spawn_close_pipe_writer(removed.writer);
    }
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
    pipes: &mut HashMap<TransportKind, PhysicalPipe>,
    active_kind: &TransportKind,
    frame: &Frame,
    session: &ReliablePeerSession,
    write_timeout: Duration,
    ack_stall_timeout: Duration,
) -> PipeWriteOutcome {
    let has_standby = pipes.len() >= 2;
    let Some(pipe) = pipes.get(active_kind) else {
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
        writer.write_frame(frame).await
    };

    let res = tokio::select! {
        biased;
        _ = session.session_cancel.cancelled() => return PipeWriteOutcome::SessionCancelled,
        _ = pipe_cancel.cancelled() => Err(()),
        _ = pipe_disconnect.cancelled() => Err(()),
        _ = wait_until_ack_stalled(session, ack_stall_timeout), if has_standby => {
            warn!(
                peer_id = %session.peer_id,
                transport = %active_kind.as_str(),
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
                        transport = %active_kind.as_str(),
                        error = %err,
                        "reliable pipe write failed; failing over"
                    );
                    Err(())
                }
                Err(_) => {
                    warn!(
                        peer_id = %session.peer_id,
                        transport = %active_kind.as_str(),
                        ?write_timeout,
                        "reliable pipe write timed out; failing over"
                    );
                    Err(())
                }
            }
        }
    };

    if res.is_err() {
        evict_pipe(pipes, active_kind, session, true);
        PipeWriteOutcome::PipeEvicted
    } else {
        PipeWriteOutcome::Ok
    }
}

fn apply_pipe_command(
    cmd: PipeCommand,
    pipes: &mut HashMap<TransportKind, PhysicalPipe>,
    session: &ReliablePeerSession,
) {
    match cmd {
        PipeCommand::Attach {
            pipe,
            remote_last_rx_seq,
            session_resumed,
        } => {
            let prev_active_link_id =
                best_pipe_transport(pipes).and_then(|k| pipes.get(&k).map(|p| p.link_id));
            let transport = pipe.transport.clone();
            if let Some(old) = pipes.insert(transport, pipe) {
                session.remove_pong(old.link_id);
                old.cancel.cancel();
                spawn_close_pipe_writer(old.writer);
            }
            session.active_pipes.store(pipes.len(), Ordering::Release);
            let new_active_link_id =
                best_pipe_transport(pipes).and_then(|k| pipes.get(&k).map(|p| p.link_id));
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
        PipeCommand::Detach { link_id, transport } => {
            session.remove_pong(link_id);
            let matches = pipes
                .get(&transport)
                .is_some_and(|p| p.link_id == link_id);
            if matches {
                let was_active = best_pipe_transport(pipes).as_ref() == Some(&transport);
                if let Some(removed) = pipes.remove(&transport) {
                    removed.cancel.cancel();
                    spawn_close_pipe_writer(removed.writer);
                }
                session.active_pipes.store(pipes.len(), Ordering::Release);
                if was_active {
                    let mut replay = session.replay.lock().unwrap();
                    let acked = replay.acked_seq();
                    replay.prepare_replay(acked);
                    drop(replay);
                    session.immediate_ack_needed.store(true, Ordering::Release);
                }
            }
        }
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
    let mut pipes: HashMap<TransportKind, PhysicalPipe> = HashMap::new();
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

        let Some(active_kind) = best_pipe_transport(&pipes) else {
            continue;
        };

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
                    transport = %active_kind.as_str(),
                    ?ack_stall_timeout,
                    "active transport made no ACK progress while standby is available; failing over"
                );
                evict_pipe(&mut pipes, &active_kind, &session, true);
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
                &active_kind,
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
            let target_kind = pipes
                .iter()
                .find(|(_, p)| p.link_id == target_link_id)
                .map(|(k, _)| k.clone());
            if let Some(kind) = target_kind {
                if kind == active_kind {
                    match write_frame_on_active_pipe(
                        &mut pipes,
                        &active_kind,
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
                } else if let Some(standby_pipe) = pipes.get(&kind) {
                    enqueue_standby_pong(standby_pipe, frame, &session, write_timeout);
                }
            }
        }

        let Some(active_kind) = best_pipe_transport(&pipes) else {
            continue;
        };

        // 6. Priority 0b: Drain unacknowledged replay frames in strict ascending seq order BEFORE
        //    pulling any new frames from `out_rx`.
        let next_replay = session.replay.lock().unwrap().pop_replay();
        if let Some(replay_frame) = next_replay {
            match write_frame_on_active_pipe(
                &mut pipes,
                &active_kind,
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

            let Some(active_pipe) = pipes.get(&active_kind) else {
                continue;
            };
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
                    evict_pipe(&mut pipes, &active_kind, &session, true);
                    continue;
                }
                _ = active_disconnect.cancelled() => {
                    evict_pipe(&mut pipes, &active_kind, &session, true);
                    continue;
                }
                _ = session.wake_notify.notified() => {
                    continue;
                }
                _ = wait_until_ack_stalled(&session, ack_stall_timeout), if has_standby => {
                    warn!(
                        peer_id = %session.peer_id,
                        transport = %active_kind.as_str(),
                        ?ack_stall_timeout,
                        "active transport idle-stalled without ACK; failing over to standby"
                    );
                    evict_pipe(&mut pipes, &active_kind, &session, true);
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
            &active_kind,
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
    for (_, pipe) in pipes.drain() {
        pipe.cancel.cancel();
        spawn_close_pipe_writer(pipe.writer);
    }
    session.active_pipes.store(0, Ordering::Release);
}

async fn handle_reliable_connection(
    inner: Arc<HubInner>,
    mut conn: InboundConnection,
    hello: HelloHeader,
    transport_kind: TransportKind,
    link_id: u64,
) {
    let peer_id = hello.peer_id.clone();
    let session_id = hello.session_id.clone();
    let remote_last_rx_seq = hello.last_rx_seq;

    let handshake = inner.handshake_for(&peer_id);
    let gate = handshake.gate.lock().await;

    // 1. Read-only peek BEFORE writing HELLO_ACK: do NOT cancel any grace timer, do NOT spawn a
    //    pump, and do NOT tear down any existing live session until the handshake write succeeds.
    //    Also enforce S2 Part 2 + A3 (USB transport trust precedence): when `peer_id` is
    //    USB-protected (active USB link OR USB-authenticated reliable session in grace/failover),
    //    reject any lower-trust transport (`lan`/`relay`/custom) whose `session_id` does not match
    //    the active reliable session.
    let (planned_existing, resumed, last_rx_seq) = {
        let sessions = inner.peer_sessions.read().await;
        let reg = inner.registry.read().await;
        match sessions.get(&peer_id).cloned() {
            Some(existing)
                if existing.session_id == session_id && !existing.session_cancel.is_cancelled() =>
            {
                let rx_seq = existing.inbound.lock().unwrap().last_contiguous_seq();
                (Some(existing), true, rx_seq)
            }
            _ => {
                if !transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id) {
                    warn!(
                        peer_id = %peer_id,
                        transport = %transport_kind.as_str(),
                        "rejecting lower-trust HELLO with mismatched session_id while USB trust protection is active"
                    );
                    spawn_close_writer(conn.writer);
                    return;
                }
                (None, false, 0)
            }
        }
    };

    // 2. Send HELLO_ACK advertising unique `hub_id`, `reliable_failover`, `last_rx_seq`, and `resumed`.
    let lan_urls = match inner.lan_ws_endpoint.read().await.clone() {
        Some((addr, path)) => bound_lan_ws_urls(addr, &path),
        None => Vec::new(),
    };
    let ack = HelloAckHeader {
        hub_id: inner.hub_id.clone(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps: vec![CAP_RELIABLE_FAILOVER.to_string()],
        last_rx_seq,
        resumed,
    };
    let ack = AppHeader::new(&inner.app_id, ack);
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
            reg.register_link(
                hello,
                transport_kind.clone(),
                conn.meta.serial.clone(),
                link_id,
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
                    if !transport_kind.is_usb() && is_usb_protected(&sessions, &reg, &peer_id) {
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
                        let new_session = Arc::new(ReliablePeerSession {
                            peer_id: peer_id.clone(),
                            session_id: session_id.clone(),
                            session_epoch: inner.alloc_link_id(),
                            usb_authenticated: AtomicBool::new(transport_kind.is_usb()),
                            tx: session_tx,
                            replay: StdMutex::new(OutboundReplayBuffer::new(
                                inner.config.replay_max_bytes,
                            )),
                            inbound: StdMutex::new(InboundReorderBuffer::new()),
                            inbound_dispatch: Mutex::new(()),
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
                        } else {
                            let outcome = reg.register_link(
                                hello_opt.take().unwrap(),
                                transport_kind.clone(),
                                conn.meta.serial.clone(),
                                link_id,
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
                    inner.registry.write().await.register_link(
                        hello_opt.take().unwrap(),
                        transport_kind.clone(),
                        conn.meta.serial.clone(),
                        link_id,
                        session.tx.clone(),
                        link_cancel.clone(),
                    )
                };
                (session, link_cancel, reg_outcome, false)
            }
        }
    };

    // 4. Attach physical pipe writer to session pump before entering the read loop.
    let pipe = PhysicalPipe {
        link_id,
        transport: transport_kind.clone(),
        writer: Arc::new(Mutex::new(Some(conn.writer))),
        standby_pong_pending: Arc::new(StdMutex::new(None)),
        standby_pong_running: Arc::new(AtomicBool::new(false)),
        cancel: link_cancel.clone(),
        disconnect: conn.disconnect.clone(),
    };
    if session
        .pipe_cmd_tx
        .send(PipeCommand::Attach {
            pipe,
            remote_last_rx_seq,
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

    drop(gate);
    drop(handshake);

    match register_outcome {
        RegisterOutcome::Online(info) => {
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
    let mut reader = conn.reader;
    loop {
        let next_frame = tokio::select! {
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

        match next_frame.frame_type {
            FrameType::Ack => {
                if let Some(ack_seq) = next_frame.ack_seq() {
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
            FrameType::Ping => {
                let pong = build_pong_frame(&next_frame);
                session.queue_pong(link_id, pong);
                session.wake_notify.notify_one();
            }
            FrameType::Pong => {}
            _ => {
                // Serialize reorder extraction + dispatch across concurrent USB/LAN readers so
                // frames popped in strict seq order can never overtake each other before dispatch.
                let _dispatch_guard = session.inbound_dispatch.lock().await;
                let (ready_frames, should_ack, has_pending_ack) = {
                    let mut inbound = session.inbound.lock().unwrap();
                    let (ready, ack_now) = inbound.on_frame(next_frame);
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

                for ordered_frame in ready_frames {
                    handle_inbound_frame(
                        &inner,
                        session.session_epoch,
                        &transport_kind,
                        &session.tx,
                        &reply_target,
                        ordered_frame,
                    )
                    .await;
                }
            }
        }
    }

    // 6. Detach closed pipe immediately; keep session + streams alive on surviving pipe or grace window!
    link_cancel.cancel();
    let _ = session.pipe_cmd_tx.send(PipeCommand::Detach {
        link_id,
        transport: transport_kind.clone(),
    });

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
        UnregisterOutcome::Updated(info) => {
            info!(
                peer_id = %info.peer_id,
                active = %info.active_transport.as_str(),
                "reliable peer pipe closed; seamlessly migrated to remaining transport"
            );
            inner.emit_hub_event(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Suspended(info) => {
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
) {
    let msg = IncomingMessage {
        src: src.to_string(),
        dst: dst.to_string(),
        channel: channel.to_string(),
        payload: payload.clone(),
        ts_ms: now_ms(),
    };
    inner.emit_hub_event(HubEvent::Message(msg.clone()));
    let Some(lane) = inner.message_handlers.read().await.get(channel).cloned() else {
        return;
    };
    let cost = msg.payload.len().clamp(1, MAX_EVENT_BROADCAST_BYTES) as u32;
    tokio::select! {
        _ = inner.shutdown.cancelled() => {}
        _ = async {
            let Ok(budget) = inner.handler_budget.clone().acquire_many_owned(cost).await else {
                return;
            };
            let _ = lane.tx.send(MessageJob {
                handlers: lane.handlers,
                message: msg,
                _budget: budget,
            }).await;
        } => {}
    }
}

async fn handle_inbound_frame(
    inner: &Arc<HubInner>,
    link_id: u64,
    transport_kind: &TransportKind,
    link_tx: &LinkTx,
    reply_target: &ReplyTarget,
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
                    deliver_pc_message(inner, &route.src, PEER_PC, &route.ch, &frame.payload).await;
                    true
                } else if let Ok(fwd) =
                    Frame::with_json_header(FrameType::Data, &route, frame.payload)
                {
                    let tx = inner.registry.read().await.active_sender(&route.dst);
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
            if deliver_to_pc {
                let dst = if broadcast { PEER_BROADCAST } else { PEER_PC };
                deliver_pc_message(inner, &route.src, dst, &route.ch, &frame.payload).await;
                delivered.push(PEER_PC.to_string());
            }

            // Resolve the whole group in one registry read, then queue independently.
            let mut ok = true;
            let targets = if broadcast {
                route.dst = PEER_BROADCAST.to_string();
                route.dsts.clear();
                inner
                    .registry
                    .read()
                    .await
                    .all_active_senders(Some(src_peer_id))
            } else {
                let mut seen = std::collections::HashSet::new();
                let mut resolved = Vec::new();
                {
                    let registry = inner.registry.read().await;
                    for id in route.dsts.iter().map(|id| id.trim()) {
                        if id.is_empty() || id == PEER_PC || id == src_peer_id || !seen.insert(id) {
                            continue;
                        }
                        if let Some(tx) = registry.active_sender(id) {
                            resolved.push((id.to_owned(), tx));
                        } else {
                            debug!(peer_id = id, "multicast destination offline");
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

            inner.emit_traffic(
                TrafficKind::Req,
                route.src.clone(),
                route.dst.clone(),
                route.ch.clone(),
                frame.payload.len(),
                true,
                Some(transport_kind.clone()),
            );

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
                        let mut guard = InboundPcReqGuard {
                            inner: inner.clone(),
                            key: (src_peer_id.to_string(), orig_req_id),
                            target: Arc::new(reply_target.clone()),
                            finished: false,
                        };
                        inner
                            .inbound_pc_reqs
                            .lock()
                            .unwrap()
                            .insert(guard.key.clone(), guard.target.clone());
                        // Event subscribers can reply as soon as they receive this event.
                        inner.emit_hub_event(HubEvent::Request(incoming.clone()));
                        tokio::spawn(async move {
                            let mut result = h(incoming).await;
                            if !guard.claim() {
                                return;
                            }
                            if let Ok(payload) = &result {
                                if let Err(err) = validate_payload_len(payload) {
                                    result = Err((ErrorCode::InvalidRequest, err.to_string()));
                                }
                            }
                            let _ = guard
                                .inner
                                .send_reply(&guard.target, orig_req_id, &route.ch, result)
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
                match inner
                    .forward_frame_to_peer(&route.dst, fwd_frame, Some(req_ctx), None)
                    .await
                {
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
            //    Verify `dst_peer_id == src_peer_id` BEFORE removing so another peer can never
            //    hijack or consume an in-flight request addressed to a different target.
            let pc_pending = {
                let mut map = inner.pc_pending.lock().unwrap();
                match map.get(&req_id) {
                    Some(p) if p.dst_peer_id == src_peer_id => map.remove(&req_id),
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
                    Some(p) if p.dst_peer_id == src_peer_id => map.remove(&req_id),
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
            if let Some(pending) = fwd_pending {
                let ok = !frame.is_error();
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
            handle_stream_chunk(inner, src_peer_id, frame).await;
        }
        FrameType::StreamClose => {
            handle_stream_close(inner, src_peer_id, frame).await;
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
                StreamRelayItem::Chunk(bytes) => {
                    match tokio::time::timeout(timeout, pc_tx.send(StreamItem::Chunk(bytes))).await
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
                StreamRelayItem::Chunk(bytes) => {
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

    let relay_cap = inner.config.stream_buffer_chunks.clamp(4, 16);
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
    let resolved_peers: Vec<(String, u64, LinkTx)> = if is_broadcast {
        inner
            .registry
            .read()
            .await
            .all_active_links(Some(src_peer_id))
            .into_iter()
            .map(|(pid, lid, _, tx)| (pid, lid, tx))
            .collect()
    } else if !peer_targets.is_empty() {
        inner
            .registry
            .read()
            .await
            .links_for_peers(peer_targets.iter().copied(), Some(src_peer_id))
            .into_iter()
            .map(|(pid, lid, _, tx)| (pid, lid, tx))
            .collect()
    } else {
        Vec::new()
    };

    let mut pending_peer_opens: Vec<(
        String,
        u32,
        LinkTx,
        Frame,
        mpsc::Receiver<StreamRelayItem>,
    )> = Vec::with_capacity(resolved_peers.len());

    for (target_peer_id, target_link_id, tx) in resolved_peers {
        let downstream_stream_id = inner.alloc_stream_id_for_peer(&target_peer_id).await;
        let fwd_hdr = RouteHeader {
            src: src_peer_id.to_string(),
            dst: target_peer_id.clone(),
            dsts: Vec::new(),
            ch: route.ch.clone(),
            meta: route.meta.clone(),
            err_code: None,
            err_msg: None,
        };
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
        let (code, msg) = if pc_no_handler && peer_targets.is_empty() && !is_broadcast {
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

async fn handle_stream_chunk(inner: &Arc<HubInner>, src_peer_id: &str, frame: Frame) {
    let targets: Vec<DownstreamTarget> = {
        let table = inner.stream_table.read().await;
        match table
            .routes
            .get(&(src_peer_id.to_string(), frame.stream_id))
        {
            Some(route) => route.targets.clone(),
            None => return, // In-flight chunk for already rejected/closed stream; silently drop.
        }
    };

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
            } => match rtx.try_send(StreamRelayItem::Chunk(frame.payload.clone())) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(StreamRelayItem::Chunk(bytes))) => {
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
            } => match rtx.try_send(StreamRelayItem::Chunk(frame.payload.clone())) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(StreamRelayItem::Chunk(bytes))) => {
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
                    .try_send(StreamItem::Chunk(frame.payload.clone()))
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

    // Pass 2: wait for all slower targets IN PARALLEL bounded by `slow_consumer_timeout`.
    // Any target that times out is explicitly pruned with an error so chunks are NEVER silently dropped.
    if !deferred.is_empty() {
        let timeout = inner.config.slow_consumer_timeout;
        let mut set = tokio::task::JoinSet::new();
        for item in deferred {
            let inner = inner.clone();
            let src = src_peer_id.to_string();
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
                            relay_tx.send(StreamRelayItem::Chunk(bytes)),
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
                            relay_tx.send(StreamRelayItem::Chunk(bytes)),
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

async fn handle_stream_close(inner: &Arc<HubInner>, src_peer_id: &str, frame: Frame) {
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
    if !is_error {
        if crate::protocol::is_hub_stream_id(frame.stream_id) {
            return;
        }
        let upstream_removed = {
            let mut table = inner.stream_table.write().await;
            table.remove_upstream(src_peer_id, frame.stream_id)
        };
        if let Some(route) = upstream_removed {
            inner
                .deliver_stream_close_to_targets(&route.channel, route.targets, None)
                .await;
        }
        return;
    }

    if crate::protocol::is_hub_stream_id(frame.stream_id) {
        let exhausted = {
            let mut table = inner.stream_table.write().await;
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
        let upstream_removed = {
            let mut table = inner.stream_table.write().await;
            table.remove_upstream(src_peer_id, frame.stream_id)
        };
        if let Some(route) = upstream_removed {
            inner
                .deliver_stream_close_to_targets(&route.channel, route.targets, error)
                .await;
        }
    }
}
