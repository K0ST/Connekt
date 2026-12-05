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
import kotlinx.coroutines.selects.select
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

    private data class QueuedFrame(
        val frame: Frame,
        val ack: CompletableDeferred<Unit>? = null,
        val explicitConn: FrameConnection? = null,
        val shouldSend: (() -> Boolean)? = null,
    )

    private val running = AtomicBoolean(false)
    @Volatile
    private var explicitLanActive: Boolean = config.lanServerUrl != null
    private var scope: CoroutineScope? = null
    private var highQueue: Channel<QueuedFrame>? = null
    private var bulkQueue: Channel<QueuedFrame>? = null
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

        val high = Channel<QueuedFrame>(capacity = HIGH_QUEUE_CAPACITY)
        val bulk = Channel<QueuedFrame>(capacity = BULK_QUEUE_CAPACITY)
        highQueue = high
        bulkQueue = bulk
        newScope.launch {
            runOutboundWriter(high, bulk)
        }

        for (transport in transports.values.toList()) {
            launchTransportJob(newScope, transport)
        }
    }

    private suspend fun runOutboundWriter(
        high: Channel<QueuedFrame>,
        bulk: Channel<QueuedFrame>,
    ) {
        var highStreak = 0
        var highClosed = false
        var bulkClosed = false

        while (!highClosed || !bulkClosed) {
            var next: QueuedFrame? = null

            // 1. Anti-starvation: after HIGH_PRIORITY_BURST_LIMIT consecutive high frames, yield 1 slot to bulk.
            if (highStreak >= HIGH_PRIORITY_BURST_LIMIT && !bulkClosed) {
                val res = bulk.tryReceive()
                if (res.isSuccess) {
                    next = res.getOrNull()
                    highStreak = 0
                } else {
                    if (res.isClosed) bulkClosed = true
                    highStreak = 0
                }
            }

            // 2. Express fast path: always prefer high-priority frames when ready.
            if (next == null && !highClosed) {
                val res = high.tryReceive()
                if (res.isSuccess) {
                    next = res.getOrNull()
                    highStreak += 1
                } else if (res.isClosed) {
                    highClosed = true
                }
            }

            // 3. Bulk fast path: serve bulk immediately when high lane is empty.
            if (next == null && !bulkClosed) {
                val res = bulk.tryReceive()
                if (res.isSuccess) {
                    next = res.getOrNull()
                    highStreak = 0
                } else if (res.isClosed) {
                    bulkClosed = true
                }
            }

            // 4. Both lanes currently empty: suspend with bias toward high lane.
            if (next == null) {
                if (highClosed && bulkClosed) break
                val picked = select<Pair<Boolean, QueuedFrame?>> {
                    if (!highClosed) {
                        high.onReceiveCatching { res ->
                            if (res.isClosed) highClosed = true
                            true to res.getOrNull()
                        }
                    }
                    if (!bulkClosed) {
                        bulk.onReceiveCatching { res ->
                            if (res.isClosed) bulkClosed = true
                            false to res.getOrNull()
                        }
                    }
                }
                next = picked.second
                if (next == null) continue
                highStreak = if (picked.first) highStreak + 1 else 0
            }

            writeQueuedFrame(next)
        }
    }

    private fun writeQueuedFrame(item: QueuedFrame) {
        if (item.shouldSend?.invoke() == false) {
            item.ack?.cancel()
            return
        }
        val conn = item.explicitConn ?: selectActiveConnection()
        if (conn == null) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub"),
            )
            return
        }
        try {
            conn.writeFrame(item.frame)
            item.ack?.complete(Unit)
        } catch (t: Throwable) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Write failed", t),
            )
        }
    }

    private fun isHighPriorityFrame(frame: Frame): Boolean = when (frame.type) {
        FrameType.HELLO,
        FrameType.HELLO_ACK,
        FrameType.PING,
        FrameType.PONG,
        FrameType.PEER_LIST -> true
        FrameType.STREAM_OPEN,
        FrameType.STREAM_CHUNK,
        FrameType.STREAM_CLOSE -> false
        FrameType.DATA,
        FrameType.REQ,
        FrameType.RESP -> frame.payload.size <= PRIORITY_PAYLOAD_THRESHOLD
    }

    private suspend fun enqueueReliable(
        frame: Frame,
        forceBulk: Boolean = false,
        shouldSend: (() -> Boolean)? = null,
    ) {
        if (shouldSend?.invoke() == false) {
            return
        }
        if (!running.get() || activeConnections.isEmpty()) {
            throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        }
        val queue = if (forceBulk || !isHighPriorityFrame(frame)) bulkQueue else highQueue
        if (queue == null) {
            throw ConnektException(ErrorCode.PEER_OFFLINE, "SDK is not started")
        }
        val ack = CompletableDeferred<Unit>()
        try {
            queue.send(QueuedFrame(frame = frame, ack = ack, shouldSend = shouldSend))
        } catch (t: Throwable) {
            if (t is kotlinx.coroutines.CancellationException) throw t
            throw ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Outbound queue closed", t)
        }
        ack.await()
    }

    private fun enqueueBestEffort(frame: Frame, forceHigh: Boolean = false, forceBulk: Boolean = false): Boolean {
        if (!running.get() || activeConnections.isEmpty()) return false
        val queue = when {
            forceHigh -> highQueue
            forceBulk -> bulkQueue
            isHighPriorityFrame(frame) -> highQueue
            else -> bulkQueue
        } ?: return false
        return queue.trySend(QueuedFrame(frame = frame)).isSuccess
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
        val oldHigh = highQueue
        val oldBulk = bulkQueue
        highQueue = null
        bulkQueue = null
        oldHigh?.close()
        oldBulk?.close()
        drainFailedQueue(oldHigh, "SDK stopped")
        drainFailedQueue(oldBulk, "SDK stopped")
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
            enqueueReliable(openFrame, forceBulk = true)
        } catch (t: Throwable) {
            outboundStreams.remove(streamId)
            throw if (t is ConnektException) t else ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Failed to open stream", t)
        }
        return stream
    }

    private suspend fun writeOutboundStreamChunk(streamId: Int, payload: ByteArray) {
        enqueueReliable(Frame.streamChunk(streamId, payload), forceBulk = true)
    }

    private fun tryWriteOutboundStreamChunk(streamId: Int, payload: ByteArray): Boolean {
        return enqueueBestEffort(Frame.streamChunk(streamId, payload), forceBulk = true)
    }

    private fun closeOutboundStream(streamId: Int, channel: String, code: ErrorCode?, reason: String?) {
        outboundStreams.remove(streamId)
        val frame = buildStreamCloseFrame(streamId, channel, code, reason)
        if (enqueueBestEffort(frame, forceBulk = true)) {
            return
        }
        val bulk = bulkQueue
        if (bulk != null && running.get()) {
            scope?.launch {
                runCatching { bulk.send(QueuedFrame(frame)) }
            }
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
        if (enqueueBestEffort(frame, forceHigh = true)) {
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

    /** Allocates an ODD positive stream ID (`1, 3, 5, ...`), disjoint from Hub-allocated EVEN IDs. */
    private fun allocStreamId(): Int {
        while (true) {
            val id = (nextStreamId.getAndAdd(2) and 0x7FFF_FFFF) or 1
            if (id != 0) return id
        }
    }

    /**
     * Non-blocking fire-and-forget send. Immediately drops and returns `false` if offline
     * or if the outbound queue is full.
     */
    fun post(dst: String, channel: String, payload: ByteArray): Boolean {
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        return enqueueBestEffort(frame)
    }

    /** Non-blocking multicast fire-and-forget send. Encodes ONE frame and lets PC Hub fan out. */
    fun post(dsts: Collection<String>, channel: String, payload: ByteArray): Boolean {
        val header = buildMulticastRoute(dsts, channel) ?: return false
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        return enqueueBestEffort(frame)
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
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        enqueueReliable(frame)
    }

    /** Reliable multicast send. Transmits ONE frame over the link; PC Hub fans out zero-copy. */
    suspend fun send(dsts: Collection<String>, channel: String, payload: ByteArray) {
        val header = buildMulticastRoute(dsts, channel)
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Destination list is empty")
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        enqueueReliable(frame)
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
        val active = AtomicBoolean(true)
        pendingRequests[reqId] = deferred

        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(
            type = FrameType.REQ,
            jsonHeader = header.toJsonString(),
            payload = payload,
            reqId = reqId,
        )

        try {
            // Apply timeout across queueing, transport write, and waiting for RESP so slow
            // outbound queues cannot stall past the caller's deadline.
            return withTimeout(timeoutMs) {
                enqueueReliable(frame, shouldSend = { active.get() })
                deferred.await()
            }
        } catch (e: kotlinx.coroutines.TimeoutCancellationException) {
            throw ConnektException(ErrorCode.TIMEOUT, "Request timed out after ${timeoutMs}ms", e)
        } finally {
            active.set(false)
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
                            val ping = Frame(FrameType.PING)
                            if (highQueue?.trySend(QueuedFrame(ping, explicitConn = activeConn))?.isSuccess != true) {
                                activeConn.writeFrame(ping)
                            }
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
                val pong = frame.copy(type = FrameType.PONG)
                if (highQueue?.trySend(QueuedFrame(pong, explicitConn = conn))?.isSuccess != true) {
                    runCatching { conn.writeFrame(pong) }
                }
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
                        runCatching { enqueueReliable(respFrame) }
                            .onFailure { runCatching { conn.writeFrame(respFrame) } }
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

                // Clean EOF (`!isError`) can ONLY close an inbound stream from the Hub/sender.
                if (!frame.isError) {
                    val inbound = inboundStreams.remove(sid)
                    if (inbound != null) {
                        runCatching {
                            inbound.itemChannel.send(InboundStreamItem.Closed(null))
                        }
                        inbound.itemChannel.close()
                    }
                    return
                }

                // Error closes disambiguate direction by stream_id parity (ODD = client outbound,
                // EVEN = hub inbound), falling back to the opposite map for legacy hubs.
                val preferOutbound = (sid and 1) == 1
                if (preferOutbound) {
                    val outbound = outboundStreams.remove(sid)
                    if (outbound != null) {
                        outbound.onRemoteTerminated(errCode, errMsg)
                        return
                    }
                    val inbound = inboundStreams.remove(sid)
                    if (inbound != null) {
                        val err = ConnektException(errCode, errMsg)
                        runCatching { inbound.itemChannel.send(InboundStreamItem.Closed(err)) }
                        inbound.itemChannel.close()
                    }
                } else {
                    val inbound = inboundStreams.remove(sid)
                    if (inbound != null) {
                        val err = ConnektException(errCode, errMsg)
                        runCatching { inbound.itemChannel.send(InboundStreamItem.Closed(err)) }
                        inbound.itemChannel.close()
                        return
                    }
                    val outbound = outboundStreams.remove(sid)
                    if (outbound != null) {
                        outbound.onRemoteTerminated(errCode, errMsg)
                    }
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

    private fun drainFailedQueue(queue: Channel<QueuedFrame>?, reason: String) {
        if (queue == null) return
        while (true) {
            val item = queue.tryReceive().getOrNull() ?: break
            item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
    }

    companion object {
        private const val STREAM_BUFFER_CHUNKS = 32
        private const val MAX_ACTIVE_STREAMS = 64
        internal const val HIGH_QUEUE_CAPACITY = 256
        internal const val BULK_QUEUE_CAPACITY = 32
        internal const val PRIORITY_PAYLOAD_THRESHOLD = 16 * 1024
        internal const val HIGH_PRIORITY_BURST_LIMIT = 8
    }
}
