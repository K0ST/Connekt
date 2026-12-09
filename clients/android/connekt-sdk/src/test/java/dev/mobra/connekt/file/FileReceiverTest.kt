package dev.mobra.connekt.file

import dev.mobra.connekt.AdvancedConfig
import dev.mobra.connekt.ConnektConfig
import dev.mobra.connekt.ConnektException
import dev.mobra.connekt.ErrorCode
import dev.mobra.connekt.InboundStream
import dev.mobra.connekt.IncomingFile
import dev.mobra.connekt.NoopConnektLogger
import dev.mobra.connekt.Payload
import dev.mobra.connekt.internal.abortFileWorker
import dev.mobra.connekt.internal.FILE_CHANNEL_PREFIX
import dev.mobra.connekt.internal.FILE_WINDOW
import dev.mobra.connekt.internal.FileQueue
import dev.mobra.connekt.internal.FileReceiver
import dev.mobra.connekt.internal.LocalIdentity
import dev.mobra.connekt.internal.RESUME_MIN_FILE_BYTES
import dev.mobra.connekt.internal.SessionManager
import dev.mobra.connekt.internal.encodeBlockHeader
import dev.mobra.connekt.internal.fileRequestBytes
import dev.mobra.connekt.internal.sha256Hex
import dev.mobra.connekt.internal.validFileId
import dev.mobra.connekt.internal.validFileName
import dev.mobra.connekt.internal.validateFileMeta
import dev.mobra.connekt.protocol.IncomingRequest
import dev.mobra.connekt.protocol.TransportKind
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.nio.file.FileAlreadyExistsException
import java.nio.file.Files
import java.security.MessageDigest

class FileReceiverTest {
    @get:Rule val tmp = TemporaryFolder()
    private val session by lazy {
        SessionManager(
            LocalIdentity("p", "d", "app", "App", "process", 1, "model", "vendor", "15"),
            ConnektConfig(advanced = AdvancedConfig(logger = NoopConnektLogger)), emptyList(), fileRoot = tmp.root,
        )
    }
    private val name = "example.bin"
    private val channel = FILE_CHANNEL_PREFIX + "inbox"

    private fun receiver(timeout: Long = 5_000) = FileReceiver(session, { source, destination ->
        try {
            Files.createLink(destination.toPath(), source.toPath())
            true
        } catch (_: FileAlreadyExistsException) {
            false
        }
    }, timeout)
    private lateinit var inbox: FileReceiver

    @Before fun start() {
        session.start()
        inbox = receiver()
    }
    @After fun stop() = session.stop()

    private suspend fun command(
        op: String, data: ByteArray? = null, src: String = "pc", attempt: String = "test",
        filename: String = name, meta: Any? = null, id: String = "file1", wireChannel: String = channel,
        commitSize: Long? = null,
        handler: suspend (IncomingFile) -> Unit = { it.saveTo(tmp.root) },
    ): JSONObject {
        val body = JSONObject().put("op", op).put("id", id).put("attempt", attempt)
            .put("name", filename).put("size", data?.size ?: JSONObject.NULL).put("mime", JSONObject.NULL)
        if (meta != null) body.put("meta", meta)
        if (op == "commit") {
            val digest = MessageDigest.getInstance("SHA-256")
            digest.update(checkNotNull(data))
            body.put("sha256", digest.sha256Hex())
            if (commitSize != null) body.put("size", commitSize)
        }
        return inbox.request(IncomingRequest(1, src, wireChannel, Payload.of(body.toString())), handler).jsonObject()
    }

    private fun stream(src: String = "pc", attempt: String = "test") = InboundStream(
        2, src, channel, mapOf("file" to "1", "id" to "file1", "attempt" to attempt),
        Channel(16), { _, _, _ -> },
    )

    private suspend fun awaitDone(data: ByteArray): JSONObject {
        var reply = command("commit", data)
        withTimeout(2_000) {
            while (reply.getString("status") == "receiving") {
                delay(5)
                reply = command("commit", data)
            }
        }
        return reply
    }

    private suspend fun awaitClean() = withTimeout(2_000) {
        while (tmp.root.listFiles().orEmpty().any { it.name.endsWith(".part") }) delay(5)
    }

