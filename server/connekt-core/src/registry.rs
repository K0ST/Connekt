use crate::protocol::{Frame, FrameType, HelloHeader, PeerInfo, TransportKind};
use crate::{ConnectionInfo, ConnectionPolicy};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default maximum payload bytes for `DATA`/`REQ`/`RESP` frames to use the high-priority lane.
pub const DEFAULT_PRIORITY_PAYLOAD_THRESHOLD: usize = 16 * 1024;
/// Default capacity of the per-link bulk outbound lane (`STREAM_*` and large frames).
pub const DEFAULT_BULK_QUEUE_CAPACITY: usize = 32;
/// Reserved space for terminal error frames when normal bulk traffic is full.
const DEFAULT_BULK_TAIL_CAPACITY: usize = 128;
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

// One FIFO orders OPEN, CHUNK and CLOSE. Separate slot budgets keep space for
// terminal errors without allowing normal traffic to exceed its frame limit.
struct BulkItem {
    frame: Frame,
    _slot: OwnedSemaphorePermit,
    _bytes: Option<OwnedSemaphorePermit>,
}

struct BulkSlot<'a> {
    queue: mpsc::Permit<'a, BulkItem>,
    slot: OwnedSemaphorePermit,
    bytes: Option<OwnedSemaphorePermit>,
}

impl BulkSlot<'_> {
    fn send(self, frame: Frame) {
        self.queue.send(BulkItem {
            frame,
            _slot: self.slot,
            _bytes: self.bytes,
        });
    }
}

/// Reserves a whole batch without sending any frames. Dropping a reservation
/// releases the slots and byte budget, including on partial multicast failure.
pub struct BulkReservation<'a> {
    slots: Vec<BulkSlot<'a>>,
}

