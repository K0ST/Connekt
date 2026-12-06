package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Zero-boilerplate global entry point for `connekt-sdk`.
 *
 * Exposes a clean, minimal top-level surface:
 * - Lifecycle: [init] (optional; auto-initialized via [dev.mobra.connekt.internal.ConnektInitProvider])
 * - Status: [peerId], [isConnected], [state], [peers]
 * - Transports: [transports] (`connectLan`, `disconnectLan`, `register`, `remove`)
 * - Messaging: [channel] (`post`, `send`, `request`, `onMessage`, `onRequest`) & [onAnyMessage]
 */
object Connekt {
    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

    /** Mutable DSL builder for configuring [ConnektConfig]. */
    class ConfigBuilder {
        var enableAdb: Boolean = true
        var appId: String? = null
        private var explicitAdbPort: Int? = null
        var adbReversePort: Int
            get() = explicitAdbPort ?: defaultAdbPort(appId)
            set(value) { explicitAdbPort = value }
        var enableLan: Boolean = false
        var lanAutoSwitch: LanAutoSwitch = LanAutoSwitch.HOT_STANDBY
        var lanServerUrl: String? = null
        var enableLanDiscovery: Boolean = true
        var rememberLastLanUrl: Boolean = true
        var lanDiscoveryPort: Int = 19528
        var appName: String? = null
        var maxReconnectDelayMs: Long = 5_000L
        var handshakeTimeoutMs: Long = 5_000L
        var defaultRequestTimeoutMs: Long = 5_000L
        var readTimeoutMs: Int = 35_000
        var sessionResumeTimeoutMs: Long = 10_000L
        var replayMaxBytes: Int = 4 * 1024 * 1024
        var ackStallTimeoutMs: Long = 800L
        var logger: ConnektLogger = AndroidConnektLogger

        fun build(): ConnektConfig = ConnektConfig(
            enableAdb = enableAdb,
            appId = appId,
            adbReversePort = explicitAdbPort,
            enableLan = enableLan,
            lanAutoSwitch = lanAutoSwitch,
            lanServerUrl = lanServerUrl,
            enableLanDiscovery = enableLanDiscovery,
            rememberLastLanUrl = rememberLastLanUrl,
            lanDiscoveryPort = lanDiscoveryPort,
            appName = appName,
            maxReconnectDelayMs = maxReconnectDelayMs,
            handshakeTimeoutMs = handshakeTimeoutMs,
            defaultRequestTimeoutMs = defaultRequestTimeoutMs,
            readTimeoutMs = readTimeoutMs,
            sessionResumeTimeoutMs = sessionResumeTimeoutMs,
            replayMaxBytes = replayMaxBytes,
            ackStallTimeoutMs = ackStallTimeoutMs,
            logger = logger,
        )
    }

    /** Initializes (or overrides auto-init with custom config) and starts the default singleton client. */
    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: ConnektConfig = ConnektConfig(),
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

    /** Real-time connection state flow. */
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
        readTimeoutMsProvider = { 35_000 },
        replaceFn = { ConnektClient.getInstance()?.transports?.register(it) },
        removeFn = { ConnektClient.getInstance()?.transports?.remove(it) },
        cachedLanUrlsFn = { ConnektClient.getInstance()?.transports?.cachedLanUrls().orEmpty() },
        clearLanCacheFn = { ConnektClient.getInstance()?.transports?.clearLanCache() },
    )

    /** Returns a modular, channel-scoped handle for sending and handling traffic on [name]. */
    @JvmStatic
    fun channel(name: String): ConnektChannel = ConnektChannel(name) { ConnektClient.getInstance() }

    /** Subscribes to all incoming `DATA` messages across every channel (useful for global auditing). */
    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        ConnektClient.getInstance()?.onAnyMessage(listener) ?: Subscription {}
}
