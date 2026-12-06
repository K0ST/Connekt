package dev.mobra.connekt.internal

import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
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
import dev.mobra.connekt.transport.WebSocketFrameConnection
import dev.mobra.connekt.transport.FrameConnection
import dev.mobra.connekt.transport.FrameTransportClient
import dev.mobra.connekt.transport.TransportClient
import dev.mobra.connekt.transport.asFrameTransport
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.onTimeout
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import java.util.UUID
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
    private val appId = config.appId.orEmpty().trim()

    private data class QueuedFrame(
        val frame: Frame,
        val ack: CompletableDeferred<Unit>? = null,
        val explicitConn: FrameConnection? = null,
        val shouldSend: (() -> Boolean)? = null,
        val expectedGeneration: Long? = null,
    )

    private data class HandshakeResult(
        val sessionId: String,
        val generation: Long,
        val startedAfterConnect: Boolean,
        val ack: HelloAckHeader,
    )

    private data class DetachedOperations(
        val requests: List<CompletableDeferred<Payload>>,
        val outboundStreams: List<OutboundStream>,
        val inboundStreams: List<InboundStream>,
        val queuedFrames: List<QueuedFrame>,
    )

    private val running = AtomicBoolean(false)
    @Volatile
    private var explicitLanActive: Boolean = config.lanServerUrl != null
    private var scope: CoroutineScope? = null
    private var highQueue: Channel<QueuedFrame>? = null
    private var bulkQueue: BoundedBatchChannel<QueuedFrame>? = null
    private var writerWake: Channel<Unit>? = null
    private var watchdogWake: Channel<Unit>? = null
    private val transports = ConcurrentHashMap<TransportKind, FrameTransportClient>().apply {
        initialTransports.forEach { put(it.kind, it.asFrameTransport()) }
    }
    private val transportJobs = ConcurrentHashMap<TransportKind, Job>()

    private val sessionLock = Any()
    private val inboundDispatchMutex = Mutex()
    private val reliableSession = ReliableSession(config.replayMaxBytes)
    @Volatile
    private var currentSessionId: String = ""
    @Volatile
    private var currentHubId: String? = null
    @Volatile
    private var sessionGeneration: Long = 0L
    @Volatile
    private var reliableMode: Boolean = false
    @Volatile
    private var hasConnectedOnce: Boolean = false
    @Volatile
    private var observedInitialSessionStart: Boolean = false
    @Volatile
    private var inGraceWindow: Boolean = false
    private var graceJob: Job? = null
    private val immediateAckNeeded = AtomicBoolean(false)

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

    private fun newSessionId(): String = UUID.randomUUID().toString().replace("-", "").take(16)

    @Synchronized
    fun start() {
        if (!running.compareAndSet(false, true)) return
        synchronized(sessionLock) {
            currentSessionId = newSessionId()
            currentHubId = null
            sessionGeneration += 1L
            reliableSession.reset()
            reliableMode = false
            hasConnectedOnce = false
            observedInitialSessionStart = false
            inGraceWindow = false
            graceJob?.cancel()
            graceJob = null
            immediateAckNeeded.set(false)
        }
        val newScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = newScope
        _connectionState.value = ConnectionState.Connecting

        val high = Channel<QueuedFrame>(capacity = HIGH_QUEUE_CAPACITY)
        val bulk = BoundedBatchChannel<QueuedFrame>(capacity = BULK_QUEUE_CAPACITY)
        val wake = Channel<Unit>(capacity = Channel.CONFLATED)
        highQueue = high
        bulkQueue = bulk
        writerWake = wake
        val watchdog = Channel<Unit>(capacity = Channel.CONFLATED)
        watchdogWake = watchdog
        newScope.launch {
            val scheduler = OutboundScheduler(high, bulk, wake)
            try {
                runOutboundWriter(scheduler, wake)
            } finally {
                scheduler.failPending()
            }
        }
        newScope.launch { runReliableWatchdog(watchdog) }

        for (transport in transports.values.toList()) {
            launchTransportJob(newScope, transport)
        }
    }

    private fun wakeWriter() {
        writerWake?.trySend(Unit)
    }

    private fun hasActiveOrGraceSession(): Boolean {
        if (activeConnections.isNotEmpty()) return true
        // The last link may be entering or leaving the reconnect window under sessionLock.
        return synchronized(sessionLock) {
            activeConnections.isNotEmpty() || (reliableMode && inGraceWindow)
        }
    }

    // Sleep until a second link and unacknowledged data coexist. An idle client
    // (including one waiting to connect) needs no periodic wakeups.
    private suspend fun runReliableWatchdog(wake: Channel<Unit>) {
        for (signal in wake) {
            while (running.get() && reliableMode && activeConnections.size >= 2) {
                val stallMs = reliableSession.stallDurationMs() ?: break
                val remaining = config.ackStallTimeoutMs - stallMs
                if (remaining > 0) {
                    delay(remaining)
                    continue
                }
                val wedged = selectActiveConnection() ?: break
                onConnectionLost(wedged, "no ACK progress for ${stallMs}ms with standby link available")
            }
        }
    }

    // Only the writer touches these two heads. Keep each lane in FIFO order while
    // waiting for an ACK to free enough space for that lane's next complete frame.
    private inner class OutboundScheduler(
        private val high: Channel<QueuedFrame>,
        private val bulk: BoundedBatchChannel<QueuedFrame>,
        private val wake: Channel<Unit>,
    ) {
        private var highHead: QueuedFrame? = null
        private var bulkHead: QueuedFrame? = null
        private var highStreak = 0

        fun failPending() {
            val failure = ConnektException(ErrorCode.PEER_OFFLINE, "SDK stopped")
            highHead?.ack?.completeExceptionally(failure)
            bulkHead?.ack?.completeExceptionally(failure)
        }

        fun poll(): QueuedFrame? {
            if (highHead == null) highHead = high.tryReceive().getOrNull()
            val nextHigh = highHead?.takeIf { !reliableMode || reliableSession.canSendNewHigh(it.frame) }
            if (nextHigh == null || highStreak >= HIGH_PRIORITY_BURST_LIMIT) {
                if (bulkHead == null) bulkHead = bulk.tryReceive().getOrNull()
                val nextBulk = bulkHead
                if (nextBulk != null && (!reliableMode || reliableSession.canSendNewBulk(nextBulk.frame))) {
                    bulkHead = null
                    highStreak = 0
                    return nextBulk
                }
            }
            if (nextHigh != null) {
                highHead = null
                if (highStreak < HIGH_PRIORITY_BURST_LIMIT) highStreak++
            }
            return nextHigh
        }

        @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
        suspend fun awaitWork(ackDeadlineMs: Long): Boolean = select {
            wake.onReceiveCatching { !it.isClosed }
            if (ackDeadlineMs != 0L) {
                onTimeout((ackDeadlineMs - monotonicMs()).coerceAtLeast(0L)) { true }
            }
            if (highHead == null) {
                high.onReceiveCatching {
                    highHead = it.getOrNull()
                    !it.isClosed
                }
            }
            if (bulkHead == null) {
                bulk.receiveChannel.onReceiveCatching {
                    if (it.isSuccess) bulk.onItemConsumed()
                    bulkHead = it.getOrNull()
                    !it.isClosed
                }
            }
        }
    }

    private fun monotonicMs(): Long = System.nanoTime() / 1_000_000L

    private suspend fun runOutboundWriter(scheduler: OutboundScheduler, wake: Channel<Unit>) {
        var ackFlushDeadlineMs = 0L
        while (currentCoroutineContext().isActive) {
            // In reliable mode, while suspended in the reconnection grace window (0 active links),
            // park cleanly without dequeuing or failing queued frames until a link reconnects
            // or the grace window expires.
            if (reliableMode && activeConnections.isEmpty() && inGraceWindow) {
                val woken = wake.receiveCatching()
                if (woken.isClosed) break
                continue
            }

            // Priority 0a: Immediate or periodic 20ms cumulative ACK in reliable mode.
            // Snapshot ACK sequence + target connection atomically under sessionLock so an ACK
            // from an old session can never be written onto a newly reset Hub connection.
            val ackTarget: Pair<Long, FrameConnection>? = synchronized(sessionLock) {
                if (reliableMode && activeConnections.isNotEmpty()) {
                    val ackSeq: Long? = if (immediateAckNeeded.getAndSet(false)) {
                        val seq = reliableSession.lastContiguousSeq()
                        reliableSession.markAckSent(seq)
                        ackFlushDeadlineMs = 0L
                        seq
                    } else if (reliableSession.hasPendingAck()) {
                        val now = monotonicMs()
                        if (ackFlushDeadlineMs == 0L) {
                            ackFlushDeadlineMs = now + ReliableSession.ACK_FLUSH_INTERVAL_MS
                            null
                        } else if (now >= ackFlushDeadlineMs) {
                            ackFlushDeadlineMs = 0L
                            reliableSession.takePendingPeriodicAck()
                        } else {
                            null
                        }
                    } else {
                        ackFlushDeadlineMs = 0L
                        null
                    }
                    if (ackSeq != null) {
                        val conn = selectActiveConnection()
                        if (conn != null) {
                            ackSeq to conn
                        } else {
                            immediateAckNeeded.set(true)
                            null
                        }
                    } else {
                        null
                    }
                } else {
                    ackFlushDeadlineMs = 0L
                    null
                }
            }
            if (ackTarget != null) {
                val (ackSeq, conn) = ackTarget
                try {
                    conn.writeFrame(Frame.ack(ackSeq))
                } catch (t: Throwable) {
                    immediateAckNeeded.set(true)
                    onConnectionLost(conn, "ACK write failed: ${t.message}")
                    continue
                }
            }

            // Priority 0b: Drain unacknowledged replay frames in strict ascending seq order BEFORE
            // pulling any fresh business frames (paired with target connection under sessionLock).
            val replayTarget: Pair<Frame, FrameConnection>? = synchronized(sessionLock) {
                if (reliableMode && activeConnections.isNotEmpty()) {
                    val replayFrame = reliableSession.popReplay()
                    if (replayFrame != null) {
                        val conn = selectActiveConnection()
                        if (conn != null) {
                            replayFrame to conn
                        } else {
                            reliableSession.prepareReplay(reliableSession.ackedSeq())
                            null
                        }
                    } else {
                        null
                    }
                } else {
                    null
                }
            }
            if (replayTarget != null) {
                val (replayFrame, conn) = replayTarget
                try {
                    conn.writeFrame(replayFrame)
                } catch (t: Throwable) {
                    onConnectionLost(conn, "Replay write failed: ${t.message}")
                }
                continue
            }

            val next = scheduler.poll()
            if (next == null) {
                if (!scheduler.awaitWork(ackFlushDeadlineMs)) break
                continue
            }
            writeQueuedFrame(next)
        }
    }

    private fun writeQueuedFrame(item: QueuedFrame) {
        if (item.shouldSend?.invoke() == false) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send"),
            )
            return
        }
        val explicit = item.explicitConn
        if (explicit != null) {
            try {
                explicit.writeFrame(item.frame)
                item.ack?.complete(Unit)
            } catch (t: Throwable) {
                item.ack?.completeExceptionally(
                    ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Write failed", t),
                )
            }
            return
        }

        // Pair reliable sequence stamping with active connection selection under sessionLock so a
        // frame stamped for an old session can never be written to a freshly reset Hub connection,
        // while keeping blocking socket I/O strictly outside sessionLock.
        var superseded = false
        var wasReliable = false
        var parkedInGrace = false
        var writeGeneration = 0L
        var stamped: Frame = item.frame
        var conn: FrameConnection? = null
        synchronized(sessionLock) {
            if (item.shouldSend?.invoke() == false ||
                (item.expectedGeneration != null && item.expectedGeneration != sessionGeneration)
            ) {
                superseded = true
            } else {
                writeGeneration = sessionGeneration
                wasReliable = reliableMode && item.frame.isReliableBusinessFrame
                conn = selectActiveConnection()
                if (wasReliable) {
                    if (conn != null) {
                        stamped = reliableSession.stampAndRecord(item.frame)
                        if (activeConnections.size >= 2 && reliableSession.unackedCount() == 1) {
                            watchdogWake?.trySend(Unit)
                        }
                    } else if (inGraceWindow) {
                        stamped = reliableSession.stampAndRecord(item.frame)
                        reliableSession.prepareReplay(reliableSession.ackedSeq())
                        parkedInGrace = true
                    }
                }
            }
        }
        if (superseded) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send"),
            )
            return
        }
        if (parkedInGrace) {
            item.ack?.complete(Unit)
            return
        }
        val targetConn = conn
        if (targetConn == null) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub"),
            )
            return
        }
        try {
            targetConn.writeFrame(stamped)
            item.ack?.complete(Unit)
        } catch (e: ConnektException) {
            if (e.code == ErrorCode.INVALID_REQUEST) {
                // Local frame encoding limit violation must never be treated as a link drop.
                item.ack?.completeExceptionally(e)
            } else if (wasReliable) {
                onConnectionLost(targetConn, "Write failed: ${e.message}")
                if (sessionGeneration == writeGeneration && hasActiveOrGraceSession()) {
                    item.ack?.complete(Unit)
                } else {
                    item.ack?.completeExceptionally(
                        ConnektException(ErrorCode.PEER_OFFLINE, e.message, e),
                    )
                }
            } else {
                item.ack?.completeExceptionally(e)
            }
        } catch (t: Throwable) {
            if (wasReliable) {
                onConnectionLost(targetConn, "Write failed: ${t.message}")
                if (sessionGeneration == writeGeneration && hasActiveOrGraceSession()) {
                    // Frame is safely retained in the same ReliableSession and queued for replay.
                    item.ack?.complete(Unit)
                } else {
                    item.ack?.completeExceptionally(
                        ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Write failed", t),
                    )
                }
            } else {
                item.ack?.completeExceptionally(
                    ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Write failed", t),
                )
            }
        }
    }

    private fun isHighPriorityFrame(frame: Frame): Boolean = when (frame.type) {
        FrameType.HELLO,
        FrameType.HELLO_ACK,
        FrameType.PING,
        FrameType.PONG,
        FrameType.PEER_LIST,
        FrameType.ACK -> true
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
        expectedGeneration: Long = sessionGeneration,
        explicitConn: FrameConnection? = null,
        ack: CompletableDeferred<Unit> = CompletableDeferred(),
        shouldSend: (() -> Boolean)? = null,
    ) {
        frame.validateLimits()
        if (expectedGeneration != sessionGeneration || shouldSend?.invoke() == false) {
            throw ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send")
        }
        if (!running.get() || !hasActiveOrGraceSession()) {
            throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        }
        val useBulk = forceBulk || !isHighPriorityFrame(frame)
        val item = QueuedFrame(
            frame = frame,
            ack = ack,
            shouldSend = shouldSend,
            expectedGeneration = expectedGeneration,
            explicitConn = explicitConn,
        )
        try {
            if (useBulk) {
                val queue = bulkQueue
                    ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "SDK is not started")
                queue.send(item)
            } else {
                val queue = highQueue
                    ?: throw ConnektException(ErrorCode.PEER_OFFLINE, "SDK is not started")
                queue.send(item)
            }
        } catch (t: Throwable) {
            if (t is kotlinx.coroutines.CancellationException) throw t
            if (t is ConnektException) throw t
            throw ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Outbound queue closed", t)
        }
        ack.await()
    }

    private fun enqueueBestEffort(frame: Frame): Boolean {
        if (frame.header.size > ProtocolConstants.MAX_HEADER_LEN ||
            frame.payload.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN
        ) {
            return false
        }
        if (!running.get() || !hasActiveOrGraceSession()) return false
        val gen = sessionGeneration
        return if (isHighPriorityFrame(frame)) {
            highQueue?.trySend(QueuedFrame(frame = frame, expectedGeneration = gen))?.isSuccess == true
        } else {
            bulkQueue?.trySend(QueuedFrame(frame = frame, expectedGeneration = gen)) == true
        }
    }

    /** Registers or replaces a transport of [transport.kind] at runtime without leaving stale loops. */
    fun replaceTransport(transport: TransportClient) {
        val connectable = transport.asFrameTransport()
        if (connectable.kind == TransportKind.LAN) {
            explicitLanActive = true
        }
        replaceTransportInternal(connectable)
    }

    private fun replaceTransportInternal(transport: FrameTransportClient) {
        val kind = transport.kind
        val existing = synchronized(sessionLock) {
            transports[kind] = transport
            transportJobs.remove(kind)?.cancel()
            activeConnections[kind]
        }
        if (existing != null) {
            onConnectionLost(existing, "Transport '${kind.wireName}' replaced")
        } else {
            refreshConnectionState()
        }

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
        var becameEmpty = false
        var detached: DetachedOperations? = null
        val removedConn = synchronized(sessionLock) {
            transports.remove(kind)
            transportJobs.remove(kind)?.cancel()
            val prevActive = selectActiveConnection()
            val old = activeConnections.remove(kind)
            refreshConnectionState()
            if (activeConnections.isEmpty()) {
                inGraceWindow = false
                graceJob?.cancel()
                graceJob = null
                reliableSession.reset()
                currentSessionId = newSessionId()
                currentHubId = null
                sessionGeneration += 1L
                hasConnectedOnce = false
                observedInitialSessionStart = false
                immediateAckNeeded.set(false)
                detached = detachAllPendingAndQueuedLocked()
                becameEmpty = true
            } else if (reliableMode && old != null && prevActive === old) {
                reliableSession.prepareReplay(reliableSession.ackedSeq())
                immediateAckNeeded.set(true)
                wakeWriter()
            }
            old
        }
        runCatching { removedConn?.close() }
        if (becameEmpty) {
            _peers.value = emptyList()
            detached?.let { failDetachedOperations(it, "Transport '${kind.wireName}' removed") }
            wakeWriter()
        }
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
            ?: autoLanTransportFactory?.invoke()?.asFrameTransport()
            ?: return
        transports[TransportKind.LAN] = lanTransport
        existingJob?.cancel()
        launchTransportJob(activeScope, lanTransport)
    }

    private fun pauseAutoLanWhileAdbConnected() {
        if (explicitLanActive) return
        if (config.lanAutoSwitch != LanAutoSwitch.ON_USB_DISCONNECT) return
        val oldLan = synchronized(sessionLock) {
            transportJobs.remove(TransportKind.LAN)?.cancel()
            val removed = activeConnections.remove(TransportKind.LAN)
            refreshConnectionState()
            removed
        }
        runCatching { oldLan?.close() }
    }

    /** Backwards-compatible alias for [replaceTransport]. */
    fun addTransport(transport: TransportClient) = replaceTransport(transport)

    private fun launchTransportJob(targetScope: CoroutineScope, transport: FrameTransportClient) {
        val job = targetScope.launch(start = CoroutineStart.LAZY) {
            runTransportLoop(transport)
        }
        val shouldStart = synchronized(sessionLock) {
            if (running.get() && transports[transport.kind] === transport) {
                transportJobs[transport.kind]?.cancel()
                transportJobs[transport.kind] = job
                true
            } else {
                false
            }
        }
        if (shouldStart) {
            job.start()
        } else {
            job.cancel()
        }
    }

    @Synchronized
    fun stop() {
        if (!running.compareAndSet(true, false)) return
        synchronized(sessionLock) {
            graceJob?.cancel()
            graceJob = null
            inGraceWindow = false
            reliableMode = false
            hasConnectedOnce = false
            observedInitialSessionStart = false
            currentHubId = null
            sessionGeneration += 1L
            reliableSession.reset()
        }
        val oldHigh = highQueue
        val oldBulk = bulkQueue
        val oldWake = writerWake
        highQueue = null
        bulkQueue = null
        writerWake = null
        watchdogWake?.close()
        watchdogWake = null
        oldHigh?.close()
        oldBulk?.close()
        oldWake?.close()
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
        val listeners = messageListeners[channel] ?: run {
            val fresh = CopyOnWriteArrayList<(IncomingMessage) -> Unit>()
            messageListeners.putIfAbsent(channel, fresh) ?: fresh
        }
        listeners.add(listener)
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
        val headerJson = header.toJsonString()
        val headerByteLen = headerJson.toByteArray(Charsets.UTF_8).size
        if (headerByteLen > ProtocolConstants.MAX_HEADER_LEN) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Header length $headerByteLen exceeds ${ProtocolConstants.MAX_HEADER_LEN}",
            )
        }
        val generation = sessionGeneration
        val streamId = allocStreamId()
        val openFrame = Frame.withJsonHeader(
            type = FrameType.STREAM_OPEN,
            jsonHeader = headerJson,
            streamId = streamId,
        )
        openFrame.validateLimits()
        val stream = OutboundStream(
            streamId = streamId,
            channel = header.ch,
            chunkSize = DEFAULT_STREAM_CHUNK_SIZE,
            maxTryWriteChunks = BULK_QUEUE_CAPACITY,
            writeChunkFn = { sid, chunk -> writeOutboundStreamChunk(sid, chunk) },
            tryWriteChunksFn = { sid, chunks -> tryWriteOutboundStreamChunks(sid, chunks, generation) },
            closeFn = { sid, code, reason ->
                if (outboundStreams.remove(sid) != null) {
                    enqueueStreamClose(buildStreamCloseFrame(sid, header.ch, code, reason), generation, high = false)
                }
            },
        )
        synchronized(sessionLock) {
            if (!running.get() || generation != sessionGeneration || !hasActiveOrGraceSession()) {
                throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
            }
            if (activeStreamCount >= MAX_ACTIVE_STREAMS) {
                throw ConnektException(
                    ErrorCode.INVALID_REQUEST,
                    "Max active streams limit ($MAX_ACTIVE_STREAMS) reached",
                )
            }
            outboundStreams[streamId] = stream
        }
        val written = CompletableDeferred<Unit>()
        try {
            enqueueReliable(
                openFrame,
                forceBulk = true,
                expectedGeneration = generation,
                ack = written,
                shouldSend = { outboundStreams[streamId] === stream && !stream.isClosed },
            )
        } catch (cancelled: CancellationException) {
            // Removal skips an OPEN still in the queue. If writing already started,
            // close the remote stream only after the writer confirms the OPEN.
            if (outboundStreams.remove(streamId, stream)) {
                written.invokeOnCompletion { failure ->
                    if (failure == null) {
                        val close = buildStreamCloseFrame(streamId, header.ch, ErrorCode.STREAM_CANCELLED, "Opening cancelled")
                        enqueueStreamClose(close, generation, high = false)
                    }
                }
            }
            throw cancelled
        } catch (t: Throwable) {
            outboundStreams.remove(streamId, stream)
            throw if (t is ConnektException) t else ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Failed to open stream", t)
        }
        return stream
    }

    private suspend fun writeOutboundStreamChunk(streamId: Int, payload: ByteArray) {
        enqueueReliable(
            Frame.streamChunk(streamId, payload),
            forceBulk = true,
            shouldSend = { outboundStreams.containsKey(streamId) },
        )
    }

    private fun tryWriteOutboundStreamChunks(streamId: Int, chunks: List<ByteArray>, generation: Long): Boolean {
        if (!running.get() || generation != sessionGeneration || !hasActiveOrGraceSession()) return false
        if (!outboundStreams.containsKey(streamId)) return false
        val queue = bulkQueue ?: return false
        if (chunks.size > queue.capacity) return false
        val frames = ArrayList<QueuedFrame>(chunks.size)
        for (chunk in chunks) {
            if (chunk.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN) return false
            frames.add(QueuedFrame(frame = Frame.streamChunk(streamId, chunk), expectedGeneration = generation))
        }
        return queue.trySendBatch(frames)
    }

    private fun enqueueStreamClose(frame: Frame, generation: Long, high: Boolean) {
        if (!running.get() || generation != sessionGeneration || !hasActiveOrGraceSession()) return
        // A close waiting for queue capacity must never leak into the next Hub session.
        val item = QueuedFrame(frame, expectedGeneration = generation)
        if (high) {
            val queue = highQueue ?: return
            if (queue.trySend(item).isFailure) scope?.launch { runCatching { queue.send(item) } }
        } else {
            val queue = bulkQueue ?: return
            if (!queue.trySend(item)) scope?.launch { runCatching { queue.send(item) } }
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
            ch = channel.take(1024),
            errCode = code,
            errMsg = (reason ?: code.wireName).take(2048),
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

    private fun validatePayloadSize(payload: ByteArray) {
        if (payload.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Payload length ${payload.size} exceeds max ${ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN}",
            )
        }
    }

    /**
     * Non-blocking fire-and-forget send. Immediately drops and returns `false` if offline,
     * if the payload/header exceeds wire limits, or if the outbound queue is full.
     */
    fun post(dst: String, channel: String, payload: ByteArray): Boolean {
        if (!running.get() || !hasActiveOrGraceSession() ||
            payload.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN
        ) return false
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        return enqueueBestEffort(frame)
    }

    /** Non-blocking multicast fire-and-forget send. Encodes ONE frame and lets PC Hub fan out. */
    fun post(dsts: Collection<String>, channel: String, payload: ByteArray): Boolean {
        if (!running.get() || !hasActiveOrGraceSession() ||
            payload.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN
        ) return false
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
        val generation = sessionGeneration
        val frame = try {
            prepareRequest(dst, channel, payload)
        } catch (e: ConnektException) {
            onError(e)
            return
        }
        val activeScope = scope
        if (!running.get() || activeScope == null) {
            onError(ConnektException(ErrorCode.PEER_OFFLINE, "SDK is not started"))
            return
        }
        // Enter the try block before stop() can cancel a queued coroutine without a callback.
        activeScope.launch(start = CoroutineStart.UNDISPATCHED) {
            val result = runCatching { sendRequest(frame, timeoutMs, generation) }
            // Exceptions from callers are not network failures. Never invoke both callbacks.
            runCatching { result.fold(onSuccess, onError) }.onFailure {
                config.logger.warn(tag, "Request callback failed", it)
            }
        }
    }

    suspend fun send(dst: String, channel: String, payload: ByteArray) {
        validatePayloadSize(payload)
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        frame.validateLimits()
        enqueueReliable(frame)
    }

    /** Reliable multicast send. Transmits ONE frame over the link; PC Hub fans out zero-copy. */
    suspend fun send(dsts: Collection<String>, channel: String, payload: ByteArray) {
        validatePayloadSize(payload)
        val header = buildMulticastRoute(dsts, channel)
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Destination list is empty")
        val frame = Frame.withJsonHeader(FrameType.DATA, header.toJsonString(), payload)
        frame.validateLimits()
        enqueueReliable(frame)
    }

    private fun buildMulticastRoute(dsts: Collection<String>, channel: String): RouteHeader? {
        if (dsts.isEmpty()) return null
        val unique = LinkedHashSet<String>(dsts.size.coerceAtMost(16))
        for (raw in dsts) {
            val id = raw.trim()
            if (id.isEmpty() || id == identity.peerId) continue
            if (id == ProtocolConstants.PEER_BROADCAST) {
                return RouteHeader(src = identity.peerId, dst = ProtocolConstants.PEER_BROADCAST, ch = channel)
            }
            unique.add(id)
        }
        return when (unique.size) {
            0 -> null
            1 -> RouteHeader(src = identity.peerId, dst = unique.first(), ch = channel)
            else -> RouteHeader(src = identity.peerId, dst = "", ch = channel, dsts = unique.toList())
        }
    }

    suspend fun request(
        dst: String,
        channel: String,
        payload: ByteArray,
        timeoutMs: Long = config.defaultRequestTimeoutMs,
    ): Payload {
        val generation = sessionGeneration
        return sendRequest(prepareRequest(dst, channel, payload), timeoutMs, generation)
    }

    private fun prepareRequest(dst: String, channel: String, payload: ByteArray): Frame {
        if (dst == ProtocolConstants.PEER_BROADCAST || dst.isBlank()) {
            throw ConnektException(ErrorCode.INVALID_REQUEST, "Invalid request destination: '$dst'")
        }
        validatePayloadSize(payload)
        val header = RouteHeader(src = identity.peerId, dst = dst, ch = channel)
            .toJsonString().toByteArray(Charsets.UTF_8)
        if (header.size > ProtocolConstants.MAX_HEADER_LEN) {
            throw ConnektException(
                ErrorCode.INVALID_REQUEST,
                "Header length ${header.size} exceeds ${ProtocolConstants.MAX_HEADER_LEN}",
            )
        }
        if (!hasActiveOrGraceSession()) {
            throw ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub")
        }
        return Frame(FrameType.REQ, header = header, payload = payload.copyOf(), reqId = allocReqId())
    }

    private suspend fun sendRequest(frame: Frame, timeoutMs: Long, generation: Long): Payload {
        val deferred = CompletableDeferred<Payload>()
        synchronized(sessionLock) {
            if (!running.get() || sessionGeneration != generation || !hasActiveOrGraceSession()) {
                throw ConnektException(ErrorCode.PEER_OFFLINE, "Request session ended")
            }
            pendingRequests[frame.reqId] = deferred
        }

        try {
            // The deadline includes queueing. Preserve cancellation from a caller's shorter timeout.
            return withTimeoutOrNull(timeoutMs) {
                enqueueReliable(frame, expectedGeneration = generation, shouldSend = {
                    pendingRequests[frame.reqId] === deferred
                })
                deferred.await()
            } ?: throw ConnektException(ErrorCode.TIMEOUT, "Request timed out after ${timeoutMs}ms")
        } finally {
            pendingRequests.remove(frame.reqId, deferred)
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
        val kinds = activeConnections.entries.map { it.key }.sortedWith(
            compareByDescending<TransportKind> { it.priority }.thenBy { it.wireName },
        )
        _connectionState.value = if (kinds.isEmpty()) {
            if (running.get()) ConnectionState.Connecting else ConnectionState.Disconnected
        } else {
            ConnectionState.Connected(kinds.first(), kinds)
        }
    }

    internal fun onConnectionEstablishedForTest(
        transportKind: TransportKind,
        conn: FrameConnection,
        ack: HelloAckHeader,
        startedAfterConnect: Boolean = hasConnectedOnce,
    ): Boolean = onConnectionEstablished(
        transportKind = transportKind,
        conn = conn,
        handshakeSessionId = currentSessionId,
        handshakeGeneration = sessionGeneration,
        startedAfterConnect = startedAfterConnect,
        ack = ack,
        transport = null,
    )

    private fun onConnectionEstablished(
        transportKind: TransportKind,
        conn: FrameConnection,
        handshakeSessionId: String,
        handshakeGeneration: Long,
        startedAfterConnect: Boolean,
        ack: HelloAckHeader,
        transport: TransportClient? = null,
        loopJob: Job? = null,
    ): Boolean {
        if (ack.appId != appId || ack.acceptedPeerId != identity.peerId) {
            config.logger.warn(tag, "Hub rejected: appId or accepted peer does not match this client")
            runCatching { conn.close() }
            return false
        }
        var detachedOps: DetachedOperations? = null
        var detachReason = "Hub session expired; reconnected with fresh session"
        val staleConnectionsToClose = ArrayList<FrameConnection>()
        synchronized(sessionLock) {
            val transportStillRegistered = transport == null || transports[transportKind] === transport
            val jobStillCurrent = loopJob == null || transportJobs[transportKind] === loopJob
            // A fresh Hub session can reuse the client's session ID while invalidating older HELLOs.
            if (!running.get() || !transportStillRegistered || !jobStillCurrent ||
                handshakeSessionId != currentSessionId || handshakeGeneration != sessionGeneration
            ) {
                staleConnectionsToClose.add(conn)
            } else {
                val prevActiveConn = selectActiveConnection()
                val ackHubId = ack.hubId.trim().ifEmpty { null }
                val hubIdMismatch = currentHubId != null && ackHubId != null && ackHubId != currentHubId
                val isLowerPriorityThanActive = prevActiveConn != null &&
                    prevActiveConn.transport.priority > transportKind.priority

                // A2: While a higher-priority link (e.g. healthy USB ADB) is active, reject any
                // lower-priority standby link (e.g. LAN) whose HELLO_ACK belongs to a different Hub
                // (`hubIdMismatch`), failed to resume the active reliable session (`!ack.resumed`),
                // or advertises mismatched reliability capabilities. Never displace healthy USB.
                val rejectUnrelatedStandby = isLowerPriorityThanActive && (
                    hubIdMismatch ||
                        (reliableMode && (!ack.supportsReliableFailover || !ack.resumed)) ||
                        (!reliableMode && ack.supportsReliableFailover)
                    )
                // Only the original Hub can resume a session, including during the reconnect window.
                val invalidResume = ack.resumed && currentHubId != null && ackHubId != currentHubId
                if (rejectUnrelatedStandby || invalidResume) {
                    config.logger.info(
                        tag,
                        "Rejecting unrelated ${transportKind.wireName} link (hubId=$ackHubId, resumed=${ack.resumed}, currentHubId=$currentHubId)",
                    )
                    staleConnectionsToClose.add(conn)
                } else {
                    val wasInGrace = inGraceWindow
                    graceJob?.cancel()
                    graceJob = null
                    inGraceWindow = false

                    val isFreshReset = ack.supportsReliableFailover && (
                        hubIdMismatch || (!reliableMode && prevActiveConn != null) ||
                            (reliableMode && !ack.resumed &&
                                (observedInitialSessionStart || wasInGrace || startedAfterConnect))
                        )

                    val isReliableToLegacyDowngrade = !ack.supportsReliableFailover &&
                        reliableMode &&
                        (hasConnectedOnce || wasInGrace || hubIdMismatch)

                    if (ack.supportsReliableFailover) {
                        if (isFreshReset) {
                            // Hub restarted or expired our previous session: atomically reset
                            // sequence state, close stale Hub #1 links, and detach all stale pending
                            // RPCs/streams & queued frames BEFORE exposing the new Hub #2 connection.
                            reliableSession.reset()
                            immediateAckNeeded.set(false)
                            sessionGeneration += 1L
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections.clear()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            currentHubId = ackHubId
                        } else if (currentHubId == null && ackHubId != null) {
                            currentHubId = ackHubId
                        }
                        if (!ack.resumed) {
                            observedInitialSessionStart = true
                        }
                        reliableMode = true
                        hasConnectedOnce = true
                    } else {
                        if (isReliableToLegacyDowngrade) {
                            reliableSession.reset()
                            immediateAckNeeded.set(false)
                            sessionGeneration += 1L
                            currentSessionId = newSessionId()
                            hasConnectedOnce = false
                            observedInitialSessionStart = false
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections.clear()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            detachReason = "Reconnected to Hub without reliable failover"
                            currentHubId = ackHubId
                        } else if (hubIdMismatch) {
                            sessionGeneration += 1L
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections.clear()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            detachReason = "Connected to a different Hub"
                            currentHubId = ackHubId
                        } else if (currentHubId == null && ackHubId != null) {
                            currentHubId = ackHubId
                        }
                        reliableMode = false
                    }

                    val old = activeConnections.put(transportKind, conn)
                    if (old != null && old !== conn) {
                        staleConnectionsToClose.add(old)
                    }
                    refreshConnectionState()

                    if (reliableMode) {
                        val newActiveConn = selectActiveConnection()
                        val switchedActive = prevActiveConn !== null && prevActiveConn !== newActiveConn
                        if (ack.resumed && !isFreshReset) {
                            if (wasInGrace || switchedActive) {
                                reliableSession.prepareReplay(ack.lastRxSeq)
                                immediateAckNeeded.set(true)
                            } else {
                                reliableSession.onAck(ack.lastRxSeq)
                            }
                        } else if (!isFreshReset && switchedActive) {
                            // Dual-link startup race where standby's resumed=true arrived just before
                            // primary's resumed=false: preserve any already-sent frames without
                            // trusting the non-resumed ack.lastRxSeq cursor.
                            reliableSession.prepareReplay(reliableSession.ackedSeq())
                            immediateAckNeeded.set(true)
                        }
                        if (activeConnections.size >= 2 && reliableSession.unackedCount() > 0) {
                            watchdogWake?.trySend(Unit)
                        }
                    }
                    // Always wake the outbound writer (including reliable->legacy transitions out of
                    // the grace window where `reliableMode` just became `false`).
                    wakeWriter()
                }
            }
        }
        val rejected = staleConnectionsToClose.any { it === conn }
        for (stale in staleConnectionsToClose) {
            runCatching { stale.close() }
        }
        detachedOps?.let { failDetachedOperations(it, detachReason) }
        return !rejected
    }

    private fun onConnectionLost(conn: FrameConnection, reason: String) {
        var detachedNow: DetachedOperations? = null
        var wasActiveEntry = false
        synchronized(sessionLock) {
            val current = activeConnections[conn.transport]
            if (current !== conn) {
                // Delayed cleanup for a replaced connection must never remove the active one.
                return@synchronized
            }
            wasActiveEntry = true
            val wasActive = selectActiveConnection() === conn
            activeConnections.remove(conn.transport)

            if (reliableMode) {
                if (activeConnections.isNotEmpty()) {
                    if (wasActive) {
                        config.logger.info(
                            tag,
                            "Transport ${conn.transport.wireName} lost ($reason); migrating seamlessly to remaining transport",
                        )
                        reliableSession.prepareReplay(reliableSession.ackedSeq())
                        immediateAckNeeded.set(true)
                        wakeWriter()
                    }
                } else if (running.get() && config.sessionResumeTimeoutMs > 0L) {
                    config.logger.info(
                        tag,
                        "Last transport ${conn.transport.wireName} lost ($reason); holding session for ${config.sessionResumeTimeoutMs}ms grace window",
                    )
                    inGraceWindow = true
                    reliableSession.prepareReplay(reliableSession.ackedSeq())
                    graceJob?.cancel()
                    val timeoutMs = config.sessionResumeTimeoutMs
                    graceJob = scope?.launch {
                        delay(timeoutMs)
                        var expiredDetached: DetachedOperations? = null
                        synchronized(sessionLock) {
                            if (inGraceWindow && activeConnections.isEmpty()) {
                                inGraceWindow = false
                                graceJob = null
                                reliableSession.reset()
                                currentSessionId = newSessionId()
                                currentHubId = null
                                sessionGeneration += 1L
                                hasConnectedOnce = false
                                observedInitialSessionStart = false
                                immediateAckNeeded.set(false)
                                expiredDetached = detachAllPendingAndQueuedLocked()
                            }
                        }
                        if (expiredDetached != null) {
                            _peers.value = emptyList()
                            failDetachedOperations(expiredDetached!!, "Session resume grace window expired")
                            wakeWriter()
                        }
                    }
                    wakeWriter()
                } else {
                    inGraceWindow = false
                    graceJob?.cancel()
                    graceJob = null
                    reliableSession.reset()
                    currentSessionId = newSessionId()
                    currentHubId = null
                    sessionGeneration += 1L
                    hasConnectedOnce = false
                    observedInitialSessionStart = false
                    immediateAckNeeded.set(false)
                    detachedNow = detachAllPendingAndQueuedLocked()
                }
            } else if (activeConnections.isEmpty()) {
                currentHubId = null
                sessionGeneration += 1L
                detachedNow = detachAllPendingAndQueuedLocked()
            }
            // StateFlow observers may send inline as soon as they see the disconnect.
            refreshConnectionState()
        }
        runCatching { conn.close() }
        if (!wasActiveEntry) return
        if (detachedNow != null) {
            _peers.value = emptyList()
            failDetachedOperations(detachedNow!!, "Disconnected from PC Hub")
            wakeWriter()
        }
    }

    private suspend fun runTransportLoop(transport: FrameTransportClient) {
        val loopJob = currentCoroutineContext()[Job]
        var backoffMs = 500L
        while (running.get() && transports[transport.kind] === transport && transportJobs[transport.kind] === loopJob) {
            var conn: FrameConnection? = null
            var pingJob: Job? = null
            var accepted = false
            try {
                conn = transport.connect()
                if (!running.get() || transports[transport.kind] !== transport || transportJobs[transport.kind] !== loopJob) {
                    runCatching { conn.close() }
                    break
                }
                val handshake = performHandshake(conn)

                accepted = onConnectionEstablished(
                    transportKind = transport.kind,
                    conn = conn,
                    handshakeSessionId = handshake.sessionId,
                    handshakeGeneration = handshake.generation,
                    startedAfterConnect = handshake.startedAfterConnect,
                    ack = handshake.ack,
                    transport = transport,
                    loopJob = loopJob,
                )
                if (accepted) {
                    backoffMs = 500L
                    val ack = handshake.ack
                    config.logger.info(
                        tag,
                        "Connected via ${transport.kind.wireName} as ${ack.acceptedPeerId} (reliable=${ack.supportsReliableFailover}, resumed=${ack.resumed})",
                    )

                    // Handle PC-advertised LAN URLs received during handshake (e.g. over USB ADB).
                    val hintedUpdated = if (ack.lanUrls.isNotEmpty()) {
                        lanEndpointStore?.remember(ack.lanUrls) == true
                    } else {
                        false
                    }
                    // A TCP/WebSocket connection alone does not identify the product.
                    if (conn is WebSocketFrameConnection) lanEndpointStore?.promote(conn.url)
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
                    while (running.get() && transports[transport.kind] === transport && transportJobs[transport.kind] === loopJob) {
                        val frame = activeConn.readFrame() ?: break
                        handleFrame(activeConn, frame)
                    }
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
                // A former Hub address can be reused by another product. Move past it on retry.
                if (!accepted && conn is WebSocketFrameConnection && loopJob?.isActive == true) {
                    lanEndpointStore?.forget(conn.url)
                }
                if (conn != null) {
                    onConnectionLost(conn, "read loop exited")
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

            if (running.get() && transports[transport.kind] === transport && transportJobs[transport.kind] === loopJob) {
                delay(backoffMs)
                backoffMs = (backoffMs * 2).coerceAtMost(config.maxReconnectDelayMs)
            }
        }
    }

    private suspend fun performHandshake(conn: FrameConnection): HandshakeResult {
        val generation: Long
        val (sessionId, lastRxSeq, startedAfterConnect) = synchronized(sessionLock) {
            generation = sessionGeneration
            val startedAfter = hasConnectedOnce
            val rx = if (reliableMode && hasConnectedOnce) {
                reliableSession.lastContiguousSeq()
            } else {
                0L
            }
            Triple(currentSessionId, rx, startedAfter)
        }
        val hello = HelloHeader(
            peerId = identity.peerId,
            deviceId = identity.deviceId,
            packageName = identity.packageName,
            appName = identity.appName,
            appId = appId,
            processName = identity.processName,
            pid = identity.pid,
            model = identity.model,
            manufacturer = identity.manufacturer,
            osVersion = identity.osVersion,
            transport = conn.transport,
            sessionId = sessionId,
            caps = listOf(ProtocolConstants.CAP_RELIABLE_FAILOVER),
            lastRxSeq = lastRxSeq,
        )
        val helloFrame = Frame.withJsonHeader(FrameType.HELLO, hello.toJsonString())
        // The transport loop already runs on Dispatchers.IO. Cancellation alone cannot
        // interrupt a blocking socket read, so close the link as soon as the deadline fires.
        val ack = withTimeout(config.handshakeTimeoutMs) {
            suspendCancellableCoroutine<HelloAckHeader> { continuation ->
                continuation.invokeOnCancellation { runCatching { conn.close() } }
                continuation.resumeWith(runCatching {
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
                })
            }
        }
        return HandshakeResult(
            sessionId = sessionId,
            generation = generation,
            startedAfterConnect = startedAfterConnect,
            ack = ack,
        )
    }

    private suspend fun handleFrame(conn: FrameConnection, frame: Frame) {
        when (frame.type) {
            FrameType.ACK -> {
                val ackSeq = frame.ackSeq() ?: return
                synchronized(sessionLock) {
                    if (activeConnections[conn.transport] !== conn) return
                    if (reliableSession.onAck(ackSeq) > 0) wakeWriter()
                }
                return
            }
            FrameType.PING -> {
                val pong = frame.copy(type = FrameType.PONG)
                if (highQueue?.trySend(QueuedFrame(pong, explicitConn = conn))?.isSuccess != true) {
                    runCatching { conn.writeFrame(pong) }
                }
                return
            }
            FrameType.PONG -> return
            FrameType.PEER_LIST -> {
                runCatching {
                    val peers = PeerListCodec.parsePeers(frame.headerAsString())
                    synchronized(sessionLock) {
                        if (activeConnections[conn.transport] === conn) _peers.value = peers
                    }
                }.onFailure {
                    config.logger.warn(tag, "Failed to parse PEER_LIST: ${it.message}", it)
                }
                return
            }
            else -> Unit
        }

        if (reliableMode && frame.hasSeq) {
            inboundDispatchMutex.withLock {
                val generation: Long
                val (ready, shouldAck) = synchronized(sessionLock) {
                    if (activeConnections[conn.transport] !== conn) return
                    generation = sessionGeneration
                    reliableSession.onInboundFrame(frame)
                }
                if (shouldAck) {
                    immediateAckNeeded.set(true)
                    wakeWriter()
                } else if (reliableSession.hasPendingAck()) {
                    wakeWriter()
                }
                for (ordered in ready) {
                    if (generation != sessionGeneration) break
                    dispatchBusinessFrame(conn, ordered, generation)
                }
            }
        } else {
            val generation = synchronized(sessionLock) {
                if (activeConnections[conn.transport] !== conn) return
                sessionGeneration.takeIf { reliableMode }
            }
            dispatchBusinessFrame(conn, frame, generation)
        }
    }

    private suspend fun dispatchBusinessFrame(conn: FrameConnection, frame: Frame, generation: Long?) {
        when (frame.type) {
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
                    val response = if (handler == null) {
                        errorResponse(req, ErrorCode.NO_HANDLER, "No request handler registered for channel '${route.ch}'")
                    } else try {
                        val result = handler(req)
                        Frame.withJsonHeader(
                            type = FrameType.RESP,
                            jsonHeader = RouteHeader(src = identity.peerId, dst = route.src, ch = route.ch).toJsonString(),
                            payload = result.bytes,
                            reqId = frame.reqId,
                        ).also { it.validateLimits() }
                    } catch (e: Exception) {
                        errorResponse(
                            req,
                            (e as? ConnektException)?.code ?: ErrorCode.HANDLER_ERROR,
                            e.message ?: e.javaClass.simpleName,
                        )
                    }
                    sendResponse(response, conn, generation)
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
                val streamGeneration = synchronized(sessionLock) {
                    if (generation == null && activeConnections[conn.transport] !== conn) return
                    if (generation != null && generation != sessionGeneration) return
                    sessionGeneration
                }
                if (handler == null) {
                    val close = buildStreamCloseFrame(
                        streamId = sid,
                        channel = route.ch,
                        code = ErrorCode.NO_HANDLER,
                        reason = "No stream handler registered for channel '${route.ch}'",
                    )
                    enqueueStreamClose(close, streamGeneration, high = true)
                    return
                }
                val inbound = InboundStream(
                    streamId = sid,
                    src = route.src,
                    channel = route.ch,
                    meta = route.meta,
                    itemChannel = Channel(capacity = STREAM_BUFFER_CHUNKS),
                    terminateUpstreamFn = { reader, code, reason ->
                        // An earlier reader can finish draining after the Hub has reused its ID.
                        if (inboundStreams.remove(sid, reader)) {
                            val close = buildStreamCloseFrame(sid, route.ch, code, reason)
                            enqueueStreamClose(close, streamGeneration, high = true)
                        }
                    },
                )
                val registered = synchronized(sessionLock) {
                    if (!running.get() || streamGeneration != sessionGeneration) return
                    if (activeStreamCount >= MAX_ACTIVE_STREAMS) false
                    else inboundStreams.putIfAbsent(sid, inbound) == null
                }
                if (!registered) {
                    val close = buildStreamCloseFrame(
                        streamId = sid,
                        channel = route.ch,
                        code = ErrorCode.INTERNAL_ERROR,
                        reason = "Duplicate stream ID or max active streams limit ($MAX_ACTIVE_STREAMS) reached",
                    )
                    enqueueStreamClose(close, streamGeneration, high = true)
                    return
                }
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
                    }
                }
            }
            FrameType.STREAM_CHUNK -> {
                val sid = frame.streamId
                val inbound = inboundStreams[sid] ?: return
                if (!inbound.tryEnqueueChunk(frame.payload)) {
                    // D3: Never block the shared session read loop / inboundDispatchMutex on a
                    // slow stream consumer; explicitly cancel this stream and notify sender.
                    inbound.failOverflow("Inbound stream buffer full (slow consumer)")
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
                    inbound?.completeEof()
                    return
                }

                // Error closes disambiguate direction by stream_id parity (ODD = client outbound,
                // EVEN = hub inbound), falling back to the opposite map for legacy hubs.
                val preferOutbound = (sid and 1) == 1
                if (preferOutbound) {
                    val outbound = outboundStreams[sid]
                    if (outbound != null) {
                        outbound.onRemoteTerminated(errCode, errMsg)
                        outboundStreams.remove(sid, outbound)
                        return
                    }
                    val inbound = inboundStreams.remove(sid)
                    inbound?.fail(ConnektException(errCode, errMsg))
                } else {
                    val inbound = inboundStreams.remove(sid)
                    if (inbound != null) {
                        inbound.fail(ConnektException(errCode, errMsg))
                        return
                    }
                    val outbound = outboundStreams[sid]
                    if (outbound != null) {
                        outbound.onRemoteTerminated(errCode, errMsg)
                        outboundStreams.remove(sid, outbound)
                    }
                }
            }
            else -> Unit
        }
    }

    private suspend fun sendResponse(response: Frame, source: FrameConnection, generation: Long?) {
        // Legacy requests stay on their original connection. Reliable requests can follow
        // a USB/LAN switch, but the writer must still check their original generation.
        val pinned = source.takeIf { generation == null }
        if (pinned != null && activeConnections[pinned.transport] !== pinned) return
        if (generation != null && generation != sessionGeneration) return
        if (response.isError) {
            // Keep error replies non-blocking even under a flood of unhandled requests.
            if (response.header.size > ProtocolConstants.MAX_HEADER_LEN) return
            val item = QueuedFrame(response, explicitConn = pinned, expectedGeneration = generation)
            if (highQueue?.trySend(item)?.isSuccess != true && pinned != null) {
                runCatching { pinned.writeFrame(response) }
            }
        } else {
            runCatching {
                enqueueReliable(response, expectedGeneration = generation ?: sessionGeneration, explicitConn = pinned)
            }
        }
    }

    private fun errorResponse(request: IncomingRequest, code: ErrorCode, msg: String): Frame {
        val hdr = RouteHeader(
            src = identity.peerId,
            dst = request.src,
            ch = request.channel.take(1024),
            errCode = code,
            errMsg = msg.take(2048),
        )
        return Frame.withJsonHeader(
            type = FrameType.RESP,
            jsonHeader = hdr.toJsonString(),
            reqId = request.reqId,
            flags = ProtocolConstants.FLAG_IS_ERROR,
        )
    }

    /**
     * Atomically detaches all currently active pending RPCs, streams, and queued outbound frames.
     * Caller MUST hold [sessionLock]; lock order is strictly `sessionLock -> BoundedBatchChannel.lock`.
     */
    private fun detachAllPendingAndQueuedLocked(): DetachedOperations {
        val reqs = ArrayList<CompletableDeferred<Payload>>()
        for (reqId in pendingRequests.entries.map { it.key }) {
            pendingRequests.remove(reqId)?.let { reqs.add(it) }
        }
        val outs = ArrayList<OutboundStream>()
        for (sid in outboundStreams.entries.map { it.key }) {
            outboundStreams.remove(sid)?.let { outs.add(it) }
        }
        val ins = ArrayList<InboundStream>()
        for (sid in inboundStreams.entries.map { it.key }) {
            inboundStreams.remove(sid)?.let { ins.add(it) }
        }
        val queued = ArrayList<QueuedFrame>()
        val high = highQueue
        if (high != null) {
            while (true) {
                val item = high.tryReceive().getOrNull() ?: break
                queued.add(item)
            }
        }
        val bulk = bulkQueue
        if (bulk != null) {
            while (true) {
                val item = bulk.tryReceive().getOrNull() ?: break
                queued.add(item)
            }
        }
        return DetachedOperations(
            requests = reqs,
            outboundStreams = outs,
            inboundStreams = ins,
            queuedFrames = queued,
        )
    }

    private fun failDetachedOperations(detached: DetachedOperations, reason: String) {
        for (req in detached.requests) {
            req.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
        for (out in detached.outboundStreams) {
            out.onRemoteTerminated(ErrorCode.PEER_OFFLINE, reason)
        }
        for (inbound in detached.inboundStreams) {
            inbound.fail(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
        for (item in detached.queuedFrames) {
            item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
    }

    private fun failAllStreams(reason: String) {
        val outKeys = outboundStreams.entries.map { it.key }
        for (sid in outKeys) {
            outboundStreams.remove(sid)?.onRemoteTerminated(ErrorCode.PEER_OFFLINE, reason)
        }
        val inKeys = inboundStreams.entries.map { it.key }
        for (sid in inKeys) {
            val inbound = inboundStreams.remove(sid) ?: continue
            inbound.fail(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
    }

    private fun drainFailedQueue(queue: Channel<QueuedFrame>?, reason: String) {
        if (queue == null) return
        while (true) {
            val item = queue.tryReceive().getOrNull() ?: break
            item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
    }

    private fun drainFailedQueue(queue: BoundedBatchChannel<QueuedFrame>?, reason: String) {
        if (queue == null) return
        while (true) {
            val item = queue.tryReceive().getOrNull() ?: break
            item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, reason))
        }
    }

    companion object {
        internal const val STREAM_BUFFER_CHUNKS = 128
        private const val MAX_ACTIVE_STREAMS = 64
        internal const val HIGH_QUEUE_CAPACITY = 256
        internal const val BULK_QUEUE_CAPACITY = 32
        internal const val PRIORITY_PAYLOAD_THRESHOLD = 16 * 1024
        internal const val HIGH_PRIORITY_BURST_LIMIT = 8
    }
}
