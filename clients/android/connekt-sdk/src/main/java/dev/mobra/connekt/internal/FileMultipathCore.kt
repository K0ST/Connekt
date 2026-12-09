package dev.mobra.connekt.internal

import android.content.ContentResolver
import android.net.Uri
import dev.mobra.connekt.FileSegment
import dev.mobra.connekt.FileSegmentState
import dev.mobra.connekt.PathTransferStats
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.util.TreeMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.roundToLong

internal const val RESUME_MIN_FILE_BYTES = 256L * 1024L
internal const val MULTIPATH_MIN_FILE_BYTES = 2L * 1024L * 1024L
internal const val BLOCK_HEADER_LEN = 12
internal const val RESUME_MAX_AGE_MS = 24L * 60L * 60L * 1000L
private const val FINGERPRINT_SAMPLE_LEN = 64 * 1024
private const val GAIN_WARMUP_NANOS = 3_000_000_000L

internal fun chooseBlockSize(fileSize: Long): Int = when {
    fileSize < 16L * 1024L * 1024L -> 256 * 1024
    fileSize < 128L * 1024L * 1024L -> 512 * 1024
    else -> 1024 * 1024
}

internal fun encodeBlockHeader(offset: Long, len: Int): ByteArray =
    ByteBuffer.allocate(BLOCK_HEADER_LEN)
        .order(ByteOrder.BIG_ENDIAN)
        .putLong(offset)
        .putInt(len)
        .array()

internal fun decodeBlockHeader(buf: ByteArray, pos: Int = 0): Pair<Long, Int>? {
    if (buf.size - pos < BLOCK_HEADER_LEN) return null
    val bb = ByteBuffer.wrap(buf, pos, BLOCK_HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
    return bb.long to bb.int
}

/**
 * Computes the fast sampling fingerprint `fp1:<64-hex>` matching Rust/iOS/JS/Python byte-for-byte.
 * Hashes `"ckfp1:" || total_size_u64_be || head_64KiB || mid_64KiB || tail_64KiB`.
 */
internal fun fastFingerprintBytes(
    totalSize: Long,
    readSlice: (offset: Long, len: Int) -> ByteArray,
): String {
    val digest = MessageDigest.getInstance("SHA-256")
    digest.update("ckfp1:".toByteArray(Charsets.US_ASCII))
    val sizeBuf = ByteBuffer.allocate(8).order(ByteOrder.BIG_ENDIAN).putLong(totalSize).array()
    digest.update(sizeBuf)

    val headLen = minOf(FINGERPRINT_SAMPLE_LEN.toLong(), totalSize).toInt()
    if (headLen > 0) {
        digest.update(readSlice(0L, headLen))
    }
    if (totalSize > FINGERPRINT_SAMPLE_LEN.toLong()) {
        val midStart = (totalSize / 2L - FINGERPRINT_SAMPLE_LEN / 2L).coerceAtLeast(0L)
        val midLen = minOf(FINGERPRINT_SAMPLE_LEN.toLong(), totalSize - midStart).toInt()
        if (midLen > 0) {
            digest.update(readSlice(midStart, midLen))
        }
        val tailStart = (totalSize - FINGERPRINT_SAMPLE_LEN.toLong()).coerceAtLeast(0L)
        val tailLen = (totalSize - tailStart).toInt()
        if (tailLen > 0) {
            digest.update(readSlice(tailStart, tailLen))
        }
    }
    return "fp1:" + digest.sha256Hex()
}

internal fun fastFingerprintFile(file: File): Pair<Long, String> {
    RandomAccessFile(file, "r").use { raf ->
        val size = raf.length()
        val fp = fastFingerprintBytes(size) { offset, len ->
            val buf = ByteArray(len)
            raf.seek(offset)
            raf.readFully(buf)
            buf
        }
        return size to fp
    }
}

internal fun fastFingerprintUri(
    resolver: ContentResolver,
    uri: Uri,
    knownSize: Long?,
): Pair<Long, String>? = runCatching {
    val pfd = resolver.openFileDescriptor(uri, "r") ?: return null
    pfd.use { fd ->
        FileInputStream(fd.fileDescriptor).channel.use { ch ->
            // statSize is negative for pipe-backed providers, whose FileChannel.size() may be zero.
            val size = knownSize ?: fd.statSize.takeIf { it >= 0L } ?: return null
            val fp = fastFingerprintBytes(size) { offset, len ->
                val bb = ByteBuffer.allocate(len)
                var pos = offset
                while (bb.hasRemaining()) {
                    val n = ch.read(bb, pos)
                    if (n < 0) error("Unexpected EOF while fingerprinting URI")
                    pos += n
                }
                bb.array()
            }
            size to fp
        }
    }
}.getOrNull()

internal fun sha256File(file: File, onRead: (Long) -> Unit = {}): Pair<Long, String> {
    val digest = MessageDigest.getInstance("SHA-256")
    var total = 0L
    val buf = ByteArray(256 * 1024)
    file.inputStream().use { input ->
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            if (n > 0) {
                digest.update(buf, 0, n)
                total += n
                onRead(total)
            }
        }
    }
    return total to digest.sha256Hex()
}

