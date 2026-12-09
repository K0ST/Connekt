package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

object Connekt {
    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

    class ConfigBuilder {
        var appId: String? = null
        var appName: String? = null
        var transports: List<Transport>? = null
        var lan: LanConfig? = null
        var pairing: PairingConfig? = null
        var usb: UsbConfig? = null
        var requestTimeoutMs: Long = 5_000L
        var advanced: AdvancedConfig = AdvancedConfig()

        class LanBuilder {
            var url: String? = null
            internal fun build() = LanConfig(url = url)
        }

        class PairingBuilder {
            var mode: PairingMode = PairingMode.REQUIRED
            var methods: List<PairingMethod>? = null
            internal fun build() = PairingConfig(mode = mode, methods = methods)
        }

        class UsbBuilder {
            var mode: UsbMode = UsbMode.AUTO
            var accessory: UsbAccessoryIdentity = UsbAccessoryIdentity()
            internal fun build() = UsbConfig(mode = mode, accessory = accessory)
        }

        class AdvancedBuilder {
            var adbReversePort: Int? = null
            var lanDiscoveryPort: Int = 19528
            var enableLanDiscovery: Boolean = true
            var rememberLastLanUrl: Boolean = true
            var maxReconnectDelayMs: Long = 5_000L
            var handshakeTimeoutMs: Long = 5_000L
            var readTimeoutMs: Int = 35_000
            var sessionResumeTimeoutMs: Long = 10_000L
            var replayMaxBytes: Int = 4 * 1024 * 1024
            var ackStallTimeoutMs: Long = 800L
            var maxTransferBytesPerSec: Long = 0L
            var maxReorderBufferBytes: Long = 8L * 1024L * 1024L
            var logger: ConnektLogger = AndroidConnektLogger

            internal fun build() = AdvancedConfig(
                adbReversePort = adbReversePort,
                lanDiscoveryPort = lanDiscoveryPort,
                enableLanDiscovery = enableLanDiscovery,
                rememberLastLanUrl = rememberLastLanUrl,
                maxReconnectDelayMs = maxReconnectDelayMs,
                handshakeTimeoutMs = handshakeTimeoutMs,
                readTimeoutMs = readTimeoutMs,
                sessionResumeTimeoutMs = sessionResumeTimeoutMs,
                replayMaxBytes = replayMaxBytes,
                ackStallTimeoutMs = ackStallTimeoutMs,
                maxTransferBytesPerSec = maxTransferBytesPerSec,
                maxReorderBufferBytes = maxReorderBufferBytes,
                logger = logger,
            )
        }

        fun lan(configure: LanBuilder.() -> Unit) {
            lan = LanBuilder().apply(configure).build()
        }

        fun pairing(configure: PairingBuilder.() -> Unit) {
            pairing = PairingBuilder().apply(configure).build()
        }

        fun usb(configure: UsbBuilder.() -> Unit) {
            usb = UsbBuilder().apply(configure).build()
        }

        fun advanced(configure: AdvancedBuilder.() -> Unit) {
            advanced = AdvancedBuilder().apply(configure).build()
        }

        fun build(): ConnektConfig = ConnektConfig(
            appId = appId,
            appName = appName,
            transports = transports,
            lan = lan,
            pairing = pairing,
            usb = usb,
            requestTimeoutMs = requestTimeoutMs,
            advanced = advanced,
        )
    }

    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: ConnektConfig? = null,
        extraTransports: List<TransportClient> = emptyList(),
    ): ConnektClient = ConnektClient.init(context, config, extraTransports)

    fun init(
        context: Context,
        extraTransports: List<TransportClient> = emptyList(),
        configure: ConfigBuilder.() -> Unit,
    ): ConnektClient = ConnektClient.init(context, ConfigBuilder().apply(configure).build(), extraTransports)

    @JvmStatic
    fun stop() = Unit

    @JvmStatic
    val peerId: String = "noop"

    @JvmStatic
    val isConnected: Boolean = false

    @JvmStatic
    val connection: ConnectionInfo
        get() = ConnektClient.getInstance()?.connection ?: ConnectionInfo()

    @JvmStatic
    val state: StateFlow<ConnectionState> = disconnectedState

    @JvmStatic
    val peers: StateFlow<List<PeerInfo>> = emptyPeers

    @JvmStatic
    val transports: TransportController = TransportController()

    @JvmStatic
    fun channel(name: String): ConnektChannel = ConnektChannel(name)

    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}

    @JvmStatic
    fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription = Subscription {}

    suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> = emptyList()

    suspend fun pairWithCode(
        codeOrQr: String,
        target: DiscoveredHubInfo? = null,
        timeoutMs: Long = 15_000L,
    ): PairedHub = throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt no-op SDK is active")

    suspend fun requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: ((String) -> Unit)? = null,
        timeoutMs: Long = 65_000L,
    ): PairedHub = throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt no-op SDK is active")
}
