import Foundation
import XCTest
#if canImport(CryptoKit)
import CryptoKit
#endif
@testable import ConnektClient

/// Category 3: Stream data integrity (`OutboundStream.tryWrite` atomicity - C2) and bounded
/// inbound backpressure / explicit error propagation (`InboundStream` - M2-iOS).
final class StreamIntegrityBackpressureTests: XCTestCase {
    private final class GatedLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64 = 1
        let kind: TransportKind = .usbmux
        private let lock = NSLock()
        private var openState = true
        private var paused = true
        private var startedCount = 0
        private var recorded: [Frame] = []
        private var startWaiters: [(Int, CheckedContinuation<Void, Never>)] = []
        private var writeGates: [CheckedContinuation<Void, Error>] = []

        var isOpen: Bool { lock.withLock { openState } }
        var frames: [Frame] { lock.withLock { recorded } }

        func sendFrame(_ frame: Frame) throws {
            lock.withLock { recorded.append(frame) }
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            let (readyWaiters, shouldWait): ([CheckedContinuation<Void, Never>], Bool) = lock.withLock {
                startedCount += 1
                let matched = startWaiters.filter { startedCount >= $0.0 }
                startWaiters.removeAll { startedCount >= $0.0 }
                return (matched.map(\.1), paused)
            }

            for w in readyWaiters { w.resume() }

            if shouldWait {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    var resumeOk = false
                    var closedNow = false
                    lock.lock()
                    if !openState {
                        closedNow = true
                    } else if !paused {
                        resumeOk = true
                    } else {
                        writeGates.append(cont)
                    }
                    lock.unlock()
                    if closedNow {
                        cont.resume(throwing: ConnektError(.peerOffline, "link closed"))
                    } else if resumeOk {
                        cont.resume()
                    }
                }
            }
            lock.withLock { recorded.append(frame) }
        }

        func waitUntilWriteStarted(count: Int) async {
            await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                var ready = false
                lock.lock()
                if startedCount >= count {
                    ready = true
                } else {
                    startWaiters.append((count, cont))
                }
                lock.unlock()
                if ready { cont.resume() }
            }
        }

        func releaseAll() {
            let gates: [CheckedContinuation<Void, Error>] = lock.withLock {
                paused = false
                let out = writeGates
                writeGates.removeAll()
                return out
            }
            for g in gates { g.resume() }
        }

        func close() {
            let gates: [CheckedContinuation<Void, Error>] = lock.withLock {
                openState = false
                let out = writeGates
                writeGates.removeAll()
                return out
            }
            for g in gates { g.resume(throwing: ConnektError(.peerOffline, "link closed")) }
        }
    }

    private final class UpstreamTerminationRecorder: @unchecked Sendable {
        private let lock = NSLock()
        private var events: [(UInt32, ErrorCode, String)] = []

        func record(streamId: UInt32, code: ErrorCode, reason: String) {
            lock.withLock { events.append((streamId, code, reason)) }
        }

        var recorded: [(UInt32, ErrorCode, String)] {
            lock.withLock { events }
        }
    }

    func testConcurrentWritesStayContiguousAndCloseFollowsAcceptedWrites() async throws {
        let link = GatedLink()
        defer { link.releaseAll() }
        let stream = OutboundStream(
            streamId: 1, channel: "file", chunkSize: 1024,
            writeChunkFn: { id, data in
                try await link.sendFrameAsync(Frame(type: .streamChunk, streamId: id, payload: data))
            },
            tryWriteChunksFn: { _, _ in true },
            closeFn: { id, _, _ in try? link.sendFrame(Frame(type: .streamClose, streamId: id)) }
        )
        let first = Task { try await stream.write(Data(repeating: 1, count: 2048)) }
        await link.waitUntilWriteStarted(count: 1)
        let second = Task { try await stream.write(Data(repeating: 2, count: 2048)) }
        let cancelled = Task { try await stream.write(Data([3])) }
        let deadline = Date().addingTimeInterval(2)
        while stream.pendingWriterCount < 2 && Date() < deadline {
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTAssertEqual(stream.pendingWriterCount, 2)
        cancelled.cancel()
        XCTAssertEqual(stream.pendingWriterCount, 1)
        XCTAssertFalse(stream.tryWrite(Data([4])))
        stream.close()
        XCTAssertTrue(stream.isClosed)
        XCTAssertTrue(link.frames.isEmpty)
        link.releaseAll()
        do {
            try await cancelled.value
            XCTFail("A cancelled writer must leave the queue")
        } catch is CancellationError {}
        try await first.value
        try await second.value
        XCTAssertEqual(link.frames.compactMap { $0.payload.first }, [1, 1, 2, 2])
        XCTAssertEqual(link.frames.map(\.type), [.streamChunk, .streamChunk, .streamChunk, .streamChunk, .streamClose])
    }

    #if os(macOS)
    func testLargeFileWithFastWriterKeepsBuffersBoundedAndCountsTheFinalBytes() async throws {
        // An APFS sparse file exercises the signed 32-bit boundary without writing 2 GiB.
        let size: Int64 = 2_147_483_653
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data().write(to: file, options: .withoutOverwriting)
        defer { try? FileManager.default.removeItem(at: file) }
        let handle = try FileHandle(forWritingTo: file)
        try handle.truncate(atOffset: UInt64(size))
        try handle.close()

        let stream = OutboundStream(
            streamId: 1, channel: "file",
            writeChunkFn: { _, data in
                // No await here: the caller cannot rely on suspension to drain temporary buffers.
                XCTAssertLessThanOrEqual(data.count, defaultStreamChunkSize)
            },
            tryWriteChunksFn: { _, _ in false },
            closeFn: { _, _, _ in }
        )
        var before = rusage()
        var after = rusage()
        XCTAssertEqual(getrusage(RUSAGE_SELF, &before), 0)
        let written = try await stream.writeFrom(fileURL: file)
        XCTAssertEqual(getrusage(RUSAGE_SELF, &after), 0)
        XCTAssertEqual(written, size)
        // Allow ample room for the test runner, while catching retention of every read buffer.
        XCTAssertLessThan(after.ru_maxrss - before.ru_maxrss, 256 * 1024 * 1024)
    }
    #endif

    func testFileWriteFailureAbortsOnlyOnceAndPreservesTheOriginalError() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        try Data(repeating: 1, count: 2048).write(to: file)
        for cancelled in [false, true] {
            let recorder = UpstreamTerminationRecorder()
            let stream = OutboundStream(
                streamId: 7,
                channel: "file",
                writeChunkFn: { _, _ in
                    if cancelled { throw CancellationError() }
                    throw ConnektError(.peerOffline, "lost connection")
                },
                tryWriteChunksFn: { _, _ in false },
                closeFn: { id, code, reason in
                    recorder.record(streamId: id, code: code ?? .internalError, reason: reason ?? "")
                }
            )
            do {
                try await stream.writeFrom(fileURL: file)
                XCTFail("Expected write failure")
            } catch {
                if cancelled {
                    XCTAssertTrue(error is CancellationError)
                } else {
                    XCTAssertEqual((error as? ConnektError)?.code, .peerOffline)
                }
            }
            XCTAssertTrue(stream.isClosed)
            stream.close()
            stream.abort()
            XCTAssertEqual(recorder.recorded.count, 1)
            XCTAssertEqual(recorder.recorded.first?.1, .handlerError)
        }
    }

    // MARK: - C2: OutboundStream.tryWrite Multi-Chunk Atomicity

    func testTryWriteRejectsImpossibleBatchBeforeBuildingIt() {
        let stream = OutboundStream(
            streamId: 1,
            channel: "file",
            writeChunkFn: { _, _ in },
            tryWriteChunksFn: { _, chunks in
                XCTAssertEqual(chunks.count, OutboundScheduler.defaultBulkCapacity)
                return true
            },
            closeFn: { _, _, _ in }
        )
        let limit = OutboundScheduler.defaultBulkCapacity * defaultStreamChunkSize
        XCTAssertTrue(stream.tryWrite(Data(count: limit)))
        XCTAssertFalse(stream.tryWrite(Data(count: limit + 1)))
    }

    func testCancelledFileReadPreservesDestinationAndNotifiesSender() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        try Data([77]).write(to: file)
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(streamId: 2, src: "pc", channel: "file", meta: [:]) {
            recorder.record(streamId: $0, code: $1, reason: $2)
        }
        stream.pushChunk(Data([1, 2, 3]))
        let consumer = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await stream.readTo(fileURL: file)
        }
        do {
            _ = try await consumer.value
            XCTFail("Cancelled read reported success")
        } catch is CancellationError {}
        XCTAssertEqual(try Data(contentsOf: file), Data([77]))
        XCTAssertEqual(recorder.recorded.map { $0.1 }, [.streamCancelled])
        XCTAssertEqual(stream.bufferedByteCount, 0)
    }

    func testFileReadReplacesDestinationOnlyOnCleanEof() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let destination = directory.appendingPathComponent("received.bin")
        try Data([77]).write(to: destination)
        for shouldFail in [true, false] {
            let stream = InboundStream(streamId: 2, src: "pc", channel: "file", meta: [:]) { _, _, _ in
                XCTFail("Remote already closed the stream")
            }
            stream.pushChunk(Data([42, 43]))
            stream.finish(error: shouldFail ? ConnektError(.peerOffline, "disconnected") : nil)
            do {
                let bytes = try await stream.readTo(fileURL: destination)
                XCTAssertFalse(shouldFail)
                XCTAssertEqual(bytes, 2)
            } catch let error as ConnektError {
                XCTAssertTrue(shouldFail)
                XCTAssertEqual(error.code, .peerOffline)
            }
            XCTAssertEqual(try Data(contentsOf: destination), shouldFail ? Data([77]) : Data([42, 43]))
            XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), ["received.bin"])
        }
    }

    func testTryWriteMultiChunkAllOrNothingPreventsDuplicateDataOnRetry() async throws {
        let link = GatedLink()
        let scheduler = OutboundScheduler(highCapacity: 8, bulkCapacity: 4, selectLink: { link })
        scheduler.start()
        defer {
            link.releaseAll()
            scheduler.stop()
        }

        // Fill bulk lane so exactly 2 of 4 slots remain free (1 in-flight + 2 queued padding frames).
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 99, payload: Data([0])), forceBulk: true))
        await link.waitUntilWriteStarted(count: 1)
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 99, payload: Data([1])), forceBulk: true))
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 99, payload: Data([2])), forceBulk: true))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)

        let stream = OutboundStream(
            streamId: 1,
            channel: "file",
            chunkSize: 64 * 1024,
            writeChunkFn: { sid, chunk in
                try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: sid, payload: chunk), forceBulk: true)
            },
            tryWriteChunksFn: { sid, chunks in
                let frames = chunks.map { Frame(type: .streamChunk, streamId: sid, payload: $0) }
                return scheduler.enqueueBestEffortBatch(frames, forceBulk: true)
            },
            closeFn: { _, _, _ in }
        )

        // Build deterministic 256 KiB payload (4 x 64 KiB chunks).
        var payload = Data(count: 256 * 1024)
        for i in 0..<payload.count {
            payload[i] = UInt8((i * 31 + 7) & 0xFF)
        }

        // Only 2 slots free, but payload needs 4 chunks -> MUST reject atomically with ZERO chunks enqueued.
        XCTAssertFalse(stream.tryWrite(payload))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2, "C2: rejected tryWrite must enqueue 0 partial chunks")

        // Drain the link so all 4 bulk slots become available, then retry the exact same payload.
        link.releaseAll()
        let drainDeadline = Date().addingTimeInterval(2.0)
        while link.frames.count < 3 && Date() < drainDeadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        XCTAssertTrue(stream.tryWrite(payload), "retry after space frees must succeed")
        let finishDeadline = Date().addingTimeInterval(2.0)
        while link.frames.filter({ $0.streamId == 1 }).count < 4 && Date() < finishDeadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        let streamChunks = link.frames.filter { $0.streamId == 1 }
        XCTAssertEqual(streamChunks.count, 4, "must contain exactly 4 chunks with zero duplicates")
        let reassembled = streamChunks.reduce(into: Data()) { $0.append($1.payload) }
        XCTAssertEqual(reassembled.count, payload.count)
        XCTAssertEqual(reassembled, payload)
        #if canImport(CryptoKit)
        XCTAssertEqual(SHA256.hash(data: reassembled), SHA256.hash(data: payload))
        #endif
    }

    func testTryWriteExceedingTotalQueueCapacityRejectsCleanlyWhileReliableWriteSucceeds() async throws {
        let link = GatedLink()
        let scheduler = OutboundScheduler(highCapacity: 8, bulkCapacity: 3, selectLink: { link })
        scheduler.start()
        defer {
            link.releaseAll()
            scheduler.stop()
        }

        let stream = OutboundStream(
            streamId: 3,
            channel: "file",
            chunkSize: 64 * 1024,
            writeChunkFn: { sid, chunk in
                try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: sid, payload: chunk), forceBulk: true)
            },
            tryWriteChunksFn: { sid, chunks in
                let frames = chunks.map { Frame(type: .streamChunk, streamId: sid, payload: $0) }
                return scheduler.enqueueBestEffortBatch(frames, forceBulk: true)
            },
            closeFn: { _, _, _ in }
        )

        var payload = Data(count: 256 * 1024) // 4 chunks > bulkCapacity (3)
        for i in 0..<payload.count { payload[i] = UInt8(i & 0xFF) }

        XCTAssertFalse(stream.tryWrite(payload))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 0)
        XCTAssertTrue(link.frames.isEmpty)

        // Fallback to suspending reliable write succeeds completely.
        link.releaseAll()
        try await stream.write(payload)
        let reassembled = link.frames.filter { $0.streamId == 3 }.reduce(into: Data()) { $0.append($1.payload) }
        XCTAssertEqual(reassembled, payload)
    }

    func testTryWriteHandlesEmptyClosedAndRemoteTerminatedStreams() {
        let stream = OutboundStream(
            streamId: 5,
            channel: "file",
            chunkSize: 1024,
            writeChunkFn: { _, _ in },
            tryWriteChunksFn: { _, _ in true },
            closeFn: { _, _, _ in }
        )

        XCTAssertTrue(stream.tryWrite(Data()))
        XCTAssertTrue(stream.tryWrite("ok"))
        stream.onRemoteTerminated(code: .streamRejected, message: "denied")
        XCTAssertTrue(stream.isClosed)
        XCTAssertFalse(stream.tryWrite(Data()))
        XCTAssertFalse(stream.tryWrite("nope"))
        XCTAssertFalse(stream.tryWrite(Payload.of("nope")))
    }

    // MARK: - M2-iOS: Bounded InboundStream Receive Queue & Explicit Error Propagation

    func testInboundStreamByteLimitFailsSlowConsumerExplicitlyAndReclaimsMemory() async {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 2,
            src: "pc",
            channel: "file",
            meta: ["name": "slow.bin"],
            maxBufferedChunks: 16,
            maxBufferedBytes: 128 * 1024,
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        // Consumer hasn't started reading yet (simulating a stalled consumer).
        // Push 2 x 64 KiB chunks -> fills exact 128 KiB budget.
        stream.pushChunk(Data(repeating: 0xAA, count: 64 * 1024))
        stream.pushChunk(Data(repeating: 0xBB, count: 64 * 1024))
        XCTAssertFalse(stream.isFinished)
        XCTAssertEqual(stream.bufferedChunkCount, 2)
        XCTAssertEqual(stream.bufferedByteCount, 128 * 1024)
        XCTAssertTrue(recorder.recorded.isEmpty)

        // 3rd chunk exceeds byte budget -> MUST fail explicitly, immediately reclaim buffered RAM,
        // and notify upstream with STREAM_CANCELLED instead of growing unbounded or silently dropping.
        stream.pushChunk(Data(repeating: 0xCC, count: 64 * 1024))
        XCTAssertTrue(stream.isFinished)
        XCTAssertEqual(stream.bufferedChunkCount, 0, "overflow must immediately reclaim buffered chunks")
        XCTAssertEqual(stream.bufferedByteCount, 0, "overflow must immediately reclaim buffered bytes")
        XCTAssertEqual(recorder.recorded.count, 1)
        XCTAssertEqual(recorder.recorded.first?.0, 2)
        XCTAssertEqual(recorder.recorded.first?.1, .streamCancelled)

        // Subsequent pushes after overflow are ignored (no duplicate upstream cancels).
        stream.pushChunk(Data(repeating: 0xDD, count: 1024))
        XCTAssertEqual(recorder.recorded.count, 1)

        // Consumer iterating chunks MUST receive an explicit ConnektError(.streamCancelled), never clean EOF.
        do {
            for try await _ in stream.chunks {
                XCTFail("Expected explicit overflow error rather than truncated data or EOF")
            }
            XCTFail("Expected ConnektError(.streamCancelled) on overflow")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
            XCTAssertTrue(err.message.contains("buffer limit"))
        } catch {
            XCTFail("Unexpected error type: \(error)")
        }
    }

    func testInboundStreamChunkCountLimitFailsSlowConsumerExplicitly() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 4,
            src: "pc",
            channel: "telemetry",
            meta: [:],
            maxBufferedChunks: 4,
            maxBufferedBytes: 1024 * 1024,
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        for i in 0..<4 {
            stream.pushChunk(Data([UInt8(i)]))
        }
        XCTAssertFalse(stream.isFinished)
        XCTAssertEqual(stream.bufferedChunkCount, 4)

        // 5th tiny chunk breaches chunk-count bound even though byte count is tiny.
        stream.pushChunk(Data([4]))
        XCTAssertTrue(stream.isFinished)
        XCTAssertEqual(stream.bufferedChunkCount, 0)
        XCTAssertEqual(stream.bufferedByteCount, 0)
        XCTAssertEqual(recorder.recorded.count, 1)
        XCTAssertEqual(recorder.recorded.first?.1, .streamCancelled)

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-m2-overflow-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        do {
            _ = try await stream.readTo(fileURL: tmpFile)
            XCTFail("readTo must throw ConnektError(.streamCancelled) when buffer overflows")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        }
    }

    func testInboundStreamFastConsumerStreamsFarBeyondBufferLimitZeroLoss() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 6,
            src: "pc",
            channel: "file",
            meta: [:],
            maxBufferedChunks: 4,
            maxBufferedBytes: 128 * 1024,
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-m2-fast-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        let readTask = Task {
            try await stream.readTo(fileURL: tmpFile)
        }

        // Stream 1 MiB (16 x 64 KiB chunks = 8x buffer byte limit, 4x chunk limit) while consumer reads.
        var expected = Data()
        expected.reserveCapacity(16 * 64 * 1024)
        for i in 0..<16 {
            let chunk = Data(repeating: UInt8(i + 1), count: 64 * 1024)
            expected.append(chunk)
            // Keep producer paced just enough that the active consumer stays within its 128 KiB window.
            while stream.bufferedChunkCount >= 2 {
                await Task.yield()
                try await Task.sleep(nanoseconds: 1_000_000)
            }
            stream.pushChunk(chunk)
        }
        stream.finish(error: nil)

        let totalBytes = try await readTask.value
        XCTAssertEqual(totalBytes, Int64(expected.count))
        XCTAssertEqual(try Data(contentsOf: tmpFile), expected)
        XCTAssertTrue(recorder.recorded.isEmpty)
        XCTAssertEqual(stream.bufferedByteCount, 0)
    }

    func testInboundStreamNormalEofDrainsBufferedChunksCleanly() async throws {
        let stream = InboundStream(
            streamId: 8,
            src: "pc",
            channel: "file",
            meta: [:],
            maxBufferedChunks: 3,
            maxBufferedBytes: 1024,
            terminateUpstreamFn: { _, _, _ in }
        )

        stream.pushChunk(Data("aaa".utf8))
        stream.pushChunk(Data("bbb".utf8))
        stream.pushChunk(Data("ccc".utf8))
        stream.finish(error: nil)

        var received: [String] = []
        for try await chunk in stream.chunks {
            received.append(chunk.text)
        }
        XCTAssertEqual(received, ["aaa", "bbb", "ccc"])
        XCTAssertEqual(stream.bufferedChunkCount, 0)
        XCTAssertEqual(stream.bufferedByteCount, 0)
    }

    func testInboundStreamRemoteErrorNeverMaskedWhenReceiveBufferIsFull() async {
        let stream = InboundStream(
            streamId: 10,
            src: "pc",
            channel: "file",
            meta: [:],
            maxBufferedChunks: 2,
            maxBufferedBytes: 1024,
            terminateUpstreamFn: { _, _, _ in }
        )

        // Fill buffer to 100% capacity, then simulate abrupt disconnect / abort.
        stream.pushChunk(Data("part1".utf8))
        stream.pushChunk(Data("part2".utf8))
        stream.finish(error: ConnektError(.peerOffline, "link disconnected mid-stream"))

        var parts: [String] = []
        do {
            for try await chunk in stream.chunks {
                parts.append(chunk.text)
            }
            XCTFail("Stream MUST throw peerOffline error and NEVER report clean EOF after disconnect")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
            XCTAssertEqual(parts, ["part1", "part2"])
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    func testInboundStreamCancelAndRejectReclaimBufferAndNotifyUpstream() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 12,
            src: "pc",
            channel: "file",
            meta: [:],
            maxBufferedChunks: 8,
            maxBufferedBytes: 128 * 1024,
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        stream.pushChunk(Data(repeating: 1, count: 32 * 1024))
        XCTAssertEqual(stream.bufferedByteCount, 32 * 1024)

        stream.cancel(reason: "user cancelled")
        XCTAssertTrue(stream.isFinished)
        XCTAssertEqual(stream.bufferedByteCount, 0)
        XCTAssertEqual(stream.bufferedChunkCount, 0)
        XCTAssertEqual(recorder.recorded.count, 1)
        XCTAssertEqual(recorder.recorded.first?.1, .streamCancelled)

        do {
            for try await _ in stream.chunks {
                XCTFail("Expected streamCancelled error after cancel()")
            }
            XCTFail("Expected ConnektError(.streamCancelled) instead of clean EOF after cancel()")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        }

        let recorder2 = UpstreamTerminationRecorder()
        let stream2 = InboundStream(
            streamId: 14,
            src: "pc",
            channel: "file",
            meta: [:],
            terminateUpstreamFn: { sid, code, reason in
                recorder2.record(streamId: sid, code: code, reason: reason)
            }
        )
        stream2.reject(reason: "too large")
        XCTAssertTrue(stream2.isFinished)
        XCTAssertEqual(recorder2.recorded.count, 1)
        XCTAssertEqual(recorder2.recorded.first?.1, .streamRejected)

        do {
            for try await _ in stream2.chunks {
                XCTFail("Expected streamCancelled error after reject()")
            }
            XCTFail("Expected ConnektError(.streamCancelled) instead of clean EOF after reject()")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        }
    }

    // MARK: - B4: Active cancel()/reject() Must Fail readTo/chunks with .streamCancelled

    func testInboundStreamCancelMidReadToFailsWithStreamCancelledNeverReturnsPartialBytes() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 18,
            src: "pc",
            channel: "file",
            meta: ["name": "partial.bin"],
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-b4-mid-cancel-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        let readTask = Task {
            try await stream.readTo(fileURL: tmpFile)
        }

        // Deliver 3 bytes, wait until readTo has consumed them and suspended awaiting the next chunk.
        stream.pushChunk(Data([1, 2, 3]))
        let deadline = Date().addingTimeInterval(2.0)
        while stream.pendingWaiterCount < 1 && Date() < deadline {
            try await Task.sleep(nanoseconds: 2_000_000)
        }
        XCTAssertEqual(stream.pendingWaiterCount, 1)

        // Actively cancel the stream before remote EOF -> readTo MUST throw .streamCancelled, NOT return 3!
        stream.cancel(reason: "aborted by receiver")
        do {
            let bytes = try await readTask.value
            XCTFail("B4: readTo must fail on cancel(), but returned \(bytes) bytes as success")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        }

        XCTAssertEqual(recorder.recorded.count, 1)
        XCTAssertEqual(recorder.recorded.first?.0, 18)
        XCTAssertEqual(recorder.recorded.first?.1, .streamCancelled)
    }

    func testInboundStreamCancelWithUnreadBufferedChunksFailsReadToEvenAfterRemoteEof() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 20,
            src: "pc",
            channel: "file",
            meta: [:],
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        stream.pushChunk(Data("part-1".utf8))
        stream.pushChunk(Data("part-2".utf8))
        stream.finish(error: nil) // Remote EOF arrived while unread chunks are still buffered.
        XCTAssertEqual(stream.bufferedChunkCount, 2)

        stream.cancel(reason: "user cancelled before draining")
        XCTAssertEqual(stream.bufferedChunkCount, 0)
        XCTAssertEqual(stream.bufferedByteCount, 0)
        // Remote already closed the stream, so no redundant upstream STREAM_CLOSE needed.
        XCTAssertTrue(recorder.recorded.isEmpty)

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-b4-buffered-cancel-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        do {
            _ = try await stream.readTo(fileURL: tmpFile)
            XCTFail("readTo must throw .streamCancelled when cancelled with unread buffered chunks")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
        }
    }

    func testInboundStreamRejectFailsReadToWithStreamCancelledAndNotifiesStreamRejectedUpstream() async throws {
        let recorder = UpstreamTerminationRecorder()
        let stream = InboundStream(
            streamId: 22,
            src: "pc",
            channel: "file",
            meta: ["name": "unwanted.bin"],
            terminateUpstreamFn: { sid, code, reason in
                recorder.record(streamId: sid, code: code, reason: reason)
            }
        )

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-b4-reject-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        stream.pushChunk(Data("prefix".utf8))
        stream.reject(reason: "unsupported type")

        XCTAssertEqual(recorder.recorded.count, 1)
        XCTAssertEqual(recorder.recorded.first?.1, .streamRejected)
        XCTAssertEqual(stream.bufferedByteCount, 0)

        do {
            _ = try await stream.readTo(fileURL: tmpFile)
            XCTFail("readTo must throw .streamCancelled after reject()")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamCancelled)
            XCTAssertTrue(err.message.contains("unsupported type"))
        }
    }

    func testInboundStreamEmptyZeroByteFileReturnsZeroOnCleanEof() async throws {
        let stream = InboundStream(
            streamId: 24,
            src: "pc",
            channel: "file",
            meta: ["name": "empty.txt"],
            terminateUpstreamFn: { _, _, _ in
                XCTFail("Clean 0-byte EOF must not notify upstream error")
            }
        )

        let tmpFile = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-b4-empty-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: tmpFile) }

        stream.finish(error: nil)
        let total = try await stream.readTo(fileURL: tmpFile)
        XCTAssertEqual(total, 0)
        XCTAssertEqual(try Data(contentsOf: tmpFile), Data())
    }

    func testInboundStreamConcurrentWaitersNeverLeakContinuationsOnPushOrFinish() async throws {
        let stream = InboundStream(
            streamId: 16,
            src: "pc",
            channel: "file",
            meta: [:],
            maxBufferedChunks: 4,
            maxBufferedBytes: 1024,
            terminateUpstreamFn: { _, _, _ in }
        )

        func waitForWaiters(_ expected: Int) async throws {
            let deadline = Date().addingTimeInterval(2.0)
            while stream.pendingWaiterCount != expected && Date() < deadline {
                try await Task.sleep(nanoseconds: 2_000_000)
            }
            XCTAssertEqual(stream.pendingWaiterCount, expected)
        }

        // Register all 3 waiters in deterministic FIFO order so waiter1 -> waiter2 -> waiter3.
        let waiter1 = Task {
            var it = stream.chunks.makeAsyncIterator()
            return try await it.next()
        }
        try await waitForWaiters(1)
        let waiter2 = Task {
            var it = stream.chunks.makeAsyncIterator()
            return try await it.next()
        }
        try await waitForWaiters(2)
        let waiter3 = Task {
            var it = stream.chunks.makeAsyncIterator()
            return try await it.next()
        }
        try await waitForWaiters(3)

        // Push one chunk (wakes waiter #1), cancel waiter #2, then finish EOF (wakes waiter #3).
        stream.pushChunk(Data("one".utf8))
        try await waitForWaiters(2)
        waiter2.cancel()
        try await waitForWaiters(1)
        stream.finish(error: nil)
        try await waitForWaiters(0)

        let p1 = try await waiter1.value
        XCTAssertEqual(p1?.text, "one")

        do {
            _ = try await waiter2.value
            XCTFail("Expected CancellationError for waiter2")
        } catch is CancellationError {
            // expected
        }

        let p3 = try await waiter3.value
        XCTAssertNil(p3)
    }
}
