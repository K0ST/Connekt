mod file_receive;
use file_receive::NativeReceivers;
use crate::api::{decode_payload, encode_payload, map_error, DstInput, PayloadEncoding};
use crate::{DaemonState, MAX_DAEMON_MESSAGE_BYTES};
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use bytes::Bytes;
use connekt_hub::{
    ConnektError, ErrorCode, FileReceipt, FileSegment, FileSendOptions, FileStage, HubEvent,
    InboundStream, IncomingPairingRequest, IncomingRequest, OutboundStream, PairingRequestInfo,
    PairingRequestSubscription, PathTransferStats, PeerInfo, StreamMeta, TrafficKind,
    TransportKind,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RegistrationKind {
    Request,
    Stream,
}

// Application handlers may return storage or business errors that are not wire codes.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum HandlerReplyCode {
    Protocol(ErrorCode),
    Application(String),
}

/// Incoming JSON actions sent by external PC Control API clients over `WS /api/v1/control`.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientAction {
    Subscribe {
        // A subscriber only answers requests on explicitly registered channels.
        #[serde(default)]
        request_channels: HashSet<String>,
        #[serde(default)]
        channels: Vec<String>,
        #[serde(default)]
        peers: Vec<String>,
        #[serde(default)]
        include_traffic: bool,
    },
    Send {
        dst: DstInput,
        ch: String,
        #[serde(default)]
        payload_encoding: PayloadEncoding,
        #[serde(default)]
        payload: String,
    },
    Request {
        call_id: String,
        dst: String,
        ch: String,
        #[serde(default)]
        payload_encoding: PayloadEncoding,
        #[serde(default)]
        payload: String,
        #[serde(default = "default_timeout_ms")]
        timeout_ms: u64,
    },
    Respond {
        req_id: u64,
        dst: String,
        ch: String,
        ok: bool,
        #[serde(default)]
        payload_encoding: PayloadEncoding,
        #[serde(default)]
        payload: String,
        #[serde(default)]
        err_code: Option<HandlerReplyCode>,
        #[serde(default)]
        err_msg: Option<String>,
    },
    /// Opens a 0-RTT outbound stream (`stream_id` is chosen by the control client).
    /// Subsequent chunks are sent as WebSocket Binary frames: `[4-byte BE stream_id][raw payload]`.
    StreamOpen {
        stream_id: u32,
        dst: DstInput,
        ch: String,
        #[serde(default)]
        meta: StreamMeta,
    },
    /// Closes/aborts an outbound stream OR rejects/cancels an inbound stream.
    StreamClose {
        stream_id: u32,
        #[serde(default = "default_true")]
        ok: bool,
        #[serde(default)]
        err_code: Option<ErrorCode>,
        #[serde(default)]
        err_msg: Option<String>,
    },
    /// Registers this Control API client as the `on_stream` handler for `ch`.
    RegisterStream { ch: String, #[serde(default)] native_file_receive: bool },
    FileDecide { call_id: String, #[serde(flatten)] decision: file_receive::Decision },
    FileReceiveCancel { call_id: String },
    /// Confirms ownership after earlier registration actions on this same socket.
    RegistrationStatus {
        call_id: String,
        ch: String,
        kind: RegistrationKind,
    },
    /// Unregisters this Control API client's `on_stream` handler for `ch`.
    UnregisterStream { ch: String },
    /// Subscribes this loopback Control API client to wireless approval pairing requests.
    RegisterPairingRequests {
        #[serde(default)]
        call_id: Option<String>,
    },
    /// Unsubscribes this Control API client from wireless approval pairing requests.
    UnregisterPairingRequests,
    /// Approves or rejects a pending wireless pairing request by ID.
    RespondPairingRequest { id: String, approve: bool },
    /// Sends a local file to a connected peer via native Rust file transfer (loopback-only).
    FileSend {
        call_id: String,
        dst: String,
        ch: String,
        path: String,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        mime: Option<String>,
        #[serde(default)]
        meta: BTreeMap<String, String>,
        #[serde(default = "default_file_timeout_ms")]
        timeout_ms: u64,
        #[serde(default)]
        max_bytes_per_sec: Option<u64>,
    },
    /// Cancels an active native `file_send` transfer by `call_id` (loopback-only).
    FileCancel { call_id: String },
}

fn default_timeout_ms() -> u64 {
    5_000
}

fn default_file_timeout_ms() -> u64 {
    30_000
}

fn default_true() -> bool {
    true
}

/// Outgoing JSON events pushed by the daemon over `WS /api/v1/control`.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum ServerEvent {
    PeerList {
        native_file_receive: bool,
        #[serde(skip_serializing_if = "String::is_empty")]
        app_id: String,
        peers: Vec<PeerInfo>,
    },
    PeerOnline {
        peer: PeerInfo,
    },
    PeerUpdated {
        peer: PeerInfo,
    },
    PeerOffline {
        peer_id: String,
    },
    Message {
        src: String,
        dst: String,
        ch: String,
        payload_encoding: PayloadEncoding,
        payload: String,
        ts_ms: u64,
    },
    Request {
        req_id: u64,
        src: String,
        ch: String,
        payload_encoding: PayloadEncoding,
        payload: String,
        ts_ms: u64,
    },
    RequestResult {
        call_id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload_encoding: Option<PayloadEncoding>,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_code: Option<ErrorCode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_msg: Option<String>,
    },
    /// Incoming stream opened by a peer towards PC.
    /// Chunks arrive as WebSocket Binary frames: `[4-byte BE stream_id][raw payload]`.
    StreamOpen {
        stream_id: u32,
        src: String,
        ch: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        meta: StreamMeta,
    },
    /// Stream finished cleanly (`ok: true`) or terminated with error/reject/cancel (`ok: false`).
    StreamClose {
        stream_id: u32,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_code: Option<ErrorCode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_msg: Option<String>,
    },
    Traffic {
        kind: TrafficKind,
        src: String,
        dst: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dsts: Vec<String>,
        ch: String,
        bytes: usize,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        transport: Option<TransportKind>,
        ts_ms: u64,
    },
    Error {
        err_code: ErrorCode,
        err_msg: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        conflicting_requests: Vec<String>,
    },
    FileOffer {
        call_id: String, ch: String, src: String, id: String, name: String,
        size: Option<u64>, mime: Option<String>, meta: BTreeMap<String, String>,
    },
    FileReceiveProgress {
        call_id: String,
        peer_id: String,
        stage: String,
        bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
        resumed_bytes: u64,
        by_path: BTreeMap<String, PathTransferStats>,
        segments: Vec<FileSegment>,
    },
    FileReceiveResult {
        call_id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        receipt: Option<FileReceipt>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_msg: Option<String>,
    },
    /// Pending wireless pairing request waiting for Hub approval.
    PairingRequest {
        request: PairingRequestInfo,
    },
    /// Confirmation/error reply for `register_pairing_requests`.
    PairingRequestsStatus {
        #[serde(skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_code: Option<ErrorCode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_msg: Option<String>,
    },
    /// Non-blocking progress update for an active native `file_send` transfer.
    FileProgress {
        call_id: String,
        peer_id: String,
        stage: String,
        bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
        resumed_bytes: u64,
        by_path: BTreeMap<String, PathTransferStats>,
        segments: Vec<FileSegment>,
    },
    /// Final verified receipt or error reply for a native `file_send` transfer.
    FileSendResult {
        call_id: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        receipt: Option<FileReceipt>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        err_msg: Option<String>,
    },
}

#[derive(Default)]
struct PairingApprovalInner {
    listeners: HashMap<u64, ControlOutTx>,
    subscription: Option<PairingRequestSubscription>,
    relay_task: Option<tokio::task::JoinHandle<()>>,
    pending: HashMap<String, (IncomingPairingRequest, u64)>,
}

#[derive(Default)]
pub(crate) struct PairingApprovalBridge {
    inner: Mutex<PairingApprovalInner>,
}

impl PairingApprovalBridge {
    async fn register(
        &self,
        state: &Arc<DaemonState>,
        client_id: u64,
        out_tx: ControlOutTx,
    ) -> Result<(), (ErrorCode, String)> {
        let mut guard = self.inner.lock().await;
        if guard.subscription.is_none() {
            let (sub, mut rx) = state.hub.subscribe_pairing_requests().map_err(map_error)?;
            guard.subscription = Some(sub);
            let weak_state = Arc::downgrade(state);
            let task = tokio::spawn(async move {
                while let Some(req) = rx.recv().await {
                    let Some(state) = weak_state.upgrade() else {
                        req.reject();
                        break;
                    };
                    let info = req.info.clone();
                    let expires_at_ms = info.expires_at_ms;
                    let targets: Vec<ControlOutTx> = {
                        let mut g = state.pairing_approvals.inner.lock().await;
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        g.pending.retain(|_, (_, exp)| *exp > now_ms);
                        if g.listeners.is_empty() {
                            req.reject();
                            continue;
                        }
                        g.pending.insert(info.id.clone(), (req, expires_at_ms));
                        g.listeners.values().cloned().collect()
                    };
                    let ev = ServerEvent::PairingRequest { request: info };
                    for target in targets {
                        send_event(&target, &ev).await;
                    }
                }
            });
            guard.relay_task = Some(task);
        }
        guard.listeners.insert(client_id, out_tx);
        Ok(())
    }

