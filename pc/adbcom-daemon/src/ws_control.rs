use crate::api::{decode_payload, encode_payload, map_error, DstInput, PayloadEncoding};
use crate::{DaemonState, MAX_DAEMON_MESSAGE_BYTES};
use adbcom_core::{ErrorCode, HubEvent, PeerInfo, TrafficKind, TransportKind};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, RwLock};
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
}

fn default_timeout_ms() -> u64 {
    5_000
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
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);

    let filter = Arc::new(RwLock::new(SubscriptionFilter::default()));

    // Push initial peer list snapshot immediately after upgrade.
    let initial = ServerEvent::PeerList {
        peers: state.hub.list_peers().await,
    };
    if let Ok(json) = serde_json::to_string(&initial) {
        let _ = out_tx.send(json).await;
    }

    // Dedicated writer task forwarding serialized JSON strings to the WebSocket sink.
    let writer_task = tokio::spawn(async move {
        while let Some(text) = out_rx.recv().await {
            if ws_tx.send(Message::Text(text.into())).await.is_err() {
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
                            if ev_out.send(json).await.is_err() {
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

    // Process inbound client JSON actions.
    while let Some(Ok(msg)) = ws_rx.next().await {
        match msg {
            Message::Text(text) => {
                handle_client_action(&state, &filter, &out_tx, text.as_str()).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    event_task.abort();
    drop(out_tx);
    let _ = writer_task.await;
    state.control_client_count.fetch_sub(1, Ordering::Relaxed);
}

async fn handle_client_action(
    state: &Arc<DaemonState>,
    filter: &Arc<RwLock<SubscriptionFilter>>,
    out_tx: &mpsc::Sender<String>,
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

            // Prefer completing the pending fallback-handler waiter; if none exists, send directly.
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
    }
}

async fn send_event(out_tx: &mpsc::Sender<String>, ev: &ServerEvent) {
    if let Ok(json) = serde_json::to_string(ev) {
        let _ = out_tx.send(json).await;
    }
}
