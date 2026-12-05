package com.connekt.sdk

import com.connekt.sdk.protocol.TransportKind
import com.connekt.sdk.transport.TransportClient

class TransportController internal constructor() {
    fun connectLan(serverUrl: String) = Unit
    fun disconnectLan() = Unit
    fun cachedLanUrls(): List<String> = emptyList()
    fun clearLanCache() = Unit
    fun register(transport: TransportClient) = Unit
    fun remove(kind: TransportKind) = Unit
}
