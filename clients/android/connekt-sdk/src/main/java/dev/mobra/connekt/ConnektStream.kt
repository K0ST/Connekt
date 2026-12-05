package dev.mobra.connekt

import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean

/** Default chunk size (64 KiB) used for automatic stream slicing to avoid head-of-line blocking. */
const val DEFAULT_STREAM_CHUNK_SIZE: Int = 64 * 1024

internal sealed class InboundStreamItem {
    class Chunk(val bytes: ByteArray) : InboundStreamItem()
    class Closed(val error: ConnektException? = null) : InboundStreamItem()
}

/**
 * Sender handle for a 0-RTT unidirectional outbound stream.
 *
 * Implements [Closeable] so `stream.use { ... }` automatically sends a clean EOF when the block
 * completes. Supports both reliable suspending [write] (with backpressure) and non-blocking
 * [tryWrite] (for low-latency live media/telemetry frames).
 */
class OutboundStream internal constructor(
    val streamId: Int,
    val channel: String,
    private val chunkSize: Int = DEFAULT_STREAM_CHUNK_SIZE,
    private val writeChunkFn: suspend (Int, ByteArray) -> Unit,
    private val tryWriteChunkFn: (Int, ByteArray) -> Boolean,
    private val closeFn: (Int, ErrorCode?, String?) -> Unit,
) : Closeable {
    private val terminated = AtomicBoolean(false)

    @Volatile
    private var remoteError: ConnektException? = null

    /** Returns `true` if this stream has been closed locally or rejected/cancelled by the receiver. */
    val isClosed: Boolean
        get() = terminated.get()

    internal fun onRemoteTerminated(code: ErrorCode, message: String) {
        if (remoteError == null) {
            remoteError = ConnektException(code, message)
        }
        terminated.set(true)
    }

    private fun checkOpen() {
        if (terminated.get()) {
            throw remoteError ?: ConnektException(ErrorCode.STREAM_CANCELLED, "Stream is already closed")
        }
    }

    /**
     * Reliably writes [data] to the stream, automatically slicing buffers larger than [chunkSize]
     * (64 KiB) into zero-JSON-header `STREAM_CHUNK` frames.
     */
    suspend fun write(data: ByteArray) {
        checkOpen()
        if (data.isEmpty()) return
        if (data.size <= chunkSize) {
            writeChunkFn(streamId, data)
            return
        }
        var offset = 0
        while (offset < data.size) {
            checkOpen()
            val end = (offset + chunkSize).coerceAtMost(data.size)
            writeChunkFn(streamId, data.copyOfRange(offset, end))
            offset = end
        }
    }

    /** UTF-8 text overload of [write]. */
    suspend fun write(text: String) = write(text.toByteArray(Charsets.UTF_8))

    /** [Payload] overload of [write]. */
    suspend fun write(payload: Payload) = write(payload.bytes)

    /**
     * Non-blocking write mirroring [ConnektChannel.post]. Returns `false` immediately if the stream
     * is closed/rejected or if the outbound queue is full, without blocking the caller.
     */
    fun tryWrite(data: ByteArray): Boolean {
        if (terminated.get()) return false
        if (data.isEmpty()) return true
        if (data.size <= chunkSize) {
            return tryWriteChunkFn(streamId, data)
        }
        var offset = 0
        while (offset < data.size) {
            if (terminated.get()) return false
            val end = (offset + chunkSize).coerceAtMost(data.size)
            if (!tryWriteChunkFn(streamId, data.copyOfRange(offset, end))) {
                return false
            }
            offset = end
        }
        return true
    }

    /** UTF-8 text overload of [tryWrite]. */
    fun tryWrite(text: String): Boolean = tryWrite(text.toByteArray(Charsets.UTF_8))

    /** [Payload] overload of [tryWrite]. */
    fun tryWrite(payload: Payload): Boolean = tryWrite(payload.bytes)

    /**
     * Streams all bytes from [input] in constant O(1) memory (`chunkSize` buffer, default 64 KiB).
     * Returns total bytes written. Does not close [input] or this stream.
     */
    suspend fun writeFrom(input: InputStream, chunkSize: Int = this.chunkSize): Long {
        val bufSize = chunkSize.coerceAtLeast(1024)
        val buffer = ByteArray(bufSize)
        var total = 0L
        while (true) {
            checkOpen()
            val n = input.read(buffer)
            if (n < 0) break
            if (n == 0) continue
            val slice = if (n == buffer.size) buffer.copyOf() else buffer.copyOf(n)
            writeChunkFn(streamId, slice)
            total += n
        }
        return total
    }

    /** Cleanly closes the stream, sending EOF (`STREAM_CLOSE`) to receivers. */
    override fun close() {
        if (terminated.compareAndSet(false, true)) {
            closeFn(streamId, null, null)
        }
    }

    /** Aborts the stream with an error so receivers fail instead of observing a clean EOF. */
    @JvmOverloads
    fun abort(reason: String = "aborted") {
        if (terminated.compareAndSet(false, true)) {
            closeFn(streamId, ErrorCode.HANDLER_ERROR, reason)
        }
    }
}

