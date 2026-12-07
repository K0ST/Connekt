package dev.mobra.connekt.parity

import android.content.Context
import dev.mobra.connekt.AndroidConnektLogger
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.ConnektChannel
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.LanAutoSwitch
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Subscription
import dev.mobra.connekt.Target
import dev.mobra.connekt.TransportController
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.StreamConnection
import dev.mobra.connekt.transport.StreamTransportClient
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.InputStream
import java.io.OutputStream

/**
 * Shared compile-time and unit API parity contract compiled identically against BOTH
 * `:connekt-sdk` and `:connekt-sdk-no-op` (Issue C3 / P1).
 *
 * Any missing config property, signature mismatch, return-type drift, or missing helper
 * immediately fails compilation in the drifting module.
 */
class PublicApiParityContractTest {

    @Test
    fun onlyTargetFirstMethodsAcceptADestination() {
        val methods = ConnektChannel::class.java.declaredMethods.filterNot { it.isSynthetic }
        val destinations = setOf(String::class.java, Collection::class.java)
        for (method in methods) {
            when (method.name) {
                "send", "post", "request", "requestAsync", "broadcast" ->
                    assertFalse(method.toString(), method.parameterTypes.drop(1).any { it in destinations })
                "sendTo", "postTo" ->
                    assertTrue(method.toString(), method.parameterTypes.first() in destinations)
                "requestTo", "requestToAsync" ->
                    assertEquals(method.toString(), String::class.java, method.parameterTypes.first())
            }
        }
        // Java callers can omit both the payload and the timeout.
        val callback = Function1::class.java
        ConnektChannel::class.java.getMethod("requestAsync", callback, callback)
        ConnektChannel::class.java.getMethod("requestToAsync", String::class.java, callback, callback)
    }

    @Test
    fun optionalAppIdDerivesTheSameDevicePortAsTheHubUnlessOverridden() {
        assertEquals(19527, ConnektConfig().adbReversePort)
        assertEquals(19527, ConnektConfig(appId = "  ").adbReversePort)
        assertEquals(63153, ConnektConfig(appId = "  com.example.a  ").adbReversePort)
        assertEquals(36962, ConnektConfig(appId = "com.example.b").adbReversePort)
        assertEquals(30945, ConnektConfig(appId = "\u4f60\u597d").adbReversePort)
        assertEquals(19527, ConnektConfig(appId = "com.example.a", adbReversePort = 19527).adbReversePort)

        val builder = Connekt.ConfigBuilder()
        builder.appId = "com.example.a"
        assertEquals(63153, builder.build().adbReversePort)
        builder.adbReversePort = 19527
        builder.appId = "com.example.b"
        assertEquals("com.example.b", builder.build().appId)
        assertEquals(19527, builder.build().adbReversePort)
    }

    @Test
    fun copyRecomputesOnlyImplicitUsbPorts() {
        val a = ConnektConfig().copy(appId = "com.example.a", enableLan = true)
        val b = a.copy(appId = "com.example.b", appName = "B")
        val (enabled, port, lanEnabled) = a
        assertTrue(enabled && lanEnabled)
        assertEquals(63153, port)
        assertEquals(19527, ConnektConfig().copy(adbReversePort = 19527).copy(appId = "com.example.b").adbReversePort)
        assertEquals(63153, a.adbReversePort)
        assertEquals(36962, b.adbReversePort)
        assertTrue(b.enableLan)
        assertEquals(19527, b.copy(appId = null).adbReversePort)
        assertEquals(19527, ConnektConfig(adbReversePort = 19527).copy(appId = "com.example.a").adbReversePort)
        val fixed = b.copy(adbReversePort = 36962, appName = "fixed")
        assertEquals(36962, fixed.copy(appId = "com.example.a").adbReversePort)
        assertEquals(63153, Connekt.ConfigBuilder().build().copy(appId = "com.example.a").adbReversePort)
        assertEquals(19529, b.copy(false, 19529).copy(appId = "com.example.a").adbReversePort)
    }

