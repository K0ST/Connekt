package dev.mobra.connekt.session

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.ConnectionPolicy
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.LanConfig
import dev.mobra.connekt.PairingConfig
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target
import dev.mobra.connekt.Transport
import dev.mobra.connekt.TransportController
import dev.mobra.connekt.internal.LanEndpointStore
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.ReliableSession
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.HelloAckHeader
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.IOException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Regression tests for reliable session failover & cursor integrity:
 * - Issue 02 (Android): Same-kind primary replacement (ADB->ADB, LAN->LAN, runtime replaceTransport)
 *   must detect actual connection replacement and replay unacknowledged frames; standby replacement
 *   and delayed close of a superseded link must not disrupt the active primary link.
 * - Issue 03 (Android): Non-resumed handshakes (`resumed=false`) and out-of-range ACKs must never
 *   advance `ackedSeq` beyond `maxSentSeq`; expired/abandoned local sessions must rotate `session_id`
 *   and report `last_rx_seq = 0` on fresh reconnect.
 */
class SessionReliabilityRegressionTest {

    private class FaultyConnection(
        override val transport: TransportKind,
        private val blackholeAfterSeq: Int? = null,
        private val validateEncodeOnWrite: Boolean = false,
        override val url: String? = null,
    ) : FrameConnection {
        private val closed = AtomicBoolean(false)
        private val seqWrites = AtomicInteger(0)
        private val blackholed = AtomicInteger(0)
        val inbound = LinkedBlockingQueue<Frame>()
        val outbound = LinkedBlockingQueue<Frame>()

        val isClosed: Boolean get() = closed.get()
        val blackholedCount: Int get() = blackholed.get()

        fun pushFromHub(frame: Frame) {
            inbound.put(frame)
        }

        fun pollToHub(timeoutMs: Long = 3_000L): Frame? =
            outbound.poll(timeoutMs, TimeUnit.MILLISECONDS)

        fun nextReliableBusinessToHub(timeoutMs: Long = 3_000L): Frame {
            val deadline = System.currentTimeMillis() + timeoutMs
            while (System.currentTimeMillis() < deadline) {
                val remaining = (deadline - System.currentTimeMillis()).coerceAtLeast(1L)
                val f = outbound.poll(remaining, TimeUnit.MILLISECONDS) ?: break
                if (f.isReliableBusinessFrame) return f
            }
            throw AssertionError("Timed out waiting for reliable business frame on ${transport.wireName}")
        }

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
            if (validateEncodeOnWrite) {
                frame.encode()
            }
            if (frame.hasSeq) {
                val n = seqWrites.incrementAndGet()
                if (blackholeAfterSeq != null && n > blackholeAfterSeq) {
                    blackholed.incrementAndGet()
                    return
                }
            }
            outbound.put(frame)
        }

        override fun close() {
            if (closed.compareAndSet(false, true)) {
                inbound.put(Frame(type = FrameType.PONG, reqId = EOF_SENTINEL))
            }
        }

