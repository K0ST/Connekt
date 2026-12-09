package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** Short name for the default [ConnektClient] connection, also usable from Java. */
object Connekt {
    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

    /** Mutable DSL builder for configuring [ConnektConfig]. */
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

    /** Initializes (or overrides auto-init with custom config) and starts the default singleton client. */
    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: ConnektConfig? = null,
        extraTransports: List<TransportClient> = emptyList(),
    ): ConnektClient = ConnektClient.init(context, config, extraTransports)

    /** Kotlin DSL overload for [init]. */
    fun init(
        context: Context,
        extraTransports: List<TransportClient> = emptyList(),
        configure: ConfigBuilder.() -> Unit,
    ): ConnektClient = init(context, ConfigBuilder().apply(configure).build(), extraTransports)

    /** Stops the active singleton client and background transport loops, if initialized. */
    @JvmStatic
    fun stop() {
        ConnektClient.getInstance()?.stop()
    }

    /** Stable routing ID of this app instance, or `""` if not initialized. */
    @JvmStatic
    val peerId: String
        get() = ConnektClient.getInstance()?.peerId.orEmpty()

    /** Returns `true` if at least one transport link is currently connected to PC Hub. */
    @JvmStatic
    val isConnected: Boolean
        get() = ConnektClient.getInstance()?.isConnected == true

    /** Current path and reason for the most recent change. */
    @JvmStatic
    val connection: ConnectionInfo
        get() = ConnektClient.getInstance()?.connection ?: ConnectionInfo()

    @JvmStatic
    val state: StateFlow<ConnectionState>
        get() = ConnektClient.getInstance()?.state ?: disconnectedState

    /** Live snapshot of all online peers connected to PC Hub. */
    @JvmStatic
    val peers: StateFlow<List<PeerInfo>>
        get() = ConnektClient.getInstance()?.peers ?: emptyPeers

    /** Isolated runtime controller for managing transport links (`connectLan`, `disconnectLan`, etc.). */
    @JvmStatic
    val transports: TransportController = TransportController(
        pairedHubIdsFn = { ConnektClient.getInstance()?.transports?.pairedHubIds().orEmpty() },
        forgetHubFn = { id -> ConnektClient.getInstance()?.transports?.forgetHub(id) == true },
        readTimeoutMsProvider = { 35_000 },
        replaceFn = { ConnektClient.getInstance()?.transports?.register(it) },
        removeFn = { ConnektClient.getInstance()?.transports?.remove(it) },
        cachedLanUrlsFn = { ConnektClient.getInstance()?.transports?.cachedLanUrls().orEmpty() },
        clearLanCacheFn = { ConnektClient.getInstance()?.transports?.clearLanCache() },
        requestUsbPermissionFn = { ConnektClient.getInstance()?.transports?.requestUsbAccessoryPermission(it) == true },
    )

    /** Returns a modular, channel-scoped handle for sending and handling traffic on [name]. */
    @JvmStatic
    fun channel(name: String): ConnektChannel = ConnektChannel(name) { ConnektClient.getInstance() }

    /** Subscribes to all incoming `DATA` messages across every channel (useful for global auditing). */
    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        ConnektClient.getInstance()?.onAnyMessage(listener) ?: Subscription {}

    /** Subscribes to live connection and active path changes. */
    @JvmStatic
    fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription =
        ConnektClient.getInstance()?.onConnectionChanged(listener) ?: Subscription {}

    /** Discovers LAN Hubs matching the default client's `appId` for wireless pairing. */
    suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> {
        val client = ConnektClient.getInstance()
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "ConnektClient is not initialized")
        return client.discoverHubs(timeoutMs)
    }

    /** Pairs wirelessly using either a `connekt://pair?...` QR payload or a 6-digit pairing code. */
    suspend fun pairWithCode(
        codeOrQr: String,
        target: DiscoveredHubInfo? = null,
        timeoutMs: Long = 15_000L,
    ): PairedHub {
        val client = ConnektClient.getInstance()
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "ConnektClient is not initialized")
        return client.pairWithCode(codeOrQr, target, timeoutMs)
    }

    /** Requests approval-based wireless pairing with a discovered Hub. */
    suspend fun requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: ((String) -> Unit)? = null,
        timeoutMs: Long = 65_000L,
    ): PairedHub {
        val client = ConnektClient.getInstance()
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "ConnektClient is not initialized")
        return client.requestPairing(hub, onVerificationCode, timeoutMs)
    }
}
