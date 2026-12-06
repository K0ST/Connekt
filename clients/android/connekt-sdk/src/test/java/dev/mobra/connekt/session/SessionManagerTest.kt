package dev.mobra.connekt.session

import dev.mobra.connekt.ConnektClient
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
        enableAdb = false,
        maxReconnectDelayMs = 200L,
        handshakeTimeoutMs = 2_000L,
        defaultRequestTimeoutMs = 2_000L,
        logger = NoopConnektLogger,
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
    fun channelSeparatesComputerPeerGroupAndBroadcastTargets() = runBlocking {
        val conn = InMemoryConnection(TransportKind.ADB)
        val session = SessionManager(
            testIdentity, testConfig, listOf(ScriptedTransport(TransportKind.ADB, mutableListOf(conn))),
        )
        // Inject a local session without starting an Android Application or opening a socket.
        val client = ConnektClient::class.java
            .getDeclaredConstructor(SessionManager::class.java, ConnektConfig::class.java)
            .apply { isAccessible = true }
            .newInstance(session, testConfig)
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
                    testConfig.copy(handshakeTimeoutMs = if (stopEarly) 30_000L else 250L),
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
}