internal fun sha256Uri(resolver: ContentResolver, uri: Uri, onRead: (Long) -> Unit): Pair<Long, String> {
    val digest = MessageDigest.getInstance("SHA-256")
    var total = 0L
    val buf = ByteArray(256 * 1024)
    val input = resolver.openInputStream(uri) ?: error("Cannot open URI for hashing")
    input.use { stream ->
        while (true) {
            val n = stream.read(buf)
            if (n < 0) break
            if (n > 0) {
                digest.update(buf, 0, n)
                total += n
                onRead(total)
            }
        }
    }
    return total to digest.sha256Hex()
}

internal fun normalizeRanges(raw: List<Pair<Long, Long>>, totalSize: Long): List<Pair<Long, Long>> {
    val filtered = raw.mapNotNull { (s, e) ->
        val cs = s.coerceAtLeast(0L)
        val ce = e.coerceAtMost(totalSize)
        if (cs < ce) cs to ce else null
    }.sortedBy { it.first }
    val out = ArrayList<Pair<Long, Long>>(filtered.size)
    for ((s, e) in filtered) {
        if (out.isNotEmpty() && s <= out.last().second) {
            val prev = out.removeAt(out.lastIndex)
            out.add(prev.first to maxOf(prev.second, e))
        } else {
            out.add(s to e)
        }
    }
    return out
}

internal fun missingRanges(completed: List<Pair<Long, Long>>, totalSize: Long): List<Pair<Long, Long>> {
    val norm = normalizeRanges(completed, totalSize)
    val out = ArrayList<Pair<Long, Long>>()
    var cursor = 0L
    for ((s, e) in norm) {
        if (s > cursor) out.add(cursor to s)
        cursor = maxOf(cursor, e)
    }
    if (cursor < totalSize) out.add(cursor to totalSize)
    return out
}

