package dev.mobra.connekt.parity

import android.content.Context
import android.net.Uri
import dev.mobra.connekt.DiscoveredHubInfo
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.FileReceipt
import dev.mobra.connekt.FileResult
import dev.mobra.connekt.FileSegment
import dev.mobra.connekt.FileSegmentState
import dev.mobra.connekt.FileSendOptions
import dev.mobra.connekt.PairedHub
import dev.mobra.connekt.PathTransferStats
import java.io.File
import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.AndroidConnektLogger
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.ConnektChannel
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnektLogger
import dev.mobra.connekt.ConnectionInfo
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.LanConfig
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.PairingConfig
import dev.mobra.connekt.PairingMethod
import dev.mobra.connekt.PairingMode
import dev.mobra.connekt.PathInfo
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Subscription
import dev.mobra.connekt.Target
import dev.mobra.connekt.Transport
import dev.mobra.connekt.TransportController
import dev.mobra.connekt.UsbAccessoryIdentity
import dev.mobra.connekt.UsbConfig
import dev.mobra.connekt.UsbMode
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
import org.junit.Assert.assertNull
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
    fun usbSelectionAndPairingAreSharedByBothBuilds() {
        val usbCfg = UsbConfig(UsbMode.AOA, UsbAccessoryIdentity("Example", "Desktop"))
        val config = Connekt.ConfigBuilder().apply {
            transports = listOf(Transport.USB)
            usb = usbCfg
        }.build()
        assertEquals(usbCfg, config.usb)
        assertEquals(listOf(Transport.USB), config.transports)
        assertNull(ConnektConfig().transports)
        assertNull(ConnektConfig().pairing)
        assertEquals(
            PairingMode.OPTIONAL,
            Connekt.ConfigBuilder().apply { pairing { mode = PairingMode.OPTIONAL } }.build().copy(appName = "test").pairing?.mode,
        )
        assertEquals(UsbMode.AUTO, UsbConfig().mode)
        for (name in listOf(" ", "x\u0000y", "\u754c".repeat(86))) {
            assertEquals(true, runCatching { UsbAccessoryIdentity(model = name) }.isFailure)
        }
    }

    @Test
    fun transportListAndDiagnosticsAreSharedByBothBuilds() {
        val input = mutableListOf(Transport.LAN)
        val config = Connekt.ConfigBuilder().apply { transports = input }.build()
        input.add(Transport.USB)
        assertEquals(listOf(Transport.LAN), config.transports)
        assertEquals(listOf(Transport.LAN), config.copy(appName = "copy").transports)
        val usb = config.copy(transports = listOf(Transport.USB))
        assertEquals(listOf(Transport.USB), usb.transports)
        assertEquals(ConnektConfig(), ConnektConfig(transports = listOf(Transport.LAN)).copy(transports = null))
        assertEquals(ConnectionInfo(), ConnektClient.connection)
        assertEquals(ConnectionInfo(), Connekt.connection)
        ConnektClient.getInstance()?.let { assertEquals(ConnectionInfo(), it.connection) }
        val samplePath = PathInfo(transport = "adb", group = "usb", healthy = true, rttMs = 2)
        assertEquals("usb", samplePath.group)
        Connekt.onConnectionChanged {}.cancel()
        ConnektClient.onConnectionChanged {}.cancel()
    }

    @Test
    fun invalidOrContradictoryConfigIsRejectedBeforeStartup() {
        fun invalid(block: () -> Unit) {
            assertTrue(runCatching(block).exceptionOrNull() is IllegalArgumentException)
        }
        invalid { ConnektConfig(transports = emptyList()) }
        invalid { ConnektConfig(transports = listOf(Transport.USB, Transport.USB)) }
        invalid { ConnektConfig(transports = listOf(Transport.USB), pairing = PairingConfig()) }
        invalid { ConnektConfig(transports = listOf(Transport.USB), lan = LanConfig(url = "wss://host/ws")) }
        invalid { ConnektConfig(transports = listOf(Transport.LAN), usb = UsbConfig()) }
        invalid { ConnektConfig(transports = listOf(Transport.LAN), pairing = PairingConfig(methods = listOf(PairingMethod.USB))) }
        invalid { PairingConfig(methods = listOf(PairingMethod.USB, PairingMethod.USB)) }
        invalid { PairingConfig(methods = listOf(PairingMethod.CODE, PairingMethod.CODE)) }
        assertEquals(
            listOf(PairingMethod.CODE, PairingMethod.APPROVAL),
            ConnektConfig(
                transports = listOf(Transport.LAN),
                pairing = PairingConfig(methods = listOf(PairingMethod.CODE, PairingMethod.APPROVAL)),
            ).pairing?.methods,
        )
        invalid { ConnektConfig(lan = LanConfig(url = "ws://192.168.1.10:9527/ws")) }
        invalid { ConnektConfig(requestTimeoutMs = 0L) }
        invalid { AdvancedConfig(adbReversePort = 70_000) }
        invalid { AdvancedConfig(maxTransferBytesPerSec = -1L) }
        invalid { AdvancedConfig(maxReorderBufferBytes = 1024L) }
        invalid { FileSendOptions(timeoutMs = 0L) }
        invalid { FileSendOptions(maxBytesPerSec = -1L) }
        // Loopback ws:// and OPTIONAL remote ws:// are valid.
        assertEquals("ws://127.0.0.1:9527/ws", ConnektConfig(lan = LanConfig(url = "ws://127.0.0.1:9527/ws")).lan?.url)
        assertEquals(
            PairingMode.OPTIONAL,
            ConnektConfig(lan = LanConfig(url = "ws://192.168.1.10:9527/ws"), pairing = PairingConfig(mode = PairingMode.OPTIONAL)).pairing?.mode,
        )
    }


    @Suppress("unused", "UNUSED_VARIABLE")
    private suspend fun fileContract(ch: ConnektChannel, file: File, uri: Uri) {
        val metadata = mapOf("usage" to "avatar")
        val options = FileSendOptions(
            id = "opt-id",
            name = "opt.bin",
            mime = "application/octet-stream",
            timeoutMs = 45_000L,
            meta = metadata,
            maxBytesPerSec = 512L * 1024L,
            onProgress = { p -> p.bytes },
        )
        val single: FileReceipt = ch.sendFile(file, id = "capture", meta = metadata) { it.totalBytes }
        val singleOpt: FileReceipt = ch.sendFile(file, options)
        val named: FileReceipt = ch.sendFileTo("peer", file, name = "image", mime = "image/png")
        val namedOpt: FileReceipt = ch.sendFileTo("peer", file, options)
        val group: List<FileResult> = ch.sendFileTo(listOf("a", "b"), file, timeoutMs = 42_000L) {
            if (it.peerId == "a") it.cancel()
        }
        val groupOpt: List<FileResult> = ch.sendFileTo(listOf("a", "b"), file, options)
        val all: List<FileResult> = ch.broadcastFile(file)
        val allOpt: List<FileResult> = ch.broadcastFile(file, options)
        val fromPicker: FileReceipt = ch.sendFile(uri)
        val fromPickerOpt: FileReceipt = ch.sendFile(uri, options)
        val toOne: FileReceipt = ch.sendFileTo("peer", uri)
        val toOneOpt: FileReceipt = ch.sendFileTo("peer", uri, options)
        val toMany: List<FileResult> = ch.sendFileTo(listOf("a", "b"), uri)
        val toManyOpt: List<FileResult> = ch.sendFileTo(listOf("a", "b"), uri, options)
        val toAll: List<FileResult> = ch.broadcastFile(uri, meta = metadata)
        val toAllOpt: List<FileResult> = ch.broadcastFile(uri, options)
        val sub: Subscription = ch.onFile {
            val chName: String = it.channel
            val meta: Map<String, String> = it.meta
            when (meta["mode"]) {
                "default" -> { val result: File = it.save(maxBytes = 1234) }
                "atomic" -> { val result: File = it.saveAtomically(maxBytes = 1234) { p -> p.stage } }
                "directory" -> { val result: File = it.saveTo(file, maxBytes = 1234) }
                "directory-atomic" -> { val result: File = it.saveToAtomically(file, maxBytes = 1234) }
                "file" -> { val result: File = it.saveAs(file, maxBytes = 1234) }
                "file-atomic" -> { val result: File = it.saveAsAtomically(file, maxBytes = 1234) }
                "uri" -> { val result: Uri = it.saveAs(uri, maxBytes = 1234) }
                else -> it.reject("Unexpected sender on $chName")
            }
        }
        sub.cancel()
    }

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
    fun configConstructorAndDslBuilderSupportAllFieldsIncludingAdvancedOptions() {
        val customLogger: ConnektLogger = NoopConnektLogger

        val named = ConnektConfig(
            appId = "com.example.a",
            appName = "ParityApp",
            transports = listOf(Transport.USB, Transport.LAN),
            lan = LanConfig(url = "wss://192.168.1.50:9527/ws"),
            pairing = PairingConfig(mode = PairingMode.REQUIRED, methods = listOf(PairingMethod.USB)),
            usb = UsbConfig(mode = UsbMode.AUTO, accessory = UsbAccessoryIdentity("Acme", "Hub")),
            requestTimeoutMs = 6_000L,
            advanced = AdvancedConfig(
                adbReversePort = 19529,
                lanDiscoveryPort = 19530,
                enableLanDiscovery = false,
                rememberLastLanUrl = false,
                maxReconnectDelayMs = 8_000L,
                handshakeTimeoutMs = 4_000L,
                readTimeoutMs = 45_000,
                sessionResumeTimeoutMs = 15_000L,
                replayMaxBytes = 8 * 1024 * 1024,
                ackStallTimeoutMs = 1_200L,
                maxTransferBytesPerSec = 2L * 1024L * 1024L,
                maxReorderBufferBytes = 16L * 1024L * 1024L,
                logger = customLogger,
            ),
        )
        assertEquals(6_000L, named.requestTimeoutMs)
        assertEquals(15_000L, named.advanced.sessionResumeTimeoutMs)
        assertEquals(8 * 1024 * 1024, named.advanced.replayMaxBytes)
        assertEquals(1_200L, named.advanced.ackStallTimeoutMs)
        assertEquals(2L * 1024L * 1024L, named.advanced.maxTransferBytesPerSec)
        assertEquals(16L * 1024L * 1024L, named.advanced.maxReorderBufferBytes)
        assertEquals("ParityApp", named.appName)

        // Positional construction verifies exact parameter ordering parity.
        val positional = ConnektConfig(
            "com.example.a",
            "Positional",
            listOf(Transport.LAN),
            LanConfig("wss://10.0.0.1:9527/ws"),
            PairingConfig(PairingMode.OPTIONAL),
            null,
            5_000L,
            AdvancedConfig(),
        )
        assertEquals(10_000L, positional.advanced.sessionResumeTimeoutMs)
        assertEquals(4 * 1024 * 1024, positional.advanced.replayMaxBytes)
        assertEquals(800L, positional.advanced.ackStallTimeoutMs)
        assertEquals(0L, positional.advanced.maxTransferBytesPerSec)
        assertEquals(8L * 1024L * 1024L, positional.advanced.maxReorderBufferBytes)

        // DSL ConfigBuilder mirrors every ConnektConfig option.
        val built = Connekt.ConfigBuilder().apply {
            appId = "com.example.a"
            appName = "DslApp"
            transports = listOf(Transport.USB, Transport.LAN)
            lan { url = "ws://10.0.0.1:9527/ws" }
            pairing { mode = PairingMode.OPTIONAL }
            usb {
                mode = UsbMode.AUTO
                accessory = UsbAccessoryIdentity("Connekt", "Connekt Hub")
            }
            requestTimeoutMs = 7_000L
            advanced {
                adbReversePort = 19527
                enableLanDiscovery = true
                rememberLastLanUrl = true
                lanDiscoveryPort = 19528
                maxReconnectDelayMs = 3_000L
                handshakeTimeoutMs = 2_000L
                readTimeoutMs = 20_000
                sessionResumeTimeoutMs = 12_000L
                replayMaxBytes = 2 * 1024 * 1024
                ackStallTimeoutMs = 600L
                maxTransferBytesPerSec = 512L * 1024L
                maxReorderBufferBytes = 4L * 1024L * 1024L
                logger = NoopConnektLogger
            }
        }.build()
        assertEquals(7_000L, built.requestTimeoutMs)
        assertEquals(12_000L, built.advanced.sessionResumeTimeoutMs)
        assertEquals(2 * 1024 * 1024, built.advanced.replayMaxBytes)
        assertEquals(600L, built.advanced.ackStallTimeoutMs)
        assertEquals(512L * 1024L, built.advanced.maxTransferBytesPerSec)
        assertEquals(4L * 1024L * 1024L, built.advanced.maxReorderBufferBytes)
        assertEquals("DslApp", built.appName)
    }

    @Test
    fun coreValueTypesErrorsPayloadsAndProtocolModelsMatchAcrossModules() {
        assertEquals("pc", Target.PC)
        assertEquals("*", Target.ALL)
        assertEquals(64 * 1024, DEFAULT_STREAM_CHUNK_SIZE)

        // All 14 ErrorCode entries + companion fromWire().
        val allCodes = listOf(
            ErrorCode.PEER_OFFLINE,
            ErrorCode.TIMEOUT,
            ErrorCode.NO_HANDLER,
            ErrorCode.HANDLER_ERROR,
            ErrorCode.INVALID_REQUEST,
            ErrorCode.PERMISSION_DENIED,
            ErrorCode.INSUFFICIENT_STORAGE,
            ErrorCode.DESTINATION_UNAVAILABLE,
            ErrorCode.STORAGE_UNSUPPORTED,
            ErrorCode.QUEUE_FULL,
            ErrorCode.CONFIRMATION_UNKNOWN,
            ErrorCode.INTERNAL_ERROR,
            ErrorCode.STREAM_REJECTED,
            ErrorCode.STREAM_CANCELLED,
        )
        assertEquals(14, ErrorCode.entries.size)
        assertEquals(ErrorCode.entries.toSet(), allCodes.toSet())
        for (code in allCodes) {
            assertEquals(code, ErrorCode.fromWire(code.wireName))
        }
        assertEquals(ErrorCode.INTERNAL_ERROR, ErrorCode.fromWire("UNKNOWN_CODE"))

        // FileProgress, FileResult, and ConnectionInfo companion constants & file transfer models.
        assertEquals("queued", FileProgress.STAGE_QUEUED)
        assertEquals("sending", FileProgress.STAGE_SENDING)
        assertEquals("confirming", FileProgress.STAGE_CONFIRMING)
        assertEquals("saved", FileProgress.STAGE_SAVED)

        assertEquals("saved", FileResult.STATUS_SAVED)
        assertEquals("rejected", FileResult.STATUS_REJECTED)
        assertEquals("cancelled", FileResult.STATUS_CANCELLED)
        assertEquals("failed", FileResult.STATUS_FAILED)
        assertEquals("unconfirmed", FileResult.STATUS_UNCONFIRMED)

        assertEquals("connected", ConnectionInfo.STATUS_CONNECTED)
        assertEquals("recovering", ConnectionInfo.STATUS_RECOVERING)
        assertEquals("disconnected", ConnectionInfo.STATUS_DISCONNECTED)
        assertEquals(ConnectionInfo.STATUS_DISCONNECTED, ConnectionInfo().status)

        val statsDefault = PathTransferStats(bytes = 512L)
        assertEquals(0L, statsDefault.bytesPerSec)
        val statsActive = PathTransferStats(bytes = 1024L, bytesPerSec = 4096L)
        assertEquals(4096L, statsActive.bytesPerSec)

        assertEquals(3, FileSegmentState.entries.size)
        val segResumed = FileSegment(0L, 256L, "resumed", FileSegmentState.RESUMED)
        val segDone = FileSegment(256L, 512L, "usb", FileSegmentState.DONE)
        val segActive = FileSegment(512L, 1024L, "lan", FileSegmentState.ACTIVE)
        val progress = FileProgress(
            peerId = Target.PC,
            stage = FileProgress.STAGE_SENDING,
            bytes = 512L,
            totalBytes = 1024L,
            resumedBytes = 256L,
            byPath = mapOf("usb" to statsActive),
            segments = listOf(segResumed, segDone, segActive),
        )
        assertEquals(3, progress.segments.size)
        assertEquals(statsActive, progress.byPath["usb"])

        val optsDefault = FileSendOptions()
        assertEquals(30_000L, optsDefault.timeoutMs)
        assertNull(optsDefault.maxBytesPerSec)
        val optsCustom = FileSendOptions(
            id = "f1",
            name = "doc.pdf",
            mime = "application/pdf",
            timeoutMs = 10_000L,
            meta = mapOf("k" to "v"),
            maxBytesPerSec = 0L,
            onProgress = { _ -> },
        )
        assertEquals("f1", optsCustom.id)
        assertEquals(0L, optsCustom.maxBytesPerSec)

        val hub = DiscoveredHubInfo(
            hubId = "hub-1",
            name = "Studio Mac",
            urls = listOf("wss://192.168.1.5:9527/ws"),
            pairingMethods = setOf(PairingMethod.CODE, PairingMethod.APPROVAL),
            alreadyPaired = false,
        )
        assertTrue(hub.supportsCode)
        assertTrue(hub.supportsApproval)
        val paired = PairedHub(hubId = "hub-1", urls = hub.urls, method = PairingMethod.CODE)
        assertEquals(PairingMethod.CODE, paired.method)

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

        val customTransport: StreamTransportClient = object : StreamTransportClient {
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
        assertNull(customTransport.physicalGroup)

        val groupedTransport: StreamTransportClient = object : StreamTransportClient {
            override val kind: TransportKind = TransportKind("radio")
            override val physicalGroup: String = "radio-a"
            override suspend fun connect(): StreamConnection = customTransport.connect()
        }
        assertEquals("radio-a", groupedTransport.physicalGroup)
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
            advanced {
                sessionResumeTimeoutMs = 15_000L
                replayMaxBytes = 4 * 1024 * 1024
                ackStallTimeoutMs = 800L
            }
        }
        val c3: ConnektClient = ConnektClient.init(context, ConnektConfig(), customTransports)
        val c4: ConnektClient = ConnektClient.create(context, ConnektConfig(), customTransports)
        ConnektClient.createNamed(context, "secondary", ConnektConfig(), customTransports)
        val c5: ConnektClient? = ConnektClient.getInstance()
        c4.start()
        c4.stop()
        val id: String = c4.peerId
        val conn: Boolean = c4.isConnected
        val st: StateFlow<ConnectionState> = c4.state
        val ps: StateFlow<List<PeerInfo>> = c4.peers
        c4.transports.requestUsbAccessoryPermission()
        c4.transports.requestUsbAccessoryPermission(null)
        c4.transports.pairedHubIds()
        c4.transports.forgetHub("hub-id")
        c4.transports.connectLan("wss://example.com/ws")
        c4.transports.disconnectLan()
        val cached: List<String> = c4.transports.cachedLanUrls()
        c4.transports.clearLanCache()
        c4.transports.remove(TransportKind.LAN)
        customTransports.firstOrNull()?.let { c4.transports.register(it) }
        val discovered1: List<DiscoveredHubInfo> = c4.discoverHubs(1_500L)
        val discovered2: List<DiscoveredHubInfo> = Connekt.discoverHubs()
        val discovered3: List<DiscoveredHubInfo> = ConnektClient.discoverHubs(2_000L)
        val hub = discovered1.first()
        val pHub1: PairedHub = c4.pairWithCode("123456", target = hub, timeoutMs = 10_000L)
        val pHub2: PairedHub = Connekt.pairWithCode("connekt://pair?h=1")
        val pHub3: PairedHub = ConnektClient.pairWithCode("123456", hub, 5_000L)
        val aHub1: PairedHub = c4.requestPairing(hub, onVerificationCode = { _ -> }, timeoutMs = 30_000L)
        val aHub2: PairedHub = Connekt.requestPairing(hub)
        val aHub3: PairedHub = ConnektClient.requestPairing(hub, { _ -> }, 45_000L)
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
