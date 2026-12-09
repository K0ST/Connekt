package dev.mobra.connekt.transport

import java.io.InputStream

/** Android can discard the remainder of a USB transfer if read with a short buffer. */
internal class AccessoryInputStream(private val source: InputStream) : InputStream() {
    private val packet = ByteArray(16 * 1024)
    private var position = 0
    private var limit = 0

    private fun hasBytes(): Boolean {
        while (position == limit) {
            val count = source.read(packet)
            if (count < 0) return false
            position = 0
            limit = count
        }
        return true
    }

    override fun read(): Int = if (hasBytes()) packet[position++].toInt() and 0xff else -1

    override fun read(dest: ByteArray, offset: Int, length: Int): Int {
        if (offset < 0 || length < 0 || length > dest.size - offset) throw IndexOutOfBoundsException()
        if (length == 0) return 0
        if (!hasBytes()) return -1
        val count = minOf(length, available())
        packet.copyInto(dest, offset, position, position + count)
        position += count
        return count
    }

    // A USB accessory is a character device. Only bytes already read are known to be ready.
    override fun available(): Int = limit - position
    override fun close() = source.close()
}
