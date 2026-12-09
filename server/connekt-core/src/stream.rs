use crate::error::{ConnektError, ErrorCode, Result};
use crate::hub::HubInner;
use crate::protocol::{Frame, FrameType, RouteHeader, FLAG_IS_ERROR, PEER_PC};
use crate::registry::LinkTx;
use bytes::Bytes;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{mpsc, Mutex, Notify};

/// Default maximum payload bytes per `STREAM_CHUNK` frame (64 KiB) to prevent head-of-line blocking.
pub const DEFAULT_STREAM_CHUNK_SIZE: usize = 64 * 1024;
/// Default bounded per-stream channel capacity (chunks) to keep memory strictly O(1).
pub const DEFAULT_STREAM_BUFFER_CHUNKS: usize = 32;
/// Default maximum concurrent active streams per hub.
pub const DEFAULT_MAX_ACTIVE_STREAMS: usize = 64;

/// Optional lightweight key-value metadata carried once on `STREAM_OPEN`.
pub type StreamMeta = BTreeMap<String, String>;

pub type BoxStreamFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
pub type StreamHandler = Arc<dyn Fn(InboundStream) -> BoxStreamFuture + Send + Sync + 'static>;

#[derive(Debug, Clone)]
pub(crate) enum StreamItem {
    Chunk(Bytes, Option<Arc<str>>),
    Closed(Option<(ErrorCode, String)>),
}

#[derive(Debug, Clone)]
pub(crate) enum StreamRelayItem {
    Chunk(Bytes, Option<Arc<str>>),
    Closed(Option<(ErrorCode, String)>),
}

/// Out-of-band terminal error state for a PC [`InboundStream`].
///
/// Allows the Hub to abort a stalled PC receiver even when its bounded `mpsc::Sender<StreamItem>`
/// is completely full, guaranteeing the consumer always observes an explicit error rather than
/// silently missing chunks or seeing a false EOF.
#[derive(Debug)]
pub(crate) struct InboundAbortState {
    aborted: AtomicBool,
    error: StdMutex<Option<(ErrorCode, String)>>,
    notify: Notify,
}

impl InboundAbortState {
    pub(crate) fn new() -> Self {
        Self {
            aborted: AtomicBool::new(false),
            error: StdMutex::new(None),
            notify: Notify::new(),
        }
    }

    pub(crate) fn abort(&self, code: ErrorCode, message: String) {
        if let Ok(mut guard) = self.error.lock() {
            if guard.is_none() {
                *guard = Some((code, message));
            }
        }
        self.aborted.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub(crate) fn error(&self) -> Option<(ErrorCode, String)> {
        if !self.aborted.load(Ordering::Acquire) {
            return None;
        }
        self.error.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) async fn wait_aborted(&self) -> (ErrorCode, String) {
        loop {
            let notified = self.notify.notified();
            if let Some(err) = self.error() {
                return err;
            }
            notified.await;
        }
    }
}

#[derive(Debug)]
pub(crate) struct OutboundCloseState {
    terminated: AtomicBool,
    error: StdMutex<Option<(ErrorCode, String)>>,
    notify: Notify,
}

impl OutboundCloseState {
    pub(crate) fn new() -> Self {
        Self {
            terminated: AtomicBool::new(false),
            error: StdMutex::new(None),
            notify: Notify::new(),
        }
    }

    pub(crate) fn is_terminated(&self) -> bool {
        self.terminated.load(Ordering::Acquire)
    }

