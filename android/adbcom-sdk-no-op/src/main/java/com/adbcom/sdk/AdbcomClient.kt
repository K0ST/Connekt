package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Release no-op drop-in replacement for `adbcom-sdk`. Performs zero networking or background work.
 */
class AdbcomClient private constructor() {
    val peerId: String = "noop"
    val isConnected: Boolean = false
    val state: StateFlow<ConnectionState> = MutableStateFlow(ConnectionState.Disconnected)
    val peers: StateFlow<List<PeerInfo>> = MutableStateFlow(emptyList())
    val transports: TransportController = TransportController()

    fun start() = Unit
    fun stop() = Unit
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name)
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}

    companion object {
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
