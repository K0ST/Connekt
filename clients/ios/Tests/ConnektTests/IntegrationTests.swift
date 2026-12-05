import Foundation
import Network
import XCTest
@testable import Connekt

final class IntegrationTests: XCTestCase {
    private struct MathReq: Codable {
        let a: Int
        let b: Int
    }

    private struct MathResp: Codable, Equatable {
        let sum: Int
    }

    func testFrameCodecAndFragmentedStreamDecoder() throws {
        let route = RouteHeader(src: "ios:a", dst: "pc", ch: "echo")
        let payload = Data([0xDE, 0xAD, 0xBE, 0xEF, 0x42])
        let frame = try Frame.withJsonHeader(
            type: .req,
            headerObj: route,
            payload: payload,
            reqId: 77,
            streamId: 9
        )
        let encoded = try frame.encode()
        XCTAssertEqual(encoded[0], 0x43) // 'C'
        XCTAssertEqual(encoded[1], 0x4B) // 'K'

        let decoder = FrameStreamDecoder()
        var decoded: [Frame] = []
        // Feed 3 bytes at a time to stress incremental TCP framing.
        var idx = 0
        while idx < encoded.count {
            let end = min(encoded.count, idx + 3)
            let chunk = Data(encoded[idx..<end])
            decoded.append(contentsOf: try decoder.append(chunk))
            idx = end
        }
        XCTAssertEqual(decoded.count, 1)
        XCTAssertEqual(decoded[0].type, .req)
        XCTAssertEqual(decoded[0].reqId, 77)
        XCTAssertEqual(decoded[0].streamId, 9)
        XCTAssertEqual(decoded[0].payload, payload)
        let parsedHdr = try decoded[0].parseHeader(RouteHeader.self)
        XCTAssertEqual(parsedHdr.ch, "echo")
    }

    func testUsbLoopbackListenerAcceptsUsbmuxHandshake() async throws {
        var cfg = ConnektConfig()
        cfg.enableUsb = true
        cfg.usbPortRange = 19540...19545
        cfg.enableLan = false
        cfg.rememberLastLanUrl = false
        cfg.appName = "UsbTestIOS"

        let client = ConnektClient(config: cfg, ephemeralIdentity: true)
        client.start()
        defer { client.stop() }

        let boundPort = try await waitForValue(timeoutSec: 3.0) { client.session.boundUsbPort }
        XCTAssertTrue((19540...19545).contains(boundPort))

        // Simulate PC UsbmuxTransport dialing into 127.0.0.1:<boundPort>.
        let nwPort = try XCTUnwrap(NWEndpoint.Port(rawValue: boundPort))
        let conn = NWConnection(host: .ipv4(.loopback), port: nwPort, using: .tcp)
        let queue = DispatchQueue(label: "connekt.test.usbmux")
        conn.start(queue: queue)
        defer { conn.cancel() }

        let helloFrame: Frame = try await withCheckedThrowingContinuation { cont in
            let decoder = FrameStreamDecoder()
            @Sendable func readMore() {
                conn.receive(minimumIncompleteLength: 1, maximumLength: 8192) { data, _, isComplete, err in
                    if let err {
                        cont.resume(throwing: err)
                        return
                    }
                    if let data, !data.isEmpty {
                        do {
                            let frames = try decoder.append(data)
                            if let first = frames.first {
                                cont.resume(returning: first)
                                return
                            }
                        } catch {
                            cont.resume(throwing: error)
                            return
                        }
                    }
                    if isComplete {
                        cont.resume(throwing: ConnektError(.peerOffline, "EOF before HELLO"))
                    } else {
                        readMore()
                    }
                }
            }
            readMore()
        }

        XCTAssertEqual(helloFrame.type, .hello)
        let hello = try helloFrame.parseHeader(HelloHeader.self)
        XCTAssertEqual(hello.platform, "ios")
        XCTAssertEqual(hello.transport, "usbmux")
        XCTAssertEqual(hello.appName, "UsbTestIOS")

        let ack = HelloAckHeader(
            hubId: "pc",
            hubVersion: "0.1.0",
            acceptedPeerId: hello.peerId,
            heartbeatIntervalMs: 10_000,
            lanUrls: ["ws://127.0.0.1:9527/ws"]
        )
        let ackBytes = try Frame.withJsonHeader(type: .helloAck, headerObj: ack).encode()
        conn.send(content: ackBytes, completion: .contentProcessed { _ in })

        try await waitUntil(timeoutSec: 3.0) {
            client.state == .connected(activeTransport: .usbmux, allTransports: [.usbmux])
        }
        XCTAssertTrue(client.isConnected)
    }

