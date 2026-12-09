package dev.mobra.connekt.internal

import android.net.Uri
import android.provider.OpenableColumns
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.FileReceipt
import dev.mobra.connekt.FileResult
import dev.mobra.connekt.IncomingFile
import dev.mobra.connekt.OutboundStream
import dev.mobra.connekt.PathTransferStats
import dev.mobra.connekt.Subscription
import dev.mobra.connekt.Target
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.supervisorScope
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import java.io.Closeable
import java.io.File
import java.io.FileInputStream
import java.io.InputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong

internal const val FILE_CHANNEL_PREFIX = "__connekt.file.v1/"
internal const val FILE_WINDOW = 4 * DEFAULT_STREAM_CHUNK_SIZE

internal fun MessageDigest.sha256Hex(): String {
    val digits = "0123456789abcdef"
    return buildString(64) {
        for (byte in digest()) {
            append(digits[(byte.toInt() ushr 4) and 15])
            append(digits[byte.toInt() and 15])
        }
    }
}

private val windowsDeviceName = Regex("con|prn|aux|nul|com[1-9]|lpt[1-9]", RegexOption.IGNORE_CASE)

// Match Unicode White_Space, including NEXT LINE, on all supported Android versions.
private fun Char.isFileWhitespace() = this in '\t'..'\r' || this == '\u0085' || Character.isSpaceChar(this)

// Never let UTF-8 replacement characters silently change a file identity on the wire.
private fun String.fitsFileField(maxBytes: Int): Boolean = length <= maxBytes && !all { it.isFileWhitespace() } && try {
    encodeToByteArray(throwOnInvalidSequence = true).size <= maxBytes
} catch (_: CharacterCodingException) {
    false
}

internal fun validFileName(value: String): Boolean =
    value.fitsFileField(255) && !value.endsWith('.') && !value.endsWith(' ') &&
        value.none { it == '/' || it == '\\' || it == ':' || it.isISOControl() } &&
        !windowsDeviceName.matches(value.substringBefore('.'))

internal fun validFileId(value: String): Boolean = value.fitsFileField(256)

// Android's JSONObject coerces strings and fractional numbers in getLong.
internal fun JSONObject.fileBytes(field: String): Long {
    val number = get(field)
    require(number is Int || number is Long)
    return (number as Number).toLong().also { require(it in 0..9_007_199_254_740_991L) }
}

// Each connection owns one scheduler across channels. A blocked peer does not consume
// another peer's slot. A cancelled waiter releases its place even while awaiting admission.
internal class FileQueue {
    private class Ticket(val peer: String, val ready: CompletableDeferred<Unit> = CompletableDeferred())
    private val waiting = mutableListOf<Ticket>()
    private val active = mutableSetOf<Ticket>()

    suspend fun <T> run(peer: String, action: suspend () -> T): T {
        val ticket = Ticket(peer)
        synchronized(this) {
            if (waiting.size >= 64) throw ConnektException(ErrorCode.QUEUE_FULL, "File queue is full")
            waiting.add(ticket)
            admit()
        }
        try {
            ticket.ready.await()
            currentCoroutineContext().ensureActive()
            return action()
        } finally {
            synchronized(this) {
                waiting.remove(ticket)
                active.remove(ticket)
                admit()
            }
        }
    }

    private fun admit() {
        while (active.size < 4) {
            val next = waiting.firstOrNull { t -> active.none { it.peer == t.peer } } ?: return
            waiting.remove(next)
            active.add(next)
            next.ready.complete(Unit)
        }
    }
}

private class PeerCancelled : CancellationException("File transfer cancelled for this peer")

// Progress events may outlive the transfer. Drop the job reference at confirmation,
// and serialize the cutoff against UI cancellation on another thread.
private class PeerCancellation(private var job: Job?) {
    @Synchronized fun cancel() {
        job?.cancel(PeerCancelled())
        job = null
    }

    @Synchronized fun detach() {
        job = null
    }
}

internal fun OutboundStream.abortFileWorker(error: Throwable) {
    val code = when ((error as? ConnektException)?.code) {
        ErrorCode.TIMEOUT, ErrorCode.PEER_OFFLINE, ErrorCode.STREAM_CANCELLED -> ErrorCode.STREAM_CANCELLED
        else -> ErrorCode.HANDLER_ERROR
    }
    abortWithCode(code, "Multipath worker failed")
}

internal class FileTransfers(private val session: SessionManager) {
    private val queue = FileQueue()
    private val receiver = FileReceiver(session)
    private val subscriptions = mutableSetOf<String>()

    @Synchronized
    fun subscribe(channel: String, handler: suspend (IncomingFile) -> Unit): Subscription {
        require(channel.isNotBlank())
        val wire = FILE_CHANNEL_PREFIX + channel
        check(subscriptions.add(wire)) { "A file receiver already exists for this channel" }
        val requests = session.onRequest(wire) { receiver.request(it, handler) }
        val streams = session.onStream(wire) { receiver.stream(it) }
        var closed = false
        return Subscription {
            synchronized(this) {
                if (!closed) {
                    closed = true
                    requests.cancel()
                    streams.cancel()
                    subscriptions.remove(wire)
                    receiver.unsubscribe(wire)
                }
            }
        }
    }

