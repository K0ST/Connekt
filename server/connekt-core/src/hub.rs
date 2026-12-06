use crate::error::{ConnektError, ErrorCode, Result};
use crate::protocol::{
    Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader, RouteHeader,
    TransportKind, CAP_RELIABLE_FAILOVER, FLAG_IS_ERROR, PEER_BROADCAST, PEER_PC,
};
use crate::registry::{
    link_channel_with_byte_limit, now_ms, LinkRx, LinkTx, PeerRegistry, RegisterOutcome,
    UnregisterOutcome, DEFAULT_BULK_QUEUE_CAPACITY, DEFAULT_BULK_QUEUE_MAX_BYTES,
    DEFAULT_HIGH_PRIORITY_BURST_LIMIT, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD,
};
use crate::session::{
    InboundReorderBuffer, OutboundReplayBuffer, ACK_FLUSH_INTERVAL, DEFAULT_ACK_STALL_TIMEOUT,
    DEFAULT_REPLAY_MAX_BYTES, DEFAULT_SESSION_RESUME_TIMEOUT,
};
use crate::stream::{
    build_chunk_frame, build_close_frame, DownstreamTarget, InboundAbortState, InboundStream,
    OutboundCloseState, OutboundStream, StreamHandler, StreamItem, StreamMeta, StreamRelayItem,
    StreamRoute, StreamTable, UpstreamOwner, DEFAULT_MAX_ACTIVE_STREAMS,
    DEFAULT_STREAM_BUFFER_CHUNKS, DEFAULT_STREAM_CHUNK_SIZE,
};
use crate::transport::{
    local_lan_ws_urls, AdbConfig, AdbTransport, FrameWriter, InboundConnection, LanWsConfig,
    LanWsTransport, Transport, UsbmuxConfig, UsbmuxTransport,
};
use bytes::Bytes;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex, Notify, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const HUB_VERSION: &str = env!("CARGO_PKG_VERSION");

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
    /// Max wait time on a full downstream queue before pruning a stalled stream consumer.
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

/// Zero-allocation routing destination(s) for unidirectional [`ConnektHub::send`].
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

/// Converts a single target or a collection of targets into [`Targets`] for [`ConnektHub::send`].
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
pub type BoxRequestFuture =
    Pin<Box<dyn Future<Output = std::result::Result<Bytes, (ErrorCode, String)>> + Send + 'static>>;
pub type RequestHandler = Arc<dyn Fn(IncomingRequest) -> BoxRequestFuture + Send + Sync + 'static>;

struct PcPending {
    dst_peer_id: String,
    tx: oneshot::Sender<Result<Bytes>>,
}

struct ForwardPending {
    orig_src: String,
    dst_peer_id: String,
    orig_req_id: u32,
    channel: String,
}

struct PhysicalPipe {
    link_id: u64,
    transport: TransportKind,
    writer: Box<dyn FrameWriter>,
    cancel: CancellationToken,
    disconnect: CancellationToken,
}

enum PipeCommand {
    Attach {
        pipe: PhysicalPipe,
        remote_last_rx_seq: u64,
        is_resume: bool,
    },
    Detach {
        link_id: u64,
        transport: TransportKind,
    },
    SendOnPipe {
        link_id: u64,
        frame: Frame,
    },
}

struct ReliablePeerSession {
    peer_id: String,
    session_id: String,
    session_epoch: u64,
    tx: LinkTx,
    replay: StdMutex<OutboundReplayBuffer>,
    inbound: StdMutex<InboundReorderBuffer>,
    /// Serializes `on_frame` + `handle_inbound_frame` across concurrent physical pipe readers
    /// (e.g. overlapping USB + LAN switchback) so ordered frames are never dispatched out of order.
    inbound_dispatch: Mutex<()>,
    pipe_cmd_tx: mpsc::UnboundedSender<PipeCommand>,
    wake_notify: Arc<Notify>,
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
}

pub(crate) struct HubInner {
    config: HubConfig,
    started_at: Instant,
    transport_names: Vec<String>,
    lan_ws_endpoint: RwLock<Option<(u16, String)>>,
    registry: RwLock<PeerRegistry>,
    peer_sessions: RwLock<HashMap<String, Arc<ReliablePeerSession>>>,
    events_tx: broadcast::Sender<HubEvent>,
    message_handlers: RwLock<HashMap<String, Vec<MessageHandler>>>,
    request_handlers: RwLock<HashMap<String, RequestHandler>>,
    fallback_request_handler: RwLock<Option<RequestHandler>>,
    stream_handlers: RwLock<HashMap<String, StreamHandler>>,
    fallback_stream_handler: RwLock<Option<StreamHandler>>,
    stream_table: RwLock<StreamTable>,
    pc_pending: Mutex<HashMap<u32, PcPending>>,
    forward_pending: Mutex<HashMap<u32, ForwardPending>>,
    next_req_id: AtomicU32,
    next_stream_id: AtomicU32,
    next_link_id: AtomicU64,
    shutdown: CancellationToken,
}

