package dev.mobra.connekt.internal

import dev.mobra.connekt.PathInfo
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.IdentityHashMap
import java.util.TreeMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.roundToLong

private const val RTT_ALPHA = 0.25
private const val HYSTERESIS_IMPROVEMENT_RATIO = 0.65
private const val HYSTERESIS_DURATION_NANOS = 3_000_000_000L
private const val RATE_WINDOW_NANOS = 1_000_000_000L
private const val DEFAULT_REQ_DEDUP_CAP = 1024
private const val STREAM_CLOSE_TOMBSTONE_CAP = 256
private const val STREAM_CLOSE_TOMBSTONE_TTL_NANOS = 60_000_000_000L

internal fun isValidCustomPhysicalGroup(group: String): Boolean {
    if (group.isEmpty() || group.length > 64) return false
    for (ch in group) {
        val ok = (ch in 'a'..'z') || (ch in 'A'..'Z') || (ch in '0'..'9') ||
            ch == '.' || ch == '-' || ch == '_'
        if (!ok) return false
    }
    return true
}

internal fun validateCustomPhysicalGroup(group: String?): String? {
    if (group == null) return null
    require(isValidCustomPhysicalGroup(group)) {
        "Custom transport physicalGroup must be 1-64 ASCII characters matching [A-Za-z0-9._-]"
    }
    return group
}

internal fun physicalGroup(kind: TransportKind, customPhysicalGroup: String? = null): String {
    if (customPhysicalGroup != null) {
        val valid = validateCustomPhysicalGroup(customPhysicalGroup)!!
        return "custom:$valid"
    }
    return when (kind.wireName) {
        "adb", "aoa", "usbmux" -> "usb"
        "lan" -> "lan"
        "relay" -> "relay"
        else -> "custom"
    }
}

internal fun physicalGroup(conn: FrameConnection): String =
    physicalGroup(conn.transport, conn.customPhysicalGroup)

internal fun frameDomain(frame: Frame): Int = when (frame.type) {
    FrameType.STREAM_OPEN,
    FrameType.STREAM_CHUNK,
    FrameType.STREAM_CLOSE -> frame.streamId
    else -> 0
}

internal fun frameAccountedBytes(frame: Frame): Long =
    (frame.payload.size.toLong() + frame.header.size.toLong()).coerceAtLeast(1L)

internal fun encodePingProbe(originNanos: Long, nowNanos: Long = System.nanoTime()): ByteArray {
    val micros = ((nowNanos - originNanos) / 1_000L).coerceAtLeast(0L)
    return ByteBuffer.allocate(8).order(ByteOrder.BIG_ENDIAN).putLong(micros).array()
}

internal fun decodePongRttMs(
    originNanos: Long,
    payload: ByteArray,
    nowNanos: Long = System.nanoTime(),
): Double? {
    if (payload.size != 8) return null
    val sentMicros = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN).long
    val nowMicros = (nowNanos - originNanos) / 1_000L
    if (nowMicros < sentMicros) return null
    val diffMicros = nowMicros - sentMicros
    if (diffMicros > 60_000_000L) return null
    return (diffMicros / 1_000.0).coerceAtLeast(0.1)
}

/** Bounded per-session deduplication set preventing duplicate REQ handler execution on replay. */
internal class ReqDedupCache(capacity: Int = DEFAULT_REQ_DEDUP_CAP) {
    private val cap = capacity.coerceAtLeast(16)
    private val seen = HashSet<Int>(cap)
    private val order = ArrayDeque<Int>(cap)

    @Synchronized
    fun checkAndRecord(reqId: Int): Boolean {
        if (!seen.add(reqId)) return false
        order.addLast(reqId)
        while (order.size > cap) {
            val evicted = order.removeFirst()
            seen.remove(evicted)
        }
        return true
    }

    @Synchronized
    fun reset() {
        seen.clear()
        order.clear()
    }
}

private class RateMeter(startNanos: Long = System.nanoTime()) {
    private var windowBytes: Long = 0L
    private var windowStartNanos: Long = startNanos
    private var ewmaBps: Double = 0.0

