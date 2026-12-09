use crate::error::{ConnektError, Result};
use crate::protocol::{AppHeader, Frame, TransportKind, DEFAULT_MAX_PAYLOAD_LEN};
use crate::transport::net::{
    bound_lan_ws_urls, discover_lan_interfaces, local_lan_broadcast_addrs, local_lan_ws_urls,
};
use crate::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection, Transport};
use async_trait::async_trait;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_hub_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pairing_methods: Vec<String>,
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
            pairing_hub_id: None,
            pairing_methods: Vec::new(),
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
///    subnet broadcast address (e.g. `192.168.1.255:<port>`) as well as `255.255.255.255:<port>`.
/// 2. Listens on `0.0.0.0:<discovery_port>` for active [`DiscoveryProbe`] packets from newly
///    launched mobile clients and immediately replies via unicast for sub-50ms discovery.
pub fn spawn_udp_discovery_broadcaster(
    ws_port: u16,
    hub_name: String,
    discovery_port: u16,
    interval: Duration,
    shutdown: CancellationToken,
) {
    spawn_udp_discovery_for_listener(
        ([0, 0, 0, 0], ws_port).into(),
        DEFAULT_LAN_WS_PATH.to_owned(),
        hub_name,
        discovery_port,
        interval,
        shutdown,
    );
}

/// Runs IPv4 discovery on the interface used by the WebSocket listener.
pub fn spawn_udp_discovery_for_listener(
    listener: SocketAddr,
    path: String,
    hub_name: String,
    discovery_port: u16,
    interval: Duration,
    shutdown: CancellationToken,
) {
    spawn_udp_discovery_for_app(
        listener,
        path,
        hub_name,
        discovery_port,
        interval,
        shutdown,
        "",
    );
}

// Broadcast probes must reach every Hub, not just the process that bound first.
fn bind_discovery_socket(addr: SocketAddr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(target_vendor = "apple")]
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    UdpSocket::from_std(socket.into())
}

