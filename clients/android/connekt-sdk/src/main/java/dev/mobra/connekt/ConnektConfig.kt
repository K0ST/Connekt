package dev.mobra.connekt

/**
 * Configuration options for [ConnektClient].
 */
@ConsistentCopyVisibility
data class ConnektConfig private constructor(
    /** Enable default ADB reverse loopback transport (`127.0.0.1:<adbReversePort>`). */
    val enableAdb: Boolean,
    /** Loopback port forwarded by PC via `adb reverse`. Must match PC `AdbConfig.device_reverse_port`. */
    val adbReversePort: Int,
    /** Enable LAN WebSocket transport (via [lanServerUrl], USB-delivered hints, or UDP discovery). */
    val enableLan: Boolean,
    /** Policy controlling automatic USB-to-Wi-Fi failover when [enableLan] is true. */
    val lanAutoSwitch: LanAutoSwitch,
    /** Optional explicit LAN/Relay WebSocket URL (e.g. `ws://192.168.1.10:9527/ws`). */
    val lanServerUrl: String?,
    /** Enable automatic UDP probe & broadcast discovery when [enableLan] is true and [lanServerUrl] is null. */
    val enableLanDiscovery: Boolean,
    /** Persist and try the last known PC LAN URLs first on cold start before falling back to UDP discovery. */
    val rememberLastLanUrl: Boolean,
    /** UDP port listened on for PC Hub discovery beacons. */
    val lanDiscoveryPort: Int,
    /** Optional custom app display name reported in HELLO. Defaults to application label. */
    val appName: String?,
    /** Optional custom reconnect max backoff in milliseconds. */
    val maxReconnectDelayMs: Long,
    /** Handshake timeout in milliseconds. */
    val handshakeTimeoutMs: Long,
    /** Default request timeout in milliseconds. */
    val defaultRequestTimeoutMs: Long,
    /** Socket read timeout in milliseconds to detect half-open connections. */
    val readTimeoutMs: Int,
    /** Grace window (ms) keeping active streams/RPCs alive after last physical link closes while reconnecting. */
    val sessionResumeTimeoutMs: Long,
    /** Maximum unacknowledged bytes retained in the outbound failover replay ring buffer (default 4 MiB). */
    val replayMaxBytes: Int,
    /** Half-open link stall threshold (ms) without ACK progress when a standby backup link is connected. */
    val ackStallTimeoutMs: Long,
    /** Pluggable logger for SDK diagnostics. */
    val logger: ConnektLogger,
    /** Only connect to Hubs using this ID. Null or blank keeps the default group. */
    val appId: String?,
    private val deriveAdbPort: Boolean,
) {
    @JvmOverloads
    constructor(
        enableAdb: Boolean = true,
        adbReversePort: Int? = null,
        enableLan: Boolean = false,
        lanAutoSwitch: LanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
        lanServerUrl: String? = null,
        enableLanDiscovery: Boolean = true,
        rememberLastLanUrl: Boolean = true,
        lanDiscoveryPort: Int = 19528,
        appName: String? = null,
        maxReconnectDelayMs: Long = 5_000L,
        handshakeTimeoutMs: Long = 5_000L,
        defaultRequestTimeoutMs: Long = 5_000L,
        readTimeoutMs: Int = 35_000,
        sessionResumeTimeoutMs: Long = 10_000L,
        replayMaxBytes: Int = 4 * 1024 * 1024,
        ackStallTimeoutMs: Long = 800L,
        logger: ConnektLogger = AndroidConnektLogger,
        appId: String? = null,
    ) : this(
        enableAdb, adbReversePort ?: defaultAdbPort(appId), enableLan, lanAutoSwitch, lanServerUrl, enableLanDiscovery,
        rememberLastLanUrl, lanDiscoveryPort, appName, maxReconnectDelayMs, handshakeTimeoutMs,
        defaultRequestTimeoutMs, readTimeoutMs, sessionResumeTimeoutMs, replayMaxBytes,
        ackStallTimeoutMs, logger, appId, deriveAdbPort = adbReversePort == null,
    )

    // An implicit USB port follows the app ID, even when copying other options too.
    fun copy(
        enableAdb: Boolean = this.enableAdb,
        adbReversePort: Int? = if (deriveAdbPort) null else this.adbReversePort,
        enableLan: Boolean = this.enableLan,
        lanAutoSwitch: LanAutoSwitch = this.lanAutoSwitch,
        lanServerUrl: String? = this.lanServerUrl,
        enableLanDiscovery: Boolean = this.enableLanDiscovery,
        rememberLastLanUrl: Boolean = this.rememberLastLanUrl,
        lanDiscoveryPort: Int = this.lanDiscoveryPort,
        appName: String? = this.appName,
        maxReconnectDelayMs: Long = this.maxReconnectDelayMs,
        handshakeTimeoutMs: Long = this.handshakeTimeoutMs,
        defaultRequestTimeoutMs: Long = this.defaultRequestTimeoutMs,
        readTimeoutMs: Int = this.readTimeoutMs,
        sessionResumeTimeoutMs: Long = this.sessionResumeTimeoutMs,
        replayMaxBytes: Int = this.replayMaxBytes,
        ackStallTimeoutMs: Long = this.ackStallTimeoutMs,
        logger: ConnektLogger = this.logger,
        appId: String? = this.appId,
    ): ConnektConfig = ConnektConfig(
        enableAdb, adbReversePort, enableLan, lanAutoSwitch, lanServerUrl, enableLanDiscovery,
        rememberLastLanUrl, lanDiscoveryPort, appName, maxReconnectDelayMs, handshakeTimeoutMs,
        defaultRequestTimeoutMs, readTimeoutMs, sessionResumeTimeoutMs, replayMaxBytes,
        ackStallTimeoutMs, logger, appId,
    )
}

// Same 32-bit FNV-1a calculation as the Hub. Port selection is only a hint;
// the handshake also checks the full product ID.
internal fun defaultAdbPort(appId: String?): Int {
    val id = appId.orEmpty().trim()
    if (id.isEmpty()) return 19527
    var hash = 0x811c9dc5u
    for (byte in id.toByteArray(Charsets.UTF_8)) {
        hash = (hash xor byte.toUByte().toUInt()) * 0x01000193u
    }
    return 20000 + (hash % 4000u).toInt() * 11
}
