import XCTest
@testable import ConnektClient

final class WirelessPairingTests: XCTestCase {
    private func hex32(_ hex: String) -> [UInt8] {
        CpaceX25519.decodeHex(hex, expectedBytes: 32)!
    }

    func testRfc7748VectorsMatchExactly() {
        let out1 = CpaceX25519.x25519(
            scalar: hex32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
            uBytes: hex32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c")
        )
        XCTAssertEqual(
            CpaceX25519.encodeHex(out1),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        )

        let base = hex32("0900000000000000000000000000000000000000000000000000000000000000")
        let alicePriv = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
        let bobPriv = hex32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
        let alicePub = CpaceX25519.x25519(scalar: alicePriv, uBytes: base)
        let bobPub = CpaceX25519.x25519(scalar: bobPriv, uBytes: base)
        XCTAssertEqual(
            CpaceX25519.encodeHex(alicePub),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        )
        XCTAssertEqual(
            CpaceX25519.encodeHex(bobPub),
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        )
        let shared = CpaceX25519.x25519(scalar: alicePriv, uBytes: bobPub)
        XCTAssertEqual(
            CpaceX25519.encodeHex(shared),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        )
    }

    func testCpaceAndSasMatchRustAndKotlinGoldenVectorsByteForByte() {
        let appId = "demo"
        let tlsHub = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        let clientNonce = "11111111111111111111111111111111"
        let hubNonce = "22222222222222222222222222222222"
        let clientPub = "04" + String(repeating: "ab", count: 64)

        let sid = CpaceX25519.computeSid(appId: appId, clientNonce: clientNonce, hubNonce: hubNonce)
        let g = CpaceX25519.deriveGenerator(code: "482915", tlsSha256: tlsHub, sid: sid)
        let yaScalar = hex32("101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f")
        let ybScalar = hex32("303132333435363738393a3b3c3d3e3f404142434445464748494a4b4c4d4e4f")

        let ya = CpaceX25519.x25519(scalar: yaScalar, uBytes: g)
        let yb = CpaceX25519.x25519(scalar: ybScalar, uBytes: g)
        let k = CpaceX25519.x25519(scalar: yaScalar, uBytes: yb)
        let isk = CpaceX25519.deriveIsk(
            sharedK: k,
            ya: ya,
            yb: yb,
            tlsSha256: tlsHub,
            sid: sid,
            clientPublicKey: clientPub
        )
        let macC = CpaceX25519.confirmMac(isk: isk, label: "client-confirm")
        let macH = CpaceX25519.confirmMac(isk: isk, label: "hub-confirm")

        XCTAssertEqual(CpaceX25519.encodeHex(sid), "ffb1876f376a6048ee2b033017892311f718af5b0db8346ce1303e6f378c8986")
        XCTAssertEqual(CpaceX25519.encodeHex(g), "a1afc1021f62df51e7ea013d434e309f068bd1b5aca9b8358b8c8abd4883ae32")
        XCTAssertEqual(CpaceX25519.encodeHex(ya), "0e2ef5f14f02fc70ba68720c2f65648da5c6502d2f692ca0ed8a026d8fd1db4d")
        XCTAssertEqual(CpaceX25519.encodeHex(yb), "50f878e6ff1fe2d94924cb619da386b98321a7a32e0412007a2b05c904d1e145")
        XCTAssertEqual(CpaceX25519.encodeHex(k), "6bf7c6bbf2380f8ff4f1e00e0ac03f3ee72a79a73377a0386e6662f50f01434e")
        XCTAssertEqual(CpaceX25519.encodeHex(macC), "34918fa5810fe78b5ceeeee4f40040c8b7e066c96c7a3460d58c4b022ac942f3")
        XCTAssertEqual(CpaceX25519.encodeHex(macH), "c63c3a01ae1a6a1e8b9ae45a8d2a4af9d99ab95d5ef639c4a9411727190a88b1")
        XCTAssertFalse(CpaceX25519.isAllZero(k))

        let sas = CpaceX25519.approvalSas(
            tlsSha256: tlsHub,
            clientPublicKey: clientPub,
            nonceH: String(repeating: "aa", count: 32),
            nonceC: String(repeating: "bb", count: 32)
        )
        XCTAssertEqual(sas, "135434")
    }