internal class RangeTracker(
    val totalSize: Long,
    initialResumed: List<Pair<Long, Long>> = emptyList(),
) {
    private data class DoneInterval(
        val start: Long,
        val end: Long,
        val transport: String,
        val resumed: Boolean,
    )

    private class PathMeter(nowNanos: Long) {
        var totalBytes: Long = 0L
        var windowBytes: Long = 0L
        var windowStartNanos: Long = nowNanos
        var ewmaBps: Double = 0.0

        fun record(bytes: Long, nowNanos: Long) {
            totalBytes += bytes
            roll(nowNanos)
            windowBytes += bytes
            val elapsedSec = (nowNanos - windowStartNanos) / 1_000_000_000.0
            if (elapsedSec >= 0.2) {
                val inst = windowBytes / elapsedSec
                ewmaBps = if (ewmaBps == 0.0) inst else 0.5 * ewmaBps + 0.5 * inst
            }
        }

        private fun roll(nowNanos: Long) {
            val elapsedSec = (nowNanos - windowStartNanos) / 1_000_000_000.0
            if (elapsedSec >= 1.0) {
                val sample = windowBytes / elapsedSec
                ewmaBps = if (ewmaBps == 0.0) sample else 0.65 * ewmaBps + 0.35 * sample
                windowBytes = 0L
                windowStartNanos = nowNanos
            }
        }

        fun stats(nowNanos: Long): PathTransferStats {
            roll(nowNanos)
            val elapsedSec = (nowNanos - windowStartNanos) / 1_000_000_000.0
            val bps = when {
                ewmaBps > 0.0 -> ewmaBps.roundToLong()
                windowBytes > 0L && elapsedSec > 0.001 -> (windowBytes / elapsedSec).roundToLong()
                else -> 0L
            }
            return PathTransferStats(bytes = totalBytes, bytesPerSec = bps)
        }
    }

    private val lock = Any()
    private val done = TreeMap<Long, DoneInterval>()
    private var completedBytes = 0L
    private val active = HashMap<Pair<Long, String>, Long>()
    private val meters = HashMap<String, PathMeter>()
    val resumedBytes: Long

    init {
        val norm = normalizeRanges(initialResumed, totalSize)
        var sum = 0L
        for ((s, e) in norm) {
            done[s] = DoneInterval(s, e, "resumed", true)
            sum += e - s
        }
        resumedBytes = sum
        completedBytes = sum
    }

    fun markActive(start: Long, end: Long, transport: String) = synchronized(lock) {
        val ce = end.coerceAtMost(totalSize)
        if (start < ce) active[start to transport] = ce
    }

    fun clearAllActiveFor(transport: String) = synchronized(lock) {
        val it = active.entries.iterator()
        while (it.hasNext()) {
            if (it.next().key.second == transport) it.remove()
        }
    }

    fun markDone(
        start: Long, end: Long, transport: String, nowNanos: Long = System.nanoTime(),
        receivedByPath: Map<String, Long>? = null,
    ): Long =
        synchronized(lock) {
            val ce = end.coerceAtMost(totalSize)
            if (start >= ce) return 0L
            active.remove(start to transport)

            var current = maxOf(start, done.floorEntry(start)?.value?.end ?: start)
            var added = 0L
            while (current < ce) {
                val next = done.ceilingEntry(current)?.value
                val gapEnd = minOf(ce, next?.start ?: ce)
                if (current < gapEnd) {
                    added += gapEnd - current
                    val previous = done.lowerEntry(current)?.value
                    val left = if (previous != null && previous.end == current &&
                        previous.transport == transport && !previous.resumed) previous.start else current
                    val right = if (next != null && next.start == gapEnd && next.transport == transport &&
                        !next.resumed) {
                        done.remove(next.start)
                        next.end
                    } else gapEnd
                    done[left] = DoneInterval(left, right, transport, false)
                }
                current = next?.end ?: ce
            }
            if (added > 0) {
                completedBytes += added
                if (receivedByPath != null && added == ce - start) {
                    for ((path, bytes) in receivedByPath) meters.getOrPut(path) { PathMeter(nowNanos) }.record(bytes, nowNanos)
                } else {
                    meters.getOrPut(transport) { PathMeter(nowNanos) }.record(added, nowNanos)
                }
            }
            added
        }

    fun intervalCount(): Int = synchronized(lock) { done.size }

    fun totalCompletedBytes(): Long = synchronized(lock) { completedBytes }

    fun completedRanges(): List<Pair<Long, Long>> = synchronized(lock) {
        val ranges = ArrayList<Pair<Long, Long>>()
        for (interval in done.values) {
            val last = ranges.lastOrNull()
            if (last != null && last.second == interval.start) ranges[ranges.lastIndex] = last.first to interval.end
            else ranges.add(interval.start to interval.end)
        }
        ranges
    }

    fun byPathStats(nowNanos: Long = System.nanoTime()): Map<String, PathTransferStats> =
        synchronized(lock) {
            val out = LinkedHashMap<String, PathTransferStats>(meters.size)
            for ((k, m) in meters.entries.sortedBy { it.key }) {
                out[k] = m.stats(nowNanos)
            }
            out
        }

    fun mergedSegments(): List<FileSegment> = synchronized(lock) {
        val raw = ArrayList<FileSegment>(done.size + active.size)
        for (iv in done.values) {
            raw.add(
                FileSegment(
                    start = iv.start,
                    end = iv.end,
                    transport = iv.transport,
                    state = if (iv.resumed) FileSegmentState.RESUMED else FileSegmentState.DONE,
                ),
            )
        }
        for ((key, end) in active) {
            val (start, transport) = key
            val alreadyDone = (done.floorEntry(start)?.value?.end ?: Long.MIN_VALUE) >= end
            if (!alreadyDone) {
                raw.add(FileSegment(start, end, transport, FileSegmentState.ACTIVE))
            }
        }
        raw.sortWith(compareBy<FileSegment> { it.start }.thenBy { it.state.ordinal })
        val merged = ArrayList<FileSegment>(raw.size)
        for (seg in raw) {
            if (merged.isNotEmpty()) {
                val last = merged.last()
                if (last.transport == seg.transport && last.state == seg.state && seg.start <= last.end) {
                    merged[merged.lastIndex] = last.copy(end = maxOf(last.end, seg.end))
                    continue
                }
            }
            merged.add(seg)
        }
        merged
    }
}

