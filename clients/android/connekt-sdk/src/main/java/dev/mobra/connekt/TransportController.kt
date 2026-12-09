package dev.mobra.connekt

import android.app.PendingIntent
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.LanWsTransportClient
import dev.mobra.connekt.transport.TransportClient
import dev.mobra.connekt.transport.asFrameTransport

/**
 * Isolated runtime controller for managing underlying transport links without cluttering
 * application messaging APIs.
 */
class TransportController internal constructor(
    private val readTimeoutMsProvider: () -> Int,
    private val replaceFn: (TransportClient) -> Unit,
    private val removeFn: (TransportKind) -> Unit,
    private val cachedLanUrlsFn: () -> List<String> = { emptyList() },
    private val clearLanCacheFn: () -> Unit = {},
    private val pairedHubIdsFn: () -> List<String> = { emptyList() },
    private val forgetHubFn: (String) -> Boolean = { false },
    private val requestUsbPermissionFn: (PendingIntent?) -> Boolean = { false },
) {
    /** Stable Hub IDs paired by a wired connection with this app. */
    fun pairedHubIds(): List<String> = pairedHubIdsFn()

    /** Forget one Hub and close its paired wireless connections, preserving USB. */
    fun forgetHub(hubId: String): Boolean = forgetHubFn(hubId)

    /** Ask Android to grant access to the attached matching accessory after a user tap. */
    @JvmOverloads
    fun requestUsbAccessoryPermission(result: PendingIntent? = null): Boolean = requestUsbPermissionFn(result)

    /** Connects (or switches) the LAN/Relay WebSocket transport using [serverUrl] and caches it for future launches. */
    fun connectLan(serverUrl: String) {
        val trimmed = serverUrl.trim()
        replaceFn(
            LanWsTransportClient(
                serverUrl = trimmed,
                readTimeoutMs = readTimeoutMsProvider(),
            ),
        )
    }

    /** Disconnects and removes the LAN connection. */
    fun disconnectLan() {
        removeFn(TransportKind.LAN)
    }

    /** Returns ordered cached PC LAN WebSocket URLs learned from USB handshakes, QR scans, or discovery. */
    fun cachedLanUrls(): List<String> = cachedLanUrlsFn()

    /** Clears all cached PC LAN WebSocket URLs. */
    fun clearLanCache() {
        clearLanCacheFn()
    }

    /** Registers or replaces any built-in or custom [TransportClient] at runtime. */
    fun register(transport: TransportClient) {
        replaceFn(transport.asFrameTransport())
    }

    /** Disconnects and removes the transport matching [kind] at runtime. */
    fun remove(kind: TransportKind) {
        removeFn(kind)
    }
}