    func testQrAndShortCodeParsing() {
        let hubId = String(repeating: "0123456789abcdef", count: 4)
        let secret = String(repeating: "fedcba9876543210", count: 2)
        let uri = "connekt://pair?v=1&h=\(hubId)&s=\(secret)&u=wss%3A%2F%2F192.168.1.10%3A54321%2Fws&a=my.app"
        let parsed = WirelessPairingClient.parseQrPayload(uri)
        XCTAssertEqual(parsed?.hubId, hubId)
        XCTAssertEqual(parsed?.secret, secret)
        XCTAssertEqual(parsed?.urls, ["wss://192.168.1.10:54321/ws"])
        XCTAssertEqual(parsed?.appId, "my.app")

        XCTAssertNil(WirelessPairingClient.parseQrPayload("connekt://pair?v=2&h=\(hubId)&s=\(secret)"))
        XCTAssertNil(WirelessPairingClient.parseQrPayload("ws://192.168.1.10:9527/ws"))
        XCTAssertEqual(WirelessPairingClient.normalizeSixDigitCode("482-915"), "482915")
        XCTAssertEqual(WirelessPairingClient.normalizeSixDigitCode(" 482 915 "), "482915")
        XCTAssertNil(WirelessPairingClient.normalizeSixDigitCode("12345"))
        XCTAssertNil(WirelessPairingClient.normalizeSixDigitCode("12ab56"))
    }