internal class FileAckWindow {
    data class Pending(val lastSeq: Long, val offset: Long, val len: Int, val startedNanos: Long)
    private val pending = ArrayDeque<Pending>()
    private var bytes = 0
    private var limit = 128 * 1024
    private var shortestAckNanos = Long.MAX_VALUE
    val isEmpty get() = pending.isEmpty()

    fun nextBlockLimit(negotiated: Int, onlyWorker: Boolean): Int? {
        val effective = if (onlyWorker) 2 * 1024 * 1024 else limit
        val slice = minOf(negotiated, effective / 2)
        return slice.takeIf { effective - bytes >= it }
    }

    fun push(lastSeq: Long, offset: Long, len: Int, startedNanos: Long) {
        pending.addLast(Pending(lastSeq, offset, len, startedNanos))
        bytes += len
    }

    fun popReceived(ack: Long, nowNanos: Long): Pending? {
        val block = pending.firstOrNull() ?: return null
        if (block.lastSeq > ack) return null
        pending.removeFirst()
        bytes -= block.len
        val elapsed = nowNanos - block.startedNanos
        shortestAckNanos = minOf(shortestAckNanos, elapsed)
        val extraDelay = elapsed - shortestAckNanos
        if (extraDelay <= 30_000_000L) limit = minOf(2 * 1024 * 1024, limit + block.len)
        else if (extraDelay >= 70_000_000L) limit = maxOf(128 * 1024, limit / 2)
        return block
    }
}

internal sealed class NextBlockResult {
    data class Block(val offset: Long, val len: Int, val takeover: Boolean) : NextBlockResult()
    data class Wait(val delayMs: Long) : NextBlockResult()
    data class WaitForReceiver(val written: Long) : NextBlockResult()
    object Done : NextBlockResult()
}

