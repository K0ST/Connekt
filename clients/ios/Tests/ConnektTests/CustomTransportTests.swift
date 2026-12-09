import Foundation
import XCTest
@testable import ConnektClient

final class CustomTransportTests: XCTestCase {
    /// A hub at the other end of an application-owned packet connection.
    private final class EchoConnection: ConnektFrameConnection, @unchecked Sendable {
        private let lock = NSLock()
        private var receive: (@Sendable (Data) -> Void)?
        private var onClose: (@Sendable () -> Void)?
        private(set) var started = false
        func start(onFrame: @escaping @Sendable (Data) -> Void, onClose: @escaping @Sendable () -> Void) {
            lock.withLock { receive = onFrame; self.onClose = onClose; started = true }
        }
        func write(_ data: Data, completion: @escaping @Sendable (Result<Void, Error>) -> Void) {
            let callback = lock.withLock { receive }
            do {
                guard let callback else { throw ConnektError(.peerOffline, "Disconnected") }
                let frame = try Frame.decode(data)
                switch frame.type {
                case .hello:
                    let hello = try frame.parseHeader(HelloHeader.self)
                    let ack = HelloAckHeader(appId: hello.appId, hubId: "fixture", hubVersion: "1",
                                             acceptedPeerId: hello.peerId, heartbeatIntervalMs: 60_000)
                    callback(try Frame.withJsonHeader(type: .helloAck, headerObj: ack).encode())
                case .req:
                    callback(try Frame(type: .resp, reqId: frame.reqId, payload: frame.payload).encode())
                default: break
                }
                completion(.success(()))
            } catch { completion(.failure(error)) }
        }
        func close() {
            let callback = lock.withLock {
                let action = onClose
                receive = nil; onClose = nil
                return action
            }
            callback?()
        }
    }

    func testDriverProvidesNormalRequestAndExplicitGroupAndCloses() async throws {
        var config = ConnektConfig()
        config.advanced.usbPortRange = 0...0
        config.advanced.rememberLastLanUrl = false
        config.advanced.enableLanDiscovery = false
        config.pairing = PairingConfig(mode: .optional)
        let client = ConnektClient(config: config, ephemeralIdentity: true)
        client.start()
        defer { client.stop() }
        let connection = EchoConnection()
        let registration = try client.attachTransport(connection, name: "loop.radio", physicalGroup: "radio-A")
        XCTAssertTrue(client.isConnected)
        XCTAssertEqual(client.connection.paths.first?.group, "radio-A")
        let response = try await client.channel("test").request(Data([17]), timeoutMs: 1000)
        XCTAssertEqual(response.bytes, Data([17]))
        registration.cancel()
        registration.cancel()
        XCTAssertFalse(client.isConnected)
    }

    func testReservedNamesAndPoliciesRefuseDriverBeforeStartingIt() {
        var base = ConnektConfig()
        base.advanced.usbPortRange = 0...0
        base.advanced.enableLanDiscovery = false
        for (optional, explicit, name, group) in [(false, false, "radio", "radio"), (true, true, "radio", "radio"),
                                                   (true, false, "usbmux", "radio"), (true, false, "radio", "usb")] {
            var cfg = base
            if optional { cfg.pairing = PairingConfig(mode: .optional) }
            if explicit { cfg.transports = [.lan] }
            let client = ConnektClient(config: cfg, ephemeralIdentity: true)
            client.start()
            let connection = EchoConnection()
            XCTAssertThrowsError(try client.attachTransport(connection, name: name, physicalGroup: group)) { error in
                guard let err = error as? ConnektError else {
                    XCTFail("Expected ConnektError, got \(error)")
                    return
                }
                XCTAssertEqual(err.code, .invalidRequest)
                if !optional || explicit {
                    XCTAssertTrue(err.message.contains("PairingConfig(mode: .optional)"), err.message)
                    XCTAssertTrue(err.message.contains("config.transports == nil"), err.message)
                }
            }
            XCTAssertFalse(connection.started)
            client.stop()
        }
    }
}
