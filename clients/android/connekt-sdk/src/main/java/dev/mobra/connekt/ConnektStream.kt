package dev.mobra.connekt

import dev.mobra.connekt.protocol.ProtocolConstants
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/** Default chunk size (64 KiB) used for automatic stream slicing to avoid head-of-line blocking. */
const val DEFAULT_STREAM_CHUNK_SIZE: Int = 64 * 1024

internal sealed class InboundStreamItem {
    class Chunk(val bytes: ByteArray) : InboundStreamItem()
    class Closed(val error: ConnektException? = null) : InboundStreamItem()
}

/**
 * Sender handle for a 0-RTT unidirectional outbound stream.
 *
 * Call [close] after a successful transfer and [abort] on failure. Kotlin's `use` calls
 * [close] even when its block throws, which can signal a clean end to a partial transfer.
 * Use [write] to wait for space or [tryWrite] for non-blocking delivery.
 */
class OutboundStream internal constructor(
    val streamId: Int,
    val channel: String,
    chunkSize: Int = DEFAULT_STREAM_CHUNK_SIZE,
    private val maxTryWriteChunks: Int = Int.MAX_VALUE,
    private val writeChunkFn: suspend (Int, ByteArray) -> Unit,
    private val tryWriteChunksFn: (Int, List<ByteArray>) -> Boolean,
    private val closeFn: (Int, ErrorCode?, String?) -> Unit,
) : Closeable {
    private val effectiveChunkSize: Int = chunkSize.coerceIn(1, ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN)
    private val terminated = AtomicBoolean(false)
    private val tryWriteLock = Any()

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

    private suspend fun writeChunk(data: ByteArray) {
        try {
            writeChunkFn(streamId, data)
        } catch (e: ConnektException) {
            // A queued chunk may become ineligible while the receiver rejects the stream.
            // Preserve the receiver's reason instead of reporting a generic offline error.
            throw remoteError ?: e
        }
    }

    /**
     * Reliably writes [data] to the stream, automatically slicing buffers larger than [chunkSize]
     * (64 KiB) into zero-JSON-header `STREAM_CHUNK` frames.
     */
    suspend fun write(data: ByteArray) {
        checkOpen()
        if (data.isEmpty()) return
        if (data.size <= effectiveChunkSize) {
            writeChunk(data.copyOf())
            return
        }
        var offset = 0
        while (offset < data.size) {
            checkOpen()
            val end = (offset + effectiveChunkSize).coerceAtMost(data.size)
            writeChunk(data.copyOfRange(offset, end))
            offset = end
        }
    }

    /** UTF-8 text overload of [write]. */
    suspend fun write(text: String) = write(text.toByteArray(Charsets.UTF_8))

    /** [Payload] overload of [write]. */
    suspend fun write(payload: Payload) = write(payload.bytes)

    /**
     * Non-blocking all-or-nothing write mirroring [ConnektChannel.post].
     *
     * Atomically reserves capacity for all chunks of [data] before enqueuing any of them.
     * Returns `false` immediately without sending partial data if the stream is closed/rejected,
     * if the outbound bulk queue lacks space for the entire write, or if [data] exceeds the total
     * bulk queue capacity (32 x 64 KiB = 2 MiB at default chunk size). Use suspending [write] or
     * [writeFrom] for payloads larger than 2 MiB.
     */
    fun tryWrite(data: ByteArray): Boolean {
        if (terminated.get()) return false
        if (data.isEmpty()) return true
        val chunks = if (data.size <= effectiveChunkSize) {
            listOf(data.copyOf())
        } else {
            val count = (data.size + effectiveChunkSize - 1) / effectiveChunkSize
            if (count > maxTryWriteChunks) return false
            val list = ArrayList<ByteArray>(count)
            var offset = 0
            while (offset < data.size) {
                val end = (offset + effectiveChunkSize).coerceAtMost(data.size)
                list.add(data.copyOfRange(offset, end))
                offset = end
            }
            list
        }
        synchronized(tryWriteLock) {
            if (terminated.get()) return false
            return tryWriteChunksFn(streamId, chunks)
        }
    }

    /** UTF-8 text overload of [tryWrite]. */
    fun tryWrite(text: String): Boolean = tryWrite(text.toByteArray(Charsets.UTF_8))

    /** [Payload] overload of [tryWrite]. */
    fun tryWrite(payload: Payload): Boolean = tryWrite(payload.bytes)

    /**
     * Streams all bytes from [input] in constant O(1) memory (`chunkSize` buffer, default 64 KiB).
     * Returns total bytes written. Does not close [input] or this stream.
     */
    suspend fun writeFrom(input: InputStream, chunkSize: Int = this.effectiveChunkSize): Long {
        val bufSize = chunkSize.coerceIn(1024, ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN)
        val buffer = ByteArray(bufSize)
        var total = 0L
        while (true) {
            checkOpen()
            val n = input.read(buffer)
            if (n < 0) break
            if (n == 0) continue
            val slice = if (n == buffer.size) buffer.copyOf() else buffer.copyOf(n)
            writeChunk(slice)
            total += n
        }
        return total
    }

    /** Cleanly closes the stream, sending EOF (`STREAM_CLOSE`) to receivers. */
    override fun close() {
        synchronized(tryWriteLock) {
            if (terminated.compareAndSet(false, true)) {
                closeFn(streamId, null, null)
            }
        }
    }

    /** Aborts the stream with an error so receivers fail instead of observing a clean EOF. */
    @JvmOverloads
    fun abort(reason: String = "aborted") {
        synchronized(tryWriteLock) {
            if (terminated.compareAndSet(false, true)) {
                closeFn(streamId, ErrorCode.HANDLER_ERROR, reason)
            }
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
    private val maxBufferBytes: Long = DEFAULT_INBOUND_MAX_BUFFER_BYTES,
) {
    private val finished = AtomicBoolean(false)
    private val remoteTerminated = AtomicBoolean(false)
    private val localAborted = AtomicBoolean(false)
    private val terminalError = AtomicReference<ConnektException?>(null)
    private val bufferedBytes = AtomicLong(0L)

    /** Returns `true` once EOF, error, [reject], or [cancel] has completed this stream. */
    val isFinished: Boolean
        get() = finished.get()

    /**
     * Non-blocking chunk enqueue bounded by both [itemChannel] slot capacity and [maxBufferBytes].
     * Returns `true` if accepted (or silently ignored because this stream is already finished),
     * or `false` if the stream buffer is full so the caller can fail this slow stream without
     * blocking the shared session read loop.
     */
    internal fun tryEnqueueChunk(bytes: ByteArray): Boolean {
        if (finished.get() || remoteTerminated.get()) return true
        val len = bytes.size.toLong()
        // Reserve byte budget BEFORE placing the chunk in itemChannel so a fast consumer popping
        // the chunk immediately can never release bytes before they are accounted.
        while (true) {
            val cur = bufferedBytes.get()
            if (cur > 0L && cur + len > maxBufferBytes) {
                return false
            }
            if (bufferedBytes.compareAndSet(cur, cur + len)) {
                break
            }
        }
        val res = itemChannel.trySend(InboundStreamItem.Chunk(bytes))
        if (res.isSuccess) {
            return true
        }
        bufferedBytes.addAndGet(-len)
        return finished.get() || remoteTerminated.get()
    }

    internal fun bufferedBytesForTest(): Long = bufferedBytes.get()

    /**
     * Signals clean EOF independently of [itemChannel] capacity; all already-buffered chunks
     * remain readable before [chunks] completes normally.
     */
    internal fun completeEof() {
        if (remoteTerminated.compareAndSet(false, true)) {
            itemChannel.close()
        }
    }

    /**
     * Signals a terminal stream failure independently of [itemChannel] capacity so consumers
     * always observe [error] rather than a misleading clean EOF when the buffer is full.
     */
    internal fun fail(error: ConnektException) {
        if (finished.get()) return
        if (remoteTerminated.compareAndSet(false, true)) {
            terminalError.compareAndSet(null, error)
            finished.set(true)
            itemChannel.close(error)
        }
    }

    /**
     * Aborts a slow stream whose inbound buffer overflowed, failing consumers with
     * [ErrorCode.STREAM_CANCELLED], reclaiming buffered memory, and notifying the sender upstream.
     */
    internal fun failOverflow(reason: String) {
        if (finished.compareAndSet(false, true)) {
            remoteTerminated.set(true)
            val err = ConnektException(ErrorCode.STREAM_CANCELLED, reason)
            terminalError.compareAndSet(null, err)
            localAborted.set(true)
            itemChannel.close(err)
            drainBufferedChunks()
            terminateUpstreamFn(streamId, ErrorCode.STREAM_CANCELLED, reason)
        }
    }

    private fun drainBufferedChunks() {
        while (true) {
            val item = itemChannel.tryReceive().getOrNull() ?: break
            if (item is InboundStreamItem.Chunk) {
                releaseBufferedBytes(item.bytes.size)
            }
        }
    }

    private fun releaseBufferedBytes(size: Int) {
        bufferedBytes.addAndGet(-size.toLong())
    }

    /**
     * Cold [Flow] emitting each incoming chunk as a [Payload].
     *
     * Completes normally on clean EOF, throws [ConnektException] if the sender aborted,
     * disconnected mid-stream, overflowed, or if the receiver called [cancel] / [reject],
     * and automatically cancels upstream if collection stops early.
     */
    val chunks: Flow<Payload> = flow {
        try {
            if (localAborted.get()) {
                finished.set(true)
                throw terminalError.get() ?: ConnektException(ErrorCode.STREAM_CANCELLED, "Stream cancelled")
            }
            for (item in itemChannel) {
                when (item) {
                    is InboundStreamItem.Chunk -> {
                        releaseBufferedBytes(item.bytes.size)
                        if (localAborted.get()) {
                            finished.set(true)
                            throw terminalError.get()
                                ?: ConnektException(ErrorCode.STREAM_CANCELLED, "Stream cancelled")
                        }
                        emit(Payload(item.bytes))
                    }
                    is InboundStreamItem.Closed -> {
                        finished.set(true)
                        if (item.error != null) {
                            throw item.error
                        }
                        return@flow
                    }
                }
            }
            val err = terminalError.get()
            finished.set(true)
            if (err != null) {
                throw err
            }
        } catch (e: ConnektException) {
            if (e === terminalError.get()) {
                finished.set(true)
            }
            throw e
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
     * locally, failing any active [readTo]/[chunks] reader with [ErrorCode.STREAM_CANCELLED],
     * and notifying the sender with [ErrorCode.STREAM_REJECTED].
     */
    @JvmOverloads
    fun reject(reason: String = "rejected") {
        if (finished.compareAndSet(false, true)) {
            remoteTerminated.set(true)
            val err = ConnektException(ErrorCode.STREAM_CANCELLED, reason)
            terminalError.compareAndSet(null, err)
            localAborted.set(true)
            itemChannel.close(err)
            drainBufferedChunks()
            terminateUpstreamFn(streamId, ErrorCode.STREAM_REJECTED, reason)
        }
    }

    /**
     * Cancels this stream mid-transfer, failing any active [readTo]/[chunks] reader with
     * [ErrorCode.STREAM_CANCELLED] and notifying the sender with [ErrorCode.STREAM_CANCELLED].
     */
    @JvmOverloads
    fun cancel(reason: String = "cancelled") {
        if (finished.compareAndSet(false, true)) {
            remoteTerminated.set(true)
            val err = ConnektException(ErrorCode.STREAM_CANCELLED, reason)
            terminalError.compareAndSet(null, err)
            localAborted.set(true)
            itemChannel.close(err)
            drainBufferedChunks()
            terminateUpstreamFn(streamId, ErrorCode.STREAM_CANCELLED, reason)
        }
    }

    internal companion object {
        internal const val DEFAULT_INBOUND_MAX_BUFFER_BYTES: Long = 8L * 1024L * 1024L
    }
}