    @Test fun portableNamesAndFileIdentitiesCountUtf8Bytes() = runBlocking {
        val nameLimit = "\u56fe".repeat(85)
        val idLimit = "\ud83d\udcf7".repeat(64)
        assertTrue(validFileName(nameLimit))
        assertTrue(validFileId(idLimit))
        assertTrue(validFileId("\u001c"))
        for (value in listOf(idLimit + "a", "\u56fe".repeat(100), "\u3000", "\u0085", "\ud800")) {
            assertFalse(validFileId(value))
        }
        for (value in listOf("cOn.txt", "PRN", "aUx.bin", "Nul", "COM1", "lPT9.tar.gz", "\u3000",
            nameLimit + "a", "name.", "name ", "a\u001fb", "a\u007fb", "a\u009fb", "a\ud800")) {
            assertFalse(validFileName(value))
        }
        for (value in listOf(".con", "com0", "COM10.txt", "lpt1a", "console.txt", "a\u200db")) {
            assertTrue(validFileName(value))
        }
        val called = mutableListOf<String>()
        val handler: suspend (IncomingFile) -> Unit = { called.add(it.id); it.reject() }
        val over = idLimit + "x"
        assertEquals("failed", command("offer", id = over, handler = handler).getString("status"))
        assertEquals("failed", command("offer", attempt = over, handler = handler).getString("status"))
        assertEquals("rejected", command("offer", filename = "CON.txt", handler = handler).getString("status"))
        command("offer", id = idLimit, attempt = idLimit, filename = nameLimit, handler = handler)
        assertEquals(listOf(idLimit), called)
    }

    @Test fun cachedSaveRejectsAnotherAttemptButKeepsOtherPeersAndChannelsIndependent() = runBlocking {
        val data = byteArrayOf(1)
        assertEquals("accepted", command("offer", data).getString("status"))
        inbox.stream(stream().apply { tryEnqueueChunk(data); completeEof() })
        val saved = awaitDone(data)
        assertEquals("saved", saved.getString("status"))
        assertEquals("failed", command("commit", data, commitSize = 0L).getString("status"))
        assertEquals("failed", command("commit", byteArrayOf(2)).getString("status"))
        assertEquals(saved.toString(), command("commit", data).toString())
        val retry = command("offer", data, attempt = "retry")
        assertEquals("rejected", retry.getString("status"))
        assertEquals("File ID already saved", retry.getString("reason"))
        val other = FILE_CHANNEL_PREFIX + "other"
        assertEquals("accepted", command("offer", data, wireChannel = other).getString("status"))
        assertEquals("rejected", command("offer", data, attempt = "retry").getString("status"))
        command("cancel", wireChannel = other)
        assertEquals("accepted", command("offer", data, src = "other").getString("status"))
        command("cancel", src = "other")
        awaitClean()
        assertEquals(listOf(name), tmp.root.list().orEmpty().toList())
        assertArrayEquals(data, File(tmp.root, name).readBytes())
    }

    @Test fun defaultInboxReturnsVerifiedFileAndKeepsMetadataOutOfStreamFields() = runBlocking {
        val metadata = mapOf("projectId" to "10086", "usage" to "avatar",
            "note" to "\u6765\u81ea\u7535\u8111 \ud83d\udcf7", "id" to "local", "file" to "avatar",
            "attempt" to "other", "path" to "../untrusted")
        val saved = CompletableDeferred<File>()
        val bytes = byteArrayOf(4, 5, 6)
        val offer = command("offer", bytes, meta = JSONObject(metadata)) {
            assertEquals(metadata, it.meta)
            assertEquals("file1", it.id)
            saved.complete(it.save(maxBytes = 3))
        }
        assertEquals("accepted", offer.getString("status"))
        assertEquals("failed", command("offer", bytes, meta = JSONObject()).getString("status"))
        inbox.stream(stream().apply { tryEnqueueChunk(bytes); completeEof() })
        val reply = awaitDone(bytes)
        assertEquals("saved", reply.getString("status"))
        val received = withTimeout(2_000) { saved.await() }
        assertEquals(File(tmp.root, "connekt/inbox/$name").canonicalFile, received)
        assertArrayEquals(bytes, received.readBytes())
        assertFalse(reply.toString().contains("inbox"))
    }

    @Test fun exactPathReturnsFileAndOnlyItsNameAppearsOnTheWire() = runBlocking {
        val target = File(tmp.root, "private/sub/local.dat")
        val saved = CompletableDeferred<File>()
        assertEquals("accepted", command("offer") {
            assertTrue(it.meta.isEmpty())
            saved.complete(it.saveAs(target))
        }.getString("status"))
        inbox.stream(stream().apply { completeEof() })
        val reply = awaitDone(byteArrayOf())
        assertEquals("saved", reply.getString("status"))
        assertEquals(target.name, reply.getString("name"))
        assertFalse(reply.toString().contains("private"))
        assertEquals(target.canonicalFile, withTimeout(2_000) { saved.await() })
        assertTrue(target.isFile)
    }

