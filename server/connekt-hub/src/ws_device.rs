use crate::{DaemonState, MAX_DAEMON_MESSAGE_BYTES};
use connekt_hub::protocol::DEFAULT_MAX_PAYLOAD_LEN;
use connekt_hub::{
    ConnektError, ConnectionMeta, Frame, FrameReader, FrameWriter, InboundConnection, Result,
    TransportKind,
};
use async_trait::async_trait;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct AxumWsFrameReader {
    stream: SplitStream<WebSocket>,
    max_payload_len: usize,
}

#[async_trait]
impl FrameReader for AxumWsFrameReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Binary(bytes))) => {
                    return Ok(Some(Frame::decode_bytes_with_limit(
                        bytes,
                        self.max_payload_len,
                    )?));
                }
                Some(Ok(Message::Close(_))) | None => return Ok(None),
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Text(_))) => {
                    return Err(ConnektError::Protocol(
                        "unexpected text message on binary device WebSocket endpoint".into(),
                    ));
                }
                Some(Err(err)) => {
                    return Err(ConnektError::Protocol(format!("WebSocket read error: {err}")));
                }
            }
        }
    }
}

struct AxumWsFrameWriter {
    sink: SplitSink<WebSocket, Message>,
}

#[async_trait]
impl FrameWriter for AxumWsFrameWriter {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        let encoded = frame.encode()?;
        self.sink
            .send(Message::Binary(encoded))
            .await
            .map_err(|e| ConnektError::Protocol(format!("WebSocket write error: {e}")))
    }

    async fn close(&mut self) -> Result<()> {
        let _ = self.sink.close().await;
        Ok(())
    }
}

/// Axum WebSocket upgrade handler accepting LAN Android SDK connections at `/ws`.
pub async fn device_ws_handler(
    axum::extract::ConnectInfo(remote): axum::extract::ConnectInfo<std::net::SocketAddr>,
    ws: WebSocketUpgrade,
    State(state): State<Arc<DaemonState>>,
) -> impl IntoResponse {
    if !state.config.lan_ws_enabled {
        return (StatusCode::NOT_FOUND, "LAN WebSocket transport is disabled").into_response();
    }

    if state.hub.requires_paired_lan() && !remote.ip().to_canonical().is_loopback() {
        return (StatusCode::FORBIDDEN, "use the paired wireless endpoint").into_response();
    }

    ws.max_message_size(MAX_DAEMON_MESSAGE_BYTES)
        .max_frame_size(MAX_DAEMON_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
        let (sink, stream) = socket.split();
        let inbound = InboundConnection {
            meta: ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Lan,
                serial: None,
                remote_addr: Some(remote.to_string()),
            },
            reader: Box::new(AxumWsFrameReader {
                stream,
                max_payload_len: DEFAULT_MAX_PAYLOAD_LEN,
            }),
            writer: Box::new(AxumWsFrameWriter { sink }),
            disconnect: CancellationToken::new(),
        };
        let _ = state.hub.accept_connection(inbound).await;
    })
    .into_response()
}
