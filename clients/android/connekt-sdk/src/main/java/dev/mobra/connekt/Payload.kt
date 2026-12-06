package dev.mobra.connekt

import org.json.JSONArray
import org.json.JSONObject

/**
 * Immutable data carrier wrapping opaque bytes with zero-boilerplate UTF-8 text access.
 */
class Payload(bytes: ByteArray) {
    private val raw: ByteArray = if (bytes.isEmpty()) ByteArray(0) else bytes.copyOf()

    /** Defensive copy of the underlying payload bytes so callers cannot mutate this [Payload]. */
    val bytes: ByteArray
        get() = if (raw.isEmpty()) ByteArray(0) else raw.copyOf()

    /** Decodes [bytes] as UTF-8 text. */
    val text: String
        get() = raw.toString(Charsets.UTF_8)

    /** Payload size in bytes. */
    val size: Int
        get() = raw.size

    fun isEmpty(): Boolean = raw.isEmpty()

    /** Parses the UTF-8 payload as a [JSONObject]. */
    fun jsonObject(): JSONObject = JSONObject(text)

    /** Parses the UTF-8 payload as a [JSONArray]. */
    fun jsonArray(): JSONArray = JSONArray(text)

    override fun equals(other: Any?): Boolean =
        this === other || (other is Payload && raw.contentEquals(other.raw))

    override fun hashCode(): Int = raw.contentHashCode()

    override fun toString(): String = "Payload(size=${raw.size})"

    companion object {
        @JvmField
        val EMPTY: Payload = Payload(ByteArray(0))

        @JvmStatic
        fun of(text: String): Payload = Payload(text.toByteArray(Charsets.UTF_8))

        @JvmStatic
        fun of(bytes: ByteArray): Payload = Payload(bytes)
    }
}