impl BulkReservation<'_> {
    pub fn commit(self, frames: Vec<Frame>) {
        debug_assert_eq!(self.slots.len(), frames.len());
        for (slot, frame) in self.slots.into_iter().zip(frames) {
            slot.send(frame);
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
    pending_peers: Arc<std::sync::Mutex<Option<Frame>>>,
    // Shared by all file senders on this link. Other traffic never takes this lock.
    file_delay_ms: Arc<tokio::sync::Mutex<u64>>,
    bulk: mpsc::Sender<BulkItem>,
    bulk_slots: Arc<Semaphore>,
    tail_slots: Arc<Semaphore>,
    bulk_bytes_sem: Arc<Semaphore>,
    bulk_max_kb: u32,
    priority_payload_threshold: usize,
}

impl LinkTx {
    /// Keep the latest topology when the control queue is full. Share one waiter
    /// across all updates to this link so a final snapshot cannot be lost.
    pub(crate) fn send_latest_peers(&self, frame: Frame) {
        let mut pending = self.pending_peers.lock().unwrap();
        if pending.is_some() {
            *pending = Some(frame);
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(frame)) = self.high.try_send(frame) {
            *pending = Some(frame);
            let latest = self.pending_peers.clone();
            let high = self.high.clone();
            tokio::spawn(async move {
                let permit = high.reserve().await;
                let mut latest = latest.lock().unwrap();
                if let (Ok(permit), Some(frame)) = (permit, latest.take()) {
                    permit.send(frame);
                }
            });
        }
    }

    pub(crate) fn same_sender(&self, other: &Self) -> bool {
        self.high.same_channel(&other.high)
    }

    /// Yield to waiting requests and ordinary streams at file chunk boundaries.
    /// The FIFO mutex also rotates competing file writers on the same link.
    /// A clear link has no fixed bandwidth cap.
    pub(crate) async fn pace_file(&self) {
        let mut gap = self.file_delay_ms.lock().await;
        let used_kb = self.bulk_max_kb as usize - self.bulk_bytes_sem.available_permits();
        let busy = self.high.capacity() < self.high.max_capacity()
            || used_kb >= 256.min((self.bulk_max_kb as usize).div_ceil(2));
        *gap = if busy {
            (*gap * 2 + 1).min(16)
        } else {
            *gap / 2
        };
        if *gap != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(*gap)).await;
        }
    }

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
        let cost = bulk_cost_kb(frame_wire_bytes(&frame), self.bulk_max_kb);
        // A held batch reservation can outlive the receiver. Stop waiting for
        // capacity immediately when the receiver goes away.
        let reserve = async {
            let slot = self.bulk_slots.clone().acquire_owned().await.ok()?;
            let bytes = self
                .bulk_bytes_sem
                .clone()
                .acquire_many_owned(cost)
                .await
                .ok()?;
            let queue = self.bulk.reserve().await.ok()?;
            Some(BulkSlot {
                queue,
                slot,
                bytes: Some(bytes),
            })
        };
        let slot = tokio::select! {
            biased;
            slot = reserve => slot,
            _ = self.bulk.closed() => None,
        };
        let Some(slot) = slot else {
            return Err(mpsc::error::SendError(frame));
        };
        slot.send(frame);
        Ok(())
    }

    fn try_reserve_slot(
        &self,
        size: Option<usize>,
    ) -> Result<BulkSlot<'_>, mpsc::error::TrySendError<()>> {
        use mpsc::error::TrySendError::{Closed, Full};
        if self.bulk.is_closed() {
            return Err(Closed(()));
        }
        let budget = if size.is_some() {
            &self.bulk_slots
        } else {
            &self.tail_slots
        };
        let slot = budget.clone().try_acquire_owned().map_err(|_| Full(()))?;
        let bytes = match size {
            Some(n) => Some(
                self.bulk_bytes_sem
                    .clone()
                    .try_acquire_many_owned(bulk_cost_kb(n, self.bulk_max_kb))
                    .map_err(|_| Full(()))?,
            ),
            None => None,
        };
        Ok(BulkSlot {
            queue: self.bulk.try_reserve()?,
            slot,
            bytes,
        })
    }

    fn try_enqueue_bulk(
        &self,
        frame: Frame,
        size: Option<usize>,
    ) -> Result<(), mpsc::error::TrySendError<Frame>> {
        use mpsc::error::TrySendError::{Closed, Full};
        match self.try_reserve_slot(size) {
            Ok(slot) => {
                slot.send(frame);
                Ok(())
            }
            Err(Full(())) => Err(Full(frame)),
            Err(Closed(())) => Err(Closed(frame)),
        }
    }

    /// Explicitly queues a normal bulk frame without waiting for capacity.
    pub fn try_send_bulk(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        let size = frame_wire_bytes(&frame);
        self.try_enqueue_bulk(frame, Some(size))
    }

    /// Appends a terminal error behind prior chunks using the reserved close budget.
    pub fn try_send_bulk_tail(&self, frame: Frame) -> Result<(), mpsc::error::TrySendError<Frame>> {
        self.try_enqueue_bulk(frame, None)
    }

    /// Reserves all slots and bytes without publishing a partial batch.
    pub fn try_reserve_bulk_batch(
        &self,
        frame_sizes: &[usize],
    ) -> Result<BulkReservation<'_>, mpsc::error::TrySendError<()>> {
        let slots = frame_sizes
            .iter()
            .map(|&size| self.try_reserve_slot(Some(size)))
            .collect::<Result<_, _>>()?;
        Ok(BulkReservation { slots })
    }
}

/// Starvation-free weighted priority receiver paired with [`LinkTx`].
pub struct LinkRx {
    high: mpsc::Receiver<Frame>,
    bulk: mpsc::Receiver<BulkItem>,
    staged: VecDeque<BulkItem>,
    burst_limit: usize,
    high_streak: usize,
    high_closed: bool,
    bulk_closed: bool,
}

impl LinkRx {
    /// Staged items keep their slot and byte reservations. The predicate must treat
    /// all queued frames of a given sequence domain alike, preserving its FIFO.
    fn try_recv_bulk_if(&mut self, eligible: impl Fn(&Frame) -> bool) -> Option<Frame> {
        if let Some(i) = self.staged.iter().position(|item| eligible(&item.frame)) {
            self.high_streak = 0;
            return self.staged.remove(i).map(|item| item.frame);
        }
        while !self.bulk_closed {
            match self.bulk.try_recv() {
                Ok(item) if eligible(&item.frame) => {
                    self.high_streak = 0;
                    return Some(item.frame);
                }
                Ok(item) => self.staged.push_back(item),
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => self.bulk_closed = true,
            }
        }
        None
    }

