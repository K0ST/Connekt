package dev.mobra.connekt.transport

import java.io.BufferedInputStream
import java.io.InputStream
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

class AccessoryInputStreamTest {
    @Test
    fun readsHeadersAndLargeBodiesInWholeUsbTransfers() {
        val data = ByteArray(65549) { it.toByte() }
        val source = object : InputStream() {
            var cursor = 0
            var emptyPacket = true
            override fun available(): Int = error("USB driver has no available byte count")
            override fun read(): Int = error("USB device requires a complete transfer")
            override fun read(b: ByteArray, off: Int, len: Int): Int {
                assertEquals(16 * 1024, len)
                if (emptyPacket) { emptyPacket = false; return 0 }
                if (cursor == data.size) return -1
                val count = minOf(len, if (cursor == 0) 31 else data.size - cursor)
                data.copyInto(b, off, cursor, cursor + count)
                cursor += count
                return count
            }
        }
        BufferedInputStream(AccessoryInputStream(source)).use { input ->
            assertEquals(0, input.read(ByteArray(0)))
            assertEquals(0, input.read())
            assertArrayEquals(data.copyOfRange(1, data.size), input.readBytes())
            assertEquals(-1, input.read())
        }
    }
}
