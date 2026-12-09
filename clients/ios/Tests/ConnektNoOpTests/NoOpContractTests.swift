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

    func testNoOpConnectionPolicyAndDiagnostics() throws {
        var cfg = ConnektConfig()
        XCTAssertNil(cfg.transports)
        cfg.transports = [.lan]
        cfg.lan = LanConfig(url: "wss://127.0.0.1:9527/ws")
        cfg.pairing = PairingConfig(mode: .optional, methods: [])
        XCTAssertEqual(cfg.transports, [.lan])
        XCTAssertEqual(cfg.pairing?.mode, .optional)
        let client = ConnektClient.start(config: cfg)
        let snapshot: ConnectionInfo = client.connection
        XCTAssertEqual(snapshot, ConnektClient.connection)
        XCTAssertNil(snapshot.active)
        XCTAssertTrue(snapshot.standby.isEmpty)
        XCTAssertTrue(snapshot.paths.isEmpty)
        XCTAssertEqual(snapshot.status, "disconnected")
        let samplePath = PathInfo(transport: "usbmux", group: "usb", healthy: true, rttMs: 2)
        XCTAssertEqual(samplePath.group, "usb")

        final class SnapshotBox: @unchecked Sendable {
            private let lock = NSLock()
            var values: [ConnectionInfo] = []
            func append(_ info: ConnectionInfo) { lock.withLock { values.append(info) } }
            func all() -> [ConnectionInfo] { lock.withLock { values } }
        }
        let instanceSnapshots = SnapshotBox()
        client.onConnectionChanged { instanceSnapshots.append($0) }.cancel()
        XCTAssertEqual(instanceSnapshots.all(), [snapshot])

        let staticSnapshots = SnapshotBox()
        ConnektClient.onConnectionChanged { staticSnapshots.append($0) }.cancel()
        XCTAssertEqual(staticSnapshots.all(), [snapshot])
    }

    func testNoOpConfigParityCoversAllFieldsAndDefaults() {
        var cfg = ConnektConfig()
        XCTAssertNil(cfg.appId)
        XCTAssertNil(cfg.appName)
        XCTAssertNil(cfg.transports)
        XCTAssertNil(cfg.lan)
        XCTAssertNil(cfg.pairing)
        XCTAssertEqual(cfg.requestTimeoutMs, 5_000)
        XCTAssertNil(cfg.advanced.usbPortRange)
        XCTAssertTrue(cfg.advanced.enableLanDiscovery)
        XCTAssertTrue(cfg.advanced.rememberLastLanUrl)
        XCTAssertEqual(cfg.advanced.maxReconnectDelayMs, 5_000)
        XCTAssertEqual(cfg.advanced.handshakeTimeoutMs, 5_000)
        XCTAssertEqual(cfg.advanced.readTimeoutMs, 35_000)
        XCTAssertEqual(cfg.advanced.sessionResumeTimeoutMs, 10_000)
        XCTAssertEqual(cfg.advanced.replayMaxBytes, 4 * 1024 * 1024)
        XCTAssertEqual(cfg.advanced.ackStallTimeoutMs, 800)

        cfg.appId = "  com.example.productA\n"
        XCTAssertEqual(cfg.appId, "com.example.productA")
        cfg.appId = " "
        XCTAssertNil(cfg.appId)

        // Assign every single public config field as a real production consumer would.
        cfg.appId = "com.example.productB"
        cfg.appName = "ReleaseApp"
        cfg.transports = [.lan, .usb]
        cfg.lan = LanConfig(url: "ws://127.0.0.1:9527/ws")
        cfg.pairing = PairingConfig(mode: .optional, methods: [.usb])
        cfg.requestTimeoutMs = 4_000
        cfg.advanced.usbPortRange = 19540...19549
        XCTAssertEqual(cfg.advanced.usbPortRange, 19540...19549)
        cfg.advanced.enableLanDiscovery = false
        cfg.advanced.rememberLastLanUrl = false
        cfg.advanced.maxReconnectDelayMs = 2_000
        cfg.advanced.handshakeTimeoutMs = 3_000
        cfg.advanced.readTimeoutMs = 20_000
        cfg.advanced.sessionResumeTimeoutMs = 15_000
        cfg.advanced.replayMaxBytes = 8 * 1024 * 1024
        cfg.advanced.ackStallTimeoutMs = 1_500
        cfg.advanced.logger = CustomNoOpLogger()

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
        XCTAssertEqual(TransportKind.aoa.priority, 90)
        XCTAssertEqual(TransportKind.usbmux.priority, 100)
        XCTAssertEqual(TransportKind.lan.priority, 50)
        XCTAssertEqual(TransportKind.relay.priority, 10)
        XCTAssertEqual(TransportKind("custom").priority, 25)
        XCTAssertEqual(TransportKind.lan.description, "lan")

        XCTAssertEqual(ErrorCode.allCases.count, 14)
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
        explicitConfig.advanced.sessionResumeTimeoutMs = 5_000
        explicitConfig.advanced.replayMaxBytes = 512 * 1024
        explicitConfig.advanced.ackStallTimeoutMs = 500
        let client = ConnektClient.start(config: explicitConfig)
        XCTAssertTrue(client === ConnektClient.start())

        ConnektClient.start { cfg in
            cfg.transports = [.usb, .lan]
            cfg.pairing = PairingConfig(mode: .optional)
            cfg.advanced.sessionResumeTimeoutMs = 10_000
            cfg.advanced.replayMaxBytes = 4 * 1024 * 1024
            cfg.advanced.ackStallTimeoutMs = 800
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

        var observedConnections: [ConnectionInfo] = []
        for await info in ConnektClient.connectionStream {
            observedConnections.append(info)
        }
        XCTAssertEqual(observedConnections, [ConnektClient.connection])

        let closureClient = ConnektClient { cfg in
            cfg.appId = "noop-closure"
            cfg.requestTimeoutMs = 2_500
        }
        var instanceConnections: [ConnectionInfo] = []
        for await info in closureClient.connectionStream {
            instanceConnections.append(info)
        }
        XCTAssertEqual(instanceConnections, [closureClient.connection])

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
        let expectedOffline = ConnektError(.peerOffline, "ConnektClientNoOp is offline")
        for op in sendChecks {
            do {
                try await op()
                XCTFail("Expected peerOffline from ConnektClientNoOp")
            } catch let err as ConnektError {
                XCTAssertEqual(err, expectedOffline)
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
                XCTAssertEqual(err, expectedOffline)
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

        XCTAssertTrue(ConnektClient.transports.pairedHubIds().isEmpty)
        XCTAssertFalse(ConnektClient.transports.forgetHub("computer"))
        do {
            let discovered: [DiscoveredHubInfo] = try await ConnektClient.discoverHubs(timeoutMs: 50)
            XCTAssertTrue(discovered.isEmpty)
        } catch {
            XCTFail("Unexpected error from discoverHubs: \(error)")
        }
        do {
            let _: PairedHub = try await ConnektClient.pairWithCode("123456")
            XCTFail("Expected peerOffline from ConnektClientNoOp")
        } catch let err as ConnektError {
            XCTAssertEqual(err, expectedOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
        do {
            let hub = DiscoveredHubInfo(
                hubId: "h1",
                name: "Test Hub",
                urls: ["wss://127.0.0.1:9528/ws"],
                pairingMethods: [.approval],
                alreadyPaired: false
            )
            XCTAssertTrue(hub.supportsApproval)
            XCTAssertFalse(hub.supportsCode)
            let _: PairedHub = try await ConnektClient.requestPairing(hub: hub) { _ in }
            XCTFail("Expected peerOffline from ConnektClientNoOp")
        } catch let err as ConnektError {
            XCTAssertEqual(err, expectedOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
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

extension NoOpContractTests {
    func testFileAPIDoesNotTouchTheFilesystem() async throws {
        let ch = ConnektClient.channel("files")
        let nonexistent = URL(fileURLWithPath: "/nonexistent")
        let sub = ch.onFile { file in
            let _: [String: String] = file.meta
            let _: URL = try await file.save()
            let _: URL = try await file.saveTo(nonexistent)
            let _: URL = try await file.saveAs(nonexistent)
            await file.reject()
        }
        sub.cancel()
        do {
            let receipt = FileReceipt(id: "f1", name: "a.bin", size: 42, sha256: "abc")
            XCTAssertEqual(receipt, FileReceipt(id: "f1", name: "a.bin", size: 42, sha256: "abc"))
            let savedResult = FileResult(peerId: "p1", status: .saved, receipt: receipt, error: nil)
            XCTAssertEqual(savedResult, FileResult(peerId: "p1", status: .saved, receipt: receipt))
            let failedResult = FileResult(peerId: "p2", status: .failed, error: ConnektError(.peerOffline, "offline"))
            XCTAssertNotEqual(savedResult, failedResult)
            XCTAssertEqual(FileProgress.Stage.sending.rawValue, "sending")

            var options = FileSendOptions(meta: ["a": "b"], maxBytesPerSec: 128_000, onProgress: { $0.cancel() })
            XCTAssertNil(options.id)
            XCTAssertEqual(options.maxBytesPerSec, 128_000)
            options.maxBytesPerSec = 0
            XCTAssertEqual(options.maxBytesPerSec, 0)
            XCTAssertNil(FileSendOptions().maxBytesPerSec)
            XCTAssertEqual(FileSendOptions(id: "selected").id, "selected")
            let trailing = FileSendOptions(maxBytesPerSec: 64_000) { $0.cancel() }
            XCTAssertEqual(trailing.maxBytesPerSec, 64_000)
            _ = try await ch.sendFileTo(["a", "b"], nonexistent, options: options)
            XCTFail("No-op must not claim to save a file")
        } catch let error as ConnektError {
            XCTAssertEqual(error, ConnektError(.peerOffline, "ConnektClientNoOp is offline"))
        }
    }
}


extension NoOpContractTests {
    func testCustomTransportAndLatestPeersAPI() async {
        final class InactiveConnection: ConnektFrameConnection {
            func start(onFrame: @escaping @Sendable (Data) -> Void, onClose: @escaping @Sendable () -> Void) throws { XCTFail("Offline SDK started a driver") }
            func write(_ frame: Data, completion: @escaping @Sendable (Result<Void, Error>) -> Void) { XCTFail("Offline SDK wrote to a driver") }
            func close() { XCTFail("Offline SDK closed a caller-owned driver") }
        }
        let client = ConnektClient()
        let driver = InactiveConnection()
        XCTAssertThrowsError(try client.attachTransport(driver, name: "radio")) {
            XCTAssertEqual($0 as? ConnektError, ConnektError(.peerOffline, "ConnektClientNoOp is offline"))
        }
        XCTAssertThrowsError(try ConnektClient.attachTransport(driver, name: "radio")) {
            XCTAssertEqual($0 as? ConnektError, ConnektError(.peerOffline, "ConnektClientNoOp is offline"))
        }
        var iterator = client.latestPeersStream.makeAsyncIterator()
        let snapshot = await iterator.next()
        XCTAssertEqual(snapshot?.count, 0)
    }
}
