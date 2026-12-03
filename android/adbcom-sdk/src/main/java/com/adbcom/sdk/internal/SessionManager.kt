package com.adbcom.sdk.internal

import com.adbcom.sdk.AdbcomConfig
import com.adbcom.sdk.AdbcomException
import com.adbcom.sdk.ErrorCode
import com.adbcom.sdk.protocol.ConnectionState
import com.adbcom.sdk.protocol.Frame
import com.adbcom.sdk.protocol.FrameType
import com.adbcom.sdk.protocol.HelloAckHeader
import com.adbcom.sdk.protocol.HelloHeader
import com.adbcom.sdk.protocol.IncomingMessage
import com.adbcom.sdk.protocol.IncomingRequest
import com.adbcom.sdk.protocol.PeerInfo
import com.adbcom.sdk.protocol.PeerListCodec
import com.adbcom.sdk.protocol.ProtocolConstants
import com.adbcom.sdk.protocol.RouteHeader
import com.adbcom.sdk.protocol.TransportKind
import com.adbcom.sdk.transport.FrameConnection
import com.adbcom.sdk.transport.TransportClient
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

internal class SessionManager(
    val identity: LocalIdentity,
    private val config: AdbcomConfig,
    initialTransports: List<TransportClient>,
) {
    private val tag = "AdbcomSDK"

    private val running = AtomicBoolean(false)
    private var scope: CoroutineScope? = null
    private val transports = CopyOnWriteArrayList<TransportClient>(initialTransports)

    private val activeConnections = ConcurrentHashMap<TransportKind, FrameConnection>()
    private val pendingRequests = ConcurrentHashMap<Int, CompletableDeferred<ByteArray>>()
    private val nextReqId = AtomicInteger(1)

    private val messageListeners = ConcurrentHashMap<String, CopyOnWriteArrayList<(IncomingMessage) -> Unit>>()
    private val globalMessageListeners = CopyOnWriteArrayList<(IncomingMessage) -> Unit>()
    private val requestHandlers = ConcurrentHashMap<String, suspend (IncomingRequest) -> ByteArray>()

    private val _connectionState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)
    val connectionState: StateFlow<ConnectionState> = _connectionState.asStateFlow()

    private val _peers = MutableStateFlow<List<PeerInfo>>(emptyList())
    val peers: StateFlow<List<PeerInfo>> = _peers.asStateFlow()

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val newScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = newScope
        _connectionState.value = ConnectionState.Connecting

        for (transport in transports) {
            newScope.launch {
                runTransportLoop(transport)
            }
        }
    }

    /** Registers an additional transport at runtime and launches its loop if already started. */
    fun addTransport(transport: TransportClient) {
        transports.add(transport)
        if (running.get()) {
            scope?.launch {
                runTransportLoop(transport)
            }
        }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        scope?.cancel()
        scope = null

        val conns = activeConnections.values.toList()
        activeConnections.clear()
        conns.forEach { it.close() }

        val pending = pendingRequests.values.toList()
        pendingRequests.clear()
        pending.forEach {
            it.completeExceptionally(AdbcomException(ErrorCode.PEER_OFFLINE, "SDK stopped"))
        }

        _peers.value = emptyList()
        _connectionState.value = ConnectionState.Disconnected
    }

    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit) {
        messageListeners.computeIfAbsent(channel) { CopyOnWriteArrayList() }.add(listener)
    }

    fun removeMessageListener(channel: String, listener: (IncomingMessage) -> Unit) {
        messageListeners[channel]?.remove(listener)
    }

    fun onAnyMessage(listener: (IncomingMessage) -> Unit) {
        globalMessageListeners.add(listener)
    }

    fun removeAnyMessageListener(listener: (IncomingMessage) -> Unit) {
        globalMessageListeners.remove(listener)
    }

    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> ByteArray) {
        requestHandlers[channel] = handler
    }

    fun removeRequestHandler(channel: String): Boolean {
        return requestHandlers.remove(channel) != null
    }

    suspend fun send(dst: String, channel: String, payload: ByteArray) {
        val conn = selectActiveConnection()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        withContext(Dispatchers.IO) {
            conn.writeFrame(frame)
        }
    }

    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): ByteArray {
        if (dst == ProtocolConstants.PEER_BROADCAST || dst.isBlank()) {
            throw AdbcomException(ErrorCode.INVALID_REQUEST, "Invalid request destination: '$dst'")
        }
        val conn = selectActiveConnection()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")

        val reqId = allocReqId()
        val deferred = CompletableDeferred<ByteArray>()
        pendingRequests[reqId] = deferred

        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(
            type = FrameType.REQ,
            jsonHeader = header.toJsonString(),
            payload = payload,
            reqId = reqId,
        )

        try {
            withContext(Dispatchers.IO) {
                conn.writeFrame(frame)
            }
            return withTimeout(timeoutMs) {
                deferred.await()
            }
        } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
            throw AdbcomException(ErrorCode.TIMEOUT, "Request timed out after ${timeoutMs}ms", e)
        } finally {
            pendingRequests.remove(reqId)
        }
    }

    private fun allocReqId(): Int {
        while (true) {
            val id = nextReqId.getAndIncrement() and 0x7FFF_FFFF
            if (id != 0) return id
        }
    }

    private fun selectActiveConnection(): FrameConnection? {
        return activeConnections.entries
            .maxByOrNull { it.key.priority }
            ?.value
    }

    private fun refreshConnectionState() {
        val kinds = activeConnections.keys.sortedWith(
            compareByDescending<TransportKind> { it.priority }.thenBy { it.wireName },
        )
        _connectionState.value = if (kinds.isEmpty()) {
            if (running.get()) ConnectionState.Connecting else ConnectionState.Disconnected
        } else {
            ConnectionState.Connected(kinds.first(), kinds)
        }
    }

    private suspend fun runTransportLoop(transport: TransportClient) {
        var backoffMs = 500L
        while (running.get()) {
            var conn: FrameConnection? = null
            var pingJob: Job? = null
            try {
                conn = transport.connect()
                val ack = performHandshake(conn)
                backoffMs = 500L

                val old = activeConnections.put(transport.kind, conn)
                old?.close()
                refreshConnectionState()
                config.logger.info(
                    tag,
                    "Connected via ${transport.kind.wireName} as ${ack.acceptedPeerId}",
                )

                val activeConn = conn
                pingJob = scope?.launch {
                    val interval = ack.heartbeatIntervalMs.coerceAtLeast(2_000L)
                    while (isActive) {
                        delay(interval)
                        try {
                            activeConn.writeFrame(Frame(FrameType.PING))
                        } catch (_: Exception) {
                            break
                        }
                    }
                }

                // Blocking read loop on Dispatchers.IO.
                while (running.get()) {
                    val frame = activeConn.readFrame() ?: break
                    handleFrame(activeConn, frame)
                }
            } catch (e: Exception) {
                if (running.get()) {
                    config.logger.debug(
                        tag,
                        "Transport ${transport.kind.wireName} disconnected: ${e.message}",
                    )
                }
            } finally {
                pingJob?.cancel()
                if (conn != null) {
                    activeConnections.remove(transport.kind, conn)
                    conn.close()
                }
                refreshConnectionState()
                if (activeConnections.isEmpty()) {
                    _peers.value = emptyList()
                    failAllPending("Disconnected from PC Hub")
                }
            }

            if (running.get()) {
                delay(backoffMs)
                backoffMs = (backoffMs * 2).coerceAtMost(config.maxReconnectDelayMs)
            }
        }
    }

    private suspend fun performHandshake(conn: FrameConnection): HelloAckHeader {
        val hello = HelloHeader(
            peerId = identity.peerId,
            deviceId = identity.deviceId,
            packageName = identity.packageName,
            appName = identity.appName,
            processName = identity.processName,
            pid = identity.pid,
            model = identity.model,
            manufacturer = identity.manufacturer,
            osVersion = identity.osVersion,
            transport = conn.transport,
        )
        val helloFrame = Frame.withJsonHeader(FrameType.HELLO, hello.toJsonString())
        return withTimeout(config.handshakeTimeoutMs) {
            withContext(Dispatchers.IO) {
                conn.writeFrame(helloFrame)
                val ackFrame = conn.readFrame()
                    ?: throw AdbcomException(ErrorCode.INTERNAL_ERROR, "EOF before HELLO_ACK")
                if (ackFrame.type != FrameType.HELLO_ACK) {
                    throw AdbcomException(
                        ErrorCode.INTERNAL_ERROR,
                        "Expected HELLO_ACK, got ${ackFrame.type}",
                    )
                }
                HelloAckHeader.fromJsonString(ackFrame.headerAsString())
            }
        }
    }

    private fun handleFrame(conn: FrameConnection, frame: Frame) {
        when (frame.type) {
            FrameType.PING -> {
                runCatching { conn.writeFrame(frame.copy(type = FrameType.PONG)) }
            }
            FrameType.PONG -> Unit
            FrameType.PEER_LIST -> {
                runCatching {
                    _peers.value = PeerListCodec.parsePeers(frame.headerAsString())
                }.onFailure {
                    config.logger.warn(tag, "Failed to parse PEER_LIST: ${it.message}", it)
                }
            }
            FrameType.DATA -> {
                val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }
                    .getOrNull() ?: return
                val msg = IncomingMessage(
                    src = route.src,
                    dst = route.dst,
                    channel = route.ch,
                    payload = frame.payload,
                )
                globalMessageListeners.forEach { listener ->
                    runCatching { listener(msg) }
                }
                messageListeners[route.ch]?.forEach { listener ->
                    runCatching { listener(msg) }
                }
            }
            FrameType.REQ -> {
                val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }
                    .getOrNull() ?: return
                val req = IncomingRequest(
                    reqId = frame.reqId,
                    src = route.src,
                    channel = route.ch,
                    payload = frame.payload,
                )
                val handler = requestHandlers[route.ch]
                scope?.launch {
                    if (handler == null) {
                        sendErrorResp(
                            conn = conn,
                            dst = route.src,
                            reqId = frame.reqId,
                            channel = route.ch,
                            code = ErrorCode.NO_HANDLER,
                            msg = "No request handler registered for channel '${route.ch}'",
                        )
                        return@launch
                    }
                    try {
                        val respBytes = handler(req)
                        val respHdr = RouteHeader(
                            src = identity.peerId,
                            dst = route.src,
                            ch = route.ch,
                        )
                        val respFrame = Frame.withJsonHeader(
                            type = FrameType.RESP,
                            jsonHeader = respHdr.toJsonString(),
                            payload = respBytes,
                            reqId = frame.reqId,
                        )
                        conn.writeFrame(respFrame)
                    } catch (e: AdbcomException) {
                        sendErrorResp(conn, route.src, frame.reqId, route.ch, e.code, e.message)
                    } catch (e: Exception) {
                        sendErrorResp(
                            conn = conn,
                            dst = route.src,
                            reqId = frame.reqId,
                            channel = route.ch,
                            code = ErrorCode.HANDLER_ERROR,
                            msg = e.message ?: e.javaClass.simpleName,
                        )
                    }
                }
            }
            FrameType.RESP -> {
                val waiter = pendingRequests.remove(frame.reqId) ?: return
                if (frame.isError) {
                    val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }
                        .getOrNull()
                    waiter.completeExceptionally(
                        AdbcomException(
                            code = route?.errCode ?: ErrorCode.INTERNAL_ERROR,
                            message = route?.errMsg ?: "Remote error",
                        ),
                    )
                } else {
                    waiter.complete(frame.payload)
                }
            }
            else -> Unit
        }
    }

    private fun sendErrorResp(
        conn: FrameConnection,
        dst: String,
        reqId: Int,
        channel: String,
        code: ErrorCode,
        msg: String,
    ) {
        val hdr = RouteHeader(
            src = identity.peerId,
            dst = dst,
            ch = channel,
            errCode = code,
            errMsg = msg,
        )
        val frame = Frame.withJsonHeader(
            type = FrameType.RESP,
            jsonHeader = hdr.toJsonString(),
            reqId = reqId,
            flags = ProtocolConstants.FLAG_IS_ERROR,
        )
        runCatching { conn.writeFrame(frame) }
    }

    private fun failAllPending(reason: String) {
        val snapshot = pendingRequests.keys.toList()
        for (reqId in snapshot) {
            pendingRequests.remove(reqId)?.completeExceptionally(
                AdbcomException(ErrorCode.PEER_OFFLINE, reason),
            )
        }
    }
}
