import Foundation
import XCTest
@testable import ConnektClient

/// Category 4: Reliable session replay, out-of-order reassembly, same-kind/cross-kind transport
/// replacement (02-iOS), stale cursor & Hub restart handling (03-iOS), and OOO byte caps (M2-iOS).
final class ReliableFailoverTests: XCTestCase {
    private final class FaultyMockLink: FrameLink, @unchecked Sendable {
        let linkId: UInt64
        let kind: TransportKind
        private let lock = NSLock()
        private var openState = true
        private let failAfterWrites: Int?
        private let blackholeAfterWrites: Int?
        private var writes = 0
        private var blackholed = 0
        private var recorded: [Frame] = []
        private var onCloseCallback: (@Sendable (FrameLink) -> Void)?

        init(
            linkId: UInt64,
            kind: TransportKind,
            failAfterWrites: Int? = nil,
            blackholeAfterWrites: Int? = nil,
            onClose: (@Sendable (FrameLink) -> Void)? = nil
        ) {
            self.linkId = linkId
            self.kind = kind
            self.failAfterWrites = failAfterWrites
            self.blackholeAfterWrites = blackholeAfterWrites
            self.onCloseCallback = onClose
        }

        var isOpen: Bool { lock.withLock { openState } }
        var frames: [Frame] { lock.withLock { recorded } }
        var blackholedCount: Int { lock.withLock { blackholed } }

        func sendFrame(_ frame: Frame) throws {
            // Validate real wire encoding just like TcpFrameLink / WebSocketFrameLink (Round 3 B3).
            _ = try frame.encode()
            try lock.withLock {
                guard openState else { throw ConnektError(.peerOffline, "link closed") }
                if frame.hasSeq {
                    writes += 1
                    if let bhLimit = blackholeAfterWrites, writes > bhLimit {
                        // Simulate silent in-flight loss on a half-open USB/Wi-Fi wire.
                        blackholed += 1
                        return
                    }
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
            let cb: (@Sendable (FrameLink) -> Void)?
            let shouldNotify: Bool
            lock.lock()
            shouldNotify = openState
            openState = false
            cb = onCloseCallback
            lock.unlock()
            if shouldNotify {
                cb?(self)
            }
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

    private func makeTestSessionManager(sessionResumeTimeoutMs: Int = 5_000) -> SessionManager {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.advanced.sessionResumeTimeoutMs = sessionResumeTimeoutMs
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        sm.start()
        return sm
    }

    private func makeReliableHelloAck(
        peerId: String,
        resumed: Bool,
        lastRxSeq: UInt64 = 0,
        hubId: String = "hub-1",
        hubVersion: String = "0.1.0",
        appId: String? = nil,
        lanUrls: [String]? = nil,
        parallel: Bool = false,
        multipath: Bool = false,
        policy: ConnectionPolicy? = nil,
        wired: Bool? = nil,
        policyCap: Bool = true,
        policyError: String? = nil
    ) throws -> Frame {
        let ack = HelloAckHeader(
            appId: appId,
            hubId: hubId,
            hubVersion: hubVersion,
            acceptedPeerId: peerId,
            heartbeatIntervalMs: 30_000,
            lanUrls: lanUrls,
            caps: (policyError == nil ? [ProtocolConstants.capReliableFailover] : [])
                + (parallel ? [ProtocolConstants.capParallelLinks] : [])
                + (multipath ? [ProtocolConstants.capMultipathV1] : [])
                + ((policy != nil || policyError != nil) && policyCap ? [ProtocolConstants.capConnectionPolicy] : []),
            lastRxSeq: lastRxSeq,
            resumed: resumed,
            connection: policy,
            wiredUsb: wired,
            connectionError: policyError
        )
        return try Frame.withJsonHeader(type: .helloAck, headerObj: ack)
    }

    private func waitUntil(timeoutSec: Double = 2.0, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeoutSec)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        XCTFail("Condition not met within \(timeoutSec)s")
    }

    func testFileOfferSurvivesBriefLossButExpiresOnSessionReset() async throws {
        for freshHub in [false, true] {
            var cfg = ConnektConfig()
            cfg.advanced.usbPortRange = 0...0
            cfg.advanced.sessionResumeTimeoutMs = freshHub ? 5_000 : 250
            let client = ConnektClient(config: cfg, ephemeralIdentity: true)
            let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: root) }
            let sub = client.channel("docs").onFile { file in try await file.saveTo(root) }
            client.start()
            defer { sub.cancel(); client.stop() }
            let session = client.session
            let first = FaultyMockLink(linkId: 1, kind: .lan)
            session.handleLinkOpened(first)
            session.handleFrame(first, try makeReliableHelloAck(peerId: client.peerId, resumed: false))
            let generation = session.fileGeneration
            let offer = FileCommand(op: "offer", id: "file", attempt: "a", name: "a.txt", size: 1)
            let request = try Frame.withJsonHeader(type: .req,
                headerObj: RouteHeader(src: "pc", ch: fileChannelPrefix + "docs"),
                payload: fileEncoder().encode(offer), reqId: 1)
            session.handleFrame(first, request.withSeq(1))
            try await waitUntil { first.frames.contains { $0.type == .resp && $0.reqId == 1 } }
            func partials() -> [String] {
                ((try? FileManager.default.contentsOfDirectory(atPath: root.path)) ?? []).filter { $0.hasSuffix(".part") }
            }
            XCTAssertEqual(partials().count, 1)
            session.handleLinkClosed(first)
            XCTAssertEqual(session.fileGeneration, generation)
            XCTAssertEqual(partials().count, 1)
            if freshHub {
                let next = FaultyMockLink(linkId: 2, kind: .lan)
                session.handleLinkOpened(next)
                session.handleFrame(next, try makeReliableHelloAck(peerId: client.peerId, resumed: false, hubId: "new"))
            }
            try await waitUntil { session.fileGeneration != generation && partials().isEmpty }
            XCTAssertEqual(client.isConnected, freshHub)
        }
    }

    func testChannelRoutesMessagesAndEmptyRequestsToTheirIntendedDestinations() async throws {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        let client = ConnektClient(config: cfg, ephemeralIdentity: true)
        client.start()
        defer { client.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .lan)
        client.session.handleLinkOpened(link)
        client.session.handleFrame(link, try makeReliableHelloAck(peerId: client.peerId, resumed: false))
        let channel = client.channel("chat")
        try await channel.send("computer")
        XCTAssertTrue(channel.post(Payload.of("queued")))
        try await channel.sendTo("peer-a", "one")
        try await channel.sendTo(["peer-a", "peer-b"], Data("two".utf8))
        XCTAssertTrue(channel.postTo(["peer-c", "peer-d"], "queued-two"))
        try await channel.broadcast(Payload.of("all"))
        try await channel.sendTo(Target.all, "dynamic")
        try await waitUntil { link.frames.filter { $0.type == .data }.count == 7 }
        let messages = link.frames.filter { $0.type == .data }
        func route(_ text: String) throws -> RouteHeader {
            let frame = try XCTUnwrap(messages.first { $0.payload == Data(text.utf8) })
            return try frame.parseHeader(RouteHeader.self)
        }
        XCTAssertEqual(try route("computer").dst, Target.pc)
        XCTAssertEqual(try route("queued").dst, Target.pc)
        XCTAssertEqual(try route("one").dst, "peer-a")
        XCTAssertEqual(try route("two").dsts, ["peer-a", "peer-b"])
        XCTAssertEqual(try route("queued-two").dsts, ["peer-c", "peer-d"])
        XCTAssertEqual(try route("all").dst, Target.all)
        XCTAssertEqual(try route("dynamic").dst, Target.all)

        async let pc = channel.request()
        async let peer = channel.requestTo("peer-a", timeoutMs: 3_000)
        try await waitUntil { link.frames.filter { $0.type == .req }.count == 2 }
        for (index, req) in link.frames.filter({ $0.type == .req }).enumerated() {
            XCTAssertTrue(req.payload.isEmpty)
            let dst = try XCTUnwrap(req.parseHeader(RouteHeader.self).dst)
            let response = try Frame.withJsonHeader(
                type: .resp, headerObj: RouteHeader(src: dst, dst: client.peerId, ch: "chat"),
                payload: Data(dst.utf8), reqId: req.reqId
            ).withSeq(UInt64(index + 1))
            client.session.handleFrame(link, response)
        }
        let replies = try await (pc, peer)
        XCTAssertEqual(replies.0.text, Target.pc)
        XCTAssertEqual(replies.1.text, "peer-a")
    }

    func testSilentHandshakeAndHalfOpenLinkRespectConfiguredTimeouts() async throws {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.handshakeTimeoutMs = 150
        cfg.advanced.readTimeoutMs = 400
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        sm.start()
        defer { sm.stop() }
        let silent = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm.handleLinkOpened(silent)
        try await waitUntil(timeoutSec: 1.5) { !silent.isOpen }
        sm.handleFrame(silent, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        XCTAssertFalse(sm.isConnected)

        let live = FaultyMockLink(linkId: 2, kind: .lan)
        sm.handleLinkOpened(live)
        sm.handleFrame(live, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        for _ in 0..<5 {
            try await Task.sleep(nanoseconds: 50_000_000)
            sm.handleFrame(live, Frame(type: .pong))
            XCTAssertTrue(sm.isConnected)
        }
        try await waitUntil(timeoutSec: 1.5) { !live.isOpen && sm.isInGraceWindowSnapshot }
        XCTAssertFalse(sm.isConnected)
    }

    func testQuietSessionFlushesOneAckAndReplaysAfterStalledUsb() async throws {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.ackStallTimeoutMs = 80
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        sm.start()
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux, blackholeAfterWrites: 0)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let data = try Frame.withJsonHeader(type: .data, headerObj: RouteHeader(src: "pc", dst: sm.peerId, ch: "test"))
        sm.handleFrame(usb, data.withSeq(1))
        try await waitUntil { usb.frames.contains { $0.ackSeq() == 1 } }
        try await sm.send(channel: "test", data: Data([42]), to: Target.pc)

        let lan = FaultyMockLink(linkId: 2, kind: .lan)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: true))
        try await waitUntil { lan.frames.contains { $0.seq == 1 && $0.payload == Data([42]) } }
        XCTAssertFalse(usb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, lan.linkId)
    }

    func testDroppingClientReleasesIdleLanReconnectLoop() async throws {
        var cfg = ConnektConfig()
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        cfg.lan = LanConfig(url: "ws://127.0.0.1:1/ws")
        var client: ConnektClient? = ConnektClient(config: cfg, ephemeralIdentity: true)
        let session = { [weak session = client?.session] in session }
        client?.start()
        try await Task.sleep(nanoseconds: 30_000_000)
        XCTAssertTrue(session()?.isLanLoopRunning == true)
        client = nil
        defer { session()?.stop() }
        try await waitUntil(timeoutSec: 0.8) { session() == nil }
    }

