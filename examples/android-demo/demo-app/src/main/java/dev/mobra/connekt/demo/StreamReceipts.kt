package dev.mobra.connekt.demo

import dev.mobra.connekt.Connekt
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.Target
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

// Closing the local stream does not confirm that the receiver consumed the file.
internal object StreamReceipts {
    private const val CHANNEL = "stream_receipt"
    private const val ID = "receipt_id"
    private const val TIMEOUT_MS = 2_000L

    data class Result(val status: String, val error: String? = null) {
        val ok get() = status == "RECEIVED"
    }

    private class Pending(val peer: String) {
        val reply = CompletableDeferred<JSONObject>()
    }

    private val pending = ConcurrentHashMap<String, Pending>()

    fun listen() {
        Connekt.channel(CHANNEL).onMessage { msg ->
            val receipt = runCatching { JSONObject(msg.text) }.getOrNull() ?: return@onMessage
            val transfer = pending[receipt.optString(ID)] ?: return@onMessage
            if (msg.src == transfer.peer) transfer.reply.complete(receipt)
        }
    }

    fun respond(stream: InboundStream, record: StreamRecord, error: String? = null) {
        val id = stream.meta[ID] ?: return
        val receipt = JSONObject().apply {
            put(ID, id)
            put("ok", record.ok)
            put("status", record.status)
            put("bytes", record.bytes)
            put("crc32", record.crc32)
            put("error", error)
        }
        Connekt.channel(CHANNEL).post(receipt.toString(), to = stream.src)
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
            val out = Connekt.channel(channel).openStream(
                to = dst,
                meta = if (transfer == null) meta else meta + (ID to id),
            )
            try {
                out.write(bytes)
                out.close()
            } catch (t: Throwable) {
                out.abort("Stream write failed")
                throw t
            }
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
