package dev.mobra.connekt

import dev.mobra.connekt.protocol.ProtocolConstants
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.io.Closeable
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/** Default chunk size (64 KiB) used for automatic stream slicing to avoid head-of-line blocking. */
const val DEFAULT_STREAM_CHUNK_SIZE: Int = 64 * 1024

internal sealed class InboundStreamItem {
    class Chunk(val bytes: ByteArray, val receivedGroup: String? = null) : InboundStreamItem()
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
    internal var fileAcks: MutableStateFlow<Long>? = null
    internal fun chunkCount(size: Int): Int = if (size == 0) 0 else 1 + (size - 1) / effectiveChunkSize
    private val stateLock = Any()
    private val writeMutex = Mutex()
    private var closePending = false
    @Volatile private var pendingWrites = 0
    @Volatile private var terminalError: ConnektException? = null

    @Volatile private var closed = false

    /** Closed for new writes. A clean close lets previously accepted writes finish. */
    val isClosed: Boolean
        get() = closed

    internal fun ensureOpen() {
        if (isClosed) {
            throw terminalError ?: ConnektException(ErrorCode.STREAM_CANCELLED, "Stream is already closed")
        }
    }

    internal fun onRemoteTerminated(code: ErrorCode, message: String) {
        synchronized(stateLock) {
            if (terminalError == null) terminalError = ConnektException(code, message)
            closePending = false
            closed = true
        }
    }

    // Register before suspending so a concurrent close cannot jump ahead of a waiting writer.
    // The mutex spans the entire write, but belongs only to this stream.
    private suspend inline fun <T> serializedWrite(block: () -> T): T {
        synchronized(stateLock) {
            ensureOpen()
            pendingWrites++
        }
        var succeeded = false
        try {
            return writeMutex.withLock {
                terminalError?.let { throw it }
                block().also { succeeded = true }
            }
        } finally {
            finishWrite(succeeded)
        }
    }

    private fun finishWrite(succeeded: Boolean) {
        synchronized(stateLock) {
            pendingWrites--
            if (!closePending || (succeeded && pendingWrites > 0)) return
            closePending = false
            if (!succeeded) {
                terminalError = ConnektException(ErrorCode.STREAM_CANCELLED, "Write failed while closing")
            }
        }
        if (succeeded) closeFn(streamId, null, null)
        else closeFn(streamId, ErrorCode.HANDLER_ERROR, "Write failed while closing")
    }

    private suspend fun writeChunk(data: ByteArray) {
        terminalError?.let { throw it }
        try {
            writeChunkFn(streamId, data)
        } catch (e: ConnektException) {
            // A queued chunk may become ineligible while the receiver rejects the stream.
            // Preserve the receiver's reason instead of reporting a generic offline error.
            throw terminalError ?: e
        }
    }

    /**
     * Reliably writes [data] to the stream, automatically slicing buffers larger than [chunkSize]
     * (64 KiB) into zero-JSON-header `STREAM_CHUNK` frames.
     */
    suspend fun write(data: ByteArray) = serializedWrite {
        var offset = 0
        while (offset < data.size) {
            val end = offset + minOf(effectiveChunkSize, data.size - offset)
            writeChunk(data.copyOfRange(offset, end))
            offset = end
        }
    }

    /**
     * Internal fast path for callers transferring sole ownership of [data] (must not mutate [data]
     * after calling). Avoids an extra copy when [data] already fits within [effectiveChunkSize].
     */
    internal suspend fun writeOwned(data: ByteArray) = serializedWrite {
        if (data.isEmpty()) return@serializedWrite
        if (data.size <= effectiveChunkSize) {
            writeChunk(data)
            return@serializedWrite
        }
        var offset = 0
        while (offset < data.size) {
            val end = offset + minOf(effectiveChunkSize, data.size - offset)
            writeChunk(data.copyOfRange(offset, end))
            offset = end
        }
    }

    /** UTF-8 text overload of [write]. */
    suspend fun write(text: String) = writeOwned(text.toByteArray(Charsets.UTF_8))

    /** [Payload] overload of [write]. */
    suspend fun write(payload: Payload) = write(payload.bytes)

