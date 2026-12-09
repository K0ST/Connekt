import Foundation
import Network
import XCTest
@testable import ConnektClient

final class HubPairingTests: XCTestCase {
    func testBonjourTxtRecordHonorsPairingMode() {
        var paired = NWTXTRecord()
        paired["app_id"] = "demo"
        paired["pairing_hub_id"] = String(repeating: "a", count: 64)
        paired["lan_urls"] = "wss://192.168.1.10:9528/ws,ws://192.168.1.10:9527/ws"
        XCTAssertEqual(BonjourHubBrowser.urls(from: paired, appId: "demo", pairingRequired: true), ["wss://192.168.1.10:9528/ws"])
        XCTAssertEqual(BonjourHubBrowser.urls(from: paired, appId: "demo", pairingRequired: false), ["wss://192.168.1.10:9528/ws"])

        var open = NWTXTRecord()
        open["app_id"] = "demo"
        open["lan_urls"] = "ws://192.168.1.10:9527/ws"
        XCTAssertEqual(BonjourHubBrowser.urls(from: open, appId: "demo", pairingRequired: true), [])
        XCTAssertEqual(BonjourHubBrowser.urls(from: open, appId: "demo", pairingRequired: false), ["ws://192.168.1.10:9527/ws"])
        XCTAssertEqual(BonjourHubBrowser.urls(from: open, appId: "other", pairingRequired: false), [])
    }

    func testWirelessHelloCarriesBothCapabilitiesAndOnlyTheWirelessCredential() throws {
        let hello = HelloHeader(peerId: "peer", deviceId: "phone", packageName: "example", appName: "App",
                                processName: "App", pid: 1, platform: "ios", model: "phone", manufacturer: "Apple",
                                osVersion: "17", transport: "lan", sdkVersion: "test", caps: ["reliable_failover"],
                                pairingToken: String(repeating: "0", count: 64))
        let data = try JSONEncoder().encode(hello)
        let wire = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(wire["caps"] as? [String], ["reliable_failover", "usb_pairing_v1"])
        XCTAssertEqual(wire["pairing_token"] as? String, hello.pairingToken)
        XCTAssertNil(wire["pairing_public_key"])
    }

    func testPairingStoreRejectsMalformedCredentialsAndPlaintext() {
        let store = PairingStore(appId: "test", peerId: "ios:1", ephemeral: true)
        let pin = String(repeating: "a", count: 64), token = String(repeating: "1", count: 64)
        for (digest, secret, url) in [
            ("bad", token, "wss://host/ws"), (pin, "", "wss://host/ws"),
            (pin, token, "ws://host/ws"), (pin, token, "wss://user:pass@host/ws")
        ] {
            XCTAssertFalse(store.save(HubPairing(hubId: "a", tlsSHA256: digest, token: secret, urls: [url])))
        }
        XCTAssertTrue(store.all().isEmpty)
    }

    func testKeychainKeepsPairingsAcrossInstancesAndIsolatesProductsAndPeers() throws {
        let product = UUID().uuidString, peer = UUID().uuidString
        let pairing = HubPairing(hubId: "hub-a", tlsSHA256: String(repeating: "a", count: 64),
                                 token: String(repeating: "2", count: 64), urls: ["wss://192.168.1.9:9500/ws"])
        func open(_ appId: String, _ peerId: String) -> PairingStore {
            PairingStore(appId: appId, peerId: peerId, ephemeral: false)
        }
        let first = open(product, peer)
        defer { _ = first.forget(pairing.hubId) }
        XCTAssertTrue(first.save(pairing))
        XCTAssertEqual(open(product, peer).all(), [pairing])
        XCTAssertTrue(open(product + ".other", peer).all().isEmpty)
        XCTAssertTrue(open(product, peer + ".other").all().isEmpty)
        XCTAssertTrue(open(product, peer).forget(pairing.hubId))
        XCTAssertTrue(first.all().isEmpty)
    }

    func testIndependentClientsReusePeerIdentityAcrossLaunches() {
        let app = UUID().uuidString
        let defaults = UserDefaults(suiteName: app)!
        defer { defaults.removePersistentDomain(forName: app) }
        var first: ClientPeerLease? = ClientPeerLease(appId: app, defaults: defaults)
        let id = first!.peerId
        let sibling = ClientPeerLease(appId: app, defaults: defaults)
        XCTAssertNotEqual(id, sibling.peerId)
        first = nil
        XCTAssertEqual(ClientPeerLease(appId: app, defaults: defaults).peerId, id)
        withExtendedLifetime(sibling) {}
    }

    #if os(macOS)
    func testPinnedTLSAcceptsOnlyThePairedCertificate() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let server = Process()
        server.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        server.currentDirectoryURL = dir
        // Only the WebSocket upgrade runs here. The SDK must verify the pin before it can write HELLO.
        server.arguments = ["-u", "-c", """
            import base64, hashlib, socket, ssl, subprocess
            subprocess.run(['/usr/bin/openssl', 'req', '-new', '-x509', '-newkey', 'rsa:2048',
                '-nodes', '-keyout', 'key', '-out', 'cert', '-days', '1', '-subj', '/CN=localhost'],
                check=True, stderr=subprocess.DEVNULL)
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain('cert', 'key')
            srv = socket.socket()
            srv.bind(('127.0.0.1', 0))
            srv.listen()
            print(srv.getsockname()[1], hashlib.sha256(ssl.PEM_cert_to_DER_cert(open('cert').read())).hexdigest())
            while True:
                raw, _ = srv.accept()
                try:
                    with ctx.wrap_socket(raw, server_side=True) as link:
                        link.settimeout(2)
                        headers = link.makefile('rb')
                        key = None
                        for line in headers:
                            if line == b'\\r\\n': break
                            if line.lower().startswith(b'sec-websocket-key:'):
                                key = line.partition(b':')[2].strip()
                        if key:
                            accept = base64.b64encode(hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
                            link.sendall(b'HTTP/1.1 101 Switching Protocols\\r\\nUpgrade: websocket\\r\\nConnection: Upgrade\\r\\nSec-WebSocket-Accept: ' + accept + b'\\r\\n\\r\\n')
                            link.recv(128)
                except (OSError, ValueError): pass
            """]
        let ready = Pipe()
        server.standardOutput = ready
        try server.run()
        defer { if server.isRunning { server.terminate(); server.waitUntilExit() } }
        var data = Data()
        while !data.contains(10) {
            let next = ready.fileHandleForReading.availableData
            if next.isEmpty { break }
            data.append(next)
        }
        let fields = String(decoding: data, as: UTF8.self).split(whereSeparator: { $0.isWhitespace })
        XCTAssertEqual(fields.count, 2)
        guard fields.count == 2 else { return }
        let url = try XCTUnwrap(URL(string: "wss://127.0.0.1:\(fields[0])/ws"))
        let wrong = await PinnedWebSocket.open(url: url, pin: String(repeating: "0", count: 64), timeoutMs: 3000)
        XCTAssertNil(wrong)
        let paired = await PinnedWebSocket.open(url: url, pin: String(fields[1]), timeoutMs: 3000)
        let transport = try XCTUnwrap(paired)
        transport.1.invalidateAndCancel()
    }
    #endif
}