    suspend fun sendMany(
        channel: String, to: Collection<String>?, source: Any, id: String?, name: String?, mime: String?,
        timeoutMs: Long, onProgress: ((FileProgress) -> Unit)?, meta: Map<String, String> = emptyMap(),
        maxBytesPerSec: Long? = null,
    ): List<FileResult> = supervisorScope {
        val peers = to?.distinct() ?: (listOf(Target.PC) + session.peers.value
            .filter { it.peerId != session.identity.peerId && it.transports.isNotEmpty() }
            .map { it.peerId }).distinct()
        require(peers.isNotEmpty() && peers.none { it.isBlank() || it == Target.ALL || it == session.identity.peerId })
        require(channel.isNotBlank() && timeoutMs > 0 && (id == null || validFileId(id)))
        require(maxBytesPerSec == null || maxBytesPerSec >= 0L) { "maxBytesPerSec must be non-negative" }
        val metadata = validateFileMeta(meta)
        val transfer = id ?: UUID.randomUUID().toString()
        // Bound coroutine creation as well as disk reads, even for a huge caller-supplied list.
        val results = peers.take(68).map { peer ->
            async {
                try {
                    val receipt = send(
                        channel, peer, source, transfer, name, mime, timeoutMs, onProgress, metadata, maxBytesPerSec,
                    )
                    FileResult(peer, FileResult.STATUS_SAVED, receipt)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    val error = e as? ConnektException ?: ConnektException(ErrorCode.INTERNAL_ERROR, "File transfer failed", e)
                    val status = when (error.code) {
                        ErrorCode.STREAM_REJECTED -> FileResult.STATUS_REJECTED
                        ErrorCode.STREAM_CANCELLED -> FileResult.STATUS_CANCELLED
                        ErrorCode.CONFIRMATION_UNKNOWN -> FileResult.STATUS_UNCONFIRMED
                        else -> FileResult.STATUS_FAILED
                    }
                    FileResult(peer, status, error = error)
                }
            }
        }.awaitAll()
        results + peers.drop(68).map {
            FileResult(it, FileResult.STATUS_FAILED, error = ConnektException(ErrorCode.QUEUE_FULL, "File queue is full"))
        }
    }

    private interface BlockReader : Closeable {
        fun readBlock(offset: Long, count: Int): ByteArray
    }

    private data class Source(
        val name: String,
        val size: Long?,
        val mime: String?,
        val fingerprint: String? = null,
        val openBlockReader: (() -> BlockReader)? = null,
        val sha256Full: (((Long) -> Unit) -> Pair<Long, String>)? = null,
        val open: () -> InputStream,
    )

    private fun describe(source: Any, name: String?, mime: String?): Source {
        if (source is File) {
            if (!source.isFile) storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
            val len = source.length()
            val fp = if (len >= RESUME_MIN_FILE_BYTES) {
                runCatching { fastFingerprintFile(source).second }.getOrNull()
            } else {
                null
            }
            val openBlockReaderFn: (() -> BlockReader)? = if (fp != null) {
                {
                    val raf = RandomAccessFile(source, "r")
                    val ch = raf.channel
                    object : BlockReader {
                        override fun readBlock(offset: Long, count: Int): ByteArray {
                            val bb = ByteBuffer.allocate(count)
                            var pos = offset
                            while (bb.hasRemaining()) {
                                val n = ch.read(bb, pos)
                                if (n < 0) error("Unexpected EOF while reading file block")
                                pos += n
                            }
                            return bb.array()
                        }

                        override fun close() {
                            runCatching { ch.close() }
                            runCatching { raf.close() }
                        }
                    }
                }
            } else {
                null
            }
            return Source(
                name = name ?: source.name,
                size = len,
                mime = mime,
                fingerprint = fp,
                openBlockReader = openBlockReaderFn,
                sha256Full = { sha256File(source, it) },
            ) { source.inputStream() }
        }
        if (source !is Uri || source.scheme != "content") storageFailure(ErrorCode.STORAGE_UNSUPPORTED)
        val resolver = session.fileResolver ?: storageFailure(ErrorCode.STORAGE_UNSUPPORTED)
        var display = name
        var size: Long? = null
        resolver.query(source, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
            if (it.moveToFirst()) {
                val n = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (display == null && n >= 0 && !it.isNull(n)) display = it.getString(n)
                val s = it.getColumnIndex(OpenableColumns.SIZE)
                if (s >= 0 && !it.isNull(s)) size = it.getLong(s).takeIf { value -> value >= 0 }
            }
        }
        val uriFp = if (size == null || size!! >= RESUME_MIN_FILE_BYTES) {
            fastFingerprintUri(resolver, source, size)
        } else {
            null
        }
        val finalSize = size ?: uriFp?.first
        val fp = if (finalSize != null && finalSize >= RESUME_MIN_FILE_BYTES) uriFp?.second else null
        val openBlockReaderFn: (() -> BlockReader)? = if (fp != null) {
            {
                val pfd = resolver.openFileDescriptor(source, "r")
                    ?: storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
                val fis = try {
                    FileInputStream(pfd.fileDescriptor)
                } catch (t: Throwable) {
                    runCatching { pfd.close() }
                    throw t
                }
                val ch = fis.channel
                object : BlockReader {
                    override fun readBlock(offset: Long, count: Int): ByteArray {
                        val bb = ByteBuffer.allocate(count)
                        var pos = offset
                        while (bb.hasRemaining()) {
                            val n = ch.read(bb, pos)
                            if (n < 0) error("Unexpected EOF while reading URI block")
                            pos += n
                        }
                        return bb.array()
                    }

                    override fun close() {
                        runCatching { ch.close() }
                        runCatching { fis.close() }
                        runCatching { pfd.close() }
                    }
                }
            }
        } else {
            null
        }
        return Source(
            name = display ?: "file.bin",
            size = finalSize,
            mime = mime ?: resolver.getType(source),
            fingerprint = fp,
            openBlockReader = openBlockReaderFn,
            sha256Full = { sha256Uri(resolver, source, it) },
        ) {
            resolver.openInputStream(source) ?: storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
        }
    }

