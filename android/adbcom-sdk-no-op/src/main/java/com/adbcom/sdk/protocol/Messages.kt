package com.adbcom.sdk.protocol

data class TransportKind(val wireName: String) {
    val priority: Int = 0

    companion object {
        val ADB = TransportKind("adb")
        val LAN = TransportKind("lan")
        val RELAY = TransportKind("relay")
    }
}

sealed class ConnectionState {
    data object Disconnected : ConnectionState()
    data object Connecting : ConnectionState()
    data class Connected(val activeTransport: TransportKind, val allTransports: List<TransportKind>) :
        ConnectionState()
}

data class PeerInfo(
    val peerId: String,
    val deviceId: String,
    val serial: String?,
    val packageName: String,
    val appName: String,
    val processName: String,
    val pid: Int,
    val platform: String,
    val model: String,
    val manufacturer: String,
    val osVersion: String,
    val sdkVersion: String,
    val transports: List<TransportKind>,
    val activeTransport: TransportKind,
    val connectedAtMs: Long,
)

data class IncomingMessage(
    val src: String,
    val dst: String,
    val channel: String,
    val payload: ByteArray,
) {
    fun payloadAsText(): String = payload.toString(Charsets.UTF_8)
}

data class IncomingRequest(
    val reqId: Int,
    val src: String,
    val channel: String,
    val payload: ByteArray,
) {
    fun payloadAsText(): String = payload.toString(Charsets.UTF_8)
}