    @Test fun rejectMalformedOrOversizeMetadataBeforeCallingHandler() = runBlocking {
        var calls = 0
        for (invalid in listOf(JSONObject.NULL, "string", org.json.JSONArray(), JSONObject().put("k", 1),
            JSONObject().put("k", JSONObject.NULL), JSONObject().put("k", "a".repeat(8185)))) {
            assertEquals("rejected", command("offer", meta = invalid) { calls++ }.getString("status"))
        }
        assertEquals(0, calls)
        val boundary = "\ud83d\udcf7".repeat(2046)
        val reply = command("offer", meta = JSONObject().put("k", boundary)) {
            calls++
            assertEquals(boundary, it.meta["k"])
            it.reject()
        }
        assertEquals("rejected", reply.getString("status"))
        assertEquals(1, calls)
    }

    @Test fun metadataCountsJsonEscapesAndUtf8AndTakesASnapshot() {
        val original = mutableMapOf("k" to "/".repeat(8184))
        val copy = validateFileMeta(original)
        original.clear()
        assertEquals(8184, copy.getValue("k").length)
        assertEquals(4092, validateFileMeta(mapOf("k" to "\"".repeat(4092))).getValue("k").length)
        for (invalid in listOf(mapOf("k" to "\n".repeat(4093)), mapOf("k" to "\u0000".repeat(1365)),
            mapOf("k" to "\ud83d\udcf7".repeat(2047)), mapOf("k" to "\ud800"), mapOf(3 to "n"))) {
            assertTrue(runCatching { validateFileMeta(invalid) }.isFailure)
        }
    }

    @Test fun compactOffersWith8192ByteMetadataPreserveEscapedBackslashesAndSlashes() {
        val escaped = "\\/".repeat(8184)
        val encoded = """{"op":"offer","meta":{"k":"$escaped"}}"""
        assertTrue(encoded.toByteArray().size > 16384)
        val compact = fileRequestBytes(encoded)
        assertEquals("/".repeat(8184), JSONObject(String(compact)).getJSONObject("meta").getString("k"))
        for (text in listOf("""{"x":"\\/"}""", """{"x":"\\\/"}""", """{"x":"a\/b"}""")) {
            assertEquals(JSONObject(text).getString("x"), JSONObject(String(fileRequestBytes(text))).getString("x"))
        }
        assertEquals(16384, fileRequestBytes("a".repeat(16384)).size)
        assertTrue(runCatching { fileRequestBytes("a".repeat(16385)) }.isFailure)
    }

    @Test fun oversizedRequestDoesNotReachHandler() = runBlocking {
        var called = false
        val payload = JSONObject().put("op", "offer").put("id", "file1").put("attempt", "test")
            .put("name", name).put("mime", "a".repeat(16384))
        val req = IncomingRequest(1, "pc", channel, Payload.of(payload.toString()))
        val response = inbox.request(req) { called = true }.jsonObject()
        assertEquals("failed", response.getString("status"))
        assertFalse(called)
    }

    @Test fun storageFailuresReturnStableCodesWithoutLocalPaths() = runBlocking {
        val path = "/private/secret/location"
        val failures = listOf(
            SecurityException(path) to ErrorCode.PERMISSION_DENIED,
            IOException("$path ENOSPC") to ErrorCode.INSUFFICIENT_STORAGE,
            FileNotFoundException(path) to ErrorCode.DESTINATION_UNAVAILABLE,
            UnsupportedOperationException(path) to ErrorCode.STORAGE_UNSUPPORTED,
        )
        for ((failure, code) in failures) {
            inbox = FileReceiver(session, { _, _ -> throw failure })
            val local = CompletableDeferred<ConnektException>()
            val offer = command("offer") {
                try {
                    it.saveTo(tmp.root)
                } catch (e: ConnektException) {
                    local.complete(e)
                }
            }
            assertEquals("accepted", offer.getString("status"))
            inbox.stream(stream().apply { completeEof() })
            val reply = awaitDone(byteArrayOf())
            assertEquals("failed", reply.getString("status"))
            assertEquals(code.wireName, reply.getString("reason"))
            assertFalse(reply.toString().contains("secret"))
            assertEquals(code, withTimeout(2_000) { local.await() }.code)
            awaitClean()
            assertTrue(tmp.root.list().orEmpty().isEmpty())
        }
    }