    pub(crate) fn terminate_remote(&self, code: ErrorCode, message: String) {
        if let Ok(mut guard) = self.error.lock() {
            if guard.is_none() {
                *guard = Some((code, message));
            }
        }
        self.terminated.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub(crate) fn mark_local_closed(&self) -> bool {
        let first = !self.terminated.swap(true, Ordering::AcqRel);
        if first {
            self.notify.notify_waiters();
        }
        first
    }

    pub(crate) async fn wait_terminated(&self) -> Option<(ErrorCode, String)> {
        let notified = self.notify.notified();
        if self.is_terminated() {
            return self.error.lock().ok().and_then(|g| g.clone());
        }
        notified.await;
        self.error.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) fn current_error(&self) -> ConnektError {
        if let Ok(guard) = self.error.lock() {
            if let Some((code, message)) = guard.as_ref() {
                return ConnektError::Remote {
                    code: code.clone(),
                    message: message.clone(),
                };
            }
        }
        ConnektError::Closed
    }
}

pub(crate) enum UpstreamOwner {
    LocalPc {
        close_state: Arc<OutboundCloseState>,
    },
    Peer {
        peer_id: String,
        link_id: u64,
        // Pin cancellation to the original session even if the peer reconnects.
        tx: LinkTx,
    },
}

#[derive(Clone)]
pub(crate) enum DownstreamTarget {
    LocalPc {
        local_stream_id: u32,
        tx: mpsc::Sender<StreamItem>,
        abort_state: Arc<InboundAbortState>,
        relay_tx: Option<mpsc::Sender<StreamRelayItem>>,
    },
    Peer {
        peer_id: String,
        link_id: u64,
        downstream_stream_id: u32,
        tx: LinkTx,
        relay_tx: Option<mpsc::Sender<StreamRelayItem>>,
    },
}

impl DownstreamTarget {
    pub(crate) fn dst_key(&self) -> (String, u32) {
        match self {
            Self::LocalPc {
                local_stream_id, ..
            } => (PEER_PC.to_string(), *local_stream_id),
            Self::Peer {
                peer_id,
                downstream_stream_id,
                ..
            } => (peer_id.clone(), *downstream_stream_id),
        }
    }

    pub(crate) fn matches_peer_link(&self, peer_id: &str, link_id: u64) -> bool {
        match self {
            Self::LocalPc { .. } => false,
            Self::Peer {
                peer_id: p,
                link_id: l,
                ..
            } => p == peer_id && *l == link_id,
        }
    }
}

pub(crate) struct StreamRoute {
    pub(crate) file_slot: Option<Box<crate::file::admission::Slot>>,
    pub(crate) channel: String,
    pub(crate) upstream: UpstreamOwner,
    pub(crate) targets: Vec<DownstreamTarget>,
}

/// Central zero-copy multiplexed stream routing table owned by [`HubInner`].
#[derive(Default)]
pub(crate) struct StreamTable {
    /// `(src_id, upstream_stream_id) -> StreamRoute`
    pub(crate) routes: HashMap<(String, u32), StreamRoute>,
    /// `(dst_id, downstream_stream_id) -> (src_id, upstream_stream_id)` for O(1) reject/cancel lookup.
    pub(crate) downstream_index: HashMap<(String, u32), (String, u32)>,
}

/// Outcome of removing a single downstream target from [`StreamTable`].
pub(crate) enum DownstreamRemoveResult {
    /// No downstream target matched `(dst_id, downstream_stream_id)`.
    NotFound,
    /// Target was removed, but at least one other multicast target remains active.
    RemovedRemaining,
    /// Target was the final downstream receiver; the entire upstream route was removed.
    RemovedExhausted(String, u32, StreamRoute),
}

impl StreamTable {
    pub(crate) fn active_count(&self) -> usize {
        self.routes.len()
    }

    pub(crate) fn has_stream_id_for_peer(&self, peer_id: &str, stream_id: u32) -> bool {
        let key = (peer_id.to_string(), stream_id);
        self.routes.contains_key(&key) || self.downstream_index.contains_key(&key)
    }

    pub(crate) fn insert_route(&mut self, src_id: String, upstream_stream_id: u32, route: StreamRoute) {
        for target in &route.targets {
            self.downstream_index
                .insert(target.dst_key(), (src_id.clone(), upstream_stream_id));
        }
        self.routes.insert((src_id, upstream_stream_id), route);
    }

    pub(crate) fn remove_upstream(
        &mut self,
        src_id: &str,
        upstream_stream_id: u32,
    ) -> Option<StreamRoute> {
        let route = self.routes.remove(&(src_id.to_string(), upstream_stream_id))?;
        for target in &route.targets {
            self.downstream_index.remove(&target.dst_key());
        }
        Some(route)
    }

    /// Removes a single downstream receiver and distinguishes `NotFound`, `RemovedRemaining`,
    /// and `RemovedExhausted`.
    pub(crate) fn remove_downstream_checked(
        &mut self,
        dst_id: &str,
        downstream_stream_id: u32,
    ) -> DownstreamRemoveResult {
        let key = (dst_id.to_string(), downstream_stream_id);
        let Some(upstream_key) = self.downstream_index.remove(&key) else {
            return DownstreamRemoveResult::NotFound;
        };
        let should_remove_route = if let Some(route) = self.routes.get_mut(&upstream_key) {
            route.targets.retain(|t| t.dst_key() != key);
            route.targets.is_empty()
        } else {
            false
        };
        if should_remove_route {
            if let Some(route) = self.routes.remove(&upstream_key) {
                return DownstreamRemoveResult::RemovedExhausted(
                    upstream_key.0,
                    upstream_key.1,
                    route,
                );
            }
        }
        DownstreamRemoveResult::RemovedRemaining
    }

