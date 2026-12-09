package dev.mobra.connekt.session

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class QosPrioritySchedulingTest {

    private class ThrottledMockConnection(
        private val writeDelayMs: Long,
    ) : FrameConnection {
        override val transport: TransportKind = TransportKind.ADB
        private val closed = AtomicBoolean(false)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun takeToHub(timeoutMs: Long = 5_000L): Frame {
            return outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)
                ?: throw AssertionError("Timed out waiting for outbound frame")
        }

        override fun readFrame(): Frame? {
            while (!closed.get()) {
                val next = inbound.poll(50, TimeUnit.MILLISECONDS)
                if (next != null) {
                    if (next.type == FrameType.PONG && next.reqId == EOF_SENTINEL) return null
                    return next
                }
            }
            return null
        }

        override fun writeFrame(frame: Frame) {
            if (closed.get()) throw IllegalStateException("Connection closed")
            if (frame.type != FrameType.HELLO && writeDelayMs > 0) {
                Thread.sleep(writeDelayMs)
            }
            outbound.put(frame)
        }

        override fun close() {
            closed.set(true)
            inbound.put(Frame(type = FrameType.PONG, reqId = EOF_SENTINEL))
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

    private fun startConnectedSession(writeDelayMs: Long): Pair<SessionManager, ThrottledMockConnection> {
        val conn = ThrottledMockConnection(writeDelayMs)
        val identity = LocalIdentity(
            peerId = "devA/app",
            deviceId = "devA",
            packageName = "com.demo.app",
            appName = "Demo",
            processName = "com.demo.app",
            pid = 100,
            model = "Pixel",
            manufacturer = "Google",
            osVersion = "15",
        )
        val config = ConnektConfig(
            appName = "Demo",
            advanced = AdvancedConfig(logger = silentLogger),
        )
        val session = SessionManager(identity, config, listOf(SingleShotTransport(conn)))
        session.start()

        val hello = conn.takeToHub()
        assertEquals(FrameType.HELLO, hello.type)
        val ackJson = """{"hub_id":"pc","hub_version":"0.1.0","accepted_peer_id":"devA/app","heartbeat_interval_ms":60000}"""
        conn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ackJson))

        val deadline = System.currentTimeMillis() + 3_000L
        while (session.connectionState.value !is ConnectionState.Connected) {
            if (System.currentTimeMillis() > deadline) {
                throw AssertionError("Session failed to connect")
            }
            Thread.sleep(10)
        }
        return session to conn
    }

    @Test
    fun smallPostAndSendCutAheadOfQueuedStreamChunksWithoutDrops() = runBlocking {
        val (session, conn) = startConnectedSession(writeDelayMs = 15L)
        try {
            val stream = session.openStream("devB/app", "files")
            // Fill the bulk queue immediately with 20 x 64 KiB chunks via tryWrite + EOF.
            val totalChunks = 20
            val chunk = ByteArray(DEFAULT_STREAM_CHUNK_SIZE) { 0x5A }
            repeat(totalChunks) { idx ->
                assertTrue("chunk #$idx should fit in 32-slot bulkQueue", stream.tryWrite(chunk))
            }
            val closeJob = launch(Dispatchers.IO) {
                stream.close()
            }

            // Fire 10 non-blocking small post() stats + 1 reliable send() while bulkQueue has ~20 frames queued.
            val smallCount = 10
            for (i in 0 until smallCount) {
                assertTrue(
                    "small post #$i must not be dropped when bulkQueue is busy",
                    session.post("devB/app", "stats", "s-$i".toByteArray()),
                )
            }
            val reliableSendJob = launch(Dispatchers.IO) {
                session.send("devB/app", "stats", "reliable-tail".toByteArray())
            }

            // Drain wire frames and verify priority jump-ahead + strict stream ordering.
            val streamSeq = mutableListOf<FrameType>()
            val smallMsgs = mutableListOf<String>()
            var chunksBeforeAllSmall = 0

            withTimeout(6_000L) {
                while (streamSeq.lastOrNull() != FrameType.STREAM_CLOSE || smallMsgs.size < smallCount + 1) {
                    val f = conn.takeToHub()
                    when (f.type) {
                        FrameType.STREAM_OPEN, FrameType.STREAM_CHUNK, FrameType.STREAM_CLOSE -> {
                            streamSeq.add(f.type)
                            if (f.type == FrameType.STREAM_CHUNK && smallMsgs.size < smallCount + 1) {
                                chunksBeforeAllSmall++
                            }
                        }
                        FrameType.DATA -> {
                            smallMsgs.add(String(f.payload))
                        }
                        else -> Unit
                    }
                }
            }
            closeJob.join()
            reliableSendJob.join()

            assertEquals(smallCount + 1, smallMsgs.size)
            assertEquals("reliable-tail", smallMsgs.last())
            assertEquals(FrameType.STREAM_OPEN, streamSeq.first())
            assertEquals(FrameType.STREAM_CLOSE, streamSeq.last())
            assertEquals(totalChunks + 2, streamSeq.size)
            assertTrue(
                "small messages must jump ahead of queued bulk chunks (waited for $chunksBeforeAllSmall/$totalChunks)",
                chunksBeforeAllSmall < totalChunks / 2,
            )
        } finally {
            session.stop()
        }
    }

    @Test
    fun smallMessageFloodDoesNotStarveLargeStreamTransfer() = runBlocking {
        val (session, conn) = startConnectedSession(writeDelayMs = 4L)
        try {
            val stream = session.openStream("devB/app", "files")
            val totalChunks = 10
            val totalSmall = 40

            // Enqueue all 10 chunks into bulkQueue so bulk is continuously ready during the flood.
            val chunk = ByteArray(DEFAULT_STREAM_CHUNK_SIZE) { 0x33 }
            repeat(totalChunks) { idx ->
                assertTrue("chunk #$idx should enqueue", stream.tryWrite(chunk))
            }
            val closeJob = launch(Dispatchers.IO) {
                stream.close()
            }

            // Flood 40 small messages rapidly into highQueue alongside the bulk chunks.
            for (i in 0 until totalSmall) {
                assertTrue(session.post("devB/app", "telemetry", "t-$i".toByteArray()))
            }

            var smallSeen = 0
            var chunksSeen = 0
            var chunksDuringFlood = 0
            var streamClosed = false

            withTimeout(6_000L) {
                while (!streamClosed || smallSeen < totalSmall) {
                    val f = conn.takeToHub()
                    when (f.type) {
                        FrameType.DATA -> smallSeen++
                        FrameType.STREAM_CHUNK -> {
                            chunksSeen++
                            if (smallSeen < totalSmall) chunksDuringFlood++
                        }
                        FrameType.STREAM_CLOSE -> streamClosed = true
                        else -> Unit
                    }
                }
            }
            closeJob.join()

            assertEquals(totalSmall, smallSeen)
            assertEquals(totalChunks, chunksSeen)
            assertTrue(
                "8:1 anti-starvation must interleave bulk chunks during flood (got $chunksDuringFlood)",
                chunksDuringFlood >= 3,
            )
        } finally {
            session.stop()
        }
    }

    @Test
    fun largeDataPayloadUsesBulkLaneWhileSmallDataUsesHighLane() = runBlocking {
        val (session, conn) = startConnectedSession(writeDelayMs = 15L)
        try {
            val largeCount = 12
            val smallCount = 4
            val blob = ByteArray(32 * 1024) { 0x7F }
            repeat(largeCount) { idx ->
                assertTrue("32 KiB DATA #$idx should enqueue in bulk lane", session.post("devB/app", "big_blob", blob))
            }

            for (i in 0 until smallCount) {
                assertTrue(session.post("devB/app", "tiny", "tiny-$i".toByteArray()))
            }

            var largeSeen = 0
            var smallSeen = 0
            var largeBeforeAllSmall = 0
            withTimeout(5_000L) {
                while (largeSeen < largeCount || smallSeen < smallCount) {
                    val f = conn.takeToHub()
                    if (f.type == FrameType.DATA) {
                        val hdr = RouteHeader.fromJsonString(f.headerAsString())
                        if (hdr.ch == "big_blob") {
                            largeSeen++
                            if (smallSeen < smallCount) largeBeforeAllSmall++
                        } else if (hdr.ch == "tiny") {
                            smallSeen++
                        }
                    }
                }
            }

            assertEquals(smallCount, smallSeen)
            assertEquals(largeCount, largeSeen)
            assertTrue(
                "small DATA should jump ahead of queued 32 KiB DATA blobs (waited for $largeBeforeAllSmall/$largeCount)",
                largeBeforeAllSmall < largeCount / 2,
            )
        } finally {
            session.stop()
        }
    }

    @Test
    fun fullBulkQueueNeverDropsSmallHighPriorityPost() = runBlocking {
        val (session, conn) = startConnectedSession(writeDelayMs = 80L)
        try {
            val stream = session.openStream("devB/app", "files")
            val chunk = ByteArray(DEFAULT_STREAM_CHUNK_SIZE) { 0x22 }

            // Saturate bulkQueue completely until tryWrite reports backpressure (false).
            var accepted = 0
            var rejected = false
            for (i in 0 until 64) {
                if (stream.tryWrite(chunk)) {
                    accepted++
                } else {
                    rejected = true
                    break
                }
            }
            assertTrue("bulkQueue should reject excess tryWrite when full", rejected)
            assertTrue("bulkQueue should accept at least 30 chunks", accepted >= 30)

            // Even with bulkQueue 100% full, small high-priority post() frames must never be dropped.
            for (i in 0 until 5) {
                assertTrue(
                    "small post #$i must still succeed when bulkQueue is full",
                    session.post("devB/app", "urgent", "u-$i".toByteArray()),
                )
            }

            // All 5 urgent frames should arrive rapidly before the bulk backlog finishes.
            var urgentSeen = 0
            var chunksBeforeAllUrgent = 0
            withTimeout(4_000L) {
                while (urgentSeen < 5) {
                    val f = conn.takeToHub()
                    if (f.type == FrameType.DATA) {
                        urgentSeen++
                    } else if (f.type == FrameType.STREAM_CHUNK) {
                        chunksBeforeAllUrgent++
                    }
                }
            }
            assertEquals(5, urgentSeen)
            assertTrue(
                "urgent small posts must overtake full bulkQueue (waited for $chunksBeforeAllUrgent chunks)",
                chunksBeforeAllUrgent <= 3,
            )
        } finally {
            session.stop()
        }
    }

    @Test
    fun requestTimeoutCoversSlowOutboundQueueAndSkipsStaleFrame() = runBlocking {
        // Stall outbound writes at 250ms/frame and fill highQueue ahead of the request.
        val (session, conn) = startConnectedSession(writeDelayMs = 250L)
        try {
            repeat(4) { i ->
                assertTrue(session.post("devB/app", "pad", "p-$i".toByteArray()))
            }

            val t0 = System.currentTimeMillis()
            var timedOut = false
            try {
                session.request("devB/app", "slow_cmd", "once".toByteArray(), timeoutMs = 120L)
            } catch (e: ConnektException) {
                if (e.code == ErrorCode.TIMEOUT) timedOut = true else throw e
            }
            val elapsed = System.currentTimeMillis() - t0
            assertTrue("request must time out while queued", timedOut)
            assertTrue("timeout should cover queueing without waiting for all writes (${elapsed}ms)", elapsed < 600L)

            // Drain all outbound frames written by the writer and assert the stale REQ was NEVER sent.
            val drainedTypes = mutableListOf<FrameType>()
            val deadline = System.currentTimeMillis() + 1_600L
            while (drainedTypes.size < 4 && System.currentTimeMillis() < deadline) {
                val f = conn.outbound.poll(100, TimeUnit.MILLISECONDS)
                if (f != null) drainedTypes.add(f.type)
            }
            // Wait briefly for any stray REQ frame.
            val stray = conn.outbound.poll(350, TimeUnit.MILLISECONDS)
            assertEquals(null, stray)
            assertTrue("timed-out REQ must never be transmitted after timeout", FrameType.REQ !in drainedTypes)
        } finally {
            session.stop()
        }
    }

    @Test
    fun bidirectionalStreamsUseDisjointParityAndCloseDoesNotKillOppositeDirection() = runBlocking {
        val (session, conn) = startConnectedSession(writeDelayMs = 0L)
        try {
            val inboundDone = kotlinx.coroutines.CompletableDeferred<ByteArray>()
            session.onStream("down") { stream ->
                val out = java.io.ByteArrayOutputStream()
                stream.chunks.collect { chunk -> out.write(chunk.bytes) }
                inboundDone.complete(out.toByteArray())
            }

            // 1. Client opens outbound stream -> MUST allocate ODD streamId.
            val outbound = session.openStream("devB/app", "up")
            assertEquals("client outbound streamId must be ODD", 1, outbound.streamId and 1)
            val openOut = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, openOut.type)
            assertEquals(outbound.streamId, openOut.streamId)

            // 2. Hub opens inbound stream with EVEN streamId = 2 (and also check clean EOF safety).
            val inboundSid = 2
            val inHdr = RouteHeader(src = "pc", dst = "devA/app", ch = "down")
            conn.pushFromHub(Frame.withJsonHeader(FrameType.STREAM_OPEN, inHdr.toJsonString(), streamId = inboundSid))
            conn.pushFromHub(Frame.streamChunk(inboundSid, "hello-down".toByteArray()))
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = inboundSid))

            val received = withTimeout(3_000L) { inboundDone.await() }
            assertEquals("hello-down", String(received))

            // Outbound stream must remain 100% open and writable after inbound EOF!
            assertTrue(!outbound.isClosed)
            outbound.write("still-alive".toByteArray())
            outbound.close()

            val chunkFrame = conn.takeToHub()
            assertEquals(FrameType.STREAM_CHUNK, chunkFrame.type)
            assertEquals("still-alive", String(chunkFrame.payload))
            val closeFrame = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, closeFrame.type)
            assertEquals(outbound.streamId, closeFrame.streamId)
        } finally {
            session.stop()
        }
    }
}