    @Test fun saveOnlyAfterCleanEofAndCommitThenReplayReceiptWithoutOverwriting() = runBlocking {
        val original = File(tmp.root, name).apply { writeText("previous") }
        val data = ByteArray(FILE_WINDOW + 37) { it.toByte() }
        val offer = command("offer", data)
        assertEquals("accepted", offer.getString("status"))
        assertEquals(FILE_WINDOW, offer.getInt("window"))
        assertEquals("queued", command("offer", attempt = "other").getString("status"))
        val stream = stream()
        val reader = launch { inbox.stream(stream) }
        for (i in 0 until 4) assertTrue(stream.tryEnqueueChunk(data.copyOfRange(i * 65536, i * 65536 + 65536)))
        withTimeout(2_000) {
            while (command("progress").getLong("bytes") != FILE_WINDOW.toLong()) delay(5)
        }
        assertTrue(stream.tryEnqueueChunk(data.copyOfRange(FILE_WINDOW, data.size)))
        assertEquals("receiving", command("commit", data).getString("status"))
        assertFalse(File(tmp.root, "example (1).bin").exists())
        stream.completeEof()
        reader.join()
        val receipt = awaitDone(data)
        assertEquals("saved", receipt.getString("status"))
        assertEquals("example (1).bin", receipt.getString("name"))
        assertEquals(receipt.toString(), command("commit", data).toString())
        assertEquals("failed", command("commit", byteArrayOf()).getString("status"))
        assertEquals("saved", command("cancel").getString("status"))
        assertEquals("previous", original.readText())
        assertArrayEquals(data, File(tmp.root, receipt.getString("name")).readBytes())
        awaitClean()
        assertEquals(2, tmp.root.list().orEmpty().size)
    }

    @Test fun unsupportedAtomicPublicationLeavesNoVisibleReservation() = runBlocking {
        inbox = FileReceiver(session, { _, _ -> throw dev.mobra.connekt.internal.AtomicPublicationUnavailable(IOException()) },
            copyToUnused = { _, _ -> error("Strict saves must not start a compatibility copy") })
        val data = "verified".toByteArray()
        assertEquals("accepted", command("offer", data) { it.saveToAtomically(tmp.root) }.getString("status"))
        val input = stream().apply { tryEnqueueChunk(data); completeEof() }
        inbox.stream(input)
        val receipt = awaitDone(data)
        assertEquals("failed", receipt.getString("status"))
        assertEquals("STORAGE_UNSUPPORTED", receipt.getString("reason"))
        awaitClean()
        assertFalse(File(tmp.root, name).exists())
    }

    @Test fun compatibilityVolumeKeepsExistingNameAndReturnsOnlyAfterCopy() = runBlocking {
        val existing = File(tmp.root, name).apply { writeText("untouched") }
        inbox = FileReceiver(session, { _, _ -> throw dev.mobra.connekt.internal.AtomicPublicationUnavailable(IOException()) },
            copyToUnused = { source, dest ->
                try { java.nio.file.Files.copy(source.toPath(), dest.toPath()); true }
                catch (_: java.nio.file.FileAlreadyExistsException) { false }
            })
        val data = "verified content".toByteArray()
        assertEquals("accepted", command("offer", data).getString("status"))
        inbox.stream(stream().apply { tryEnqueueChunk(data); completeEof() })
        val receipt = awaitDone(data)
        assertEquals("saved", receipt.getString("status"))
        assertEquals("untouched", existing.readText())
        assertArrayEquals(data, File(tmp.root, receipt.getString("name")).readBytes())
        awaitClean()
    }

    @Test fun explicitNameCollisionsAreRejectedBeforeTransfer() = runBlocking {
        val existing = File(tmp.root, name).apply { writeText("original") }
        val response = command("offer") { it.saveAs(existing) }
        assertEquals("failed", response.getString("status"))
        assertEquals("DESTINATION_UNAVAILABLE", response.getString("reason"))
        assertEquals("original", existing.readText())
        assertEquals(1, tmp.root.list().orEmpty().size)
    }

    @Test fun emptyFileAndUnknownSize() = runBlocking {
        val empty = byteArrayOf()
        assertEquals("accepted", command("offer").getString("status"))
        val input = stream().apply { completeEof() }
        inbox.stream(input)
        assertEquals("saved", awaitDone(empty).getString("status"))
        assertEquals(0L, File(tmp.root, name).length())
    }

    @Test fun corruptedDataAndWrongSendersCannotCommit() = runBlocking {
        assertEquals("accepted", command("offer", byteArrayOf(3)).getString("status"))
        assertEquals("unknown", command("commit", byteArrayOf(3), src = "other").getString("status"))
        val forged = stream(src = "other")
        inbox.stream(forged)
        assertTrue(forged.isFinished)
        val wrongAttempt = stream(attempt = "second")
        inbox.stream(wrongAttempt)
        assertTrue(wrongAttempt.isFinished)
        inbox.stream(stream().apply { tryEnqueueChunk(byteArrayOf(4)); completeEof() })
        assertEquals("failed", awaitDone(byteArrayOf(3)).getString("status"))
        awaitClean()
        assertTrue(tmp.root.list().orEmpty().isEmpty())
    }

