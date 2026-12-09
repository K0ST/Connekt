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
    val connection: ConnectionInfo = ConnectionInfo()
    val state: StateFlow<ConnectionState> = MutableStateFlow(ConnectionState.Disconnected)
    val peers: StateFlow<List<PeerInfo>> = MutableStateFlow(emptyList())
    val transports: TransportController = TransportController()

    fun start() = Unit
    fun stop() = Unit
    fun channel(name: String): ConnektChannel = ConnektChannel(name)
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription = Subscription {}
    suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> = emptyList()
    suspend fun pairWithCode(
        codeOrQr: String,
        target: DiscoveredHubInfo? = null,
        timeoutMs: Long = 15_000L,
    ): PairedHub = throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt no-op SDK is active")
    suspend fun requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: ((String) -> Unit)? = null,
        timeoutMs: Long = 65_000L,
    ): PairedHub = throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt no-op SDK is active")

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
        val connection: ConnectionInfo get() = Connekt.connection
        val state: StateFlow<ConnectionState> get() = Connekt.state
        val peers: StateFlow<List<PeerInfo>> get() = Connekt.peers
        val transports: TransportController get() = Connekt.transports
        fun channel(name: String): ConnektChannel = Connekt.channel(name)
        fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Connekt.onAnyMessage(listener)
        fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription = Connekt.onConnectionChanged(listener)
        suspend fun discoverHubs(timeoutMs: Long = 2_500L): List<DiscoveredHubInfo> = Connekt.discoverHubs(timeoutMs)
        suspend fun pairWithCode(
            codeOrQr: String,
            target: DiscoveredHubInfo? = null,
            timeoutMs: Long = 15_000L,
        ): PairedHub = Connekt.pairWithCode(codeOrQr, target, timeoutMs)
        suspend fun requestPairing(
            hub: DiscoveredHubInfo,
            onVerificationCode: ((String) -> Unit)? = null,
            timeoutMs: Long = 65_000L,
        ): PairedHub = Connekt.requestPairing(hub, onVerificationCode, timeoutMs)

        private val instance = ConnektClient()

        @JvmStatic
        @JvmOverloads
        fun init(
            context: Context,
            config: ConnektConfig? = null,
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
        @JvmOverloads
        fun createNamed(
            context: Context,
            instanceName: String,
            config: ConnektConfig = ConnektConfig(),
            extraTransports: List<TransportClient> = emptyList(),
        ): ConnektClient = instance

        @JvmStatic
        fun getInstance(): ConnektClient? = instance
    }
}
