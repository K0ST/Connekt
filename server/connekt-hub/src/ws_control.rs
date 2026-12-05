use crate::api::{decode_payload, encode_payload, map_error, DstInput, PayloadEncoding};
use crate::{DaemonState, MAX_DAEMON_MESSAGE_BYTES};
use connekt_core::{
    ErrorCode, HubEvent, InboundStream, OutboundStream, PeerInfo, StreamMeta, TrafficKind,
    TransportKind,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tracing::debug;

/// Incoming JSON actions sent by external PC Control API clients over `WS /api/v1/control`.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientAction {
    Subscribe {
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
        req_id: u32,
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
        req_id: u32,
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
    },
}

enum OutgoingWsMsg {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Default)]
struct SubscriptionFilter {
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

struct ControlSession {
    client_id: u64,
    outbound_streams: Mutex<HashMap<u32, OutboundStream>>,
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
    let (out_tx, mut out_rx) = mpsc::channel::<OutgoingWsMsg>(256);
    let (inbound_stream_tx, mut inbound_stream_rx) = mpsc::channel::<InboundStream>(32);

    let filter = Arc::new(RwLock::new(SubscriptionFilter::default()));
    let session = Arc::new(ControlSession {
        client_id,
        outbound_streams: Mutex::new(HashMap::new()),
        inbound_cancels: Mutex::new(HashMap::new()),
        registered_stream_channels: Mutex::new(HashSet::new()),
        inbound_stream_tx,
    });

    // Push initial peer list snapshot immediately after upgrade.
    let initial = ServerEvent::PeerList {
        peers: state.hub.list_peers().await,
    };
    send_event(&out_tx, &initial).await;

