package dev.mobra.connekt.internal

import dev.mobra.connekt.protocol.Frame
import java.util.TreeMap

/**
 * Thread-safe session state backing zero-loss, zero-duplicate, strictly-ordered USB <-> Wi-Fi
 * failover on Android.
 *
 * - Outbound: stamps monotonic session `seq` on every reliable business frame (`DATA`, `REQ`,
 *   `RESP`, `STREAM_*`) and retains unacknowledged frames in a byte-bounded replay ring buffer
 *   until cumulative `ACK(ack_seq)` arrives.
 * - Inbound: deduplicates replayed frames and reorders overlapping frames arriving across dual
 *   transports before delivering them in exact ascending `seq` order.
 */
internal class ReliableSession(
    maxReplayBytes: Int = DEFAULT_REPLAY_MAX_BYTES,
    maxReorderBytes: Long = DEFAULT_MAX_REORDER_BUFFER_BYTES,
) {
    private data class BufferedFrame(
        val seq: Long,
        val frame: Frame,
        val bytes: Int,
    )

    private val lock = Any()
    private val maxReplayBytes: Int = maxReplayBytes.coerceAtLeast(64 * 1024)
    private val maxReorderBytes: Long = maxReorderBytes.coerceAtLeast(64L * 1024L)

    // Outbound replay state
    private var nextSeq: Long = 1L
    private var ackedSeq: Long = 0L
    private val unacked = ArrayDeque<BufferedFrame>()
    private var unackedBytes = 0L
    private val pendingReplay = ArrayDeque<Frame>()
    private var lastAckProgressNanos: Long = System.nanoTime()

    // Inbound dedup + reorder state
    private var nextExpectedSeq: Long = 1L
    private val reorderBuffer = TreeMap<Long, Frame>()
    private var reorderBufferBytes: Long = 0L
    private var unackedRxSinceLastAck: Int = 0
    private var lastAckSent: Long = 0L

    fun stampAndRecord(frame: Frame): Frame = synchronized(lock) {
        if (!frame.isReliableBusinessFrame) return frame
        val now = System.nanoTime()
        if (unacked.isEmpty()) {
            lastAckProgressNanos = now
        }
        val seq = nextSeq
        nextSeq += 1L
        // Queued frames own their bytes. Replays only need to retain the same snapshot.
        val sequenced = frame.withSeq(seq)
        val bytes = (sequenced.payload.size + sequenced.header.size).coerceAtLeast(1)
        unacked.addLast(BufferedFrame(seq = seq, frame = sequenced, bytes = bytes))
        unackedBytes += bytes
        sequenced
    }

    fun onAck(ackSeq: Long): Int = synchronized(lock) {
        val maxSentSeq = nextSeq - 1L
        if (ackSeq <= 0L || ackSeq > maxSentSeq) {
            return 0
        }
        if (ackSeq > ackedSeq) {
            ackedSeq = ackSeq
        }
        var freed = 0
        while (unacked.isNotEmpty() && unacked.first().seq <= ackedSeq) {
            val removed = unacked.removeFirst()
            unackedBytes = (unackedBytes - removed.bytes).coerceAtLeast(0)
            freed += 1
        }
        while (pendingReplay.isNotEmpty() && pendingReplay.first().seq <= ackedSeq) {
            pendingReplay.removeFirst()
        }
        if (freed > 0) {
            lastAckProgressNanos = System.nanoTime()
        }
        freed
    }

    fun prepareReplay(remoteLastRxSeq: Long): Int = synchronized(lock) {
        onAck(remoteLastRxSeq)
        pendingReplay.clear()
        lastAckProgressNanos = System.nanoTime()
        for (item in unacked) {
            pendingReplay.addLast(item.frame)
        }
        pendingReplay.size
    }

    fun probeOldestUnacked(): Int = synchronized(lock) {
        if (pendingReplay.isNotEmpty() || unacked.isEmpty()) return 0
        lastAckProgressNanos = System.nanoTime()
        pendingReplay.addLast(unacked.first().frame)
        1
    }

    fun popReplay(): Frame? = synchronized(lock) {
        if (pendingReplay.isEmpty()) null else pendingReplay.removeFirst()
    }

    fun hasPendingReplay(): Boolean = synchronized(lock) { pendingReplay.isNotEmpty() }

    fun canSendNewBulk(frame: Frame? = null): Boolean = fitsReplayWindow(frame, maxReplayBytes.toLong())

    fun canSendNewHigh(frame: Frame? = null): Boolean =
        fitsReplayWindow(frame, maxReplayBytes.toLong() + HIGH_PRIORITY_REPLAY_HEADROOM)

    private fun fitsReplayWindow(frame: Frame?, limit: Long): Boolean = synchronized(lock) {
        // A single legal frame can be larger than the configured window. Let it through
        // only when no earlier frames are still waiting for acknowledgement.
        unacked.isEmpty() || (frame != null && !frame.isReliableBusinessFrame) ||
            unackedBytes + (frame?.let(::frameCostBytes) ?: 1L) <= limit
    }

    fun stallDurationMs(): Long? = synchronized(lock) {
        if (unacked.isEmpty()) {
            null
        } else {
            ((System.nanoTime() - lastAckProgressNanos) / 1_000_000L).coerceAtLeast(0L)
        }
    }

    fun ackedSeq(): Long = synchronized(lock) { ackedSeq }

    fun maxSentSeq(): Long = synchronized(lock) { nextSeq - 1L }

    fun unackedCount(): Int = synchronized(lock) { unacked.size }

    fun unackedBytes(): Long = synchronized(lock) { unackedBytes }

    fun onInboundFrame(frame: Frame): Pair<List<Frame>, Boolean> = synchronized(lock) {
        if (!frame.hasSeq || frame.seq <= 0L) {
            return Pair(listOf(frame), false)
        }
        val seq = frame.seq
        if (seq < nextExpectedSeq) {
            // Duplicate from failover replay; drop and remind sender of our progress.
            return Pair(emptyList(), true)
        }
        if (seq == nextExpectedSeq) {
            val out = ArrayList<Frame>(1 + reorderBuffer.size.coerceAtMost(8))
            out.add(frame)
            nextExpectedSeq += 1L
            while (true) {
                val bufferedNext = reorderBuffer.remove(nextExpectedSeq) ?: break
                reorderBufferBytes = (reorderBufferBytes - frameCostBytes(bufferedNext)).coerceAtLeast(0L)
                out.add(bufferedNext)
                nextExpectedSeq += 1L
            }
            unackedRxSinceLastAck += out.size
            val shouldAck = unackedRxSinceLastAck >= ACK_EVERY_N_FRAMES
            if (shouldAck) {
                unackedRxSinceLastAck = 0
                lastAckSent = nextExpectedSeq - 1L
            }
            return Pair(out, shouldAck)
        }

        // Future frame arrived early across dual links; hold until gap closes within both
        // frame-count and total byte limits (excess OOO frames drop with reminder ACK and
        // recover cleanly via sender replay once the missing gap closes).
        if (reorderBuffer.size < MAX_REORDER_BUFFER_FRAMES && !reorderBuffer.containsKey(seq)) {
            val cost = frameCostBytes(frame)
            if (reorderBufferBytes + cost <= maxReorderBytes) {
                reorderBuffer[seq] = frame
                reorderBufferBytes += cost
            }
        }
        Pair(emptyList(), true)
    }

    private fun frameCostBytes(frame: Frame): Long =
        (frame.payload.size.toLong() + frame.header.size.toLong()).coerceAtLeast(1L)

    fun lastContiguousSeq(): Long = synchronized(lock) { (nextExpectedSeq - 1L).coerceAtLeast(0L) }

    fun hasPendingAck(): Boolean = synchronized(lock) { lastContiguousSeq() > lastAckSent }

    fun takePendingPeriodicAck(): Long? = synchronized(lock) {
        val cur = lastContiguousSeq()
        if (cur > lastAckSent) {
            lastAckSent = cur
            unackedRxSinceLastAck = 0
            cur
        } else {
            null
        }
    }

    fun markAckSent(seq: Long) = synchronized(lock) {
        if (seq > lastAckSent) {
            lastAckSent = seq
        }
        unackedRxSinceLastAck = 0
    }

    fun bufferedOutOfOrderCount(): Int = synchronized(lock) { reorderBuffer.size }

    fun bufferedOutOfOrderBytes(): Long = synchronized(lock) { reorderBufferBytes }

    fun reset() = synchronized(lock) {
        nextSeq = 1L
        ackedSeq = 0L
        unacked.clear()
        unackedBytes = 0
        pendingReplay.clear()
        lastAckProgressNanos = System.nanoTime()
        nextExpectedSeq = 1L
        reorderBuffer.clear()
        reorderBufferBytes = 0L
        unackedRxSinceLastAck = 0
        lastAckSent = 0L
    }

    companion object {
        const val DEFAULT_REPLAY_MAX_BYTES = 4 * 1024 * 1024
        const val DEFAULT_SESSION_RESUME_TIMEOUT_MS = 10_000L
        const val DEFAULT_ACK_STALL_TIMEOUT_MS = 800L
        const val ACK_EVERY_N_FRAMES = 8
        const val ACK_FLUSH_INTERVAL_MS = 20L
        const val MAX_REORDER_BUFFER_FRAMES = 512
        const val DEFAULT_MAX_REORDER_BUFFER_BYTES = 16L * 1024L * 1024L
        private const val HIGH_PRIORITY_REPLAY_HEADROOM = 512 * 1024
    }
}