    func testRetiringASessionClearsItsPeerListImmediately() throws {
        for restart in [false, true] {
            let sm = makeTestSessionManager(sessionResumeTimeoutMs: 0)
            defer { sm.stop() }
            let usb = FaultyMockLink(linkId: 1, kind: .usbmux)
            sm.handleLinkOpened(usb)
            sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
            let snapshots = MutableBox<[[String]]>([])
            let sub = sm.onPeersChanged { list in snapshots.withValue { $0.append(list.map(\.peerId)) } }
            defer { sub.cancel() }
            sm.handleFrame(usb, Frame(type: .peerList, header: Data(#"{"peers":[{"peer_id":"old"}]}"#.utf8)))
            if restart {
                let fresh = FaultyMockLink(linkId: 2, kind: .usbmux)
                sm.handleLinkOpened(fresh)
                sm.handleFrame(fresh, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "new"))
            } else {
                sm.handleLinkClosed(usb)
            }
            XCTAssertTrue(sm.peers.isEmpty)
            XCTAssertEqual(snapshots.withValue { $0 }, [["old"], []])
        }
    }

    func testRetiredRequestHandlersDoNotRetainTheClient() async throws {
        var sm: SessionManager? = makeTestSessionManager()
        let session = { [weak session = sm] in session }
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm?.handleLinkOpened(usb)
        sm?.handleFrame(usb, try makeReliableHelloAck(peerId: XCTUnwrap(sm?.peerId), resumed: false))
        let started = MutableBox(false)
        let cancelled = MutableBox(false)
        let sub = sm?.onRequest(channel: "slow") { _ in
            started.withValue { $0 = true }
            defer { cancelled.withValue { $0 = Task.isCancelled } }
            try await Task.sleep(nanoseconds: 3_000_000_000)
            return .empty
        }
        defer { sub?.cancel() }
        let req = try Frame.withJsonHeader(type: .req, headerObj: RouteHeader(src: "pc", ch: "slow"), reqId: 5)
        sm?.handleFrame(usb, req.withSeq(1))
        try await waitUntil { started.withValue { $0 } }
        sm = nil
        try await waitUntil(timeoutSec: 0.5) { session() == nil && cancelled.withValue { $0 } }
    }

    func testStopFromConnectingCallbackDoesNotStartUsbAfterStop() async throws {
        let sm = SessionManager(config: ConnektConfig(), ephemeralIdentity: true)
        let subscription = sm.onStateChanged { [weak sm] state in
            if state == .connecting { sm?.stop() }
        }
        sm.start()
        defer { sm.stop() }
        try await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertNil(sm.boundUsbPort)
        XCTAssertEqual(sm.state, .disconnected)
        subscription.cancel()
        sm.start()
        try await waitUntil { sm.boundUsbPort != nil }
        XCTAssertEqual(sm.state, .connecting)
    }

    func testReplayWindowIncludesNextFrameAndLetsControlFramesThrough() async throws {
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux)
        let rs = ReliableSession(maxReplayBytes: 64 * 1024)
        let scheduler = OutboundScheduler(selectLink: { usb }, reliableSession: rs, isReliableMode: { true })
        scheduler.start()
        defer { scheduler.stop() }
        try await scheduler.enqueueReliable(Frame(type: .data, payload: Data([1])))
        let large = Frame(type: .streamChunk, streamId: 1, payload: Data(count: 600 * 1024))
        XCTAssertTrue(scheduler.enqueueBestEffort(large))
        // Waiting for a later high-priority write ensures the pump had a chance to inspect the queue.
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .pong), explicitLink: usb))
        try await waitUntil { usb.frames.contains { $0.type == .pong } }
        XCTAssertEqual(rs.unackedBytes, 1)
        XCTAssertEqual(scheduler.currentBulkQueueCount, 1)
        rs.onAck(1)
        scheduler.triggerPump()
        try await waitUntil { rs.unackedBytes == large.payload.count }
        XCTAssertTrue(scheduler.enqueueBestEffort(Frame(type: .ping), explicitLink: usb))
        try await waitUntil { usb.frames.contains { $0.type == .ping } }
        XCTAssertEqual(rs.unackedCount, 1)
        XCTAssertEqual(usb.frames.filter(\.hasSeq).map(\.seq), [1, 2])
    }

    func testOversizedFailureDetailsStillEndTheStreamAndRequest() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 21, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let details = String(repeating: "!", count: 70_000)
        let stream = try await sm.openStream(channel: "test", to: Target.pc, meta: [:])
        stream.abort(reason: details)
        let subscription = sm.onRequest(channel: "test") { _ in
            throw ConnektError(.handlerError, details)
        }
        defer { subscription.cancel() }
        let request = try Frame.withJsonHeader(type: .req, headerObj: RouteHeader(src: "pc", ch: "test"), reqId: 42)
        sm.handleFrame(usb, request.withSeq(1))
        try await waitUntil { usb.frames.filter(\.isError).count == 2 }
        let errors = usb.frames.filter(\.isError)
        XCTAssertTrue(errors.contains { $0.type == .streamClose && $0.streamId == stream.streamId })
        XCTAssertTrue(errors.contains { $0.type == .resp && $0.reqId == 42 })
        for error in errors {
            XCTAssertEqual(try error.parseHeader(RouteHeader.self).errCode, ErrorCode.handlerError.rawValue)
        }
    }

    func testWrongAppCannotReplaceLanPromoteUsbOrSeedCache() throws {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        let appA = UUID().uuidString
        let appB = UUID().uuidString
        cfg.appId = appA
        let sm = SessionManager(config: cfg)
        sm.start()
        defer {
            sm.stop()
            EndpointIdentityStore(persistUrls: true, appId: appA).clearLanUrls()
            EndpointIdentityStore(persistUrls: true, appId: appB).clearLanUrls()
        }
        let lan = FaultyMockLink(linkId: 1, kind: .lan)
        sm.handleLinkOpened(lan)
        let hello = try XCTUnwrap(lan.frames.first).parseHeader(HelloHeader.self)
        XCTAssertEqual(hello.appId, appA)
        let urlA = "ws://127.0.0.1:31001/ws"
        sm.handleFrame(lan, try makeReliableHelloAck(
            peerId: sm.peerId, resumed: false, appId: appA, lanUrls: [urlA]
        ))
        XCTAssertEqual(sm.activeLinkIdSnapshot, lan.linkId)
        let session = sm.currentSessionIdSnapshot
        for kind in [TransportKind.lan, .usbmux] {
            for otherId in [appB, "", nil] {
                let candidate = FaultyMockLink(linkId: 2, kind: kind)
                sm.handleLinkOpened(candidate)
                sm.handleFrame(candidate, try makeReliableHelloAck(
                    peerId: sm.peerId, resumed: true, appId: otherId, lanUrls: ["ws://127.0.0.1:31002/ws"]
                ))
                XCTAssertFalse(candidate.isOpen)
                XCTAssertTrue(lan.isOpen)
                XCTAssertEqual(sm.activeLinkIdSnapshot, lan.linkId)
                XCTAssertEqual(sm.currentSessionIdSnapshot, session)
                XCTAssertEqual(sm.cachedLanUrls(), [urlA])
            }
        }
        cfg.appId = appB
        sm.updateConfig(cfg)
        sm.start()
        XCTAssertFalse(lan.isOpen)
        XCTAssertFalse(sm.isConnected)
        XCTAssertTrue(sm.cachedLanUrls().isEmpty)
        sm.clearLanCache()
        cfg.appId = appA
        sm.updateConfig(cfg)
        XCTAssertEqual(sm.cachedLanUrls(), [urlA])
    }

    func testWrongPeerOrHubCannotAcknowledgeTrafficDuringUsbTakeoverOrReconnect() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let lan = FaultyMockLink(linkId: 1, kind: .lan)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        try await sm.send(channel: "sample", data: Data("before".utf8), to: Target.pc)
        try await waitUntil { lan.frames.contains { $0.seq == 1 } }

        func rejectUsb(_ id: UInt64, peer: String, hub: String) throws {
            let usb = FaultyMockLink(linkId: id, kind: .usbmux)
            sm.handleLinkOpened(usb)
            sm.handleFrame(usb, Frame.ack(1))
            sm.handleFrame(usb, try makeReliableHelloAck(
                peerId: peer, resumed: true, lastRxSeq: 1, hubId: hub, lanUrls: ["ws://other/ws"]
            ))
            XCTAssertFalse(usb.isOpen)
            sm.handleFrame(usb, Frame.ack(1))
            XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
            XCTAssertTrue(sm.cachedLanUrls().isEmpty)
        }

        try rejectUsb(2, peer: "another-device/app", hub: "hub-1")
        try rejectUsb(3, peer: sm.peerId, hub: "hub-2")
        XCTAssertEqual(sm.activeLinkIdSnapshot, lan.linkId)
        try await sm.send(channel: "sample", data: Data("after".utf8), to: Target.pc)
        try await waitUntil { lan.frames.contains { $0.seq == 2 } }
        sm.handleLinkClosed(lan)
        try rejectUsb(4, peer: "another-device/app", hub: "hub-1")
        try rejectUsb(5, peer: sm.peerId, hub: "hub-2")
        XCTAssertTrue(sm.isInGraceWindowSnapshot)
        sm.handleFrame(lan, Frame.ack(2))

        let valid = FaultyMockLink(linkId: 6, kind: .usbmux)
        sm.handleLinkOpened(valid)
        sm.handleFrame(valid, try makeReliableHelloAck(peerId: sm.peerId, resumed: true))
        try await waitUntil { valid.frames.filter(\.isReliableBusinessFrame).count >= 2 }
        let replay = valid.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(replay.map(\.seq), [1, 2])
        XCTAssertEqual(replay.map(\.payload), [Data("before".utf8), Data("after".utf8)])
    }

    func testDelayedUsbHelloAckFromBeforeHubRestartCannotReplaceFreshSession() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let lan = FaultyMockLink(linkId: 1, kind: .lan)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let delayedUsb = FaultyMockLink(linkId: 2, kind: .usbmux)
        sm.handleLinkOpened(delayedUsb)
        let oldHello = try XCTUnwrap(delayedUsb.frames.first).parseHeader(HelloHeader.self)

        sm.handleLinkClosed(lan)
        let fresh = FaultyMockLink(linkId: 3, kind: .lan)
        sm.handleLinkOpened(fresh)
        let newHello = try XCTUnwrap(fresh.frames.first).parseHeader(HelloHeader.self)
        XCTAssertEqual(oldHello.sessionId, newHello.sessionId)
        sm.handleFrame(fresh, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-2"))
        sm.handleFrame(delayedUsb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))
        XCTAssertFalse(delayedUsb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, fresh.linkId)
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-2")
        try await sm.send(channel: "sample", data: Data("current".utf8), to: Target.pc)
        try await waitUntil { fresh.frames.contains { $0.payload == Data("current".utf8) } }
    }

    func testDefaultClientRejectsNamedHub() throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, appId: "named"))
        XCTAssertFalse(usb.isOpen)
        XCTAssertFalse(sm.isConnected)
        XCTAssertNil(sm.currentHubIdSnapshot)
    }

    // MARK: - Wire Codec & ReliableSession Core Tests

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
        XCTAssertFalse(rs.canSend(f1, highPriority: false))
        XCTAssertTrue(rs.canSend(f1, highPriority: true))

        // Control frames never consume seq numbers.
        let ping = rs.stampAndRecord(Frame(type: .ping))
        XCTAssertEqual(ping.seq, 0)
        XCTAssertFalse(ping.hasSeq)

        XCTAssertEqual(rs.onAck(1), 1)
        XCTAssertTrue(rs.canSend(f1, highPriority: false))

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

    /// 03-iOS unit check: out-of-range ACKs must never advance `ackedSeq` past `highestSentSeq`.
    func testReliableSessionRejectsOutOfRangeAckAndPreservesUnackedFrames() {
        let rs = ReliableSession()

        // Before any frame is sent, a stale cursor ACK(30) must be completely ignored.
        XCTAssertEqual(rs.onAck(30), 0)
        XCTAssertEqual(rs.ackedSeq, 0)

        let f1 = rs.stampAndRecord(Frame(type: .data, payload: Data("a".utf8)))
        let f2 = rs.stampAndRecord(Frame(type: .data, payload: Data("b".utf8)))
        XCTAssertEqual(f1.seq, 1)
        XCTAssertEqual(f2.seq, 2)

        // Out-of-range ACK(30) > highestSentSeq(2) must be rejected without mutating ackedSeq or evicting f1/f2.
        XCTAssertEqual(rs.onAck(30), 0)
        XCTAssertEqual(rs.ackedSeq, 0)
        XCTAssertEqual(rs.unackedCount, 2)

        // Valid ACK(1) must free ONLY seq 1 and retain seq 2 for replay.
        XCTAssertEqual(rs.onAck(1), 1)
        XCTAssertEqual(rs.ackedSeq, 1)
        XCTAssertEqual(rs.unackedCount, 1)
        XCTAssertEqual(rs.prepareReplay(remoteLastRxSeq: 1), 1)
        XCTAssertEqual(rs.popReplay()?.seq, 2)
    }

    /// M2-iOS: inbound OOO reorder buffer must enforce a byte budget in addition to frame count.
    func testReliableSessionReorderBufferEnforcesByteCapAndRecoversOnGapFill() {
        let rs = ReliableSession(maxReplayBytes: 128 * 1024, maxReorderBufferBytes: 4096)

        // Missing seq 1; seq 2 (2048B) and seq 3 (2048B) fit within 4096B byte cap.
        let (r2, ack2) = rs.onInboundFrame(Frame(type: .data, payload: Data(repeating: 2, count: 2048)).withSeq(2))
        XCTAssertTrue(r2.isEmpty)
        XCTAssertTrue(ack2)
        let (r3, ack3) = rs.onInboundFrame(Frame(type: .data, payload: Data(repeating: 3, count: 2048)).withSeq(3))
        XCTAssertTrue(r3.isEmpty)
        XCTAssertTrue(ack3)
        XCTAssertEqual(rs.bufferedOutOfOrderCount, 2)
        XCTAssertEqual(rs.bufferedOutOfOrderBytes, 4096)

        // seq 4 (2048B) would exceed 4096B cap -> dropped until gap closes, prompting ACK of lastContiguousSeq.
        let (r4, ack4) = rs.onInboundFrame(Frame(type: .data, payload: Data(repeating: 4, count: 2048)).withSeq(4))
        XCTAssertTrue(r4.isEmpty)
        XCTAssertTrue(ack4)
        XCTAssertEqual(rs.bufferedOutOfOrderCount, 2)
        XCTAssertEqual(rs.bufferedOutOfOrderBytes, 4096)

        // Once missing seq 1 arrives, seqs 1..3 drain in exact order and OOO byte count drops to 0.
        let (drained, _) = rs.onInboundFrame(Frame(type: .data, payload: Data(repeating: 1, count: 64)).withSeq(1))
        XCTAssertEqual(drained.map(\.seq), [1, 2, 3])
        XCTAssertEqual(rs.bufferedOutOfOrderCount, 0)
        XCTAssertEqual(rs.bufferedOutOfOrderBytes, 0)
        XCTAssertEqual(rs.lastContiguousSeq, 3)
    }

    // MARK: - OutboundScheduler Failover Tests

    func testReconnectBetweenLinkAndGraceChecksMustReplayBeforeNewSend() async throws {
        let link = FaultyMockLink(linkId: 503, kind: .lan)
        let target = MutableBox<FrameLink?>(nil)
        let pump = MutableBox<OutboundScheduler?>(nil)
        let rs = ReliableSession()
        _ = rs.stampAndRecord(Frame(type: .data, payload: Data("a".utf8)))
        _ = rs.stampAndRecord(Frame(type: .data, payload: Data("b".utf8)))
        rs.onAck(1)
        let scheduler = OutboundScheduler(
            selectLink: { target.withValue { $0 } },
            reliableSession: rs,
            isReliableMode: { true },
            isInGraceWindow: {
                // Force resume exactly after the pump observed no link, before it samples grace.
                rs.prepareReplay(remoteLastRxSeq: 1)
                target.withValue { $0 = link }
                pump.withValue { $0 }?.requestImmediateAck()
                return false
            }
        )
        pump.withValue { $0 = scheduler }
        scheduler.start()
        defer {
            scheduler.stop()
            pump.withValue { $0 = nil }
        }
        try await scheduler.enqueueReliable(Frame(type: .data, payload: Data("c".utf8)))
        try await waitUntil { link.frames.filter(\.isReliableBusinessFrame).count >= 2 }
        let frames = link.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(frames.map(\.seq), [2, 3])
        XCTAssertEqual(frames.map(\.payload), [Data("b".utf8), Data("c".utf8)])
    }

    func testReplayScheduledAfterDequeuePrecedesStampingNewEntry() async throws {
        let link = FaultyMockLink(linkId: 504, kind: .lan)
        let rs = ReliableSession()
        _ = rs.stampAndRecord(Frame(type: .data, payload: Data("a".utf8)))
        _ = rs.stampAndRecord(Frame(type: .data, payload: Data("b".utf8)))
        let selections = MutableBox(0)
        let scheduler = OutboundScheduler(
            selectLink: {
                let index = selections.withValue { n in n += 1; return n }
                // First lookup samples availability. On the next lookup, the new entry
                // has left its queue and a replacement link now needs the previous frame.
                if index == 2 { rs.prepareReplay(remoteLastRxSeq: 1) }
                return link
            },
            reliableSession: rs,
            isReliableMode: { true }
        )
        scheduler.start()
        defer { scheduler.stop() }
        try await scheduler.enqueueReliable(Frame(type: .data, payload: Data("c".utf8)))
        let frames = link.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(frames.map(\.seq), [2, 3])
        XCTAssertEqual(frames.map(\.payload), [Data("b".utf8), Data("c".utf8)])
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

    // MARK: - 02-iOS: SessionManager Same-Kind & Cross-Kind Reconnect Replay

    func testSessionManagerSameKindUsbReconnectReplaysUnackedFramesAndSurvivesOldClose() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        // Old USB link blackholes sequenced frame #1 (simulating in-flight loss while still open).
        let oldUsb = FaultyMockLink(linkId: 101, kind: .usbmux, blackholeAfterWrites: 0)
        sm.handleLinkOpened(oldUsb)
        sm.handleFrame(oldUsb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 101)

        try await sm.send(channel: "sample", data: Data("first".utf8), to: Target.pc)
        try await waitUntil { oldUsb.blackholedCount == 1 }

        // New USB link (same TransportKind = .usbmux!) resumes session while oldUsb is still registered.
        let newUsb = FaultyMockLink(linkId: 102, kind: .usbmux)
        sm.handleLinkOpened(newUsb)
        sm.handleFrame(newUsb, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 102)

        // Delayed close notification from oldUsb MUST NOT remove newUsb!
        sm.handleLinkClosed(oldUsb)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 102)
        XCTAssertTrue(sm.isConnected)

        // Send frame #2; newUsb MUST replay seq 1 ("first") BEFORE delivering seq 2 ("second").
        try await sm.send(channel: "sample", data: Data("second".utf8), to: Target.pc)
        try await waitUntil {
            newUsb.frames.filter(\.isReliableBusinessFrame).count >= 2
        }

        let business = newUsb.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(business[0].seq, 1, "02-iOS: USB->USB replacement must replay unacked seq 1 first")
        XCTAssertEqual(String(data: business[0].payload, encoding: .utf8), "first")
        XCTAssertEqual(business[1].seq, 2)
        XCTAssertEqual(String(data: business[1].payload, encoding: .utf8), "second")
    }

    // MARK: - Session connection policies

    func testPolicyValidatesChoicesAndConflictingOptionsFailBeforeDialing() throws {
        for (allow, prefer) in [([], []), (["usb", "usb"], []), (["wifi"], []),
                               (["lan"], ["usb"]), (["lan"], ["lan", "lan"])] as [([String], [String])] {
            XCTAssertThrowsError(try ConnectionPolicy(allow: allow, prefer: prefer))
        }
        XCTAssertThrowsError(try JSONDecoder().decode(ConnectionPolicy.self, from: Data(#"{"allow":["usb"],"prefer":null}"#.utf8)))

        let invalidConfigs: [(inout ConnektConfig) -> Void] = [
            { $0.transports = [] },
            { $0.transports = [.usb, .usb] },
            { $0.transports = [.usb]; $0.lan = LanConfig(url: "ws://127.0.0.1:9999/ws") },
            { $0.transports = [.usb]; $0.pairing = PairingConfig(mode: .optional) },
            { $0.transports = [.lan]; $0.pairing = PairingConfig(mode: .required, methods: [.usb]) },
            { $0.pairing = PairingConfig(mode: .required, methods: [.code, .code]) },
            { $0.pairing = PairingConfig(mode: .required, methods: [.approval, .approval]) },
            { $0.lan = LanConfig(url: "ws://192.168.1.10:9527/ws") },
            { $0.requestTimeoutMs = 0 },
            { $0.advanced.maxTransferBytesPerSec = -1 },
        ]
        for configure in invalidConfigs {
            var cfg = ConnektConfig()
            configure(&cfg)
            XCTAssertNotNil(cfg.validationError)
            let client = ConnektClient(config: cfg, ephemeralIdentity: true)
            let observed = MutableBox<[ConnectionInfo]>([])
            let sub = client.onConnectionChanged { info in
                observed.withValue { $0.append(info) }
            }
            client.start()
            defer {
                sub.cancel()
                client.stop()
            }
            XCTAssertEqual(client.state, .disconnected)
            XCTAssertEqual(client.connection.reason, "INVALID_CONNECTION_POLICY")
            XCTAssertEqual(observed.withValue { $0.last?.status }, "disconnected")
            XCTAssertEqual(observed.withValue { $0.last?.reason }, "INVALID_CONNECTION_POLICY")
            XCTAssertFalse(client.session.isLanLoopRunning)
            XCTAssertNil(client.session.boundUsbPort)
        }
    }

    func testInvalidConfigStartEmitsInvalidConnectionPolicyToConnectionStream() async {
        let client = ConnektClient {
            $0.transports = []
        }
        var iterator = client.connectionStream.makeAsyncIterator()
        let initial = await iterator.next()
        XCTAssertEqual(initial?.status, "disconnected")
        XCTAssertEqual(initial?.reason, "disconnected")

        client.start()
        defer { client.stop() }
        let failed = await iterator.next()
        XCTAssertEqual(failed?.status, "disconnected")
        XCTAssertEqual(failed?.reason, "INVALID_CONNECTION_POLICY")
    }

    func testPlainStartRetainsAppAndOptionsEvenAfterStop() {
        let client = ConnektClient.start {
            $0.appId = "single-setting-test"
            $0.transports = [.lan]
        }
        defer { ConnektClient.start(config: ConnektConfig()).stop() }
        XCTAssertTrue(ConnektClient.start() === client)
        ConnektClient.stop()
        XCTAssertTrue(ConnektClient.start() === client)
        XCTAssertNil(client.session.boundUsbPort)
    }

    func testChangingUsbSettingOnRunningClientAppliesImmediately() throws {
        let first = ConnektClient.start { $0.advanced.usbPortRange = 0...0 }
        defer { ConnektClient.start(config: ConnektConfig()).stop() }
        let next = ConnektClient.start { $0.transports = [.lan] }
        XCTAssertFalse(first === next)
        XCTAssertNil(first.session.boundUsbPort)
        XCTAssertNil(next.session.boundUsbPort)
        XCTAssertEqual(try ConnectionPolicy(prefer: ["lan"]).allow, ["usb", "lan"])
    }

    func testPolicySingletonRetainsRestrictionAndRestartsForNewPolicy() throws {
        let client = ConnektClient.start {
            $0.transports = [.lan]
            $0.advanced.enableLanDiscovery = false
            $0.advanced.rememberLastLanUrl = false
        }
        defer {
            ConnektClient.stop()
            var defaults = ConnektConfig()
            defaults.transports = [.lan]
            ConnektClient.start(config: defaults).stop()
        }
        XCTAssertTrue(ConnektClient.start() === client)
        XCTAssertFalse(client.session.isLanLoopRunning) // No device has paired and no URL was supplied.
        XCTAssertEqual(ConnektClient.connection.blocked, ["usb"])
        let usb = FaultyMockLink(linkId: 701, kind: .usbmux)
        client.session.handleLinkOpened(usb)
        XCTAssertTrue(usb.frames.isEmpty)
        XCTAssertFalse(usb.isOpen)
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        cfg.transports = [.usb]
        let next = ConnektClient.start(config: cfg)
        XCTAssertTrue(next !== client)
        XCTAssertEqual(client.state, .disconnected)
        XCTAssertEqual(ConnektClient.connection.blocked, ["lan"])
        next.transports.connectLan("ws://127.0.0.1:9000/ws")
        XCTAssertFalse(next.session.isLanLoopRunning)
    }

    private func policyManager(_ transports: [Transport]) -> SessionManager {
        var cfg = ConnektConfig()
        cfg.transports = transports
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        let session = SessionManager(config: cfg, ephemeralIdentity: true)
        session.start()
        return session
    }

    func testPolicyWiredOnlyRejectsDowngradesUnverifiedUsbAndLanDuringGrace() async throws {
        let policy = try ConnectionPolicy(allow: ["usb"])
        let sm = policyManager([.usb])
        defer { sm.stop() }
        for (i, ack) in try [
            makeReliableHelloAck(peerId: sm.peerId, resumed: false),
            makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: policy, wired: true, policyCap: false),
            makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: policy),
            makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: policy, wired: false),
            makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: ConnectionPolicy(allow: ["lan", "usb"]), wired: true),
            makeReliableHelloAck(peerId: sm.peerId, resumed: false, policyError: "NO_COMMON_TRANSPORT")
        ].enumerated() {
            let bad = FaultyMockLink(linkId: UInt64(800 + i), kind: .usbmux)
            sm.handleLinkOpened(bad)
            sm.handleFrame(bad, ack)
            XCTAssertFalse(bad.isOpen)
            XCTAssertFalse(sm.isConnected)
            XCTAssertEqual(sm.connection.reason, ["POLICY_MISMATCH","POLICY_MISMATCH","USB_NOT_VERIFIED",
                                                 "USB_NOT_VERIFIED","POLICY_MISMATCH","NO_COMMON_TRANSPORT"][i])
        }
        let first = FaultyMockLink(linkId: 900, kind: .usbmux)
        sm.handleLinkOpened(first)
        let hello = try XCTUnwrap(first.frames.first).parseHeader(HelloHeader.self)
        XCTAssertEqual(hello.connection, policy)
        XCTAssertTrue(hello.caps?.contains("connection_policy_v1") == true)
        sm.handleFrame(first, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: policy, wired: true))
        try await sm.send(channel: "sensitive", data: Data([1]), to: Target.pc)
        sm.handleLinkClosed(first)
        XCTAssertEqual(sm.connection.status, "recovering")
        XCTAssertEqual(sm.connection.reason, "all_links_lost")
        let lan = FaultyMockLink(linkId: 901, kind: .lan)
        sm.handleLinkOpened(lan)
        XCTAssertFalse(lan.isOpen)
        XCTAssertTrue(lan.frames.isEmpty)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)
        let restored = FaultyMockLink(linkId: 902, kind: .usbmux)
        sm.handleLinkOpened(restored)
        sm.handleFrame(restored, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, policy: policy, wired: true))
        try await waitUntil { restored.frames.contains(where: \.isReliableBusinessFrame) }
        XCTAssertEqual(restored.frames.filter(\.isReliableBusinessFrame).map(\.seq), [1])
        XCTAssertEqual(sm.connection.reason, "resumed")
        XCTAssertEqual(sm.connection.active, "usbmux")
    }

    func testMultipathSendsAndRequestsUseNegotiatedPreferenceAcrossReconnect() async throws {
        var cfg = ConnektConfig()
        cfg.transports = [.usb, .lan]
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        let client = ConnektClient(config: cfg, ephemeralIdentity: true)
        client.start()
        defer { client.stop() }
        let channel = client.channel("path-contract")
        let policy = try ConnectionPolicy(allow: ["usb", "lan"], prefer: ["lan", "usb"])
        let usb = FaultyMockLink(linkId: 7101, kind: .usbmux)
        let lan = FaultyMockLink(linkId: 7102, kind: .lan)
        let restoredLan = FaultyMockLink(linkId: 7103, kind: .lan)
        let links = [usb, lan, restoredLan]

        func connect(_ link: FaultyMockLink, resumed: Bool) throws {
            client.session.handleLinkOpened(link)
            client.session.handleFrame(link, try makeReliableHelloAck(
                peerId: client.peerId, resumed: resumed, parallel: true, multipath: true,
                policy: policy, wired: link.kind == .usbmux ? true : nil
            ))
        }
        func checkSend(_ payload: String, on expected: FaultyMockLink) async throws {
            let data = Data(payload.utf8)
            func matches(_ frame: Frame) -> Bool { frame.type == .data && frame.payload == data }
            try await channel.send(data)
            try await waitUntil { links.contains { $0.frames.contains(where: matches) } }
            let frame = try XCTUnwrap(expected.frames.first(where: matches))
            XCTAssertEqual(links.flatMap(\.frames).filter(matches).count, 1)
            client.session.handleFrame(expected, Frame.ack(frame.seq))
        }

        try connect(usb, resumed: false)
        try connect(lan, resumed: true)
        XCTAssertEqual(client.connection.active, "lan")
        try await checkSend("both", on: lan)
        let pending = Task { try await channel.request("question", timeoutMs: 2000) }
        try await waitUntil { links.contains { $0.frames.contains { $0.type == .req } } }
        let request = try XCTUnwrap(lan.frames.first { $0.type == .req })
        let reply = try Frame.withJsonHeader(
            type: .resp, headerObj: RouteHeader(src: Target.pc, dst: client.peerId, ch: "path-contract"),
            payload: Data("answer".utf8), reqId: request.reqId
        ).withSeq(1)
        client.session.handleFrame(lan, Frame.ack(request.seq))
        client.session.handleFrame(lan, reply)
        let answer = try await pending.value
        XCTAssertEqual(answer.text, "answer")
        XCTAssertFalse(usb.frames.contains { $0.type == .req })

        let sub = channel.onRequest { _ in Payload.of("from-client") }
        defer { sub.cancel() }
        let inbound = try Frame.withJsonHeader(
            type: .req, headerObj: RouteHeader(src: Target.pc, dst: client.peerId, ch: "path-contract"),
            reqId: 42
        ).withSeq(2)
        client.session.handleFrame(usb, inbound)
        try await waitUntil { links.contains { $0.frames.contains { $0.type == .resp && $0.reqId == 42 } } }
        let outgoingReply = try XCTUnwrap(lan.frames.first { $0.type == .resp && $0.reqId == 42 })
        XCTAssertEqual(outgoingReply.payload, Data("from-client".utf8))
        client.session.handleFrame(lan, Frame.ack(outgoingReply.seq))

        client.session.handleLinkClosed(lan)
        XCTAssertEqual(client.connection.active, "usbmux")
        try await checkSend("fallback", on: usb)
        try connect(restoredLan, resumed: true)
        XCTAssertEqual(client.connection.active, "lan")
        try await checkSend("restored", on: restoredLan)
    }

    func testPolicyNegotiatedLanPreferenceDrivesReplayAndKeepsUsbTrust() async throws {
        let local = try ConnectionPolicy(allow: ["usb", "lan"], prefer: ["usb", "lan"])
        let negotiated = try ConnectionPolicy(allow: ["usb", "lan"], prefer: ["lan"])
        let sm = policyManager([.usb, .lan])
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 1000, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true, policy: negotiated, wired: true))
        XCTAssertEqual(sm.connection.reason, "connected")
        let lan = FaultyMockLink(linkId: 1001, kind: .lan)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true, policy: negotiated))
        XCTAssertEqual(sm.state, .connected(activeTransport: .lan, allTransports: [.lan, .usbmux]))
        XCTAssertEqual(sm.connection.reason, "preferred_available")
        XCTAssertEqual(sm.connection.standby, ["usbmux"])
        try await sm.send(channel: "send", data: Data([1]), to: Target.pc)
        XCTAssertEqual(lan.frames.filter(\.isReliableBusinessFrame).map(\.seq), [1])
        XCTAssertTrue(usb.frames.filter(\.isReliableBusinessFrame).isEmpty)

        let wrong = FaultyMockLink(linkId: 1002, kind: .lan)
        sm.handleLinkOpened(wrong)
        sm.handleFrame(wrong, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "foreign", policy: negotiated))
        XCTAssertFalse(wrong.isOpen)
        XCTAssertTrue(usb.isOpen && lan.isOpen)
        let different = FaultyMockLink(linkId: 1003, kind: .usbmux)
        sm.handleLinkOpened(different)
        sm.handleFrame(different, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 1, policy: local, wired: true))
        XCTAssertEqual(sm.connection.reason, "POLICY_MISMATCH")
        XCTAssertFalse(different.isOpen)
        XCTAssertEqual(sm.reliableSession.unackedCount, 1)
        sm.handleLinkClosed(lan)
        try await waitUntil { usb.frames.contains(where: \.isReliableBusinessFrame) }
        XCTAssertEqual(usb.frames.filter(\.isReliableBusinessFrame).map(\.seq), [1])
        XCTAssertEqual(sm.connection.active, "usbmux")
        XCTAssertEqual(sm.connection.reason, "active_lost")
    }

    func testPolicyHubRestrictionBindsDefaultClientAndPreservesDuplicateStandbyKinds() throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let lanOnly = try ConnectionPolicy(allow: ["lan"])
        for i in 1...2 {
            let link = FaultyMockLink(linkId: UInt64(i), kind: .lan)
            sm.handleLinkOpened(link, secondary: i == 2)
            let hello = try XCTUnwrap(link.frames.first).parseHeader(HelloHeader.self)
            XCTAssertNil(hello.connection)
            sm.handleFrame(link, try makeReliableHelloAck(peerId: sm.peerId, resumed: i == 2, parallel: true, policy: lanOnly))
        }
        XCTAssertEqual(sm.connection.active, "lan")
        XCTAssertEqual(sm.connection.standby, ["lan"])
        XCTAssertEqual(sm.connection.blocked, ["usb"])
        let usb = FaultyMockLink(linkId: 3, kind: .usbmux)
        sm.handleLinkOpened(usb)
        XCTAssertFalse(usb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 1)
    }

    func testParallelLanSurvivesEitherCloseAndReplaysOnlyOnPromotion() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let states = MutableBox<[ConnectionState]>([])
        let observer = sm.onStateChanged { state in states.withValue { $0.append(state) } }
        defer { observer.cancel() }
        let a = FaultyMockLink(linkId: 101, kind: .lan)
        sm.handleLinkOpened(a)
        let initial = try XCTUnwrap(a.frames.first).parseHeader(HelloHeader.self)
        XCTAssertNil(initial.pathId)
        XCTAssertNil(initial.joinHubId)
        sm.handleFrame(a, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        try await sm.send(channel: "test", data: Data([1]), to: Target.pc)
        let resumed = try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true)
        for id in [102, 103] {
            let b = FaultyMockLink(linkId: UInt64(id), kind: .lan)
            sm.handleLinkOpened(b, secondary: true)
            let join = try XCTUnwrap(b.frames.first).parseHeader(HelloHeader.self)
            XCTAssertEqual(join.sessionId, initial.sessionId)
            XCTAssertEqual(join.joinHubId, "hub-1")
            XCTAssertEqual(join.pathId, "secondary")
            sm.handleFrame(b, resumed)
            XCTAssertTrue(sm.isSecondaryLanConnected)
            XCTAssertEqual(sm.activeLinkIdSnapshot, a.linkId)
            sm.handleFrame(b, Frame(type: .ping))
            try await waitUntil { b.frames.contains { $0.type == .pong } }
            XCTAssertTrue(b.frames.filter(\.isReliableBusinessFrame).isEmpty)
            if id == 102 {
                sm.disconnectSecondaryLan()
                XCTAssertFalse(b.isOpen)
                XCTAssertFalse(sm.isSecondaryLanConnected)
                XCTAssertFalse(sm.isInGraceWindowSnapshot)
                try await sm.send(channel: "test", data: Data([2]), to: Target.pc)
                XCTAssertEqual(a.frames.filter(\.isReliableBusinessFrame).map(\.seq), [1, 2])
            } else {
                a.close() // Network.framework may mark a socket closed before notifying the manager.
                sm.handleLinkClosed(a)
                XCTAssertEqual(sm.activeLinkIdSnapshot, b.linkId)
                XCTAssertFalse(sm.isInGraceWindowSnapshot)
                try await sm.send(channel: "test", data: Data([3]), to: Target.pc)
                try await waitUntil { b.frames.filter(\.isReliableBusinessFrame).count >= 3 }
                XCTAssertEqual(b.frames.filter(\.isReliableBusinessFrame).map(\.seq), [1, 2, 3])
                let returned = FaultyMockLink(linkId: 104, kind: .lan)
                sm.handleLinkOpened(returned)
                sm.handleFrame(returned, resumed)
                sm.handleLinkClosed(a)
                XCTAssertEqual(sm.activeLinkIdSnapshot, b.linkId)
                XCTAssertEqual(states.withValue { $0 }, [.connected(activeTransport: .lan, allTransports: [.lan])])
                sm.disconnectLan()
                XCTAssertFalse(returned.isOpen)
                XCTAssertFalse(b.isOpen)
                XCTAssertTrue(sm.isInGraceWindowSnapshot)
            }
        }
    }

    func testParallelLanReplacesOnlyItsOwnSlotAndKeepsOrderBehindUsb() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let ack = try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true)
        let primary = FaultyMockLink(linkId: 201, kind: .lan)
        let standby = FaultyMockLink(linkId: 202, kind: .lan)
        let usb = FaultyMockLink(linkId: 203, kind: .usbmux)
        sm.handleLinkOpened(primary)
        sm.handleFrame(primary, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        sm.handleLinkOpened(standby, secondary: true)
        sm.handleFrame(standby, ack)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, ack)
        XCTAssertEqual(sm.state, .connected(activeTransport: .usbmux, allTransports: [.usbmux, .lan]))
        let a2 = FaultyMockLink(linkId: 204, kind: .lan)
        sm.handleLinkOpened(a2)
        sm.handleFrame(a2, ack)
        XCTAssertFalse(primary.isOpen)
        XCTAssertTrue(standby.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, usb.linkId)
        sm.handleLinkClosed(usb)
        sm.handleLinkClosed(primary)
        XCTAssertEqual(sm.activeLinkIdSnapshot, a2.linkId)
        try await sm.send(channel: "out", data: Data([1]), to: Target.pc)
        let b2 = FaultyMockLink(linkId: 205, kind: .lan)
        sm.handleLinkOpened(b2, secondary: true)
        sm.handleFrame(b2, ack)
        XCTAssertFalse(standby.isOpen)
        sm.handleLinkClosed(standby)
        sm.handleFrame(standby, Frame.ack(1))
        XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
        XCTAssertEqual(sm.activeLinkIdSnapshot, a2.linkId)
        sm.handleLinkClosed(a2)
        try await waitUntil { b2.frames.contains { $0.seq == 1 } }
        XCTAssertEqual(sm.activeLinkIdSnapshot, b2.linkId)
    }

    func testParallelLanRequiresNegotiationAndRejectsWrongSessionWithoutLosingRequest() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let a = FaultyMockLink(linkId: 301, kind: .lan)
        sm.handleLinkOpened(a, lanUrl: "ws://example.com/ws")
        sm.handleFrame(a, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        for invalid in [
            "ws://EXAMPLE.COM:80/ws", "ws://example.com/a/../ws", "https://example.com/ws",
            "ws://other:0/ws", "ws://other:65536/ws", "ws://name@other/ws", "ws://other/ws#fragment"
        ] {
            XCTAssertFalse(sm.connectSecondaryLan(invalid), invalid)
        }
        let call = Task { try await sm.request(channel: "read", data: Data([1]), to: Target.pc, timeoutMs: 2_000) }
        try await waitUntil { a.frames.contains { $0.type == .req } }
        let sent = try XCTUnwrap(a.frames.first { $0.type == .req })
        let refused = [
            try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 1),
            try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 1, parallel: true),
            try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 1, hubId: "wrong", parallel: true),
            try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 1, appId: "wrong", parallel: true),
            try makeReliableHelloAck(peerId: "wrong", resumed: true, lastRxSeq: 1, parallel: true)
        ]
        for (index, reply) in refused.enumerated() {
            let candidate = FaultyMockLink(linkId: UInt64(310 + index), kind: .lan)
            sm.handleLinkOpened(candidate, secondary: true)
            sm.handleFrame(candidate, reply)
            XCTAssertFalse(candidate.isOpen)
            XCTAssertTrue(a.isOpen)
            XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
            XCTAssertEqual(sm.currentHubIdSnapshot, "hub-1")
        }
        let b = FaultyMockLink(linkId: 320, kind: .lan)
        sm.handleLinkOpened(b, secondary: true)
        sm.handleFrame(b, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true))
        sm.handleLinkClosed(a)
        let other = FaultyMockLink(linkId: 321, kind: .lan)
        sm.handleLinkOpened(other)
        sm.handleFrame(other, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "other", parallel: true))
        XCTAssertFalse(other.isOpen)
        XCTAssertTrue(b.isOpen)
        let reply = try Frame.withJsonHeader(
            type: .resp, headerObj: RouteHeader(src: Target.pc, dst: sm.peerId, ch: "read"),
            payload: Data([2]), reqId: sent.reqId
        ).withSeq(1)
        sm.handleFrame(b, reply)
        let payload = try await call.value
        XCTAssertEqual(payload.bytes, Data([2]))
    }

    func testUnnegotiatedSecondaryNeverSendsHelloAndExpiredSessionRejectsDelayedAck() async throws {
        let sm = makeTestSessionManager(sessionResumeTimeoutMs: 80)
        defer { sm.stop() }
        let first = FaultyMockLink(linkId: 401, kind: .lan)
        sm.handleLinkOpened(first)
        sm.handleFrame(first, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let extra = FaultyMockLink(linkId: 402, kind: .lan)
        sm.handleLinkOpened(extra, secondary: true)
        XCTAssertTrue(extra.frames.isEmpty)
        XCTAssertFalse(extra.isOpen)
        XCTAssertFalse(sm.connectSecondaryLan("ws://127.0.0.1:1/ws"))
        sm.handleLinkClosed(first)
        let replacement = FaultyMockLink(linkId: 403, kind: .lan)
        sm.handleLinkOpened(replacement)
        sm.handleFrame(replacement, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        let late = FaultyMockLink(linkId: 404, kind: .lan)
        sm.handleLinkOpened(late, secondary: true)
        XCTAssertEqual(late.frames.first?.type, .hello)
        let oldId = sm.currentSessionIdSnapshot
        sm.handleLinkClosed(replacement)
        try await waitUntil { sm.currentSessionIdSnapshot != oldId }
        sm.handleFrame(late, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true))
        XCTAssertFalse(late.isOpen)
        XCTAssertFalse(sm.isConnected)
    }

    func testSecondaryAddressIsIdempotentAndCannotChangeUntilRemoved() throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let a = FaultyMockLink(linkId: 440, kind: .lan)
        sm.handleLinkOpened(a, lanUrl: "ws://127.0.0.1:12340/ws")
        sm.handleFrame(a, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        XCTAssertTrue(sm.connectSecondaryLan("ws://127.0.0.1:1/ws"))
        XCTAssertTrue(sm.connectSecondaryLan(" ws://127.0.0.1:1/ws "))
        XCTAssertFalse(sm.connectSecondaryLan("ws://127.0.0.1:2/ws"))
        sm.disconnectSecondaryLan()
        XCTAssertTrue(sm.connectSecondaryLan("ws://127.0.0.1:2/ws"))
        sm.disconnectSecondaryLan()
        XCTAssertTrue(a.isOpen)
        XCTAssertFalse(sm.isSecondaryLanConnected)
        sm.stop()
        XCTAssertFalse(sm.connectSecondaryLan("ws://127.0.0.1:2/ws"))
    }

    func testParallelLanStalledPrimaryReplaysToStandby() async throws {
        var cfg = ConnektConfig()
        cfg.advanced.usbPortRange = 0...0
        cfg.advanced.ackStallTimeoutMs = 80
        let sm = SessionManager(config: cfg, ephemeralIdentity: true)
        sm.start()
        defer { sm.stop() }
        let a = FaultyMockLink(linkId: 501, kind: .lan, blackholeAfterWrites: 0)
        let b = FaultyMockLink(linkId: 502, kind: .lan)
        sm.handleLinkOpened(a)
        sm.handleFrame(a, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, parallel: true))
        sm.handleLinkOpened(b, secondary: true)
        sm.handleFrame(b, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, parallel: true))
        try await sm.send(channel: "test", data: Data([42]), to: Target.pc)
        try await waitUntil { b.frames.contains { $0.seq == 1 && $0.payload == Data([42]) } }
        XCTAssertFalse(a.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, b.linkId)
        XCTAssertFalse(sm.isInGraceWindowSnapshot)
    }

    func testSessionManagerSameKindLanReconnectReplaysUnackedFrames() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let oldLan = FaultyMockLink(linkId: 201, kind: .lan, blackholeAfterWrites: 0)
        sm.handleLinkOpened(oldLan)
        sm.handleFrame(oldLan, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        try await sm.send(channel: "sample", data: Data("lan-first".utf8), to: Target.pc)
        try await waitUntil { oldLan.blackholedCount == 1 }

        let newLan = FaultyMockLink(linkId: 202, kind: .lan)
        sm.handleLinkOpened(newLan)
        sm.handleFrame(newLan, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))
        sm.handleLinkClosed(oldLan)

        try await sm.send(channel: "sample", data: Data("lan-second".utf8), to: Target.pc)
        try await waitUntil {
            newLan.frames.filter(\.isReliableBusinessFrame).count >= 2
        }

        let business = newLan.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(business.map(\.seq), [1, 2])
        XCTAssertEqual(String(data: business[0].payload, encoding: .utf8), "lan-first")
        XCTAssertEqual(String(data: business[1].payload, encoding: .utf8), "lan-second")
    }

    func testSessionManagerCrossKindLanToUsbPromotionReplaysUnackedFrames() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let lan = FaultyMockLink(linkId: 301, kind: .lan, blackholeAfterWrites: 0)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 301)

        try await sm.send(channel: "sample", data: Data("over-lan".utf8), to: Target.pc)
        try await waitUntil { lan.blackholedCount == 1 }

        // Higher-priority USB connects and promotes over LAN -> must replay unacked seq 1 on USB.
        let usb = FaultyMockLink(linkId: 302, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 302)

        try await sm.send(channel: "sample", data: Data("over-usb".utf8), to: Target.pc)
        try await waitUntil {
            usb.frames.filter(\.isReliableBusinessFrame).count >= 2
        }

        let business = usb.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(business.map(\.seq), [1, 2])
        XCTAssertEqual(String(data: business[0].payload, encoding: .utf8), "over-lan")
        XCTAssertEqual(String(data: business[1].payload, encoding: .utf8), "over-usb")
    }

    func testSessionManagerStandbyLanReplacementDoesNotDisruptActiveUsb() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let usb = FaultyMockLink(linkId: 401, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Send 1 unacked frame over healthy active USB.
        try await sm.send(channel: "sample", data: Data("usb-msg".utf8), to: Target.pc)
        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count == 1 }

        // Attach standby LAN #1, then replace with standby LAN #2.
        let lan1 = FaultyMockLink(linkId: 402, kind: .lan)
        sm.handleLinkOpened(lan1)
        sm.handleFrame(lan1, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))

        let lan2 = FaultyMockLink(linkId: 403, kind: .lan)
        sm.handleLinkOpened(lan2)
        sm.handleFrame(lan2, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))
        sm.handleLinkClosed(lan1)

        try await Task.sleep(nanoseconds: 40_000_000)

        // Active link must remain USB with NO spurious replay duplicates triggered by standby replacement.
        XCTAssertEqual(sm.activeLinkIdSnapshot, 401)
        XCTAssertEqual(usb.frames.filter(\.isReliableBusinessFrame).count, 1)
        XCTAssertEqual(lan2.frames.filter(\.isReliableBusinessFrame).count, 0)
    }

    // MARK: - 03-iOS: Hub Restart, Non-Resumed Stale Cursor & Grace Expiry Rotation

    func testSessionManagerHubRestartNonResumedIgnoresStaleCursorAndFailsStaleOps() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        // 1. Initial connection to Hub #1.
        let link1 = FaultyMockLink(linkId: 501, kind: .usbmux)
        sm.handleLinkOpened(link1)
        sm.handleFrame(link1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        try await sm.send(channel: "sample", data: Data("old-hub-1".utf8), to: Target.pc)
        try await waitUntil { link1.frames.filter(\.isReliableBusinessFrame).count == 1 }

        // Start an in-flight RPC on Hub #1.
        let staleReqTask = Task {
            try await sm.request(channel: "rpc", data: Data("old".utf8), to: Target.pc, timeoutMs: 5_000)
        }
        try await waitUntil { link1.frames.contains(where: { $0.type == .req }) }

        // 2. Hub #1 restarts -> link1 closes (entering grace), link2 connects to fresh Hub #2.
        //    Simulate Hub #2 responding with resumed=false (and even a stale/bogus lastRxSeq=30!).
        sm.handleLinkClosed(link1)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)

        let link2 = FaultyMockLink(linkId: 502, kind: .usbmux, blackholeAfterWrites: 1)
        sm.handleLinkOpened(link2)
        sm.handleFrame(link2, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 30))

        // Stale RPC from old Hub session MUST fail immediately with peerOffline.
        do {
            _ = try await staleReqTask.value
            XCTFail("Expected stale RPC to fail after Hub restart (resumed=false)")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        }

        // Stale lastRxSeq=30 on non-resumed session MUST be ignored (ackedSeq remains 0!).
        XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 0)

        // 3. Send new seq 1 (delivered) and seq 2 (blackholed), ACK 1, reconnect -> MUST replay seq 2!
        try await sm.send(channel: "sample", data: Data("a".utf8), to: Target.pc)
        try await waitUntil { link2.frames.filter(\.isReliableBusinessFrame).count == 1 }
        XCTAssertEqual(link2.frames.filter(\.isReliableBusinessFrame).first?.seq, 1)

        try await sm.send(channel: "sample", data: Data("b".utf8), to: Target.pc)
        try await waitUntil { link2.blackholedCount == 1 }

        sm.handleFrame(link2, Frame.ack(1))
        XCTAssertEqual(sm.reliableSession.ackedSeq, 1)
        XCTAssertEqual(sm.reliableSession.unackedCount, 1)

        // Also inject an out-of-range ACK(99) -> must be rejected cleanly!
        sm.handleFrame(link2, Frame.ack(99))
        XCTAssertEqual(sm.reliableSession.ackedSeq, 1)
        XCTAssertEqual(sm.reliableSession.unackedCount, 1)

        sm.handleLinkClosed(link2)
        let link3 = FaultyMockLink(linkId: 503, kind: .lan)
        sm.handleLinkOpened(link3)
        sm.handleFrame(link3, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 1))

        try await sm.send(channel: "sample", data: Data("c".utf8), to: Target.pc)
        try await waitUntil { link3.frames.filter(\.isReliableBusinessFrame).count >= 2 }

        let replayed = link3.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(replayed[0].seq, 2, "03-iOS: unacked seq 2 must be replayed after fresh session ACK(1)")
        XCTAssertEqual(String(data: replayed[0].payload, encoding: .utf8), "b")
        XCTAssertEqual(replayed[1].seq, 3)
        XCTAssertEqual(String(data: replayed[1].payload, encoding: .utf8), "c")
    }

    func testSessionManagerGraceWindowExpiryRotatesSessionIdAndResetsReliableState() async throws {
        let sm = makeTestSessionManager(sessionResumeTimeoutMs: 60)
        defer { sm.stop() }

        let initialSessionId = sm.currentSessionIdSnapshot
        XCTAssertFalse(initialSessionId.isEmpty)

        let link1 = FaultyMockLink(linkId: 601, kind: .usbmux)
        sm.handleLinkOpened(link1)
        sm.handleFrame(link1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        try await sm.send(channel: "sample", data: Data("before-drop".utf8), to: Target.pc)
        try await waitUntil { link1.frames.filter(\.isReliableBusinessFrame).count == 1 }
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 1)

        sm.handleLinkClosed(link1)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)

        // Wait for grace window to expire -> reliableSession resets AND sessionId rotates so a later
        // reconnect cannot accidentally resume a still-alive Hub session with reset sequence numbers.
        try await waitUntil(timeoutSec: 2.0) {
            !sm.isInGraceWindowSnapshot && sm.currentSessionIdSnapshot != initialSessionId
        }
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 0)
        XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
        XCTAssertEqual(sm.reliableSession.unackedCount, 0)
    }

    /// 03-iOS atomicity check: when Hub restarts (`resumed=false`), stale parked entries from the old
    /// session are detached under lock BEFORE the new link is exposed, so old entries never transmit on
    /// the new link and immediate sends on the new session are never killed by stale cleanup.
    func testSessionManagerHubRestartAtomicallyDetachesStaleEntriesWithoutLeakingOntoNewLink() async throws {
        let sm = makeTestSessionManager(sessionResumeTimeoutMs: 5_000)
        defer { sm.stop() }

        let link1 = FaultyMockLink(linkId: 701, kind: .usbmux)
        sm.handleLinkOpened(link1)
        sm.handleFrame(link1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Drop link1 -> enters grace window. Park a stale send() in OutboundScheduler while offline.
        sm.handleLinkClosed(link1)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)

        let parkedOldSend = Task {
            try await sm.send(channel: "sample", data: Data("stale-from-old-hub".utf8), to: Target.pc)
        }
        // Deterministically wait until the stale send is parked in OutboundScheduler while in grace.
        try await waitUntil { sm.pendingHighQueueCountSnapshot == 1 }

        // Hub restarts -> link2 connects with resumed=false.
        let link2 = FaultyMockLink(linkId: 702, kind: .usbmux)
        sm.handleLinkOpened(link2)
        sm.handleFrame(link2, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Immediately send a fresh message on the brand-new Hub session.
        try await sm.send(channel: "sample", data: Data("fresh-on-new-hub".utf8), to: Target.pc)

        // Old parked send MUST fail with peerOffline and MUST NEVER appear on link2.
        do {
            try await parkedOldSend.value
            XCTFail("Expected stale parked send to fail on Hub restart")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        }

        try await waitUntil {
            link2.frames.filter(\.isReliableBusinessFrame).count >= 1
        }
        try await Task.sleep(nanoseconds: 30_000_000)

        let businessOnNew = link2.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(businessOnNew.count, 1)
        XCTAssertEqual(businessOnNew[0].seq, 1)
        XCTAssertEqual(String(data: businessOnNew[0].payload, encoding: .utf8), "fresh-on-new-hub")
    }

    // MARK: - Additional Verifier Concurrency & State-Machine Regressions (#28)

    /// Verifier #28 (1): Simultaneous USB + LAN startup where LAN's `HELLO_ACK(resumed=true)` arrives
    /// before USB's initial `HELLO_ACK(resumed=false)` must NOT trigger a false Hub-restart reset, must
    /// preserve active RPCs/standby LAN, and must replay unacked frames when USB promotes over LAN.
    func testSessionManagerSimultaneousDualLinkStartupDoesNotFalseResetAndReplaysOnPromotion() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        // Both USB and LAN open concurrently before any link has connected (`hasConnectedOnce == false`).
        let usb = FaultyMockLink(linkId: 801, kind: .usbmux)
        let lan = FaultyMockLink(linkId: 802, kind: .lan, blackholeAfterWrites: 0)
        sm.handleLinkOpened(usb)
        sm.handleLinkOpened(lan)

        // LAN's HELLO_ACK(resumed: true) reaches the client first.
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 802)

        // Send a message (blackholed on LAN -> unacked seq 1) and start an RPC (blackholed -> unacked seq 2).
        try await sm.send(channel: "sample", data: Data("startup-lan-msg".utf8), to: Target.pc)
        let rpcTask = Task {
            try await sm.request(channel: "rpc", data: Data("ping".utf8), to: Target.pc, timeoutMs: 5_000)
        }
        try await waitUntil { lan.blackholedCount >= 2 }

        // Now USB's delayed initial HELLO_ACK(resumed: false) arrives for the SAME session.
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Must NOT reset sequence state, must NOT close healthy standby LAN, and must promote USB + replay seq 1..2.
        XCTAssertTrue(lan.isOpen, "standby LAN link must remain open on initial dual-link wave")
        XCTAssertEqual(sm.activeLinkIdSnapshot, 801)
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 2)

        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count >= 2 }
        let replayed = usb.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(replayed[0].seq, 1)
        XCTAssertEqual(String(data: replayed[0].payload, encoding: .utf8), "startup-lan-msg")
        XCTAssertEqual(replayed[1].seq, 2)
        XCTAssertEqual(replayed[1].type, .req)

        // Complete the RPC over USB to confirm it survived untouched.
        let respFrame = try Frame.withJsonHeader(
            type: .resp,
            headerObj: RouteHeader(src: Target.pc, dst: sm.peerId, ch: "rpc"),
            payload: Data("pong".utf8),
            reqId: replayed[1].reqId
        ).withSeq(1)
        sm.handleFrame(usb, respFrame)
        let reply = try await rpcTask.value
        XCTAssertEqual(reply.text, "pong")

        // A subsequent real Hub restart (`resumed: false` after `observedInitialSessionStart == true`)
        // MUST still trigger a fresh reset.
        let usb2 = FaultyMockLink(linkId: 803, kind: .usbmux)
        sm.handleLinkOpened(usb2)
        sm.handleFrame(usb2, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 0)
        XCTAssertFalse(lan.isOpen, "stale links from previous Hub session must close on real restart")
    }

    /// Verifier #28 (2): A stale pending link whose HELLO carried an old `sessionId` rotated away on
    /// grace-window expiry must be rejected and closed when its delayed HELLO_ACK arrives.
    func testSessionManagerRejectsStalePendingHelloAckAfterGraceExpiryRotation() async throws {
        let sm = makeTestSessionManager(sessionResumeTimeoutMs: 50)
        defer { sm.stop() }

        let oldSessionId = sm.currentSessionIdSnapshot
        let link1 = FaultyMockLink(linkId: 901, kind: .usbmux)
        sm.handleLinkOpened(link1)
        sm.handleFrame(link1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Drop link1 -> enter grace window. Start a pending link while still on oldSessionId.
        sm.handleLinkClosed(link1)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)

        let stalePending = FaultyMockLink(linkId: 902, kind: .lan)
        sm.handleLinkOpened(stalePending)
        let helloOnStale = try XCTUnwrap(stalePending.frames.first(where: { $0.type == .hello }))
        XCTAssertEqual(try helloOnStale.parseHeader(HelloHeader.self).sessionId, oldSessionId)

        // Wait for grace window to expire and rotate sessionId.
        try await waitUntil(timeoutSec: 2.0) {
            !sm.isInGraceWindowSnapshot && sm.currentSessionIdSnapshot != oldSessionId
        }

        // Delayed HELLO_ACK arrives for stalePending (oldSessionId) -> MUST be rejected & closed!
        sm.handleFrame(stalePending, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 5))
        XCTAssertFalse(stalePending.isOpen, "stale pending link from expired sessionId must be closed")
        XCTAssertNil(sm.activeLinkIdSnapshot)
        XCTAssertFalse(sm.isConnected)

        // A brand-new link handshaking with the rotated sessionId connects cleanly.
        let freshLink = FaultyMockLink(linkId: 903, kind: .lan)
        sm.handleLinkOpened(freshLink)
        let helloOnFresh = try XCTUnwrap(freshLink.frames.first(where: { $0.type == .hello }))
        XCTAssertEqual(try helloOnFresh.parseHeader(HelloHeader.self).sessionId, sm.currentSessionIdSnapshot)
        sm.handleFrame(freshLink, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 903)
        XCTAssertTrue(sm.isConnected)
    }

    /// Verifier #28 (3a) + Round 3 A2:
    /// - A lower-priority standby legacy LAN cannot displace a healthy reliable USB link.
    /// - Downgrading on the active primary (reliable USB -> legacy USB, or after USB drops -> legacy LAN)
    ///   cleanly closes old Hub links, fails stale RPCs/queued sends, and delivers new legacy frames unsequenced.
    func testSessionManagerReliableToLegacyHubDowngradeCleansUpOldSession() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let reliableUsb = FaultyMockLink(linkId: 1001, kind: .usbmux)
        sm.handleLinkOpened(reliableUsb)
        sm.handleFrame(reliableUsb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        let staleRpc = Task {
            try await sm.request(channel: "rpc", data: Data("old".utf8), to: Target.pc, timeoutMs: 5_000)
        }
        try await waitUntil { reliableUsb.frames.contains(where: { $0.type == .req }) }

        // A2 guard: a lower-priority standby LAN hitting a legacy Hub MUST be rejected while healthy USB is open.
        let standbyLegacyLan = FaultyMockLink(linkId: 1002, kind: .lan)
        sm.handleLinkOpened(standbyLegacyLan)
        let legacyAck = try Frame.withJsonHeader(
            type: .helloAck,
            headerObj: HelloAckHeader(
                hubId: "legacy-hub",
                hubVersion: "0.1.0",
                acceptedPeerId: sm.peerId,
                heartbeatIntervalMs: 30_000,
                lanUrls: nil,
                caps: []
            )
        )
        sm.handleFrame(standbyLegacyLan, legacyAck)
        XCTAssertFalse(standbyLegacyLan.isOpen, "A2: standby legacy LAN must not displace healthy reliable USB")
        XCTAssertTrue(reliableUsb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 1001)

        // Active primary itself (USB) reconnects to a legacy Hub -> clean reliable->legacy downgrade!
        let legacyUsb = FaultyMockLink(linkId: 1003, kind: .usbmux)
        sm.handleLinkOpened(legacyUsb)
        sm.handleFrame(legacyUsb, legacyAck)

        // Old reliable USB link must be closed and stale RPC must fail with peerOffline.
        XCTAssertFalse(reliableUsb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 1003)
        XCTAssertEqual(sm.currentHubIdSnapshot, "legacy-hub")
        do {
            _ = try await staleRpc.value
            XCTFail("Expected stale RPC to fail on reliable->legacy Hub downgrade")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        }

        // Fresh send on legacy Hub succeeds without sequence numbers.
        try await sm.send(channel: "chat", data: Data("legacy-msg".utf8), to: Target.pc)
        try await waitUntil { legacyUsb.frames.contains(where: { $0.type == .data }) }
        let sent = try XCTUnwrap(legacyUsb.frames.first(where: { $0.type == .data }))
        XCTAssertFalse(sent.hasSeq)
        XCTAssertEqual(String(data: sent.payload, encoding: .utf8), "legacy-msg")
    }

    /// Verifier #28 (3b): If Hub #2 restarts (`isFreshReset`) while a Hub #1 frame is mid-write on
    /// `link1` and `link1` fails, `OutboundScheduler` must NOT falsely report success due to `link2`
    /// being active and must NOT leak Hub #1 frames onto `link2`.
    func testOutboundSchedulerMidWriteHubRestartNeverReportsFalseSuccessOrLeaksOntoNewLink() async throws {
        final class PausableBusinessLink: FrameLink, @unchecked Sendable {
            let linkId: UInt64
            let kind: TransportKind
            private let lock = NSLock()
            private var openState = true
            private var recorded: [Frame] = []
            private var businessWriteStarted: CheckedContinuation<Void, Never>?
            private var businessWriteGate: CheckedContinuation<Void, Error>?
            private var startedBusiness = false

            init(linkId: UInt64, kind: TransportKind) {
                self.linkId = linkId
                self.kind = kind
            }

            var isOpen: Bool { lock.withLock { openState } }
            var frames: [Frame] { lock.withLock { recorded } }

            func sendFrame(_ frame: Frame) throws {
                try lock.withLock {
                    guard openState else { throw ConnektError(.peerOffline, "closed") }
                    recorded.append(frame)
                }
            }

            func sendFrameAsync(_ frame: Frame) async throws {
                if !frame.isReliableBusinessFrame {
                    try sendFrame(frame)
                    return
                }
                let startWaiter: CheckedContinuation<Void, Never>? = lock.withLock {
                    startedBusiness = true
                    let w = businessWriteStarted
                    businessWriteStarted = nil
                    return w
                }
                startWaiter?.resume()

                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    let closedNow: Bool = lock.withLock {
                        if !openState { return true }
                        businessWriteGate = cont
                        return false
                    }
                    if closedNow {
                        cont.resume(throwing: ConnektError(.peerOffline, "link closed mid-write"))
                    }
                }
                try sendFrame(frame)
            }

            func waitForBusinessWriteStart() async {
                await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                    let already: Bool = lock.withLock {
                        if startedBusiness { return true }
                        businessWriteStarted = cont
                        return false
                    }
                    if already { cont.resume() }
                }
            }

            func close() {
                let gate: CheckedContinuation<Void, Error>? = lock.withLock {
                    openState = false
                    let g = businessWriteGate
                    businessWriteGate = nil
                    return g
                }
                gate?.resume(throwing: ConnektError(.peerOffline, "link closed mid-write"))
            }
        }

        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let link1 = PausableBusinessLink(linkId: 1101, kind: .usbmux)
        sm.handleLinkOpened(link1)
        sm.handleFrame(link1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Start a Hub #1 send and wait until pumpLoop has atomically stamped it and paused inside link1.sendFrameAsync.
        let hub1Send = Task {
            try await sm.send(channel: "sample", data: Data("hub1-inflight".utf8), to: Target.pc)
        }
        await link1.waitForBusinessWriteStart()

        // While link1 is paused mid-write, Hub #2 connects with resumed=false (triggers isFreshReset & closes link1).
        let link2 = FaultyMockLink(linkId: 1102, kind: .usbmux)
        sm.handleLinkOpened(link2)
        sm.handleFrame(link2, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, lastRxSeq: 0))

        // Hub #1's send MUST fail with peerOffline (NEVER falsely succeed because link2 is open!).
        do {
            try await hub1Send.value
            XCTFail("Expected Hub #1 mid-write send to fail after Hub #2 fresh reset")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        }

        // Hub #2 must receive ZERO Hub #1 frames, and a fresh Hub #2 send must start cleanly at seq 1.
        try await sm.send(channel: "sample", data: Data("hub2-fresh".utf8), to: Target.pc)
        try await waitUntil { link2.frames.filter(\.isReliableBusinessFrame).count >= 1 }
        try await Task.sleep(nanoseconds: 30_000_000)

        let hub2Business = link2.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(hub2Business.count, 1)
        XCTAssertEqual(hub2Business[0].seq, 1)
        XCTAssertEqual(String(data: hub2Business[0].payload, encoding: .utf8), "hub2-fresh")
    }

    // MARK: - Round 3 Regressions: A2 (Standby Protection), B3 (Pre-Validation), E4 (SDK Version)

    /// Round 3 A2 exact reproducer: a standby Wi-Fi link connecting to an unrelated Hub (`resumed=false`
    /// or mismatched `hubId`) must be rejected & closed cleanly without displacing healthy USB.
    func testRound3UnrelatedStandbyCannotDisplaceHealthyUSB() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let usb = FaultyMockLink(linkId: 2001, kind: .usbmux)
        sm.handleLinkOpened(usb)
        let helloFrame = try XCTUnwrap(usb.frames.first(where: { $0.type == .hello }))
        let hello = try helloFrame.parseHeader(HelloHeader.self)
        XCTAssertEqual(hello.sdkVersion, ProtocolConstants.sdkVersion, "HELLO should advertise this build's SDK version")
        XCTAssertEqual(hello.caps, [ProtocolConstants.capReliableFailover, ProtocolConstants.capParallelLinks, ProtocolConstants.capConnectionPolicy, ProtocolConstants.capMultipathV1, ProtocolConstants.capPeerListPayload])

        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2001)
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-1")

        // Unrelated Hub 2 responds on standby Wi-Fi with resumed=false and hubId="hub-2".
        let wifi = FaultyMockLink(linkId: 2002, kind: .lan)
        sm.handleLinkOpened(wifi)
        sm.handleFrame(wifi, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-2"))

        XCTAssertFalse(wifi.isOpen, "A2: unrelated standby Wi-Fi link must be rejected and closed")
        XCTAssertTrue(usb.isOpen, "A2: healthy USB link must remain open")
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2001)
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-1")

        // Even if Hub 2 advertises the SAME hubId string ("hub-1") with resumed=false, or a mismatched
        // hubId ("hub-3") with resumed=true, standby Wi-Fi must still be rejected while USB is healthy.
        let wifiSameNameFresh = FaultyMockLink(linkId: 2003, kind: .lan)
        sm.handleLinkOpened(wifiSameNameFresh)
        sm.handleFrame(wifiSameNameFresh, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))
        XCTAssertFalse(wifiSameNameFresh.isOpen)

        let wifiWrongHubResumed = FaultyMockLink(linkId: 2004, kind: .lan)
        sm.handleLinkOpened(wifiWrongHubResumed)
        sm.handleFrame(wifiWrongHubResumed, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, hubId: "hub-3"))
        XCTAssertFalse(wifiWrongHubResumed.isOpen)

        try await sm.send(channel: "sample", data: Data("after".utf8), to: Target.pc)
        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count == 1 }
        XCTAssertTrue(usb.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2001)
        XCTAssertEqual(wifi.frames.filter(\.isReliableBusinessFrame).count, 0)
        XCTAssertEqual(String(data: usb.frames.filter(\.isReliableBusinessFrame)[0].payload, encoding: .utf8), "after")
    }

    /// Round 3 A2 full matrix: same-Hub hot standby (`resumed=true`), genuine Hub restart after USB drop,
    /// genuine Hub restart directly on primary USB, and explicit reconnect after disconnect all work cleanly.
    func testA2SameHubStandbyAndGenuineHubRestartWorkCleanly() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        // 1. Primary USB connects to hub-1.
        let usb1 = FaultyMockLink(linkId: 2011, kind: .usbmux)
        sm.handleLinkOpened(usb1)
        sm.handleFrame(usb1, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-1")

        // 2. Same-Hub hot standby Wi-Fi (hub-1, resumed=true) joins cleanly alongside USB.
        let wifiSameHub = FaultyMockLink(linkId: 2012, kind: .lan)
        sm.handleLinkOpened(wifiSameHub)
        sm.handleFrame(wifiSameHub, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, hubId: "hub-1"))
        XCTAssertTrue(usb1.isOpen)
        XCTAssertTrue(wifiSameHub.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2011)
        XCTAssertEqual(sm.state, .connected(activeTransport: .usbmux, allTransports: [.usbmux, .lan]))

        // 3. Genuine Hub restart directly on primary USB (USB -> USB with hub-2, resumed=false).
        let usb2 = FaultyMockLink(linkId: 2013, kind: .usbmux)
        sm.handleLinkOpened(usb2)
        sm.handleFrame(usb2, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-2"))
        XCTAssertFalse(usb1.isOpen)
        XCTAssertFalse(wifiSameHub.isOpen)
        XCTAssertTrue(usb2.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2013)
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-2")

        // 4. Genuine Hub restart after USB drops -> LAN reconnects to hub-3 (resumed=false).
        sm.handleLinkClosed(usb2)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)
        let wifiRestarted = FaultyMockLink(linkId: 2014, kind: .lan)
        sm.handleLinkOpened(wifiRestarted)
        sm.handleFrame(wifiRestarted, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-3"))
        XCTAssertTrue(wifiRestarted.isOpen)
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2014)
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-3")

        try await sm.send(channel: "sample", data: Data("on-hub-3".utf8), to: Target.pc)
        try await waitUntil { wifiRestarted.frames.filter(\.isReliableBusinessFrame).count == 1 }
        XCTAssertEqual(wifiRestarted.frames.filter(\.isReliableBusinessFrame)[0].seq, 1)
    }

    /// Round 3 B3 exact reproducer: oversized payload (> 16 MiB) must be rejected synchronously with
    /// `.invalidRequest` BEFORE queueing/stamping, without dropping USB or LAN links or leaving seq gaps.
    func testRound3OversizedSendMustNotDropLinks() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let usb = FaultyMockLink(linkId: 2101, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))

        let wifi = FaultyMockLink(linkId: 2102, kind: .lan)
        sm.handleLinkOpened(wifi)
        sm.handleFrame(wifi, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, hubId: "hub-1"))

        do {
            try await sm.send(
                channel: "sample",
                data: Data(repeating: 65, count: ProtocolConstants.maxPayloadLen + 1),
                to: Target.pc
            )
            XCTFail("Oversize send reported success")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .invalidRequest)
        }

        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(usb.isOpen, "B3: USB link must stay open after oversized send")
        XCTAssertTrue(wifi.isOpen, "B3: LAN link must stay open after oversized send")
        XCTAssertEqual(sm.activeLinkIdSnapshot, 2101)
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 0, "rejected frame must not consume a sequence number")
        XCTAssertEqual(sm.reliableSession.unackedCount, 0, "rejected frame must not poison replay buffer")

        // Subsequent normal message delivers cleanly starting at seq 1.
        try await sm.send(channel: "sample", data: Data("healthy-after-oversize".utf8), to: Target.pc)
        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count == 1 }
        let delivered = usb.frames.filter(\.isReliableBusinessFrame)[0]
        XCTAssertEqual(delivered.seq, 1)
        XCTAssertEqual(String(data: delivered.payload, encoding: .utf8), "healthy-after-oversize")
    }

    /// Round 3 B3 boundary & header coverage: exact max payload (16 MiB) succeeds; oversized header
    /// (> 65535 bytes on send/request/openStream) and oversized post reject cleanly without dropping links.
    func testB3ExactMaxPayloadAndOversizedHeadersPreserveHealthySession() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }

        let usb = FaultyMockLink(linkId: 2201, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "hub-1"))

        // 1. Oversized post returns false without dropping link or consuming seq.
        XCTAssertFalse(sm.post(channel: "sample", data: Data(repeating: 1, count: ProtocolConstants.maxPayloadLen + 1), to: Target.pc))
        let hugeChannel = String(repeating: "c", count: 70_000)
        XCTAssertFalse(sm.post(channel: hugeChannel, data: Data("x".utf8), to: Target.pc))

        // 2. Oversized header on send, request, and openStream throws .invalidRequest immediately.
        do {
            try await sm.send(channel: hugeChannel, data: Data("x".utf8), to: Target.pc)
            XCTFail("Expected invalidRequest for oversized send header")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .invalidRequest)
        }

        do {
            _ = try await sm.request(channel: hugeChannel, data: Data("x".utf8), to: Target.pc, timeoutMs: 500)
            XCTFail("Expected invalidRequest for oversized request header")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .invalidRequest)
        }

        do {
            _ = try await sm.openStream(channel: "file", to: Target.pc, meta: ["huge": String(repeating: "m", count: 70_000)])
            XCTFail("Expected invalidRequest for oversized streamOpen metadata header")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .invalidRequest)
        }

        XCTAssertTrue(usb.isOpen)
        XCTAssertEqual(sm.reliableSession.highestSentSeq, 0)

        // 3. Exact max payload (16 MiB) succeeds and encodes cleanly at seq 1!
        let maxPayload = Data(repeating: 0x42, count: ProtocolConstants.maxPayloadLen)
        try await sm.send(channel: "sample", data: maxPayload, to: Target.pc)
        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count == 1 }
        let exactMaxFrame = usb.frames.filter(\.isReliableBusinessFrame)[0]
        XCTAssertEqual(exactMaxFrame.seq, 1)
        XCTAssertEqual(exactMaxFrame.payload.count, ProtocolConstants.maxPayloadLen)

        // 4. Subsequent normal send succeeds cleanly at seq 2.
        sm.handleFrame(usb, Frame.ack(1))
        try await sm.send(channel: "sample", data: Data("after-max".utf8), to: Target.pc)
        try await waitUntil { usb.frames.filter(\.isReliableBusinessFrame).count == 2 }
        XCTAssertEqual(usb.frames.filter(\.isReliableBusinessFrame)[1].seq, 2)
        XCTAssertTrue(usb.isOpen)
    }

    func testPendingAndRetiredLinksCannotChangeSessionState() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 3001, kind: .usbmux)
        let pending = FaultyMockLink(linkId: 3002, kind: .lan)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        try await sm.send(channel: "out", data: Data([1]), to: Target.pc)
        sm.handleLinkOpened(pending)

        let deliveries = MutableBox(0)
        _ = sm.onAnyMessage { _ in deliveries.withValue { $0 += 1 } }
        let data = try Frame.withJsonHeader(type: .data, headerObj: RouteHeader(src: Target.pc, ch: "in")).withSeq(1)
        let list = Frame(type: .peerList, header: Data(#"{"peers":[{"peer_id":"guest"}]}"#.utf8))
        let sendBeforeHandshake = { (link: FrameLink) in
            sm.handleFrame(link, Frame.ack(1))
            sm.handleFrame(link, list)
            sm.handleFrame(link, data)
            sm.handleFrame(link, Frame(type: .ping))
        }
        sendBeforeHandshake(pending)
        XCTAssertEqual(sm.reliableSession.ackedSeq, 0)
        XCTAssertEqual(sm.reliableSession.lastContiguousSeq, 0)
        XCTAssertTrue(sm.peers.isEmpty)
        XCTAssertEqual(deliveries.withValue { $0 }, 0)

        sm.handleLinkClosed(pending)
        sm.handleFrame(pending, try makeReliableHelloAck(peerId: sm.peerId, resumed: true))
        sendBeforeHandshake(pending)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, hubId: "bogus"))
        XCTAssertEqual(sm.currentHubIdSnapshot, "hub-1")
        XCTAssertEqual(sm.reliableSession.unackedCount, 1)
        XCTAssertEqual(sm.state, .connected(activeTransport: .usbmux, allTransports: [.usbmux]))
        XCTAssertTrue(sm.peers.isEmpty)
        XCTAssertEqual(deliveries.withValue { $0 }, 0)
        sm.handleFrame(usb, data)
        sm.handleFrame(usb, list)
        try await waitUntil { deliveries.withValue { $0 } == 1 }
        XCTAssertEqual(sm.peers.first?.peerId, "guest")
    }

    func testAsyncRepliesFollowResumedSessionButNeverAFreshHub() async throws {
        for resume in [false, true] {
            let sm = makeTestSessionManager()
            defer { sm.stop() }
            let usb = FaultyMockLink(linkId: 3101, kind: .usbmux)
            sm.handleLinkOpened(usb)
            sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
            let replies = MutableBox<[UInt32: CheckedContinuation<Payload, Error>]>([:])
            _ = sm.onRequest(channel: "slow") { request in
                try await withCheckedThrowingContinuation { cont in
                    replies.withValue { $0[request.reqId] = cont }
                }
            }
            for id: UInt32 in 1...2 {
                let request = try Frame.withJsonHeader(
                    type: .req, headerObj: RouteHeader(src: Target.pc, ch: "slow"), reqId: id
                ).withSeq(UInt64(id))
                sm.handleFrame(usb, request)
            }
            try await waitUntil { replies.withValue { $0.count } == 2 }
            sm.handleLinkClosed(usb)
            let lan = FaultyMockLink(linkId: 3102, kind: .lan)
            sm.handleLinkOpened(lan)
            sm.handleFrame(lan, try makeReliableHelloAck(
                peerId: sm.peerId, resumed: resume, hubId: resume ? "hub-1" : "hub-2"
            ))
            replies.withValue { $0.removeValue(forKey: 1) }?.resume(returning: Payload.of("ok"))
            replies.withValue { $0.removeValue(forKey: 2) }?.resume(throwing: ConnektError(.handlerError, "failed"))
            if resume {
                try await waitUntil { lan.frames.filter { $0.type == .resp }.count == 2 }
                let results = lan.frames.filter { $0.type == .resp }.sorted { $0.reqId < $1.reqId }
                XCTAssertEqual(results.map(\.isError), [false, true])
            } else {
                try await Task.sleep(nanoseconds: 50_000_000)
                try await sm.send(channel: "new", data: Data([0]), to: Target.pc)
                XCTAssertEqual(lan.frames.filter(\.isReliableBusinessFrame).map(\.type), [.data])
                XCTAssertEqual(sm.reliableSession.highestSentSeq, 1)
            }
        }
    }

    func testCancelledAndExpiredRequestsCannotDisruptAnotherCallAfterWifiResumes() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let usb = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm.handleLinkOpened(usb)
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))

        func call(_ text: String, timeout: Int = 5_000) -> Task<Payload, Error> {
            Task { try await sm.request(channel: "echo", data: Data(text.utf8), to: "peer-b", timeoutMs: timeout) }
        }
        let cancelled = call("cancel me")
        let waiting = call("keep me")
        try await waitUntil { usb.frames.filter { $0.type == .req }.count == 2 }
        let requests = usb.frames.filter { $0.type == .req }
        let old = try XCTUnwrap(requests.first { $0.payload == Data("cancel me".utf8) })
        let live = try XCTUnwrap(requests.first { $0.payload == Data("keep me".utf8) })
        XCTAssertNotEqual(old.reqId, live.reqId)
        sm.handleLinkClosed(usb)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)

        // Cancel one request already received by the Hub and another waiting for a link.
        let queued = call("never send")
        try await waitUntil { sm.pendingHighQueueCountSnapshot == 1 }
        for task in [cancelled, queued] {
            task.cancel()
            do {
                _ = try await task.value
                XCTFail("Cancelled request succeeded")
            } catch is CancellationError {}
        }
        do {
            _ = try await call("expired", timeout: 80).value
            XCTFail("An offline request exceeded its deadline without failing")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .timeout)
        }

        let wifi = FaultyMockLink(linkId: 2, kind: .lan)
        sm.handleLinkOpened(wifi)
        sm.handleFrame(wifi, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, lastRxSeq: 2))
        try await sm.send(channel: "echo", data: Data("barrier".utf8), to: "peer-b")
        let sent = wifi.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(sent.map(\.type), [.data])
        XCTAssertEqual(sent.first?.seq, 3)

        let late = Frame(type: .resp, reqId: old.reqId, seq: 1, payload: Data("late".utf8))
        sm.handleFrame(wifi, late)
        sm.handleFrame(wifi, late)
        sm.handleFrame(wifi, Frame(type: .resp, reqId: live.reqId, seq: 2, payload: Data("ok".utf8)))
        let reply = try await waiting.value
        XCTAssertEqual(reply.text, "ok")
    }

    func testInvalidHubStreamIdsCannotOpenReadersOrCancelTheClientWriter() async throws {
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm.handleLinkOpened(link)
        sm.handleFrame(link, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let writer = try await sm.openStream(channel: "upload", to: Target.pc, meta: [:])
        XCTAssertEqual(writer.streamId & 1, 1)
        let downloaded = expectation(description: "valid Hub stream finished")
        _ = sm.onStream(channel: "download") { stream in
            XCTAssertEqual(stream.streamId, 2)
            do {
                var data = Data()
                for try await chunk in stream.chunks { data.append(chunk.bytes) }
                XCTAssertEqual(data, Data("valid".utf8))
                downloaded.fulfill()
            } catch {
                XCTFail("Download failed: \(error)")
            }
        }
        var sequence: UInt64 = 0
        func receive(_ frame: Frame) {
            sequence += 1
            sm.handleFrame(link, frame.withSeq(sequence))
        }
        func open(_ id: UInt32, _ channel: String) throws {
            let header = RouteHeader(src: Target.pc, ch: channel)
            receive(try Frame.withJsonHeader(type: .streamOpen, headerObj: header, streamId: id))
        }

        try open(2, "download")
        for id in [0, writer.streamId] {
            try open(id, "download")
            receive(Frame(type: .streamChunk, streamId: id, payload: Data("invalid".utf8)))
            // Even an unhandled channel must not cause a reverse error for this ID.
            try open(id, "missing")
        }
        receive(Frame(type: .streamChunk, streamId: 2, payload: Data("valid".utf8)))
        receive(Frame(type: .streamClose, streamId: 2))
        await fulfillment(of: [downloaded], timeout: 2)

        try await writer.write("upload")
        writer.close()
        try await waitUntil { link.frames.contains { $0.type == .streamClose && !$0.isError } }
        let frames = link.frames.filter(\.isReliableBusinessFrame)
        XCTAssertEqual(frames.map(\.type), [.streamOpen, .streamChunk, .streamClose])
        XCTAssertTrue(frames.allSatisfy { $0.streamId == writer.streamId && !$0.isError })
        XCTAssertEqual(frames.first { $0.type == .streamChunk }?.payload, Data("upload".utf8))
    }

    func testStopDuringPartialDownloadPreservesFileAndRestartIgnoresOldEof() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("download.bin")
        try Data("original".utf8).write(to: file)
        let sm = makeTestSessionManager()
        defer { sm.stop() }
        let old = FaultyMockLink(linkId: 1, kind: .usbmux)
        sm.handleLinkOpened(old)
        sm.handleFrame(old, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let oldSession = sm.currentSessionIdSnapshot
        let firstReader = MutableBox<InboundStream?>(nil)
        let interrupted = expectation(description: "partial download failed offline")
        let finished = expectation(description: "new download complete")
        _ = sm.onStream(channel: "file") { stream in
            if stream.src == "peer-a" { firstReader.withValue { $0 = stream } }
            do {
                let size = try await stream.readTo(fileURL: file)
                XCTAssertEqual(stream.src, "peer-b")
                XCTAssertEqual(size, 3)
                finished.fulfill()
            } catch {
                XCTAssertEqual(stream.src, "peer-a")
                XCTAssertEqual((error as? ConnektError)?.code, .peerOffline)
                interrupted.fulfill()
            }
        }
        func open(_ src: String) throws -> Frame {
            try Frame.withJsonHeader(
                type: .streamOpen, headerObj: RouteHeader(src: src, ch: "file"), streamId: 2
            ).withSeq(1)
        }
        sm.handleFrame(old, try open("peer-a"))
        sm.handleFrame(old, Frame(type: .streamChunk, streamId: 2, seq: 2, payload: Data("partial".utf8)))
        try await waitUntil { firstReader.withValue { $0?.pendingWaiterCount == 1 } }
        sm.handleLinkClosed(old)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)
        sm.stop()
        sm.start()
        XCTAssertNotEqual(sm.currentSessionIdSnapshot, oldSession)
        await fulfillment(of: [interrupted], timeout: 2)
        XCTAssertEqual(try Data(contentsOf: file), Data("original".utf8))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), ["download.bin"])

        // A fresh transfer reuses the numeric ID. A late close from the old link must have no effect.
        let wifi = FaultyMockLink(linkId: 2, kind: .lan)
        sm.handleLinkOpened(wifi)
        sm.handleFrame(wifi, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        sm.handleFrame(wifi, try open("peer-b"))
        sm.handleFrame(old, Frame(type: .streamClose, streamId: 2, seq: 3))
        sm.handleFrame(wifi, Frame(type: .streamChunk, streamId: 2, seq: 2, payload: Data("ne".utf8)))
        sm.handleFrame(wifi, Frame(type: .streamChunk, streamId: 2, seq: 3, payload: Data("w".utf8)))
        sm.handleFrame(wifi, Frame(type: .streamClose, streamId: 2, seq: 4))
        await fulfillment(of: [finished], timeout: 2)
        XCTAssertEqual(try Data(contentsOf: file), Data("new".utf8))
    }

    func testDisconnectOnlyLanFinishesWaitingReaderAfterGrace() async throws {
        let sm = makeTestSessionManager(sessionResumeTimeoutMs: 50)
        defer { sm.stop() }
        let lan = FaultyMockLink(linkId: 3201, kind: .lan, onClose: { [weak sm] in sm?.handleLinkClosed($0) })
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: false))
        let received = MutableBox<InboundStream?>(nil)
        let readFailed = expectation(description: "reader receives disconnect")
        _ = sm.onStream(channel: "file") { stream in
            received.withValue { $0 = stream }
            do {
                for try await _ in stream.chunks {}
                XCTFail("a disconnected stream must not report clean EOF")
            } catch {
                XCTAssertEqual((error as? ConnektError)?.code, .peerOffline)
                readFailed.fulfill()
            }
        }
        let open = try Frame.withJsonHeader(
            type: .streamOpen, headerObj: RouteHeader(src: Target.pc, ch: "file"), streamId: 2
        ).withSeq(1)
        sm.handleFrame(lan, open)
        try await waitUntil { received.withValue { $0?.pendingWaiterCount == 1 } }
        sm.disconnectLan()
        XCTAssertFalse(sm.isConnected)
        XCTAssertTrue(sm.isInGraceWindowSnapshot)
        await fulfillment(of: [readFailed], timeout: 2)
        XCTAssertFalse(sm.isInGraceWindowSnapshot)
    }

    func testOptionalPairingModeStartsLanLoopAndAcceptsPlainLanUrl() throws {
        var config = ConnektConfig()
        config.transports = [.usb, .lan]
        config.pairing = PairingConfig(mode: .optional)
        config.lan = LanConfig(url: "ws://192.168.1.10:9527/ws")
        config.advanced.enableLanDiscovery = false
        config.advanced.usbPortRange = 0...0
        XCTAssertNil(config.validationError)
        let sm = SessionManager(config: config, ephemeralIdentity: true)
        sm.start()
        defer { sm.stop() }
        XCTAssertTrue(sm.isLanLoopRunning)

        let usb = FaultyMockLink(linkId: 3301, kind: .usbmux)
        sm.handleLinkOpened(usb)
        let policy = try ConnectionPolicy(allow: ["usb", "lan"], prefer: ["usb", "lan"])
        sm.handleFrame(usb, try makeReliableHelloAck(peerId: sm.peerId, resumed: false, policy: policy, wired: true))
        XCTAssertEqual(sm.activeLinkIdSnapshot, usb.linkId)
        XCTAssertTrue(sm.isLanLoopRunning)

        let lan = FaultyMockLink(linkId: 3302, kind: .lan)
        sm.handleLinkOpened(lan)
        sm.handleFrame(lan, try makeReliableHelloAck(peerId: sm.peerId, resumed: true, policy: policy))
        XCTAssertEqual(sm.activeLinkIdSnapshot, usb.linkId)
        sm.handleLinkClosed(usb)
        XCTAssertEqual(sm.activeLinkIdSnapshot, lan.linkId)
        sm.disconnectLan()
        XCTAssertFalse(sm.isLanLoopRunning)
    }

    func testReplayAndAckAcrossCompactionWithNewMessages() {
        let rs = ReliableSession()
        let frame = Frame(type: .data, payload: Data([1]))
        for _ in 1...10_000 { _ = rs.stampAndRecord(frame) }
        XCTAssertEqual(rs.prepareReplay(remoteLastRxSeq: 100), 9_900)
        for i in 101...2_000 { XCTAssertEqual(rs.popReplay()?.seq, UInt64(i)) }
        _ = rs.stampAndRecord(frame)
        XCTAssertEqual(rs.onAck(6_000), 5_900)
        XCTAssertEqual(rs.unackedCount, 4_001)
        XCTAssertEqual(rs.unackedBytes, 4_001)
        for i in 6_001...10_000 { XCTAssertEqual(rs.popReplay()?.seq, UInt64(i)) }
        XCTAssertNil(rs.popReplay(), "new messages are outside the original replay snapshot")
        XCTAssertEqual(rs.prepareReplay(remoteLastRxSeq: 10_000), 1)
        XCTAssertEqual(rs.popReplay()?.seq, 10_001)
        XCTAssertEqual(rs.onAck(10_001), 1)
        XCTAssertEqual(rs.unackedBytes, 0)
        XCTAssertFalse(rs.hasPendingReplay)
        XCTAssertEqual(rs.stampAndRecord(frame).seq, 10_002)
        XCTAssertEqual(rs.prepareReplay(remoteLastRxSeq: 10_001), 1)
        XCTAssertEqual(rs.popReplay()?.seq, 10_002)
    }
}

