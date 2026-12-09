package dev.mobra.connekt.internal

import android.net.Uri
import android.provider.OpenableColumns
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import dev.mobra.connekt.DEFAULT_STREAM_CHUNK_SIZE
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.FileProgress
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.IncomingFile
import dev.mobra.connekt.Payload
import dev.mobra.connekt.protocol.IncomingRequest
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.OutputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

private const val IDLE_MS = 30_000L
private const val MULTIPATH_RECEIVER_WINDOW = 2 * 1024 * 1024
private const val RECEIPT_TTL_NS = 120_000_000_000L
private fun status(value: String, reason: String? = null): JSONObject =
    JSONObject().put("status", value).apply { if (reason != null) put("reason", reason.take(256)) }

private fun supportsAnotherPublishMethod(errno: Int): Boolean = errno == OsConstants.EPERM ||
    errno == OsConstants.EACCES || errno == OsConstants.EOPNOTSUPP || errno == OsConstants.ENOSYS ||
    errno == OsConstants.EINVAL

internal class AtomicPublicationUnavailable(cause: Exception) : UnsupportedOperationException("Exclusive publication unavailable", cause)

private fun publish(temp: File, target: File): Boolean {
    // On Android some writable app directories disallow hard links. An exclusive
    // rename still publishes a regular file with no intermediate public entry.
    val result = NativeExclusiveRename.move(temp, target)
    if (result == 0) return true
    if (result == OsConstants.EEXIST) return false
    if (!supportsAnotherPublishMethod(result)) throw ErrnoException("renameat2", result)
    return try {
        Os.link(temp.absolutePath, target.absolutePath)
        true
    } catch (error: ErrnoException) {
        if (error.errno == OsConstants.EEXIST) false
        else if (supportsAnotherPublishMethod(error.errno)) throw AtomicPublicationUnavailable(error)
        else throw error
    }
}

// Last resort for volumes without either atomic operation. Writing only through
// the descriptor we created prevents replacing another writer's entry on a race.
private fun copyToUnusedName(temp: File, target: File): Boolean {
    val baseFlags = OsConstants.O_WRONLY or OsConstants.O_CREAT or OsConstants.O_EXCL
    val flags = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O_MR1) {
        baseFlags or OsConstants.O_CLOEXEC
    } else {
        baseFlags
    }
    val mode = OsConstants.S_IRUSR or OsConstants.S_IWUSR
    val fd = try { Os.open(target.absolutePath, flags, mode) } catch (error: ErrnoException) {
        if (error.errno == OsConstants.EEXIST) return false
        throw error
    }
    try {
        val ours = Os.fstat(fd)
        temp.inputStream().use { input ->
            val buffer = ByteArray(64 * 1024)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                var offset = 0
                while (offset < count) {
                    val written = Os.write(fd, buffer, offset, count - offset)
                    if (written <= 0) throw java.io.IOException("Short write to destination")
                    offset += written
                }
            }
        }
        Os.fsync(fd)
        val published = Os.lstat(target.absolutePath)
        if (ours.st_dev != published.st_dev || ours.st_ino != published.st_ino) {
            storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
        }
    } finally {
        Os.close(fd)
    }
    return true
}

internal fun collisionFileName(name: String, index: Int): String {
    if (index == 0) return name
    val suffix = " ($index)"
    val room = 255 - suffix.length
    fun prefix(text: String, maxBytes: Int): String {
        val bytes = text.toByteArray(Charsets.UTF_8)
        if (bytes.size <= maxBytes) return text
        var end = maxBytes
        while (end > 0 && bytes[end].toInt() and 0xc0 == 0x80) end--
        return String(bytes, 0, end, Charsets.UTF_8)
    }
    val dot = name.lastIndexOf('.').takeIf { it > 0 } ?: name.length
    val extension = name.substring(dot)
    val extensionBytes = extension.toByteArray(Charsets.UTF_8).size
    if (extensionBytes < room) {
        val base = prefix(name.substring(0, dot), room - extensionBytes)
        val candidate = base + (if (base.isEmpty()) suffix.trimStart() else suffix) + extension
        if (validFileName(candidate)) return candidate
    }
    return (prefix(name, room) + suffix).takeIf(::validFileName) ?: "($index)"
}

