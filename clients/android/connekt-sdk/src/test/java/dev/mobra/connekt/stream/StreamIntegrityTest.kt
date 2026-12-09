package dev.mobra.connekt.stream

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.InboundStreamItem
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.internal.BoundedBatchChannel
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.ReliableSession
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Stream data integrity regression tests:
 * - Issue C1 / P1: Full inbound buffer (`STREAM_BUFFER_CHUNKS = 128`) on disconnect, grace expiry,
 *   or remote error close must ALWAYS deliver [ConnektException] instead of silently succeeding
 *   with a truncated file; clean EOF on a full buffer remains intact.
 * - Issue C2 / P1: Multi-chunk non-blocking [dev.mobra.connekt.OutboundStream.tryWrite] must be
 *   atomic (all-or-nothing) so retrying after `false` produces exact byte length and SHA-256 hash.
 */
class StreamIntegrityTest {

    @Test
    fun writeFromRespectsSmallBuffersAndStopsWhenTheReadCancelsItsCaller() = runBlocking {
        val chunks = mutableListOf<String>()
        val stream = OutboundStream(
            streamId = 1, channel = "file",
            writeChunkFn = { _, bytes -> chunks.add(String(bytes)) },
            tryWriteChunksFn = { _, _ -> false },
            closeFn = { _, _, _ -> },
        )
        stream.writeFrom("abc".byteInputStream(), chunkSize = 2)
        assertEquals(listOf("ab", "c"), chunks)
        val writer = launch {
            val input = object : java.io.ByteArrayInputStream("cancel".toByteArray()) {
                override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
                    this@launch.cancel()
                    return super.read(bytes, offset, length)
                }
            }
            stream.writeFrom(input)
        }
        writer.join()
        assertTrue(writer.isCancelled)
        assertEquals(listOf("ab", "c"), chunks)
    }

    @Test
    fun secondReaderCannotStealChunksFromTheFirst() = runBlocking {
        val stream = InboundStream(
            2, "pc", "file", emptyMap(), Channel(2),
            terminateUpstreamFn = { _, _, _ -> fail("Second reader cancelled the first") },
        )
        val resume = CompletableDeferred<Unit>()
        val received = StringBuilder()
        stream.tryEnqueueChunk("A".toByteArray())
        val reader = launch(start = CoroutineStart.UNDISPATCHED) {
            stream.chunks.collect {
                received.append(it.text)
                resume.await()
            }
        }
        stream.tryEnqueueChunk("B".toByteArray())
        stream.completeEof()
        val failure = runCatching { stream.readTo(ByteArrayOutputStream()) }.exceptionOrNull()
        resume.complete(Unit)
        reader.join()
        assertEquals("AB", received.toString())
        assertEquals(ErrorCode.INVALID_REQUEST, (failure as? ConnektException)?.code)
    }

    @Test
    fun cancellingOpenPreservesCancellationAndClosesAnAlreadyWrittenOpen() = runBlocking {
        val (session, conn) = startSession()
        val gate = CountDownLatch(1)
        try {
            conn.gatedType = FrameType.STREAM_OPEN
            conn.writeGate = gate
            val error = CompletableDeferred<Throwable?>()
            val opening = launch(start = CoroutineStart.UNDISPATCHED) {
                error.complete(runCatching { session.openStream("pc", "file") }.exceptionOrNull())
            }
            assertTrue(conn.writeBlockedSignal.await(2, TimeUnit.SECONDS))
            opening.cancelAndJoin()
            gate.countDown()
            assertTrue("Caller lost coroutine cancellation: ${error.await()}", error.await() is CancellationException)
            val open = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, open.type)
            val close = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, close.type)
            assertEquals(open.streamId, close.streamId)
            assertTrue(close.isError)
            assertEquals(0, session.activeStreamCount)
        } finally {
            gate.countDown()
            session.stop()
        }
    }

    @Test
    fun completeWritesStayContiguousAndCloseFollowsAllAcceptedWrites() = runBlocking {
        val events = mutableListOf<String>()
        val resume = CompletableDeferred<Unit>()
        val stream = OutboundStream(
            streamId = 1, channel = "file", chunkSize = 2,
            writeChunkFn = { _, bytes ->
                events.add(String(bytes))
                if (events.size == 1) resume.await()
            },
            tryWriteChunksFn = { _, chunks -> events.addAll(chunks.map { String(it) }); true },
            closeFn = { _, code, _ -> events.add(code?.wireName ?: "EOF") },
        )
        val a = async(start = CoroutineStart.UNDISPATCHED) { stream.write("A1A2") }
        val b = async(start = CoroutineStart.UNDISPATCHED) { stream.writeFrom("B".byteInputStream()) }
        val c = async(start = CoroutineStart.UNDISPATCHED) { stream.write("C1C2") }
        try {
            assertFalse(stream.tryWrite("XX"))
            stream.close()
            assertTrue(stream.isClosed)
            assertFalse(stream.tryWrite("D"))
            assertEquals(listOf("A1"), events)
        } finally {
            resume.complete(Unit)
        }
        withTimeout(2_000) {
            a.await()
            assertEquals(1L, b.await())
            c.await()
        }
        stream.close()
        assertEquals(listOf("A1", "A2", "B", "C1", "C2", "EOF"), events)
    }

    @Test
    fun cancellingAWriteWhileClosingNeverSignalsSuccessfulEof() = runBlocking {
        val closes = mutableListOf<ErrorCode?>()
        val gate = CompletableDeferred<Unit>()
        val stream = OutboundStream(
            streamId = 1, channel = "file", chunkSize = 2,
            writeChunkFn = { _, _ -> gate.await() },
            tryWriteChunksFn = { _, _ -> false },
            closeFn = { _, code, _ -> closes.add(code) },
        )
        val writer = launch(start = CoroutineStart.UNDISPATCHED) { stream.write("abcd") }
        stream.close()
        writer.cancelAndJoin()
        assertEquals(listOf(ErrorCode.HANDLER_ERROR), closes)
    }

    @Test
    fun queuedWriteReportsTheRemoteRejectionInsteadOfOffline() = runBlocking {
        fun rejectedDuringWrite(): OutboundStream {
            lateinit var stream: OutboundStream
            stream = OutboundStream(
                streamId = 1,
                channel = "files",
                writeChunkFn = { _, _ ->
                    stream.onRemoteTerminated(ErrorCode.STREAM_REJECTED, "receiver busy")
                    throw ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send")
                },
                tryWriteChunksFn = { _, _ -> false },
                closeFn = { _, _, _ -> },
            )
            return stream
        }
        for (mode in 0..2) {
            val stream = rejectedDuringWrite()
            try {
                when (mode) {
                    0 -> stream.write("small")
                    1 -> stream.write(ByteArray(DEFAULT_STREAM_CHUNK_SIZE + 1))
                    else -> stream.writeFrom("file".byteInputStream())
                }
                fail("Expected the remote rejection")
            } catch (e: ConnektException) {
                assertEquals(ErrorCode.STREAM_REJECTED, e.code)
                assertEquals("receiver busy", e.message)
            }
        }
    }

    private class GatedMockConnection : FrameConnection {
        override val transport: TransportKind = TransportKind.ADB
        private val closed = AtomicBoolean(false)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        @Volatile
        var writeGate: CountDownLatch? = null
        var gatedType = FrameType.STREAM_CHUNK
        val blockedChunkWrites = AtomicInteger(0)
        val writeBlockedSignal = CountDownLatch(1)

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun takeToHub(timeoutMs: Long = 3_000L): Frame =
            outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)
                ?: throw AssertionError("Timed out waiting for outbound frame")

        override fun readFrame(): Frame? {
            while (!closed.get()) {
                val next = inbound.poll(20, TimeUnit.MILLISECONDS)
                if (next != null) {
                    if (next.type == FrameType.PONG && next.reqId == EOF_SENTINEL) return null
                    return next
                }
            }
            return null
        }

        override fun writeFrame(frame: Frame) {
            if (closed.get()) throw IOException("Connection closed")
            val gate = writeGate
            if (gate != null && frame.type == gatedType) {
                blockedChunkWrites.incrementAndGet()
                writeBlockedSignal.countDown()
                gate.await(5, TimeUnit.SECONDS)
                if (closed.get()) throw IOException("Connection closed")
            }
            outbound.put(frame)
        }

        fun simulateDisconnect() {
            if (closed.compareAndSet(false, true)) {
                writeGate?.countDown()
                inbound.put(Frame(type = FrameType.PONG, reqId = EOF_SENTINEL))
            }
        }

        override fun close() {
            simulateDisconnect()
        }

        companion object {
            private const val EOF_SENTINEL = -999
        }
    }

    private class SingleShotTransport(private val conn: FrameConnection) : FrameTransportClient {
        override val kind: TransportKind = TransportKind.ADB
        private val used = AtomicBoolean(false)

        override suspend fun connect(): FrameConnection {
            if (!used.compareAndSet(false, true)) {
                delay(60_000L)
            }
            return conn
        }
    }

    private val silentLogger = object : ConnektLogger {
        override fun debug(tag: String, message: String) = Unit
        override fun info(tag: String, message: String) = Unit
        override fun warn(tag: String, message: String, throwable: Throwable?) = Unit
    }

    private fun startSession(
        reliable: Boolean = false,
        sessionResumeTimeoutMs: Long = 10_000L,
    ): Pair<SessionManager, GatedMockConnection> {
        val conn = GatedMockConnection()
        val identity = LocalIdentity(
            peerId = "devIntegrity/app",
            deviceId = "devIntegrity",
            packageName = "com.demo.integrity",
            appName = "IntegrityDemo",
            processName = "com.demo.integrity",
            pid = 2002,
            model = "Pixel 9",
            manufacturer = "Google",
            osVersion = "15",
        )
        val config = ConnektConfig(
            advanced = AdvancedConfig(
                sessionResumeTimeoutMs = sessionResumeTimeoutMs,
                logger = silentLogger,
            ),
        )
        val session = SessionManager(identity, config, listOf(SingleShotTransport(conn)))
        session.start()

        assertEquals(FrameType.HELLO, conn.takeToHub().type)
        val caps = if (reliable) """["${ProtocolConstants.CAP_RELIABLE_FAILOVER}"]""" else "[]"
        val ackJson = """{"hub_id":"pc","hub_version":"0.2.0","accepted_peer_id":"devIntegrity/app","heartbeat_interval_ms":60000,"caps":$caps,"last_rx_seq":0,"resumed":false}"""
        conn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ackJson))

        runBlocking {
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }
        }
        return session to conn
    }

    private fun deterministicBytes(size: Int, seed: Int): ByteArray =
        ByteArray(size) { i -> ((i * 37 + seed) xor (i ushr 4)).toByte() }

    private fun sha256(bytes: ByteArray): ByteArray =
        MessageDigest.getInstance("SHA-256").digest(bytes)

    // -------------------------------------------------------------------------
    // Issue C1 / P1: Full inbound buffer error delivery vs clean EOF
    // -------------------------------------------------------------------------

    @Test
    fun fullInboundQueueDisconnectThrowsPeerOfflineInsteadOfTruncatedSuccess() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            val handlerStarted = CompletableDeferred<Unit>()
            val allowRead = CompletableDeferred<Unit>()
            val readOutcome = CompletableDeferred<Result<Long>>()

            session.onStream("files") { stream ->
                handlerStarted.complete(Unit)
                allowRead.await()
                val out = ByteArrayOutputStream()
                readOutcome.complete(runCatching { stream.readTo(out) })
            }

            val sid = 100
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "files").toJsonString(),
                    streamId = sid,
                ),
            )
            withTimeout(2_000L) { handlerStarted.await() }

            // Completely saturate inbound itemChannel (capacity = STREAM_BUFFER_CHUNKS = 128).
            val chunk = ByteArray(1024) { 0x42 }
            repeat(SessionManager.STREAM_BUFFER_CHUNKS) {
                conn.pushFromHub(Frame.streamChunk(sid, chunk))
            }
            // Wait until the read loop has drained all chunks into inbound.itemChannel.
            withTimeout(2_000L) {
                while (conn.inbound.isNotEmpty()) delay(10)
            }
            delay(40)

            // Abruptly disconnect while itemChannel is 100% FULL!
            conn.simulateDisconnect()
            withTimeout(2_000L) {
                while (session.activeStreamCount > 0) delay(10)
            }

            // Now resume consumer readTo(): MUST fail with PEER_OFFLINE, never return partial success!
            allowRead.complete(Unit)
            val result = withTimeout(2_000L) { readOutcome.await() }
            assertTrue("readTo must fail on disconnect when inbound queue was full", result.isFailure)
            val err = result.exceptionOrNull() as? ConnektException
                ?: throw AssertionError("Expected ConnektException, got $result")
            assertEquals(ErrorCode.PEER_OFFLINE, err.code)
        } finally {
            session.stop()
        }
    }

    @Test
    fun fullInboundQueueRemoteErrorCloseDeliversErrorWithoutStalling() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            val handlerStarted = CompletableDeferred<Unit>()
            val allowRead = CompletableDeferred<Unit>()
            val readOutcome = CompletableDeferred<Result<Long>>()

            session.onStream("files") { stream ->
                handlerStarted.complete(Unit)
                allowRead.await()
                readOutcome.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }

            val sid = 102
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "files").toJsonString(),
                    streamId = sid,
                ),
            )
            withTimeout(2_000L) { handlerStarted.await() }

            val chunk = ByteArray(512) { 0x11 }
            repeat(SessionManager.STREAM_BUFFER_CHUNKS) {
                conn.pushFromHub(Frame.streamChunk(sid, chunk))
            }
            // Remote aborts stream with error while buffer is completely full.
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_CLOSE,
                    jsonHeader = RouteHeader(
                        src = "pc",
                        dst = "devIntegrity/app",
                        ch = "files",
                        errCode = ErrorCode.HANDLER_ERROR,
                        errMsg = "sender read error",
                    ).toJsonString(),
                    streamId = sid,
                    flags = ProtocolConstants.FLAG_IS_ERROR,
                ),
            )
            withTimeout(2_000L) {
                while (conn.inbound.isNotEmpty()) delay(10)
            }
            delay(30)

            allowRead.complete(Unit)
            val result = withTimeout(2_000L) { readOutcome.await() }
            assertTrue("readTo must throw remote abort error", result.isFailure)
            val err = result.exceptionOrNull() as? ConnektException
                ?: throw AssertionError("Expected ConnektException, got $result")
            assertEquals(ErrorCode.HANDLER_ERROR, err.code)
            assertEquals("sender read error", err.message)
        } finally {
            session.stop()
        }
    }

    @Test
    fun fullInboundQueueCleanEofStillReadsAllBufferedBytesIntact() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            val handlerStarted = CompletableDeferred<Unit>()
            val allowRead = CompletableDeferred<Unit>()
            val receivedBytes = CompletableDeferred<ByteArray>()

            session.onStream("files") { stream ->
                handlerStarted.complete(Unit)
                allowRead.await()
                val out = ByteArrayOutputStream()
                stream.readTo(out)
                receivedBytes.complete(out.toByteArray())
            }

            val sid = 104
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "files").toJsonString(),
                    streamId = sid,
                ),
            )
            withTimeout(2_000L) { handlerStarted.await() }

            val expected = ByteArrayOutputStream()
            repeat(SessionManager.STREAM_BUFFER_CHUNKS) { idx ->
                val c = deterministicBytes(2048, idx)
                expected.write(c)
                conn.pushFromHub(Frame.streamChunk(sid, c))
            }
            // Clean EOF right after filling all 128 slots.
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = sid))
            withTimeout(2_000L) {
                while (conn.inbound.isNotEmpty()) delay(10)
            }
            delay(30)

            allowRead.complete(Unit)
            val actual = withTimeout(2_000L) { receivedBytes.await() }
            assertArrayEquals(expected.toByteArray(), actual)
            assertArrayEquals(sha256(expected.toByteArray()), sha256(actual))
        } finally {
            session.stop()
        }
    }

    @Test
    fun fullInboundQueueGraceWindowExpiryThrowsPeerOffline() = runBlocking {
        val (session, conn) = startSession(reliable = true, sessionResumeTimeoutMs = 100L)
        try {
            val handlerStarted = CompletableDeferred<Unit>()
            val allowRead = CompletableDeferred<Unit>()
            val readOutcome = CompletableDeferred<Result<Long>>()

            session.onStream("files") { stream ->
                handlerStarted.complete(Unit)
                allowRead.await()
                readOutcome.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }

            val sid = 106
            var seq = 1L
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "files").toJsonString(),
                    streamId = sid,
                ).withSeq(seq++),
            )
            withTimeout(2_000L) { handlerStarted.await() }

            val chunk = ByteArray(1024) { 0x55 }
            repeat(SessionManager.STREAM_BUFFER_CHUNKS) {
                conn.pushFromHub(Frame.streamChunk(sid, chunk).withSeq(seq++))
            }
            withTimeout(2_000L) {
                while (conn.inbound.isNotEmpty()) delay(10)
            }
            delay(30)

            // Disconnect -> enters 100ms grace window -> expires -> failAllStreams!
            conn.simulateDisconnect()
            withTimeout(2_000L) {
                while (session.activeStreamCount > 0) delay(15)
            }

            allowRead.complete(Unit)
            val result = withTimeout(2_000L) { readOutcome.await() }
            assertTrue("grace expiry with full buffer must throw PEER_OFFLINE", result.isFailure)
            val err = result.exceptionOrNull() as? ConnektException
                ?: throw AssertionError("Expected ConnektException, got $result")
            assertEquals(ErrorCode.PEER_OFFLINE, err.code)
        } finally {
            session.stop()
        }
    }

    // -------------------------------------------------------------------------
    // Issue C2 / P1: Atomic multi-chunk tryWrite (zero partial writes + SHA-256)
    // -------------------------------------------------------------------------

    @Test
    fun multiChunkTryWriteIsAtomicWhenOnlyTwoSlotsRemainAndRetryPreservesExactHash() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            val stream = session.openStream(Target.PC, "upload")
            assertEquals(FrameType.STREAM_OPEN, conn.takeToHub().type)

            // Hold the writer on the very first chunk so we can leave EXACTLY 2 free slots in bulkQueue.
            val gate = CountDownLatch(1)
            conn.writeGate = gate

            val expectedStream = ByteArrayOutputStream()

            // Chunk #0 gets dequeued by runOutboundWriter and pauses on `writeGate`.
            val firstChunk = deterministicBytes(DEFAULT_STREAM_CHUNK_SIZE, 1)
            assertTrue(stream.tryWrite(firstChunk))
            expectedStream.write(firstChunk)
            assertTrue("writer must pick up first chunk", conn.writeBlockedSignal.await(2, TimeUnit.SECONDS))

            // Fill BULK_QUEUE_CAPACITY - 2 = 30 slots in bulkQueue, leaving EXACTLY 2 slots free!
            val fillCount = SessionManager.BULK_QUEUE_CAPACITY - 2
            repeat(fillCount) { idx ->
                val c = deterministicBytes(DEFAULT_STREAM_CHUNK_SIZE, 10 + idx)
                assertTrue("prefix chunk #$idx must enqueue", stream.tryWrite(c))
                expectedStream.write(c)
            }

            // Now attempt a 256 KiB (4 x 64 KiB) tryWrite while only 2 slots remain free.
            val payload256KiB = deterministicBytes(4 * DEFAULT_STREAM_CHUNK_SIZE, 99)
            assertFalse(
                "4-chunk tryWrite must atomically return false when only 2 slots are free",
                stream.tryWrite(payload256KiB),
            )

            // Confirm the 2 remaining slots were NOT consumed by partial chunks: two 1-chunk writes fit,
            // and the third 1-chunk write is rejected!
            val probe1 = deterministicBytes(DEFAULT_STREAM_CHUNK_SIZE, 201)
            val probe2 = deterministicBytes(DEFAULT_STREAM_CHUNK_SIZE, 202)
            assertTrue("slot 31/32 must still be free (zero partial chunks written)", stream.tryWrite(probe1))
            assertTrue("slot 32/32 must still be free (zero partial chunks written)", stream.tryWrite(probe2))
            assertFalse("queue must now be 100% full", stream.tryWrite(ByteArray(1024)))
            expectedStream.write(probe1)
            expectedStream.write(probe2)

            // Release the writer and retry the full 256 KiB payload until tryWrite succeeds!
            conn.writeGate = null
            gate.countDown()

            withTimeout(4_000L) {
                while (!stream.tryWrite(payload256KiB)) {
                    delay(5)
                }
            }
            expectedStream.write(payload256KiB)
            stream.close()

            // Reassemble all wire frames and verify exact length and SHA-256 hash.
            val received = ByteArrayOutputStream()
            withTimeout(5_000L) {
                while (true) {
                    val f = conn.takeToHub()
                    when (f.type) {
                        FrameType.STREAM_CHUNK -> received.write(f.payload)
                        FrameType.STREAM_CLOSE -> {
                            assertFalse(f.isError)
                            break
                        }
                        else -> Unit
                    }
                }
            }

            val expectedBytes = expectedStream.toByteArray()
            val actualBytes = received.toByteArray()
            assertEquals("exact byte length must match with zero duplicates", expectedBytes.size, actualBytes.size)
            assertArrayEquals("SHA-256 must match bit-for-bit after retry", sha256(expectedBytes), sha256(actualBytes))
        } finally {
            session.stop()
        }
    }

    @Test
    fun singleTryWriteLargerThanBulkQueueCapacityReturnsFalseWithoutSendingAnything() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            val stream = session.openStream(Target.PC, "upload")
            assertEquals(FrameType.STREAM_OPEN, conn.takeToHub().type)

            // 33 chunks > BULK_QUEUE_CAPACITY (32): must be rejected atomically without sending a single chunk.
            val oversized = ByteArray((SessionManager.BULK_QUEUE_CAPACITY + 1) * DEFAULT_STREAM_CHUNK_SIZE) { 0x33 }
            assertFalse(stream.tryWrite(oversized))

            // Follow immediately with a valid small write + close and verify ONLY the small write was transmitted.
            assertTrue(stream.tryWrite("tail-only"))
            stream.close()

            val chunk = conn.takeToHub()
            assertEquals(FrameType.STREAM_CHUNK, chunk.type)
            assertEquals("tail-only", String(chunk.payload))
            val close = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, close.type)
            assertFalse(close.isError)
        } finally {
            session.stop()
        }
    }

    @Test
    fun boundedBatchChannelHandlesAtomicityAndCancelledWaiterWakeupForwarding() = runBlocking {
        val q = BoundedBatchChannel<Int>(capacity = 4)
        assertTrue(q.trySendBatch(listOf(1, 2)))
        assertEquals(2, q.bufferedCount)
        assertFalse("3 items cannot fit in remaining 2 slots", q.trySendBatch(listOf(3, 4, 5)))
        assertEquals(2, q.bufferedCount)
        assertTrue(q.trySendBatch(listOf(3, 4)))
        assertEquals(4, q.bufferedCount)

        // Two suspending senders queue behind a full channel; cancel the first and confirm
        // the second wakes up as soon as a single slot drains.
        val firstWaiter = launch(Dispatchers.Default) { q.send(5) }
        delay(25)
        val secondWaiter = async(Dispatchers.Default) { q.send(6) }
        delay(25)

        firstWaiter.cancelAndJoin()
        assertEquals(1, q.tryReceive().getOrNull())
        withTimeout(2_000L) { secondWaiter.await() }

        val drained = mutableListOf<Int>()
        while (true) {
            val v = q.tryReceive().getOrNull() ?: break
            drained.add(v)
        }
        assertEquals(listOf(2, 3, 4, 6), drained)
        assertEquals(0, q.bufferedCount)
        q.close()
        assertFalse(q.trySend(7))
    }

    // -------------------------------------------------------------------------
    // Round 3 B2: Defensive copy of mutable ByteArray across replay/failover
    // -------------------------------------------------------------------------

    @Test
    fun reusingMutableByteArrayBufferNeverCorruptsPayloadOrReplayedStreamData() = runBlocking {
        // 1. Payload immutability: mutating caller array or returned .bytes never alters Payload.
        val srcBuf = byteArrayOf(1, 2, 3, 4)
        val payload = Payload(srcBuf)
        srcBuf.fill(9)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), payload.bytes)
        val exported = payload.bytes
        exported.fill(7)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), payload.bytes)

        // 2. End-to-end reused buffer across single-chunk write/tryWrite/send + USB blackhole + LAN replay.
        class BlackholeConnection(
            override val transport: TransportKind,
            private val blackholeAfterSeq: Int? = null,
        ) : FrameConnection {
            private val closed = AtomicBoolean(false)
            private val seqWrites = AtomicInteger(0)
            val inbound = LinkedBlockingQueue<Frame>()
            val outbound = LinkedBlockingQueue<Frame>()
            val blackholed = AtomicInteger(0)

            fun pushFromHub(f: Frame) = inbound.put(f)
            fun pollToHub(ms: Long = 3_000L): Frame? = outbound.poll(ms, TimeUnit.MILLISECONDS)

            override fun readFrame(): Frame? {
                while (!closed.get()) {
                    val n = inbound.poll(20, TimeUnit.MILLISECONDS)
                    if (n != null) {
                        if (n.type == FrameType.PONG && n.reqId == -999) return null
                        return n
                    }
                }
                return null
            }

            override fun writeFrame(frame: Frame) {
                if (closed.get()) throw IOException("closed")
                if (frame.hasSeq) {
                    val count = seqWrites.incrementAndGet()
                    if (blackholeAfterSeq != null && count > blackholeAfterSeq) {
                        blackholed.incrementAndGet()
                        return
                    }
                }
                outbound.put(frame)
            }

            override fun close() {
                if (closed.compareAndSet(false, true)) {
                    inbound.put(Frame(FrameType.PONG, reqId = -999))
                }
            }
        }

        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        // USB delivers STREAM_OPEN (seq 1) then blackholes all chunks + DATA so LAN must replay them!
        val adbConn = BlackholeConnection(TransportKind.ADB, blackholeAfterSeq = 1)
        adbQueue.put(adbConn)

        val identity = LocalIdentity(
            peerId = "devB2/app",
            deviceId = "devB2",
            packageName = "com.demo.b2",
            appName = "B2Demo",
            processName = "com.demo.b2",
            pid = 2003,
            model = "Pixel 9",
            manufacturer = "Google",
            osVersion = "15",
        )
        val session = SessionManager(
            identity,
            ConnektConfig(
                advanced = AdvancedConfig(
                    sessionResumeTimeoutMs = 5_000L,
                    logger = silentLogger,
                ),
            ),
            listOf(
                object : FrameTransportClient {
                    override val kind = TransportKind.ADB
                    override suspend fun connect(): FrameConnection {
                        while (true) {
                            val c = adbQueue.poll(20, TimeUnit.MILLISECONDS)
                            if (c != null) return c
                            delay(10)
                        }
                    }
                },
                object : FrameTransportClient {
                    override val kind = TransportKind.LAN
                    override suspend fun connect(): FrameConnection {
                        while (true) {
                            val c = lanQueue.poll(20, TimeUnit.MILLISECONDS)
                            if (c != null) return c
                            delay(10)
                        }
                    }
                },
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adbConn.pollToHub()!!.type)
            val ackJson = """{"hub_id":"hub-b2","hub_version":"0.2.0","accepted_peer_id":"devB2/app","heartbeat_interval_ms":60000,"caps":["${ProtocolConstants.CAP_RELIABLE_FAILOVER}"],"last_rx_seq":0,"resumed":false}"""
            adbConn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ackJson))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            val stream = session.openStream(Target.PC, "upload")
            val expectedStream = ByteArrayOutputStream()
            val expectedData = ArrayList<ByteArray>()

            // Reuse ONE single 16 KiB mutable scratch buffer across write, tryWrite, send, and post,
            // overwriting it with 0xFF immediately after every single SDK call!
            val reusable = ByteArray(16 * 1024)
            for (i in 0 until 6) {
                for (j in reusable.indices) {
                    reusable[j] = ((i * 31 + j) and 0xFF).toByte()
                }
                val snapshot = reusable.copyOf()
                expectedStream.write(snapshot)
                if (i % 2 == 0) {
                    stream.write(reusable)
                } else {
                    assertTrue(stream.tryWrite(reusable))
                }
                // Mutate caller's buffer immediately!
                reusable.fill(0xFF.toByte())
            }
            for (i in 0 until 2) {
                for (j in reusable.indices) {
                    reusable[j] = ((0x80 + i * 17 + j) and 0xFF).toByte()
                }
                expectedData.add(reusable.copyOf())
                if (i == 0) {
                    session.send("pc", "msg", reusable)
                } else {
                    assertTrue(session.post("pc", "msg", reusable))
                }
                reusable.fill(0xEE.toByte())
            }
            stream.close()

            withTimeout(2_000L) {
                while (adbConn.blackholed.get() < 8) delay(10)
            }

            // Drop USB -> resume on LAN at last_rx_seq=1 so all 6 stream chunks + 2 DATA + close replay!
            adbConn.close()
            delay(60)
            val lanConn = BlackholeConnection(TransportKind.LAN)
            lanQueue.put(lanConn)
            assertEquals(FrameType.HELLO, lanConn.pollToHub()!!.type)
            val resumeJson = """{"hub_id":"hub-b2","hub_version":"0.2.0","accepted_peer_id":"devB2/app","heartbeat_interval_ms":60000,"caps":["${ProtocolConstants.CAP_RELIABLE_FAILOVER}"],"last_rx_seq":1,"resumed":true}"""
            lanConn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, resumeJson))

            val hubRx = ReliableSession()
            val openFrame = adbConn.pollToHub()!!
            assertEquals(FrameType.STREAM_OPEN, openFrame.type)
            hubRx.onInboundFrame(openFrame)

            val receivedStream = ByteArrayOutputStream()
            val receivedData = ArrayList<ByteArray>()
            var sawClose = false
            withTimeout(4_000L) {
                while (!sawClose || receivedData.size < 2) {
                    val f = lanConn.pollToHub(100) ?: continue
                    if (!f.hasSeq) continue
                    val (ready, _) = hubRx.onInboundFrame(f)
                    for (ord in ready) {
                        when (ord.type) {
                            FrameType.STREAM_CHUNK -> receivedStream.write(ord.payload)
                            FrameType.DATA -> receivedData.add(ord.payload)
                            FrameType.STREAM_CLOSE -> sawClose = true
                            else -> Unit
                        }
                    }
                }
            }

            assertArrayEquals(
                "replayed stream bytes must match pre-mutation snapshots bit-for-bit",
                sha256(expectedStream.toByteArray()),
                sha256(receivedStream.toByteArray()),
            )
            assertArrayEquals(expectedStream.toByteArray(), receivedStream.toByteArray())
            assertEquals(2, receivedData.size)
            assertArrayEquals(expectedData[0], receivedData[0])
            assertArrayEquals(expectedData[1], receivedData[1])
        } finally {
            session.stop()
        }
    }

    // -------------------------------------------------------------------------
    // Round 3 B4: Active InboundStream.cancel()/reject() vs clean 0-byte EOF
    // -------------------------------------------------------------------------

    @Test
    fun activeInboundCancelMidReadAndWithBufferedChunksThrowsStreamCancelled() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            // Case A: Mid-read cancel after 3 bytes already written to OutputStream.
            val gotFirstChunk = CompletableDeferred<Unit>()
            val streamRef = CompletableDeferred<dev.mobra.connekt.InboundStream>()
            val readOutcome = CompletableDeferred<Result<Long>>()
            val partialOut = ByteArrayOutputStream()

            session.onStream("mid_cancel") { stream ->
                streamRef.complete(stream)
                readOutcome.complete(
                    runCatching {
                        var total = 0L
                        stream.chunks.collect { payload ->
                            partialOut.write(payload.bytes)
                            total += payload.size
                            gotFirstChunk.complete(Unit)
                        }
                        total
                    },
                )
            }

            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "mid_cancel").toJsonString(),
                    streamId = 300,
                ),
            )
            conn.pushFromHub(Frame.streamChunk(300, byteArrayOf(1, 2, 3)))
            withTimeout(2_000L) { gotFirstChunk.await() }
            assertEquals(3, partialOut.size())

            // Actively cancel mid-read -> reader MUST throw STREAM_CANCELLED, never return 3L!
            streamRef.await().cancel("user aborted")
            val resultA = withTimeout(2_000L) { readOutcome.await() }
            assertTrue("mid-read cancel must fail reader", resultA.isFailure)
            val errA = resultA.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.STREAM_CANCELLED, errA?.code)
            assertEquals("user aborted", errA?.message)

            val closeUp = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, closeUp.type)
            assertEquals(300, closeUp.streamId)
            assertTrue(closeUp.isError)
            assertEquals(ErrorCode.STREAM_CANCELLED, RouteHeader.fromJsonString(closeUp.headerAsString()).errCode)

            // Case B: Cancel while buffered chunks remain unread (even if remote EOF also arrived).
            val startedB = CompletableDeferred<dev.mobra.connekt.InboundStream>()
            val allowReadB = CompletableDeferred<Unit>()
            val outcomeB = CompletableDeferred<Result<Long>>()
            session.onStream("buf_cancel") { stream ->
                startedB.complete(stream)
                allowReadB.await()
                outcomeB.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "buf_cancel").toJsonString(),
                    streamId = 302,
                ),
            )
            val sB = withTimeout(2_000L) { startedB.await() }
            repeat(5) { conn.pushFromHub(Frame.streamChunk(302, ByteArray(128) { it.toByte() })) }
            withTimeout(2_000L) { while (conn.inbound.isNotEmpty()) delay(10) }
            delay(30)

            sB.cancel("cancelled with backlog")
            allowReadB.complete(Unit)
            val resultB = withTimeout(2_000L) { outcomeB.await() }
            assertTrue("cancel with buffered chunks must fail readTo", resultB.isFailure)
            val errB = resultB.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.STREAM_CANCELLED, errB?.code)
        } finally {
            session.stop()
        }
    }

    @Test
    fun activeInboundRejectFailsReadToWithStreamCancelledAndEmptyZeroByteFileSucceedsCleanly() = runBlocking {
        val (session, conn) = startSession(reliable = false)
        try {
            // Case A: Calling reject() then readTo() throws STREAM_CANCELLED while sending STREAM_REJECTED upstream.
            val rejectOutcome = CompletableDeferred<Result<Long>>()
            session.onStream("rej_read") { stream ->
                stream.reject("unsupported mime")
                rejectOutcome.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "rej_read").toJsonString(),
                    streamId = 304,
                ),
            )
            val resRej = withTimeout(2_000L) { rejectOutcome.await() }
            assertTrue("readTo after reject must fail", resRej.isFailure)
            val errRej = resRej.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.STREAM_CANCELLED, errRej?.code)

            val rejUp = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, rejUp.type)
            assertEquals(304, rejUp.streamId)
            assertEquals(ErrorCode.STREAM_REJECTED, RouteHeader.fromJsonString(rejUp.headerAsString()).errCode)

            // Case B: Empty 0-byte file with clean EOF succeeds cleanly returning 0L.
            val emptyResult = CompletableDeferred<Long>()
            session.onStream("empty_file") { stream ->
                val out = ByteArrayOutputStream()
                val n = stream.readTo(out)
                assertEquals(0, out.size())
                emptyResult.complete(n)
            }
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "empty_file").toJsonString(),
                    streamId = 306,
                ),
            )
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 306))
            assertEquals(0L, withTimeout(2_000L) { emptyResult.await() })
        } finally {
            session.stop()
        }
    }

    // -------------------------------------------------------------------------
    // Round 3 D3-A: Slow inbound stream isolation (never blocks session)
    // -------------------------------------------------------------------------

    @Test
    fun slowInboundStreamOverflowCancelsSlowStreamWithoutBlockingRpcsEventsOrSiblingStreams() = runBlocking {
        // Exercise reliableMode = true so inboundDispatchMutex is actively taken on every frame!
        val (session, conn) = startSession(reliable = true)
        try {
            val slowStarted = CompletableDeferred<Unit>()
            val allowSlowRead = CompletableDeferred<Unit>()
            val slowOutcome = CompletableDeferred<Result<Long>>()
            val siblingBytes = CompletableDeferred<ByteArray>()
            val gotEvent = CompletableDeferred<String>()

            session.onMessage("events") { msg -> gotEvent.complete(msg.text) }
            session.onStream("slow_file") { stream ->
                slowStarted.complete(Unit)
                allowSlowRead.await()
                slowOutcome.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }
            session.onStream("fast_file") { stream ->
                val out = ByteArrayOutputStream()
                stream.readTo(out)
                siblingBytes.complete(out.toByteArray())
            }

            // Fire an outgoing RPC whose RESP will arrive AFTER the slow stream overflows!
            val pendingRpc = async(Dispatchers.IO) {
                session.request("pc", "status", "ping".toByteArray(), timeoutMs = 4_000L)
            }
            val reqFrame = withTimeout(2_000L) {
                while (true) {
                    val f = conn.takeToHub()
                    if (f.type == FrameType.REQ) return@withTimeout f
                }
                @Suppress("UNREACHABLE_CODE")
                error("unreachable")
            }

            var seq = 1L
            // 1. Open slow stream (sid=400) and flood past STREAM_BUFFER_CHUNKS (128) with consumer paused!
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "slow_file").toJsonString(),
                    streamId = 400,
                ).withSeq(seq++),
            )
            withTimeout(2_000L) { slowStarted.await() }

            val slowChunk = ByteArray(1024) { 0x66 }
            repeat(SessionManager.STREAM_BUFFER_CHUNKS + 10) {
                conn.pushFromHub(Frame.streamChunk(400, slowChunk).withSeq(seq++))
            }

            // 2. Immediately push DATA event, RESP for pending RPC, and a complete sibling stream (sid=402)!
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.DATA,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "events").toJsonString(),
                    "event-unblocked".toByteArray(),
                ).withSeq(seq++),
            )
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.RESP,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "status").toJsonString(),
                    "rpc-unblocked".toByteArray(),
                    reqId = reqFrame.reqId,
                ).withSeq(seq++),
            )
            val expectedFast = deterministicBytes(32 * 1024, 77)
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "fast_file").toJsonString(),
                    streamId = 402,
                ).withSeq(seq++),
            )
            conn.pushFromHub(Frame.streamChunk(402, expectedFast).withSeq(seq++))
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 402).withSeq(seq++))

            // 3. Verify event, RPC, and sibling stream ALL succeed promptly while slow stream is still paused!
            assertEquals("event-unblocked", withTimeout(2_000L) { gotEvent.await() })
            assertEquals("rpc-unblocked", withTimeout(2_000L) { pendingRpc.await().text })
            assertArrayEquals(expectedFast, withTimeout(2_000L) { siblingBytes.await() })

            // 4. Verify upstream received explicit STREAM_CLOSE(STREAM_CANCELLED) for the slow stream.
            val cancelFrame = withTimeout(2_000L) {
                while (true) {
                    val f = conn.takeToHub()
                    if (f.type == FrameType.STREAM_CLOSE && f.streamId == 400) return@withTimeout f
                }
                @Suppress("UNREACHABLE_CODE")
                error("unreachable")
            }
            assertTrue(cancelFrame.isError)
            assertEquals(ErrorCode.STREAM_CANCELLED, RouteHeader.fromJsonString(cancelFrame.headerAsString()).errCode)

            // 5. Unpause slow consumer -> readTo MUST throw STREAM_CANCELLED (no silent chunk drop).
            allowSlowRead.complete(Unit)
            val slowRes = withTimeout(2_000L) { slowOutcome.await() }
            assertTrue("overflowed slow stream must fail with STREAM_CANCELLED", slowRes.isFailure)
            val slowErr = slowRes.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.STREAM_CANCELLED, slowErr?.code)
        } finally {
            session.stop()
        }
    }

    @Test
    fun concurrentFastInboundStreamOverEightMiBNeverLeaksBufferedBytesOrSpuriouslyOverflows() = runBlocking {
        // Part A: High-contention concurrent producer/consumer directly on InboundStream with a
        // tight 256 KiB byte cap while streaming 16 MiB (64x the cap). Pre-CAS accounting leaked
        // bytes whenever the fast consumer popped before the producer incremented bufferedBytes.
        run {
            val chunkCount = 256
            val chunkSize = 64 * 1024
            val upstreamCancelled = AtomicBoolean(false)
            val stream = InboundStream(
                streamId = 500,
                src = "pc",
                channel = "fast_direct",
                meta = emptyMap(),
                itemChannel = Channel(capacity = SessionManager.STREAM_BUFFER_CHUNKS),
                terminateUpstreamFn = { _, _, _ -> upstreamCancelled.set(true) },
                maxBufferBytes = 256L * 1024L,
            )

            val expectedDigest = MessageDigest.getInstance("SHA-256")
            val actualDigest = MessageDigest.getInstance("SHA-256")
            val inflight = java.util.concurrent.Semaphore(2)
            var totalRead = 0L

            val consumer = async(Dispatchers.IO) {
                stream.chunks.collect { payload ->
                    inflight.release()
                    actualDigest.update(payload.bytes)
                    totalRead += payload.size
                }
            }

            val producer = async(Dispatchers.Default) {
                for (i in 0 until chunkCount) {
                    val data = deterministicBytes(chunkSize, i)
                    expectedDigest.update(data)
                    inflight.acquire()
                    assertTrue(
                        "Fast concurrent stream must never spuriously overflow at chunk $i (buffered=${stream.bufferedByteCount})",
                        stream.tryEnqueueChunk(data),
                    )
                }
                stream.completeEof()
            }

            withTimeout(10_000L) {
                producer.await()
                consumer.await()
            }
            assertFalse("Healthy fast stream must not cancel upstream", upstreamCancelled.get())
            assertEquals(chunkCount.toLong() * chunkSize, totalRead)
            assertArrayEquals(expectedDigest.digest(), actualDigest.digest())
            assertEquals(0L, stream.bufferedByteCount)
        }

        // Part B: End-to-end SessionManager stream exceeding the 8 MiB inbound buffer cap (10 MiB
        // across 160 x 64 KiB chunks) consumed concurrently without spurious overflow.
        run {
            val (session, conn) = startSession(reliable = true)
            try {
                val streamRef = CompletableDeferred<InboundStream>()
                val consumedDigest = CompletableDeferred<Pair<Long, ByteArray>>()
                val receivedChunks = AtomicInteger(0)

                session.onStream("bulk_10mb") { stream ->
                    streamRef.complete(stream)
                    val digest = MessageDigest.getInstance("SHA-256")
                    var bytes = 0L
                    stream.chunks.collect { payload ->
                        digest.update(payload.bytes)
                        bytes += payload.size
                        receivedChunks.incrementAndGet()
                    }
                    consumedDigest.complete(bytes to digest.digest())
                }

                val sid = 502
                var seq = 1L
                conn.pushFromHub(
                    Frame.withJsonHeader(
                        FrameType.STREAM_OPEN,
                        RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "bulk_10mb").toJsonString(),
                        streamId = sid,
                    ).withSeq(seq++),
                )
                val inbound = withTimeout(2_000L) { streamRef.await() }

                val totalChunks = 160 // 160 * 64 KiB = 10 MiB (> 8 MiB maxBufferBytes)
                val expectedDigest = MessageDigest.getInstance("SHA-256")
                for (i in 0 until totalChunks) {
                    val chunk = deterministicBytes(DEFAULT_STREAM_CHUNK_SIZE, i)
                    expectedDigest.update(chunk)
                    conn.pushFromHub(Frame.streamChunk(sid, chunk).withSeq(seq++))
                    // Pace producer so at most 32 chunks (2 MiB) stay ahead of the consumer.
                    withTimeout(2_000L) {
                        while (i - receivedChunks.get() > 32) delay(2)
                    }
                }
                conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = sid).withSeq(seq++))

                val (actualBytes, actualHash) = withTimeout(10_000L) { consumedDigest.await() }
                assertEquals(totalChunks.toLong() * DEFAULT_STREAM_CHUNK_SIZE, actualBytes)
                assertArrayEquals(expectedDigest.digest(), actualHash)
                assertEquals(0L, inbound.bufferedByteCount)
            } finally {
                session.stop()
            }
        }
    }

    @Test
    fun slowInboundStreamExceedingByteCapBeforeSlotLimitFailsWithStreamCancelledAndReclaimsBytes() = runBlocking {
        val (session, conn) = startSession(reliable = true)
        try {
            val streamRef = CompletableDeferred<InboundStream>()
            val allowRead = CompletableDeferred<Unit>()
            val slowOutcome = CompletableDeferred<Result<Long>>()
            val gotEvent = CompletableDeferred<String>()

            session.onStream("slow_big_chunks") { stream ->
                streamRef.complete(stream)
                allowRead.await()
                slowOutcome.complete(runCatching { stream.readTo(ByteArrayOutputStream()) })
            }
            session.onMessage("events") { msg -> gotEvent.complete(msg.text) }

            val sid = 504
            var seq = 1L
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "slow_big_chunks").toJsonString(),
                    streamId = sid,
                ).withSeq(seq++),
            )
            val inbound = withTimeout(2_000L) { streamRef.await() }

            // Push 17 x 512 KiB = 8.5 MiB: only 17 of 128 slots, so this specifically triggers
            // the 8 MiB byte cap (not the 128-slot channel capacity!).
            val chunk512k = ByteArray(512 * 1024) { 0x33 }
            repeat(17) {
                conn.pushFromHub(Frame.streamChunk(sid, chunk512k).withSeq(seq++))
            }
            // Push a DATA event right after to prove dispatch loop stayed completely unblocked.
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.DATA,
                    RouteHeader(src = "pc", dst = "devIntegrity/app", ch = "events").toJsonString(),
                    "after-byte-cap".toByteArray(),
                ).withSeq(seq++),
            )

            assertEquals("after-byte-cap", withTimeout(3_000L) { gotEvent.await() })

            val cancelFrame = withTimeout(3_000L) {
                while (true) {
                    val f = conn.takeToHub()
                    if (f.type == FrameType.STREAM_CLOSE && f.streamId == sid) return@withTimeout f
                }
                @Suppress("UNREACHABLE_CODE")
                error("unreachable")
            }
            assertTrue(cancelFrame.isError)
            assertEquals(ErrorCode.STREAM_CANCELLED, RouteHeader.fromJsonString(cancelFrame.headerAsString()).errCode)
            assertEquals("Buffered bytes must be reclaimed immediately on overflow", 0L, inbound.bufferedByteCount)

            allowRead.complete(Unit)
            val slowRes = withTimeout(2_000L) { slowOutcome.await() }
            assertTrue("byte-cap overflow must fail consumer with STREAM_CANCELLED", slowRes.isFailure)
            assertEquals(ErrorCode.STREAM_CANCELLED, (slowRes.exceptionOrNull() as? ConnektException)?.code)
        } finally {
            session.stop()
        }
    }

    @Test
    fun writeOwnedAvoidsExtraCopyWhilePublicWriteDefensivelyCopies() = runBlocking {
        val sent = mutableListOf<ByteArray>()
        val stream = OutboundStream(
            streamId = 1,
            channel = "file",
            chunkSize = 64 * 1024,
            writeChunkFn = { _, bytes -> sent.add(bytes) },
            tryWriteChunksFn = { _, _ -> false },
            closeFn = { _, _, _ -> },
        )

        val owned = ByteArray(1024) { (it and 0xFF).toByte() }
        stream.writeOwned(owned)
        assertEquals(1, sent.size)
        assertTrue("writeOwned should pass <= chunkSize array without extra copy", sent[0] === owned)

        val shared = ByteArray(1024) { 0x41 }
        stream.write(shared)
        shared.fill(0x5A)
        assertEquals(2, sent.size)
        assertFalse("public write must defensively copy caller buffer", sent[1] === shared)
        assertEquals(0x41.toByte(), sent[1][0])
    }
}