    @Test
    fun configConstructorAndDslBuilderSupportAllFieldsIncludingReliableFailoverOptions() {
        val customLogger: ConnektLogger = NoopConnektLogger

        // Named construction including the optional app ID.
        val named = ConnektConfig(
            appId = "com.example.a",
            enableAdb = true,
            adbReversePort = 19529,
            enableLan = true,
            lanAutoSwitch = LanAutoSwitch.ON_USB_DISCONNECT,
            lanServerUrl = "wss://192.168.1.50:9527/ws",
            enableLanDiscovery = false,
            rememberLastLanUrl = false,
            lanDiscoveryPort = 19530,
            appName = "ParityApp",
            maxReconnectDelayMs = 8_000L,
            handshakeTimeoutMs = 4_000L,
            defaultRequestTimeoutMs = 6_000L,
            readTimeoutMs = 45_000,
            sessionResumeTimeoutMs = 15_000L,
            replayMaxBytes = 8 * 1024 * 1024,
            ackStallTimeoutMs = 1_200L,
            logger = customLogger,
        )
        assertEquals(15_000L, named.sessionResumeTimeoutMs)
        assertEquals(8 * 1024 * 1024, named.replayMaxBytes)
        assertEquals(1_200L, named.ackStallTimeoutMs)
        assertEquals("ParityApp", named.appName)

        // Positional construction verifies exact parameter ordering parity.
        val positional = ConnektConfig(
            false,
            19527,
            true,
            LanAutoSwitch.OFF,
            null,
            true,
            true,
            19528,
            null,
            5_000L,
            5_000L,
            5_000L,
            35_000,
            10_000L,
            4 * 1024 * 1024,
            800L,
            AndroidConnektLogger,
        )
        assertEquals(10_000L, positional.sessionResumeTimeoutMs)
        assertEquals(4 * 1024 * 1024, positional.replayMaxBytes)
        assertEquals(800L, positional.ackStallTimeoutMs)

        // DSL ConfigBuilder mirrors every ConnektConfig option.
        val built = Connekt.ConfigBuilder().apply {
            enableAdb = true
            adbReversePort = 19527
            enableLan = true
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY
            lanServerUrl = "ws://10.0.0.1:9527/ws"
            enableLanDiscovery = true
            rememberLastLanUrl = true
            lanDiscoveryPort = 19528
            appName = "DslApp"
            maxReconnectDelayMs = 3_000L
            handshakeTimeoutMs = 2_000L
            defaultRequestTimeoutMs = 7_000L
            readTimeoutMs = 20_000
            sessionResumeTimeoutMs = 12_000L
            replayMaxBytes = 2 * 1024 * 1024
            ackStallTimeoutMs = 600L
            logger = NoopConnektLogger
        }.build()
        assertEquals(12_000L, built.sessionResumeTimeoutMs)
        assertEquals(2 * 1024 * 1024, built.replayMaxBytes)
        assertEquals(600L, built.ackStallTimeoutMs)
        assertEquals("DslApp", built.appName)
    }

