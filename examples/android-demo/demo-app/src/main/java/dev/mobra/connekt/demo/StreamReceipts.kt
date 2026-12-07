package dev.mobra.connekt.demo

import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.Target
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.OutputStream
import java.util.Locale
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.zip.CRC32

// Using readTo avoids wrapping and copying every chunk into and out of a Payload.
internal class StreamStats(
    private val save: (data: ByteArray, offset: Int, size: Int, total: Long) -> Unit = { _, _, _, _ -> },
) : OutputStream() {
    private val crc = CRC32()
    var bytes = 0L
        private set
    var chunks = 0L
        private set
    val crc32: String get() = String.format(Locale.US, "%08x", crc.value)

    override fun write(value: Int) = write(byteArrayOf(value.toByte()))

    override fun write(data: ByteArray, offset: Int, length: Int) {
        crc.update(data, offset, length)
        bytes += length
        chunks++
        save(data, offset, length, bytes)
    }
}

// Closeable.use would report a clean EOF even if encoding or writing failed.
internal suspend inline fun OutboundStream.writeToEnd(write: (OutboundStream) -> Unit) {
    try {
        write(this)
        close()
    } catch (failure: Throwable) {
        abort("Stream write failed")
        throw failure
    }
}

// Closing the local stream does not confirm that the receiver consumed the file.
internal object StreamReceipts {
    private const val CHANNEL = "stream_receipt"
    const val ID = "receipt_id"
    private const val TIMEOUT_MS = 2_000L

    data class Result(val status: String, val error: String? = null) {
        val ok get() = status == "RECEIVED"
    }

    private class Pending(val peer: String) {
        val reply = CompletableDeferred<JSONObject>()
    }

    private val pending = ConcurrentHashMap<String, Pending>()

    fun listen() {
        ConnektClient.channel(CHANNEL).onMessage { msg ->
            val receipt = runCatching { JSONObject(msg.text) }.getOrNull() ?: return@onMessage
            val transfer = pending[receipt.optString(ID)] ?: return@onMessage
            if (msg.src == transfer.peer) transfer.reply.complete(receipt)
        }
    }

    fun receipt(id: String, record: StreamRecord, error: String? = null): JSONObject =
        JSONObject().apply {
            put(ID, id)
            put("ok", record.ok)
            put("status", record.status)
            put("bytes", record.bytes)
            put("crc32", record.crc32)
            put("error", error)
        }

    suspend fun respond(id: String?, record: StreamRecord, error: String? = null) {
        if (id == null) return
        // Queue pressure can drop post(). Wait for the write with a bounded deadline.
        withTimeoutOrNull(TIMEOUT_MS) {
            ConnektClient.channel(CHANNEL).sendTo(record.src, receipt(id, record, error).toString())
        } ?: throw ConnektException(ErrorCode.TIMEOUT, "Sending stream receipt timed out")
    }

    suspend fun push(
        channel: String,
        dst: String,
        meta: Map<String, String>,
        bytes: ByteArray,
        crc32: String,
    ): Result {
        val id = UUID.randomUUID().toString()
        val transfer = if (dst == Target.ALL) null else Pending(dst)
        if (transfer != null) pending[id] = transfer
        try {
            val out = ConnektClient.channel(channel).openStream(
                to = dst,
                meta = if (transfer == null) meta else meta + (ID to id),
            )
            out.writeToEnd { it.write(bytes) }
            // A single peer cannot attest to delivery of a broadcast.
            if (transfer == null) return Result("UNCONFIRMED", "Broadcast sent without receipts")
            val receipt = withTimeoutOrNull(TIMEOUT_MS) { transfer.reply.await() }
                ?: return Result("UNCONFIRMED", "Sent, but no receipt from the receiver")
            if (!receipt.optBoolean("ok")) {
                val status = if (receipt.optString("status") == "ERROR") "ERROR" else "REJECTED"
                return Result(status, receipt.optString("error", "Receiver declined the file"))
            }
            if (receipt.optLong("bytes", -1L) != bytes.size.toLong() || receipt.optString("crc32") != crc32) {
                return Result("ERROR", "Receiver reported a different length or CRC32")
            }
            return Result("RECEIVED")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            val rejected = (e as? ConnektException)?.code == ErrorCode.STREAM_REJECTED
            return Result(if (rejected) "REJECTED" else "ERROR", e.message ?: e.javaClass.simpleName)
        } finally {
            if (transfer != null) pending.remove(id)
        }
    }
}