    /// Removes a single downstream receiver (e.g. on `reject` / `cancel` / disconnect).
    /// Returns `Some((src_id, upstream_stream_id, route))` ONLY when the last receiver was removed
    /// so the caller can notify upstream to stop sending.
    pub(crate) fn remove_downstream(
        &mut self,
        dst_id: &str,
        downstream_stream_id: u32,
    ) -> Option<(String, u32, StreamRoute)> {
        match self.remove_downstream_checked(dst_id, downstream_stream_id) {
            DownstreamRemoveResult::RemovedExhausted(src, sid, route) => Some((src, sid, route)),
            DownstreamRemoveResult::NotFound | DownstreamRemoveResult::RemovedRemaining => None,
        }
    }

    /// Removes all streams whose upstream or downstream leg was bound to `(peer_id, link_id)`.
    ///
    /// Returns:
    /// - `upstream_removed`: entire routes originated by `peer_id` on `link_id`
    /// - `pruned_downstreams`: `(channel, downstream_stream_id)` legs on `(peer_id, link_id)` that
    ///   were removed so the hub can notify the peer over any surviving failover link
    /// - `downstream_exhausted`: routes that lost their final downstream target
    pub(crate) fn remove_streams_for_link(
        &mut self,
        peer_id: &str,
        link_id: u64,
    ) -> (
        Vec<StreamRoute>,
        Vec<(String, u32)>,
        Vec<(String, u32, StreamRoute)>,
    ) {
        let sender_keys: Vec<(String, u32)> = self
            .routes
            .iter()
            .filter_map(|((src, sid), route)| match &route.upstream {
                UpstreamOwner::Peer {
                    peer_id: p,
                    link_id: l,
                    ..
                } if p == peer_id && *l == link_id => Some((src.clone(), *sid)),
                _ => None,
            })
            .collect();
        let mut upstream_removed = Vec::with_capacity(sender_keys.len());
        for (src, sid) in sender_keys {
            if let Some(route) = self.remove_upstream(&src, sid) {
                upstream_removed.push(route);
            }
        }

        let mut pruned_downstreams: Vec<(String, u32)> = Vec::new();
        let receiver_keys: Vec<(String, u32)> = self
            .downstream_index
            .iter()
            .filter_map(|((dst, dsid), upstream_key)| {
                if dst != peer_id {
                    return None;
                }
                let route = self.routes.get(upstream_key)?;
                let matches = route
                    .targets
                    .iter()
                    .any(|t| t.dst_key() == (dst.clone(), *dsid) && t.matches_peer_link(peer_id, link_id));
                if matches {
                    pruned_downstreams.push((route.channel.clone(), *dsid));
                    Some((dst.clone(), *dsid))
                } else {
                    None
                }
            })
            .collect();

        let mut downstream_exhausted = Vec::new();
        for (dst, dsid) in receiver_keys {
            if let Some(item) = self.remove_downstream(&dst, dsid) {
                downstream_exhausted.push(item);
            }
        }
        (upstream_removed, pruned_downstreams, downstream_exhausted)
    }
}

/// Builds a `STREAM_CHUNK` frame with ZERO JSON header (`header_len == 0`) and zero-copy `Bytes`.
#[inline]
pub(crate) fn build_chunk_frame(stream_id: u32, payload: Bytes) -> Frame {
    Frame {
        version: crate::protocol::PROTOCOL_VERSION,
        frame_type: FrameType::StreamChunk,
        flags: 0,
        req_id: 0,
        stream_id,
        seq: 0,
        header: Bytes::new(),
        payload,
    }
}

/// Builds a `STREAM_CLOSE` frame. Clean EOF has zero JSON header (`header_len == 0`).
pub(crate) fn build_close_frame(
    stream_id: u32,
    channel: &str,
    error: Option<(ErrorCode, String)>,
) -> Frame {
    match error {
        None => Frame::new(FrameType::StreamClose).with_stream_id(stream_id),
        Some((code, msg)) => {
            let hdr = RouteHeader {
                src: String::new(),
                dst: String::new(),
                dsts: Vec::new(),
                ch: channel.to_string(),
                meta: BTreeMap::new(),
                err_code: Some(code),
                err_msg: Some(msg),
            };
            Frame::with_json_header(FrameType::StreamClose, &hdr, Bytes::new())
                .unwrap_or_else(|_| Frame::new(FrameType::StreamClose))
                .with_stream_id(stream_id)
                .with_flags(FLAG_IS_ERROR)
        }
    }
}

/// Sender handle for a unidirectional outbound stream opened from the PC Hub.
///
/// Automatically chunks writes larger than `chunk_size` (default 64 KiB) via zero-copy `Bytes::slice`
/// so concurrent streams and heartbeats are never blocked.
pub struct OutboundStream {
    inner: Arc<HubInner>,
    stream_id: u32,
    channel: String,
    chunk_size: usize,
    write_lock: Mutex<()>,
    close_state: Arc<OutboundCloseState>,
}

impl OutboundStream {
    pub(crate) fn new(
        inner: Arc<HubInner>,
        stream_id: u32,
        channel: String,
        chunk_size: usize,
        close_state: Arc<OutboundCloseState>,
    ) -> Self {
        Self {
            inner,
            stream_id,
            channel,
            write_lock: Mutex::new(()),
            chunk_size: chunk_size.clamp(1024, crate::protocol::DEFAULT_MAX_PAYLOAD_LEN),
            close_state,
        }
    }

