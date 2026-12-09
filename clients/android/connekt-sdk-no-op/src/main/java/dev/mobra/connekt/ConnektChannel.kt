package dev.mobra.connekt

import android.net.Uri
import java.io.File
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest

class ConnektChannel internal constructor(val name: String) {
    /** Receive one offer at a time per sender. Cancel the subscription to stop receiving. */
    fun onFile(handler: suspend (IncomingFile) -> Unit): Subscription =
        Subscription {}

    private fun offlineFileResults(to: Collection<String>): List<FileResult> =
        to.distinct().map { peerId ->
            FileResult(
                peerId = peerId,
                status = FileResult.STATUS_FAILED,
                error = ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"),
            )
        }

    private fun offlineBroadcastResults(): List<FileResult> =
        listOf(
            FileResult(
                peerId = Target.PC,
                status = FileResult.STATUS_FAILED,
                error = ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op"),
            ),
        )

    suspend fun sendFile(
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFile(
        source: File,
        options: FileSendOptions,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: String,
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: String,
        source: File,
        options: FileSendOptions,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: Collection<String>,
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = offlineFileResults(to)

    suspend fun sendFileTo(
        to: Collection<String>,
        source: File,
        options: FileSendOptions,
    ): List<FileResult> = offlineFileResults(to)

    suspend fun broadcastFile(
        source: File,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = offlineBroadcastResults()

    suspend fun broadcastFile(
        source: File,
        options: FileSendOptions,
    ): List<FileResult> = offlineBroadcastResults()

    suspend fun sendFile(
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFile(
        source: Uri,
        options: FileSendOptions,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: String,
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: String,
        source: Uri,
        options: FileSendOptions,
    ): FileReceipt = throw ConnektException(ErrorCode.PEER_OFFLINE, "connekt-client-no-op")

    suspend fun sendFileTo(
        to: Collection<String>,
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = offlineFileResults(to)

    suspend fun sendFileTo(
        to: Collection<String>,
        source: Uri,
        options: FileSendOptions,
    ): List<FileResult> = offlineFileResults(to)

    suspend fun broadcastFile(
        source: Uri,
        id: String? = null,
        name: String? = null,
        mime: String? = null,
        timeoutMs: Long = 30_000L,
        meta: Map<String, String> = emptyMap(),
        onProgress: ((FileProgress) -> Unit)? = null,
    ): List<FileResult> = offlineBroadcastResults()

    suspend fun broadcastFile(
        source: Uri,
        options: FileSendOptions,
    ): List<FileResult> = offlineBroadcastResults()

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
