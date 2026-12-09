package dev.mobra.connekt.protocol

import dev.mobra.connekt.Payload
import org.json.JSONArray
import org.json.JSONObject

data class TransportKind(val wireName: String) {
    val priority: Int
        get() = when (wireName) {
            "adb", "usbmux" -> 100
            "aoa" -> 90
            "lan" -> 50
            "relay" -> 10
            else -> 25
        }

    companion object {
        val AOA = TransportKind("aoa")
        val ADB = TransportKind("adb")
        val USBMUX = TransportKind("usbmux")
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
) {
    companion object {
        fun fromJson(obj: JSONObject): PeerInfo {
            val transportsArr = obj.optJSONArray("transports") ?: JSONArray()
            val transports = buildList {
                for (i in 0 until transportsArr.length()) {
                    add(TransportKind(transportsArr.getString(i)))
                }
            }
            val serial = if (obj.isNull("serial")) null else obj.optString("serial", "").ifEmpty { null }
            return PeerInfo(
                peerId = obj.getString("peer_id"),
                deviceId = obj.optString("device_id", ""),
                serial = serial,
                packageName = obj.optString("package_name", ""),
                appName = obj.optString("app_name", ""),
                processName = obj.optString("process_name", ""),
                pid = obj.optInt("pid", 0),
                platform = obj.optString("platform", "android"),
                model = obj.optString("model", ""),
                manufacturer = obj.optString("manufacturer", ""),
                osVersion = obj.optString("os_version", ""),
                sdkVersion = obj.optString("sdk_version", ""),
                transports = transports,
                activeTransport = TransportKind(obj.optString("active_transport", "adb")),
                connectedAtMs = obj.optLong("connected_at_ms", 0L),
            )
        }
    }
}

data class IncomingMessage(
    val src: String,
    val dst: String,
    val channel: String,
    val payload: Payload,
) {
    val bytes: ByteArray
        get() = payload.bytes

    val text: String
        get() = payload.text
}

data class IncomingRequest(
    val reqId: Int,
    val src: String,
    val channel: String,
    val payload: Payload,
) {
    val bytes: ByteArray
        get() = payload.bytes

    val text: String
        get() = payload.text
}
