//! Domain-scoped reliable lanes (`multipath_v1`), directional link profiling,
//! task-aware scheduling with anti-ping-pong hysteresis, and request deduplication.

use crate::connection::PathInfo;
use crate::protocol::{Frame, FrameType, TransportKind};
use crate::session::{
    frame_accounted_bytes, InboundReorderBuffer, OutboundReplayBuffer, ReceivedFrame,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// EWMA smoothing factor for RTT and jitter samples.
const RTT_ALPHA: f64 = 0.25;
/// Minimum relative score advantage (35%) before migrating an active stream.
const HYSTERESIS_IMPROVEMENT_RATIO: f64 = 0.65;
/// Minimum continuous duration another link must beat the pinned stream link before migration.
const HYSTERESIS_DURATION: Duration = Duration::from_secs(3);
/// Maximum remembered request IDs per session for idempotent deduplication.
const REQ_DEDUP_CAPACITY: usize = 1024;
/// Sliding window for directional goodput decay.
const RATE_WINDOW_SECS: f64 = 1.0;
/// TTL for closed stream tombstones so late duplicate tail frames re-ACK cleanly.
const CLOSED_STREAM_TOMBSTONE_TTL: Duration = Duration::from_secs(60);
/// Maximum closed stream tombstones retained per session.
const CLOSED_STREAM_TOMBSTONE_MAX: usize = 256;

#[inline]
pub(crate) fn physical_group(kind: &TransportKind) -> &'static str {
    if kind.is_usb() {
        "usb"
    } else if matches!(kind, TransportKind::Lan) {
        "lan"
    } else if matches!(kind, TransportKind::Relay) {
        "relay"
    } else {
        "custom"
    }
}

/// ADB without local evidence of a wire can use the same radio as LAN.
pub(crate) fn connection_group(
    kind: &TransportKind,
    wired_usb: bool,
    custom: Option<&str>,
) -> String {
    match kind {
        TransportKind::Adb if !wired_usb => "lan".into(),
        TransportKind::Custom(_) => custom.unwrap_or("custom").to_string(),
        kind => physical_group(kind).to_string(),
    }
}

/// Returns the sequence domain for a business frame under `multipath_v1`:
/// `0` for Lane 0 (`DATA`, `REQ`, `RESP`), or `frame.stream_id` for `STREAM_*`.
#[inline]
pub(crate) fn frame_domain(frame: &Frame) -> u32 {
    match frame.frame_type {
        FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => frame.stream_id,
        _ => 0,
    }
}

/// Bounded per-session deduplication set preventing duplicate `REQ` handler execution on replay.
#[derive(Debug)]
pub(crate) struct ReqDedupCache {
    seen: HashSet<u32>,
    order: VecDeque<u32>,
    cap: usize,
}

impl ReqDedupCache {
    pub(crate) fn new(cap: usize) -> Self {
        let cap = cap.max(16);
        Self {
            seen: HashSet::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Returns `true` if `req_id` has not been seen yet in this session (and records it).
    /// Returns `false` if `req_id` is a duplicate replay.
    pub(crate) fn check_and_record(&mut self, req_id: u32) -> bool {
        if !self.seen.insert(req_id) {
            return false;
        }
        self.order.push_back(req_id);
        while self.order.len() > self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
            }
        }
        true
    }
}

impl Default for ReqDedupCache {
    fn default() -> Self {
        Self::new(REQ_DEDUP_CAPACITY)
    }
}

/// Sliding directional throughput estimator (bytes/sec, EWMA over ~1s windows).
#[derive(Debug, Clone)]
struct RateMeter {
    window_bytes: u64,
    window_start: Instant,
    ewma_bps: f64,
}

impl RateMeter {
    fn new(now: Instant) -> Self {
        Self {
            window_bytes: 0,
            window_start: now,
            ewma_bps: 0.0,
        }
    }

    fn record(&mut self, bytes: u64, now: Instant) {
        self.roll(now);
        self.window_bytes = self.window_bytes.saturating_add(bytes);
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        if elapsed >= 0.25 {
            let instant_bps = self.window_bytes as f64 / elapsed;
            self.ewma_bps = if self.ewma_bps == 0.0 {
                instant_bps
            } else {
                0.5 * self.ewma_bps + 0.5 * instant_bps
            };
        }
    }

    fn roll(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        if elapsed >= RATE_WINDOW_SECS {
            let sample = self.window_bytes as f64 / elapsed;
            self.ewma_bps = if self.ewma_bps == 0.0 {
                sample
            } else {
                0.65 * self.ewma_bps + 0.35 * sample
            };
            self.window_bytes = 0;
            self.window_start = now;
        }
    }

    fn bytes_per_sec(&mut self, now: Instant) -> u64 {
        self.roll(now);
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        if self.ewma_bps > 0.0 {
            self.ewma_bps.round() as u64
        } else if self.window_bytes > 0 && elapsed > 0.001 {
            (self.window_bytes as f64 / elapsed).round() as u64
        } else {
            0
        }
    }
}

/// Live directional telemetry for one active physical transport link.
#[derive(Debug, Clone)]
pub(crate) struct LinkProfile {
    pub(crate) link_id: u64,
    pub(crate) transport: TransportKind,
    pub(crate) group: String,
    pub(crate) healthy: bool,
    rtt_ms: Option<f64>,
    jitter_ms: Option<f64>,
    tx_rate: RateMeter,
    tx_wire_rate: RateMeter,
    rx_rate: RateMeter,
    pub(crate) queued_bytes: Arc<AtomicU64>,
    last_rtt_sample_at: Option<Instant>,
}

impl LinkProfile {
    pub(crate) fn new(
        link_id: u64,
        transport: TransportKind,
        group: String,
        queued_bytes: Arc<AtomicU64>,
    ) -> Self {
        let now = Instant::now();
        Self {
            link_id,
            transport,
            group,
            healthy: true,
            rtt_ms: None,
            jitter_ms: None,
            tx_rate: RateMeter::new(now),
            tx_wire_rate: RateMeter::new(now),
            rx_rate: RateMeter::new(now),
            queued_bytes,
            last_rtt_sample_at: None,
        }
    }

    pub(crate) fn record_rtt_ms(&mut self, sample_ms: f64, now: Instant) {
        let sample_ms = sample_ms.clamp(0.1, 30_000.0);
        match self.rtt_ms {
            None => {
                self.rtt_ms = Some(sample_ms);
                self.jitter_ms = Some(0.0);
            }
            Some(prev) => {
                let diff = (sample_ms - prev).abs();
                let next_rtt = (1.0 - RTT_ALPHA) * prev + RTT_ALPHA * sample_ms;
                let prev_jitter = self.jitter_ms.unwrap_or(0.0);
                let next_jitter = (1.0 - RTT_ALPHA) * prev_jitter + RTT_ALPHA * diff;
                self.rtt_ms = Some(next_rtt);
                self.jitter_ms = Some(next_jitter);
            }
        }
        self.last_rtt_sample_at = Some(now);
    }