internal class MultipathJobQueue(
    missing: List<Pair<Long, Long>>,
    blockSize: Int,
    private val startedAtNanos: Long = System.nanoTime(),
    private val receiverWindow: Long? = null,
    resumedBytes: Long = 0,
) {
    private data class InflightBlock(
        val offset: Long,
        val len: Int,
        var ownerGroup: String,
        var assignedAtNanos: Long,
        var takenOver: Boolean = false,
    )

    private class GroupStats {
        var completedBlocks: Long = 0L
        var completedBytes: Long = 0L
        var totalDurationNanos: Long = 0L

        fun avgBlockMs(): Double =
            if (completedBlocks == 0L) 0.0 else (totalDurationNanos / completedBlocks) / 1_000_000.0

        fun avgBytesPerSec(): Double =
            if (totalDurationNanos <= 0L) 0.0 else completedBytes * 1_000_000_000.0 / totalDurationNanos
    }

    private val lock = Any()
    private val pending = ArrayDeque<Pair<Long, Int>>()
    private val retries = TreeMap<Long, Int>()
    // The receiver counts unique file bytes (including resumed ranges), across all workers.
    private val written = MutableStateFlow(resumedBytes)
    private var issued = resumedBytes
    private var waitingBlockBytes = 0
    private var returnedBlocks = 0L
    private var reassignedBlocks = 0L
    private var takeovers = 0L

    private fun lacksReceiverCredit(): Boolean = receiverWindow != null && waitingBlockBytes > 0 &&
        issued - written.value + waitingBlockBytes > receiverWindow

    fun needsReceiverProgress(): Boolean = synchronized(lock) {
        receiverWindow != null && pending.isNotEmpty() &&
            (lacksReceiverCredit() || issued - written.value >= maxOf(1L, receiverWindow / 4))
    }

    fun waitingForReceiver(): Boolean = synchronized(lock) { lacksReceiverCredit() }

    fun stalledSummary(): String = synchronized(lock) {
        val now = System.nanoTime()
        val oldest = inflight.values.sortedBy { it.assignedAtNanos }.take(4).joinToString { b ->
            "${b.ownerGroup}@${b.offset}+${b.len}/${(now - b.assignedAtNanos) / 1_000_000}ms"
        }
        "issued=$issued written=${written.value} reserved=${issued - written.value} " +
            "window=$receiverWindow wanted=$waitingBlockBytes unassigned=${pending.size} retries=${retries.size} " +
            "returned=$returnedBlocks reassigned=$reassignedBlocks takeovers=$takeovers " +
            "inflight=${inflight.size} oldest=[$oldest] paused=$pausedGroups"
    }


    fun reportWritten(bytes: Long) = synchronized(lock) {
        require(bytes in 0..issued) { "Invalid receiver file progress" }
        if (bytes > written.value) written.value = bytes
    }

    suspend fun awaitReceiverProgress(previous: Long) = written.first { it > previous }

    private val inflight = HashMap<Long, InflightBlock>()
    private val groupStats = HashMap<String, GroupStats>()
    private val pausedGroups = HashSet<String>()

    init {
        val bs = blockSize.coerceAtLeast(16 * 1024).toLong()
        for ((s, e) in missing) {
            var pos = s
            while (pos < e) {
                val len = minOf(bs, e - pos).toInt()
                pending.addLast(pos to len)
                pos += len
            }
        }
    }

    fun isFinished(): Boolean = synchronized(lock) { pending.isEmpty() && retries.isEmpty() && inflight.isEmpty() }

    fun clearPausedGroupsIfSingleWorker(activeGroupCount: Int) = synchronized(lock) {
        if (activeGroupCount <= 1) {
            pausedGroups.clear()
        }
    }

    /** Returns the next block to send, a backoff wait directive, or Done when all blocks are complete. */
    fun nextBlock(
        group: String,
        nowNanos: Long = System.nanoTime(),
        activeGroupCount: Int = 2,
        maxLen: Int = Int.MAX_VALUE,
    ): NextBlockResult = synchronized(lock) {
        if (pending.isEmpty() && retries.isEmpty() && inflight.isEmpty()) {
            return NextBlockResult.Done
        }

        if (activeGroupCount <= 1) {
            pausedGroups.clear()
        } else {
            if (group in pausedGroups) {
                return NextBlockResult.Wait(100L)
            }
            // Gain protection (<1.15x): pause a path >10x slower than the fastest active path after 3s warmup.
            if (nowNanos - startedAtNanos >= GAIN_WARMUP_NANOS && groupStats.size >= 2) {
                val myStats = groupStats[group]
                if (myStats != null && myStats.completedBlocks >= 2L) {
                    val myBps = myStats.avgBytesPerSec()
                    val fastest = groupStats.entries
                        .filter { it.key != group && it.value.completedBlocks >= 2L }
                        .maxByOrNull { it.value.avgBytesPerSec() }
                    if (fastest != null && myBps > 0.0 && fastest.value.avgBytesPerSec() / myBps > 10.0) {
                        val otherActive = inflight.values.any { it.ownerGroup != group }
                        if (otherActive || pending.size <= 2) {
                            // If the formerly faster path slows down, the newly preferred one
                            // must be able to claim work before this worker pauses.
                            pausedGroups.remove(fastest.key)
                            pausedGroups.add(group)
                            return NextBlockResult.Wait(100L)
                        }
                    }
                }
            }
        }

        val retry = retries.pollFirstEntry()
        if (retry != null) {
            reassignedBlocks++
            inflight[retry.key] = InflightBlock(retry.key, retry.value, group, nowNanos)
            return NextBlockResult.Block(retry.key, retry.value, false)
        }
        val fresh = pending.firstOrNull()
        waitingBlockBytes = 0
        if (fresh != null) {
            val (off, remaining) = fresh
            val slice = minOf(maxLen, remaining)
            val count = receiverWindow?.let { minOf(slice.toLong(), maxOf(1L, it / 4)).toInt() } ?: slice
            if (receiverWindow == null || issued - written.value + count <= receiverWindow) {
                pending.removeFirst()
                if (count < remaining) pending.addFirst(off + count to remaining - count)
                issued += count
                inflight[off] = InflightBlock(off, count, group, nowNanos)
                return NextBlockResult.Block(off, count, false)
            }
            waitingBlockBytes = count
        }

        // Tail-end takeover: duplicate a stalled inflight block from another group.
        var totalBlocks = 0L
        var totalMs = 0.0
        for (s in groupStats.values) {
            if (s.completedBlocks > 0L) {
                totalBlocks += s.completedBlocks
                totalMs += s.avgBlockMs() * s.completedBlocks
            }
        }
        val avgMs = if (totalBlocks > 0L) totalMs / totalBlocks else 150.0
        val thresholdNanos = (maxOf(400.0, avgMs * 2.0) * 1_000_000.0).toLong()
        val victim = inflight.values
            .filter { it.ownerGroup != group && !it.takenOver && nowNanos - it.assignedAtNanos >= thresholdNanos }
            .minByOrNull { it.assignedAtNanos }
        if (victim != null) {
            takeovers++
            victim.takenOver = true
            return NextBlockResult.Block(victim.offset, victim.len, true)
        }
        if (lacksReceiverCredit()) NextBlockResult.WaitForReceiver(written.value) else NextBlockResult.Wait(25L)
    }

    fun markDone(offset: Long, len: Int, group: String, durationNanos: Long) = synchronized(lock) {
        if (inflight.remove(offset) == null && retries.remove(offset) == null) return@synchronized
        var s = groupStats[group]
        if (s == null) {
            s = GroupStats()
            groupStats[group] = s
        }
        s.completedBlocks += 1L
        s.completedBytes += len.toLong()
        s.totalDurationNanos += durationNanos.coerceAtLeast(1_000L)
    }

    fun returnInflight(group: String) = synchronized(lock) {
        pausedGroups.remove(group)
        groupStats.remove(group)
        val it = inflight.entries.iterator()
        while (it.hasNext()) {
            val e = it.next()
            if (e.value.ownerGroup == group) {
                returnedBlocks++
                retries[e.key] = e.value.len
                it.remove()
            }
        }
    }
}

