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

object Adbcom {
    const val PEER_PC: String = AdbcomClient.PEER_PC
    const val PEER_BROADCAST: String = AdbcomClient.PEER_BROADCAST

    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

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

        fun build(): AdbcomConfig = AdbcomConfig()
    }

    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: AdbcomConfig = AdbcomConfig(),
        extraTransports: List<TransportClient> = emptyList(),
    ): AdbcomClient = AdbcomClient.init(context, config, extraTransports)

    fun init(
        context: Context,
        extraTransports: List<TransportClient> = emptyList(),
        configure: ConfigBuilder.() -> Unit,
    ): AdbcomClient = AdbcomClient.init(context, ConfigBuilder().apply(configure).build(), extraTransports)

    @JvmStatic
    fun clientOrNull(): AdbcomClient? = AdbcomClient.getInstance()

    @JvmStatic
    val peerId: String = "noop"

    @JvmStatic
    val isConnected: Boolean = false

    @JvmStatic
    val connectionState: StateFlow<ConnectionState> = disconnectedState

    @JvmStatic
    val peers: StateFlow<List<PeerInfo>> = emptyPeers

    @JvmStatic
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name)

    @JvmStatic
    fun connectLan(serverUrl: String) = Unit

    @JvmStatic
    fun disconnectLan() = Unit

    @JvmStatic
    fun replaceTransport(transport: TransportClient) = Unit

    @JvmStatic
    fun removeTransport(kind: TransportKind) = Unit

    @JvmStatic
    fun post(dst: String, channel: String, payload: ByteArray): Boolean = false

    @JvmStatic
    fun postText(dst: String, channel: String, text: String): Boolean = false

    @JvmStatic
    fun postToPc(channel: String, payload: ByteArray): Boolean = false

    @JvmStatic
    fun postToPc(channel: String, text: String): Boolean = false

    @JvmStatic
    fun broadcast(channel: String, text: String): Boolean = false

    @JvmStatic
    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit): Subscription = Subscription {}

    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}

    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray): Subscription =
        Subscription {}

    suspend fun send(dst: String, channel: String, payload: ByteArray) = Unit
    suspend fun sendToPc(channel: String, text: String) = Unit

    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

    suspend fun requestText(
        dst: String,
        channel: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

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
        onError(AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op"))
    }
}