/// Broadcast and answer discovery probes only for the requested product.
pub fn spawn_udp_discovery_for_app(
    listener: SocketAddr,
    path: String,
    hub_name: String,
    discovery_port: u16,
    interval: Duration,
    shutdown: CancellationToken,
    app_id: &str,
) {
    spawn_discovery(
        listener,
        path,
        hub_name,
        discovery_port,
        interval,
        shutdown,
        app_id,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_discovery(
    listener: SocketAddr,
    path: String,
    hub_name: String,
    discovery_port: u16,
    interval: Duration,
    shutdown: CancellationToken,
    app_id: &str,
    pairing: Option<Arc<crate::pairing::Pairing>>,
) {
    let app_id = app_id.trim().to_owned();
    let SocketAddr::V4(addr) = listener else {
        return;
    };
    let ip = *addr.ip();
    if ip.is_loopback() {
        return;
    }
    let ws_port = addr.port();
    let notify = pairing.as_ref().map(|p| p.discovery_notify());
    tokio::spawn(async move {
        let beacon = || {
            let urls = if pairing.is_some() {
                crate::pairing::secure_urls(listener)
            } else {
                bound_lan_ws_urls(listener, &path)
            };
            let mut beacon = DiscoveryBeacon::with_urls(ws_port, hub_name.clone(), urls);
            if let Some(p) = &pairing {
                beacon.pairing_hub_id = Some(p.id.clone());
                beacon.pairing_methods = p.active_wireless_methods();
            }
            AppHeader::new(&app_id, beacon)
        };
        let broadcasts = || {
            if ip.is_unspecified() {
                local_lan_broadcast_addrs()
            } else {
                discover_lan_interfaces()
                    .into_iter()
                    .filter(|iface| iface.ip == ip)
                    .filter_map(|iface| iface.broadcast)
                    .collect()
            }
        };
        let bind_addr: SocketAddr = (ip, discovery_port).into();
        let (socket, listening_probes) = match bind_discovery_socket(bind_addr) {
            Ok(s) => (s, true),
            Err(err) => {
                debug!(
                    port = discovery_port,
                    error = %err,
                    "UDP discovery port busy; falling back to broadcast-only ephemeral socket"
                );
                match UdpSocket::bind((ip, 0)).await {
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

        info!(
            discovery_port,
            ws_port,
            listening_probes,
            "LAN UDP discovery broadcaster started"
        );

        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut recv_buf = [0u8; 1024];
        let mut payload = Vec::new();
        let mut cached_urls: Vec<String> = Vec::new();

        async fn send_broadcast(
            socket: &UdpSocket,
            bytes: &[u8],
            broadcasts: &[std::net::Ipv4Addr],
            discovery_port: u16,
        ) {
            for &brd_ip in broadcasts {
                let target: SocketAddr = (brd_ip, discovery_port).into();
                if let Err(err) = socket.send_to(bytes, target).await {
                    debug!(target = %target, error = %err, "directed UDP discovery send failed");
                }
            }
            let global_target: SocketAddr = ([255, 255, 255, 255], discovery_port).into();
            if let Err(err) = socket.send_to(bytes, global_target).await {
                debug!(target = %global_target, error = %err, "global UDP discovery send failed");
            }
        }

        loop {
            let wait_notify = async {
                match &notify {
                    Some(n) => n.notified().await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    let built = beacon();
                    cached_urls = built.header.lan_urls.clone();
                    payload.clear();
                    if serde_json::to_writer(&mut payload, &built).is_err() {
                        payload.clear();
                        continue;
                    }
                    let addrs = broadcasts();
                    send_broadcast(&socket, &payload, &addrs, discovery_port).await;
                }
                _ = wait_notify => {
                    let built = beacon();
                    cached_urls = built.header.lan_urls.clone();
                    payload.clear();
                    if serde_json::to_writer(&mut payload, &built).is_err() {
                        payload.clear();
                        continue;
                    }
                    let addrs = broadcasts();
                    send_broadcast(&socket, &payload, &addrs, discovery_port).await;
                }
                recv_res = socket.recv_from(&mut recv_buf), if listening_probes && !payload.is_empty() => {
                    if let Ok((len, src_addr)) = recv_res {
                        if let Ok(probe) = serde_json::from_slice::<AppHeader<DiscoveryProbe>>(&recv_buf[..len]) {
                            if probe.header.is_valid() && probe.app_id.trim() == app_id {
                                // Refresh active pairing_methods on the cached address list without
                                // re-enumerating network interfaces on every unicast probe.
                                if let Some(p) = &pairing {
                                    let mut fresh = DiscoveryBeacon::with_urls(
                                        ws_port,
                                        hub_name.clone(),
                                        cached_urls.clone(),
                                    );
                                    fresh.pairing_hub_id = Some(p.id.clone());
                                    fresh.pairing_methods = p.active_wireless_methods();
                                    let mut reply = Vec::with_capacity(payload.len() + 32);
                                    if serde_json::to_writer(&mut reply, &AppHeader::new(&app_id, fresh)).is_ok() {
                                        let _ = socket.send_to(&reply, src_addr).await;
                                    }
                                } else {
                                    let _ = socket.send_to(&payload, src_addr).await;
                                }
                                debug!(peer = %src_addr, "replied unicast to LAN discovery probe");
                            }
                        }
                    }
                }
            }
        }
    });
}

/// `FrameReader` backed by the read half of a `tokio_tungstenite` WebSocket stream.
pub struct WsFrameReader<S = TcpStream> {
    stream: SplitStream<WebSocketStream<S>>,
    max_payload_len: usize,
}

#[async_trait]
impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static> FrameReader
    for WsFrameReader<S>
{
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Binary(data))) => {
                    return Ok(Some(Frame::decode_bytes_with_limit(
                        data,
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
pub struct WsFrameWriter<S = TcpStream> {
    sink: SplitSink<WebSocketStream<S>, Message>,
}

#[async_trait]
impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static> FrameWriter
    for WsFrameWriter<S>
{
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
pub fn into_ws_frame_connection<
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
>(
    ws: WebSocketStream<S>,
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

/// LAN WebSocket support for Rust apps embedding the Hub.
pub struct LanWsTransport {
    local_only: bool,
    app_id: String,
    config: LanWsConfig,
    fixed_listener: bool,
    listener: Option<TcpListener>,
}

impl LanWsTransport {
    pub fn new(config: LanWsConfig) -> Self {
        Self {
            config,
            app_id: String::new(),
            local_only: false,
            fixed_listener: false,
            listener: None,
        }
    }

    /// Keep a specified address, including the legacy default, for a named Hub.
    pub fn with_fixed_listener(config: LanWsConfig) -> Self {
        Self {
            fixed_listener: true,
            ..Self::new(config)
        }
    }
}

impl Default for LanWsTransport {
    fn default() -> Self {
        Self::new(LanWsConfig::default())
    }
}

#[async_trait]
impl Transport for LanWsTransport {
    fn restrict_unpaired_lan(&mut self, allow_unpaired: bool) {
        self.local_only = !allow_unpaired;
        if !allow_unpaired {
            self.config.enable_udp_discovery = false;
        }
    }
    fn kind(&self) -> Option<TransportKind> {
        Some(TransportKind::Lan)
    }

    fn configure_app(&mut self, app_id: &str) {
        self.app_id = app_id.trim().to_owned();
        if !self.fixed_listener
            && !self.app_id.is_empty()
            && self.config.listen_addr == "0.0.0.0:9527"
        {
            self.config.listen_addr = "0.0.0.0:0".into();
        }
    }

    fn name(&self) -> &str {
        "lan_ws"
    }

    async fn prepare(&mut self) -> Result<Option<(SocketAddr, String)>> {
        if self.listener.is_none() {
            self.listener = Some(TcpListener::bind(&self.config.listen_addr).await?);
        }
        let address = self.listener.as_ref().unwrap().local_addr()?;
        Ok(Some((address, self.config.ws_path.clone())))
    }

    async fn run(
        mut self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> Result<()> {
        let listener = match self.listener.take() {
            Some(listener) => listener,
            None => TcpListener::bind(&self.config.listen_addr).await?,
        };
        let bound_addr = listener.local_addr()?;
        info!(
            addr = %bound_addr,
            path = %self.config.ws_path,
            "LAN WebSocket transport listening"
        );

        if self.config.enable_udp_discovery {
            spawn_udp_discovery_for_app(
                bound_addr,
                self.config.ws_path.clone(),
                self.config.hub_name.clone(),
                self.config.discovery_port,
                self.config.discovery_interval,
                shutdown.clone(),
                &self.app_id,
            );
        }

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, remote_addr)) => {
                            if self.local_only && !remote_addr.ip().to_canonical().is_loopback() { continue; }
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
                                            adb_pairing: false,
                                            wired_usb: false,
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
            vec!["ws://192.168.1.10:9527/ws".to_string()],
        );
        let json = serde_json::to_string(&beacon).unwrap();
        let parsed: DiscoveryBeacon = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.magic, "connekt");
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.ws_port, 9527);
        assert_eq!(parsed.hub_name, "DevMac");
        assert_eq!(parsed.lan_urls, vec!["ws://192.168.1.10:9527/ws"]);
    }

    #[test]
    fn named_hub_only_autoselects_default_listeners() {
        let mut auto = LanWsTransport::default();
        auto.configure_app("alpha");
        assert_eq!(auto.config.listen_addr, "0.0.0.0:0");
        let mut fixed = LanWsTransport::with_fixed_listener(LanWsConfig::default());
        fixed.configure_app("alpha");
        assert_eq!(fixed.config.listen_addr, "0.0.0.0:9527");
    }

    #[tokio::test]
    async fn discovery_port_can_be_shared_by_multiple_hubs() {
        let first = bind_discovery_socket(([0, 0, 0, 0], 0).into()).unwrap();
        let addr = first.local_addr().unwrap();
        let second = bind_discovery_socket(addr).unwrap();
        assert_eq!(second.local_addr().unwrap(), addr);
    }

    #[tokio::test]
    async fn named_discovery_only_answers_matching_probes() {
        let discovery_port = UdpSocket::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let shutdown = CancellationToken::new();
        spawn_udp_discovery_for_app(
            ([0, 0, 0, 0], 45219).into(),
            "/ws".into(),
            "Test".into(),
            discovery_port,
            Duration::from_secs(60),
            shutdown.clone(),
            " alpha ",
        );
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target: SocketAddr = ([127, 0, 0, 1], discovery_port).into();
        let probe = |id| {
            AppHeader::new(
                id,
                DiscoveryProbe {
                    magic: "connekt".into(),
                    kind: "discover".into(),
                },
            )
        };
        let mut buf = [0u8; 2048];
        // Use a successful probe as a readiness barrier for the background task.
        let count = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let req = serde_json::to_vec(&probe("alpha")).unwrap();
                client.send_to(&req, target).await.unwrap();
                if let Ok(Ok((size, _))) =
                    tokio::time::timeout(Duration::from_millis(100), client.recv_from(&mut buf))
                        .await
                {
                    break size;
                }
            }
        })
        .await
        .unwrap();
        let beacon: AppHeader<DiscoveryBeacon> = serde_json::from_slice(&buf[..count]).unwrap();
        assert_eq!(beacon.app_id, "alpha");
        assert_eq!(beacon.header.ws_port, 45219);
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        for id in ["", "Alpha", "other"] {
            let req = serde_json::to_vec(&probe(id)).unwrap();
            other.send_to(&req, target).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), other.recv_from(&mut buf))
                .await
                .is_err()
        );
        shutdown.cancel();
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
