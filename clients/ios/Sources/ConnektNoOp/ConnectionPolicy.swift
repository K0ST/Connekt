import Foundation

/// Physical or network transport path.
public enum Transport: String, Equatable, Hashable, Sendable, Codable {
    case usb
    case lan
}

/// Explicit LAN endpoint configuration.
public struct LanConfig: Equatable, Sendable {
    public var url: String?

    public init(url: String? = nil) {
        self.url = url
    }
}

/// Policy controlling whether LAN connections require pairing.
public enum PairingMode: String, Equatable, Sendable, Codable {
    case required
    case optional
}

/// Pairing bootstrap mechanism used to establish encrypted LAN trust.
public enum PairingMethod: String, Equatable, Hashable, Sendable, Codable {
    case usb
    case code
    case approval
}

/// Unified LAN pairing policy and bootstrap methods.
public struct PairingConfig: Equatable, Sendable {
    public var mode: PairingMode
    public var methods: [PairingMethod]?

    public init(mode: PairingMode = .required, methods: [PairingMethod]? = nil) {
        self.mode = mode
        self.methods = methods
    }
}

/// A LAN Hub discovered on the local network for wireless pairing.
public struct DiscoveredHubInfo: Equatable, Sendable {
    public let hubId: String
    public let name: String
    public let urls: [String]
    public let pairingMethods: Set<PairingMethod>
    public let alreadyPaired: Bool

    public init(
        hubId: String,
        name: String,
        urls: [String],
        pairingMethods: Set<PairingMethod>,
        alreadyPaired: Bool = false
    ) {
        self.hubId = hubId
        self.name = name
        self.urls = urls
        self.pairingMethods = pairingMethods
        self.alreadyPaired = alreadyPaired
    }

    public var supportsCode: Bool { pairingMethods.contains(.code) }
    public var supportsApproval: Bool { pairingMethods.contains(.approval) }
}

/// Result returned when wireless pairing succeeds and credentials are persisted.
public struct PairedHub: Equatable, Sendable {
    public let hubId: String
    public let urls: [String]
    public let method: PairingMethod

    public init(hubId: String, urls: [String], method: PairingMethod) {
        self.hubId = hubId
        self.urls = urls
        self.method = method
    }
}

/// Live health and directional performance metrics for one active transport path.
public struct PathInfo: Equatable, Sendable {
    public let transport: String
    public let group: String
    public let healthy: Bool
    public let rttMs: Int?
    public let jitterMs: Int?
    public let txBytesPerSec: UInt64
    public let rxBytesPerSec: UInt64
    public let queuedBytes: UInt64

    public init(
        transport: String,
        group: String,
        healthy: Bool,
        rttMs: Int? = nil,
        jitterMs: Int? = nil,
        txBytesPerSec: UInt64 = 0,
        rxBytesPerSec: UInt64 = 0,
        queuedBytes: UInt64 = 0
    ) {
        self.transport = transport
        self.group = group
        self.healthy = healthy
        self.rttMs = rttMs
        self.jitterMs = jitterMs
        self.txBytesPerSec = txBytesPerSec
        self.rxBytesPerSec = rxBytesPerSec
        self.queuedBytes = queuedBytes
    }
}

/// A point-in-time view. Transport names identify live links. Blocked entries
/// identify policy choices ("usb" or "lan") and contain no addresses.
public struct ConnectionInfo: Equatable, Sendable {
    public let status: String
    public let active: String?
    public let standby: [String]
    public let blocked: [String]
    public let reason: String
    public let paths: [PathInfo]

    public init(
        status: String,
        active: String?,
        standby: [String],
        blocked: [String],
        reason: String,
        paths: [PathInfo] = []
    ) {
        self.status = status
        self.active = active
        self.standby = standby
        self.blocked = blocked
        self.reason = reason
        self.paths = paths
    }
}
