use crate::error::{ConnektError, Result};
use crate::protocol::{Frame, TransportKind, DEFAULT_MAX_PAYLOAD_LEN};
use crate::transport::net::{local_lan_broadcast_addrs, local_lan_ws_urls};
use crate::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection, Transport};
use async_trait::async_trait;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Default UDP port used for LAN discovery beacons.
pub const DEFAULT_LAN_DISCOVERY_PORT: u16 = 19528;
/// Default LAN WebSocket endpoint path.
pub const DEFAULT_LAN_WS_PATH: &str = "/ws";

/// JSON beacon broadcast over UDP (and unicast-replied to active probes) for zero-config LAN discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub version: u8,
    pub ws_port: u16,
    pub hub_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_urls: Vec<String>,
}

impl DiscoveryBeacon {
    pub fn new(ws_port: u16, hub_name: impl Into<String>) -> Self {
        Self::with_urls(ws_port, hub_name, local_lan_ws_urls(ws_port, DEFAULT_LAN_WS_PATH))
    }

    pub fn with_urls(ws_port: u16, hub_name: impl Into<String>, lan_urls: Vec<String>) -> Self {
        Self {
            magic: "connekt".to_string(),
            version: 1,
            ws_port,
            hub_name: hub_name.into(),
            lan_urls,
        }
    }
}

/// JSON probe sent by mobile clients over UDP to trigger an immediate unicast [`DiscoveryBeacon`] reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryProbe {
    pub magic: String,
    pub kind: String,
}

impl DiscoveryProbe {
    pub fn is_valid(&self) -> bool {
        self.magic == "connekt" && self.kind == "discover"
    }
}

/// Configuration for [`LanWsTransport`].
#[derive(Debug, Clone)]
pub struct LanWsConfig {
    /// TCP address to listen on (e.g. `"0.0.0.0:9527"`).
    pub listen_addr: String,
    /// Accepted HTTP upgrade path for device WebSocket connections (default `"/ws"`).
    pub ws_path: String,
    /// Whether to broadcast UDP discovery beacons on the local network.
    pub enable_udp_discovery: bool,
    /// UDP destination port for discovery beacons (default `19528`).
    pub discovery_port: u16,
    /// Interval between UDP discovery broadcasts.
    pub discovery_interval: Duration,
    /// Human-readable hub name included in discovery beacons.
    pub hub_name: String,
}

impl Default for LanWsConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:9527".to_string(),
            ws_path: DEFAULT_LAN_WS_PATH.to_string(),
            enable_udp_discovery: true,
            discovery_port: DEFAULT_LAN_DISCOVERY_PORT,
            discovery_interval: Duration::from_secs(2),
            hub_name: default_hub_name(),
        }
    }
}

pub fn default_hub_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "connekt-hub".to_string())
}