    @Test fun refuseUnsafeNamesRejectOversizeAndCleanCancelledTransfers() = runBlocking {
        for (value in listOf("..", "../outside", "/abs", "a\\b", "x\u0000", "  ")) {
            assertEquals("rejected", command("offer", filename = value).getString("status"))
        }
        assertEquals("rejected", command("offer", attempt = "no") { it.reject("No") }.getString("status"))
        assertEquals("rejected", command("offer", byteArrayOf(1, 2), attempt = "big") {
            it.saveTo(tmp.root, maxBytes = 1)
        }.getString("status"))
        assertEquals("accepted", command("offer").getString("status"))
        assertEquals("cancelled", command("cancel").getString("status"))
        awaitClean()
        assertTrue(tmp.root.list().orEmpty().isEmpty())
    }

    @Test fun expiredSessionCancelsPendingSaveDecision() = runBlocking {
        inbox = receiver(30_000)
        val prompted = CompletableDeferred<Unit>()
        val dismissed = CompletableDeferred<Unit>()
        val offer = async {
            command("offer") {
                prompted.complete(Unit)
                try { delay(30_000) } finally { dismissed.complete(Unit) }
            }
        }
        withTimeout(2_000) { prompted.await() }
        session.removeTransport(TransportKind.ADB)
        withTimeout(2_500) {
            assertEquals("cancelled", offer.await().getString("status"))
            dismissed.await()
        }
        assertTrue(tmp.root.list().orEmpty().isEmpty())
        assertEquals("accepted", command("offer").getString("status"))
        assertEquals("cancelled", command("cancel").getString("status"))
        awaitClean()
    }

    @Test fun expiredSessionCleansUpBeforeStreamOpenAndAfterEof() = runBlocking {
        // Both phases used to wait for the full file timeout after the session was gone.
        inbox = receiver(30_000)
        assertEquals("accepted", command("offer").getString("status"))
        assertEquals("accepted", command("offer", src = "other").getString("status"))
        inbox.stream(stream(src = "other").apply { completeEof() })
        assertEquals(2, tmp.root.listFiles().orEmpty().count { it.name.endsWith(".part") })
        val previous = session.fileGeneration
        session.removeTransport(TransportKind.ADB)
        assertTrue(session.fileGeneration != previous)
        awaitClean()
        assertTrue(tmp.root.list().orEmpty().isEmpty())
        assertEquals("accepted", command("offer").getString("status"))
        assertEquals("cancelled", command("cancel").getString("status"))
        awaitClean()
    }

    @Test fun interruptedAndStalledTransfersLeaveNoFile() = runBlocking {
        inbox = receiver(300)
        assertEquals("accepted", command("offer").getString("status"))
        val input = stream()
        input.tryEnqueueChunk(byteArrayOf(3))
        withTimeout(2_000) { inbox.stream(input) }
        awaitClean()
        assertTrue(tmp.root.list().orEmpty().isEmpty())
        assertEquals("cancelled", command("progress").getString("status"))
    }

    @Test fun blockedPeerDoesNotHoldOtherPeersAndCancelledQueueEntriesFreeCapacity() = runBlocking {
        val queue = FileQueue()
        val gate = CompletableDeferred<Unit>()
        val blocked = async(start = CoroutineStart.UNDISPATCHED) { queue.run("A") { gate.await() } }
        val queued = List(64) {
            async(start = CoroutineStart.UNDISPATCHED) { queue.run("A") { "resumed" } }
        }
        val error = runCatching { queue.run("A") { error("Should not start") } }.exceptionOrNull()
        assertEquals(ErrorCode.QUEUE_FULL, (error as ConnektException).code)
        queued[0].cancelAndJoin()
        assertEquals("quick", withTimeout(1_000) { queue.run("B") { "quick" } })
        gate.complete(Unit)
        blocked.await()
        for (job in queued.drop(1)) assertEquals("resumed", job.await())
    }