        companion object {
            private const val EOF_SENTINEL = -999
        }
    }

    private class ScriptedTransport(
        override val kind: TransportKind,
        private val queue: LinkedBlockingQueue<FrameConnection>,
    ) : FrameTransportClient {
        override suspend fun connect(): FrameConnection {
            while (true) {
                val next = queue.poll(25, TimeUnit.MILLISECONDS)
                if (next != null) return next
                delay(10)
            }
        }
    }

    private val silentLogger = object : ConnektLogger {
        override fun debug(tag: String, message: String) = Unit
        override fun info(tag: String, message: String) = Unit
        override fun warn(tag: String, message: String, throwable: Throwable?) = Unit
    }

    private fun testIdentity() = LocalIdentity(
        peerId = "devReg/app",
        deviceId = "devReg",
        packageName = "com.demo.reg",
        appName = "RegDemo",
        processName = "com.demo.reg",
        pid = 1001,
        model = "Pixel 9",
        manufacturer = "Google",
        osVersion = "15",
    )

    private fun reliableAckHeader(
        lastRxSeq: Long = 0L,
        resumed: Boolean = false,
        hubId: String = "hub-1",
    ) = HelloAckHeader(
        hubId = hubId,
        hubVersion = "0.1.0",
        acceptedPeerId = "devReg/app",
        heartbeatIntervalMs = 60_000L,
        caps = listOf(ProtocolConstants.CAP_RELIABLE_FAILOVER),
        lastRxSeq = lastRxSeq,
        resumed = resumed,
    )

    private fun reliableAckFrame(
        lastRxSeq: Long = 0L,
        resumed: Boolean = false,
        hubId: String = "hub-1",
    ): Frame {
        val json = """{"hub_id":"$hubId","hub_version":"0.1.0","accepted_peer_id":"devReg/app","heartbeat_interval_ms":60000,"caps":["${ProtocolConstants.CAP_RELIABLE_FAILOVER}"],"last_rx_seq":$lastRxSeq,"resumed":$resumed}"""
        return Frame.withJsonHeader(FrameType.HELLO_ACK, json)
    }

    private fun legacyAckFrame(hubId: String = "hub-2"): Frame {
        val json = """{"hub_id":"$hubId","hub_version":"0.1.0","accepted_peer_id":"devReg/app","heartbeat_interval_ms":60000,"caps":[]}"""
        return Frame.withJsonHeader(FrameType.HELLO_ACK, json)
    }

    private fun parallelAck(resumed: Boolean, hub: String = "hub-1", cursor: Long = 0L): Frame {
        val ack = JSONObject(reliableAckFrame(cursor, resumed, hub).headerAsString())
        ack.getJSONArray("caps").put("parallel_links_v1")
        return Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString())
    }

    private fun policyAck(
        policy: ConnectionPolicy,
        resumed: Boolean = false,
        wired: Boolean = false,
    ) = reliableAckHeader(resumed = resumed).copy(
        caps = listOf("reliable_failover", "connection_policy_v1", "parallel_links_v1"),
        connection = policy,
        wiredUsb = wired,
    )

    @Test
    fun policyPrefersLanForNewTrafficAndReplaysOnUsbOnlyAfterLoss() = runBlocking {
        val policy = ConnectionPolicy(listOf("usb", "lan"), listOf("lan"))
        // A Hub preference can also apply to clients using the legacy LAN switch.
        for (requested in listOf(null, listOf(Transport.USB, Transport.LAN))) {
            val config = ConnektConfig(transports = requested, advanced = AdvancedConfig(logger = silentLogger))
            val session = SessionManager(testIdentity(), config, emptyList())
            session.start()
            try {
                val usb = FaultyConnection(TransportKind.ADB)
                val lan = FaultyConnection(TransportKind.LAN)
                assertTrue(session.onConnectionEstablished(usb.transport, usb, policyAck(policy, wired = true)))
                assertTrue(session.onConnectionEstablished(lan.transport, lan, policyAck(policy, resumed = true)))
                assertEquals("lan", session.connection.active)
                assertEquals(listOf("adb"), session.connection.standby)
                assertEquals("preferred_available", session.connection.reason)
                assertEquals(TransportKind.LAN, (session.connectionState.value as ConnectionState.Connected).activeTransport)
                session.send("pc", "policy", "payload".toByteArray())
                val frame = lan.nextReliableBusinessToHub()
                assertTrue(usb.outbound.none { it.isReliableBusinessFrame })
                session.removeTransport(TransportKind.LAN)
                assertEquals("active_lost", session.connection.reason)
                assertEquals("adb", session.connection.active)
                assertEquals(frame.seq, usb.nextReliableBusinessToHub().seq)
                assertFalse(usb.isClosed)
            } finally { session.stop() }
            assertEquals("disconnected", session.connection.status)
        }
    }

    @Test
    fun multipathMessagesAndRequestsUsePreferredLanAndRecoverAfterItsReturn() = runBlocking {
        val order = listOf("lan", "usb")
        val config = ConnektConfig(transports = listOf(Transport.LAN, Transport.USB),
            advanced = AdvancedConfig(maxReconnectDelayMs = 30, logger = silentLogger))
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val session = SessionManager(testIdentity(), config, listOf(ScriptedTransport(TransportKind.LAN, lanQueue)))
        val usb = FaultyConnection(TransportKind.ADB)
        val policy = ConnectionPolicy(order, order)
        val usbAck = policyAck(policy, wired = true)

        suspend fun joinLan(cursor: Long): FaultyConnection {
            val lan = FaultyConnection(TransportKind.LAN)
            lanQueue.put(lan)
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            val ack = JSONObject(parallelAck(true, cursor = cursor).headerAsString())
            ack.getJSONArray("caps").put("connection_policy_v1").put("multipath_v1")
            ack.put("connection", JSONObject().put("allow", order).put("prefer", order))
            lan.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString()))
            withTimeout(2_000) { while (session.connection.active != "lan") delay(5) }
            return lan
        }

        session.start()
        try {
            assertTrue(session.onConnectionEstablished(usb.transport, usb,
                usbAck.copy(caps = usbAck.caps + ProtocolConstants.CAP_MULTIPATH_V1)))
            val lan = joinLan(0)
            session.send("pc", "route", "first".toByteArray())
            val first = lan.nextReliableBusinessToHub()
            assertEquals(FrameType.DATA, first.type)
            assertTrue(usb.outbound.none { it.isReliableBusinessFrame })
            // Losing LAN replays the in-flight DATA on USB under the same sequence number.
            lan.close()
            withTimeout(2_000) { while (session.connection.active != "adb") delay(5) }
            assertEquals(first.seq, usb.nextReliableBusinessToHub().seq)
            session.send("pc", "route", "backup".toByteArray())
            val backup = usb.nextReliableBusinessToHub()
            assertEquals("backup", backup.payload.toString(Charsets.UTF_8))

            val recovered = joinLan(backup.seq)
            val reply = async(Dispatchers.IO) { session.request("pc", "route", "hello".toByteArray()) }
            val request = recovered.nextReliableBusinessToHub()
            assertEquals(FrameType.REQ, request.type)
            assertEquals("hello", request.payload.toString(Charsets.UTF_8))
            val route = RouteHeader("pc", testIdentity().peerId, "route").toJsonString()
            recovered.pushFromHub(Frame.withJsonHeader(FrameType.RESP, route, "ok".toByteArray(), reqId = request.reqId).withSeq(1))
            assertEquals("ok", reply.await().text)
        } finally { session.stop() }
    }

    @Test
    fun policyRejectsDowngradeUnverifiedUsbAndChangedSessionWithoutReplacingLiveConnection() = runBlocking {
        val usbOnly = ConnectionPolicy(listOf("usb"))
        val both = ConnectionPolicy(listOf("usb", "lan"))
        val s = SessionManager(testIdentity(), ConnektConfig(transports = listOf(Transport.USB), advanced = AdvancedConfig(logger = silentLogger)), emptyList())
        s.start()
        try {
            fun reject(ack: HelloAckHeader, reason: String) {
                val bad = FaultyConnection(TransportKind.ADB)
                assertFalse(s.onConnectionEstablished(bad.transport, bad, ack))
                assertTrue(bad.isClosed)
                assertEquals(reason, s.connection.reason)
            }
            reject(reliableAckHeader(), "POLICY_MISMATCH")
            reject(policyAck(usbOnly), "USB_NOT_VERIFIED")
            assertEquals(listOf("lan"), s.connection.blocked)
            reject(policyAck(both, wired = true), "POLICY_MISMATCH")
            reject(reliableAckHeader().copy(caps = emptyList(), connectionError = "NO_COMMON_TRANSPORT"), "NO_COMMON_TRANSPORT")
            assertFalse(s.isConnected)
            val usb = FaultyConnection(TransportKind.ADB)
            assertTrue(s.onConnectionEstablished(usb.transport, usb, policyAck(usbOnly, wired = true)))
            assertEquals(listOf("lan"), s.connection.blocked)
            reject(policyAck(both, resumed = true, wired = true), "POLICY_MISMATCH")
            reject(reliableAckHeader(resumed = true), "POLICY_MISMATCH")
            assertFalse(s.connectSecondaryLan("ws://second/ws"))
            s.send("pc", "policy", "still here".toByteArray())
            assertEquals(1L, usb.nextReliableBusinessToHub().seq)
        } finally { s.stop() }
    }

    @Test
    fun policyChecksWireTypesRejectsUnknownNamesAndRequiresRealUsbBoolean() {
        val json = JSONObject(reliableAckFrame().headerAsString())
        json.getJSONArray("caps").put("connection_policy_v1")
        json.put("connection", JSONObject("""{"allow":["usb"]}""")).put("wired_usb", "true")
        fun parsed() = HelloAckHeader.fromJsonString(json.toString())
        assertFalse(parsed().wiredUsb)
        json.put("wired_usb", true)
        assertTrue(parsed().wiredUsb)
        assertEquals(ConnectionPolicy(listOf("usb")), parsed().connection)
        for (bad in listOf("""{"allow":["USB"]}""", """{"allow":[1]}""", """{"allow":["lan"],"prefer":null}""",
            """{"allow":["lan"],"other":true}""", """{"allow":[]}""")) {
            json.put("connection", JSONObject(bad))
            assertEquals("INVALID_CONNECTION_POLICY", parsed().connectionError)
        }
        json.put("connection", JSONObject.NULL)
        assertEquals("INVALID_CONNECTION_POLICY", parsed().connectionError)
        json.remove("connection")
        for (code in listOf("NO_COMMON_TRANSPORT", "PAIRING_REQUIRED", "TLS_REQUIRED")) {
            json.put("connection_error", code)
            assertEquals(code, parsed().connectionError)
        }
        json.put("connection_error", "unexpected text from a peer")
        assertEquals("INVALID_CONNECTION_POLICY", parsed().connectionError)
    }

    @Test
    fun policyNarrowedByHubBlocksNewAndPendingLanUntilAFreshSession() = runBlocking {
        val both = ConnectionPolicy(listOf("usb", "lan"), listOf("lan"))
        val usbOnly = ConnectionPolicy(listOf("usb"))
        val firstLan = FaultyConnection(TransportKind.LAN)
        val nextLan = FaultyConnection(TransportKind.LAN)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(firstLan); put(nextLan) }
        val config = ConnektConfig(
            transports = listOf(Transport.LAN, Transport.USB),
            advanced = AdvancedConfig(logger = silentLogger, maxReconnectDelayMs = 30),
        )
        val s = SessionManager(testIdentity(), config, listOf(ScriptedTransport(TransportKind.LAN, queue)))
        s.start()
        try {
            val initial = JSONObject(firstLan.pollToHub()!!.headerAsString())
            val usb = FaultyConnection(TransportKind.ADB)
            assertTrue(s.onConnectionEstablished(usb.transport, usb, policyAck(usbOnly, wired = true)))
            assertEquals(listOf("lan"), s.connection.blocked)
            // The LAN socket sent its HELLO before the Hub narrowed our policy.
            firstLan.pushFromHub(reliableAckFrame(resumed = true))
            withTimeout(2_000) { while (!firstLan.isClosed) delay(5) }
            assertEquals("POLICY_MISMATCH", s.connection.reason)
            s.replaceTransport(ScriptedTransport(TransportKind.LAN, LinkedBlockingQueue()))
            assertEquals("TRANSPORT_NOT_ALLOWED", s.connection.reason)
            assertEquals("adb", s.connection.active)
            assertFalse(s.connectSecondaryLan("ws://second/ws"))
            assertEquals(null, nextLan.pollToHub(650))
            s.removeTransport(TransportKind.ADB)
            val next = JSONObject(nextLan.pollToHub()!!.headerAsString())
            assertNotEquals(initial.getString("session_id"), next.getString("session_id"))
            assertTrue(s.connection.blocked.isEmpty())
        } finally { s.stop() }
    }

    @Test
    fun policyRestrictsManualRegistrationAndReconnectDuringGrace() = runBlocking {
        val policy = ConnectionPolicy(listOf("lan"))
        val first = FaultyConnection(TransportKind.LAN)
        val pending = LinkedBlockingQueue<FrameConnection>().apply { put(first) }
        val blocked = LinkedBlockingQueue<FrameConnection>().apply { put(FaultyConnection(TransportKind.ADB)) }
        val config = ConnektConfig(
            transports = listOf(Transport.LAN),
            advanced = AdvancedConfig(logger = silentLogger, sessionResumeTimeoutMs = 5_000),
        )
        val s = SessionManager(testIdentity(), config, listOf(ScriptedTransport(TransportKind.LAN, pending)))
        val ack = JSONObject(reliableAckFrame().headerAsString())
        ack.getJSONArray("caps").put("connection_policy_v1")
        ack.put("connection", JSONObject("""{"allow":["lan"],"prefer":[]}"""))
        s.start()
        try {
            val hello = JSONObject(first.pollToHub()!!.headerAsString())
            assertTrue(hello.getJSONArray("caps").toString().contains("connection_policy_v1"))
            assertEquals("lan", hello.getJSONObject("connection").getJSONArray("allow").getString(0))
            first.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString()))
            withTimeout(2_000) { s.connectionState.first { it is ConnectionState.Connected } }
            s.send("pc", "file", "only LAN".toByteArray())
            val sent = first.nextReliableBusinessToHub()
            first.close()
            withTimeout(2_000) { while (s.connection.status != "recovering") delay(5) }
            assertEquals("all_links_lost", s.connection.reason)
            s.replaceTransport(ScriptedTransport(TransportKind.ADB, blocked))
            val wrong = FaultyConnection(TransportKind.ADB)
            assertFalse(s.onConnectionEstablished(wrong.transport, wrong, policyAck(policy, true, true)))
            assertEquals("recovering", s.connection.status)
            val second = FaultyConnection(TransportKind.LAN)
            pending.put(second)
            val next = JSONObject(second.pollToHub()!!.headerAsString())
            assertEquals(hello.getString("session_id"), next.getString("session_id"))
            second.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ack.put("resumed", true).toString()))
            assertEquals(sent.seq, second.nextReliableBusinessToHub().seq)
            assertEquals("resumed", s.connection.reason)
            assertEquals(1, blocked.size)
            assertEquals(listOf("usb"), s.connection.blocked)
        } finally { s.stop() }
    }

    private inner class LanPair(stallMs: Long = 10_000, graceMs: Long = 10_000) {
        val a = FaultyConnection(TransportKind.LAN, url = "ws://first/ws")
        val primaryQueue = LinkedBlockingQueue<FrameConnection>().apply { put(a) }
        val secondaryQueue = LinkedBlockingQueue<FrameConnection>()
        val backup = ScriptedTransport(TransportKind.LAN, secondaryQueue)
        val url = "ws://second/ws"
        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                lan = LanConfig(url = "ws://first/ws"),
                pairing = PairingConfig(mode = PairingMode.OPTIONAL),
                advanced = AdvancedConfig(
                    maxReconnectDelayMs = 100,
                    ackStallTimeoutMs = stallMs,
                    sessionResumeTimeoutMs = graceMs,
                    logger = silentLogger,
                ),
            ),
            listOf(ScriptedTransport(TransportKind.LAN, primaryQueue)),
        )
        lateinit var sessionId: String

        suspend fun start(ack: Frame = parallelAck(false)) {
            session.start()
            val hello = JSONObject(a.pollToHub()!!.headerAsString())
            assertTrue(hello.getJSONArray("caps").toString().contains("parallel_links_v1"))
            assertFalse(hello.has("path_id"))
            assertFalse(hello.has("join_hub_id"))
            sessionId = hello.getString("session_id")
            a.pushFromHub(ack)
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
        }

        suspend fun join(ack: Frame = parallelAck(true), rejected: Boolean = false): FaultyConnection {
            val b = FaultyConnection(TransportKind.LAN)
            assertTrue(session.connectSecondaryLan(url, backup))
            secondaryQueue.put(b)
            val hello = JSONObject(b.pollToHub()!!.headerAsString())
            assertEquals("secondary", hello.getString("path_id"))
            assertEquals("hub-1", hello.getString("join_hub_id"))
            assertEquals(sessionId, hello.getString("session_id"))
            b.pushFromHub(ack)
            withTimeout(2_000) {
                if (rejected) while (!b.isClosed) delay(5)
                else while (!session.isSecondaryLanConnected()) delay(5)
            }
            assertEquals(!rejected, session.isSecondaryLanConnected())
            return b
        }
    }

    @Test
    fun secondLanIsBoundedKeepsOnePeerAndReplaysOnlyOnPrimaryLoss() = runBlocking {
        val pair = LanPair()
        val s = pair.session
        try {
            assertFalse(s.connectSecondaryLan(pair.url, pair.backup))
            pair.start()
            assertFalse(s.connectSecondaryLan("ws://FIRST:80/ws", pair.backup))
            assertFalse(s.connectSecondaryLan("https://not-websocket/ws", pair.backup))
            s.send("pc", "test", "first".toByteArray())
            assertEquals(1L, pair.a.nextReliableBusinessToHub().seq)
            val b = pair.join()
            assertTrue(s.connectSecondaryLan(" ws://SECOND:80/ws ", pair.backup))
            assertFalse(s.connectSecondaryLan("ws://third/ws", pair.backup))
            assertEquals(ConnectionState.Connected(TransportKind.LAN, listOf(TransportKind.LAN)),
                s.connectionState.value)
            s.disconnectSecondaryLan()
            assertTrue(b.isClosed)
            assertFalse(pair.a.isClosed)
            assertFalse(s.isSecondaryLanConnected())
            s.send("pc", "test", "second".toByteArray())
            assertEquals(2L, pair.a.nextReliableBusinessToHub().seq)
            val b2 = pair.join()
            s.send("pc", "test", "third".toByteArray())
            assertEquals(3L, pair.a.nextReliableBusinessToHub().seq)
            assertTrue(b2.outbound.none { it.hasSeq })
            pair.a.close()
            assertEquals(listOf(1L, 2L, 3L), List(3) { b2.nextReliableBusinessToHub().seq })
            assertTrue(s.isConnected)

            // A returning path is the new standby, even though it is the default slot.
            val replacement = FaultyConnection(TransportKind.LAN)
            pair.primaryQueue.put(replacement)
            val hello = JSONObject(replacement.pollToHub()!!.headerAsString())
            assertFalse(hello.has("path_id"))
            assertEquals(pair.sessionId, hello.getString("session_id"))
            replacement.pushFromHub(parallelAck(true, cursor = 3))
            replacement.pushFromHub(Frame(FrameType.PING))
            assertEquals(FrameType.PONG, replacement.pollToHub()!!.type)
            s.send("pc", "test", "fourth".toByteArray())
            assertEquals(4L, b2.nextReliableBusinessToHub().seq)
            s.disconnectSecondaryLan()
            assertEquals(4L, replacement.nextReliableBusinessToHub().seq)
            assertTrue(s.isConnected)
        } finally { s.stop() }
    }

    @Test
    fun connectLanIgnoresLiveOrReservedUrlsBeforeReplacingTheOriginalTransport() = runBlocking {
        val pair = LanPair()
        val s = pair.session
        val links = TransportController({ 500 }, s::replaceTransport, s::removeTransport)
        try {
            pair.start()
            links.connectLan(" ws://FIRST:80/./ws ")
            assertFalse(pair.a.isClosed)
            assertTrue(s.connectSecondaryLan(pair.url, pair.backup))
            links.connectLan("ws://SECOND:80/ws")
            assertFalse(pair.a.isClosed)
            val b = pair.join()
            links.connectLan(pair.url)
            links.connectLan("ws://first/ws")
            assertFalse(pair.a.isClosed)
            assertFalse(b.isClosed)
            s.send("pc", "test", "still-primary".toByteArray())
            assertEquals(1L, pair.a.nextReliableBusinessToHub().seq)
            assertTrue(b.outbound.none { it.hasSeq })

            // A custom transport still replaces the original even if its kind is LAN.
            val replacement = FaultyConnection(TransportKind.LAN)
            links.register(ScriptedTransport(TransportKind.LAN, LinkedBlockingQueue<FrameConnection>().apply {
                put(replacement)
            }))
            assertTrue(pair.a.isClosed)
            assertEquals(1L, b.nextReliableBusinessToHub().seq)
            assertEquals(FrameType.HELLO, replacement.pollToHub()!!.type)
            replacement.pushFromHub(parallelAck(true))
            replacement.pushFromHub(Frame(FrameType.PING))
            assertEquals(FrameType.PONG, replacement.pollToHub()!!.type)
            s.disconnectSecondaryLan()
            // A custom stream has no URL. The original configured URL is now free.
            assertTrue(s.connectSecondaryLan("ws://first/ws", pair.backup))
        } finally { s.stop() }
    }

    @Test
    fun usbReturnKeepsHotStandbyLanAndSwitchesActiveTrafficBackToUsb() = runBlocking {
        val usbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val s = SessionManager(
            testIdentity(),
            ConnektConfig(advanced = AdvancedConfig(maxReconnectDelayMs = 100, logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.ADB, usbQueue)),
            autoLanTransportFactory = { ScriptedTransport(TransportKind.LAN, lanQueue) },
        )
        try {
            s.start()
            val usb1 = FaultyConnection(TransportKind.ADB)
            usbQueue.put(usb1)
            assertEquals(FrameType.HELLO, usb1.pollToHub()!!.type)
            usb1.pushFromHub(parallelAck(false))
            val lan = FaultyConnection(TransportKind.LAN)
            lanQueue.put(lan)
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            lan.pushFromHub(parallelAck(true))
            withTimeout(2_000) {
                s.connectionState.first {
                    it is ConnectionState.Connected && it.allTransports.size == 2
                }
            }
            usb1.close()
            withTimeout(2_000) {
                s.connectionState.first { it == ConnectionState.Connected(TransportKind.LAN, listOf(TransportKind.LAN)) }
            }
            val usb2 = FaultyConnection(TransportKind.ADB)
            usbQueue.put(usb2)
            assertEquals(FrameType.HELLO, usb2.pollToHub()!!.type)
            usb2.pushFromHub(parallelAck(true))
            withTimeout(2_000) {
                s.connectionState.first {
                    it is ConnectionState.Connected && it.activeTransport == TransportKind.ADB && TransportKind.LAN in it.allTransports
                }
            }
            assertFalse(lan.isClosed)
            s.send("pc", "test", "back-on-usb".toByteArray())
            assertEquals(1L, usb2.nextReliableBusinessToHub().seq)
        } finally { s.stop() }
    }

    @Test
    fun unrelatedOrUnnegotiatedLanNeverTakesOverEitherSlotOrAcknowledgesData() = runBlocking {
        val unsupported = LanPair()
        try {
            unsupported.start(reliableAckFrame())
            assertFalse(unsupported.session.connectSecondaryLan(unsupported.url, unsupported.backup))
        } finally { unsupported.session.stop() }

        val pair = LanPair()
        val s = pair.session
        try {
            pair.start()
            s.send("pc", "test", "pending".toByteArray())
            assertEquals(1L, pair.a.nextReliableBusinessToHub().seq)
            for (ack in listOf(
                parallelAck(true, "different", 1), parallelAck(false, cursor = 1),
                reliableAckFrame(1, resumed = true), legacyAckFrame(),
            )) {
                pair.join(ack, rejected = true)
                assertFalse(pair.a.isClosed)
                s.disconnectSecondaryLan()
            }
            val b = pair.join()
            pair.a.close()
            assertEquals(1L, b.nextReliableBusinessToHub().seq)
            // A fresh/default HELLO must not reset an already-promoted secondary.
            for (ack in listOf(parallelAck(false, cursor = 1), parallelAck(true, "different", 1))) {
                val other = FaultyConnection(TransportKind.LAN)
                assertFalse(s.onConnectionEstablished(TransportKind.LAN, other,
                    HelloAckHeader.fromJsonString(ack.headerAsString())))
                assertTrue(other.isClosed)
                assertFalse(b.isClosed)
            }
            s.send("pc", "test", "safe".toByteArray())
            assertEquals(2L, b.nextReliableBusinessToHub().seq)
        } finally { s.stop() }
    }

    @Test
    fun cancellingAnUnfinishedJoinDoesNotCloseItsReplacementOrLoseThePendingRequest() = runBlocking {
        val pair = LanPair()
        val s = pair.session
        try {
            pair.start()
            val request = async(Dispatchers.IO) { s.request("pc", "cmd", "ping".toByteArray(), 5_000) }
            val sent = pair.a.nextReliableBusinessToHub()
            val delayed = FaultyConnection(TransportKind.LAN)
            pair.secondaryQueue.put(delayed)
            assertTrue(s.connectSecondaryLan(pair.url, pair.backup))
            assertEquals(FrameType.HELLO, delayed.pollToHub()!!.type)
            assertFalse(s.isSecondaryLanConnected())
            assertFalse(s.connectSecondaryLan("ws://different/ws", pair.backup))
            s.disconnectSecondaryLan()
            val replacement = pair.join()
            delayed.pushFromHub(parallelAck(true, cursor = sent.seq))
            withTimeout(2_000) { while (!delayed.isClosed) delay(5) }
            assertTrue(s.isSecondaryLanConnected())
            pair.a.close()
            val replay = replacement.nextReliableBusinessToHub()
            assertEquals(sent.seq, replay.seq)
            assertEquals(sent.reqId, replay.reqId)
            val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "cmd").toJsonString()
            replacement.pushFromHub(
                Frame.withJsonHeader(FrameType.RESP, route, "ok".toByteArray(), reqId = sent.reqId).withSeq(1),
            )
            assertEquals("ok", request.await().text)
        } finally { s.stop() }
    }

    @Test
    fun ackStallCanFailOverBetweenLanSocketsAndOnlyLastLossExpiresSession() = runBlocking {
        val pair = LanPair(stallMs = 150, graceMs = 150)
        val s = pair.session
        try {
            pair.start()
            val generation = s.fileGeneration
            val b = pair.join()
            s.send("pc", "test", "no-ack".toByteArray())
            assertEquals(1L, pair.a.nextReliableBusinessToHub().seq)
            assertEquals(1L, b.nextReliableBusinessToHub().seq)
            b.pushFromHub(Frame.ack(1L))
            assertTrue(pair.a.isClosed)
            delay(250)
            assertTrue(s.isConnected)
            assertEquals(generation, s.fileGeneration)
            b.close()
            withTimeout(2_000) { while (s.fileGeneration == generation) delay(10) }
            assertFalse(s.isConnected)
            assertFalse(s.connectSecondaryLan(pair.url, pair.backup))
            val oldCandidate = FaultyConnection(TransportKind.LAN)
            pair.secondaryQueue.put(oldCandidate)
            assertEquals(null, oldCandidate.pollToHub(600))
        } finally { s.stop() }
    }

    @Test
    fun usbAheadOfTwoLanPathsThenOldestSurvivorTakesOver() = runBlocking {
        val pair = LanPair()
        val s = pair.session
        try {
            pair.start()
            val usb = FaultyConnection(TransportKind.ADB)
            assertTrue(s.onConnectionEstablished(TransportKind.ADB, usb,
                HelloAckHeader.fromJsonString(parallelAck(true).headerAsString())))
            val b = pair.join()
            assertEquals(ConnectionState.Connected(TransportKind.ADB, listOf(TransportKind.ADB, TransportKind.LAN)),
                s.connectionState.value)
            s.send("pc", "test", "usb".toByteArray())
            assertEquals(1L, usb.nextReliableBusinessToHub().seq)
            s.removeTransport(TransportKind.ADB)
            assertEquals(1L, pair.a.nextReliableBusinessToHub().seq)
            assertTrue(b.outbound.none { it.hasSeq })
            s.removeTransport(TransportKind.LAN)
            assertTrue(pair.a.isClosed && b.isClosed)
            assertFalse(s.isConnected)
            assertFalse(s.isSecondaryLanConnected())
        } finally { s.stop() }
    }

    @Test
    fun helloRejectsOtherGroupsBeforeSavingLanHintsAndKeepsDefaultWireFormat() = runBlocking {
        for (appId in listOf("", "com.example.a")) {
            val lan = FaultyConnection(TransportKind.LAN)
            val queue = LinkedBlockingQueue<FrameConnection>().apply { put(lan) }
            val store = LanEndpointStore(persist = false, appId = appId)
            val session = SessionManager(
                testIdentity(),
                ConnektConfig(appId = " $appId ", advanced = AdvancedConfig(logger = silentLogger)),
                listOf(ScriptedTransport(TransportKind.LAN, queue)),
                lanEndpointStore = store,
            )
            session.start()
            try {
                val hello = JSONObject(lan.pollToHub()!!.headerAsString())
                assertEquals(appId.isNotEmpty(), hello.has("app_id"))
                assertEquals(appId, hello.optString("app_id"))
                val wrong = JSONObject(reliableAckFrame().headerAsString())
                    .put("lan_urls", org.json.JSONArray().put("ws://other/ws"))
                if (appId.isEmpty()) wrong.put("app_id", "com.example.a")
                lan.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, wrong.toString()))
                withTimeout(2_000L) { while (!lan.isClosed) delay(10) }
                assertFalse(session.isConnected)
                assertTrue(store.load().isEmpty())
            } finally {
                session.stop()
            }
        }
    }

    @Test
    fun wrongAppIdCannotReplaceActiveWifiEvenWithHigherPriorityUsbAndSameHubId() = runBlocking {
        val lan = FaultyConnection(TransportKind.LAN)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(lan) }
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val session = SessionManager(
            testIdentity(),
            ConnektConfig(appId = "com.example.a", advanced = AdvancedConfig(logger = silentLogger)),
            listOf(
                ScriptedTransport(TransportKind.LAN, queue),
                ScriptedTransport(TransportKind.ADB, adbQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            val ack = JSONObject(reliableAckFrame().headerAsString()).put("app_id", "com.example.a")
            lan.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString()))
            withTimeout(2_000L) { while (!session.isConnected) delay(10) }
            for (kind in listOf(TransportKind.ADB, TransportKind.LAN)) {
                val other = FaultyConnection(kind)
                assertFalse(
                    session.onConnectionEstablished(
                        kind, other, reliableAckHeader(resumed = true).copy(appId = "com.example.b"),
                    ),
                )
                assertTrue(other.isClosed)
                assertFalse(lan.isClosed)
            }
            session.send("pc", "sample", "original".toByteArray())
            assertEquals("original", String(lan.nextReliableBusinessToHub().payload))

            val usb = FaultyConnection(TransportKind.ADB)
            adbQueue.put(usb)
            val usbHello = JSONObject(usb.pollToHub()!!.headerAsString())
            assertEquals("com.example.a", usbHello.getString("app_id"))
            ack.put("resumed", true).put("last_rx_seq", 1L)
            usb.pushFromHub(Frame.withJsonHeader(FrameType.HELLO_ACK, ack.toString()))
            withTimeout(2_000L) {
                session.connectionState.first {
                    it is ConnectionState.Connected && it.activeTransport == TransportKind.ADB &&
                        it.allTransports.contains(TransportKind.LAN)
                }
            }
            session.send("pc", "sample", "replay".toByteArray())
            assertEquals(2L, usb.nextReliableBusinessToHub().seq)
            usb.close()
            val replay = lan.nextReliableBusinessToHub()
            assertEquals(2L, replay.seq)
            assertEquals("replay", String(replay.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun wrongPeerCannotAcknowledgeOrTakeOverAnExistingSession() = runBlocking {
        assertRejectedResumePreservesTraffic(
            reliableAckHeader(lastRxSeq = 1, resumed = true).copy(acceptedPeerId = "another-device/app"),
        )
    }

    @Test
    fun differentHubCannotClaimToResumeAnExistingSession() = runBlocking {
        assertRejectedResumePreservesTraffic(
            reliableAckHeader(lastRxSeq = 1, resumed = true, hubId = "hub-2"),
        )
    }

    private suspend fun assertRejectedResumePreservesTraffic(invalidAck: HelloAckHeader) {
        val lan = FaultyConnection(TransportKind.LAN)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(lan) }
        val session = SessionManager(
            testIdentity(),
            ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.LAN, queue)),
        )
        fun rejectUsb() {
            val usb = FaultyConnection(TransportKind.ADB)
            assertFalse(session.onConnectionEstablished(TransportKind.ADB, usb, invalidAck))
            assertTrue(usb.isClosed)
        }
        session.start()
        try {
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            lan.pushFromHub(reliableAckFrame())
            withTimeout(2_000L) { session.connectionState.first { it is ConnectionState.Connected } }
            session.send("pc", "sample", "before".toByteArray())
            assertEquals(1L, lan.nextReliableBusinessToHub().seq)

            rejectUsb()
            assertFalse(lan.isClosed)
            session.send("pc", "sample", "after".toByteArray())
            assertEquals(2L, lan.nextReliableBusinessToHub().seq)
            lan.close()
            withTimeout(2_000L) { session.connectionState.first { it !is ConnectionState.Connected } }
            rejectUsb()
            assertFalse(session.isConnected)

            // A rejected last_rx_seq=1 must not discard the original unacknowledged message.
            val valid = FaultyConnection(TransportKind.ADB)
            assertTrue(session.onConnectionEstablished(TransportKind.ADB, valid, reliableAckHeader(resumed = true)))
            val replay = List(2) { valid.nextReliableBusinessToHub() }
            assertEquals(listOf(1L, 2L), replay.map { it.seq })
            assertEquals(listOf("before", "after"), replay.map { String(it.payload) })
        } finally {
            session.stop()
        }
    }

    @Test
    fun delayedUsbHelloAckFromBeforeHubRestartCannotReplaceFreshSession() = runBlocking {
        val lan = FaultyConnection(TransportKind.LAN)
        val wifiQueue = LinkedBlockingQueue<FrameConnection>().apply { put(lan) }
        val usbQueue = LinkedBlockingQueue<FrameConnection>()
        val session = SessionManager(
            testIdentity(),
            ConnektConfig(advanced = AdvancedConfig(handshakeTimeoutMs = 10_000L, logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.LAN, wifiQueue), ScriptedTransport(TransportKind.ADB, usbQueue)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            lan.pushFromHub(reliableAckFrame())
            withTimeout(2_000L) { session.connectionState.first { it is ConnectionState.Connected } }
            val delayedUsb = FaultyConnection(TransportKind.ADB)
            usbQueue.put(delayedUsb)
            val oldHello = JSONObject(delayedUsb.pollToHub()!!.headerAsString())

            lan.close()
            withTimeout(2_000L) { session.connectionState.first { it !is ConnectionState.Connected } }
            val freshLan = FaultyConnection(TransportKind.LAN)
            wifiQueue.put(freshLan)
            val newHello = JSONObject(freshLan.pollToHub()!!.headerAsString())
            assertEquals(oldHello.getString("session_id"), newHello.getString("session_id"))
            freshLan.pushFromHub(reliableAckFrame(hubId = "hub-2"))
            withTimeout(2_000L) { session.connectionState.first { it is ConnectionState.Connected } }
            delayedUsb.pushFromHub(reliableAckFrame(hubId = "hub-1"))
            withTimeout(2_000L) { while (!delayedUsb.isClosed && !freshLan.isClosed) delay(5) }
            assertTrue(delayedUsb.isClosed)
            assertFalse(freshLan.isClosed)
            session.send("pc", "sample", "current".toByteArray())
            assertEquals("current", String(freshLan.nextReliableBusinessToHub().payload))
        } finally {
            session.stop()
        }
    }

    // -------------------------------------------------------------------------
    // Issue 02 (Android): Same-kind primary replacement & replay
    // -------------------------------------------------------------------------

    @Test
    fun sameKindAdbReplacementWhileOldLinkStillActiveReplaysUnackedBeforeNewFrames() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val oldAdb = FaultyConnection(TransportKind.ADB, blackholeAfterSeq = 0)
        adbQueue.put(oldAdb)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(ScriptedTransport(TransportKind.ADB, adbQueue)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, oldAdb.pollToHub()!!.type)
            oldAdb.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            // Send seq=1 which is silently blackholed on oldAdb.
            session.send("pc", "sample", "first".toByteArray())
            withTimeout(2_000L) {
                while (oldAdb.blackholedCount == 0) delay(10)
            }

            // Replace ADB with a brand-new ADB connection BEFORE oldAdb has been removed.
            val newAdb = FaultyConnection(TransportKind.ADB)
            assertTrue(
                session.onConnectionEstablished(
                    TransportKind.ADB,
                    newAdb,
                    reliableAckHeader(lastRxSeq = 0L, resumed = true),
                ),
            )
            assertTrue("old ADB connection must be closed on replacement", oldAdb.isClosed)

            // Wait briefly for oldAdb's read loop to exit and run onConnectionLost(oldAdb);
            // it must NOT remove newAdb.
            delay(80)
            assertTrue("delayed close of oldAdb must not evict newAdb", session.isConnected)

            // Send seq=2; newAdb MUST replay seq=1 ("first") BEFORE delivering seq=2 ("second").
            session.send("pc", "sample", "second".toByteArray())
            val firstDelivered = newAdb.nextReliableBusinessToHub()
            val secondDelivered = newAdb.nextReliableBusinessToHub()

            assertEquals("first unacked frame must be replayed on same-kind replacement", 1L, firstDelivered.seq)
            assertEquals("first", String(firstDelivered.payload))
            assertEquals(2L, secondDelivered.seq)
            assertEquals("second", String(secondDelivered.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun sameKindLanReplaceTransportAtRuntimePreservesGraceAndReplaysUnackedFrames() = runBlocking {
        val lanQueue1 = LinkedBlockingQueue<FrameConnection>()
        val lan1 = FaultyConnection(TransportKind.LAN, blackholeAfterSeq = 0)
        lanQueue1.put(lan1)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(ScriptedTransport(TransportKind.LAN, lanQueue1)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, lan1.pollToHub()!!.type)
            lan1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            // Send seq=1 which is blackholed on lan1.
            session.send("pc", "sample", "lan-first".toByteArray())
            withTimeout(2_000L) {
                while (lan1.blackholedCount == 0) delay(10)
            }

            // Swap LAN transport at runtime (e.g., user calls connectLan with updated endpoint).
            val lanQueue2 = LinkedBlockingQueue<FrameConnection>()
            val lan2 = FaultyConnection(TransportKind.LAN)
            lanQueue2.put(lan2)
            session.replaceTransport(ScriptedTransport(TransportKind.LAN, lanQueue2))

            assertEquals(FrameType.HELLO, lan2.pollToHub()!!.type)
            lan2.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            session.send("pc", "sample", "lan-second".toByteArray())
            val firstDelivered = lan2.nextReliableBusinessToHub()
            val secondDelivered = lan2.nextReliableBusinessToHub()

            assertEquals(1L, firstDelivered.seq)
            assertEquals("lan-first", String(firstDelivered.payload))
            assertEquals(2L, secondDelivered.seq)
            assertEquals("lan-second", String(secondDelivered.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun standbyLanReplacementWhileAdbRemainsPrimaryDoesNotSpuriouslyReplayOnAdb() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adb = FaultyConnection(TransportKind.ADB)
        val lan1 = FaultyConnection(TransportKind.LAN)
        adbQueue.put(adb)
        lanQueue.put(lan1)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb.pollToHub()!!.type)
            adb.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            assertEquals(FrameType.HELLO, lan1.pollToHub()!!.type)
            lan1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))
            withTimeout(2_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(10)
                }
            }

            // Deliver seq=1 on ADB (unacked).
            session.send("pc", "sample", "stay-primary".toByteArray())
            val initial = adb.nextReliableBusinessToHub()
            assertEquals(1L, initial.seq)

            // Replace ONLY the standby LAN link while ADB remains primary.
            val lan2 = FaultyConnection(TransportKind.LAN)
            assertTrue(
                session.onConnectionEstablished(
                    TransportKind.LAN,
                    lan2,
                    reliableAckHeader(lastRxSeq = 0L, resumed = true),
                ),
            )
            assertTrue(lan1.isClosed)

            // Send seq=2; ADB should send seq=2 directly without replaying seq=1.
            session.send("pc", "sample", "next-on-adb".toByteArray())
            val next = adb.nextReliableBusinessToHub()
            assertEquals(2L, next.seq)
            assertEquals("next-on-adb", String(next.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun dualLinkStartupRaceWhereResumedTrueArrivesBeforeResumedFalseKeepsBothLinksAlive() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val lan = FaultyConnection(TransportKind.LAN)
        val adb = FaultyConnection(TransportKind.ADB)
        lanQueue.put(lan)
        adbQueue.put(adb)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb.pollToHub()!!.type)
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)

            // Deliver LAN's resumed=true FIRST, then ADB's resumed=false (reverse scheduling order).
            lan.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }
            adb.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))

            withTimeout(2_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(10)
                }
            }
            val st = session.connectionState.value as ConnectionState.Connected
            assertEquals(TransportKind.ADB, st.activeTransport)
            assertEquals(2, st.allTransports.size)
        } finally {
            session.stop()
        }
    }

    @Test
    fun dualLinkStartupRaceAfterTrafficFlowDoesNotResetSessionOrCloseLan() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val lan = FaultyConnection(TransportKind.LAN)
        val adb = FaultyConnection(TransportKind.ADB)
        lanQueue.put(lan)
        adbQueue.put(adb)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        val receivedInbound = CopyOnWriteArrayList<String>()
        session.onMessage("ev") { receivedInbound.add(it.text) }
        session.start()
        try {
            // Both ADB and LAN start performHandshake concurrently while hasConnectedOnce == false.
            assertEquals(FrameType.HELLO, adb.pollToHub()!!.type)
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)

            // LAN receives resumed=true FIRST and immediately exchanges outbound & inbound seq=1 + in-flight RPC.
            lan.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            session.send("pc", "sample", "early-out".toByteArray())
            val out1 = lan.nextReliableBusinessToHub()
            assertEquals(1L, out1.seq)
            lan.pushFromHub(Frame.ack(1L))

            val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "ev").toJsonString()
            lan.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "early-in".toByteArray()).withSeq(1L))
            withTimeout(2_000L) {
                while (receivedInbound.size < 1) delay(10)
            }

            val inFlightRpc = async(Dispatchers.IO) {
                session.request("pc", "cmd", "rpc-1".toByteArray(), timeoutMs = 3_000L)
            }
            val rpcReq = lan.nextReliableBusinessToHub()
            assertEquals(FrameType.REQ, rpcReq.type)
            assertEquals(2L, rpcReq.seq)

            // NOW ADB's initial HELLO_ACK(resumed=false) arrives for the SAME Hub session!
            adb.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (true) {
                    val st = session.connectionState.value
                    if (st is ConnectionState.Connected && st.allTransports.size == 2) break
                    delay(10)
                }
            }
            assertFalse("healthy standby LAN must stay open", lan.isClosed)

            // Active RPC must NOT have been failed; replying over ADB (with seq=2) delivers cleanly!
            val respHdr = RouteHeader(src = "pc", dst = "devReg/app", ch = "cmd").toJsonString()
            adb.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.RESP,
                    respHdr,
                    "rpc-ok".toByteArray(),
                    reqId = rpcReq.reqId,
                ).withSeq(2L),
            )
            assertEquals("rpc-ok", withTimeout(2_000L) { inFlightRpc.await().text })

            // Inbound seq=3 and outbound seq=3 must continue seamlessly (not reset to 1!).
            adb.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "next-in".toByteArray()).withSeq(3L))
            withTimeout(2_000L) {
                while (receivedInbound.size < 2) delay(10)
            }
            assertEquals(listOf("early-in", "next-in"), receivedInbound.toList())

            // Unacked seq=2 (rpcReq) is replayed on promotion to ADB, then next new frame gets seq=3.
            session.send("pc", "sample", "after-adb".toByteArray())
            val firstOnAdb = adb.nextReliableBusinessToHub()
            assertEquals(2L, firstOnAdb.seq)
            val secondOnAdb = adb.nextReliableBusinessToHub()
            assertEquals(3L, secondOnAdb.seq)
            assertEquals("after-adb", String(secondOnAdb.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun requestsCancelledOrExpiredDuringAnOutageDoNotAffectTheSurvivingCall() = runBlocking {
        val usb = FaultyConnection(TransportKind.ADB)
        val wifi = FaultyConnection(TransportKind.LAN)
        val wifiQueue = LinkedBlockingQueue<FrameConnection>()
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(
                ScriptedTransport(TransportKind.ADB, LinkedBlockingQueue<FrameConnection>().apply { put(usb) }),
                ScriptedTransport(TransportKind.LAN, wifiQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, usb.pollToHub()?.type)
            usb.pushFromHub(reliableAckFrame())
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            fun call(text: String) = async(start = CoroutineStart.UNDISPATCHED) {
                session.request("peer-b", "echo", text.toByteArray())
            }
            val cancelled = call("cancel me")
            val first = usb.nextReliableBusinessToHub()
            val waiting = call("keep me")
            val second = usb.nextReliableBusinessToHub()
            assertNotEquals(first.reqId, second.reqId)

            // Run the observer inline, before the transport loop can continue after publishing the state.
            val posted = async(Dispatchers.Unconfined, start = CoroutineStart.UNDISPATCHED) {
                session.connectionState.first { it !is ConnectionState.Connected }
                session.post("peer-b", "echo", "during outage".toByteArray())
            }
            usb.close()
            assertTrue(withTimeout(2_000) { posted.await() })
            cancelled.cancel()
            cancelled.join()
            assertTrue(cancelled.isCancelled)
            val queued = call("never send")
            queued.cancel()
            queued.join()
            assertTrue(queued.isCancelled)
            val timeout = runCatching {
                session.request("peer-b", "echo", "expired".toByteArray(), timeoutMs = 80)
            }.exceptionOrNull()
            assertEquals(ErrorCode.TIMEOUT, (timeout as? ConnektException)?.code)

            // The Hub received both USB requests. Neither unsent call may appear on Wi-Fi.
            wifiQueue.put(wifi)
            assertEquals(FrameType.HELLO, wifi.pollToHub()?.type)
            wifi.pushFromHub(reliableAckFrame(lastRxSeq = second.seq, resumed = true))
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            session.send("peer-b", "echo", "barrier".toByteArray())
            val duringOutage = wifi.nextReliableBusinessToHub()
            assertEquals("during outage", String(duringOutage.payload))
            assertEquals(second.seq + 1, duringOutage.seq)
            val barrier = wifi.nextReliableBusinessToHub()
            assertEquals(FrameType.DATA, barrier.type)
            assertEquals(second.seq + 2, barrier.seq)
            assertEquals("barrier", String(barrier.payload))

            val late = Frame(FrameType.RESP, reqId = first.reqId, payload = "late".toByteArray()).withSeq(1)
            wifi.pushFromHub(late)
            wifi.pushFromHub(late)
            wifi.pushFromHub(Frame(FrameType.RESP, reqId = second.reqId, payload = "ok".toByteArray()).withSeq(2))
            assertEquals("ok", withTimeout(2_000) { waiting.await().text })
        } finally {
            session.stop()
        }
    }

    @Test
    fun stopDuringGraceAndImmediateRestartDiscardOldWritesAndRequests() = runBlocking {
        val old = FaultyConnection(TransportKind.ADB)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(old) }
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.ADB, queue)),
        )
        session.start()
        try {
            val oldHello = JSONObject(checkNotNull(old.pollToHub()).headerAsString())
            old.pushFromHub(reliableAckFrame())
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            val stream = session.openStream(Target.PC, "file")
            assertEquals(FrameType.STREAM_OPEN, old.nextReliableBusinessToHub().type)
            val request = async(start = CoroutineStart.UNDISPATCHED) {
                runCatching { session.request(Target.PC, "echo", "old".toByteArray()) }.exceptionOrNull()
            }
            val oldCall = old.nextReliableBusinessToHub()
            assertEquals(FrameType.REQ, oldCall.type)
            old.close()
            withTimeout(2_000) { session.connectionState.first { it !is ConnectionState.Connected } }
            val write = async(start = CoroutineStart.UNDISPATCHED) {
                runCatching { stream.write("unfinished") }.exceptionOrNull()
            }
            assertFalse(write.isCompleted)
            session.stop()
            session.start()
            val fresh = FaultyConnection(TransportKind.ADB)
            queue.put(fresh)
            val newHello = JSONObject(checkNotNull(fresh.pollToHub()).headerAsString())
            assertNotEquals(oldHello.getString("session_id"), newHello.getString("session_id"))
            fresh.pushFromHub(reliableAckFrame())
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            for (operation in listOf(request, write)) {
                val error = withTimeout(2_000) { operation.await() } as? ConnektException
                assertEquals(ErrorCode.PEER_OFFLINE, error?.code)
            }
            assertTrue(stream.isClosed)
            assertEquals(0, session.activeStreamCount)
            val current = async(start = CoroutineStart.UNDISPATCHED) {
                session.request(Target.PC, "echo", "new".toByteArray())
            }
            val call = fresh.nextReliableBusinessToHub()
            assertEquals(FrameType.REQ, call.type)
            assertEquals(1L, call.seq)
            assertEquals("new", String(call.payload))
            fresh.pushFromHub(Frame(FrameType.RESP, reqId = oldCall.reqId, payload = "late".toByteArray()).withSeq(1))
            fresh.pushFromHub(Frame(FrameType.RESP, reqId = call.reqId, payload = "ok".toByteArray()).withSeq(2))
            assertEquals("ok", withTimeout(2_000) { current.await().text })
        } finally {
            session.stop()
        }
    }

    @Test
    fun hubRestartDuringGraceDrainsStaleQueuedFramesAndDoesNotKillNewHub2Calls() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adb1 = FaultyConnection(TransportKind.ADB)
        adbQueue.put(adb1)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb1.pollToHub()!!.type)
            adb1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            // Open a Hub #1 stream and drop adb1 so SessionManager parks in grace window.
            val oldStream = session.openStream(Target.PC, "files")
            assertEquals(FrameType.STREAM_OPEN, adb1.nextReliableBusinessToHub().type)
            adb1.close()
            withTimeout(2_000L) {
                while (session.connectionState.value is ConnectionState.Connected) delay(10)
            }
            delay(40)

            // Queue stale Hub #1 DATA, RPC, and STREAM_CHUNK while parked in grace window.
            val staleSend = async(Dispatchers.IO) {
                runCatching { session.send("pc", "stale", "stale-data".toByteArray()) }
            }
            val staleRpc = async(Dispatchers.IO) {
                runCatching { session.request("pc", "stale_rpc", "stale-req".toByteArray(), timeoutMs = 4_000L) }
            }
            val staleStreamWrite = async(Dispatchers.IO) {
                runCatching { oldStream.write("stale-chunk") }
            }
            delay(50)

            // React immediately when Hub #2 publishes Connected by firing a fresh Hub #2 RPC!
            val hub2RpcStarted = CompletableDeferred<Unit>()
            val hub2Rpc = async(Dispatchers.IO) {
                session.connectionState.first { it is ConnectionState.Connected }
                hub2RpcStarted.complete(Unit)
                session.request("pc", "fresh", "hello-hub2".toByteArray(), timeoutMs = 4_000L)
            }

            // Reconnect to restarted Hub #2 (`resumed = false`).
            val lan2 = FaultyConnection(TransportKind.LAN)
            lanQueue.put(lan2)
            assertEquals(FrameType.HELLO, lan2.pollToHub()!!.type)
            lan2.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))

            // All stale Hub #1 queued calls must fail with PEER_OFFLINE.
            val staleSendErr = withTimeout(2_000L) { staleSend.await() }.exceptionOrNull() as? ConnektException
            val staleRpcErr = withTimeout(2_000L) { staleRpc.await() }.exceptionOrNull() as? ConnektException
            val staleWriteErr = withTimeout(2_000L) { staleStreamWrite.await() }.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.PEER_OFFLINE, staleSendErr?.code)
            assertEquals(ErrorCode.PEER_OFFLINE, staleRpcErr?.code)
            assertEquals(ErrorCode.PEER_OFFLINE, staleWriteErr?.code)
            assertTrue(oldStream.isClosed)

            // The VERY FIRST business frame arriving on Hub #2 must be the fresh Hub #2 REQ (seq=1),
            // with ZERO stale Hub #1 DATA/REQ/STREAM_CHUNK leaked!
            withTimeout(2_000L) { hub2RpcStarted.await() }
            val firstOnHub2 = lan2.nextReliableBusinessToHub()
            assertEquals(FrameType.REQ, firstOnHub2.type)
            assertEquals(1L, firstOnHub2.seq)
            assertEquals("hello-hub2", String(firstOnHub2.payload))

            val respHdr = RouteHeader(src = "pc", dst = "devReg/app", ch = "fresh").toJsonString()
            lan2.pushFromHub(
                Frame.withJsonHeader(
                    FrameType.RESP,
                    respHdr,
                    "hub2-ok".toByteArray(),
                    reqId = firstOnHub2.reqId,
                ).withSeq(1L),
            )
            assertEquals("hub2-ok", withTimeout(2_000L) { hub2Rpc.await().text })
        } finally {
            session.stop()
        }
    }

    @Test
    fun reliableToLegacyHubDowngradeResetsStateAndDetachesStaleCalls() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adb1 = FaultyConnection(TransportKind.ADB)
        adbQueue.put(adb1)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb1.pollToHub()!!.type)
            adb1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            val staleRpc = async(Dispatchers.IO) {
                runCatching { session.request("pc", "cmd", "old".toByteArray(), timeoutMs = 4_000L) }
            }
            assertEquals(FrameType.REQ, adb1.nextReliableBusinessToHub().type)
            adb1.close()
            delay(60)

            // Reconnect to a non-reliable legacy Hub (no reliable_failover capability).
            val lanLegacy = FaultyConnection(TransportKind.LAN)
            lanQueue.put(lanLegacy)
            assertEquals(FrameType.HELLO, lanLegacy.pollToHub()!!.type)
            val legacyAck = Frame.withJsonHeader(
                FrameType.HELLO_ACK,
                """{"hub_id":"pc","hub_version":"0.1.0","accepted_peer_id":"devReg/app","heartbeat_interval_ms":60000}""",
            )
            lanLegacy.pushFromHub(legacyAck)

            val rpcErr = withTimeout(2_000L) { staleRpc.await() }.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.PEER_OFFLINE, rpcErr?.code)

            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }
            session.send("pc", "legacy", "plain".toByteArray())
            val out = lanLegacy.nextReliableBusinessToHub()
            assertFalse("downgraded legacy Hub must receive unsequenced frames", out.hasSeq)
            assertEquals("plain", String(out.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun inFlightHandshakeRacingWithRemoveOrReplaceTransportIsRejectedAndClosed() = runBlocking {
        // Case A: removeTransport while oldTransport is blocked waiting for HELLO_ACK.
        run {
            val lanQueue = LinkedBlockingQueue<FrameConnection>()
            val oldConn = FaultyConnection(TransportKind.LAN)
            lanQueue.put(oldConn)

            val session = SessionManager(
                testIdentity(),
                ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
                listOf(ScriptedTransport(TransportKind.LAN, lanQueue)),
            )
            session.start()
            try {
                // Wait until oldTransport has sent HELLO and is parked awaiting HELLO_ACK.
                assertEquals(FrameType.HELLO, oldConn.pollToHub()!!.type)

                // Remove LAN transport mid-handshake, then deliver HELLO_ACK to oldConn.
                session.removeTransport(TransportKind.LAN)
                oldConn.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))

                withTimeout(2_000L) {
                    while (!oldConn.isClosed) delay(10)
                }
                delay(40)
                assertFalse("removed transport must never install its late handshake connection", session.isConnected)
            } finally {
                session.stop()
            }
        }

        // Case B: replaceTransport while oldTransport is blocked waiting for HELLO_ACK.
        run {
            val oldQueue = LinkedBlockingQueue<FrameConnection>()
            val oldConn = FaultyConnection(TransportKind.LAN)
            oldQueue.put(oldConn)

            val session = SessionManager(
                testIdentity(),
                ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
                listOf(ScriptedTransport(TransportKind.LAN, oldQueue)),
            )
            session.start()
            try {
                assertEquals(FrameType.HELLO, oldConn.pollToHub()!!.type)

                // Replace LAN transport mid-handshake with a new transport and connect newConn.
                val newQueue = LinkedBlockingQueue<FrameConnection>()
                val newConn = FaultyConnection(TransportKind.LAN)
                newQueue.put(newConn)
                session.replaceTransport(ScriptedTransport(TransportKind.LAN, newQueue))

                assertEquals(FrameType.HELLO, newConn.pollToHub()!!.type)
                newConn.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
                withTimeout(2_000L) {
                    while (session.connectionState.value !is ConnectionState.Connected) delay(10)
                }

                // Now deliver the late HELLO_ACK to the superseded oldConn.
                oldConn.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true))
                withTimeout(2_000L) {
                    while (!oldConn.isClosed) delay(10)
                }
                assertFalse("newConn must remain open and active", newConn.isClosed)

                session.send("pc", "check", "on-new".toByteArray())
                val delivered = newConn.nextReliableBusinessToHub()
                assertEquals("on-new", String(delivered.payload))
            } finally {
                session.stop()
            }
        }
    }

    // -------------------------------------------------------------------------
    // Issue 03 (Android): Stale cursor / out-of-range ACK / session reset
    // -------------------------------------------------------------------------

    @Test
    fun reliableSessionIgnoresOutOfRangeAckAndRetainsUnackedFrames() {
        val rs = ReliableSession()
        // Fresh session (maxSentSeq == 0): out-of-range ACK must not advance ackedSeq.
        assertEquals(0, rs.onAck(30L))
        assertEquals(0L, rs.ackedSeq())

        val f1 = rs.stampAndRecord(Frame(FrameType.DATA, payload = "a".toByteArray()))
        val f2 = rs.stampAndRecord(Frame(FrameType.DATA, payload = "b".toByteArray()))
        assertEquals(1L, f1.seq)
        assertEquals(2L, f2.seq)

        // Out-of-range ACK(99) must be rejected; valid ACK(1) must free ONLY seq=1 and keep seq=2.
        assertEquals(0, rs.onAck(99L))
        assertEquals(0L, rs.ackedSeq())
        assertEquals(2, rs.unackedCount())

        assertEquals(1, rs.onAck(1L))
        assertEquals(1L, rs.ackedSeq())
        assertEquals(1, rs.unackedCount())
        assertEquals(1, rs.prepareReplay(1L))
        assertEquals(2L, rs.popReplay()?.seq)
    }

    @Test
    fun freshNonResumedHandshakeIgnoresStaleRemoteCursorAndStillReplaysLostSeq2() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        // Deliver seq=1 ("a"), blackhole seq=2 ("b").
        val adb = FaultyConnection(TransportKind.ADB, blackholeAfterSeq = 1)
        adbQueue.put(adb)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb.pollToHub()!!.type)
            // Fresh non-resumed session (`resumed = false`) carrying a bogus stale `last_rx_seq = 30`.
            adb.pushFromHub(reliableAckFrame(lastRxSeq = 30L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            session.send("pc", "sample", "a".toByteArray())
            val first = adb.nextReliableBusinessToHub()
            assertEquals(1L, first.seq)

            session.send("pc", "sample", "b".toByteArray())
            withTimeout(2_000L) {
                while (adb.blackholedCount == 0) delay(10)
            }

            // Send bogus out-of-range ACK(30) and valid ACK(1).
            adb.pushFromHub(Frame.ack(30L))
            adb.pushFromHub(Frame.ack(1L))
            delay(50)

            // Disconnect ADB -> grace window -> resume over LAN with last_rx_seq = 1.
            adb.close()
            delay(80)
            val lan = FaultyConnection(TransportKind.LAN)
            lanQueue.put(lan)
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            lan.pushFromHub(reliableAckFrame(lastRxSeq = 1L, resumed = true))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            session.send("pc", "sample", "c".toByteArray())
            val replayed = lan.nextReliableBusinessToHub()
            val third = lan.nextReliableBusinessToHub()
            assertEquals("seq=2 must be replayed rather than dropped by stale cursor", 2L, replayed.seq)
            assertEquals("b", String(replayed.payload))
            assertEquals(3L, third.seq)
            assertEquals("c", String(third.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun hubRestartResetFailsStaleRpcIgnoresStaleAckCursorAndReplaysNewSessionCorrectly() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adb1 = FaultyConnection(TransportKind.ADB)
        adbQueue.put(adb1)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb1.pollToHub()!!.type)
            adb1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false))
            withTimeout(2_000L) {
                while (session.connectionState.value !is ConnectionState.Connected) delay(10)
            }

            // Advance inbound rx cursor on Hub #1.
            val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "ev").toJsonString()
            adb1.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "m1".toByteArray()).withSeq(1L))
            adb1.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "m2".toByteArray()).withSeq(2L))
            delay(50)

            // Start an in-flight RPC on Hub #1, then drop adb1 (enters grace window).
            val pendingRpc = async(Dispatchers.IO) {
                runCatching { session.request("pc", "cmd", "old".toByteArray(), timeoutMs = 4_000L) }
            }
            assertEquals(FrameType.REQ, adb1.nextReliableBusinessToHub().type)
            adb1.close()
            delay(80)

            // Reconnect to restarted Hub #2 (`resumed = false`, stale `last_rx_seq = 25`),
            // where seq=1 delivers and seq=2 blackholes.
            val lan2 = FaultyConnection(TransportKind.LAN, blackholeAfterSeq = 1)
            lanQueue.put(lan2)
            assertEquals(FrameType.HELLO, lan2.pollToHub()!!.type)
            lan2.pushFromHub(reliableAckFrame(lastRxSeq = 25L, resumed = false))

            val rpcRes = withTimeout(2_000L) { pendingRpc.await() }
            val rpcErr = rpcRes.exceptionOrNull() as? ConnektException
            assertEquals(ErrorCode.PEER_OFFLINE, rpcErr?.code)

            // New session must start cleanly from seq=1 and not drop seq=2 on ACK(1).
            session.send("pc", "sample", "fresh-1".toByteArray())
            val fresh1 = lan2.nextReliableBusinessToHub()
            assertEquals(1L, fresh1.seq)
            assertEquals("fresh-1", String(fresh1.payload))

            session.send("pc", "sample", "fresh-2".toByteArray())
            withTimeout(2_000L) {
                while (lan2.blackholedCount == 0) delay(10)
            }
            lan2.pushFromHub(Frame.ack(1L))
            delay(40)

            // Fail over to a new ADB link on Hub #2 (`resumed = true, last_rx_seq = 1`) -> seq=2 replays!
            val adb2 = FaultyConnection(TransportKind.ADB)
            adbQueue.put(adb2)
            assertEquals(FrameType.HELLO, adb2.pollToHub()!!.type)
            adb2.pushFromHub(reliableAckFrame(lastRxSeq = 1L, resumed = true))

            val replayed = adb2.nextReliableBusinessToHub()
            assertEquals(2L, replayed.seq)
            assertEquals("fresh-2", String(replayed.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun graceExpiryAndNonGraceDisconnectRotateSessionIdAndResetReportedLastRxSeq() = runBlocking {
        // Case A: Grace window expires -> next HELLO rotates session_id and reports last_rx_seq = 0.
        run {
            val adbQueue = LinkedBlockingQueue<FrameConnection>()
            val conn1 = FaultyConnection(TransportKind.ADB)
            adbQueue.put(conn1)

            val session = SessionManager(
                testIdentity(),
                ConnektConfig(
                    advanced = AdvancedConfig(
                        sessionResumeTimeoutMs = 80L,
                        maxReconnectDelayMs = 100L,
                        logger = silentLogger,
                    ),
                ),
                listOf(ScriptedTransport(TransportKind.ADB, adbQueue)),
            )
            session.start()
            try {
                val h1Json = JSONObject(conn1.pollToHub()!!.headerAsString())
                val sid1 = h1Json.getString("session_id")
                assertEquals(0L, h1Json.optLong("last_rx_seq", 0L))
                conn1.pushFromHub(reliableAckFrame(0L, false))
                withTimeout(2_000L) {
                    while (session.connectionState.value !is ConnectionState.Connected) delay(10)
                }

                val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "ev").toJsonString()
                for (seq in 1L..3L) {
                    conn1.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "m-$seq".toByteArray()).withSeq(seq))
                }
                delay(50)

                // Disconnect and allow the 80ms grace window to expire completely.
                conn1.close()
                delay(220)

                val conn2 = FaultyConnection(TransportKind.ADB)
                adbQueue.put(conn2)
                val h2Json = JSONObject(conn2.pollToHub(3_000L)!!.headerAsString())
                val sid2 = h2Json.getString("session_id")
                assertNotEquals("expired grace session must rotate session_id", sid1, sid2)
                assertEquals("expired grace session must report last_rx_seq=0", 0L, h2Json.optLong("last_rx_seq", 0L))
            } finally {
                session.stop()
            }
        }

        // Case B: sessionResumeTimeoutMs = 0 (no grace window) -> disconnect resets session_id & last_rx_seq.
        run {
            val adbQueue = LinkedBlockingQueue<FrameConnection>()
            val conn1 = FaultyConnection(TransportKind.ADB)
            adbQueue.put(conn1)

            val session = SessionManager(
                testIdentity(),
                ConnektConfig(
                    advanced = AdvancedConfig(
                        sessionResumeTimeoutMs = 0L,
                        maxReconnectDelayMs = 100L,
                        logger = silentLogger,
                    ),
                ),
                listOf(ScriptedTransport(TransportKind.ADB, adbQueue)),
            )
            session.start()
            try {
                val h1Json = JSONObject(conn1.pollToHub()!!.headerAsString())
                val sid1 = h1Json.getString("session_id")
                conn1.pushFromHub(reliableAckFrame(0L, false))
                withTimeout(2_000L) {
                    while (session.connectionState.value !is ConnectionState.Connected) delay(10)
                }

                val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "ev").toJsonString()
                conn1.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route, "x".toByteArray()).withSeq(1L))
                delay(40)

                conn1.close()
                delay(80)

                val conn2 = FaultyConnection(TransportKind.ADB)
                adbQueue.put(conn2)
                val h2Json = JSONObject(conn2.pollToHub(3_000L)!!.headerAsString())
                val sid2 = h2Json.getString("session_id")
                assertNotEquals("non-grace disconnect must rotate session_id", sid1, sid2)
                assertEquals("non-grace disconnect must report last_rx_seq=0", 0L, h2Json.optLong("last_rx_seq", 0L))
            } finally {
                session.stop()
            }
        }
    }

    // -------------------------------------------------------------------------
    // Round 3 -- A2 (Standby LAN isolation), B3 (Wire limit pre-validation), D4 (OOO byte cap)
    // -------------------------------------------------------------------------

    @Test
    fun unrelatedStandbyLanCannotDisplaceHealthyUsbWhileSameHubStandbyAndRestartsWork() = runBlocking {
        // Case 1: While USB (ADB) is healthy on hub-1, unrelated standby LAN links (resumed=false,
        // mismatched hubId even with resumed=true, legacy non-reliable) must be rejected & closed
        // without resetting the active USB session or failing in-flight RPCs.
        run {
            val adbQueue = LinkedBlockingQueue<FrameConnection>()
            val lanQueue = LinkedBlockingQueue<FrameConnection>()
            val adb1 = FaultyConnection(TransportKind.ADB)
            adbQueue.put(adb1)

            val session = SessionManager(
                testIdentity(),
                ConnektConfig(
                    advanced = AdvancedConfig(
                        sessionResumeTimeoutMs = 5_000L,
                        maxReconnectDelayMs = 100L,
                        logger = silentLogger,
                    ),
                ),
                listOf(
                    ScriptedTransport(TransportKind.ADB, adbQueue),
                    ScriptedTransport(TransportKind.LAN, lanQueue),
                ),
            )
            session.start()
            try {
                val h1 = JSONObject(adb1.pollToHub()!!.headerAsString())
                val sid1 = h1.getString("session_id")
                adb1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-1"))
                withTimeout(2_000L) {
                    while (session.connectionState.value !is ConnectionState.Connected) delay(10)
                }

                // Start an in-flight RPC over USB on hub-1.
                val pendingRpc = async(Dispatchers.IO) {
                    session.request("pc", "cmd", "usb-req".toByteArray(), timeoutMs = 4_000L)
                }
                val reqFrame = adb1.nextReliableBusinessToHub()
                assertEquals(FrameType.REQ, reqFrame.type)
                assertEquals(1L, reqFrame.seq)

                // (a) Standby LAN from different Hub #2 with resumed=false -> rejected & closed.
                val badLan1 = FaultyConnection(TransportKind.LAN)
                lanQueue.put(badLan1)
                assertEquals(FrameType.HELLO, badLan1.pollToHub(3_000L)!!.type)
                badLan1.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-2"))
                withTimeout(2_000L) { while (!badLan1.isClosed) delay(10) }

                // (b) Standby LAN from different Hub #2 falsely claiming resumed=true -> rejected & closed.
                val badLan2 = FaultyConnection(TransportKind.LAN)
                lanQueue.put(badLan2)
                assertEquals(FrameType.HELLO, badLan2.pollToHub(3_000L)!!.type)
                badLan2.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true, hubId = "hub-2"))
                withTimeout(2_000L) { while (!badLan2.isClosed) delay(10) }

                // (c) Standby LAN from hub-1 with resumed=false -> rejected & closed.
                val badLan3 = FaultyConnection(TransportKind.LAN)
                lanQueue.put(badLan3)
                assertEquals(FrameType.HELLO, badLan3.pollToHub(3_000L)!!.type)
                badLan3.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-1"))
                withTimeout(2_000L) { while (!badLan3.isClosed) delay(10) }

                // (d) Standby legacy non-reliable LAN -> rejected & closed.
                val badLan4 = FaultyConnection(TransportKind.LAN)
                lanQueue.put(badLan4)
                assertEquals(FrameType.HELLO, badLan4.pollToHub(3_000L)!!.type)
                badLan4.pushFromHub(legacyAckFrame(hubId = "hub-2"))
                withTimeout(2_000L) { while (!badLan4.isClosed) delay(10) }

                // USB must still be open, primary, with only ADB active, and in-flight RPC still alive.
                assertFalse("healthy USB must not be closed", adb1.isClosed)
                val state = session.connectionState.value as ConnectionState.Connected
                assertEquals(TransportKind.ADB, state.activeTransport)
                assertEquals(listOf(TransportKind.ADB), state.allTransports)

                val respHeader = RouteHeader(src = "pc", dst = "devReg/app", ch = "cmd").toJsonString()
                adb1.pushFromHub(
                    Frame.withJsonHeader(FrameType.RESP, respHeader, "usb-ok".toByteArray(), reqId = reqFrame.reqId)
                        .withSeq(1L),
                )
                assertEquals("usb-ok", withTimeout(2_000L) { pendingRpc.await().text })

                // Case 2: Same-Hub hot standby LAN (hub-1, resumed=true) IS accepted and seamlessly
                // takes over with replay when USB later drops.
                val goodLan = FaultyConnection(TransportKind.LAN)
                lanQueue.put(goodLan)
                val goodLanHello = JSONObject(goodLan.pollToHub(3_000L)!!.headerAsString())
                assertEquals("same session_id must be preserved", sid1, goodLanHello.getString("session_id"))
                goodLan.pushFromHub(reliableAckFrame(lastRxSeq = 1L, resumed = true, hubId = "hub-1"))
                withTimeout(2_000L) {
                    while ((session.connectionState.value as? ConnectionState.Connected)?.allTransports?.contains(TransportKind.LAN) != true) {
                        delay(10)
                    }
                }
                assertFalse(goodLan.isClosed)

                // Send seq=2 over USB without ACK, then drop USB -> goodLan replays seq=2 cleanly.
                session.send("pc", "sample", "replay-me".toByteArray())
                val onUsb = adb1.nextReliableBusinessToHub()
                assertEquals(2L, onUsb.seq)
                adb1.close()

                val replayed = goodLan.nextReliableBusinessToHub()
                assertEquals(2L, replayed.seq)
                assertEquals("replay-me", String(replayed.payload))

                // Case 3: Genuine Hub restart -- LAN drops (grace window), then LAN reconnects to
                // restarted hub-2 (resumed=false) -> accepted & resets session cleanly.
                goodLan.close()
                delay(60)
                val lanHub2 = FaultyConnection(TransportKind.LAN)
                lanQueue.put(lanHub2)
                assertEquals(FrameType.HELLO, lanHub2.pollToHub(3_000L)!!.type)
                lanHub2.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-2"))
                withTimeout(2_000L) {
                    while (session.connectionState.value !is ConnectionState.Connected) delay(10)
                }
                session.send("pc", "sample", "on-hub-2".toByteArray())
                val fHub2 = lanHub2.nextReliableBusinessToHub()
                assertEquals(1L, fHub2.seq)
                assertEquals("on-hub-2", String(fHub2.payload))

                // Higher-priority USB reconnecting to hub-3 (resumed=false) replaces lower-priority
                // LAN cleanly on genuine Hub restart / PC switch.
                val adbHub3 = FaultyConnection(TransportKind.ADB)
                adbQueue.put(adbHub3)
                assertEquals(FrameType.HELLO, adbHub3.pollToHub(3_000L)!!.type)
                adbHub3.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-3"))
                withTimeout(2_000L) {
                    while ((session.connectionState.value as? ConnectionState.Connected)?.activeTransport != TransportKind.ADB) {
                        delay(10)
                    }
                }
                assertTrue("stale lower-priority hub-2 LAN must close on primary hub-3 reset", lanHub2.isClosed)
                session.send("pc", "sample", "on-hub-3".toByteArray())
                val fHub3 = adbHub3.nextReliableBusinessToHub()
                assertEquals(1L, fHub3.seq)
                assertEquals("on-hub-3", String(fHub3.payload))
            } finally {
                session.stop()
            }
        }
    }

    @Test
    fun oversizedPayloadAndHeaderRejectImmediatelyWithInvalidRequestWithoutDroppingDualLinks() = runBlocking {
        val adbQueue = LinkedBlockingQueue<FrameConnection>()
        val lanQueue = LinkedBlockingQueue<FrameConnection>()
        val adb = FaultyConnection(TransportKind.ADB, validateEncodeOnWrite = true)
        val lan = FaultyConnection(TransportKind.LAN, validateEncodeOnWrite = true)
        adbQueue.put(adb)
        lanQueue.put(lan)

        val session = SessionManager(
            testIdentity(),
            ConnektConfig(
                advanced = AdvancedConfig(sessionResumeTimeoutMs = 5_000L, logger = silentLogger),
            ),
            listOf(
                ScriptedTransport(TransportKind.ADB, adbQueue),
                ScriptedTransport(TransportKind.LAN, lanQueue),
            ),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, adb.pollToHub()!!.type)
            adb.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = false, hubId = "hub-1"))
            assertEquals(FrameType.HELLO, lan.pollToHub()!!.type)
            lan.pushFromHub(reliableAckFrame(lastRxSeq = 0L, resumed = true, hubId = "hub-1"))
            withTimeout(2_000L) {
                while ((session.connectionState.value as? ConnectionState.Connected)?.allTransports?.size != 2) {
                    delay(10)
                }
            }

            // Baseline valid frame -> seq=1.
            session.send("pc", "sample", "ok-1".toByteArray())
            val first = adb.nextReliableBusinessToHub()
            assertEquals(1L, first.seq)
            assertEquals("ok-1", String(first.payload))
            adb.pushFromHub(Frame.ack(1L))

            // Exact 16 MiB boundary succeeds cleanly with real wire encode() -> seq=2.
            val exactMax = ByteArray(ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN) { 0x2A }
            session.send("pc", "sample", exactMax)
            val second = adb.nextReliableBusinessToHub(5_000L)
            assertEquals(2L, second.seq)
            assertEquals(ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN, second.payload.size)
            // ACK seq=2 so the 4 MiB replay buffer frees up and ACK-stall failover does not trigger.
            adb.pushFromHub(Frame.ack(2L))
            delay(40)

            // Oversized payload (16 MiB + 1) must fail synchronously with INVALID_REQUEST (or false on post).
            val oversizedPayload = ByteArray(ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN + 1)
            val hugeChannel = "c".repeat(ProtocolConstants.MAX_HEADER_LEN + 1024)

            suspend fun assertInvalidRequest(block: suspend () -> Unit) {
                try {
                    block()
                    fail("Expected ConnektException(INVALID_REQUEST)")
                } catch (e: ConnektException) {
                    assertEquals(ErrorCode.INVALID_REQUEST, e.code)
                }
            }

            assertInvalidRequest { session.send("pc", "sample", oversizedPayload) }
            assertInvalidRequest { session.send(listOf("pc", "peer2"), "sample", oversizedPayload) }
            assertInvalidRequest { session.request("pc", "cmd", oversizedPayload, timeoutMs = 1_000L) }
            assertFalse(session.post("pc", "sample", oversizedPayload))
            assertFalse(session.post(listOf("pc", "peer2"), "sample", oversizedPayload))

            val asyncPayloadErr = CompletableDeferred<Throwable>()
            session.requestAsync(
                dst = "pc",
                channel = "cmd",
                payload = oversizedPayload,
                timeoutMs = 1_000L,
                onSuccess = { fail("oversized requestAsync must fail") },
                onError = { asyncPayloadErr.complete(it) },
            )
            assertEquals(ErrorCode.INVALID_REQUEST, (withTimeout(1_000L) { asyncPayloadErr.await() } as ConnektException).code)

            // Oversized JSON header (> 65535 bytes) must also fail synchronously with INVALID_REQUEST.
            assertInvalidRequest { session.send("pc", hugeChannel, "hi".toByteArray()) }
            assertInvalidRequest { session.request("pc", hugeChannel, "hi".toByteArray(), timeoutMs = 1_000L) }
            assertInvalidRequest {
                session.openStream("pc", "files", meta = mapOf("blob" to "x".repeat(ProtocolConstants.MAX_HEADER_LEN + 1024)))
            }
            assertFalse(session.post("pc", hugeChannel, "hi".toByteArray()))

            val asyncHeaderErr = CompletableDeferred<Throwable>()
            session.requestAsync(
                dst = "pc",
                channel = hugeChannel,
                payload = "hi".toByteArray(),
                timeoutMs = 1_000L,
                onSuccess = { fail("oversized-header requestAsync must fail") },
                onError = { asyncHeaderErr.complete(it) },
            )
            assertEquals(ErrorCode.INVALID_REQUEST, (withTimeout(1_000L) { asyncHeaderErr.await() } as ConnektException).code)

            // Both USB and LAN links must remain completely healthy and undisturbed!
            assertFalse("ADB link must not drop on local oversized reject", adb.isClosed)
            assertFalse("LAN link must not drop on local oversized reject", lan.isClosed)
            val state = session.connectionState.value as ConnectionState.Connected
            assertEquals(2, state.allTransports.size)

            // Next valid frame gets contiguous seq=3 (zero sequence numbers leaked, zero replay pollution).
            session.send("pc", "sample", "ok-3".toByteArray())
            val third = adb.nextReliableBusinessToHub()
            assertEquals(3L, third.seq)
            assertEquals("ok-3", String(third.payload))
        } finally {
            session.stop()
        }
    }

    @Test
    fun reliableSessionCapsOutOfOrderReorderBufferByBytesAndRecoversWhenGapCloses() {
        val capBytes = 128L * 1024L
        val rs = ReliableSession(maxReorderBytes = capBytes)
        val chunk60k = ByteArray(60 * 1024) { 0x55 }

        // seq=1 arrives in order -> delivered immediately, reorder buffer stays empty.
        val (d1, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = ByteArray(1024)).withSeq(1L))
        assertEquals(listOf(1L), d1.map { it.seq })
        assertEquals(0, rs.bufferedOutOfOrderCount())
        assertEquals(0L, rs.bufferedOutOfOrderBytes())

        // Gap at seq=2; seq=3 (60 KiB) and seq=4 (60 KiB) fit within 128 KiB byte cap.
        val (d3, ack3) = rs.onInboundFrame(Frame(FrameType.DATA, payload = chunk60k).withSeq(3L))
        assertTrue(d3.isEmpty())
        assertTrue(ack3)
        val (d4, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = chunk60k).withSeq(4L))
        assertTrue(d4.isEmpty())
        assertEquals(2, rs.bufferedOutOfOrderCount())
        val bytesAfterTwo = rs.bufferedOutOfOrderBytes()
        assertTrue("buffered bytes ($bytesAfterTwo) must stay <= $capBytes", bytesAfterTwo in 120_000L..capBytes)

        // seq=5 (60 KiB) would exceed the 128 KiB byte cap -> must be dropped cleanly & trigger reminder ACK.
        val (d5Dropped, ack5Dropped) = rs.onInboundFrame(Frame(FrameType.DATA, payload = chunk60k).withSeq(5L))
        assertTrue(d5Dropped.isEmpty())
        assertTrue(ack5Dropped)
        assertEquals(2, rs.bufferedOutOfOrderCount())
        assertEquals(bytesAfterTwo, rs.bufferedOutOfOrderBytes())
        assertEquals(1L, rs.lastContiguousSeq())

        // Missing gap seq=2 arrives -> drains seq=2, 3, 4 in order and releases reorder byte accounting.
        val (d2, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = ByteArray(1024)).withSeq(2L))
        assertEquals(listOf(2L, 3L, 4L), d2.map { it.seq })
        assertEquals(4L, rs.lastContiguousSeq())
        assertEquals(0, rs.bufferedOutOfOrderCount())
        assertEquals(0L, rs.bufferedOutOfOrderBytes())

        // Sender replays seq=5 -> accepted & delivered cleanly.
        val (d5Replayed, _) = rs.onInboundFrame(Frame(FrameType.DATA, payload = chunk60k).withSeq(5L))
        assertEquals(listOf(5L), d5Replayed.map { it.seq })
        assertEquals(5L, rs.lastContiguousSeq())
        assertEquals(0L, rs.bufferedOutOfOrderBytes())
    }

    @Test
    fun delayedHandlerRepliesFollowOnlyAResumedSession() = runBlocking {
        for ((reliable, resumed) in listOf(true to false, true to true, false to false)) {
            val lan = FaultyConnection(TransportKind.LAN)
            val adb = FaultyConnection(TransportKind.ADB)
            val queue = LinkedBlockingQueue<FrameConnection>().apply { put(lan) }
            val session = SessionManager(
                testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
                listOf(ScriptedTransport(TransportKind.LAN, queue)),
            )
            val release = CompletableDeferred<Unit>()
            val started = LinkedBlockingQueue<Int>()
            val finished = LinkedBlockingQueue<Int>()
            session.onRequest("slow") { request ->
                started.put(request.reqId)
                release.await()
                try {
                    if (request.reqId == 2) error("old handler failed")
                    Payload.of("old result")
                } finally {
                    finished.put(request.reqId)
                }
            }
            session.start()
            try {
                assertEquals(FrameType.HELLO, lan.pollToHub()?.type)
                lan.pushFromHub(if (reliable) reliableAckFrame() else legacyAckFrame(hubId = "hub-1"))
                val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "slow").toJsonString()
                for (id in 1..2) {
                    val request = Frame.withJsonHeader(FrameType.REQ, route, reqId = id)
                    lan.pushFromHub(if (reliable) request.withSeq(id.toLong()) else request)
                    assertEquals(id, started.poll(2, TimeUnit.SECONDS))
                }
                // USB takes priority. Its handshake either resumes this Hub or starts a new session.
                val ack = reliableAckHeader(resumed = resumed, hubId = if (resumed) "hub-1" else "hub-2")
                assertTrue(session.onConnectionEstablished(
                    TransportKind.ADB, adb, if (reliable) ack else ack.copy(caps = emptyList()),
                ))
                release.complete(Unit)
                repeat(2) { checkNotNull(finished.poll(2, TimeUnit.SECONDS)) }
                if (resumed) {
                    val replies = List(2) { adb.nextReliableBusinessToHub() }.associateBy { it.reqId }
                    assertEquals("old result", String(replies.getValue(1).payload))
                    assertTrue(replies.getValue(2).isError)
                } else {
                    assertFalse(adb.pollToHub(300)?.isReliableBusinessFrame == true)
                    session.send("pc", "fresh", "new".toByteArray())
                    val fresh = adb.nextReliableBusinessToHub()
                    assertEquals(FrameType.DATA, fresh.type)
                    assertEquals(if (reliable) 1L else 0L, fresh.seq)
                }
            } finally {
                release.complete(Unit)
                session.stop()
            }
        }
    }

    @Test
    fun cancellingAnOldReaderAfterEofCannotCloseAReusedStreamId() = runBlocking {
        val conn = FaultyConnection(TransportKind.ADB)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(conn) }
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.ADB, queue)),
        )
        val readers = LinkedBlockingQueue<InboundStream>()
        val release = CompletableDeferred<Unit>()
        session.onStream("download") { stream ->
            readers.put(stream)
            release.await()
        }
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(reliableAckFrame())
            val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "download").toJsonString()
            val open = Frame.withJsonHeader(FrameType.STREAM_OPEN, route, streamId = 2)
            conn.pushFromHub(open.withSeq(1))
            val old = checkNotNull(readers.poll(2, TimeUnit.SECONDS))
            conn.pushFromHub(Frame(FrameType.STREAM_CLOSE, streamId = 2).withSeq(2))
            conn.pushFromHub(open.withSeq(3))
            val current = checkNotNull(readers.poll(2, TimeUnit.SECONDS))

            old.cancel("late cancellation")
            assertEquals(1, session.activeStreamCount)
            conn.pushFromHub(Frame.streamChunk(2, "new".toByteArray()).withSeq(4))
            conn.pushFromHub(Frame(FrameType.STREAM_CLOSE, streamId = 2).withSeq(5))
            val output = java.io.ByteArrayOutputStream()
            assertEquals(3L, withTimeout(2_000) { current.readTo(output) })
            assertEquals("new", output.toString("UTF-8"))
            session.send("pc", "barrier", byteArrayOf())
            assertEquals(FrameType.DATA, conn.nextReliableBusinessToHub().type)
        } finally {
            release.complete(Unit)
            session.stop()
        }
    }

    @Test
    fun replayWindowChecksTheNextFrameAndStillAllowsSmallRequests() = runBlocking {
        val conn = FaultyConnection(TransportKind.ADB)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(conn) }
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger, replayMaxBytes = 64 * 1024)),
            listOf(ScriptedTransport(TransportKind.ADB, queue)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(reliableAckFrame())
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            session.send("pc", "bulk", ByteArray(48 * 1024))
            assertEquals(1L, conn.nextReliableBusinessToHub().seq)
            assertTrue(session.post("pc", "bulk", ByteArray(128 * 1024)))
            assertEquals(null, conn.pollToHub(150))
            session.send("pc", "small", byteArrayOf(42))
            assertEquals(2L, conn.nextReliableBusinessToHub().seq)
            conn.pushFromHub(Frame.ack(1))
            assertEquals(null, conn.pollToHub(150))
            conn.pushFromHub(Frame.ack(2))
            val large = conn.nextReliableBusinessToHub()
            assertEquals(3L, large.seq)
            assertEquals(128 * 1024, large.payload.size)
        } finally {
            session.stop()
        }
    }

    @Test
    fun idleWriterFlushesASingleAckAndStopFailsWaitingBulkSend() = runBlocking {
        val conn = FaultyConnection(TransportKind.ADB)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(conn) }
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger, replayMaxBytes = 64 * 1024)),
            listOf(ScriptedTransport(TransportKind.ADB, queue)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(reliableAckFrame())
            val route = RouteHeader(src = "pc", dst = "devReg/app", ch = "event").toJsonString()
            conn.pushFromHub(Frame.withJsonHeader(FrameType.DATA, route).withSeq(1))
            assertEquals(1L, conn.pollToHub(1_000)?.ackSeq())

            session.send("pc", "bulk", ByteArray(48 * 1024))
            assertEquals(1L, conn.nextReliableBusinessToHub().seq)
            val waiting = async(start = CoroutineStart.UNDISPATCHED) {
                runCatching { session.send("pc", "bulk", ByteArray(48 * 1024)) }.exceptionOrNull()
            }
            assertEquals(null, conn.pollToHub(100))
            session.stop()
            val failure = withTimeout(1_000) { waiting.await() } as ConnektException
            assertEquals(ErrorCode.PEER_OFFLINE, failure.code)
        } finally {
            session.stop()
        }
    }

    @Test
    fun parentTimeoutAndSuccessCallbackFailuresAreNotReportedAsRequestFailures() = runBlocking {
        val conn = FaultyConnection(TransportKind.ADB)
        val queue = LinkedBlockingQueue<FrameConnection>().apply { put(conn) }
        val session = SessionManager(
            testIdentity(), ConnektConfig(advanced = AdvancedConfig(logger = silentLogger)),
            listOf(ScriptedTransport(TransportKind.ADB, queue)),
        )
        session.start()
        try {
            assertEquals(FrameType.HELLO, conn.pollToHub()?.type)
            conn.pushFromHub(reliableAckFrame())
            withTimeout(2_000) { session.connectionState.first { it is ConnectionState.Connected } }
            assertEquals(null, withTimeoutOrNull(100) {
                session.request("pc", "slow", byteArrayOf(), timeoutMs = 5_000)
            })
            assertEquals(FrameType.REQ, conn.nextReliableBusinessToHub().type)

            val callbacks = LinkedBlockingQueue<String>()
            val data = byteArrayOf(42)
            session.requestAsync("pc", "echo", data,
                onSuccess = { callbacks.add(it.text); error("caller failure") },
                onError = { callbacks.add("unexpected error") },
            )
            data.fill(0)
            val request = conn.nextReliableBusinessToHub()
            assertEquals(42.toByte(), request.payload.single())
            conn.pushFromHub(Frame(FrameType.RESP, reqId = request.reqId, payload = "ok".toByteArray()).withSeq(1))
            assertEquals("ok", callbacks.poll(2, TimeUnit.SECONDS))
            assertEquals(null, callbacks.poll(150, TimeUnit.MILLISECONDS))
        } finally {
            session.stop()
        }
    }
}
