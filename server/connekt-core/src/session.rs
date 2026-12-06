use crate::protocol::Frame;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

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
/// Extra byte headroom reserved so high-priority small frames can still transmit when bulk
/// traffic hits `max_replay_bytes`.
const HIGH_PRIORITY_REPLAY_HEADROOM: usize = 512 * 1024;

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
        let bytes = sequenced
            .payload
            .len()
            .saturating_add(sequenced.header.len())
            .max(1);
        self.unacked.push_back(BufferedFrame {
            seq,
            frame: sequenced.clone(),
            bytes,
            sent_at: now,
        });
        self.unacked_bytes = self.unacked_bytes.saturating_add(bytes);
        sequenced
    }

    /// Processes a cumulative `ACK(ack_seq)` from the remote peer, freeing all acknowledged frames.
    /// Returns the number of frames acknowledged and freed.
    pub fn on_ack(&mut self, ack_seq: u64) -> usize {
        if ack_seq > self.acked_seq {
            self.acked_seq = ack_seq;
        }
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

    /// Allows high-priority small frames a small extra headroom above `max_replay_bytes`.
    pub fn can_send_new_high(&self) -> bool {
        self.unacked.is_empty()
            || self.unacked_bytes < self.max_replay_bytes.saturating_add(HIGH_PRIORITY_REPLAY_HEADROOM)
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
    buffered: BTreeMap<u64, Frame>,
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
        Self {
            next_expected_seq: 1,
            buffered: BTreeMap::new(),
            unacked_since_last_ack: 0,
            last_ack_sent: 0,
        }
    }

    /// Processes an incoming frame and returns `(in_order_frames_to_deliver, should_ack_now)`.
    pub fn on_frame(&mut self, frame: Frame) -> (Vec<Frame>, bool) {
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

        // Future frame arrived early across dual links: hold until the gap closes.
        if self.buffered.len() < MAX_REORDER_BUFFER_FRAMES {
            self.buffered.entry(seq).or_insert(frame);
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
        assert_eq!(rx.take_pending_periodic_ack(), Some(4));
        assert_eq!(rx.take_pending_periodic_ack(), None);
    }
}