/// Spawns a background bidirectional UDP discovery responder & broadcaster on the local network:
/// 1. Periodically broadcasts a fresh [`DiscoveryBeacon`] to every real LAN interface's directed
///    subnet broadcast address (e.g. `192.168.50.255:<port>`) as well as `255.255.255.255:<port>`.
/// 2. Listens on `0.0.0.0:<discovery_port>` for active [`DiscoveryProbe`] packets from newly
///    launched mobile clients and immediately replies via unicast for sub-50ms discovery.
pub fn spawn_udp_discovery_broadcaster(
    ws_port: u16,
    hub_name: String,
    discovery_port: u16,
    interval: Duration,
    shutdown: CancellationToken,
) {
    tokio::spawn(async move {
        let bind_addr: SocketAddr = ([0, 0, 0, 0], discovery_port).into();
        let (socket, listening_probes) = match UdpSocket::bind(bind_addr).await {
            Ok(s) => (s, true),
            Err(err) => {
                debug!(
                    port = discovery_port,
                    error = %err,
                    "UDP discovery port busy; falling back to broadcast-only ephemeral socket"
                );
                match UdpSocket::bind("0.0.0.0:0").await {
                    Ok(s) => (s, false),
                    Err(err2) => {
                        warn!(error = %err2, "failed to bind UDP socket for LAN discovery");
                        return;
                    }
                }
            }
        };
        if let Err(err) = socket.set_broadcast(true) {
            warn!(error = %err, "failed to enable SO_BROADCAST on LAN discovery socket");
            return;
        }

        let initial_urls = local_lan_ws_urls(ws_port, DEFAULT_LAN_WS_PATH);
        let initial_brds = local_lan_broadcast_addrs();
        info!(
            discovery_port,
            ws_port,
            listening_probes,
            lan_urls = ?initial_urls,
            broadcast_targets = ?initial_brds,
            "LAN UDP discovery broadcaster started"
        );

        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut recv_buf = [0u8; 1024];

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    let beacon = DiscoveryBeacon::new(ws_port, hub_name.clone());
                    let Ok(payload) = serde_json::to_vec(&beacon) else {
                        continue;
                    };
                    // Send to each physical LAN subnet broadcast first (avoids VPN/TUN routing blackholes).
                    for brd_ip in local_lan_broadcast_addrs() {
                        let target: SocketAddr = (brd_ip, discovery_port).into();
                        if let Err(err) = socket.send_to(&payload, target).await {
                            debug!(target = %target, error = %err, "directed UDP discovery send failed");
                        }
                    }
                    // Also send global limited broadcast as compatibility fallback.
                    let global_target: SocketAddr = ([255, 255, 255, 255], discovery_port).into();
                    if let Err(err) = socket.send_to(&payload, global_target).await {
                        debug!(target = %global_target, error = %err, "global UDP discovery send failed");
                    }
                }
                recv_res = socket.recv_from(&mut recv_buf), if listening_probes => {
                    if let Ok((len, src_addr)) = recv_res {
                        if let Ok(probe) = serde_json::from_slice::<DiscoveryProbe>(&recv_buf[..len]) {
                            if probe.is_valid() {
                                let beacon = DiscoveryBeacon::new(ws_port, hub_name.clone());
                                if let Ok(payload) = serde_json::to_vec(&beacon) {
                                    let _ = socket.send_to(&payload, src_addr).await;
                                    debug!(peer = %src_addr, "replied unicast to LAN discovery probe");
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

/// `FrameReader` backed by the read half of a `tokio_tungstenite` WebSocket stream.
pub struct WsFrameReader {
    stream: SplitStream<WebSocketStream<TcpStream>>,
    max_payload_len: usize,
}

#[async_trait]
impl FrameReader for WsFrameReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Binary(data))) => {
                    return Ok(Some(Frame::decode_with_limit(
                        data.as_ref(),
                        self.max_payload_len,
                    )?));
                }
                Some(Ok(Message::Close(_))) | None => return Ok(None),
                Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Text(_))) => {
                    return Err(ConnektError::Protocol(
                        "unexpected WebSocket text frame on binary device channel".into(),
                    ));
                }
                Some(Ok(Message::Frame(_))) => continue,
                Some(Err(err)) => {
                    return Err(ConnektError::Protocol(format!("WebSocket read error: {err}")));
                }
            }
        }
    }
}

/// `FrameWriter` backed by the write half of a `tokio_tungstenite` WebSocket stream.
pub struct WsFrameWriter {
    sink: SplitSink<WebSocketStream<TcpStream>, Message>,
}

#[async_trait]
impl FrameWriter for WsFrameWriter {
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

/// Wraps an upgraded `tokio_tungstenite` WebSocket stream into an [`InboundConnection`].
pub fn into_ws_frame_connection(
    ws: WebSocketStream<TcpStream>,
    meta: ConnectionMeta,
    disconnect: CancellationToken,
) -> InboundConnection {
    let (sink, stream) = ws.split();
    InboundConnection {
        meta,
        reader: Box::new(WsFrameReader {
            stream,
            max_payload_len: DEFAULT_MAX_PAYLOAD_LEN,
        }),
        writer: Box::new(WsFrameWriter { sink }),
        disconnect,
    }
}

/// Standalone LAN WebSocket transport (for direct `connekt-core` embedding without `connekt-daemon`).
pub struct LanWsTransport {
    config: LanWsConfig,
}

impl LanWsTransport {
    pub fn new(config: LanWsConfig) -> Self {
        Self { config }
    }
}

impl Default for LanWsTransport {
    fn default() -> Self {
        Self::new(LanWsConfig::default())
    }
}

#[async_trait]
impl Transport for LanWsTransport {
    fn name(&self) -> &str {
        "lan_ws"
    }

