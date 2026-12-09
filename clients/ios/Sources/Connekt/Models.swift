import Foundation

/// Underlying physical/network transport kind with built-in priority (`adb/usbmux > aoa > lan > custom > relay`).
public struct TransportKind: Hashable, Sendable, CustomStringConvertible {
    public let wireName: String

    public init(_ wireName: String) {
        self.wireName = wireName
    }

    public var priority: Int {
        switch wireName {
        case "adb", "usbmux":
            return 100
        case "aoa":
            return 90
        case "lan":
            return 50
        case "relay":
            return 10
        default:
            return 25
        }
    }

    public var description: String {
        wireName
    }

    public static let adb = TransportKind("adb")
    /// Android accessory connection reported in another peer's metadata.
    public static let aoa = TransportKind("aoa")
    public static let usbmux = TransportKind("usbmux")
    public static let lan = TransportKind("lan")
    public static let relay = TransportKind("relay")
}

/// Real-time connection state of `ConnektClient`.
public enum ConnectionState: Equatable, Sendable {
    case disconnected
    case connecting
    case connected(activeTransport: TransportKind, allTransports: [TransportKind])
}

/// Public snapshot of an online peer connected to PC Hub.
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

/// Unidirectional data message delivered to this app.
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

/// Incoming request addressed to this app, expecting a `Payload` response.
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