    #[cfg(test)]
    pub fn try_recv(&mut self) -> Option<Frame> {
        self.try_recv_with_priority().map(|(frame, _)| frame)
    }

    pub(crate) fn try_recv_with_priority(&mut self) -> Option<(Frame, bool)> {
        self.try_recv_eligible(true, true, |_| true)
    }

    pub(crate) fn try_recv_eligible(
        &mut self,
        high: bool,
        bulk: bool,
        eligible: impl Fn(&Frame) -> bool,
    ) -> Option<(Frame, bool)> {
        if bulk && self.burst_limit > 0 && self.high_streak >= self.burst_limit {
            self.high_streak = 0;
            if let Some(frame) = self.try_recv_bulk_if(&eligible) {
                return Some((frame, false));
            }
        }
        if high {
            if let Some(frame) = self.try_recv_high() {
                return Some((frame, true));
            }
        }
        if bulk {
            return self.try_recv_bulk_if(eligible).map(|frame| (frame, false));
        }
        None
    }

    pub async fn recv(&mut self) -> Option<Frame> {
        self.recv_with_priority().await.map(|(frame, _)| frame)
    }

    pub(crate) async fn recv_with_priority(&mut self) -> Option<(Frame, bool)> {
        self.recv_eligible(true, true, |_| true).await
    }

