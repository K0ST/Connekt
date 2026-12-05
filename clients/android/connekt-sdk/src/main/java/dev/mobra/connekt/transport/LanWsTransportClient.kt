package dev.mobra.connekt.transport

import android.net.wifi.WifiManager
import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface

/**
 * Discovered LAN PC Hub metadata parsed from a UDP broadcast beacon or unicast probe reply.
 */
data class DiscoveredHub(
    val host: String,
    val wsPort: Int,
    val hubName: String,
    val lanUrls: List<String> = emptyList(),
) {
    fun toWsUrl(wsPath: String = "/ws"): String {
        val normalizedPath = if (wsPath.startsWith("/")) wsPath else "/$wsPath"
        return "ws://$host:$wsPort$normalizedPath"
    }

    /** Returns ordered candidate WebSocket URLs preferring sender IP + advertised `lan_urls`. */
    fun candidateWsUrls(wsPath: String = "/ws"): List<String> {
        val out = LinkedHashSet<String>()
        if (host.isNotBlank() && host != "0.0.0.0" && host != "127.0.0.1") {
            out.add(toWsUrl(wsPath))
        }
        lanUrls.forEach { u ->
            val trimmed = u.trim()
            if (trimmed.startsWith("ws://") || trimmed.startsWith("wss://")) {
                out.add(trimmed)
            }
        }
        if (out.isEmpty() && host.isNotBlank()) {
            out.add(toWsUrl(wsPath))
        }
        return out.toList()
    }

    companion object {
        fun parseBeacon(payload: String, senderHost: String): DiscoveredHub? {
            return runCatching {
                val obj = JSONObject(payload)
                if (obj.optString("magic") != "connekt") return null
                if (obj.optInt("version", 0) != 1) return null
                val port = obj.optInt("ws_port", 0)
                if (port !in 1..65535) return null
                val name = obj.optString("hub_name", "connekt-hub")
                val arr = obj.optJSONArray("lan_urls")
                val urls = if (arr != null && arr.length() > 0) {
                    List(arr.length()) { i -> arr.optString(i, "").trim() }
                        .filter { it.startsWith("ws://") || it.startsWith("wss://") }
                } else {
                    emptyList()
                }
                DiscoveredHub(host = senderHost, wsPort = port, hubName = name, lanUrls = urls)
            }.getOrNull()
        }
    }
}

/**
 * LAN WebSocket transport client supporting:
 * 1. Explicit URL (`ws://ip:9527/ws` or `wss://...`, e.g. via QR scan or config),
 * 2. Candidate URLs delivered over USB `HELLO_ACK` or loaded from local cache, and
 * 3. Bidirectional UDP discovery (active `discover` probe for sub-50ms unicast reply +
 *    passive broadcast listener on port `19528` with automatic `WifiManager.MulticastLock`).
 */