    fun record(bytes: Long, nowNanos: Long) {
        roll(nowNanos)
        windowBytes += bytes.coerceAtLeast(0L)
        val elapsedNanos = nowNanos - windowStartNanos
        if (elapsedNanos >= 250_000_000L) {
            val instantBps = windowBytes.toDouble() / (elapsedNanos / 1_000_000_000.0)
            ewmaBps = if (ewmaBps == 0.0) instantBps else 0.5 * ewmaBps + 0.5 * instantBps
        }
    }

    private fun roll(nowNanos: Long) {
        val elapsedNanos = nowNanos - windowStartNanos
        if (elapsedNanos >= RATE_WINDOW_NANOS) {
            val sample = windowBytes.toDouble() / (elapsedNanos / 1_000_000_000.0)
            ewmaBps = if (ewmaBps == 0.0) sample else 0.65 * ewmaBps + 0.35 * sample
            windowBytes = 0L
            windowStartNanos = nowNanos
        }
    }

    fun bytesPerSec(nowNanos: Long): Long {
        roll(nowNanos)
        val elapsedSec = (nowNanos - windowStartNanos) / 1_000_000_000.0
        return when {
            ewmaBps > 0.0 -> ewmaBps.roundToLong()
            windowBytes > 0L && elapsedSec > 0.001 -> (windowBytes.toDouble() / elapsedSec).roundToLong()
            else -> 0L
        }
    }
}

internal class LinkProfiler {
    private class LinkProfile(
        val conn: FrameConnection,
        val queuedBytes: AtomicLong,
        startNanos: Long,
    ) {
        val group: String = physicalGroup(conn)
        var healthy: Boolean = true
        var rttMs: Double? = null
        var jitterMs: Double? = null
        val txRate = RateMeter(startNanos)
        val rxRate = RateMeter(startNanos)
        var lastRttSampleNanos: Long? = null

        fun recordRttMs(sampleMs: Double, nowNanos: Long) {
            val clamped = sampleMs.coerceIn(0.1, 30_000.0)
            val prev = rttMs
            if (prev == null) {
                rttMs = clamped
                jitterMs = 0.0
            } else {
                val diff = abs(clamped - prev)
                rttMs = (1.0 - RTT_ALPHA) * prev + RTT_ALPHA * clamped
                val prevJitter = jitterMs ?: 0.0
                jitterMs = (1.0 - RTT_ALPHA) * prevJitter + RTT_ALPHA * diff
            }
            lastRttSampleNanos = nowNanos
        }

        private fun defaultRttMs(): Double = when (group) {
            "usb" -> 2.0
            "lan" -> 10.0
            else -> 30.0
        }

        fun estimatedLatencyMs(nowNanos: Long): Double {
            val baseRtt = rttMs ?: defaultRttMs()
            val queued = queuedBytes.get().coerceAtLeast(0L).toDouble()
            val bps = txRate.bytesPerSec(nowNanos).coerceAtLeast(1_000_000L).toDouble()
            val drainMs = (queued * 1000.0) / bps
            return baseRtt + drainMs
        }

        fun streamScore(nowNanos: Long): Double =
            estimatedLatencyMs(nowNanos) + (jitterMs ?: 0.0) * 1.5

        fun toPathInfo(nowNanos: Long): PathInfo = PathInfo(
            transport = conn.transport.wireName,
            group = group,
            healthy = healthy,
            rttMs = rttMs?.roundToInt(),
            jitterMs = jitterMs?.roundToInt(),
            txBytesPerSec = txRate.bytesPerSec(nowNanos),
            rxBytesPerSec = rxRate.bytesPerSec(nowNanos),
            queuedBytes = queuedBytes.get().coerceAtLeast(0L),
        )
    }

    private data class StreamAffinity(
        var conn: FrameConnection,
        var degradedSinceNanos: Long? = null,
    )

    private val lock = Any()
    private val links = IdentityHashMap<FrameConnection, LinkProfile>()
    private val streamAffinity = HashMap<Int, StreamAffinity>()
    private val streamGroupPin = HashMap<Int, String>()

