package dev.mobra.connekt.internal

import dev.mobra.connekt.transport.FrameConnection
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.URI
import java.security.MessageDigest

/** Private USB-issued credential. Never include the bearer token in diagnostics. */
internal class HubPairing(
    val id: String,
    val pin: String,
    val token: String,
    val urls: List<String>,
) {
    fun json(): JSONObject = JSONObject().put("hub_id", id).put("tls_sha256", pin)
        .put("token", token).put("urls", JSONArray(urls))

    companion object {
        private val hex256 = Regex("[0-9a-f]{64}")

        fun parse(obj: JSONObject): HubPairing? {
            val id = obj.opt("hub_id") as? String ?: return null
            val pin = obj.optString("tls_sha256")
            val token = obj.optString("token")
            if (id.isBlank() || id.length > 128 || !hex256.matches(pin) || !hex256.matches(token)) return null
            val arr = obj.optJSONArray("urls") ?: return null
            val urls = (0 until minOf(arr.length(), 32)).mapNotNull { i ->
                val value = arr.optString(i)
                value.takeIf { isPairedUrl(it) }
            }.distinct()
            return HubPairing(id, pin, token, urls)
        }

        fun isPairedUrl(url: String): Boolean = runCatching {
            val uri = URI(url)
            uri.scheme == "wss" && uri.host != null && uri.userInfo == null && uri.fragment == null &&
                uri.rawQuery == null && uri.rawPath == "/ws" && (uri.port == -1 || uri.port in 1..65535)
        }.getOrDefault(false)

        fun sha256(data: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(data)
            .joinToString("") { "%02x".format(it) }
    }
}

/** All clients for one installed app/process/product share revocation and atomic writes. */
internal class HubPairings private constructor(private val file: File) {
    private var pairs: Map<String, HubPairing> = runCatching { readFile() }.getOrDefault(emptyMap())
    private val links = mutableMapOf<FrameConnection, String>()
    private var revision = 0L
    private val forgottenAt = mutableMapOf<String, Long>()
    @Synchronized fun revision(): Long = revision

    val wiredIdentity: WiredIdentity by lazy { WiredIdentity.open(file) }
    fun signerForUsb(allowLan: Boolean): WiredIdentity? =
        if (allowLan || WiredIdentity.exists(file)) wiredIdentity else null

    @Synchronized fun all(): List<HubPairing> = pairs.values.toList()

    @Synchronized fun remember(pair: HubPairing, handshakeRevision: Long = revision): Boolean {
        if ((forgottenAt[pair.id] ?: 0L) > handshakeRevision) return false
        val old = pairs[pair.id]
        if (old != null && old.token == pair.token && old.pin == pair.pin && old.urls == pair.urls) return false
        save(pairs + (pair.id to pair))
        if (old != null && (old.token != pair.token || old.pin != pair.pin)) closeLinks(pair.id)
        return true
    }

    @Synchronized fun discardAddress(pair: HubPairing, url: String) {
        val current = pairs[pair.id] ?: return
        if (current.token == pair.token && url in current.urls) {
            save(pairs + (current.id to HubPairing(current.id, current.pin, current.token, current.urls - url)))
        }
    }

    @Synchronized fun forget(id: String): Boolean {
        if (id !in pairs) return false
        save(pairs - id)
        forgottenAt[id] = ++revision
        closeLinks(id)
        return true
    }

    @Synchronized fun register(pair: HubPairing, connection: FrameConnection) {
        val saved = pairs[pair.id]
        if (saved?.pin != pair.pin || saved.token != pair.token) throw IOException("Pairing has changed")
        links[connection] = pair.id
    }

    @Synchronized fun unregister(connection: FrameConnection) { links.remove(connection) }

    private fun closeLinks(id: String) {
        links.filterValues { it == id }.keys.toList().forEach { it.close() }
    }

    private fun readFile(): Map<String, HubPairing> {
        if (!file.exists()) return emptyMap()
        val array = JSONArray(file.readText())
        return (0 until array.length()).mapNotNull { HubPairing.parse(array.getJSONObject(it)) }.associateBy { it.id }
    }

    private fun save(next: Map<String, HubPairing>) {
        val temp = File.createTempFile("pair-", ".tmp", file.parentFile)
        try {
            val bytes = JSONArray(next.values.map { it.json() }).toString().toByteArray(Charsets.UTF_8)
            FileOutputStream(temp).use { out -> out.write(bytes); out.fd.sync() }
            if (!temp.renameTo(file)) throw IOException("Cannot save Hub pairing")
            pairs = next
        } finally {
            temp.delete()
        }
    }

    companion object {
        private val instances = mutableMapOf<File, java.lang.ref.WeakReference<HubPairings>>()
        @Synchronized fun open(noBackupDirectory: File, appId: String, peerId: String): HubPairings {
            val key = HubPairing.sha256(JSONArray(listOf(appId, peerId)).toString().toByteArray(Charsets.UTF_8))
            val path = File(noBackupDirectory, "connekt-pairings-$key.json")
            return instances[path]?.get() ?: HubPairings(path).also { instances[path] = java.lang.ref.WeakReference(it) }
        }
    }
}
