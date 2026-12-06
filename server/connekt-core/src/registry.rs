use crate::protocol::{Frame, FrameType, HelloHeader, PeerInfo, TransportKind};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default maximum payload bytes for `DATA`/`REQ`/`RESP` frames to use the high-priority lane.
pub const DEFAULT_PRIORITY_PAYLOAD_THRESHOLD: usize = 16 * 1024;
/// Default capacity of the per-link bulk outbound lane (`STREAM_*` and large frames).
pub const DEFAULT_BULK_QUEUE_CAPACITY: usize = 32;
/// Default maximum queued bytes in the per-link bulk lane (4 MiB) to prevent unbounded RAM growth
/// from large frames (e.g. 32 x 16 MiB = 512 MiB) on slow connections.
pub const DEFAULT_BULK_QUEUE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum consecutive high-priority frames sent before yielding 1 slot to waiting bulk traffic.
pub const DEFAULT_HIGH_PRIORITY_BURST_LIMIT: usize = 8;

/// Computes the byte-budget cost (in KiB, at least 1, clamped to `max_kb`) for a queued bulk frame.
#[inline]
fn bulk_cost_kb(frame_bytes: usize, max_kb: u32) -> u32 {
    let kb = frame_bytes.div_ceil(1024).max(1);
    kb.min(max_kb as usize) as u32
}

#[inline]
fn frame_wire_bytes(frame: &Frame) -> usize {
    frame.payload.len().saturating_add(frame.header.len())
}

/// Returns `true` when `frame` should be routed through the high-priority express lane.
///
/// Stream frames (`STREAM_OPEN`, `STREAM_CHUNK`, downstream `STREAM_CLOSE`) always use the bulk lane
/// so that open, chunks, and EOF remain strictly ordered. Control frames (`PING`, `PONG`,
/// `PEER_LIST`) and small `DATA`/`REQ`/`RESP` frames use the high-priority lane so large transfers
/// never delay or drop small time-sensitive messages.
#[inline]
pub fn is_high_priority_frame(frame: &Frame, payload_threshold: usize) -> bool {
    match frame.frame_type {
        FrameType::Hello
        | FrameType::HelloAck
        | FrameType::Ping
        | FrameType::Pong
        | FrameType::PeerList
        | FrameType::Ack => true,
        FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => false,
        FrameType::Data | FrameType::Req | FrameType::Resp => {
            frame.payload.len() <= payload_threshold
        }
    }
}

/// Atomic multi-frame reservation on a link's bulk lane (holds both channel slots and byte permits).
///
/// Dropping without calling [`BulkReservation::commit`] releases all reserved slots and byte budget
/// cleanly without sending any frame, enabling all-or-nothing non-blocking multicast writes.
pub struct BulkReservation<'a> {
    slots: Vec<mpsc::Permit<'a, (Frame, OwnedSemaphorePermit)>>,
    byte_permits: Vec<OwnedSemaphorePermit>,
}

impl<'a> BulkReservation<'a> {
    /// Commits all reserved frames atomically. Caller must pass `frames.len() == reserved_count`.
    pub fn commit(self, frames: Vec<Frame>) {
        debug_assert_eq!(self.slots.len(), frames.len());
        debug_assert_eq!(self.byte_permits.len(), frames.len());
        for ((slot, permit), frame) in self
            .slots
            .into_iter()
            .zip(self.byte_permits.into_iter())
            .zip(frames.into_iter())
        {
            slot.send((frame, permit));
        }
    }
}

/// Dual-lane outbound sender for one physical transport link.
///
/// Isolates latency-sensitive control/RPC/small-message traffic (`high`) from bulk streams and
/// large blobs (`bulk`). Paired with [`LinkRx`], which drains with burst-capped priority so small
/// messages jump ahead immediately while bulk transfers are guaranteed against starvation.
/// The bulk lane is bounded by both frame count and total queued bytes.
#[derive(Clone)]
pub struct LinkTx {
    high: mpsc::Sender<Frame>,
    bulk: mpsc::Sender<(Frame, OwnedSemaphorePermit)>,
    bulk_bytes_sem: Arc<Semaphore>,
    bulk_max_kb: u32,
    priority_payload_threshold: usize,
}

