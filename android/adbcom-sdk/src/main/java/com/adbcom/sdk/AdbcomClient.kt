package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.internal.IdentityStore
import com.adbcom.sdk.internal.SessionManager
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.protocol.ProtocolConstants
import com.adbcom.sdk.transport.AdbTransportClient
import com.adbcom.sdk.transport.LanWsTransportClient
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.StateFlow

/**
 * Main entry point for integrating `adbcom-sdk` in an Android application.
 */
class AdbcomClient private constructor(
    private val session: SessionManager,
) {
    /** Unique stable routing ID of this App instance across all transports. */
    val peerId: String
        get() = session.identity.peerId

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

    /** Dynamically registers an additional transport (e.g. a user-entered LAN WebSocket URL). */
    fun addTransport(transport: TransportClient) = session.addTransport(transport)

    /** Convenience helper to dynamically connect to a LAN/Relay WebSocket URL at runtime. */
    fun connectLan(serverUrl: String) =
        addTransport(LanWsTransportClient(serverUrl = serverUrl, readTimeoutMs = 35_000))

    /** Registers a callback for unidirectional `DATA` messages arriving on [channel]. */
    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit) =
        session.onMessage(channel, listener)

    /** Unregisters a previously registered message callback for [channel]. */
    fun removeMessageListener(channel: String, listener: (IncomingMessage) -> Unit) =
        session.removeMessageListener(channel, listener)

    /** Registers a callback for all incoming `DATA` messages regardless of channel. */
    fun onAnyMessage(listener: (IncomingMessage) -> Unit) =
        session.onAnyMessage(listener)

    /** Unregisters a previously registered global message callback. */
    fun removeAnyMessageListener(listener: (IncomingMessage) -> Unit) =
        session.removeAnyMessageListener(listener)

    /** Registers a suspend handler for `REQ` commands arriving on [channel]. */
    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray) =
        session.onRequest(channel, handler)

    /** Unregisters the request handler for [channel], returning `true` if one existed. */
    fun removeRequestHandler(channel: String): Boolean =
        session.removeRequestHandler(channel)

    /** Sends a unidirectional `DATA` frame to [dst] (`"pc"`, another `peerId`, or `"*"`). */
    suspend fun send(dst: String, channel: String, payload: ByteArray) =
        session.send(dst, channel, payload)

    /** Convenience helper sending a UTF-8 text payload. */
    suspend fun sendText(dst: String, channel: String, text: String) =
        send(dst, channel, text.toByteArray(Charsets.UTF_8))

    /** Sends a `REQ` frame to [dst] (`"pc"` or another `peerId`) and awaits the response bytes. */
    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray = session.request(dst, channel, payload, timeoutMs)

    /** Convenience helper sending a UTF-8 request and decoding the response as UTF-8. */
    suspend fun requestText(
        dst: String,
        channel: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = request(dst, channel, text.toByteArray(Charsets.UTF_8), timeoutMs)
        .toString(Charsets.UTF_8)

    companion object {
        const val PEER_PC: String = ProtocolConstants.PEER_PC
        const val PEER_BROADCAST: String = ProtocolConstants.PEER_BROADCAST

        @Volatile
        private var defaultInstance: AdbcomClient? = null

        /**
         * Initializes and starts the default singleton [AdbcomClient] instance.
         */
        fun init(
            context: Context,
            config: AdbcomConfig = AdbcomConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): AdbcomClient {
            return defaultInstance ?: synchronized(this) {
                defaultInstance ?: create(context, config, extraTransports).also {
                    defaultInstance = it
                    it.start()
                }
            }
        }

        /**
         * Creates an independent [AdbcomClient] instance without starting it automatically.
         */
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
            return AdbcomClient(SessionManager(identity, config, transports))
        }

        fun getInstance(): AdbcomClient? = defaultInstance
    }
}