    fun pinStreamGroup(streamId: Int, group: String) {
        synchronized(lock) {
            if (group.isNotBlank()) {
                streamGroupPin[streamId] = group
            }
        }
    }

    fun addLink(conn: FrameConnection, queuedBytes: AtomicLong, nowNanos: Long = System.nanoTime()) =
        synchronized(lock) {
            links[conn] = LinkProfile(conn, queuedBytes, nowNanos)
        }

    fun removeLink(conn: FrameConnection) {
        synchronized(lock) { links.remove(conn) }
    }

    fun setHealthy(conn: FrameConnection, healthy: Boolean) = synchronized(lock) {
        links[conn]?.healthy = healthy
    }

    fun recordRttMs(conn: FrameConnection, rttMs: Double, nowNanos: Long = System.nanoTime()) =
        synchronized(lock) {
            links[conn]?.recordRttMs(rttMs, nowNanos)
        }

    fun recordTxAcked(conn: FrameConnection, bytes: Long, nowNanos: Long = System.nanoTime()) =
        synchronized(lock) {
            links[conn]?.txRate?.record(bytes, nowNanos)
        }

    fun recordRxDelivered(conn: FrameConnection, bytes: Long, nowNanos: Long = System.nanoTime()) =
        synchronized(lock) {
            links[conn]?.rxRate?.record(bytes, nowNanos)
        }

    fun linksNeedingProbe(nowNanos: Long, intervalNanos: Long): List<FrameConnection> =
        synchronized(lock) {
            links.values.filter { p ->
                p.healthy && (p.lastRttSampleNanos == null || nowNanos - p.lastRttSampleNanos!! >= intervalNanos)
            }.map { it.conn }
        }

    private fun preferenceBonusMs(kind: TransportKind, group: String, prefer: List<String>): Double {
        if (prefer.firstOrNull() == group) return -1.0
        return -kind.priority.toDouble() * 0.005
    }

    fun selectLane0Link(
        prefer: List<String> = emptyList(),
        nowNanos: Long = System.nanoTime(),
        usePolicyOrder: Boolean = false,
    ): FrameConnection? = synchronized(lock) {
        // ACKs and replays keep their latency-based route even with a negotiated preference.
        val scoringPreferences = if (usePolicyOrder) emptyList() else prefer
        var bestRank = Int.MAX_VALUE
        var bestScore = Double.POSITIVE_INFINITY
        var bestConn: FrameConnection? = null
        for (p in links.values) {
            if (!p.healthy) continue
            val kind = p.conn.transport
            val rank = if (usePolicyOrder) kind.preferenceRank(prefer) else 0
            val score = p.estimatedLatencyMs(nowNanos) + preferenceBonusMs(kind, p.group, scoringPreferences)
            if (rank < bestRank || (rank == bestRank && score < bestScore)) {
                bestRank = rank
                bestScore = score
                bestConn = p.conn
            }
        }
        bestConn ?: links.keys.firstOrNull()
    }

