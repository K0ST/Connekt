package dev.mobra.connekt.internal

import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.InboundStreamItem
import dev.mobra.connekt.LanAutoSwitch
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Subscription
import dev.mobra.connekt.protocol.ConnectionState
import dev.mobra.connekt.protocol.Frame
import dev.mobra.connekt.protocol.FrameType
import dev.mobra.connekt.protocol.HelloAckHeader
import dev.mobra.connekt.protocol.HelloHeader
import dev.mobra.connekt.protocol.IncomingMessage
import dev.mobra.connekt.protocol.IncomingRequest
import dev.mobra.connekt.protocol.PeerInfo
import dev.mobra.connekt.protocol.PeerListCodec
import dev.mobra.connekt.protocol.ProtocolConstants
import dev.mobra.connekt.protocol.RouteHeader
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.TransportClient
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
    private val config: ConnektConfig,
    initialTransports: List<TransportClient>,
    private val lanEndpointStore: LanEndpointStore? = null,
    private val autoLanTransportFactory: (() -> TransportClient)? = null,
) {
    private val tag = "ConnektSDK"

    private val running = AtomicBoolean(false)
    @Volatile
    private var explicitLanActive: Boolean = config.lanServerUrl != null
    private var scope: CoroutineScope? = null
    private var postQueue: Channel<Frame>? = null
    private val transports = ConcurrentHashMap<TransportKind, TransportClient>().apply {
        initialTransports.forEach { put(it.kind, it) }
    }
    private val transportJobs = ConcurrentHashMap<TransportKind, Job>()

    private val activeConnections = ConcurrentHashMap<TransportKind, FrameConnection>()
    private val pendingRequests = ConcurrentHashMap<Int, CompletableDeferred<Payload>>()
    private val nextReqId = AtomicInteger(1)
    private val nextStreamId = AtomicInteger(1)

    private val messageListeners = ConcurrentHashMap<String, CopyOnWriteArrayList<(IncomingMessage) -> Unit>>()
    private val globalMessageListeners = CopyOnWriteArrayList<(IncomingMessage) -> Unit>()
    private val requestHandlers = ConcurrentHashMap<String, suspend (IncomingRequest) -> Payload>()
    private val streamHandlers = ConcurrentHashMap<String, suspend (InboundStream) -> Unit>()
    private val outboundStreams = ConcurrentHashMap<Int, OutboundStream>()
    private val inboundStreams = ConcurrentHashMap<Int, InboundStream>()

    internal val activeStreamCount: Int
        get() = outboundStreams.size + inboundStreams.size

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
        if (transport.kind == TransportKind.LAN) {
            explicitLanActive = true
        }
        replaceTransportInternal(transport)
    }

    private fun replaceTransportInternal(transport: TransportClient) {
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
        if (kind == TransportKind.LAN) {
            explicitLanActive = false
        }
        removeTransportInternal(kind)
    }

    private fun removeTransportInternal(kind: TransportKind) {
        transports.remove(kind)
        transportJobs.remove(kind)?.cancel()
        activeConnections.remove(kind)?.close()
        refreshConnectionState()
        if (activeConnections.isEmpty()) {
            _peers.value = emptyList()
            failAllPending("Transport '${kind.wireName}' removed")
        }
    }

    internal fun rememberLanUrl(url: String) {
        lanEndpointStore?.promote(url)
    }

    internal fun cachedLanUrls(): List<String> = lanEndpointStore?.load().orEmpty()

    internal fun clearLanCache() {
        lanEndpointStore?.clear()
    }

    private fun ensureAutoLanRunning(restartIfIdle: Boolean) {
        if (!running.get() || !config.enableLan || explicitLanActive) return
        if (activeConnections.containsKey(TransportKind.LAN)) return
        val activeScope = scope ?: return
        val existingJob = transportJobs[TransportKind.LAN]
        if (existingJob != null && existingJob.isActive && !restartIfIdle) return
        val lanTransport = transports[TransportKind.LAN]
            ?: autoLanTransportFactory?.invoke()
            ?: return
        transports[TransportKind.LAN] = lanTransport
        existingJob?.cancel()
        launchTransportJob(activeScope, lanTransport)
    }

    private fun pauseAutoLanWhileAdbConnected() {
        if (explicitLanActive) return
        if (config.lanAutoSwitch != LanAutoSwitch.ON_USB_DISCONNECT) return
        transportJobs.remove(TransportKind.LAN)?.cancel()
        activeConnections.remove(TransportKind.LAN)?.close()
        refreshConnectionState()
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
            it.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, "SDK stopped"))
        }
        failAllStreams("SDK stopped")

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

    fun onStream(channel: String, handler: suspend (InboundStream) -> Unit): Subscription {
        streamHandlers[channel] = handler
        return Subscription { streamHandlers.remove(channel, handler) }
    }

    suspend fun openStream(
        dst: String,
        channel: String,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        if (dst.isBlank()) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "Stream destination is blank")
        }
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel, meta = meta)
        return openStreamWithRoute(header)
    }

    suspend fun openStream(
        dsts: Collection<String>,
        channel: String,
        meta: Map<String, String> = emptyMap(),
    ): OutboundStream {
        val base = buildMulticastRoute(dsts, channel)
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Stream destination list is empty")
        return openStreamWithRoute(base.copy(meta = meta))
    }

    private suspend fun openStreamWithRoute(header: RouteHeader): OutboundStream {
        if (activeStreamCount >= MAX_ACTIVE_STREAMS) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Max active streams limit ($MAX_ACTIVE_STREAMS) reached",
            )
        }
        val conn = selectActiveConnection()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        val streamId = allocStreamId()
        val stream = OutboundStream(
            streamId = streamId,
            channel = header.ch,
            chunkSize = DEFAULT_STREAM_CHUNK_SIZE,
            writeChunkFn = { sid, chunk -> writeOutboundStreamChunk(sid, chunk) },
            tryWriteChunkFn = { sid, chunk -> tryWriteOutboundStreamChunk(sid, chunk) },
            closeFn = { sid, code, reason -> closeOutboundStream(sid, header.ch, code, reason) },
        )
        outboundStreams[streamId] = stream
        val openFrame = Frame.withJsonHeader(
            type = FrameType.STREAM_OPEN,
            jsonHeader = header.toJsonString(),
            streamId = streamId,
        )
        try {
            withContext(Dispatchers.IO) {
                conn.writeFrame(openFrame)
            }
        } catch (t: Throwable) {
            outboundStreams.remove(streamId)
            throw ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Failed to open stream", t)
        }
        return stream
    }

    private suspend fun writeOutboundStreamChunk(streamId: Int, payload: ByteArray) {
        val conn = selectActiveConnection()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        val frame = Frame.streamChunk(streamId, payload)
        withContext(Dispatchers.IO) {
            conn.writeFrame(frame)
        }
    }

    private fun tryWriteOutboundStreamChunk(streamId: Int, payload: ByteArray): Boolean {
        if (!running.get() || activeConnections.isEmpty()) return false
        val queue = postQueue ?: return false
        return queue.trySend(Frame.streamChunk(streamId, payload)).isSuccess
    }

    private fun closeOutboundStream(streamId: Int, channel: String, code: ErrorCode?, reason: String?) {
        outboundStreams.remove(streamId)
        val frame = buildStreamCloseFrame(streamId, channel, code, reason)
        val queue = postQueue
        if (queue != null && queue.trySend(frame).isSuccess) {
            return
        }
        val conn = selectActiveConnection() ?: return
        scope?.launch {
            runCatching { conn.writeFrame(frame) }
        }
    }

    private fun terminateInboundStream(streamId: Int, channel: String, code: ErrorCode, reason: String) {
        inboundStreams.remove(streamId)
        val frame = buildStreamCloseFrame(streamId, channel, code, reason)
        val queue = postQueue
        if (queue != null && queue.trySend(frame).isSuccess) {
            return
        }
        val conn = selectActiveConnection() ?: return
        scope?.launch {
            runCatching { conn.writeFrame(frame) }
        }
    }

    private fun buildStreamCloseFrame(
        streamId: Int,
        channel: String,
        code: ErrorCode?,
        reason: String?,
    ): Frame {
        if (code == null) {
            return Frame(type = FrameType.STREAM_CLOSE, streamId = streamId)
        }
        val hdr = RouteHeader(
            src = identity.peerId,
            dst = "",
            ch = channel,
            errCode = code,
            errMsg = reason ?: code.wireName,
        )
        return Frame.withJsonHeader(
            type = FrameType.STREAM_CLOSE,
            jsonHeader = hdr.toJsonString(),
            streamId = streamId,
            flags = ProtocolConstants.FLAG_IS_ERROR,
        )
    }

    private fun allocStreamId(): Int {
        while (true) {
            val id = nextStreamId.getAndIncrement() and 0x7FFF_FFFF
            if (id != 0) return id
        }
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
            onError(ConnektException(ErrorCode.PEER_OFFLINE, "SDK is not started"))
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
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        withContext(Dispatchers.IO) {
            conn.writeFrame(frame)
        }
    }

    /** Reliable multicast send. Transmits ONE frame over the link; PC Hub fans out zero-copy. */
    suspend fun send(dsts: Collection<String>, channel: String, payload: ByteArray) {
        val header = buildMulticastRoute(dsts, channel)
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Destination list is empty")
        val conn = selectActiveConnection()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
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
            throw ConnektException(ErrorCode.INVALID_REQUEST, "Invalid request destination: '$dst'")
        }
        val conn = selectActiveConnection()
            ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")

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
            throw ConnektException(ErrorCode.TIMEOUT, "Request timed out after ${timeoutMs}ms", e)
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

                // Handle PC-advertised LAN URLs received during handshake (e.g. over USB ADB).
                val hintedUpdated = if (ack.lanUrls.isNotEmpty()) {
                    lanEndpointStore?.remember(ack.lanUrls) == true
                } else {
                    false
                }
                if (transport.kind == TransportKind.ADB && config.enableLan && !explicitLanActive) {
                    when (config.lanAutoSwitch) {
                        LanAutoSwitch.HOT_STANDBY -> {
                            ensureAutoLanRunning(restartIfIdle = hintedUpdated || ack.lanUrls.isNotEmpty())
                        }
                        LanAutoSwitch.ON_USB_DISCONNECT -> {
                            pauseAutoLanWhileAdbConnected()
                        }
                        LanAutoSwitch.OFF -> Unit
                    }
                }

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
                if (running.get()
                    && transport.kind == TransportKind.ADB
                    && config.enableLan
                    && config.lanAutoSwitch == LanAutoSwitch.ON_USB_DISCONNECT
                    && !explicitLanActive
                    && !activeConnections.containsKey(TransportKind.ADB)
                ) {
                    ensureAutoLanRunning(restartIfIdle = true)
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
                    ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "EOF before HELLO_ACK")
                if (ackFrame.type != FrameType.HELLO_ACK) {
                    throw ConnektException(
                        ErrorCode.INTERNAL_ERROR,
                        "Expected HELLO_ACK, got ${ackFrame.type}",
                    )
                }
                HelloAckHeader.fromJsonString(ackFrame.headerAsString())
            }
        }
    }

    private suspend fun handleFrame(conn: FrameConnection, frame: Frame) {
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
                    } catch (e: ConnektException) {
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
                        ConnektException(
                            code = route?.errCode ?: ErrorCode.INTERNAL_ERROR,
                            message = route?.errMsg ?: "Remote error",
                        ),
                    )
                } else {
                    waiter.complete(Payload(frame.payload))
                }
            }
            FrameType.STREAM_OPEN -> {
                val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }
                    .getOrNull() ?: return
                val sid = frame.streamId
                val handler = streamHandlers[route.ch]
                if (handler == null) {
                    val close = buildStreamCloseFrame(
                        streamId = sid,
                        channel = route.ch,
                        code = ErrorCode.NO_HANDLER,
                        reason = "No stream handler registered for channel '${route.ch}'",
                    )
                    runCatching { conn.writeFrame(close) }
                    return
                }
                if (activeStreamCount >= MAX_ACTIVE_STREAMS) {
                    val close = buildStreamCloseFrame(
                        streamId = sid,
                        channel = route.ch,
                        code = ErrorCode.INTERNAL_ERROR,
                        reason = "Max active streams limit ($MAX_ACTIVE_STREAMS) reached",
                    )
                    runCatching { conn.writeFrame(close) }
                    return
                }
                val itemCh = Channel<InboundStreamItem>(capacity = STREAM_BUFFER_CHUNKS)
                val inbound = InboundStream(
                    streamId = sid,
                    src = route.src,
                    channel = route.ch,
                    meta = route.meta,
                    itemChannel = itemCh,
                    terminateUpstreamFn = { id, code, reason ->
                        terminateInboundStream(id, route.ch, code, reason)
                    },
                )
                inboundStreams[sid] = inbound
                scope?.launch {
                    try {
                        handler(inbound)
                    } catch (t: Throwable) {
                        if (!inbound.isFinished) {
                            inbound.cancel(t.message ?: t.javaClass.simpleName)
                        }
                    } finally {
                        if (!inbound.isFinished) {
                            inbound.cancel("stream handler returned before EOF")
                        }
                        inboundStreams.remove(sid, inbound)
                    }
                }
            }
            FrameType.STREAM_CHUNK -> {
                val inbound = inboundStreams[frame.streamId] ?: return
                runCatching {
                    inbound.itemChannel.send(InboundStreamItem.Chunk(frame.payload))
                }
            }
            FrameType.STREAM_CLOSE -> {
                val sid = frame.streamId
                val parsed = if (frame.isError && frame.header.isNotEmpty()) {
                    runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }.getOrNull()
                } else {
                    null
                }
                val errCode = parsed?.errCode ?: ErrorCode.INTERNAL_ERROR
                val errMsg = parsed?.errMsg ?: "Stream closed with error"

                val outbound = outboundStreams.remove(sid)
                if (outbound != null) {
                    outbound.onRemoteTerminated(errCode, errMsg)
                    return
                }
                val inbound = inboundStreams.remove(sid)
                if (inbound != null) {
                    val err = if (frame.isError) ConnektException(errCode, errMsg) else null
                    runCatching {
                        inbound.itemChannel.send(InboundStreamItem.Closed(err))
                    }
                    inbound.itemChannel.close()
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
                ConnektException(ErrorCode.PEER_OFFLINE, reason),
            )
        }
        failAllStreams(reason)
    }

    private fun failAllStreams(reason: String) {
        val outKeys = outboundStreams.keys.toList()
        for (sid in outKeys) {
            outboundStreams.remove(sid)?.onRemoteTerminated(ErrorCode.PEER_OFFLINE, reason)
        }
        val inKeys = inboundStreams.keys.toList()
        for (sid in inKeys) {
            val inbound = inboundStreams.remove(sid) ?: continue
            inbound.markFinished()
            inbound.itemChannel.trySend(
                InboundStreamItem.Closed(ConnektException(ErrorCode.PEER_OFFLINE, reason)),
            )
            inbound.itemChannel.close()
        }
    }

    companion object {
        private const val STREAM_BUFFER_CHUNKS = 32
        private const val MAX_ACTIVE_STREAMS = 64
    }
}