    pub(crate) fn record_tx_acked(&mut self, bytes: u64, now: Instant) {
        self.tx_rate.record(bytes, now);
    }

    pub(crate) fn record_wire_rx(&mut self, bytes: u64, now: Instant) {
        self.rx_rate.record(bytes, now);
    }

    pub(crate) fn needs_idle_probe(&self, now: Instant, interval: Duration) -> bool {
        self.healthy
            && self
                .last_rtt_sample_at
                .is_none_or(|t| now.duration_since(t) >= interval)
    }

    fn default_rtt_ms(&self) -> f64 {
        if self.transport.is_usb() {
            2.0
        } else if matches!(self.transport, TransportKind::Lan) {
            10.0
        } else {
            30.0
        }
    }

    /// Lower is better: estimated one-way/RTT + outbound queue drain latency in milliseconds.
    pub(crate) fn estimated_latency_ms(&mut self, now: Instant) -> f64 {
        let base_rtt = self.rtt_ms.unwrap_or_else(|| self.default_rtt_ms());
        let queued = self.queued_bytes.load(Ordering::Acquire) as f64;
        let bps = self.tx_rate.bytes_per_sec(now).max(1_000_000) as f64;
        let drain_ms = (queued * 1000.0) / bps;
        base_rtt + drain_ms
    }

    /// Lower is better: stream stability + drain score (penalizes jitter and congestion).
    pub(crate) fn stream_score(&mut self, now: Instant) -> f64 {
        let lat = self.estimated_latency_ms(now);
        let jitter = self.jitter_ms.unwrap_or(0.0);
        lat + jitter * 1.5
    }

    pub(crate) fn to_path_info(&mut self, now: Instant) -> PathInfo {
        PathInfo {
            transport: self.transport.clone(),
            group: self.group.to_string(),
            healthy: self.healthy,
            rtt_ms: self.rtt_ms.map(|v| v.round() as u32),
            jitter_ms: self.jitter_ms.map(|v| v.round() as u32),
            tx_bytes_per_sec: self.tx_wire_rate.bytes_per_sec(now),
            rx_bytes_per_sec: self.rx_rate.bytes_per_sec(now),
            queued_bytes: self.queued_bytes.load(Ordering::Acquire),
        }
    }
}

#[derive(Debug, Clone)]
struct StreamAffinity {
    link_id: u64,
    degraded_since: Option<Instant>,
}

/// Active connection pool profiler and task-aware scheduler.
#[derive(Debug)]
pub(crate) struct LinkScheduler {
    links: HashMap<u64, LinkProfile>,
    policy_prefer: Vec<String>,
    stream_affinity: HashMap<u32, StreamAffinity>,
    stream_group_pin: HashMap<u32, String>,
}

impl LinkScheduler {
    pub(crate) fn new(policy_prefer: Vec<String>) -> Self {
        Self {
            links: HashMap::new(),
            policy_prefer,
            stream_affinity: HashMap::new(),
            stream_group_pin: HashMap::new(),
        }
    }

    pub(crate) fn pin_stream_group(&mut self, stream_id: u32, group: String) {
        if !group.is_empty() {
            self.stream_group_pin.insert(stream_id, group);
        }
    }

    pub(crate) fn add_link(
        &mut self,
        link_id: u64,
        transport: TransportKind,
        group: String,
        queued_bytes: Arc<AtomicU64>,
    ) {
        self.links.insert(
            link_id,
            LinkProfile::new(link_id, transport, group, queued_bytes),
        );
    }

    pub(crate) fn remove_link(&mut self, link_id: u64) {
        self.links.remove(&link_id);
    }

    pub(crate) fn set_healthy(&mut self, link_id: u64, healthy: bool) {
        if let Some(p) = self.links.get_mut(&link_id) {
            p.healthy = healthy;
        }
    }

    pub(crate) fn record_rtt_ms(&mut self, link_id: u64, rtt_ms: f64, now: Instant) {
        if let Some(p) = self.links.get_mut(&link_id) {
            p.record_rtt_ms(rtt_ms, now);
        }
    }

    pub(crate) fn record_tx_acked(&mut self, link_id: u64, bytes: u64, now: Instant) {
        if let Some(p) = self.links.get_mut(&link_id) {
            p.record_tx_acked(bytes, now);
        }
    }

    pub(crate) fn record_wire_tx(&mut self, link_id: u64, bytes: u64, now: Instant) {
        if let Some(p) = self.links.get_mut(&link_id) {
            p.tx_wire_rate.record(bytes, now);
        }
    }

    pub(crate) fn record_wire_rx(&mut self, link_id: u64, bytes: u64, now: Instant) {
        if let Some(p) = self.links.get_mut(&link_id) {
            p.record_wire_rx(bytes, now);
        }
    }

    pub(crate) fn links_needing_probe(&self, now: Instant, interval: Duration) -> Vec<u64> {
        self.links
            .values()
            .filter(|p| p.needs_idle_probe(now, interval))
            .map(|p| p.link_id)
            .collect()
    }

