package dev.mobra.connekt.transport

import android.net.wifi.WifiManager
import dev.mobra.connekt.internal.HubPairing
import dev.mobra.connekt.internal.HubPairings
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.protocol.readAppId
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
internal data class DiscoveredHub(
    val host: String,
    val wsPort: Int,
    val hubName: String,
    val lanUrls: List<String> = emptyList(),
    val pairingHubId: String = "",
    val pairingMethods: Set<String> = emptySet(),
) {
    fun toWsUrl(wsPath: String = "/ws"): String {
        val normalizedPath = if (wsPath.startsWith("/")) wsPath else "/$wsPath"
        val scheme = if (pairingHubId.isEmpty()) "ws" else "wss"
        return "$scheme://$host:$wsPort$normalizedPath"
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
        fun parseBeacon(payload: String, senderHost: String, expectedAppId: String = ""): DiscoveredHub? {
            return runCatching {
                val obj = JSONObject(payload)
                if (obj.optString("magic") != "connekt") return null
                if (obj.optInt("version", 0) != 1) return null
                if (obj.readAppId() != expectedAppId) return null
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
                val methodsArr = obj.optJSONArray("pairing_methods")
                val methods = if (methodsArr != null && methodsArr.length() > 0) {
                    (0 until methodsArr.length())
                        .map { i -> methodsArr.optString(i, "").trim().lowercase() }
                        .filter { it.isNotEmpty() }
                        .toSet()
                } else {
                    emptySet()
                }
                DiscoveredHub(
                    host = senderHost,
                    wsPort = port,
                    hubName = name,
                    lanUrls = urls,
                    pairingHubId = obj.optString("pairing_hub_id"),
                    pairingMethods = methods,
                )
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
internal class LanWsTransportClient(
    val serverUrl: String? = null,
    private val enableUdpDiscovery: Boolean = (serverUrl == null),
    private val discoveryPort: Int = 19528,
    private val wsPath: String = "/ws",
    private val connectTimeoutMs: Int = 3_000,
    private val readTimeoutMs: Int = 35_000,
    override val kind: TransportKind = TransportKind.LAN,
    private val candidateUrlsProvider: () -> List<String> = { emptyList() },
    private val appId: String = "",
    private val multicastLockProvider: (() -> WifiManager.MulticastLock?)? = null,
    private val fastConnectTimeoutMs: Int = 1_800,
    private val pairings: HubPairings? = null,
    private val pairingRequired: Boolean = true,
) : FrameTransportClient {

    override suspend fun connect(): FrameConnection = withContext(Dispatchers.IO) {
        if (serverUrl != null) return@withContext open(serverUrl, connectTimeoutMs, explicit = true)
        val saved = pairings?.all().orEmpty()
        if (pairingRequired && saved.isEmpty()) {
            throw IOException("Connect this app over USB to pair with a Hub")
        }
        val pairedCandidates = (candidateUrlsProvider() + saved.flatMap { it.urls })
            .filter(HubPairing::isPairedUrl)
            .distinct()
        val plainCandidates = if (!pairingRequired) {
            candidateUrlsProvider().filterNot(HubPairing::isPairedUrl).distinct()
        } else {
            emptyList()
        }
        val candidates = pairedCandidates + plainCandidates
        var lastError: Exception? = null
        for (url in candidates) {
            try {
                return@withContext open(url, fastConnectTimeoutMs)
            } catch (e: Exception) {
                lastError = e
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
                return@withContext open(url, connectTimeoutMs, hubId = discovered.pairingHubId.takeIf { it.isNotEmpty() })
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IOException("Discovered LAN hub '${discovered.hubName}' was unreachable")
    }

    private fun open(url: String, timeout: Int, hubId: String? = null, explicit: Boolean = false): FrameConnection {
        val known = pairings?.all().orEmpty().filter { hubId == null || it.id == hubId }
        if (HubPairing.isPairedUrl(url) && known.isNotEmpty()) {
            val store = checkNotNull(pairings)
            val socket = WebSocketFrameConnection.connect(
                url, kind, timeout, readTimeoutMs,
                pinnedCertificates = known.map { it.pin }.toSet(),
            )
            try {
                val pair = known.single { it.pin == socket.verifiedPin }
                return PairedFrameConnection(socket, pair, store).also { store.register(pair, it) }
            } catch (e: Throwable) {
                socket.close()
                throw e
            }
        }
        if (!pairingRequired) {
            return WebSocketFrameConnection.connect(url, kind, timeout, readTimeoutMs)
        }
        if (explicit && isLoopbackUrl(url)) {
            return WebSocketFrameConnection.connect(url, kind, timeout, readTimeoutMs)
        }
        throw IOException("A paired Hub and a wss address are required")
    }

    private fun isLoopbackUrl(url: String): Boolean = runCatching {
        val host = java.net.URI(url).host?.lowercase().orEmpty()
        host == "127.0.0.1" || host == "localhost" || host == "::1" || host == "[::1]"
    }.getOrDefault(false)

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
            sendActiveProbe(socket, port, appId)

            val buffer = ByteArray(2048)
            val deadline = System.currentTimeMillis() + timeoutMs
            while (System.currentTimeMillis() < deadline) {
                val remaining = (deadline - System.currentTimeMillis()).toInt().coerceAtLeast(100)
                socket.soTimeout = remaining
                val packet = DatagramPacket(buffer, buffer.size)
                socket.receive(packet)
                val senderHost = packet.address?.hostAddress ?: continue
                val text = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                val hub = DiscoveredHub.parseBeacon(text, senderHost, appId)
                if (hub != null) {
                    val isKnownPaired = hub.pairingHubId.isNotEmpty() &&
                        pairings?.all()?.any { it.id == hub.pairingHubId } == true
                    val isOpenLan = !pairingRequired && hub.pairingHubId.isEmpty()
                    if (isKnownPaired || isOpenLan) return hub
                }
            }
            null
        } catch (_: Exception) {
            null
        } finally {
            runCatching { socket.close() }
            runCatching { if (lock?.isHeld == true) lock.release() }
        }
    }

    companion object {
        internal fun discoverAllViaUdp(
            port: Int,
            appId: String,
            timeoutMs: Long,
            multicastLockProvider: (() -> WifiManager.MulticastLock?)? = null,
        ): List<DiscoveredHub> {
            val lock = runCatching { multicastLockProvider?.invoke() }.getOrNull()
            runCatching {
                lock?.setReferenceCounted(false)
                lock?.acquire()
            }
            val socket = DatagramSocket(null)
            val found = LinkedHashMap<String, DiscoveredHub>()
            return try {
                socket.reuseAddress = true
                socket.broadcast = true
                try {
                    socket.bind(InetSocketAddress(port))
                } catch (_: Exception) {
                    socket.bind(InetSocketAddress(0))
                }
                val start = System.currentTimeMillis()
                val deadline = start + timeoutMs.coerceIn(300L, 15_000L)
                var secondProbeSent = false
                sendActiveProbe(socket, port, appId)
                val buffer = ByteArray(2048)
                while (System.currentTimeMillis() < deadline) {
                    val now = System.currentTimeMillis()
                    if (!secondProbeSent && now - start >= 350L) {
                        secondProbeSent = true
                        runCatching { sendActiveProbe(socket, port, appId) }
                    }
                    val remaining = (deadline - now).toInt().coerceIn(50, 350)
                    socket.soTimeout = remaining
                    val packet = DatagramPacket(buffer, buffer.size)
                    try {
                        socket.receive(packet)
                    } catch (_: java.net.SocketTimeoutException) {
                        continue
                    }
                    val senderHost = packet.address?.hostAddress ?: continue
                    val text = String(packet.data, packet.offset, packet.length, Charsets.UTF_8)
                    val hub = DiscoveredHub.parseBeacon(text, senderHost, appId) ?: continue
                    if (hub.pairingHubId.isEmpty()) continue
                    val prev = found[hub.pairingHubId]
                    if (prev == null) {
                        found[hub.pairingHubId] = hub
                    } else {
                        found[hub.pairingHubId] = prev.copy(
                            hubName = hub.hubName.ifBlank { prev.hubName },
                            lanUrls = (prev.lanUrls + hub.lanUrls).distinct(),
                            pairingMethods = prev.pairingMethods + hub.pairingMethods,
                        )
                    }
                }
                found.values.toList()
            } catch (_: Exception) {
                found.values.toList()
            } finally {
                runCatching { socket.close() }
                runCatching { if (lock?.isHeld == true) lock.release() }
            }
        }

        private fun sendActiveProbe(socket: DatagramSocket, port: Int, appId: String) {
            val probeBytes = probePayload(appId).toByteArray(Charsets.UTF_8)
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

        internal fun probePayload(appId: String): String = JSONObject().apply {
            put("magic", "connekt")
            put("kind", "discover")
            if (appId.isNotEmpty()) put("app_id", appId)
        }.toString()
    }
}

internal class PairedFrameConnection(
    private val socket: WebSocketFrameConnection,
    val pairing: HubPairing,
    private val store: HubPairings,
) : FrameConnection by socket {
    override fun close() {
        socket.close()
        store.unregister(this)
    }
}