internal class RateLimiter(private val maxBytesPerSec: Long) {
    private val lock = Any()
    private var tokens: Double = maxBytesPerSec.toDouble()
    private var lastRefillNanos: Long = System.nanoTime()

    suspend fun acquire(bytes: Int) {
        if (maxBytesPerSec <= 0L || bytes <= 0) return
        val burst = maxOf(maxBytesPerSec.toDouble(), bytes.toDouble())
        while (true) {
            val sleepMs = synchronized(lock) {
                val now = System.nanoTime()
                val elapsedSec = ((now - lastRefillNanos).coerceAtLeast(0L)) / 1_000_000_000.0
                lastRefillNanos = now
                tokens = minOf(burst, tokens + elapsedSec * maxBytesPerSec.toDouble())
                if (tokens >= bytes.toDouble()) {
                    tokens -= bytes.toDouble()
                    0L
                } else {
                    val deficit = bytes.toDouble() - tokens
                    ((deficit / maxBytesPerSec.toDouble()) * 1000.0).toLong().coerceIn(5L, 250L)
                }
            }
            if (sleepMs <= 0L) return
            delay(sleepMs)
        }
    }
}

/** One permanent file per destination directory. Each key locks a byte range beyond EOF,
 * without allocating file contents. Never removing the anchor avoids locking a replaced inode.
 * Reuse an open descriptor while any range is held: on POSIX, closing another descriptor for
 * the same inode can also drop the process's other record locks. */