    /// Selects the lowest-latency healthy link for Lane 0 (`DATA`, `REQ`, `RESP`).
    pub(crate) fn select_lane0_link(&mut self, now: Instant) -> Option<u64> {
        // An explicit preference defines the active transport class. Use latency to
        // choose among equal classes, or across all links when no order was requested.
        let prefer = &self.policy_prefer;
        self.links
            .values_mut()
            .filter(|profile| profile.healthy)
            .map(|profile| {
                let rank = prefer
                    .iter()
                    .position(|p| profile.transport.policy_path() == Some(p.as_str()))
                    .unwrap_or(usize::MAX);
                let score = profile.estimated_latency_ms(now)
                    - f64::from(profile.transport.priority()) * 0.005;
                (rank, score, profile.link_id)
            })
            .min_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then(a.2.cmp(&b.2))
            })
            .map(|(_, _, id)| id)
            .or_else(|| self.links.keys().next().copied())
    }

    /// Selects a link for `stream_id` with sticky affinity and anti-ping-pong hysteresis.
    /// Returns `(chosen_link_id, migrated)`.
    pub(crate) fn select_stream_link(
        &mut self,
        stream_id: u32,
        now: Instant,
    ) -> Option<(u64, bool)> {
        let pinned_group = self.stream_group_pin.get(&stream_id).cloned();
        let has_healthy_in_group = pinned_group.as_deref().is_some_and(|g| {
            self.links
                .values()
                .any(|p| p.healthy && p.group == g)
        });
        let mut scores: Vec<(u64, f64, bool)> = Vec::with_capacity(self.links.len());
        let prefer = self.policy_prefer.clone();
        for profile in self.links.values_mut() {
            if has_healthy_in_group
                && pinned_group.as_deref().is_some_and(|g| profile.group != g)
            {
                continue;
            }
            let bonus = if prefer.first().is_some_and(|p| profile.transport.policy_path() == Some(p.as_str())) {
                -1.0
            } else {
                -(profile.transport.priority() as f64) * 0.005
            };
            let score = (profile.stream_score(now) + bonus).max(0.1);
            scores.push((profile.link_id, score, profile.healthy));
        }

        let best = scores
            .iter()
            .filter(|(_, _, h)| *h)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .or_else(|| scores.iter().min_by(|a, b| a.1.total_cmp(&b.1)))
            .map(|(id, score, _)| (*id, *score))?;

        let (best_id, best_score) = best;
        if let Some(aff) = self.stream_affinity.get_mut(&stream_id) {
            if let Some((_, cur_score, cur_healthy)) =
                scores.iter().find(|(id, _, _)| *id == aff.link_id)
            {
                if *cur_healthy {
                    if best_id != aff.link_id && best_score < cur_score * HYSTERESIS_IMPROVEMENT_RATIO
                    {
                        let since = *aff.degraded_since.get_or_insert(now);
                        if now.duration_since(since) >= HYSTERESIS_DURATION {
                            aff.link_id = best_id;
                            aff.degraded_since = None;
                            return Some((best_id, true));
                        }
                    } else {
                        aff.degraded_since = None;
                    }
                    return Some((aff.link_id, false));
                }
            }
            // Previous link gone or unhealthy: migrate immediately.
            aff.link_id = best_id;
            aff.degraded_since = None;
            return Some((best_id, true));
        }

        self.stream_affinity.insert(
            stream_id,
            StreamAffinity {
                link_id: best_id,
                degraded_since: None,
            },
        );
        Some((best_id, false))
    }

    pub(crate) fn peek_stream_link(&self, stream_id: u32) -> Option<u64> {
        if let Some(aff) = self.stream_affinity.get(&stream_id) {
            if self
                .links
                .get(&aff.link_id)
                .is_some_and(|p| p.healthy)
            {
                return Some(aff.link_id);
            }
        }
        if let Some(group) = self.stream_group_pin.get(&stream_id) {
            if let Some(p) = self.links.values().find(|p| p.healthy && p.group == *group) {
                return Some(p.link_id);
            }
        }
        self.links
            .values()
            .find(|p| p.healthy)
            .map(|p| p.link_id)
    }

    pub(crate) fn remove_stream(&mut self, stream_id: u32) {
        self.stream_affinity.remove(&stream_id);
        self.stream_group_pin.remove(&stream_id);
    }

    pub(crate) fn group_queued_bytes(&self, group: &str) -> u64 {
        self.links
            .values()
            .filter(|p| p.healthy && p.group == group)
            .map(|p| p.queued_bytes.load(Ordering::Acquire))
            .min()
            .unwrap_or(0)
    }

    pub(crate) fn group_link_ids(&self, group: &str) -> Vec<u64> {
        self.links
            .values()
            .filter(|p| p.healthy && p.group == group)
            .map(|p| p.link_id)
            .collect()
    }

    pub(crate) fn healthy_groups(&self) -> Vec<String> {
        self.links
            .values()
            .filter(|p| p.healthy)
            .map(|p| p.group.to_string())
            .collect()
    }

    pub(crate) fn path_infos(&mut self, now: Instant) -> Vec<PathInfo> {
        let prefer = &self.policy_prefer;
        let mut out: Vec<(bool, f64, PathInfo)> = self
            .links
            .values_mut()
            .map(|p| {
                let bonus = if prefer
                    .first()
                    .is_some_and(|pref| p.transport.policy_path() == Some(pref.as_str()))
                {
                    -1.0
                } else {
                    -(p.transport.priority() as f64) * 0.005
                };
                (p.healthy, bonus, p.to_path_info(now))
            })
            .collect();
        out.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.transport.as_str().cmp(b.2.transport.as_str()))
        });
        out.into_iter().map(|(_, _, info)| info).collect()
    }
}

#[derive(Debug)]
struct SentMeta {
    seq: u64,
    sent_at: Instant,
    link_id: u64,
    bytes: usize,
    retransmitted: bool,
}

#[derive(Debug)]
struct DomainTx {
    replay: OutboundReplayBuffer,
    sent_meta: VecDeque<SentMeta>,
    closed_seq: Option<u64>,
    last_link_id: Option<u64>,
}

impl DomainTx {
    fn new(max_replay_bytes: usize) -> Self {
        Self {
            replay: OutboundReplayBuffer::new(max_replay_bytes),
            sent_meta: VecDeque::new(),
            closed_seq: None,
            last_link_id: None,
        }
    }

    fn stamp_and_record(&mut self, frame: Frame, link_id: u64, now: Instant) -> Frame {
        let is_close = frame.frame_type == FrameType::StreamClose;
        let bytes = frame_accounted_bytes(&frame);
        let sequenced = self.replay.stamp_and_record(frame);
        let seq = sequenced.seq;
        if is_close {
            self.closed_seq = Some(seq);
        }
        self.last_link_id = Some(link_id);
        self.sent_meta.push_back(SentMeta {
            seq,
            sent_at: now,
            link_id,
            bytes,
            retransmitted: false,
        });
        sequenced
    }

    /// Returns `(freed_count, acked_bytes_per_link, rtt_samples_ms_per_link)`.
    fn on_ack(
        &mut self,
        ack_seq: u64,
        now: Instant,
        link_last_ack_at: &mut HashMap<u64, Instant>,
    ) -> (usize, Vec<(u64, u64)>, Vec<(u64, f64)>) {
        let freed = self.replay.on_ack(ack_seq);
        let mut acked_bytes: Vec<(u64, u64)> = Vec::new();
        let mut rtt_samples: Vec<(u64, f64)> = Vec::new();
        while let Some(front) = self.sent_meta.front() {
            if front.seq <= ack_seq {
                let meta = self.sent_meta.pop_front().unwrap();
                link_last_ack_at.insert(meta.link_id, now);
                if !meta.retransmitted {
                    acked_bytes.push((meta.link_id, meta.bytes as u64));
                    let rtt_ms = now.duration_since(meta.sent_at).as_secs_f64() * 1000.0;
                    rtt_samples.push((meta.link_id, rtt_ms));
                }
            } else {
                break;
            }
        }
        (freed, acked_bytes, rtt_samples)
    }

