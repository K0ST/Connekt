package dev.mobra.connekt

import android.net.Uri
import java.io.File
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest

/**
 * Send to the computer with [send], [post], or [request]. Use [sendTo], [postTo],
 * or [requestTo] to specify a destination. Use [broadcast] for a message to everyone.
 */
class ConnektChannel internal constructor(
    val name: String,
    private val clientProvider: () -> ConnektClient?,
) {
    init {
        require(!name.startsWith(dev.mobra.connekt.internal.FILE_CHANNEL_PREFIX)) { "Reserved file transfer channel" }
    }

    /** Receive one offer at a time per sender. Cancel the subscription to stop receiving. */
    fun onFile(handler: suspend (IncomingFile) -> Unit): Subscription =
        clientProvider()?.files?.subscribe(name, handler) ?: Subscription {}

    suspend fun sendFile(
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = sendFileTo(Target.PC, source, id, name, mime, timeoutMs, meta, onProgress)

    suspend fun sendFile(
        source: File,
        options: FileSendOptions,
    ): FileReceipt = sendFileTo(Target.PC, source, options)

    suspend fun sendFileTo(
        to: String,
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = requireClient().files.send(
        this.name, to, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun sendFileTo(
        to: String,
        source: File,
        options: FileSendOptions,
    ): FileReceipt = requireClient().files.send(
        this.name, to, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    suspend fun sendFileTo(
        to: Collection<String>,
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, to, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun sendFileTo(
        to: Collection<String>,
        source: File,
        options: FileSendOptions,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, to, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    suspend fun broadcastFile(
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, null, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun broadcastFile(
        source: File,
        options: FileSendOptions,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, null, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    suspend fun sendFile(
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = sendFileTo(Target.PC, source, id, name, mime, timeoutMs, meta, onProgress)

    suspend fun sendFile(
        source: Uri,
        options: FileSendOptions,
    ): FileReceipt = sendFileTo(Target.PC, source, options)

    suspend fun sendFileTo(
        to: String,
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = requireClient().files.send(
        this.name, to, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun sendFileTo(
        to: String,
        source: Uri,
        options: FileSendOptions,
    ): FileReceipt = requireClient().files.send(
        this.name, to, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    suspend fun sendFileTo(
        to: Collection<String>,
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, to, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun sendFileTo(
        to: Collection<String>,
        source: Uri,
        options: FileSendOptions,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, to, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    suspend fun broadcastFile(
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, null, source, id, name, mime, timeoutMs, onProgress, meta,
    )

    suspend fun broadcastFile(
        source: Uri,
        options: FileSendOptions,
    ): List<FileResult> = requireClient().files.sendMany(
        this.name, null, source, options.id, options.name, options.mime,
        options.timeoutMs, options.onProgress, options.meta, options.maxBytesPerSec,
    )

    /** Queue a message for the computer. Returns false when offline or the queue is full. */
    fun post(data: ByteArray): Boolean = postTo(Target.PC, data)
    fun post(data: String): Boolean = postTo(Target.PC, data)
    fun post(data: Payload): Boolean = postTo(Target.PC, data)

    /** Queue a message for one peer or a dynamic target such as [Target.ALL]. */
    fun postTo(to: String, data: ByteArray): Boolean =
        clientProvider()?.postInternal(to, name, data) ?: false
    fun postTo(to: String, data: String): Boolean = postTo(to, data.toByteArray(Charsets.UTF_8))
    fun postTo(to: String, data: Payload): Boolean = postTo(to, data.bytes)

    /** Queue one message for the selected peers. The Hub distributes it to the list. */
    fun postTo(to: Collection<String>, data: ByteArray): Boolean =
        clientProvider()?.postManyInternal(to, name, data) ?: false
    fun postTo(to: Collection<String>, data: String): Boolean = postTo(to, data.toByteArray(Charsets.UTF_8))
    fun postTo(to: Collection<String>, data: Payload): Boolean = postTo(to, data.bytes)

    /** Send to the computer, waiting for the write or a [ConnektException]. */
    suspend fun send(data: ByteArray) = sendTo(Target.PC, data)
    suspend fun send(data: String) = sendTo(Target.PC, data)
    suspend fun send(data: Payload) = sendTo(Target.PC, data)

    /** Send to one peer. The target may also be [Target.PC] or [Target.ALL]. */
    suspend fun sendTo(to: String, data: ByteArray) {
        requireClient().sendInternal(to, name, data)
    }
    suspend fun sendTo(to: String, data: String) = sendTo(to, data.toByteArray(Charsets.UTF_8))
    suspend fun sendTo(to: String, data: Payload) = sendTo(to, data.bytes)

    /** Send a single message to the selected peers. */
    suspend fun sendTo(to: Collection<String>, data: ByteArray) {
        requireClient().sendManyInternal(to, name, data)
    }
    suspend fun sendTo(to: Collection<String>, data: String) = sendTo(to, data.toByteArray(Charsets.UTF_8))
    suspend fun sendTo(to: Collection<String>, data: Payload) = sendTo(to, data.bytes)

    /** Send to all other online peers. */
    suspend fun broadcast(data: ByteArray) = sendTo(Target.ALL, data)
    suspend fun broadcast(data: String) = sendTo(Target.ALL, data)
    suspend fun broadcast(data: Payload) = sendTo(Target.ALL, data)

    /** Ask the computer and await a reply. Omitting data sends an empty request. */
    suspend fun request(data: ByteArray = ByteArray(0), timeoutMs: Long = defaultTimeoutMs()): Payload =
        requestTo(Target.PC, data, timeoutMs)
    suspend fun request(data: String, timeoutMs: Long = defaultTimeoutMs()): Payload =
        requestTo(Target.PC, data, timeoutMs)
    suspend fun request(data: Payload, timeoutMs: Long = defaultTimeoutMs()): Payload =
        requestTo(Target.PC, data, timeoutMs)

    /** Ask one peer and await a reply. A broadcast cannot be used for a request. */
    suspend fun requestTo(to: String, data: ByteArray = ByteArray(0), timeoutMs: Long = defaultTimeoutMs()): Payload =
        requireClient().requestInternal(to, name, data, timeoutMs)
    suspend fun requestTo(to: String, data: String, timeoutMs: Long = defaultTimeoutMs()): Payload =
        requestTo(to, data.toByteArray(Charsets.UTF_8), timeoutMs)
    suspend fun requestTo(to: String, data: Payload, timeoutMs: Long = defaultTimeoutMs()): Payload =
        requestTo(to, data.bytes, timeoutMs)

    /** Callback version of [request] for callers outside a coroutine. */
    @JvmOverloads
    fun requestAsync(
        data: ByteArray = ByteArray(0),
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestToAsync(Target.PC, data, timeoutMs, onSuccess, onError)

    @JvmOverloads
    fun requestAsync(
        data: String,
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestToAsync(Target.PC, data, timeoutMs, onSuccess, onError)

    @JvmOverloads
    fun requestAsync(
        data: Payload,
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestToAsync(Target.PC, data, timeoutMs, onSuccess, onError)

    /** Callback version of [requestTo] for callers outside a coroutine. */
    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: ByteArray = ByteArray(0),
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        val client = clientProvider()
        if (client == null) {
            onError(ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized"))
            return
        }
        client.requestAsyncInternal(to, name, data, timeoutMs, onSuccess, onError)
    }

    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: String,
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestToAsync(to, data.toByteArray(Charsets.UTF_8), timeoutMs, onSuccess, onError)

    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: Payload,
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestToAsync(to, data.bytes, timeoutMs, onSuccess, onError)

    /** Subscribes to unidirectional `DATA` messages on this channel. Call `cancel()` to unregister. */
    fun onMessage(listener: (IncomingMessage) -> Unit): Subscription {
        val client = clientProvider() ?: return Subscription {}
        return client.onMessageInternal(name, listener)
    }

    /** Registers a suspend `REQ` handler on this channel. Call `cancel()` to unregister. */
    fun onRequest(handler: suspend (IncomingRequest) -> Payload): Subscription {
        val client = clientProvider() ?: return Subscription {}
        return client.onRequestInternal(name, handler)
    }

    /**
     * Opens a 0-RTT unidirectional outbound stream to a single target (`Target.PC`, `peerId`, or `Target.ALL`).
     * Call [OutboundStream.close] on success and [OutboundStream.abort] on failure.
     */
    suspend fun openStream(
        to: String = Target.PC,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        return requireClient().openStreamInternal(to, name, meta)
    }

    /**
     * Opens a 0-RTT unidirectional multicast outbound stream to a subset of peers (fanned out
     * zero-copy by PC Hub).
     */
    suspend fun openStream(
        to: Collection<String>,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        return requireClient().openStreamManyInternal(to, name, meta)
    }

    /**
     * Registers a suspend handler for incoming unidirectional streams on this channel.
     * Inspect `stream.meta` first and call `stream.reject(...)` to decline unwanted streams,
     * or collect `stream.chunks` to consume payloads. Call `cancel()` to unregister.
     */
    fun onStream(handler: suspend (InboundStream) -> Unit): Subscription {
        val client = clientProvider() ?: return Subscription {}
        return client.onStreamInternal(name, handler)
    }

    private fun requireClient(): ConnektClient = clientProvider()
        ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")

    private fun defaultTimeoutMs(): Long = clientProvider()?.defaultRequestTimeoutMs ?: 5_000L
}