internal object CheckpointLocks {
    internal const val ANCHOR = ".connekt-checkpoint-lock-v1"
    private val keyName = Regex("\\.connekt-resume-([0-9a-f]{24})\\.ckresume\\.json")
    private class Guard(val file: java.io.RandomAccessFile, var users: Int = 0)
    private val open = mutableMapOf<File, Guard>()

    @Synchronized
    fun tryAcquire(metadata: File): java.io.Closeable? {
        val digest = requireNotNull(keyName.matchEntire(metadata.name)).groupValues[1]
        val offset = digest.take(8).toLong(16) and 0x7fff_ffffL
        val anchor = File(metadata.parentFile!!.canonicalFile, ANCHOR)
        val guard = open.getOrPut(anchor) {
            if (anchor.canonicalFile != anchor || (anchor.exists() && !anchor.isFile)) {
                throw java.io.IOException("Checkpoint lock path is unavailable")
            }
            Guard(java.io.RandomAccessFile(anchor, "rw"))
        }
        try {
            val range = try {
                guard.file.channel.tryLock(offset, 1L, false)
            } catch (_: java.nio.channels.OverlappingFileLockException) { null } ?: return null
            guard.users++
            return object : java.io.Closeable {
                private var released = false
                override fun close() = synchronized(this@CheckpointLocks) {
                    if (!released) {
                        released = true
                        try { range.release() } finally {
                            guard.users--
                            closeUnused(anchor, guard)
                        }
                    }
                }
            }
        } finally { closeUnused(anchor, guard) }
    }

    private fun closeUnused(anchor: File, guard: Guard) {
        if (guard.users == 0) {
            open.remove(anchor)
            guard.file.close()
        }
    }
}

internal object ResumeCheckpointStore {
    private val writeLock = Any()

    private fun keyHash(
        src: String,
        channel: String,
        name: String,
        fingerprint: String,
        totalSize: Long,
    ): String {
        val d = MessageDigest.getInstance("SHA-256")
        d.update(src.toByteArray(Charsets.UTF_8))
        d.update(0)
        d.update(channel.toByteArray(Charsets.UTF_8))
        d.update(0)
        d.update(name.toByteArray(Charsets.UTF_8))
        d.update(0)
        d.update(fingerprint.toByteArray(Charsets.UTF_8))
        d.update(0)
        d.update(totalSize.toString().toByteArray(Charsets.US_ASCII))
        return d.sha256Hex().substring(0, 24)
    }

    fun checkpointFiles(
        dir: File,
        src: String,
        channel: String,
        fingerprint: String,
        totalSize: Long,
        name: String = "",
    ): Pair<File, File> {
        val stem = ".connekt-resume-" + keyHash(src, channel, name, fingerprint, totalSize)
        return File(dir, "$stem.part") to File(dir, "$stem.ckresume.json")
    }