    suspend fun send(
        channel: String, peer: String, source: Any, id: String?, name: String?, mime: String?,
        timeoutMs: Long, onProgress: ((FileProgress) -> Unit)?, meta: Map<String, String> = emptyMap(),
        maxBytesPerSec: Long? = null,
    ): FileReceipt {
        require(peer.isNotBlank() && peer != Target.ALL && peer != session.identity.peerId)
        require(channel.isNotBlank() && timeoutMs > 0 && (id == null || validFileId(id)))
        require(maxBytesPerSec == null || maxBytesPerSec >= 0L) { "maxBytesPerSec must be non-negative" }
        val metadata = validateFileMeta(meta)
        val generation = session.fileGeneration
        try {
            return coroutineScope {
                val cancellation = PeerCancellation(coroutineContext.job)
                try {
                    runCatching {
                        onProgress?.invoke(
                            FileProgress(peer, FileProgress.STAGE_QUEUED, 0, null).cancellable(cancellation::cancel),
                        )
                    }
                    currentCoroutineContext().ensureActive()
                    queue.run(peer) {
                        withContext(Dispatchers.IO) {
                            val item = withFileStorageErrors { describe(source, name, mime) }
                            require(validFileName(item.name)) { "Invalid display name" }
                            Sender(FILE_CHANNEL_PREFIX + channel, peer, id ?: UUID.randomUUID().toString(), item,
                                timeoutMs, generation, onProgress, cancellation, metadata, maxBytesPerSec).run()
                        }
                    }
                } finally {
                    cancellation.detach()
                }
            }
        } catch (e: PeerCancelled) {
            // A cancelled parent must still terminate the whole operation.
            currentCoroutineContext().ensureActive()
            throw ConnektException(ErrorCode.STREAM_CANCELLED, "File transfer cancelled", e)
        }
    }

    private class WorkerState {
        @Volatile var state = "opening"
        @Volatile var stream: OutboundStream? = null
        @Volatile var lastQueued = 1L
        @Volatile var offset = 0L
        @Volatile var length = 0

        override fun toString(): String =
            "$state sid=${stream?.streamId} block=$offset+$length seq=$lastQueued ack=${stream?.fileAcks?.value}"
    }

