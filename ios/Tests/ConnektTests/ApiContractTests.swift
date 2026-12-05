import XCTest
@testable import Connekt

final class ApiContractTests: XCTestCase {
    private struct DemoPayload: Codable, Equatable {
        let ok: Bool
        let count: Int
    }

    func testValueTypesAndPriorities() throws {
        XCTAssertEqual(Target.pc, "pc")
        XCTAssertEqual(Target.all, "*")
        XCTAssertEqual(TransportKind.adb.priority, 100)
        XCTAssertEqual(TransportKind.usbmux.priority, 100)
        XCTAssertEqual(TransportKind.lan.priority, 50)
        XCTAssertEqual(TransportKind.relay.priority, 10)
        XCTAssertEqual(TransportKind("ble").priority, 25)

        let encoded = try Payload.json(DemoPayload(ok: true, count: 7))
        let decoded = try encoded.json(DemoPayload.self)
        XCTAssertEqual(decoded, DemoPayload(ok: true, count: 7))
        XCTAssertTrue(Payload.empty.isEmpty)
    }

    func testPreStartListenerRegistrationAndLifecycle() async {
        let ch = Connekt.channel("chat")
        let sub1 = ch.onMessage { _ in }
        let sub2 = ch.onRequest { _ in .of("ok") }
        let sub3 = ch.onStream { _ in }
        let sub4 = Connekt.onAnyMessage { _ in }
        let sub5 = Connekt.onStateChanged { _ in }
        let sub6 = Connekt.onPeersChanged { _ in }

        XCTAssertFalse(Connekt.isConnected)
        XCTAssertFalse(ch.post("hello"))
        XCTAssertFalse(ch.post("hello", to: ["p1", "p2"]))

        Connekt.start { cfg in
            XCTAssertTrue(cfg.enableUsb)
            XCTAssertFalse(cfg.enableLan)
            XCTAssertEqual(cfg.usbPortRange, 19530...19539)
            cfg.appName = "DemoIOS"
        }
        XCTAssertEqual(Connekt.state, .connecting)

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

        Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
        XCTAssertEqual(Connekt.transports.cachedLanUrls(), ["ws://192.168.1.10:9527/ws"])
        Connekt.transports.clearLanCache()
        XCTAssertEqual(Connekt.transports.cachedLanUrls(), [])

        Connekt.stop()
        XCTAssertEqual(Connekt.state, .disconnected)

        sub1.cancel()
        sub2.cancel()
        sub3.cancel()
        sub4.cancel()
        sub5.cancel()
        sub6.cancel()
    }
}