    @Test fun multipathFatalWorkerErrorImmediatelyWakesSelectAndCancelsSiblings() = runBlocking {
        inbox = receiver(30_000)
        val totalSize = RESUME_MIN_FILE_BYTES
        val fp = "fp1:" + "a".repeat(64)
        val body = JSONObject()
            .put("op", "offer")
            .put("id", "mp-fatal-1")
            .put("attempt", "a1")
            .put("name", "big.bin")
            .put("size", totalSize)
            .put("mime", JSONObject.NULL)
            .put("fingerprint", fp)
            .put("multipath", true)
            .put("chunk_size", totalSize.toInt())
        val saveFailed = CompletableDeferred<Throwable>()
        val offerReply = inbox.request(
            IncomingRequest(1, "pc", channel, Payload.of(body.toString())),
        ) { incoming ->
            try {
                incoming.saveTo(tmp.root)
            } catch (t: Throwable) {
                saveFailed.complete(t)
                throw t
            }
        }.jsonObject()
        assertEquals("accepted", offerReply.getString("status"))
        assertTrue(offerReply.optBoolean("multipath", false))

        // Open sibling stream that stays idle (never closes on its own).
        val sibling = InboundStream(
            2,
            "pc",
            channel,
            mapOf("file" to "1", "mp" to "1", "id" to "mp-fatal-1", "attempt" to "a1", "_mp_group" to "usb"),
            Channel(16),
            { _, _, _ -> },
        )
        val siblingJob = launch { inbox.stream(sibling) }

        // Open bad stream sending an out-of-bounds block header (> totalSize).
        val bad = InboundStream(
            4,
            "pc",
            channel,
            mapOf("file" to "1", "mp" to "1", "id" to "mp-fatal-1", "attempt" to "a1", "_mp_group" to "lan"),
            Channel(16),
            { _, _, _ -> },
        )
        bad.tryEnqueueChunk(encodeBlockHeader(0L, totalSize.toInt() + 1024))
        val badJob = launch { inbox.stream(bad) }

        // Must fail immediately (< 2s), NOT hang for the 30s idle timeout.
        withTimeout(2_000) {
            saveFailed.await()
            siblingJob.join()
            badJob.join()
        }
        val progressBody = JSONObject()
            .put("op", "progress")
            .put("id", "mp-fatal-1")
            .put("attempt", "a1")
        val statusReply = inbox.request(
            IncomingRequest(2, "pc", channel, Payload.of(progressBody.toString())),
        ) { it.reject() }.jsonObject()
        assertEquals("failed", statusReply.getString("status"))
        assertEquals("File transfer exceeded receive limit", statusReply.getString("reason"))
    }
    @Test fun slowBlockFromSurvivingStreamCompletesAfterSiblingTimesOut() = runBlocking {
        inbox = receiver(500)
        val blockSize = 256 * 1024
        val body = JSONObject().put("op", "offer").put("id", "file1").put("attempt", "test")
            .put("name", name).put("size", blockSize).put("fingerprint", "fp1:" + "a".repeat(64))
            .put("multipath", true).put("chunk_size", blockSize)
        val physicalStats = CompletableDeferred<Map<String, dev.mobra.connekt.PathTransferStats>>()
        val reply = inbox.request(IncomingRequest(1, "pc", channel, Payload.of(body.toString()))) {
            it.saveTo(tmp.root, onProgress = { progress ->
                if (progress.stage == "saved") physicalStats.complete(progress.byPath)
            })
        }.jsonObject()
        assertTrue(reply.optBoolean("multipath"))
        val input = InboundStream(2, "pc", channel,
            mapOf("file" to "1", "mp" to "1", "id" to "file1", "attempt" to "test", "_mp_group" to "usb"),
            Channel(16), { _, _, _ -> })
        val work = launch { inbox.stream(input) }
        val failedPath = InboundStream(4, "pc", channel, input.meta + ("_mp_group" to "lan"),
            Channel(16), { _, _, _ -> })
        val failedWorker = launch { inbox.stream(failedPath) }
        val writer = dev.mobra.connekt.OutboundStream(3, channel,
            writeChunkFn = { _, _ -> }, tryWriteChunksFn = { _, _ -> false },
            closeFn = { _, code, reason -> failedPath.fail(ConnektException(requireNotNull(code), requireNotNull(reason))) })
        writer.abortFileWorker(ConnektException(ErrorCode.TIMEOUT, "write timeout"))
        withTimeout(2000) { failedWorker.join() }
        assertTrue(input.tryEnqueueChunk(encodeBlockHeader(0L, blockSize), "lan"))
        val data = ByteArray(blockSize) { 7 }
        repeat(16) {
            val physical = if (it < 12) "lan" else "usb"
            assertTrue(input.tryEnqueueChunk(data.copyOfRange(it * 16_384, (it + 1) * 16_384), physical))
            delay(45)
        }
        input.completeEof()
        val saved = awaitDone(data)
        assertEquals("saved", saved.getString("status"))
        assertArrayEquals(data, File(tmp.root, name).readBytes())
        work.join()
        val counts = withTimeout(2000) { physicalStats.await() }
        assertEquals(12L * 16_384L, counts.getValue("lan").bytes)
        assertEquals(4L * 16_384L, counts.getValue("usb").bytes)
    }
    @Test fun defaultUsbPermissionProxyDelegatesToTheActiveInstance() {
        val klass = dev.mobra.connekt.ConnektClient::class.java
        val ctor = klass.declaredConstructors.first { it.parameterCount == 5 }
        ctor.isAccessible = true
        val client = ctor.newInstance(session, ConnektConfig(), null, emptyList<Any>(), null) as dev.mobra.connekt.ConnektClient
        var calls = 0
        val recorder = dev.mobra.connekt.TransportController(
            readTimeoutMsProvider = { 1000 }, replaceFn = {}, removeFn = {}, requestUsbPermissionFn = { calls++; true }
        )
        val controller = klass.getDeclaredField("transports").apply { isAccessible = true }
        controller.set(client, recorder)
        val singleton = klass.getDeclaredField("defaultInstance").apply { isAccessible = true }
        val previous = singleton.get(null)
        try {
            singleton.set(null, client)
            assertTrue(client.transports.requestUsbAccessoryPermission())
            assertTrue(dev.mobra.connekt.ConnektClient.transports.requestUsbAccessoryPermission())
            assertEquals(2, calls)
        } finally { singleton.set(null, previous) }
    }

