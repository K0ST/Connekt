use crate::error::{AdbcomError, ErrorCode, Result};
use crate::protocol::{
    Frame, FrameType, HelloAckHeader, HelloHeader, PeerInfo, PeerListHeader, RouteHeader,
    TransportKind, FLAG_IS_ERROR, PEER_BROADCAST, PEER_PC,
};
use crate::registry::{now_ms, PeerRegistry, RegisterOutcome, UnregisterOutcome};
use crate::transport::{
    AdbConfig, AdbTransport, InboundConnection, LanWsConfig, LanWsTransport, Transport,
};
use bytes::Bytes;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const HUB_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Configuration for [`AdbcomHub`].
#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Maximum time allowed for a newly accepted connection to send its `HELLO` frame.
    pub handshake_timeout: Duration,
    /// Heartbeat interval advertised to clients in `HELLO_ACK`.
    pub heartbeat_interval: Duration,
    /// Idle timeout after which a silent connection is closed.
    pub idle_timeout: Duration,
    /// Timeout for forwarded `Peer -> Peer` requests before cleaning up pending entries.
    pub forward_request_timeout: Duration,
    /// Capacity of per-link outbound frame queue.
    pub outbound_queue_capacity: usize,
    /// Capacity of the [`HubEvent`] broadcast channel.
    pub event_channel_capacity: usize,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(5),
            heartbeat_interval: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            forward_request_timeout: Duration::from_secs(30),
            outbound_queue_capacity: 256,
            event_channel_capacity: 512,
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
}

/// Zero-allocation routing destination(s) for unidirectional [`AdbcomHub::send`].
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

/// Converts a single target or a collection of targets into [`Targets`] for [`AdbcomHub::send`].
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

/// Payload-free routing telemetry event emitted whenever a frame flows through [`AdbcomHub`].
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

/// Real-time events emitted by [`AdbcomHub`] (consumed by Rust callers and the Control API).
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

struct HubInner {
    config: HubConfig,
    started_at: Instant,
    transport_names: Vec<String>,
    registry: RwLock<PeerRegistry>,
    events_tx: broadcast::Sender<HubEvent>,
    message_handlers: RwLock<HashMap<String, Vec<MessageHandler>>>,
    request_handlers: RwLock<HashMap<String, RequestHandler>>,
    fallback_request_handler: RwLock<Option<RequestHandler>>,
    pc_pending: Mutex<HashMap<u32, PcPending>>,
    forward_pending: Mutex<HashMap<u32, ForwardPending>>,
    next_req_id: AtomicU32,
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
            if tx.try_send(frame.clone()).is_err() {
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
            return Err(AdbcomError::PeerOffline(peer_id.to_string()));
        };
        tx.send(frame)
            .await
            .map_err(|_| AdbcomError::PeerOffline(peer_id.to_string()))?;
        Ok(transport)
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
                .send(Err(AdbcomError::PeerOffline(offline_peer_id.to_string())));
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
}

/// Builder for configuring and starting an [`AdbcomHub`].
pub struct AdbcomHubBuilder {
    config: HubConfig,
    transports: Vec<Box<dyn Transport>>,
}

