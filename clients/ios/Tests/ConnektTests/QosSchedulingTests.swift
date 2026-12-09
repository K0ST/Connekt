import Foundation
import XCTest
@testable import ConnektClient

/// Category 2: QoS lane isolation, anti-starvation scheduling, cancellation, and concurrency capacity bounds (M3, T1).
final class QosSchedulingTests: XCTestCase {
    private final class ThrottledMockLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64 = 1
        let kind: TransportKind = .lan
        private let lock = NSLock()
        private var openState = true
        private let delayNs: UInt64
        private var recorded: [Frame] = []

        init(delayMs: UInt64) {
            self.delayNs = delayMs * 1_000_000
        }

        var isOpen: Bool {
            lock.withLock { openState }
        }

        var frames: [Frame] {
            lock.withLock { recorded }
        }

        func sendFrame(_ frame: Frame) throws {
            lock.withLock { recorded.append(frame) }
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            if delayNs > 0 {
                try await Task.sleep(nanoseconds: delayNs)
            }
            lock.withLock { recorded.append(frame) }
        }

        func close() {
            lock.withLock { openState = false }
        }
    }

    /// Deterministic barrier-gated mock link eliminating sleep/timing flakiness in scheduler tests.
    private final class GatedMockLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64 = 1
        let kind: TransportKind = .lan
        private let lock = NSLock()
        private var openState = true
        private var paused = true
        private var releasePermits = 0
        private var startedCount = 0
        private var recorded: [Frame] = []
        private var startWaiters: [(Int, CheckedContinuation<Void, Never>)] = []
        private var writeGates: [CheckedContinuation<Void, Error>] = []

        var isOpen: Bool { lock.withLock { openState } }
        var frames: [Frame] { lock.withLock { recorded } }

        func sendFrame(_ frame: Frame) throws {
            try lock.withLock {
                guard openState else { throw ConnektError(.peerOffline, "link closed") }
                recorded.append(frame)
            }
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            let (readyWaiters, shouldWait): ([CheckedContinuation<Void, Never>], Bool) = lock.withLock {
                startedCount += 1
                let matched = startWaiters.filter { startedCount >= $0.0 }
                startWaiters.removeAll { startedCount >= $0.0 }
                let wait: Bool
                if !paused {
                    wait = false
                } else if releasePermits > 0 {
                    releasePermits -= 1
                    wait = false
                } else {
                    wait = true
                }
                return (matched.map(\.1), wait)
            }

            for waiter in readyWaiters {
                waiter.resume()
            }

            if shouldWait {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    var resumeOk = false
                    var closedNow = false
                    lock.lock()
                    if !openState {
                        closedNow = true
                    } else if !paused {
                        resumeOk = true
                    } else if releasePermits > 0 {
                        releasePermits -= 1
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

            try lock.withLock {
                guard openState else { throw ConnektError(.peerOffline, "link closed") }
                recorded.append(frame)
            }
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
                if ready {
                    cont.resume()
                }
            }
        }

        func releaseNextWrite() {
            let gate: CheckedContinuation<Void, Error>?
            lock.lock()
            if !writeGates.isEmpty {
                gate = writeGates.removeFirst()
            } else {
                releasePermits += 1
                gate = nil
            }
            lock.unlock()
            gate?.resume()
        }

        func releaseAllWrites() {
            let gates: [CheckedContinuation<Void, Error>]
            lock.lock()
            paused = false
            gates = writeGates
            writeGates.removeAll()
            lock.unlock()
            for gate in gates {
                gate.resume()
            }
        }

        func close() {
            let gates: [CheckedContinuation<Void, Error>]
            lock.lock()
            openState = false
            gates = writeGates
            writeGates.removeAll()
            lock.unlock()
            for gate in gates {
                gate.resume(throwing: ConnektError(.peerOffline, "link closed"))
            }
        }
    }

    func testSmallMessagesJumpAheadOfQueuedBulkStreamAndPreserveStreamOrder() async throws {
        let link = ThrottledMockLink(delayMs: 8)
        let scheduler = OutboundScheduler(
            highCapacity: 64,
            bulkCapacity: 32,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Enqueue STREAM_OPEN + 10 x 64 KiB STREAM_CHUNK + STREAM_CLOSE into bulk lane.
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamOpen, streamId: 1), forceBulk: true))
        for i in 0..<10 {
            let chunk = Data(repeating: UInt8(i + 1), count: 64 * 1024)
            XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 1, payload: chunk), forceBulk: true))
        }
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamClose, streamId: 1), forceBulk: true))

        // Enqueue 6 small DATA frames right after the bulk stream is queued.
        for i in 0..<6 {
            let small = Frame(type: .data, payload: Data("msg-\(i)".utf8))
            XCTAssertTrue(scheduler.enqueueBestEffort(small))
        }

        // Wait for all 18 frames (1 open + 10 chunks + 1 close + 6 small) to drain.
        let deadline = Date().addingTimeInterval(3.0)
        while link.frames.count < 18 && Date() < deadline {
            try await Task.sleep(nanoseconds: 15_000_000)
        }

        let sent = link.frames
        XCTAssertEqual(sent.count, 18)

        // Small messages must jump ahead of most bulk chunks.
        let lastSmallIdx = sent.lastIndex(where: { $0.type == .data }) ?? 999
        XCTAssertLessThan(lastSmallIdx, 10, "small DATA must jump ahead of queued bulk chunks")

        // Stream frames must remain strictly ordered: OPEN -> 10 CHUNKS (1..10) -> CLOSE.
        let streamFrames = sent.filter { $0.streamId == 1 }
        XCTAssertEqual(streamFrames.count, 12)
        XCTAssertEqual(streamFrames.first?.type, .streamOpen)
        XCTAssertEqual(streamFrames.last?.type, .streamClose)
        for idx in 1...10 {
            XCTAssertEqual(streamFrames[idx].type, .streamChunk)
            XCTAssertEqual(streamFrames[idx].payload.first, UInt8(idx))
        }
    }

    func testHighPriorityFloodNeverStarvesBulkStream() async throws {
        let link = ThrottledMockLink(delayMs: 3)
        let scheduler = OutboundScheduler(
            highCapacity: 64,
            bulkCapacity: 16,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 4,
            selectLink: { link }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Enqueue 6 bulk chunks and 20 small DATA frames.
        for i in 0..<6 {
            XCTAssertTrue(scheduler.enqueueBestEffort(
                Frame(type: .streamChunk, streamId: 2, payload: Data(repeating: UInt8(i), count: 1024)),
                forceBulk: true
            ))
        }
        for i in 0..<20 {
            XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("s-\(i)".utf8))))
        }

        let deadline = Date().addingTimeInterval(3.0)
        while link.frames.count < 26 && Date() < deadline {
            try await Task.sleep(nanoseconds: 15_000_000)
        }

        let sent = link.frames
        XCTAssertEqual(sent.count, 26)

        // Verify bulk chunks interleaved before all 20 small messages finished.
        let lastSmallIdx = sent.lastIndex(where: { $0.type == .data }) ?? 0
        let bulkBeforeFloodEnd = sent.prefix(lastSmallIdx).filter { $0.type == .streamChunk }.count
        XCTAssertGreaterThanOrEqual(bulkBeforeFloodEnd, 3, "4:1 burst limit must prevent bulk starvation")
    }

    /// T1 regression: deterministic barrier synchronization eliminates scheduling races.
    func testFullBulkQueueNeverDropsHighPrioritySmallPost() async throws {
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(
            highCapacity: 16,
            bulkCapacity: 4,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        // 1. Enqueue the first bulk chunk and deterministically wait until pumpLoop has popped it
        //    and parked inside link.sendFrameAsync (1 in-flight, 0 queued).
        XCTAssertTrue(scheduler.enqueueBestEffort(
            Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 1, count: 4096)),
            forceBulk: true
        ))
        await link.waitUntilWriteStarted(count: 1)

        // 2. Fill all 4 remaining bulk queue slots and verify every single enqueue succeeds.
        for idx in 2...5 {
            XCTAssertTrue(
                scheduler.enqueueBestEffort(
                    Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: UInt8(idx), count: 4096)),
                    forceBulk: true
                ),
                "bulk slot #\(idx - 1) of 4 must succeed while first chunk is paused in-flight"
            )
        }
        XCTAssertEqual(scheduler.currentBulkQueueCount, 4)

        // 3. Additional best-effort bulk write MUST be rejected deterministically (backpressure).
        XCTAssertFalse(scheduler.enqueueBestEffort(
            Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 99, count: 4096)),
            forceBulk: true
        ))

        // 4. High-priority small DATA frames MUST STILL enqueue into the isolated high lane with zero drops.
        for i in 0..<8 {
            XCTAssertTrue(
                scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("urgent-\(i)".utf8))),
                "small DATA #\(i) must never be dropped because bulkQueue is full"
            )
        }
        XCTAssertEqual(scheduler.currentHighQueueCount, 8)

        // 5. Release writes and confirm all 5 bulk + 8 high-priority frames drain with high jumping ahead.
        link.releaseAllWrites()
        let deadline = Date().addingTimeInterval(3.0)
        while link.frames.count < 13 && Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        let sent = link.frames
        XCTAssertEqual(sent.count, 13)
        XCTAssertEqual(sent.filter { $0.type == .data }.count, 8)
        XCTAssertEqual(sent.filter { $0.type == .streamChunk }.count, 5)
        // After the 1st in-flight bulk chunk finishes, all 8 urgent high-priority frames flush before queued bulk #2..#5.
        let lastHighIndex = sent.lastIndex(where: { $0.type == .data }) ?? 999
        XCTAssertEqual(lastHighIndex, 8)
    }

    func testCancelledOrExpiredReliableEnqueueNeverTransmitsStaleRequestFrame() async throws {
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(
            highCapacity: 4,
            bulkCapacity: 4,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        // Put 2 high-priority padding frames ahead of our request; wait for pad-1 to be paused in-flight.
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("pad-1".utf8))))
        await link.waitUntilWriteStarted(count: 1)
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("pad-2".utf8))))

        let sendTask = Task {
            let reqFrame = Frame(type: .req, reqId: 77, payload: Data("do-once".utf8))
            try await scheduler.enqueueReliable(reqFrame, shouldSend: { !Task.isCancelled })
        }

        // Wait until the REQ is queued behind pad-2.
        let queueDeadline = Date().addingTimeInterval(2.0)
        while scheduler.currentHighQueueCount < 2 && Date() < queueDeadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertEqual(scheduler.currentHighQueueCount, 2)

        // Cancel before pad-1 finishes writing (simulating request timeout).
        sendTask.cancel()
        let result = await sendTask.result
        if case .success = result {
            XCTFail("Expected cancelled reliable enqueue to fail")
        }

        // Release padding frames and confirm the cancelled REQ was NEVER sent.
        link.releaseAllWrites()
        let drainDeadline = Date().addingTimeInterval(2.0)
        while link.frames.count < 2 && Date() < drainDeadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        try await Task.sleep(nanoseconds: 30_000_000)
        let sent = link.frames
        XCTAssertEqual(sent.count, 2, "only the 2 padding frames should be sent, never the cancelled REQ")
        XCTAssertFalse(sent.contains(where: { $0.type == .req && $0.reqId == 77 }))
    }

    // MARK: - M3: Concurrent Reliable Enqueue Capacity Bounds & Reservation Safety

    func testConcurrentReliableEnqueueNeverExceedsBulkCapacity() async throws {
        let bulkCap = 4
        let totalWriters = 32
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(
            highCapacity: 8,
            bulkCapacity: bulkCap,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        // Pin 1st write in-flight so all subsequent concurrent reliable writers contend directly for the 4 slots.
        let tasks: [Task<Void, Error>] = (0..<totalWriters).map { i in
            Task {
                let frame = Frame(type: .streamChunk, streamId: 10, payload: Data([UInt8(i)]))
                try await scheduler.enqueueReliable(frame, forceBulk: true)
            }
        }

        await link.waitUntilWriteStarted(count: 1)

        // Wait until all 32 writers have registered (1 in-flight + 4 queued + 27 parked waiters).
        let deadline = Date().addingTimeInterval(3.0)
        while (scheduler.currentBulkQueueCount + scheduler.currentBulkWaiterCount) < (totalWriters - 1)
            && Date() < deadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        XCTAssertEqual(scheduler.currentBulkQueueCount, bulkCap)
        XCTAssertEqual(scheduler.currentBulkWaiterCount, totalWriters - 1 - bulkCap)
        XCTAssertLessThanOrEqual(scheduler.peakBulkQueueCount, bulkCap, "M3: bulkQueue must NEVER exceed bulkCapacity")

        // Step-release several writes while checking capacity invariant at each promotion.
        for step in 2...6 {
            link.releaseNextWrite()
            await link.waitUntilWriteStarted(count: step)
            XCTAssertLessThanOrEqual(scheduler.peakBulkQueueCount, bulkCap)
            XCTAssertLessThanOrEqual(scheduler.currentBulkQueueCount, bulkCap)
        }

        // Drain the rest and verify every single concurrent writer succeeded with zero drops.
        link.releaseAllWrites()
        for t in tasks {
            try await t.value
        }

        XCTAssertEqual(link.frames.count, totalWriters)
        XCTAssertLessThanOrEqual(scheduler.peakBulkQueueCount, bulkCap)
        XCTAssertEqual(scheduler.currentBulkQueueCount, 0)
        XCTAssertEqual(scheduler.currentBulkWaiterCount, 0)
    }

    func testConcurrentReliableEnqueueNeverExceedsHighCapacity() async throws {
        let highCap = 4
        let totalWriters = 32
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(
            highCapacity: highCap,
            bulkCapacity: 8,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        let tasks: [Task<Void, Error>] = (0..<totalWriters).map { i in
            Task {
                let frame = Frame(type: .data, payload: Data("h-\(i)".utf8))
                try await scheduler.enqueueReliable(frame, forceHigh: true)
            }
        }

        await link.waitUntilWriteStarted(count: 1)
        let deadline = Date().addingTimeInterval(3.0)
        while (scheduler.currentHighQueueCount + scheduler.currentHighWaiterCount) < (totalWriters - 1)
            && Date() < deadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        XCTAssertEqual(scheduler.currentHighQueueCount, highCap)
        XCTAssertEqual(scheduler.currentHighWaiterCount, totalWriters - 1 - highCap)
        XCTAssertLessThanOrEqual(scheduler.peakHighQueueCount, highCap, "M3: highQueue must NEVER exceed highCapacity")

        link.releaseAllWrites()
        for t in tasks {
            try await t.value
        }

        XCTAssertEqual(link.frames.count, totalWriters)
        XCTAssertLessThanOrEqual(scheduler.peakHighQueueCount, highCap)
        XCTAssertEqual(scheduler.currentHighQueueCount, 0)
        XCTAssertEqual(scheduler.currentHighWaiterCount, 0)
    }

    func testCancelledWaitersQueuedEntriesAndStopNeverLeakCapacity() async throws {
        let bulkCap = 2
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(
            highCapacity: 4,
            bulkCapacity: bulkCap,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        // 1 in-flight + 2 queued + 4 parked waiters = 7 total.
        let inFlight = Task {
            try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 1, payload: Data([0])), forceBulk: true)
        }
        await link.waitUntilWriteStarted(count: 1)

        let queued1 = Task {
            try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 1, payload: Data([1])), forceBulk: true)
        }
        let queued2 = Task {
            try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 1, payload: Data([2])), forceBulk: true)
        }
        let deadline1 = Date().addingTimeInterval(2.0)
        while scheduler.currentBulkQueueCount < 2 && Date() < deadline1 {
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        var waiters: [Task<Void, Error>] = []
        for idx in 3...6 {
            waiters.append(Task {
                try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 1, payload: Data([UInt8(idx)])), forceBulk: true)
            })
        }
        let deadline2 = Date().addingTimeInterval(2.0)
        while scheduler.currentBulkWaiterCount < 4 && Date() < deadline2 {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)
        XCTAssertEqual(scheduler.currentBulkWaiterCount, 4)

        // Cancel one queued entry and two parked waiters -> surviving waiter must promote cleanly without leaking slots.
        queued1.cancel()
        waiters[1].cancel()
        waiters[3].cancel()

        for cancelledTask in [queued1, waiters[1], waiters[3]] {
            do {
                try await cancelledTask.value
                XCTFail("Expected CancellationError")
            } catch is CancellationError {
                // expected
            }
        }

        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)
        XCTAssertEqual(scheduler.currentBulkWaiterCount, 1)
        XCTAssertLessThanOrEqual(scheduler.peakBulkQueueCount, bulkCap)

        link.releaseAllWrites()
        try await inFlight.value
        try await queued2.value
        try await waiters[0].value
        try await waiters[2].value

        XCTAssertEqual(link.frames.count, 4)
        XCTAssertEqual(scheduler.currentBulkQueueCount, 0)
        XCTAssertEqual(scheduler.currentBulkWaiterCount, 0)

        // Verify stop() cleanly fails both queued entries and parked waiters without hanging.
        let link2 = GatedMockLink()
        let scheduler2 = OutboundScheduler(highCapacity: 2, bulkCapacity: 2, selectLink: { link2 })
        scheduler2.start()

        let activeTask = Task {
            try await scheduler2.enqueueReliable(Frame(type: .streamChunk, streamId: 2, payload: Data([1])), forceBulk: true)
        }
        await link2.waitUntilWriteStarted(count: 1)

        let stopTargets: [Task<Void, Error>] = (2...6).map { idx in
            Task {
                try await scheduler2.enqueueReliable(Frame(type: .streamChunk, streamId: 2, payload: Data([UInt8(idx)])), forceBulk: true)
            }
        }
        let deadline3 = Date().addingTimeInterval(2.0)
        while (scheduler2.currentBulkQueueCount + scheduler2.currentBulkWaiterCount) < 5 && Date() < deadline3 {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertEqual(scheduler2.currentBulkQueueCount, 2)
        XCTAssertEqual(scheduler2.currentBulkWaiterCount, 3)

        scheduler2.stop(reason: "shutdown")
        link2.close()

        for t in stopTargets {
            do {
                try await t.value
                XCTFail("Expected peerOffline error on stop")
            } catch let err as ConnektError {
                XCTAssertEqual(err.code, .peerOffline)
            }
        }
        _ = await activeTask.result
        XCTAssertEqual(scheduler2.currentBulkQueueCount, 0)
        XCTAssertEqual(scheduler2.currentBulkWaiterCount, 0)
    }

    func testBestEffortBatchEnqueueIsAtomicAllOrNothing() async throws {
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(highCapacity: 4, bulkCapacity: 4, selectLink: { link })
        scheduler.start()
        defer {
            link.releaseAllWrites()
            scheduler.stop()
        }

        // Pin 1 chunk in-flight and fill 2 of 4 bulk queue slots (leaving 2 free).
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 1, payload: Data([0])), forceBulk: true))
        await link.waitUntilWriteStarted(count: 1)
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 1, payload: Data([1])), forceBulk: true))
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .streamChunk, streamId: 1, payload: Data([2])), forceBulk: true))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)

        // Batch of 3 frames does not fit -> must reject atomically with 0 frames added.
        let batch3 = (10...12).map { Frame(type: .streamChunk, streamId: 1, payload: Data([UInt8($0)])) }
        XCTAssertFalse(scheduler.enqueueBestEffortBatch(batch3, forceBulk: true))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)

        // Batch of 5 frames exceeds total capacity -> must reject atomically with 0 frames added.
        let batch5 = (20...24).map { Frame(type: .streamChunk, streamId: 1, payload: Data([UInt8($0)])) }
        XCTAssertFalse(scheduler.enqueueBestEffortBatch(batch5, forceBulk: true))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 2)

        // Batch of 2 frames fits exact remaining space -> commits all 2 contiguously.
        let batch2 = [
            Frame(type: .streamChunk, streamId: 1, payload: Data([3])),
            Frame(type: .streamChunk, streamId: 1, payload: Data([4])),
        ]
        XCTAssertTrue(scheduler.enqueueBestEffortBatch(batch2, forceBulk: true))
        XCTAssertEqual(scheduler.currentBulkQueueCount, 4)

        link.releaseAllWrites()
        let deadline = Date().addingTimeInterval(2.0)
        while link.frames.count < 5 && Date() < deadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertEqual(link.frames.map { $0.payload.first ?? 255 }, [0, 1, 2, 3, 4])
    }

    /// Regression for lost wakeup in OutboundScheduler.pumpLoop when grace/link state flips
    /// concurrently with nextPumpWork parking.
    func testTriggerPumpAndImmediateAckNeverLoseWakeupDuringGraceTransition() async throws {
        final class StateBox: @unchecked Sendable {
            private let lock = NSLock()
            var link: FrameLink?
            var inGrace = true
            var didFlip = false
            var onGraceCheck: (@Sendable () -> Void)?

            func readLink() -> FrameLink? { lock.withLock { link } }
            func readInGrace() -> Bool {
                let (val, hook) = lock.withLock { (inGrace, onGraceCheck) }
                hook?()
                return val
            }
            func flipOnce(to newLink: FrameLink) -> Bool {
                lock.withLock {
                    if didFlip { return false }
                    didFlip = true
                    self.link = newLink
                    self.inGrace = false
                    self.onGraceCheck = nil
                    return true
                }
            }
            func set(link: FrameLink?, inGrace: Bool, hook: (@Sendable () -> Void)? = nil) {
                lock.withLock {
                    self.link = link
                    self.inGrace = inGrace
                    self.onGraceCheck = hook
                }
            }
        }

        let box = StateBox()
        let link = ThrottledMockLink(delayMs: 0)
        let rs = ReliableSession()
        let scheduler = OutboundScheduler(
            highCapacity: 8,
            bulkCapacity: 8,
            selectLink: { box.readLink() },
            reliableSession: rs,
            isReliableMode: { true },
            isInGraceWindow: { box.readInGrace() }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Force the exact interleaving: the moment pumpLoop reads `inGrace == true` (before acquiring
        // scheduler.lock in nextPumpWork), flip inGrace -> false, attach `link`, and call
        // requestImmediateAck() + triggerPump(). With wakeGeneration, nextPumpWork must retry instead
        // of stranding the parked entry and immediate ACK.
        box.set(link: nil, inGrace: true) {
            if box.flipOnce(to: link) {
                scheduler.requestImmediateAck()
                scheduler.triggerPump()
            }
        }

        // Enqueue a reliable frame while initially inGrace == true -> starts pumpLoop, hits the hook!
        try await scheduler.enqueueReliable(Frame(type: .data, payload: Data("must-not-strand".utf8)))

        let deadline = Date().addingTimeInterval(2.0)
        while !(link.frames.contains(where: { $0.type == .ack }) && link.frames.contains(where: { $0.type == .data }))
            && Date() < deadline {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTAssertTrue(link.frames.contains(where: { $0.type == .ack }), "immediate ACK must not be stranded")
        XCTAssertTrue(link.frames.contains(where: { $0.type == .data && $0.payload == Data("must-not-strand".utf8) }))
    }
}

extension QosSchedulingTests {
    func testFinalMultipathWriterSendsWaitingStreamAmongOrdinaryMessages() async throws {
        let link = GatedMockLink()
        let writer = MultipathLinkWriter(link: link, onWriteFailed: { _, _ in }, onStreamDrained: {})
        defer { link.releaseAllWrites(); writer.close() }
        XCTAssertTrue(writer.enqueueLane0(Frame(type: .data)))
        await link.waitUntilWriteStarted(count: 1)
        for _ in 0..<32 { XCTAssertTrue(writer.enqueueLane0(Frame(type: .data))) }
        XCTAssertTrue(writer.enqueueStream(Frame(type: .streamChunk, streamId: 2)))
        link.releaseAllWrites()
        let deadline = Date().addingTimeInterval(2)
        while !link.frames.contains(where: { $0.type == .streamChunk }), Date() < deadline {
            try await Task.sleep(nanoseconds: 1_000_000)
        }
        let position = try XCTUnwrap(link.frames.firstIndex { $0.type == .streamChunk })
        XCTAssertLessThanOrEqual(position, OutboundScheduler.defaultHighPriorityBurstLimit + 1)
    }

    func testWaiterByteBudgetRecoversAfterCancellation() async throws {
        let link = GatedMockLink()
        let scheduler = OutboundScheduler(highCapacity: 1, bulkCapacity: 1, selectLink: { link })
        scheduler.start()
        defer { link.releaseAllWrites(); scheduler.stop() }
        let first = Task { try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 2), forceBulk: true) }
        await link.waitUntilWriteStarted(count: 1)
        let queued = Task { try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 2), forceBulk: true) }
        let deadline = Date().addingTimeInterval(2)
        while scheduler.currentBulkQueueCount != 1, Date() < deadline { try await Task.sleep(nanoseconds: 1_000_000) }
        let full = Frame(type: .streamChunk, streamId: 2, payload: Data(count: OutboundScheduler.maxWaitingBytes))
        let waiting = Task { try await scheduler.enqueueReliable(full, forceBulk: true) }
        while scheduler.currentBulkWaiterCount != 1, Date() < deadline { try await Task.sleep(nanoseconds: 1_000_000) }
        XCTAssertEqual(scheduler.currentBulkWaiterCount, 1)
        do {
            try await scheduler.enqueueReliable(Frame(type: .streamChunk, streamId: 2, payload: Data([1])), forceBulk: true)
            XCTFail("Overfull waiting queue accepted another payload")
        } catch let error as ConnektError { XCTAssertEqual(error.code, .queueFull) }
        waiting.cancel(); _ = await waiting.result
        link.releaseAllWrites()
        try await first.value; try await queued.value
        try await scheduler.enqueueReliable(full, forceBulk: true)
    }
}
