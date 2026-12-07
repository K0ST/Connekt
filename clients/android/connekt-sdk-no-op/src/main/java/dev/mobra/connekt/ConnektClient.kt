package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Release no-op drop-in replacement for `connekt-client`. Performs zero networking or background work.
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
        // Kotlin and the Java-friendly Connekt shortcut share one default connection.
        fun init(
            context: Context,
            extraTransports: List<TransportClient> = emptyList(),
            configure: Connekt.ConfigBuilder.() -> Unit,
        ): ConnektClient = Connekt.init(context, extraTransports, configure)

        fun stop() = Connekt.stop()
        val peerId: String get() = Connekt.peerId
        val isConnected: Boolean get() = Connekt.isConnected
        val state: StateFlow<ConnectionState> get() = Connekt.state
        val peers: StateFlow<List<PeerInfo>> get() = Connekt.peers
        val transports: TransportController get() = Connekt.transports
        fun channel(name: String): ConnektChannel = Connekt.channel(name)
        fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Connekt.onAnyMessage(listener)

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