    fn prepare_replay(&mut self, remote_last_rx_seq: u64) -> usize {
        let count = self.replay.prepare_replay(remote_last_rx_seq);
        let acked = self.replay.acked_seq();
        while self.sent_meta.front().is_some_and(|meta| meta.seq <= acked) {
            self.sent_meta.pop_front();
        }
        for meta in &mut self.sent_meta {
            meta.retransmitted = true;
        }
        count
    }

    fn probe_oldest_unacked(&mut self) -> usize {
        let queued = self.replay.probe_oldest_unacked();
        if queued > 0 {
            for meta in &mut self.sent_meta {
                meta.retransmitted = true;
            }
        }
        queued
    }

    fn is_done_and_acked(&self) -> bool {
        self.closed_seq
            .is_some_and(|c| self.replay.acked_seq() >= c && self.replay.unacked_count() == 0)
    }

    fn has_unacked_on_link(&self, link_id: u64) -> bool {
        self.sent_meta.iter().any(|m| m.link_id == link_id)
            || (self.last_link_id == Some(link_id) && self.replay.unacked_count() > 0)
    }

    fn record_replay_sent(&mut self, seq: u64, link_id: u64, now: Instant) {
        self.last_link_id = Some(link_id);
        if let Some(meta) = self.sent_meta.iter_mut().find(|m| m.seq == seq) {
            meta.link_id = link_id;
            meta.sent_at = now;
            meta.retransmitted = true;
        }
    }
}

/// Domain-scoped reliable session state for `multipath_v1`.
///
/// Lane 0 (`domain == 0`) carries `DATA`, `REQ`, `RESP` with its own sequence space.
/// Each stream (`domain == stream_id != 0`) has its own independent sequence space,
/// preventing head-of-line blocking between streams and control/RPC traffic.
#[derive(Debug)]
pub(crate) struct MultipathReliableState {
    max_replay_bytes: usize,
    lane0_tx: DomainTx,
    stream_tx: HashMap<u32, DomainTx>,
    lane0_rx: InboundReorderBuffer,
    stream_rx: HashMap<u32, InboundReorderBuffer>,
    pub(crate) req_dedup: ReqDedupCache,
    /// Pending immediate ACKs queued for transmission (`domain -> (ack_seq, preferred_link_id)`).
    immediate_acks: BTreeMap<u32, (u64, Option<u64>)>,
    /// Last physical link that delivered an inbound frame for each domain (`domain -> link_id`).
    /// Routing domain ACKs back over the link that just proved alive avoids sending ACKs into a
    /// half-open blackhole on another link while keeping per-link RTT measurements accurate.
    domain_last_rx_link: HashMap<u32, u64>,
    /// Tombstones for recently finished inbound streams (`domain -> (final_seq, closed_at)`),
    /// ensuring late duplicate tail frames after a lost final ACK are dropped and re-ACKed
    /// without instantiating a fresh `InboundReorderBuffer`.
    recently_closed_streams: HashMap<u32, (u64, Instant)>,
    /// Last timestamp any domain freed an ACKed frame that had been sent on `link_id`.
    /// Prevents false link evictions when one stream is queued behind another active stream
    /// on the same healthy physical link.
    link_last_ack_at: HashMap<u64, Instant>,
}

impl MultipathReliableState {
    pub(crate) fn new(max_replay_bytes: usize) -> Self {
        Self {
            max_replay_bytes: max_replay_bytes.max(64 * 1024),
            lane0_tx: DomainTx::new(max_replay_bytes),
            stream_tx: HashMap::new(),
            lane0_rx: InboundReorderBuffer::new(),
            stream_rx: HashMap::new(),
            req_dedup: ReqDedupCache::default(),
            immediate_acks: BTreeMap::new(),
            domain_last_rx_link: HashMap::new(),
            recently_closed_streams: HashMap::new(),
            link_last_ack_at: HashMap::new(),
        }
    }

    fn record_closed_stream(&mut self, domain: u32, final_seq: u64, now: Instant) {
        self.recently_closed_streams.insert(domain, (final_seq, now));
        if self.recently_closed_streams.len() > CLOSED_STREAM_TOMBSTONE_MAX {
            self.recently_closed_streams.retain(|_, (_, closed_at)| {
                now.saturating_duration_since(*closed_at) < CLOSED_STREAM_TOMBSTONE_TTL
            });
            while self.recently_closed_streams.len() > CLOSED_STREAM_TOMBSTONE_MAX {
                let Some(oldest_key) = self
                    .recently_closed_streams
                    .iter()
                    .min_by_key(|(_, (_, closed_at))| *closed_at)
                    .map(|(&k, _)| k)
                else {
                    break;
                };
                self.recently_closed_streams.remove(&oldest_key);
            }
        }
    }

    pub(crate) fn total_unacked_bytes(&self) -> usize {
        self.lane0_tx.replay.unacked_bytes()
            + self
                .stream_tx
                .values()
                .map(|d| d.replay.unacked_bytes())
                .sum::<usize>()
    }

    pub(crate) fn can_fit_new_high(&self, bytes: usize) -> bool {
        self.lane0_tx.replay.can_fit_new_high(bytes)
    }

    pub(crate) fn link_unacked_bytes(&self, link_ids: &[u64]) -> u64 {
        if link_ids.is_empty() {
            return 0;
        }
        let mut total = 0u64;
        for dom in self.stream_tx.values() {
            for m in &dom.sent_meta {
                if link_ids.contains(&m.link_id) {
                    total = total.saturating_add(m.bytes as u64);
                }
            }
        }
        total
    }

    pub(crate) fn can_fit_new_bulk(&self, stream_id: u32, bytes: usize, active_links: usize) -> bool {
        let total = self.total_unacked_bytes();
        if total == 0 {
            return true;
        }
        let total_cap = self.max_replay_bytes.saturating_mul(active_links.max(1));
        if total.saturating_add(bytes) > total_cap {
            return false;
        }
        self.stream_tx
            .get(&stream_id)
            .is_none_or(|d| d.replay.can_fit_new_bulk(bytes))
    }

    pub(crate) fn stamp_and_record(&mut self, frame: Frame, link_id: u64, now: Instant) -> Frame {
        if !frame.is_reliable_business_frame() {
            return frame;
        }
        let domain = frame_domain(&frame);
        if domain == 0 {
            self.lane0_tx.stamp_and_record(frame, link_id, now)
        } else {
            let cap = self.max_replay_bytes;
            let entry = self
                .stream_tx
                .entry(domain)
                .or_insert_with(|| DomainTx::new(cap));
            entry.stamp_and_record(frame, link_id, now)
        }
    }