    /**
     * Non-blocking all-or-nothing write mirroring [ConnektChannel.post].
     *
     * Atomically reserves capacity for all chunks of [data] before enqueuing any of them.
     * Returns `false` immediately without sending partial data if the stream is closed or busy,
     * if the outbound bulk queue lacks space for the entire write, or if [data] exceeds the total
     * bulk queue capacity (32 x 64 KiB = 2 MiB at default chunk size). Use suspending [write] or
     * [writeFrom] for payloads larger than 2 MiB.
     */
    fun tryWrite(data: ByteArray): Boolean {
        if (isClosed || pendingWrites > 0) return false
        if (data.isEmpty()) return true
        val chunks = if (data.size <= effectiveChunkSize) {
            listOf(data.copyOf())
        } else {
            val count = 1 + (data.size - 1) / effectiveChunkSize
            if (count > maxTryWriteChunks) return false
            val list = ArrayList<ByteArray>(count)
            var offset = 0
            while (offset < data.size) {
                val end = offset + minOf(effectiveChunkSize, data.size - offset)
                list.add(data.copyOfRange(offset, end))
                offset = end
            }
            list
        }
        synchronized(stateLock) {
            if (isClosed || pendingWrites > 0) return false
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
     * Reads run in the caller's context. Use Dispatchers.IO for blocking file reads.
     */
    suspend fun writeFrom(input: InputStream, chunkSize: Int = this.effectiveChunkSize): Long = serializedWrite {
        val bufSize = chunkSize.coerceIn(1, ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN)
        val buffer = ByteArray(bufSize)
        var total = 0L
        while (true) {
            currentCoroutineContext().ensureActive()
            terminalError?.let { throw it }
            val n = input.read(buffer)
            currentCoroutineContext().ensureActive()
            if (n < 0) break
            if (n == 0) continue
            writeChunk(buffer.copyOf(n))
            total += n
        }
        total
    }

    /** Stops accepting writes and sends EOF after all previously accepted writes finish. */
    override fun close() {
        synchronized(stateLock) {
            if (isClosed) return
            closed = true
            if (pendingWrites > 0) {
                closePending = true
                return
            }
        }
        closeFn(streamId, null, null)
    }

    /** Aborts the stream with an error so receivers fail instead of observing a clean EOF. */
    @JvmOverloads
    fun abort(reason: String = "aborted") = abortWithCode(ErrorCode.HANDLER_ERROR, reason)

    internal fun abortWithCode(code: ErrorCode, reason: String) {
        synchronized(stateLock) {
            if (isClosed && !closePending) return
            closed = true
            closePending = false
            terminalError = ConnektException(ErrorCode.STREAM_CANCELLED, reason)
        }
        closeFn(streamId, code, reason)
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
    private val terminateUpstreamFn: (InboundStream, ErrorCode, String) -> Unit,
    private val maxBufferBytes: Long = DEFAULT_INBOUND_MAX_BUFFER_BYTES,
) {
    private val finished = AtomicBoolean(false)
    private val readerClaimed = AtomicBoolean(false)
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
    internal var currentReadGroup: String? = null
        private set

    internal fun tryEnqueueChunk(bytes: ByteArray, receivedGroup: String? = null): Boolean {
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
        val res = itemChannel.trySend(InboundStreamItem.Chunk(bytes, receivedGroup))
        if (res.isSuccess) {
            return true
        }
        bufferedBytes.addAndGet(-len)
        return finished.get() || remoteTerminated.get()
    }

    internal val bufferedByteCount: Long get() = bufferedBytes.get()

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
            terminateUpstreamFn(this, ErrorCode.STREAM_CANCELLED, reason)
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

    private val rawChunks: Flow<ByteArray> = flow {
        // Fail before entering the cleanup block so a second reader cannot cancel the first.
        if (!readerClaimed.compareAndSet(false, true)) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "An inbound stream can only be read once")
        }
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
                        currentReadGroup = item.receivedGroup
                        emit(item.bytes)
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
     * Single-use [Flow] emitting each incoming chunk as a [Payload].
     * Collect once or call [readTo]. A second reader fails with [ErrorCode.INVALID_REQUEST].
     *
     * Completes normally on clean EOF, throws [ConnektException] if the sender aborted,
     * disconnected mid-stream, overflowed, or if the receiver called [cancel] / [reject],
     * and automatically cancels upstream if collection stops early.
     */
    val chunks: Flow<Payload> = rawChunks.map { Payload(it) }

    /**
     * Streams all incoming chunks directly into [output] in constant O(1) memory.
     * Returns total bytes received. This consumes the same single-use stream as [chunks].
     */
    suspend fun readTo(output: OutputStream): Long {
        var total = 0L
        rawChunks.collect { bytes ->
            output.write(bytes)
            total += bytes.size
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
            terminateUpstreamFn(this, ErrorCode.STREAM_REJECTED, reason)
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
            terminateUpstreamFn(this, ErrorCode.STREAM_CANCELLED, reason)
        }
    }

    internal companion object {
        internal const val DEFAULT_INBOUND_MAX_BUFFER_BYTES: Long = 8L * 1024L * 1024L
    }
}
