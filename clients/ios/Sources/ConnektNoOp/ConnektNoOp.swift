import Foundation

/// Release / App Store no-op implementation mirroring the entire public surface of `ConnektClient`
/// with zero networking code, zero background tasks, and zero permission usage.

public enum Target {
    public static let pc: String = "pc"
    public static let all: String = "*"
}

public enum ErrorCode: String, Sendable, Equatable, CaseIterable {
    case peerOffline = "PEER_OFFLINE"
    case timeout = "TIMEOUT"
    case noHandler = "NO_HANDLER"
    case handlerError = "HANDLER_ERROR"
    case invalidRequest = "INVALID_REQUEST"
    case internalError = "INTERNAL_ERROR"
    case streamRejected = "STREAM_REJECTED"
    case streamCancelled = "STREAM_CANCELLED"

    public static func fromWire(_ value: String?) -> ErrorCode {
        guard let value, let code = ErrorCode(rawValue: value) else {
            return .internalError
        }
        return code
    }
}

public struct ConnektError: Error, LocalizedError, Equatable, Sendable {
    public let code: ErrorCode
    public let message: String

    public init(_ code: ErrorCode, _ message: String) {
        self.code = code
        self.message = message
    }

    public var errorDescription: String? {
        "[\(code.rawValue)] \(message)"
    }
}

public struct Payload: Equatable, Sendable {
    public let bytes: Data

    public init(_ bytes: Data) {
        self.bytes = bytes
    }

    public var text: String { String(decoding: bytes, as: UTF8.self) }
    public var size: Int { bytes.count }
    public var isEmpty: Bool { bytes.isEmpty }

    public func json<T: Decodable>(_ type: T.Type = T.self, decoder: JSONDecoder = JSONDecoder()) throws -> T {
        try decoder.decode(type, from: bytes)
    }

    public static let empty = Payload(Data())
    public static func of(_ text: String) -> Payload { Payload(Data(text.utf8)) }
    public static func of(_ data: Data) -> Payload { Payload(data) }
    public static func json<T: Encodable>(_ value: T, encoder: JSONEncoder = JSONEncoder()) throws -> Payload {
        Payload(try encoder.encode(value))
    }
}

public final class Subscription: Sendable {
    public init(_ onCancel: @escaping @Sendable () -> Void = {}) {
        _ = onCancel
    }

    public func cancel() {}
}

public struct TransportKind: Hashable, Sendable, CustomStringConvertible {
    public let wireName: String

    public init(_ wireName: String) {
        self.wireName = wireName
    }

    public var priority: Int {
        switch wireName {
        case "adb", "usbmux":
            return 100
        case "lan":
            return 50
        case "relay":
            return 10
        default:
            return 25
        }
    }

    public var description: String { wireName }

    public static let adb = TransportKind("adb")
    public static let usbmux = TransportKind("usbmux")
    public static let lan = TransportKind("lan")
    public static let relay = TransportKind("relay")
}

public enum ConnectionState: Equatable, Sendable {
    case disconnected
    case connecting
    case connected(activeTransport: TransportKind, allTransports: [TransportKind])
}

public struct PeerInfo: Equatable, Sendable {
    public let peerId: String
    public let deviceId: String
    public let serial: String?
    public let packageName: String
    public let appName: String
    public let processName: String
    public let pid: Int
    public let platform: String
    public let model: String
    public let manufacturer: String
    public let osVersion: String
    public let sdkVersion: String
    public let transports: [TransportKind]
    public let activeTransport: TransportKind
    public let connectedAtMs: Int64

    public init(
        peerId: String,
        deviceId: String,
        serial: String?,
        packageName: String,
        appName: String,
        processName: String,
        pid: Int,
        platform: String,
        model: String,
        manufacturer: String,
        osVersion: String,
        sdkVersion: String,
        transports: [TransportKind],
        activeTransport: TransportKind,
        connectedAtMs: Int64
    ) {
        self.peerId = peerId
        self.deviceId = deviceId
        self.serial = serial
        self.packageName = packageName
        self.appName = appName
        self.processName = processName
        self.pid = pid
        self.platform = platform
        self.model = model
        self.manufacturer = manufacturer
        self.osVersion = osVersion
        self.sdkVersion = sdkVersion
        self.transports = transports
        self.activeTransport = activeTransport
        self.connectedAtMs = connectedAtMs
    }
}

public struct IncomingMessage: Sendable {
    public let src: String
    public let dst: String
    public let channel: String
    public let payload: Payload

    public init(src: String, dst: String, channel: String, payload: Payload) {
        self.src = src
        self.dst = dst
        self.channel = channel
        self.payload = payload
    }

