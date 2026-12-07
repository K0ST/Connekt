package dev.mobra.connekt

import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest

class ConnektChannel internal constructor(val name: String) {
    fun post(data: ByteArray): Boolean = false
    fun post(data: String): Boolean = false
    fun post(data: Payload): Boolean = false

    fun postTo(to: String, data: ByteArray): Boolean = false
    fun postTo(to: String, data: String): Boolean = false
    fun postTo(to: String, data: Payload): Boolean = false

    fun postTo(to: Collection<String>, data: ByteArray): Boolean = false
    fun postTo(to: Collection<String>, data: String): Boolean = false
    fun postTo(to: Collection<String>, data: Payload): Boolean = false

    suspend fun send(data: ByteArray) = Unit
    suspend fun send(data: String) = Unit
    suspend fun send(data: Payload) = Unit

    suspend fun sendTo(to: String, data: ByteArray) = Unit
    suspend fun sendTo(to: String, data: String) = Unit
    suspend fun sendTo(to: String, data: Payload) = Unit

    suspend fun sendTo(to: Collection<String>, data: ByteArray) = Unit
    suspend fun sendTo(to: Collection<String>, data: String) = Unit
    suspend fun sendTo(to: Collection<String>, data: Payload) = Unit

    suspend fun broadcast(data: ByteArray) = Unit
    suspend fun broadcast(data: String) = Unit
    suspend fun broadcast(data: Payload) = Unit

    suspend fun request(data: ByteArray = ByteArray(0), timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")
    suspend fun request(data: String, timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")
    suspend fun request(data: Payload, timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun requestTo(to: String, data: ByteArray = ByteArray(0), timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")
    suspend fun requestTo(to: String, data: String, timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")
    suspend fun requestTo(to: String, data: Payload, timeoutMs: Long = 5_000L): Payload =
        throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    @JvmOverloads
    fun requestAsync(
        data: ByteArray = ByteArray(0),
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    @JvmOverloads
    fun requestAsync(
        data: String,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    @JvmOverloads
    fun requestAsync(
        data: Payload,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: ByteArray = ByteArray(0),
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: String,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    @JvmOverloads
    fun requestToAsync(
        to: String,
        data: Payload,
        timeoutMs: Long = 5_000L,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"))
    }

    fun onMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun onRequest(handler: suspend (IncomingRequest) -> Payload): Subscription = Subscription {}

    suspend fun openStream(
        to: String = Target.PC,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun openStream(
        to: Collection<String>,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    fun onStream(handler: suspend (InboundStream) -> Unit): Subscription = Subscription {}
}
