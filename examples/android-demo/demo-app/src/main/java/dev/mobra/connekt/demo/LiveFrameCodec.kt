package dev.mobra.connekt.demo

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Lightweight binary framing for real-time video frames carried over an connekt binary stream.
 *
 * Frame layout (big-endian, zero JSON per frame):
 *   [0..4]   magic = 0x41444246 ("ADBF")
 *   [4..8]   payloadLen (uint32, JPEG byte count, <= 4 MiB)
 *   [8..12]  posMs (uint32, sender playback position in milliseconds)
 *   [12..16] durMs (uint32, total video duration in milliseconds)
 *   [16..]   raw JPEG bytes
 */
object LiveFrameCodec {
    const val MAGIC: Int = 0x41444246 // "ADBF"
    const val HEADER_SIZE: Int = 16
    const val MAX_FRAME_BYTES: Int = 4 * 1024 * 1024

    fun encode(jpegBytes: ByteArray, posMs: Int, durMs: Int): ByteArray {
        val out = ByteArray(HEADER_SIZE + jpegBytes.size)
        val bb = ByteBuffer.wrap(out, 0, HEADER_SIZE).order(ByteOrder.BIG_ENDIAN)
        bb.putInt(MAGIC)
        bb.putInt(jpegBytes.size)
        bb.putInt(posMs.coerceAtLeast(0))
        bb.putInt(durMs.coerceAtLeast(0))
        System.arraycopy(jpegBytes, 0, out, HEADER_SIZE, jpegBytes.size)
        return out
    }
}

data class RawLiveFrame(
    val jpegBytes: ByteArray,
    val posMs: Int,
    val durMs: Int,
)

class LiveFrameParser {
    private var buf = ByteArray(128 * 1024)
    private var readPos = 0
    private var writePos = 0

    fun feed(chunk: ByteArray, onFrame: (RawLiveFrame) -> Unit) {
        if (chunk.isEmpty()) return
        ensureCapacity(chunk.size)
        System.arraycopy(chunk, 0, buf, writePos, chunk.size)
        writePos += chunk.size

        while (available() >= LiveFrameCodec.HEADER_SIZE) {
            val magic = readIntBE(readPos)
            if (magic != LiveFrameCodec.MAGIC) {
                // Resynchronize to next magic prefix if stream started mid-frame.
                readPos += 1
                continue
            }
            val payloadLen = readIntBE(readPos + 4)
            if (payloadLen <= 0 || payloadLen > LiveFrameCodec.MAX_FRAME_BYTES) {
                readPos += 4
                continue
            }
            val totalLen = LiveFrameCodec.HEADER_SIZE + payloadLen
            if (available() < totalLen) break

            val posMs = readIntBE(readPos + 8)
            val durMs = readIntBE(readPos + 12)
            val jpeg = ByteArray(payloadLen)
            System.arraycopy(buf, readPos + LiveFrameCodec.HEADER_SIZE, jpeg, 0, payloadLen)
            readPos += totalLen
            onFrame(RawLiveFrame(jpeg, posMs, durMs))
        }

        if (readPos == writePos) {
            readPos = 0
            writePos = 0
        } else if (readPos > buf.size / 2) {
            compact()
        }
    }

    private fun available(): Int = writePos - readPos

    private fun readIntBE(offset: Int): Int {
        return ((buf[offset].toInt() and 0xFF) shl 24) or
            ((buf[offset + 1].toInt() and 0xFF) shl 16) or
            ((buf[offset + 2].toInt() and 0xFF) shl 8) or
            (buf[offset + 3].toInt() and 0xFF)
    }

    private fun ensureCapacity(extra: Int) {
        if (buf.size - writePos >= extra) return
        compact()
        if (buf.size - writePos >= extra) return
        val needed = available() + extra
        var nextSize = buf.size * 2
        while (nextSize < needed) nextSize *= 2
        val grown = ByteArray(nextSize)
        System.arraycopy(buf, readPos, grown, 0, available())
        writePos -= readPos
        readPos = 0
        buf = grown
    }

    private fun compact() {
        val rem = available()
        if (rem > 0 && readPos > 0) {
            System.arraycopy(buf, readPos, buf, 0, rem)
        }
        readPos = 0
        writePos = rem
    }
}