impl LinkTx {
    /// Routes `frame` automatically to the high or bulk lane based on frame type and payload size.
    pub async fn send(&self, frame: Frame) -> Result<(), mpsc::error::SendError<Frame>> {
        if is_high_priority_frame(&frame, self.priority_payload_threshold) {
            self.high.send(frame).await
        } else {
            self.send_bulk(frame).await
        }
    }

    /// Non-blocking send routed automatically to the high or bulk lane.
    pub fn try_send(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        if is_high_priority_frame(&frame, self.priority_payload_threshold) {
            self.high.try_send(frame)
        } else {
            self.try_send_bulk(frame)
        }
    }

    /// Explicitly queues `frame` on the high-priority express lane (e.g. heartbeats, upstream cancel).
    pub async fn send_high(&self, frame: Frame) -> Result<(), mpsc::error::SendError<Frame>> {
        self.high.send(frame).await
    }

    /// Explicitly queues `frame` non-blockingly on the high-priority express lane.
    pub fn try_send_high(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        self.high.try_send(frame)
    }

    /// Explicitly queues `frame` on the bulk lane (preserves strict FIFO ordering for streams).
    pub async fn send_bulk(&self, frame: Frame) -> Result<(), mpsc::error::SendError<Frame>> {
        if self.bulk.is_closed() {
            return Err(mpsc::error::SendError(frame));
        }
        let cost = bulk_cost_kb(frame_wire_bytes(&frame), self.bulk_max_kb);
        let permit = match self.bulk_bytes_sem.clone().acquire_many_owned(cost).await {
            Ok(p) => p,
            Err(_) => return Err(mpsc::error::SendError(frame)),
        };
        self.bulk
            .send((frame, permit))
            .await
            .map_err(|err| mpsc::error::SendError(err.0 .0))
    }

    /// Explicitly queues `frame` non-blockingly on the bulk lane.
    pub fn try_send_bulk(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        let slot = match self.bulk.try_reserve() {
            Ok(s) => s,
            Err(mpsc::error::TrySendError::Full(())) => {
                return Err(mpsc::error::TrySendError::Full(frame));
            }
            Err(mpsc::error::TrySendError::Closed(())) => {
                return Err(mpsc::error::TrySendError::Closed(frame));
            }
        };
        let cost = bulk_cost_kb(frame_wire_bytes(&frame), self.bulk_max_kb);
        let Ok(byte_permit) = self.bulk_bytes_sem.clone().try_acquire_many_owned(cost) else {
            return Err(mpsc::error::TrySendError::Full(frame));
        };
        slot.send((frame, byte_permit));
        Ok(())
    }

    /// Atomically reserves channel slots and byte permits for a batch of bulk frames without
    /// enqueuing anything yet. Returns `Err(Full(()))` or `Err(Closed(()))` if capacity is
    /// insufficient, releasing any partial reservations automatically.
    pub fn try_reserve_bulk_batch(
        &self,
        frame_sizes: &[usize],
    ) -> Result<BulkReservation<'_>, mpsc::error::TrySendError<()>> {
        let mut slots = Vec::with_capacity(frame_sizes.len());
        let mut byte_permits = Vec::with_capacity(frame_sizes.len());
        for &size in frame_sizes {
            let slot = self.bulk.try_reserve()?;
            let cost = bulk_cost_kb(size, self.bulk_max_kb);
            let Ok(permit) = self.bulk_bytes_sem.clone().try_acquire_many_owned(cost) else {
                return Err(mpsc::error::TrySendError::Full(()));
            };
            slots.push(slot);
            byte_permits.push(permit);
        }
        Ok(BulkReservation {
            slots,
            byte_permits,
        })
    }
}

/// Starvation-free weighted priority receiver paired with [`LinkTx`].
pub struct LinkRx {
    high: mpsc::Receiver<Frame>,
    bulk: mpsc::Receiver<(Frame, OwnedSemaphorePermit)>,
    burst_limit: usize,
    high_streak: usize,
    high_closed: bool,
    bulk_closed: bool,
}

