package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.internal.IdentityStore
import com.adbcom.sdk.internal.SessionManager
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.protocol.ProtocolConstants
import com.adbcom.sdk.protocol.TransportKind
import com.adbcom.sdk.transport.AdbTransportClient
import com.adbcom.sdk.transport.LanWsTransportClient
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.StateFlow

/**
 * Main entry point for integrating `adbcom-sdk` in an Android application.
 */
class AdbcomClient private constructor(
    private val session: SessionManager,
    private val config: AdbcomConfig,
) {
    /** Unique stable routing ID of this App instance across all transports. */
    val peerId: String
        get() = session.identity.peerId

    /** Returns `true` if at least one transport link is currently connected. */
    val isConnected: Boolean
        get() = session.isConnected

    /** Real-time connection state across configured transports. */
    val connectionState: StateFlow<ConnectionState>
        get() = session.connectionState

    /** Live snapshot of all online peers connected to the PC Hub. */
    val peers: StateFlow<List<PeerInfo>>
        get() = session.peers

    /** Starts background transport connection loops. Safe to call multiple times. */
    fun start() = session.start()

    /** Stops all active connections and background reconnect loops. */
    fun stop() = session.stop()

    /** Returns a modular, channel-scoped handle for sending and handling traffic on [name]. */
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name) { this }

    /** Registers or replaces a transport of [transport.kind] at runtime. */
    fun replaceTransport(transport: TransportClient) = session.replaceTransport(transport)

    /** Stops and removes any transport of [kind] at runtime. */
    fun removeTransport(kind: TransportKind) = session.removeTransport(kind)

    /** Alias for [replaceTransport]. */
    fun addTransport(transport: TransportClient) = replaceTransport(transport)

    /** Dynamically connects (or switches) the LAN/Relay WebSocket URL at runtime. */
    fun connectLan(serverUrl: String) =
        replaceTransport(
            LanWsTransportClient(
                serverUrl = serverUrl,
                readTimeoutMs = config.readTimeoutMs,
            ),
        )

    /** Disconnects and removes the LAN WebSocket transport at runtime. */
    fun disconnectLan() = removeTransport(TransportKind.LAN)

    /** Registers a callback for unidirectional `DATA` messages arriving on [channel]. */
    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit): Subscription =
        session.onMessage(channel, listener)

    /** Unregisters a previously registered message callback for [channel]. */
    fun removeMessageListener(channel: String, listener: (IncomingMessage) -> Unit) =
        session.removeMessageListener(channel, listener)

    /** Registers a callback for all incoming `DATA` messages regardless of channel. */
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription =
        session.onAnyMessage(listener)

    /** Unregisters a previously registered global message callback. */
    fun removeAnyMessageListener(listener: (IncomingMessage) -> Unit) =
        session.removeAnyMessageListener(listener)

    /** Registers a suspend handler for `REQ` commands arriving on [channel]. */
    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray): Subscription =
        session.onRequest(channel, handler)

    /** Unregisters the request handler for [channel], returning `true` if one existed. */
    fun removeRequestHandler(channel: String): Boolean =
        session.removeRequestHandler(channel)

    /**
     * Non-blocking fire-and-forget send to [dst].
     * Drops the message and returns `false` if offline or outbound queue is full.
     */
    fun post(dst: String, channel: String, payload: ByteArray): Boolean =
        session.post(dst, channel, payload)

    /** Non-blocking UTF-8 text send to [dst]. Returns `false` if offline. */
    fun postText(dst: String, channel: String, text: String): Boolean =
        post(dst, channel, text.toByteArray(Charsets.UTF_8))

    /** Non-blocking fire-and-forget send to PC Hub (`"pc"`). Returns `false` if offline. */
    fun postToPc(channel: String, payload: ByteArray): Boolean =
        post(PEER_PC, channel, payload)

    /** Non-blocking UTF-8 send to PC Hub (`"pc"`). Returns `false` if offline. */
    fun postToPc(channel: String, text: String): Boolean =
        postText(PEER_PC, channel, text)

    /** Non-blocking UTF-8 broadcast to all other online peers (`"*"`). Returns `false` if offline. */
    fun broadcast(channel: String, text: String): Boolean =
        postText(PEER_BROADCAST, channel, text)

    /** Sends a unidirectional `DATA` frame to [dst] (`"pc"`, another `peerId`, or `"*"`). */
    suspend fun send(dst: String, channel: String, payload: ByteArray) =
        session.send(dst, channel, payload)

    /** Convenience helper sending a UTF-8 text payload. */
    suspend fun sendText(dst: String, channel: String, text: String) =
        send(dst, channel, text.toByteArray(Charsets.UTF_8))

    /** Convenience helper sending a UTF-8 text payload to PC Hub (`"pc"`). */
    suspend fun sendToPc(channel: String, text: String) =
        sendText(PEER_PC, channel, text)

    /** Sends a `REQ` frame to [dst] (`"pc"` or another `peerId`) and awaits the response bytes. */
    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): ByteArray = session.request(dst, channel, payload, timeoutMs)

    /** Convenience helper sending a UTF-8 request and decoding the response as UTF-8. */
    suspend fun requestText(
        dst: String,
        channel: String,
        text: String,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): String = request(dst, channel, text.toByteArray(Charsets.UTF_8), timeoutMs)
        .toString(Charsets.UTF_8)

    /** Convenience helper sending a UTF-8 request to PC Hub (`"pc"`). */
    suspend fun requestPcText(
        channel: String,
        text: String,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): String = requestText(PEER_PC, channel, text, timeoutMs)

    /** Callback-based request for Java or non-coroutine callers. */
    @JvmOverloads
    fun requestAsync(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
        onSuccess: (ByteArray) -> Unit,
        onError: (Throwable) -> Unit,
    ) = session.requestAsync(dst, channel, payload, timeoutMs, onSuccess, onError)

    companion object {
        const val PEER_PC: String = ProtocolConstants.PEER_PC
        const val PEER_BROADCAST: String = ProtocolConstants.PEER_BROADCAST

        @Volatile
        private var defaultInstance: AdbcomClient? = null

        @Volatile
        private var autoInitialized: Boolean = false

        /**
         * Internal hook invoked by [com.adbcom.sdk.internal.AdbcomInitProvider].
         * Does nothing if [init] was already called explicitly.
         */
        internal fun initAuto(context: Context, config: AdbcomConfig) {
            synchronized(this) {
                if (defaultInstance != null) return
                defaultInstance = create(context, config).also { it.start() }
                autoInitialized = true
            }
        }

        /**
         * Initializes and starts the default singleton [AdbcomClient] instance.
         *
         * If auto-initialization ran earlier during process startup, calling [init] explicitly
         * cleanly replaces the auto-initialized instance with the caller's custom [config].
         */
        @JvmStatic
        @JvmOverloads
        fun init(
            context: Context,
            config: AdbcomConfig = AdbcomConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): AdbcomClient {
            return synchronized(this) {
                val existing = defaultInstance
                if (existing != null && !autoInitialized) {
                    return existing
                }
                existing?.stop()
                autoInitialized = false
                create(context, config, extraTransports).also {
                    defaultInstance = it
                    it.start()
                }
            }
        }

        /**
         * Creates an independent [AdbcomClient] instance without starting it automatically.
         */
        @JvmStatic
        @JvmOverloads
        fun create(
            context: Context,
            config: AdbcomConfig = AdbcomConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): AdbcomClient {
            val identity = IdentityStore.load(context, config.appName)
            val transports = buildList {
                if (config.enableAdb) {
                    add(
                        AdbTransportClient(
                            port = config.adbReversePort,
                            readTimeoutMs = config.readTimeoutMs,
                        ),
                    )
                }
                if (config.enableLan || config.lanServerUrl != null) {
                    add(
                        LanWsTransportClient(
                            serverUrl = config.lanServerUrl,
                            enableUdpDiscovery = config.enableLanDiscovery,
                            discoveryPort = config.lanDiscoveryPort,
                            readTimeoutMs = config.readTimeoutMs,
                        ),
                    )
                }
                addAll(extraTransports)
            }
            return AdbcomClient(SessionManager(identity, config, transports), config)
        }

        @JvmStatic
        fun getInstance(): AdbcomClient? = defaultInstance
    }
}