impl HubInner {
    fn alloc_req_id(&self) -> u32 {
        loop {
            let id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    /// Allocates an EVEN non-zero `stream_id` (`2, 4, 6, ...`) for Hub-originated streams.
    ///
    /// Peers and Control clients allocate ODD stream IDs (`1, 3, 5, ...`), making bidirectional
    /// stream IDs on any single link mathematically disjoint so `STREAM_CLOSE` can never hit the
    /// opposite direction.
    pub(crate) fn alloc_stream_id(&self) -> u32 {
        loop {
            let seq = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let id = seq.wrapping_mul(2);
            if id != 0 {
                return id;
            }
        }
    }

    fn alloc_link_id(&self) -> u64 {
        self.next_link_id.fetch_add(1, Ordering::Relaxed)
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
        let _ = self.events_tx.send(HubEvent::Traffic(TrafficEvent {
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

    /// Fast-path non-blocking forward to `peer_id`. If the target queue is temporarily full,
    /// offloads the bounded wait to a background task so the caller's read loop never stalls.
    async fn forward_frame_nonblocking(self: &Arc<Self>, peer_id: &str, frame: Frame) {
        let target = {
            let reg = self.registry.read().await;
            reg.active_sender_with_transport(peer_id)
        };
        let Some((_, tx)) = target else {
            return;
        };
        if let Err(mpsc::error::TrySendError::Full(returned)) = tx.try_send(frame) {
            let timeout = self.config.slow_consumer_timeout;
            let dst = peer_id.to_string();
            tokio::spawn(async move {
                if tokio::time::timeout(timeout, tx.send(returned))
                    .await
                    .is_err()
                {
                    warn!(peer_id = %dst, "dropped forwarded frame after slow_consumer_timeout");
                }
            });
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

    async fn send_error_resp(
        &self,
        dst_peer_id: &str,
        req_id: u32,
        channel: &str,
        code: ErrorCode,
        message: impl Into<String>,
    ) {
        let header = RouteHeader {
            src: PEER_PC.to_string(),
            dst: dst_peer_id.to_string(),
            dsts: Vec::new(),
            ch: channel.to_string(),
            meta: BTreeMap::new(),
            err_code: Some(code),
            err_msg: Some(message.into()),
        };
        if let Ok(frame) = Frame::with_json_header(FrameType::Resp, &header, Bytes::new()) {
            let frame = frame.with_req_id(req_id).with_flags(FLAG_IS_ERROR);
            if let Ok(transport) = self.send_frame_to_peer(dst_peer_id, frame).await {
                self.emit_traffic(
                    TrafficKind::Resp,
                    PEER_PC,
                    dst_peer_id,
                    channel,
                    0,
                    false,
                    Some(transport),
                );
            }
        }
    }

    /// Fails all in-flight PC and forwarded requests targeting a peer that just went offline.
    async fn fail_pending_for_peer(&self, offline_peer_id: &str) {
        let pc_failed: Vec<PcPending> = {
            let mut map = self.pc_pending.lock().await;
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
            let mut map = self.forward_pending.lock().await;
            let keys: Vec<u32> = map
                .iter()
                .filter(|(_, p)| p.dst_peer_id == offline_peer_id)
                .map(|(k, _)| *k)
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for pending in fwd_failed {
            self.send_error_resp(
                &pending.orig_src,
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
        let _ = tx.try_send_high(err_frame);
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
        chunks: Vec<Bytes>,
    ) -> Result<bool> {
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

        let chunk_sizes: Vec<usize> = chunks.iter().map(|c| c.len()).collect();
        let mut dead_targets: Vec<(String, u32)> = Vec::new();
        let mut live_targets: Vec<(u32, LinkTx)> = Vec::with_capacity(peer_targets.len());

        // Phase 1: check & reserve atomically across all live targets.
        let mut reservations = Vec::with_capacity(peer_targets.len());
        let mut any_full = false;
        for (peer_id, downstream_id, tx) in &peer_targets {
            match tx.try_reserve_bulk_batch(&chunk_sizes) {
                Ok(res) => {
                    reservations.push(res);
                    live_targets.push((*downstream_id, tx.clone()));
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

        if any_full {
            // Drop all reservations without sending anything to any target.
            drop(reservations);
            for (peer_id, downstream_id) in dead_targets {
                self.prune_dead_downstream(&peer_id, downstream_id).await;
            }
            return Ok(false);
        }

        if reservations.is_empty() {
            for (peer_id, downstream_id) in dead_targets {
                self.prune_dead_downstream(&peer_id, downstream_id).await;
            }
            return Ok(false);
        }

        // Phase 2: commit atomically to every reserved target (cannot fail).
        for (res, (downstream_id, _)) in reservations.into_iter().zip(live_targets.into_iter()) {
            let frames: Vec<Frame> = chunks
                .iter()
                .map(|c| build_chunk_frame(downstream_id, c.clone()))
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
        non_blocking: bool,
    ) -> Result<bool> {
        if non_blocking {
            return self
                .try_write_pc_stream_chunks(pc_stream_id, vec![payload])
                .await;
        }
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
    ) {
        let removed = {
            let mut table = self.stream_table.write().await;
            table.remove_upstream(PEER_PC, pc_stream_id)
        };
        if let Some(route) = removed {
            self.deliver_stream_close_to_targets(&route.channel, route.targets, error)
                .await;
        }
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
    ) {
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
                            }
                        } else if let Some((code, msg)) = error.clone() {
                            if tx.try_send(StreamItem::Closed(Some((code.clone(), msg.clone())))).is_err() {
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
                        }
                    }
                    DownstreamTarget::Peer {
                        downstream_stream_id,
                        tx,
                        relay_tx,
                        ..
                    } => {
                        if let Some(rtx) = relay_tx {
                            let _ = tokio::time::timeout(
                                timeout,
                                rtx.send(StreamRelayItem::Closed(error)),
                            )
                            .await;
                        } else {
                            let frame = build_close_frame(downstream_stream_id, &channel, error);
                            let _ = tokio::time::timeout(timeout, tx.send_bulk(frame)).await;
                        }
                    }
                }
            });
        }
        while set.join_next().await.is_some() {}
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
            UpstreamOwner::Peer { peer_id, .. } => {
                let frame = build_close_frame(
                    upstream_stream_id,
                    &route.channel,
                    Some((code, reason)),
                );
                let _ = self.send_high_frame_to_peer(&peer_id, frame).await;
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
    async fn fail_streams_for_peer(&self, offline_peer_id: &str) {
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

        let offline_err = (
            ErrorCode::PeerOffline,
            format!("peer '{offline_peer_id}' disconnected mid-stream"),
        );
        for route in upstream_removed {
            self.deliver_stream_close_to_targets(
                &route.channel,
                route.targets,
                Some(offline_err.clone()),
            )
            .await;
        }
        for (src_id, upstream_stream_id, route) in downstream_exhausted {
            self.notify_upstream_close(
                &src_id,
                upstream_stream_id,
                route,
                ErrorCode::PeerOffline,
                format!("target peer '{offline_peer_id}' disconnected"),
            )
            .await;
        }
    }
}

/// Builder for configuring and starting an [`ConnektHub`].
pub struct ConnektHubBuilder {
    config: HubConfig,
    transports: Vec<Box<dyn Transport>>,
    lan_ws_endpoint: Option<(u16, String)>,
}

impl Default for ConnektHubBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnektHubBuilder {
    pub fn new() -> Self {
        Self {
            config: HubConfig::default(),
            transports: Vec::new(),
            lan_ws_endpoint: None,
        }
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
    pub fn with_lan_ws(mut self, config: LanWsConfig) -> Self {
        if let Ok(addr) = config.listen_addr.parse::<std::net::SocketAddr>() {
            if addr.port() != 0 {
                self.lan_ws_endpoint = Some((addr.port(), config.ws_path.clone()));
            }
        }
        self.with_transport(LanWsTransport::new(config))
    }

    /// Starts the hub and all registered transports.
    pub async fn start(self) -> Result<ConnektHub> {
        let (events_tx, _) = broadcast::channel(self.config.event_channel_capacity);
        let shutdown = CancellationToken::new();
        let transport_names: Vec<String> =
            self.transports.iter().map(|t| t.name().to_string()).collect();

        let inner = Arc::new(HubInner {
            config: self.config,
            started_at: Instant::now(),
            transport_names,
            lan_ws_endpoint: RwLock::new(self.lan_ws_endpoint),
            registry: RwLock::new(PeerRegistry::new()),
            peer_sessions: RwLock::new(HashMap::new()),
            events_tx,
            message_handlers: RwLock::new(HashMap::new()),
            request_handlers: RwLock::new(HashMap::new()),
            fallback_request_handler: RwLock::new(None),
            stream_handlers: RwLock::new(HashMap::new()),
            fallback_stream_handler: RwLock::new(None),
            stream_table: RwLock::new(StreamTable::default()),
            pc_pending: Mutex::new(HashMap::new()),
            forward_pending: Mutex::new(HashMap::new()),
            next_req_id: AtomicU32::new(1),
            next_stream_id: AtomicU32::new(1),
            next_link_id: AtomicU64::new(1),
            shutdown: shutdown.clone(),
        });

        let (inbound_tx, mut inbound_rx) = mpsc::channel::<InboundConnection>(128);

        // Spawn all configured transports.
        for transport in self.transports {
            let tx = inbound_tx.clone();
            let token = shutdown.clone();
            let name = transport.name().to_string();
            tokio::spawn(async move {
                info!(transport = %name, "starting transport");
                if let Err(err) = transport.run(tx, token).await {
                    warn!(transport = %name, error = %err, "transport exited with error");
                }
            });
        }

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
        self.inner
            .registry
            .read()
            .await
            .list_peers()
            .into_iter()
            .find(|p| p.peer_id == peer_id)
    }

    /// Returns the number of currently online peers.
    pub async fn peer_count(&self) -> usize {
        self.inner.registry.read().await.peer_count()
    }

    /// Returns the hub uptime in milliseconds since [`ConnektHubBuilder::start`].
    pub fn uptime_ms(&self) -> u64 {
        self.inner.started_at.elapsed().as_millis() as u64
    }

    /// Returns the names of transports registered on this hub.
    pub fn transport_names(&self) -> &[String] {
        &self.inner.transport_names
    }

    /// Configures the LAN WebSocket port and path advertised in `HELLO_ACK.lan_urls`
    /// so USB-connected clients automatically learn this PC's Wi-Fi endpoints for failover.
    pub async fn set_lan_ws_endpoint(&self, port: u16, path: impl Into<String>) {
        *self.inner.lan_ws_endpoint.write().await = Some((port, path.into()));
    }

    /// Returns freshly detected candidate LAN WebSocket URLs (`ws://<ip>:<port><path>`),
    /// or empty if LAN WebSocket is not configured.
    pub async fn lan_ws_urls(&self) -> Vec<String> {
        let ep = self.inner.lan_ws_endpoint.read().await.clone();
        match ep {
            Some((port, path)) => local_lan_ws_urls(port, &path),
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
        map.entry(channel.into())
            .or_default()
            .push(Arc::new(handler));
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
        if self.inner.stream_table.read().await.active_count() >= self.inner.config.max_active_streams
        {
            return Err(ConnektError::InvalidArgument(format!(
                "max active streams limit ({}) reached",
                self.inner.config.max_active_streams
            )));
        }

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
            let downstream_stream_id = self.inner.alloc_stream_id();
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
        self.inner.stream_table.write().await.insert_route(
            PEER_PC.to_string(),
            pc_stream_id,
            StreamRoute {
                channel: channel.to_string(),
                upstream: UpstreamOwner::LocalPc {
                    close_state: close_state.clone(),
                },
                targets: downstream_targets,
            },
        );

        let mut opened_peer_ids = Vec::with_capacity(pending_opens.len());
        let open_timeout = self.inner.config.slow_consumer_timeout;
        for (peer_id, downstream_stream_id, tx, open_frame) in pending_opens {
            match tokio::time::timeout(open_timeout, tx.send_bulk(open_frame)).await {
                Ok(Ok(())) => {
                    opened_peer_ids.push(peer_id);
                }
                _ => {
                    let mut table = self.inner.stream_table.write().await;
                    let _ = table.remove_downstream(&peer_id, downstream_stream_id);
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
            return Err(ConnektError::PeerOffline(
                "failed to open stream on target peers".to_string(),
            ));
        }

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
    /// Returns the number of online peers to which the frame was queued.
    pub async fn send<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        channel: &str,
        payload: impl Into<Bytes>,
    ) -> Result<usize> {
        let payload = payload.into();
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
            let mut delivered = 0usize;
            for (_, tx) in senders {
                if tx.send(frame.clone()).await.is_ok() {
                    delivered += 1;
                }
            }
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
            let transport = self.inner.send_frame_to_peer(dst, frame).await?;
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

        let mut delivered_ids = Vec::with_capacity(resolved.len());
        for (peer_id, _, tx) in resolved {
            if tx.send(frame.clone()).await.is_ok() {
                delivered_ids.push(peer_id);
            }
        }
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
    pub async fn request(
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
        let bytes = payload.len();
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

        let (tx, rx) = oneshot::channel();
        self.inner.pc_pending.lock().await.insert(
            req_id,
            PcPending {
                dst_peer_id: dst.to_string(),
                tx,
            },
        );

        let transport = match self.inner.send_frame_to_peer(dst, frame).await {
            Ok(t) => t,
            Err(err) => {
                self.inner.pc_pending.lock().await.remove(&req_id);
                return Err(err);
            }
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

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(ConnektError::Closed),
            Err(_) => {
                self.inner.pc_pending.lock().await.remove(&req_id);
                Err(ConnektError::Timeout(timeout))
            }
        }
    }

    /// Sends an explicit `RESP` back to a peer (useful for external Control API integrations).
    pub async fn reply_to_request(
        &self,
        dst_peer_id: &str,
        req_id: u32,
        channel: &str,
        result: std::result::Result<Bytes, (ErrorCode, String)>,
    ) -> Result<()> {
        match result {
            Ok(payload) => {
                let bytes = payload.len();
                let header = RouteHeader {
                    src: PEER_PC.to_string(),
                    dst: dst_peer_id.to_string(),
                    dsts: Vec::new(),
                    ch: channel.to_string(),
                    meta: BTreeMap::new(),
                    err_code: None,
                    err_msg: None,
                };
                let frame = Frame::with_json_header(FrameType::Resp, &header, payload)?
                    .with_req_id(req_id);
                let transport = self.inner.send_frame_to_peer(dst_peer_id, frame).await?;
                self.inner.emit_traffic(
                    TrafficKind::Resp,
                    PEER_PC,
                    dst_peer_id,
                    channel,
                    bytes,
                    true,
                    Some(transport),
                );
                Ok(())
            }
            Err((code, msg)) => {
                self.inner
                    .send_error_resp(dst_peer_id, req_id, channel, code, msg)
                    .await;
                Ok(())
            }
        }
    }

    /// Gracefully shuts down the hub, all transports, and all active peer sessions.
    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
    }

    /// Returns a channel-scoped helper exposing `send`, `request`, `on_message`, and `on_request`.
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
    pub async fn send<'a, T: IntoTargets<'a>>(
        &self,
        dst: T,
        payload: impl Into<Bytes>,
    ) -> Result<usize> {
        self.hub.send(dst, &self.name, payload).await
    }

    /// Sends a `REQ` command to `dst` and awaits the response bytes.
    pub async fn request(
        &self,
        dst: &str,
        payload: impl Into<Bytes>,
        timeout: Duration,
    ) -> Result<Bytes> {
        self.hub.request(dst, &self.name, payload, timeout).await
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

    let hello: HelloHeader = match hello_frame.parse_header::<HelloHeader>() {
        Ok(h) if !h.peer_id.is_empty() && h.peer_id != PEER_PC && h.peer_id != PEER_BROADCAST => h,
        Ok(h) => {
            warn!(peer_id = %h.peer_id, "invalid peer_id in HELLO");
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

    // If a legacy client reconnects using a peer_id that had a suspended reliable session,
    // cleanly tear down the old reliable session first.
    let stale_reliable = inner.peer_sessions.write().await.remove(&peer_id);
    if let Some(old) = stale_reliable {
        old.cancel_grace_timer();
        old.session_cancel.cancel();
        let old_tokens = inner.registry.write().await.force_remove_peer(&peer_id);
        for tok in old_tokens {
            tok.cancel();
        }
        inner.fail_pending_for_peer(&peer_id).await;
        inner.fail_streams_for_peer(&peer_id).await;
    }

    // Send HELLO_ACK before entering the concurrent session loop.
    let lan_urls = match inner.lan_ws_endpoint.read().await.clone() {
        Some((port, path)) => local_lan_ws_urls(port, &path),
        None => Vec::new(),
    };
    let ack = HelloAckHeader {
        hub_id: PEER_PC.to_string(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps: Vec::new(),
        last_rx_seq: 0,
        resumed: false,
    };
    let ack_frame = match Frame::with_json_header(FrameType::HelloAck, &ack, Bytes::new()) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "failed to build HELLO_ACK");
            return;
        }
    };
    if let Err(err) = conn.writer.write_frame(&ack_frame).await {
        warn!(peer_id = %peer_id, error = %err, "failed to send HELLO_ACK");
        return;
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
    let mut writer = conn.writer;

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = writer_cancel.cancelled() => break,
                _ = transport_disconnect.cancelled() => break,
                maybe_frame = out_rx.recv() => {
                    let Some(frame) = maybe_frame else { break; };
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

    // Register link in PeerRegistry.
    let register_outcome = inner.registry.write().await.register_link(
        hello,
        transport_kind.clone(),
        conn.meta.serial.clone(),
        link_id,
        out_tx.clone(),
        link_cancel.clone(),
    );

    match register_outcome {
        RegisterOutcome::Online(info) => {
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                serial = ?info.serial,
                "peer online"
            );
            let _ = inner.events_tx.send(HubEvent::PeerOnline(info));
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
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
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

        handle_inbound_frame(&inner, &peer_id, link_id, &transport_kind, &out_tx, next_frame).await;
    }

    // 3. Cleanup link & update registry IMMEDIATELY without blocking on a wedged socket writer.
    link_cancel.cancel();
    drop(out_tx);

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
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Suspended(_) => {}
        UnregisterOutcome::Offline { peer_id } => {
            info!(peer_id = %peer_id, "peer offline");
            inner.fail_pending_for_peer(&peer_id).await;
            inner.fail_streams_for_peer(&peer_id).await;
            let _ = inner.events_tx.send(HubEvent::PeerOffline { peer_id });
            inner.broadcast_peer_list().await;
        }
    }
}

fn spawn_close_writer(mut writer: Box<dyn FrameWriter>) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_millis(300), writer.close()).await;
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
        removed.cancel.cancel();
        spawn_close_writer(removed.writer);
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
    let stall_deadline_tokio = if has_standby {
        session
            .replay
            .lock()
            .unwrap()
            .stall_deadline(ack_stall_timeout)
            .map(tokio::time::Instant::from_std)
    } else {
        None
    };

    let Some(pipe) = pipes.get_mut(active_kind) else {
        return PipeWriteOutcome::PipeEvicted;
    };
    let pipe_cancel = pipe.cancel.clone();
    let pipe_disconnect = pipe.disconnect.clone();

    let res = tokio::select! {
        biased;
        _ = session.session_cancel.cancelled() => return PipeWriteOutcome::SessionCancelled,
        _ = pipe_cancel.cancelled() => Err(()),
        _ = pipe_disconnect.cancelled() => Err(()),
        _ = async {
            if let Some(dl) = stall_deadline_tokio {
                tokio::time::sleep_until(dl).await;
            } else {
                std::future::pending::<()>().await;
            }
        }, if has_standby && stall_deadline_tokio.is_some() => {
            warn!(
                peer_id = %session.peer_id,
                transport = %active_kind.as_str(),
                "active link stalled without ACK during write; failing over to standby"
            );
            Err(())
        }
        io_res = tokio::time::timeout(write_timeout, pipe.writer.write_frame(frame)) => {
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
    targeted_writes: &mut VecDeque<(u64, Frame)>,
    session: &ReliablePeerSession,
) {
    match cmd {
        PipeCommand::Attach {
            pipe,
            remote_last_rx_seq,
            is_resume,
        } => {
            let prev_active = best_pipe_transport(pipes);
            let transport = pipe.transport.clone();
            if let Some(old) = pipes.insert(transport, pipe) {
                old.cancel.cancel();
                spawn_close_writer(old.writer);
            }
            session.active_pipes.store(pipes.len(), Ordering::Release);
            let new_active = best_pipe_transport(pipes);
            let switched_active = prev_active != new_active;
            let mut replay = session.replay.lock().unwrap();
            if is_resume || (switched_active && prev_active.is_some()) {
                replay.prepare_replay(remote_last_rx_seq);
                session.immediate_ack_needed.store(true, Ordering::Release);
            } else {
                replay.on_ack(remote_last_rx_seq);
            }
        }
        PipeCommand::Detach { link_id, transport } => {
            let matches = pipes
                .get(&transport)
                .is_some_and(|p| p.link_id == link_id);
            if matches {
                let was_active = best_pipe_transport(pipes).as_ref() == Some(&transport);
                if let Some(removed) = pipes.remove(&transport) {
                    spawn_close_writer(removed.writer);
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
        PipeCommand::SendOnPipe { link_id, frame } => {
            targeted_writes.push_back((link_id, frame));
        }
    }
}

async fn run_reliable_session_pump(
    session: Arc<ReliablePeerSession>,
    mut out_rx: LinkRx,
    mut pipe_cmd_rx: mpsc::UnboundedReceiver<PipeCommand>,
    write_timeout: Duration,
    ack_stall_timeout: Duration,
) {
    let mut pipes: HashMap<TransportKind, PhysicalPipe> = HashMap::new();
    let mut targeted_writes: VecDeque<(u64, Frame)> = VecDeque::new();
    let mut ack_flush_deadline: Option<tokio::time::Instant> = None;

    loop {
        if session.session_cancel.is_cancelled() {
            break;
        }

        // 1. Drain any pending attach/detach/targeted-pong commands immediately.
        while let Ok(cmd) = pipe_cmd_rx.try_recv() {
            apply_pipe_command(cmd, &mut pipes, &mut targeted_writes, &session);
        }

        // 2. If suspended (0 physical pipes), park without pulling from `out_rx` or replay queue.
        if pipes.is_empty() {
            targeted_writes.clear();
            ack_flush_deadline = None;
            tokio::select! {
                biased;
                _ = session.session_cancel.cancelled() => break,
                maybe_cmd = pipe_cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => apply_pipe_command(cmd, &mut pipes, &mut targeted_writes, &session),
                        None => break,
                    }
                }
            }
            continue;
        }

        // 3. Flush targeted PONG responses directly onto the exact physical pipe that sent PING
        //    so standby backup links remain keep-alive verified without hitting idle_timeout.
        while let Some((target_link_id, frame)) = targeted_writes.pop_front() {
            let target_kind = pipes
                .iter()
                .find(|(_, p)| p.link_id == target_link_id)
                .map(|(k, _)| k.clone());
            if let Some(kind) = target_kind {
                let was_active = best_pipe_transport(&pipes).as_ref() == Some(&kind);
                let write_ok = if let Some(pipe) = pipes.get_mut(&kind) {
                    matches!(
                        tokio::time::timeout(write_timeout, pipe.writer.write_frame(&frame)).await,
                        Ok(Ok(()))
                    )
                } else {
                    true
                };
                if !write_ok {
                    evict_pipe(&mut pipes, &kind, &session, was_active);
                }
            }
        }

        let Some(active_kind) = best_pipe_transport(&pipes) else {
            continue;
        };

        // 4. Proactive half-open blackhole detection when a standby backup pipe is available.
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

        // 5. Priority 0a: Immediate cumulative ACK or elapsed 20ms periodic ACK flush.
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

        // 7. Priority 1: Pull fresh outbound frame (respecting 4 MiB replay window with high-lane
        //    headroom), while remaining responsive to pipe commands, ACKs, ACK flush timer, and
        //    half-open stall detection.
        let (can_bulk, can_high, stall_deadline_tokio) = {
            let replay = session.replay.lock().unwrap();
            let dl = if has_standby {
                replay
                    .stall_deadline(ack_stall_timeout)
                    .map(tokio::time::Instant::from_std)
            } else {
                None
            };
            (replay.can_send_new_bulk(), replay.can_send_new_high(), dl)
        };

        let Some(active_pipe) = pipes.get(&active_kind) else {
            continue;
        };
        let active_cancel = active_pipe.cancel.clone();
        let active_disconnect = active_pipe.disconnect.clone();

        let next_frame: Option<Frame> = tokio::select! {
            biased;
            _ = session.session_cancel.cancelled() => break,
            maybe_cmd = pipe_cmd_rx.recv() => {
                match maybe_cmd {
                    Some(cmd) => apply_pipe_command(cmd, &mut pipes, &mut targeted_writes, &session),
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
            _ = async {
                if let Some(dl) = stall_deadline_tokio {
                    tokio::time::sleep_until(dl).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if has_standby && stall_deadline_tokio.is_some() => {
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
                if can_bulk {
                    out_rx.recv().await
                } else {
                    out_rx.recv_high_only().await
                }
            }, if can_bulk || can_high => maybe_frame,
        };

        let Some(raw_frame) = next_frame else {
            break;
        };

        // Stamp monotonic `seq` and record in bounded replay buffer BEFORE writing to socket.
        let wire_frame = session.replay.lock().unwrap().stamp_and_record(raw_frame);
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
    for (_, pipe) in pipes.drain() {
        pipe.cancel.cancel();
        spawn_close_writer(pipe.writer);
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

    // 1. Lookup, resume, or create the ReliablePeerSession atomically without holding lock across IO.
    let (session, resumed, last_rx_seq, is_resume_from_suspended, replaced_old, created_new) = {
        let mut sessions = inner.peer_sessions.write().await;
        match sessions.get(&peer_id).cloned() {
            Some(existing) if existing.session_id == session_id && !existing.session_cancel.is_cancelled() => {
                existing.cancel_grace_timer();
                let was_suspended = existing.active_pipes.load(Ordering::Acquire) == 0;
                let rx_seq = existing.inbound.lock().unwrap().last_contiguous_seq();
                (existing, true, rx_seq, was_suspended, None, false)
            }
            maybe_old => {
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
                    tx: session_tx,
                    replay: StdMutex::new(OutboundReplayBuffer::new(inner.config.replay_max_bytes)),
                    inbound: StdMutex::new(InboundReorderBuffer::new()),
                    inbound_dispatch: Mutex::new(()),
                    pipe_cmd_tx,
                    wake_notify: Arc::new(Notify::new()),
                    immediate_ack_needed: AtomicBool::new(false),
                    active_pipes: AtomicUsize::new(0),
                    session_cancel: inner.shutdown.child_token(),
                    grace_cancel: StdMutex::new(None),
                });
                sessions.insert(peer_id.clone(), new_session.clone());
                let pump_session = new_session.clone();
                let write_timeout = inner.config.write_timeout;
                let ack_stall_timeout = inner.config.ack_stall_timeout;
                tokio::spawn(async move {
                    run_reliable_session_pump(
                        pump_session,
                        session_rx,
                        pipe_cmd_rx,
                        write_timeout,
                        ack_stall_timeout,
                    )
                    .await;
                });
                (new_session, false, 0, false, maybe_old, true)
            }
        }
    };

    // Tear down any replaced session (same peer_id reconnected with a brand-new session_id).
    if let Some(old_session) = replaced_old {
        info!(
            peer_id = %peer_id,
            old_session = %old_session.session_id,
            new_session = %session_id,
            "peer reconnected with new session_id; tearing down previous session"
        );
        old_session.cancel_grace_timer();
        old_session.session_cancel.cancel();
        let old_tokens = inner.registry.write().await.force_remove_peer(&peer_id);
        for tok in old_tokens {
            tok.cancel();
        }
        inner.fail_pending_for_peer(&peer_id).await;
        inner.fail_streams_for_peer(&peer_id).await;
    }

    // 2. Send HELLO_ACK advertising `reliable_failover`, `last_rx_seq`, and `resumed`.
    let lan_urls = match inner.lan_ws_endpoint.read().await.clone() {
        Some((port, path)) => local_lan_ws_urls(port, &path),
        None => Vec::new(),
    };
    let ack = HelloAckHeader {
        hub_id: PEER_PC.to_string(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
        lan_urls,
        caps: vec![CAP_RELIABLE_FAILOVER.to_string()],
        last_rx_seq,
        resumed,
    };
    let ack_frame = match Frame::with_json_header(FrameType::HelloAck, &ack, Bytes::new()) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "failed to build reliable HELLO_ACK");
            return;
        }
    };
    if let Err(err) = tokio::time::timeout(inner.config.handshake_timeout, conn.writer.write_frame(&ack_frame))
        .await
        .map_err(|_| crate::error::ConnektError::Timeout(inner.config.handshake_timeout))
        .and_then(|r| r)
    {
        warn!(peer_id = %peer_id, error = %err, "failed to send reliable HELLO_ACK");
        if created_new {
            let mut sessions = inner.peer_sessions.write().await;
            if sessions
                .get(&peer_id)
                .is_some_and(|s| s.session_epoch == session.session_epoch && s.active_pipes.load(Ordering::Acquire) == 0)
            {
                sessions.remove(&peer_id);
                session.session_cancel.cancel();
            }
        }
        return;
    }

    // 3. Attach physical pipe writer to session pump BEFORE registering or entering read loop.
    let link_cancel = session.session_cancel.child_token();
    let pipe = PhysicalPipe {
        link_id,
        transport: transport_kind.clone(),
        writer: conn.writer,
        cancel: link_cancel.clone(),
        disconnect: conn.disconnect.clone(),
    };
    if session
        .pipe_cmd_tx
        .send(PipeCommand::Attach {
            pipe,
            remote_last_rx_seq,
            is_resume: is_resume_from_suspended,
        })
        .is_err()
    {
        return;
    }

    // 4. Register physical transport in PeerRegistry pointing to the shared session-level `LinkTx`.
    let register_outcome = inner.registry.write().await.register_link(
        hello,
        transport_kind.clone(),
        conn.meta.serial.clone(),
        link_id,
        session.tx.clone(),
        link_cancel.clone(),
    );

    match register_outcome {
        RegisterOutcome::Online(info) => {
            info!(
                peer_id = %info.peer_id,
                transport = %transport_kind.as_str(),
                serial = ?info.serial,
                session_id = %session_id,
                "reliable peer online"
            );
            let _ = inner.events_tx.send(HubEvent::PeerOnline(info));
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
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
        }
    }
    inner.broadcast_peer_list().await;

    // 5. Physical pipe read loop: routes ACK/PING directly and passes sequenced frames through the
    //    session's InboundReorderBuffer for exact-once strictly-ordered delivery.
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
                    let freed = session.replay.lock().unwrap().on_ack(ack_seq);
                    if freed > 0 {
                        session.wake_notify.notify_one();
                    }
                }
            }
            FrameType::Ping => {
                let pong = Frame {
                    frame_type: FrameType::Pong,
                    ..next_frame
                };
                let _ = session.pipe_cmd_tx.send(PipeCommand::SendOnPipe {
                    link_id,
                    frame: pong,
                });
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
                        &peer_id,
                        session.session_epoch,
                        &transport_kind,
                        &session.tx,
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
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Suspended(info) => {
            let grace_timeout = inner.config.session_resume_timeout;
            info!(
                peer_id = %info.peer_id,
                ?grace_timeout,
                "reliable peer last pipe closed; holding session in resume grace window"
            );
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
            let grace_token = session.arm_grace_timer();
            let grace_inner = inner.clone();
            let grace_session = session.clone();
            let grace_peer_id = peer_id.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = grace_token.cancelled() => return,
                    _ = grace_session.session_cancel.cancelled() => return,
                    _ = grace_inner.shutdown.cancelled() => return,
                    _ = tokio::time::sleep(grace_timeout) => {}
                }
                let removed = grace_inner
                    .registry
                    .write()
                    .await
                    .remove_peer_if_suspended(&grace_peer_id, link_id);
                if removed {
                    {
                        let mut sessions = grace_inner.peer_sessions.write().await;
                        if sessions
                            .get(&grace_peer_id)
                            .is_some_and(|s| s.session_epoch == grace_session.session_epoch)
                        {
                            sessions.remove(&grace_peer_id);
                        }
                    }
                    grace_session.session_cancel.cancel();
                    info!(
                        peer_id = %grace_peer_id,
                        "reliable session grace window expired; marking peer offline"
                    );
                    grace_inner.fail_pending_for_peer(&grace_peer_id).await;
                    grace_inner.fail_streams_for_peer(&grace_peer_id).await;
                    let _ = grace_inner.events_tx.send(HubEvent::PeerOffline {
                        peer_id: grace_peer_id,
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
            let _ = inner.events_tx.send(HubEvent::PeerOffline { peer_id });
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
    let _ = inner.events_tx.send(HubEvent::Message(msg.clone()));
    let handlers = inner
        .message_handlers
        .read()
        .await
        .get(channel)
        .cloned()
        .unwrap_or_default();
    for h in handlers {
        h(msg.clone());
    }
}

async fn handle_inbound_frame(
    inner: &Arc<HubInner>,
    src_peer_id: &str,
    link_id: u64,
    transport_kind: &TransportKind,
    link_tx: &LinkTx,
    frame: Frame,
) {
    match frame.frame_type {
        FrameType::Ping => {
            let pong = Frame {
                frame_type: FrameType::Pong,
                ..frame
            };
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

            // Fast path: multicast DATA frame (`dsts` non-empty) fanned out by Hub with zero-copy Bytes.
            if !route.dsts.is_empty() {
                let mut is_broadcast = route.dst == PEER_BROADCAST;
                let mut deliver_to_pc = route.dst == PEER_PC;
                let mut peer_targets: Vec<&str> = Vec::with_capacity(route.dsts.len());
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

                if is_broadcast {
                    route.dst = PEER_BROADCAST.to_string();
                    route.dsts.clear();
                    inner.emit_traffic(
                        TrafficKind::Data,
                        route.src.clone(),
                        PEER_BROADCAST,
                        route.ch.clone(),
                        bytes,
                        true,
                        Some(transport_kind.clone()),
                    );
                    deliver_pc_message(inner, &route.src, PEER_BROADCAST, &route.ch, &frame.payload)
                        .await;
                    if let Ok(fwd) = Frame::with_json_header(FrameType::Data, &route, frame.payload)
                    {
                        let senders = inner
                            .registry
                            .read()
                            .await
                            .all_active_senders(Some(src_peer_id));
                        for (_, tx) in senders {
                            let _ = tx.try_send(fwd.clone());
                        }
                    }
                    return;
                }

                if deliver_to_pc {
                    deliver_pc_message(inner, &route.src, PEER_PC, &route.ch, &frame.payload).await;
                }

                // Resolve all online peer recipients under a single registry read lock.
                let resolved = if peer_targets.is_empty() {
                    Vec::new()
                } else {
                    inner
                        .registry
                        .read()
                        .await
                        .senders_for_peers(peer_targets.iter().copied(), Some(src_peer_id))
                };

                let mut telemetry_dsts = Vec::with_capacity(resolved.len() + usize::from(deliver_to_pc));
                if deliver_to_pc {
                    telemetry_dsts.push(PEER_PC.to_string());
                }
                for (pid, _, _) in &resolved {
                    telemetry_dsts.push(pid.clone());
                }

                if !resolved.is_empty() {
                    let fwd_header = RouteHeader {
                        src: route.src.clone(),
                        dst: String::new(),
                        dsts: resolved.iter().map(|(pid, _, _)| pid.clone()).collect(),
                        ch: route.ch.clone(),
                        meta: BTreeMap::new(),
                        err_code: None,
                        err_msg: None,
                    };
                    if let Ok(fwd) =
                        Frame::with_json_header(FrameType::Data, &fwd_header, frame.payload)
                    {
                        for (_, _, tx) in resolved {
                            let _ = tx.try_send(fwd.clone());
                        }
                    }
                }

                if !telemetry_dsts.is_empty() {
                    inner.emit_traffic_with_dsts(
                        TrafficKind::Data,
                        route.src,
                        "",
                        telemetry_dsts,
                        route.ch,
                        bytes,
                        true,
                        Some(transport_kind.clone()),
                    );
                }
                return;
            }

            // Standard unicast or broadcast DATA frame.
            inner.emit_traffic(
                TrafficKind::Data,
                route.src.clone(),
                route.dst.clone(),
                route.ch.clone(),
                bytes,
                true,
                Some(transport_kind.clone()),
            );

            if route.dst == PEER_PC || route.dst == PEER_BROADCAST {
                deliver_pc_message(inner, &route.src, &route.dst, &route.ch, &frame.payload).await;
            }

            if route.dst == PEER_BROADCAST {
                if let Ok(fwd) = Frame::with_json_header(FrameType::Data, &route, frame.payload) {
                    let senders = inner
                        .registry
                        .read()
                        .await
                        .all_active_senders(Some(src_peer_id));
                    for (_, tx) in senders {
                        let _ = tx.try_send(fwd.clone());
                    }
                }
            } else if route.dst != PEER_PC {
                if let Ok(fwd) = Frame::with_json_header(FrameType::Data, &route, frame.payload) {
                    inner.forward_frame_nonblocking(&route.dst, fwd).await;
                }
            }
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
                    .send_error_resp(
                        src_peer_id,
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
                    .send_error_resp(
                        src_peer_id,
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
                let _ = inner.events_tx.send(HubEvent::Request(incoming.clone()));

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
                        let inner_clone = inner.clone();
                        let reply_to = src_peer_id.to_string();
                        let ch = route.ch.clone();
                        tokio::spawn(async move {
                            match h(incoming).await {
                                Ok(resp_payload) => {
                                    let resp_bytes = resp_payload.len();
                                    let resp_hdr = RouteHeader {
                                        src: PEER_PC.to_string(),
                                        dst: reply_to.clone(),
                                        dsts: Vec::new(),
                                        ch: ch.clone(),
                                        meta: BTreeMap::new(),
                                        err_code: None,
                                        err_msg: None,
                                    };
                                    if let Ok(resp_frame) = Frame::with_json_header(
                                        FrameType::Resp,
                                        &resp_hdr,
                                        resp_payload,
                                    ) {
                                        if let Ok(resp_transport) = inner_clone
                                            .send_frame_to_peer(
                                                &reply_to,
                                                resp_frame.with_req_id(orig_req_id),
                                            )
                                            .await
                                        {
                                            inner_clone.emit_traffic(
                                                TrafficKind::Resp,
                                                PEER_PC,
                                                &reply_to,
                                                &ch,
                                                resp_bytes,
                                                true,
                                                Some(resp_transport),
                                            );
                                        }
                                    }
                                }
                                Err((code, msg)) => {
                                    inner_clone
                                        .send_error_resp(&reply_to, orig_req_id, &ch, code, msg)
                                        .await;
                                }
                            }
                        });
                    }
                    None => {
                        inner
                            .send_error_resp(
                                src_peer_id,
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
                let dst_tx = {
                    let reg = inner.registry.read().await;
                    reg.active_sender(&route.dst)
                };
                let Some(dst_tx) = dst_tx else {
                    inner
                        .send_error_resp(
                            src_peer_id,
                            orig_req_id,
                            &route.ch,
                            ErrorCode::PeerOffline,
                            format!("target peer '{}' is offline", route.dst),
                        )
                        .await;
                    return;
                };

                let hub_req_id = inner.alloc_req_id();
                let fwd_frame =
                    match Frame::with_json_header(FrameType::Req, &route, frame.payload) {
                        Ok(f) => f.with_req_id(hub_req_id),
                        Err(_) => return,
                    };

                {
                    inner.forward_pending.lock().await.insert(
                        hub_req_id,
                        ForwardPending {
                            orig_src: src_peer_id.to_string(),
                            dst_peer_id: route.dst.clone(),
                            orig_req_id,
                            channel: route.ch.clone(),
                        },
                    );
                }

                // Fast path: non-blocking enqueue; if target is temporarily full, offload bounded
                // send to a background task so the sender's read loop never stalls.
                match dst_tx.try_send(fwd_frame) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        let _ = inner.forward_pending.lock().await.remove(&hub_req_id);
                        inner
                            .send_error_resp(
                                src_peer_id,
                                orig_req_id,
                                &route.ch,
                                ErrorCode::PeerOffline,
                                format!("target peer '{}' is offline", route.dst),
                            )
                            .await;
                        return;
                    }
                    Err(mpsc::error::TrySendError::Full(returned)) => {
                        let send_inner = inner.clone();
                        let src_owned = src_peer_id.to_string();
                        let dst_owned = route.dst.clone();
                        let ch_owned = route.ch.clone();
                        let send_timeout = inner.config.slow_consumer_timeout;
                        tokio::spawn(async move {
                            match tokio::time::timeout(send_timeout, dst_tx.send(returned)).await {
                                Ok(Ok(())) => {}
                                Ok(Err(_)) => {
                                    let removed = send_inner
                                        .forward_pending
                                        .lock()
                                        .await
                                        .remove(&hub_req_id);
                                    if removed.is_some() {
                                        send_inner
                                            .send_error_resp(
                                                &src_owned,
                                                orig_req_id,
                                                &ch_owned,
                                                ErrorCode::PeerOffline,
                                                format!("target peer '{dst_owned}' is offline"),
                                            )
                                            .await;
                                    }
                                }
                                Err(_) => {
                                    let removed = send_inner
                                        .forward_pending
                                        .lock()
                                        .await
                                        .remove(&hub_req_id);
                                    if removed.is_some() {
                                        send_inner
                                            .send_error_resp(
                                                &src_owned,
                                                orig_req_id,
                                                &ch_owned,
                                                ErrorCode::Timeout,
                                                format!(
                                                    "target peer '{dst_owned}' outbound queue timed out"
                                                ),
                                            )
                                            .await;
                                    }
                                }
                            }
                        });
                    }
                }

                // Spawn bounded timeout cleanup for forwarded requests so abandoned entries never leak.
                let cleanup_inner = inner.clone();
                let timeout = inner.config.forward_request_timeout;
                tokio::spawn(async move {
                    tokio::time::sleep(timeout).await;
                    let pending = cleanup_inner
                        .forward_pending
                        .lock()
                        .await
                        .remove(&hub_req_id);
                    if let Some(pending) = pending {
                        cleanup_inner
                            .send_error_resp(
                                &pending.orig_src,
                                pending.orig_req_id,
                                &pending.channel,
                                ErrorCode::Timeout,
                                format!("forwarded request timed out after {timeout:?}"),
                            )
                            .await;
                    }
                });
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

            // 1. Check if this RESP belongs to a PC-initiated `hub.request(...)`.
            // Drop lock before completing the oneshot / emitting telemetry.
            let pc_pending = inner.pc_pending.lock().await.remove(&req_id);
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
            // Drop `forward_pending` lock BEFORE awaiting outbound forwarding!
            let fwd_pending = inner.forward_pending.lock().await.remove(&req_id);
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
                    let fwd_frame = fwd_frame
                        .with_req_id(pending.orig_req_id)
                        .with_flags(frame.flags);
                    inner
                        .forward_frame_nonblocking(&pending.orig_src, fwd_frame)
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
                    let frame = build_close_frame(downstream_stream_id, &channel, err);
                    let _ = tokio::time::timeout(timeout, tx.send_bulk(frame)).await;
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
    if upstream_stream_id == 0 {
        let close = build_close_frame(
            0,
            &route.ch,
            Some((
                ErrorCode::InvalidRequest,
                "STREAM_OPEN must use a non-zero stream_id".to_string(),
            )),
        );
        let _ = link_tx.try_send_high(close);
        return;
    }

    if inner.stream_table.read().await.active_count() >= inner.config.max_active_streams {
        let close = build_close_frame(
            upstream_stream_id,
            &route.ch,
            Some((
                ErrorCode::InternalError,
                format!(
                    "max active streams limit ({}) reached",
                    inner.config.max_active_streams
                ),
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
            let (tx, rx) = mpsc::channel::<StreamItem>(inner.config.stream_buffer_chunks);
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
        let downstream_stream_id = inner.alloc_stream_id();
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
    inner.stream_table.write().await.insert_route(
        src_peer_id.to_string(),
        upstream_stream_id,
        StreamRoute {
            channel: route.ch.clone(),
            upstream: UpstreamOwner::Peer {
                peer_id: src_peer_id.to_string(),
                link_id,
            },
            targets: downstream_targets,
        },
    );

    if let Some((handler, inbound, local_stream_id, pc_tx, abort_state, relay_rx)) =
        pending_pc_dispatch
    {
        spawn_local_pc_relay(
            inner.clone(),
            local_stream_id,
            pc_tx,
            abort_state,
            relay_rx,
        );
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
            .and_then(|h| h.err_msg)
            .unwrap_or_else(|| "stream closed with error".to_string());
        Some((code, msg))
    } else {
        None
    };

    // Clean EOF (`!is_error`) can ONLY come from the upstream sender; downstream reject/cancel
    // always sets `FLAG_IS_ERROR`. This prevents an EOF from ever matching a downstream route.
    if !is_error {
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

    // For error closes, use stream_id parity (EVEN = Hub-allocated downstream, ODD = Peer-allocated
    // upstream) with fallback to the other table for backwards compatibility with legacy peers.
    let prefer_downstream = (frame.stream_id & 1) == 0;

    if prefer_downstream {
        let downstream_exhausted = {
            let mut table = inner.stream_table.write().await;
            table.remove_downstream(src_peer_id, frame.stream_id)
        };
        if let Some((orig_src, upstream_stream_id, route)) = downstream_exhausted {
            let (code, msg) = error.unwrap_or((
                ErrorCode::StreamCancelled,
                "receiver closed stream".to_string(),
            ));
            inner
                .notify_upstream_close(&orig_src, upstream_stream_id, route, code, msg)
                .await;
            return;
        }
        let upstream_removed = {
            let mut table = inner.stream_table.write().await;
            table.remove_upstream(src_peer_id, frame.stream_id)
        };
        if let Some(route) = upstream_removed {
            inner
                .deliver_stream_close_to_targets(&route.channel, route.targets, error)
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
            return;
        }
        let downstream_exhausted = {
            let mut table = inner.stream_table.write().await;
            table.remove_downstream(src_peer_id, frame.stream_id)
        };
        if let Some((orig_src, upstream_stream_id, route)) = downstream_exhausted {
            let (code, msg) = error.unwrap_or((
                ErrorCode::StreamCancelled,
                "receiver closed stream".to_string(),
            ));
            inner
                .notify_upstream_close(&orig_src, upstream_stream_id, route, code, msg)
                .await;
        }
    }
}