    @Test
    fun coreValueTypesErrorsPayloadsAndProtocolModelsMatchAcrossModules() {
        assertEquals("pc", Target.PC)
        assertEquals("*", Target.ALL)
        assertEquals(64 * 1024, DEFAULT_STREAM_CHUNK_SIZE)

        // ErrorCode entries + companion fromWire().
        assertEquals(ErrorCode.PEER_OFFLINE, ErrorCode.fromWire("PEER_OFFLINE"))
        assertEquals(ErrorCode.TIMEOUT, ErrorCode.fromWire("TIMEOUT"))
        assertEquals(ErrorCode.NO_HANDLER, ErrorCode.fromWire("NO_HANDLER"))
        assertEquals(ErrorCode.HANDLER_ERROR, ErrorCode.fromWire("HANDLER_ERROR"))
        assertEquals(ErrorCode.INVALID_REQUEST, ErrorCode.fromWire("INVALID_REQUEST"))
        assertEquals(ErrorCode.STREAM_REJECTED, ErrorCode.fromWire("STREAM_REJECTED"))
        assertEquals(ErrorCode.STREAM_CANCELLED, ErrorCode.fromWire("STREAM_CANCELLED"))
        assertEquals(ErrorCode.INTERNAL_ERROR, ErrorCode.fromWire("UNKNOWN_CODE"))

        val ex = ConnektException(ErrorCode.TIMEOUT, "timed out")
        assertEquals(ErrorCode.TIMEOUT, ex.code)
        assertEquals("timed out", ex.message)

        // Payload operations.
        val pText = Payload.of("""{"ok":true}""")
        assertFalse(pText.isEmpty())
        assertEquals(true, pText.jsonObject().getBoolean("ok"))
        assertEquals(Payload.of(pText.bytes), pText)
        assertTrue(Payload.EMPTY.isEmpty())
        assertEquals(2, Payload.of("[1,2]").jsonArray().length())

        // TransportKind priorities & constants.
        assertTrue(TransportKind.ADB.priority > TransportKind.LAN.priority)
        assertTrue(TransportKind.USBMUX.priority > TransportKind.LAN.priority)
        assertTrue(TransportKind.LAN.priority > TransportKind.RELAY.priority)

        // PeerInfo & PeerInfo.fromJson().
        val peerJson = JSONObject(
            """{"peer_id":"d1/app","device_id":"d1","serial":"SER1","package_name":"com.demo","app_name":"Demo","process_name":"com.demo","pid":12,"platform":"android","model":"Pixel","manufacturer":"Google","os_version":"15","sdk_version":"0.2.0","transports":["adb","lan"],"active_transport":"adb","connected_at_ms":12345}""",
        )
        val peer = PeerInfo.fromJson(peerJson)
        assertEquals("d1/app", peer.peerId)
        assertEquals("SER1", peer.serial)
        assertEquals(listOf(TransportKind.ADB, TransportKind.LAN), peer.transports)

        // IncomingMessage & IncomingRequest properties.
        val msg = IncomingMessage(src = "pc", dst = "d1/app", channel = "chat", payload = Payload.of("hi"))
        assertEquals("hi", msg.text)
        assertArrayEquals("hi".toByteArray(), msg.bytes)

        val req = IncomingRequest(reqId = 7, src = "pc", channel = "rpc", payload = Payload.of("ask"))
        assertEquals("ask", req.text)
        assertArrayEquals("ask".toByteArray(), req.bytes)

        // ConnectionState sealed variants.
        val states: List<ConnectionState> = listOf(
            ConnectionState.Disconnected,
            ConnectionState.Connecting,
            ConnectionState.Connected(TransportKind.ADB, listOf(TransportKind.ADB, TransportKind.LAN)),
        )
        assertEquals(3, states.size)

        // Facade properties and subscriptions.
        val stateFlow: StateFlow<ConnectionState> = Connekt.state
        val peersFlow: StateFlow<List<PeerInfo>> = Connekt.peers
        val controller: TransportController = Connekt.transports
        val channel: ConnektChannel = Connekt.channel("parity")
        val sub: Subscription = Connekt.onAnyMessage { _ -> }
        sub.cancel()
        assertNotNullState(stateFlow, peersFlow, controller, channel)

        // Both names must use the same default connection in debug and release builds.
        assertSame(stateFlow, ConnektClient.state)
        assertSame(peersFlow, ConnektClient.peers)
        assertSame(controller, ConnektClient.transports)
        assertEquals(Connekt.peerId, ConnektClient.peerId)
        assertEquals(Connekt.isConnected, ConnektClient.isConnected)
        ConnektClient.onAnyMessage { _ -> }.cancel()

        // Nullable getInstance() parity (must accept nullable assignment without mismatch).
        val maybeClient: ConnektClient? = ConnektClient.getInstance()
        maybeClient?.channel("parity")

        val customTransport: TransportClient = object : StreamTransportClient {
            override val kind: TransportKind = TransportKind.RELAY
            override suspend fun connect(): StreamConnection = object : StreamConnection {
                override val input: InputStream = byteArrayOf().inputStream()
                override val output: OutputStream = java.io.ByteArrayOutputStream()
                override fun close() {
                    input.close()
                    output.close()
                }
            }
        }
        assertEquals(TransportKind.RELAY, customTransport.kind)
    }

    private fun assertNotNullState(
        state: StateFlow<ConnectionState>,
        peers: StateFlow<List<PeerInfo>>,
        controller: TransportController,
        channel: ConnektChannel,
    ) {
        assertEquals("parity", channel.name)
        assertNotNull(state.value)
        assertTrue(peers.value.size >= 0)
        assertTrue(controller.cachedLanUrls().size >= 0)
    }

