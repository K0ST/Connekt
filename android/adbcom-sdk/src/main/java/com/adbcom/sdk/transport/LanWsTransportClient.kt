package com.adbcom.sdk.transport

import com.adbcom.sdk.protocol.TransportKind
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress

/**
 * Discovered LAN PC Hub metadata parsed from a UDP broadcast beacon.
 */
data class DiscoveredHub(
    val host: String,
    val wsPort: Int,
    val hubName: String,
) {
    fun toWsUrl(wsPath: String = "/ws"): String {
        val normalizedPath = if (wsPath.startsWith("/")) wsPath else "/$wsPath"
        return "ws://$host:$wsPort$normalizedPath"
    }

    companion object {
        fun parseBeacon(payload: String, senderHost: String): DiscoveredHub? {
            return runCatching {
                val obj = JSONObject(payload)
                if (obj.optString("magic") != "adbcom") return null
                if (obj.optInt("version", 0) != 1) return null
                val port = obj.optInt("ws_port", 0)
                if (port !in 1..65535) return null
                val name = obj.optString("hub_name", "adbcom-hub")
                DiscoveredHub(host = senderHost, wsPort = port, hubName = name)
            }.getOrNull()
        }
    }
}

/**
 * LAN WebSocket transport client supporting either an explicit PC Hub URL (`ws://ip:9527/ws`)
 * or automatic UDP broadcast discovery on port `19528`.
 *
 * Also supports `wss://` URLs with [TransportKind.RELAY] for public relay deployments.
 */
class LanWsTransportClient(
    private val serverUrl: String? = null,
    private val enableUdpDiscovery: Boolean = (serverUrl == null),
    private val discoveryPort: Int = 19528,
    private val wsPath: String = "/ws",
    private val connectTimeoutMs: Int = 3_000,
    private val readTimeoutMs: Int = 35_000,
    override val kind: TransportKind = TransportKind.LAN,
) : TransportClient {

    @Volatile
    private var lastDiscoveredUrl: String? = null

    override suspend fun connect(): FrameConnection = withContext(Dispatchers.IO) {
        val targetUrl = serverUrl
            ?: lastDiscoveredUrl
            ?: if (enableUdpDiscovery) {
                val found = listenForUdpBeacon(discoveryPort, timeoutMs = 3_000)
                    ?: throw IOException("No adbcom LAN discovery beacon received on UDP :$discoveryPort")
                found.toWsUrl(wsPath).also { lastDiscoveredUrl = it }
            } else {
                throw IOException("LanWsTransportClient has no serverUrl and UDP discovery is disabled")
            }

        try {
            WebSocketFrameConnection.connect(
                url = targetUrl,
                transport = kind,
                connectTimeoutMs = connectTimeoutMs,
                readTimeoutMs = readTimeoutMs,
            )
        } catch (e: Exception) {
            if (serverUrl == null) {
                // Clear cached LAN IP so the next attempt re-discovers via UDP.
                lastDiscoveredUrl = null
            }
            throw e
        }
    }

    private fun listenForUdpBeacon(port: Int, timeoutMs: Int): DiscoveredHub? {
        val socket = DatagramSocket(null)
        return try {
            socket.reuseAddress = true
            socket.soTimeout = timeoutMs
            socket.bind(InetSocketAddress(port))

            val buffer = ByteArray(1024)
            val deadline = System.currentTimeMillis() + timeoutMs
            while (System.currentTimeMillis() < deadline) {
                val packet = DatagramPacket(buffer, buffer.size)
                socket.receive(packet)
                val senderHost = packet.address?.hostAddress ?: continue
                val text = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                val hub = DiscoveredHub.parseBeacon(text, senderHost)
                if (hub != null) return hub
            }
            null
        } catch (_: Exception) {
            null
        } finally {
            runCatching { socket.close() }
        }
    }
}
