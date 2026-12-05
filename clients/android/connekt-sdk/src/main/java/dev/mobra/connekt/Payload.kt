package dev.mobra.connekt

import org.json.JSONArray
import org.json.JSONObject

/**
 * Immutable data carrier wrapping opaque bytes with zero-boilerplate UTF-8 text access.
 */
class Payload(val bytes: ByteArray) {
    /** Decodes [bytes] as UTF-8 text. */
    val text: String
        get() = bytes.toString(Charsets.UTF_8)

    /** Payload size in bytes. */
    val size: Int
        get() = bytes.size

    fun isEmpty(): Boolean = bytes.isEmpty()

    /** Parses the UTF-8 payload as a [JSONObject]. */
    fun jsonObject(): JSONObject = JSONObject(text)

    /** Parses the UTF-8 payload as a [JSONArray]. */
    fun jsonArray(): JSONArray = JSONArray(text)

    override fun equals(other: Any?): Boolean =
        this === other || (other is Payload && bytes.contentEquals(other.bytes))

    override fun hashCode(): Int = bytes.contentHashCode()

    override fun toString(): String = "Payload(size=${bytes.size})"

    companion object {
        @JvmField
        val EMPTY: Payload = Payload(ByteArray(0))

        @JvmStatic
        fun of(text: String): Payload = Payload(text.toByteArray(Charsets.UTF_8))

        @JvmStatic
        fun of(bytes: ByteArray): Payload = Payload(bytes)
    }
}