impl Default for AdbcomHubBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl AdbcomHubBuilder {
    pub fn new() -> Self {
        Self {
            config: HubConfig::default(),
            transports: Vec::new(),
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

    /// Convenience helper to enable the standalone [`LanWsTransport`].
    pub fn with_lan_ws(self, config: LanWsConfig) -> Self {
        self.with_transport(LanWsTransport::new(config))
    }

    /// Starts the hub and all registered transports.
    pub async fn start(self) -> Result<AdbcomHub> {
        let (events_tx, _) = broadcast::channel(self.config.event_channel_capacity);
        let shutdown = CancellationToken::new();
        let transport_names: Vec<String> =
            self.transports.iter().map(|t| t.name().to_string()).collect();

        let inner = Arc::new(HubInner {
            config: self.config,
            started_at: Instant::now(),
            transport_names,
            registry: RwLock::new(PeerRegistry::new()),
            events_tx,
            message_handlers: RwLock::new(HashMap::new()),
            request_handlers: RwLock::new(HashMap::new()),
            fallback_request_handler: RwLock::new(None),
            pc_pending: Mutex::new(HashMap::new()),
            forward_pending: Mutex::new(HashMap::new()),
            next_req_id: AtomicU32::new(1),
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

        Ok(AdbcomHub { inner, inbound_tx })
    }
}

/// Central PC Hub managing transports, online peers, bidirectional messages, and peer-to-peer routing.
#[derive(Clone)]
pub struct AdbcomHub {
    inner: Arc<HubInner>,
    inbound_tx: mpsc::Sender<InboundConnection>,
}

impl AdbcomHub {
    pub fn builder() -> AdbcomHubBuilder {
        AdbcomHubBuilder::new()
    }

    /// Manually injects an [`InboundConnection`] into the hub (useful for tests or custom adapters).
    pub async fn accept_connection(&self, conn: InboundConnection) -> Result<()> {
        self.inbound_tx
            .send(conn)
            .await
            .map_err(|_| AdbcomError::Closed)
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

    /// Returns the hub uptime in milliseconds since [`AdbcomHubBuilder::start`].
    pub fn uptime_ms(&self) -> u64 {
        self.inner.started_at.elapsed().as_millis() as u64
    }

    /// Returns the names of transports registered on this hub.
    pub fn transport_names(&self) -> &[String] {
        &self.inner.transport_names
    }

    /// Returns `true` if [`AdbcomHub::shutdown`] has been triggered.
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
            return Err(AdbcomError::InvalidArgument(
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
            return Err(AdbcomError::InvalidArgument(format!(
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
            Ok(Err(_)) => Err(AdbcomError::Closed),
            Err(_) => {
                self.inner.pc_pending.lock().await.remove(&req_id);
                Err(AdbcomError::Timeout(timeout))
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

/// Channel-scoped facade returned by [`AdbcomHub::channel`].
#[derive(Clone)]
pub struct ChannelHandle {
    hub: AdbcomHub,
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

    // Send HELLO_ACK before entering the concurrent session loop.
    let ack = HelloAckHeader {
        hub_id: PEER_PC.to_string(),
        hub_version: HUB_VERSION.to_string(),
        accepted_peer_id: peer_id.clone(),
        heartbeat_interval_ms: inner.config.heartbeat_interval.as_millis() as u64,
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

    // Spawn dedicated writer task for this link.
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(inner.config.outbound_queue_capacity);
    let link_cancel = inner.shutdown.child_token();
    let writer_cancel = link_cancel.clone();
    let transport_disconnect = conn.disconnect.clone();
    let mut writer = conn.writer;

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = writer_cancel.cancelled() => break,
                _ = transport_disconnect.cancelled() => break,
                maybe_frame = out_rx.recv() => {
                    let Some(frame) = maybe_frame else { break; };
                    if let Err(err) = writer.write_frame(&frame).await {
                        debug!(error = %err, "frame write failed; closing link writer");
                        break;
                    }
                }
            }
        }
        let _ = writer.close().await;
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

        handle_inbound_frame(&inner, &peer_id, &transport_kind, &out_tx, next_frame).await;
    }

    // 3. Cleanup link & update registry.
    link_cancel.cancel();
    drop(out_tx);
    let _ = writer_task.await;

    let unregister_outcome = inner
        .registry
        .write()
        .await
        .unregister_link(&peer_id, &transport_kind, link_id);

    match unregister_outcome {
        UnregisterOutcome::Noop => {}
        UnregisterOutcome::Updated(info) => {
            info!(
                peer_id = %info.peer_id,
                active = %info.active_transport.as_str(),
                "peer link closed; failed over to remaining transport"
            );
            let _ = inner.events_tx.send(HubEvent::PeerUpdated(info));
            inner.broadcast_peer_list().await;
        }
        UnregisterOutcome::Offline { peer_id } => {
            info!(peer_id = %peer_id, "peer offline");
            inner.fail_pending_for_peer(&peer_id).await;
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
    transport_kind: &TransportKind,
    link_tx: &mpsc::Sender<Frame>,
    frame: Frame,
) {
    match frame.frame_type {
        FrameType::Ping => {
            let pong = Frame {
                frame_type: FrameType::Pong,
                ..frame
            };
            let _ = link_tx.try_send(pong);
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
                    let _ = inner.send_frame_to_peer(&route.dst, fwd).await;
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
                let hub_req_id = inner.alloc_req_id();
                let fwd_frame =
                    match Frame::with_json_header(FrameType::Req, &route, frame.payload) {
                        Ok(f) => f.with_req_id(hub_req_id),
                        Err(_) => return,
                    };

                inner.forward_pending.lock().await.insert(
                    hub_req_id,
                    ForwardPending {
                        orig_src: src_peer_id.to_string(),
                        dst_peer_id: route.dst.clone(),
                        orig_req_id,
                        channel: route.ch.clone(),
                    },
                );

                if let Err(_) = inner.send_frame_to_peer(&route.dst, fwd_frame).await {
                    inner.forward_pending.lock().await.remove(&hub_req_id);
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

                // Spawn bounded timeout cleanup for forwarded requests so abandoned entries never leak.
                let cleanup_inner = inner.clone();
                let timeout = inner.config.forward_request_timeout;
                tokio::spawn(async move {
                    tokio::time::sleep(timeout).await;
                    if let Some(pending) =
                        cleanup_inner.forward_pending.lock().await.remove(&hub_req_id)
                    {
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
            if let Some(pending) = inner.pc_pending.lock().await.remove(&req_id) {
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
                    Err(AdbcomError::Remote {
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
            if let Some(pending) = inner.forward_pending.lock().await.remove(&req_id) {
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
                    let _ = inner.send_frame_to_peer(&pending.orig_src, fwd_frame).await;
                }
            }
        }
        other => {
            debug!(peer_id = %src_peer_id, frame_type = ?other, "ignoring unsupported frame type");
        }
    }
}