    /**
     * Compile-time API signature verification for methods that require Android Context,
     * active streams, or suspend execution. Must compile cleanly against BOTH modules!
     */
    @Suppress("unused", "UNUSED_VARIABLE")
    private suspend fun compileTimeFullPublicApiSurfaceCheck(
        context: Context,
        customTransports: List<TransportClient>,
        input: InputStream,
        output: OutputStream,
        outbound: OutboundStream,
        inbound: InboundStream,
    ) {
        val c1: ConnektClient = Connekt.init(context, ConnektConfig(), customTransports)
        val c2: ConnektClient = ConnektClient.init(context, customTransports) {
            sessionResumeTimeoutMs = 15_000L
            replayMaxBytes = 4 * 1024 * 1024
            ackStallTimeoutMs = 800L
        }
        val c3: ConnektClient = ConnektClient.init(context, ConnektConfig(), customTransports)
        val c4: ConnektClient = ConnektClient.create(context, ConnektConfig(), customTransports)
        val c5: ConnektClient? = ConnektClient.getInstance()
        c4.start()
        c4.stop()
        val id: String = c4.peerId
        val conn: Boolean = c4.isConnected
        val st: StateFlow<ConnectionState> = c4.state
        val ps: StateFlow<List<PeerInfo>> = c4.peers
        c4.transports.connectLan("wss://example.com/ws")
        c4.transports.disconnectLan()
        val cached: List<String> = c4.transports.cachedLanUrls()
        c4.transports.clearLanCache()
        c4.transports.remove(TransportKind.LAN)
        customTransports.firstOrNull()?.let { c4.transports.register(it) }
        ConnektClient.stop()

        val ch: ConnektChannel = ConnektClient.channel("demo")
        val peers = listOf("a", "b")
        val bytes = byteArrayOf(1)
        val payload = Payload.of("text")
        val p1: Boolean = ch.post(data = bytes)
        val p2: Boolean = ch.post("text")
        val p3: Boolean = ch.post(payload)
        val p4: Boolean = ch.postTo(to = "a", data = bytes)
        val p5: Boolean = ch.postTo(Target.ALL, "text")
        val p6: Boolean = ch.postTo("a", payload)
        val p7: Boolean = ch.postTo(peers, bytes)
        val p8: Boolean = ch.postTo(peers, "text")
        val p9: Boolean = ch.postTo(peers, payload)

        ch.send(bytes)
        ch.send(data = "text")
        ch.send(payload)
        ch.sendTo("a", bytes)
        ch.sendTo(to = "a", data = "text")
        ch.sendTo(Target.ALL, payload)
        ch.sendTo(peers, bytes)
        ch.sendTo(peers, "text")
        ch.sendTo(peers, payload)
        ch.broadcast(bytes)
        ch.broadcast("text")
        ch.broadcast(data = payload)

        val r1: Payload = ch.request()
        val r2: Payload = ch.request(data = "ping", timeoutMs = 1_000L)
        val r3: Payload = ch.request(payload)
        val r4: Payload = ch.request(bytes)
        val r5: Payload = ch.requestTo("a")
        val r6: Payload = ch.requestTo(to = "a", data = "ping", timeoutMs = 1_000L)
        val r7: Payload = ch.requestTo("a", payload)
        val r8: Payload = ch.requestTo("a", bytes)

        ch.requestAsync(onSuccess = {}, onError = {})
        ch.requestAsync(bytes, 1_000L, onSuccess = {}, onError = {})
        ch.requestAsync(data = "ping", onSuccess = {}, onError = {})
        ch.requestAsync(payload, onSuccess = {}, onError = {})
        ch.requestToAsync("a", onSuccess = {}, onError = {})
        ch.requestToAsync("a", bytes, 1_000L, onSuccess = {}, onError = {})
        ch.requestToAsync(to = "a", data = "ping", onSuccess = {}, onError = {})
        ch.requestToAsync("a", payload, onSuccess = {}, onError = {})

        val s1: Subscription = ch.onMessage {}
        val s2: Subscription = ch.onRequest { Payload.EMPTY }
        val s3: Subscription = ch.onStream {}

        val os1: OutboundStream = ch.openStream(Target.PC, mapOf("name" to "f.bin"))
        val os2: OutboundStream = ch.openStream(listOf("a", "b"), mapOf("name" to "f.bin"))
        val sid: Int = outbound.streamId
        val sch: String = outbound.channel
        val closed: Boolean = outbound.isClosed
        outbound.write(ByteArray(1))
        outbound.write("hi")
        outbound.write(Payload.EMPTY)
        val tw1: Boolean = outbound.tryWrite(ByteArray(1))
        val tw2: Boolean = outbound.tryWrite("hi")
        val tw3: Boolean = outbound.tryWrite(Payload.EMPTY)
        val wf: Long = outbound.writeFrom(input, DEFAULT_STREAM_CHUNK_SIZE)
        outbound.abort("err")
        outbound.close()

        val isid: Int = inbound.streamId
        val isrc: String = inbound.src
        val ich: String = inbound.channel
        val imeta: Map<String, String> = inbound.meta
        val ifin: Boolean = inbound.isFinished
        val ichunks: Flow<Payload> = inbound.chunks
        val rt: Long = inbound.readTo(output)
        inbound.reject("no")
        inbound.cancel("stop")
        s1.cancel()
        s2.cancel()
        s3.cancel()
    }
}
