import Foundation
import XCTest
@testable import ConnektClient

final class FileSlowPathTests: XCTestCase {
    private final class WireCounts: @unchecked Sendable {
        private let lock = NSLock()
        private var usbBytes = 0
        private var wifiBytes = 0
        private var wifiAtLastUSB = 0
        let receiverWindow: Int?
        private var written = 0
        private(set) var maximumAhead = 0
        private(set) var polls = 0

        init(receiverWindow: Int? = nil) { self.receiverWindow = receiverWindow }

        func replyPayload(_ data: Data) throws -> Data {
            guard var reply = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { return data }
            guard let receiverWindow else {
                if reply.removeValue(forKey: "receiver_window") != nil { return try JSONSerialization.data(withJSONObject: reply) }
                return data
            }
            if reply["status"] as? String == "accepted" {
                reply["receiver_window"] = receiverWindow
            } else if reply["status"] as? String == "receiving", let actual = reply["bytes"] as? Int {
                lock.withLock {
                    polls += 1
                    written = min(actual, written + receiverWindow / 2)
                    reply["bytes"] = written
                }
            }
            return try JSONSerialization.data(withJSONObject: reply)
        }

        func record(_ kind: TransportKind, count: Int) {
            lock.withLock {
                if kind == .lan {
                    wifiBytes += count
                } else {
                    usbBytes += count
                    wifiAtLastUSB = wifiBytes
                }
                maximumAhead = max(maximumAhead, wifiBytes + usbBytes - written)
            }
        }

        var snapshot: (usb: Int, wifi: Int, tail: Int) {
            lock.withLock { (usbBytes, wifiBytes, wifiBytes - wifiAtLastUSB) }
        }
    }

    // Each direction uses the SDK's real per-link writer, reliable sequence numbers and ACKs.
    private final class Link: FrameLink, @unchecked Sendable {
        let linkId: UInt64
        let kind: TransportKind
        weak var remote: SessionManager?
        weak var other: Link?
        let counts: WireCounts?
        let disconnectBeforeFirstChunk: Bool
        private let lock = NSLock()
        private var open = true

        init(_ id: UInt64, _ kind: TransportKind, counts: WireCounts? = nil, disconnectBeforeFirstChunk: Bool = false) {
            self.disconnectBeforeFirstChunk = disconnectBeforeFirstChunk
            self.linkId = id
            self.kind = kind
            self.counts = counts
        }

        var isOpen: Bool { lock.withLock { open } }
        func close() { lock.withLock { open = false } }

        func sendFrame(_ frame: Frame) throws {
            guard isOpen else { throw ConnektError(.peerOffline, "Closed test link") }
            guard frame.type != .hello, let other else { return }
            // The Hub presents peer-originated streams to devices in the even ID namespace.
            guard frame.streamId > 0 else {
                if counts == nil, frame.type == .resp, let metrics = other.counts {
                    let payload = try metrics.replyPayload(frame.payload)
                    remote?.handleFrame(other, Frame(type: frame.type, flags: frame.flags, reqId: frame.reqId,
                        seq: frame.seq, header: frame.header, payload: payload))
                    return
                }
                remote?.handleFrame(other, frame)
                return
            }
            let remoteId = counts == nil ? frame.streamId - 1 : frame.streamId + 1
            let routed = Frame(type: frame.type, flags: frame.flags, reqId: frame.reqId, streamId: remoteId,
                               seq: frame.seq, header: frame.header, payload: frame.payload)
            remote?.handleFrame(other, routed)
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            if frame.type == .streamChunk, let counts {
                if kind == .lan && counts.receiverWindow == nil {
                    try await Task.sleep(nanoseconds: UInt64(frame.payload.count) * 1_000_000_000 / (2 * 1024 * 1024))
                }
                if disconnectBeforeFirstChunk, let other {
                    close()
                    other.close()
                    other.remote?.handleLinkClosed(self)
                    remote?.handleLinkClosed(other)
                    throw ConnektError(.peerOffline, "Wi-Fi disconnected")
                }
                counts.record(kind, count: frame.payload.count)
            }
            try sendFrame(frame)
        }
    }

    func testSlowWiFiLeavesAtMostFourFramesAfterLastUSBData() async throws {
        try await transfer(disconnectWiFi: false)
    }

    func testDiskWindowBoundsBothWorkersDespitePromptFrameAcknowledgement() async throws {
        try await transfer(disconnectWiFi: false, receiverWindow: 256 * 1024)
    }

