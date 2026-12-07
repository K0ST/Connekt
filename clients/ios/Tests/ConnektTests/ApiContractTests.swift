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
        XCTAssertEqual(ProtocolConstants.sdkVersion, "0.3.0")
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
        XCTAssertEqual(cfg.usbPortRange, 34191...34200)
        cfg.appId = "\u{e9}"
        XCTAssertEqual(cfg.usbPortRange, 33388...33397)
        cfg.appId = "e\u{301}"
        XCTAssertEqual(cfg.usbPortRange, 31606...31615)
        cfg.appId = "\u{200B}"
        XCTAssertFalse(appIdsMatch(cfg.appId, nil))
        cfg.appId = " \t "
        XCTAssertNil(cfg.appId)
        XCTAssertEqual(cfg.usbPortRange, 19530...19539)
        cfg.usbPortRange = 19530...19539
        cfg.appId = "com.example.productB"
        XCTAssertEqual(cfg.usbPortRange, 19530...19539)
    }

    func testConfigDefaultsCoverAllFieldsIncludingReliableFailoverKnobs() {
        var cfg = ConnektConfig()
        XCTAssertTrue(cfg.enableUsb)
        XCTAssertEqual(cfg.usbPortRange, 19530...19539)
        XCTAssertFalse(cfg.enableLan)
        XCTAssertEqual(cfg.lanAutoSwitch, .hotStandby)
        XCTAssertNil(cfg.lanServerUrl)
        XCTAssertTrue(cfg.enableLanDiscovery)
        XCTAssertTrue(cfg.rememberLastLanUrl)
        XCTAssertNil(cfg.appName)
        XCTAssertEqual(cfg.maxReconnectDelayMs, 5_000)
        XCTAssertEqual(cfg.handshakeTimeoutMs, 5_000)
        XCTAssertEqual(cfg.defaultRequestTimeoutMs, 5_000)
        XCTAssertEqual(cfg.readTimeoutMs, 35_000)
        XCTAssertEqual(cfg.sessionResumeTimeoutMs, 10_000)
        XCTAssertEqual(cfg.replayMaxBytes, 4 * 1024 * 1024)
        XCTAssertEqual(cfg.ackStallTimeoutMs, 800)

        // Verify every single field is publicly mutable.
        cfg.enableUsb = false
        cfg.usbPortRange = 19540...19549
        cfg.enableLan = true
        cfg.lanAutoSwitch = .onUsbDisconnect
        cfg.lanServerUrl = "ws://127.0.0.1:9527/ws"
        cfg.enableLanDiscovery = false
        cfg.rememberLastLanUrl = false
        cfg.appName = "ParityApp"
        cfg.maxReconnectDelayMs = 2_000
        cfg.handshakeTimeoutMs = 3_000
        cfg.defaultRequestTimeoutMs = 4_000
        cfg.readTimeoutMs = 15_000
        cfg.sessionResumeTimeoutMs = 12_000
        cfg.replayMaxBytes = 2 * 1024 * 1024
        cfg.ackStallTimeoutMs = 1_200
        cfg.logger = SilentTestLogger()

        XCTAssertEqual(cfg.sessionResumeTimeoutMs, 12_000)
        XCTAssertEqual(cfg.replayMaxBytes, 2 * 1024 * 1024)
        XCTAssertEqual(cfg.ackStallTimeoutMs, 1_200)
        XCTAssertEqual(cfg.lanAutoSwitch, .onUsbDisconnect)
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
            XCTAssertTrue(cfg.enableUsb)
            XCTAssertFalse(cfg.enableLan)
            XCTAssertEqual(cfg.usbPortRange, 19530...19539)
            cfg.appName = "DemoIOS"
            cfg.sessionResumeTimeoutMs = 8_000
            cfg.replayMaxBytes = 1024 * 1024
            cfg.ackStallTimeoutMs = 600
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
        finished.expectedFulfillmentCount = 4
        var consumers: [Task<Void, Never>] = []
        for _ in 0..<2 {
            let states = client!.stateStream
            let peers = client!.peersStream
            consumers.append(Task {
                var snapshots: [ConnectionState] = []
                for await state in states { snapshots.append(state) }
                XCTAssertEqual(snapshots, [.disconnected])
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
}