    /** Returns `(chosenConnection, migrated)`. */
    fun selectStreamLink(
        streamId: Int,
        prefer: List<String> = emptyList(),
        nowNanos: Long = System.nanoTime(),
    ): Pair<FrameConnection, Boolean>? = synchronized(lock) {
        if (links.isEmpty()) return null
        val pinnedGroup = streamGroupPin[streamId]
        val scored = links.values.map { p ->
            val score = (p.streamScore(nowNanos) + preferenceBonusMs(p.conn.transport, p.group, prefer))
                .coerceAtLeast(0.1)
            Triple(p, score, p.healthy)
        }
        val best = (if (pinnedGroup != null) {
            scored.filter { it.third && it.first.group == pinnedGroup }.minByOrNull { it.second }
        } else null)
            ?: scored.filter { it.third }.minByOrNull { it.second }
            ?: scored.minByOrNull { it.second }
            ?: return null
        val bestConn = best.first.conn
        val bestScore = best.second

        val aff = streamAffinity[streamId]
        if (aff != null) {
            val cur = scored.firstOrNull { it.first.conn === aff.conn }
            if (cur != null && cur.third) {
                if (pinnedGroup != null) {
                    if (cur.first.group != pinnedGroup && best.first.group == pinnedGroup) {
                        aff.conn = bestConn
                        aff.degradedSinceNanos = null
                        return bestConn to true
                    }
                    return aff.conn to false
                }
                if (bestConn !== aff.conn && bestScore < cur.second * HYSTERESIS_IMPROVEMENT_RATIO) {
                    val since = aff.degradedSinceNanos ?: nowNanos.also { aff.degradedSinceNanos = it }
                    if (nowNanos - since >= HYSTERESIS_DURATION_NANOS) {
                        aff.conn = bestConn
                        aff.degradedSinceNanos = null
                        return bestConn to true
                    }
                } else {
                    aff.degradedSinceNanos = null
                }
                return aff.conn to false
            }
            aff.conn = bestConn
            aff.degradedSinceNanos = null
            return bestConn to true
        }

        streamAffinity[streamId] = StreamAffinity(bestConn)
        bestConn to false
    }

    fun removeStream(streamId: Int) {
        synchronized(lock) {
            streamAffinity.remove(streamId)
            streamGroupPin.remove(streamId)
        }
    }

    fun groupQueuedBytes(group: String): Long = synchronized(lock) {
        var minQueued = Long.MAX_VALUE
        var found = false
        for (p in links.values) {
            if (p.healthy && p.group == group) {
                val q = p.queuedBytes.get().coerceAtLeast(0L)
                if (q < minQueued) minQueued = q
                found = true
            }
        }
        if (found) minQueued else 0L
    }

    fun groupConnections(group: String): List<FrameConnection> = synchronized(lock) {
        links.values.filter { it.healthy && it.group == group }.map { it.conn }
    }

    fun pathInfos(
        prefer: List<String> = emptyList(),
        nowNanos: Long = System.nanoTime(),
    ): List<PathInfo> = synchronized(lock) {
        links.values
            .map { p ->
                Triple(p.healthy, preferenceBonusMs(p.conn.transport, p.group, prefer), p.toPathInfo(nowNanos))
            }
            .sortedWith(
                compareByDescending<Triple<Boolean, Double, PathInfo>> { it.first }
                    .thenBy { it.second }
                    .thenBy { it.third.transport },
            )
            .map { it.third }
    }

    fun reset() = synchronized(lock) {
        links.clear()
        streamAffinity.clear()
        streamGroupPin.clear()
    }
}

internal data class MultipathAckResult(
    val freed: Int,
    val ackedBytesByLink: List<Pair<FrameConnection, Long>>,
    val rttSamplesByLink: List<Pair<FrameConnection, Double>>,
    val finishedStreamId: Int?,
)

internal data class MultipathInboundResult(
    val ready: List<Frame>,
    val deliveredBytes: Long,
    val hasImmediateAck: Boolean,
    val hasPendingPeriodicAck: Boolean,
)

