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
 * Release no-op drop-in replacement for `adbcom-sdk`. Performs zero networking or background work.
 */
class AdbcomClient private constructor() {
    val peerId: String = "noop"
    val isConnected: Boolean = false
    val connectionState: StateFlow<ConnectionState> = MutableStateFlow(ConnectionState.Disconnected)
    val peers: StateFlow<List<PeerInfo>> = MutableStateFlow(emptyList())

    fun start() = Unit
    fun stop() = Unit
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name)
    fun replaceTransport(transport: TransportClient) = Unit
    fun removeTransport(kind: TransportKind) = Unit
    fun addTransport(transport: TransportClient) = Unit
    fun connectLan(serverUrl: String) = Unit
    fun disconnectLan() = Unit

    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun removeMessageListener(channel: String, listener: (IncomingMessage) -> Unit) = Unit
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun removeAnyMessageListener(listener: (IncomingMessage) -> Unit) = Unit
    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray): Subscription =
        Subscription {}
    fun removeRequestHandler(channel: String): Boolean = false

    fun post(dst: String, channel: String, payload: ByteArray): Boolean = false
    fun postText(dst: String, channel: String, text: String): Boolean = false
    fun postToPc(channel: String, payload: ByteArray): Boolean = false
    fun postToPc(channel: String, text: String): Boolean = false
    fun broadcast(channel: String, text: String): Boolean = false

    suspend fun send(dst: String, channel: String, payload: ByteArray) = Unit
    suspend fun sendText(dst: String, channel: String, text: String) = Unit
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

    suspend fun requestPcText(
        channel: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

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

    companion object {
        const val PEER_PC: String = "pc"
        const val PEER_BROADCAST: String = "*"

        private val instance = AdbcomClient()

        @JvmStatic
        @JvmOverloads
        fun init(
            context: Context,
            config: AdbcomConfig = AdbcomConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): AdbcomClient = instance

        @JvmStatic
        @JvmOverloads
        fun create(
            context: Context,
            config: AdbcomConfig = AdbcomConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): AdbcomClient = instance

        @JvmStatic
        fun getInstance(): AdbcomClient = instance
    }
}
