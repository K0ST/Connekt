package dev.mobra.connekt

import java.net.URI
import java.util.Collections

/** Low-level transport, discovery, reliability, and diagnostic overrides. */
data class AdvancedConfig @JvmOverloads constructor(
    val adbReversePort: Int? = null,
    val lanDiscoveryPort: Int = 19528,
    val enableLanDiscovery: Boolean = true,
    val rememberLastLanUrl: Boolean = true,
    val maxReconnectDelayMs: Long = 5_000L,
    val handshakeTimeoutMs: Long = 5_000L,
    val readTimeoutMs: Int = 35_000,
    val sessionResumeTimeoutMs: Long = 10_000L,
    val replayMaxBytes: Int = 4 * 1024 * 1024,
    val ackStallTimeoutMs: Long = 800L,
    val maxTransferBytesPerSec: Long = 0L,
    val maxReorderBufferBytes: Long = 8L * 1024L * 1024L,
    val logger: ConnektLogger = AndroidConnektLogger,
) {
    init {
        if (adbReversePort != null) {
            require(adbReversePort in 1..65535) { "advanced.adbReversePort must be within 1..65535" }
        }
        require(lanDiscoveryPort in 1..65535) { "advanced.lanDiscoveryPort must be within 1..65535" }
        require(maxTransferBytesPerSec >= 0L) { "advanced.maxTransferBytesPerSec must be non-negative" }
        require(maxReorderBufferBytes >= 64L * 1024L) { "advanced.maxReorderBufferBytes must be at least 64 KiB" }
    }
}

@ConsistentCopyVisibility
data class ConnektConfig private constructor(
    val appId: String?,
    val appName: String?,
    val transports: List<Transport>?,
    val lan: LanConfig?,
    val pairing: PairingConfig?,
    val usb: UsbConfig?,
    val requestTimeoutMs: Long,
    val advanced: AdvancedConfig,
    private val normalized: Boolean,
) {
    @JvmOverloads
    constructor(
        appId: String? = null,
        appName: String? = null,
        transports: List<Transport>? = null,
        lan: LanConfig? = null,
        pairing: PairingConfig? = null,
        usb: UsbConfig? = null,
        requestTimeoutMs: Long = 5_000L,
        advanced: AdvancedConfig = AdvancedConfig(),
    ) : this(
        appId = appId,
        appName = appName,
        transports = transports?.let { Collections.unmodifiableList(ArrayList(it)) },
        lan = lan,
        pairing = pairing,
        usb = usb,
        requestTimeoutMs = requestTimeoutMs,
        advanced = advanced,
        normalized = true,
    )

    fun copy(
        appId: String? = this.appId,
        appName: String? = this.appName,
        transports: List<Transport>? = this.transports,
        lan: LanConfig? = this.lan,
        pairing: PairingConfig? = this.pairing,
        usb: UsbConfig? = this.usb,
        requestTimeoutMs: Long = this.requestTimeoutMs,
        advanced: AdvancedConfig = this.advanced,
    ): ConnektConfig = ConnektConfig(
        appId = appId,
        appName = appName,
        transports = transports,
        lan = lan,
        pairing = pairing,
        usb = usb,
        requestTimeoutMs = requestTimeoutMs,
        advanced = advanced,
    )

    internal val allowUsb: Boolean
        get() = transports == null || Transport.USB in transports

    internal val allowLan: Boolean
        get() = transports == null || Transport.LAN in transports

    internal val effectivePairing: PairingConfig
        get() = pairing ?: PairingConfig()

    internal val pairingRequired: Boolean
        get() = allowLan && effectivePairing.mode == PairingMode.REQUIRED

    init {
        if (transports != null) {
            require(transports.isNotEmpty() && transports.distinct().size == transports.size) {
                "transports must contain unique entries (USB, LAN, or both)"
            }
        }
        require(requestTimeoutMs > 0L) { "requestTimeoutMs must be positive" }
        if (!allowLan) {
            require(pairing == null) { "pairing requires LAN in transports" }
            require(lan?.url == null) { "lan.url requires LAN in transports" }
        }
        if (!allowUsb) {
            require(usb == null) { "usb requires USB in transports" }
            require(pairing?.methods?.contains(PairingMethod.USB) != true) {
                "pairing.methods entry USB requires USB in transports"
            }
        }
        val explicitUrl = lan?.url?.trim()?.takeIf { it.isNotEmpty() }
        if (explicitUrl != null && pairingRequired && isPlainRemoteWsUrl(explicitUrl)) {
            throw IllegalArgumentException(
                "Non-loopback plaintext ws:// requires pairing = PairingConfig(mode = PairingMode.OPTIONAL)",
            )
        }
    }
}

private fun isPlainRemoteWsUrl(url: String): Boolean {
    return runCatching {
        val uri = URI(url)
        if (!uri.scheme.equals("ws", ignoreCase = true)) return false
        val host = uri.host?.lowercase().orEmpty()
        host != "127.0.0.1" && host != "localhost" && host != "::1" && host != "[::1]"
    }.getOrDefault(false)
}