    pub fn stream_id(&self) -> u32 {
        self.stream_id
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn is_closed(&self) -> bool {
        self.close_state.is_terminated()
    }

    /// Returns a future that resolves as soon as the stream terminates (either locally closed or
    /// remotely rejected/cancelled/disconnected). Returns `Some((code, msg))` on remote error.
    pub fn watch_closed(
        &self,
    ) -> impl Future<Output = Option<(ErrorCode, String)>> + Send + 'static {
        let state = self.close_state.clone();
        async move { state.wait_terminated().await }
    }

    /// Reliably writes bytes to the stream with full backpressure.
    /// Concurrent calls on this stream never interleave chunks from different writes.
    pub async fn write(&self, data: impl Into<Bytes>) -> Result<()> {
        self.write_counted(data.into()).await.map(|_| ())
    }

    /// Count exactly the chunk frames enqueued by this write, even with a custom chunk size.
    pub(crate) async fn write_counted(&self, bytes: Bytes) -> Result<u64> {
        let _write = self.write_lock.lock().await;
        if self.close_state.is_terminated() {
            return Err(self.close_state.current_error());
        }
        if bytes.is_empty() {
            return Ok(0);
        }

        let mut offset = 0usize;
        while offset < bytes.len() {
            if self.close_state.is_terminated() {
                return Err(self.close_state.current_error());
            }
            let end = (offset + self.chunk_size).min(bytes.len());
            let slice = bytes.slice(offset..end);
            offset = end;

            let delivered = self
                .inner
                .write_pc_stream_chunk(self.stream_id, slice)
                .await?;
            if !delivered {
                return Err(self.close_state.current_error());
            }
        }
        Ok(bytes.len().div_ceil(self.chunk_size) as u64)
    }

    /// Non-blocking write mirroring `post()`: atomically reserves capacity across all active
    /// targets for the entire write before queuing any chunk. Returns `Ok(false)` without sending
    /// partial data if any target link queue lacks capacity, or `Err(...)` if the stream closed.
    pub async fn try_write(&self, data: impl Into<Bytes>) -> Result<bool> {
        if self.close_state.is_terminated() {
            return Err(self.close_state.current_error());
        }
        let bytes = data.into();
        if bytes.is_empty() {
            return Ok(true);
        }

        let Ok(_write) = self.write_lock.try_lock() else {
            return Ok(false);
        };
        let queued = self
            .inner
            .try_write_pc_stream_chunks(self.stream_id, bytes, self.chunk_size)
            .await?;
        if !queued && self.close_state.is_terminated() {
            return Err(self.close_state.current_error());
        }
        Ok(queued)
    }

    /// Cleanly closes the stream, sending EOF (`STREAM_CLOSE`) in order to all receivers.
    ///
    /// Returns an error if clean EOF could not be queued within `slow_consumer_timeout` (in which
    /// case timed-out receivers still receive an ordered terminal error `STREAM_CLOSE` so they
    /// never hang forever).
    pub async fn close(self) -> Result<()> {
        self.finish(None).await
    }

    /// Aborts the stream with an error so receivers fail instead of observing a clean EOF.
    pub async fn abort(self, reason: impl Into<String>) -> Result<()> {
        self.finish(Some((ErrorCode::HandlerError, reason.into())))
            .await
    }

