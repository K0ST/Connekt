use crate::protocol::Frame;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Local arrival context travels with a frame through reordering and is never serialized.
#[derive(Debug)]
pub(crate) struct ReceivedFrame {
    pub frame: Frame,
    pub group: Option<std::sync::Arc<str>>,
}

impl std::ops::Deref for ReceivedFrame {
    type Target = Frame;
    fn deref(&self) -> &Frame {
        &self.frame
    }
}

/// Default per-peer outbound replay buffer byte cap (4 MiB).
pub const DEFAULT_REPLAY_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Default grace window to keep a reliable session alive after its last physical link closes.
pub const DEFAULT_SESSION_RESUME_TIMEOUT: Duration = Duration::from_secs(10);
/// Default threshold without any ACK progress before treating an active link with a standby
/// backup as a half-open blackhole and failing over immediately.
pub const DEFAULT_ACK_STALL_TIMEOUT: Duration = Duration::from_millis(800);
/// Send an immediate cumulative ACK every N contiguous sequenced business frames.
pub const ACK_EVERY_N_FRAMES: usize = 8;
/// Flush pending ACK progress periodically so single small frames are ACKed promptly.
pub const ACK_FLUSH_INTERVAL: Duration = Duration::from_millis(20);
/// Hard cap on buffered out-of-order frames to bound receiver memory.
pub const MAX_REORDER_BUFFER_FRAMES: usize = 512;
/// Default hard cap on total buffered out-of-order payload/header bytes per session (16 MiB).
pub const DEFAULT_MAX_REORDER_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Extra byte headroom reserved so high-priority small frames can still transmit when bulk
/// traffic hits `max_replay_bytes`.
const HIGH_PRIORITY_REPLAY_HEADROOM: usize = 512 * 1024;

#[inline]
pub(crate) fn frame_accounted_bytes(frame: &Frame) -> usize {
    frame.payload.len().saturating_add(frame.header.len()).max(1)
}

#[derive(Debug, Clone)]
struct BufferedFrame {
    seq: u64,
    frame: Frame,
    bytes: usize,
    sent_at: Instant,
}

/// Sender-side bounded replay ring buffer for zero-loss transport migration.
///
/// Every reliable business frame (`DATA`, `REQ`, `RESP`, `STREAM_*`) is stamped with a monotonic
/// session `seq` and retained here until acknowledged via cumulative `ACK(ack_seq)`. On USB/Wi-Fi
/// failover or session resume, [`prepare_replay`](Self::prepare_replay) queues all unacknowledged
/// frames in strict ascending `seq` order for immediate retransmission on the new transport pipe.
#[derive(Debug)]
pub struct OutboundReplayBuffer {
    next_seq: u64,
    acked_seq: u64,
    unacked: VecDeque<BufferedFrame>,
    unacked_bytes: usize,
    pending_replay: VecDeque<Frame>,
    max_replay_bytes: usize,
    last_ack_progress_at: Instant,
}

impl OutboundReplayBuffer {
    pub fn new(max_replay_bytes: usize) -> Self {
        Self {
            next_seq: 1,
            acked_seq: 0,
            unacked: VecDeque::new(),
            unacked_bytes: 0,
            pending_replay: VecDeque::new(),
            max_replay_bytes: max_replay_bytes.max(64 * 1024),
            last_ack_progress_at: Instant::now(),
        }
    }