    pub(crate) async fn unregister(&self, client_id: u64) {
        let mut guard = self.inner.lock().await;
        guard.listeners.remove(&client_id);
        if guard.listeners.is_empty() {
            if let Some(sub) = guard.subscription.take() {
                sub.cancel();
            }
            if let Some(task) = guard.relay_task.take() {
                task.abort();
            }
            for (_, (req, _)) in guard.pending.drain() {
                req.reject();
            }
        }
    }

    pub(crate) async fn respond(&self, id: &str, approve: bool) -> bool {
        let maybe_req = self.inner.lock().await.pending.remove(id).map(|(r, _)| r);
        let Some(req) = maybe_req else {
            return false;
        };
        if approve {
            req.approve();
        } else {
            req.reject();
        }
        true
    }
}

enum OutgoingWsMsg {
    Text(Utf8Bytes),
    Binary(Vec<u8>),
}

impl OutgoingWsMsg {
    #[inline]
    fn accounted_bytes(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Binary(b) => b.len(),
        }
    }
}

type PendingWrite = (OutgoingWsMsg, OwnedSemaphorePermit);

// Keep a small part of the existing byte/message budget for RPCs. Only RPCs
// bypass bulk data. OPEN, CHUNK and CLOSE must always stay in wire order.
struct ControlOutRx {
    normal: mpsc::Receiver<PendingWrite>,
    priority: Option<mpsc::Receiver<PendingWrite>>,
    burst: usize,
}

impl ControlOutRx {
    async fn recv(&mut self) -> Option<PendingWrite> {
        let Some(priority) = &mut self.priority else {
            return self.normal.recv().await;
        };
        if self.burst >= 8 {
            self.burst = 0;
            if let Ok(msg) = self.normal.try_recv() {
                return Some(msg);
            }
        }
        tokio::select! {
            biased;
            Some(msg) = priority.recv() => {
                self.burst += 1;
                Some(msg)
            }
            msg = self.normal.recv() => {
                self.burst = 0;
                msg
            }
        }
    }

    #[cfg(test)]
    fn try_recv(&mut self) -> Result<PendingWrite, mpsc::error::TryRecvError> {
        if let Some(Ok(msg)) = self.priority.as_mut().map(|rx| rx.try_recv()) {
            return Ok(msg);
        }
        self.normal.try_recv()
    }
}

/// Byte-budgeted outbound queue for one Control API WebSocket client (D4).
///
/// Bounds queued memory by BOTH message count (256) and total queued bytes (default 16 MiB)
/// so a slow/stalled Web Debugger tab cannot pin gigabytes of frames in RAM. When a client
/// stays stalled past `send_timeout`, `client_cancel` disconnects it cleanly to reclaim memory.
#[derive(Clone)]
struct ControlOutTx {
    client_id: u64,
    tx: mpsc::Sender<PendingWrite>,
    priority: Option<(mpsc::Sender<PendingWrite>, Arc<Semaphore>)>,
    bytes_sem: Arc<Semaphore>,
    max_kb: u32,
    send_timeout: Duration,
    client_cancel: CancellationToken,
}

impl ControlOutTx {
    fn channel(
        client_id: u64,
        msg_capacity: usize,
        max_queued_bytes: usize,
        send_timeout: Duration,
        client_cancel: CancellationToken,
    ) -> (Self, ControlOutRx) {
        let mut max_kb = max_queued_bytes.div_ceil(1024).clamp(1, u32::MAX as usize) as u32;
        let slots = if max_kb >= 512 {
            (msg_capacity / 8).min(32)
        } else {
            0
        };
        let (tx, normal) = mpsc::channel((msg_capacity - slots).max(1));
        let (priority, high) = if slots > 0 {
            let (sender, receiver) = mpsc::channel(slots);
            let reserved = (max_kb / 4).min(512);
            max_kb -= reserved;
            (
                Some((sender, Arc::new(Semaphore::new(reserved as usize)))),
                Some(receiver),
            )
        } else {
            (None, None)
        };
        (
            Self {
                client_id,
                tx,
                priority,
                bytes_sem: Arc::new(Semaphore::new(max_kb as usize)),
                max_kb,
                send_timeout,
                client_cancel,
            },
            ControlOutRx {
                normal,
                priority: high,
                burst: 0,
            },
        )
    }

    fn try_priority(&self, json: &Utf8Bytes) -> bool {
        let Some((tx, bytes)) = &self.priority else {
            return false;
        };
        if json.len() > 16 * 1024 {
            return false;
        }
        let cost = json.len().div_ceil(1024).max(1) as u32;
        let Ok(permit) = bytes.clone().try_acquire_many_owned(cost) else {
            return false;
        };
        tx.try_send((OutgoingWsMsg::Text(json.clone()), permit))
            .is_ok()
    }

    // Requests cannot wait behind another subscriber's stalled socket.
    fn try_send_request(&self, json: &Utf8Bytes) -> bool {
        if self.client_cancel.is_cancelled() {
            return false;
        }
        if self.try_priority(json) {
            return true;
        }
        // A legal payload can grow beyond the queue budget after base64 encoding.
        // As in send(), one such message can occupy an otherwise empty queue.
        let cost = json.len().div_ceil(1024).clamp(1, self.max_kb as usize) as u32;
        let Ok(permit) = self.bytes_sem.clone().try_acquire_many_owned(cost) else {
            return false;
        };
        let Ok(slot) = self.tx.try_reserve() else {
            return false;
        };
        slot.send((OutgoingWsMsg::Text(json.clone()), permit));
        true
    }

    // Best-effort non-blocking text enqueue used for progress events so slow
    // control subscribers never stall an active native file transfer.
    fn try_send_text(&self, json: Utf8Bytes) -> bool {
        if self.client_cancel.is_cancelled() {
            return false;
        }
        let cost = json.len().div_ceil(1024).clamp(1, self.max_kb as usize) as u32;
        let Ok(permit) = self.bytes_sem.clone().try_acquire_many_owned(cost) else {
            return false;
        };
        let Ok(slot) = self.tx.try_reserve() else {
            return false;
        };
        slot.send((OutgoingWsMsg::Text(json), permit));
        true
    }