    func testReceiverWindowCountsNewRangesOnlyAndTimesOutOnStalledDisk() throws {
        let queue = MultipathFileJobQueue(missing: [(100, 120)], blockSize: 1024, receiverWindow: 4, resumedBytes: 100, startedAt: 0)
        for offset in 100..<104 {
            XCTAssertEqual(queue.nextBlock(group: "lan", now: 0), .block(offset: Int64(offset), length: 1, takeover: false))
        }
        if case .wait = queue.nextBlock(group: "usb", now: 0.1) {} else { XCTFail("Disk credit exceeded") }
        queue.returnInflight(group: "lan")
        for offset in 100..<104 {
            XCTAssertEqual(queue.nextBlock(group: "usb", now: 0.1), .block(offset: Int64(offset), length: 1, takeover: false))
            queue.markDone(offset: Int64(offset), length: 1, group: "usb", durationSec: 0.01)
        }
        queue.receiverWrote(100)
        XCTAssertThrowsError(try queue.needsReceiverProgress(now: 2.2, idle: 2))
        queue.receiverWrote(102)
        XCTAssertEqual(queue.nextBlock(group: "usb", now: 3), .block(offset: 104, length: 1, takeover: false))
        XCTAssertEqual(queue.nextBlock(group: "usb", now: 3), .block(offset: 105, length: 1, takeover: false))
    }

    func testDisconnectBeforeFirstWiFiDataReturnsPendingRangesToUSB() async throws {
        try await transfer(disconnectWiFi: true)
    }

    func testWindowCountsQueuedFragmentsAndCapsFastAcks() throws {
        var window = FileSendWindow()
        var sequence: UInt64 = 1
        let frame = defaultStreamChunkSize
        let block = FileSendWindow.Block(offset: 0, length: 2 * frame - blockHeaderLen, started: 100)
        window.wrote(frames: 1, bytes: frame, completing: nil, now: 100)
        window.wrote(frames: 1, bytes: frame, completing: block, now: 100)
        XCTAssertFalse(window.canWrite(1))
        XCTAssertTrue(window.acknowledge(1, now: 100.02).isEmpty) // STREAM_OPEN
        XCTAssertTrue(window.acknowledge(2, now: 100.05).isEmpty)
        XCTAssertEqual(window.pendingBytes, frame)
        XCTAssertEqual(window.acknowledge(3, now: 100.10).map(\.length), [block.length])
        XCTAssertGreaterThan(window.limit, 128 * 1024)
        sequence = 3

        for _ in 0..<64 {
            let size = try XCTUnwrap(window.blockLimit(negotiated: 4 * 1024 * 1024))
            // The path delivers promptly despite an 85 ms base RTT.
            let fast = FileSendWindow.Block(offset: 0, length: size, started: 110)
            window.wrote(frames: 3, bytes: size + blockHeaderLen, completing: fast, now: 110)
            sequence += 3
            XCTAssertTrue(window.acknowledge(sequence - 1, now: 110.075).isEmpty)
            XCTAssertEqual(window.acknowledge(sequence, now: 110.085).map(\.length), [size])
        }
        XCTAssertEqual(window.limit, 2 * 1024 * 1024)
        XCTAssertFalse(window.canWrite(window.limit + 1))
        let delayed = FileSendWindow.Block(offset: 0, length: frame, started: 111)
        window.wrote(frames: 1, bytes: frame, completing: delayed, now: 111)
        _ = window.acknowledge(sequence + 1, now: 111.25)
        XCTAssertEqual(window.limit, 1024 * 1024)
    }

    func testSinglePathKeepsFullWindowAndJoiningPeerStartsSmall() {
        var window = FileSendWindow()
        window.isOnlyPath = true
        XCTAssertTrue(window.canWrite(2 * 1024 * 1024))
        window.wrote(frames: 8, bytes: 512 * 1024, completing: nil, now: 0)
        window.isOnlyPath = false
        XCTAssertFalse(window.canWrite(1))
        XCTAssertTrue(window.acknowledge(8, now: 0.080).isEmpty)
        XCTAssertEqual(window.pendingBytes, 512 * 1024)
        _ = window.acknowledge(9, now: 0.085)
        XCTAssertEqual(window.pendingBytes, 0)
        XCTAssertEqual(window.limit, 128 * 1024)
        let joining = FileSendWindow()
        XCTAssertLessThanOrEqual(joining.blockLimit(negotiated: 1024 * 1024) ?? 0, 64 * 1024)
        XCTAssertFalse(joining.canWrite(128 * 1024 + 1))
    }