impl LinkRx {
    /// Receives the next frame to write to the underlying transport.
    ///
    /// Always prefers `high` when available, except after `burst_limit` consecutive high-priority
    /// frames when `bulk` also has a frame waiting, yielding one slot to guarantee forward progress
    /// for large file transfers even under continuous small-message floods.
    pub async fn recv(&mut self) -> Option<Frame> {
        // 1. Anti-starvation check: yield 1 slot to bulk after `burst_limit` consecutive high frames.
        if self.burst_limit > 0 && self.high_streak >= self.burst_limit && !self.bulk_closed {
            match self.bulk.try_recv() {
                Ok((frame, _permit)) => {
                    self.high_streak = 0;
                    return Some(frame);
                }
                Err(mpsc::error::TryRecvError::Empty) => {
                    self.high_streak = 0;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.bulk_closed = true;
                    self.high_streak = 0;
                }
            }
        }

        // 2. Express fast path: drain high-priority lane immediately when non-empty.
        if !self.high_closed {
            match self.high.try_recv() {
                Ok(frame) => {
                    self.high_streak += 1;
                    return Some(frame);
                }
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.high_closed = true;
                }
            }
        }

        // 3. Bulk fast path: if high is empty, serve bulk immediately without parking.
        if !self.bulk_closed {
            match self.bulk.try_recv() {
                Ok((frame, _permit)) => {
                    self.high_streak = 0;
                    return Some(frame);
                }
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.bulk_closed = true;
                }
            }
        }

        // 4. Both lanes empty: asynchronously wait with bias toward `high`.
        loop {
            if self.high_closed && self.bulk_closed {
                return None;
            }
            tokio::select! {
                biased;
                maybe_high = self.high.recv(), if !self.high_closed => {
                    match maybe_high {
                        Some(frame) => {
                            self.high_streak += 1;
                            return Some(frame);
                        }
                        None => {
                            self.high_closed = true;
                        }
                    }
                }
                maybe_bulk = self.bulk.recv(), if !self.bulk_closed => {
                    match maybe_bulk {
                        Some((frame, _permit)) => {
                            self.high_streak = 0;
                            return Some(frame);
                        }
                        None => {
                            self.bulk_closed = true;
                        }
                    }
                }
            }
        }
    }

    /// Receives only from the high-priority lane (used when the bulk replay window is full so
    /// small urgent messages/control frames can still make progress).
    pub async fn recv_high_only(&mut self) -> Option<Frame> {
        if self.high_closed {
            return None;
        }
        match self.high.recv().await {
            Some(frame) => {
                self.high_streak += 1;
                Some(frame)
            }
            None => {
                self.high_closed = true;
                None
            }
        }
    }

    /// Non-blocking receive from the high-priority lane only.
    pub fn try_recv_high(&mut self) -> Option<Frame> {
        if self.high_closed {
            return None;
        }
        match self.high.try_recv() {
            Ok(frame) => {
                self.high_streak += 1;
                Some(frame)
            }
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.high_closed = true;
                None
            }
        }
    }
}

/// Creates a paired dual-lane prioritized outbound channel (`LinkTx`, `LinkRx`) with the default
/// bulk byte cap (`DEFAULT_BULK_QUEUE_MAX_BYTES`).
pub fn link_channel(
    high_capacity: usize,
    bulk_capacity: usize,
    priority_payload_threshold: usize,
    high_priority_burst_limit: usize,
) -> (LinkTx, LinkRx) {
    link_channel_with_byte_limit(
        high_capacity,
        bulk_capacity,
        DEFAULT_BULK_QUEUE_MAX_BYTES,
        priority_payload_threshold,
        high_priority_burst_limit,
    )
}

/// Creates a paired dual-lane prioritized outbound channel (`LinkTx`, `LinkRx`) with an explicit
/// bulk byte budget.
pub fn link_channel_with_byte_limit(
    high_capacity: usize,
    bulk_capacity: usize,
    bulk_max_bytes: usize,
    priority_payload_threshold: usize,
    high_priority_burst_limit: usize,
) -> (LinkTx, LinkRx) {
    let (high_tx, high_rx) = mpsc::channel(high_capacity.max(1));
    let (bulk_tx, bulk_rx) = mpsc::channel(bulk_capacity.max(1));
    let bulk_max_kb = bulk_max_bytes.div_ceil(1024).clamp(1, u32::MAX as usize) as u32;
    (
        LinkTx {
            high: high_tx,
            bulk: bulk_tx,
            bulk_bytes_sem: Arc::new(Semaphore::new(bulk_max_kb as usize)),
            bulk_max_kb,
            priority_payload_threshold,
        },
        LinkRx {
            high: high_rx,
            bulk: bulk_rx,
            burst_limit: high_priority_burst_limit,
            high_streak: 0,
            high_closed: false,
            bulk_closed: false,
        },
    )
}