    /// Assigns the next monotonic `seq` to a reliable business frame and retains a zero-copy clone
    /// in the replay buffer until ACKed. Non-business control frames pass through unchanged.
    pub fn stamp_and_record(&mut self, frame: Frame) -> Frame {
        if !frame.is_reliable_business_frame() {
            return frame;
        }
        let now = Instant::now();
        if self.unacked.is_empty() {
            self.last_ack_progress_at = now;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let sequenced = frame.with_seq(seq);
        let bytes = frame_accounted_bytes(&sequenced);
        self.unacked.push_back(BufferedFrame {
            seq,
            frame: sequenced.clone(),
            bytes,
            sent_at: now,
        });
        self.unacked_bytes = self.unacked_bytes.saturating_add(bytes);
        sequenced
    }

    /// Highest `seq` assigned and sent in this session (`0` if no sequenced frame sent yet).
    pub fn last_sent_seq(&self) -> u64 {
        self.next_seq.saturating_sub(1)
    }

    /// Processes a cumulative `ACK(ack_seq)` from the remote peer, freeing all acknowledged frames.
    /// Rejects out-of-range ACKs (`ack_seq > last_sent_seq()`) so stale cursors from a previous
    /// Hub epoch or corrupt ACKs can never advance `acked_seq` ahead of sent frames.
    /// Returns the number of frames acknowledged and freed.
    pub fn on_ack(&mut self, ack_seq: u64) -> usize {
        let max_sent = self.last_sent_seq();
        if ack_seq > max_sent || ack_seq <= self.acked_seq {
            return 0;
        }
        self.acked_seq = ack_seq;
        let mut freed = 0usize;
        while let Some(front) = self.unacked.front() {
            if front.seq <= self.acked_seq {
                let removed = self.unacked.pop_front().unwrap();
                self.unacked_bytes = self.unacked_bytes.saturating_sub(removed.bytes);
                freed += 1;
            } else {
                break;
            }
        }
        while let Some(front) = self.pending_replay.front() {
            if front.seq <= self.acked_seq {
                self.pending_replay.pop_front();
            } else {
                break;
            }
        }
        if freed > 0 {
            self.last_ack_progress_at = Instant::now();
        }
        freed
    }

    /// Schedules all unacknowledged frames with `seq > remote_last_rx_seq` for immediate replay in
    /// strict ascending `seq` order and refreshes timestamps for the new link.
    pub fn prepare_replay(&mut self, remote_last_rx_seq: u64) -> usize {
        self.on_ack(remote_last_rx_seq);
        self.pending_replay.clear();
        let now = Instant::now();
        self.last_ack_progress_at = now;
        for item in &mut self.unacked {
            item.sent_at = now;
            self.pending_replay.push_back(item.frame.clone());
        }
        self.pending_replay.len()
    }

    /// Schedules just the oldest unacknowledged frame as a lightweight ACK probe when another
    /// physical link in a multipath session is evicted (an ACK for this domain may have been lost
    /// in flight on the evicted link). Receiving a duplicate forces the peer to send an immediate
    /// cumulative ACK over a surviving link.
    pub fn probe_oldest_unacked(&mut self) -> usize {
        if !self.pending_replay.is_empty() {
            return 0;
        }
        let Some(oldest) = self.unacked.front_mut() else {
            return 0;
        };
        let now = Instant::now();
        oldest.sent_at = now;
        self.last_ack_progress_at = now;
        self.pending_replay.push_back(oldest.frame.clone());
        1
    }

    /// Pops the next frame awaiting replay on the new transport pipe.
    pub fn pop_replay(&mut self) -> Option<Frame> {
        self.pending_replay.pop_front()
    }

    pub fn has_pending_replay(&self) -> bool {
        !self.pending_replay.is_empty()
    }

    /// Returns `true` when bulk traffic may pull a fresh frame without exceeding `max_replay_bytes`.
    /// Always allows at least 1 frame when `unacked` is empty so oversized frames never deadlock.
    pub fn can_send_new_bulk(&self) -> bool {
        self.unacked.is_empty() || self.unacked_bytes < self.max_replay_bytes
    }

    /// Returns `true` when a bulk frame of `next_frame_bytes` fits within `max_replay_bytes`.
    /// Explicitly allows a single frame larger than `max_replay_bytes` ONLY when `unacked` is
    /// empty so valid frames up to `DEFAULT_MAX_PAYLOAD_LEN` never deadlock.
    pub fn can_fit_new_bulk(&self, next_frame_bytes: usize) -> bool {
        self.unacked.is_empty()
            || self.unacked_bytes.saturating_add(next_frame_bytes) <= self.max_replay_bytes
    }

    /// Allows high-priority small frames a small extra headroom above `max_replay_bytes`.
    pub fn can_send_new_high(&self) -> bool {
        self.unacked.is_empty()
            || self.unacked_bytes < self.max_replay_bytes.saturating_add(HIGH_PRIORITY_REPLAY_HEADROOM)
    }

    /// Returns `true` when a high-priority frame of `next_frame_bytes` fits within
    /// `max_replay_bytes + HIGH_PRIORITY_REPLAY_HEADROOM`. Always allows a single frame when
    /// `unacked` is empty.
    pub fn can_fit_new_high(&self, next_frame_bytes: usize) -> bool {
        self.unacked.is_empty()
            || self.unacked_bytes.saturating_add(next_frame_bytes)
                <= self
                    .max_replay_bytes
                    .saturating_add(HIGH_PRIORITY_REPLAY_HEADROOM)
    }

    /// Elapsed time since the oldest unacknowledged frame was sent on the current active link.
    pub fn oldest_unacked_age(&self) -> Option<Duration> {
        self.unacked.front().map(|b| b.sent_at.elapsed())
    }

    /// Elapsed time without any ACK progress while at least one frame remains unacknowledged.
    /// Resets whenever an ACK frees >= 1 frame or the active link switches, preventing false
    /// positives on healthy slow links while detecting true half-open blackholes promptly.
    pub fn stall_duration(&self) -> Option<Duration> {
        if self.unacked.is_empty() {
            None
        } else {
            Some(self.last_ack_progress_at.elapsed())
        }
    }

    /// Returns the instant at which `stall_duration` will reach `stall_timeout`, if unacked frames
    /// are currently in flight.
    pub fn stall_deadline(&self, stall_timeout: Duration) -> Option<Instant> {
        if self.unacked.is_empty() {
            None
        } else {
            Some(self.last_ack_progress_at + stall_timeout)
        }
    }

    pub fn acked_seq(&self) -> u64 {
        self.acked_seq
    }

    pub fn unacked_count(&self) -> usize {
        self.unacked.len()
    }

    pub fn unacked_bytes(&self) -> usize {
        self.unacked_bytes
    }
}

/// Receiver-side deduplication and in-order reassembly buffer.
///
/// Guarantees exact-once, strictly-ordered delivery of sequenced frames across USB <-> Wi-Fi
/// switchovers (even when frames overlap or arrive out of order across both physical pipes).
#[derive(Debug)]
pub struct InboundReorderBuffer {
    next_expected_seq: u64,
    buffered: BTreeMap<u64, ReceivedFrame>,
    buffered_bytes: usize,
    max_frames: usize,
    max_bytes: usize,
    unacked_since_last_ack: usize,
    last_ack_sent: u64,
}

impl Default for InboundReorderBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl InboundReorderBuffer {
    pub fn new() -> Self {
        Self::with_limits(MAX_REORDER_BUFFER_FRAMES, DEFAULT_MAX_REORDER_BUFFER_BYTES)
    }