    #if os(macOS)
    func testLiveSwiftClientWirelessPairingWithRealRustHub() async throws {
        let repoRoot = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        let hubBin = repoRoot.appendingPathComponent("server/target/debug/connekt-hub")
        guard FileManager.default.isExecutableFile(atPath: hubBin.path) else {
            throw XCTSkip("connekt-hub debug binary not built")
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("connekt-swift-wireless-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let proc = Process()
        proc.executableURL = hubBin
        proc.arguments = [
            "--ready-json",
            "--app-id", "swift.wireless.e2e",
            "--transports", "lan",
            "--listen", "127.0.0.1:0",
            "--pairing-dir", tempDir.path,
            "--no-udp-discovery",
            "--no-bonjour",
        ]
        let stdoutPipe = Pipe()
        proc.standardOutput = stdoutPipe
        proc.standardError = FileHandle.nullDevice
        try proc.run()
        defer {
            proc.terminate()
            proc.waitUntilExit()
        }

        // Read ready-json line.
        var readyData = Data()
        while true {
            let chunk = stdoutPipe.fileHandleForReading.readData(ofLength: 1)
            if chunk.isEmpty { break }
            if chunk[0] == 10 { break }
            readyData.append(chunk)
        }
        let ready = try JSONSerialization.jsonObject(with: readyData) as! [String: Any]
        let baseUrl = ready["http_url"] as! String
        let controlWsUrl = ready["control_ws_url"] as! String
        let appQuery = "?app_id=swift.wireless.e2e"

        // Fetch health to discover paired_urls & pairing_hub_id.
        let (healthData, _) = try await URLSession.shared.data(from: URL(string: "\(baseUrl)/api/v1/health\(appQuery)")!)
        let health = try JSONSerialization.jsonObject(with: healthData) as! [String: Any]
        let lanWs = ((health["transports"] as! [String: Any])["lan_ws"] as! [String: Any])
        let hubId = lanWs["pairing_hub_id"] as! String
        let pairedUrls = lanWs["paired_urls"] as! [String]
        let localPairedUrls: [String]
        if let first = pairedUrls.first, let comps = URLComponents(string: first), let port = comps.port {
            localPairedUrls = ["wss://127.0.0.1:\(port)/ws"]
        } else {
            throw XCTSkip("No paired_urls available on host")
        }

        // Helper to POST /api/v1/pairing/codes.
        func createCode() async throws -> [String: Any] {
            var req = URLRequest(url: URL(string: "\(baseUrl)/api/v1/pairing/codes\(appQuery)")!)
            req.httpMethod = "POST"
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = Data("{}".utf8)
            let (data, _) = try await URLSession.shared.data(for: req)
            return try JSONSerialization.jsonObject(with: data) as! [String: Any]
        }

        // 1. Pair via QR code (rewriting URL to 127.0.0.1 for loopback stability).
        let qrCodeRes = try await createCode()
        let qrPayload = qrCodeRes["qr_payload"] as! String
        let parsedQr = WirelessPairingClient.parseQrPayload(qrPayload)!
        let loopbackQr = "connekt://pair?v=1&h=\(parsedQr.hubId)&s=\(parsedQr.secret)&u=\(localPairedUrls[0].addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed)!)&a=swift.wireless.e2e"

        var cfg = ConnektConfig()
        cfg.appId = "swift.wireless.e2e"
        cfg.transports = [.lan]
        cfg.advanced.enableLanDiscovery = false
        let client1 = ConnektClient(config: cfg, ephemeralIdentity: true)
        client1.start()
        defer { client1.stop() }

        let paired1 = try await client1.pairWithCode(loopbackQr)
        XCTAssertEqual(paired1.hubId, hubId)
        XCTAssertEqual(paired1.method, .code)

        // Wait for automatic encrypted wss:// connection after wireless pairing.
        let deadline1 = Date().addingTimeInterval(5)
        while !client1.isConnected && Date() < deadline1 {
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        XCTAssertTrue(client1.isConnected, "Client should automatically connect over wss:// after QR pairing")

        // 2. Pair a second client via 6-digit CPace-X25519 PAKE short code!
        let pinRes = try await createCode()
        let pin = pinRes["code"] as! String
        let client2 = ConnektClient(config: cfg, ephemeralIdentity: true)
        client2.start()
        defer { client2.stop() }
        let targetHub = DiscoveredHubInfo(
            hubId: hubId,
            name: "Local Hub",
            urls: localPairedUrls,
            pairingMethods: [.code, .approval]
        )
        let paired2 = try await client2.pairWithCode(pin, target: targetHub)
        XCTAssertEqual(paired2.hubId, hubId)
        XCTAssertEqual(paired2.method, .code)

        // 3. Pair a third client via Approval SAS flow using Control WS!
        let controlWs = URLSession.shared.webSocketTask(with: URL(string: controlWsUrl)!)
        controlWs.resume()
        defer { controlWs.cancel(with: .normalClosure, reason: nil) }
        // Consume initial peer_list then register pairing requests.
        _ = try await controlWs.receive()
        try await controlWs.send(.string(#"{"action":"register_pairing_requests"}"#))
        // Wait for pairing_requests_status confirmation.
        while true {
            let m = try await controlWs.receive()
            if case .string(let s) = m, s.contains("pairing_requests_status") { break }
        }

        let client3 = ConnektClient(config: cfg, ephemeralIdentity: true)
        client3.start()
        defer { client3.stop() }

        final class Box: @unchecked Sendable {
            let lock = NSLock()
            var value: String?
        }
        let clientSasBox = Box()
        async let approvalPair = client3.requestPairing(hub: targetHub, onVerificationCode: { code in
            clientSasBox.lock.withLock { clientSasBox.value = code }
        })

        // Receive pairing_request on Control WS and approve it.
        var hubSas = ""
        while true {
            let m = try await controlWs.receive()
            if case .string(let s) = m,
               let d = s.data(using: .utf8),
               let obj = try? JSONSerialization.jsonObject(with: d) as? [String: Any],
               obj["event"] as? String == "pairing_request",
               let req = obj["request"] as? [String: Any] {
                hubSas = req["verification_code"] as! String
                let reqId = req["id"] as! String
                var approveReq = URLRequest(url: URL(string: "\(baseUrl)/api/v1/pairing/requests/\(reqId)/approve\(appQuery)")!)
                approveReq.httpMethod = "POST"
                let (_, resp) = try await URLSession.shared.data(for: approveReq)
                XCTAssertEqual((resp as? HTTPURLResponse)?.statusCode, 200)
                break
            }
        }
        let paired3 = try await approvalPair
        XCTAssertEqual(paired3.hubId, hubId)
        XCTAssertEqual(paired3.method, .approval)
        XCTAssertEqual(clientSasBox.lock.withLock { clientSasBox.value }, hubSas)
    }
    #endif
}
