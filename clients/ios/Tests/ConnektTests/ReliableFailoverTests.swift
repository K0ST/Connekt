import Foundation
import XCTest
@testable import Connekt

final class ReliableFailoverTests: XCTestCase {
    private final class FaultyMockLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64
        let kind: TransportKind
        private let lock = NSLock()
        private var openState = true
        private let failAfterWrites: Int?
        private var writes = 0
        private var recorded: [Frame] = []

        init(linkId: UInt64, kind: TransportKind, failAfterWrites: Int? = nil) {
            self.linkId = linkId
            self.kind = kind
            self.failAfterWrites = failAfterWrites
        }

        var isOpen: Bool { lock.withLock { openState } }
        var frames: [Frame] { lock.withLock { recorded } }

        func sendFrame(_ frame: Frame) throws {
            try lock.withLock {
                guard openState else { throw ConnektError(.peerOffline, "link closed") }
                if frame.hasSeq {
                    writes += 1
                    if let limit = failAfterWrites, writes > limit {
                        openState = false
                        throw ConnektError(.peerOffline, "simulated USB cable drop")
                    }
                }
                recorded.append(frame)
            }
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            try sendFrame(frame)
        }

        func close() {
            lock.withLock { openState = false }
        }
    }

    private final class MutableBox<T>: @unchecked Sendable {
        private let lock = NSLock()
        private var value: T
        init(_ value: T) { self.value = value }
        func withValue<R>(_ body: (inout T) -> R) -> R {
            lock.withLock { body(&value) }
        }
    }

    func testSequencedFrameAndAckWireCodecRoundtrip() throws {
        let original = Frame(type: .streamChunk, streamId: 7, payload: Data([1, 2, 3, 4])).withSeq(42)
        XCTAssertTrue(original.hasSeq)
        XCTAssertEqual(original.seq, 42)
        let encoded = try original.encode()
        let decoded = try Frame.decode(encoded)
        XCTAssertEqual(decoded.type, .streamChunk)
        XCTAssertEqual(decoded.streamId, 7)
        XCTAssertEqual(decoded.seq, 42)
        XCTAssertEqual(decoded.payload, Data([1, 2, 3, 4]))

        // Fragmented byte-by-byte stream decode must also handle FLAG_HAS_SEQ cleanly.
        let streamDecoder = FrameStreamDecoder()
        var streamOut: [Frame] = []
        for b in encoded {
            streamOut.append(contentsOf: try streamDecoder.append(Data([b])))
        }
        XCTAssertEqual(streamOut.count, 1)
        XCTAssertEqual(streamOut[0].seq, 42)

        // ACK frame roundtrip.
        let ackEncoded = try Frame.ack(987_654_321).encode()
        let ackDecoded = try Frame.decode(ackEncoded)
        XCTAssertEqual(ackDecoded.type, .ack)
        XCTAssertEqual(ackDecoded.ackSeq(), 987_654_321)
    }

    func testReliableSessionReplayBufferAndInboundReorderBuffer() {
        let rs = ReliableSession(maxReplayBytes: 128 * 1024)
        let f1 = rs.stampAndRecord(Frame(type: .streamChunk, streamId: 1, payload: Data(repeating: 1, count: 64 * 1024)))
        let f2 = rs.stampAndRecord(Frame(type: .streamChunk, streamId: 1, payload: Data(repeating: 2, count: 64 * 1024)))
        XCTAssertEqual(f1.seq, 1)
        XCTAssertEqual(f2.seq, 2)
        XCTAssertFalse(rs.canSendNewBulk)
        XCTAssertTrue(rs.canSendNewHigh)

        // Control frames never consume seq numbers.
        let ping = rs.stampAndRecord(Frame(type: .ping))
        XCTAssertEqual(ping.seq, 0)
        XCTAssertFalse(ping.hasSeq)

        XCTAssertEqual(rs.onAck(1), 1)
        XCTAssertTrue(rs.canSendNewBulk)

        let f3 = rs.stampAndRecord(Frame(type: .data, payload: Data("three".utf8)))
        XCTAssertEqual(f3.seq, 3)

        XCTAssertEqual(rs.prepareReplay(remoteLastRxSeq: 1), 2)
        XCTAssertEqual(rs.popReplay()?.seq, 2)
        XCTAssertEqual(rs.popReplay()?.seq, 3)
        XCTAssertNil(rs.popReplay())

        // Inbound deduplication + out-of-order reassembly.
        let (out1, _) = rs.onInboundFrame(Frame(type: .data, payload: Data("1".utf8)).withSeq(1))
        XCTAssertEqual(out1.count, 1)
        let (dup1, ackDup) = rs.onInboundFrame(Frame(type: .data, payload: Data("1".utf8)).withSeq(1))
        XCTAssertTrue(dup1.isEmpty)
        XCTAssertTrue(ackDup)
        let (early3, ack3) = rs.onInboundFrame(Frame(type: .data, payload: Data("3".utf8)).withSeq(3))
        XCTAssertTrue(early3.isEmpty)
        XCTAssertTrue(ack3)
        let (drained, _) = rs.onInboundFrame(Frame(type: .data, payload: Data("2".utf8)).withSeq(2))
        XCTAssertEqual(drained.map(\.seq), [2, 3])
        XCTAssertEqual(rs.lastContiguousSeq, 3)
    }

    func testOutboundSchedulerReplaysFailedUsbFramesOverStandbyLanZeroLoss() async throws {
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux, failAfterWrites: 3)
        let lan = FaultyMockLink(linkId: 2, kind: .lan, failAfterWrites: nil)
        let activeLinks = MutableBox<[FrameLink]>([usb, lan])

        let rs = ReliableSession()
        let scheduler = OutboundScheduler(
            selectLink: {
                activeLinks.withValue { links in
                    links.filter(\.isOpen).max(by: { $0.kind.priority < $1.kind.priority })
                }
            },
            reliableSession: rs,
            isReliableMode: { true },
            isInGraceWindow: { false },
            onLinkWriteFailed: { failed, _ in
                failed.close()
                activeLinks.withValue { links in
                    links.removeAll(where: { $0.linkId == failed.linkId })
                }
                rs.prepareReplay(remoteLastRxSeq: rs.ackedSeq)
            }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Enqueue 10 ordered stream chunks; USB fails on chunk #4 -> scheduler must seamlessly
        // replay ALL unacked chunks (1..10) over LAN so receiver gets every chunk with 0 loss!
        for i in 1...10 {
            try await scheduler.enqueueReliable(
                Frame(type: .streamChunk, streamId: 1, payload: Data([UInt8(i)])),
                forceBulk: true
            )
        }

        // Wait for replay + remaining frames to flush onto LAN.
        let deadline = Date().addingTimeInterval(2.0)
        while rs.hasPendingReplay && Date() < deadline {
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        try await Task.sleep(nanoseconds: 50_000_000)

        // Feed ALL frames seen on USB + LAN into a receiver InboundReorderBuffer.
        let receiver = ReliableSession()
        var deliveredBytes: [UInt8] = []
        for frame in usb.frames + lan.frames {
            guard frame.hasSeq else { continue }
            let (ready, _) = receiver.onInboundFrame(frame)
            for item in ready {
                deliveredBytes.append(contentsOf: item.payload)
            }
        }
        XCTAssertEqual(deliveredBytes, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
    }

    func testOutboundSchedulerParksDuringGraceWindowAndReplaysOnReconnect() async throws {
        let lan = FaultyMockLink(linkId: 2, kind: .lan, failAfterWrites: nil)
        let state = MutableBox<(FrameLink?, Bool)>((nil, true))

        let rs = ReliableSession()
        let scheduler = OutboundScheduler(
            selectLink: { state.withValue { $0.0 } },
            reliableSession: rs,
            isReliableMode: { true },
            isInGraceWindow: { state.withValue { $0.1 } }
        )
        scheduler.start()
        defer { scheduler.stop() }

        // Enqueue 4 frames while offline inside grace window -> must NOT fail!
        let sendTask = Task {
            for i in 1...4 {
                try await scheduler.enqueueReliable(
                    Frame(type: .data, payload: Data("gap-\(i)".utf8))
                )
            }
        }

        // Wait 80ms offline (simulating ON_USB_DISCONNECT gap), then attach LAN and wake pump.
        try await Task.sleep(nanoseconds: 80_000_000)
        state.withValue { s in
            s.0 = lan
            s.1 = false
        }
        scheduler.triggerPump()

        try await sendTask.value
        let delivered = lan.frames.filter { $0.type == .data }.map { String(data: $0.payload, encoding: .utf8) ?? "" }
        XCTAssertEqual(delivered, ["gap-1", "gap-2", "gap-3", "gap-4"])
        XCTAssertEqual(lan.frames.filter { $0.type == .data }.map(\.seq), [1, 2, 3, 4])
    }
}
