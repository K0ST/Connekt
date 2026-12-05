package dev.mobra.connekt

import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.TransportClient

class TransportController internal constructor() {
    fun connectLan(serverUrl: String) = Unit
    fun disconnectLan() = Unit
    fun cachedLanUrls(): List<String> = emptyList()
    fun clearLanCache() = Unit
    fun register(transport: TransportClient) = Unit
    fun remove(kind: TransportKind) = Unit
}