    pub(crate) async fn recv_eligible(
        &mut self,
        high: bool,
        bulk: bool,
        eligible: impl Fn(&Frame) -> bool,
    ) -> Option<(Frame, bool)> {
        loop {
            if let Some(frame) = self.try_recv_eligible(high, bulk, &eligible) {
                return Some(frame);
            }
            if self.high_closed && self.bulk_closed && self.staged.is_empty() {
                return None;
            }
            tokio::select! {
                biased;
                frame = self.high.recv(), if high && !self.high_closed => match frame {
                    Some(frame) => { self.high_streak += 1; return Some((frame, true)); }
                    None => self.high_closed = true,
                },
                item = self.bulk.recv(), if bulk && !self.bulk_closed => match item {
                    Some(item) if eligible(&item.frame) => {
                        self.high_streak = 0;
                        return Some((item.frame, false));
                    }
                    Some(item) => self.staged.push_back(item),
                    None => self.bulk_closed = true,
                },
                else => std::future::pending::<()>().await,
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
#[cfg(test)]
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
    let bulk_capacity = bulk_capacity.max(1);
    // Previously, terminal errors could spill into the entire high lane. Give
    // them the same bounded headroom here so they cannot overtake OPEN or use
    // slots reserved for heartbeats and upstream cancellations.
    let tail_capacity = bulk_capacity.max(DEFAULT_BULK_TAIL_CAPACITY) + high_capacity.max(1);
    let (bulk_tx, bulk_rx) = mpsc::channel(bulk_capacity + tail_capacity);
    let bulk_max_kb = bulk_max_bytes.div_ceil(1024).clamp(1, u32::MAX as usize) as u32;
    (
        LinkTx {
            high: high_tx,
            pending_peers: Arc::default(),
            file_delay_ms: Arc::default(),
            bulk: bulk_tx,
            bulk_slots: Arc::new(Semaphore::new(bulk_capacity)),
            tail_slots: Arc::new(Semaphore::new(tail_capacity)),
            bulk_bytes_sem: Arc::new(Semaphore::new(bulk_max_kb as usize)),
            bulk_max_kb,
            priority_payload_threshold,
        },
        LinkRx {
            high: high_rx,
            bulk: bulk_rx,
            staged: VecDeque::new(),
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

/// A reconnect replaces its own slot, but every physical connection has a fresh id.
/// The registry assigns the rank once and passes it to the writer, so an old write
/// cancelled during replacement cannot promote a different equal-priority path.
#[derive(Clone)]
pub(crate) struct LinkKey {
    id: u64,
    group: String,
    transport: TransportKind,
    secondary: bool,
    rank: u64,
    policy: Option<ConnectionPolicy>,
}

impl LinkKey {
    pub(crate) fn with_group(mut self, group: &str) -> Self {
        self.group = group.to_owned();
        self
    }

    fn path_info(&self) -> crate::connection::PathInfo {
        crate::connection::PathInfo {
            transport: self.transport.clone(),
            group: self.group.clone(),
            healthy: true,
            rtt_ms: None,
            jitter_ms: None,
            tx_bytes_per_sec: 0,
            rx_bytes_per_sec: 0,
            queued_bytes: 0,
        }
    }

    pub(crate) fn with_policy(mut self, policy: Option<&ConnectionPolicy>) -> Self {
        self.policy = policy.cloned();
        self
    }

    fn priority(&self) -> (std::cmp::Reverse<usize>, u8) {
        // Prefer the negotiated order, then use the built-in priority as a
        // tiebreaker for unlisted paths and transports of the same kind.
        let position = self.policy.as_ref().and_then(|policy| {
            let path = self.transport.policy_path()?;
            policy.prefer.iter().position(|name| name == path)
        });
        (
            std::cmp::Reverse(position.unwrap_or(usize::MAX)),
            self.transport.priority(),
        )
    }

    fn same_slot(&self, transport: &TransportKind, secondary: bool) -> bool {
        &self.transport == transport && self.secondary == secondary
    }
}

/// The same selection and replacement rules apply to the public registry and to
/// the actual writers. Only a handful of paths are live, ordered best first.
pub(crate) struct LinkSet<T>(Vec<(LinkKey, T)>);

impl<T> LinkSet<T> {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn active(&self) -> Option<&T> {
        self.0.first().map(|(_, value)| value)
    }

    fn keys(&self) -> impl Iterator<Item = &LinkKey> {
        self.0.iter().map(|(key, _)| key)
    }

    pub fn get(&self, id: u64) -> Option<&T> {
        self.0
            .iter()
            .find(|(key, _)| key.id == id)
            .map(|(_, value)| value)
    }

    pub fn insert(&mut self, key: LinkKey, value: T) -> Option<T> {
        let old = self
            .0
            .iter()
            .position(|(k, _)| k.same_slot(&key.transport, key.secondary))
            .map(|index| self.0.remove(index).1);
        let position = self.0.partition_point(|(k, _)| {
            k.priority() > key.priority() || (k.priority() == key.priority() && k.rank < key.rank)
        });
        self.0.insert(position, (key, value));
        old
    }

    pub fn remove(&mut self, id: u64) -> Option<T> {
        let index = self.0.iter().position(|(key, _)| key.id == id)?;
        Some(self.0.remove(index).1)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn link_ids(&self) -> Vec<u64> {
        self.0.iter().map(|(key, _)| key.id).collect()
    }

    pub fn into_values(self) -> impl Iterator<Item = T> {
        self.0.into_iter().map(|(_, value)| value)
    }
}

struct PeerEntry {
    peer_list_payload: bool,
    peer_epoch: u64,
    info: PeerInfo,
    policy: Option<ConnectionPolicy>,
    links: LinkSet<LinkHandle>,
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
    /// Monotonic epoch incremented each time a `peer_id` transitions Online, enabling strict
    /// session isolation for legacy (non-reliable) peer replies.
    next_peer_epoch: u64,
    /// Remembers last known ADB USB serial per `peer_id` so UI device grouping stays stable
    /// even if the USB cable is unplugged and traffic seamlessly fails over to LAN.
    serial_cache: HashMap<String, String>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn matches_peer_identity(&self, hello: &HelloHeader) -> bool {
        self.peers.get(&hello.peer_id).is_some_and(|peer| {
            peer.info.device_id == hello.device_id && peer.info.package_name == hello.package_name
        })
    }

    pub(crate) fn link_key(
        &self,
        peer_id: &str,
        transport: TransportKind,
        id: u64,
        secondary: bool,
    ) -> LinkKey {
        debug_assert!(!secondary || transport == TransportKind::Lan);
        let rank = self
            .peers
            .get(peer_id)
            .and_then(|peer| {
                peer.links
                    .keys()
                    .find(|k| k.same_slot(&transport, secondary))
            })
            .map_or(id, |key| key.rank);
        LinkKey {
            id,
            group: crate::multipath::physical_group(&transport).into(),
            transport,
            secondary,
            rank,
            policy: None,
        }
    }

    /// Registers an authenticated transport link for `hello.peer_id`.
    #[cfg(test)]
    pub fn register_link(
        &mut self,
        hello: HelloHeader,
        transport_override: TransportKind,
        serial: Option<String>,
        link_id: u64,
        tx: LinkTx,
        cancel: CancellationToken,
    ) -> RegisterOutcome {
        let key = self.link_key(&hello.peer_id, transport_override, link_id, false);
        self.register_path(hello, key, serial, tx, cancel)
    }

    pub(crate) fn register_path(
        &mut self,
        hello: HelloHeader,
        key: LinkKey,
        serial: Option<String>,
        tx: LinkTx,
        cancel: CancellationToken,
    ) -> RegisterOutcome {
        let transport_override = key.transport.clone();
        let link_id = key.id;
        let peer_id = hello.peer_id.clone();
        let peer_list_payload = hello
            .caps
            .iter()
            .any(|cap| cap == crate::protocol::messages::CAP_PEER_LIST_PAYLOAD);

        let effective_serial = match serial.filter(|_| !key.secondary) {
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
            // A spare joins the existing application. Keep its original description
            // even if the spare reports different non-identity metadata.
            if !key.secondary {
                entry.peer_list_payload = peer_list_payload;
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
            }

            let previous = entry.links.active().map(|h| h.link_id);
            let replaced_link_cancel = entry.links.insert(key, handle).map(|old| old.cancel);
            if previous.is_none() {
                entry.info.connection.reason = "resumed".into();
            } else if entry.links.active().map(|h| h.link_id) != previous {
                entry.info.connection.reason = if replaced_link_cancel.is_some() {
                    "replaced"
                } else {
                    "preferred_available"
                }
                .into();
            }
            entry.suspended_link = None;
            // Same-transport replacement of a single-link (e.g. legacy browser/app) peer
            // starts a new connection epoch so late responses from the replaced connection
            // cannot leak into the replacement.
            if replaced_link_cancel.is_some() && entry.links.len() == 1 {
                self.next_peer_epoch = self.next_peer_epoch.saturating_add(1);
                entry.peer_epoch = self.next_peer_epoch;
            }

            recompute_transports(&mut entry.info, &entry.links);
            RegisterOutcome::Updated {
                info: entry.info.clone(),
                replaced_link_cancel,
            }
        } else {
            let policy = key.policy.clone();
            let mut links = LinkSet::new();
            links.insert(key, handle);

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
                connection: ConnectionInfo {
                    status: "connected".into(),
                    active: Some(transport_override.clone()),
                    standby: vec![],
                    blocked: ["usb", "lan"]
                        .into_iter()
                        .filter(|k| policy.as_ref().is_some_and(|p| !p.allows(k)))
                        .map(String::from)
                        .collect(),
                    reason: "connected".into(),
                    paths: links.keys().map(LinkKey::path_info).collect(),
                },
                transports: vec![transport_override.clone()],
                active_transport: transport_override,
                connected_at_ms: now_ms(),
            };

            self.next_peer_epoch = self.next_peer_epoch.saturating_add(1);
            let peer_epoch = self.next_peer_epoch;
            self.peers.insert(
                peer_id,
                PeerEntry {
                    peer_list_payload,
                    peer_epoch,
                    info: info.clone(),
                    policy,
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
            .get(link_id)
            .map(|h| &h.transport == transport)
            .unwrap_or(false);
        if !matches {
            return UnregisterOutcome::Noop;
        }

        let lost_active = entry.links.active().is_some_and(|h| h.link_id == link_id);
        let removed = entry.links.remove(link_id);
        if entry.links.is_empty() {
            if keep_suspended {
                entry.suspended_link = removed;
                entry.info.transports.clear();
                entry.info.connection.status = "recovering".into();
                entry.info.connection.reason = "all_links_lost".into();
                entry.info.connection.active = None;
                entry.info.connection.standby.clear();
                entry.info.connection.paths.clear();
                UnregisterOutcome::Suspended(entry.info.clone())
            } else {
                self.peers.remove(peer_id);
                UnregisterOutcome::Offline {
                    peer_id: peer_id.to_string(),
                }
            }
        } else {
            entry.suspended_link = None;
            if lost_active {
                entry.info.connection.reason = "active_lost".into();
            }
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

    /// Independent legacy connections must receive replies on their own link.
    pub(crate) fn sender_for_link(
        &self,
        peer_id: &str,
        link_id: u64,
    ) -> Option<(TransportKind, LinkTx)> {
        let link = self.peers.get(peer_id)?.links.get(link_id)?;
        Some((link.transport.clone(), link.tx.clone()))
    }

    /// Returns `(link_id, transport, tx)` for the highest-priority active transport of `peer_id`.
    pub fn active_link_with_transport(
        &self,
        peer_id: &str,
    ) -> Option<(u64, TransportKind, LinkTx)> {
        let entry = self.peers.get(peer_id)?;
        entry
            .links
            .active()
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
                    .active()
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
        let mut out: Vec<(String, u64, TransportKind, LinkTx)> = Vec::with_capacity(lower.min(32));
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
                if let Some(h) = entry.links.active().or(entry.suspended_link.as_ref()) {
                    out.push((id.to_string(), h.link_id, h.transport.clone(), h.tx.clone()));
                }
            }
        }
        out
    }

    // A relayed request or stream may outlive either physical connection.
    // Only sessions with the same allowed set can guarantee both directions
    // remain within that set through failover and replay.
    pub(crate) fn can_relay(&self, source: &str, source_tx: &LinkTx, dest: &str) -> bool {
        let Some(src) = self.peers.get(source) else {
            return false;
        };
        let Some(dst) = self.peers.get(dest) else {
            return false;
        };
        let source_matches = src.links.0.iter().any(|(_, h)| h.tx.same_sender(source_tx))
            || src
                .suspended_link
                .as_ref()
                .is_some_and(|h| h.tx.same_sender(source_tx));
        source_matches
            && src.policy.as_ref().map(|p| &p.allow) == dst.policy.as_ref().map(|p| &p.allow)
    }

    pub(crate) fn get_peer(&self, peer_id: &str) -> Option<PeerInfo> {
        self.peers.get(peer_id).map(|entry| entry.info.clone())
    }

    pub(crate) fn accepts_peer_list_payload(&self, peer_id: &str) -> bool {
        self.peers
            .get(peer_id)
            .is_some_and(|entry| entry.peer_list_payload)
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

    pub(crate) fn connection_counts(&self) -> (usize, usize) {
        let waiting = self
            .peers
            .values()
            .filter(|entry| entry.links.is_empty())
            .count();
        (self.peers.len() - waiting, waiting)
    }

    pub fn contains_peer(&self, peer_id: &str) -> bool {
        self.peers.contains_key(peer_id)
    }

    /// Returns the monotonic online epoch for `peer_id`, if currently registered.
    pub fn peer_epoch(&self, peer_id: &str) -> Option<u64> {
        self.peers.get(peer_id).map(|entry| entry.peer_epoch)
    }

    /// Returns `true` if `peer_id` currently has an active higher-trust USB link (`adb`, `aoa`, or `usbmux`).
    pub fn has_active_usb_link(&self, peer_id: &str) -> bool {
        self.peers
            .get(peer_id)
            .is_some_and(|entry| entry.links.keys().any(|key| key.transport.is_usb()))
    }
}

fn recompute_transports(info: &mut PeerInfo, links: &LinkSet<LinkHandle>) {
    info.connection.paths = links.keys().map(LinkKey::path_info).collect();
    if let Some(best) = links.active() {
        info.active_transport = best.transport.clone();
        info.connection.status = "connected".into();
        info.connection.active = Some(best.transport.clone());
        info.connection.standby = links.keys().skip(1).map(|k| k.transport.clone()).collect();
    }
    let mut kinds: Vec<_> = links.keys().map(|key| key.transport.clone()).collect();
    kinds.sort_by(|a, b| {
        b.priority()
            .cmp(&a.priority())
            .then_with(|| a.as_str().cmp(b.as_str()))
    });
    kinds.dedup();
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
            stream_rx_seqs: Default::default(),
        }
    }

    #[tokio::test]
    async fn saturated_domain_keeps_its_budget_but_does_not_block_another_stream() {
        let (tx, mut rx) = link_channel(1, 3, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD, 8);
        let chunk = |id, n| Frame { stream_id: id, seq: n, ..Frame::new(FrameType::StreamChunk) };
        for n in 1..=2 {
            tx.try_send_bulk(chunk(1, n)).unwrap();
        }
        assert!(rx.try_recv_eligible(true, true, |f| f.stream_id != 1).is_none());
        tx.try_send_bulk(chunk(3, 1)).unwrap();
        assert!(tx.try_send_bulk(chunk(3, 2)).is_err(), "parked frames still own queue permits");
        let (ready, _) = rx.recv_eligible(true, true, |f| f.stream_id != 1).await.unwrap();
        assert_eq!(ready.stream_id, 3);
        assert_eq!(rx.recv().await.unwrap().seq, 1);
        assert_eq!(rx.recv().await.unwrap().seq, 2);
    }

    #[tokio::test]
    async fn file_pacing_is_per_link_and_never_delays_control_replies() {
        let (busy, mut rx) = link_channel_with_byte_limit(4, 8, 256 * 1024, 16, 8);
        let (idle, _other) = link_channel_with_byte_limit(4, 8, 256 * 1024, 16, 8);
        let chunk = Frame {
            payload: vec![0; 65536].into(),
            ..Frame::new(FrameType::StreamChunk)
        };
        busy.try_send_bulk(chunk.clone()).unwrap();
        busy.try_send_bulk(chunk).unwrap();
        for expected in [1, 3, 7] {
            busy.pace_file().await;
            assert_eq!(*busy.file_delay_ms.lock().await, expected);
        }
        idle.pace_file().await;
        assert_eq!(*idle.file_delay_ms.lock().await, 0);
        let held = busy.file_delay_ms.lock().await;
        busy.try_send_high(Frame::new(FrameType::Resp)).unwrap();
        assert_eq!(rx.try_recv().unwrap().frame_type, FrameType::Resp);
        drop(held);
        rx.try_recv().unwrap();
        rx.try_recv().unwrap();
        for expected in [3, 1, 0] {
            busy.pace_file().await;
            assert_eq!(*busy.file_delay_ms.lock().await, expected);
        }
    }

    #[tokio::test]
    async fn terminal_frames_share_fifo_but_not_normal_capacity() {
        let (tx, mut rx) = link_channel_with_byte_limit(4, 1, 1024, 16, 1);
        let open = Frame::new(FrameType::StreamOpen).with_stream_id(1);
        let close = Frame::new(FrameType::StreamClose).with_stream_id(1);
        tx.send_bulk(open.clone()).await.unwrap();
        assert!(tx.try_send_bulk(open.clone()).is_err());
        for _ in 0..(DEFAULT_BULK_TAIL_CAPACITY + 4) {
            tx.try_send_bulk_tail(close.clone()).unwrap();
        }
        assert!(tx.try_send_bulk_tail(close.clone()).is_err());
        let cancel = Frame::new(FrameType::StreamClose).with_stream_id(9);
        tx.try_send_high(cancel).unwrap();
        tx.try_send_high(Frame::new(FrameType::Pong)).unwrap();
        assert_eq!(rx.try_recv().unwrap().stream_id, 9);
        assert_eq!(rx.recv().await.unwrap().frame_type, FrameType::StreamOpen);
        let batch = tx.try_reserve_bulk_batch(&[1024]).unwrap();
        assert!(tx.try_send_bulk_tail(close).is_err());
        batch.commit(vec![open]);
        assert_eq!(rx.recv().await.unwrap().frame_type, FrameType::Pong);
        for _ in 0..(DEFAULT_BULK_TAIL_CAPACITY + 4) {
            assert_eq!(rx.try_recv().unwrap().frame_type, FrameType::StreamClose);
        }
        assert_eq!(rx.recv().await.unwrap().frame_type, FrameType::StreamOpen);
        let _held = tx.try_reserve_bulk_batch(&[1024]).unwrap();
        drop(rx);
        assert!(tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tx.send_bulk(Frame::new(FrameType::Data))
        )
        .await
        .unwrap()
        .is_err());
    }

    #[tokio::test]
    async fn full_control_queue_eventually_sends_only_latest_peer_snapshot() {
        let (tx, mut rx) = link_channel(1, 2, 16, 2);
        while tx.try_send_high(Frame::new(FrameType::Ping)).is_ok() {}
        for version in 1..=20 {
            tx.send_latest_peers(Frame::new(FrameType::PeerList).with_stream_id(version));
        }
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while let Some(frame) = rx.recv().await {
                if frame.frame_type == FrameType::PeerList {
                    assert_eq!(frame.stream_id, 20);
                    return;
                }
            }
            panic!("link closed before delivering the latest snapshot");
        })
        .await
        .unwrap();
    }

    #[test]
    fn concurrent_close_cannot_overtake_its_open() {
        let (tx, mut rx) = link_channel(2, 2, 16, 2);
        let sender = std::thread::spawn(move || {
            for id in 1..=10_000 {
                for ty in [FrameType::StreamOpen, FrameType::StreamClose] {
                    let mut frame = Frame::new(ty).with_stream_id(id);
                    loop {
                        let result = if ty == FrameType::StreamOpen {
                            tx.try_send_bulk(frame)
                        } else {
                            tx.try_send_bulk_tail(frame)
                        };
                        match result {
                            Ok(()) => break,
                            Err(mpsc::error::TrySendError::Full(f)) => {
                                frame = f;
                                std::thread::yield_now();
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => return,
                        }
                    }
                }
            }
        });
        for id in 1..=10_000 {
            for ty in [FrameType::StreamOpen, FrameType::StreamClose] {
                let item = loop {
                    if let Some(item) = rx.try_recv() {
                        break item;
                    }
                    assert!(!rx.bulk_closed);
                    std::thread::yield_now();
                };
                assert_eq!((item.stream_id, item.frame_type), (id, ty));
            }
        }
        sender.join().unwrap();
    }

    #[test]
    fn same_transport_replacements_preserve_the_active_slot_and_ignore_late_closes() {
        fn attach(reg: &mut PeerRegistry, id: u64, secondary: bool) {
            let key = reg.link_key("p", TransportKind::Lan, id, secondary);
            let (tx, _) = link_channel(8, 8, DEFAULT_PRIORITY_PAYLOAD_THRESHOLD, 8);
            reg.register_path(
                sample_hello("p", TransportKind::Lan),
                key,
                None,
                tx,
                CancellationToken::new(),
            );
        }
        fn check(reg: &PeerRegistry, id: u64) {
            assert_eq!(reg.active_link_with_transport("p").unwrap().0, id);
            let all = reg.all_active_links(None);
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].1, id);
            let targets = reg.links_for_peers(["p", "p"], None);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].1, id);
            assert_eq!(reg.list_peers()[0].transports, [TransportKind::Lan]);
        }

        let mut reg = PeerRegistry::new();
        attach(&mut reg, 1, false);
        attach(&mut reg, 2, true);
        check(&reg, 1);
        attach(&mut reg, 3, false);
        assert!(matches!(
            reg.unregister_link("p", &TransportKind::Lan, 1),
            UnregisterOutcome::Noop
        ));
        check(&reg, 3);
        reg.unregister_link("p", &TransportKind::Lan, 3);
        check(&reg, 2);
        attach(&mut reg, 4, false);
        check(&reg, 2);
        attach(&mut reg, 5, true);
        assert!(matches!(
            reg.unregister_link("p", &TransportKind::Lan, 2),
            UnregisterOutcome::Noop
        ));
        check(&reg, 5);
        assert_eq!(reg.force_remove_peer("p").len(), 2);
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
                assert_eq!(
                    info.transports,
                    vec![TransportKind::Adb, TransportKind::Lan]
                );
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
        assert!(
            saw_small_first,
            "small DATA must jump ahead of bulk stream frames"
        );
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
        let res = tx
            .try_reserve_bulk_batch(&[128 * 1024])
            .expect("reserve 128 KiB");
        res.commit(vec![big3]);
    }
}
