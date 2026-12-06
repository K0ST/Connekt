package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Release no-op drop-in replacement for `connekt-sdk`. Performs zero networking or background work.
 */
class ConnektClient private constructor() {
    val peerId: String = "noop"
    val isConnected: Boolean = false
    val state: StateFlow<ConnectionState> = MutableStateFlow(ConnectionState.Disconnected)
    val peers: StateFlow<List<PeerInfo>> = MutableStateFlow(emptyList())
    val transports: TransportController = TransportController()

    fun start() = Unit
    fun stop() = Unit
    fun channel(name: String): ConnektChannel = ConnektChannel(name)
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}

    companion object {
        private val instance = ConnektClient()

        @JvmStatic
        @JvmOverloads
        fun init(
            context: Context,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient = instance

        @JvmStatic
        @JvmOverloads
        fun create(
            context: Context,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient = instance

        @JvmStatic
        fun getInstance(): ConnektClient? = instance
    }
}