    pub fn with_limits(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            next_expected_seq: 1,
            buffered: BTreeMap::new(),
            buffered_bytes: 0,
            max_frames: max_frames.max(1),
            max_bytes: max_bytes.max(1),
            unacked_since_last_ack: 0,
            last_ack_sent: 0,
        }
    }

    /// Processes an incoming frame and returns `(in_order_frames_to_deliver, should_ack_now)`.
    pub fn on_frame(&mut self, frame: Frame) -> (Vec<Frame>, bool) {
        let (ready, ack) = self.on_received(ReceivedFrame { frame, group: None });
        (
            ready.into_iter().map(|received| received.frame).collect(),
            ack,
        )
    }

    pub(crate) fn on_received(&mut self, frame: ReceivedFrame) -> (Vec<ReceivedFrame>, bool) {
        if !frame.has_seq() || frame.seq == 0 {
            return (vec![frame], false);
        }
        let seq = frame.seq;
        if seq < self.next_expected_seq {
            // Duplicate from failover replay; drop silently and remind sender of our progress.
            return (Vec::new(), true);
        }
        if seq == self.next_expected_seq {
            let mut out = Vec::with_capacity(1 + self.buffered.len().min(8));
            out.push(frame);
            self.next_expected_seq = self.next_expected_seq.saturating_add(1);
            while let Some(next) = self.buffered.remove(&self.next_expected_seq) {
                self.buffered_bytes = self
                    .buffered_bytes
                    .saturating_sub(frame_accounted_bytes(&next));
                out.push(next);
                self.next_expected_seq = self.next_expected_seq.saturating_add(1);
            }
            self.unacked_since_last_ack += out.len();
            let should_ack = self.unacked_since_last_ack >= ACK_EVERY_N_FRAMES;
            if should_ack {
                self.unacked_since_last_ack = 0;
                self.last_ack_sent = self.last_contiguous_seq();
            }
            return (out, should_ack);
        }

        // Future frame arrived early across dual links: hold until the gap closes, bounded by
        // both frame count and total buffered bytes. Dropped excess frames recover cleanly via
        // cumulative ACK + sender replay once the missing gap closes.
        if !self.buffered.contains_key(&seq) {
            let bytes = frame_accounted_bytes(&frame);
            if self.buffered.len() < self.max_frames
                && self.buffered_bytes.saturating_add(bytes) <= self.max_bytes
            {
                self.buffered.insert(seq, frame);
                self.buffered_bytes = self.buffered_bytes.saturating_add(bytes);
            }
        }
        (Vec::new(), true)
    }

