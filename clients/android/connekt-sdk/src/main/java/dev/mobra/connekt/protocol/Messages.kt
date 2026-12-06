package dev.mobra.connekt.protocol

import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.Payload
import org.json.JSONArray
import org.json.JSONObject

/**
 * Underlying physical/network transport kind with built-in priority (`adb/usbmux > lan > custom > relay`).
 */
data class TransportKind(val wireName: String) {
    val priority: Int
        get() = when (wireName) {
            "adb", "usbmux" -> 100
            "lan" -> 50
            "relay" -> 10
            else -> 25
        }

    companion object {
        val ADB = TransportKind("adb")
        val USBMUX = TransportKind("usbmux")
        val LAN = TransportKind("lan")
        val RELAY = TransportKind("relay")
    }
}

/**
 * Connection state of [dev.mobra.connekt.ConnektClient].
 */
sealed class ConnectionState {
    data object Disconnected : ConnectionState()
    data object Connecting : ConnectionState()
    data class Connected(val activeTransport: TransportKind, val allTransports: List<TransportKind>) :
        ConnectionState()
}

/**
 * Public snapshot of an online peer (an Android App instance connected to PC Hub).
 */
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

/**
 * Unidirectional data message delivered to the app.
 */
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

/**
 * Incoming request addressed to this app, expecting a [Payload] response.
 */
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

// Android JSONObject.getString coerces numbers and JSON null into strings.
internal fun JSONObject.readAppId(): String {
    if (!has("app_id")) return ""
    val id = get("app_id")
    require(id is String) { "app_id must be a string" }
    return id.trim()
}

internal data class HelloHeader(
    val peerId: String,
    val deviceId: String,
    val packageName: String,
    val appName: String,
    val processName: String,
    val pid: Int,
    val platform: String = "android",
    val model: String,
    val manufacturer: String,
    val osVersion: String,
    val transport: TransportKind,
    val sdkVersion: String = "0.1.0",
    val sessionId: String = "",
    val caps: List<String> = emptyList(),
    val lastRxSeq: Long = 0L,
    val appId: String = "",
) {
    fun toJsonString(): String {
        return JSONObject().apply {
            put("peer_id", peerId)
            put("device_id", deviceId)
            put("package_name", packageName)
            put("app_name", appName)
            if (appId.isNotEmpty()) put("app_id", appId)
            put("process_name", processName)
            put("pid", pid)
            put("platform", platform)
            put("model", model)
            put("manufacturer", manufacturer)
            put("os_version", osVersion)
            put("transport", transport.wireName)
            put("sdk_version", sdkVersion)
            if (sessionId.isNotEmpty()) put("session_id", sessionId)
            if (caps.isNotEmpty()) put("caps", JSONArray(caps))
            if (lastRxSeq > 0L) put("last_rx_seq", lastRxSeq)
        }.toString()
    }
}

internal data class HelloAckHeader(
    val hubId: String,
    val hubVersion: String,
    val acceptedPeerId: String,
    val heartbeatIntervalMs: Long,
    val lanUrls: List<String> = emptyList(),
    val caps: List<String> = emptyList(),
    val lastRxSeq: Long = 0L,
    val resumed: Boolean = false,
    val appId: String = "",
) {
    val supportsReliableFailover: Boolean
        get() = caps.contains(ProtocolConstants.CAP_RELIABLE_FAILOVER)

    companion object {
        fun fromJsonString(json: String): HelloAckHeader {
            val obj = JSONObject(json)
            val urlsArr = obj.optJSONArray("lan_urls")
            val parsedUrls = if (urlsArr != null && urlsArr.length() > 0) {
                List(urlsArr.length()) { i -> urlsArr.optString(i, "").trim() }
                    .filter { it.startsWith("ws://") || it.startsWith("wss://") }
            } else {
                emptyList()
            }
            val capsArr = obj.optJSONArray("caps")
            val parsedCaps = if (capsArr != null && capsArr.length() > 0) {
                List(capsArr.length()) { i -> capsArr.optString(i, "").trim() }
                    .filter { it.isNotEmpty() }
            } else {
                emptyList()
            }
            return HelloAckHeader(
                hubId = obj.optString("hub_id", ProtocolConstants.PEER_PC),
                hubVersion = obj.optString("hub_version", ""),
                acceptedPeerId = obj.getString("accepted_peer_id"),
                heartbeatIntervalMs = obj.optLong("heartbeat_interval_ms", 10_000L),
                lanUrls = parsedUrls,
                caps = parsedCaps,
                lastRxSeq = obj.optLong("last_rx_seq", 0L),
                resumed = obj.optBoolean("resumed", false),
                appId = obj.readAppId(),
            )
        }
    }
}

internal data class RouteHeader(
    val src: String,
    val dst: String,
    val ch: String,
    val dsts: List<String> = emptyList(),
    val meta: Map<String, String> = emptyMap(),
    val errCode: ErrorCode? = null,
    val errMsg: String? = null,
) {
    fun toJsonString(): String {
        return JSONObject().apply {
            put("src", src)
            put("dst", dst)
            if (dsts.isNotEmpty()) put("dsts", JSONArray(dsts))
            put("ch", ch)
            if (meta.isNotEmpty()) {
                val metaObj = JSONObject()
                meta.forEach { (k, v) -> metaObj.put(k, v) }
                put("meta", metaObj)
            }
            if (errCode != null) put("err_code", errCode.wireName)
            if (errMsg != null) put("err_msg", errMsg)
        }.toString()
    }

    companion object {
        fun fromJsonString(json: String): RouteHeader {
            val obj = JSONObject(json)
            val errCodeStr = if (obj.isNull("err_code")) null else obj.optString("err_code", "").ifEmpty { null }
            val errMsgStr = if (obj.isNull("err_msg")) null else obj.optString("err_msg", "").ifEmpty { null }
            val dstsArr = obj.optJSONArray("dsts")
            val parsedDsts = if (dstsArr != null && dstsArr.length() > 0) {
                List(dstsArr.length()) { i -> dstsArr.optString(i, "") }.filter { it.isNotEmpty() }
            } else {
                emptyList()
            }
            val metaObj = obj.optJSONObject("meta")
            val parsedMeta = if (metaObj != null && metaObj.length() > 0) {
                buildMap {
                    val keys = metaObj.keys()
                    while (keys.hasNext()) {
                        val k = keys.next()
                        put(k, metaObj.optString(k, ""))
                    }
                }
            } else {
                emptyMap()
            }
            return RouteHeader(
                src = obj.optString("src", ""),
                dst = obj.optString("dst", ""),
                ch = obj.optString("ch", ""),
                dsts = parsedDsts,
                meta = parsedMeta,
                errCode = errCodeStr?.let { ErrorCode.fromWire(it) },
                errMsg = errMsgStr,
            )
        }
    }
}

internal object PeerListCodec {
    fun parsePeers(json: String): List<PeerInfo> {
        val obj = JSONObject(json)
        val arr = obj.optJSONArray("peers") ?: return emptyList()
        return buildList {
            for (i in 0 until arr.length()) {
                add(PeerInfo.fromJson(arr.getJSONObject(i)))
            }
        }
    }
}
