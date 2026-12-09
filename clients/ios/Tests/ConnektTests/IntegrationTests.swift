import Foundation
import Network
import CryptoKit
import Security
import XCTest
@testable import ConnektClient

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

    func testBonjourOffersOnlyMatchingAppIds() {
        let url = "wss://127.0.0.1:9527/ws"
        let legacy = NWTXTRecord(["lan_urls": url])
        let unscoped = NWTXTRecord(["lan_urls": url, "pairing_hub_id": "h"])
        let named = NWTXTRecord(["lan_urls": "ws://host/ws," + url, "app_id": "\u{e9}", "pairing_hub_id": "h"])
        XCTAssertEqual(BonjourHubBrowser.urls(from: unscoped, appId: nil), [url])
        XCTAssertTrue(BonjourHubBrowser.urls(from: legacy, appId: nil).isEmpty)
        XCTAssertTrue(BonjourHubBrowser.urls(from: legacy, appId: "A").isEmpty)
        XCTAssertTrue(BonjourHubBrowser.urls(from: named, appId: nil).isEmpty)
        XCTAssertTrue(BonjourHubBrowser.urls(from: named, appId: "e\u{301}").isEmpty)
        XCTAssertEqual(BonjourHubBrowser.urls(from: named, appId: "\u{e9}"), [url])
    }

    func testUsbLoopbackListenerAcceptsUsbmuxHandshake() async throws {
        try await verifyUsbHandshake(appId: nil)
    }

    func testNamedUsbLoopbackUsesDerivedPortAndSendsAppId() async throws {
        try await verifyUsbHandshake(appId: "ios.test.appA")
    }

    private func verifyUsbHandshake(appId: String?) async throws {
        var cfg = ConnektConfig()
        cfg.appId = appId
        cfg.transports = [.usb]
        if appId == nil { cfg.advanced.usbPortRange = 19540...19545 }
        cfg.advanced.rememberLastLanUrl = false
        cfg.appName = "UsbTestIOS"

        let client = ConnektClient(config: cfg, ephemeralIdentity: true)
        client.start()
        defer { client.stop() }

        let boundPort = try await waitForValue(timeoutSec: 3.0) { client.session.boundUsbPort }
        XCTAssertTrue(cfg.effectiveUsbPortRange.contains(boundPort))
        let conn = try await replyToUsbHello(port: boundPort, expectedId: appId, replyId: appId, expectedName: cfg.appName, wired: true, policy: try ConnectionPolicy(allow: ["usb"]))
        defer { conn.cancel() }
        try await waitUntil(timeoutSec: 3.0) {
            client.state == .connected(activeTransport: .usbmux, allTransports: [.usbmux])
        }
        XCTAssertTrue(client.isConnected)
    }

    func testOnlyVerifiedUsbCanPairAndForgettingKeepsWiredConnection() async throws {
        let pin = String(repeating: "1", count: 64)
        for (wired, requestedHub, enroll) in [(false, pin, false), (true, "", false),
                                               (true, String(repeating: "2", count: 64), false), (true, pin, true)] {
            var cfg = ConnektConfig()
            cfg.appId = UUID().uuidString
            cfg.advanced.enableLanDiscovery = false
            let pairing = HubPairing(hubId: pin, tlsSHA256: pin,
                                     token: String(repeating: "a", count: 64), urls: [])
            let client = ConnektClient(config: cfg, ephemeralIdentity: true)
            client.start()
            defer { client.stop() }
            let port = try await waitForValue(timeoutSec: 3) { client.session.boundUsbPort }
            let link = try await replyToUsbHello(port: port, expectedId: cfg.appId, replyId: cfg.appId,
                                                wired: wired, pairing: pairing, challengedHub: requestedHub)
            defer { link.cancel() }
            try await waitUntil(timeoutSec: 3) { client.isConnected }
            XCTAssertEqual(client.transports.pairedHubIds(), enroll ? [pairing.hubId] : [])
            XCTAssertEqual(client.transports.forgetHub(pairing.hubId), enroll)
            XCTAssertTrue(client.transports.pairedHubIds().isEmpty)
            XCTAssertTrue(client.isConnected)
        }
    }

    func testUsbPortCollisionStillReachesBothApps() async throws {
        var a = ConnektConfig(), b = ConnektConfig()
        a.appId = "app.208"
        b.appId = "app.352"
        XCTAssertEqual(a.effectiveUsbPortRange, b.effectiveUsbPortRange)
        let first = ConnektClient(config: a, ephemeralIdentity: true)
        let second = ConnektClient(config: b, ephemeralIdentity: true)
        first.start()
        second.start()
        defer {
            first.stop()
            second.stop()
        }
        let portA = try await waitForValue(timeoutSec: 3.0) { first.session.boundUsbPort }
        let portB = try await waitForValue(timeoutSec: 3.0) { second.session.boundUsbPort }
        XCTAssertNotEqual(portA, portB)
        let connA = try await replyToUsbHello(port: portA, expectedId: a.appId, replyId: a.appId)
        defer { connA.cancel() }
        let connB = try await replyToUsbHello(port: portB, expectedId: b.appId, replyId: b.appId)
        defer { connB.cancel() }
        try await waitUntil(timeoutSec: 3) { first.isConnected && second.isConnected }
    }

    private func hexData(_ raw: String) -> Data? {
        var data = Data(), iterator = Array(raw.utf8).makeIterator()
        while let a = iterator.next() {
            guard let b = iterator.next(), let value = UInt8(String(decoding: [a, b], as: UTF8.self), radix: 16) else { return nil }
            data.append(value)
        }
        return data
    }

    private func readFrame(on conn: NWConnection) async throws -> Frame {
        try await withCheckedThrowingContinuation { cont in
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
    }

    private func replyToUsbHello(
        port: UInt16, expectedId: String?, replyId: String?, expectedName: String? = nil,
        wired: Bool? = nil, pairing: HubPairing? = nil, challengedHub: String? = nil,
        policy: ConnectionPolicy? = nil
    ) async throws -> NWConnection {
        // Simulate PC UsbmuxTransport dialing into 127.0.0.1:<boundPort>.
        let nwPort = try XCTUnwrap(NWEndpoint.Port(rawValue: port))
        let conn = NWConnection(host: .ipv4(.loopback), port: nwPort, using: .tcp)
        let queue = DispatchQueue(label: "connekt.test.usbmux")
        conn.start(queue: queue)

        let helloFrame = try await readFrame(on: conn)

        XCTAssertEqual(helloFrame.type, .hello)
        let hello = try helloFrame.parseHeader(HelloHeader.self)
        XCTAssertEqual(hello.platform, "ios")
        XCTAssertEqual(hello.transport, "usbmux")
        XCTAssertEqual(hello.appId, expectedId)
        if let expectedName { XCTAssertEqual(hello.appName, expectedName) }

        if pairing != nil, let challengedHub, !challengedHub.isEmpty {
            XCTAssertTrue(hello.caps?.contains("usb_pairing_v1") == true)
            XCTAssertNil(hello.pairingToken)
            let keyBytes = try XCTUnwrap(hexData(hello.pairingPublicKey ?? ""))
            let publicKey = try P256.Signing.PublicKey(x963Representation: keyBytes)
            let challenge = PairingChallenge(pairing_hub_id: challengedHub, pairing_challenge: String(repeating: "a", count: 64))
            let ping = try Frame.withJsonHeader(type: .ping, headerObj: challenge)
            conn.send(content: try ping.encode(), completion: .contentProcessed { _ in })
            let pong = try await readFrame(on: conn)
            XCTAssertEqual(pong.type, .pong)
            let response = try pong.parseHeader([String: String].self)
            let der = try XCTUnwrap(response["pairing_signature"].flatMap(hexData))
            let signature = try P256.Signing.ECDSASignature(derRepresentation: der)
            XCTAssertTrue(publicKey.isValidSignature(signature, for: try XCTUnwrap(challenge.signedBytes)))
        }
        var ack = HelloAckHeader(
            appId: replyId,
            hubId: "pc",
            hubVersion: "0.1.0",
            acceptedPeerId: hello.peerId,
            heartbeatIntervalMs: 10_000,
            lanUrls: ["ws://127.0.0.1:9527/ws"],
            caps: policy == nil ? nil : [ProtocolConstants.capReliableFailover, ProtocolConstants.capConnectionPolicy],
            connection: policy,
            wiredUsb: wired
        )
        ack.pairing = pairing
        let ackBytes = try Frame.withJsonHeader(type: .helloAck, headerObj: ack).encode()
        conn.send(content: ackBytes, completion: .contentProcessed { _ in })
        return conn
    }

    #if os(macOS)
    // Invoked in separate processes by tools/check/paired-ios.py. The Rust Hub
    // requires both the correct capability and a matching TLS-only HELLO credential.
    func testPairedRustHub() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let app = env["CONNEKT_TEST_PAIR_APP"], app.hasPrefix("dev.connekt.test.swift."),
              let dir = env["CONNEKT_TEST_PAIR_DIR"],
              let port = env["CONNEKT_TEST_PAIR_USB_PORT"].flatMap(UInt16.init),
              let mode = env["CONNEKT_TEST_PAIR_MODE"] else {
            throw XCTSkip("Run python3 tools/check/paired-ios.py to start the Rust Hub and simulated usbmuxd")
        }
        let completionFile = URL(fileURLWithPath: dir).appendingPathComponent(mode + ".passed")
        var config = ConnektConfig()
        config.appId = app
        config.advanced.usbPortRange = port...port
        if let tlsPort = env["CONNEKT_TEST_PAIR_TLS_PORT"].flatMap(UInt16.init), tlsPort > 0 {
            config.lan = LanConfig(url: "wss://127.0.0.1:\(tlsPort)/ws")
        }
        let client = ConnektClient(config: config)
        if mode == "cleanup" {
            for id in client.transports.pairedHubIds() { XCTAssertTrue(client.transports.forgetHub(id)) }
            // The installation key normally survives forgetting a computer. Delete only
            // this throwaway test product's key and its two UserDefaults entries.
            let fields = [Bundle.main.bundleIdentifier ?? "", app, client.peerId]
            let scope = Data(fields.map { Data($0.utf8).base64EncodedString() }.joined(separator: ".").utf8)
            let digest = Data(SHA256.hash(data: scope)).base64EncodedString()
            let item = [kSecClass: kSecClassGenericPassword, kSecAttrAccount: "key",
                        kSecAttrService: "dev.mobra.connekt.pairing.v1." + digest + ".enrollment"] as CFDictionary
            XCTAssertTrue([errSecSuccess, errSecItemNotFound].contains(SecItemDelete(item)))
            let suffix = Data(app.utf8).base64EncodedString()
            UserDefaults.standard.removeObject(forKey: "dev.mobra.connekt.client-slot." + suffix + ".0")
            UserDefaults.standard.removeObject(forKey: "dev.mobra.connekt.lan_urls." + suffix)
            try Data().write(to: completionFile)
            return
        }
        XCTAssertTrue(mode == "enroll" || mode == "reopen")
        XCTAssertEqual(client.transports.pairedHubIds().count, mode == "enroll" ? 0 : 1)
        client.start()
        defer { client.stop() }
        if mode == "enroll" {
            try await waitUntil(timeoutSec: 25) {
                client.connection.active == "usbmux" && client.connection.standby.contains("lan")
            }
            XCTAssertEqual(client.transports.pairedHubIds().count, 1)
            try Data().write(to: URL(fileURLWithPath: dir).appendingPathComponent("unplug"))
        }
        try await waitUntil(timeoutSec: 25) { client.connection.active == "lan" }
        let payload = UUID().uuidString
        let echo = try await client.channel("proof").request(payload)
        XCTAssertEqual(echo.text, payload)
        if mode == "reopen" {
            let id = try XCTUnwrap(client.transports.pairedHubIds().first)
            XCTAssertTrue(client.transports.forgetHub(id))
            try await waitUntil(timeoutSec: 3) { client.connection.active == nil }
            XCTAssertTrue(client.transports.pairedHubIds().isEmpty)
        }
        try Data().write(to: completionFile)
    }

    func launchHub(appId: String? = nil, allowUsbPolicy: Bool = false) throws -> String {
        let daemonBin = resolveDaemonBinary()
        guard FileManager.default.isExecutableFile(atPath: daemonBin) else {
            throw XCTSkip("connekt-hub binary not built at \(daemonBin)")
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: daemonBin)
        var args = [
            "--listen", "127.0.0.1:0",
            "--transports", allowUsbPolicy ? "usb,lan" : "lan",
            "--no-udp-discovery",
            "--no-bonjour",
            "--ready-json",
        ]
        if allowUsbPolicy {
            args += ["--adb-server", "127.0.0.1:1", "--usbmux-port-start", "1", "--usbmux-port-end", "1"]
        }
        if let appId {
            args += ["--app-id", appId]
        }
        proc.arguments = args
        let outPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = Pipe()
        try proc.run()
        addTeardownBlock {
            if proc.isRunning {
                proc.terminate()
                proc.waitUntilExit()
            }
        }

        return try readReadyDeviceWsUrl(from: outPipe.fileHandleForReading)
    }

    func testSingletonSwitchDoesNotForwardOldHandlersOrChannels() async throws {
        var a = ConnektConfig()
        a.appId = UUID().uuidString
        a.transports = [.lan]
        a.advanced.rememberLastLanUrl = false
        let previous = ConnektClient.start(config: a)
        defer { ConnektClient.stop() }
        let oldChannel = ConnektClient.channel("same")
        let oldSubscription = oldChannel.onRequest { _ in .of("old app") }
        defer { oldSubscription.cancel() }
        XCTAssertTrue(ConnektClient.start(config: a) === previous)

        var b = a
        b.appId = UUID().uuidString
        b.lan = LanConfig(url: try launchHub(appId: b.appId))
        let next = ConnektClient.start(config: b)
        let remote = ConnektClient(config: b)
        remote.start()
        defer { remote.stop() }
        try await waitUntil(timeoutSec: 5) { next.peers.count == 2 && remote.peers.count == 2 }
        XCTAssertFalse(previous === next)
        XCTAssertEqual(previous.state, .disconnected)
        XCTAssertFalse(oldChannel.postTo(remote.peerId, "stale"))
        do {
            _ = try await remote.channel("same").requestTo(next.peerId, "new data")
            XCTFail("Request reached an old app handler")
        } catch let error as ConnektError {
            XCTAssertEqual(error.code, .noHandler)
        }
        let newSubscription = ConnektClient.channel("same").onRequest { _ in .of("new app") }
        defer { newSubscription.cancel() }
        let reply = try await remote.channel("same").requestTo(next.peerId, "hello")
        XCTAssertEqual(reply.text, "new app")
    }

    func testTwoNamedHubsKeepPeersAndLanConnectionsSeparate() async throws {
        let appA = UUID().uuidString
        let appB = UUID().uuidString
        let urlA = try launchHub(appId: appA, allowUsbPolicy: true)
        let urlB = try launchHub(appId: appB)
        XCTAssertNotEqual(urlA, urlB)
        func makePeer(_ id: String?, _ url: String, usb: Bool = false) -> ConnektClient {
            var cfg = ConnektConfig()
            cfg.appId = id
            cfg.transports = usb ? nil : [.lan]
            cfg.lan = LanConfig(url: url)
            cfg.advanced.rememberLastLanUrl = id != nil
            return ConnektClient(config: cfg)
        }
        let a1 = makePeer(appA, urlA, usb: true), a2 = makePeer(appA, urlA, usb: true)
        let b1 = makePeer(appB, urlB), b2 = makePeer(appB, urlB)
        let unnamed = makePeer(nil, urlB)
        let peers = [a1, a2, b1, b2, unnamed]
        let subA = a2.channel("same").onRequest { _ in .of("A") }
        let subB = b2.channel("same").onRequest { _ in .of("B") }
        defer {
            subA.cancel()
            subB.cancel()
            peers.forEach { $0.stop() }
            a1.transports.clearLanCache()
            b1.transports.clearLanCache()
        }
        peers.forEach { $0.start() }
        try await waitUntil(timeoutSec: 5) {
            [a1, a2, b1, b2].allSatisfy { $0.isConnected && $0.peers.count == 2 }
                && a1.session.cachedLanUrls().contains(urlA) && b1.session.cachedLanUrls().contains(urlB)
        }
        let originalLink = try XCTUnwrap(a1.session.activeLinkIdSnapshot)
        let port = try await waitForValue(timeoutSec: 3) { a1.session.boundUsbPort }
        let usb = try await replyToUsbHello(port: port, expectedId: appA, replyId: appB)
        defer { usb.cancel() }
        let rejected = expectation(description: "Mismatched USB link closed before promotion")
        usb.receive(minimumIncompleteLength: 1, maximumLength: 8192) { data, _, eof, error in
            XCTAssertTrue(eof || error != nil)
            XCTAssertTrue(data?.isEmpty ?? true)
            rejected.fulfill()
        }
        await fulfillment(of: [rejected], timeout: 2)
        a1.transports.connectLan(urlB)
        try await Task.sleep(nanoseconds: 300_000_000)
        XCTAssertFalse(unnamed.isConnected)
        XCTAssertEqual(a1.session.activeLinkIdSnapshot, originalLink)
        XCTAssertEqual(Set(a1.peers.map(\.peerId)), [a1.peerId, a2.peerId])
        XCTAssertEqual(Set(b1.peers.map(\.peerId)), [b1.peerId, b2.peerId])
        XCTAssertFalse(a1.transports.cachedLanUrls().contains(urlB))
        XCTAssertFalse(b1.transports.cachedLanUrls().contains(urlA))
        let responseA = try await a1.channel("same").requestTo(a2.peerId, "ping")
        let responseB = try await b1.channel("same").requestTo(b2.peerId, "ping")
        XCTAssertEqual(responseA.text, "A")
        XCTAssertEqual(responseB.text, "B")
    }
    #endif

    func testEndToEndSwiftPeersOverRealConnektDaemon() async throws {
        #if os(macOS)
        let deviceWsUrl = try launchHub()

        var cfgA = ConnektConfig()
        cfgA.transports = [.lan]
        cfgA.lan = LanConfig(url: deviceWsUrl)
        cfgA.advanced.enableLanDiscovery = false
        cfgA.advanced.rememberLastLanUrl = false
        cfgA.appName = "SwiftPeerA"

        var cfgB = cfgA
        cfgB.appName = "SwiftPeerB"

        let clientA = ConnektClient(config: cfgA)
        let clientB = ConnektClient(config: cfgB)
        XCTAssertNotEqual(clientA.peerId, clientB.peerId)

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
        XCTAssertEqual(Set(clientA.peers.map(\.deviceId)).count, 1)
        XCTAssertEqual(Set(clientA.peers.map(\.peerId)), [clientA.peerId, clientB.peerId])

        // 2. Peer B -> Peer A DATA (send + post)
        try await clientB.channel("chat").sendTo(clientA.peerId, "hello-swift-p2p")
        try await clientB.channel("chat").broadcast("broadcast-hi")
        XCTAssertTrue(clientB.channel("chat").postTo(clientA.peerId, Data("queued".utf8)))
        try await waitUntil(timeoutSec: 3.0) {
            col.getMsgs().count >= 3
        }
        let msgs = col.getMsgs()
        XCTAssertTrue(msgs.contains { $0.src == clientB.peerId && $0.text == "hello-swift-p2p" })
        XCTAssertTrue(msgs.contains { $0.src == clientB.peerId && $0.text == "broadcast-hi" })
        XCTAssertTrue(msgs.contains { $0.src == clientB.peerId && $0.text == "queued" })

        // 3. Peer B -> Peer A RPC + error propagation
        let sumPayload = try await clientB.channel("math").requestTo(
            clientA.peerId,
            try Payload.json(MathReq(a: 18, b: 24))
        )
        let sumResp = try sumPayload.json(MathResp.self)
        XCTAssertEqual(sumResp, MathResp(sum: 42))

        do {
            _ = try await clientB.channel("math").requestTo(
                clientA.peerId,
                try Payload.json(MathReq(a: 1, b: 0))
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

        // 6. Opening the source fails after STREAM_OPEN. The receiver must fail promptly
        // without relying on the caller to close or abort the stream.
        let readerFailed = expectation(description: "missing source reaches remote reader")
        let missingSub = clientA.channel("missing_file").onStream { stream in
            do {
                for try await _ in stream.chunks {}
                XCTFail("Missing file reported as a successful zero-byte transfer")
            } catch {
                XCTAssertEqual((error as? ConnektError)?.code, .handlerError)
                readerFailed.fulfill()
            }
        }
        defer { missingSub.cancel() }
        let missing = srcUrl.deletingLastPathComponent().appendingPathComponent(UUID().uuidString)
        let failedStream = try await clientB.channel("missing_file").openStream(to: clientA.peerId)
        do {
            _ = try await failedStream.writeFrom(fileURL: missing)
            XCTFail("Expected a missing source file error")
        } catch {
            XCTAssertThrowsError(try FileHandle(forReadingFrom: missing)) { original in
                XCTAssertEqual((error as NSError).domain, (original as NSError).domain)
                XCTAssertEqual((error as NSError).code, (original as NSError).code)
            }
        }
        XCTAssertTrue(failedStream.isClosed)
        await fulfillment(of: [readerFailed], timeout: 2)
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
        throw ConnektError(.timeout, "Timed out reading ready_json from connekt-hub")
    }

    func waitUntil(timeoutSec: Double, condition: @escaping @Sendable () -> Bool) async throws {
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
