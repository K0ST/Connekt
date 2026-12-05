package dev.mobra.connekt

import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest

/**
 * Channel-scoped messaging handle providing the 5 core communication verbs:
 * `post`, `send`, `request` (+ `requestAsync`), `onMessage`, and `onRequest`.
 *
 * Outbound calls default to [Target.PC]. Pass another `peerId` for peer-to-peer routing
 * or [Target.ALL] to broadcast unidirectional data.
 */
class ConnektChannel internal constructor(
    val name: String,
    private val clientProvider: () -> ConnektClient?,
) {
    /**
     * Non-blocking fire-and-forget send.
     * Drops the message and returns `false` immediately when offline or if the queue is full.
     */
    @JvmOverloads
    fun post(data: ByteArray, to: String = Target.PC): Boolean =
        clientProvider()?.postInternal(to, name, data) ?: false

    /** Non-blocking UTF-8 text overload of [post]. */
    @JvmOverloads
    fun post(text: String, to: String = Target.PC): Boolean =
        post(text.toByteArray(Charsets.UTF_8), to)

    /** Non-blocking [Payload] overload of [post]. */
    @JvmOverloads
    fun post(payload: Payload, to: String = Target.PC): Boolean =
        post(payload.bytes, to)

    /** Non-blocking multicast [post] to a subset of peers (single wire frame fanned out by PC Hub). */
    fun post(data: ByteArray, to: Collection<String>): Boolean =
        clientProvider()?.postManyInternal(to, name, data) ?: false

    /** Non-blocking multicast UTF-8 text overload of [post]. */
    fun post(text: String, to: Collection<String>): Boolean =
        post(text.toByteArray(Charsets.UTF_8), to)

    /** Non-blocking multicast [Payload] overload of [post]. */
    fun post(payload: Payload, to: Collection<String>): Boolean =
        post(payload.bytes, to)

    /** Suspending reliable send. Throws [ConnektException] if offline or write fails. */
    suspend fun send(data: ByteArray, to: String = Target.PC) {
        val client = clientProvider()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")
        client.sendInternal(to, name, data)
    }

    /** Suspending UTF-8 text overload of [send]. */
    suspend fun send(text: String, to: String = Target.PC) =
        send(text.toByteArray(Charsets.UTF_8), to)

    /** Suspending [Payload] overload of [send]. */
    suspend fun send(payload: Payload, to: String = Target.PC) =
        send(payload.bytes, to)

    /** Suspending multicast reliable send to a subset of peers (single wire frame fanned out by PC Hub). */
    suspend fun send(data: ByteArray, to: Collection<String>) {
        val client = clientProvider()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")
        client.sendManyInternal(to, name, data)
    }

    /** Suspending multicast UTF-8 text overload of [send]. */
    suspend fun send(text: String, to: Collection<String>) =
        send(text.toByteArray(Charsets.UTF_8), to)

    /** Suspending multicast [Payload] overload of [send]. */
    suspend fun send(payload: Payload, to: Collection<String>) =
        send(payload.bytes, to)

    /** Suspending request-response returning a unified [Payload] (`.text` / `.bytes`). */
    suspend fun request(
        data: ByteArray = ByteArray(0),
        to: String = Target.PC,
        timeoutMs: Long = defaultTimeoutMs(),
    ): Payload {
        val client = clientProvider()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")
        return client.requestInternal(to, name, data, timeoutMs)
    }

    /** Suspending UTF-8 text overload of [request]. */
    suspend fun request(
        text: String,
        to: String = Target.PC,
        timeoutMs: Long = defaultTimeoutMs(),
    ): Payload = request(text.toByteArray(Charsets.UTF_8), to, timeoutMs)

    /** Suspending [Payload] overload of [request]. */
    suspend fun request(
        payload: Payload,
        to: String = Target.PC,
        timeoutMs: Long = defaultTimeoutMs(),
    ): Payload = request(payload.bytes, to, timeoutMs)

    /** Callback-based request for Java or non-coroutine callers. */
    @JvmOverloads
    fun requestAsync(
        data: ByteArray,
        to: String = Target.PC,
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

    /** Callback-based UTF-8 text overload of [requestAsync]. */
    @JvmOverloads
    fun requestAsync(
        text: String,
        to: String = Target.PC,
        timeoutMs: Long = defaultTimeoutMs(),
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) = requestAsync(text.toByteArray(Charsets.UTF_8), to, timeoutMs, onSuccess, onError)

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
     * Use `stream.use { ... }` to automatically send EOF when finished.
     */
    suspend fun openStream(
        to: String = Target.PC,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        val client = clientProvider()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")
        return client.openStreamInternal(to, name, meta)
    }

    /**
     * Opens a 0-RTT unidirectional multicast outbound stream to a subset of peers (fanned out
     * zero-copy by PC Hub).
     */
    suspend fun openStream(
        to: Collection<String>,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        val client = clientProvider()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Connekt SDK is not initialized")
        return client.openStreamManyInternal(to, name, meta)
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

    private fun defaultTimeoutMs(): Long = clientProvider()?.defaultRequestTimeoutMs ?: 5_000L
}