/// Active outbound channel handle for one physical transport link of a peer.
#[derive(Clone)]
pub struct LinkHandle {
    pub link_id: u64,
    pub transport: TransportKind,
    pub tx: LinkTx,
    pub cancel: CancellationToken,
}

struct PeerEntry {
    info: PeerInfo,
    links: HashMap<TransportKind, LinkHandle>,
    /// Retained session-level outbound handle while a reliable session is temporarily suspended
    /// (0 physical pipes) inside its reconnection grace window.
    suspended_link: Option<LinkHandle>,
}

/// Outcome of registering a newly authenticated transport link in [`PeerRegistry`].
pub enum RegisterOutcome {
    /// First active link for this `peer_id`.
    Online(PeerInfo),
    /// Peer was already online; link list or active transport changed (or same-transport link replaced).
    Updated {
        info: PeerInfo,
        replaced_link_cancel: Option<CancellationToken>,
    },
}

/// Outcome of removing a closed transport link from [`PeerRegistry`].
pub enum UnregisterOutcome {
    /// Link was already superseded by a newer `link_id`; no state changed.
    Noop,
    /// Peer still has at least one remaining link (failover occurred).
    Updated(PeerInfo),
    /// Last physical link closed for a reliable session; peer remains registered in grace window.
    Suspended(PeerInfo),
    /// Last active link closed; peer is now offline.
    Offline { peer_id: String },
}

/// Thread-safe (when wrapped in a lock) registry managing online peers, multi-link deduplication,
/// transport priority selection (`adb > lan > relay`), and USB serial affinity.
#[derive(Default)]
pub struct PeerRegistry {
    peers: HashMap<String, PeerEntry>,
    /// Remembers last known ADB USB serial per `peer_id` so UI device grouping stays stable
    /// even if the USB cable is unplugged and traffic seamlessly fails over to LAN.
    serial_cache: HashMap<String, String>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an authenticated transport link for `hello.peer_id`.
    pub fn register_link(
        &mut self,
        hello: HelloHeader,
        transport_override: TransportKind,
        serial: Option<String>,
        link_id: u64,
        tx: LinkTx,
        cancel: CancellationToken,
    ) -> RegisterOutcome {
        let peer_id = hello.peer_id.clone();

        let effective_serial = match serial {
            Some(s) => {
                self.serial_cache.insert(peer_id.clone(), s.clone());
                Some(s)
            }
            None => self.serial_cache.get(&peer_id).cloned(),
        };

        let handle = LinkHandle {
            link_id,
            transport: transport_override.clone(),
            tx,
            cancel,
        };

        if let Some(entry) = self.peers.get_mut(&peer_id) {
            entry.info.device_id = hello.device_id;
            if effective_serial.is_some() {
                entry.info.serial = effective_serial;
            }
            entry.info.package_name = hello.package_name;
            if !hello.app_name.is_empty() {
                entry.info.app_name = hello.app_name;
            }
            if !hello.process_name.is_empty() {
                entry.info.process_name = hello.process_name;
            }
            entry.info.pid = hello.pid;
            entry.info.platform = hello.platform;
            if !hello.model.is_empty() {
                entry.info.model = hello.model;
            }
            if !hello.manufacturer.is_empty() {
                entry.info.manufacturer = hello.manufacturer;
            }
            if !hello.os_version.is_empty() {
                entry.info.os_version = hello.os_version;
            }
            if !hello.sdk_version.is_empty() {
                entry.info.sdk_version = hello.sdk_version;
            }

            let replaced_link_cancel = entry
                .links
                .insert(transport_override, handle)
                .map(|old| old.cancel);
            entry.suspended_link = None;

            recompute_transports(&mut entry.info, &entry.links);
            RegisterOutcome::Updated {
                info: entry.info.clone(),
                replaced_link_cancel,
            }
        } else {
            let mut links = HashMap::new();
            links.insert(transport_override.clone(), handle);

            let info = PeerInfo {
                peer_id: peer_id.clone(),
                device_id: hello.device_id,
                serial: effective_serial,
                package_name: hello.package_name,
                app_name: hello.app_name,
                process_name: hello.process_name,
                pid: hello.pid,
                platform: hello.platform,
                model: hello.model,
                manufacturer: hello.manufacturer,
                os_version: hello.os_version,
                sdk_version: hello.sdk_version,
                transports: vec![transport_override.clone()],
                active_transport: transport_override,
                connected_at_ms: now_ms(),
            };

            self.peers.insert(
                peer_id,
                PeerEntry {
                    info: info.clone(),
                    links,
                    suspended_link: None,
                },
            );
            RegisterOutcome::Online(info)
        }
    }

