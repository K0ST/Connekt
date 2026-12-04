package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Zero-boilerplate global entry point for `adbcom-sdk`.
 *
 * Exposes a clean, minimal top-level surface:
 * - Lifecycle: [init] (optional; auto-initialized via [com.adbcom.sdk.internal.AdbcomInitProvider])
 * - Status: [peerId], [isConnected], [state], [peers]
 * - Transports: [transports] (`connectLan`, `disconnectLan`, `register`, `remove`)
 * - Messaging: [channel] (`post`, `send`, `request`, `onMessage`, `onRequest`) & [onAnyMessage]
 */
object Adbcom {
    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

    /** Mutable DSL builder for configuring [AdbcomConfig]. */
    class ConfigBuilder {
        var enableAdb: Boolean = true
        var adbReversePort: Int = 19527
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
        var logger: AdbcomLogger = AndroidAdbcomLogger

        fun build(): AdbcomConfig = AdbcomConfig(
            enableAdb = enableAdb,
            adbReversePort = adbReversePort,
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
            logger = logger,
        )
    }

    /** Initializes (or overrides auto-init with custom config) and starts the default singleton client. */
    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: AdbcomConfig = AdbcomConfig(),
        extraTransports: List<TransportClient> = emptyList(),
    ): AdbcomClient = AdbcomClient.init(context, config, extraTransports)

    /** Kotlin DSL overload for [init]. */
    fun init(
        context: Context,
        extraTransports: List<TransportClient> = emptyList(),
        configure: ConfigBuilder.() -> Unit,
    ): AdbcomClient = init(context, ConfigBuilder().apply(configure).build(), extraTransports)

    /** Stable routing ID of this app instance, or `""` if not initialized. */
    @JvmStatic
    val peerId: String
        get() = AdbcomClient.getInstance()?.peerId.orEmpty()

    /** Returns `true` if at least one transport link is currently connected to PC Hub. */
    @JvmStatic
    val isConnected: Boolean
        get() = AdbcomClient.getInstance()?.isConnected == true

    /** Real-time connection state flow. */
    @JvmStatic
    val state: StateFlow<ConnectionState>
        get() = AdbcomClient.getInstance()?.state ?: disconnectedState

    /** Live snapshot of all online peers connected to PC Hub. */
    @JvmStatic
    val peers: StateFlow<List<PeerInfo>>
        get() = AdbcomClient.getInstance()?.peers ?: emptyPeers

    /** Isolated runtime controller for managing transport links (`connectLan`, `disconnectLan`, etc.). */
    @JvmStatic
    val transports: TransportController = TransportController(
        readTimeoutMsProvider = { 35_000 },
        replaceFn = { AdbcomClient.getInstance()?.transports?.register(it) },
        removeFn = { AdbcomClient.getInstance()?.transports?.remove(it) },
        rememberLanUrlFn = { AdbcomClient.getInstance()?.rememberLanUrlInternal(it) },
        cachedLanUrlsFn = { AdbcomClient.getInstance()?.transports?.cachedLanUrls().orEmpty() },
        clearLanCacheFn = { AdbcomClient.getInstance()?.transports?.clearLanCache() },
    )

    /** Returns a modular, channel-scoped handle for sending and handling traffic on [name]. */
    @JvmStatic
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name) { AdbcomClient.getInstance() }

    /** Subscribes to all incoming `DATA` messages across every channel (useful for global auditing). */
    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        AdbcomClient.getInstance()?.onAnyMessage(listener) ?: Subscription {}
}
