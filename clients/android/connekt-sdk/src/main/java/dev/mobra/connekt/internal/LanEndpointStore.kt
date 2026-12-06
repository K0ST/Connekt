package dev.mobra.connekt.internal

import android.content.Context
import org.json.JSONArray

/**
 * Lightweight store for candidate PC LAN WebSocket URLs (`ws://<ip>:<port>/ws`).
 *
 * Keeps both an in-memory priority list (populated from USB `HELLO_ACK.lan_urls`, QR scan, or UDP
 * discovery) and an optional `SharedPreferences` persistence layer so cold wireless launches can
 * reconnect immediately to the last known PC IP even on broadcast-restricted networks.
 */
internal class LanEndpointStore(
    context: Context? = null,
    private val persist: Boolean = true,
    appId: String? = null,
) {
    private val key = cacheKey(appId)
    private val prefs = if (persist && context != null) {
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    } else {
        null
    }

    @Volatile
    private var cached: List<String> = loadFromPrefs()

    fun load(): List<String> = cached

    /** Merges newly received URLs to the front of the ordered candidate list. */
    @Synchronized
    fun remember(urls: List<String>): Boolean {
        val cleaned = urls.map { it.trim() }.filter { isValidWsUrl(it) }
        if (cleaned.isEmpty()) return false
        val merged = LinkedHashSet<String>()
        merged.addAll(cleaned)
        merged.addAll(cached)
        val next = merged.take(MAX_URLS)
        if (next == cached) return false
        cached = next
        saveToPrefs(next)
        return true
    }

    /** Promotes a confirmed working URL to the top of the candidate list. */
    @Synchronized
    fun promote(url: String) {
        remember(listOf(url))
    }

    @Synchronized
    fun forget(url: String) {
        if (url !in cached) return
        cached = cached - url
        saveToPrefs(cached)
    }

    /** Clears both in-memory and persisted LAN URLs. */
    @Synchronized
    fun clear() {
        cached = emptyList()
        prefs?.edit()?.remove(key)?.apply()
    }

    private fun loadFromPrefs(): List<String> {
        val raw = prefs?.getString(key, null) ?: return emptyList()
        return runCatching {
            val arr = JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val u = arr.optString(i, "").trim()
                    if (isValidWsUrl(u)) add(u)
                }
            }.take(MAX_URLS)
        }.getOrDefault(emptyList())
    }

    private fun saveToPrefs(urls: List<String>) {
        val p = prefs ?: return
        p.edit().putString(key, JSONArray(urls).toString()).apply()
    }

    companion object {
        private const val PREFS_NAME = "connekt_sdk_lan"
        private const val KEY_URLS = "lan_urls"
        private const val MAX_URLS = 4

        internal fun cacheKey(appId: String?): String {
            val id = appId.orEmpty().trim()
            return if (id.isEmpty()) KEY_URLS else "$KEY_URLS:$id"
        }

        internal fun isValidWsUrl(url: String): Boolean {
            return (url.startsWith("ws://") || url.startsWith("wss://")) && url.length > 8
        }
    }
}
