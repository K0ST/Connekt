import Foundation
import XCTest
import ConnektClientNoOp

/// Category 1 (No-Op Parity): Verifies compile-time and runtime contract parity between
/// `ConnektClientNoOp` and `ConnektClient` across every public type, property, config knob, and method overload.
final class NoOpContractTests: XCTestCase {
    private struct DemoPayload: Codable, Equatable {
        let ok: Bool
        let count: Int
    }

    private struct CustomNoOpLogger: ConnektLogger {
        func debug(_ message: String) {}
        func info(_ message: String) {}
        func warn(_ message: String) {}
        func error(_ message: String, error: Error?) {}
    }

    func testNoOpConfigParityCoversAllFieldsAndDefaults() {
        var cfg = ConnektConfig()
        XCTAssertTrue(cfg.enableUsb)
        XCTAssertNil(cfg.appId)
        cfg.appId = "  com.example.productA\n"
        XCTAssertEqual(cfg.appId, "com.example.productA")
        XCTAssertEqual(cfg.usbPortRange, 34191...34200)
        cfg.appId = " "
        XCTAssertNil(cfg.appId)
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

        // Assign every single public config field as a real production consumer would.
        cfg.enableUsb = false
        cfg.usbPortRange = 19540...19549
        cfg.appId = "com.example.productB"
        XCTAssertEqual(cfg.usbPortRange, 19540...19549)
        cfg.enableLan = true
        cfg.lanAutoSwitch = .manualOnly
        cfg.lanServerUrl = "ws://127.0.0.1:9527/ws"
        cfg.enableLanDiscovery = false
        cfg.rememberLastLanUrl = false
        cfg.appName = "ReleaseApp"
        cfg.maxReconnectDelayMs = 2_000
        cfg.handshakeTimeoutMs = 3_000
        cfg.defaultRequestTimeoutMs = 4_000
        cfg.readTimeoutMs = 20_000
        cfg.sessionResumeTimeoutMs = 15_000
        cfg.replayMaxBytes = 8 * 1024 * 1024
        cfg.ackStallTimeoutMs = 1_500
        cfg.logger = CustomNoOpLogger()

        let client = ConnektClient(config: cfg)
        client.start()
        XCTAssertEqual(client.peerId, "noop")
        XCTAssertFalse(client.isConnected)
        XCTAssertEqual(client.state, .disconnected)
        XCTAssertTrue(client.peers.isEmpty)
        client.stop()
    }

    func testNoOpValueTypesAndModelsParity() throws {
        XCTAssertEqual(Target.pc, "pc")
        XCTAssertEqual(Target.all, "*")
        XCTAssertEqual(defaultStreamChunkSize, 64 * 1024)

        XCTAssertEqual(TransportKind.adb.priority, 100)
        XCTAssertEqual(TransportKind.usbmux.priority, 100)
        XCTAssertEqual(TransportKind.lan.priority, 50)
        XCTAssertEqual(TransportKind.relay.priority, 10)
        XCTAssertEqual(TransportKind("custom").priority, 25)
        XCTAssertEqual(TransportKind.lan.description, "lan")

        XCTAssertEqual(ErrorCode.allCases.count, 8)
        XCTAssertEqual(ErrorCode.fromWire("STREAM_REJECTED"), .streamRejected)
        XCTAssertEqual(ErrorCode.fromWire("BOGUS"), .internalError)
        XCTAssertEqual(ConnektError(.peerOffline, "offline").errorDescription, "[PEER_OFFLINE] offline")

        let encoded = try Payload.json(DemoPayload(ok: true, count: 9))
        XCTAssertEqual(try encoded.json(DemoPayload.self), DemoPayload(ok: true, count: 9))
        XCTAssertEqual(Payload.of("hello").text, "hello")
        XCTAssertEqual(Payload.of(Data([1, 2])).size, 2)
        XCTAssertTrue(Payload.empty.isEmpty)

        let peer = PeerInfo(
            peerId: "ios:1",
            deviceId: "dev1",
            serial: nil,
            packageName: "com.example.app",
            appName: "App",
            processName: "App",
            pid: 1,
            platform: "ios",
            model: "iPhone",
            manufacturer: "Apple",
            osVersion: "17.0",
            sdkVersion: "0.1.0",
            transports: [.usbmux, .lan],
            activeTransport: .usbmux,
            connectedAtMs: 1234
        )
        XCTAssertEqual(peer.activeTransport, .usbmux)

        let msg = IncomingMessage(src: "pc", dst: "ios:1", channel: "chat", payload: .of("hi"))
        XCTAssertEqual(msg.text, "hi")
        XCTAssertEqual(msg.bytes, Data("hi".utf8))

        let req = IncomingRequest(reqId: 42, src: "pc", channel: "rpc", payload: .of("ask"))
        XCTAssertEqual(req.reqId, 42)
        XCTAssertEqual(req.text, "ask")

        let defaultLogger = DefaultConnektLogger()
        defaultLogger.debug("d")
        defaultLogger.info("i")
        defaultLogger.warn("w")
        defaultLogger.error("e", error: nil)

        let defaultSub = Subscription()
        defaultSub.cancel()
        let sub = Subscription { }
        sub.cancel()
    }

