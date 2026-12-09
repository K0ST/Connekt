import Foundation
import XCTest
@testable import ConnektClient

/// Category 1: Public API contract, value types, config defaults, and pre-start lifecycle.
final class ApiContractTests: XCTestCase {
    private struct DemoPayload: Codable, Equatable {
        let ok: Bool
        let count: Int
    }

    private struct SilentTestLogger: ConnektLogger {
        func debug(_ message: String) {}
        func info(_ message: String) {}
        func warn(_ message: String) {}
        func error(_ message: String, error: Error?) {}
    }

    func testValueTypesAndPriorities() throws {
        XCTAssertEqual(Target.pc, "pc")
        XCTAssertEqual(Target.all, "*")
        XCTAssertEqual(TransportKind.adb.priority, 100)
        XCTAssertEqual(TransportKind.aoa.priority, 90)
        XCTAssertEqual(TransportKind.usbmux.priority, 100)
        XCTAssertEqual(TransportKind.lan.priority, 50)
        XCTAssertEqual(TransportKind.relay.priority, 10)
        XCTAssertEqual(TransportKind("ble").priority, 25)
        XCTAssertEqual(TransportKind.usbmux.description, "usbmux")

        XCTAssertEqual(ErrorCode.fromWire("PEER_OFFLINE"), .peerOffline)
        XCTAssertEqual(ErrorCode.fromWire("STREAM_CANCELLED"), .streamCancelled)
        XCTAssertEqual(ErrorCode.fromWire("UNKNOWN_CODE"), .internalError)
        XCTAssertEqual(ErrorCode.fromWire(nil), .internalError)

        let err = ConnektError(.timeout, "expired")
        XCTAssertEqual(err.errorDescription, "[TIMEOUT] expired")

        let encoded = try Payload.json(DemoPayload(ok: true, count: 7))
        let decoded = try encoded.json(DemoPayload.self)
        XCTAssertEqual(decoded, DemoPayload(ok: true, count: 7))
        XCTAssertTrue(Payload.empty.isEmpty)
        XCTAssertEqual(Payload.of("abc").text, "abc")
        XCTAssertEqual(Payload.of(Data([1, 2, 3])).size, 3)
        XCTAssertEqual(defaultStreamChunkSize, 64 * 1024)
        // check_versions.py compares this value to VERSION in the full checkout.
        XCTAssertFalse(ProtocolConstants.sdkVersion.isEmpty)
        XCTAssertEqual(ProtocolConstants.capReliableFailover, "reliable_failover")

        // Subscription default-arg symmetry with ConnektClientNoOp.Subscription.
        let defaultSub = Subscription()
        defaultSub.cancel()
        defaultSub.cancel()

        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            var value = 0
            func inc() { lock.withLock { value += 1 } }
            var current: Int { lock.withLock { value } }
        }
        let counter = Counter()
        let customSub = Subscription { counter.inc() }
        customSub.cancel()
        customSub.cancel()
        XCTAssertEqual(counter.current, 1)
    }

    func testAppIdSelectsUsbPortsUnlessExplicitlyOverridden() {
        var cfg = ConnektConfig()
        XCTAssertNil(cfg.appId)
        cfg.appId = "  com.example.productA\n"
        XCTAssertEqual(cfg.appId, "com.example.productA")
        XCTAssertEqual(cfg.effectiveUsbPortRange, 34191...34200)
        cfg.appId = "\u{e9}"
        XCTAssertEqual(cfg.effectiveUsbPortRange, 33388...33397)
        cfg.appId = "e\u{301}"
        XCTAssertEqual(cfg.effectiveUsbPortRange, 31606...31615)
        cfg.appId = "\u{200B}"
        XCTAssertFalse(appIdsMatch(cfg.appId, nil))
        cfg.appId = " \t "
        XCTAssertNil(cfg.appId)
        XCTAssertEqual(cfg.effectiveUsbPortRange, 19530...19539)
        cfg.advanced.usbPortRange = 19530...19539
        cfg.appId = "com.example.productB"
        XCTAssertEqual(cfg.effectiveUsbPortRange, 19530...19539)
    }

    func testConfigDefaultsCoverAllFieldsIncludingReliableFailoverKnobs() {
        var cfg = ConnektConfig()
        XCTAssertNil(cfg.transports)
        XCTAssertTrue(cfg.allowUsb)
        XCTAssertTrue(cfg.allowLan)
        XCTAssertTrue(cfg.pairingRequired)
        XCTAssertEqual(cfg.pairingMethods, [.usb, .code, .approval])
        XCTAssertNil(cfg.lan)
        XCTAssertNil(cfg.pairing)
        XCTAssertNil(cfg.appName)
        XCTAssertEqual(cfg.requestTimeoutMs, 5_000)
        XCTAssertNil(cfg.advanced.usbPortRange)
        XCTAssertEqual(cfg.effectiveUsbPortRange, 19530...19539)
        XCTAssertTrue(cfg.advanced.enableLanDiscovery)
        XCTAssertTrue(cfg.advanced.rememberLastLanUrl)
        XCTAssertEqual(cfg.advanced.maxReconnectDelayMs, 5_000)
        XCTAssertEqual(cfg.advanced.handshakeTimeoutMs, 5_000)
        XCTAssertEqual(cfg.advanced.readTimeoutMs, 35_000)
        XCTAssertEqual(cfg.advanced.sessionResumeTimeoutMs, 10_000)
        XCTAssertEqual(cfg.advanced.replayMaxBytes, 4 * 1024 * 1024)
        XCTAssertEqual(cfg.advanced.ackStallTimeoutMs, 800)

        // Verify every single field is publicly mutable.
        cfg.transports = [.lan]
        cfg.lan = LanConfig(url: "ws://127.0.0.1:9527/ws")
        cfg.pairing = PairingConfig(mode: .optional)
        cfg.appName = "ParityApp"
        cfg.requestTimeoutMs = 4_000
        cfg.advanced.usbPortRange = 19540...19549
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.advanced.maxReconnectDelayMs = 2_000
        cfg.advanced.handshakeTimeoutMs = 3_000
        cfg.advanced.readTimeoutMs = 15_000
        cfg.advanced.sessionResumeTimeoutMs = 12_000
        cfg.advanced.replayMaxBytes = 2 * 1024 * 1024
        cfg.advanced.ackStallTimeoutMs = 1_200
        cfg.advanced.logger = SilentTestLogger()

        XCTAssertFalse(cfg.allowUsb)
        XCTAssertTrue(cfg.allowLan)
        XCTAssertFalse(cfg.pairingRequired)
        XCTAssertEqual(cfg.pairingMethods, [.code, .approval])
        XCTAssertEqual(cfg.advanced.sessionResumeTimeoutMs, 12_000)
        XCTAssertEqual(cfg.advanced.replayMaxBytes, 2 * 1024 * 1024)
        XCTAssertEqual(cfg.advanced.ackStallTimeoutMs, 1_200)
    }

    func testPreStartListenerRegistrationAndLifecycle() async {
        let ch = ConnektClient.channel("chat")
        let sub1 = ch.onMessage { _ in }
        let sub2 = ch.onRequest { _ in .of("ok") }
        let sub3 = ch.onStream { _ in }
        let sub4 = ConnektClient.onAnyMessage { _ in }
        let sub5 = ConnektClient.onStateChanged { _ in }
        let sub6 = ConnektClient.onPeersChanged { _ in }

        XCTAssertFalse(ConnektClient.isConnected)
        XCTAssertFalse(ch.post("hello"))
        XCTAssertFalse(ch.post(Data("hello".utf8)))
        XCTAssertFalse(ch.post(Payload.of("hello")))
        XCTAssertFalse(ch.postTo("p1", "hello"))
        XCTAssertFalse(ch.postTo("p1", Data("hello".utf8)))
        XCTAssertFalse(ch.postTo(Target.all, Payload.of("hello")))
        XCTAssertFalse(ch.postTo(["p1", "p2"], "hello"))
        XCTAssertFalse(ch.postTo(["p1"], Data("hello".utf8)))
        XCTAssertFalse(ch.postTo(["p1"], Payload.of("hello")))

        let client = ConnektClient.start { cfg in
            XCTAssertTrue(cfg.allowUsb)
            XCTAssertTrue(cfg.allowLan)
            XCTAssertEqual(cfg.effectiveUsbPortRange, 19530...19539)
            cfg.appName = "DemoIOS"
            cfg.advanced.sessionResumeTimeoutMs = 8_000
            cfg.advanced.replayMaxBytes = 1024 * 1024
            cfg.advanced.ackStallTimeoutMs = 600
        }
        XCTAssertEqual(ConnektClient.state, .connecting)
        XCTAssertEqual(client.peerId, ConnektClient.peerId)

        do {
            try await ch.send("hi")
            XCTFail("Expected peerOffline error when disconnected")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        do {
            _ = try await ch.request("ping")
            XCTFail("Expected peerOffline error when disconnected")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        do {
            _ = try await ch.openStream(to: Target.pc, meta: ["name": "a.bin"])
            XCTFail("Expected peerOffline error when disconnected")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        ConnektClient.transports.clearLanCache()
        ConnektClient.transports.connectLan("ws://127.0.0.1:1/ws")
        // A typed URL is a candidate until the Hub confirms the app ID.
        XCTAssertEqual(ConnektClient.transports.cachedLanUrls(), [])

        ConnektClient.stop()
        XCTAssertEqual(ConnektClient.state, .disconnected)

        sub1.cancel()
        sub2.cancel()
        sub3.cancel()
        sub4.cancel()
        sub5.cancel()
        sub6.cancel()
    }

    func testAllStateAndPeerObserversFinishWhenClientIsReleased() async {
        var client: ConnektClient? = ConnektClient()
        let finished = expectation(description: "Observers finish when the client is released")
        finished.expectedFulfillmentCount = 6
        var consumers: [Task<Void, Never>] = []
        for _ in 0..<2 {
            let states = client!.stateStream
            let connections = client!.connectionStream
            let peers = client!.peersStream
            consumers.append(Task {
                var snapshots: [ConnectionState] = []
                for await state in states { snapshots.append(state) }
                XCTAssertEqual(snapshots, [.disconnected])
                finished.fulfill()
            })
            consumers.append(Task {
                var snapshots: [ConnectionInfo] = []
                for await info in connections { snapshots.append(info) }
                XCTAssertEqual(snapshots.count, 1)
                XCTAssertEqual(snapshots.first?.status, "disconnected")
                XCTAssertEqual(snapshots.first?.reason, "disconnected")
                finished.fulfill()
            })
            consumers.append(Task {
                var snapshots: [[PeerInfo]] = []
                for await list in peers { snapshots.append(list) }
                XCTAssertEqual(snapshots, [[]])
                finished.fulfill()
            })
        }
        client = nil
        await fulfillment(of: [finished], timeout: 0.5)
        for consumer in consumers { consumer.cancel() }
    }

    func testClosureInitializerAndConnectionStreamEmitTransitions() async {
        let client = ConnektClient { cfg in
            cfg.appId = "closure-init-test"
            cfg.transports = [.lan]
            cfg.advanced.enableLanDiscovery = false
            cfg.advanced.rememberLastLanUrl = false
        }
        var iterator = client.connectionStream.makeAsyncIterator()
        let initial = await iterator.next()
        XCTAssertEqual(initial?.status, "disconnected")
        XCTAssertEqual(initial?.blocked, ["usb"])
        XCTAssertEqual(initial?.reason, "disconnected")

        client.start()
        defer { client.stop() }
        let started = await iterator.next()
        XCTAssertEqual(started?.status, "disconnected")
        XCTAssertEqual(started?.reason, "connecting")

        var staticIterator = ConnektClient.connectionStream.makeAsyncIterator()
        let staticInitial = await staticIterator.next()
        XCTAssertNotNil(staticInitial)
    }

    func testFileReceiptResultEquatableAndOptionsMaxBytesPerSec() {
        let r1 = FileReceipt(id: "id-1", name: "photo.jpg", size: 1024, sha256: "deadbeef")
        let r2 = FileReceipt(id: "id-1", name: "photo.jpg", size: 1024, sha256: "deadbeef")
        XCTAssertEqual(r1, r2)

        let res1 = FileResult(peerId: "peer-1", status: .saved, receipt: r1)
        let res2 = FileResult(peerId: "peer-1", status: .saved, receipt: r2, error: nil)
        let resErr = FileResult(peerId: "peer-1", status: .failed, error: ConnektError(.timeout, "timed out"))
        XCTAssertEqual(res1, res2)
        XCTAssertNotEqual(res1, resErr)
        XCTAssertEqual(FileProgress.Stage.sending, .sending)

        var opts = FileSendOptions(maxBytesPerSec: 256 * 1024) { _ in }
        XCTAssertEqual(opts.maxBytesPerSec, 256 * 1024)
        opts.maxBytesPerSec = 0
        XCTAssertEqual(opts.maxBytesPerSec, 0)
        XCTAssertNil(FileSendOptions().maxBytesPerSec)
    }
}