    func testRetrySplitsReturnedBlocksWithoutDuplicatingAnActiveTakeover() {
        let queue = MultipathFileJobQueue(missing: [(0, 1024 * 1024)], blockSize: 1024 * 1024, startedAt: 0)
        XCTAssertEqual(queue.nextBlock(group: "usb", now: 0), .block(offset: 0, length: 1024 * 1024, takeover: false))
        XCTAssertEqual(queue.nextBlock(group: "lan", now: 1, maxLength: 64 * 1024), .block(offset: 0, length: 1024 * 1024, takeover: true))
        queue.returnInflight(group: "usb")
        if case .wait = queue.nextBlock(group: "lan", now: 1) {} else { XCTFail("Takeover is still owned") }
        queue.returnInflight(group: "lan")
        for part in 0..<16 {
            let offset = Int64(part * 64 * 1024)
            XCTAssertEqual(queue.nextBlock(group: "usb", now: 2, activeGroupCount: 1, maxLength: 64 * 1024),
                           .block(offset: offset, length: 64 * 1024, takeover: false))
            queue.markDone(offset: offset, length: 64 * 1024, group: "usb", durationSec: 0.01)
        }
        XCTAssertTrue(queue.isFinished)
    }

    private func transfer(disconnectWiFi: Bool, receiverWindow: Int? = nil) async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let inbox = directory.appendingPathComponent("inbox")
        try FileManager.default.createDirectory(at: inbox, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let source = directory.appendingPathComponent("source.bin")
        var page = Data((0..<4096).map { UInt8(truncatingIfNeeded: $0 * 37 + $0 / 256) })
        var bytes = Data(capacity: 16 * 1024 * 1024)
        for index in 0..<4096 {
            page[0] = UInt8(index >> 8)
            page[1] = UInt8(truncatingIfNeeded: index)
            bytes.append(page)
        }
        try bytes.write(to: source)

        var config = ConnektConfig()
        config.advanced.enableLanDiscovery = false
        config.advanced.rememberLastLanUrl = false
        let sender = ConnektClient(config: config, ephemeralIdentity: true)
        let receiver = ConnektClient(config: config, ephemeralIdentity: true)
        let counts = WireCounts(receiverWindow: receiverWindow)
        let usb = Link(11, .usbmux, counts: counts)
        let lan = Link(12, .lan, counts: counts, disconnectBeforeFirstChunk: disconnectWiFi)
        let usbBack = Link(21, .usbmux), lanBack = Link(22, .lan)
        let sub = receiver.channel("slow-link").onFile { file in try await file.saveTo(inbox) }
        sender.start()
        receiver.start()
        defer { sub.cancel(); sender.stop(); receiver.stop() }

        for (outgoing, reply) in [(usb, usbBack), (lan, lanBack)] {
            outgoing.remote = receiver.session
            outgoing.other = reply
            reply.remote = sender.session
            reply.other = outgoing
            for (client, link) in [(sender, outgoing), (receiver, reply)] {
                client.session.handleLinkOpened(link)
                let hello = HelloAckHeader(hubId: "file-hub", hubVersion: "0.3.0", acceptedPeerId: client.peerId,
                    heartbeatIntervalMs: 10_000, caps: [ProtocolConstants.capReliableFailover,
                    ProtocolConstants.capParallelLinks, ProtocolConstants.capMultipathV1],
                    lastRxSeq: 0, resumed: link.kind == .lan, wiredUsb: link.kind == .usbmux)
                client.session.handleFrame(link, try Frame.withJsonHeader(type: .helloAck, headerObj: hello))
            }
        }
        XCTAssertEqual(sender.connection.paths.count, 2)
        let receipt = try await sender.channel("slow-link").sendFileTo(receiver.peerId, source,
            options: FileSendOptions(timeoutMs: 5_000))
        XCTAssertEqual(receipt.size, Int64(bytes.count))
        XCTAssertEqual(try Data(contentsOf: inbox.appendingPathComponent(receipt.name)), bytes)
        let measured = counts.snapshot
        if let receiverWindow {
            print("iOS receive window = \(receiverWindow), peak outstanding wire bytes = \(counts.maximumAhead), progress calls = \(counts.polls)")
            XCTAssertGreaterThan(counts.polls, 10)
            // The counters include the 12-byte file block headers.
            XCTAssertLessThanOrEqual(counts.maximumAhead, receiverWindow + 16 * 1024)
            return
        }
        XCTAssertGreaterThan(measured.usb, 8 * 1024 * 1024)
        if disconnectWiFi {
            XCTAssertFalse(lan.isOpen)
            XCTAssertEqual(measured.wifi, 0)
            XCTAssertGreaterThanOrEqual(measured.usb, bytes.count)
        } else {
            XCTAssertGreaterThan(measured.wifi, 0)
        }
        print("iOS file wire bytes: USB=\(measured.usb) WiFi=\(measured.wifi) WiFi after USB=\(measured.tail)")
        XCTAssertLessThanOrEqual(measured.tail, 4 * defaultStreamChunkSize)
    }
}