    async fn finish(self, error: Option<(ErrorCode, String)>) -> Result<()> {
        if !self.close_state.mark_local_closed() {
            return Ok(());
        }
        // A timeout on the caller may drop the join handle, but must not cancel the
        // route removal or any of the pending terminal frames.
        let inner = self.inner.clone();
        let id = self.stream_id;
        tokio::spawn(async move { inner.close_pc_outbound_stream(id, error).await })
            .await
            .map_err(|_| ConnektError::Closed)?
    }
}

impl Drop for OutboundStream {
    fn drop(&mut self) {
        if self.close_state.mark_local_closed() {
            let inner = self.inner.clone();
            let stream_id = self.stream_id;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = inner
                        .close_pc_outbound_stream(
                            stream_id,
                            Some((
                                ErrorCode::StreamCancelled,
                                "outbound stream dropped before close".to_string(),
                            )),
                        )
                        .await;
                });
            }
        }
    }
}

/// Receiver handle for an incoming unidirectional stream addressed to the PC Hub.
///
/// Inspect [`InboundStream::meta`] immediately upon arrival; call [`InboundStream::reject`] to
/// decline unwanted streams or [`InboundStream::cancel`] to stop mid-stream. Dropping before EOF
/// automatically sends `STREAM_CANCELLED` upstream so no zombie routes leak.
pub struct InboundStream {
    inner: Arc<HubInner>,
    local_stream_id: u32,
    src: String,
    channel: String,
    meta: StreamMeta,
    rx: mpsc::Receiver<StreamItem>,
    abort_state: Arc<InboundAbortState>,
    finished: bool,
}

impl InboundStream {
    pub(crate) fn new(
        inner: Arc<HubInner>,
        local_stream_id: u32,
        src: String,
        channel: String,
        meta: StreamMeta,
        rx: mpsc::Receiver<StreamItem>,
        abort_state: Arc<InboundAbortState>,
    ) -> Self {
        Self {
            inner,
            local_stream_id,
            src,
            channel,
            meta,
            rx,
            abort_state,
            finished: false,
        }
    }

    pub fn stream_id(&self) -> u32 {
        self.local_stream_id
    }