    // Dedicated writer task forwarding JSON text and binary stream chunk frames to the WS sink.
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let ws_msg = match msg {
                OutgoingWsMsg::Text(text) => Message::Text(text.into()),
                OutgoingWsMsg::Binary(bytes) => Message::Binary(bytes.into()),
            };
            if ws_tx.send(ws_msg).await.is_err() {
                break;
            }
        }
    });

    // Forward HubEvent stream to this Control API client.
    let mut hub_events = state.hub.subscribe_events();
    let ev_out = out_tx.clone();
    let ev_filter = filter.clone();
    let event_task = tokio::spawn(async move {
        loop {
            match hub_events.recv().await {
                Ok(ev) => {
                    let server_ev = match ev {
                        HubEvent::PeerOnline(peer) => Some(ServerEvent::PeerOnline { peer }),
                        HubEvent::PeerUpdated(peer) => Some(ServerEvent::PeerUpdated { peer }),
                        HubEvent::PeerOffline { peer_id } => {
                            Some(ServerEvent::PeerOffline { peer_id })
                        }
                        HubEvent::Message(msg) => {
                            if ev_filter.read().await.matches(&msg.channel, &msg.src) {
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
                        HubEvent::Request(req) => {
                            if ev_filter.read().await.matches(&req.channel, &req.src) {
                                let (enc, payload) = encode_payload(&req.payload);
                                Some(ServerEvent::Request {
                                    req_id: req.req_id,
                                    src: req.src,
                                    ch: req.channel,
                                    payload_encoding: enc,
                                    payload,
                                    ts_ms: req.ts_ms,
                                })
                            } else {
                                None
                            }
                        }
                        HubEvent::Traffic(tr) => {
                            if ev_filter.read().await.include_traffic {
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
                            if ev_out.send(OutgoingWsMsg::Text(json)).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    debug!(skipped = n, "control WS client lagged on HubEvent stream");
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

    // Process inbound client JSON actions and binary stream chunks.
    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                handle_client_action(&state, &filter, &session, &out_tx, text.as_str()).await;
            }
            Message::Binary(bin) => {
                handle_client_binary_chunk(&session, &out_tx, bin).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Cleanup registered stream handlers & active streams owned by this control client.
    {
        let owned = session.registered_stream_channels.lock().await;
        let mut map = state.control_stream_handlers.write().await;
        for ch in owned.iter() {
            if let Some((owner_id, _)) = map.get(ch) {
                if *owner_id == client_id {
                    map.remove(ch);
                }
            }
        }
    }
    session.inbound_cancels.lock().await.clear();
    session.outbound_streams.lock().await.clear();
    event_task.abort();
    inbound_stream_task.abort();
    drop(out_tx);
    let _ = writer_task.await;
    state.control_client_count.fetch_sub(1, Ordering::Relaxed);
}

async fn handle_client_binary_chunk(
    session: &Arc<ControlSession>,
    out_tx: &mpsc::Sender<OutgoingWsMsg>,
    bin: Bytes,
) {
    if bin.len() < 4 {
        return;
    }
    let stream_id = u32::from_be_bytes([bin[0], bin[1], bin[2], bin[3]]);
    let payload = bin.slice(4..);

    let write_res = {
        let streams = session.outbound_streams.lock().await;
        match streams.get(&stream_id) {
            Some(stream) => Some(stream.write(payload).await),
            None => None,
        }
    };

    if let Some(Err(err)) = write_res {
        session.outbound_streams.lock().await.remove(&stream_id);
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

async fn handle_client_action(
    state: &Arc<DaemonState>,
    filter: &Arc<RwLock<SubscriptionFilter>>,
    session: &Arc<ControlSession>,
    out_tx: &mpsc::Sender<OutgoingWsMsg>,
    raw: &str,
) {
    let action: ClientAction = match serde_json::from_str(raw) {
        Ok(a) => a,
        Err(err) => {
            send_event(
                out_tx,
                &ServerEvent::Error {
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
            channels,
            peers,
            include_traffic,
        } => {
            let mut f = filter.write().await;
            f.channels = channels.into_iter().collect();
            f.peers = peers.into_iter().collect();
            f.include_traffic = include_traffic;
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
                            err_code: code,
                            err_msg: msg,
                        },
                    )
                    .await;
                    return;
                }
            };
            if let Err(err) = state.hub.send(&dst, &ch, bytes).await {
                let (code, msg) = map_error(err);
                send_event(
                    out_tx,
                    &ServerEvent::Error {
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
                let event = match state_clone.hub.request(&dst, &ch, bytes, timeout).await {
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

            let waiter = state
                .pending_inbound_reqs
                .lock()
                .await
                .remove(&(dst.clone(), req_id));
            if let Some(tx) = waiter {
                let _ = tx.send(result);
            } else {
                let _ = state.hub.reply_to_request(&dst, req_id, &ch, result).await;
            }
        }
        ClientAction::StreamOpen {
            stream_id,
            dst,
            ch,
            meta,
        } => {
            match state.hub.open_stream(&dst, &ch, meta).await {
                Ok(outbound) => {
                    // Proactively notify the control client the instant a remote peer rejects/cancels/disconnects.
                    let watch_fut = outbound.watch_closed();
                    let watch_session = session.clone();
                    let watch_out = out_tx.clone();
                    tokio::spawn(async move {
                        if let Some((code, msg)) = watch_fut.await {
                            watch_session.outbound_streams.lock().await.remove(&stream_id);
                            send_event(
                                &watch_out,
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
                    session
                        .outbound_streams
                        .lock()
                        .await
                        .insert(stream_id, outbound);
                }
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
            // Clean EOF (`ok == true`) can only close a PC-originated outbound stream.
            if ok {
                let outbound = session.outbound_streams.lock().await.remove(&stream_id);
                if let Some(outbound) = outbound {
                    let _ = outbound.close().await;
                }
                return;
            }

            // For error/cancel closes, prefer direction by stream_id parity (EVEN = Hub inbound,
            // ODD = Control client outbound) with fallback for legacy control clients.
            let prefer_inbound = (stream_id & 1) == 0;
            if prefer_inbound {
                let cancel_tx = session.inbound_cancels.lock().await.remove(&stream_id);
                if let Some(cancel_tx) = cancel_tx {
                    let code = err_code.unwrap_or(ErrorCode::StreamCancelled);
                    let msg = err_msg.unwrap_or_else(|| "cancelled by control client".to_string());
                    let _ = cancel_tx.send((code, msg));
                    return;
                }
                let outbound = session.outbound_streams.lock().await.remove(&stream_id);
                if let Some(outbound) = outbound {
                    let _ = outbound
                        .abort(err_msg.unwrap_or_else(|| "aborted by control client".to_string()))
                        .await;
                }
            } else {
                let outbound = session.outbound_streams.lock().await.remove(&stream_id);
                if let Some(outbound) = outbound {
                    let _ = outbound
                        .abort(err_msg.unwrap_or_else(|| "aborted by control client".to_string()))
                        .await;
                    return;
                }
                let cancel_tx = session.inbound_cancels.lock().await.remove(&stream_id);
                if let Some(cancel_tx) = cancel_tx {
                    let code = err_code.unwrap_or(ErrorCode::StreamCancelled);
                    let msg = err_msg.unwrap_or_else(|| "cancelled by control client".to_string());
                    let _ = cancel_tx.send((code, msg));
                }
            }
        }
        ClientAction::RegisterStream { ch } => {
            state
                .control_stream_handlers
                .write()
                .await
                .insert(ch.clone(), (session.client_id, session.inbound_stream_tx.clone()));
            session.registered_stream_channels.lock().await.insert(ch);
        }
        ClientAction::UnregisterStream { ch } => {
            session.registered_stream_channels.lock().await.remove(&ch);
            let mut map = state.control_stream_handlers.write().await;
            if let Some((owner_id, _)) = map.get(&ch) {
                if *owner_id == session.client_id {
                    map.remove(&ch);
                }
            }
        }
    }
}

async fn send_event(out_tx: &mpsc::Sender<OutgoingWsMsg>, ev: &ServerEvent) {
    if let Ok(json) = serde_json::to_string(ev) {
        let _ = out_tx.send(OutgoingWsMsg::Text(json)).await;
    }
}
