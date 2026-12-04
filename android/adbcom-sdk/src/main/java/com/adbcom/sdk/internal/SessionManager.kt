package com.adbcom.sdk.internal

import com.adbcom.sdk.AdbcomConfig
import com.adbcom.sdk.AdbcomException
import com.adbcom.sdk.ErrorCode
import com.adbcom.sdk.Payload
import com.adbcom.sdk.Subscription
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
import kotlinx.coroutines.channels.Channel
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
    private var postQueue: Channel<Frame>? = null
    private val transports = ConcurrentHashMap<TransportKind, TransportClient>().apply {
        initialTransports.forEach { put(it.kind, it) }
    }
    private val transportJobs = ConcurrentHashMap<TransportKind, Job>()

    private val activeConnections = ConcurrentHashMap<TransportKind, FrameConnection>()
    private val pendingRequests = ConcurrentHashMap<Int, CompletableDeferred<Payload>>()
    private val nextReqId = AtomicInteger(1)

    private val messageListeners = ConcurrentHashMap<String, CopyOnWriteArrayList<(IncomingMessage) -> Unit>>()
    private val globalMessageListeners = CopyOnWriteArrayList<(IncomingMessage) -> Unit>()
    private val requestHandlers = ConcurrentHashMap<String, suspend (IncomingRequest) -> Payload>()

    private val _connectionState = MutableStateFlow<ConnectionState>(ConnectionState.Disconnected)
    val connectionState: StateFlow<ConnectionState> = _connectionState.asStateFlow()

    private val _peers = MutableStateFlow<List<PeerInfo>>(emptyList())
    val peers: StateFlow<List<PeerInfo>> = _peers.asStateFlow()

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val newScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = newScope
        _connectionState.value = ConnectionState.Connecting

        val queue = Channel<Frame>(capacity = 256)
        postQueue = queue
        newScope.launch {
            for (frame in queue) {
                val conn = selectActiveConnection() ?: continue
                runCatching { conn.writeFrame(frame) }
            }
        }

        for (transport in transports.values.toList()) {
            launchTransportJob(newScope, transport)
        }
    }

    /** Registers or replaces a transport of [transport.kind] at runtime without leaving stale loops. */
    fun replaceTransport(transport: TransportClient) {
        val kind = transport.kind
        transports[kind] = transport
        transportJobs.remove(kind)?.cancel()
        activeConnections.remove(kind)?.close()
        refreshConnectionState()

        val activeScope = scope
        if (running.get() && activeScope != null) {
            launchTransportJob(activeScope, transport)
        }
    }

    /** Stops and removes any transport matching [kind] at runtime. */
    fun removeTransport(kind: TransportKind) {
        transports.remove(kind)
        transportJobs.remove(kind)?.cancel()
        activeConnections.remove(kind)?.close()
        refreshConnectionState()
        if (activeConnections.isEmpty()) {
            _peers.value = emptyList()
            failAllPending("Transport '${kind.wireName}' removed")
        }
    }

    /** Backwards-compatible alias for [replaceTransport]. */
    fun addTransport(transport: TransportClient) = replaceTransport(transport)

    private fun launchTransportJob(targetScope: CoroutineScope, transport: TransportClient) {
        val job = targetScope.launch {
            runTransportLoop(transport)
        }
        transportJobs[transport.kind] = job
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        postQueue?.close()
        postQueue = null
        transportJobs.values.forEach { it.cancel() }
        transportJobs.clear()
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

    val isConnected: Boolean
        get() = activeConnections.isNotEmpty()

    fun onMessage(channel: String, listener: (IncomingMessage) -> Unit): Subscription {
        messageListeners.computeIfAbsent(channel) { CopyOnWriteArrayList() }.add(listener)
        return Subscription { removeMessageListener(channel, listener) }
    }

    fun removeMessageListener(channel: String, listener: (IncomingMessage) -> Unit) {
        messageListeners[channel]?.remove(listener)
    }

    fun onAnyMessage(listener: (IncomingMessage) -> Unit): Subscription {
        globalMessageListeners.add(listener)
        return Subscription { removeAnyMessageListener(listener) }
    }

    fun removeAnyMessageListener(listener: (IncomingMessage) -> Unit) {
        globalMessageListeners.remove(listener)
    }

    fun onRequest(channel: String, handler: suspend (IncomingRequest) -> Payload): Subscription {
        requestHandlers[channel] = handler
        return Subscription { requestHandlers.remove(channel, handler) }
    }

    fun removeRequestHandler(channel: String): Boolean {
        return requestHandlers.remove(channel) != null
    }

    /**
     * Non-blocking fire-and-forget send. Immediately drops and returns `false` if offline
     * or if the outbound queue is full.
     */
    fun post(dst: String, channel: String, payload: ByteArray): Boolean {
        if (!running.get() || activeConnections.isEmpty()) return false
        val queue = postQueue ?: return false
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        return queue.trySend(frame).isSuccess
    }

    /** Non-blocking multicast fire-and-forget send. Encodes ONE frame and lets PC Hub fan out. */
    fun post(dsts: Collection<String>, channel: String, payload: ByteArray): Boolean {
        if (!running.get() || activeConnections.isEmpty()) return false
        val queue = postQueue ?: return false
        val header = buildMulticastRoute(dsts, channel) ?: return false
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        return queue.trySend(frame).isSuccess
    }

    /** Callback-based async request for Java or non-coroutine callers. */
    fun requestAsync(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
        onSuccess: (Payload) -> Unit,
        onError: (Throwable) -> Unit,
    ) {
        val activeScope = scope
        if (!running.get() || activeScope == null) {
            onError(AdbcomException(ErrorCode.PEER_OFFLINE, "SDK is not started"))
            return
        }
        activeScope.launch {
            try {
                val resp = request(dst, channel, payload, timeoutMs)
                onSuccess(resp)
            } catch (t: Throwable) {
                onError(t)
            }
        }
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

    /** Reliable multicast send. Transmits ONE frame over the link; PC Hub fans out zero-copy. */
    suspend fun send(dsts: Collection<String>, channel: String, payload: ByteArray) {
        val header = buildMulticastRoute(dsts, channel)
            ?: throw AdbcomException(ErrorCode.INVALID_REQUEST, "Destination list is empty")
        val conn = selectActiveConnection()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        withContext(Dispatchers.IO) {
            conn.writeFrame(frame)
        }
    }

    private fun buildMulticastRoute(dsts: Collection<String>, channel: String): RouteHeader? {
        if (dsts.isEmpty()) return null
        val unique = ArrayList<String>(dsts.size.coerceAtMost(16))
        for (raw in dsts) {
            val id = raw.trim()
            if (id.isEmpty() || id == identity.peerId) continue
            if (id == ProtocolConstants.PEER_BROADCAST) {
                return RouteHeader(src = identity.peerId, dst = ProtocolConstants.PEER_BROADCAST, ch = channel)
            }
            if (!unique.contains(id)) {
                unique.add(id)
            }
        }
        return when (unique.size) {
            0 -> null
            1 -> RouteHeader(src = identity.peerId, dst = unique[0], ch = channel)
            else -> RouteHeader(src = identity.peerId, dst = "", ch = channel, dsts = unique)
        }
    }

    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): Payload {
        if (dst == ProtocolConstants.PEER_BROADCAST || dst.isBlank()) {
            throw AdbcomException(ErrorCode.INVALID_REQUEST, "Invalid request destination: '$dst'")
        }
        val conn = selectActiveConnection()
            ?: throw AdbcomException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")

        val reqId = allocReqId()
        val deferred = CompletableDeferred<Payload>()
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
                    dst = route.dst.ifEmpty { identity.peerId },
                    channel = route.ch,
                    payload = Payload(frame.payload),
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
                    payload = Payload(frame.payload),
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
                        val respPayload = handler(req)
                        val respHdr = RouteHeader(
                            src = identity.peerId,
                            dst = route.src,
                            ch = route.ch,
                        )
                        val respFrame = Frame.withJsonHeader(
                            type = FrameType.RESP,
                            jsonHeader = respHdr.toJsonString(),
                            payload = respPayload.bytes,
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
                    waiter.complete(Payload(frame.payload))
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