    async fn run(
        self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        let listener = TcpListener::bind(&self.config.listen_addr).await?;
        let bound_addr = listener.local_addr()?;
        info!(
            addr = %bound_addr,
            path = %self.config.ws_path,
            "LAN WebSocket transport listening"
        );

        if self.config.enable_udp_discovery {
            spawn_udp_discovery_broadcaster(
                bound_addr.port(),
                self.config.hub_name.clone(),
                self.config.discovery_port,
                self.config.discovery_interval,
                shutdown.clone(),
            );
        }

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, remote_addr)) => {
                            let _ = stream.set_nodelay(true);
                            let expected_path = self.config.ws_path.clone();
                            let tx = inbound_tx.clone();
                            let conn_cancel = shutdown.child_token();
                            tokio::spawn(async move {
                                let callback = |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
                                    if req.uri().path() == expected_path {
                                        Ok(resp)
                                    } else {
                                        let mut err = ErrorResponse::new(Some("not found".into()));
                                        *err.status_mut() = StatusCode::NOT_FOUND;
                                        Err(err)
                                    }
                                };
                                match tokio_tungstenite::accept_hdr_async(stream, callback).await {
                                    Ok(ws) => {
                                        let meta = ConnectionMeta {
                                            transport: TransportKind::Lan,
                                            serial: None,
                                            remote_addr: Some(remote_addr.to_string()),
                                        };
                                        let inbound = into_ws_frame_connection(ws, meta, conn_cancel);
                                        let _ = tx.send(inbound).await;
                                    }
                                    Err(err) => {
                                        debug!(remote = %remote_addr, error = %err, "LAN WS upgrade rejected");
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            warn!(error = %err, "LAN WS accept error");
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{FrameType, RouteHeader};
    use bytes::Bytes;
    use tokio_tungstenite::connect_async;

    #[tokio::test]
    async fn lan_ws_transport_accepts_binary_frames_and_rejects_wrong_path() {
        // Bind ephemeral port first to know the exact address for testing.
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let transport = Box::new(LanWsTransport::new(LanWsConfig {
            listen_addr: format!("127.0.0.1:{port}"),
            ws_path: "/ws".into(),
            enable_udp_discovery: false,
            ..LanWsConfig::default()
        }));

        let (inbound_tx, mut inbound_rx) = mpsc::channel(8);
        let shutdown = CancellationToken::new();
        let handle = tokio::spawn({
            let shutdown = shutdown.clone();
            async move {
                let _ = transport.run(inbound_tx, shutdown).await;
            }
        });

        // Give the listener a brief moment to bind.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Wrong path must be rejected.
        let bad = connect_async(format!("ws://127.0.0.1:{port}/wrong")).await;
        assert!(bad.is_err());

        // Valid path `/ws` upgrades cleanly and transports binary frames bidirectionally.
        let (mut client_ws, _) = connect_async(format!("ws://127.0.0.1:{port}/ws"))
            .await
            .unwrap();
        let mut conn = tokio::time::timeout(Duration::from_secs(2), inbound_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conn.meta.transport, TransportKind::Lan);

        let out = Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "peer1".into(),
                dst: "pc".into(),
                dsts: Vec::new(),
                ch: "lan".into(),
                meta: Default::default(),
                err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"hello-ws"),
        )
        .unwrap();
        client_ws
            .send(Message::Binary(out.encode().unwrap()))
            .await
            .unwrap();

        let received = conn.reader.read_frame().await.unwrap().unwrap();
        assert_eq!(received, out);

        // Send a frame back from server to client.
        let pong = Frame::new(FrameType::Pong);
        conn.writer.write_frame(&pong).await.unwrap();
        let reply_msg = client_ws.next().await.unwrap().unwrap();
        match reply_msg {
            Message::Binary(bytes) => assert_eq!(Frame::decode(&bytes).unwrap(), pong),
            other => panic!("expected Binary WS message, got {other:?}"),
        }

        shutdown.cancel();
        let _ = handle.await;
    }

    #[test]
    fn discovery_beacon_serializes_as_expected() {
        let beacon = DiscoveryBeacon::with_urls(
            9527,
            "DevMac",
            vec!["ws://192.168.50.187:9527/ws".to_string()],
        );
        let json = serde_json::to_string(&beacon).unwrap();
        let parsed: DiscoveryBeacon = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.magic, "connekt");
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.ws_port, 9527);
        assert_eq!(parsed.hub_name, "DevMac");
        assert_eq!(parsed.lan_urls, vec!["ws://192.168.50.187:9527/ws"]);
    }

    #[tokio::test]
    async fn udp_discovery_responds_to_active_probe_with_unicast_beacon() {
        // Pick an ephemeral UDP port to avoid colliding with a live daemon.
        let probe_port = {
            let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            s.local_addr().unwrap().port()
        };
        let shutdown = CancellationToken::new();
        spawn_udp_discovery_broadcaster(
            9527,
            "TestMac".to_string(),
            probe_port,
            Duration::from_secs(60),
            shutdown.clone(),
        );
        tokio::time::sleep(Duration::from_millis(40)).await;

        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let req = serde_json::to_vec(&DiscoveryProbe {
            magic: "connekt".into(),
            kind: "discover".into(),
        })
        .unwrap();
        client
            .send_to(&req, SocketAddr::from(([127, 0, 0, 1], probe_port)))
            .await
            .unwrap();

        let mut buf = [0u8; 1024];
        let (n, _) = tokio::time::timeout(Duration::from_secs(2), client.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let beacon: DiscoveryBeacon = serde_json::from_slice(&buf[..n]).unwrap();
        assert_eq!(beacon.magic, "connekt");
        assert_eq!(beacon.ws_port, 9527);
        assert_eq!(beacon.hub_name, "TestMac");

        shutdown.cancel();
    }
}
