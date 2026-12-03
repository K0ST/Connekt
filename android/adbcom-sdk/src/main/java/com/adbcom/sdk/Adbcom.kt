package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.protocol.TransportKind
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Zero-boilerplate global facade for `adbcom-sdk`.
 *
 * Auto-initialized via [com.adbcom.sdk.internal.AdbcomInitProvider] with default ADB config.
 * Call [init] explicitly in `Application.onCreate()` to override configuration if needed.
 */
object Adbcom {
    const val PEER_PC: String = AdbcomClient.PEER_PC
    const val PEER_BROADCAST: String = AdbcomClient.PEER_BROADCAST

    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

    /** Mutable DSL builder for configuring [AdbcomConfig]. */
    class ConfigBuilder {
        var enableAdb: Boolean = true
        var adbReversePort: Int = 19527
        var enableLan: Boolean = false
        var lanServerUrl: String? = null
        var enableLanDiscovery: Boolean = true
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
            lanServerUrl = lanServerUrl,
            enableLanDiscovery = enableLanDiscovery,
            lanDiscoveryPort = lanDiscoveryPort,
            appName = appName,
            maxReconnectDelayMs = maxReconnectDelayMs,
            handshakeTimeoutMs = handshakeTimeoutMs,
            defaultRequestTimeoutMs = defaultRequestTimeoutMs,
            readTimeoutMs = readTimeoutMs,
            logger = logger,
        )
    }

    /** Initializes (or reconfigures) and starts the default singleton client. */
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
    ): AdbcomClient {
        val cfg = ConfigBuilder().apply(configure).build()
        return init(context, cfg, extraTransports)
    }

    /** Returns the active default client, or `null` if auto-init was disabled and [init] was not called. */
    @JvmStatic
    fun clientOrNull(): AdbcomClient? = AdbcomClient.getInstance()

    /** Stable routing ID of this app instance, or `""` if not initialized. */
    @JvmStatic
    val peerId: String
        get() = clientOrNull()?.peerId.orEmpty()

    /** Returns `true` if at least one transport link is currently connected to PC Hub. */
    @JvmStatic
    val isConnected: Boolean
        get() = clientOrNull()?.isConnected == true

    /** Real-time connection state flow. */
    @JvmStatic
    val connectionState: StateFlow<ConnectionState>
        get() = clientOrNull()?.connectionState ?: disconnectedState

    /** Live snapshot of all online peers connected to PC Hub. */
    @JvmStatic
    val peers: StateFlow<List<PeerInfo>>
        get() = clientOrNull()?.peers ?: emptyPeers

    /** Returns a modular, channel-scoped handle for sending and handling traffic on [name]. */
    @JvmStatic
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name) { clientOrNull() }

    /** Connects (or replaces) the LAN WebSocket transport at runtime. */
    @JvmStatic
    fun connectLan(serverUrl: String) {
        clientOrNull()?.connectLan(serverUrl)
    }

    /** Disconnects and removes the LAN WebSocket transport at runtime. */
    @JvmStatic
    fun disconnectLan() {
        clientOrNull()?.disconnectLan()
    }

    /** Dynamically replaces or adds a custom [TransportClient] at runtime. */
    @JvmStatic
    fun replaceTransport(transport: TransportClient) {
        clientOrNull()?.replaceTransport(transport)
    }

    /** Removes a transport by [TransportKind] at runtime. */
    @JvmStatic
    fun removeTransport(kind: TransportKind) {
        clientOrNull()?.removeTransport(kind)
    }

    /** Non-blocking fire-and-forget send to [dst]. Returns `false` if offline. */
    @JvmStatic
    fun post(dst: String, channel: String, payload: ByteArray): Boolean =
        clientOrNull()?.post(dst, channel, payload) ?: false

    /** Non-blocking fire-and-forget UTF-8 send to [dst]. Returns `false` if offline. */
    @JvmStatic
    fun postText(dst: String, channel: String, text: String): Boolean =
        clientOrNull()?.postText(dst, channel, text) ?: false

    /** Non-blocking fire-and-forget send to PC Hub (`"pc"`). Returns `false` if offline. */
    @JvmStatic
    fun postToPc(channel: String, payload: ByteArray): Boolean =
        post(PEER_PC, channel, payload)

    /** Non-blocking fire-and-forget UTF-8 send to PC Hub (`"pc"`). Returns `false` if offline. */
    @JvmStatic
    fun postToPc(channel: String, text: String): Boolean =
        postText(PEER_PC, channel, text)

    /** Non-blocking UTF-8 broadcast to all other online peers (`"*"`). Returns `false` if offline. */
    @JvmStatic
    fun broadcast(channel: String, text: String): Boolean =
        postText(PEER_BROADCAST, channel, text)

    /** Subscribes to unidirectional `DATA` messages on [channel]. */
    @JvmStatic
    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit): Subscription =
        clientOrNull()?.onMessage(channel, listener) ?: Subscription {}

    /** Subscribes to all incoming `DATA` messages regardless of channel. */
    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        clientOrNull()?.onAnyMessage(listener) ?: Subscription {}

    /** Registers a suspend `REQ` handler on [channel]. */
    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray): Subscription =
        clientOrNull()?.onRequest(channel, handler) ?: Subscription {}

    /** Suspending send to [dst]. */
    suspend fun send(dst: String, channel: String, payload: ByteArray) {
        val client = clientOrNull()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized")
        client.send(dst, channel, payload)
    }

    /** Suspending UTF-8 send to PC Hub (`"pc"`). */
    suspend fun sendToPc(channel: String, text: String) =
        send(PEER_PC, channel, text.toByteArray(Charsets.UTF_8))

    /** Suspending request-response to [dst]. */
    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray {
        val client = clientOrNull()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized")
        return client.request(dst, channel, payload, timeoutMs)
    }

    /** Suspending UTF-8 request-response to [dst]. */
    suspend fun requestText(
        dst: String,
        channel: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = request(dst, channel, text.toByteArray(Charsets.UTF_8), timeoutMs)
        .toString(Charsets.UTF_8)

    /** Callback-based request for Java or non-coroutine callers. */
    @JvmStatic
    @JvmOverloads
    fun requestAsync(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
        onSuccess: (ByteArray) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        val client = clientOrNull()
        if (client == null) {
            onError(AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized"))
            return
        }
        client.requestAsync(dst, channel, payload, timeoutMs, onSuccess, onError)
    }
}