    /// Highest contiguous `seq` already delivered in order (`0` if none yet).
    pub fn last_contiguous_seq(&self) -> u64 {
        self.next_expected_seq.saturating_sub(1)
    }

    /// Returns `true` when new contiguous frames were delivered since the last ACK was flushed.
    pub fn has_pending_ack(&self) -> bool {
        self.last_contiguous_seq() > self.last_ack_sent
    }

    /// Returns `Some(ack_seq)` if new contiguous frames were delivered since the last ACK flush.
    pub fn take_pending_periodic_ack(&mut self) -> Option<u64> {
        let cur = self.last_contiguous_seq();
        if cur > self.last_ack_sent {
            self.last_ack_sent = cur;
            self.unacked_since_last_ack = 0;
            Some(cur)
        } else {
            None
        }
    }

    pub fn mark_ack_sent(&mut self, seq: u64) {
        if seq > self.last_ack_sent {
            self.last_ack_sent = seq;
        }
        self.unacked_since_last_ack = 0;
    }

    pub fn buffered_out_of_order_count(&self) -> usize {
        self.buffered.len()
    }

    pub fn buffered_out_of_order_bytes(&self) -> usize {
        self.buffered_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::FrameType;
    use bytes::Bytes;

    fn data_frame(body: &'static [u8]) -> Frame {
        Frame {
            payload: Bytes::from_static(body),
            ..Frame::new(FrameType::Data)
        }
    }

    #[test]
    fn replay_buffer_stamps_acks_replays_and_respects_byte_window() {
        let mut tx = OutboundReplayBuffer::new(128 * 1024);

        let f1 = tx.stamp_and_record(Frame {
            payload: Bytes::from(vec![1u8; 64 * 1024]),
            ..Frame::new(FrameType::StreamChunk)
        });
        let f2 = tx.stamp_and_record(Frame {
            payload: Bytes::from(vec![2u8; 64 * 1024]),
            ..Frame::new(FrameType::StreamChunk)
        });
        assert_eq!(f1.seq, 1);
        assert_eq!(f2.seq, 2);
        assert_eq!(tx.unacked_count(), 2);
        assert!(!tx.can_send_new_bulk(), "128 KiB window should now be full");
        assert!(tx.can_send_new_high(), "high priority retains extra headroom");

        // Control frames must not consume sequence numbers.
        let ping = tx.stamp_and_record(Frame::new(FrameType::Ping));
        assert_eq!(ping.seq, 0);
        assert!(!ping.has_seq());

        // Receiver ACKs seq 1 -> frees 64 KiB and re-opens bulk window.
        assert_eq!(tx.on_ack(1), 1);
        assert_eq!(tx.unacked_count(), 1);
        assert!(tx.can_send_new_bulk());

        let f3 = tx.stamp_and_record(data_frame(b"three"));
        assert_eq!(f3.seq, 3);

        // Failover replay with remote_last_rx_seq = 1 must queue seq 2 and 3 in strict order.
        assert_eq!(tx.prepare_replay(1), 2);
        assert_eq!(tx.pop_replay().unwrap().seq, 2);
        assert_eq!(tx.pop_replay().unwrap().seq, 3);
        assert!(tx.pop_replay().is_none());

        assert_eq!(tx.on_ack(3), 2);
        assert_eq!(tx.unacked_count(), 0);
        assert_eq!(tx.unacked_bytes(), 0);
    }

    #[test]
    fn reorder_buffer_deduplicates_and_reassembles_out_of_order_frames() {
        let mut rx = InboundReorderBuffer::new();

        // Deliver #1 normally.
        let (out1, _) = rx.on_frame(data_frame(b"1").with_seq(1));
        assert_eq!(out1.len(), 1);
        assert_eq!(out1[0].payload, Bytes::from_static(b"1"));
        assert_eq!(rx.last_contiguous_seq(), 1);

        // Duplicate #1 from replay must be dropped silently and trigger reminder ACK.
        let (dup, ack_dup) = rx.on_frame(data_frame(b"1").with_seq(1));
        assert!(dup.is_empty());
        assert!(ack_dup);

        // #3 and #4 arrive early over faster link while #2 is still in flight.
        let (early3, ack3) = rx.on_frame(data_frame(b"3").with_seq(3));
        assert!(early3.is_empty());
        assert!(ack3);
        let (early4, _) = rx.on_frame(data_frame(b"4").with_seq(4));
        assert!(early4.is_empty());
        assert_eq!(rx.last_contiguous_seq(), 1);
        assert_eq!(rx.buffered_out_of_order_count(), 2);

        // #2 arrives -> drains #2, #3, #4 in exact order!
        let (drained, _) = rx.on_frame(data_frame(b"2").with_seq(2));
        let seqs: Vec<u64> = drained.iter().map(|f| f.seq).collect();
        assert_eq!(seqs, vec![2, 3, 4]);
        assert_eq!(rx.last_contiguous_seq(), 4);
        assert_eq!(rx.buffered_out_of_order_count(), 0);
        assert_eq!(rx.buffered_out_of_order_bytes(), 0);
        assert_eq!(rx.take_pending_periodic_ack(), Some(4));
        assert_eq!(rx.take_pending_periodic_ack(), None);
    }

    #[test]
    fn replay_buffer_rejects_out_of_range_and_stale_acks() {
        let mut tx = OutboundReplayBuffer::new(128 * 1024);

        // Fresh buffer (`last_sent_seq == 0`) must ignore stale cursor from a previous Hub.
        assert_eq!(tx.last_sent_seq(), 0);
        assert_eq!(tx.on_ack(30), 0);
        assert_eq!(tx.acked_seq(), 0);

        let f1 = tx.stamp_and_record(data_frame(b"one"));
        let f2 = tx.stamp_and_record(data_frame(b"two"));
        assert_eq!(f1.seq, 1);
        assert_eq!(f2.seq, 2);
        assert_eq!(tx.last_sent_seq(), 2);

        // Out-of-range ACK (> 2) must be rejected without advancing acked_seq or dropping frames.
        assert_eq!(tx.on_ack(30), 0);
        assert_eq!(tx.acked_seq(), 0);
        assert_eq!(tx.unacked_count(), 2);

        // Valid ACK(1) frees only seq 1, keeping seq 2 for replay.
        assert_eq!(tx.on_ack(1), 1);
        assert_eq!(tx.acked_seq(), 1);
        assert_eq!(tx.unacked_count(), 1);

        // Duplicate/older ACK(1) or ACK(0) is a no-op; out-of-range ACK(5) is rejected.
        assert_eq!(tx.on_ack(0), 0);
        assert_eq!(tx.on_ack(1), 0);
        assert_eq!(tx.on_ack(5), 0);
        assert_eq!(tx.prepare_replay(5), 1);
        assert_eq!(tx.pop_replay().unwrap().seq, 2);
        assert!(tx.pop_replay().is_none());
    }

    #[test]
    fn replay_buffer_enforces_next_frame_byte_budget_with_single_oversize_exception() {
        let mut tx = OutboundReplayBuffer::new(128 * 1024);

        // Empty buffer permits a single frame larger than max_replay_bytes so large frames never deadlock.
        assert!(tx.can_fit_new_bulk(512 * 1024));
        let big = tx.stamp_and_record(Frame {
            payload: Bytes::from(vec![0xAA; 512 * 1024]),
            ..Frame::new(FrameType::Data)
        });
        assert_eq!(big.seq, 1);
        assert!(!tx.can_fit_new_bulk(1));
        assert!(!tx.can_fit_new_high(200 * 1024));
        assert!(tx.can_fit_new_high(1024)); // 512 KiB + 1 KiB <= 128 KiB + 512 KiB headroom

        // Freeing the oversized frame returns to normal budget accounting.
        assert_eq!(tx.on_ack(1), 1);
        assert_eq!(tx.unacked_bytes(), 0);

        // With 100 KiB unacked out of 128 KiB budget, a 64 KiB frame MUST NOT fit (164 > 128),
        // while a 20 KiB frame DOES fit (120 <= 128).
        tx.stamp_and_record(Frame {
            payload: Bytes::from(vec![1; 100 * 1024]),
            ..Frame::new(FrameType::StreamChunk)
        });
        assert!(!tx.can_fit_new_bulk(64 * 1024));
        assert!(tx.can_fit_new_bulk(20 * 1024));
    }

    #[test]
    fn reorder_buffer_enforces_byte_cap_and_recovers_after_gap_closes() {
        let mut rx = InboundReorderBuffer::with_limits(8, 128 * 1024);

        // Gap at seq=1: seq=2 (64 KiB) and seq=3 (64 KiB) fit exactly within 128 KiB cap.
        let make_chunk = |seq: u64, len: usize| {
            Frame {
                payload: Bytes::from(vec![seq as u8; len]),
                ..Frame::new(FrameType::StreamChunk)
            }
            .with_seq(seq)
        };

        let (out2, ack2) = rx.on_frame(make_chunk(2, 64 * 1024));
        assert!(out2.is_empty() && ack2);
        let (out3, ack3) = rx.on_frame(make_chunk(3, 64 * 1024));
        assert!(out3.is_empty() && ack3);
        assert_eq!(rx.buffered_out_of_order_count(), 2);
        assert_eq!(rx.buffered_out_of_order_bytes(), 128 * 1024);

        // Duplicate future seq=2 must NOT double-count bytes.
        let (dup2, ack_dup2) = rx.on_frame(make_chunk(2, 64 * 1024));
        assert!(dup2.is_empty() && ack_dup2);
        assert_eq!(rx.buffered_out_of_order_bytes(), 128 * 1024);

        // seq=4 (1 KiB) exceeds 128 KiB byte cap -> dropped cleanly with reminder ACK(0).
        let (out4, ack4) = rx.on_frame(make_chunk(4, 1024));
        assert!(out4.is_empty() && ack4);
        assert_eq!(rx.buffered_out_of_order_count(), 2);
        assert_eq!(rx.buffered_out_of_order_bytes(), 128 * 1024);
        assert_eq!(rx.last_contiguous_seq(), 0);

        // Gap closes when seq=1 arrives -> drains 1, 2, 3 and resets buffered_bytes to 0.
        let (drained, _) = rx.on_frame(make_chunk(1, 1024));
        let seqs: Vec<u64> = drained.iter().map(|f| f.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        assert_eq!(rx.last_contiguous_seq(), 3);
        assert_eq!(rx.buffered_out_of_order_count(), 0);
        assert_eq!(rx.buffered_out_of_order_bytes(), 0);

        // Replayed seq=4 now lands cleanly in order.
        let (replayed4, _) = rx.on_frame(make_chunk(4, 1024));
        assert_eq!(replayed4.len(), 1);
        assert_eq!(replayed4[0].seq, 4);
        assert_eq!(rx.last_contiguous_seq(), 4);
    }
}