    /// Processes an incoming `ACK(domain_stream_id, ack_seq)`.
    /// Returns `(freed_frames, out_of_range, acked_bytes_per_link, rtt_samples_per_link, finished_stream)`.
    pub(crate) fn on_ack(
        &mut self,
        domain: u32,
        ack_seq: u64,
        now: Instant,
    ) -> (usize, bool, Vec<(u64, u64)>, Vec<(u64, f64)>, Option<u32>) {
        if domain == 0 {
            if ack_seq > self.lane0_tx.replay.last_sent_seq() {
                return (0, true, Vec::new(), Vec::new(), None);
            }
            let (freed, bytes, rtts) =
                self.lane0_tx
                    .on_ack(ack_seq, now, &mut self.link_last_ack_at);
            (freed, false, bytes, rtts, None)
        } else {
            let Some(dom) = self.stream_tx.get_mut(&domain) else {
                return (0, false, Vec::new(), Vec::new(), None);
            };
            if ack_seq > dom.replay.last_sent_seq() {
                return (0, true, Vec::new(), Vec::new(), None);
            }
            let (freed, bytes, rtts) = dom.on_ack(ack_seq, now, &mut self.link_last_ack_at);
            let finished = if dom.is_done_and_acked() {
                self.stream_tx.remove(&domain);
                Some(domain)
            } else {
                None
            };
            (freed, false, bytes, rtts, finished)
        }
    }

    /// Processes an inbound sequenced frame in its own domain (`0` or `stream_id`).
    /// Returns `(ready_ordered_frames, delivered_bytes)`.
    #[cfg(test)]
    fn on_inbound_frame(&mut self, frame: Frame, link_id: u64) -> (Vec<Frame>, u64) {
        let frames = self.on_received(ReceivedFrame { frame, group: None }, link_id);
        let bytes = frames.iter().map(|f| frame_accounted_bytes(f) as u64).sum();
        (
            frames.into_iter().map(|received| received.frame).collect(),
            bytes,
        )
    }

    pub(crate) fn on_received(&mut self, frame: ReceivedFrame, link_id: u64) -> Vec<ReceivedFrame> {
        let domain = frame_domain(&frame);
        if domain != 0 {
            if let Some(&(final_seq, closed_at)) = self.recently_closed_streams.get(&domain) {
                if closed_at.elapsed() < CLOSED_STREAM_TOMBSTONE_TTL {
                    if frame.seq <= final_seq {
                        self.queue_immediate_ack(domain, final_seq, Some(link_id));
                        return Vec::new();
                    }
                } else {
                    self.recently_closed_streams.remove(&domain);
                }
            }
        }
        self.domain_last_rx_link.insert(domain, link_id);
        let (ready, ack_now, rx_seq) = if domain == 0 {
            let (r, ack_now) = self.lane0_rx.on_received(frame);
            (r, ack_now, self.lane0_rx.last_contiguous_seq())
        } else {
            let buf = self
                .stream_rx
                .entry(domain)
                .or_insert_with(InboundReorderBuffer::new);
            let (r, ack_now) = buf.on_received(frame);
            let seq = buf.last_contiguous_seq();
            let stream_finished = r.iter().any(|f| f.frame_type == FrameType::StreamClose);
            if stream_finished {
                self.stream_rx.remove(&domain);
                self.domain_last_rx_link.remove(&domain);
                self.record_closed_stream(domain, seq, Instant::now());
                self.queue_immediate_ack(domain, seq, Some(link_id));
                return r;
            }
            (r, ack_now, seq)
        };
        if ack_now {
            self.queue_immediate_ack(domain, rx_seq, Some(link_id));
        }
        ready
    }

    /// Records an immediate ACK for a domain (`preferred_link_id` routes back over the proven-alive link).
    pub(crate) fn queue_immediate_ack(
        &mut self,
        domain: u32,
        ack_seq: u64,
        preferred_link_id: Option<u64>,
    ) {
        self.immediate_acks
            .entry(domain)
            .and_modify(|(cur_seq, cur_link)| {
                if ack_seq >= *cur_seq {
                    *cur_seq = ack_seq;
                    if preferred_link_id.is_some() {
                        *cur_link = preferred_link_id;
                    }
                }
            })
            .or_insert((ack_seq, preferred_link_id));
    }

    pub(crate) fn has_immediate_acks(&self) -> bool {
        !self.immediate_acks.is_empty()
    }

    pub(crate) fn take_immediate_acks(&mut self) -> Vec<(u32, u64, Option<u64>)> {
        if self.immediate_acks.is_empty() {
            return Vec::new();
        }
        let raw = std::mem::take(&mut self.immediate_acks);
        let mut out = Vec::with_capacity(raw.len());
        for (domain, (seq, pref_link)) in raw {
            if domain == 0 {
                self.lane0_rx.mark_ack_sent(seq);
            } else if let Some(buf) = self.stream_rx.get_mut(&domain) {
                buf.mark_ack_sent(seq);
            }
            let link = pref_link.or_else(|| self.domain_last_rx_link.get(&domain).copied());
            out.push((domain, seq, link));
        }
        out
    }

    pub(crate) fn has_pending_periodic_ack(&self) -> bool {
        self.lane0_rx.has_pending_ack()
            || self.stream_rx.values().any(|b| b.has_pending_ack())
    }

    pub(crate) fn take_pending_periodic_acks(&mut self) -> Vec<(u32, u64, Option<u64>)> {
        let mut out = Vec::new();
        if let Some(seq) = self.lane0_rx.take_pending_periodic_ack() {
            out.push((0, seq, self.domain_last_rx_link.get(&0).copied()));
        }
        for (&domain, buf) in &mut self.stream_rx {
            if let Some(seq) = buf.take_pending_periodic_ack() {
                out.push((domain, seq, self.domain_last_rx_link.get(&domain).copied()));
            }
        }
        out
    }

    pub(crate) fn stream_acked_seq(&self, domain: u32) -> u64 {
        self.stream_tx.get(&domain).map_or(0, |tx| tx.replay.acked_seq())
    }

    pub(crate) fn lane0_rx_seq(&self) -> u64 {
        self.lane0_rx.last_contiguous_seq()
    }

    pub(crate) fn stream_rx_seqs(&self) -> BTreeMap<u32, u64> {
        self.stream_rx
            .iter()
            .filter_map(|(&id, buf)| {
                let s = buf.last_contiguous_seq();
                (s > 0).then_some((id, s))
            })
            .collect()
    }

    pub(crate) fn prepare_domain_replay_from_acked(&mut self, domain: u32) -> usize {
        if domain == 0 {
            let acked = self.lane0_tx.replay.acked_seq();
            self.lane0_tx.prepare_replay(acked)
        } else if let Some(dom) = self.stream_tx.get_mut(&domain) {
            let acked = dom.replay.acked_seq();
            dom.prepare_replay(acked)
        } else {
            0
        }
    }

