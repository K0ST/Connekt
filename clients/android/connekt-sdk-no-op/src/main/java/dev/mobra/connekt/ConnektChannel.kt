package dev.mobra.connekt

import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest

class ConnektChannel internal constructor(val name: String) {
    @JvmOverloads
    fun post(data: ByteArray, to: String = Target.PC): Boolean = false

    @JvmOverloads
    fun post(text: String, to: String = Target.PC): Boolean = false

    @JvmOverloads
    fun post(payload: Payload, to: String = Target.PC): Boolean = false

    fun post(data: ByteArray, to: Collection<String>): Boolean = false
    fun post(text: String, to: Collection<String>): Boolean = false
    fun post(payload: Payload, to: Collection<String>): Boolean = false

    suspend fun send(data: ByteArray, to: String = Target.PC) = Unit
    suspend fun send(text: String, to: String = Target.PC) = Unit
    suspend fun send(payload: Payload, to: String = Target.PC) = Unit
    suspend fun send(data: ByteArray, to: Collection<String>) = Unit
    suspend fun send(text: String, to: Collection<String>) = Unit
    suspend fun send(payload: Payload, to: Collection<String>) = Unit

    suspend fun request(
        data: ByteArray = ByteArray(0),
        to: String = Target.PC,
        timeoutMs: Long = 5_000L,
    ): Payload = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op")

    suspend fun request(
        text: String,
        to: String = Target.PC,
        timeoutMs: Long = 5_000L,
    ): Payload = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op")

    suspend fun request(
        payload: Payload,
        to: String = Target.PC,
        timeoutMs: Long = 5_000L,
    ): Payload = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op")

    @JvmOverloads
    fun requestAsync(
        data: ByteArray,
        to: String = Target.PC,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op"))
    }

    @JvmOverloads
    fun requestAsync(
        text: String,
        to: String = Target.PC,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op"))
    }

    fun onMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun onRequest(handler: suspend (IncomingRequest) -> Payload): Subscription = Subscription {}

    suspend fun openStream(
        to: String = Target.PC,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op")

    suspend fun openStream(
        to: Collection<String>,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-sdk-no-op")

    fun onStream(handler: suspend (InboundStream) -> Unit): Subscription = Subscription {}
}
