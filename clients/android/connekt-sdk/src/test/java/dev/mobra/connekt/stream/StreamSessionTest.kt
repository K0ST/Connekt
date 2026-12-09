package dev.mobra.connekt.stream

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.Target
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class StreamSessionTest {

    private class MockFrameConnection : FrameConnection {
        override val transport: TransportKind = TransportKind.ADB
        private val closed = AtomicBoolean(false)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun takeToHub(timeoutMs: Long = 3_000L): Frame {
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
            outbound.put(frame)
        }

        fun simulateDisconnect() {
            closed.set(true)
            inbound.put(Frame(type = FrameType.PONG, reqId = EOF_SENTINEL))
        }

        override fun close() {
            simulateDisconnect()
        }

        companion object {
            private const val EOF_SENTINEL = -999
        }
    }

    private class MockTransport(private val conn: MockFrameConnection) : FrameTransportClient {
        override val kind: TransportKind = TransportKind.ADB
        private val connectedOnce = AtomicBoolean(false)

        override suspend fun connect(): FrameConnection {
            if (!connectedOnce.compareAndSet(false, true)) {
                // Park reconnect attempts until test stops session.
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

    private fun startConnectedSession(): Pair<SessionManager, MockFrameConnection> {
        val conn = MockFrameConnection()
        val identity = LocalIdentity(
            peerId = "dev1/com.demo.self",
            deviceId = "dev1",
            packageName = "com.demo.self",
            appName = "Self App",
            processName = "com.demo.self",
            pid = 1001,
            model = "Pixel",
            manufacturer = "Google",
            osVersion = "15",
        )
        val config = ConnektConfig(
            advanced = AdvancedConfig(
                logger = silentLogger,
                handshakeTimeoutMs = 3_000L,
            ),
        )
        val session = SessionManager(identity, config, listOf(MockTransport(conn)))
        session.start()

        val hello = conn.takeToHub()
        assertEquals(FrameType.HELLO, hello.type)
        val ackJson = """{"hub_id":"pc","hub_version":"0.1.0","accepted_peer_id":"dev1/com.demo.self","heartbeat_interval_ms":10000}"""
        conn.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ackJson))

        runBlocking {
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) {
                    delay(10L)
                }
            }
        }
        return session to conn
    }

    private fun deterministicBytes(size: Int, seed: Int): ByteArray =
        ByteArray(size) { i -> ((i * 31 + seed) and 0xFF).toByte() }

    private suspend fun awaitActiveStreamsZero(session: SessionManager) {
        withTimeout(2_000L) {
            while (session.activeStreamCount > 0) {
                delay(10L)
            }
        }
        assertEquals(0, session.activeStreamCount)
    }

    @Test
    fun outboundStreamAutoChunks64KiBWithZeroJsonHeaderAndWriteFrom() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            val payload = deterministicBytes(200 * 1024, 7)
            val meta = mapOf("name" to "dump.bin", "mime" to "application/octet-stream")
            val stream = session.openStream(Target.PC, "files", meta)
            stream.use { s ->
                s.write(payload)
            }

            val open = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, open.type)
            assertEquals(stream.streamId, open.streamId)
            val hdr = RouteHeader.fromJsonString(open.headerAsString())
            assertEquals("files", hdr.ch)
            assertEquals(Target.PC, hdr.dst)
            assertEquals(meta, hdr.meta)

            val received = ByteArrayOutputStream()
            var chunks = 0
            while (true) {
                val f = conn.takeToHub()
                when (f.type) {
                    FrameType.STREAM_CHUNK -> {
                        assertEquals(stream.streamId, f.streamId)
                        assertEquals("STREAM_CHUNK must have zero JSON header", 0, f.header.size)
                        assertTrue(f.payload.size <= DEFAULT_STREAM_CHUNK_SIZE)
                        chunks++
                        received.write(f.payload)
                    }
                    FrameType.STREAM_CLOSE -> {
                        assertEquals(stream.streamId, f.streamId)
                        assertFalse(f.isError)
                        assertEquals(0, f.header.size)
                        break
                    }
                    else -> fail("Unexpected frame ${f.type}")
                }
            }
            assertEquals(4, chunks)
            assertArrayEquals(payload, received.toByteArray())
            awaitActiveStreamsZero(session)

            // Verify writeFrom constant-memory streaming.
            val fileBytes = deterministicBytes(150 * 1024, 21)
            val stream2 = session.openStream(Target.PC, "files", mapOf("name" to "in.bin"))
            val written = stream2.use { s -> s.writeFrom(ByteArrayInputStream(fileBytes)) }
            assertEquals(fileBytes.size.toLong(), written)

            val open2 = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, open2.type)
            val recv2 = ByteArrayOutputStream()
            while (true) {
                val f = conn.takeToHub()
                if (f.type == FrameType.STREAM_CHUNK) {
                    assertEquals(0, f.header.size)
                    recv2.write(f.payload)
                } else if (f.type == FrameType.STREAM_CLOSE) {
                    assertFalse(f.isError)
                    break
                }
            }
            assertArrayEquals(fileBytes, recv2.toByteArray())
            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }

    @Test
    fun outboundMulticastStreamDedupsAndSkipsSelf() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            val s = session.openStream(
                dsts = listOf("pc", "dev2/appB", "dev2/appB", "dev1/com.demo.self"),
                channel = "screen",
                meta = mapOf("codec" to "h264"),
            )
            s.close()

            val open = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, open.type)
            val hdr = RouteHeader.fromJsonString(open.headerAsString())
            assertEquals(listOf("pc", "dev2/appB"), hdr.dsts)
            assertEquals(mapOf("codec" to "h264"), hdr.meta)
            val close = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, close.type)
            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }

    @Test
    fun inboundStreamReceivesMetaReadToAndEarlyRejectAndImplicitDropAndNoHandler() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            // 1. Unhandled channel -> auto NO_HANDLER.
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_OPEN,
                    jsonHeader = RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "missing").toJsonString(),
                    streamId = 10,
                ),
            )
            val noHandler = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, noHandler.type)
            assertEquals(10, noHandler.streamId)
            assertTrue(noHandler.isError)
            assertEquals(ErrorCode.NO_HANDLER, RouteHeader.fromJsonString(noHandler.headerAsString()).errCode)

            // 2. Handler accepts PNG, rejects non-PNG after inspecting meta.
            val gotPng = CompletableDeferred<Pair<Map<String, String>, ByteArray>>()
            session.onStream("images") { stream ->
                if (stream.meta["mime"] != "image/png") {
                    stream.reject("png only")
                    return@onStream
                }
                val out = ByteArrayOutputStream()
                stream.readTo(out)
                gotPng.complete(stream.meta to out.toByteArray())
            }

            // 2a. Bad meta -> STREAM_REJECTED sent upstream; subsequent in-flight chunk silently dropped.
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_OPEN,
                    jsonHeader = RouteHeader(
                        src = "pc",
                        dst = "dev1/com.demo.self",
                        ch = "images",
                        meta = mapOf("mime" to "video/mp4"),
                    ).toJsonString(),
                    streamId = 12,
                ),
            )
            val rej = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, rej.type)
            assertEquals(12, rej.streamId)
            assertTrue(rej.isError)
            val rejHdr = RouteHeader.fromJsonString(rej.headerAsString())
            assertEquals(ErrorCode.STREAM_REJECTED, rejHdr.errCode)
            assertEquals("png only", rejHdr.errMsg)
            // Push an in-flight chunk after reject; must be ignored cleanly without throwing.
            conn.pushFromHub(Frame.streamChunk(12, "late-bytes".toByteArray()))

            // 2b. Good meta -> readTo collects all chunks cleanly.
            val pngBytes = deterministicBytes(100_000, 33)
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_OPEN,
                    jsonHeader = RouteHeader(
                        src = "pc",
                        dst = "dev1/com.demo.self",
                        ch = "images",
                        meta = mapOf("mime" to "image/png"),
                    ).toJsonString(),
                    streamId = 14,
                ),
            )
            conn.pushFromHub(Frame.streamChunk(14, pngBytes.copyOfRange(0, 40_000)))
            conn.pushFromHub(Frame.streamChunk(14, pngBytes.copyOfRange(40_000, 100_000)))
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 14))

            val (gotMeta, gotBytes) = withTimeout(2_000L) { gotPng.await() }
            assertEquals(mapOf("mime" to "image/png"), gotMeta)
            assertArrayEquals(pngBytes, gotBytes)

            // 3. Implicit return without consuming -> auto STREAM_CANCELLED.
            session.onStream("ignore_me") { _ ->
                // Return immediately without calling reject() or collecting chunks.
            }
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_OPEN,
                    jsonHeader = RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "ignore_me").toJsonString(),
                    streamId = 16,
                ),
            )
            val autoCancel = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, autoCancel.type)
            assertEquals(16, autoCancel.streamId)
            assertTrue(autoCancel.isError)
            assertEquals(
                ErrorCode.STREAM_CANCELLED,
                RouteHeader.fromJsonString(autoCancel.headerAsString()).errCode,
            )

            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }

    @Test
    fun invalidHubStreamIdsCannotOpenReadersOrCancelTheClientWriter() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            val writer = session.openStream(Target.PC, "upload")
            assertEquals(1, writer.streamId and 1)
            assertEquals(FrameType.STREAM_OPEN, conn.takeToHub().type)
            val received = CompletableDeferred<String>()
            session.onStream("download") { stream ->
                val out = ByteArrayOutputStream()
                stream.readTo(out)
                received.complete(out.toString("UTF-8"))
            }
            fun open(id: Int, channel: String) {
                val route = RouteHeader(src = Target.PC, dst = "dev1/com.demo.self", ch = channel)
                conn.pushFromHub(Frame.withJsonHeader(FrameType.STREAM_OPEN, route.toJsonString(), streamId = id))
            }

            open(2, "download")
            for (id in listOf(0, writer.streamId)) {
                open(id, "download")
                conn.pushFromHub(Frame.streamChunk(id, "invalid".toByteArray()))
                // Even an unhandled channel must not cause a reverse error for this ID.
                open(id, "missing")
            }
            conn.pushFromHub(Frame.streamChunk(2, "valid".toByteArray()))
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 2))
            assertEquals("valid", withTimeout(2_000L) { received.await() })
            assertEquals(1, session.activeStreamCount)

            writer.write("upload")
            writer.close()
            val chunk = conn.takeToHub()
            assertEquals(FrameType.STREAM_CHUNK, chunk.type)
            assertEquals(writer.streamId, chunk.streamId)
            assertArrayEquals("upload".toByteArray(), chunk.payload)
            val close = conn.takeToHub()
            assertEquals(FrameType.STREAM_CLOSE, close.type)
            assertEquals(writer.streamId, close.streamId)
            assertFalse(close.isError)
            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }

    @Test
    fun concurrentInboundAndOutboundStreamsStayIsolated() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            val in1Done = CompletableDeferred<ByteArray>()
            val in2Done = CompletableDeferred<ByteArray>()
            session.onStream("in1") { s ->
                val buf = ByteArrayOutputStream()
                s.readTo(buf)
                in1Done.complete(buf.toByteArray())
            }
            session.onStream("in2") { s ->
                val buf = ByteArrayOutputStream()
                s.readTo(buf)
                in2Done.complete(buf.toByteArray())
            }

            val expectedIn1 = deterministicBytes(80_000, 1)
            val expectedIn2 = deterministicBytes(80_000, 2)
            val expectedOut1 = deterministicBytes(90_000, 3)
            val expectedOut2 = deterministicBytes(90_000, 4)

            // Open two interleaved inbound streams from Hub.
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "in1").toJsonString(),
                    streamId = 100,
                ),
            )
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "in2").toJsonString(),
                    streamId = 102,
                ),
            )

            // Concurrently open & write two outbound streams while interleaving inbound chunks.
            val outJob1 = async {
                session.openStream(Target.PC, "out1").use { it.write(expectedOut1) }
            }
            val outJob2 = async {
                session.openStream(Target.PC, "out2").use { it.write(expectedOut2) }
            }

            for (offset in 0 until 80_000 step 20_000) {
                conn.pushFromHub(Frame.streamChunk(100, expectedIn1.copyOfRange(offset, offset + 20_000)))
                conn.pushFromHub(Frame.streamChunk(102, expectedIn2.copyOfRange(offset, offset + 20_000)))
            }
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 100))
            conn.pushFromHub(Frame(type = FrameType.STREAM_CLOSE, streamId = 102))

            outJob1.await()
            outJob2.await()

            assertArrayEquals(expectedIn1, withTimeout(2_000L) { in1Done.await() })
            assertArrayEquals(expectedIn2, withTimeout(2_000L) { in2Done.await() })

            // Collect interleaved outbound frames and verify both streams byte-for-byte.
            val outNames = mutableMapOf<Int, String>()
            val outBufs = mutableMapOf<Int, ByteArrayOutputStream>()
            var closedCount = 0
            while (closedCount < 2) {
                val f = conn.takeToHub()
                when (f.type) {
                    FrameType.STREAM_OPEN -> {
                        val h = RouteHeader.fromJsonString(f.headerAsString())
                        outNames[f.streamId] = h.ch
                        outBufs[f.streamId] = ByteArrayOutputStream()
                    }
                    FrameType.STREAM_CHUNK -> outBufs.getValue(f.streamId).write(f.payload)
                    FrameType.STREAM_CLOSE -> {
                        assertFalse(f.isError)
                        closedCount++
                    }
                    else -> Unit
                }
            }
            val byCh = outNames.entries.associate { (sid, ch) -> ch to outBufs.getValue(sid).toByteArray() }
            assertArrayEquals(expectedOut1, byCh["out1"])
            assertArrayEquals(expectedOut2, byCh["out2"])
            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }

    @Test
    fun remoteRejectSenderAbortAndDisconnectFailFast() = runBlocking {
        val (session, conn) = startConnectedSession()
        try {
            // 1. Remote rejects outbound stream -> write throws STREAM_REJECTED, tryWrite returns false.
            val out = session.openStream(Target.PC, "files")
            val open = conn.takeToHub()
            assertEquals(FrameType.STREAM_OPEN, open.type)
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_CLOSE,
                    jsonHeader = RouteHeader(
                        src = "pc",
                        dst = "dev1/com.demo.self",
                        ch = "files",
                        errCode = ErrorCode.STREAM_REJECTED,
                        errMsg = "receiver busy",
                    ).toJsonString(),
                    streamId = out.streamId,
                    flags = ProtocolConstants.FLAG_IS_ERROR,
                ),
            )
            withTimeout(2_000L) {
                while (!out.isClosed) delay(10L)
            }
            assertFalse(out.tryWrite("nope"))
            try {
                out.write("nope")
                fail("Expected ConnektException(STREAM_REJECTED)")
            } catch (e: ConnektException) {
                assertEquals(ErrorCode.STREAM_REJECTED, e.code)
                assertEquals("receiver busy", e.message)
            }

            // 2. Sender aborts inbound stream mid-transfer -> collector receives error, not clean EOF.
            val abortErr = CompletableDeferred<ConnektException>()
            session.onStream("abort_in") { s ->
                try {
                    s.chunks.collect { }
                } catch (e: ConnektException) {
                    abortErr.complete(e)
                }
            }
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "abort_in").toJsonString(),
                    streamId = 200,
                ),
            )
            conn.pushFromHub(Frame.streamChunk(200, "partial".toByteArray()))
            conn.pushFromHub(
                Frame.withJsonHeader(
                    type = FrameType.STREAM_CLOSE,
                    jsonHeader = RouteHeader(
                        src = "pc",
                        dst = "dev1/com.demo.self",
                        ch = "abort_in",
                        errCode = ErrorCode.HANDLER_ERROR,
                        errMsg = "disk full",
                    ).toJsonString(),
                    streamId = 200,
                    flags = ProtocolConstants.FLAG_IS_ERROR,
                ),
            )
            val gotAbort = withTimeout(2_000L) { abortErr.await() }
            assertEquals(ErrorCode.HANDLER_ERROR, gotAbort.code)
            assertEquals("disk full", gotAbort.message)

            // 3. Abrupt disconnect mid-stream fails both active outbound and inbound streams with PEER_OFFLINE.
            val disconnectInErr = CompletableDeferred<ConnektException>()
            session.onStream("drop_in") { s ->
                try {
                    s.chunks.collect { }
                } catch (e: ConnektException) {
                    disconnectInErr.complete(e)
                }
            }
            val liveOut = session.openStream(Target.PC, "drop_out")
            conn.takeToHub() // open
            conn.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.STREAM_OPEN,
                    RouteHeader(src = "pc", dst = "dev1/com.demo.self", ch = "drop_in").toJsonString(),
                    streamId = 202,
                ),
            )
            withTimeout(2_000L) {
                while (session.activeStreamCount < 2) delay(10L)
            }

            conn.simulateDisconnect()

            val inErr = withTimeout(2_000L) { disconnectInErr.await() }
            assertEquals(ErrorCode.PEER_OFFLINE, inErr.code)
            withTimeout(2_000L) {
                while (!liveOut.isClosed) delay(10L)
            }
            try {
                liveOut.write("after-drop")
                fail("Expected PEER_OFFLINE")
            } catch (e: ConnektException) {
                assertEquals(ErrorCode.PEER_OFFLINE, e.code)
            }
            awaitActiveStreamsZero(session)
        } finally {
            session.stop()
        }
    }
}