    public var bytes: Data { payload.bytes }
    public var text: String { payload.text }
}

public struct IncomingRequest: Sendable {
    public let reqId: UInt32
    public let src: String
    public let channel: String
    public let payload: Payload

    public init(reqId: UInt32, src: String, channel: String, payload: Payload) {
        self.reqId = reqId
        self.src = src
        self.channel = channel
        self.payload = payload
    }

    public var bytes: Data { payload.bytes }
    public var text: String { payload.text }
}

public enum LanAutoSwitch: Sendable, Equatable {
    case hotStandby
    case onUsbDisconnect
    case manualOnly
}

public protocol ConnektLogger: Sendable {
    func debug(_ message: String)
    func info(_ message: String)
    func warn(_ message: String)
    func error(_ message: String, error: Error?)
}

public struct DefaultConnektLogger: ConnektLogger {
    public init() {}
    public func debug(_ message: String) {}
    public func info(_ message: String) {}
    public func warn(_ message: String) {}
    public func error(_ message: String, error: Error?) {}
}

private let appIdWhitespace = CharacterSet.whitespacesAndNewlines.subtracting(CharacterSet(charactersIn: "\u{200B}"))

public struct ConnektConfig: Sendable {
    /// Optional product identifier. Leave unset for the shared default Hub.
    public var appId: String? {
        didSet {
            let trimmed = appId?.trimmingCharacters(in: appIdWhitespace) ?? ""
            appId = trimmed.isEmpty ? nil : trimmed
        }
    }
    private var explicitUsbPorts: ClosedRange<UInt16>?

    public var enableUsb: Bool = true
    public var usbPortRange: ClosedRange<UInt16> {
        get {
            if let explicitUsbPorts { return explicitUsbPorts }
            guard let appId else { return 19530...19539 }
            // FNV-1a over UTF-8, matching the Hub. The first port is reserved for ADB.
            let hash = appId.utf8.reduce(UInt32(2_166_136_261)) { ($0 ^ UInt32($1)) &* 16_777_619 }
            let base = UInt16(20_000 + (hash % 4_000) * 11)
            return (base + 1)...(base + 10)
        }
        set { explicitUsbPorts = newValue }
    }
    public var enableLan: Bool = false
    public var lanAutoSwitch: LanAutoSwitch = .hotStandby
    public var lanServerUrl: String? = nil
    public var enableLanDiscovery: Bool = true
    public var rememberLastLanUrl: Bool = true
    public var appName: String? = nil
    public var maxReconnectDelayMs: Int = 5_000
    public var handshakeTimeoutMs: Int = 5_000
    public var defaultRequestTimeoutMs: Int = 5_000
    public var readTimeoutMs: Int = 35_000
    public var sessionResumeTimeoutMs: Int = 10_000
    public var replayMaxBytes: Int = 4 * 1024 * 1024
    public var ackStallTimeoutMs: Int = 800
    public var logger: ConnektLogger = DefaultConnektLogger()

    public init() {}
}

public let defaultStreamChunkSize: Int = 64 * 1024

public final class OutboundStream: Sendable {
    public let streamId: UInt32 = 0
    public let channel: String
    public let isClosed: Bool = true

    internal init(channel: String) {
        self.channel = channel
    }

    public func write(_ data: Data) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func write(_ text: String) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func write(_ payload: Payload) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }

    @discardableResult public func tryWrite(_ data: Data) -> Bool { false }
    @discardableResult public func tryWrite(_ text: String) -> Bool { false }
    @discardableResult public func tryWrite(_ payload: Payload) -> Bool { false }

    @discardableResult
    public func writeFrom(fileURL: URL, chunkSize: Int = defaultStreamChunkSize) async throws -> Int64 {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }

    public func close() {}
    public func abort(reason: String = "aborted") {}
}

public final class InboundStream: Sendable {
    public let streamId: UInt32 = 0
    public let src: String = ""
    public let channel: String
    public let meta: [String: String] = [:]
    public let isFinished: Bool = true
    public let chunks: AsyncThrowingStream<Payload, Error> = AsyncThrowingStream { $0.finish() }

    internal init(channel: String) {
        self.channel = channel
    }

    @discardableResult
    public func readTo(fileURL: URL) async throws -> Int64 { 0 }
    public func reject(reason: String = "rejected") {}
    public func cancel(reason: String = "cancelled") {}
}

public final class TransportController: Sendable {
    internal init() {}
    public func connectLan(_ serverUrl: String) {}
    public func disconnectLan() {}
    public func cachedLanUrls() -> [String] { [] }
    public func clearLanCache() {}
}