    @Test fun numberedFilenamesStayWithinTheWireAndFilesystemByteLimit() {
        val names = listOf("a".repeat(255), "\u56fe".repeat(83) + ".txt", "a." + "\u754c".repeat(84), "\uD83D\uDEF6".repeat(63))
        for (name in names) {
            val numbered = dev.mobra.connekt.internal.collisionFileName(name, 2)
            assertTrue(validFileName(numbered))
            assertTrue(numbered.contains("(2)"))
            assertTrue(numbered != dev.mobra.connekt.internal.collisionFileName(name, 1))
        }
    }

    @Test fun competingReceiversCannotOpenOrSweepAnActiveCheckpoint() = runBlocking {
        val total = 512 * 1024L
        val block = 256 * 1024L
        val fp = "fp1:" + "c".repeat(64)
        val first = receiver()
        val second = receiver()
        val store = dev.mobra.connekt.internal.ResumeCheckpointStore
        val (part, meta) = store.checkpointFiles(tmp.root, "pc", "inbox", fp, total, name)
        val bytes = ByteArray(block.toInt()) { (it * 7).toByte() }
        part.writeBytes(bytes)
        store.save(meta, "pc", "inbox", fp, total, listOf(0L to block), name)
        suspend fun ask(target: FileReceiver, op: String, attempt: String, exited: CompletableDeferred<Unit>? = null): JSONObject {
            val body = JSONObject().put("op", op).put("id", "file1").put("attempt", attempt)
                .put("name", name).put("size", total).put("fingerprint", fp).put("multipath", true)
            return target.request(IncomingRequest(1, "pc", channel, Payload.of(body.toString()))) { incoming ->
                try { incoming.saveTo(tmp.root) } finally { exited?.complete(Unit) }
            }.jsonObject()
        }
        val released = CompletableDeferred<Unit>()
        assertEquals("accepted", ask(first, "offer", "owner", released).getString("status"))
        val conflict = ask(second, "offer", "contender")
        assertEquals("failed", conflict.getString("status"))
        assertEquals("QUEUE_FULL", conflict.getString("reason"))
        store.cleanupExpired(tmp.root, maxAgeMs = -1)
        assertTrue(part.exists() && meta.exists())
        assertArrayEquals(bytes, part.inputStream().use { it.readNBytes(bytes.size) })
        assertEquals("cancelled", ask(first, "interrupt", "owner").getString("status"))
        withTimeout(3000) { released.await() }
        val nextReleased = CompletableDeferred<Unit>()
        val resumed = ask(second, "offer", "retry", nextReleased)
        assertEquals("accepted", resumed.getString("status"))
        assertEquals(block, resumed.getJSONArray("completed_ranges").getJSONArray(0).getLong(1))
        assertEquals("cancelled", ask(second, "cancel", "retry").getString("status"))
        withTimeout(3000) { nextReleased.await() }
        assertFalse(part.exists() || meta.exists())
    }

    @Test fun interruptedAttemptResumesOnlyCommittedBlocksAndSlowVerifierCanReportProgress() = runBlocking {
        inbox = receiver(300)
        val size = RESUME_MIN_FILE_BYTES.toInt()
        val block = size / 2
        val data = ByteArray(size) { it.toByte() }
        suspend fun offer(attempt: String): JSONObject {
            val body = JSONObject().put("op", "offer").put("id", "file1").put("attempt", attempt)
                .put("name", name).put("size", size).put("fingerprint", "fp1:" + "a".repeat(64))
                .put("multipath", true).put("verify_progress_v1", true).put("chunk_size", block)
            return inbox.request(IncomingRequest(1,"pc",channel,Payload.of(body.toString()))) { it.saveTo(tmp.root) }.jsonObject()
        }
        suspend fun deliver(attempt: String, offset: Int) {
            val source = InboundStream(2, "pc", channel,
                mapOf("file" to "1", "mp" to "1", "id" to "file1", "attempt" to attempt), Channel(16), { _, _, _ -> })
            source.tryEnqueueChunk(encodeBlockHeader(offset.toLong(), block))
            for (pos in offset until offset + block step 32_768) {
                source.tryEnqueueChunk(data.copyOfRange(pos, pos + 32_768), "lan")
            }
            source.completeEof()
            inbox.stream(source)
        }
        assertTrue(offer("first").getBoolean("verify_progress_v1"))
        deliver("first", 0)
        assertEquals("cancelled", command("interrupt", attempt = "first").getString("status"))
        val accepted = withTimeout(2000) {
            var reply = offer("test")
            while (reply.optString("status") == "queued") { delay(10); reply = offer("test") }
            reply
        }
        assertEquals(2L * 1024 * 1024, accepted.getLong("receiver_window"))
        assertEquals(block.toLong(), accepted.getJSONArray("completed_ranges").getJSONArray(0).getLong(1))
        assertEquals(block.toLong(), command("progress").getLong("bytes"))
        deliver("test", 0)
        assertEquals(block.toLong(), command("progress").getLong("bytes"))
        deliver("test", block)
        assertEquals(data.size.toLong(), command("progress").getLong("bytes"))
        for (count in 1..12) {
            delay(80)
            val body = JSONObject().put("op","progress").put("id","file1").put("attempt","test")
                .put("verified_bytes", count * 8192L)
            val progress = inbox.request(IncomingRequest(2,"pc",channel,Payload.of(body.toString()))) { it.reject() }.jsonObject()
            assertEquals("receiving", progress.getString("status"))
        }
        assertEquals("saved", awaitDone(data).getString("status"))
        assertArrayEquals(data, File(tmp.root, name).readBytes())
    }

