package dev.mobra.connekt

import android.app.PendingIntent
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.TransportClient

class TransportController internal constructor() {
    fun pairedHubIds(): List<String> = emptyList()
    fun forgetHub(hubId: String): Boolean = false
    @JvmOverloads
    fun requestUsbAccessoryPermission(result: PendingIntent? = null): Boolean = false
    fun connectLan(serverUrl: String) = Unit
    fun disconnectLan() = Unit
    fun cachedLanUrls(): List<String> = emptyList()
    fun clearLanCache() = Unit
    fun register(transport: TransportClient) = Unit
    fun remove(kind: TransportKind) = Unit
}
