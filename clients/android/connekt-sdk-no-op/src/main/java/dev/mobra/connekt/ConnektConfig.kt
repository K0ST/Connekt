package dev.mobra.connekt

@ConsistentCopyVisibility
data class ConnektConfig private constructor(
    val enableAdb: Boolean,
    val adbReversePort: Int,
    val enableLan: Boolean,
    val lanAutoSwitch: LanAutoSwitch,
    val lanServerUrl: String?,
    val enableLanDiscovery: Boolean,
    val rememberLastLanUrl: Boolean,
    val lanDiscoveryPort: Int,
    val appName: String?,
    val maxReconnectDelayMs: Long,
    val handshakeTimeoutMs: Long,
    val defaultRequestTimeoutMs: Long,
    val readTimeoutMs: Int,
    val sessionResumeTimeoutMs: Long,
    val replayMaxBytes: Int,
    val ackStallTimeoutMs: Long,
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
