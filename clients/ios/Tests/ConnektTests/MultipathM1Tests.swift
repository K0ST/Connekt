import Foundation
import XCTest
@testable import ConnektClient

final class MultipathM1Tests: XCTestCase {

    private final class MockLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64
        let kind: TransportKind
        let resourceGroup: String
        private let lock = NSLock()
        private var open = true
        private var sent: [Frame] = []
        private let onSend: (@Sendable (Frame) -> Void)?

        init(linkId: UInt64, kind: TransportKind, group: String? = nil, onSend: (@Sendable (Frame) -> Void)? = nil) {
            self.linkId = linkId
            self.kind = kind
            self.resourceGroup = group ?? physicalGroup(kind)
            self.onSend = onSend
        }

        var isOpen: Bool { lock.withLock { open } }
        var frames: [Frame] { lock.withLock { sent } }

        func sendFrame(_ frame: Frame) throws {
            let isStillOpen = lock.withLock { open }
            guard isStillOpen else { throw ConnektError(.peerOffline, "closed") }
            onSend?(frame)
            lock.withLock { sent.append(frame) }
        }

        func sendFrameAsync(_ frame: Frame) async throws {
            try sendFrame(frame)
        }

        func close() {
            lock.withLock { open = false }
        }
    }

    func testDomainScopedSequencingAndPingProbeCodec() {
        let state = MultipathReliableState()
        let d1 = state.stampAndRecord(Frame(type: .data, payload: Data("a".utf8)), linkId: 1)
        let s1 = state.stampAndRecord(Frame(type: .streamOpen, streamId: 1), linkId: 1)
        let s2 = state.stampAndRecord(Frame(type: .streamOpen, streamId: 3), linkId: 1)
        let d2 = state.stampAndRecord(Frame(type: .req, reqId: 1, payload: Data("b".utf8)), linkId: 1)

        XCTAssertEqual(d1.seq, 1)
        XCTAssertEqual(d2.seq, 2)
        XCTAssertEqual(s1.seq, 1)
        XCTAssertEqual(s2.seq, 1)

        // Out-of-order stream frame must never block Lane 0 delivery.
        let rx = MultipathReliableState()
        let oooStream = Frame(type: .streamChunk, streamId: 2, payload: Data([1, 2])).withSeq(2)
        XCTAssertTrue(rx.onInboundFrame(oooStream).ready.isEmpty)
        let lane0 = Frame(type: .data, payload: Data("hi".utf8)).withSeq(1)
        let res = rx.onInboundFrame(lane0)
        XCTAssertEqual(res.ready.count, 1)
        XCTAssertEqual(rx.lane0RxSeq, 1)

        // Ping probe roundtrip.
        let origin: TimeInterval = 100.0
        let payload = encodePingProbe(originUptime: origin, now: origin + 0.005)
        let rtt = decodePongRttMs(originUptime: origin, payload: payload, now: origin + 0.0175)
        XCTAssertNotNil(rtt)
        XCTAssertEqual(rtt ?? 0, 12.5, accuracy: 0.2)
    }

    func testLinkProfilerRoutesLane0AndAppliesHysteresis() {
        let profiler = LinkProfiler()
        let usb = MockLink(linkId: 10, kind: .usbmux)
        let lan = MockLink(linkId: 20, kind: .lan)
        let t0: TimeInterval = 1000.0

        profiler.addLink(usb, writer: nil, now: t0)
        profiler.addLink(lan, writer: nil, now: t0)
        profiler.recordRttMs(10, rttMs: 2.0)
        profiler.recordRttMs(20, rttMs: 8.0)

        XCTAssertEqual(profiler.selectLane0Link(now: t0)?.linkId, 10)

        // Pin stream 1 to USB.
        let sel0 = profiler.selectStreamLink(streamId: 1, now: t0)
        XCTAssertEqual(sel0?.0.linkId, 10)
        XCTAssertEqual(sel0?.1, false)

        // Degrade USB (<3s must NOT migrate).
        profiler.recordRttMs(10, rttMs: 40.0)
        profiler.recordRttMs(10, rttMs: 40.0)
        profiler.recordRttMs(10, rttMs: 40.0)
        profiler.recordRttMs(20, rttMs: 5.0)
        let sel1 = profiler.selectStreamLink(streamId: 1, now: t0 + 1.5)
        XCTAssertEqual(sel1?.0.linkId, 10)
        XCTAssertEqual(sel1?.1, false)

        // Sustained >=3s DOES migrate.
        let sel2 = profiler.selectStreamLink(streamId: 1, now: t0 + 5.0)
        XCTAssertEqual(sel2?.0.linkId, 20)
        XCTAssertEqual(sel2?.1, true)
    }

    func testNewBusinessPrefersPolicyFamilyThenLatencyWithinFamily() {
        let profiler = LinkProfiler()
        let usb = MockLink(linkId: 1, kind: .usbmux)
        let slowLan = MockLink(linkId: 2, kind: .lan)
        let fastLan = MockLink(linkId: 3, kind: .lan)
        let sharedRadio = MockLink(linkId: 4, kind: TransportKind("radio"), group: "lan")
        for (link, rtt) in [(usb, 2.0), (slowLan, 90.0), (fastLan, 30.0), (sharedRadio, 1.0)] {
            profiler.addLink(link, writer: nil)
            profiler.recordRttMs(link.linkId, rttMs: rtt)
        }
        let order = ["lan", "usb"]
        XCTAssertEqual(profiler.selectLane0Link(prefer: order, forNewBusiness: true)?.linkId, fastLan.linkId)
        profiler.setHealthy(fastLan.linkId, healthy: false)
        XCTAssertEqual(profiler.selectLane0Link(prefer: order, forNewBusiness: true)?.linkId, slowLan.linkId)
        slowLan.close()
        XCTAssertEqual(profiler.selectLane0Link(prefer: order, forNewBusiness: true)?.linkId, usb.linkId)
        XCTAssertEqual(profiler.selectLane0Link(forNewBusiness: true)?.linkId, sharedRadio.linkId)
    }

    func testReqDedupCacheIsBoundedAndDropsDuplicates() {
        let cache = ReqDedupCache(capacity: 16)
        XCTAssertTrue(cache.checkAndRecord(42))
        XCTAssertFalse(cache.checkAndRecord(42))
        for id in UInt32(100)..<UInt32(120) {
            XCTAssertTrue(cache.checkAndRecord(id))
        }
        XCTAssertTrue(cache.checkAndRecord(42))
    }

    private final class Box<T>: @unchecked Sendable {
        private let lock = NSLock()
        private var value: T
        init(_ value: T) { self.value = value }
        func mutate(_ body: (inout T) -> Void) { lock.withLock { body(&value) } }
        func read() -> T { lock.withLock { value } }
    }

    func testSessionManagerMultipathConnectionPathsAndReqDedup() async throws {
        var cfg = ConnektConfig()
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        defer { sm.stop() }

        let observed = Box<[ConnectionInfo]>([])
        let sub = sm.onConnectionChanged { info in
            observed.mutate { $0.append(info) }
        }
        defer { sub.cancel() }

        let reqCount = Box<Int>(0)
        let reqSub = sm.onRequest(channel: "rpc") { req in
            reqCount.mutate { $0 += 1 }
            return Payload.of("ok:\(req.text)")
        }
        defer { reqSub.cancel() }

        sm.start()
        let usb = MockLink(linkId: 101, kind: .usbmux)
        let lan = MockLink(linkId: 102, kind: .lan)

        sm.handleLinkOpened(usb)
        let usbAck = try Frame.withJsonHeader(
            type: .helloAck,
            headerObj: HelloAckHeader(
                hubId: "hub-mp",
                hubVersion: "0.3.0",
                acceptedPeerId: sm.peerId,
                heartbeatIntervalMs: 10_000,
                caps: [ProtocolConstants.capReliableFailover, ProtocolConstants.capParallelLinks, ProtocolConstants.capMultipathV1],
                lastRxSeq: 0,
                resumed: false,
                wiredUsb: true
            )
        )
        sm.handleFrame(usb, usbAck)

        sm.handleLinkOpened(lan)
        let lanAck = try Frame.withJsonHeader(
            type: .helloAck,
            headerObj: HelloAckHeader(
                hubId: "hub-mp",
                hubVersion: "0.3.0",
                acceptedPeerId: sm.peerId,
                heartbeatIntervalMs: 10_000,
                caps: [ProtocolConstants.capReliableFailover, ProtocolConstants.capParallelLinks, ProtocolConstants.capMultipathV1],
                lastRxSeq: 0,
                resumed: true
            )
        )
        sm.handleFrame(lan, lanAck)

        XCTAssertEqual(sm.connection.paths.count, 2)
        XCTAssertTrue(sm.connection.paths.contains { $0.transport == "usbmux" && $0.group == "usb" && $0.healthy })
        XCTAssertTrue(sm.connection.paths.contains { $0.transport == "lan" && $0.group == "lan" && $0.healthy })
        XCTAssertTrue(observed.read().contains { $0.paths.count == 2 })

        // Duplicate REQ frames (same reqId=88) must run handler exactly once.
        let reqHdr = RouteHeader(src: "pc", dst: sm.peerId, ch: "rpc")
        let req1 = try Frame.withJsonHeader(type: .req, headerObj: reqHdr, payload: Data("once".utf8), reqId: 88).withSeq(1)
        let req2 = try Frame.withJsonHeader(type: .req, headerObj: reqHdr, payload: Data("once".utf8), reqId: 88).withSeq(2)
        sm.handleFrame(usb, req1)
        sm.handleFrame(lan, req2)
        try await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(reqCount.read(), 1)
    }

    func testLinkUnackedBytesExcludesAckedSentMetaPrefix() {
        let state = MultipathReliableState()
        let payload = Data(repeating: 0xAB, count: 4096)
        // Stamp 10 stream frames on link 10.
        var seqs: [UInt64] = []
        for _ in 0..<10 {
            let f = state.stampAndRecord(Frame(type: .streamChunk, streamId: 1, payload: payload), linkId: 10, now: 100.0)
            seqs.append(f.seq)
        }
        let oneFrameBytes = frameAccountedBytes(Frame(type: .streamChunk, streamId: 1, payload: payload))
        XCTAssertEqual(state.linkUnackedBytes([10]), oneFrameBytes * 10)

        // ACK the first 7 frames (sentMetaHead advances to 7 without compacting because 7 < 256 and 7 < 10).
        let ackRes = state.onAck(domain: 1, ackSeq: seqs[6], now: 100.05)
        XCTAssertEqual(ackRes.freed, 7)

        // Only the remaining 3 unacked frames must be counted!
        XCTAssertEqual(state.linkUnackedBytes([10]), oneFrameBytes * 3)
    }

    func testRecordReplaySentUpdatesLinkIdAndStalledLinkIdsFiltersEvictedLinks() {
        let state = MultipathReliableState()
        let f1 = state.stampAndRecord(Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 1, count: 1024)), linkId: 10, now: 100.0)
        let f2 = state.stampAndRecord(Frame(type: .streamChunk, streamId: 3, payload: Data(repeating: 2, count: 1024)), linkId: 10, now: 100.0)
        let frameBytes = frameAccountedBytes(f1)

        // With timeout 0ms, link 10 is stalled when in activeLinkIds, but filtered out when evicted.
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 0.0, activeLinkIds: [10, 20]), [10])
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 0.0, activeLinkIds: [20]), [])

        // Simulate eviction of link 10 and replay of f1, f2 onto link 20.
        let replayed = state.prepareReplaysForEvictedLink(10)
        XCTAssertEqual(replayed, 2)
        while let (domain, frame) = state.popNextReplay() {
            state.recordReplaySent(domain: domain, seq: frame.seq, linkId: 20, now: 101.0)
        }

        // Unacked bytes now belong to link 20, not evicted link 10.
        XCTAssertEqual(state.linkUnackedBytes([10]), 0)
        XCTAssertEqual(state.linkUnackedBytes([20]), frameBytes * 2)
        XCTAssertEqual(f1.seq, 1)
        XCTAssertEqual(f2.seq, 2)

        // Stall detection now reports active link 20 (and ignores evicted link 10).
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 0.0, activeLinkIds: [20]), [20])
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 0.0, activeLinkIds: [10]), [])
    }

    func testPartialResumeDetectsASecondStallOnTheNewLink() {
        let state = MultipathReliableState()
        for _ in 0..<2 {
            _ = state.stampAndRecord(Frame(type: .streamChunk, streamId: 3, payload: Data([1])), linkId: 10)
        }
        XCTAssertEqual(state.prepareAllReplays(lane0RemoteRx: 0, streamRemoteRx: [3: 1]), 1)
        guard let (id, frame) = state.popNextReplay() else { return XCTFail("Missing replay") }
        state.recordReplaySent(domain: id, seq: frame.seq, linkId: 20)
        XCTAssertEqual(state.linkUnackedBytes([10]), 0)
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 0, activeLinkIds: [20]), [20])
    }

    func testFullWriterLetsAnotherStreamPassWithoutReorderingItsOwnFrames() async throws {
        let blocked = Box(true)
        let sent = Box<[UInt8]>([])
        let fastSent = expectation(description: "USB sends while LAN is full")
        let slowDrained = expectation(description: "LAN sends in order")
        let link = MockLink(linkId: 1, kind: .lan)
        let scheduler = OutboundScheduler(
            selectLink: { link }, reliableSession: ReliableSession(), isReliableMode: { true },
            isMultipathMode: { true }, dispatchMultipathEntry: { frame, _, _ in
                if frame.streamId == 1 && blocked.read() { return .requeueBulk }
                let value = frame.payload.first!
                sent.mutate { $0.append(value) }
                if value == 3 { fastSent.fulfill() }
                if value == 2 { slowDrained.fulfill() }
                return .dispatched
            })
        scheduler.start()
        defer { scheduler.stop() }
        let frames = [(UInt32(1), UInt8(1)), (1, 2), (3, 3)].map {
            Frame(type: .streamChunk, streamId: $0.0, payload: Data([$0.1]))
        }
        XCTAssertTrue(scheduler.enqueueBestEffortBatch(frames))
        await fulfillment(of: [fastSent], timeout: 1)
        XCTAssertEqual(sent.read(), [3])
        blocked.mutate { $0 = false }
        scheduler.triggerPump()
        await fulfillment(of: [slowDrained], timeout: 1)
        XCTAssertEqual(sent.read(), [3, 1, 2])
    }

    func testOutboundSchedulerRequeueAndDrainImmediatelyDrainsMigratedReplays() async throws {
        let drainCount = Box<Int>(0)
        let dispatchCalls = Box<Int>(0)
        let link = MockLink(linkId: 77, kind: .lan)

        let scheduler = OutboundScheduler(
            selectLink: { link },
            reliableSession: ReliableSession(),
            isReliableMode: { true },
            isMultipathMode: { true },
            canSendMultipath: { _, _ in true },
            drainMultipathControl: {
                drainCount.mutate { $0 += 1 }
                return []
            },
            dispatchMultipathEntry: { _, _, _ in
                var call = 0
                dispatchCalls.mutate {
                    $0 += 1
                    call = $0
                }
                // First call simulates stream migration preparing replays; second call dispatches the frame.
                return call == 1 ? .requeueAndDrain : .dispatched
            }
        )
        scheduler.start()
        defer { scheduler.stop() }

        let chunk = Frame(type: .streamChunk, streamId: 5, payload: Data([1, 2, 3]))
        try await withFileTimeout(ms: 2_000, message: "Scheduler stalled on requeueAndDrain") {
            try await scheduler.enqueueReliable(chunk, forceBulk: true)
        }
        XCTAssertEqual(dispatchCalls.read(), 2)
        XCTAssertGreaterThanOrEqual(drainCount.read(), 2)
    }

    func testStreamCloseTombstoneReAcksLateDuplicateWithoutRecreatingStreamRx() {
        let state = MultipathReliableState()
        let sid: UInt32 = 42

        let open = Frame(type: .streamOpen, streamId: sid).withSeq(1)
        let chunk = Frame(type: .streamChunk, streamId: sid, payload: Data([1, 2, 3])).withSeq(2)
        let close = Frame(type: .streamClose, streamId: sid).withSeq(3)

        XCTAssertEqual(state.onInboundFrame(open, linkId: 10).ready.count, 1)
        XCTAssertEqual(state.onInboundFrame(chunk, linkId: 10).ready.count, 1)
        let closeRes = state.onInboundFrame(close, linkId: 10)
        XCTAssertEqual(closeRes.ready.count, 1)
        XCTAssertEqual(state.activeStreamRxCount, 0)
        let initialAcks = state.takeImmediateAcks()
        XCTAssertEqual(initialAcks.count, 1)
        XCTAssertEqual(initialAcks[0].0, sid)
        XCTAssertEqual(initialAcks[0].1, 3)

        // Late tail duplicate (seq <= finalSeq) arrives on another link: must drop silently,
        // NOT recreate streamRx, and re-queue immediate ACK with finalSeq=3 on that link.
        let lateDupClose = Frame(type: .streamClose, streamId: sid).withSeq(3)
        let dupCloseRes = state.onInboundFrame(lateDupClose, linkId: 20)
        XCTAssertTrue(dupCloseRes.ready.isEmpty)
        XCTAssertTrue(dupCloseRes.hasImmediateAck)
        XCTAssertEqual(state.activeStreamRxCount, 0)
        let dupAcks = state.takeImmediateAcks()
        XCTAssertEqual(dupAcks.count, 1)
        XCTAssertEqual(dupAcks[0].0, sid)
        XCTAssertEqual(dupAcks[0].1, 3)
        XCTAssertEqual(dupAcks[0].2, 20)

        // Even an earlier sequence duplicate (seq=1) must be dropped without recreating streamRx.
        let lateDupOpen = Frame(type: .streamOpen, streamId: sid).withSeq(1)
        let dupOpenRes = state.onInboundFrame(lateDupOpen, linkId: 20)
        XCTAssertTrue(dupOpenRes.ready.isEmpty)
        XCTAssertEqual(state.activeStreamRxCount, 0)
        let dupOpenAcks = state.takeImmediateAcks()
        XCTAssertEqual(dupOpenAcks.count, 1)
        XCTAssertEqual(dupOpenAcks[0].1, 3)
    }

    func testPerLinkAckProgressPreventsFalseEvictionOnActiveLink() throws {
        let state = MultipathReliableState()
        let t0 = ProcessInfo.processInfo.systemUptime
        // Domain 1 has an unacked frame on link 10.
        _ = state.stampAndRecord(Frame(type: .streamChunk, streamId: 1, payload: Data(repeating: 1, count: 128)), linkId: 10, now: t0)
        // Domain 2 also sends a frame on link 10.
        let f2 = state.stampAndRecord(Frame(type: .streamChunk, streamId: 2, payload: Data(repeating: 2, count: 128)), linkId: 10, now: t0)

        // Wait briefly so domain 1's stallDurationMs() exceeds a small timeout (25ms).
        Thread.sleep(forTimeInterval: 0.04)
        let t1 = ProcessInfo.processInfo.systemUptime
        // Without any ACK on link 10, link 10 is considered stalled for a 25ms timeout.
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 25.0, activeLinkIds: [10, 20], now: t1), [10])

        // Domain 2 receives an ACK on link 10 at t1 -> link 10 just proved it is alive!
        let ackRes = state.onAck(domain: 2, ackSeq: f2.seq, now: t1)
        XCTAssertEqual(ackRes.freed, 1)

        // Even though domain 1 is still stalled > 25ms, link 10's recent ACK prevents false eviction.
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 25.0, activeLinkIds: [10, 20], now: t1 + 0.01), [])

        // Once link 10 itself goes silent for >= 25ms, eviction is allowed again.
        XCTAssertEqual(state.stalledLinkIds(ackStallTimeoutMs: 25.0, activeLinkIds: [10, 20], now: t1 + 0.05), [10])
    }

    func testMultipathStateRespectsMaxReorderBytesAndHealthyPathGroupsFallback() throws {
        // Reorder buffer capped to 2048 bytes: first out-of-order 1500B chunk fits, second overflows and is dropped.
        let state = MultipathReliableState(maxReplayBytes: 64 * 1024, maxReorderBytes: 2048)
        let ooo2 = Frame(type: .streamChunk, streamId: 9, payload: Data(repeating: 0xAA, count: 1500)).withSeq(2)
        let ooo3 = Frame(type: .streamChunk, streamId: 9, payload: Data(repeating: 0xBB, count: 1500)).withSeq(3)
        XCTAssertTrue(state.onInboundFrame(ooo2, linkId: 1).ready.isEmpty)
        XCTAssertTrue(state.onInboundFrame(ooo3, linkId: 1).ready.isEmpty)
        // Deliver seq=1: seq=2 drains from reorder buffer, seq=3 was dropped by cap.
        let f1 = Frame(type: .streamOpen, streamId: 9).withSeq(1)
        let res = state.onInboundFrame(f1, linkId: 1)
        XCTAssertEqual(res.ready.map(\.seq), [1, 2])

        // Non-multipath SessionManager still returns healthyPathGroups() derived from authenticatedLinks.
        var cfg = ConnektConfig()
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        defer { sm.stop() }
        sm.start()
        let lan = MockLink(linkId: 201, kind: .lan)
        sm.handleLinkOpened(lan)
        let ack = try Frame.withJsonHeader(
            type: .helloAck,
            headerObj: HelloAckHeader(
                hubId: "hub-legacy",
                hubVersion: "0.2.0",
                acceptedPeerId: sm.peerId,
                heartbeatIntervalMs: 10_000,
                caps: [ProtocolConstants.capReliableFailover],
                lastRxSeq: 0,
                resumed: false
            )
        )
        sm.handleFrame(lan, ack)
        XCTAssertEqual(sm.healthyPathGroups(), ["lan"])
    }
}
