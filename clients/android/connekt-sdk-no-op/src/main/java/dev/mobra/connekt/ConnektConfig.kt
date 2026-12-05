package dev.mobra.connekt

data class ConnektConfig(
    val enableAdb: Boolean = true,
    val adbReversePort: Int = 19527,
    val enableLan: Boolean = false,
    val lanAutoSwitch: LanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
    val lanServerUrl: String? = null,
    val enableLanDiscovery: Boolean = true,
    val rememberLastLanUrl: Boolean = true,
    val lanDiscoveryPort: Int = 19528,
    val appName: String? = null,
    val maxReconnectDelayMs: Long = 5_000L,
    val handshakeTimeoutMs: Long = 5_000L,
    val defaultRequestTimeoutMs: Long = 5_000L,
    val readTimeoutMs: Int = 35_000,
    val logger: ConnektLogger = AndroidConnektLogger,
)