class LanWsTransportClient(
    private val serverUrl: String? = null,
    private val enableUdpDiscovery: Boolean = (serverUrl == null),
    private val discoveryPort: Int = 19528,
    private val wsPath: String = "/ws",
    private val connectTimeoutMs: Int = 3_000,
    private val readTimeoutMs: Int = 35_000,
    override val kind: TransportKind = TransportKind.LAN,
    private val candidateUrlsProvider: () -> List<String> = { emptyList() },
    private val onConnectedUrl: (String) -> Unit = {},
    private val multicastLockProvider: (() -> WifiManager.MulticastLock?)? = null,
    private val fastConnectTimeoutMs: Int = 1_800,
) : TransportClient {

    @Volatile
    private var lastDiscoveredUrl: String? = null

    override suspend fun connect(): FrameConnection = withContext(Dispatchers.IO) {
        // 1. Explicit URL configured (e.g. QR scan or explicit config) takes absolute priority.
        if (serverUrl != null) {
            val conn = WebSocketFrameConnection.connect(
                url = serverUrl,
                transport = kind,
                connectTimeoutMs = connectTimeoutMs,
                readTimeoutMs = readTimeoutMs,
            )
            onConnectedUrl(serverUrl)
            return@withContext conn
        }

        // 2. Try cached / USB-delivered candidate URLs first (fast direct TCP, bypasses broadcast limits).
        val candidates = LinkedHashSet<String>()
        lastDiscoveredUrl?.let { candidates.add(it) }
        candidateUrlsProvider().forEach { u ->
            val trimmed = u.trim()
            if (trimmed.startsWith("ws://") || trimmed.startsWith("wss://")) {
                candidates.add(trimmed)
            }
        }

        var lastError: Exception? = null
        for (url in candidates) {
            try {
                val conn = WebSocketFrameConnection.connect(
                    url = url,
                    transport = kind,
                    connectTimeoutMs = fastConnectTimeoutMs,
                    readTimeoutMs = readTimeoutMs,
                )
                lastDiscoveredUrl = url
                onConnectedUrl(url)
                return@withContext conn
            } catch (e: Exception) {
                lastError = e
                if (url == lastDiscoveredUrl) {
                    lastDiscoveredUrl = null
                }
            }
        }

        // 3. Fall back to bidirectional UDP discovery (active probe -> unicast reply + passive broadcast).
        if (!enableUdpDiscovery) {
            throw lastError ?: IOException("No reachable LAN URL and UDP discovery is disabled")
        }

        val discovered = discoverViaUdp(discoveryPort, timeoutMs = 2_600)
            ?: throw IOException("No connekt LAN hub discovered on UDP :$discoveryPort", lastError)

        for (url in discovered.candidateWsUrls(wsPath)) {
            try {
                val conn = WebSocketFrameConnection.connect(
                    url = url,
                    transport = kind,
                    connectTimeoutMs = connectTimeoutMs,
                    readTimeoutMs = readTimeoutMs,
                )
                lastDiscoveredUrl = url
                onConnectedUrl(url)
                return@withContext conn
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IOException("Discovered LAN hub '${discovered.hubName}' was unreachable")
    }

    private fun discoverViaUdp(port: Int, timeoutMs: Int): DiscoveredHub? {
        val lock = runCatching { multicastLockProvider?.invoke() }.getOrNull()
        runCatching {
            lock?.setReferenceCounted(false)
            lock?.acquire()
        }
        val socket = DatagramSocket(null)
        return try {
            socket.reuseAddress = true
            socket.broadcast = true
            // Prefer binding discoveryPort to also receive PC's periodic broadcasts when PC starts
            // after the app; if port is busy, fall back to an ephemeral port (still gets unicast probe reply).
            try {
                socket.bind(InetSocketAddress(port))
            } catch (_: Exception) {
                socket.bind(InetSocketAddress(0))
            }

            // Actively broadcast a lightweight discover probe so an already-running PC replies in <20ms.
            sendActiveProbe(socket, port)

            val buffer = ByteArray(2048)
            val deadline = System.currentTimeMillis() + timeoutMs
            while (System.currentTimeMillis() < deadline) {
                val remaining = (deadline - System.currentTimeMillis()).toInt().coerceAtLeast(100)
                socket.soTimeout = remaining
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
            runCatching { if (lock?.isHeld == true) lock.release() }
        }
    }

    private fun sendActiveProbe(socket: DatagramSocket, port: Int) {
        val probeBytes = PROBE_PAYLOAD.toByteArray(Charsets.UTF_8)
        val targets = LinkedHashSet<InetAddress>()
        runCatching {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            while (ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement()
                if (!iface.isUp || iface.isLoopback) continue
                for (ia in iface.interfaceAddresses) {
                    val addr = ia.address
                    if (addr is Inet4Address && !addr.isLoopbackAddress) {
                        ia.broadcast?.let { targets.add(it) }
                    }
                }
            }
        }
        runCatching { targets.add(InetAddress.getByName("255.255.255.255")) }
        for (dst in targets) {
            runCatching {
                socket.send(DatagramPacket(probeBytes, probeBytes.size, dst, port))
            }
        }
    }

    companion object {
        private const val PROBE_PAYLOAD = """{"magic":"connekt","kind":"discover"}"""
    }
}
