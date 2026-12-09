package dev.mobra.connekt

import dev.mobra.connekt.protocol.TransportKind
import java.net.URI
import java.util.Collections

/** Low-level transport, discovery, reliability, and diagnostic overrides. */
data class AdvancedConfig @JvmOverloads constructor(
    /** Override ADB reverse loopback port. Derived from `appId` (or `19527`) when null. */
    val adbReversePort: Int? = null,
    /** UDP port listened on for PC Hub discovery beacons. */
    val lanDiscoveryPort: Int = 19528,
    /** Enable automatic UDP probe and broadcast discovery when `lan.url` is null. */
    val enableLanDiscovery: Boolean = true,
    /** Persist and try last known PC LAN URLs first on cold start before UDP discovery. */
    val rememberLastLanUrl: Boolean = true,
    /** Maximum reconnect backoff in milliseconds. */
    val maxReconnectDelayMs: Long = 5_000L,
    /** Handshake timeout in milliseconds. */
    val handshakeTimeoutMs: Long = 5_000L,
    /** Socket read timeout in milliseconds to detect half-open connections. */
    val readTimeoutMs: Int = 35_000,
    /** Grace window (ms) keeping active streams/RPCs alive after last physical link closes. */
    val sessionResumeTimeoutMs: Long = 10_000L,
    /** Maximum unacknowledged bytes retained in the outbound failover replay ring buffer (default 4 MiB). */
    val replayMaxBytes: Int = 4 * 1024 * 1024,
    /** Half-open link stall threshold (ms) without ACK progress when a standby backup link is connected. */
    val ackStallTimeoutMs: Long = 800L,
    /** Optional outbound file transfer rate cap in bytes/sec (`0` = unlimited). */
    val maxTransferBytesPerSec: Long = 0L,
    /** Maximum in-memory reorder buffer bytes for multipath sequential streams (default 8 MiB). */
    val maxReorderBufferBytes: Long = 8L * 1024L * 1024L,
    /** Pluggable logger for SDK diagnostics. */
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

/**
 * Configuration options for [ConnektClient].
 */
@ConsistentCopyVisibility
data class ConnektConfig private constructor(
    /** Only connect to Hubs using this ID. Null or blank keeps the default group. */
    val appId: String?,
    /** Optional custom app display name reported in HELLO. Defaults to application label. */
    val appName: String?,
    /** Ordered transport paths (`USB`, `LAN`). Null allows both with USB preferred and hot-standby failover. */
    val transports: List<Transport>?,
    /** Optional explicit LAN endpoint settings. */
    val lan: LanConfig?,
    /** Optional LAN pairing policy and bootstrap methods. Defaults to `PairingMode.REQUIRED`. */
    val pairing: PairingConfig?,
    /** Optional Android USB mode and AOA accessory identity. Defaults to `UsbMode.AUTO`. */
    val usb: UsbConfig?,
    /** Default RPC request timeout in milliseconds. */
    val requestTimeoutMs: Long,
    /** Low-level transport, reliability, and diagnostic overrides. */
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

    internal val effectiveUsb: UsbConfig
        get() = usb ?: UsbConfig()

    internal val effectivePairing: PairingConfig
        get() = pairing ?: PairingConfig()

    internal val effectiveAdbPort: Int
        get() = advanced.adbReversePort ?: defaultAdbPort(appId)

    internal val enableAdb: Boolean
        get() = allowUsb && effectiveUsb.mode != UsbMode.AOA

    internal val enableAoa: Boolean
        get() = allowUsb && effectiveUsb.mode != UsbMode.ADB

    internal val enableLan: Boolean
        get() = allowLan

    internal val pairingRequired: Boolean
        get() = allowLan && effectivePairing.mode == PairingMode.REQUIRED

    internal val pairingMethods: List<PairingMethod>
        get() = if (!allowLan) {
            emptyList()
        } else {
            effectivePairing.methods ?: if (allowUsb) {
                listOf(PairingMethod.USB, PairingMethod.CODE, PairingMethod.APPROVAL)
            } else {
                listOf(PairingMethod.CODE, PairingMethod.APPROVAL)
            }
        }

    internal val wireConnectionPolicy: ConnectionPolicy?
        get() = transports?.let { list ->
            val names = list.map { it.wireName }
            ConnectionPolicy(allow = names, prefer = if (names.size > 1) names else emptyList())
        }

    internal fun allowsTransportKind(kind: TransportKind): Boolean {
        if (kind == TransportKind.ADB && effectiveUsb.mode == UsbMode.AOA) return false
        if (kind == TransportKind.AOA && effectiveUsb.mode == UsbMode.ADB) return false
        val policy = wireConnectionPolicy ?: return true
        return kind.policyFamily in policy.allow
    }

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