    func testEndToEndSwiftPeersOverRealConnektDaemon() async throws {
        #if os(macOS)
        let daemonBin = resolveDaemonBinary()
        guard FileManager.default.isExecutableFile(atPath: daemonBin) else {
            throw XCTSkip("connekt-daemon binary not built at \(daemonBin)")
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: daemonBin)
        proc.arguments = [
            "--listen", "127.0.0.1:0",
            "--no-adb",
            "--no-usbmux",
            "--no-udp-discovery",
            "--no-bonjour",
            "--ready-json",
        ]
        let outPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = Pipe()
        try proc.run()
        defer {
            if proc.isRunning {
                proc.terminate()
                proc.waitUntilExit()
            }
        }

        let deviceWsUrl = try readReadyDeviceWsUrl(from: outPipe.fileHandleForReading)

        var cfgA = ConnektConfig()
        cfgA.enableUsb = false
        cfgA.enableLan = true
        cfgA.lanServerUrl = deviceWsUrl
        cfgA.enableLanDiscovery = false
        cfgA.rememberLastLanUrl = false
        cfgA.appName = "SwiftPeerA"

        var cfgB = cfgA
        cfgB.appName = "SwiftPeerB"

        let clientA = ConnektClient(config: cfgA, ephemeralIdentity: true)
        let clientB = ConnektClient(config: cfgB, ephemeralIdentity: true)

        final class Collector: @unchecked Sendable {
            private let lock = NSLock()
            var messages: [IncomingMessage] = []
            var receivedFileData: Data?
            var receivedMeta: [String: String] = [:]
            func addMsg(_ m: IncomingMessage) {
                lock.lock()
                messages.append(m)
                lock.unlock()
            }
            func setFile(_ data: Data, meta: [String: String]) {
                lock.lock()
                receivedFileData = data
                receivedMeta = meta
                lock.unlock()
            }
            func getMsgs() -> [IncomingMessage] {
                lock.lock()
                defer { lock.unlock() }
                return messages
            }
            func getFile() -> (Data?, [String: String]) {
                lock.lock()
                defer { lock.unlock() }
                return (receivedFileData, receivedMeta)
            }
        }
        let col = Collector()

        // Register handlers BEFORE start() to verify pre-start preservation!
        let subMsg = clientA.channel("chat").onMessage { msg in
            col.addMsg(msg)
        }
        let subRpc = clientA.channel("math").onRequest { req in
            let input = try req.payload.json(MathReq.self)
            if input.b == 0 {
                throw ConnektError(.invalidRequest, "division by zero")
            }
            return try Payload.json(MathResp(sum: input.a + input.b))
        }
        let tempDir = FileManager.default.temporaryDirectory
        let recvUrl = tempDir.appendingPathComponent("connekt-ios-recv-\(UUID().uuidString).bin")
        let srcUrl = tempDir.appendingPathComponent("connekt-ios-src-\(UUID().uuidString).bin")
        defer {
            try? FileManager.default.removeItem(at: recvUrl)
            try? FileManager.default.removeItem(at: srcUrl)
        }

        let subStream = clientA.channel("file_drop").onStream { stream in
            if stream.meta["reject"] == "yes" {
                stream.reject(reason: "too big")
                return
            }
            do {
                _ = try await stream.readTo(fileURL: recvUrl)
                let bytes = try Data(contentsOf: recvUrl)
                col.setFile(bytes, meta: stream.meta)
            } catch {
                stream.cancel(reason: error.localizedDescription)
            }
        }

        clientA.start()
        clientB.start()
        defer {
            subMsg.cancel()
            subRpc.cancel()
            subStream.cancel()
            clientA.stop()
            clientB.stop()
        }

        // 1. Both peers connect & discover each other via PEER_LIST
        try await waitUntil(timeoutSec: 5.0) {
            clientA.isConnected && clientB.isConnected && clientA.peers.count == 2 && clientB.peers.count == 2
        }
        XCTAssertEqual(clientA.state, .connected(activeTransport: .lan, allTransports: [.lan]))

        // 2. Peer B -> Peer A DATA (send + post)
        try await clientB.channel("chat").send("hello-swift-p2p", to: clientA.peerId)
        XCTAssertTrue(clientB.channel("chat").post("broadcast-hi", to: Target.all))
        try await waitUntil(timeoutSec: 3.0) {
            col.getMsgs().count >= 2
        }
        let msgs = col.getMsgs()
        XCTAssertTrue(msgs.contains { $0.src == clientB.peerId && $0.text == "hello-swift-p2p" })
        XCTAssertTrue(msgs.contains { $0.src == clientB.peerId && $0.text == "broadcast-hi" })

        // 3. Peer B -> Peer A RPC + error propagation
        let sumPayload = try await clientB.channel("math").request(
            try Payload.json(MathReq(a: 18, b: 24)),
            to: clientA.peerId
        )
        let sumResp = try sumPayload.json(MathResp.self)
        XCTAssertEqual(sumResp, MathResp(sum: 42))

        do {
            _ = try await clientB.channel("math").request(
                try Payload.json(MathReq(a: 1, b: 0)),
                to: clientA.peerId
            )
            XCTFail("Expected invalidRequest error")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .invalidRequest)
            XCTAssertTrue(err.message.contains("division by zero"))
        }

