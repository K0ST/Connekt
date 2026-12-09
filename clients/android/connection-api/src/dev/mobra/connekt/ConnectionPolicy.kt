package dev.mobra.connekt

import java.util.Collections

/** Physical or network transport path. */
enum class Transport(internal val wireName: String) {
    USB("usb"),
    LAN("lan"),
}

/** Explicit LAN endpoint configuration. */
data class LanConfig @JvmOverloads constructor(
    /** Optional explicit LAN/Relay WebSocket URL (e.g. `ws://192.168.1.10:9527/ws`). */
    val url: String? = null,
)

/** Policy controlling whether LAN connections require pairing. */
enum class PairingMode {
    /** LAN connects only to paired Hubs over pinned TLS (`wss://`). */
    REQUIRED,
    /** Prefer paired TLS Hubs, while also allowing unpaired LAN connections. */
    OPTIONAL,
}

/** Pairing bootstrap mechanism used to establish encrypted LAN trust. */
enum class PairingMethod {
    USB,
    CODE,
    APPROVAL,
}

/** Unified LAN pairing policy and bootstrap methods. */
@ConsistentCopyVisibility
data class PairingConfig private constructor(
    val mode: PairingMode,
    val methods: List<PairingMethod>?,
    private val normalized: Boolean,
) {
    @JvmOverloads
    constructor(
        mode: PairingMode = PairingMode.REQUIRED,
        methods: List<PairingMethod>? = null,
    ) : this(
        mode = mode,
        methods = methods?.let { Collections.unmodifiableList(ArrayList(it)) },
        normalized = true,
    )

    fun copy(
        mode: PairingMode = this.mode,
        methods: List<PairingMethod>? = this.methods,
    ): PairingConfig = PairingConfig(mode = mode, methods = methods)

    init {
        if (methods != null) {
            require(methods.distinct().size == methods.size) {
                "pairing.methods must not contain duplicates"
            }
        }
    }
}

/** A LAN Hub discovered on the local network for wireless pairing. */
data class DiscoveredHubInfo(
    val hubId: String,
    val name: String,
    val urls: List<String>,
    val pairingMethods: Set<PairingMethod>,
    val alreadyPaired: Boolean = false,
) {
    val supportsCode: Boolean get() = PairingMethod.CODE in pairingMethods
    val supportsApproval: Boolean get() = PairingMethod.APPROVAL in pairingMethods
}

/** Result returned when wireless pairing completes and credentials are saved. */
data class PairedHub(
    val hubId: String,
    val urls: List<String>,
    val method: PairingMethod,
)

/** Internal wire representation for HELLO / HELLO_ACK negotiation. */
internal class ConnectionPolicy(allow: List<String> = listOf("usb", "lan"), prefer: List<String> = emptyList()) {
    val allow: List<String> = Collections.unmodifiableList(ArrayList(allow))
    val prefer: List<String> = Collections.unmodifiableList(ArrayList(prefer))

    init {
        require(this.allow.isNotEmpty() && this.allow.all { it == "usb" || it == "lan" }) {
            "connection.allow must contain usb, lan, or both"
        }
        require(this.prefer.all { it in this.allow }) { "connection.prefer must be a subset of allow" }
        require(this.allow.distinct() == this.allow && this.prefer.distinct() == this.prefer) {
            "Connection options must not contain duplicates"
        }
    }

    override fun equals(other: Any?): Boolean =
        other is ConnectionPolicy && allow == other.allow && prefer == other.prefer

    override fun hashCode(): Int = 31 * allow.hashCode() + prefer.hashCode()
}

/** Live health and directional performance metrics for one active transport path. */
data class PathInfo(
    val transport: String,
    val group: String,
    val healthy: Boolean,
    val rttMs: Int? = null,
    val jitterMs: Int? = null,
    val txBytesPerSec: Long = 0L,
    val rxBytesPerSec: Long = 0L,
    val queuedBytes: Long = 0L,
)

/** Local connection state. Active and standby use transport names, blocked uses policy names. */
data class ConnectionInfo(
    val status: String = STATUS_DISCONNECTED,
    val active: String? = null,
    val standby: List<String> = emptyList(),
    val blocked: List<String> = emptyList(),
    val reason: String = "disconnected",
    val paths: List<PathInfo> = emptyList(),
) {
    companion object {
        const val STATUS_CONNECTED = "connected"
        const val STATUS_RECOVERING = "recovering"
        const val STATUS_DISCONNECTED = "disconnected"
    }
}