    pub(crate) fn queue_all_immediate_acks(&mut self) {
        let lane0 = self.lane0_rx.last_contiguous_seq();
        if lane0 > 0 {
            self.queue_immediate_ack(0, lane0, None);
        }
        let sids: Vec<(u32, u64)> = self
            .stream_rx
            .iter()
            .filter_map(|(&sid, buf)| {
                let seq = buf.last_contiguous_seq();
                (seq > 0).then_some((sid, seq))
            })
            .collect();
        for (sid, seq) in sids {
            self.queue_immediate_ack(sid, seq, None);
        }
    }

    pub(crate) fn prepare_replays_for_evicted_link(&mut self, evicted_link_id: u64) -> usize {
        self.link_last_ack_at.remove(&evicted_link_id);
        let mut total = 0;
        if self.lane0_tx.has_unacked_on_link(evicted_link_id) {
            let acked = self.lane0_tx.replay.acked_seq();
            total += self.lane0_tx.prepare_replay(acked);
        } else if self.lane0_tx.replay.unacked_count() > 0 {
            // An ACK for lane 0 may have been in flight on the evicted link; send a 1-frame probe.
            total += self.lane0_tx.probe_oldest_unacked();
        }
        for dom in self.stream_tx.values_mut() {
            if dom.has_unacked_on_link(evicted_link_id) {
                let acked = dom.replay.acked_seq();
                total += dom.prepare_replay(acked);
            } else if dom.replay.unacked_count() > 0 {
                // An ACK for this stream may have been in flight on the evicted link; send a 1-frame probe.
                total += dom.probe_oldest_unacked();
            }
        }
        total
    }

    pub(crate) fn prepare_all_replays(
        &mut self,
        lane0_remote_rx: u64,
        stream_remote_rx: &BTreeMap<u32, u64>,
    ) -> usize {
        let mut total = self.lane0_tx.prepare_replay(lane0_remote_rx);
        for (&sid, dom) in &mut self.stream_tx {
            let rx = stream_remote_rx
                .get(&sid)
                .copied()
                .unwrap_or_else(|| dom.replay.acked_seq());
            total += dom.prepare_replay(rx);
        }
        total
    }

    pub(crate) fn has_pending_replay_for(&self, domain: u32) -> bool {
        if domain == 0 {
            self.lane0_tx.replay.has_pending_replay()
        } else {
            self.stream_tx
                .get(&domain)
                .is_some_and(|d| d.replay.has_pending_replay())
        }
    }

    pub(crate) fn pop_next_replay(&mut self, blocked: &HashSet<u32>) -> Option<(u32, Frame)> {
        if !blocked.contains(&0) {
            if let Some(frame) = self.lane0_tx.replay.pop_replay() {
                return Some((0, frame));
            }
        }
        let domain = self.stream_tx.iter().filter_map(|(&sid, tx)| {
            (!blocked.contains(&sid) && tx.replay.has_pending_replay()).then_some(sid)
        }).min()?;
        self.stream_tx.get_mut(&domain)?.replay.pop_replay().map(|frame| (domain, frame))
    }

    pub(crate) fn record_replay_sent(
        &mut self,
        domain: u32,
        seq: u64,
        link_id: u64,
        now: Instant,
    ) {
        if domain == 0 {
            self.lane0_tx.record_replay_sent(seq, link_id, now);
        } else if let Some(dom) = self.stream_tx.get_mut(&domain) {
            dom.record_replay_sent(seq, link_id, now);
        }
    }

    fn link_recently_acked(&self, link_id: u64, ack_stall_timeout: Duration, now: Instant) -> bool {
        self.link_last_ack_at
            .get(&link_id)
            .is_some_and(|&t| now.saturating_duration_since(t) < ack_stall_timeout)
    }

    pub(crate) fn last_ack_at(&self, link_id: u64) -> Option<Instant> {
        self.link_last_ack_at.get(&link_id).copied()
    }

    /// A duplicate of the oldest frame requests a fresh cumulative ACK without
    /// delivering the business operation twice. Use at most one per active domain.
    pub(crate) fn probe_unacknowledged(&mut self) {
        self.lane0_tx.probe_oldest_unacked();
        for domain in self.stream_tx.values_mut() {
            domain.probe_oldest_unacked();
        }
    }

    /// Returns any active links that have an unacked frame stalled beyond `ack_stall_timeout`
    /// AND have not received ACK progress on any other domain within `ack_stall_timeout`.
    pub(crate) fn stalled_links(
        &self,
        ack_stall_timeout: Duration,
        active_link_ids: &[u64],
    ) -> Vec<u64> {
        let now = Instant::now();
        let mut out = Vec::new();
        if self
            .lane0_tx
            .replay
            .stall_duration()
            .is_some_and(|d| d >= ack_stall_timeout)
        {
            if let Some(meta) = self.lane0_tx.sent_meta.front() {
                if active_link_ids.contains(&meta.link_id)
                    && !self.link_recently_acked(meta.link_id, ack_stall_timeout, now)
                    && !out.contains(&meta.link_id)
                {
                    out.push(meta.link_id);
                }
            }
        }
        for dom in self.stream_tx.values() {
            if dom
                .replay
                .stall_duration()
                .is_some_and(|d| d >= ack_stall_timeout)
            {
                if let Some(meta) = dom.sent_meta.front() {
                    if active_link_ids.contains(&meta.link_id)
                        && !self.link_recently_acked(meta.link_id, ack_stall_timeout, now)
                        && !out.contains(&meta.link_id)
                    {
                        out.push(meta.link_id);
                    }
                }
            }
        }
        out
    }

    pub(crate) fn next_stall_deadline(
        &self,
        ack_stall_timeout: Duration,
        active_link_ids: &[u64],
    ) -> Option<Instant> {
        let domain_deadline = |dom: &DomainTx| -> Option<Instant> {
            let meta = dom.sent_meta.front()?;
            if !active_link_ids.contains(&meta.link_id) {
                return None;
            }
            let dom_dl = dom.replay.stall_deadline(ack_stall_timeout)?;
            let effective_dl = match self.link_last_ack_at.get(&meta.link_id) {
                Some(&last_ack) => dom_dl.max(last_ack + ack_stall_timeout),
                None => dom_dl,
            };
            Some(effective_dl)
        };
        let mut earliest = domain_deadline(&self.lane0_tx);
        for dom in self.stream_tx.values() {
            if let Some(dl) = domain_deadline(dom) {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(dl),
                    None => dl,
                });
            }
        }
        earliest
    }
}

/// Encodes a monotonic microsecond timestamp for `PING` RTT probing (8 bytes, big-endian).
pub(crate) fn encode_ping_probe(origin: Instant, now: Instant) -> bytes::Bytes {
    let micros = now.duration_since(origin).as_micros() as u64;
    bytes::Bytes::copy_from_slice(&micros.to_be_bytes())
}