    /// Unregisters a specific `(peer_id, transport, link_id)` if it is still the active entry.
    pub fn unregister_link(
        &mut self,
        peer_id: &str,
        transport: &TransportKind,
        link_id: u64,
    ) -> UnregisterOutcome {
        self.unregister_link_with_grace(peer_id, transport, link_id, false)
    }

    /// Unregisters a specific `(peer_id, transport, link_id)`. When `keep_suspended` is `true`
    /// and this was the last physical link, keeps the peer entry and its session-level sender
    /// alive in `Suspended` state until either a new link attaches or
    /// [`remove_peer_if_suspended`](Self::remove_peer_if_suspended) expires the grace window.
    pub fn unregister_link_with_grace(
        &mut self,
        peer_id: &str,
        transport: &TransportKind,
        link_id: u64,
        keep_suspended: bool,
    ) -> UnregisterOutcome {
        let Some(entry) = self.peers.get_mut(peer_id) else {
            return UnregisterOutcome::Noop;
        };

        let matches = entry
            .links
            .get(transport)
            .map(|h| h.link_id == link_id)
            .unwrap_or(false);
        if !matches {
            return UnregisterOutcome::Noop;
        }

        let removed = entry.links.remove(transport);
        if entry.links.is_empty() {
            if keep_suspended {
                entry.suspended_link = removed;
                entry.info.transports.clear();
                UnregisterOutcome::Suspended(entry.info.clone())
            } else {
                self.peers.remove(peer_id);
                UnregisterOutcome::Offline {
                    peer_id: peer_id.to_string(),
                }
            }
        } else {
            entry.suspended_link = None;
            recompute_transports(&mut entry.info, &entry.links);
            UnregisterOutcome::Updated(entry.info.clone())
        }
    }

    /// Removes a peer only if it is still suspended on `expected_link_id` (ABA-safe grace expiry).
    pub fn remove_peer_if_suspended(&mut self, peer_id: &str, expected_link_id: u64) -> bool {
        let should_remove = self.peers.get(peer_id).is_some_and(|entry| {
            entry.links.is_empty()
                && entry
                    .suspended_link
                    .as_ref()
                    .map(|h| h.link_id == expected_link_id)
                    .unwrap_or(false)
        });
        if should_remove {
            self.peers.remove(peer_id);
        }
        should_remove
    }

    /// Immediately removes `peer_id` from the registry and returns all link cancellation tokens.
    pub fn force_remove_peer(&mut self, peer_id: &str) -> Vec<CancellationToken> {
        let Some(entry) = self.peers.remove(peer_id) else {
            return Vec::new();
        };
        let mut tokens: Vec<CancellationToken> =
            entry.links.into_values().map(|h| h.cancel).collect();
        if let Some(sus) = entry.suspended_link {
            tokens.push(sus.cancel);
        }
        tokens
    }

    /// Returns the outbound sender for the highest-priority active transport of `peer_id`.
    pub fn active_sender(&self, peer_id: &str) -> Option<LinkTx> {
        self.active_sender_with_transport(peer_id).map(|(_, tx)| tx)
    }