    async fn send(&self, msg: OutgoingWsMsg) -> Result<(), ()> {
        let cost_kb = msg
            .accounted_bytes()
            .div_ceil(1024)
            .clamp(1, self.max_kb as usize) as u32;

        let enqueue_fut = async {
            let permit = self
                .bytes_sem
                .clone()
                .acquire_many_owned(cost_kb)
                .await
                .map_err(|_| ())?;
            self.tx.send((msg, permit)).await.map_err(|_| ())
        };

        tokio::select! {
            biased;
            _ = self.client_cancel.cancelled() => Err(()),
            res = tokio::time::timeout(self.send_timeout, enqueue_fut) => {
                match res {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(())) => {
                        self.client_cancel.cancel();
                        Err(())
                    }
                    Err(_) => {
                        warn!(
                            client_id = self.client_id,
                            timeout = ?self.send_timeout,
                            "disconnecting slow control WS client after outbound byte-budget timeout"
                        );
                        self.client_cancel.cancel();
                        Err(())
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct SubscriptionFilter {
    // A native file stream reserves the request channel until its stream is unregistered.
    // Receiving offers still requires a matching explicit request subscription and filter.
    native_files: HashSet<String>,
    request_channels: HashSet<String>,
    /// Empty means subscribe to all channels.
    channels: HashSet<String>,
    /// Empty means subscribe to all source peers.
    peers: HashSet<String>,
    /// Opt-in flag to receive lightweight routed traffic telemetry events.
    include_traffic: bool,
}

impl SubscriptionFilter {
    fn matches(&self, channel: &str, src_peer: &str) -> bool {
        let ch_ok = self.channels.is_empty() || self.channels.contains(channel);
        let peer_ok = self.peers.is_empty() || self.peers.contains(src_peer);
        ch_ok && peer_ok
    }
}

type ControlReply = Result<Bytes, (ErrorCode, String)>;

struct PendingRequest {
    src: String,
    channel: String,
    recipient: u64,
    tx: oneshot::Sender<ControlReply>,
}

#[derive(Default)]
pub(crate) struct ControlRequests {
    next_id: std::sync::atomic::AtomicU64,
    clients: RwLock<HashMap<u64, (ControlOutTx, Arc<RwLock<SubscriptionFilter>>)>>,
    pending: StdMutex<HashMap<u64, PendingRequest>>,
}

impl ControlRequests {
    // Serialize ownership checks and publication. Only one control receives a request.
    fn subscribe(&self, id: u64, mut next: SubscriptionFilter) -> Vec<String> {
        let clients = self.clients.write().unwrap();
        let Some((_, filter)) = clients.get(&id) else {
            return Vec::new();
        };
        let mut conflicts = Vec::new();
        for (&other, (_, registered)) in clients.iter() {
            if other == id {
                continue;
            }
            let registered = registered.read().unwrap();
            for ch in registered.request_channels.union(&registered.native_files) {
                if next.request_channels.remove(ch) {
                    conflicts.push(ch.clone());
                }
            }
        }
        let mut filter = filter.write().unwrap();
        next.native_files = std::mem::take(&mut filter.native_files);
        *filter = next;
        conflicts.sort_unstable();
        conflicts
    }

    // Use the same writer lock as subscribe so concurrent registrations have a single winner.
    fn reserve_native_file(&self, id: u64, wire: &str) -> bool {
        let clients = self.clients.write().unwrap();
        let Some((_, own)) = clients.get(&id) else { return false };
        for (&other, (_, registered)) in clients.iter() {
            if other != id {
                let filter = registered.read().unwrap();
                if filter.request_channels.contains(wire) || filter.native_files.contains(wire) {
                    return false;
                }
            }
        }
        own.write().unwrap().native_files.insert(wire.to_owned());
        true
    }

    fn release_native_file(&self, id: u64, wire: &str) {
        if let Some((_, filter)) = self.clients.write().unwrap().get(&id) {
            filter.write().unwrap().native_files.remove(wire);
        }
    }

    fn enqueue(
        &self,
        req: IncomingRequest,
    ) -> Result<(u64, oneshot::Receiver<ControlReply>), (ErrorCode, String)> {
        // The core handler retains the original session and device request ID. Give each
        // invocation its own control ID, even after a peer restarts and reuses its IDs.
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        // Keep the client alive until pending is populated, so a concurrent disconnect
        // will either see and cancel the request or make this lookup fail.
        let registered_clients = self.clients.read().unwrap();
        let out = registered_clients
            .values()
            .find_map(|(out, filter)| {
                let f = filter.read().unwrap();
                (f.request_channels.contains(&req.channel) && f.matches(&req.channel, &req.src))
                    .then_some(out)
            })
            .ok_or_else(|| {
                (
                    ErrorCode::NoHandler,
                    format!("No PC handler registered for '{}'", req.channel),
                )
            })?;
        let (payload_encoding, payload) = encode_payload(&req.payload);
        let json: Utf8Bytes = serde_json::to_string(&ServerEvent::Request {
            req_id: id,
            src: req.src.clone(),
            ch: req.channel.clone(),
            payload_encoding,
            payload,
            ts_ms: req.ts_ms,
        })
        .map_err(|e| (ErrorCode::InternalError, e.to_string()))?
        .into();

        let (tx, rx) = oneshot::channel();
        {
            // Register before an immediate reply or a disconnect can consume the entry.
            let mut pending = self.pending.lock().unwrap();
            if !out.try_send_request(&json) {
                return Err((
                    ErrorCode::InternalError,
                    "control request queue full or closed".into(),
                ));
            }
            pending.insert(
                id,
                PendingRequest {
                    src: req.src,
                    channel: req.channel,
                    recipient: out.client_id,
                    tx,
                },
            );
        }
        Ok((id, rx))
    }

    pub(crate) async fn dispatch(&self, req: IncomingRequest, timeout: Duration) -> ControlReply {
        let (id, rx) = self.enqueue(req)?;
        struct Cleanup<'a>(&'a ControlRequests, u64);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                self.0.pending.lock().unwrap().remove(&self.1);
            }
        }
        let _cleanup = Cleanup(self, id);
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err((
                ErrorCode::NoHandler,
                "control responder disconnected".into(),
            )),
            Err(_) => Err((
                ErrorCode::Timeout,
                format!("control client did not respond within {timeout:?}"),
            )),
        }
    }

    fn respond(&self, client: u64, id: u64, dst: &str, ch: &str, result: ControlReply) {
        let mut pending = self.pending.lock().unwrap();
        if pending
            .get(&id)
            .is_some_and(|p| p.src == dst && p.channel == ch && p.recipient == client)
        {
            let _ = pending.remove(&id).unwrap().tx.send(result);
        }
        // A late or duplicate reply must never fall through to a fresh device request.
    }

    fn disconnect(&self, id: u64) {
        self.clients.write().unwrap().remove(&id);
        self.pending
            .lock()
            .unwrap()
            .retain(|_, p| p.recipient != id);
    }
}

async fn peer_snapshot(
    hub: &connekt_hub::ConnektHub,
    out: &ControlOutTx,
    is_loopback: bool,
) -> HashMap<String, PeerInfo> {
    let peers = hub.list_peers().await;
    let known = peers
        .iter()
        .map(|p| (p.peer_id.clone(), p.clone()))
        .collect();
    send_event(
        out,
        &ServerEvent::PeerList {
            native_file_receive: is_loopback,
            app_id: hub.app_id().to_owned(),
            peers,
        },
    )
    .await;
    known
}

// A slow USB write must not hold the control socket or another stream's lock.
// Limit read-ahead across all uploads on a socket, as well as per stream.
const UPLOAD_BUFFER_KIB: usize = 4 * 1024;

enum UploadCommand {
    Data(Bytes, OwnedSemaphorePermit),
    Close,
    Abort(String),
}

struct Upload {
    is_file: bool,
    hub_id: u32,
    tx: mpsc::Sender<UploadCommand>,
    cancel: CancellationToken,
}

struct ControlSession {
    client_id: u64,
    is_loopback: bool,
    outbound_streams: Mutex<HashMap<u32, Upload>>,
    active_file_sends: Mutex<HashMap<String, CancellationToken>>,
    receivers: NativeReceivers,
    upload_budget: Arc<Semaphore>,
    file_budget: Arc<Semaphore>,
    inbound_cancels: Mutex<HashMap<u32, oneshot::Sender<(ErrorCode, String)>>>,
    registered_stream_channels: Mutex<HashSet<String>>,
    inbound_stream_tx: mpsc::Sender<InboundStream>,
}

pub async fn ws_handler(
    axum::extract::ConnectInfo(remote): axum::extract::ConnectInfo<std::net::SocketAddr>,
    ws: WebSocketUpgrade,
    State(state): State<Arc<DaemonState>>,
) -> impl IntoResponse {
    let is_loopback = remote.ip().to_canonical().is_loopback();
    ws.max_message_size(MAX_DAEMON_MESSAGE_BYTES)
        .max_frame_size(MAX_DAEMON_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_control_socket(socket, state, is_loopback))
}

async fn handle_control_socket(socket: WebSocket, state: Arc<DaemonState>, is_loopback: bool) {
    state.control_client_count.fetch_add(1, Ordering::Relaxed);
    let client_id = state.next_control_client_id.fetch_add(1, Ordering::Relaxed);
    let (mut ws_tx, mut ws_rx) = socket.split();
    let client_cancel = CancellationToken::new();
    let (out_tx, mut out_rx) = ControlOutTx::channel(
        client_id,
        256,
        state.config.control_ws_max_queued_bytes,
        state.config.control_ws_send_timeout,
        client_cancel.clone(),
    );
    let (inbound_stream_tx, mut inbound_stream_rx) = mpsc::channel::<InboundStream>(32);

    let filter = Arc::new(RwLock::new(SubscriptionFilter::default()));
    let session = Arc::new(ControlSession {
        client_id,
        is_loopback,
        outbound_streams: Mutex::new(HashMap::new()),
        receivers: NativeReceivers::default(),
        active_file_sends: Mutex::new(HashMap::new()),
        upload_budget: Arc::new(Semaphore::new(UPLOAD_BUFFER_KIB)),
        // Four active transfers, each at most four 64 KiB chunks ahead.
        file_budget: Arc::new(Semaphore::new(1024)),
        inbound_cancels: Mutex::new(HashMap::new()),
        registered_stream_channels: Mutex::new(HashSet::new()),
        inbound_stream_tx,
    });

    // Subscribe first, then reconcile queued changes against the current registry.
    let mut hub_events = state.hub.subscribe_events();
    let hub = state.hub.clone();
    let mut known = peer_snapshot(&hub, &out_tx, is_loopback).await;
    state
        .requests
        .clients
        .write()
        .unwrap()
        .insert(client_id, (out_tx.clone(), filter.clone()));

    // Dedicated writer task forwarding JSON text and binary stream chunk frames to the WS sink.
    let writer_cancel = client_cancel.clone();
    let writer_timeout = state.config.control_ws_send_timeout;
    let writer_task = tokio::spawn(async move {
        loop {
            let next_msg = tokio::select! {
                biased;
                _ = writer_cancel.cancelled() => break,
                maybe_msg = out_rx.recv() => maybe_msg,
            };
            let Some((msg, _byte_permit)) = next_msg else {
                break;
            };
            let ws_msg = match msg {
                OutgoingWsMsg::Text(text) => Message::Text(text),
                OutgoingWsMsg::Binary(bytes) => Message::Binary(bytes.into()),
            };
            let send_ok = tokio::select! {
                biased;
                _ = writer_cancel.cancelled() => false,
                res = tokio::time::timeout(writer_timeout, ws_tx.send(ws_msg)) => {
                    matches!(res, Ok(Ok(())))
                }
            };
            if !send_ok {
                writer_cancel.cancel();
                break;
            }
        }
    });

    // Forward HubEvent stream to this Control API client.
    let ev_out = out_tx.clone();
    let ev_filter = filter.clone();
    let event_task = tokio::spawn(async move {
        loop {
            match hub_events.recv().await {
                Ok(ev) => {
                    let server_ev = match ev {
                        HubEvent::PeerOnline(PeerInfo { peer_id, .. })
                        | HubEvent::PeerUpdated(PeerInfo { peer_id, .. })
                        | HubEvent::PeerOffline { peer_id } => match hub.get_peer(&peer_id).await {
                            Some(peer) if known.get(&peer_id) == Some(&peer) => None,
                            Some(peer) => {
                                if known.insert(peer_id, peer.clone()).is_some() {
                                    Some(ServerEvent::PeerUpdated { peer })
                                } else {
                                    Some(ServerEvent::PeerOnline { peer })
                                }
                            }
                            None => known
                                .remove(&peer_id)
                                .map(|_| ServerEvent::PeerOffline { peer_id }),
                        },
                        HubEvent::Message(msg) => {
                            if ev_filter.read().unwrap().matches(&msg.channel, &msg.src) {
                                let (enc, payload) = encode_payload(&msg.payload);
                                Some(ServerEvent::Message {
                                    src: msg.src,
                                    dst: msg.dst,
                                    ch: msg.channel,
                                    payload_encoding: enc,
                                    payload,
                                    ts_ms: msg.ts_ms,
                                })
                            } else {
                                None
                            }
                        }
                        // Requests are delivered directly by the fallback handler.
                        HubEvent::Request(_) => None,
                        HubEvent::Traffic(tr) => {
                            if ev_filter.read().unwrap().include_traffic {
                                Some(ServerEvent::Traffic {
                                    kind: tr.kind,
                                    src: tr.src,
                                    dst: tr.dst,
                                    dsts: tr.dsts,
                                    ch: tr.channel,
                                    bytes: tr.bytes,
                                    ok: tr.ok,
                                    transport: tr.transport,
                                    ts_ms: tr.ts_ms,
                                })
                            } else {
                                None
                            }
                        }
                    };

                    if let Some(se) = server_ev {
                        if let Ok(json) = serde_json::to_string(&se) {
                            if ev_out.send(OutgoingWsMsg::Text(json.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    debug!(skipped = n, "refreshing peer list after skipped Hub events");
                    known = peer_snapshot(&hub, &ev_out, is_loopback).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // Forward incoming Peer -> PC streams registered by this control client as binary WS chunks.
    let stream_out = out_tx.clone();
    let stream_session = session.clone();
    let inbound_stream_task = tokio::spawn(async move {
        while let Some(mut stream) = inbound_stream_rx.recv().await {
            let sid = stream.stream_id();
            let open_ev = ServerEvent::StreamOpen {
                stream_id: sid,
                src: stream.src().to_string(),
                ch: stream.channel().to_string(),
                meta: stream.meta().clone(),
            };
            let (cancel_tx, mut cancel_rx) = oneshot::channel::<(ErrorCode, String)>();
            stream_session
                .inbound_cancels
                .lock()
                .await
                .insert(sid, cancel_tx);
            send_event(&stream_out, &open_ev).await;

            let pump_out = stream_out.clone();
            let pump_session = stream_session.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        cancel = &mut cancel_rx => {
                            if let Ok((code, msg)) = cancel {
                                stream.terminate_with_code(code, msg).await;
                            } else {
                                stream.cancel("control client disconnected").await;
                            }
                            break;
                        }
                        item = stream.recv() => {
                            match item {
                                Some(Ok(chunk)) => {
                                    let mut buf = Vec::with_capacity(4 + chunk.len());
                                    buf.extend_from_slice(&sid.to_be_bytes());
                                    buf.extend_from_slice(&chunk);
                                    if pump_out.send(OutgoingWsMsg::Binary(buf)).await.is_err() {
                                        stream.cancel("control websocket closed").await;
                                        break;
                                    }
                                }
                                Some(Err(err)) => {
                                    let (code, msg) = map_error(err);
                                    send_event(&pump_out, &ServerEvent::StreamClose {
                                        stream_id: sid,
                                        ok: false,
                                        err_code: Some(code),
                                        err_msg: Some(msg),
                                    }).await;
                                    break;
                                }
                                None => {
                                    send_event(&pump_out, &ServerEvent::StreamClose {
                                        stream_id: sid,
                                        ok: true,
                                        err_code: None,
                                        err_msg: None,
                                    }).await;
                                    break;
                                }
                            }
                        }
                    }
                }
                pump_session.inbound_cancels.lock().await.remove(&sid);
            });
        }
    });

    // Process inbound client JSON actions and binary stream chunks until disconnect or slow-client eviction.
    loop {
        let maybe_msg = tokio::select! {
            biased;
            _ = client_cancel.cancelled() => break,
            msg = ws_rx.next() => msg,
        };
        let Some(Ok(msg)) = maybe_msg else {
            break;
        };
        match msg {
            Message::Text(text) => {
                handle_client_action(&state, &session, &out_tx, text.as_str()).await;
            }
            Message::Binary(bin) => {
                handle_client_binary_chunk(&session, &out_tx, bin).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Cleanup registered stream handlers & active streams owned by this control client.
    client_cancel.cancel();
    {
        let mut map = state.control_stream_handlers.write().await;
        let owned = session.registered_stream_channels.lock().await;
        for ch in owned.iter() {
            session.receivers.unregister(state.as_ref(), client_id, ch).await;
            map.remove_handler(ch, client_id);
        }
    }
    state.requests.disconnect(client_id);
    state.pairing_approvals.unregister(client_id).await;
    // Stop producers before draining their cancellation handles. Otherwise a
    // late incoming stream can register itself after clear() and wait forever.
    inbound_stream_task.abort();
    let _ = inbound_stream_task.await;
    session.inbound_cancels.lock().await.clear();
    for (_, upload) in session.outbound_streams.lock().await.drain() {
        upload.cancel.cancel();
    }
    for (_, cancel) in session.active_file_sends.lock().await.drain() {
        cancel.cancel();
    }
    event_task.abort();
    drop(out_tx);
    let _ = writer_task.await;
    state.control_client_count.fetch_sub(1, Ordering::Relaxed);
}

async fn handle_client_binary_chunk(
    session: &Arc<ControlSession>,
    out_tx: &ControlOutTx,
    bin: Bytes,
) {
    if bin.len() < 4 {
        return;
    }
    let stream_id = u32::from_be_bytes([bin[0], bin[1], bin[2], bin[3]]);
    let payload = bin.slice(4..);

    if payload.is_empty() {
        return;
    }
    let (tx, is_file, cancel) = {
        let streams = session.outbound_streams.lock().await;
        let Some(upload) = streams.get(&stream_id) else {
            return;
        };
        (upload.tx.clone(), upload.is_file, upload.cancel.clone())
    };
    // A slow upload must never park the reader that dispatches cancellations
    // and replies for every other operation on this control connection.
    let budget = if is_file {
        &session.file_budget
    } else {
        &session.upload_budget
    };
    let cost = payload.len().div_ceil(1024);
    let valid_size = !is_file || payload.len() <= connekt_hub::DEFAULT_STREAM_CHUNK_SIZE;
    // Leave one slot for ordered EOF. Only this reader enqueues commands.
    if valid_size && tx.capacity() > 1 && cost <= UPLOAD_BUFFER_KIB {
        if let Ok(permit) = budget.clone().try_acquire_many_owned(cost as u32) {
            if tx.try_send(UploadCommand::Data(payload, permit)).is_ok() {
                return;
            }
        }
    }
    {
        let mut streams = session.outbound_streams.lock().await;
        if !streams.get(&stream_id).is_some_and(|upload| upload.tx.same_channel(&tx)) {
            return;
        }
        cancel.cancel();
        streams.remove(&stream_id);
    }
    let reason = if is_file {
        "File upload exceeded its receive window"
    } else {
        "Stream upload exceeded its receive window"
    };
    send_event(
        out_tx,
        &ServerEvent::StreamClose {
            stream_id,
            ok: false,
            err_code: Some(ErrorCode::StreamCancelled),
            err_msg: Some(reason.into()),
        },
    )
    .await;
}

async fn run_upload(
    stream: OutboundStream,
    mut rx: mpsc::Receiver<UploadCommand>,
) -> Option<(ErrorCode, String)> {
    let watch = stream.watch_closed();
    tokio::pin!(watch);
    loop {
        let command = tokio::select! {
            biased;
            result = &mut watch => return result,
            command = rx.recv() => command?,
        };
        match command {
            UploadCommand::Data(bytes, _permit) => {
                tokio::select! {
                    biased;
                    result = &mut watch => return result,
                    result = stream.write(bytes) => {
                        if let Err(err) = result {
                            return Some(map_error(err));
                        }
                    }
                }
            }
            UploadCommand::Close => return stream.close().await.err().map(map_error),
            UploadCommand::Abort(reason) => {
                let _ = stream.abort(reason).await;
                return None;
            }
        }
    }
}

async fn start_upload(
    session: &Arc<ControlSession>,
    out: &ControlOutTx,
    stream_id: u32,
    stream: OutboundStream,
) {
    let (tx, rx) = mpsc::channel(17); // 16 data commands and one ordered close.
    let hub_id = stream.stream_id();
    let cancel = CancellationToken::new();
    session.outbound_streams.lock().await.insert(
        stream_id,
        Upload {
            is_file: stream.channel().starts_with("__connekt.file.v1/"),
            hub_id,
            tx,
            cancel: cancel.clone(),
        },
    );
    let session = session.clone();
    let out = out.clone();
    tokio::spawn(async move {
        // One owner handles writes, a remote rejection and ordered EOF. Only
        // unfinished uploads are cancelled on disconnect. A queued EOF drains.
        let error = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            result = run_upload(stream, rx) => result,
        };
        {
            let mut streams = session.outbound_streams.lock().await;
            if cancel.is_cancelled() {
                return;
            }
            if let Some(active) = streams.get(&stream_id) {
                if active.hub_id != hub_id {
                    return;
                }
                streams.remove(&stream_id);
            }
        }
        if let Some((code, msg)) = error {
            send_event(
                &out,
                &ServerEvent::StreamClose {
                    stream_id,
                    ok: false,
                    err_code: Some(code),
                    err_msg: Some(msg),
                },
            )
            .await;
        }
    });
}

async fn handle_client_action(
    state: &Arc<DaemonState>,
    session: &Arc<ControlSession>,
    out_tx: &ControlOutTx,
    raw: &str,
) {
    let action: ClientAction = match serde_json::from_str(raw) {
        Ok(a) => a,
        Err(err) => {
            send_event(
                out_tx,
                &ServerEvent::Error {
                    conflicting_requests: Vec::new(),
                    err_code: ErrorCode::InvalidRequest,
                    err_msg: format!("invalid control JSON: {err}"),
                },
            )
            .await;
            return;
        }
    };

    match action {
        ClientAction::Subscribe {
            request_channels,
            channels,
            peers,
            include_traffic,
        } => {
            let conflicts = state.requests.subscribe(
                session.client_id,
                SubscriptionFilter {
                    channels: channels.into_iter().collect(),
                    peers: peers.into_iter().collect(),
                    include_traffic,
                    request_channels,
                    ..Default::default()
                },
            );
            if !conflicts.is_empty() {
                send_event(
                    out_tx,
                    &ServerEvent::Error {
                        err_code: ErrorCode::InvalidRequest,
                        err_msg: format!(
                            "Request channel already registered: {}",
                            conflicts.join(", ")
                        ),
                        conflicting_requests: conflicts,
                    },
                )
                .await;
            }
        }
        ClientAction::Send {
            dst,
            ch,
            payload_encoding,
            payload,
        } => {
            let bytes = match decode_payload(&payload, payload_encoding) {
                Ok(b) => b,
                Err((code, msg)) => {
                    send_event(
                        out_tx,
                        &ServerEvent::Error {
                            conflicting_requests: Vec::new(),
                            err_code: code,
                            err_msg: msg,
                        },
                    )
                    .await;
                    return;
                }
            };
            if let Err(err) = state.hub.send_to(&dst, &ch, bytes).await {
                let (code, msg) = map_error(err);
                send_event(
                    out_tx,
                    &ServerEvent::Error {
                        conflicting_requests: Vec::new(),
                        err_code: code,
                        err_msg: msg,
                    },
                )
                .await;
            }
        }
        ClientAction::Request {
            call_id,
            dst,
            ch,
            payload_encoding,
            payload,
            timeout_ms,
        } => {
            let bytes = match decode_payload(&payload, payload_encoding) {
                Ok(b) => b,
                Err((code, msg)) => {
                    send_event(
                        out_tx,
                        &ServerEvent::RequestResult {
                            call_id,
                            ok: false,
                            payload_encoding: None,
                            payload: None,
                            err_code: Some(code),
                            err_msg: Some(msg),
                        },
                    )
                    .await;
                    return;
                }
            };

            let state_clone = state.clone();
            let out_clone = out_tx.clone();
            tokio::spawn(async move {
                let timeout = Duration::from_millis(timeout_ms.max(1));
                // Dropping hub.request_to also removes the pending device request.
                let result = tokio::select! {
                    biased;
                    _ = out_clone.client_cancel.cancelled() => return,
                    result = state_clone.hub.request_to(&dst, &ch, bytes, timeout) => result,
                };
                let event = match result {
                    Ok(resp) => {
                        let (enc, encoded) = encode_payload(&resp);
                        ServerEvent::RequestResult {
                            call_id,
                            ok: true,
                            payload_encoding: Some(enc),
                            payload: Some(encoded),
                            err_code: None,
                            err_msg: None,
                        }
                    }
                    Err(err) => {
                        let (code, msg) = map_error(err);
                        ServerEvent::RequestResult {
                            call_id,
                            ok: false,
                            payload_encoding: None,
                            payload: None,
                            err_code: Some(code),
                            err_msg: Some(msg),
                        }
                    }
                };
                send_event(&out_clone, &event).await;
            });
        }
        ClientAction::Respond {
            req_id,
            dst,
            ch,
            ok,
            payload_encoding,
            payload,
            err_code,
            err_msg,
        } => {
            let result = if ok {
                decode_payload(&payload, payload_encoding)
            } else {
                let message = err_msg.unwrap_or_else(|| "control client returned error".to_string());
                match err_code {
                    Some(HandlerReplyCode::Protocol(code)) => Err((code, message)),
                    Some(HandlerReplyCode::Application(code)) => {
                        let prefix = format!("[{code}]");
                        let detail = if message.starts_with(&prefix) {
                            message
                        } else {
                            format!("{prefix} {message}")
                        };
                        Err((ErrorCode::HandlerError, detail))
                    }
                    None => Err((ErrorCode::HandlerError, message)),
                }
            };

            state
                .requests
                .respond(session.client_id, req_id, &dst, &ch, result);
        }
        ClientAction::StreamOpen {
            stream_id,
            dst,
            ch,
            meta,
        } => {
            if !connekt_hub::protocol::valid_client_stream_id(stream_id)
                || session
                    .outbound_streams
                    .lock()
                    .await
                    .contains_key(&stream_id)
            {
                send_event(
                    out_tx,
                    &ServerEvent::StreamClose {
                        stream_id,
                        ok: false,
                        err_code: Some(ErrorCode::InvalidRequest),
                        err_msg: Some("invalid or duplicate control stream_id".to_string()),
                    },
                )
                .await;
                return;
            }
            match state.hub.open_stream(&dst, &ch, meta).await {
                Ok(outbound) => start_upload(session, out_tx, stream_id, outbound).await,
                Err(err) => {
                    let (code, msg) = map_error(err);
                    send_event(
                        out_tx,
                        &ServerEvent::StreamClose {
                            stream_id,
                            ok: false,
                            err_code: Some(code),
                            err_msg: Some(msg),
                        },
                    )
                    .await;
                }
            }
        }
        ClientAction::StreamClose {
            stream_id,
            ok,
            err_code,
            err_msg,
        } => {
            if connekt_hub::protocol::is_hub_stream_id(stream_id) {
                if !ok {
                    let cancel_tx = session.inbound_cancels.lock().await.remove(&stream_id);
                    if let Some(cancel_tx) = cancel_tx {
                        let code = err_code.unwrap_or(ErrorCode::StreamCancelled);
                        let msg =
                            err_msg.unwrap_or_else(|| "cancelled by control client".to_string());
                        let _ = cancel_tx.send((code, msg));
                    }
                }
            } else {
                let upload = session.outbound_streams.lock().await.remove(&stream_id);
                if let Some(upload) = upload {
                    let command = if ok {
                        UploadCommand::Close
                    } else {
                        UploadCommand::Abort(
                            err_msg.unwrap_or_else(|| "aborted by control client".into()),
                        )
                    };
                    if upload.tx.try_send(command).is_err() {
                        upload.cancel.cancel();
                    }
                }
            }
        }
        ClientAction::RegistrationStatus { call_id, ch, kind } => {
            let owned = match kind {
                RegistrationKind::Request => state
                    .requests
                    .clients
                    .read()
                    .unwrap()
                    .get(&session.client_id)
                    .is_some_and(|(_, filter)| {
                        filter.read().unwrap().request_channels.contains(&ch)
                    }),
                RegistrationKind::Stream => session
                    .registered_stream_channels
                    .lock()
                    .await
                    .contains(&ch),
            };
            send_event(
                out_tx,
                &ServerEvent::RequestResult {
                    call_id,
                    ok: owned,
                    payload_encoding: None,
                    payload: None,
                    err_code: (!owned).then_some(ErrorCode::NoHandler),
                    err_msg: (!owned)
                        .then(|| format!("This control connection does not own channel {ch}")),
                },
            )
            .await;
        }
        ClientAction::RegisterStream { ch, native_file_receive } => {
            let mut handlers = state.control_stream_handlers.write().await;
            let registered = handlers.register(ch.clone(), session.client_id, session.inbound_stream_tx.clone());
            let ok = registered && (!native_file_receive || session.receivers.register(state, session, out_tx, &ch).await);
            if ok {
                session.registered_stream_channels.lock().await.insert(ch);
            } else {
                if registered && !session.registered_stream_channels.lock().await.contains(&ch) {
                    handlers.remove_handler(&ch, session.client_id);
                }
                drop(handlers);
                send_event(out_tx, &ServerEvent::Error {
                    conflicting_requests: Vec::new(), err_code: ErrorCode::InvalidRequest,
                    err_msg: format!("Stream channel already registered or unavailable: {ch}"),
                }).await;
            }
        }
        ClientAction::UnregisterStream { ch } => {
            let mut map = state.control_stream_handlers.write().await;
            session.registered_stream_channels.lock().await.remove(&ch);
            session.receivers.unregister(state.as_ref(), session.client_id, &ch).await;
            map.remove_handler(&ch, session.client_id);
        }
        ClientAction::FileDecide { call_id, decision } => {
            session.receivers.decide(&call_id, decision);
        }
        ClientAction::FileReceiveCancel { call_id } => {
            session.receivers.cancel(&call_id);
        }
        ClientAction::RegisterPairingRequests { call_id } => {
            if !session.is_loopback {
                send_event(
                    out_tx,
                    &ServerEvent::PairingRequestsStatus {
                        call_id,
                        ok: false,
                        err_code: Some(ErrorCode::InvalidRequest),
                        err_msg: Some("pairing approval management is loopback-only".into()),
                    },
                )
                .await;
                return;
            }
            match state
                .pairing_approvals
                .register(state, session.client_id, out_tx.clone())
                .await
            {
                Ok(()) => {
                    send_event(
                        out_tx,
                        &ServerEvent::PairingRequestsStatus {
                            call_id,
                            ok: true,
                            err_code: None,
                            err_msg: None,
                        },
                    )
                    .await;
                }
                Err((code, msg)) => {
                    send_event(
                        out_tx,
                        &ServerEvent::PairingRequestsStatus {
                            call_id,
                            ok: false,
                            err_code: Some(code),
                            err_msg: Some(msg),
                        },
                    )
                    .await;
                }
            }
        }
        ClientAction::UnregisterPairingRequests => {
            state
                .pairing_approvals
                .unregister(session.client_id)
                .await;
        }
        ClientAction::RespondPairingRequest { id, approve } => {
            if session.is_loopback {
                let _ = state.pairing_approvals.respond(&id, approve).await;
            }
        }
        ClientAction::FileSend {
            call_id,
            dst,
            ch,
            path,
            id,
            name,
            mime,
            meta,
            timeout_ms,
            max_bytes_per_sec,
        } => {
            if !session.is_loopback {
                send_event(
                    out_tx,
                    &ServerEvent::FileSendResult {
                        call_id,
                        ok: false,
                        receipt: None,
                        err_code: Some("FORBIDDEN".to_string()),
                        err_msg: Some("native file_send is loopback-only".to_string()),
                    },
                )
                .await;
                return;
            }
            if call_id.trim().is_empty() {
                send_event(
                    out_tx,
                    &ServerEvent::FileSendResult {
                        call_id,
                        ok: false,
                        receipt: None,
                        err_code: Some(ErrorCode::InvalidRequest.as_str().to_string()),
                        err_msg: Some("file_send requires a non-empty call_id".to_string()),
                    },
                )
                .await;
                return;
            }
            let cancel_token = out_tx.client_cancel.child_token();
            {
                let mut active = session.active_file_sends.lock().await;
                if active.contains_key(&call_id) {
                    send_event(
                        out_tx,
                        &ServerEvent::FileSendResult {
                            call_id,
                            ok: false,
                            receipt: None,
                            err_code: Some(ErrorCode::InvalidRequest.as_str().to_string()),
                            err_msg: Some("duplicate active file_send call_id".to_string()),
                        },
                    )
                    .await;
                    return;
                }
                active.insert(call_id.clone(), cancel_token.clone());
            }

            let state_clone = state.clone();
            let session_clone = session.clone();
            let out_clone = out_tx.clone();
            tokio::spawn(async move {
                let prog_call_id = call_id.clone();
                let prog_out = out_clone.clone();
                let prog_cancel = cancel_token.clone();
                let options = FileSendOptions {
                    id,
                    name,
                    mime,
                    meta,
                    timeout: Duration::from_millis(timeout_ms),
                    max_bytes_per_sec: max_bytes_per_sec.unwrap_or(0),
                    cancellation: cancel_token.clone(),
                    on_progress: Some(Arc::new(move |p| {
                        if prog_cancel.is_cancelled() {
                            p.cancel();
                            return;
                        }
                        let ev = ServerEvent::FileProgress {
                            call_id: prog_call_id.clone(),
                            peer_id: p.peer_id,
                            stage: file_stage_str(p.stage).to_string(),
                            bytes: p.bytes,
                            total_bytes: p.total_bytes,
                            resumed_bytes: p.resumed_bytes,
                            by_path: p.by_path,
                            segments: p.segments,
                        };
                        if let Ok(json) = serde_json::to_string(&ev) {
                            let _ = prog_out.try_send_text(Utf8Bytes::from(json));
                        }
                    })),
                };

                let result = state_clone
                    .hub
                    .channel(&ch)
                    .send_file_to_with(&dst, PathBuf::from(&path), options)
                    .await;
                session_clone.active_file_sends.lock().await.remove(&call_id);
                if out_clone.client_cancel.is_cancelled() {
                    return;
                }
                let event = match result {
                    Ok(receipt) => ServerEvent::FileSendResult {
                        call_id,
                        ok: true,
                        receipt: Some(receipt),
                        err_code: None,
                        err_msg: None,
                    },
                    Err(err) => {
                        let (code, msg) = map_file_error(err);
                        ServerEvent::FileSendResult {
                            call_id,
                            ok: false,
                            receipt: None,
                            err_code: Some(code),
                            err_msg: Some(msg),
                        }
                    }
                };
                send_event(&out_clone, &event).await;
            });
        }
        ClientAction::FileCancel { call_id } => {
            if session.is_loopback {
                if let Some(cancel) = session.active_file_sends.lock().await.remove(&call_id) {
                    cancel.cancel();
                }
            }
        }
    }
}

fn file_stage_str(stage: FileStage) -> &'static str {
    match stage {
        FileStage::Queued => "queued",
        FileStage::Sending => "sending",
        FileStage::Confirming => "confirming",
        FileStage::Saved => "saved",
    }
}

fn map_file_error(err: ConnektError) -> (String, String) {
    map_file_error_ref(&err)
}

fn map_file_error_ref(err: &ConnektError) -> (String, String) {
    match err {
        ConnektError::PeerOffline(p) => (
            ErrorCode::PeerOffline.as_str().to_string(),
            format!("peer '{p}' is offline"),
        ),
        ConnektError::Timeout(d) => (
            ErrorCode::Timeout.as_str().to_string(),
            format!("operation timed out after {}ms", d.as_millis()),
        ),
        ConnektError::Remote { code, message } => (code.as_str().to_string(), message.clone()),
        ConnektError::InvalidArgument(msg) => {
            (ErrorCode::InvalidRequest.as_str().to_string(), msg.clone())
        }
        ConnektError::FileRejected(reason) => {
            (ErrorCode::StreamRejected.as_str().to_string(), reason.clone())
        }
        ConnektError::FileCancelled => (
            ErrorCode::StreamCancelled.as_str().to_string(),
            "File transfer cancelled".to_string(),
        ),
        ConnektError::FileQueueFull => (
            "QUEUE_FULL".to_string(),
            "QUEUE_FULL: too many file transfers waiting".to_string(),
        ),
        ConnektError::ConfirmationUnknown(id) => (
            "CONFIRMATION_UNKNOWN".to_string(),
            format!("CONFIRMATION_UNKNOWN: could not confirm the save of file '{id}'"),
        ),
        ConnektError::FileTransfer(reason) => {
            let code = match reason.as_str() {
                "PERMISSION_DENIED"
                | "INSUFFICIENT_STORAGE"
                | "DESTINATION_UNAVAILABLE"
                | "STORAGE_UNSUPPORTED"
                | "QUEUE_FULL"
                | "FILE_ERROR" => reason.clone(),
                _ => "FILE_ERROR".to_string(),
            };
            (code, reason.clone())
        }
        ConnektError::Io(e) => {
            use std::io::ErrorKind;
            let code = match e.kind() {
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "PERMISSION_DENIED",
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "INSUFFICIENT_STORAGE",
                ErrorKind::Unsupported | ErrorKind::CrossesDevices => "STORAGE_UNSUPPORTED",
                ErrorKind::NotFound
                | ErrorKind::NotADirectory
                | ErrorKind::IsADirectory
                | ErrorKind::ResourceBusy
                | ErrorKind::AlreadyExists => "DESTINATION_UNAVAILABLE",
                _ => "FILE_ERROR",
            };
            (code.to_string(), e.to_string())
        }
        other => (
            ErrorCode::InternalError.as_str().to_string(),
            other.to_string(),
        ),
    }
}

async fn send_event(out_tx: &ControlOutTx, ev: &ServerEvent) {
    if let Ok(json) = serde_json::to_string(ev) {
        let json = Utf8Bytes::from(json);
        if matches!(ev, ServerEvent::RequestResult { .. }) && out_tx.try_priority(&json) {
            return;
        }
        let _ = out_tx.send(OutgoingWsMsg::Text(json)).await;
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;

    fn request() -> IncomingRequest {
        IncomingRequest {
            src: "phone".into(),
            req_id: 1,
            channel: "echo".into(),
            payload: Bytes::from_static(b"ping"),
            ts_ms: 0,
        }
    }

    #[tokio::test]
    async fn small_requests_pass_queued_chunks_without_starving_a_stream() {
        let (tx, mut rx) = ControlOutTx::channel(
            1,
            80,
            1024 * 1024,
            Duration::from_secs(1),
            CancellationToken::new(),
        );
        tx.send(OutgoingWsMsg::Binary(vec![0; 64 * 1024]))
            .await
            .unwrap();
        for _ in 0..9 {
            assert!(tx.try_send_request(&"control".into()));
        }
        for _ in 0..8 {
            assert!(matches!(rx.recv().await.unwrap().0, OutgoingWsMsg::Text(_)));
        }
        assert!(matches!(
            rx.recv().await.unwrap().0,
            OutgoingWsMsg::Binary(_)
        ));
        assert!(matches!(rx.recv().await.unwrap().0, OutgoingWsMsg::Text(_)));
    }

    #[tokio::test]
    async fn request_ownership_is_exclusive_until_released() {
        let broker = ControlRequests::default();
        let add = |id| {
            let (out, rx) = ControlOutTx::channel(
                id,
                8,
                1024,
                Duration::from_secs(1),
                CancellationToken::new(),
            );
            broker
                .clients
                .write()
                .unwrap()
                .insert(id, (out, Default::default()));
            rx
        };
        let mut first = add(1);
        let mut second = add(2);
        let subscribe = |id, names: &[&str]| {
            broker.subscribe(
                id,
                SubscriptionFilter {
                    request_channels: names.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                },
            )
        };
        // A passive observer must not take a request, even on an unscoped Hub.
        assert_eq!(
            broker.enqueue(request()).unwrap_err().0,
            ErrorCode::NoHandler
        );
        assert!(first.try_recv().is_err());
        assert!(second.try_recv().is_err());
        assert!(subscribe(1, &["echo"]).is_empty());
        assert_eq!(subscribe(2, &["echo", "other"]), ["echo"]);
        let (id, rx) = broker.enqueue(request()).unwrap();
        assert!(first.try_recv().is_ok());
        assert!(second.try_recv().is_err());
        broker.respond(1, id, "phone", "echo", Ok(Bytes::from_static(b"first")));
        assert_eq!(rx.await.unwrap().unwrap(), "first");
        subscribe(1, &[]);
        assert_eq!(
            broker.enqueue(request()).unwrap_err().0,
            ErrorCode::NoHandler
        );
        assert!(subscribe(2, &["echo"]).is_empty());
        let (_id, _rx) = broker.enqueue(request()).unwrap();
        assert!(second.try_recv().is_ok());
        broker.disconnect(2);
        assert_eq!(
            broker.enqueue(request()).unwrap_err().0,
            ErrorCode::NoHandler
        );
    }

    #[tokio::test]
    async fn stream_registration_never_steals_a_live_receiver() {
        let mut routes = crate::StreamHandlers::default();
        let (a, _rx_a) = mpsc::channel(1);
        let (b, _rx_b) = mpsc::channel(1);
        let ch = "upload";
        assert!(routes.register(ch.into(), 1, a.clone()));
        assert!(!routes.register(ch.into(), 2, b.clone()));
        routes.remove_handler(ch, 2);
        assert!(routes.receiver(ch).unwrap().same_channel(&a));
        routes.remove_handler(ch, 1);
        assert!(routes.receiver(ch).is_none());
        assert!(routes.register(ch.into(), 2, b.clone()));
        assert!(routes.receiver(ch).unwrap().same_channel(&b));
    }

    #[tokio::test]
    async fn full_client_queue_does_not_block_or_steal_another_clients_reply() {
        let broker = ControlRequests::default();
        let timeout = Duration::from_secs(5);
        let (slow, _held) = ControlOutTx::channel(1, 1, 1024, timeout, CancellationToken::new());
        let (fast, mut rx) = ControlOutTx::channel(2, 1, 1024, timeout, CancellationToken::new());
        assert!(slow.try_send_request(&"x".repeat(1025).into()));
        assert!(!slow.try_send_request(&"full".into()));
        broker
            .clients
            .write()
            .unwrap()
            .insert(1, (slow, Default::default()));
        let listen = || SubscriptionFilter {
            request_channels: HashSet::from(["echo".into()]),
            ..Default::default()
        };
        assert!(broker.subscribe(1, listen()).is_empty());
        let err = broker.enqueue(request()).unwrap_err();
        assert_eq!(err.0, ErrorCode::InternalError);
        assert!(broker.pending.lock().unwrap().is_empty());

        broker
            .clients
            .write()
            .unwrap()
            .insert(2, (fast, Default::default()));
        // A full queue cannot give an unrelated observer permission to reply.
        assert_eq!(
            broker.enqueue(request()).unwrap_err().0,
            ErrorCode::InternalError
        );
        assert!(rx.try_recv().is_err());
        broker.subscribe(1, Default::default());
        assert!(broker.subscribe(2, listen()).is_empty());
        let (id, mut reply) = broker.enqueue(request()).unwrap();
        assert!(rx.try_recv().is_ok());
        broker.respond(1, id, "phone", "echo", Ok(Bytes::new()));
        broker.respond(2, id, "phone", "wrong", Ok(Bytes::new()));
        assert!(matches!(
            reply.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        broker.respond(2, id, "phone", "echo", Ok(Bytes::from_static(b"pong")));
        assert_eq!(reply.await.unwrap().unwrap(), "pong");

        let (id, _rx) = broker.enqueue(request()).unwrap();
        broker.disconnect(2);
        assert!(!broker.pending.lock().unwrap().contains_key(&id));
    }

    #[test]
    fn file_send_and_cancel_actions_and_events_serialize_as_expected() {
        let action: ClientAction = serde_json::from_str(
            r#"{"action":"file_send","call_id":"c1","dst":"phone-1","ch":"files","path":"/tmp/a.bin"}"#,
        )
        .expect("parse file_send");
        match action {
            ClientAction::FileSend {
                call_id,
                dst,
                ch,
                path,
                id,
                name,
                mime,
                meta,
                timeout_ms,
                max_bytes_per_sec,
            } => {
                assert_eq!(call_id, "c1");
                assert_eq!(dst, "phone-1");
                assert_eq!(ch, "files");
                assert_eq!(path, "/tmp/a.bin");
                assert!(id.is_none());
                assert!(name.is_none());
                assert!(mime.is_none());
                assert!(meta.is_empty());
                assert_eq!(timeout_ms, 30_000);
                assert!(max_bytes_per_sec.is_none());
            }
            other => panic!("unexpected action: {other:?}"),
        }

        let cancel: ClientAction =
            serde_json::from_str(r#"{"action":"file_cancel","call_id":"c1"}"#)
                .expect("parse file_cancel");
        assert!(matches!(cancel, ClientAction::FileCancel { call_id } if call_id == "c1"));

        let mut by_path = BTreeMap::new();
        by_path.insert(
            "usb".to_string(),
            PathTransferStats {
                bytes: 512,
                bytes_per_sec: 1024,
            },
        );
        let prog = serde_json::to_value(ServerEvent::FileProgress {
            call_id: "c1".to_string(),
            peer_id: "phone-1".to_string(),
            stage: "sending".to_string(),
            bytes: 512,
            total_bytes: Some(1024),
            resumed_bytes: 128,
            by_path,
            segments: vec![FileSegment {
                start: 0,
                end: 512,
                transport: "usb".to_string(),
                state: connekt_hub::FileSegmentState::Done,
            }],
        })
        .expect("serialize file_progress");
        assert_eq!(prog["event"], "file_progress");
        assert_eq!(prog["call_id"], "c1");
        assert_eq!(prog["by_path"]["usb"]["bytes_per_sec"], 1024);
        assert_eq!(prog["segments"][0]["state"], "done");
        assert_eq!(prog["resumed_bytes"], 128);

        assert_eq!(
            map_file_error(ConnektError::FileRejected("no".into())).0,
            "STREAM_REJECTED"
        );
        assert_eq!(
            map_file_error(ConnektError::FileCancelled).0,
            "STREAM_CANCELLED"
        );
        assert_eq!(map_file_error(ConnektError::FileQueueFull).0, "QUEUE_FULL");
        assert_eq!(
            map_file_error(ConnektError::ConfirmationUnknown("f1".into())).0,
            "CONFIRMATION_UNKNOWN"
        );
        assert_eq!(
            map_file_error(ConnektError::FileTransfer("INSUFFICIENT_STORAGE".into())).0,
            "INSUFFICIENT_STORAGE"
        );
    }

    #[tokio::test]
    async fn file_send_enforces_loopback_and_supports_cancel() {
        let hub = connekt_hub::ConnektHub::builder().start().await.unwrap();
        let state = crate::DaemonState::new(hub.clone(), crate::ControlServerConfig::default()).await;

        let make_session = |client_id: u64, is_loopback: bool| {
            let (inbound_stream_tx, _rx) = mpsc::channel(4);
            let session = Arc::new(ControlSession {
                client_id,
                is_loopback,
                outbound_streams: Mutex::new(HashMap::new()),
                receivers: NativeReceivers::default(),
                active_file_sends: Mutex::new(HashMap::new()),
                upload_budget: Arc::new(Semaphore::new(64)),
                file_budget: Arc::new(Semaphore::new(64)),
                inbound_cancels: Mutex::new(HashMap::new()),
                registered_stream_channels: Mutex::new(HashSet::new()),
                inbound_stream_tx,
            });
            let (out_tx, out_rx) = ControlOutTx::channel(
                client_id,
                32,
                1024 * 1024,
                Duration::from_secs(2),
                CancellationToken::new(),
            );
            (session, out_tx, out_rx)
        };

        // 1. Non-loopback client must be rejected with FORBIDDEN.
        let (remote_sess, remote_tx, mut remote_rx) = make_session(1, false);
        let cmd = serde_json::json!({
            "action": "file_send",
            "call_id": "remote-1",
            "dst": "phone",
            "ch": "files",
            "path": "/tmp/nonexistent"
        })
        .to_string();
        handle_client_action(&state, &remote_sess, &remote_tx, &cmd).await;
        let msg = tokio::time::timeout(Duration::from_secs(2), remote_rx.recv())
            .await
            .expect("forbidden reply")
            .expect("msg");
        let OutgoingWsMsg::Text(text) = msg.0 else {
            panic!("expected text event");
        };
        let ev: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(ev["event"], "file_send_result");
        assert_eq!(ev["call_id"], "remote-1");
        assert_eq!(ev["ok"], false);
        assert_eq!(ev["err_code"], "FORBIDDEN");

        // 2. Loopback client sending a real temp file to an offline peer receives PEER_OFFLINE.
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("sample.bin");
        std::fs::write(&file_path, b"hello world").unwrap();

        let (local_sess, local_tx, mut local_rx) = make_session(2, true);
        let cmd = serde_json::json!({
            "action": "file_send",
            "call_id": "local-1",
            "dst": "offline-phone",
            "ch": "files",
            "path": file_path.to_str().unwrap(),
            "timeout_ms": 2000
        })
        .to_string();
        handle_client_action(&state, &local_sess, &local_tx, &cmd).await;

        let mut final_ev = None;
        for _ in 0..16 {
            let msg = tokio::time::timeout(Duration::from_secs(3), local_rx.recv())
                .await
                .expect("result event")
                .expect("msg");
            let OutgoingWsMsg::Text(text) = msg.0 else {
                continue;
            };
            let ev: serde_json::Value = serde_json::from_str(&text).unwrap();
            if ev["event"] == "file_send_result" {
                final_ev = Some(ev);
                break;
            }
        }
        let final_ev = final_ev.expect("expected file_send_result");
        assert_eq!(final_ev["call_id"], "local-1");
        assert_eq!(final_ev["ok"], false);
        assert_eq!(final_ev["err_code"], "PEER_OFFLINE");
        assert!(local_sess.active_file_sends.lock().await.is_empty());

        hub.close().await;
    }
    #[tokio::test]
    async fn slow_ordinary_upload_does_not_delay_other_file_cancel() {
        let hub = connekt_hub::ConnektHub::builder().start().await.unwrap();
        let state =
            crate::DaemonState::new(hub.clone(), crate::ControlServerConfig::default()).await;
        let (inbound_stream_tx, _rx) = mpsc::channel(4);
        let (tx, _drain) = mpsc::channel(17);
        let cancel_file = CancellationToken::new();
        let session = Arc::new(ControlSession {
            client_id: 1,
            is_loopback: true,
            outbound_streams: Mutex::new(HashMap::from([(
                1,
                Upload {
                    is_file: false,
                    hub_id: 1,
                    tx: tx.clone(),
                    cancel: CancellationToken::new(),
                },
            )])),
            receivers: NativeReceivers::default(),
            active_file_sends: Mutex::new(HashMap::from([(
                "other-file".into(),
                cancel_file.clone(),
            )])),
            upload_budget: Arc::new(Semaphore::new(1024)),
            file_budget: Arc::new(Semaphore::new(1024)),
            inbound_cancels: Mutex::new(HashMap::new()),
            registered_stream_channels: Mutex::new(HashSet::new()),
            inbound_stream_tx,
        });
        let (out, _out_rx) = ControlOutTx::channel(
            1,
            32,
            1024 * 1024,
            Duration::from_secs(2),
            CancellationToken::new(),
        );
        let payload = Bytes::from_static(&[0, 0, 0, 1, 0x61]);
        for _ in 0..16 {
            handle_client_binary_chunk(&session, &out, payload.clone()).await;
        }
        assert_eq!(tx.capacity(), 1);
        tokio::time::timeout(Duration::from_millis(100), async {
            handle_client_binary_chunk(&session, &out, payload).await;
            handle_client_action(
                &state,
                &session,
                &out,
                r#"{"action":"file_cancel","call_id":"other-file"}"#,
            )
            .await;
        })
        .await
        .expect("a stalled upload must not block cancellation");
        assert!(cancel_file.is_cancelled());
        assert!(session.outbound_streams.lock().await.is_empty());
        hub.close().await;
    }
}
