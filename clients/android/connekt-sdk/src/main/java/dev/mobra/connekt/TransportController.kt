package dev.mobra.connekt

import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.LanWsTransportClient
import dev.mobra.connekt.transport.TransportClient

/**
 * Isolated runtime controller for managing underlying transport links without cluttering
 * application messaging APIs.
 */
class TransportController internal constructor(
    private val readTimeoutMsProvider: () -> Int,
    private val replaceFn: (TransportClient) -> Unit,
    private val removeFn: (TransportKind) -> Unit,
    private val rememberLanUrlFn: (String) -> Unit = {},
    private val cachedLanUrlsFn: () -> List<String> = { emptyList() },
    private val clearLanCacheFn: () -> Unit = {},
) {
    /** Connects (or switches) the LAN/Relay WebSocket transport using [serverUrl] and caches it for future launches. */
    fun connectLan(serverUrl: String) {
        val trimmed = serverUrl.trim()
        rememberLanUrlFn(trimmed)
        replaceFn(
            LanWsTransportClient(
                serverUrl = trimmed,
                readTimeoutMs = readTimeoutMsProvider(),
                onConnectedUrl = rememberLanUrlFn,
            ),
        )
    }

    /** Disconnects and removes the LAN WebSocket transport. */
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
        replaceFn(transport)
    }

    /** Disconnects and removes the transport matching [kind] at runtime. */
    fun remove(kind: TransportKind) {
        removeFn(kind)
    }
}