    /// Returns both the active transport kind and outbound sender for `peer_id`.
    pub fn active_sender_with_transport(&self, peer_id: &str) -> Option<(TransportKind, LinkTx)> {
        self.active_link_with_transport(peer_id)
            .map(|(_, t, tx)| (t, tx))
    }

    /// Returns `(link_id, transport, tx)` for the highest-priority active transport of `peer_id`.
    pub fn active_link_with_transport(
        &self,
        peer_id: &str,
    ) -> Option<(u64, TransportKind, LinkTx)> {
        let entry = self.peers.get(peer_id)?;
        entry
            .links
            .get(&entry.info.active_transport)
            .or(entry.suspended_link.as_ref())
            .map(|h| (h.link_id, h.transport.clone(), h.tx.clone()))
    }

    /// Returns outbound senders for all online peers, optionally excluding one `peer_id`.
    pub fn all_active_senders(&self, exclude: Option<&str>) -> Vec<(String, LinkTx)> {
        self.all_active_links(exclude)
            .into_iter()
            .map(|(id, _, _, tx)| (id, tx))
            .collect()
    }

    /// Returns `(peer_id, link_id, transport, tx)` for all online peers, optionally excluding one.
    pub fn all_active_links(
        &self,
        exclude: Option<&str>,
    ) -> Vec<(String, u64, TransportKind, LinkTx)> {
        self.peers
            .iter()
            .filter(|(id, _)| exclude.map(|ex| ex != id.as_str()).unwrap_or(true))
            .filter_map(|(id, entry)| {
                entry
                    .links
                    .get(&entry.info.active_transport)
                    .or(entry.suspended_link.as_ref())
                    .map(|h| (id.clone(), h.link_id, h.transport.clone(), h.tx.clone()))
            })
            .collect()
    }

    /// Collects deduplicated active `(peer_id, transport, sender)` handles for a subset of peers
    /// in a single registry read. Uses a zero-HashSet linear scan for small lists (<= 8).
    pub fn senders_for_peers<'a, I>(
        &self,
        targets: I,
        exclude: Option<&str>,
    ) -> Vec<(String, TransportKind, LinkTx)>
    where
        I: IntoIterator<Item = &'a str>,
    {
        self.links_for_peers(targets, exclude)
            .into_iter()
            .map(|(id, _, t, tx)| (id, t, tx))
            .collect()
    }

    /// Collects deduplicated active `(peer_id, link_id, transport, sender)` handles for a subset
    /// of peers in a single registry read.
    pub fn links_for_peers<'a, I>(
        &self,
        targets: I,
        exclude: Option<&str>,
    ) -> Vec<(String, u64, TransportKind, LinkTx)>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let iter = targets.into_iter();
        let (lower, _) = iter.size_hint();
        let mut out: Vec<(String, u64, TransportKind, LinkTx)> =
            Vec::with_capacity(lower.min(32));
        let mut seen_large: Option<std::collections::HashSet<String>> = None;

        for raw in iter {
            let id = raw.trim();
            if id.is_empty() || exclude.map(|ex| ex == id).unwrap_or(false) {
                continue;
            }
            if let Some(ref mut set) = seen_large {
                if !set.insert(id.to_string()) {
                    continue;
                }
            } else {
                if out.iter().any(|(existing, _, _, _)| existing == id) {
                    continue;
                }
                if out.len() >= 8 {
                    let mut set = std::collections::HashSet::with_capacity(out.len() * 2);
                    for (existing, _, _, _) in &out {
                        set.insert(existing.clone());
                    }
                    set.insert(id.to_string());
                    seen_large = Some(set);
                }
            }

            if let Some(entry) = self.peers.get(id) {
                if let Some(h) = entry
                    .links
                    .get(&entry.info.active_transport)
                    .or(entry.suspended_link.as_ref())
                {
                    out.push((id.to_string(), h.link_id, h.transport.clone(), h.tx.clone()));
                }
            }
        }
        out
    }

    /// Returns a deterministic snapshot of all online peers sorted by `peer_id`.
    pub fn list_peers(&self) -> Vec<PeerInfo> {
        let mut list: Vec<PeerInfo> = self.peers.values().map(|e| e.info.clone()).collect();
        list.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
        list
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }
}