    func testNoOpMirrorsFullPublicApi() async {
        var explicitConfig = ConnektConfig()
        explicitConfig.sessionResumeTimeoutMs = 5_000
        explicitConfig.replayMaxBytes = 512 * 1024
        explicitConfig.ackStallTimeoutMs = 500
        let client = ConnektClient.start(config: explicitConfig)
        XCTAssertTrue(client === ConnektClient.start())

        ConnektClient.start { cfg in
            cfg.enableLan = true
            cfg.lanAutoSwitch = .onUsbDisconnect
            cfg.sessionResumeTimeoutMs = 10_000
            cfg.replayMaxBytes = 4 * 1024 * 1024
            cfg.ackStallTimeoutMs = 800
        }
        XCTAssertEqual(ConnektClient.peerId, "noop")
        XCTAssertFalse(ConnektClient.isConnected)
        XCTAssertEqual(ConnektClient.state, .disconnected)
        XCTAssertTrue(ConnektClient.peers.isEmpty)

        var observedStates: [ConnectionState] = []
        for await state in ConnektClient.stateStream {
            observedStates.append(state)
        }
        XCTAssertEqual(observedStates, [.disconnected])

        var observedPeers: [[PeerInfo]] = []
        for await peers in ConnektClient.peersStream {
            observedPeers.append(peers)
        }
        XCTAssertEqual(observedPeers, [[]])

        let ch = ConnektClient.channel("chat")
        XCTAssertEqual(ch.name, "chat")
        XCTAssertFalse(ch.post("hi"))
        XCTAssertFalse(ch.post(Data("hi".utf8)))
        XCTAssertFalse(ch.post(Payload.of("hi")))
        XCTAssertFalse(ch.postTo("p1", "hi"))
        XCTAssertFalse(ch.postTo(Target.pc, Data("hi".utf8)))
        XCTAssertFalse(ch.postTo(Target.all, Payload.of("hi")))
        XCTAssertFalse(ch.postTo(["p1", "p2"], "hi"))
        XCTAssertFalse(ch.postTo(["p1"], Data("hi".utf8)))
        XCTAssertFalse(ch.postTo(["p1", "p2"], Payload.of("hi")))

        let sub1 = ch.onMessage { _ in }
        let sub2 = ch.onRequest { _ in .empty }
        let sub3 = ch.onStream { stream in
            _ = stream.streamId
            _ = stream.src
            _ = stream.channel
            _ = stream.meta
            _ = stream.isFinished
            stream.reject(reason: "nope")
            stream.cancel(reason: "done")
            _ = try? await stream.readTo(fileURL: FileManager.default.temporaryDirectory.appendingPathComponent("noop.bin"))
        }
        let sub4 = ConnektClient.onStateChanged { _ in }
        let sub5 = ConnektClient.onPeersChanged { _ in }
        let sub6 = ConnektClient.onAnyMessage { _ in }

        let sendChecks: [() async throws -> Void] = [
            { try await ch.send("hi") },
            { try await ch.send(Data("hi".utf8)) },
            { try await ch.send(Payload.of("hi")) },
            { try await ch.sendTo("p1", "hi") },
            { try await ch.sendTo(Target.pc, Data("hi".utf8)) },
            { try await ch.sendTo(Target.all, Payload.of("hi")) },
            { try await ch.sendTo(["p1", "p2"], "hi") },
            { try await ch.sendTo(["p1"], Data("hi".utf8)) },
            { try await ch.sendTo(["p1"], Payload.of("hi")) },
            { try await ch.broadcast("hi") },
            { try await ch.broadcast(Data("hi".utf8)) },
            { try await ch.broadcast(Payload.of("hi")) },
        ]
        for op in sendChecks {
            do {
                try await op()
                XCTFail("Expected peerOffline from ConnektClientNoOp")
            } catch let err as ConnektError {
                XCTAssertEqual(err.code, .peerOffline)
            } catch {
                XCTFail("Unexpected error: \(error)")
            }
        }

        let requestChecks: [() async throws -> Payload] = [
            { try await ch.request() },
            { try await ch.request(timeoutMs: 500) },
            { try await ch.request(Data("ping".utf8)) },
            { try await ch.request("ping", timeoutMs: 500) },
            { try await ch.request(Payload.of("ping"), timeoutMs: 500) },
            { try await ch.requestTo("p1") },
            { try await ch.requestTo("p1", timeoutMs: 500) },
            { try await ch.requestTo("p1", Data("ping".utf8)) },
            { try await ch.requestTo("p1", "ping", timeoutMs: 500) },
            { try await ch.requestTo("p1", Payload.of("ping"), timeoutMs: 500) },
        ]
        for op in requestChecks {
            do {
                _ = try await op()
                XCTFail("Expected peerOffline from ConnektClientNoOp")
            } catch let err as ConnektError {
                XCTAssertEqual(err.code, .peerOffline)
            } catch {
                XCTFail("Unexpected error: \(error)")
            }
        }

        let streamChecks: [() async throws -> OutboundStream] = [
            { try await ch.openStream() },
            { try await ch.openStream(to: Target.pc, meta: ["a": "b"]) },
            { try await ch.openStream(to: ["p1"], meta: ["a": "b"]) },
        ]
        for op in streamChecks {
            do {
                let s = try await op()
                _ = s.tryWrite("x")
                _ = s.tryWrite(Data())
                _ = s.tryWrite(Payload.empty)
                try await s.write("x")
                try await s.write(Data())
                try await s.write(Payload.empty)
                _ = try await s.writeFrom(fileURL: URL(fileURLWithPath: "/dev/null"))
                s.close()
                s.abort(reason: "abort")
                XCTFail("Expected peerOffline from ConnektClientNoOp")
            } catch let err as ConnektError {
                XCTAssertEqual(err.code, .peerOffline)
            } catch {
                XCTFail("Unexpected error: \(error)")
            }
        }

        ConnektClient.transports.connectLan("ws://127.0.0.1:9527/ws")
        XCTAssertTrue(ConnektClient.transports.cachedLanUrls().isEmpty)
        ConnektClient.transports.disconnectLan()
        ConnektClient.transports.clearLanCache()

        sub1.cancel()
        sub2.cancel()
        sub3.cancel()
        sub4.cancel()
        sub5.cancel()
        sub6.cancel()
        ConnektClient.stop()
    }
}
