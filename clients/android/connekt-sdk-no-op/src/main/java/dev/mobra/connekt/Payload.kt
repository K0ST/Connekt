package dev.mobra.connekt

import org.json.JSONArray
import org.json.JSONObject

class Payload(bytes: ByteArray) {
    private val raw: ByteArray = if (bytes.isEmpty()) ByteArray(0) else bytes.copyOf()

    val bytes: ByteArray
        get() = if (raw.isEmpty()) ByteArray(0) else raw.copyOf()

    val text: String
        get() = raw.toString(Charsets.UTF_8)

    val size: Int
        get() = raw.size

    fun isEmpty(): Boolean = raw.isEmpty()

    fun jsonObject(): JSONObject = JSONObject(text)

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
