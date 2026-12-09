package dev.mobra.connekt.file

import dev.mobra.connekt.FileSegmentState
import dev.mobra.connekt.internal.FileAckWindow
import dev.mobra.connekt.internal.LinkProfiler
import dev.mobra.connekt.internal.MultipathJobQueue
import dev.mobra.connekt.internal.NextBlockResult
import dev.mobra.connekt.internal.RangeTracker
import dev.mobra.connekt.internal.ResumeCheckpointStore
import dev.mobra.connekt.internal.decodeBlockHeader
import dev.mobra.connekt.internal.encodeBlockHeader
import dev.mobra.connekt.internal.fastFingerprintBytes
import dev.mobra.connekt.internal.fastFingerprintFile
import dev.mobra.connekt.internal.missingRanges
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import org.json.JSONObject

class FileMultipathResumeTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private class DummyConn(override val transport: TransportKind) : FrameConnection {
        override fun readFrame(): Frame? = null
        override fun writeFrame(frame: Frame) = Unit
        override fun close() = Unit
    }

    @Test
    fun aSolePathUsesFullCreditAndHighStableLatencyAllowsGrowth() {
        val mib = 1024 * 1024
        val window = FileAckWindow()
        assertEquals(mib, window.nextBlockLimit(mib, true))
        window.push(17, 0, mib, 0)
        assertNull(window.nextBlockLimit(mib, false))
        assertNull(window.popReceived(16, 85_000_000))
        assertNotNull(window.popReceived(17, 85_000_000))
        val next = requireNotNull(window.nextBlockLimit(mib, false))
        assertTrue(next > 64 * 1024)
        window.push(32, mib.toLong(), next, 0)
        assertNotNull(window.popReceived(32, 85_000_000))
        assertTrue(requireNotNull(window.nextBlockLimit(mib, false)) > next)
    }

    @Test
    fun retransmissionsReuseReceiverCreditAndResumedBytesAreNotCharged() {
        val queue = MultipathJobQueue(listOf(100L to 108L), 64 * 1024, receiverWindow = 4, resumedBytes = 100)
        val first = queue.nextBlock("usb") as NextBlockResult.Block
        repeat(3) { assertTrue(queue.nextBlock("usb") is NextBlockResult.Block) }
        assertTrue(queue.nextBlock("lan") is NextBlockResult.WaitForReceiver)
        queue.returnInflight("usb")
        assertEquals(first, queue.nextBlock("lan", activeGroupCount = 1))
        repeat(3) { assertTrue(queue.nextBlock("lan", activeGroupCount = 1) is NextBlockResult.Block) }
        assertTrue(queue.nextBlock("lan", activeGroupCount = 1) is NextBlockResult.WaitForReceiver)
        assertTrue(queue.waitingForReceiver())
        queue.reportWritten(103)
        assertTrue("New disk credit must clear the stalled state immediately", !queue.waitingForReceiver())
        assertEquals(104L, (queue.nextBlock("lan", activeGroupCount = 1) as NextBlockResult.Block).offset)
    }

    @Test
    fun reversingPathSpeedsKeepsOneWorkerAbleToRequestNewBlocks() {
        val chunk = 64 * 1024
        val queue = MultipathJobQueue(listOf(0L to 20L * chunk), chunk, startedAtNanos = 0)
        val now = 4_000_000_000L
        fun finish(group: String, elapsed: Long) {
            val block = queue.nextBlock(group, nowNanos = 0) as NextBlockResult.Block
            queue.markDone(block.offset, block.len, group, elapsed)
        }
        repeat(2) {
            finish("lan", 100_000_000L)
            finish("usb", 1_000_000L)
        }
        // Outstanding blocks from both paths remain when the once-fast USB slows down.
        assertTrue(queue.nextBlock("lan", nowNanos = 0) is NextBlockResult.Block)
        val delayedUsb = queue.nextBlock("usb", nowNanos = 0) as NextBlockResult.Block
        assertEquals(NextBlockResult.Wait(100L), queue.nextBlock("lan", now))
        queue.markDone(delayedUsb.offset, delayedUsb.len, "usb", 8_000_000_000L)
        queue.nextBlock("usb", now)
        val next = listOf("lan", "usb").map { queue.nextBlock(it, now) }
        assertTrue("Both workers were paused: $next", next.any { it is NextBlockResult.Block })
    }

    @Test
    fun tenGiBCreditSurvivesDelayedDiskReportsAndWorkerRestarts() {
        val mib = 1024 * 1024
        val total = 10L * 1024 * mib + 12345
        val resumed = 349_971L
        val queue = MultipathJobQueue(listOf(resumed to total), mib, receiverWindow = 2L * mib, resumedBytes = resumed)
        val disk = java.util.TreeMap<Long, Int>()
        val groups = listOf("lan", "usb")
        val queued = groups.associateWith { ArrayDeque<NextBlockResult.Block>() }
        val random = java.util.Random(19)
        var written = resumed
        var step = 0
        while (!queue.isFinished()) {
            check(step < 200_000) { queue.stalledSummary() }
            val group = groups[step % 2]
            val pipe = queued.getValue(group)
            if (pipe.isNotEmpty() && step % 173 == 0) {
                queue.returnInflight(group)
                pipe.clear()
            }
            repeat(3) {
                val limit = if (group == "lan") 64 * 1024 + random.nextInt(256 * 1024) else mib
                val next = queue.nextBlock(group, nowNanos = 2_000_000L * step, maxLen = limit)
                if (next is NextBlockResult.Block) pipe.addLast(next)
            }
            if (pipe.isNotEmpty()) {
                val block = pipe.removeFirst()
                val old = disk.put(block.offset, block.len)
                if (old == null) written += block.len.toLong() else assertEquals(old, block.len)
                queue.markDone(block.offset, block.len, group, 20_000_000L)
            }
            if (step % 7 == 0) queue.reportWritten(written)
            step++
        }
        var expected = resumed
        for ((off, len) in disk) {
            assertEquals(expected, off)
            expected += len
        }
        assertEquals(total, expected)
        assertEquals(total, written)
    }

    @Test
    fun failedWorkersReturnEveryUnacknowledgedRangeWithItsOriginalBoundaries() {
        val chunk = 64 * 1024
        val queue = MultipathJobQueue(listOf(0L to 4L * chunk), 4 * chunk)
        val first = queue.nextBlock("lan", maxLen = 2 * chunk) as NextBlockResult.Block
        val second = queue.nextBlock("lan", maxLen = chunk) as NextBlockResult.Block
        queue.returnInflight("lan")
        assertEquals(first, queue.nextBlock("usb", activeGroupCount = 1, maxLen = chunk))
        queue.markDone(first.offset, first.len, "usb", 1000L)
        assertEquals(second, queue.nextBlock("usb", activeGroupCount = 1, maxLen = chunk))
        queue.markDone(second.offset, second.len, "usb", 1000L)
        val last = queue.nextBlock("usb", activeGroupCount = 1, maxLen = chunk) as NextBlockResult.Block
        assertEquals(3L * chunk, last.offset)
        queue.markDone(last.offset, last.len, "usb", 1000L)
        assertTrue(queue.isFinished())
    }

    @Test
    fun fastFingerprintIsDeterministicAndSensitiveToHeadMidTailAndSize() {
        val data = ByteArray(400 * 1024) { i -> ((i * 31 + 7) % 251).toByte() }
        val f = File(tempFolder.root, "sample.bin")
        f.writeBytes(data)

        val (sz1, fp1) = fastFingerprintFile(f)
        assertEquals(data.size.toLong(), sz1)
        assertTrue(fp1.startsWith("fp1:"))
        assertEquals(68, fp1.length)

        // Matches direct slice computation byte-for-byte.
        val direct = fastFingerprintBytes(data.size.toLong()) { off, len ->
            data.copyOfRange(off.toInt(), off.toInt() + len)
        }
        assertEquals(fp1, direct)

        // Mutating head, middle, tail, or size changes the fingerprint.
        val modHead = data.copyOf().also { it[10] = (it[10].toInt() xor 0xFF).toByte() }
        val modMid = data.copyOf().also { it[data.size / 2] = (it[data.size / 2].toInt() xor 0xFF).toByte() }
        val modTail = data.copyOf().also { it[data.size - 10] = (it[data.size - 10].toInt() xor 0xFF).toByte() }
        assertNotEquals(fp1, fastFingerprintBytes(modHead.size.toLong()) { o, l -> modHead.copyOfRange(o.toInt(), o.toInt() + l) })
        assertNotEquals(fp1, fastFingerprintBytes(modMid.size.toLong()) { o, l -> modMid.copyOfRange(o.toInt(), o.toInt() + l) })
        assertNotEquals(fp1, fastFingerprintBytes(modTail.size.toLong()) { o, l -> modTail.copyOfRange(o.toInt(), o.toInt() + l) })
        assertNotEquals(fp1, fastFingerprintBytes((data.size - 1).toLong()) { o, l -> data.copyOfRange(o.toInt(), o.toInt() + l) })
    }

    @Test
    fun blockHeaderRoundTripsBigEndian() {
        val hdr = encodeBlockHeader(123_456_789_012L, 524_288)
        assertEquals(12, hdr.size)
        val decoded = decodeBlockHeader(hdr)
        assertEquals(123_456_789_012L to 524_288, decoded)
    }

    @Test
    fun rangeTrackerMergesSegmentsAndTracksPerPathStats() {
        val total = 1024L * 1024L
        val tracker = RangeTracker(total, listOf(0L to 256L * 1024L))
        assertEquals(256L * 1024L, tracker.resumedBytes)
        assertEquals(listOf(256L * 1024L to total), missingRanges(tracker.completedRanges(), total))

        val t0 = 1_000_000_000L
        tracker.markActive(512L * 1024L, 768L * 1024L, "lan")
        tracker.markDone(256L * 1024L, 512L * 1024L, "usb", t0)
        // Duplicate/takeover completion does not double-count.
        assertEquals(0L, tracker.markDone(256L * 1024L, 512L * 1024L, "lan", t0 + 10_000_000L))

        val segs = tracker.mergedSegments()
        assertEquals(3, segs.size)
        assertEquals(FileSegmentState.RESUMED, segs[0].state)
        assertEquals(FileSegmentState.DONE, segs[1].state)
        assertEquals("usb", segs[1].transport)
        assertEquals(FileSegmentState.ACTIVE, segs[2].state)
        assertEquals("lan", segs[2].transport)

        val byPath = tracker.byPathStats(t0 + 250_000_000L)
        assertEquals(256L * 1024L, byPath["usb"]?.bytes)
    }

    @Test
    fun rangeTrackerCoalescesContiguousAndOutOfOrderIntervals() {
        val chunkSize = 64L * 1024L
        val chunks = 1_000
        val total = chunkSize * chunks
        val tracker = RangeTracker(total)
        val t0 = 1_000_000_000L

        for (i in 0 until chunks) {
            val start = i.toLong() * chunkSize
            assertEquals(chunkSize, tracker.markDone(start, start + chunkSize, "usb", t0 + i * 1_000L))
        }

        assertEquals(1, tracker.intervalCount())
        assertEquals(total, tracker.totalCompletedBytes())
        val segs = tracker.mergedSegments()
        assertEquals(1, segs.size)
        assertEquals(0L, segs[0].start)
        assertEquals(total, segs[0].end)
        assertEquals("usb", segs[0].transport)
        assertEquals(FileSegmentState.DONE, segs[0].state)

        // Out-of-order chunks with same transport coalesce when bridging gaps, while differing
        // transports stay separated.
        val ooo = RangeTracker(4L * chunkSize)
        ooo.markDone(0L, chunkSize, "lan", t0)
        ooo.markDone(2L * chunkSize, 3L * chunkSize, "lan", t0 + 1_000L)
        assertEquals(2, ooo.intervalCount())
        ooo.markDone(chunkSize, 2L * chunkSize, "lan", t0 + 2_000L)
        assertEquals(1, ooo.intervalCount())
        ooo.markDone(3L * chunkSize, 4L * chunkSize, "usb", t0 + 3_000L)
        assertEquals(2, ooo.intervalCount())
        assertEquals(4L * chunkSize, ooo.totalCompletedBytes())
    }

    @Test
    fun jobQueueSupportsTailTakeoverAndReturnInflight() {
        val t0 = 10_000_000_000L
        val queue = MultipathJobQueue(listOf(0L to 512L * 1024L), 256 * 1024, t0)
        val j1 = queue.nextBlock("usb", t0) as NextBlockResult.Block
        val j2 = queue.nextBlock("lan", t0) as NextBlockResult.Block
        assertEquals(0L, j1.offset)
        assertEquals(256L * 1024L, j2.offset)

        // While unassigned is empty and inflight is below takeover threshold (<400ms), returns Wait(25L).
        val waitBeforeTakeover = queue.nextBlock("usb", t0 + 10_000_000L)
        assertEquals(NextBlockResult.Wait(25L), waitBeforeTakeover)

        queue.markDone(j1.offset, j1.len, "usb", 20_000_000L)
        // Still below 400ms threshold: must wait, not exit with Done.
        assertEquals(NextBlockResult.Wait(25L), queue.nextBlock("usb", t0 + 100_000_000L))

        // After 500ms, fast usb takes over stalled lan block.
        val takeover = queue.nextBlock("usb", t0 + 500_000_000L) as NextBlockResult.Block
        assertEquals(j2.offset, takeover.offset)
        assertTrue(takeover.takeover)

        // After takeover finishes, queue is done and returns Done.
        queue.markDone(takeover.offset, takeover.len, "usb", 20_000_000L)
        assertEquals(NextBlockResult.Done, queue.nextBlock("usb", t0 + 520_000_000L))
        assertEquals(NextBlockResult.Done, queue.nextBlock("lan", t0 + 520_000_000L))

        // If usb dies before completing, returning inflight makes blocks available again.
        val q2 = MultipathJobQueue(listOf(0L to 256L * 1024L), 256 * 1024, t0)
        assertTrue(q2.nextBlock("usb", t0) is NextBlockResult.Block)
        q2.returnInflight("usb")
        assertTrue(q2.nextBlock("lan", t0 + 1_000_000L) is NextBlockResult.Block)
    }

    @Test
    fun jobQueueGainProtectionWaitsAndUnpausesWhenFastWorkerRetires() {
        val t0 = 10_000_000_000L
        val bs = 256 * 1024
        val queue = MultipathJobQueue(listOf(0L to 6L * bs), bs, t0)

        // Complete 2 fast blocks on usb (1ms each) and 2 slow blocks on lan (50ms each, >10x slower).
        val u1 = queue.nextBlock("usb", t0, activeGroupCount = 2) as NextBlockResult.Block
        queue.markDone(u1.offset, u1.len, "usb", 1_000_000L)
        val u2 = queue.nextBlock("usb", t0 + 1_000_000L, activeGroupCount = 2) as NextBlockResult.Block
        queue.markDone(u2.offset, u2.len, "usb", 1_000_000L)

        val l1 = queue.nextBlock("lan", t0, activeGroupCount = 2) as NextBlockResult.Block
        queue.markDone(l1.offset, l1.len, "lan", 50_000_000L)
        val l2 = queue.nextBlock("lan", t0 + 50_000_000L, activeGroupCount = 2) as NextBlockResult.Block
        queue.markDone(l2.offset, l2.len, "lan", 50_000_000L)

        // After 3s warmup, usb grabs block 5 while lan asks for work.
        val tAfterWarmup = t0 + 4_000_000_000L
        val u3 = queue.nextBlock("usb", tAfterWarmup, activeGroupCount = 2) as NextBlockResult.Block

        // Gain protection pauses slow lan with Wait(100L) instead of Done.
        assertEquals(NextBlockResult.Wait(100L), queue.nextBlock("lan", tAfterWarmup + 1_000_000L, activeGroupCount = 2))

        // Fast usb drops and retires: inflight returned and single worker unpauses paused groups.
        queue.returnInflight("usb")
        queue.clearPausedGroupsIfSingleWorker(1)

        // Surviving slow lan automatically unpauses and finishes remaining blocks.
        val resumed1 = queue.nextBlock("lan", tAfterWarmup + 101_000_000L, activeGroupCount = 1) as NextBlockResult.Block
        assertEquals(u3.offset, resumed1.offset)
        queue.markDone(resumed1.offset, resumed1.len, "lan", 50_000_000L)

        val resumed2 = queue.nextBlock("lan", tAfterWarmup + 151_000_000L, activeGroupCount = 1) as NextBlockResult.Block
        queue.markDone(resumed2.offset, resumed2.len, "lan", 50_000_000L)

        assertEquals(NextBlockResult.Done, queue.nextBlock("lan", tAfterWarmup + 201_000_000L, activeGroupCount = 1))
    }

    @Test
    fun resumeCheckpointSaveConcurrentCallsProduceValidJson() {
        val dir = tempFolder.newFolder("concurrent-cp")
        val fp = "fp1:" + "c".repeat(64)
        val total = 4L * 1024L * 1024L
        val (partFile, metaFile) = ResumeCheckpointStore.checkpointFiles(dir, "pc", "drop", fp, total)
        partFile.writeBytes(ByteArray(total.toInt()))

        val threads = 8
        val iterations = 40
        val pool = Executors.newFixedThreadPool(threads)
        val startGate = CountDownLatch(1)
        val doneGate = CountDownLatch(threads)
        val firstErr = AtomicReference<Throwable?>(null)

        for (t in 0 until threads) {
            pool.execute {
                try {
                    startGate.await(5, TimeUnit.SECONDS)
                    for (i in 1..iterations) {
                        val end = (i.toLong() * 64L * 1024L).coerceAtMost(total)
                        ResumeCheckpointStore.save(metaFile, "pc", "drop", fp, total, listOf(0L to end))
                    }
                } catch (e: Throwable) {
                    firstErr.compareAndSet(null, e)
                } finally {
                    doneGate.countDown()
                }
            }
        }
        startGate.countDown()
        assertTrue(doneGate.await(15, TimeUnit.SECONDS))
        pool.shutdownNow()
        assertNull(firstErr.get())

        assertTrue(metaFile.isFile)
        val parsed = JSONObject(metaFile.readText(Charsets.UTF_8))
        assertEquals(1, parsed.getInt("version"))
        assertEquals(fp, parsed.getString("fingerprint"))
        assertNotNull(ResumeCheckpointStore.load(dir, "pc", "drop", fp, total))
        val leftoverTmp = dir.listFiles().orEmpty().filter { it.name.endsWith(".tmp") }
        assertTrue("Expected zero leftover .tmp files, found: $leftoverTmp", leftoverTmp.isEmpty())
    }

    @Test
    fun resumeCheckpointSavesLoadsAndSweepsExpired() {
        val dir = tempFolder.newFolder("inbox")
        val fp = "fp1:" + "a".repeat(64)
        val total = 1024L * 1024L
        val (partFile, metaFile) = ResumeCheckpointStore.checkpointFiles(dir, "pc", "drop", fp, total)
        partFile.writeBytes(ByteArray(512 * 1024))
        ResumeCheckpointStore.save(metaFile, "pc", "drop", fp, total, listOf(0L to 512L * 1024L))

        val loaded = ResumeCheckpointStore.load(dir, "pc", "drop", fp, total)
        assertNotNull(loaded)
        assertEquals(listOf(0L to 512L * 1024L), loaded!!.third)

        // Wrong fingerprint never matches.
        assertNull(ResumeCheckpointStore.load(dir, "pc", "drop", "fp1:" + "b".repeat(64), total))

        // Cleanup with 0ms TTL deletes expired checkpoint + part.
        ResumeCheckpointStore.cleanupExpired(dir, maxAgeMs = -1L)
        assertTrue(!partFile.exists())
        assertTrue(!metaFile.exists())
    }

    @Test
    fun resumeCheckpointRejectsAndDeletesOversizedPartFile() {
        val dir = tempFolder.newFolder("oversized-cp")
        val fp = "fp1:" + "d".repeat(64)
        val total = 512L * 1024L
        val (partFile, metaFile) = ResumeCheckpointStore.checkpointFiles(dir, "pc", "drop", fp, total)
        partFile.writeBytes(ByteArray(total.toInt() + 1024))
        ResumeCheckpointStore.save(metaFile, "pc", "drop", fp, total, listOf(0L to 256L * 1024L))
        assertTrue(partFile.isFile)
        assertTrue(metaFile.isFile)

        val loaded = ResumeCheckpointStore.load(dir, "pc", "drop", fp, total)
        assertNull(loaded)
        assertTrue("Oversized .part file must be deleted on load", !partFile.exists())
        assertTrue("Checkpoint metadata for oversized .part must be deleted on load", !metaFile.exists())
    }

    @Test
    fun resumeCheckpointAcceptsMissingVersionAndRejectsUnknownVersion() {
        val dir = tempFolder.newFolder("version-cp")
        val fp = "fp1:" + "e".repeat(64)
        val total = 1024L * 1024L
        val (partFile, metaFile) = ResumeCheckpointStore.checkpointFiles(dir, "pc", "drop", fp, total)
        partFile.writeBytes(ByteArray(512 * 1024))

        // Save writes version=1.
        ResumeCheckpointStore.save(metaFile, "pc", "drop", fp, total, listOf(0L to 512L * 1024L))
        val savedJson = JSONObject(metaFile.readText(Charsets.UTF_8))
        assertEquals(1, savedJson.getInt("version"))

        // Removing "version" still loads cleanly for backward/forward interop.
        savedJson.remove("version")
        metaFile.writeText(savedJson.toString(), Charsets.UTF_8)
        val loadedMissingVersion = ResumeCheckpointStore.load(dir, "pc", "drop", fp, total)
        assertNotNull(loadedMissingVersion)
        assertEquals(listOf(0L to 512L * 1024L), loadedMissingVersion!!.third)

        // Unknown version=99 must be rejected.
        savedJson.put("version", 99)
        metaFile.writeText(savedJson.toString(), Charsets.UTF_8)
        assertNull(ResumeCheckpointStore.load(dir, "pc", "drop", fp, total))
    }

    @Test
    fun linkProfilerPinsStreamsToRequestedPhysicalGroupAndFallsBack() {
        val profiler = LinkProfiler()
        val usb = DummyConn(TransportKind.ADB)
        val lan = DummyConn(TransportKind.LAN)
        profiler.addLink(usb, AtomicLong(0))
        profiler.addLink(lan, AtomicLong(0))

        profiler.pinStreamGroup(10, "usb")
        profiler.pinStreamGroup(11, "lan")
        assertEquals(usb, profiler.selectStreamLink(10)?.first)
        assertEquals(lan, profiler.selectStreamLink(11)?.first)

        // If USB goes unhealthy, pinned USB stream falls back smoothly to LAN.
        profiler.setHealthy(usb, false)
        assertEquals(lan, profiler.selectStreamLink(10)?.first)
    }
    @Test fun aProcessExitReleasesTheGuardAndKeysShareOneAnchor() {
        val dir = tempFolder.newFolder("locks")
        val guard = dev.mobra.connekt.internal.CheckpointLocks
        val fp = "fp1:" + "a".repeat(64)
        val meta = ResumeCheckpointStore.checkpointFiles(dir, "pc", "inbox", fp, 100).second
        val anchor = java.io.File(dir, guard.ANCHOR)
        val marker = java.io.File(tempFolder.root, "child-ready")
        val cp = listOf(CheckpointLockPeer::class.java, Unit::class.java).map {
            java.io.File(requireNotNull(requireNotNull(it.protectionDomain).codeSource).location.toURI()).path
        }.distinct().joinToString(java.io.File.pathSeparator)
        val javaExecutable = java.io.File(System.getProperty("java.home"), "bin/java").path
        fun startPeer(mode: String): Process = ProcessBuilder(javaExecutable, "-cp", cp,
            CheckpointLockPeer::class.java.name, anchor.path, marker.path, mode).redirectErrorStream(true).start()
        val child = startPeer("hold")
        try {
            val deadline = System.nanoTime() + 5_000_000_000L
            while (!marker.exists() && child.isAlive && System.nanoTime() < deadline) Thread.sleep(10)
            assertTrue("Separate JVM did not acquire the guard", marker.exists())
            assertNull(guard.tryAcquire(meta))
        } finally {
            child.destroyForcibly()
            assertTrue(child.waitFor(5, java.util.concurrent.TimeUnit.SECONDS))
        }
        checkNotNull(guard.tryAcquire(meta)).use {
            repeat(128) { n ->
                val another = ResumeCheckpointStore.checkpointFiles(dir, "peer-$n", "inbox", fp, 100).second
                checkNotNull(guard.tryAcquire(another)).close()
            }
            assertNull(guard.tryAcquire(meta))
            // Closing the short-lived sibling keys must not release our kernel lock.
            val external = startPeer("probe")
            try {
                assertTrue(external.waitFor(5, java.util.concurrent.TimeUnit.SECONDS))
                assertEquals(2, external.exitValue())
            } finally { external.destroyForcibly() }
        }
        assertEquals(listOf(guard.ANCHOR), dir.list().orEmpty().toList())
        assertEquals(0L, anchor.length())
    }

    @Test fun cleanupPreservesUnrelatedFilesWithCheckpointLikeNames() {
        val dir = tempFolder.newFolder("mixed")
        val part = java.io.File(dir, ".connekt-resume-example.part").apply { writeText("user data") }
        val meta = java.io.File(dir, ".connekt-resume-example.ckresume.json").apply { writeText("original notes") }
        ResumeCheckpointStore.cleanupExpired(dir, maxAgeMs = -1)
        assertEquals("user data", part.readText())
        assertEquals("original notes", meta.readText())
    }
}

/** Small forked JVM used by the lock test. The kernel must release its locks on process death. */
object CheckpointLockPeer {
    @JvmStatic fun main(args: Array<String>) {
        java.io.RandomAccessFile(args[0], "rw").use { file ->
            val range = file.channel.tryLock() ?: kotlin.system.exitProcess(2)
            range.use {
                if (args[2] == "hold") {
                    check(java.io.File(args[1]).createNewFile())
                    System.`in`.read()
                }
            }
        }
    }
}
