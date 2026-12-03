package com.adbcom.sdk

import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest

class AdbcomChannel internal constructor(val name: String) {
    fun post(dst: String, payload: ByteArray): Boolean = false
    fun postText(dst: String, text: String): Boolean = false
    fun postToPc(payload: ByteArray): Boolean = false
    fun postToPc(text: String): Boolean = false
    fun broadcast(payload: ByteArray): Boolean = false
    fun broadcast(text: String): Boolean = false

    suspend fun send(dst: String, payload: ByteArray) = Unit
    suspend fun sendText(dst: String, text: String) = Unit
    suspend fun sendToPc(payload: ByteArray) = Unit
    suspend fun sendToPc(text: String) = Unit

    suspend fun request(
        dst: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

    suspend fun requestText(
        dst: String,
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

    suspend fun requestPc(
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
    ): ByteArray = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

    suspend fun requestPcText(
        text: String,
        timeoutMs: Long = 5_000L,
    ): String = throw AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op")

    @JvmOverloads
    fun requestAsync(
        dst: String,
        payload: ByteArray,
        timeoutMs: Long = 5_000L,
        onSuccess: (ByteArray) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        onError(AdbcomException(ErrorCode.PEER_OFFLINE, "adbcom-sdk-no-op"))
    }

    fun onMessage(listener: (IncomingMessage) -> Unit): Subscription = Subscription {}
    fun onRequest(handler: suspend (IncomingRequest) -> ByteArray): Subscription = Subscription {}
}