extension ReliableFailoverTests {
    func testStoppingInsideStateCallbackDeliversFinalDisconnectedSnapshot() throws {
        let session = makeTestSessionManager()
        defer { session.stop() }
        let snapshots = MutableBox<[String]>([])
        let state = session.onStateChanged { value in
            if case .connected = value { session.stop() }
        }
        let connection = session.onConnectionChanged { value in snapshots.withValue { $0.append(value.status) } }
        defer { state.cancel(); connection.cancel() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        session.handleLinkOpened(link)
        session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
        XCTAssertTrue(snapshots.withValue { $0.contains("connected") })
        XCTAssertEqual(snapshots.withValue { $0.last }, session.connection.status)
        XCTAssertEqual(session.connection.status, "disconnected")
    }

    func testSlowPeerObserverMayChooseOnlyLatestSnapshot() async throws {
        let session = makeTestSessionManager()
        defer { session.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        session.handleLinkOpened(link)
        session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
        var latest = session.latestPeersStream.makeAsyncIterator()
        var every = session.peersStream.makeAsyncIterator()
        for i in 1...8 {
            session.handleFrame(link, try Frame.withJsonHeader(type: .peerList, headerObj: ["peers": [["peer_id": "p-\(i)"]]]))
        }
        let last = await latest.next()
        let initial = await every.next()
        let first = await every.next()
        XCTAssertEqual(last?.first?.peerId, "p-8")
        XCTAssertEqual(initial?.count, 0)
        XCTAssertEqual(first?.first?.peerId, "p-1")
    }

    func testActiveStreamCapAndStopCancelHandlers() async throws {
        let session = makeTestSessionManager()
        defer { session.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        session.handleLinkOpened(link)
        session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
        let started = MutableBox(0), ended = MutableBox(0)
        let sub = session.onStream(channel: "busy") { _ in
            started.withValue { $0 += 1 }
            do { try await Task.sleep(nanoseconds: 5_000_000_000) } catch is CancellationError {
                ended.withValue { $0 += 1 }
            } catch {}
        }
        defer { sub.cancel() }
        for i in 1...65 {
            let frame = try Frame.withJsonHeader(type: .streamOpen, headerObj: RouteHeader(src: "pc", ch: "busy"), streamId: UInt32(i * 2))
            session.handleFrame(link, frame.withSeq(UInt64(i)))
        }
        try await waitUntil { started.withValue { $0 } == 64 }
        do {
            _ = try await session.openStream(channel: "out", to: "pc", meta: [:])
            XCTFail("Both directions share the active stream budget")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .queueFull)
        }
        session.stop()
        try await waitUntil { ended.withValue { $0 } == 64 }
    }
}

extension ReliableFailoverTests {
    func testBusinessCallbackCanWaitForAnotherRequestOnSameLink() async throws {
        let session = makeTestSessionManager()
        defer { session.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        session.handleLinkOpened(link)
        session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
        let started = expectation(description: "Slow callback started")
        let release = DispatchSemaphore(value: 0)
        let messages = session.onMessage(channel: "slow") { _ in
            started.fulfill()
            _ = release.wait(timeout: .now() + 2)
        }
        let echo = session.onRequest(channel: "echo") { $0.payload }
        defer { release.signal(); messages.cancel(); echo.cancel() }
        let data = try Frame.withJsonHeader(type: .data, headerObj: RouteHeader(src: "pc", ch: "slow")).withSeq(1)
        session.handleFrame(link, data)
        await fulfillment(of: [started], timeout: 1)
        let request = try Frame.withJsonHeader(type: .req, headerObj: RouteHeader(src: "pc", ch: "echo"), payload: Data([42]), reqId: 7).withSeq(2)
        session.handleFrame(link, request)
        try await waitUntil(timeoutSec: 0.5) { link.frames.contains { $0.type == .resp && $0.reqId == 7 && $0.payload == Data([42]) } }
    }

    func testOnlyLinkProbesMissingAckAndRecoversWithHeartbeatsStillFlowing() async throws {
        for acknowledgeProbe in [true, false] {
            var config = ConnektConfig()
            config.advanced.usbPortRange = 0...0
            config.advanced.enableLanDiscovery = false
            config.advanced.ackStallTimeoutMs = 60
            config.advanced.readTimeoutMs = 260
            let session = SessionManager(config: config, ephemeralIdentity: true)
            session.start()
            defer { session.stop() }
            let link = FaultyMockLink(linkId: 1, kind: .usbmux)
            session.handleLinkOpened(link)
            session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
            try await session.send(channel: "probe", data: Data([9]), to: "pc")
            var duplicateSeen = false
            for _ in 0..<40 {
                session.handleFrame(link, Frame(type: .pong))
                if !duplicateSeen, link.frames.filter({ $0.type == .data && $0.seq == 1 }).count >= 2 {
                    duplicateSeen = true
                    if acknowledgeProbe { session.handleFrame(link, Frame.ack(1)) }
                }
                try await Task.sleep(nanoseconds: 15_000_000)
            }
            XCTAssertTrue(duplicateSeen)
            XCTAssertEqual(session.isConnected, acknowledgeProbe)
        }
    }
}

extension ReliableFailoverTests {
    func testLargePeerListPayloadAndLegacyInlineListRefreshSameObservers() async throws {
        let session = makeTestSessionManager()
        defer { session.stop() }
        let link = FaultyMockLink(linkId: 1, kind: .usbmux)
        session.handleLinkOpened(link)
        let hello = try XCTUnwrap(link.frames.first { $0.type == .hello }).parseHeader(HelloHeader.self)
        XCTAssertTrue(hello.caps?.contains(ProtocolConstants.capPeerListPayload) == true)
        session.handleFrame(link, try makeReliableHelloAck(peerId: session.peerId, resumed: false))
        let entries = (0..<2400).map { ["peer_id": "device-with-an-independent-identity-\($0)"] }
        let payload = try JSONEncoder().encode(["peers": entries])
        XCTAssertGreaterThan(payload.count, Int(UInt16.max))
        let frame = try Frame.withJsonHeader(type: .peerList, headerObj: ["body":"peers_json_v1"], payload: payload)
        session.handleFrame(link, try Frame.decode(frame.encode()))
        XCTAssertEqual(session.peers.count, entries.count)
        XCTAssertEqual(session.peers.last?.peerId, entries.last?["peer_id"])
        session.handleFrame(link, try Frame.withJsonHeader(type: .peerList, headerObj: ["peers": [["peer_id":"old"]]]))
        XCTAssertEqual(session.peers.map(\.peerId), ["old"])
    }
}
