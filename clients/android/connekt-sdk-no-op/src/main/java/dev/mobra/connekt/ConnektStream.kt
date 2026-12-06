package dev.mobra.connekt

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream

const val DEFAULT_STREAM_CHUNK_SIZE: Int = 64 * 1024

class OutboundStream internal constructor(
    val streamId: Int = 0,
    val channel: String = "",
) : Closeable {
    val isClosed: Boolean = true

    suspend fun write(data: ByteArray) = Unit
    suspend fun write(text: String) = Unit
    suspend fun write(payload: Payload) = Unit

    /**
     * Non-blocking all-or-nothing write (no-op stub: always returns `false`).
     *
     * In the real SDK, payloads exceeding the 2 MiB bulk queue capacity also return `false`
     * without partial writes; use suspending [write] or [writeFrom] for larger payloads.
     */
    fun tryWrite(data: ByteArray): Boolean = false
    fun tryWrite(text: String): Boolean = false
    fun tryWrite(payload: Payload): Boolean = false

    suspend fun writeFrom(input: InputStream, chunkSize: Int = DEFAULT_STREAM_CHUNK_SIZE): Long = 0L

    override fun close() = Unit

    @JvmOverloads
    fun abort(reason: String = "aborted") = Unit
}

class InboundStream internal constructor(
    val streamId: Int = 0,
    val src: String = "",
    val channel: String = "",
    val meta: Map<String, String> = emptyMap(),
) {
    val isFinished: Boolean = true
    val chunks: Flow<Payload> = emptyFlow()

    suspend fun readTo(output: OutputStream): Long = 0L

    @JvmOverloads
    fun reject(reason: String = "rejected") = Unit

    @JvmOverloads
    fun cancel(reason: String = "cancelled") = Unit
}
