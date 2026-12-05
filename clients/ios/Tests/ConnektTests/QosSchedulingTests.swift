import Foundation
import XCTest
@testable import Connekt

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

    func testFullBulkQueueNeverDropsHighPrioritySmallPost() async throws {
        let link = ThrottledMockLink(delayMs: 40)
        let scheduler = OutboundScheduler(
            highCapacity: 16,
            bulkCapacity: 4,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Fill bulk lane to full capacity (1 in-flight + 4 queued).
        for _ in 0..<5 {
            _ = scheduler.enqueueBestEffort(
                Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 1, count: 4096)),
                forceBulk: true
            )
        }
        // Additional best-effort bulk write should now be rejected (backpressure).
        XCTAssertFalse(scheduler.enqueueBestEffort(
            Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 2, count: 4096)),
            forceBulk: true
        ))

        // Yet high-priority small DATA frames MUST STILL enqueue with zero drops!
        for i in 0..<8 {
            XCTAssertTrue(
                scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("urgent-\(i)".utf8))),
                "small DATA #\(i) must never be dropped because bulkQueue is full"
            )
        }
    }

    func testCancelledOrExpiredReliableEnqueueNeverTransmitsStaleRequestFrame() async throws {
        let link = ThrottledMockLink(delayMs: 120)
        let scheduler = OutboundScheduler(
            highCapacity: 4,
            bulkCapacity: 4,
            priorityPayloadThreshold: 16 * 1024,
            highPriorityBurstLimit: 8,
            selectLink: { link }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Put 2 slow high-priority frames ahead of our request so it waits in queue.
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("pad-1".utf8))))
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .data, payload: Data("pad-2".utf8))))

        let sendTask = Task {
            let reqFrame = Frame(type: .req, reqId: 77, payload: Data("do-once".utf8))
            try await scheduler.enqueueReliable(reqFrame, shouldSend: { !Task.isCancelled })
        }

        // Cancel before the 2 padding frames finish writing (simulating request timeout).
        try await Task.sleep(nanoseconds: 30_000_000)
        sendTask.cancel()
        _ = await sendTask.result

        // Wait for padding frames to finish draining; verify the cancelled REQ was NEVER sent.
        try await Task.sleep(nanoseconds: 380_000_000)
        let sent = link.frames
        XCTAssertEqual(sent.count, 2, "only the 2 padding frames should be sent, never the cancelled REQ")
        XCTAssertFalse(sent.contains(where: { $0.type == .req && $0.reqId == 77 }))
    }
}
