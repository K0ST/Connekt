use crate::api::{decode_payload, encode_payload, map_error, DstInput, PayloadEncoding};
use crate::{DaemonState, MAX_DAEMON_MESSAGE_BYTES};
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use bytes::Bytes;
use connekt_core::{
    ErrorCode, HubEvent, InboundStream, IncomingRequest, OutboundStream, PeerInfo, StreamMeta,
    TrafficKind, TransportKind,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

/// Incoming JSON actions sent by external PC Control API clients over `WS /api/v1/control`.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientAction {
    Subscribe {
        // Absent on legacy controls. An explicit empty list only observes events.
        #[serde(default)]
        request_channels: Option<HashSet<String>>,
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
        err_code: Option<ErrorCode>,
        #[serde(default)]
        err_msg: Option<String>,
    },
    /// Opens a 0-RTT outbound stream (`stream_id` is chosen by the control client).
    /// Subsequent chunks are sent as WebSocket Binary frames: `[4-byte BE stream_id][raw payload]`.
    StreamOpen {
        stream_id: u32,
        #[serde(default)]
        strict_stream_ids: bool,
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
    RegisterStream { ch: String },
    /// Unregisters this Control API client's `on_stream` handler for `ch`.
    UnregisterStream { ch: String },
}

fn default_timeout_ms() -> u64 {
    5_000
}

fn default_true() -> bool {
    true
}

/// Outgoing JSON events pushed by the daemon over `WS /api/v1/control`.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum ServerEvent {
    PeerList {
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

/// Byte-budgeted outbound queue for one Control API WebSocket client (D4).
///
/// Bounds queued memory by BOTH message count (256) and total queued bytes (default 16 MiB)
/// so a slow/stalled Web Debugger tab cannot pin gigabytes of frames in RAM. When a client
/// stays stalled past `send_timeout`, `client_cancel` disconnects it cleanly to reclaim memory.
#[derive(Clone)]
struct ControlOutTx {
    client_id: u64,
    tx: mpsc::Sender<(OutgoingWsMsg, OwnedSemaphorePermit)>,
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
    ) -> (Self, mpsc::Receiver<(OutgoingWsMsg, OwnedSemaphorePermit)>) {
        let (tx, rx) = mpsc::channel(msg_capacity.max(1));
        let max_kb = max_queued_bytes.div_ceil(1024).clamp(1, u32::MAX as usize) as u32;
        (
            Self {
                client_id,
                tx,
                bytes_sem: Arc::new(Semaphore::new(max_kb as usize)),
                max_kb,
                send_timeout,
                client_cancel,
            },
            rx,
        )
    }

    // Requests cannot wait behind another subscriber's stalled socket.
    fn try_send_request(&self, json: &Utf8Bytes) -> bool {
        if self.client_cancel.is_cancelled() {
            return false;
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
    request_channels: Option<HashSet<String>>,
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
        if let Some(requested) = &mut next.request_channels {
            for (&other, (_, registered)) in clients.iter() {
                if other == id {
                    continue;
                }
                if let Some(owned) = &registered.read().unwrap().request_channels {
                    for ch in owned {
                        if requested.remove(ch) {
                            conflicts.push(ch.clone());
                        }
                    }
                }
            }
        } else {
            next.request_channels = filter.read().unwrap().request_channels.clone();
        }
        *filter.write().unwrap() = next;
        conflicts.sort_unstable();
        conflicts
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
        let mut clients = Vec::new();
        for (out, filter) in registered_clients.values() {
            let f = filter.read().unwrap();
            if let Some(registered) = &f.request_channels {
                if !registered.contains(&req.channel) {
                    continue;
                }
                clients.clear();
                if f.matches(&req.channel, &req.src) {
                    clients.push(out.clone());
                }
                break;
            }
            // Pre-registration control clients only supplied a message filter.
            if f.matches(&req.channel, &req.src) {
                clients.push(out.clone());
            }
        }
        if clients.is_empty() {
            return Err((
                ErrorCode::NoHandler,
                format!("No PC handler registered for '{}'", req.channel),
            ));
        }
        clients.sort_unstable_by_key(|out| out.client_id);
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
            let recipient = clients
                .iter()
                .find(|out| out.try_send_request(&json))
                .ok_or_else(|| {
                    (
                        ErrorCode::InternalError,
                        "control request queues full or closed".into(),
                    )
                })?
                .client_id;
            pending.insert(
                id,
                PendingRequest {
                    src: req.src,
                    channel: req.channel,
                    recipient,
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
    hub: &connekt_core::ConnektHub,
    out: &ControlOutTx,
) -> HashMap<String, PeerInfo> {
    let peers = hub.list_peers().await;
    let known = peers
        .iter()
        .map(|p| (p.peer_id.clone(), p.clone()))
        .collect();
    send_event(
        out,
        &ServerEvent::PeerList {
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
    hub_id: u32,
    tx: mpsc::Sender<UploadCommand>,
    cancel: CancellationToken,
}

struct ControlSession {
    client_id: u64,
    outbound_streams: Mutex<HashMap<u32, Upload>>,
    upload_budget: Arc<Semaphore>,
    inbound_cancels: Mutex<HashMap<u32, oneshot::Sender<(ErrorCode, String)>>>,
    registered_stream_channels: Mutex<HashSet<String>>,
    inbound_stream_tx: mpsc::Sender<InboundStream>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<DaemonState>>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_DAEMON_MESSAGE_BYTES)
        .max_frame_size(MAX_DAEMON_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_control_socket(socket, state))
}

async fn handle_control_socket(socket: WebSocket, state: Arc<DaemonState>) {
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

    // Only unscoped Hubs support older clients that predate request registration.
    let filter = Arc::new(RwLock::new(SubscriptionFilter {
        request_channels: (!state.hub.app_id().is_empty()).then(HashSet::new),
        ..Default::default()
    }));
    let session = Arc::new(ControlSession {
        client_id,
        outbound_streams: Mutex::new(HashMap::new()),
        upload_budget: Arc::new(Semaphore::new(UPLOAD_BUFFER_KIB)),
        inbound_cancels: Mutex::new(HashMap::new()),
        registered_stream_channels: Mutex::new(HashSet::new()),
        inbound_stream_tx,
    });

    // Subscribe first, then reconcile queued changes against the current registry.
    let mut hub_events = state.hub.subscribe_events();
    let hub = state.hub.clone();
    let mut known = peer_snapshot(&hub, &out_tx).await;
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
                    known = peer_snapshot(&hub, &ev_out).await;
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
            stream_session.inbound_cancels.lock().await.insert(sid, cancel_tx);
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
    state.requests.disconnect(client_id);
    {
        let owned = session.registered_stream_channels.lock().await;
        let mut map = state.control_stream_handlers.write().await;
        for ch in owned.iter() {
            map.remove_handler(ch, client_id);
        }
    }
    // Stop producers before draining their cancellation handles. Otherwise a
    // late incoming stream can register itself after clear() and wait forever.
    inbound_stream_task.abort();
    let _ = inbound_stream_task.await;
    session.inbound_cancels.lock().await.clear();
    for (_, upload) in session.outbound_streams.lock().await.drain() {
        upload.cancel.cancel();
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
    let tx = {
        let streams = session.outbound_streams.lock().await;
        let Some(upload) = streams.get(&stream_id) else {
            return;
        };
        upload.tx.clone()
    };
    // A single legal frame larger than the budget can use the whole buffer.
    let cost = payload.len().div_ceil(1024).min(UPLOAD_BUFFER_KIB) as u32;
    let enqueue = async {
        if let Ok(permit) = session.upload_budget.clone().acquire_many_owned(cost).await {
            let _ = tx.send(UploadCommand::Data(payload, permit)).await;
        }
    };
    tokio::select! {
        _ = out_tx.client_cancel.cancelled() => {}
        _ = tx.closed() => {}
        _ = enqueue => {}
    }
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
    let (tx, rx) = mpsc::channel(16);
    let hub_id = stream.stream_id();
    let cancel = CancellationToken::new();
    session.outbound_streams.lock().await.insert(
        stream_id,
        Upload {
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
                Err((
                    err_code.unwrap_or(ErrorCode::HandlerError),
                    err_msg.unwrap_or_else(|| "control client returned error".to_string()),
                ))
            };

            state
                .requests
                .respond(session.client_id, req_id, &dst, &ch, result);
        }
        ClientAction::StreamOpen {
            stream_id,
            strict_stream_ids,
            dst,
            ch,
            meta,
        } => {
            if !connekt_core::protocol::valid_client_stream_id(stream_id, strict_stream_ids)
                || session.outbound_streams.lock().await.contains_key(&stream_id)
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
            if connekt_core::protocol::is_hub_stream_id(stream_id) {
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
                    let _ = upload.tx.send(command).await;
                }
            }
        }
        ClientAction::RegisterStream { ch } => {
            let registered = state.control_stream_handlers.write().await.register(
                ch.clone(),
                session.client_id,
                session.inbound_stream_tx.clone(),
            );
            if registered {
                session.registered_stream_channels.lock().await.insert(ch);
            } else {
                send_event(
                    out_tx,
                    &ServerEvent::Error {
                        conflicting_requests: Vec::new(),
                        err_code: ErrorCode::InvalidRequest,
                        err_msg: format!("Stream channel already registered: {ch}"),
                    },
                )
                .await;
            }
        }
        ClientAction::UnregisterStream { ch } => {
            session.registered_stream_channels.lock().await.remove(&ch);
            let mut map = state.control_stream_handlers.write().await;
            map.remove_handler(&ch, session.client_id);
        }
    }
}

async fn send_event(out_tx: &ControlOutTx, ev: &ServerEvent) {
    if let Ok(json) = serde_json::to_string(ev) {
        let _ = out_tx.send(OutgoingWsMsg::Text(json.into())).await;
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
                    request_channels: Some(names.iter().map(|s| s.to_string()).collect()),
                    ..Default::default()
                },
            )
        };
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
        let err = broker.enqueue(request()).unwrap_err();
        assert_eq!(err.0, ErrorCode::InternalError);
        assert!(broker.pending.lock().unwrap().is_empty());

        broker
            .clients
            .write()
            .unwrap()
            .insert(2, (fast, Default::default()));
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
}