internal class FileReceiver(
    private val session: SessionManager,
    private val link: (File, File) -> Boolean = ::publish,
    private val idleMs: Long = IDLE_MS,
    private val copyToUnused: (File, File) -> Boolean = ::copyToUnusedName,
) {
    private data class Key(val generation: Long, val channel: String, val src: String, val id: String, val attempt: String)
    private data class Digest(val size: Long, val hash: String)

    private val pending = linkedMapOf<Key, Transfer>()
    private val lock = Any()

    suspend fun request(req: IncomingRequest, handler: suspend (IncomingFile) -> Unit): Payload {
        val reply = try {
            require(req.payload.size <= MAX_FILE_REQUEST_BYTES)
            val data = req.payload.jsonObject()
            val key = Key(session.fileGeneration, req.channel, req.src, data.get("id") as String, data.get("attempt") as String)
            require(validFileId(key.id) && validFileId(key.attempt))
            if (data.getString("op") == "offer") offer(key, data, handler)
            else synchronized(lock) { find(key) }?.respond(data) ?: status("unknown")
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            status("failed", "Invalid file request")
        }
        return Payload.of(reply.toString())
    }

    private fun find(key: Key): Transfer? {
        val now = System.nanoTime()
        pending.entries.removeAll {
            it.value.endedAt?.let { ended -> now - ended > RECEIPT_TTL_NS } == true
        }
        return pending[key]
    }

    private suspend fun offer(key: Key, data: JSONObject, handler: suspend (IncomingFile) -> Unit): JSONObject {
        val name = data.get("name") as String
        val size = if (data.isNull("size")) null else data.fileBytes("size")
        val mime = if (data.isNull("mime")) null else data.get("mime") as String
        val fingerprint = if (data.has("fingerprint") && !data.isNull("fingerprint")) {
            data.optString("fingerprint").takeIf { it.startsWith("fp1:") && it.length == 68 }
        } else {
            null
        }
        val mpRequested = data.optBoolean("multipath", false)
        val offeredChunkSize = if (data.has("chunk_size") && !data.isNull("chunk_size")) {
            data.optInt("chunk_size", 0).takeIf { it > 0 }
        } else {
            null
        }
        if (!validFileName(name)) return status("rejected", "Invalid file metadata")
        val meta = try { data.fileMeta() } catch (_: Exception) {
            return status("rejected", "Invalid file metadata")
        }
        val scope = session.fileScope ?: return status("failed", "Offline")
        val transfer = synchronized(lock) {
            val existing = find(key)
            if (existing != null) {
                if (existing.name != name || existing.size != size || existing.mime != mime || existing.meta != meta) {
                    return status("failed", "Conflicting offer")
                }
                existing
            } else {
                if (pending.any { (k, v) ->
                        k.generation == key.generation && k.src == key.src && k.channel == key.channel &&
                            k.id == key.id && v.result?.optString("status") == "saved"
                    }) return status("rejected", "File ID already saved")
                val active = pending.values.filter {
                    it.writingCheckpoint || (it.endedAt == null && it.key.generation == key.generation)
                }
                if (active.size >= 4 || active.any { it.key.src == key.src }) return status("queued")
                while (pending.size >= 256) {
                    val expired = pending.values.firstOrNull { it.endedAt != null } ?: return status("failed", "QUEUE_FULL")
                    pending.remove(expired.key)
                }
                val next = Transfer(key, name, size, mime, meta, fingerprint, mpRequested, offeredChunkSize, data.optBoolean("verify_progress_v1"))
                pending[key] = next
                next.worker = scope.launch(start = CoroutineStart.LAZY) { next.run(handler) }
                // Also watch the application's decision, which may outlive its request.
                val watchdog = scope.launch { next.watchSession() }
                next.worker.invokeOnCompletion {
                    watchdog.cancel()
                    next.finish(status("failed", "File receive stopped"))
                }
                next.worker.start()
                next
            }
        }
        return transfer.result ?: withTimeoutOrNull(idleMs) { transfer.decision.await() }
            ?: transfer.cancel("Offer timed out", explicit = false)
    }

    fun unsubscribe(channel: String) {
        val transfers = synchronized(lock) { pending.filterKeys { it.channel == channel }.values.toList() }
        transfers.forEach { it.cancel("File receiver removed", explicit = false) }
    }

    suspend fun stream(stream: InboundStream) {
        val key = Key(session.fileGeneration, stream.channel, stream.src, stream.meta["id"].orEmpty(),
            stream.meta["attempt"].orEmpty())
        val transfer = synchronized(lock) { find(key) }
        if (stream.meta["file"] != "1" || transfer == null || !transfer.accepted || transfer.result != null) {
            stream.reject("Unexpected file stream")
            return
        }
        if (transfer.multipathActive && stream.meta["mp"] == "1") {
            val done = CompletableDeferred<Unit>()
            if (!transfer.mpStreams.trySend(stream to done).isSuccess) {
                stream.reject("Unexpected file stream")
                return
            }
            done.await()
            return
        }
        if (!transfer.inbound.complete(stream)) {
            stream.reject("Unexpected file stream")
            return
        }
        // SessionManager cancels a stream if its handler returns before EOF.
        transfer.drained.await()
    }

    private inner class Transfer(
        val key: Key,
        val name: String,
        val size: Long?,
        val mime: String?,
        val meta: Map<String, String>,
        val fingerprint: String?,
        val multipathRequested: Boolean,
        val offeredChunkSize: Int?,
        val verificationProgress: Boolean,
    ) {
        val decision = CompletableDeferred<JSONObject>()
        val inbound = CompletableDeferred<InboundStream>()
        val mpStreams = Channel<Pair<InboundStream, CompletableDeferred<Unit>>>(Channel.UNLIMITED)
        val drained = CompletableDeferred<Unit>()
        private val commit = CompletableDeferred<Digest>()
        private var expected: Digest? = null
        @Volatile private var publishing = false
        lateinit var worker: Job
        @Volatile var result: JSONObject? = null
        @Volatile var endedAt: Long? = null
        @Volatile var accepted = false
        @Volatile var multipathActive = false
        @Volatile var writingCheckpoint = false
        @Volatile var cancelledExplicitly = false
        @Volatile private var bytes = 0L
        private var senderVerified = 0L
        @Volatile private var locallyVerified = 0L
        @Volatile private var allowed = FILE_WINDOW.toLong()
        @Volatile private var lastProgress = System.nanoTime()

        @Synchronized
        fun finish(reply: JSONObject): JSONObject {
            result?.let { return it }
            result = reply
            endedAt = System.nanoTime()
            decision.complete(reply)
            drained.complete(Unit)
            mpStreams.close()
            return reply
        }

        @Synchronized
        fun cancel(reason: String, explicit: Boolean = false): JSONObject {
            result?.let { return it }
            if (publishing) return status("receiving").put("bytes", bytes)
            if (explicit) cancelledExplicitly = true
            val reply = finish(status("cancelled", reason))
            worker.cancel()
            return reply
        }

        @Synchronized
        fun respond(body: JSONObject): JSONObject {
            when (body.getString("op")) {
                "cancel" -> return cancel("Cancelled by sender", explicit = true)
                "interrupt" -> return cancel("File attempt interrupted", explicit = false)
                "progress" -> if (multipathActive && verificationProgress && body.has("verified_bytes")) {
                    val count = body.fileBytes("verified_bytes")
                    require(size != null && count <= size)
                    if (count > senderVerified) {
                        senderVerified = count
                        lastProgress = System.nanoTime()
                    }
                }
                "commit" -> {
                    val summary = Digest(body.fileBytes("size"), body.get("sha256") as String)
                    if (expected != null && summary != expected) return status("failed", "Conflicting commit")
                    if (!summary.hash.matches(Regex("[0-9a-f]{64}"))) {
                        return status("failed", "Invalid digest")
                    }
                    expected = summary
                    commit.complete(summary)
                }
                else -> return status("failed", "Unknown operation")
            }
            result?.let { return it }
            val written = bytes
            allowed = written + FILE_WINDOW
            return status("receiving").put("bytes", written).apply {
                if (multipathActive && verificationProgress) put("verified_bytes", locallyVerified)
            }
        }

        suspend fun watchSession() {
            while (result == null && currentCoroutineContext().isActive) {
                if (session.fileGeneration != key.generation) {
                    cancel("File session ended", explicit = false)
                    return
                }
                if ((System.nanoTime() - lastProgress) / 1_000_000 >= idleMs) {
                    cancel("Receive stalled", explicit = false)
                    return
                }
                delay(minOf(idleMs, 1_000L))
            }
        }

        suspend fun run(handler: suspend (IncomingFile) -> Unit) {
            try {
                if (session.fileGeneration != key.generation) {
                    cancel("File session ended", explicit = false)
                    return
                }
                val channelName = key.channel.removePrefix(FILE_CHANNEL_PREFIX)
                val file = IncomingFile(key.id, key.src, channelName, name, size, mime, meta, ::saveFile, ::saveUri) { reason ->
                    check(!accepted) { "Already accepted" }
                    finish(status("rejected", reason))
                }
                handler(file)
                finish(status("rejected", "No save destination selected"))
            } catch (_: Exception) {
                // Local exceptions can include private paths. Do not send them to the peer.
                finish(if (accepted) status("failed", "File verification or write failed")
                    else status("rejected", "Cannot accept file"))
            }
        }

        private fun privateDirectory(child: String): File {
            val root = session.fileRoot ?: storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
            return File(root, "connekt/$child")
        }

        private suspend fun saveFile(
            directory: File?,
            localName: String?,
            limit: Long,
            onProgress: ((FileProgress) -> Unit)?,
            atomic: Boolean,
        ): File {
            val selected = localName ?: name
            require(validFileName(selected)) { "Invalid file name" }
            return receive(limit, selected, onProgress, {
                val parent = (directory ?: privateDirectory("inbox")).canonicalFile
                if (localName != null && File(parent, selected).exists()) {
                    storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
                }
                parent
            }) { temp ->
                val target = publishUnique(temp, selected, localName == null, atomic)
                target to target.name
            }
        }

        private suspend fun saveUri(
            target: Uri,
            limit: Long,
            onProgress: ((FileProgress) -> Unit)?,
        ): Uri = receive(limit, target.toString(), onProgress, {
            if (target.scheme != "content" || target.authority.isNullOrBlank()) {
                storageFailure(ErrorCode.STORAGE_UNSUPPORTED)
            }
            privateDirectory("staging")
        }) { temp ->
            // Never open a user document for writing until the received file is verified.
            val resolver = session.fileResolver ?: storageFailure(ErrorCode.STORAGE_UNSUPPORTED)
            val output = resolver.openOutputStream(target, "wt")
                ?: storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
            output.use { stream -> temp.inputStream().use { it.copyTo(stream, DEFAULT_STREAM_CHUNK_SIZE) } }
            // A write-only grant can disallow a display-name query. Never expose a URI or path.
            val display = runCatching {
                resolver.query(target, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                    val index = it.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (index >= 0 && it.moveToFirst()) it.getString(index) else null
                }
            }.getOrNull()?.takeIf(::validFileName)
            target to (display ?: name)
        }

        private fun emitReceiverProgress(
            onProgress: ((FileProgress) -> Unit)?,
            stage: String,
            tracker: RangeTracker?,
            currentBytes: Long,
        ) {
            if (onProgress == null) return
            runCatching {
                val ev = if (tracker != null) {
                    val now = System.nanoTime()
                    FileProgress(
                        peerId = key.src,
                        stage = stage,
                        bytes = maxOf(currentBytes, tracker.totalCompletedBytes()),
                        totalBytes = size,
                        resumedBytes = tracker.resumedBytes,
                        byPath = tracker.byPathStats(now),
                        segments = tracker.mergedSegments(),
                    )
                } else {
                    FileProgress(key.src, stage, currentBytes, size)
                }
                onProgress(ev.cancellable { cancel("Cancelled by receiver", explicit = true) })
            }
        }

        private suspend fun <T> receive(
            limit: Long,
            checkpointName: String,
            onProgress: ((FileProgress) -> Unit)?,
            destination: () -> File,
            publishVerified: (File) -> Pair<T, String>,
        ): T {
            check(!decision.isCompleted)
            if (limit < 0 || (size != null && size > limit)) {
                finish(status("rejected", "File exceeds receive limit"))
                throw ConnektException(ErrorCode.STREAM_REJECTED, "File exceeds receive limit")
            }
            if (multipathRequested && fingerprint != null && size != null && size >= RESUME_MIN_FILE_BYTES) {
                return receiveMultipath(limit, checkpointName, onProgress, destination, publishVerified)
            }
            var staged: File? = null
            var failure = "Cannot open temporary file"
            val tracker = size?.let { RangeTracker(it) }
            try {
                val temp = withFileStorageErrors {
                    val parent = destination()
                    if (!parent.isDirectory && !parent.mkdirs() && !parent.isDirectory) {
                        storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
                    }
                    File.createTempFile(".connekt-", ".part", parent)
                }
                staged = temp
                val hash = MessageDigest.getInstance("SHA-256")
                val lastEmit = AtomicLong(System.nanoTime() - 1_000_000_000L)
                FileOutputStream(temp).use { output ->
                    currentCoroutineContext().ensureActive()
                    synchronized(this) {
                        check(!decision.isCompleted && session.fileGeneration == key.generation)
                        accepted = true
                        lastProgress = System.nanoTime()
                        decision.complete(status("accepted").put("window", FILE_WINDOW))
                    }
                    emitReceiverProgress(onProgress, FileProgress.STAGE_SENDING, tracker, 0L)
                    failure = "Timed out waiting for file stream"
                    val stream = withTimeoutOrNull(idleMs) { inbound.await() } ?: error("Stream timed out")
                    lastProgress = System.nanoTime()
                    failure = "File stream interrupted or write failed"
                    try {
                        stream.readTo(object : OutputStream() {
                            override fun write(b: Int) = error("Expected a chunk")
                            override fun write(b: ByteArray, off: Int, len: Int) {
                                val next = bytes + len
                                if (len > DEFAULT_STREAM_CHUNK_SIZE || next > allowed || next > limit ||
                                    (size != null && next > size)) {
                                    failure = "File transfer exceeded receive limit"
                                    error(failure)
                                }
                                output.write(b, off, len)
                                hash.update(b, off, len)
                                val now = System.nanoTime()
                                tracker?.markDone(bytes, next, stream.currentReadGroup ?: "single", now)
                                lastProgress = now
                                bytes = next
                                if (onProgress != null && (now - lastEmit.get() >= 60_000_000L || (size != null && next >= size))) {
                                    lastEmit.set(now)
                                    emitReceiverProgress(onProgress, FileProgress.STAGE_SENDING, tracker, next)
                                }
                            }
                        })
                    } finally {
                        drained.complete(Unit)
                    }
                    failure = "Could not sync file to storage"
                    output.fd.sync()
                }
                val actual = Digest(bytes, hash.sha256Hex())
                failure = "Timed out waiting for file commit"
                lastProgress = System.nanoTime()
                emitReceiverProgress(onProgress, FileProgress.STAGE_CONFIRMING, tracker, bytes)
                val claimed = withTimeoutOrNull(idleMs) { commit.await() } ?: error(failure)
                failure = "File size or SHA-256 mismatch"
                check(claimed == actual && (size == null || size == bytes)) { failure }
                currentCoroutineContext().ensureActive()
                synchronized(this) {
                    check(result == null && session.fileGeneration == key.generation)
                    publishing = true
                }
                // Export can be slow. Keep progress and duplicate commit requests responsive.
                val (saved, displayName) = withFileStorageErrors { publishVerified(temp) }
                finish(status("saved").put("id", key.id).put("name", displayName)
                    .put("size", bytes).put("sha256", actual.hash))
                emitReceiverProgress(onProgress, FileProgress.STAGE_SAVED, tracker, bytes)
                return saved
            } catch (e: Exception) {
                val storage = storageCode(e)
                if (storage != null) {
                    finish(status("failed", storage.wireName))
                    throw ConnektException(storage, storage.wireName, e)
                }
                finish(status(if (accepted) "failed" else "rejected", failure))
                throw e
            } finally {
                staged?.delete()
            }
        }

        private suspend fun <T> receiveMultipath(
            limit: Long,
            checkpointName: String,
            onProgress: ((FileProgress) -> Unit)?,
            destination: () -> File,
            publishVerified: (File) -> Pair<T, String>,
        ): T {
            val totalSize = requireNotNull(size)
            val fp = requireNotNull(fingerprint)
            val channelName = key.channel.removePrefix(FILE_CHANNEL_PREFIX)
            val blockSize = (offeredChunkSize ?: chooseBlockSize(totalSize)).coerceIn(16 * 1024, 4 * 1024 * 1024)
            val failure = AtomicReference("Cannot open temporary file")
            var partFile: File? = null
            var metaFile: File? = null
            var checkpointLease: java.io.Closeable? = null
            var preserveCheckpoint = false
            var resumable = true
            val trackerRef = AtomicReference<RangeTracker?>(null)
            writingCheckpoint = true
            try {
                val parent = withFileStorageErrors {
                    val dir = destination()
                    if (!dir.isDirectory && !dir.mkdirs() && !dir.isDirectory) {
                        storageFailure(ErrorCode.DESTINATION_UNAVAILABLE)
                    }
                    dir
                }
                runCatching { ResumeCheckpointStore.cleanupExpired(parent) }

                val (pfCandidate, mfCandidate) = ResumeCheckpointStore.checkpointFiles(parent, key.src, channelName, fp, totalSize, checkpointName)
                checkpointLease = CheckpointLocks.tryAcquire(mfCandidate)
                if (checkpointLease == null) {
                    finish(status("failed", "QUEUE_FULL"))
                    throw ConnektException(ErrorCode.QUEUE_FULL, "Another receiver is using this checkpoint")
                }
                val loaded = ResumeCheckpointStore.load(parent, key.src, channelName, fp, totalSize, checkpointName)
                val initialRanges = if (loaded != null) {
                    partFile = loaded.first
                    metaFile = loaded.second
                    loaded.third
                } else {
                    val pf = pfCandidate
                    val mf = mfCandidate
                    // An unrecognised old record or an unrelated file may already occupy
                    // either name. Never replace it. This attempt can still finish normally.
                    if (!mf.exists() && pf.createNewFile()) {
                        partFile = pf
                        if (mf.createNewFile()) {
                            metaFile = mf
                            ResumeCheckpointStore.save(mf, key.src, channelName, fp, totalSize, emptyList(), checkpointName)
                        }
                    }
                    if (metaFile == null) {
                        partFile?.delete() // only the empty part just reserved by this attempt
                        partFile = File.createTempFile(".connekt-", ".part", parent)
                        resumable = false
                    }
                    emptyList()
                }
                val pf = requireNotNull(partFile)
                val mf = metaFile
                val tracker = RangeTracker(totalSize, initialRanges)
                trackerRef.set(tracker)
                bytes = tracker.totalCompletedBytes()

                val rangesJson = JSONArray()
                for ((s, e) in initialRanges) {
                    rangesJson.put(JSONArray().put(s).put(e))
                }

                val claimed: Digest = RandomAccessFile(pf, "rw").use { raf ->
                    val fc = raf.channel
                    failure.set("File stream interrupted or write failed")
                    currentCoroutineContext().ensureActive()
                    synchronized(this) {
                        check(!decision.isCompleted && session.fileGeneration == key.generation)
                        accepted = true
                        multipathActive = true
                        lastProgress = System.nanoTime()
                        decision.complete(
                            status("accepted")
                                .put("window", FILE_WINDOW)
                                .put("receiver_window", MULTIPATH_RECEIVER_WINDOW)
                                .put("multipath", true)
                                .apply { if (verificationProgress) put("verify_progress_v1", true) }
                                .put("chunk_size", blockSize)
                                .put("completed_ranges", rangesJson),
                        )
                    }
                    emitReceiverProgress(onProgress, FileProgress.STAGE_SENDING, tracker, bytes)

                    val lastCpFlush = AtomicLong(System.nanoTime() - 1_000_000_000L)
                    val lastCpBytes = AtomicLong(bytes)
                    val lastProgEmit = AtomicLong(System.nanoTime() - 1_000_000_000L)
                    val fatalErr = AtomicReference<Throwable?>(null)
                    val fatalSignal = CompletableDeferred<Unit>()
                    val workerJobs = mutableListOf<Job>()
                    val allBytesDone = CompletableDeferred<Unit>()
                    if (tracker.totalCompletedBytes() >= totalSize) {
                        allBytesDone.complete(Unit)
                    }

                    val resultDigest: Digest = coroutineScope {
                        var commitResult: Digest? = null
                        while (commitResult == null || tracker.totalCompletedBytes() < totalSize) {
                            currentCoroutineContext().ensureActive()
                            fatalErr.get()?.let { err ->
                                for (j in workerJobs) j.cancel()
                                throw err
                            }
                            val selected = select<Pair<Int, Any?>> {
                                fatalSignal.onAwait { 1 to null }
                                if (commitResult == null) {
                                    commit.onAwait { 2 to it }
                                } else {
                                    allBytesDone.onAwait { 3 to null }
                                }
                                mpStreams.onReceiveCatching { chRes ->
                                    4 to chRes.getOrNull()
                                }
                            }
                            if (selected.first == 1) {
                                for (j in workerJobs) j.cancel()
                                throw (fatalErr.get() ?: error(failure.get()))
                            }
                            if (selected.first == 2) {
                                commitResult = selected.second as Digest
                                if (tracker.totalCompletedBytes() >= totalSize) break
                                continue
                            }
                            if (selected.first == 3) {
                                break
                            }
                            @Suppress("UNCHECKED_CAST")
                            val pair = selected.second as? Pair<InboundStream, CompletableDeferred<Unit>> ?: break
                            val (stream, streamDone) = pair
                            var group = "single"
                            val job = launch(Dispatchers.IO) {
                                val hdrBuf = ByteArray(BLOCK_HEADER_LEN)
                                var hdrFilled = 0
                                var curOffset = -1L
                                var curLen = 0
                                var curWritten = 0
                                val receivedByPath = mutableMapOf<String, Long>()
                                try {
                                    stream.readTo(object : OutputStream() {
                                        override fun write(b: Int) = error("Expected a chunk")
                                        override fun write(b: ByteArray, off: Int, len: Int) {
                                            if (len > DEFAULT_STREAM_CHUNK_SIZE) {
                                                val msg = "File transfer exceeded receive limit"
                                                failure.set(msg)
                                                error(msg)
                                            }
                                            var pos = off
                                            val endPos = off + len
                                            while (pos < endPos) {
                                                if (curOffset < 0L) {
                                                    val needHdr = BLOCK_HEADER_LEN - hdrFilled
                                                    val take = minOf(needHdr, endPos - pos)
                                                    System.arraycopy(b, pos, hdrBuf, hdrFilled, take)
                                                    pos += take
                                                    hdrFilled += take
                                                    if (hdrFilled < BLOCK_HEADER_LEN) break
                                                    val decoded = decodeBlockHeader(hdrBuf, 0) ?: error("Invalid header")
                                                    val blkOff = decoded.first
                                                    val blkLen = decoded.second
                                                    val end = blkOff + blkLen.toLong()
                                                    if (blkLen <= 0 || blkLen > 8 * 1024 * 1024 ||
                                                        blkOff < 0L || end > totalSize || end > limit
                                                    ) {
                                                        val msg = "File transfer exceeded receive limit"
                                                        failure.set(msg)
                                                        error(msg)
                                                    }
                                                    hdrFilled = 0
                                                    curOffset = blkOff
                                                    curLen = blkLen
                                                    curWritten = 0
                                                    group = stream.currentReadGroup ?: "single"
                                                    tracker.markActive(blkOff, end, group)
                                                }
                                                if (pos >= endPos) break
                                                val toWrite = minOf(endPos - pos, curLen - curWritten)
                                                val bb = ByteBuffer.wrap(b, pos, toWrite)
                                                var writePos = curOffset + curWritten.toLong()
                                                while (bb.hasRemaining()) {
                                                    val writtenN = fc.write(bb, writePos)
                                                    if (writtenN <= 0) error("Short write to part file")
                                                    writePos += writtenN
                                                    lastProgress = System.nanoTime()
                                                }
                                                val actualPath = stream.currentReadGroup ?: "single"
                                                receivedByPath[actualPath] = (receivedByPath[actualPath] ?: 0L) + toWrite
                                                pos += toWrite
                                                curWritten += toWrite
                                                if (curWritten == curLen) {
                                                    val doneOff = curOffset
                                                    val doneLen = curLen
                                                    curOffset = -1L
                                                    curLen = 0
                                                    curWritten = 0

                                                    val now = System.nanoTime()
                                                    val completedOn = receivedByPath.keys.singleOrNull() ?: "mixed"
                                                    tracker.markDone(doneOff, doneOff + doneLen.toLong(), completedOn, now, receivedByPath)
                                                    receivedByPath.clear()
                                                    // Publish a monotonic count after writing the entire range.
                                                    // Both file workers can finish a write at the same time.
                                                    val doneTotal = synchronized(this@Transfer) {
                                                        tracker.totalCompletedBytes().also { bytes = it }
                                                    }
                                                    lastProgress = now
                                                    if (doneTotal >= totalSize) {
                                                        allBytesDone.complete(Unit)
                                                    }

                                                    val prevCp = lastCpFlush.get()
                                                    val prevCpB = lastCpBytes.get()
                                                    if (mf != null && !cancelledExplicitly && !publishing &&
                                                        (now - prevCp >= 250_000_000L || doneTotal - prevCpB >= 4L * 1024L * 1024L) &&
                                                        lastCpFlush.compareAndSet(prevCp, now)
                                                    ) {
                                                        lastCpBytes.set(doneTotal)
                                                        ResumeCheckpointStore.save(
                                                            mf, key.src, channelName, fp, totalSize, tracker.completedRanges(), checkpointName,
                                                        )
                                                    }
                                                    if (onProgress != null) {
                                                        val prevEmit = lastProgEmit.get()
                                                        if (now - prevEmit >= 60_000_000L || doneTotal >= totalSize) {
                                                            if (lastProgEmit.compareAndSet(prevEmit, now)) {
                                                                emitReceiverProgress(onProgress, FileProgress.STAGE_SENDING, tracker, doneTotal)
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    })
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (t: Throwable) {
                                    val isStreamCancel = (t as? ConnektException)?.code == ErrorCode.STREAM_CANCELLED ||
                                        (t.cause as? ConnektException)?.code == ErrorCode.STREAM_CANCELLED
                                    if (!isStreamCancel && fatalErr.compareAndSet(null, t)) {
                                        fatalSignal.complete(Unit)
                                    }
                                } finally {
                                    tracker.clearAllActiveFor(group)
                                    streamDone.complete(Unit)
                                    if (mf != null && !cancelledExplicitly && !publishing && fatalErr.get() == null) {
                                        val ranges = tracker.completedRanges()
                                        if (ranges.isNotEmpty()) {
                                            ResumeCheckpointStore.save(mf, key.src, channelName, fp, totalSize, ranges, checkpointName)
                                        }
                                    }
                                }
                            }
                            workerJobs.add(job)
                        }
                        for (j in workerJobs) {
                            if (withTimeoutOrNull(5_000L) { j.join() } == null) {
                                j.cancel()
                            }
                        }
                        fatalErr.get()?.let { throw it }
                        commitResult ?: error("Timed out waiting for file commit")
                    }

                    failure.set("File size or SHA-256 mismatch")
                    val completedNow = tracker.totalCompletedBytes()
                    check(completedNow == totalSize && resultDigest.size == totalSize) { failure.get() }
                    failure.set("Could not sync file to storage")
                    fc.force(true)
                    resultDigest
                }

                emitReceiverProgress(onProgress, FileProgress.STAGE_CONFIRMING, tracker, totalSize)
                val verificationContext = currentCoroutineContext()
                val (hashedLen, actualHash) = sha256File(pf) { count ->
                    verificationContext.ensureActive()
                    locallyVerified = count
                    lastProgress = System.nanoTime()
                }
                failure.set("File size or SHA-256 mismatch")
                check(hashedLen == totalSize && actualHash == claimed.hash) { failure.get() }
                currentCoroutineContext().ensureActive()
                synchronized(this) {
                    check(result == null && session.fileGeneration == key.generation)
                    publishing = true
                }
                val (saved, displayName) = withFileStorageErrors { publishVerified(pf) }
                mf?.delete()
                if (pf.exists()) pf.delete()
                finish(
                    status("saved").put("id", key.id).put("name", displayName)
                        .put("size", totalSize).put("sha256", actualHash),
                )
                emitReceiverProgress(onProgress, FileProgress.STAGE_SAVED, tracker, totalSize)
                return saved
            } catch (e: Exception) {
                val failureMsg = failure.get()
                session.logger.warn(
                    "FileReceiver",
                    "Multipath failed (failure='$failureMsg'): ${e.javaClass.simpleName}: ${e.message}",
                )
                if (resumable && !cancelledExplicitly && failureMsg != "File size or SHA-256 mismatch" &&
                    failureMsg != "File transfer exceeded receive limit"
                ) {
                    val tr = trackerRef.get()
                    val mf = metaFile
                    if (tr != null && mf != null) {
                        val ranges = tr.completedRanges()
                        if (ranges.isNotEmpty()) {
                            ResumeCheckpointStore.save(mf, key.src, channelName, fp, totalSize, ranges, checkpointName)
                            preserveCheckpoint = true
                        }
                    }
                }
                val storage = storageCode(e)
                if (storage != null) {
                    finish(status("failed", storage.wireName))
                    throw ConnektException(storage, storage.wireName, e)
                }
                finish(status(if (accepted) "failed" else "rejected", failureMsg))
                throw e
            } finally {
                try {
                    if (!preserveCheckpoint) {
                        partFile?.delete()
                        metaFile?.delete()
                    }
                } finally {
                    try { checkpointLease?.close() } finally { writingCheckpoint = false }
                }
            }
        }

        private fun publishUnique(temp: File, selected: String, autoName: Boolean, atomic: Boolean): File {
            for (i in 0..999) {
                val targetName = collisionFileName(selected, i)
                val target = File(temp.parentFile, targetName)
                val saved = try {
                    link(temp, target)
                } catch (_: AtomicPublicationUnavailable) {
                    if (atomic) storageFailure(ErrorCode.STORAGE_UNSUPPORTED)
                    copyToUnused(temp, target)
                }
                if (saved) return target
                check(autoName) { "File already exists" }
            }
            error("Too many name collisions")
        }
    }
}