    @Test fun incomingFileExposesChannelNameAndSaveAtomicallyUsesDefaultInboxWithNoClobber() = runBlocking {
        val inboxDir = File(tmp.root, "connekt/inbox").apply { mkdirs() }
        val existing = File(inboxDir, name).apply { writeText("existing") }
        val data = "atomic-default-inbox".toByteArray()
        val observedChannel = CompletableDeferred<String>()
        val stages = java.util.concurrent.CopyOnWriteArrayList<String>()
        val saved = CompletableDeferred<File>()

        val customChannel = FILE_CHANNEL_PREFIX + "photos"
        val offer = command("offer", data, wireChannel = customChannel) { incoming ->
            observedChannel.complete(incoming.channel)
            saved.complete(
                incoming.saveAtomically(maxBytes = data.size.toLong()) { progress ->
                    stages.add(progress.stage)
                },
            )
        }
        assertEquals("accepted", offer.getString("status"))
        val inStream = InboundStream(
            2,
            "pc",
            customChannel,
            mapOf("file" to "1", "id" to "file1", "attempt" to "test"),
            Channel(16),
            { _, _, _ -> },
        )
        inStream.tryEnqueueChunk(data)
        inStream.completeEof()
        inbox.stream(inStream)

        var reply = command("commit", data, wireChannel = customChannel)
        withTimeout(2_000) {
            while (reply.getString("status") == "receiving") {
                delay(5)
                reply = command("commit", data, wireChannel = customChannel)
            }
        }
        assertEquals("saved", reply.getString("status"))
        assertEquals("photos", withTimeout(2_000) { observedChannel.await() })
        val savedFile = withTimeout(2_000) { saved.await() }
        assertEquals(File(inboxDir, "example (1).bin").canonicalFile, savedFile)
        assertEquals("existing", existing.readText())
        assertArrayEquals(data, savedFile.readBytes())
        assertEquals(
            listOf(
                dev.mobra.connekt.FileProgress.STAGE_SENDING,
                dev.mobra.connekt.FileProgress.STAGE_CONFIRMING,
                dev.mobra.connekt.FileProgress.STAGE_SAVED,
            ),
            stages.distinct(),
        )
    }

    @Test fun saveAtomicallyFailsWithStorageUnsupportedWithoutCompatibilityCopy() = runBlocking {
        inbox = FileReceiver(
            session,
            { _, _ -> throw dev.mobra.connekt.internal.AtomicPublicationUnavailable(IOException()) },
            copyToUnused = { _, _ -> error("saveAtomically must not fall back to copyToUnused") },
        )
        val data = "strict-atomic".toByteArray()
        val localError = CompletableDeferred<ConnektException>()
        val offer = command("offer", data) { incoming ->
            assertEquals("inbox", incoming.channel)
            try {
                incoming.saveAtomically()
            } catch (e: ConnektException) {
                localError.complete(e)
            }
        }
        assertEquals("accepted", offer.getString("status"))
        inbox.stream(stream().apply { tryEnqueueChunk(data); completeEof() })
        val receipt = awaitDone(data)
        assertEquals("failed", receipt.getString("status"))
        assertEquals(ErrorCode.STORAGE_UNSUPPORTED.wireName, receipt.getString("reason"))
        assertEquals(ErrorCode.STORAGE_UNSUPPORTED, withTimeout(2_000) { localError.await() }.code)
        val inboxDir = File(tmp.root, "connekt/inbox")
        assertFalse(File(inboxDir, name).exists())
    }
}
