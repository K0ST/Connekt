package com.connekt.sdk

class Payload(val bytes: ByteArray) {
    val text: String
        get() = bytes.toString(Charsets.UTF_8)

    val size: Int
        get() = bytes.size

    fun isEmpty(): Boolean = bytes.isEmpty()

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
