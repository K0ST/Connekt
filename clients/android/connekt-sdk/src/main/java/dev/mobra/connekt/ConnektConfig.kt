package dev.mobra.connekt

/**
 * Configuration options for [ConnektClient].
 */
data class ConnektConfig(
    /** Enable default ADB reverse loopback transport (`127.0.0.1:<adbReversePort>`). */
    val enableAdb: Boolean = true,
    /** Loopback port forwarded by PC via `adb reverse`. Must match PC `AdbConfig.device_reverse_port`. */
    val adbReversePort: Int = 19527,
    /** Enable LAN WebSocket transport (via [lanServerUrl], USB-delivered hints, or UDP discovery). */
    val enableLan: Boolean = false,
    /** Policy controlling automatic USB-to-Wi-Fi failover when [enableLan] is true. */
    val lanAutoSwitch: LanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
    /** Optional explicit LAN/Relay WebSocket URL (e.g. `ws://192.168.1.10:9527/ws`). */
    val lanServerUrl: String? = null,
    /** Enable automatic UDP probe & broadcast discovery when [enableLan] is true and [lanServerUrl] is null. */
    val enableLanDiscovery: Boolean = true,
    /** Persist and try the last known PC LAN URLs first on cold start before falling back to UDP discovery. */
    val rememberLastLanUrl: Boolean = true,
    /** UDP port listened on for PC Hub discovery beacons. */
    val lanDiscoveryPort: Int = 19528,
    /** Optional custom app display name reported in HELLO. Defaults to application label. */
    val appName: String? = null,
    /** Optional custom reconnect max backoff in milliseconds. */
    val maxReconnectDelayMs: Long = 5_000L,
    /** Handshake timeout in milliseconds. */
    val handshakeTimeoutMs: Long = 5_000L,
    /** Default request timeout in milliseconds. */
    val defaultRequestTimeoutMs: Long = 5_000L,
    /** Socket read timeout in milliseconds to detect half-open connections. */
    val readTimeoutMs: Int = 35_000,
    /** Grace window (ms) keeping active streams/RPCs alive after last physical link closes while reconnecting. */
    val sessionResumeTimeoutMs: Long = 10_000L,
    /** Maximum unacknowledged bytes retained in the outbound failover replay ring buffer (default 4 MiB). */
    val replayMaxBytes: Int = 4 * 1024 * 1024,
    /** Half-open link stall threshold (ms) without ACK progress when a standby backup link is connected. */
    val ackStallTimeoutMs: Long = 800L,
    /** Pluggable logger for SDK diagnostics. */
    val logger: ConnektLogger = AndroidConnektLogger,
)