    pub fn src(&self) -> &str {
        &self.src
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn meta(&self) -> &StreamMeta {
        &self.meta
    }

    /// Receives the next zero-copy `Bytes` chunk.
    ///
    /// Returns `None` on clean EOF, `Some(Ok(chunk))` on data, or `Some(Err(...))` if the sender
    /// aborted/disconnected mid-stream or this consumer timed out.
    pub async fn recv(&mut self) -> Option<Result<Bytes>> {
        self.recv_with_group()
            .await
            .map(|result| result.map(|(bytes, _)| bytes))
    }

    pub(crate) async fn recv_with_group(&mut self) -> Option<Result<(Bytes, Option<Arc<str>>)>> {
        if self.finished {
            return None;
        }
        if let Some((code, message)) = self.abort_state.error() {
            self.finished = true;
            self.rx.close();
            return Some(Err(ConnektError::Remote { code, message }));
        }
        tokio::select! {
            biased;
            (code, message) = self.abort_state.wait_aborted() => {
                self.finished = true;
                self.rx.close();
                Some(Err(ConnektError::Remote { code, message }))
            }
            item = self.rx.recv() => {
                match item {
                    Some(StreamItem::Chunk(bytes, group)) => Some(Ok((bytes,group))),
                    Some(StreamItem::Closed(None)) => {
                        self.finished = true;
                        None
                    }
                    Some(StreamItem::Closed(Some((code, message)))) => {
                        self.finished = true;
                        Some(Err(ConnektError::Remote { code, message }))
                    }
                    None => {
                        self.finished = true;
                        if let Some((code, message)) = self.abort_state.error() {
                            Some(Err(ConnektError::Remote { code, message }))
                        } else {
                            None
                        }
                    }
                }
            }
        }
    }

    /// Rejects this stream (typically right after inspecting [`meta`](Self::meta)).
    /// Drops any in-flight chunks locally and notifies upstream with `STREAM_REJECTED`.
    pub async fn reject(self, reason: impl Into<String>) {
        self.terminate_with_code(ErrorCode::StreamRejected, reason.into())
            .await;
    }

    /// Cancels this stream mid-transfer and notifies upstream with `STREAM_CANCELLED`.
    pub async fn cancel(self, reason: impl Into<String>) {
        self.terminate_with_code(ErrorCode::StreamCancelled, reason.into())
            .await;
    }

    /// Terminates this inbound stream with an explicit protocol [`ErrorCode`] (e.g. `NO_HANDLER`).
    pub async fn terminate_with_code(mut self, code: ErrorCode, reason: impl Into<String>) {
        if !self.finished {
            self.finished = true;
            self.rx.close();
            self.inner
                .cancel_pc_inbound_stream(self.local_stream_id, code, reason.into())
                .await;
        }
    }
}

impl Drop for InboundStream {
    fn drop(&mut self) {
        if !self.finished {
            self.finished = true;
            self.rx.close();
            let inner = self.inner.clone();
            let local_stream_id = self.local_stream_id;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    inner
                        .cancel_pc_inbound_stream(
                            local_stream_id,
                            ErrorCode::StreamCancelled,
                            "inbound stream dropped before EOF".to_string(),
                        )
                        .await;
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::FIXED_HEADER_LEN;

    #[test]
    fn stream_chunk_encodes_with_zero_json_header() {
        let payload = Bytes::from_static(b"raw-video-chunk-1234");
        let frame = build_chunk_frame(42, payload.clone());
        assert_eq!(frame.frame_type, FrameType::StreamChunk);
        assert_eq!(frame.stream_id, 42);
        assert!(frame.header.is_empty());

        let wire = frame.encode().expect("encode chunk");
        // Strictly 19-byte binary header + payload, zero JSON overhead.
        assert_eq!(wire.len(), FIXED_HEADER_LEN + payload.len());

        let decoded = Frame::decode(&wire).expect("decode chunk");
        assert_eq!(decoded.frame_type, FrameType::StreamChunk);
        assert_eq!(decoded.stream_id, 42);
        assert!(decoded.header.is_empty());
        assert_eq!(decoded.payload, payload);
    }

    #[test]
    fn stream_close_eof_has_zero_header_and_error_roundtrips() {
        let eof = build_close_frame(7, "files", None);
        assert!(!eof.is_error());
        assert!(eof.header.is_empty());
        let wire_eof = eof.encode().expect("encode eof");
        assert_eq!(wire_eof.len(), FIXED_HEADER_LEN);

        let rej = build_close_frame(
            7,
            "files",
            Some((ErrorCode::StreamRejected, "unsupported mime".to_string())),
        );
        assert!(rej.is_error());
        let wire_rej = rej.encode().expect("encode reject");
        let dec = Frame::decode(&wire_rej).expect("decode reject");
        assert!(dec.is_error());
        assert_eq!(dec.stream_id, 7);
        let hdr: RouteHeader = dec.parse_header().expect("parse close header");
        assert_eq!(hdr.err_code, Some(ErrorCode::StreamRejected));
        assert_eq!(hdr.err_msg.as_deref(), Some("unsupported mime"));
    }

    #[test]
    fn stream_table_multicast_partial_remove_only_exhausts_on_last_target() {
        let mut table = StreamTable::default();
        let (tx_a, _rx_a) = crate::registry::link_channel(4, 4, 16 * 1024, 8);
        let (tx_b, _rx_b) = crate::registry::link_channel(4, 4, 16 * 1024, 8);

        table.insert_route(
            PEER_PC.to_string(),
            10,
            StreamRoute {
                file_slot: None,
                channel: "files".to_string(),
                upstream: UpstreamOwner::LocalPc {
                    close_state: Arc::new(OutboundCloseState::new()),
                },
                targets: vec![
                    DownstreamTarget::Peer {
                        peer_id: "peerA".to_string(),
                        link_id: 1,
                        downstream_stream_id: 102,
                        tx: tx_a,
                        relay_tx: None,
                    },
                    DownstreamTarget::Peer {
                        peer_id: "peerB".to_string(),
                        link_id: 2,
                        downstream_stream_id: 104,
                        tx: tx_b,
                        relay_tx: None,
                    },
                ],
            },
        );
        assert_eq!(table.active_count(), 1);
        assert_eq!(table.downstream_index.len(), 2);

        // Removing peerA must leave the route alive for peerB.
        assert!(table.remove_downstream("peerA", 102).is_none());
        assert_eq!(table.active_count(), 1);
        assert_eq!(table.downstream_index.len(), 1);

        // Removing peerB exhausts the route and notifies upstream.
        let exhausted = table.remove_downstream("peerB", 104);
        assert!(exhausted.is_some());
        assert_eq!(table.active_count(), 0);
        assert_eq!(table.downstream_index.len(), 0);
    }
}
