package dev.mobra.connekt

import android.content.Context
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

object Connekt {
    private val emptyPeers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val disconnectedState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)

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
        var logger: ConnektLogger = AndroidConnektLogger

        fun build(): ConnektConfig = ConnektConfig()
    }

    @JvmStatic
    @JvmOverloads
    fun init(
        context: Context,
        config: ConnektConfig = ConnektConfig(),
        extraTransports: List<TransportClient> = emptyList(),
    ): ConnektClient = ConnektClient.init(context, config, extraTransports)

    fun init(
        context: Context,
        extraTransports: List<TransportClient> = emptyList(),
        configure: ConfigBuilder.() -> Unit,
    ): ConnektClient = ConnektClient.init(context, ConfigBuilder().apply(configure).build(), extraTransports)

    @JvmStatic
    fun stop() = Unit

    @JvmStatic
    val peerId: String = "noop"

    @JvmStatic
    val isConnected: Boolean = false

    @JvmStatic
    val state: StateFlow<ConnectionState> = disconnectedState

    @JvmStatic
    val peers: StateFlow<List<PeerInfo>> = emptyPeers

    @JvmStatic
    val transports: TransportController = TransportController()

    @JvmStatic
    fun channel(name: String): ConnektChannel = ConnektChannel(name)

    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
}