/**
 * Receiver handle for an incoming unidirectional stream.
 *
 * Inspect [meta] immediately upon arrival; call [reject] to decline unwanted streams (sending
 * `STREAM_REJECTED` upstream) or collect [chunks] to consume incoming [Payload] frames.
 */
class InboundStream internal constructor(
    val streamId: Int,
    val src: String,
    val channel: String,
    val meta: Map<String, String>,
    internal val itemChannel: Channel<InboundStreamItem>,
    private val terminateUpstreamFn: (Int, ErrorCode, String) -> Unit,
) {
    private val finished = AtomicBoolean(false)

    /** Returns `true` once EOF, error, [reject], or [cancel] has completed this stream. */
    val isFinished: Boolean
        get() = finished.get()

    internal fun markFinished() {
        finished.set(true)
    }

    /**
     * Cold [Flow] emitting each incoming chunk as a [Payload].
     *
     * Completes normally on clean EOF, throws [ConnektException] if the sender aborted or
     * disconnected mid-stream, and automatically cancels upstream if collection stops early.
     */
    val chunks: Flow<Payload> = flow {
        try {
            for (item in itemChannel) {
                when (item) {
                    is InboundStreamItem.Chunk -> emit(Payload(item.bytes))
                    is InboundStreamItem.Closed -> {
                        finished.set(true)
                        if (item.error != null) {
                            throw item.error
                        }
                        return@flow
                    }
                }
            }
            finished.set(true)
        } finally {
            if (!finished.get()) {
                cancel("collector stopped before EOF")
            }
        }
    }

    /**
     * Streams all incoming chunks directly into [output] in constant O(1) memory.
     * Returns total bytes received.
     */
    suspend fun readTo(output: OutputStream): Long {
        var total = 0L
        chunks.collect { payload ->
            output.write(payload.bytes)
            total += payload.size
        }
        output.flush()
        return total
    }

    /**
     * Rejects this stream (typically after inspecting [meta]), dropping any in-flight chunks
     * locally and notifying the sender with [ErrorCode.STREAM_REJECTED].
     */
    @JvmOverloads
    fun reject(reason: String = "rejected") {
        if (finished.compareAndSet(false, true)) {
            itemChannel.close()
            terminateUpstreamFn(streamId, ErrorCode.STREAM_REJECTED, reason)
        }
    }

    /**
     * Cancels this stream mid-transfer and notifies the sender with [ErrorCode.STREAM_CANCELLED].
     */
    @JvmOverloads
    fun cancel(reason: String = "cancelled") {
        if (finished.compareAndSet(false, true)) {
            itemChannel.close()
            terminateUpstreamFn(streamId, ErrorCode.STREAM_CANCELLED, reason)
        }
    }
}
