package dev.mobra.connekt.demo

import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class StreamReceiptsTest {
    private fun record(stats: StreamStats) = StreamRecord(
        id = 1, timestamp = "", streamId = 2, src = "pc", channel = "stream_demo",
        mime = "application/octet-stream", bytes = stats.bytes, chunks = stats.chunks,
        elapsedMs = 1.0, crc32 = stats.crc32, status = "EOF", ok = true,
    )

    @Test
    fun receiptKeepsExactByteCountBeyondTwoGiB() {
        val chunk = ByteArray(64 * 1024)
        val stats = StreamStats()
        repeat(32_769) { stats.write(chunk) }
        val receipt = StreamReceipts.receipt("large", record(stats))
        assertEquals(32_769L * chunk.size, receipt.getLong("bytes"))
        assertEquals("large", receipt.getString("receipt_id"))
        assertEquals(stats.crc32, receipt.getString("crc32"))
    }

    @Test
    fun statsCountAndSaveOnlyTheRequestedRange() {
        val saved = java.io.ByteArrayOutputStream()
        val stats = StreamStats { bytes, offset, length, _ -> saved.write(bytes, offset, length) }
        stats.write("_abc_".toByteArray(), 1, 3)
        assertEquals("abc", saved.toString("UTF-8"))
        assertEquals(3L, stats.bytes)
        assertEquals("352441c2", stats.crc32)
    }

    @Test
    fun missingConnectionDoesNotSilentlyDropARequestedReceipt() = runBlocking {
        if (BuildConfig.DEBUG) {
            val rec = record(StreamStats())
            StreamReceipts.respond(null, rec)
            val failure = runCatching { StreamReceipts.respond("transfer", rec) }.exceptionOrNull()
            assertEquals(ErrorCode.PEER_OFFLINE, (failure as? ConnektException)?.code)
        }
    }
}
