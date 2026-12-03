package com.adbcom.sdk

import com.adbcom.sdk.protocol.TransportKind
import com.adbcom.sdk.transport.LanWsTransportClient
import com.adbcom.sdk.transport.TransportClient

/**
 * Isolated runtime controller for managing underlying transport links without cluttering
 * application messaging APIs.
 */
class TransportController internal constructor(
    private val readTimeoutMsProvider: () -> Int,
    private val replaceFn: (TransportClient) -> Unit,
    private val removeFn: (TransportKind) -> Unit,
) {
    /** Connects (or switches) the LAN/Relay WebSocket transport using [serverUrl]. */
    fun connectLan(serverUrl: String) {
        replaceFn(
            LanWsTransportClient(
                serverUrl = serverUrl,
                readTimeoutMs = readTimeoutMsProvider(),
            ),
        )
    }

    /** Disconnects and removes the LAN WebSocket transport. */
    fun disconnectLan() {
        removeFn(TransportKind.LAN)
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