public final class ConnektChannel: Sendable {
    public let name: String

    internal init(name: String) {
        self.name = name
    }

    @discardableResult public func post(_ data: Data) -> Bool { false }
    @discardableResult public func post(_ text: String) -> Bool { false }
    @discardableResult public func post(_ payload: Payload) -> Bool { false }
    @discardableResult public func postTo(_ peerId: String, _ data: Data) -> Bool { false }
    @discardableResult public func postTo(_ peerId: String, _ text: String) -> Bool { false }
    @discardableResult public func postTo(_ peerId: String, _ payload: Payload) -> Bool { false }
    @discardableResult public func postTo(_ peerIds: [String], _ data: Data) -> Bool { false }
    @discardableResult public func postTo(_ peerIds: [String], _ text: String) -> Bool { false }
    @discardableResult public func postTo(_ peerIds: [String], _ payload: Payload) -> Bool { false }

    public func send(_ data: Data) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func send(_ text: String) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func send(_ payload: Payload) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerId: String, _ data: Data) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerId: String, _ text: String) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerId: String, _ payload: Payload) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerIds: [String], _ data: Data) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerIds: [String], _ text: String) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func sendTo(_ peerIds: [String], _ payload: Payload) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func broadcast(_ data: Data) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func broadcast(_ text: String) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func broadcast(_ payload: Payload) async throws {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }

    public func request(_ data: Data = Data(), timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func request(_ text: String, timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func request(_ payload: Payload, timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func requestTo(_ peerId: String, _ data: Data = Data(), timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func requestTo(_ peerId: String, _ text: String, timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func requestTo(_ peerId: String, _ payload: Payload, timeoutMs: Int? = nil) async throws -> Payload {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }

    public func openStream(to: String = Target.pc, meta: [String: String] = [:]) async throws -> OutboundStream {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }
    public func openStream(to targets: [String], meta: [String: String] = [:]) async throws -> OutboundStream {
        throw ConnektError(.peerOffline, "ConnektClientNoOp")
    }

    @discardableResult
    public func onMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        Subscription()
    }
    @discardableResult
    public func onRequest(_ handler: @escaping @Sendable (IncomingRequest) async throws -> Payload) -> Subscription {
        Subscription()
    }
    @discardableResult
    public func onStream(_ handler: @escaping @Sendable (InboundStream) async -> Void) -> Subscription {
        Subscription()
    }
}

public final class ConnektClient: Sendable {
    public let peerId: String = "noop"
    public let isConnected: Bool = false
    public let state: ConnectionState = .disconnected
    public let peers: [PeerInfo] = []
    public let transports: TransportController = TransportController()

    public init(config: ConnektConfig = ConnektConfig()) {
        _ = config
    }

    public var stateStream: AsyncStream<ConnectionState> {
        AsyncStream { cont in
            cont.yield(.disconnected)
            cont.finish()
        }
    }

    public var peersStream: AsyncStream<[PeerInfo]> {
        AsyncStream { cont in
            cont.yield([])
            cont.finish()
        }
    }

    @discardableResult
    public func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        Subscription()
    }
    @discardableResult
    public func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        Subscription()
    }

    public func start() {}
    public func stop() {}

    public func channel(_ name: String) -> ConnektChannel {
        ConnektChannel(name: name)
    }

    @discardableResult
    public func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        Subscription()
    }
}

extension ConnektClient {
    private static let shared = ConnektClient()

    @discardableResult
    public static func start(config: ConnektConfig = ConnektConfig()) -> ConnektClient {
        _ = config
        return shared
    }

    @discardableResult
    public static func start(_ configure: (inout ConnektConfig) -> Void) -> ConnektClient {
        var cfg = ConnektConfig()
        configure(&cfg)
        return shared
    }

    public static func stop() {}

    public static var peerId: String { shared.peerId }
    public static var isConnected: Bool { shared.isConnected }
    public static var state: ConnectionState { shared.state }
    public static var peers: [PeerInfo] { shared.peers }
    public static var transports: TransportController { shared.transports }
    public static var stateStream: AsyncStream<ConnectionState> { shared.stateStream }
    public static var peersStream: AsyncStream<[PeerInfo]> { shared.peersStream }

    @discardableResult
    public static func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        shared.onStateChanged(listener)
    }
    @discardableResult
    public static func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        shared.onPeersChanged(listener)
    }

    public static func channel(_ name: String) -> ConnektChannel {
        shared.channel(name)
    }

    @discardableResult
    public static func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        shared.onAnyMessage(listener)
    }
}
