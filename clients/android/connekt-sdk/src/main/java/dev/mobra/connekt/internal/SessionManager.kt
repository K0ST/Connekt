package dev.mobra.connekt.internal

import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ConnectionInfo
import dev.mobra.connekt.ConnectionPolicy
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.PairingMethod
import dev.mobra.connekt.PathInfo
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
import dev.mobra.connekt.transport.PairedFrameConnection
import dev.mobra.connekt.transport.LanWsTransportClient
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
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.onTimeout
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import java.net.URI
import java.util.IdentityHashMap
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

internal class SessionManager(
    val identity: LocalIdentity,
    private val config: ConnektConfig,
    initialTransports: List<TransportClient>,
    private val lanEndpointStore: LanEndpointStore? = null,
    private val autoLanTransportFactory: (() -> TransportClient)? = null,
    internal val fileResolver: android.content.ContentResolver? = null,
    internal val fileRoot: java.io.File? = null,
    internal val pairings: HubPairings? = null,
    private val localNetworkAllowed: () -> Boolean = { true },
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
    private var explicitLanActive: Boolean = config.lan?.url != null
    @Volatile private var scope: CoroutineScope? = null
    internal val fileScope get() = scope
    internal val logger get() = config.advanced.logger
    internal val maxTransferBytesPerSec: Long get() = config.advanced.maxTransferBytesPerSec
    internal val maxReorderBufferBytes: Long get() = config.advanced.maxReorderBufferBytes

    internal val isRunning: Boolean
        get() = running.get()

    internal fun hasActiveListenersOrHandlers(): Boolean =
        globalMessageListeners.isNotEmpty() ||
            connectionListeners.isNotEmpty() ||
            requestHandlers.isNotEmpty() ||
            streamHandlers.isNotEmpty() ||
            messageListeners.values.any { it.isNotEmpty() }

    internal fun healthyPathGroups(): List<String> {
        val prefer = agreedPolicy.value?.prefer ?: config.wireConnectionPolicy?.prefer.orEmpty()
        val groups = ArrayList<String>(4)
        if (multipathMode) {
            val paths = linkProfiler.pathInfos(prefer)
            for (p in paths) {
                if (p.healthy && p.group !in groups) {
                    groups.add(p.group)
                }
            }
            return groups
        }
        val order = compareBy<FrameConnection> { conn ->
            val position = prefer.indexOf(physicalGroup(conn))
            if (position >= 0) position else Int.MAX_VALUE
        }.thenByDescending { it.transport.priority }
        val links = activeConnections.values.sortedWith(order)
        for (conn in links) {
            val group = physicalGroup(conn)
            if (group !in groups) {
                groups.add(group)
            }
        }
        return groups
    }

    internal fun isMultipathNegotiated(): Boolean = multipathMode

    internal fun groupInflightBytes(group: String): Long {
        if (!multipathMode) return 0L
        val queued = linkProfiler.groupQueuedBytes(group)
        val conns = linkProfiler.groupConnections(group)
        val unacked = multipathState.linkUnackedBytes(conns)
        return maxOf(queued, unacked)
    }
    internal fun trackFileAcks(stream: OutboundStream): StateFlow<Long>? = synchronized(sessionLock) {
        if (!multipathMode || outboundStreams[stream.streamId] !== stream) return null
        MutableStateFlow(multipathState.streamAckedSeq(stream.streamId)).also { stream.fileAcks = it }
    }

    internal val fileGeneration get() = sessionGeneration
    private var highQueue: Channel<QueuedFrame>? = null
    private var bulkQueue: BoundedBatchChannel<QueuedFrame>? = null
    private var writerWake: Channel<Unit>? = null
    private var watchdogWake: Channel<Unit>? = null
    // Slots identify retry loops. The actual socket identity still guards all reads and closes.
    internal data class LinkSlot(val kind: TransportKind, val secondary: Boolean = false)
    private val primaryLan = LinkSlot(TransportKind.LAN)
    private val secondaryLan = LinkSlot(TransportKind.LAN, secondary = true)
    private val transports = ConcurrentHashMap<LinkSlot, FrameTransportClient>().apply {
        initialTransports.forEach { client ->
            val frameTransport = client.asFrameTransport()
            if ((frameTransport.isCustom || frameTransport.kind.policyFamily == null) &&
                !config.allowsTransportKind(frameTransport.kind)
            ) {
                throw IllegalArgumentException(
                    "Custom transport '${frameTransport.kind.wireName}' conflicts with config.transports=${config.transports}; " +
                        "leave config.transports null to allow custom transports",
                )
            }
            put(LinkSlot(frameTransport.kind), frameTransport)
        }
    }
    private val transportJobs = ConcurrentHashMap<LinkSlot, Job>()
    private var parallelLinks = false
    private var secondaryEndpoint: URI? = null
    private val agreedPolicy = MutableStateFlow<ConnectionPolicy?>(null)
    private var connectionReason = "disconnected"

    private val sessionLock = Any()
    private val inboundDispatchMutex = Mutex()
    private val reliableSession = ReliableSession(
        config.advanced.replayMaxBytes,
        config.advanced.maxReorderBufferBytes,
    )
    private val multipathState = MultipathReliableState(
        config.advanced.replayMaxBytes,
        config.advanced.maxReorderBufferBytes,
    )
    private val linkProfiler = LinkProfiler()
    private val pingOriginNanos = System.nanoTime()

    private class LinkWriter(
        val conn: FrameConnection,
        val queuedBytes: AtomicLong,
        val inFlightStreams: AtomicInteger,
        val ctrlQueue: Channel<Frame>,
        val lane0Queue: Channel<Pair<Frame, Long>>,
        val streamQueue: Channel<Pair<Frame, Long>>,
        val job: Job,
    ) {
        fun hasStreamCapacity(): Boolean = inFlightStreams.get() < MULTIPATH_WORKER_STREAM_CAP

        fun close() {
            job.cancel()
            ctrlQueue.close()
            lane0Queue.close()
            streamQueue.close()
            queuedBytes.set(0L)
            inFlightStreams.set(0)
        }
    }

    private val linkWriters = IdentityHashMap<FrameConnection, LinkWriter>()
    @Volatile
    private var currentSessionId: String = ""
    @Volatile
    private var currentHubId: String? = null
    @Volatile
    private var sessionGeneration: Long = 0L
    @Volatile
    private var reliableMode: Boolean = false
    @Volatile
    private var multipathMode: Boolean = false
    @Volatile
    private var hasConnectedOnce: Boolean = false
    @Volatile
    private var observedInitialSessionStart: Boolean = false
    @Volatile
    private var inGraceWindow: Boolean = false
    private var graceJob: Job? = null
    private val immediateAckNeeded = AtomicBoolean(false)
    private val connectionListeners = CopyOnWriteArrayList<(ConnectionInfo) -> Unit>()
    @Volatile
    private var lastEmittedConnectionKey: String? = null

    // A small insertion-ordered snapshot. Replacing an existing slot preserves its rank.
    // Mutations are under sessionLock. Reads from other threads see a complete snapshot.
    @Volatile private var activeConnections: Map<LinkSlot, FrameConnection> = emptyMap()

    private fun isRegistered(conn: FrameConnection): Boolean =
        activeConnections.values.any { it === conn }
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

    private fun advanceGenerationLocked() {
        sessionGeneration += 1L
        agreedPolicy.value = null
        parallelLinks = false
        forgetSecondaryLocked()
    }

    private fun forgetSecondaryLocked() {
        secondaryEndpoint = null
        transports.remove(secondaryLan)
        transportJobs.remove(secondaryLan)?.cancel()
    }

    private fun startLinkWriterLocked(conn: FrameConnection): LinkWriter {
        linkWriters.remove(conn)?.close()
        val queuedBytes = AtomicLong(0L)
        val inFlightStreams = AtomicInteger(0)
        val ctrl = Channel<Frame>(capacity = Channel.UNLIMITED)
        val lane0 = Channel<Pair<Frame, Long>>(capacity = Channel.UNLIMITED)
        val stream = Channel<Pair<Frame, Long>>(capacity = Channel.UNLIMITED)
        linkProfiler.addLink(conn, queuedBytes)
        val activeScope = scope
        val job = activeScope?.launch(Dispatchers.IO) {
            var ordinaryStreak = 0
            try {
                while (isActive) {
                    val streamTurn = ordinaryStreak >= HIGH_PRIORITY_BURST_LIMIT
                    val next: Triple<Frame, Long, Boolean> = select {
                        ctrl.onReceiveCatching { res ->
                            val f = res.getOrNull() ?: return@onReceiveCatching Triple(Frame(FrameType.PING), -1L, false)
                            Triple(f, 0L, false)
                        }
                        (if (streamTurn) stream else lane0).onReceiveCatching { res ->
                            val p = res.getOrNull() ?: return@onReceiveCatching Triple(Frame(FrameType.PING), -1L, false)
                            Triple(p.first, p.second, streamTurn)
                        }
                        (if (streamTurn) lane0 else stream).onReceiveCatching { res ->
                            val p = res.getOrNull() ?: return@onReceiveCatching Triple(Frame(FrameType.PING), -1L, false)
                            Triple(p.first, p.second, !streamTurn)
                        }
                    }
                    if (next.second < 0L) break
                    val (frame, bytes, isStream) = next
                    if (isStream) ordinaryStreak = 0
                    else if (bytes > 0 && ordinaryStreak < HIGH_PRIORITY_BURST_LIMIT) ordinaryStreak++
                    if (isStream) {
                        inFlightStreams.decrementAndGet()
                        wakeWriter()
                    }
                    try {
                        conn.writeFrame(frame)
                    } catch (e: ConnektException) {
                        if (e.code != ErrorCode.INVALID_REQUEST) {
                            linkProfiler.setHealthy(conn, false)
                            onConnectionLost(conn, "Multipath write failed: ${e.message}")
                            break
                        }
                    } catch (t: Throwable) {
                        if (t is CancellationException) throw t
                        linkProfiler.setHealthy(conn, false)
                        onConnectionLost(conn, "Multipath write failed: ${t.message}")
                        break
                    } finally {
                        if (bytes > 0L) {
                            var cur = queuedBytes.get()
                            while (!queuedBytes.compareAndSet(cur, (cur - bytes).coerceAtLeast(0L))) {
                                cur = queuedBytes.get()
                            }
                        }
                    }
                }
            } finally {
                queuedBytes.set(0L)
                inFlightStreams.set(0)
            }
        } ?: Job().apply { cancel() }
        val writer = LinkWriter(conn, queuedBytes, inFlightStreams, ctrl, lane0, stream, job)
        linkWriters[conn] = writer
        return writer
    }

    private fun stopLinkWriterLocked(conn: FrameConnection) {
        linkWriters.remove(conn)?.close()
        linkProfiler.removeLink(conn)
    }

    private fun stopAllLinkWritersLocked() {
        val writers = linkWriters.values.toList()
        linkWriters.clear()
        writers.forEach { it.close() }
        linkProfiler.reset()
    }

    private fun emitConnectionChanged(snapshot: ConnectionInfo) {
        if (connectionListeners.isEmpty()) return
        val key = "${snapshot.status}|${snapshot.active}|${snapshot.standby}|${snapshot.blocked}|${snapshot.reason}|${snapshot.paths.map { "${it.transport}:${it.healthy}" }}"
        if (key == lastEmittedConnectionKey) return
        lastEmittedConnectionKey = key
        for (listener in connectionListeners) {
            runCatching { listener(snapshot) }
        }
    }

    fun onConnectionChanged(listener: (ConnectionInfo) -> Unit): Subscription {
        connectionListeners.add(listener)
        runCatching { listener(connection) }
        return Subscription { connectionListeners.remove(listener) }
    }

    @Synchronized
    fun start() {
        if (!running.compareAndSet(false, true)) return
        val connSnap = synchronized(sessionLock) {
            connectionReason = "connecting"
            currentSessionId = newSessionId()
            currentHubId = null
            advanceGenerationLocked()
            reliableSession.reset()
            multipathState.reset()
            stopAllLinkWritersLocked()
            reliableMode = false
            multipathMode = false
            hasConnectedOnce = false
            observedInitialSessionStart = false
            inGraceWindow = false
            graceJob?.cancel()
            graceJob = null
            immediateAckNeeded.set(false)
            connection
        }
        val newScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = newScope
        _connectionState.value = ConnectionState.Connecting
        emitConnectionChanged(connSnap)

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

        for ((slot, transport) in transports.entries.toList()) {
            launchTransportJob(newScope, transport, slot)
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

    private fun multipathStallTimeout(linkCount: Int): Long {
        val timeout = config.advanced.ackStallTimeoutMs
        // Give the final path the receive timeout (or at least three ACK intervals) to catch up.
        return if (linkCount > 1) timeout else maxOf(config.advanced.readTimeoutMs.toLong(),
            timeout.coerceIn(1L, Long.MAX_VALUE / 3) * 3)
    }

    // Wake only while a reliable connection has data waiting for an ACK.
    private suspend fun runReliableWatchdog(wake: Channel<Unit>) {
        for (signal in wake) {
            while (running.get() && reliableMode && activeConnections.isNotEmpty()) {
                if (multipathMode) {
                    val activeSnapshot = activeConnections.values.toList()
                    val timeout = multipathStallTimeout(activeSnapshot.size)
                    val stalled = multipathState.stalledLinks(timeout, activeSnapshot)
                    if (stalled.isNotEmpty()) {
                        for (wedged in stalled) {
                            onConnectionLost(
                                wedged,
                                "no ACK progress for ${timeout}ms",
                                stalled = true,
                            )
                        }
                        delay((config.advanced.ackStallTimeoutMs / 4L).coerceIn(50L, 250L))
                        continue
                    }
                    if (multipathState.unackedCount() == 0) break
                    delay((config.advanced.ackStallTimeoutMs / 4L).coerceIn(50L, 250L))
                    continue
                }
                if (activeConnections.size < 2) break
                val stallMs = reliableSession.stallDurationMs() ?: break
                val remaining = config.advanced.ackStallTimeoutMs - stallMs
                if (remaining > 0) {
                    delay(remaining)
                    continue
                }
                val wedged = selectActiveConnection() ?: break
                onConnectionLost(wedged, "no ACK progress for ${stallMs}ms with standby link available", stalled = true)
                if (activeConnections.size >= 2 && selectActiveConnection() === wedged) {
                    delay(50L)
                }
            }
        }
    }

    // Staged bulk frames retain their queue slots until dispatch. Streams can pass a
    // blocked sibling while frames within the same sequence domain stay in order.
    private inner class OutboundScheduler(
        private val high: Channel<QueuedFrame>,
        private val bulk: BoundedBatchChannel<QueuedFrame>,
        private val wake: Channel<Unit>,
    ) {
        private var highHead: QueuedFrame? = null
        private val pendingBulk = ArrayList<QueuedFrame>()
        private var selectedBulk: QueuedFrame? = null
        private var highStreak = 0

        fun failPending() {
            val failure = ConnektException(ErrorCode.PEER_OFFLINE, "SDK stopped")
            highHead?.ack?.completeExceptionally(failure)
            selectedBulk?.ack?.completeExceptionally(failure)
            pendingBulk.forEach { it.ack?.completeExceptionally(failure) }
        }

        fun finishSelection() {
            if (selectedBulk != null) {
                selectedBulk = null
                bulk.onItemConsumed()
            }
        }

        fun retrySelection(item: QueuedFrame) {
            if (item === selectedBulk) {
                selectedBulk = null
                pendingBulk.add(0, item)
            } else {
                highHead = item
            }
        }

        fun poll(blockedDomains: Set<Int> = emptySet()): QueuedFrame? {
            if (highHead == null) highHead = high.tryReceive().getOrNull()
            val nextHigh = highHead?.takeIf {
                if (!reliableMode) true
                else if (multipathMode) multipathState.canFitNewHigh(it.frame)
                else reliableSession.canSendNewHigh(it.frame)
            }
            if (nextHigh == null || highStreak >= HIGH_PRIORITY_BURST_LIMIT) {
                val scanLimit = if (multipathMode) bulk.capacity else 1
                val seen = HashSet<Int>()
                var index = 0
                while (index < scanLimit) {
                    if (index == pendingBulk.size) {
                        val item = bulk.receiveChannel.tryReceive().getOrNull() ?: break
                        pendingBulk.add(item)
                    }
                    val item = pendingBulk[index]
                    val domain = frameDomain(item.frame)
                    if (domain !in blockedDomains && seen.add(domain)) {
                        val fits = when {
                            !reliableMode -> true
                            multipathMode -> multipathState.canFitNewBulk(domain, item.frame, activeConnections.size.coerceAtLeast(1))
                            else -> reliableSession.canSendNewBulk(item.frame)
                        }
                        if (fits) {
                            selectedBulk = pendingBulk.removeAt(index)
                            highStreak = 0
                            return item
                        }
                    }
                    index++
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
            if (pendingBulk.size < (if (multipathMode) bulk.capacity else 1)) {
                bulk.receiveChannel.onReceiveCatching {
                    it.getOrNull()?.let(pendingBulk::add)
                    !it.isClosed
                }
            }
        }
    }

    private fun monotonicMs(): Long = System.nanoTime() / 1_000_000L

    private suspend fun runOutboundWriter(scheduler: OutboundScheduler, wake: Channel<Unit>) {
        var ackFlushDeadlineMs = 0L
        val deferredReplay = mutableMapOf<Int, Frame>()
        val blockedWrites = mutableSetOf<Int>()
        var replayGeneration = sessionGeneration
        while (currentCoroutineContext().isActive) {
            // In reliable mode, while suspended in the reconnection grace window (0 active links),
            // park cleanly without dequeuing or failing queued frames until a link reconnects
            // or the grace window expires.
            if (reliableMode && activeConnections.isEmpty() && inGraceWindow) {
                val woken = wake.receiveCatching()
                if (woken.isClosed) break
                continue
            }

            if (multipathMode) {
                // Priority 0a (multipath): Immediate & periodic domain-scoped ACKs on lowest-latency link.
                synchronized(sessionLock) {
                    if (activeConnections.isNotEmpty()) {
                        val acks = ArrayList<Triple<Int, Long, FrameConnection?>>()
                        acks.addAll(multipathState.takeImmediateAcks())
                        if (multipathState.hasPendingPeriodicAck()) {
                            val now = monotonicMs()
                            if (ackFlushDeadlineMs == 0L) {
                                ackFlushDeadlineMs = now + ReliableSession.ACK_FLUSH_INTERVAL_MS
                            } else if (now >= ackFlushDeadlineMs) {
                                ackFlushDeadlineMs = 0L
                                acks.addAll(multipathState.takePendingPeriodicAcks())
                            }
                        } else {
                            ackFlushDeadlineMs = 0L
                        }
                        if (acks.isNotEmpty()) {
                            val prefer = agreedPolicy.value?.prefer.orEmpty()
                            val fallbackConn = linkProfiler.selectLane0Link(prefer) ?: selectActiveConnection()
                            for ((domain, seq, preferredConn) in acks) {
                                val targetConn = preferredConn?.takeIf { linkWriters.containsKey(it) } ?: fallbackConn
                                val writer = targetConn?.let { linkWriters[it] }
                                writer?.ctrlQueue?.trySend(Frame.ack(seq, streamId = domain))
                            }
                        }
                    } else {
                        ackFlushDeadlineMs = 0L
                    }
                }

                // Priority 0b (multipath): Drain replay frames without blocking Lane 0 on stream saturation.
                if (wake.tryReceive().isSuccess) blockedWrites.clear()
                val blockedReplays = mutableSetOf<Int>()
                while (activeConnections.isNotEmpty()) {
                    val dispatched = synchronized(sessionLock) {
                        if (replayGeneration != sessionGeneration) {
                            replayGeneration = sessionGeneration
                            deferredReplay.clear()
                            blockedWrites.clear()
                        }
                        val pending = deferredReplay.keys.firstOrNull { it !in blockedReplays }
                        val nextReplay = if (pending != null) pending to deferredReplay.remove(pending)!!
                            else multipathState.popNextReplay(blockedReplays) ?: return@synchronized null
                        val (domain, replayFrame) = nextReplay
                        val prefer = agreedPolicy.value?.prefer.orEmpty()
                        val targetConn = if (domain == 0) {
                            linkProfiler.selectLane0Link(prefer) ?: selectActiveConnection()
                        } else {
                            linkProfiler.selectStreamLink(domain, prefer)?.first ?: selectActiveConnection()
                        }
                        val writer = targetConn?.let { linkWriters[it] }
                        val accepted = if (targetConn == null || writer == null) {
                            false
                        } else if (domain == 0) {
                            val bytes = frameAccountedBytes(replayFrame)
                            writer.queuedBytes.addAndGet(bytes)
                            writer.lane0Queue.trySend(replayFrame to bytes)
                            multipathState.recordReplaySent(domain, replayFrame.seq, targetConn)
                            true
                        } else if (writer.hasStreamCapacity()) {
                            val bytes = frameAccountedBytes(replayFrame)
                            writer.inFlightStreams.incrementAndGet()
                            writer.queuedBytes.addAndGet(bytes)
                            writer.streamQueue.trySend(replayFrame to bytes)
                            multipathState.recordReplaySent(domain, replayFrame.seq, targetConn)
                            true
                        } else {
                            false
                        }
                        if (!accepted) {
                            deferredReplay[domain] = replayFrame
                            blockedReplays.add(domain)
                        }
                        true
                    }
                    if (dispatched != true) break
                }

                val next = scheduler.poll(blockedWrites + blockedReplays)
                if (next == null) {
                    if (!scheduler.awaitWork(ackFlushDeadlineMs)) break
                    blockedWrites.clear()
                    continue
                }
                when (writeQueuedFrameMultipath(next)) {
                    MultipathWriteOutcome.HANDLED -> scheduler.finishSelection()
                    MultipathWriteOutcome.REQUEUE_REPLAY -> scheduler.retrySelection(next)
                    MultipathWriteOutcome.REQUEUE_WAIT -> {
                        scheduler.retrySelection(next)
                        blockedWrites.add(frameDomain(next.frame))
                    }
                }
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
            scheduler.finishSelection()
            writeQueuedFrame(next)
        }
    }

    private enum class MultipathWriteOutcome {
        HANDLED,
        REQUEUE_WAIT,
        REQUEUE_REPLAY,
    }

    /** Returns how the outbound writer should proceed after attempting to dispatch [item]. */
    private fun writeQueuedFrameMultipath(item: QueuedFrame): MultipathWriteOutcome {
        if (item.shouldSend?.invoke() == false) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send"),
            )
            return MultipathWriteOutcome.HANDLED
        }
        val explicit = item.explicitConn
        if (explicit != null) {
            val writer = synchronized(sessionLock) {
                if (!isRegistered(explicit)) null else linkWriters[explicit]
            }
            if (writer != null) {
                writer.ctrlQueue.trySend(item.frame)
                item.ack?.complete(Unit)
                return MultipathWriteOutcome.HANDLED
            }
            if (!isRegistered(explicit)) {
                item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, "Connection replaced"))
                return MultipathWriteOutcome.HANDLED
            }
            try {
                explicit.writeFrame(item.frame)
                item.ack?.complete(Unit)
            } catch (t: Throwable) {
                item.ack?.completeExceptionally(
                    ConnektException(ErrorCode.PEER_OFFLINE, t.message ?: "Write failed", t),
                )
            }
            return MultipathWriteOutcome.HANDLED
        }

        var superseded = false
        var offline = false
        var outcome = MultipathWriteOutcome.HANDLED
        synchronized(sessionLock) {
            if (item.shouldSend?.invoke() == false ||
                (item.expectedGeneration != null && item.expectedGeneration != sessionGeneration)
            ) {
                superseded = true
            } else if (!multipathMode) {
                // Mode transitioned before dispatch; fall through to legacy path below.
                offline = true
            } else {
                val prefer = agreedPolicy.value?.prefer.orEmpty()
                val domain = frameDomain(item.frame)
                val wasReliable = reliableMode && item.frame.isReliableBusinessFrame
                if (activeConnections.isEmpty()) {
                    if (wasReliable && inGraceWindow) {
                        val dummy = linkWriters.keys.firstOrNull()
                        if (dummy != null) {
                            multipathState.stampAndRecord(item.frame, dummy)
                            multipathState.prepareDomainReplayFromAcked(domain)
                        } else {
                            // No link exists yet while in grace: park cleanly by requeuing.
                            outcome = MultipathWriteOutcome.REQUEUE_WAIT
                        }
                    } else {
                        offline = true
                    }
                } else if (domain == 0) {
                    val targetConn = linkProfiler.selectLane0Link(prefer, usePolicyOrder = wasReliable)
                        ?: selectActiveConnection()
                    val writer = targetConn?.let { linkWriters[it] }
                    if (targetConn == null || writer == null) {
                        offline = true
                    } else {
                        val wireFrame = if (wasReliable) {
                            multipathState.stampAndRecord(item.frame, targetConn)
                        } else {
                            item.frame
                        }
                        val bytes = frameAccountedBytes(wireFrame)
                        writer.queuedBytes.addAndGet(bytes)
                        writer.lane0Queue.trySend(wireFrame to bytes)
                        if (multipathState.unackedCount() == 1) {
                            watchdogWake?.trySend(Unit)
                        }
                    }
                } else {
                    val selected = linkProfiler.selectStreamLink(domain, prefer)
                    val targetConn = selected?.first ?: selectActiveConnection()
                    val migrated = selected?.second == true
                    val writer = targetConn?.let { linkWriters[it] }
                    if (targetConn == null || writer == null) {
                        offline = true
                    } else {
                        if (migrated) {
                            val replayed = multipathState.prepareDomainReplayFromAcked(domain)
                            if (replayed > 0) {
                                outcome = MultipathWriteOutcome.REQUEUE_REPLAY
                            }
                        }
                        if (outcome == MultipathWriteOutcome.HANDLED) {
                            if (!writer.hasStreamCapacity()) {
                                outcome = MultipathWriteOutcome.REQUEUE_WAIT
                            } else {
                                val wireFrame = if (wasReliable) {
                                    multipathState.stampAndRecord(item.frame, targetConn)
                                } else {
                                    item.frame
                                }
                                val bytes = frameAccountedBytes(wireFrame)
                                writer.inFlightStreams.incrementAndGet()
                                writer.queuedBytes.addAndGet(bytes)
                                writer.streamQueue.trySend(wireFrame to bytes)
                                if (multipathState.unackedCount() == 1) {
                                    watchdogWake?.trySend(Unit)
                                }
                            }
                        }
                    }
                }
            }
        }
        if (outcome != MultipathWriteOutcome.HANDLED) return outcome
        if (superseded) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Operation superseded before send"),
            )
        } else if (offline) {
            item.ack?.completeExceptionally(
                ConnektException(ErrorCode.PEER_OFFLINE, "Not connected to PC Hub"),
            )
        } else {
            item.ack?.complete(Unit)
        }
        return MultipathWriteOutcome.HANDLED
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
            if (!isRegistered(explicit)) {
                item.ack?.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, "Connection replaced"))
                return
            }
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

    /** Registers or replaces the default transport of this kind at runtime. */
    fun replaceTransport(client: TransportClient) {
        val transport = if (client is LanWsTransportClient && client.serverUrl != null) {
            LanWsTransportClient(
                serverUrl = client.serverUrl,
                readTimeoutMs = config.advanced.readTimeoutMs,
                pairings = pairings,
                pairingRequired = config.pairingRequired,
            )
        } else client.asFrameTransport()
        val kind = transport.kind
        val slot = LinkSlot(kind)
        val existing = synchronized(sessionLock) {
            if (!allowsLocked(kind)) {
                connectionReason = "TRANSPORT_NOT_ALLOWED"
                config.advanced.logger.warn(
                    tag,
                    "Transport '${kind.wireName}' is not allowed by active connection policy",
                )
                if (transport.isCustom || kind.policyFamily == null) {
                    throw IllegalArgumentException(
                        "Custom transport '${kind.wireName}' is not allowed by the active transport policy " +
                            "(config.transports=${config.transports}, agreed=${agreedPolicy.value?.allow}); " +
                            "leave config.transports null to allow custom transports",
                    )
                }
                return
            }
            if (kind == TransportKind.LAN) {
                // A duplicate connectLan must not tear down the original socket or
                // convert automatic LAN into a manual override of the USB policy.
                (transport as? LanWsTransportClient)?.serverUrl?.let { url ->
                    val endpoint = lanEndpoint(url) ?: return
                    if (endpoint == secondaryEndpoint || endpoint == activePrimaryEndpointLocked()) return
                    val pending = (transports[primaryLan] as? LanWsTransportClient)?.serverUrl
                    if (pending != null && transportJobs[primaryLan]?.isActive == true &&
                        endpoint == lanEndpoint(pending)) return
                }
                explicitLanActive = true
            }
            transports[slot] = transport
            transportJobs.remove(slot)?.cancel()
            activeConnections[slot]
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

    // Compare the effective WebSocket destination without resolving DNS or storing
    // an extra address in the automatic discovery cache.
    private fun lanEndpoint(url: String): URI? = runCatching {
        val uri = URI(url.trim())
        val defaultPort = when (uri.scheme?.lowercase()) {
            "ws" -> 80
            "wss" -> 443
            else -> return null
        }
        if (uri.host == null || uri.userInfo != null || uri.fragment != null ||
            (uri.port != -1 && uri.port !in 1..65535)) return null
        val port = if (uri.port == -1) defaultPort else uri.port
        val path = uri.rawPath.ifEmpty { "/" }
        val query = uri.rawQuery?.let { "?$it" }.orEmpty()
        URI("${uri.scheme}://${uri.host}:$port$path$query").normalize()
    }.getOrNull()

    private fun activePrimaryEndpointLocked(): URI? = activeConnections[primaryLan]?.url?.let(::lanEndpoint)

    internal fun connectSecondaryLan(
        serverUrl: String,
        transport: FrameTransportClient = LanWsTransportClient(
            serverUrl = serverUrl.trim(),
            readTimeoutMs = config.advanced.readTimeoutMs,
            pairings = pairings,
            pairingRequired = config.pairingRequired,
        ),
    ): Boolean {
        val endpoint = lanEndpoint(serverUrl) ?: return false
        val activeScope = synchronized(sessionLock) {
            if (!running.get() || !parallelLinks || !reliableMode || currentHubId == null ||
                !allowsLocked(TransportKind.LAN) ||
                transport.kind != TransportKind.LAN) return false
            if (secondaryEndpoint != null) return secondaryEndpoint == endpoint
            if (!activeConnections.containsKey(primaryLan) || activePrimaryEndpointLocked() == endpoint) return false
            val current = scope ?: return false
            secondaryEndpoint = endpoint
            transports[secondaryLan] = transport
            current
        }
        launchTransportJob(activeScope, transport, secondaryLan)
        return true
    }

    internal fun isSecondaryLanConnected(): Boolean = activeConnections.containsKey(secondaryLan)

    internal fun disconnectSecondaryLan() {
        val old = synchronized(sessionLock) {
            forgetSecondaryLocked()
            activeConnections[secondaryLan]
        }
        if (old != null) onConnectionLost(old, "Secondary LAN removed")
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
        val removed = synchronized(sessionLock) {
            val slot = LinkSlot(kind)
            transports.remove(slot)
            transportJobs.remove(slot)?.cancel()
            if (kind == TransportKind.LAN) forgetSecondaryLocked()
            val prevActive = selectActiveConnection()
            val old = activeConnections.filterKeys { it.kind == kind }.values.toList()
            activeConnections = activeConnections.filterKeys { it.kind != kind }
            for (conn in old) {
                stopLinkWriterLocked(conn)
            }
            if (old.any { prevActive === it }) {
                connectionReason = if (activeConnections.isEmpty()) "disconnected" else "active_lost"
            }
            if (activeConnections.isEmpty()) {
                inGraceWindow = false
                graceJob?.cancel()
                graceJob = null
                reliableSession.reset()
                multipathState.reset()
                stopAllLinkWritersLocked()
                multipathMode = false
                reliableMode = false
                currentSessionId = newSessionId()
                currentHubId = null
                advanceGenerationLocked()
                hasConnectedOnce = false
                observedInitialSessionStart = false
                immediateAckNeeded.set(false)
                detached = detachAllPendingAndQueuedLocked()
                becameEmpty = true
            } else if (reliableMode && multipathMode && old.isNotEmpty()) {
                for (conn in old) {
                    multipathState.prepareReplaysForEvictedLink(conn)
                }
                multipathState.queueAllImmediateAcks()
                wakeWriter()
            } else if (reliableMode && !multipathMode && old.any { prevActive === it }) {
                reliableSession.prepareReplay(reliableSession.ackedSeq())
                immediateAckNeeded.set(true)
                wakeWriter()
            }
            refreshConnectionState()
            old
        }
        removed.forEach { runCatching { it.close() } }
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

    internal fun notifyWirelessPaired(urls: List<String>) {
        if (urls.isNotEmpty()) {
            runCatching { lanEndpointStore?.remember(urls) }
        }
        ensureAutoLanRunning(restartIfIdle = true)
    }

    private fun ensureAutoLanRunning(restartIfIdle: Boolean) = synchronized(sessionLock) {
        if (!running.get() || !config.enableLan || explicitLanActive || !allowsLocked(TransportKind.LAN)) return
        if (activeConnections.containsKey(primaryLan)) return
        val activeScope = scope ?: return
        val existingJob = transportJobs[primaryLan]
        if (existingJob != null && existingJob.isActive && !restartIfIdle) return
        val lanTransport = transports[primaryLan]
            ?: autoLanTransportFactory?.invoke()?.asFrameTransport()
            ?: return
        transports[primaryLan] = lanTransport
        existingJob?.cancel()
        launchTransportJob(activeScope, lanTransport)
    }

    private fun launchTransportJob(
        targetScope: CoroutineScope,
        transport: FrameTransportClient,
        slot: LinkSlot = LinkSlot(transport.kind),
    ) {
        val job = targetScope.launch(start = CoroutineStart.LAZY) {
            runTransportLoop(slot, transport)
        }
        val shouldStart = synchronized(sessionLock) {
            if (running.get() && transports[slot] === transport) {
                transportJobs[slot]?.cancel()
                transportJobs[slot] = job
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
        val (conns, connSnap) = synchronized(sessionLock) {
            graceJob?.cancel()
            graceJob = null
            inGraceWindow = false
            reliableMode = false
            multipathMode = false
            hasConnectedOnce = false
            observedInitialSessionStart = false
            currentHubId = null
            advanceGenerationLocked()
            reliableSession.reset()
            multipathState.reset()
            stopAllLinkWritersLocked()
            val previous = activeConnections
            connectionReason = "disconnected"
            activeConnections = emptyMap()
            previous.values to connection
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

        conns.forEach { it.close() }

        val pending = pendingRequests.values.toList()
        pendingRequests.clear()
        pending.forEach {
            it.completeExceptionally(ConnektException(ErrorCode.PEER_OFFLINE, "SDK stopped"))
        }
        failAllStreams("SDK stopped")

        _peers.value = emptyList()
        _connectionState.value = ConnectionState.Disconnected
        emitConnectionChanged(connSnap)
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
        header.meta["_mp_group"]?.takeIf { it.isNotBlank() }?.let { grp ->
            linkProfiler.pinStreamGroup(streamId, grp)
        }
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
        timeoutMs: Long = config.requestTimeoutMs,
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
                config.advanced.logger.warn(tag, "Request callback failed", it)
            }
        }
    }

    private val messageSendBudget = Any()
    private var messagesAwaitingWrite = 0
    private var payloadBytesAwaitingWrite = 0L

    private suspend fun sendMessage(route: RouteHeader, payload: ByteArray) {
        validatePayloadSize(payload)
        val generation = sessionGeneration
        synchronized(messageSendBudget) {
            if (messagesAwaitingWrite >= HIGH_QUEUE_CAPACITY ||
                payloadBytesAwaitingWrite + payload.size > ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN) {
                throw ConnektException(ErrorCode.QUEUE_FULL, "Too many messages waiting to be written")
            }
            messagesAwaitingWrite++
            payloadBytesAwaitingWrite += payload.size
        }
        try {
            val frame = Frame.withJsonHeader(FrameType.DATA, route.toJsonString(), payload)
            enqueueReliable(frame, expectedGeneration = generation)
        } finally {
            synchronized(messageSendBudget) {
                messagesAwaitingWrite--
                payloadBytesAwaitingWrite -= payload.size
            }
        }
    }

    suspend fun send(dst: String, channel: String, payload: ByteArray) {
        sendMessage(RouteHeader(src = identity.peerId, dst = dst, ch = channel), payload)
    }

    /** Reliable multicast send. Transmits ONE frame over the link; PC Hub fans out zero-copy. */
    suspend fun send(dsts: Collection<String>, channel: String, payload: ByteArray) {
        val route = buildMulticastRoute(dsts, channel)
            ?: throw ConnektException(ErrorCode.INVALID_REQUEST, "Destination list is empty")
        sendMessage(route, payload)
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
        timeoutMs: Long = config.requestTimeoutMs,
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

    private fun allowsLocked(kind: TransportKind): Boolean {
        if (!config.allowsTransportKind(kind)) return false
        val agreed = agreedPolicy.value ?: return true
        return kind.policyFamily in agreed.allow
    }

    // Prefer only among accepted paths. Trust checks still use physical transport priority.
    private val transportOrder = compareBy<TransportKind> { kind ->
        kind.preferenceRank(agreedPolicy.value?.prefer.orEmpty())
    }.thenByDescending { it.priority }

    private fun selectActiveConnection(): FrameConnection? =
        activeConnections.values.minWithOrNull(compareBy(transportOrder) { it.transport })

    val connection: ConnectionInfo
        get() = synchronized(sessionLock) {
            val links = activeConnections.values.sortedWith(compareBy(transportOrder) { it.transport })
            val active = links.firstOrNull()?.transport?.wireName
            val policy = agreedPolicy.value ?: config.wireConnectionPolicy
            val permissionNeeded = config.enableLan && (policy == null || "lan" in policy.allow) && !localNetworkAllowed()
            val blocked = if (policy == null) mutableListOf() else (listOf("usb", "lan") - policy.allow.toSet()).toMutableList()
            if (permissionNeeded) blocked.add("lan")
            val paths = if (multipathMode) {
                linkProfiler.pathInfos(policy?.prefer.orEmpty()).ifEmpty {
                    links.map { PathInfo(transport = it.transport.wireName, group = physicalGroup(it), healthy = true) }
                }
            } else {
                links.map { PathInfo(transport = it.transport.wireName, group = physicalGroup(it), healthy = true) }
            }
            ConnectionInfo(
                status = when {
                    active != null -> ConnectionInfo.STATUS_CONNECTED
                    inGraceWindow -> ConnectionInfo.STATUS_RECOVERING
                    else -> ConnectionInfo.STATUS_DISCONNECTED
                },
                active = active,
                standby = links.drop(1).map { it.transport.wireName },
                blocked = blocked,
                reason = if (permissionNeeded) "LOCAL_NETWORK_PERMISSION_REQUIRED" else connectionReason,
                paths = paths,
            )
        }

    private fun policyRejection(kind: TransportKind, ack: HelloAckHeader): String? {
        ack.connectionError?.let { return it }
        val agreed = ack.connection
        val requested = config.wireConnectionPolicy
        if (hasConnectedOnce && agreed != agreedPolicy.value) return "POLICY_MISMATCH"
        if (requested == null && agreed == null) return null
        if (agreed == null || ProtocolConstants.CAP_CONNECTION_POLICY !in ack.caps ||
            !ack.supportsReliableFailover || ack.hubId.isBlank()) return "POLICY_MISMATCH"
        if (requested != null && !requested.allow.containsAll(agreed.allow)) return "POLICY_MISMATCH"
        if (kind.policyFamily !in agreed.allow) return "TRANSPORT_NOT_ALLOWED"
        if (kind.policyFamily == "usb" && !ack.wiredUsb) return "USB_NOT_VERIFIED"
        return null
    }

    private fun refreshConnectionState() {
        val kinds = activeConnections.keys.map { it.kind }.distinct().sortedWith(transportOrder)
        _connectionState.value = if (kinds.isEmpty()) {
            if (running.get()) ConnectionState.Connecting else ConnectionState.Disconnected
        } else {
            ConnectionState.Connected(kinds.first(), kinds)
        }
    }

    internal fun onConnectionEstablished(
        transportKind: TransportKind,
        conn: FrameConnection,
        ack: HelloAckHeader,
        handshakeSessionId: String = currentSessionId,
        handshakeGeneration: Long = sessionGeneration,
        startedAfterConnect: Boolean = hasConnectedOnce,
        transport: TransportClient? = null,
        loopJob: Job? = null,
        slot: LinkSlot = LinkSlot(transportKind),
    ): Boolean {
        if (ack.appId != appId || ack.acceptedPeerId != identity.peerId) {
            config.advanced.logger.warn(tag, "Hub rejected: appId or accepted peer does not match this client")
            runCatching { conn.close() }
            return false
        }
        var detachedOps: DetachedOperations? = null
        var detachReason = "Hub session expired; reconnected with fresh session"
        val staleConnectionsToClose = ArrayList<FrameConnection>()
        synchronized(sessionLock) {
            val transportStillRegistered = transport == null || transports[slot] === transport
            val jobStillCurrent = loopJob == null || transportJobs[slot] === loopJob
            // A fresh Hub session can reuse the client's session ID while invalidating older HELLOs.
            if (!running.get() || !transportStillRegistered || !jobStillCurrent ||
                handshakeSessionId != currentSessionId || handshakeGeneration != sessionGeneration
            ) {
                staleConnectionsToClose.add(conn)
            } else {
                val prevActiveConn = selectActiveConnection()
                val ackHubId = ack.hubId.trim().ifEmpty { null }
                val hubIdMismatch = currentHubId != null && ackHubId != null && ackHubId != currentHubId
                val isLowerPriorityThanActive = activeConnections.keys.any { it.kind.priority > transportKind.priority }

                // A2: While a higher-priority link (e.g. healthy USB ADB) is active, reject any
                // lower-priority standby link (e.g. LAN) whose HELLO_ACK belongs to a different Hub
                // (`hubIdMismatch`), failed to resume the active reliable session (`!ack.resumed`),
                // or advertises mismatched reliability capabilities. Never displace healthy USB.
                val rejectUnrelatedStandby = isLowerPriorityThanActive && (
                    hubIdMismatch ||
                        (reliableMode && (!ack.supportsReliableFailover || !ack.resumed || multipathMode != ack.supportsMultipath)) ||
                        (!reliableMode && ack.supportsReliableFailover)
                    )
                // Only the original Hub can resume a session, including during the reconnect window.
                val invalidResume = ack.resumed && currentHubId != null && ackHubId != currentHubId
                // While the other LAN slot is in use, even a returning default path is
                // a candidate for this session. A failed resume cannot replace the survivor.
                val joiningLan = slot.secondary || (slot == primaryLan && isSecondaryLanConnected())
                val parallelAck = ack.supportsReliableFailover && ProtocolConstants.CAP_PARALLEL_LINKS in ack.caps
                val invalidJoin = joiningLan && (!parallelLinks || !parallelAck || !ack.resumed ||
                    currentHubId == null || ackHubId != currentHubId)
                val rejection = policyRejection(transportKind, ack)
                if (rejection != null) {
                    connectionReason = rejection
                    config.advanced.logger.warn(tag, "Connection rejected: $rejection")
                    staleConnectionsToClose.add(conn)
                } else if (rejectUnrelatedStandby || invalidResume || invalidJoin) {
                    config.advanced.logger.info(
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
                            multipathState.reset()
                            stopAllLinkWritersLocked()
                            immediateAckNeeded.set(false)
                            advanceGenerationLocked()
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections = emptyMap()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            currentHubId = ackHubId
                        } else if (currentHubId == null && ackHubId != null) {
                            currentHubId = ackHubId
                        }
                        if ((prevActiveConn == null && !wasInGrace) || isFreshReset) {
                            multipathMode = ack.supportsMultipath
                        }
                        if (!ack.resumed) {
                            observedInitialSessionStart = true
                        }
                        reliableMode = true
                        hasConnectedOnce = true
                    } else {
                        if (isReliableToLegacyDowngrade) {
                            reliableSession.reset()
                            multipathState.reset()
                            stopAllLinkWritersLocked()
                            immediateAckNeeded.set(false)
                            advanceGenerationLocked()
                            currentSessionId = newSessionId()
                            hasConnectedOnce = false
                            observedInitialSessionStart = false
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections = emptyMap()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            detachReason = "Reconnected to Hub without reliable failover"
                            currentHubId = ackHubId
                        } else if (hubIdMismatch) {
                            stopAllLinkWritersLocked()
                            advanceGenerationLocked()
                            staleConnectionsToClose.addAll(activeConnections.values)
                            activeConnections = emptyMap()
                            detachedOps = detachAllPendingAndQueuedLocked()
                            detachReason = "Connected to a different Hub"
                            currentHubId = ackHubId
                        } else if (currentHubId == null && ackHubId != null) {
                            currentHubId = ackHubId
                        }
                        reliableMode = false
                        multipathMode = false
                    }

                    if ((prevActiveConn == null && !wasInGrace) || isFreshReset) parallelLinks = parallelAck
                    agreedPolicy.value = ack.connection
                    val old = activeConnections[slot]
                    activeConnections = activeConnections + (slot to conn)
                    if (old != null && old !== conn) {
                        stopLinkWriterLocked(old)
                        if (multipathMode) {
                            multipathState.prepareReplaysForEvictedLink(old)
                        }
                        staleConnectionsToClose.add(old)
                    }
                    if (multipathMode) {
                        startLinkWriterLocked(conn)
                    }
                    val newActiveConn = selectActiveConnection()
                    connectionReason = when {
                        wasInGrace && !isFreshReset -> "resumed"
                        prevActiveConn == null || isFreshReset -> "connected"
                        newActiveConn === prevActiveConn -> connectionReason
                        old === prevActiveConn -> "replaced"
                        else -> "preferred_available"
                    }
                    refreshConnectionState()

                    if (reliableMode) {
                        if (multipathMode) {
                            if (ack.resumed && !isFreshReset) {
                                if (wasInGrace) {
                                    multipathState.prepareAllReplays(ack.lastRxSeq, ack.streamRxSeqs)
                                    multipathState.queueAllImmediateAcks()
                                } else {
                                    multipathState.onAck(0, ack.lastRxSeq)
                                    for ((sid, seq) in ack.streamRxSeqs) {
                                        multipathState.onAck(sid, seq)
                                    }
                                }
                                for (sid in ack.streamRxSeqs.keys) {
                                    outboundStreams[sid]?.fileAcks?.value = multipathState.streamAckedSeq(sid)
                                }
                            }
                            if (multipathState.unackedCount() > 0) {
                                watchdogWake?.trySend(Unit)
                            }
                        } else {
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
                    }
                    // Always wake the outbound writer (including reliable->legacy transitions out of
                    // the grace window where `reliableMode` just became `false`).
                    wakeWriter()
                }
            }
        }
        val rejected = staleConnectionsToClose.any { it === conn }
        if (!rejected) {
            emitConnectionChanged(connection)
        }
        for (stale in staleConnectionsToClose) {
            runCatching { stale.close() }
        }
        detachedOps?.let { failDetachedOperations(it, detachReason) }
        return !rejected
    }

    private fun onConnectionLost(conn: FrameConnection, reason: String, stalled: Boolean = false) {
        var detachedNow: DetachedOperations? = null
        var wasActiveEntry = false
        var connSnap: ConnectionInfo? = null
        synchronized(sessionLock) {
            // A concurrent detach or ACK can invalidate the watchdog's observation.
            if (stalled && !multipathMode && (activeConnections.size < 2 || selectActiveConnection() !== conn ||
                    (reliableSession.stallDurationMs() ?: return) < config.advanced.ackStallTimeoutMs)) return
            if (stalled && multipathMode &&
                conn !in multipathState.stalledLinks(multipathStallTimeout(activeConnections.size), activeConnections.values)) return
            val slot = activeConnections.entries.firstOrNull { it.value === conn }?.key
            if (slot == null) {
                // Delayed cleanup for a replaced connection must never remove the active one.
                return@synchronized
            }
            wasActiveEntry = true
            val wasActive = selectActiveConnection() === conn
            activeConnections = activeConnections - slot
            stopLinkWriterLocked(conn)
            if (wasActive) {
                connectionReason = if (activeConnections.isEmpty()) "all_links_lost" else "active_lost"
            }

            if (reliableMode) {
                if (activeConnections.isNotEmpty()) {
                    if (multipathMode) {
                        val replayed = multipathState.prepareReplaysForEvictedLink(conn)
                        if (replayed > 0 || wasActive) {
                            config.advanced.logger.info(
                                tag,
                                "Multipath transport ${conn.transport.wireName} lost ($reason); replaying $replayed frame(s) on surviving link(s)",
                            )
                        }
                        // Always re-send cumulative ACKs for every open domain on surviving link(s)
                        // so any ACK that was in flight on the lost link recovers immediately.
                        multipathState.queueAllImmediateAcks()
                        wakeWriter()
                    } else if (wasActive) {
                        config.advanced.logger.info(
                            tag,
                            "Transport ${conn.transport.wireName} lost ($reason); migrating seamlessly to remaining transport",
                        )
                        reliableSession.prepareReplay(reliableSession.ackedSeq())
                        immediateAckNeeded.set(true)
                        wakeWriter()
                    }
                } else if (running.get() && config.advanced.sessionResumeTimeoutMs > 0L) {
                    config.advanced.logger.info(
                        tag,
                        "Last transport ${conn.transport.wireName} lost ($reason); holding session for ${config.advanced.sessionResumeTimeoutMs}ms grace window",
                    )
                    inGraceWindow = true
                    if (multipathMode) {
                        multipathState.prepareReplaysForEvictedLink(conn)
                    } else {
                        reliableSession.prepareReplay(reliableSession.ackedSeq())
                    }
                    graceJob?.cancel()
                    val timeoutMs = config.advanced.sessionResumeTimeoutMs
                    graceJob = scope?.launch {
                        delay(timeoutMs)
                        var expiredDetached: DetachedOperations? = null
                        var expiredSnap: ConnectionInfo? = null
                        synchronized(sessionLock) {
                            if (inGraceWindow && activeConnections.isEmpty()) {
                                inGraceWindow = false
                                graceJob = null
                                reliableSession.reset()
                                multipathState.reset()
                                stopAllLinkWritersLocked()
                                multipathMode = false
                                currentSessionId = newSessionId()
                                currentHubId = null
                                advanceGenerationLocked()
                                hasConnectedOnce = false
                                observedInitialSessionStart = false
                                immediateAckNeeded.set(false)
                                connectionReason = "session_expired"
                                expiredDetached = detachAllPendingAndQueuedLocked()
                                expiredSnap = connection
                            }
                        }
                        if (expiredDetached != null) {
                            _peers.value = emptyList()
                            failDetachedOperations(expiredDetached!!, "Session resume grace window expired")
                            expiredSnap?.let { emitConnectionChanged(it) }
                            wakeWriter()
                        }
                    }
                    wakeWriter()
                } else {
                    inGraceWindow = false
                    graceJob?.cancel()
                    graceJob = null
                    reliableSession.reset()
                    multipathState.reset()
                    stopAllLinkWritersLocked()
                    multipathMode = false
                    currentSessionId = newSessionId()
                    currentHubId = null
                    advanceGenerationLocked()
                    hasConnectedOnce = false
                    observedInitialSessionStart = false
                    immediateAckNeeded.set(false)
                    detachedNow = detachAllPendingAndQueuedLocked()
                }
            } else if (activeConnections.isEmpty()) {
                currentHubId = null
                advanceGenerationLocked()
                detachedNow = detachAllPendingAndQueuedLocked()
            }
            // StateFlow observers may send inline as soon as they see the disconnect.
            refreshConnectionState()
            connSnap = connection
        }
        runCatching { conn.close() }
        if (!wasActiveEntry) return
        connSnap?.let { emitConnectionChanged(it) }
        if (detachedNow != null) {
            _peers.value = emptyList()
            failDetachedOperations(detachedNow!!, "Disconnected from PC Hub")
            wakeWriter()
        }
    }

    private suspend fun runTransportLoop(slot: LinkSlot, transport: FrameTransportClient) {
        val family = slot.kind.policyFamily
        val wirePolicy = config.wireConnectionPolicy
        if (wirePolicy != null && family !in wirePolicy.allow) return
        val loopJob = currentCoroutineContext()[Job]
        var backoffMs = 500L
        while (running.get() && transports[slot] === transport && transportJobs[slot] === loopJob) {
            // Sleep without polling while the Hub excludes this path from the current session.
            agreedPolicy.first { it == null || family in it.allow }
            if (!synchronized(sessionLock) { running.get() && transportJobs[slot] === loopJob && allowsLocked(slot.kind) }) continue
            var conn: FrameConnection? = null
            var pingJob: Job? = null
            var accessoryTimeoutJob: Job? = null
            var accepted = false
            try {
                if (slot.kind == TransportKind.LAN && !localNetworkAllowed()) {
                    throw java.io.IOException("LOCAL_NETWORK_PERMISSION_REQUIRED")
                }
                conn = transport.connect()
                if (!running.get() || transports[slot] !== transport || transportJobs[slot] !== loopJob) {
                    runCatching { conn.close() }
                    break
                }
                val pairingRevision = pairings?.revision() ?: 0L
                val handshake = performHandshake(conn, slot, transport)

                accepted = onConnectionEstablished(
                    transportKind = transport.kind,
                    conn = conn,
                    handshakeSessionId = handshake.sessionId,
                    handshakeGeneration = handshake.generation,
                    startedAfterConnect = handshake.startedAfterConnect,
                    ack = handshake.ack,
                    transport = transport,
                    loopJob = loopJob,
                    slot = slot,
                )
                if (accepted) {
                    backoffMs = 500L
                    val ack = handshake.ack
                    config.advanced.logger.info(
                        tag,
                        "Connected via ${transport.kind.wireName} as ${ack.acceptedPeerId} (reliable=${ack.supportsReliableFailover}, resumed=${ack.resumed})",
                    )

                    // Handle PC-advertised LAN URLs received during handshake (e.g. over USB ADB).
                    val wiredPair = ack.pairing?.takeIf { conn.builtInUsb && ack.wiredUsb && config.enableLan &&
                        PairingMethod.USB in config.pairingMethods &&
                        (ack.connection == null || "lan" in ack.connection.allow) }
                    val paired = wiredPair?.let {
                        runCatching {
                            val saved = if (config.advanced.rememberLastLanUrl) it else HubPairing(it.id, it.pin, it.token, emptyList())
                            val changed = pairings?.remember(saved, pairingRevision) == true
                            val hintsChanged = lanEndpointStore?.remember(it.urls) == true
                            changed || hintsChanged
                        }.getOrElse {
                            config.advanced.logger.warn(tag, "Cannot save pairing. USB is still connected.")
                            false
                        }
                    } == true
                    val hintedUpdated = if (!slot.secondary && ack.lanUrls.isNotEmpty()) {
                        lanEndpointStore?.remember(ack.lanUrls) == true
                    } else {
                        false
                    }
                    // A TCP/WebSocket connection alone does not identify the product.
                    if (!slot.secondary && conn is PairedFrameConnection) conn.url?.let { lanEndpointStore?.promote(it) }
                    if (transport.kind.policyFamily == "usb" && config.enableLan && !explicitLanActive) {
                        ensureAutoLanRunning(restartIfIdle = paired || hintedUpdated || ack.lanUrls.isNotEmpty())
                    }

                    val activeConn = conn
                    pingJob = scope?.launch {
                        while (isActive) {
                            val interval = if (multipathMode && activeConnections.size >= 2) {
                                minOf(ack.heartbeatIntervalMs, 2_000L).coerceAtLeast(1_000L)
                            } else {
                                ack.heartbeatIntervalMs.coerceAtLeast(2_000L)
                            }
                            delay(interval)
                            try {
                                val pingPayload = if (multipathMode) encodePingProbe(pingOriginNanos) else ByteArray(0)
                                val ping = Frame(FrameType.PING, payload = pingPayload)
                                val writer = synchronized(sessionLock) {
                                    if (multipathMode && isRegistered(activeConn)) linkWriters[activeConn] else null
                                }
                                if (writer != null) {
                                    writer.ctrlQueue.trySend(ping)
                                } else if (highQueue?.trySend(QueuedFrame(ping, explicitConn = activeConn))?.isSuccess != true) {
                                    activeConn.writeFrame(ping)
                                }
                            } catch (_: Exception) {
                                break
                            }
                        }
                    }

                    // Accessory descriptors have no socket read timeout. Monitor only a pending
                    // read, so time spent delivering a frame is never mistaken for a silent host.
                    val readTimeout = config.advanced.readTimeoutMs.toLong()
                    val accessoryReadSince = if (slot.kind == TransportKind.AOA && activeConn.builtInUsb && readTimeout > 0) {
                        AtomicLong(0L).also { since ->
                            accessoryTimeoutJob = scope?.launch {
                                while (isActive) {
                                    delay(readTimeout)
                                    val startedAt = since.get()
                                    if (startedAt != 0L && monotonicMs() - startedAt >= readTimeout &&
                                        since.compareAndSet(startedAt, 0L)) {
                                        onConnectionLost(activeConn, "USB accessory read timed out")
                                        break
                                    }
                                }
                            }
                        }
                    } else null

                    // Blocking read loop on Dispatchers.IO.
                    while (running.get() && transports[slot] === transport && transportJobs[slot] === loopJob) {
                        accessoryReadSince?.set(monotonicMs())
                        val frame = try { activeConn.readFrame() } finally { accessoryReadSince?.set(0L) }
                        if (frame == null) break
                        handleFrame(activeConn, frame)
                    }
                }
            } catch (e: Exception) {
                if (running.get()) {
                    config.advanced.logger.debug(
                        tag,
                        "Transport ${transport.kind.wireName} disconnected: ${e.message}",
                    )
                }
            } finally {
                accessoryTimeoutJob?.cancel()
                pingJob?.cancel()
                // A former Hub address can be reused by another product. Move past it on retry.
                if (!slot.secondary && !accepted && loopJob?.isActive == true) {
                    conn?.url?.let { url ->
                        lanEndpointStore?.forget(url)
                        if (conn is PairedFrameConnection) runCatching { pairings?.discardAddress(conn.pairing, url) }
                    }
                }
                if (conn != null) {
                    onConnectionLost(conn, "read loop exited")
                }
            }

            if (running.get() && transports[slot] === transport && transportJobs[slot] === loopJob) {
                delay(backoffMs)
                backoffMs = (backoffMs * 2).coerceAtMost(config.advanced.maxReconnectDelayMs)
            }
        }
    }

    private suspend fun performHandshake(
        conn: FrameConnection, slot: LinkSlot, transport: FrameTransportClient,
    ): HandshakeResult {
        val generation: Long
        val joinHubId: String?
        val streamRxSeqs: Map<Int, Long>
        val (sessionId, lastRxSeq, startedAfterConnect) = synchronized(sessionLock) {
            check(transports[slot] === transport && conn.transport == slot.kind && allowsLocked(slot.kind))
            if (slot == primaryLan && secondaryEndpoint != null) {
                check(conn.url?.let(::lanEndpoint) != secondaryEndpoint) { "LAN endpoint already registered" }
            }
            joinHubId = if (slot.secondary) {
                check(parallelLinks && reliableMode)
                checkNotNull(currentHubId)
            } else null
            generation = sessionGeneration
            val startedAfter = hasConnectedOnce
            val rx = if (reliableMode && hasConnectedOnce) {
                if (multipathMode) multipathState.lane0RxSeq() else reliableSession.lastContiguousSeq()
            } else {
                0L
            }
            streamRxSeqs = if (multipathMode && hasConnectedOnce) {
                multipathState.streamRxSeqs()
            } else {
                emptyMap()
            }
            Triple(currentSessionId, rx, startedAfter)
        }
        val signer = if (conn.builtInUsb) {
            runCatching { pairings?.signerForUsb(config.enableLan && PairingMethod.USB in config.pairingMethods) }.getOrNull()
        } else {
            null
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
            caps = buildList {
                add(ProtocolConstants.CAP_RELIABLE_FAILOVER)
                add(ProtocolConstants.CAP_PARALLEL_LINKS)
                add(ProtocolConstants.CAP_CONNECTION_POLICY)
                add(ProtocolConstants.CAP_MULTIPATH_V1)
                add(ProtocolConstants.CAP_PEER_LIST_PAYLOAD_V1)
                if (signer != null || conn is PairedFrameConnection) {
                    add("usb_pairing_v1")
                }
            },
            pairingToken = (conn as? PairedFrameConnection)?.pairing?.token,
            pairingPublicKey = signer?.publicKey,
            // Existing app installations can prove identity while explicitly refusing a new LAN grant.
            connection = config.wireConnectionPolicy ?: if (signer != null && !config.enableLan) ConnectionPolicy(listOf("usb")) else null,
            lastRxSeq = lastRxSeq,
            streamRxSeqs = streamRxSeqs,
            joinHubId = joinHubId,
        )
        val helloFrame = Frame.withJsonHeader(FrameType.HELLO, hello.toJsonString())
        // The transport loop already runs on Dispatchers.IO. Cancellation alone cannot
        // interrupt a blocking socket read, so close the link as soon as the deadline fires.
        val ack = withTimeout(config.advanced.handshakeTimeoutMs) {
            suspendCancellableCoroutine<HelloAckHeader> { continuation ->
                continuation.invokeOnCancellation { runCatching { conn.close() } }
                continuation.resumeWith(runCatching {
                    conn.writeFrame(helloFrame)
                    var ackFrame = conn.readFrame()
                        ?: throw ConnektException(ErrorCode.INTERNAL_ERROR, "EOF before HELLO_ACK")
                    var signedHub: String? = null
                    if (signer != null && ackFrame.type == FrameType.PING) {
                        val challenge = org.json.JSONObject(ackFrame.headerAsString())
                        signedHub = challenge.getString("pairing_hub_id")
                        val signature = signer.sign(signedHub, challenge.getString("pairing_challenge"))
                        val reply = org.json.JSONObject().put("pairing_signature", signature)
                        conn.writeFrame(Frame.withJsonHeader(FrameType.PONG, reply.toString()))
                        ackFrame = conn.readFrame() ?: throw java.io.IOException("EOF before USB pairing result")
                    }
                    if (ackFrame.type != FrameType.HELLO_ACK) {
                        throw ConnektException(
                            ErrorCode.INTERNAL_ERROR,
                            "Expected HELLO_ACK, got ${ackFrame.type}",
                        )
                    }
                    val result = HelloAckHeader.fromJsonString(ackFrame.headerAsString())
                    val grant = result.pairing
                    if (grant != null && (grant.id != signedHub || grant.pin != signedHub)) {
                        throw java.io.IOException("Unexpected Hub pairing grant")
                    }
                    result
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
                    if (!isRegistered(conn)) return
                    if (multipathMode) {
                        val now = System.nanoTime()
                        val res = multipathState.onAck(frame.streamId, ackSeq, now)
                        for ((linkConn, bytes) in res.ackedBytesByLink) {
                            linkProfiler.recordTxAcked(linkConn, bytes, now)
                        }
                        for ((linkConn, rttMs) in res.rttSamplesByLink) {
                            linkProfiler.recordRttMs(linkConn, rttMs, now)
                        }
                        res.finishedStreamId?.let { linkProfiler.removeStream(it) }
                        if (res.freed > 0) {
                            outboundStreams[frame.streamId]?.fileAcks?.value = ackSeq
                            wakeWriter()
                        }
                    } else {
                        if (reliableSession.onAck(ackSeq) > 0) wakeWriter()
                    }
                }
                return
            }
            FrameType.PING -> {
                val pong = frame.copy(type = FrameType.PONG)
                val writer = synchronized(sessionLock) {
                    if (multipathMode && isRegistered(conn)) linkWriters[conn] else null
                }
                if (writer != null) {
                    writer.ctrlQueue.trySend(pong)
                } else if (highQueue?.trySend(QueuedFrame(pong, explicitConn = conn))?.isSuccess != true) {
                    runCatching { conn.writeFrame(pong) }
                }
                return
            }
            FrameType.PONG -> {
                if (multipathMode) {
                    decodePongRttMs(pingOriginNanos, frame.payload)?.let { rttMs ->
                        linkProfiler.recordRttMs(conn, rttMs)
                    }
                }
                return
            }
            FrameType.PEER_LIST -> {
                runCatching {
                    val peers = PeerListCodec.parsePeers(frame)
                    synchronized(sessionLock) {
                        if (isRegistered(conn)) _peers.value = peers
                    }
                }.onFailure {
                    config.advanced.logger.warn(tag, "Failed to parse PEER_LIST: ${it.message}", it)
                }
                return
            }
            else -> Unit
        }

        if (frame.type == FrameType.STREAM_CHUNK) frame.receivedGroup = physicalGroup(conn)
        var waitForDelivery: Job? = null
        suspend fun deliver(frameToDeliver: Frame, generation: Long?) {
            if (frameToDeliver.type == FrameType.DATA) {
                enqueueInboundMessage(frameToDeliver, generation ?: sessionGeneration)?.let { waitForDelivery = it }
            } else {
                dispatchBusinessFrame(conn, frameToDeliver, generation)
            }
        }
        if (reliableMode && frame.hasSeq) {
            inboundDispatchMutex.withLock {
                val generation: Long
                val ready: List<Frame>
                if (multipathMode) {
                    val res = synchronized(sessionLock) {
                        if (!isRegistered(conn)) return
                        generation = sessionGeneration
                        multipathState.onInboundFrame(frame, conn)
                    }
                    if (res.deliveredBytes > 0L) {
                        linkProfiler.recordRxDelivered(conn, res.deliveredBytes)
                    }
                    if (res.hasImmediateAck || res.hasPendingPeriodicAck) {
                        wakeWriter()
                    }
                    ready = res.ready
                } else {
                    val (orderedReady, shouldAck) = synchronized(sessionLock) {
                        if (!isRegistered(conn)) return
                        generation = sessionGeneration
                        reliableSession.onInboundFrame(frame)
                    }
                    if (shouldAck) {
                        immediateAckNeeded.set(true)
                        wakeWriter()
                    } else if (reliableSession.hasPendingAck()) {
                        wakeWriter()
                    }
                    ready = orderedReady
                }
                for (ordered in ready) {
                    if (generation != sessionGeneration) break
                    deliver(ordered, generation)
                }
            }
        } else {
            val generation = synchronized(sessionLock) {
                if (!isRegistered(conn)) return
                sessionGeneration.takeIf { reliableMode }
            }
            deliver(frame, generation)
        }
        // A flooded reader waits outside the shared ordering lock. Another path can
        // still deliver ACKs, replies and stream frames while application code is slow.
        waitForDelivery?.join()
    }

    private val messageDeliveryLock = Any()
    private var deliveryTail: Job? = null
    private var deliveryGeneration = -1L
    private var pendingDeliveries = 0
    private var pendingDeliveryBytes = 0L

    private fun enqueueInboundMessage(frame: Frame, generation: Long): Job? {
        val activeScope = scope ?: return null
        val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }.getOrNull() ?: return null
        if (globalMessageListeners.isEmpty() && messageListeners[route.ch].isNullOrEmpty()) return null
        synchronized(messageDeliveryLock) {
            val previous = if (deliveryGeneration == generation) deliveryTail else null
            val job = activeScope.launch(start = CoroutineStart.LAZY) {
                previous?.join()
                if (!running.get() || sessionGeneration != generation) return@launch
                val msg = IncomingMessage(route.src, route.dst.ifEmpty { identity.peerId }, route.ch, Payload(frame.payload))
                globalMessageListeners.forEach { listener -> runCatching { listener(msg) } }
                messageListeners[route.ch]?.forEach { listener -> runCatching { listener(msg) } }
            }
            deliveryGeneration = generation
            deliveryTail = job
            pendingDeliveries++
            val bytes = frameAccountedBytes(frame)
            pendingDeliveryBytes += bytes
            val slow = pendingDeliveries >= HIGH_QUEUE_CAPACITY || pendingDeliveryBytes >= ProtocolConstants.DEFAULT_MAX_PAYLOAD_LEN
            job.invokeOnCompletion {
                synchronized(messageDeliveryLock) {
                    pendingDeliveries--
                    pendingDeliveryBytes -= bytes
                    if (deliveryTail === job) deliveryTail = null
                }
            }
            job.start()
            return job.takeIf { slow }
        }
    }

    private suspend fun dispatchBusinessFrame(conn: FrameConnection, frame: Frame, generation: Long?) {
        when (frame.type) {
            FrameType.REQ -> {
                if (multipathMode && frame.reqId != 0 && !multipathState.reqDedup.checkAndRecord(frame.reqId)) {
                    return
                }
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
                val sid = frame.streamId
                // Replying to an invalid open could cancel our own writer with the same ID.
                if (sid == 0 || (sid and 1) != 0) return
                val route = runCatching { RouteHeader.fromJsonString(frame.headerAsString()) }
                    .getOrNull() ?: return
                val handler = streamHandlers[route.ch]
                val streamGeneration = synchronized(sessionLock) {
                    if (generation == null && !isRegistered(conn)) return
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
                if (!inbound.tryEnqueueChunk(frame.payload, frame.receivedGroup)) {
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

                // The client opens odd IDs and the Hub opens even IDs.
                if ((sid and 1) == 1) {
                    val outbound = outboundStreams[sid] ?: return
                    outbound.onRemoteTerminated(errCode, errMsg)
                    outboundStreams.remove(sid, outbound)
                } else {
                    inboundStreams.remove(sid)?.fail(ConnektException(errCode, errMsg))
                }
            }
            else -> Unit
        }
    }

    private suspend fun sendResponse(response: Frame, source: FrameConnection, generation: Long?) {
        // Legacy requests stay on their original connection. Reliable requests can follow
        // a USB/LAN switch, but the writer must still check their original generation.
        val pinned = source.takeIf { generation == null }
        if (pinned != null && !isRegistered(pinned)) return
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
        internal const val MULTIPATH_WORKER_STREAM_CAP = 64
    }
}
