import XCTest
import ConnektNoOp

final class NoOpContractTests: XCTestCase {
    func testNoOpMirrorsFullPublicApi() async {
        Connekt.start { cfg in
            cfg.enableLan = true
        }
        XCTAssertEqual(Connekt.peerId, "noop")
        XCTAssertFalse(Connekt.isConnected)
        XCTAssertEqual(Connekt.state, .disconnected)
        XCTAssertTrue(Connekt.peers.isEmpty)

        let ch = Connekt.channel("chat")
        XCTAssertFalse(ch.post("hi"))
        XCTAssertFalse(ch.post("hi", to: [Target.all]))

        let sub1 = ch.onMessage { _ in }
        let sub2 = ch.onRequest { _ in .empty }
        let sub3 = ch.onStream { _ in }
        let sub4 = Connekt.onStateChanged { _ in }
        let sub5 = Connekt.onPeersChanged { _ in }
        let sub6 = Connekt.onAnyMessage { _ in }

        do {
            try await ch.send("hi")
            XCTFail("Expected peerOffline from ConnektNoOp")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        do {
            _ = try await ch.request("ping")
            XCTFail("Expected peerOffline from ConnektNoOp")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        do {
            _ = try await ch.openStream()
            XCTFail("Expected peerOffline from ConnektNoOp")
        } catch let err as ConnektError {
            XCTAssertEqual(err.code, .peerOffline)
        } catch {
            XCTFail("Unexpected error: \(error)")
        }

        Connekt.transports.connectLan("ws://127.0.0.1:9527/ws")
        XCTAssertTrue(Connekt.transports.cachedLanUrls().isEmpty)
        Connekt.transports.disconnectLan()
        Connekt.transports.clearLanCache()

        sub1.cancel()
        sub2.cancel()
        sub3.cancel()
        sub4.cancel()
        sub5.cancel()
        sub6.cancel()
        Connekt.stop()
    }
}