/// Parses an echoed `PONG` probe payload into an RTT sample in milliseconds.
pub(crate) fn decode_pong_rtt_ms(origin: Instant, now: Instant, payload: &[u8]) -> Option<f64> {
    if payload.len() != 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    buf.copy_from_slice(payload);
    let sent_micros = u64::from_be_bytes(buf);
    let now_micros = now.duration_since(origin).as_micros() as u64;
    if now_micros < sent_micros {
        return None;
    }
    let delta_us = now_micros - sent_micros;
    if delta_us > 30_000_000 {
        return None;
    }
    Some((delta_us as f64) / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    #[test]
    fn domain_scoped_sequencing_isolates_lane0_and_streams() {
        let now = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);
        let mut rx = MultipathReliableState::new(1024 * 1024);

        // Stream 1 sends OPEN (seq 1) and CHUNK (seq 2); CHUNK 1 arrives first (gap at seq 1).
        let open1 = tx.stamp_and_record(
            Frame {
                stream_id: 1,
                ..Frame::new(FrameType::StreamOpen)
            },
            10,
            now,
        );
        let chunk1 = tx.stamp_and_record(
            Frame {
                stream_id: 1,
                payload: Bytes::from_static(b"chunk"),
                ..Frame::new(FrameType::StreamChunk)
            },
            10,
            now,
        );
        assert_eq!(open1.seq, 1);
        assert_eq!(chunk1.seq, 2);

        // Lane 0 sends REQ (seq 1) on another link.
        let req = tx.stamp_and_record(
            Frame {
                req_id: 7,
                payload: Bytes::from_static(b"hi"),
                ..Frame::new(FrameType::Req)
            },
            20,
            now,
        );
        assert_eq!(req.seq, 1);

        // Receiver gets out-of-order stream chunk (blocked waiting for seq 1) AND Lane 0 REQ.
        let (r1, _) = rx.on_inbound_frame(chunk1, 10);
        assert!(r1.is_empty(), "stream chunk seq 2 waits for stream seq 1");
        let (r_req, _) = rx.on_inbound_frame(req, 20);
        assert_eq!(
            r_req.len(),
            1,
            "Lane 0 REQ MUST NOT be head-of-line blocked by missing stream frame"
        );
        assert_eq!(r_req[0].req_id, 7);

        // Now stream 1 seq 1 arrives -> delivers both seq 1 and seq 2.
        let (r_stream, _) = rx.on_inbound_frame(open1, 10);
        assert_eq!(r_stream.len(), 2);
        assert_eq!(r_stream[0].frame_type, FrameType::StreamOpen);
        assert_eq!(r_stream[1].frame_type, FrameType::StreamChunk);
    }

    #[test]
    fn req_dedup_cache_is_bounded_and_idempotent() {
        let mut dedup = ReqDedupCache::new(16);
        assert!(dedup.check_and_record(1));
        assert!(!dedup.check_and_record(1));
        for i in 2..=20 {
            assert!(dedup.check_and_record(i));
        }
        // ID 1 was evicted after exceeding capacity 16.
        assert!(dedup.check_and_record(1));
        assert!(!dedup.check_and_record(20));
    }

    #[test]
    fn scheduler_routes_lane0_to_lowest_latency_and_hysteresis_prevents_stream_ping_pong() {
        let mut sched = LinkScheduler::new(Vec::new());
        let q_usb = Arc::new(AtomicU64::new(0));
        let q_lan = Arc::new(AtomicU64::new(0));
        sched.add_link(1, TransportKind::Adb, "usb".into(), q_usb.clone());
        sched.add_link(2, TransportKind::Lan, "lan".into(), q_lan.clone());

        let t0 = Instant::now();
        sched.record_rtt_ms(1, 2.0, t0);
        sched.record_rtt_ms(2, 8.0, t0);
        // Initially USB is faster.
        assert_eq!(sched.select_lane0_link(t0), Some(1));
        assert_eq!(sched.select_stream_link(101, t0), Some((1, false)));

        // USB backlog swells (2 MB queued at 1 MB/s -> ~2000ms drain), LAN is empty -> Lane 0 jumps to LAN!
        q_usb.store(2 * 1024 * 1024, Ordering::Release);
        assert_eq!(sched.select_lane0_link(t0), Some(2));

        // Brief degradation (< 3s): stream 101 stays pinned to link 1 (no ping-pong!).
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(sched.select_stream_link(101, t1), Some((1, false)));

        // Sustained degradation (>= 3s): stream 101 migrates smoothly to link 2!
        let t2 = t0 + Duration::from_secs(4);
        assert_eq!(sched.select_stream_link(101, t2), Some((2, true)));
    }

    #[test]
    fn evicted_link_probes_other_domains_for_lost_acks() {
        let now = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);

        // Stream 1 sent on link 1 (USB); stream 2 sent on link 2 (Wi-Fi).
        let s1_f1 = tx.stamp_and_record(
            Frame {
                stream_id: 1,
                payload: Bytes::from(vec![1u8; 64 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            1,
            now,
        );
        let _s1_f2 = tx.stamp_and_record(
            Frame {
                stream_id: 1,
                payload: Bytes::from(vec![2u8; 64 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            1,
            now,
        );
        let s2_f1 = tx.stamp_and_record(
            Frame {
                stream_id: 2,
                payload: Bytes::from(vec![3u8; 64 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            2,
            now,
        );

        // Evict link 2 (Wi-Fi): stream 2 replays all its frames AND stream 1 queues a 1-frame
        // probe in case stream 1's ACK was lost in flight on link 2!
        let queued = tx.prepare_replays_for_evicted_link(2);
        assert_eq!(queued, 2);

        let r1 = tx.pop_next_replay(&HashSet::new()).expect("stream 1 probe");
        assert_eq!(r1.0, 1);
        assert_eq!(r1.1.seq, s1_f1.seq);
        let r2 = tx.pop_next_replay(&HashSet::new()).expect("stream 2 full replay");
        assert_eq!(r2.0, 2);
        assert_eq!(r2.1.seq, s2_f1.seq);
        assert!(tx.pop_next_replay(&HashSet::new()).is_none());
    }

    #[test]
    fn partial_resume_leaves_only_the_new_link_in_stall_detection() {
        let now = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);
        let frame = Frame { stream_id: 3, ..Frame::new(FrameType::StreamChunk) };
        tx.stamp_and_record(frame.clone(), 1, now);
        tx.stamp_and_record(frame, 1, now);
        assert_eq!(tx.prepare_all_replays(0, &BTreeMap::from([(3, 1)])), 1);
        let (domain, replay) = tx.pop_next_replay(&HashSet::new()).unwrap();
        tx.record_replay_sent(domain, replay.seq, 2, now);
        assert_eq!(tx.link_unacked_bytes(&[1]), 0);
        assert_eq!(tx.stalled_links(Duration::ZERO, &[2]), vec![2]);
    }

    #[test]
    fn record_replay_sent_updates_link_id_and_filters_evicted_links() {
        let now = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);

        let f1 = tx.stamp_and_record(
            Frame {
                stream_id: 3,
                payload: Bytes::from(vec![7u8; 32 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            1,
            now,
        );
        assert_eq!(tx.link_unacked_bytes(&[1]), frame_accounted_bytes(&f1) as u64);
        assert_eq!(tx.link_unacked_bytes(&[2]), 0);

        // Evict link 1; active links are now [2, 3].
        assert_eq!(tx.prepare_replays_for_evicted_link(1), 1);

        // Before replay is sent onto link 2, evicted link 1 must NOT appear in stalled_links
        // or produce a past stall deadline for active links [2, 3].
        assert!(tx.stalled_links(Duration::ZERO, &[2, 3]).is_empty());
        assert!(tx.next_stall_deadline(Duration::ZERO, &[2, 3]).is_none());

        // Pop replay and dispatch it on link 2.
        let (dom, replayed) = tx.pop_next_replay(&HashSet::new()).expect("replayed frame");
        assert_eq!(dom, 3);
        assert_eq!(replayed.seq, f1.seq);
        tx.record_replay_sent(dom, replayed.seq, 2, Instant::now());

        // Accounting and stall detection now track link 2 instead of evicted link 1.
        assert_eq!(tx.link_unacked_bytes(&[1]), 0);
        assert_eq!(tx.link_unacked_bytes(&[2]), frame_accounted_bytes(&f1) as u64);
        assert_eq!(tx.stalled_links(Duration::ZERO, &[2, 3]), vec![2]);
        assert!(tx.next_stall_deadline(Duration::from_millis(500), &[2, 3]).is_some());
        // If link 2 is also evicted (only [3] active), link 2 is ignored too.
        assert!(tx.stalled_links(Duration::ZERO, &[3]).is_empty());
        assert!(tx.next_stall_deadline(Duration::ZERO, &[3]).is_none());
    }

    #[test]
    fn stream_close_tombstone_re_acks_late_tail_duplicates_without_new_reorder_buffer() {
        let now = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);
        let mut rx = MultipathReliableState::new(1024 * 1024);

        let open = tx.stamp_and_record(
            Frame {
                stream_id: 9,
                ..Frame::new(FrameType::StreamOpen)
            },
            1,
            now,
        );
        let chunk = tx.stamp_and_record(
            Frame {
                stream_id: 9,
                payload: Bytes::from_static(b"hello"),
                ..Frame::new(FrameType::StreamChunk)
            },
            1,
            now,
        );
        let close = tx.stamp_and_record(
            Frame {
                stream_id: 9,
                ..Frame::new(FrameType::StreamClose)
            },
            1,
            now,
        );
        assert_eq!(close.seq, 3);

        // Deliver stream normally through StreamClose.
        assert_eq!(rx.on_inbound_frame(open, 1).0.len(), 1);
        assert_eq!(rx.on_inbound_frame(chunk.clone(), 1).0.len(), 1);
        let (closed_ready, _) = rx.on_inbound_frame(close.clone(), 1);
        assert_eq!(closed_ready.len(), 1);
        assert_eq!(closed_ready[0].frame_type, FrameType::StreamClose);
        assert!(!rx.stream_rx.contains_key(&9));
        let initial_acks = rx.take_immediate_acks();
        assert_eq!(initial_acks, vec![(9, 3, Some(1))]);

        // Suppose the initial ACK was lost and the sender replays StreamClose (and an older chunk)
        // over backup link 2: tombstone must drop both silently, re-ACK final_seq=3 on link 2,
        // and NEVER instantiate a fresh InboundReorderBuffer in `stream_rx`.
        let (dup_chunk, dup_bytes) = rx.on_inbound_frame(chunk, 2);
        assert!(dup_chunk.is_empty());
        assert_eq!(dup_bytes, 0);
        assert!(!rx.stream_rx.contains_key(&9));
        assert_eq!(rx.take_immediate_acks(), vec![(9, 3, Some(2))]);

        let (dup_close, dup_close_bytes) = rx.on_inbound_frame(close, 2);
        assert!(dup_close.is_empty());
        assert_eq!(dup_close_bytes, 0);
        assert!(!rx.stream_rx.contains_key(&9));
        assert_eq!(rx.take_immediate_acks(), vec![(9, 3, Some(2))]);
    }

    #[test]
    fn per_link_ack_progress_prevents_false_eviction_across_streams() {
        let t0 = Instant::now();
        let mut tx = MultipathReliableState::new(1024 * 1024);

        // Both stream 1 and stream 2 send frames on link 2 (Wi-Fi).
        let s1_f1 = tx.stamp_and_record(
            Frame {
                stream_id: 1,
                payload: Bytes::from(vec![1u8; 16 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            2,
            t0,
        );
        let _s2_f1 = tx.stamp_and_record(
            Frame {
                stream_id: 2,
                payload: Bytes::from(vec![2u8; 16 * 1024]),
                ..Frame::new(FrameType::StreamChunk)
            },
            2,
            t0,
        );

        // Wait past a short stall timeout (30ms) so stream 2's domain timer has elapsed.
        let stall_timeout = Duration::from_millis(30);
        std::thread::sleep(Duration::from_millis(40));

        // Before any ACK arrives on link 2, link 2 IS stalled.
        assert_eq!(tx.stalled_links(stall_timeout, &[1, 2]), vec![2]);

        // Now stream 1 receives an ACK on link 2: link 2 just proved alive!
        let ack_time = Instant::now();
        let (freed, _, _, _, _) = tx.on_ack(1, s1_f1.seq, ack_time);
        assert_eq!(freed, 1);

        // Even though stream 2's domain timer is still > 30ms old, link 2 MUST NOT be evicted
        // because link 2 just had ACK progress on stream 1!
        assert!(tx.stalled_links(stall_timeout, &[1, 2]).is_empty());
        // And `next_stall_deadline` advances to `ack_time + stall_timeout` (no busy spin!).
        let dl = tx
            .next_stall_deadline(stall_timeout, &[1, 2])
            .expect("deadline for unacked stream 2");
        assert!(dl >= ack_time + stall_timeout);

        // If link 2 subsequently goes silent past `stall_timeout`, it is evicted promptly.
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(tx.stalled_links(stall_timeout, &[1, 2]), vec![2]);
    }
}
