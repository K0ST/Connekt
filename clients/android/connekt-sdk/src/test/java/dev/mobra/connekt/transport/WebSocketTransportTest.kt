package dev.mobra.connekt.transport

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.TransportKind
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.BufferedInputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class WebSocketTransportTest {
    @Test
    fun base64AndRfc6455AcceptKeyMatchSpecVector() {
        // RFC 6455 Section 1.3 official test vector.
        val key = "dGhlIHNhbXBsZSBub25jZQ=="
        val accept = WebSocketFrameConnection.computeAcceptKey(key)
        assertEquals("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=", accept)
    }

    @Test
    fun parsesValidAndRejectsInvalidUdpDiscoveryBeacons() {
        val valid = DiscoveredHub.parseBeacon(
            """{"magic":"connekt","version":1,"ws_port":9527,"hub_name":"DevMac"}""",
            "192.168.1.42",
        )
        assertNotNull(valid)
        assertEquals("ws://192.168.1.42:9527/ws", valid!!.toWsUrl())
        assertEquals("DevMac", valid.hubName)

        assertNull(DiscoveredHub.parseBeacon("""{"magic":"other","version":1,"ws_port":9527}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("""{"magic":"connekt","version":99,"ws_port":9527}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("""{"magic":"connekt","version":1,"ws_port":0}""", "1.2.3.4"))
        assertNull(DiscoveredHub.parseBeacon("not-json", "1.2.3.4"))
    }

    @Test
    fun rfc6455ClientHandshakeMediumBinaryFragmentationPingPongAndClose() {
        val server = ServerSocket(0)
        val port = server.localPort
        val executor = Executors.newSingleThreadExecutor()

        val serverTask = executor.submit<Unit> {
            server.accept().use { sock ->
                val input = BufferedInputStream(sock.getInputStream())
                val output = sock.getOutputStream()

                acceptUpgrade(input, output)

                // 2. Read client-sent masked binary frame (>126 bytes to exercise 16-bit extended length).
                val clientPayload = readMaskedClientFrame(input)
                val decoded = Frame.decode(clientPayload)
                assertEquals(FrameType.DATA, decoded.type)
                assertEquals(512, decoded.payload.size)

                // 3. Send server Ping -> verify client automatically replies Pong.
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x9, payload = "hi".toByteArray())
                val pongPayload = readMaskedClientFrame(input)
                assertArrayEquals("hi".toByteArray(), pongPayload)

                // 4. Send a fragmented binary response (2 fragments) back to client.
                val respBytes = Frame(
                    type = FrameType.RESP,
                    reqId = 99,
                    payload = "fragmented-ok".toByteArray(),
                ).encode()
                val mid = respBytes.size / 2
                writeUnmaskedServerFrame(output, fin = false, opcode = 0x2, payload = respBytes.copyOfRange(0, mid))
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x0, payload = respBytes.copyOfRange(mid, respBytes.size))

                // 5. Send Close frame.
                writeUnmaskedServerFrame(output, fin = true, opcode = 0x8, payload = ByteArray(0))
            }
        }

        try {
            val conn = WebSocketFrameConnection.connect(
                url = "ws://127.0.0.1:$port/ws",
                transport = TransportKind.LAN,
            )
            val bigPayload = ByteArray(512) { (it % 251).toByte() }
            conn.writeFrame(Frame(type = FrameType.DATA, payload = bigPayload))

            val received = conn.readFrame()
            assertNotNull(received)
            assertEquals(FrameType.RESP, received!!.type)
            assertEquals(99, received.reqId)
            assertEquals("fragmented-ok", received.payload.toString(Charsets.UTF_8))

            // Next read observes server Close as clean EOF (`null`).
            assertNull(conn.readFrame())
            conn.close()
            serverTask.get()
        } finally {
            server.close()
            executor.shutdownNow()
        }
    }

    private fun acceptUpgrade(input: BufferedInputStream, output: OutputStream) {
        // 1. Read HTTP upgrade request and extract Sec-WebSocket-Key.
        val reqBuf = ByteArrayOutputStream()
        var state = 0
        while (state < 4) {
            val b = input.read()
            check(b >= 0) { "EOF before WebSocket upgrade" }
            reqBuf.write(b)
            state = when {
                state == 0 && b == '\r'.code -> 1
                state == 1 && b == '\n'.code -> 2
                state == 2 && b == '\r'.code -> 3
                state == 3 && b == '\n'.code -> 4
                b == '\r'.code -> 1
                else -> 0
            }
        }
        val reqText = reqBuf.toString("ISO-8859-1")
        val secKey = reqText.lines()
            .first { it.startsWith("Sec-WebSocket-Key:", ignoreCase = true) }
            .substringAfter(':')
            .trim()
        val accept = WebSocketFrameConnection.computeAcceptKey(secKey)
        val response = "HTTP/1.1 101 Switching Protocols\r\n" +
            "Upgrade: websocket\r\n" +
            "Connection: Upgrade\r\n" +
            "Sec-WebSocket-Accept: $accept\r\n\r\n"
        output.write(response.toByteArray(Charsets.US_ASCII))
        output.flush()
    }

    @Test
    fun cachedUrlReusedByOtherAppIsSkippedBeforeAnyDataOrHintsAreAccepted() {
        val (tls, _, cert) = WebSocketTlsSecurityTest().createTlsContexts("Hub", emptyList(), emptyList())
        val dir = java.nio.file.Files.createTempDirectory("connekt-reused-address").toFile()
        val pairings = dev.mobra.connekt.internal.HubPairings.open(dir, "a", "dev/app")
        val stale = tls.serverSocketFactory.createServerSocket(0).apply { soTimeout = 5_000 }
        val current = tls.serverSocketFactory.createServerSocket(0).apply { soTimeout = 5_000 }
        val staleUrl = "wss://127.0.0.1:${stale.localPort}/ws"
        val currentUrl = "wss://127.0.0.1:${current.localPort}/ws"
        val store = LanEndpointStore(persist = false, appId = "a")
        store.remember(listOf(staleUrl, currentUrl))
        pairings.remember(dev.mobra.connekt.internal.HubPairing("hub", dev.mobra.connekt.internal.HubPairing.sha256(cert.encoded),
            "ab".repeat(32), listOf(staleUrl, currentUrl)))
        val transport = LanWsTransportClient(
            enableUdpDiscovery = false,
            appId = "a",
            candidateUrlsProvider = store::load,
            pairings = pairings,
        )
        val session = SessionManager(
            LocalIdentity("dev/app", "dev", "app", "App", "app", 123, "phone", "model", "15"),
            ConnektConfig(appId = "a", advanced = AdvancedConfig(logger = NoopConnektLogger)),
            listOf(transport),
            lanEndpointStore = store,
            pairings = pairings,
        )
        val messages = LinkedBlockingQueue<String>()
        session.onAnyMessage { messages.offer(it.text) }
        session.start()
        try {
            for ((server, id) in listOf(stale to "b", current to "a")) {
                server.accept().use { socket ->
                    socket.soTimeout = 2_000
                    val input = BufferedInputStream(socket.getInputStream())
                    val output = socket.getOutputStream()
                    acceptUpgrade(input, output)
                    val hello = Frame.decode(readMaskedClientFrame(input))
                    assertEquals("a", JSONObject(hello.headerAsString()).getString("app_id"))

                    // Put the first DATA in the same write as HELLO_ACK to exercise buffered input.
                    val ack = JSONObject().put("accepted_peer_id", "dev/app").put("app_id", id)
                    if (id == "b") ack.put("lan_urls", org.json.JSONArray().put("ws://other/ws"))
                    val route = """{"src":"pc","dst":"dev/app","ch":"signal"}"""
                    val wire = ByteArrayOutputStream()
                    for (frame in listOf(
                        Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString()),
                        Frame.withJsonHeader(FrameType.DATA, route, id.toByteArray()),
                    )) {
                        writeUnmaskedServerFrame(wire, fin = true, opcode = 2, payload = frame.encode())
                    }
                    output.write(wire.toByteArray())
                    output.flush()
                    if (id == "a") {
                        assertEquals("a", messages.poll(2, TimeUnit.SECONDS))
                        assertEquals(listOf(currentUrl), store.load())
                    }
                }
            }
        } finally {
            session.stop()
            dir.deleteRecursively()
            stale.close()
            current.close()
        }
    }

    private fun readMaskedClientFrame(input: BufferedInputStream): ByteArray {
        val b0 = input.read()
        val b1 = input.read()
        assertEquals(0x80, b1 and 0x80) // Client frames must be masked.
        var len = b1 and 0x7F
        if (len == 126) {
            len = ((input.read() shl 8) or input.read())
        }
        val mask = ByteArray(4)
        var off = 0
        while (off < 4) off += input.read(mask, off, 4 - off)
        val payload = ByteArray(len)
        off = 0
        while (off < len) off += input.read(payload, off, len - off)
        for (i in payload.indices) {
            payload[i] = (payload[i].toInt() xor mask[i and 3].toInt()).toByte()
        }
        assert(b0 >= 0)
        return payload
    }

    private fun writeUnmaskedServerFrame(output: OutputStream, fin: Boolean, opcode: Int, payload: ByteArray) {
        output.write((if (fin) 0x80 else 0x00) or (opcode and 0x0F))
        if (payload.size < 126) {
            output.write(payload.size)
        } else {
            output.write(126)
            output.write((payload.size ushr 8) and 0xFF)
            output.write(payload.size and 0xFF)
        }
        output.write(payload)
        output.flush()
    }

    @Test
    fun closeImmediatelyUnblocksStalledWriteWithoutDeadlockingOnWriteLock() {
        val writeEntered = CountDownLatch(1)
        val socketClosed = CountDownLatch(1)
        val isClosed = AtomicBoolean(false)

        val stalledSocket = object : Socket() {
            override fun getInputStream(): InputStream = ByteArrayInputStream(ByteArray(0))

            override fun getOutputStream(): OutputStream = object : OutputStream() {
                override fun write(b: Int) = blockUntilClosed()
                override fun write(b: ByteArray, off: Int, len: Int) = blockUntilClosed()
                override fun flush() = blockUntilClosed()

                private fun blockUntilClosed() {
                    writeEntered.countDown()
                    socketClosed.await(5, TimeUnit.SECONDS)
                    throw IOException("Socket closed while writing")
                }
            }

            override fun close() {
                if (isClosed.compareAndSet(false, true)) {
                    socketClosed.countDown()
                }
            }
        }

        val conn = WebSocketFrameConnection(stalledSocket, TransportKind.LAN)
        val executor = Executors.newSingleThreadExecutor()
        try {
            val writeFuture = executor.submit<Throwable?> {
                try {
                    conn.writeFrame(Frame(type = FrameType.DATA, payload = ByteArray(16 * 1024) { 1 }))
                    null
                } catch (t: Throwable) {
                    t
                }
            }

            assertTrue("writer thread must enter stalled output.write()", writeEntered.await(2, TimeUnit.SECONDS))

            // D3-B: close() must NOT block waiting for writeLock -- it must close the socket right away!
            val t0 = System.nanoTime()
            conn.close()
            val closeElapsedMs = (System.nanoTime() - t0) / 1_000_000L

            assertTrue("close() must return immediately (took ${closeElapsedMs}ms)", closeElapsedMs < 500L)
            assertTrue("underlying socket must be closed", isClosed.get())
            val writeErr = writeFuture.get(2, TimeUnit.SECONDS)
            assertTrue("stalled writeFrame() must unblock with IOException (got $writeErr)", writeErr is IOException)
        } finally {
            socketClosed.countDown()
            executor.shutdownNow()
        }
    }

    @Test
    fun fragmentedMessageLimitIncludesSequenceAndExcludesInterleavedPing() {
        // A legal frame with the largest header and sequence uses every byte of the limit.
        val frame = Frame(
            type = FrameType.DATA,
            header = ByteArray(ProtocolConstants.MAX_HEADER_LEN),
            payload = byteArrayOf(42),
        ).withSeq(1)
        val encoded = frame.encode()
        val wire = ByteArrayOutputStream()
        writeUnmaskedServerFrame(wire, false, 2, encoded.copyOfRange(0, 32))
        writeUnmaskedServerFrame(wire, true, 9, byteArrayOf(1, 2, 3))
        writeUnmaskedServerFrame(wire, true, 0, encoded.copyOfRange(32, encoded.size))
        val socket = object : Socket() {
            override fun getInputStream() = ByteArrayInputStream(wire.toByteArray())
            override fun getOutputStream() = ByteArrayOutputStream()
        }
        val conn = WebSocketFrameConnection(socket, TransportKind.LAN, maxPayloadLen = 1)
        assertEquals(frame, conn.readFrame())
        conn.close()
    }

    @Test
    fun oversizedContinuationIsRejectedBeforeReadingItsBody() {
        val wire = ByteArrayOutputStream()
        writeUnmaskedServerFrame(wire, false, 2, ByteArray(32_000))
        writeUnmaskedServerFrame(wire, false, 0, ByteArray(32_000))
        // The declared 2,048 bytes exceed the remaining allowance. No body follows.
        wire.write(byteArrayOf(0x80.toByte(), 126, 8, 0))
        val socket = object : Socket() {
            override fun getInputStream() = ByteArrayInputStream(wire.toByteArray())
            override fun getOutputStream() = ByteArrayOutputStream()
        }
        val conn = WebSocketFrameConnection(socket, TransportKind.LAN, maxPayloadLen = 1)
        val error = runCatching { conn.readFrame() }.exceptionOrNull()
        assertTrue("Unexpected error: $error", error is ConnektException)
        assertTrue(socket.isClosed)
    }
}