    private inner class Sender(
        val channel: String, val peer: String, val id: String, val file: Source,
        val timeout: Long, val generation: Long, val progress: ((FileProgress) -> Unit)?,
        val cancellation: PeerCancellation,
        val metadata: Map<String, String>,
        val maxBytesPerSec: Long? = null,
    ) {
        private val effectiveMaxBytesPerSec: Long = maxBytesPerSec ?: session.maxTransferBytesPerSec
        val attempt = UUID.randomUUID().toString()
        val sent = AtomicLong(0L)
        var written = 0L

        fun envelope(op: String) = JSONObject().put("op", op).put("id", id).put("attempt", attempt)
        fun notify(
            stage: String,
            tracker: RangeTracker? = null,
        ) {
            val callback = progress ?: return
            // A UI callback must not invalidate an already verified save.
            runCatching {
                val event = if (tracker != null) {
                    val now = System.nanoTime()
                    FileProgress(
                        peerId = peer,
                        stage = stage,
                        bytes = maxOf(sent.get(), tracker.totalCompletedBytes()),
                        totalBytes = file.size,
                        resumedBytes = tracker.resumedBytes,
                        byPath = tracker.byPathStats(now),
                        segments = tracker.mergedSegments(),
                    )
                } else {
                    FileProgress(peer, stage, sent.get(), file.size)
                }
                callback(event.cancellable(cancellation::cancel))
            }
        }

        suspend fun ask(body: JSONObject, limit: Long = timeout): JSONObject {
            if (generation != session.fileGeneration) throw ConnektException(ErrorCode.PEER_OFFLINE, "Session ended")
            return session.request(peer, channel, fileRequestBytes(body.toString()), limit).jsonObject()
        }

        fun failure(reply: JSONObject): Nothing {
            val reason = reply.optString("reason", "File transfer failed")
            val code = when {
                reason == "QUEUE_FULL" -> ErrorCode.QUEUE_FULL
                reason in storageCodes -> ErrorCode.fromWire(reason)
                reply.optString("status") == "rejected" -> ErrorCode.STREAM_REJECTED
                reply.optString("status") == "cancelled" -> ErrorCode.STREAM_CANCELLED
                else -> ErrorCode.HANDLER_ERROR
            }
            throw ConnektException(code, reason)
        }

        suspend fun run(): FileReceipt {
            val offer = envelope("offer").put("name", file.name).put("size", file.size ?: JSONObject.NULL)
                .put("mime", file.mime ?: JSONObject.NULL).put("meta", JSONObject(metadata))
            val canMultipath = file.fingerprint != null && file.openBlockReader != null &&
                file.size != null && file.size >= RESUME_MIN_FILE_BYTES
            if (canMultipath) {
                offer.put("fingerprint", file.fingerprint)
                offer.put("multipath", true)
                offer.put("verify_progress_v1", true)
                offer.put("chunk_size", chooseBlockSize(file.size!!))
            }
            var confirming = false
            var multipathAccepted = false
            try {
                // The receiver can keep saying queued indefinitely. Match the native Hub's
                // ten idle intervals without limiting the duration of an accepted transfer.
                val queueLimit = timeout.coerceAtMost(Long.MAX_VALUE / 10) * 10
                val reply = withTimeoutOrNull(queueLimit) {
                    var current = ask(offer)
                    while (current.optString("status") == "queued") {
                        delay(100)
                        current = ask(offer)
                    }
                    current
                } ?: throw ConnektException(ErrorCode.TIMEOUT, "Timed out waiting for a file receiver slot")
                if (reply.optString("status") != "accepted") failure(reply)
                val window = minOf(reply.fileBytes("window"), FILE_WINDOW.toLong()).toInt()
                require(window > 0)
                multipathAccepted = canMultipath && reply.optBoolean("multipath", false)
                val (hash, tracker) = if (multipathAccepted) {
                    transmitMultipath(reply)
                } else {
                    transmit(window)
                }
                cancellation.detach()
                currentCoroutineContext().ensureActive()
                notify(FileProgress.STAGE_CONFIRMING, tracker)
                confirming = true
                val receipt = confirm(hash, multipathAccepted && reply.optBoolean("verify_progress_v1"))
                notify(FileProgress.STAGE_SAVED, tracker)
                return receipt
            } catch (cause: Exception) {
                val peerOffline = cause is ConnektException && cause.code == ErrorCode.PEER_OFFLINE
                if (!confirming && !peerOffline && generation == session.fileGeneration) {
                    withContext(NonCancellable) {
                        val retryable = multipathAccepted && cause is ConnektException &&
                            (cause.code == ErrorCode.TIMEOUT || cause.code == ErrorCode.STREAM_CANCELLED)
                        val operation = if (retryable) "interrupt" else "cancel"
                        runCatching { ask(envelope(operation), minOf(1_000, timeout)) }
                    }
                }
                throw cause
            }
        }

        private suspend fun transmitMultipath(accepted: JSONObject): Pair<String, RangeTracker> {
            val totalSize = requireNotNull(file.size)
            val openBlockReader = requireNotNull(file.openBlockReader)
            val sha256Full = requireNotNull(file.sha256Full)
            val completedRanges = parseCompletedRanges(accepted.optJSONArray("completed_ranges"))
            val blockSize = accepted.optInt("chunk_size", chooseBlockSize(totalSize))
                .coerceIn(16 * 1024, 4 * 1024 * 1024)

            val tracker = RangeTracker(totalSize, completedRanges)
            sent.set(tracker.totalCompletedBytes())
            notify(FileProgress.STAGE_SENDING, tracker)

            val missing = missingRanges(completedRanges, totalSize)
            if (missing.isNotEmpty()) {
                val healthyGroups = session.healthyPathGroups()
                val groups = when {
                    healthyGroups.isEmpty() -> listOf("single")
                    !session.isMultipathNegotiated() || totalSize < MULTIPATH_MIN_FILE_BYTES -> listOf(healthyGroups.first())
                    else -> healthyGroups.take(3)
                }
                val receiverWindow = if (accepted.has("receiver_window")) {
                    accepted.fileBytes("receiver_window").also { require(it > 0) }.coerceAtMost(8L * 1024 * 1024)
                } else null
                val queue = MultipathJobQueue(missing, blockSize, receiverWindow = receiverWindow,
                    resumedBytes = tracker.totalCompletedBytes())
                val limiter = RateLimiter(effectiveMaxBytesPerSec)
                val lastEmitNanos = AtomicLong(System.nanoTime() - 1_000_000_000L)
                val activeGroups = HashSet<String>()
                val workerStates = ConcurrentHashMap<String, WorkerState>()
                val workerJobs = ArrayList<Job>()
                val workerErrors = CopyOnWriteArrayList<Throwable>()
                val failedGroupCooldownNanos = ConcurrentHashMap<String, Long>()
                val workerSignal = Channel<Unit>(Channel.CONFLATED)

                val reader = withFileStorageErrors { openBlockReader() }
                try {
                    coroutineScope {
                        fun launchWorker(group: String) {
                            val added = synchronized(activeGroups) {
                                if (group in activeGroups || activeGroups.size >= 3) {
                                    false
                                } else {
                                    activeGroups.add(group)
                                    true
                                }
                            }
                            if (!added) return
                            val job = launch(Dispatchers.IO) {
                                try {
                                    val state = WorkerState()
                                    workerStates[group] = state
                                    val err = runMultipathWorker(
                                        group, state,
                                        reader::readBlock,
                                        blockSize,
                                        queue,
                                        tracker,
                                        limiter,
                                        lastEmitNanos,
                                        activeGroups,
                                    )
                                    if (err != null) {
                                        failedGroupCooldownNanos[group] = System.nanoTime()
                                        workerErrors.add(err)
                                    }
                                } finally {
                                    workerSignal.trySend(Unit)
                                }
                            }
                            synchronized(workerJobs) {
                                workerJobs.add(job)
                            }
                        }

                        val receiverReports = if (receiverWindow == null) null else launch {
                            var lastWritten = tracker.totalCompletedBytes()
                            var lastProgress = System.nanoTime()
                            var lastReport = lastProgress
                            while (!queue.isFinished()) {
                                delay(10)
                                if (!queue.needsReceiverProgress()) {
                                    lastProgress = System.nanoTime()
                                    continue
                                }
                                val reply = ask(envelope("progress"))
                                if (reply.optString("status") != "receiving") failure(reply)
                                val bytes = reply.fileBytes("bytes")
                                queue.reportWritten(bytes)
                                if (bytes > lastWritten || !queue.waitingForReceiver()) {
                                    lastWritten = maxOf(lastWritten, bytes)
                                    lastProgress = System.nanoTime()
                                } else {
                                    val now = System.nanoTime()
                                    val stalled = (now - lastProgress) / 1_000_000L
                                    if (stalled >= 2_000 && now - lastReport >= 5_000_000_000L || stalled >= timeout) {
                                        lastReport = now
                                        val active = synchronized(activeGroups) { activeGroups.toList() }
                                        val summary = "File receiver progress stalled for ${stalled}ms: " +
                                            "${queue.stalledSummary()} transportConfirmed=${sent.get()} " +
                                            "active=$active workers=$workerStates"
                                        session.logger.warn("ConnektFile", summary)
                                        if (stalled >= timeout) throw ConnektException(ErrorCode.TIMEOUT, summary)
                                    }
                                }
                            }
                        }

                        for (group in groups) {
                            launchWorker(group)
                        }

                        var lastPollNanos = System.nanoTime()
                        val pollIntervalNanos = 250_000_000L
                        val failedCooldownNanos = 1_000_000_000L

                        while (!queue.isFinished()) {
                            currentCoroutineContext().ensureActive()
                            val anyAlive = synchronized(workerJobs) { workerJobs.any { it.isActive } }
                            if (!anyAlive) break

                            val now = System.nanoTime()
                            if (now - lastPollNanos >= pollIntervalNanos) {
                                lastPollNanos = now
                                if (totalSize >= MULTIPATH_MIN_FILE_BYTES && session.isMultipathNegotiated()) {
                                    val currentHealthy = session.healthyPathGroups()
                                    for (candidate in currentHealthy) {
                                        val failedAt = failedGroupCooldownNanos[candidate]
                                        if (failedAt != null && now - failedAt < failedCooldownNanos) {
                                            continue
                                        }
                                        val canAdd = synchronized(activeGroups) {
                                            candidate !in activeGroups && activeGroups.size < 3
                                        }
                                        if (canAdd) {
                                            launchWorker(candidate)
                                        }
                                    }
                                }
                            }

                            val waitMs = ((lastPollNanos + pollIntervalNanos - System.nanoTime()) / 1_000_000L)
                                .coerceIn(10L, 250L)
                            withTimeoutOrNull(waitMs) { workerSignal.receive() }
                        }

                        val jobsSnapshot = synchronized(workerJobs) { workerJobs.toList() }
                        jobsSnapshot.joinAll()
                        receiverReports?.cancel()
                    }
                } finally {
                    workerSignal.close()
                    runCatching { reader.close() }
                }

                currentCoroutineContext().ensureActive()
                if (!queue.isFinished()) {
                    val firstErr = workerErrors.firstOrNull()
                    if (firstErr != null) throw firstErr
                    throw ConnektException(ErrorCode.HANDLER_ERROR, "Incomplete multipath transfer")
                }
            }

            val (hashedLen, hash) = coroutineScope {
                val verificationContext = currentCoroutineContext()
                val verified = AtomicLong(0)
                val reporter = if (accepted.optBoolean("verify_progress_v1")) launch {
                    var reported = 0L
                    while (true) {
                        delay((timeout / 4).coerceIn(20L, 1_000L))
                        val count = verified.get()
                        if (count <= reported) continue
                        // Ordinary progress requests are best effort, but only a successful
                        // reply consumes this offset. Repeat after transient transport failure.
                        try {
                            val reply = ask(envelope("progress").put("verified_bytes", count), minOf(timeout, 2000))
                            if (reply.optString("status") == "receiving") reported = count
                            else failure(reply)
                        } catch (e: ConnektException) {
                            if (e.code != ErrorCode.TIMEOUT) throw e
                        }
                    }
                } else null
                try {
                    withFileStorageErrors {
                        sha256Full { count ->
                            verificationContext.ensureActive()
                            verified.set(count)
                        }
                    }
                } finally {
                    reporter?.cancel()
                }
            }
            check(hashedLen == totalSize) { "Source size changed during transfer" }
            sent.set(totalSize)
            return hash to tracker
        }

        private suspend fun runMultipathWorker(
            group: String, state: WorkerState,
            readBlock: (Long, Int) -> ByteArray,
            blockSize: Int,
            queue: MultipathJobQueue,
            tracker: RangeTracker,
            limiter: RateLimiter,
            lastEmitNanos: AtomicLong,
            activeGroups: HashSet<String>,
        ): Throwable? {
            fun retireGroup() {
                val remaining = synchronized(activeGroups) {
                    activeGroups.remove(group)
                    activeGroups.size
                }
                queue.clearPausedGroupsIfSingleWorker(remaining)
            }

            if (generation != session.fileGeneration) {
                retireGroup()
                return ConnektException(ErrorCode.PEER_OFFLINE, "Session ended")
            }
            val meta = mapOf(
                "file" to "1",
                "mp" to "1",
                "id" to id,
                "attempt" to attempt,
                "_mp_group" to group,
            )
            val stream = try {
                withTimeoutOrNull(timeout) { session.openStream(peer, channel, meta) }
                    ?: run {
                        retireGroup()
                        return ConnektException(ErrorCode.TIMEOUT, "Stream open timed out")
                    }
            } catch (e: CancellationException) {
                retireGroup()
                throw e
            } catch (t: Throwable) {
                retireGroup()
                return t
            }
            state.stream = stream
            val acks = if (requireNotNull(file.size) >= MULTIPATH_MIN_FILE_BYTES) session.trackFileAcks(stream) else null
            val window = FileAckWindow()
            var lastSeq = 1L // STREAM_OPEN is the first frame in this domain.
            var lastAck = 0L
            var lastProgress = System.nanoTime()
            fun finishBlock(offset: Long, len: Int, started: Long, now: Long) {
                queue.markDone(offset, len, group, now - started)
                tracker.markDone(offset, offset + len.toLong(), group, now)
                val completed = tracker.totalCompletedBytes()
                var curSent = sent.get()
                while (completed > curSent && !sent.compareAndSet(curSent, completed)) {
                    curSent = sent.get()
                }

                val prevEmit = lastEmitNanos.get()
                if (now - prevEmit >= 60_000_000L || queue.isFinished()) {
                    if (lastEmitNanos.compareAndSet(prevEmit, now)) {
                        notify(FileProgress.STAGE_SENDING, tracker)
                    }
                }
            }
            try {
                while (true) {
                    currentCoroutineContext().ensureActive()
                    if (queue.isFinished()) break
                    val limit = if (acks == null) blockSize else {
                        val ack = acks.value
                        val now = System.nanoTime()
                        if (ack > lastAck) {
                            lastAck = ack
                            lastProgress = now
                        }
                        while (true) {
                            val block = window.popReceived(ack, now) ?: break
                            finishBlock(block.offset, block.len, block.startedNanos, now)
                        }
                        if (queue.isFinished()) break
                        stream.ensureOpen()
                        if (generation != session.fileGeneration) {
                            throw ConnektException(ErrorCode.PEER_OFFLINE, "Session ended")
                        }
                        if (!window.isEmpty && now - lastProgress >= timeout * 1_000_000L) {
                            throw ConnektException(ErrorCode.TIMEOUT, "Multipath link stalled")
                        }
                        window.nextBlockLimit(blockSize, synchronized(activeGroups) { activeGroups.size == 1 })
                    }
                    val healthy = session.healthyPathGroups()
                    if (healthy.isNotEmpty() && group !in healthy) {
                        val (shouldRetire, remaining) = synchronized(activeGroups) {
                            if (activeGroups.any { it != group && it in healthy }) {
                                activeGroups.remove(group)
                                true to activeGroups.size
                            } else {
                                false to activeGroups.size
                            }
                        }
                        if (shouldRetire) {
                            queue.returnInflight(group)
                            tracker.clearAllActiveFor(group)
                            queue.clearPausedGroupsIfSingleWorker(remaining)
                            break
                        }
                    }
                    val paceDeadline = System.nanoTime() + timeout * 1_000_000L
                    state.state = "link-pacing"
                    while (session.groupInflightBytes(group) >= 2L * 1024L * 1024L) {
                        currentCoroutineContext().ensureActive()
                        if (queue.isFinished()) break
                        if (System.nanoTime() >= paceDeadline) {
                            throw ConnektException(ErrorCode.TIMEOUT, "Multipath link stalled")
                        }
                        delay(2)
                    }
                    if (queue.isFinished()) break
                    val activeCount = synchronized(activeGroups) { activeGroups.size }
                    val next = if (limit == null) NextBlockResult.Wait(50) else
                        queue.nextBlock(group, activeGroupCount = activeCount, maxLen = limit)
                    val job = when (next) {
                        is NextBlockResult.Done -> break
                        is NextBlockResult.WaitForReceiver -> {
                            state.state = "disk-credit"
                            withTimeoutOrNull(25) { queue.awaitReceiverProgress(next.written) }
                            continue
                        }
                        is NextBlockResult.Wait -> {
                            state.state = if (limit == null) "link-credit" else "queue"
                            if (acks != null && !window.isEmpty) {
                                withTimeoutOrNull(next.delayMs) { acks.first { it > lastAck } }
                            } else delay(next.delayMs)
                            continue
                        }
                        is NextBlockResult.Block -> next
                    }
                    val offset = job.offset
                    val len = job.len
                    val started = System.nanoTime()
                    tracker.markActive(offset, offset + len.toLong(), group)
                    state.offset = offset
                    state.length = len
                    state.state = "reading"
                    val block = withFileStorageErrors { readBlock(offset, len) }
                    state.state = "sending"
                    val header = encodeBlockHeader(offset, len)

                    // First chunk carries the 12-byte header + head of the block.
                    val firstData = minOf(DEFAULT_STREAM_CHUNK_SIZE - BLOCK_HEADER_LEN, block.size)
                    val firstChunk = ByteArray(BLOCK_HEADER_LEN + firstData)
                    System.arraycopy(header, 0, firstChunk, 0, BLOCK_HEADER_LEN)
                    System.arraycopy(block, 0, firstChunk, BLOCK_HEADER_LEN, firstData)
                    limiter.acquire(firstChunk.size)
                    withTimeoutOrNull(timeout) { stream.writeOwned(firstChunk) }
                        ?: throw ConnektException(ErrorCode.TIMEOUT, "Stream write timed out")

                    lastSeq += stream.chunkCount(firstChunk.size)
                    var pos = firstData
                    while (pos < block.size) {
                        currentCoroutineContext().ensureActive()
                        val end = minOf(pos + DEFAULT_STREAM_CHUNK_SIZE, block.size)
                        val piece = block.copyOfRange(pos, end)
                        limiter.acquire(piece.size)
                        withTimeoutOrNull(timeout) { stream.writeOwned(piece) }
                            ?: throw ConnektException(ErrorCode.TIMEOUT, "Stream write timed out")
                        lastSeq += stream.chunkCount(piece.size)
                        pos = end
                    }

                    state.lastQueued = lastSeq
                    if (acks == null) {
                        finishBlock(offset, len, started, System.nanoTime())
                    } else {
                        if (window.isEmpty) lastProgress = System.nanoTime()
                        window.push(lastSeq, offset, len, started)
                    }
                }
                retireGroup()
                state.state = "done"
                stream.close()
                return null
            } catch (e: CancellationException) {
                queue.returnInflight(group)
                retireGroup()
                tracker.clearAllActiveFor(group)
                stream.abort("File transfer cancelled")
                throw e
            } catch (t: Throwable) {
                state.state = "failed"
                queue.returnInflight(group)
                retireGroup()
                tracker.clearAllActiveFor(group)
                runCatching { stream.abortFileWorker(t) }
                return t
            }
        }

        private fun parseCompletedRanges(arr: JSONArray?): List<Pair<Long, Long>> {
            if (arr == null) return emptyList()
            val out = ArrayList<Pair<Long, Long>>(arr.length())
            for (i in 0 until arr.length()) {
                val pair = arr.optJSONArray(i) ?: continue
                if (pair.length() >= 2) {
                    out.add(pair.optLong(0, -1L) to pair.optLong(1, -1L))
                }
            }
            return out
        }

        suspend fun transmit(window: Int): Pair<String, RangeTracker?> {
            val digest = MessageDigest.getInstance("SHA-256")
            val meta = mapOf("file" to "1", "id" to id, "attempt" to attempt)
            if (generation != session.fileGeneration) throw ConnektException(ErrorCode.PEER_OFFLINE, "Session ended")
            val stream = withTimeoutOrNull(timeout) { session.openStream(peer, channel, meta) }
                ?: throw ConnektException(ErrorCode.TIMEOUT, "Stream open timed out")
            val limiter = RateLimiter(effectiveMaxBytesPerSec)
            val activeGroup = session.healthyPathGroups().firstOrNull() ?: "single"
            val tracker = file.size?.let { RangeTracker(it) }
            try {
                withFileStorageErrors { file.open() }.use { input ->
                    val buffer = ByteArray(DEFAULT_STREAM_CHUNK_SIZE)
                    var budget = window
                    var lastEmitNanos = 0L
                    var emittedFirstChunk = false
                    var lastEmittedSent = -1L
                    notify(FileProgress.STAGE_SENDING, tracker)
                    while (true) {
                        currentCoroutineContext().ensureActive()
                        if (sent.get() - written >= budget) {
                            val start = System.nanoTime()
                            written = withTimeoutOrNull(timeout) { waitProgress(written) }
                                ?: throw ConnektException(ErrorCode.TIMEOUT, "File writer stalled")
                            // Reduce the next burst on a busy connection. Restore it gradually.
                            budget = if (System.nanoTime() - start > 80_000_000L) {
                                maxOf(minOf(DEFAULT_STREAM_CHUNK_SIZE, window), budget / 2)
                            } else minOf(window, budget + DEFAULT_STREAM_CHUNK_SIZE)
                            continue
                        }
                        val curSent = sent.get()
                        val count = withFileStorageErrors {
                            input.read(buffer, 0, minOf(buffer.size, (budget - (curSent - written)).toInt()))
                        }
                        if (count < 0) break
                        if (count == 0) continue
                        if (file.size != null && curSent + count > file.size) error("Source grew during transfer")
                        limiter.acquire(count)
                        withTimeoutOrNull(timeout) { stream.writeOwned(buffer.copyOf(count)) }
                            ?: throw ConnektException(ErrorCode.TIMEOUT, "Stream write timed out")
                        digest.update(buffer, 0, count)
                        val now = System.nanoTime()
                        tracker?.markDone(curSent, curSent + count, activeGroup, now)
                        val newSent = sent.addAndGet(count.toLong())
                        val isFinal = file.size != null && newSent == file.size
                        if (!emittedFirstChunk || isFinal || now - lastEmitNanos >= 60_000_000L) {
                            emittedFirstChunk = true
                            lastEmitNanos = now
                            lastEmittedSent = newSent
                            notify(FileProgress.STAGE_SENDING, tracker)
                        }
                    }
                    if (emittedFirstChunk && sent.get() > lastEmittedSent) {
                        notify(FileProgress.STAGE_SENDING, tracker)
                    }
                }
                check(file.size == null || sent.get() == file.size) { "Source size changed during transfer" }
                stream.close()
                return digest.sha256Hex() to tracker
            } catch (cause: Throwable) {
                stream.abort("File transfer stopped")
                throw cause
            }
        }

        suspend fun waitProgress(previous: Long): Long {
            while (true) {
                val reply = ask(envelope("progress"))
                if (reply.optString("status") != "receiving") failure(reply)
                val written = reply.fileBytes("bytes")
                require(written in 0..sent.get()) { "Invalid file progress" }
                if (written > previous) return written
                delay(10)
            }
        }

        suspend fun confirm(hash: String, verificationProgress: Boolean): FileReceipt {
            val totalSent = sent.get()
            val commit = envelope("commit").put("size", totalSent).put("sha256", hash)
            var advancedAt = System.nanoTime()
            var lastVerified = 0L
            while (true) {
                val remaining = timeout - (System.nanoTime() - advancedAt) / 1_000_000
                if (remaining <= 0) break
                val reply = try {
                    ask(commit, minOf(remaining, 2_000))
                } catch (error: CancellationException) {
                    throw error
                } catch (_: Exception) {
                    delay(100)
                    continue
                }
                when (reply.optString("status")) {
                    "saved" -> {
                        val name = reply.opt("name") as? String ?: break
                        if (reply.opt("id") != id || runCatching { reply.fileBytes("size") }.getOrNull() != totalSent ||
                            reply.opt("sha256") != hash || !validFileName(name)) break
                        return FileReceipt(id, name, totalSent, hash)
                    }
                    "receiving" -> {
                        val count = runCatching { reply.fileBytes("bytes") }.getOrNull() ?: break
                        if (count > totalSent) break
                        val verified = if (verificationProgress && reply.has("verified_bytes")) {
                            runCatching { reply.fileBytes("verified_bytes") }.getOrNull() ?: break
                        } else 0L
                        if (verified > totalSent) break
                        if (count > written || verified > lastVerified) advancedAt = System.nanoTime()
                        written = maxOf(written, count)
                        lastVerified = maxOf(lastVerified, verified)
                        delay(20)
                    }
                    "failed", "rejected", "cancelled" -> failure(reply)
                    else -> break
                }
            }
            throw ConnektException(ErrorCode.CONFIRMATION_UNKNOWN, "Could not confirm the saved file")
        }
    }
}