    fun load(
        dir: File,
        src: String,
        channel: String,
        fingerprint: String,
        totalSize: Long,
        name: String = "",
        maxAgeMs: Long = RESUME_MAX_AGE_MS,
    ): Triple<File, File, List<Pair<Long, Long>>>? {
        val (partFile, metaFile) = checkpointFiles(dir, src, channel, fingerprint, totalSize, name)
        if (!partFile.isFile || !metaFile.isFile) return null
        val json = runCatching { JSONObject(metaFile.readText(Charsets.UTF_8)) }.getOrNull() ?: return null
        if (json.has("version") && !json.isNull("version")) {
            val version = json.opt("version")
            if (version !is Number || version.toLong() != 1L || version.toDouble() != 1.0) {
                return null
            }
        }
        if (json.optString("src") != src ||
            json.optString("channel") != channel ||
            json.optString("fingerprint") != fingerprint ||
            json.optLong("size", -1L) != totalSize
        ) {
            return null
        }
        val updatedAt = json.optLong("updated_at_ms", 0L)
        val nowMs = System.currentTimeMillis()
        if (nowMs - updatedAt > maxAgeMs) {
            partFile.delete()
            metaFile.delete()
            return null
        }
        val partLen = partFile.length()
        if (partLen > totalSize) {
            partFile.delete()
            metaFile.delete()
            return null
        }
        val arr = json.optJSONArray("completed_ranges") ?: return null
        val raw = ArrayList<Pair<Long, Long>>(arr.length())
        for (i in 0 until arr.length()) {
            val pair = arr.optJSONArray(i) ?: continue
            if (pair.length() >= 2) {
                raw.add(pair.optLong(0, -1L) to pair.optLong(1, -1L))
            }
        }
        val norm = normalizeRanges(raw, totalSize)
        if (arr.length() > 0 && norm.isEmpty()) return null
        val maxEnd = norm.maxOfOrNull { it.second } ?: 0L
        if (partLen < maxEnd) return null
        return Triple(partFile, metaFile, norm)
    }

    fun save(
        metaFile: File,
        src: String,
        channel: String,
        fingerprint: String,
        totalSize: Long,
        ranges: List<Pair<Long, Long>>,
        name: String = "",
    ) {
        synchronized(writeLock) {
            val arr = JSONArray()
            for ((s, e) in ranges) {
                arr.put(JSONArray().put(s).put(e))
            }
            val obj = JSONObject()
                .put("version", 1)
                .put("name", name)
                .put("src", src)
                .put("channel", channel)
                .put("fingerprint", fingerprint)
                .put("size", totalSize)
                .put("updated_at_ms", System.currentTimeMillis())
                .put("completed_ranges", arr)
            val payload = obj.toString()
            val tmp = runCatching { File.createTempFile(".ckresume-", ".tmp", metaFile.parentFile) }.getOrNull() ?: return
            val result = runCatching {
                tmp.writeText(payload, Charsets.UTF_8)
                if (!tmp.renameTo(metaFile)) {
                    metaFile.writeText(payload, Charsets.UTF_8)
                    tmp.delete()
                }
            }
            if (result.isFailure) {
                runCatching { tmp.delete() }
            }
        }
    }

    fun cleanupExpired(dir: File, maxAgeMs: Long = RESUME_MAX_AGE_MS) {
        val nowMs = System.currentTimeMillis()
        val files = dir.listFiles() ?: return
        for (file in files) {
            val name = file.name
            if (!name.startsWith(".connekt-resume-") || !name.endsWith(".ckresume.json")) continue
            // Read and delete under the same lease as a live receive. A record listed
            // before another process resumed may already contain new progress here.
            runCatching {
                CheckpointLocks.tryAcquire(file)?.use {
                    val obj = JSONObject(file.readText(Charsets.UTF_8))
                    val (part, expected) = checkpointFiles(dir, obj.getString("src"), obj.getString("channel"),
                        obj.getString("fingerprint"), obj.getLong("size"), obj.getString("name"))
                    if (expected.name == name && obj.getInt("version") == 1 && obj.has("completed_ranges") &&
                        part.isFile && nowMs - obj.getLong("updated_at_ms") > maxAgeMs) {
                        part.delete()
                        file.delete()
                    }
                }
            }
        }
    }
}
