package com.adbcom.sdk

import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest

/**
 * Channel-scoped handle for modular business plugins (e.g. `"network"`, `"log"`, `"layout"`).
 */
class AdbcomChannel internal constructor(
    val name: String,
    private val clientProvider: () -> AdbcomClient?,
) {
    /** Non-blocking fire-and-forget send to [dst]. Returns `false` if offline or buffer full. */
    fun post(dst: String, payload: ByteArray): Boolean =
        clientProvider()?.post(dst, name, payload) ?: false

    /** Non-blocking fire-and-forget UTF-8 text send to [dst]. Returns `false` if offline. */
    fun postText(dst: String, text: String): Boolean =
        post(dst, text.toByteArray(Charsets.UTF_8))

    /** Non-blocking fire-and-forget send to PC Hub (`"pc"`). Returns `false` if offline. */
    fun postToPc(payload: ByteArray): Boolean = post(AdbcomClient.PEER_PC, payload)

    /** Non-blocking fire-and-forget UTF-8 text send to PC Hub (`"pc"`). Returns `false` if offline. */
    fun postToPc(text: String): Boolean = postText(AdbcomClient.PEER_PC, text)

    /** Non-blocking broadcast to all other online peers (`"*"`). Returns `false` if offline. */
    fun broadcast(payload: ByteArray): Boolean = post(AdbcomClient.PEER_BROADCAST, payload)

    /** Non-blocking UTF-8 broadcast to all other online peers (`"*"`). Returns `false` if offline. */
    fun broadcast(text: String): Boolean = postText(AdbcomClient.PEER_BROADCAST, text)

    /** Suspending send to [dst]. Throws [AdbcomException] if offline or write fails. */
    suspend fun send(dst: String, payload: ByteArray) {
        val client = clientProvider()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized")
        client.send(dst, name, payload)
    }

    /** Suspending UTF-8 send to [dst]. */
    suspend fun sendText(dst: String, text: String) =
        send(dst, text.toByteArray(Charsets.UTF_8))

    /** Suspending send to PC Hub (`"pc"`). */
    suspend fun sendToPc(payload: ByteArray) = send(AdbcomClient.PEER_PC, payload)

    /** Suspending UTF-8 send to PC Hub (`"pc"`). */
    suspend fun sendToPc(text: String) = sendText(AdbcomClient.PEER_PC, text)

    /** Suspending request-response to [dst]. */
    suspend fun request(
        dst: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray {
        val client = clientProvider()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized")
        return client.request(dst, name, payload, timeoutMs)
    }

    /** Suspending UTF-8 request-response to [dst]. */
    suspend fun requestText(
        dst: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = request(dst, text.toByteArray(Charsets.UTF_8), timeoutMs).toString(Charsets.UTF_8)

    /** Suspending request-response to PC Hub (`"pc"`). */
    suspend fun requestPc(
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray = request(AdbcomClient.PEER_PC, payload, timeoutMs)

    /** Suspending UTF-8 request-response to PC Hub (`"pc"`). */
    suspend fun requestPcText(
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = requestText(AdbcomClient.PEER_PC, text, timeoutMs)

    /** Callback-based request for Java or non-coroutine callers. */
    @JvmOverloads
    fun requestAsync(
        dst: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
        onSuccess: (ByteArray) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        val client = clientProvider()
        if (client == null) {
            onError(AdbcomException(ErrorCode.PEER_OFFLINE, "Adbcom SDK not initialized"))
            return
        }
        client.requestAsync(dst, name, payload, timeoutMs, onSuccess, onError)
    }

    /** Subscribes to incoming unidirectional `DATA` messages on this channel. */
    fun onMessage(listener: (IncomingMessage) -> Unit): Subscription {
        val client = clientProvider() ?: return Subscription {}
        return client.onMessage(name, listener)
    }

    /** Registers a suspend `REQ` handler on this channel. */
    fun onRequest(handler: suspend (IncomingRequest) -> ByteArray): Subscription {
        val client = clientProvider() ?: return Subscription {}
        return client.onRequest(name, handler)
    }
}
