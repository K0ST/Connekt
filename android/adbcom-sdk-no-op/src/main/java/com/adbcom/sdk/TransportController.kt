package com.adbcom.sdk

import com.adbcom.sdk.protocol.TransportKind
import com.adbcom.sdk.transport.TransportClient

class TransportController internal constructor() {
    fun connectLan(serverUrl: String) = Unit
    fun disconnectLan() = Unit
    fun register(transport: TransportClient) = Unit
    fun remove(kind: TransportKind) = Unit
}
