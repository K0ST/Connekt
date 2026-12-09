package dev.mobra.connekt.session

import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.FileResult
import dev.mobra.connekt.FileSendOptions
import dev.mobra.connekt.Transport
import dev.mobra.connekt.transport.AoaTransportClient
import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.TransportController
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.AdbTransportClient
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import dev.mobra.connekt.transport.StreamConnection
import dev.mobra.connekt.transport.StreamTransportClient
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.IOException
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class SessionManagerTest {
    private val testIdentity = LocalIdentity(
        peerId = "abcd1234/com.test.app",
        deviceId = "dev-test",
        packageName = "com.test.app",
        appName = "Test App",
        processName = "com.test.app",
        pid = 42,
        model = "Pixel",
        manufacturer = "Google",
        osVersion = "15",
    )

    private val testConfig = ConnektConfig(
        requestTimeoutMs = 2_000L,
        advanced = AdvancedConfig(
            maxReconnectDelayMs = 200L,
            handshakeTimeoutMs = 2_000L,
            logger = NoopConnektLogger,
        ),
    )

    private class InMemoryConnection(
        override val transport: TransportKind,
    ) : FrameConnection {
        private val closed = AtomicBoolean(false)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        fun pushFromHub(frame: Frame) {
            inbound.offer(frame)
        }

        fun pollSentToHub(timeoutMs: Long = 2_000L): Frame {
            return outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)
                ?: throw AssertionError("Timed out waiting for outbound frame on ${transport.wireName}")
        }

        override fun readFrame(): Frame? {
            while (!closed.get()) {
                val frame = inbound.poll(50, TimeUnit.MILLISECONDS)
                if (frame != null) return frame
            }
            return null
        }

        override fun writeFrame(frame: Frame) {
            if (closed.get()) throw IOException("Connection closed")
            outbound.offer(frame)
        }

        override fun close() {
            closed.set(true)
        }
    }

    private class ScriptedTransport(
        override val kind: TransportKind,
        private val connections: MutableList<InMemoryConnection>,
    ) : FrameTransportClient {
        override suspend fun connect(): FrameConnection {
            synchronized(connections) {
                if (connections.isEmpty()) {
                    throw IOException("No more scripted connections")
                }
                return connections.removeAt(0)
            }
        }
    }

    private fun clientFor(session: SessionManager, config: ConnektConfig = testConfig): ConnektClient =
        ConnektClient::class.java.getDeclaredConstructor(
            SessionManager::class.java,
            ConnektConfig::class.java,
            AoaTransportClient::class.java,
            List::class.java,
            dev.mobra.connekt.internal.WirelessPairingClient::class.java,
        ).apply { isAccessible = true }.newInstance(session, config, null, emptyList<TransportClient>(), null)

    private fun completeHandshake(conn: InMemoryConnection) {
        val hello = conn.pollSentToHub()
        assertEquals(FrameType.HELLO, hello.type)
        val ack = Frame.withJsonHeader(
            FrameType.HELLO_ACK,
            """{"hub_id":"pc","hub_version":"0.1.0","accepted_peer_id":"abcd1234/com.test.app","heartbeat_interval_ms":10000}""",
        )
        conn.pushFromHub(ack)
    }

    @Test
    fun fileSenderWaitsForWrittenBytesAndVerifiedReceiptPerPeer() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            testIdentity, testConfig, listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )
        val client = clientFor(session)
        val bytes = ByteArray(262_144 + 19) { it.toByte() }
        val source = java.io.File.createTempFile("connekt-test", ".bin").apply { writeBytes(bytes) }
        val channel = client.channel("sync")
        val stages = java.util.concurrent.CopyOnWriteArrayList<dev.mobra.connekt.FileProgress>()
        try {
            client.start()
            completeHandshake(conn)
            withTimeout(2_000) { client.state.first { it is ConnectionState.Connected } }
            val subscription = channel.onFile { it.reject() }
            assertTrue(runCatching { client.channel("sync").onFile { it.reject() } }.isFailure)
            subscription.cancel()
            val metadata = mapOf("usage" to "avatar", "file" to "business", "id" to "app-id", "attempt" to "app-try")
            assertTrue(runCatching {
                channel.sendFile(source, meta = mapOf("k" to "a".repeat(8185)))
            }.exceptionOrNull() is IllegalArgumentException)
            val sends = async(Dispatchers.Default) {
                val targets = listOf("fast", "no", "fast", "skip", "abort", "denied")
                channel.sendFileTo(targets, source, id = "photo", timeoutMs = 2_000, meta = metadata) { progress ->
                    stages.add(progress)
                    if (progress.peerId == "skip") progress.cancel()
                    if (progress.peerId == "abort" && progress.bytes > 0) {
                        // A retained queued event can stop this one active stream.
                        val queued = stages.first { it.peerId == "abort" }
                        queued.cancel()
                        queued.cancel()
                    }
                    if (progress.stage == "confirming") progress.cancel()
                }
            }
            val received = java.io.ByteArrayOutputStream()
            val attempts = mutableMapOf<String, String>()
            val streams = mutableMapOf<Int, String>()
            val closed = mutableSetOf<String>()
            var commits = 0
            val cancelled = mutableSetOf<String>()
            var polls = 0
            var offers = 0
            var abortedBytes = 0
            while (commits < 2 || cancelled.size < 3 || closed.size < 2) {
                val frame = conn.pollSentToHub()
                when (frame.type) {
                    FrameType.REQ -> {
                        val route = RouteHeader.fromJsonString(frame.headerAsString())
                        assertEquals("__connekt.file.v1/sync", route.ch)
                        val body = org.json.JSONObject(String(frame.payload))
                        assertEquals("photo", body.getString("id"))
                        val attempt = body.getString("attempt")
                        val peer = route.dst
                        assertEquals(attempt, attempts.getOrPut(peer) { attempt })
                        val reply = org.json.JSONObject()
                        when (body.getString("op")) {
                            "offer" -> {
                                assertEquals(bytes.size, body.getInt("size"))
                                val fields = body.getJSONObject("meta")
                                for ((field, value) in metadata) assertEquals(value, fields.getString(field))
                                if (peer == "no") reply.put("status", "rejected")
                                else if (peer == "denied") reply.put("status", "failed").put("reason", "PERMISSION_DENIED")
                                else if (peer == "fast" && ++offers == 1) reply.put("status", "queued")
                                else reply.put("status", "accepted").put("window", 262144)
                            }
                            "cancel" -> {
                                assertTrue(peer == "no" || peer == "abort" || peer == "denied")
                                cancelled.add(peer)
                                reply.put("status", "cancelled")
                            }
                            "progress" -> {
                                assertEquals(262144, received.size())
                                reply.put("status", "receiving").put("bytes", if (++polls == 1) 0 else 262144)
                            }
                            "commit" -> {
                                assertFalse(sends.isCompleted)
                                assertEquals(bytes.size, received.size())
                                val sha = java.security.MessageDigest.getInstance("SHA-256")
                                    .digest(bytes).joinToString("") { "%02x".format(it) }
                                assertEquals(sha, body.getString("sha256"))
                                if (++commits == 1) reply.put("status", "receiving").put("bytes", bytes.size)
                                else reply.put("status", "saved").put("name", "saved.bin")
                                    .put("size", bytes.size).put("id", "photo").put("sha256", sha)
                            }
                            else -> error("Unexpected file request")
                        }
                        val header = RouteHeader(src = peer, dst = client.peerId, ch = route.ch)
                        conn.pushFromHub(Frame.withJsonHeader(
                            FrameType.RESP, header.toJsonString(), reply.toString().toByteArray(), reqId = frame.reqId,
                        ))
                    }
                    FrameType.STREAM_OPEN -> {
                        val route = RouteHeader.fromJsonString(frame.headerAsString())
                        assertTrue(route.dst == "fast" || route.dst == "abort")
                        streams[frame.streamId] = route.dst
                        assertEquals(setOf("file", "id", "attempt"), route.meta.keys)
                        assertEquals("photo", route.meta["id"])
                        assertEquals(attempts[route.dst], route.meta["attempt"])
                        assertEquals("1", route.meta["file"])
                    }
                    FrameType.STREAM_CHUNK -> {
                        assertTrue(frame.payload.size <= 65536)
                        if (streams.getValue(frame.streamId) == "fast") received.write(frame.payload)
                        else abortedBytes += frame.payload.size
                    }
                    FrameType.STREAM_CLOSE -> {
                        val peer = streams.getValue(frame.streamId)
                        assertEquals(peer == "abort", frame.isError)
                        closed.add(peer)
                    }
                    else -> error("Unexpected ${frame.type}")
                }
            }
            val results = sends.await()
            assertEquals(listOf("fast", "no", "skip", "abort", "denied"), results.map { it.peerId })
            assertEquals(listOf("saved", "rejected", "cancelled", "cancelled", "failed"), results.map { it.status })
            assertEquals(ErrorCode.PERMISSION_DENIED, results.last().error?.code)
            assertEquals(65_536, abortedBytes)
            assertFalse(attempts.containsKey("skip"))
            assertEquals(listOf("queued"), stages.filter { it.peerId == "skip" }.map { it.stage })
            assertEquals("saved.bin", results.first().receipt?.name)
            assertEquals(4, attempts.values.toSet().size)
            assertEquals(2, polls)
            assertEquals(listOf("queued", "sending", "confirming", "saved"),
                stages.filter { it.peerId == "fast" }.map { it.stage }.distinct())
            assertTrue(bytes.contentEquals(received.toByteArray()))
            assertTrue(bytes.contentEquals(source.readBytes()))
        } finally {
            client.stop()
            source.delete()
        }
        Unit
    }

    @Test
    fun parentCancellationStopsTheEntireFileGroup() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            testIdentity, testConfig, listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )
        val transfers = dev.mobra.connekt.internal.FileTransfers(session)
        val source = java.io.File.createTempFile("connekt-test", ".bin")
        try {
            session.start()
            completeHandshake(conn)
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            val group = async(Dispatchers.Default) {
                transfers.sendMany("sync", listOf("a", "b"), source, "id", null, null, 2_000, null)
            }
            fun next(op: String): String {
                val frame = conn.pollSentToHub()
                val route = RouteHeader.fromJsonString(frame.headerAsString())
                assertEquals(op, org.json.JSONObject(String(frame.payload)).getString("op"))
                return route.dst
            }
            assertEquals(setOf("a", "b"), setOf(next("offer"), next("offer")))
            group.cancel()
            assertEquals(setOf("a", "b"), setOf(next("cancel"), next("cancel")))
            assertTrue(runCatching { group.await() }.exceptionOrNull() is kotlinx.coroutines.CancellationException)
        } finally {
            session.stop()
            source.delete()
        }
        Unit
    }

    @Test
    fun channelSeparatesComputerPeerGroupAndBroadcastTargets() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            testIdentity, testConfig, listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )
        // Inject a local session without starting an Android Application or opening a socket.
        val client = clientFor(session)
        val channel = client.channel("chat")
        fun expect(to: String, data: String, group: List<String> = emptyList(), request: Boolean = false) {
            val sent = conn.pollSentToHub()
            val route = RouteHeader.fromJsonString(sent.headerAsString())
            assertEquals(if (request) FrameType.REQ else FrameType.DATA, sent.type)
            assertEquals("chat", route.ch)
            assertEquals(to, route.dst)
            assertEquals(group, route.dsts)
            assertEquals(data, String(sent.payload, Charsets.UTF_8))
            if (request) {
                val response = RouteHeader(src = to, dst = client.peerId, ch = route.ch)
                conn.pushFromHub(
                    Frame.withJsonHeader(FrameType.RESP, response.toJsonString(), "ok".toByteArray(), reqId = sent.reqId),
                )
            }
        }
        try {
            client.start()
            completeHandshake(conn)
            withTimeout(2_000L) { client.state.first { it is ConnectionState.Connected } }
            val group = listOf("phone-a", "phone-b")
            channel.send("computer")
            expect(Target.PC, "computer")
            channel.sendTo("phone-a", "\u7ed9\u624b\u673a")
            expect("phone-a", "\u7ed9\u624b\u673a")
            channel.sendTo(group, Payload.of("group"))
            expect("", "group", group)
            channel.broadcast("all".toByteArray())
            expect(Target.ALL, "all")
            assertTrue(channel.post("local"))
            expect(Target.PC, "local")
            assertTrue(channel.postTo(group, "sample"))
            expect("", "sample", group)
            assertTrue(channel.postTo(Target.ALL, Payload.of("event")))
            expect(Target.ALL, "event")

            val pc = async(Dispatchers.Default) { channel.request() }
            expect(Target.PC, "", request = true)
            assertEquals("ok", pc.await().text)
            val peer = async(Dispatchers.Default) { channel.requestTo("phone-a", "ping") }
            expect("phone-a", "ping", request = true)
            assertEquals("ok", peer.await().text)
            val result = CompletableDeferred<Payload>()
            channel.requestToAsync(
                "phone-b", onSuccess = { result.complete(it) }, onError = { result.completeExceptionally(it) },
            )
            expect("phone-b", "", request = true)
            assertEquals("ok", withTimeout(2_000L) { result.await() }.text)
            val failure = runCatching { channel.requestTo(Target.ALL) }.exceptionOrNull()
            assertEquals(ErrorCode.INVALID_REQUEST, (failure as? ConnektException)?.code)
        } finally {
            client.stop()
        }
    }

    @Test
    fun handshakeDataRequestErrorsAndDynamicUnregister() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            identity = testIdentity,
            config = testConfig,
            initialTransports = listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )

        val receivedMsgs = mutableListOf<String>()
        val msgSub = session.onMessage("chat") { msg ->
            receivedMsgs.add("${msg.src}:${msg.text}")
        }
        session.onRequest("boom") { throw IllegalStateException("expected failure") }
        val echoSub = session.onRequest("echo") { req -> Payload.of("ok:${req.text}") }

        session.start()
        completeHandshake(conn)

        // Wait for Connected state.
        val state = withTimeout(2_000L) {
            session.connectionState.first { it is ConnectionState.Connected }
        }
        assertEquals(TransportKind.ADB, (state as ConnectionState.Connected).activeTransport)

        // 1. PEER_LIST updates StateFlow.
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.PEER_LIST,
                """{"peers":[{"peer_id":"abcd1234/com.test.app","device_id":"dev-test","serial":"SER1","package_name":"com.test.app","app_name":"Test App","process_name":"com.test.app","pid":42,"platform":"android","model":"Pixel","manufacturer":"Google","os_version":"15","sdk_version":"0.1.0","transports":["adb"],"active_transport":"adb","connected_at_ms":1}]}""",
            ),
        )
        val peers = withTimeout(2_000L) { session.peers.first { it.isNotEmpty() } }
        assertEquals(1, peers.size)
        assertEquals("SER1", peers[0].serial)

        // 2. Incoming DATA delivered, then stops after removeMessageListener.
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.DATA,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"chat"}""",
                "hello".toByteArray(),
            ),
        )
        delay(100)
        assertEquals(listOf("pc:hello"), receivedMsgs)

        msgSub.cancel()
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.DATA,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"chat"}""",
                "ignored".toByteArray(),
            ),
        )
        delay(100)
        assertEquals(listOf("pc:hello"), receivedMsgs)

        // 3. Incoming REQ -> success, HANDLER_ERROR, and NO_HANDLER after cancel.
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.REQ,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"echo"}""",
                "ping".toByteArray(),
                reqId = 10,
            ),
        )
        val echoResp = conn.pollSentToHub()
        assertEquals(FrameType.RESP, echoResp.type)
        assertEquals(10, echoResp.reqId)
        assertEquals("ok:ping", echoResp.payload.toString(Charsets.UTF_8))

        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.REQ,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"boom"}""",
                reqId = 11,
            ),
        )
        val boomResp = conn.pollSentToHub()
        assertTrue(boomResp.isError)
        assertEquals(ErrorCode.HANDLER_ERROR, RouteHeader.fromJsonString(boomResp.headerAsString()).errCode)

        echoSub.cancel()
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.REQ,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"echo"}""",
                reqId = 12,
            ),
        )
        val missingResp = conn.pollSentToHub()
        assertTrue(missingResp.isError)
        assertEquals(ErrorCode.NO_HANDLER, RouteHeader.fromJsonString(missingResp.headerAsString()).errCode)

        // 4. Outgoing request fails fast when connection drops mid-flight.
        val pendingCall = async(Dispatchers.Default) {
            runCatching {
                session.request("pc", "slow", ByteArray(0), timeoutMs = 10_000L)
            }
        }
        val sentReq = conn.pollSentToHub()
        assertEquals(FrameType.REQ, sentReq.type)
        conn.close()

        val result = withTimeout(2_000L) { pendingCall.await() }
        val err = result.exceptionOrNull() as? ConnektException
            ?: throw AssertionError("Expected ConnektException(PEER_OFFLINE), got $result")
        assertEquals(ErrorCode.PEER_OFFLINE, err.code)

        session.stop()
    }

    @Test
    fun multiTransportPrefersAdbAndFailsOverToLan() = runBlocking {
        val lanConn = InMemoryConnection(TransportKind.LAN)
        val adbConn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            identity = testIdentity,
            config = testConfig,
            initialTransports = listOf(
                ScriptedTransport(TransportKind.LAN, mutableListOf(lanConn)),
                ScriptedTransport(TransportKind.ADB, mutableListOf(adbConn)),
            ),
        )

        session.start()
        completeHandshake(lanConn)
        completeHandshake(adbConn)

        withTimeout(2_000L) {
            session.connectionState.first {
                it is ConnectionState.Connected && it.allTransports.size == 2 && it.activeTransport == TransportKind.ADB
            }
        }

        // Send goes over ADB (higher priority).
        session.send(ProtocolConstants.PEER_PC, "log", "on-adb".toByteArray())
        val adbData = adbConn.pollSentToHub()
        assertEquals("on-adb", adbData.payload.toString(Charsets.UTF_8))

        // Close ADB -> automatically fails over to LAN.
        adbConn.close()
        withTimeout(2_000L) {
            session.connectionState.first {
                it is ConnectionState.Connected && it.activeTransport == TransportKind.LAN
            }
        }

        session.send(ProtocolConstants.PEER_PC, "log", "on-lan".toByteArray())
        val lanData = lanConn.pollSentToHub()
        assertEquals("on-lan", lanData.payload.toString(Charsets.UTF_8))

        session.stop()
    }

    @Test
    fun postDropsOfflineDeliversFifoOnlineSubscriptionCancelsAndRemoveTransportWorks() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            identity = testIdentity,
            config = testConfig,
            initialTransports = listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )

        // Offline post drops and returns false immediately.
        assertEquals(false, session.post(ProtocolConstants.PEER_PC, "log", "dropped".toByteArray()))

        val received = mutableListOf<String>()
        val msgSub = session.onMessage("log") { received.add(it.text) }
        val reqSub = session.onRequest("ping") { Payload.of("pong") }

        session.start()
        completeHandshake(conn)
        withTimeout(2_000L) { session.connectionState.first { it is ConnectionState.Connected } }

        // Online post returns true and preserves FIFO order.
        assertTrue(session.post(ProtocolConstants.PEER_PC, "log", "first".toByteArray()))
        assertTrue(session.post(ProtocolConstants.PEER_PC, "log", "second".toByteArray()))
        assertEquals("first", conn.pollSentToHub().payload.toString(Charsets.UTF_8))
        assertEquals("second", conn.pollSentToHub().payload.toString(Charsets.UTF_8))

        // Subscription.cancel() cleanly unregisters both message and request handlers.
        msgSub.cancel()
        reqSub.cancel()
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.DATA,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"log"}""",
                "after-cancel".toByteArray(),
            ),
        )
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.REQ,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"ping"}""",
                reqId = 31,
            ),
        )
        val errResp = conn.pollSentToHub()
        assertTrue(errResp.isError)
        assertEquals(ErrorCode.NO_HANDLER, RouteHeader.fromJsonString(errResp.headerAsString()).errCode)
        assertTrue(received.isEmpty())

        // Callback-based requestAsync delivers Payload response cleanly.
        val asyncResult = CompletableDeferred<String>()
        session.requestAsync(
            dst = ProtocolConstants.PEER_PC,
            channel = "cmd",
            payload = "go".toByteArray(),
            onSuccess = { asyncResult.complete(it.text) },
            onError = { asyncResult.completeExceptionally(it) },
        )
        val outReq = conn.pollSentToHub()
        assertEquals(FrameType.REQ, outReq.type)
        conn.pushFromHub(
            Frame.withJsonHeader(
                FrameType.RESP,
                """{"src":"pc","dst":"abcd1234/com.test.app","ch":"cmd"}""",
                "done".toByteArray(),
                reqId = outReq.reqId,
            ),
        )
        assertEquals("done", withTimeout(2_000L) { asyncResult.await() })

        // removeTransport disconnects and transitions back to Connecting/offline.
        session.removeTransport(TransportKind.ADB)
        assertEquals(false, session.isConnected)
        assertEquals(false, session.post(ProtocolConstants.PEER_PC, "log", "offline-again".toByteArray()))

        session.stop()
    }

    @Test
    fun customTransportExchangesFramesAndInvalidRegistrationPreservesTheLink() = runBlocking {
        ServerSocket(0).use { server ->
            server.soTimeout = 3_000
            val session = SessionManager(testIdentity, testConfig, emptyList())
            val controller = TransportController({ 0 }, session::replaceTransport, session::removeTransport)
            session.onRequest("echo") { Payload.of("got ${it.text}") }
            session.start()
            try {
                controller.register(object : StreamTransportClient {
                    override val kind = TransportKind.RELAY
                    override suspend fun connect(): StreamConnection {
                        val socket = Socket("127.0.0.1", server.localPort)
                        return object : StreamConnection {
                            override val input = socket.getInputStream()
                            override val output = socket.getOutputStream()
                            override fun close() = socket.close()
                        }
                    }
                })
                server.accept().use { socket ->
                    socket.soTimeout = 3_000
                    val input = socket.getInputStream()
                    val output = socket.getOutputStream()
                    assertEquals(FrameType.HELLO, Frame.readFrom(input)?.type)
                    Frame.writeTo(output, Frame.withJsonHeader(
                        FrameType.HELLO_ACK,
                        """{"hub_id":"pc","accepted_peer_id":"abcd1234/com.test.app"}""",
                    ))
                    withTimeout(2_000L) { session.connectionState.first { it is ConnectionState.Connected } }
                    val invalid = object : TransportClient { override val kind = TransportKind.RELAY }
                    val error = runCatching { controller.register(invalid) }.exceptionOrNull()
                    assertTrue(error is IllegalArgumentException)
                    Frame.writeTo(output, Frame.withJsonHeader(
                        FrameType.REQ, """{"src":"pc","ch":"echo"}""", "hello".toByteArray(), reqId = 23,
                    ))
                    val response = checkNotNull(Frame.readFrom(input))
                    assertEquals(FrameType.RESP, response.type)
                    assertEquals(23, response.reqId)
                    assertEquals("got hello", String(response.payload))
                    controller.remove(TransportKind.RELAY)
                    assertEquals(-1, input.read())
                }
            } finally {
                session.stop()
            }
        }
    }

    @Test
    fun handshakeTimeoutAndStopInterruptAnUnlimitedSocketRead() {
        for (stopEarly in listOf(false, true)) {
            ServerSocket(0).use { server ->
                server.soTimeout = 3_000
                val session = SessionManager(
                    testIdentity,
                    testConfig.copy(advanced = testConfig.advanced.copy(handshakeTimeoutMs = if (stopEarly) 30_000L else 250L)),
                    listOf(AdbTransportClient(port = server.localPort, readTimeoutMs = 0)),
                )
                session.start()
                try {
                    server.accept().use { socket ->
                        socket.soTimeout = 2_000
                        val input = socket.getInputStream()
                        assertEquals(FrameType.HELLO, Frame.readFrom(input)?.type)
                        if (stopEarly) session.stop()
                        assertEquals("The waiting socket must be closed", -1, input.read())
                    }
                } finally {
                    session.stop()
                }
            }
        }
    }

    @Test
    fun fileSendOptionsOverridesRateLimitAndOfflineMultiPeerResultsMatchNoOp() = runBlocking {
        val bytes = ByteArray(96 * 1024) { (it * 13).toByte() }
        val source = java.io.File.createTempFile("connekt-opts", ".bin").apply { writeBytes(bytes) }
        val sha = java.security.MessageDigest.getInstance("SHA-256")
            .digest(bytes).joinToString("") { "%02x".format(it) }

        suspend fun runOneTransfer(sessionRate: Long, perSendRate: Long?): Long {
            val conn = InMemoryConnection(TransportKind.ADB)
            val cfg = testConfig.copy(
                advanced = testConfig.advanced.copy(maxTransferBytesPerSec = sessionRate),
            )
            val session = SessionManager(
                testIdentity, cfg, listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
            )
            val client = clientFor(session, cfg)
            val channel = client.channel("paced")
            val progressStages = java.util.concurrent.CopyOnWriteArrayList<String>()
            try {
                client.start()
                completeHandshake(conn)
                withTimeout(2_000) { client.state.first { it is ConnectionState.Connected } }
                val startedAt = System.nanoTime()
                val sendJob = async(Dispatchers.Default) {
                    channel.sendFile(
                        source,
                        FileSendOptions(
                            id = "rate-check",
                            name = "paced.bin",
                            mime = "application/octet-stream",
                            timeoutMs = 5_000L,
                            meta = mapOf("k" to "v"),
                            maxBytesPerSec = perSendRate,
                            onProgress = { p -> progressStages.add(p.stage) },
                        ),
                    )
                }
                val received = java.io.ByteArrayOutputStream()
                var done = false
                while (!done) {
                    val frame = conn.pollSentToHub(5_000L)
                    when (frame.type) {
                        FrameType.REQ -> {
                            val route = RouteHeader.fromJsonString(frame.headerAsString())
                            val body = org.json.JSONObject(String(frame.payload))
                            val reply = org.json.JSONObject()
                            when (body.getString("op")) {
                                "offer" -> {
                                    assertEquals("paced.bin", body.getString("name"))
                                    assertEquals("application/octet-stream", body.getString("mime"))
                                    assertEquals("v", body.getJSONObject("meta").getString("k"))
                                    reply.put("status", "accepted").put("window", 262_144)
                                }
                                "commit" -> {
                                    assertEquals(sha, body.getString("sha256"))
                                    reply.put("status", "saved").put("id", "rate-check")
                                        .put("name", "paced.bin").put("size", bytes.size).put("sha256", sha)
                                    done = true
                                }
                                else -> reply.put("status", "receiving").put("bytes", received.size())
                            }
                            val hdr = RouteHeader(src = route.dst, dst = client.peerId, ch = route.ch)
                            conn.pushFromHub(
                                Frame.withJsonHeader(
                                    FrameType.RESP, hdr.toJsonString(), reply.toString().toByteArray(), reqId = frame.reqId,
                                ),
                            )
                        }
                        FrameType.STREAM_CHUNK -> received.write(frame.payload)
                        else -> Unit
                    }
                }
                val receipt = withTimeout(5_000L) { sendJob.await() }
                val elapsedMs = (System.nanoTime() - startedAt) / 1_000_000L
                assertEquals("rate-check", receipt.id)
                assertEquals(sha, receipt.sha256)
                assertTrue(bytes.contentEquals(received.toByteArray()))
                assertEquals(
                    listOf(
                        FileProgress.STAGE_QUEUED,
                        FileProgress.STAGE_SENDING,
                        FileProgress.STAGE_CONFIRMING,
                        FileProgress.STAGE_SAVED,
                    ),
                    progressStages.distinct(),
                )
                return elapsedMs
            } finally {
                client.stop()
            }
        }

        try {
            // Positive per-send cap throttles an unlimited session (~32 KiB after initial 64 KiB burst -> ~500ms).
            val throttledMs = runOneTransfer(sessionRate = 0L, perSendRate = 64L * 1024L)
            assertTrue("Expected per-send rate limit to throttle transfer, took ${throttledMs}ms", throttledMs >= 350L)

            // Explicit 0L per-send cap overrides a slow session cap back to unlimited.
            val unthrottledMs = runOneTransfer(sessionRate = 32L * 1024L, perSendRate = 0L)
            assertTrue("Expected maxBytesPerSec=0 to override session cap, took ${unthrottledMs}ms", unthrottledMs < 350L)

            // Offline multi-peer sendFileTo and broadcastFile return failed FileResults matching no-op.
            val offlineSession = SessionManager(testIdentity, testConfig, emptyList())
            val offlineClient = clientFor(offlineSession)
            val offlineCh = offlineClient.channel("sync")
            val groupResults = offlineCh.sendFileTo(listOf("peer-a", "peer-b", "peer-a"), source, FileSendOptions())
            assertEquals(listOf("peer-a", "peer-b"), groupResults.map { it.peerId })
            for (r in groupResults) {
                assertEquals(FileResult.STATUS_FAILED, r.status)
                assertEquals(ErrorCode.PEER_OFFLINE, r.error?.code)
            }
            val broadcastResults = offlineCh.broadcastFile(source, FileSendOptions())
            assertEquals(1, broadcastResults.size)
            assertEquals(Target.PC, broadcastResults[0].peerId)
            assertEquals(FileResult.STATUS_FAILED, broadcastResults[0].status)
            assertEquals(ErrorCode.PEER_OFFLINE, broadcastResults[0].error?.code)
        } finally {
            source.delete()
        }
    }

    @Test
    fun customTransportPhysicalGroupMapsToCustomNamespaceAndRejectsInvalidValues() = runBlocking {
        ServerSocket(0).use { server1 ->
            ServerSocket(0).use { server2 ->
                server1.soTimeout = 3_000
                server2.soTimeout = 3_000
                val session = SessionManager(testIdentity, testConfig, emptyList())
                val controller = TransportController({ 0 }, session::replaceTransport, session::removeTransport)

                // Invalid physicalGroup values are rejected before registration.
                for (bad in listOf("", " ", "bad/group", "bad:group", "a".repeat(65), "\u4e2d")) {
                    val invalidTransport = object : StreamTransportClient {
                        override val kind = TransportKind("radio")
                        override val physicalGroup = bad
                        override suspend fun connect(): StreamConnection = error("must not connect")
                    }
                    assertTrue(
                        "Expected IllegalArgumentException for physicalGroup='$bad'",
                        runCatching { controller.register(invalidTransport) }.exceptionOrNull() is IllegalArgumentException,
                    )
                }

                session.start()
                try {
                    controller.register(object : StreamTransportClient {
                        override val kind = TransportKind("radio-a")
                        override val physicalGroup = "radio-1"
                        override suspend fun connect(): StreamConnection {
                            val socket = Socket("127.0.0.1", server1.localPort)
                            return object : StreamConnection {
                                override val input = socket.getInputStream()
                                override val output = socket.getOutputStream()
                                override fun close() = socket.close()
                            }
                        }
                    })
                    controller.register(object : StreamTransportClient {
                        override val kind = TransportKind("spoof-usb")
                        override val physicalGroup = "usb"
                        override suspend fun connect(): StreamConnection {
                            val socket = Socket("127.0.0.1", server2.localPort)
                            return object : StreamConnection {
                                override val input = socket.getInputStream()
                                override val output = socket.getOutputStream()
                                override fun close() = socket.close()
                            }
                        }
                    })
                    server1.accept().use { s1 ->
                        server2.accept().use { s2 ->
                            for (sock in listOf(s1, s2)) {
                                sock.soTimeout = 3_000
                                assertEquals(FrameType.HELLO, Frame.readFrom(sock.getInputStream())?.type)
                                Frame.writeTo(
                                    sock.getOutputStream(),
                                    Frame.withJsonHeader(
                                        FrameType.HELLO_ACK,
                                        """{"hub_id":"pc","accepted_peer_id":"abcd1234/com.test.app"}""",
                                    ),
                                )
                            }
                            withTimeout(2_000L) {
                                while (session.connection.paths.size < 2) delay(10)
                            }
                            val groupsByTransport = session.connection.paths.associate { it.transport to it.group }
                            assertEquals("custom:radio-1", groupsByTransport["radio-a"])
                            assertEquals("custom:usb", groupsByTransport["spoof-usb"])
                            assertEquals(setOf("custom:radio-1", "custom:usb"), session.healthyPathGroups().toSet())
                        }
                    }
                } finally {
                    session.stop()
                }
            }
        }
    }

    @Test
    fun customTransportRejectsConflictingTransportsPolicyClearly() {
        val warnings = java.util.concurrent.CopyOnWriteArrayList<String>()
        val logger = object : ConnektLogger {
            override fun debug(tag: String, message: String) = Unit
            override fun info(tag: String, message: String) = Unit
            override fun warn(tag: String, message: String, throwable: Throwable?) {
                warnings.add(message)
            }
        }
        val custom = object : StreamTransportClient {
            override val kind = TransportKind("radio")
            override val physicalGroup = "radio-a"
            override suspend fun connect(): StreamConnection = error("must not connect")
        }

        // Initial custom transport with explicit config.transports throws IllegalArgumentException.
        for (restricted in listOf(listOf(Transport.USB), listOf(Transport.LAN), listOf(Transport.USB, Transport.LAN))) {
            val cfg = ConnektConfig(
                transports = restricted,
                advanced = AdvancedConfig(logger = logger),
            )
            val err = runCatching {
                SessionManager(testIdentity, cfg, listOf(custom))
            }.exceptionOrNull()
            assertTrue("Expected IllegalArgumentException for $restricted", err is IllegalArgumentException)
        }

        // Runtime register() of a custom transport against restricted config.transports throws and logs a warning.
        val usbOnlyCfg = ConnektConfig(
            transports = listOf(Transport.USB),
            advanced = AdvancedConfig(logger = logger),
        )
        val session = SessionManager(testIdentity, usbOnlyCfg, emptyList())
        val controller = TransportController({ 0 }, session::replaceTransport, session::removeTransport)
        val regErr = runCatching { controller.register(custom) }.exceptionOrNull()
        assertTrue(regErr is IllegalArgumentException)
        assertTrue(warnings.any { it.contains("radio") })
        assertEquals("TRANSPORT_NOT_ALLOWED", session.connection.reason)
    }

    @Test
    fun initReplacementWarningLogsOnlyWhenAutoInitializedClientHasListenersOrRunningSession() {
        val existingWarnings = java.util.concurrent.CopyOnWriteArrayList<String>()
        val targetWarnings = java.util.concurrent.CopyOnWriteArrayList<String>()
        fun capturing(out: MutableList<String>) = object : ConnektLogger {
            override fun debug(tag: String, message: String) = Unit
            override fun info(tag: String, message: String) = Unit
            override fun warn(tag: String, message: String, throwable: Throwable?) {
                out.add(message)
            }
        }
        val existingLogger = capturing(existingWarnings)
        val targetLogger = capturing(targetWarnings)
        val cfg = testConfig.copy(advanced = testConfig.advanced.copy(logger = existingLogger))
        val session = SessionManager(testIdentity, cfg, emptyList())
        val client = clientFor(session, cfg)

        // Idle instance with no listeners/handlers and not started -> no warning.
        ConnektClient.warnIfReplacingAutoInitialized(client, targetLogger)
        assertTrue(existingWarnings.isEmpty())
        assertTrue(targetWarnings.isEmpty())

        // Active listener triggers clear warning on both loggers; cancelling clears it.
        val msgSub = client.channel("chat").onMessage {}
        ConnektClient.warnIfReplacingAutoInitialized(client, targetLogger)
        assertEquals(1, targetWarnings.size)
        assertEquals(1, existingWarnings.size)
        assertTrue(targetWarnings[0].contains("active listeners/handlers"))
        msgSub.cancel()
        targetWarnings.clear()
        existingWarnings.clear()

        // Active onFile handler also triggers warning.
        val fileSub = client.channel("files").onFile { it.reject() }
        ConnektClient.warnIfReplacingAutoInitialized(client, targetLogger)
        assertEquals(1, targetWarnings.size)
        fileSub.cancel()
        targetWarnings.clear()
        existingWarnings.clear()

        // Running session triggers warning; stopping clears it.
        client.start()
        try {
            ConnektClient.warnIfReplacingAutoInitialized(client, targetLogger)
            assertEquals(1, targetWarnings.size)
            assertTrue(targetWarnings[0].contains("running session"))
        } finally {
            client.stop()
        }
        targetWarnings.clear()
        ConnektClient.warnIfReplacingAutoInitialized(client, targetLogger)
        assertTrue(targetWarnings.isEmpty())
    }
}