        // 4. Peer B -> Peer A 0-RTT Binary File Stream (200 KiB)
        var sample = Data(count: 200 * 1024)
        for i in 0..<sample.count {
            sample[i] = UInt8((i * 37 + 13) & 0xFF)
        }
        try sample.write(to: srcUrl)

        let outStream = try await clientB.channel("file_drop").openStream(
            to: clientA.peerId,
            meta: ["filename": "swift-sample.bin", "mime": "application/octet-stream"]
        )
        let written = try await outStream.writeFrom(fileURL: srcUrl)
        XCTAssertEqual(written, Int64(sample.count))
        outStream.close()

        try await waitUntil(timeoutSec: 4.0) {
            col.getFile().0 != nil
        }
        let (receivedBytes, receivedMeta) = col.getFile()
        XCTAssertEqual(receivedMeta["filename"], "swift-sample.bin")
        XCTAssertEqual(receivedBytes, sample)

        // 5. Early stream reject propagates STREAM_REJECTED
        let rejStream = try await clientB.channel("file_drop").openStream(
            to: clientA.peerId,
            meta: ["filename": "huge.bin", "reject": "yes"]
        )
        try await waitUntil(timeoutSec: 3.0) { rejStream.isClosed }
        do {
            try await rejStream.write("more-data")
            XCTFail("Expected streamRejected error")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .streamRejected)
        }
        #else
        throw XCTSkip("Daemon subprocess E2E runs on macOS")
        #endif
    }

    // MARK: - Test Helpers

    private func resolveDaemonBinary() -> String {
        let thisFile = URL(fileURLWithPath: #filePath)
        let repoRoot = thisFile
            .deletingLastPathComponent() // ConnektTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // ios
            .deletingLastPathComponent() // clients
            .deletingLastPathComponent() // repo root
        return repoRoot.appendingPathComponent("server/target/debug/connekt-hub").path
    }

    private func readReadyDeviceWsUrl(from handle: FileHandle) throws -> String {
        var buffer = Data()
        let deadline = Date().addingTimeInterval(5.0)
        while Date() < deadline {
            let chunk = handle.availableData
            if !chunk.isEmpty {
                buffer.append(chunk)
                if let text = String(data: buffer, encoding: .utf8) {
                    for line in text.split(separator: "\n") {
                        let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
                        if trimmed.hasPrefix("{"),
                           let data = trimmed.data(using: .utf8),
                           let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                           let event = json["event"] as? String,
                           event == "ready",
                           let wsUrl = json["device_ws_url"] as? String {
                            return wsUrl
                        }
                    }
                }
            }
            Thread.sleep(forTimeInterval: 0.02)
        }
        throw ConnektError(.timeout, "Timed out reading ready_json from connekt-daemon")
    }

    private func waitUntil(timeoutSec: Double, condition: @Sendable () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeoutSec)
        while Date() < deadline {
            if condition() { return }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTFail("Condition not met within \(timeoutSec)s")
    }

    private func waitForValue<T: Sendable>(timeoutSec: Double, provider: @Sendable () -> T?) async throws -> T {
        let deadline = Date().addingTimeInterval(timeoutSec)
        while Date() < deadline {
            if let v = provider() { return v }
            try await Task.sleep(nanoseconds: 25_000_000)
        }
        throw ConnektError(.timeout, "Timed out waiting for value")
    }
}