fn recompute_transports(info: &mut PeerInfo, links: &HashMap<TransportKind, LinkHandle>) {
    let mut kinds: Vec<TransportKind> = links.keys().cloned().collect();
    kinds.sort_by(|a, b| {
        b.priority()
            .cmp(&a.priority())
            .then_with(|| a.as_str().cmp(b.as_str()))
    });
    if let Some(best) = kinds.first().cloned() {
        info.active_transport = best;
    }
    info.transports = kinds;
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn sample_hello(peer_id: &str, transport: TransportKind) -> HelloHeader {
        HelloHeader {
            peer_id: peer_id.into(),
            device_id: "dev-1".into(),
            package_name: "com.demo.shop".into(),
            app_name: "Shop".into(),
            process_name: "com.demo.shop".into(),
            pid: 1001,
            platform: "android".into(),
            model: "Pixel 8".into(),
            manufacturer: "Google".into(),
            os_version: "14".into(),
            transport,
            sdk_version: "0.1.0".into(),
            session_id: String::new(),
            caps: Vec::new(),
            last_rx_seq: 0,
        }
    }

    #[test]
    fn merges_adb_and_lan_and_fails_over_on_unplug() {
        let mut reg = PeerRegistry::new();
        let (lan_tx, _lan_rx) = link_channel(8, 8, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD, 8);
        let (adb_tx, _adb_rx) = link_channel(8, 8, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD, 8);

        match reg.register_link(
            sample_hello("p1/shop", TransportKind::Lan),
            TransportKind::Lan,
            None,
            1,
            lan_tx,
            CancellationToken::new(),
        ) {
            RegisterOutcome::Online(info) => {
                assert_eq!(info.active_transport, TransportKind::Lan);
                assert_eq!(info.transports, vec![TransportKind::Lan]);
                assert_eq!(info.serial, None);
            }
            _ => panic!("expected Online"),
        }

        match reg.register_link(
            sample_hello("p1/shop", TransportKind::Adb),
            TransportKind::Adb,
            Some("SER-1".into()),
            2,
            adb_tx,
            CancellationToken::new(),
        ) {
            RegisterOutcome::Updated {
                info,
                replaced_link_cancel,
            } => {
                assert!(replaced_link_cancel.is_none());
                assert_eq!(info.active_transport, TransportKind::Adb);
                assert_eq!(info.transports, vec![TransportKind::Adb, TransportKind::Lan]);
                assert_eq!(info.serial.as_deref(), Some("SER-1"));
            }
            _ => panic!("expected Updated"),
        }

        match reg.unregister_link("p1/shop", &TransportKind::Adb, 2) {
            UnregisterOutcome::Updated(info) => {
                assert_eq!(info.active_transport, TransportKind::Lan);
                assert_eq!(info.transports, vec![TransportKind::Lan]);
                assert_eq!(info.serial.as_deref(), Some("SER-1"));
            }
            _ => panic!("expected Updated failover"),
        }

        assert!(matches!(
            reg.unregister_link("p1/shop", &TransportKind::Lan, 999),
            UnregisterOutcome::Noop
        ));

        assert!(matches!(
            reg.unregister_link("p1/shop", &TransportKind::Lan, 1),
            UnregisterOutcome::Offline { .. }
        ));
        assert_eq!(reg.peer_count(), 0);
    }

    #[tokio::test]
    async fn link_channel_prioritizes_small_data_and_prevents_bulk_starvation() {
        let (tx, mut rx) = link_channel(32, 16, 1024, 4);

        // Pre-fill bulk lane with 6 stream chunks (representing an active large file transfer).
        for i in 0u8..6 {
            let mut chunk = Frame::new(FrameType::StreamChunk).with_stream_id(1);
            chunk.payload = Bytes::from(vec![i; 2048]);
            tx.try_send(chunk).expect("queue chunk");
        }

        // Enqueue 10 small DATA messages AFTER the 6 bulk chunks.
        for i in 0u8..10 {
            let mut small = Frame::new(FrameType::Data);
            small.payload = Bytes::from(vec![100 + i; 32]);
            tx.try_send(small).expect("queue small");
        }

        // Expect burst-capped priority (4:1): 4 small -> 1 bulk -> 4 small -> 1 bulk -> 2 small -> remaining 4 bulk.
        let mut pattern = Vec::new();
        for _ in 0..16 {
            let f = rx.recv().await.expect("frame");
            pattern.push(f.frame_type);
        }

        assert_eq!(
            pattern,
            vec![
                FrameType::Data,
                FrameType::Data,
                FrameType::Data,
                FrameType::Data,
                FrameType::StreamChunk,
                FrameType::Data,
                FrameType::Data,
                FrameType::Data,
                FrameType::Data,
                FrameType::StreamChunk,
                FrameType::Data,
                FrameType::Data,
                FrameType::StreamChunk,
                FrameType::StreamChunk,
                FrameType::StreamChunk,
                FrameType::StreamChunk,
            ]
        );
    }

    #[tokio::test]
    async fn link_channel_keeps_stream_open_chunks_and_eof_strictly_ordered() {
        let (tx, mut rx) = link_channel(16, 16, 1024, 4);

        tx.send_bulk(Frame::new(FrameType::StreamOpen).with_stream_id(7))
            .await
            .unwrap();
        let mut c1 = Frame::new(FrameType::StreamChunk).with_stream_id(7);
        c1.payload = Bytes::from_static(b"chunk-1");
        tx.send_bulk(c1).await.unwrap();
        let mut c2 = Frame::new(FrameType::StreamChunk).with_stream_id(7);
        c2.payload = Bytes::from_static(b"chunk-2");
        tx.send_bulk(c2).await.unwrap();
        tx.send_bulk(Frame::new(FrameType::StreamClose).with_stream_id(7))
            .await
            .unwrap();

        // Interleave a small high-priority DATA message.
        let mut small = Frame::new(FrameType::Data);
        small.payload = Bytes::from_static(b"hi");
        tx.try_send(small).unwrap();

        let mut stream_seq = Vec::new();
        let mut saw_small_first = false;
        for idx in 0..5 {
            let f = rx.recv().await.unwrap();
            if idx == 0 {
                saw_small_first = f.frame_type == FrameType::Data;
            }
            if f.stream_id == 7 {
                stream_seq.push(f.frame_type);
            }
        }
        assert!(saw_small_first, "small DATA must jump ahead of bulk stream frames");
        assert_eq!(
            stream_seq,
            vec![
                FrameType::StreamOpen,
                FrameType::StreamChunk,
                FrameType::StreamChunk,
                FrameType::StreamClose,
            ]
        );
    }

    #[tokio::test]
    async fn link_channel_enforces_bulk_byte_budget_and_atomic_batch_reservation() {
        // 32 slots available, but only 256 KiB total bulk byte budget.
        let (tx, mut rx) = link_channel_with_byte_limit(8, 32, 256 * 1024, 16 * 1024, 8);

        let mut big1 = Frame::new(FrameType::Data);
        big1.payload = Bytes::from(vec![0xAA; 128 * 1024]);
        let mut big2 = Frame::new(FrameType::Data);
        big2.payload = Bytes::from(vec![0xBB; 128 * 1024]);
        let mut big3 = Frame::new(FrameType::Data);
        big3.payload = Bytes::from(vec![0xCC; 128 * 1024]);

        assert!(tx.try_send(big1).is_ok());
        assert!(tx.try_send(big2).is_ok());
        // 3rd 128 KiB frame exceeds the 256 KiB byte budget even though 30 slots remain.
        assert!(matches!(
            tx.try_send(big3.clone()),
            Err(mpsc::error::TrySendError::Full(_))
        ));

        // Draining 1 frame releases 128 KiB of budget immediately.
        let popped = rx.recv().await.unwrap();
        assert_eq!(popped.payload.len(), 128 * 1024);

        // Atomic batch reservation for 2 x 128 KiB must fail cleanly without leaking permits.
        assert!(matches!(
            tx.try_reserve_bulk_batch(&[128 * 1024, 128 * 1024]),
            Err(mpsc::error::TrySendError::Full(()))
        ));
        // A single 128 KiB reservation still succeeds because the failed batch released permits.
        let res = tx.try_reserve_bulk_batch(&[128 * 1024]).expect("reserve 128 KiB");
        res.commit(vec![big3]);
    }
}