internal class MultipathReliableState(
    maxReplayBytes: Int = ReliableSession.DEFAULT_REPLAY_MAX_BYTES,
    maxReorderBytes: Long = ReliableSession.DEFAULT_MAX_REORDER_BUFFER_BYTES,
) {
    private data class SentMeta(
        val seq: Long,
        var sentAtNanos: Long,
        var conn: FrameConnection,
        val bytes: Long,
        var retransmitted: Boolean = false,
    )

    private class DomainTx(maxReplayBytes: Int) {
        val session = ReliableSession(maxReplayBytes)
        val sentMeta = ArrayDeque<SentMeta>()
        var closedSeq: Long? = null
        var lastConn: FrameConnection? = null

        fun stampAndRecord(frame: Frame, conn: FrameConnection, nowNanos: Long): Frame {
            val isClose = frame.type == FrameType.STREAM_CLOSE
            val bytes = frameAccountedBytes(frame)
            val seqFrame = session.stampAndRecord(frame)
            if (isClose) closedSeq = seqFrame.seq
            lastConn = conn
            sentMeta.addLast(SentMeta(seqFrame.seq, nowNanos, conn, bytes))
            return seqFrame
        }

        fun onAck(
            ackSeq: Long,
            nowNanos: Long,
            onConnAckProgress: (FrameConnection) -> Unit,
        ): Triple<Int, List<Pair<FrameConnection, Long>>, List<Pair<FrameConnection, Double>>> {
            val freed = session.onAck(ackSeq)
            val ackedBytes = ArrayList<Pair<FrameConnection, Long>>()
            val rttSamples = ArrayList<Pair<FrameConnection, Double>>()
            if (freed > 0) {
                while (sentMeta.isNotEmpty() && sentMeta.first().seq <= ackSeq) {
                    val meta = sentMeta.removeFirst()
                    onConnAckProgress(meta.conn)
                    if (!meta.retransmitted) {
                        ackedBytes.add(meta.conn to meta.bytes)
                        val rttMs = ((nowNanos - meta.sentAtNanos) / 1_000_000.0).coerceAtLeast(0.1)
                        rttSamples.add(meta.conn to rttMs)
                    }
                }
            }
            return Triple(freed, ackedBytes, rttSamples)
        }

        fun prepareReplay(remoteLastRxSeq: Long): Int {
            val count = session.prepareReplay(remoteLastRxSeq)
            val acked = session.ackedSeq()
            while (sentMeta.isNotEmpty() && sentMeta.first().seq <= acked) sentMeta.removeFirst()
            for (meta in sentMeta) {
                meta.retransmitted = true
            }
            return count
        }

        fun recordReplaySent(seq: Long, conn: FrameConnection, nowNanos: Long) {
            lastConn = conn
            for (meta in sentMeta) {
                if (meta.seq == seq) {
                    meta.conn = conn
                    meta.sentAtNanos = nowNanos
                    meta.retransmitted = true
                    break
                }
            }
        }

        fun probeOldestUnacked(): Int {
            val queued = session.probeOldestUnacked()
            if (queued > 0) {
                for (meta in sentMeta) {
                    meta.retransmitted = true
                }
            }
            return queued
        }

        fun isDoneAndAcked(): Boolean =
            closedSeq != null && session.ackedSeq() >= closedSeq!! && session.unackedCount() == 0

        fun hasUnackedOnLink(conn: FrameConnection): Boolean =
            sentMeta.any { it.conn === conn } || (lastConn === conn && session.unackedCount() > 0)
    }

    private val lock = Any()
    private val maxReplayBytes = maxReplayBytes.coerceAtLeast(64 * 1024)
    private val maxReorderBytes = maxReorderBytes.coerceAtLeast(64L * 1024L)
    private var lane0Tx = DomainTx(this.maxReplayBytes)
    private val streamTx = HashMap<Int, DomainTx>()
    private var lane0Rx = ReliableSession(this.maxReplayBytes, this.maxReorderBytes)
    private val streamRx = HashMap<Int, ReliableSession>()
    private val recentlyClosedStreams = LinkedHashMap<Int, Pair<Long, Long>>()
    private val linkLastAckNanos = IdentityHashMap<FrameConnection, Long>()
    private val immediateAcks = TreeMap<Int, Pair<Long, FrameConnection?>>()
    private val domainLastRxConn = HashMap<Int, FrameConnection>()
    val reqDedup = ReqDedupCache()

    private fun pruneClosedStreamsLocked(nowNanos: Long) {
        val it = recentlyClosedStreams.entries.iterator()
        while (it.hasNext()) {
            val entry = it.next()
            if (nowNanos - entry.value.second > STREAM_CLOSE_TOMBSTONE_TTL_NANOS) {
                it.remove()
            } else {
                break
            }
        }
        while (recentlyClosedStreams.size > STREAM_CLOSE_TOMBSTONE_CAP) {
            val oldestKey = recentlyClosedStreams.keys.firstOrNull() ?: break
            recentlyClosedStreams.remove(oldestKey)
        }
    }

    fun streamAckedSeq(id: Int): Long = synchronized(lock) { streamTx[id]?.session?.ackedSeq() ?: 0L }

    fun activeStreamRxCount(): Int = synchronized(lock) { streamRx.size }

    fun totalUnackedBytes(): Long = synchronized(lock) {
        var total = lane0Tx.session.unackedBytes()
        for (dom in streamTx.values) {
            total += dom.session.unackedBytes()
        }
        total
    }

    fun unackedCount(): Int = synchronized(lock) {
        var total = lane0Tx.session.unackedCount()
        for (dom in streamTx.values) {
            total += dom.session.unackedCount()
        }
        total
    }

    fun canFitNewHigh(frame: Frame? = null): Boolean = synchronized(lock) {
        lane0Tx.session.canSendNewHigh(frame)
    }

    fun linkUnackedBytes(conns: List<FrameConnection>): Long = synchronized(lock) {
        if (conns.isEmpty()) return@synchronized 0L
        var total = 0L
        for (dom in streamTx.values) {
            for (m in dom.sentMeta) {
                if (conns.any { it === m.conn }) {
                    total += m.bytes
                }
            }
        }
        total
    }

    fun canFitNewBulk(streamId: Int, frame: Frame? = null, activeLinks: Int = 1): Boolean = synchronized(lock) {
        val total = totalUnackedBytes()
        if (total == 0L) return@synchronized true
        val cost = frame?.let(::frameAccountedBytes) ?: 1L
        val totalCap = maxReplayBytes.toLong() * activeLinks.coerceAtLeast(1).toLong()
        if (total + cost > totalCap) return@synchronized false
        streamTx[streamId]?.session?.canSendNewBulk(frame) ?: true
    }

    fun stampAndRecord(frame: Frame, conn: FrameConnection, nowNanos: Long = System.nanoTime()): Frame =
        synchronized(lock) {
            if (!frame.isReliableBusinessFrame) return frame
            val domain = frameDomain(frame)
            if (domain == 0) {
                lane0Tx.stampAndRecord(frame, conn, nowNanos)
            } else {
                val dom = streamTx.getOrPut(domain) { DomainTx(maxReplayBytes) }
                dom.stampAndRecord(frame, conn, nowNanos)
            }
        }

    fun onAck(domain: Int, ackSeq: Long, nowNanos: Long = System.nanoTime()): MultipathAckResult =
        synchronized(lock) {
            val recordProgress: (FrameConnection) -> Unit = { conn ->
                linkLastAckNanos[conn] = nowNanos
            }
            if (domain == 0) {
                val (freed, bytes, rtts) = lane0Tx.onAck(ackSeq, nowNanos, recordProgress)
                MultipathAckResult(freed, bytes, rtts, null)
            } else {
                val dom = streamTx[domain]
                    ?: return MultipathAckResult(0, emptyList(), emptyList(), null)
                val (freed, bytes, rtts) = dom.onAck(ackSeq, nowNanos, recordProgress)
                val finished = if (dom.isDoneAndAcked()) {
                    streamTx.remove(domain)
                    domain
                } else {
                    null
                }
                MultipathAckResult(freed, bytes, rtts, finished)
            }
        }

    fun onInboundFrame(
        frame: Frame,
        conn: FrameConnection? = null,
        nowNanos: Long = System.nanoTime(),
    ): MultipathInboundResult = synchronized(lock) {
        val domain = frameDomain(frame)
        if (domain == 0) {
            if (conn != null) {
                domainLastRxConn[0] = conn
            }
            val (ready, ackNow) = lane0Rx.onInboundFrame(frame)
            if (ackNow) queueImmediateAckLocked(0, lane0Rx.lastContiguousSeq(), conn)
            val deliveredBytes = ready.sumOf(::frameAccountedBytes)
            MultipathInboundResult(
                ready = ready,
                deliveredBytes = deliveredBytes,
                hasImmediateAck = immediateAcks.isNotEmpty(),
                hasPendingPeriodicAck = hasPendingPeriodicAckLocked(),
            )
        } else {
            pruneClosedStreamsLocked(nowNanos)
            val tombstone = recentlyClosedStreams[domain]
            if (tombstone != null && frame.hasSeq && frame.seq > 0L && frame.seq <= tombstone.first) {
                queueImmediateAckLocked(domain, tombstone.first, conn)
                return MultipathInboundResult(
                    ready = emptyList(),
                    deliveredBytes = 0L,
                    hasImmediateAck = immediateAcks.isNotEmpty(),
                    hasPendingPeriodicAck = hasPendingPeriodicAckLocked(),
                )
            }
            if (conn != null) {
                domainLastRxConn[domain] = conn
            }
            val rx = streamRx.getOrPut(domain) { ReliableSession(maxReplayBytes, maxReorderBytes) }
            val (ready, ackNow) = rx.onInboundFrame(frame)
            val seq = rx.lastContiguousSeq()
            val closed = ready.any { it.type == FrameType.STREAM_CLOSE }
            if (closed) {
                streamRx.remove(domain)
                domainLastRxConn.remove(domain)
                recentlyClosedStreams.remove(domain)
                recentlyClosedStreams[domain] = seq to nowNanos
                pruneClosedStreamsLocked(nowNanos)
                queueImmediateAckLocked(domain, seq, conn)
            } else if (ackNow) {
                queueImmediateAckLocked(domain, seq, conn)
            }
            val deliveredBytes = ready.sumOf(::frameAccountedBytes)
            MultipathInboundResult(
                ready = ready,
                deliveredBytes = deliveredBytes,
                hasImmediateAck = immediateAcks.isNotEmpty(),
                hasPendingPeriodicAck = hasPendingPeriodicAckLocked(),
            )
        }
    }

    private fun queueImmediateAckLocked(domain: Int, seq: Long, preferredConn: FrameConnection? = null) {
        val prev = immediateAcks[domain]
        if (prev == null || seq >= prev.first) {
            immediateAcks[domain] = seq to (preferredConn ?: prev?.second)
        }
    }

    fun hasImmediateAcks(): Boolean = synchronized(lock) { immediateAcks.isNotEmpty() }

    fun takeImmediateAcks(): List<Triple<Int, Long, FrameConnection?>> = synchronized(lock) {
        if (immediateAcks.isEmpty()) return emptyList()
        val out = immediateAcks.entries.map { (domain, pair) ->
            Triple(domain, pair.first, pair.second ?: domainLastRxConn[domain])
        }
        immediateAcks.clear()
        for ((domain, seq, _) in out) {
            if (domain == 0) lane0Rx.markAckSent(seq) else streamRx[domain]?.markAckSent(seq)
        }
        out
    }

    private fun hasPendingPeriodicAckLocked(): Boolean =
        lane0Rx.hasPendingAck() || streamRx.values.any { it.hasPendingAck() }

    fun hasPendingPeriodicAck(): Boolean = synchronized(lock) { hasPendingPeriodicAckLocked() }

    fun takePendingPeriodicAcks(): List<Triple<Int, Long, FrameConnection?>> = synchronized(lock) {
        val out = ArrayList<Triple<Int, Long, FrameConnection?>>()
        lane0Rx.takePendingPeriodicAck()?.let { out.add(Triple(0, it, domainLastRxConn[0])) }
        for ((sid, rx) in streamRx) {
            rx.takePendingPeriodicAck()?.let { out.add(Triple(sid, it, domainLastRxConn[sid])) }
        }
        out
    }

    fun lane0RxSeq(): Long = synchronized(lock) { lane0Rx.lastContiguousSeq() }

    fun streamRxSeqs(): Map<Int, Long> = synchronized(lock) {
        buildMap {
            for ((sid, rx) in streamRx) {
                val seq = rx.lastContiguousSeq()
                if (seq > 0L) put(sid, seq)
            }
        }
    }

    fun prepareDomainReplayFromAcked(domain: Int): Int = synchronized(lock) {
        if (domain == 0) {
            lane0Tx.prepareReplay(lane0Tx.session.ackedSeq())
        } else {
            val dom = streamTx[domain] ?: return 0
            dom.prepareReplay(dom.session.ackedSeq())
        }
    }

    fun prepareReplaysForEvictedLink(conn: FrameConnection): Int = synchronized(lock) {
        linkLastAckNanos.remove(conn)
        var total = 0
        if (lane0Tx.hasUnackedOnLink(conn)) {
            total += lane0Tx.prepareReplay(lane0Tx.session.ackedSeq())
        } else if (lane0Tx.session.unackedCount() > 0) {
            total += lane0Tx.probeOldestUnacked()
        }
        for (dom in streamTx.values) {
            if (dom.hasUnackedOnLink(conn)) {
                total += dom.prepareReplay(dom.session.ackedSeq())
            } else if (dom.session.unackedCount() > 0) {
                total += dom.probeOldestUnacked()
            }
        }
        total
    }

    fun prepareAllReplays(lane0RemoteRx: Long, streamRemoteRx: Map<Int, Long>): Int =
        synchronized(lock) {
            var total = lane0Tx.prepareReplay(lane0RemoteRx)
            for ((sid, dom) in streamTx) {
                val rx = streamRemoteRx[sid] ?: dom.session.ackedSeq()
                total += dom.prepareReplay(rx)
            }
            total
        }

    fun queueAllImmediateAcks() = synchronized(lock) {
        val l0 = lane0Rx.lastContiguousSeq()
        if (l0 > 0L) queueImmediateAckLocked(0, l0)
        for ((sid, rx) in streamRx) {
            val seq = rx.lastContiguousSeq()
            if (seq > 0L) queueImmediateAckLocked(sid, seq)
        }
    }

    fun popNextReplay(excluding: Set<Int> = emptySet()): Pair<Int, Frame>? = synchronized(lock) {
        if (0 !in excluding) lane0Tx.session.popReplay()?.let { return 0 to it }
        val sids = streamTx.entries.filter { it.key !in excluding && it.value.session.hasPendingReplay() }.map { it.key }.sorted()
        for (sid in sids) {
            streamTx[sid]?.session?.popReplay()?.let { return sid to it }
        }
        null
    }

    fun recordReplaySent(
        domain: Int,
        seq: Long,
        conn: FrameConnection,
        nowNanos: Long = System.nanoTime(),
    ) = synchronized(lock) {
        if (domain == 0) {
            lane0Tx.recordReplaySent(seq, conn, nowNanos)
        } else {
            streamTx[domain]?.recordReplaySent(seq, conn, nowNanos)
        }
    }

    fun stalledLinks(
        ackStallTimeoutMs: Long,
        activeConns: Collection<FrameConnection>,
        nowNanos: Long = System.nanoTime(),
    ): List<FrameConnection> = synchronized(lock) {
        if (activeConns.isEmpty()) return@synchronized emptyList()
        val timeoutNanos = ackStallTimeoutMs.coerceAtLeast(0L) * 1_000_000L
        val out = ArrayList<FrameConnection>()
        fun addIfStalled(dom: DomainTx) {
            val dur = dom.session.stallDurationMs() ?: return
            if (dur >= ackStallTimeoutMs) {
                val conn = dom.sentMeta.firstOrNull()?.conn ?: dom.lastConn ?: return
                val lastAck = linkLastAckNanos[conn]
                if (lastAck != null && nowNanos - lastAck < timeoutNanos) {
                    return
                }
                if (activeConns.any { it === conn } && out.none { it === conn }) {
                    out.add(conn)
                }
            }
        }
        addIfStalled(lane0Tx)
        for (dom in streamTx.values) addIfStalled(dom)
        out
    }

    fun reset() = synchronized(lock) {
        lane0Tx = DomainTx(maxReplayBytes)
        streamTx.clear()
        lane0Rx = ReliableSession(maxReplayBytes, maxReorderBytes)
        streamRx.clear()
        recentlyClosedStreams.clear()
        linkLastAckNanos.clear()
        immediateAcks.clear()
        domainLastRxConn.clear()
        reqDedup.reset()
    }
}
