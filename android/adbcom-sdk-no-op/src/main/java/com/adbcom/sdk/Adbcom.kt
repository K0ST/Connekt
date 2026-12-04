package com.adbcom.sdk

import android.content.Context
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

object Adbcom {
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
    fun channel(name: String): AdbcomChannel = AdbcomChannel(name)

    @JvmStatic
    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
}
