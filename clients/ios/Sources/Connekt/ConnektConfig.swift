import Foundation

// Foundation includes zero-width space in this set. Rust's Unicode trim preserves it.
private let appIdWhitespace = CharacterSet.whitespacesAndNewlines.subtracting(CharacterSet(charactersIn: "\u{200B}"))

/// Pluggable logger protocol for Connekt SDK diagnostics.
public protocol ConnektLogger: Sendable {
    func debug(_ message: String)
    func info(_ message: String)
    func warn(_ message: String)
    func error(_ message: String, error: Error?)
}

/// Default lightweight stdout logger.
public struct DefaultConnektLogger: ConnektLogger {
    public init() {}

    public func debug(_ message: String) {}
    public func info(_ message: String) {
        print("[Connekt][INFO] \(message)")
    }
    public func warn(_ message: String) {
        print("[Connekt][WARN] \(message)")
    }
    public func error(_ message: String, error: Error?) {
        if let error {
            print("[Connekt][ERROR] \(message): \(error)")
        } else {
            print("[Connekt][ERROR] \(message)")
        }
    }
}

/// Low-level transport, discovery, reliability, and diagnostic overrides.
public struct AdvancedConfig: Sendable {
    /// Optional explicit USB loopback TCP port range. Derived from `appId` (or `19530...19539`) when nil.
    public var usbPortRange: ClosedRange<UInt16>? = nil
    /// Enable Bonjour (`_connekt._tcp`) auto-discovery when `lan.url` is nil.
    public var enableLanDiscovery: Bool = true
    /// Persist last known PC LAN URLs in `UserDefaults` for fast cold-start reconnect.
    public var rememberLastLanUrl: Bool = true
    /// Max reconnect backoff in milliseconds.
    public var maxReconnectDelayMs: Int = 5_000
    /// Handshake timeout in milliseconds.
    public var handshakeTimeoutMs: Int = 5_000
    /// Socket read timeout in milliseconds to detect half-open connections.
    public var readTimeoutMs: Int = 35_000
    /// Grace window (ms) keeping active streams/RPCs alive after last physical link closes while reconnecting.
    public var sessionResumeTimeoutMs: Int = 10_000
    /// Maximum unacknowledged bytes retained in the outbound failover replay ring buffer (default 4 MiB).
    public var replayMaxBytes: Int = 4 * 1024 * 1024
    /// Half-open link stall threshold (ms) without ACK progress when a standby backup link is connected.
    public var ackStallTimeoutMs: Int = 800
    /// Optional outbound file transfer rate cap in bytes/sec (`0` = unlimited).
    public var maxTransferBytesPerSec: Int64 = 0
    /// Maximum in-memory reorder buffer bytes for multipath sequential streams (default 8 MiB).
    public var maxReorderBufferBytes: Int = 8 * 1024 * 1024
    /// Pluggable logger for SDK diagnostics.
    public var logger: ConnektLogger = DefaultConnektLogger()

    public init() {}
}

/// Configuration options for `ConnektClient`.
public struct ConnektConfig: Sendable {
    /// Optional product identifier. Leave unset for the shared default Hub.
    public var appId: String? {
        didSet {
            let trimmed = appId?.trimmingCharacters(in: appIdWhitespace) ?? ""
            appId = trimmed.isEmpty ? nil : trimmed
        }
    }
    /// Optional custom display name reported in HELLO (defaults to bundle display name).
    public var appName: String? = nil
    /// Ordered transport paths (`.usb`, `.lan`). Nil allows both with USB preferred and hot-standby failover.
    public var transports: [Transport]? = nil
    /// Optional explicit LAN endpoint configuration.
    public var lan: LanConfig? = nil
    /// Optional LAN pairing policy and bootstrap methods. Defaults to `.required`.
    public var pairing: PairingConfig? = nil
    /// Default RPC request timeout in milliseconds.
    public var requestTimeoutMs: Int = 5_000
    /// Low-level transport, reliability, and diagnostic overrides.
    public var advanced: AdvancedConfig = AdvancedConfig()

    public init() {}

    internal var allowUsb: Bool {
        transports?.contains(.usb) ?? true
    }

    internal var allowLan: Bool {
        transports?.contains(.lan) ?? true
    }

    internal var effectivePairing: PairingConfig {
        pairing ?? PairingConfig()
    }

    internal var pairingRequired: Bool {
        allowLan && effectivePairing.mode == .required
    }

    internal var pairingMethods: [PairingMethod] {
        guard allowLan else { return [] }
        return effectivePairing.methods ?? (allowUsb ? [.usb, .code, .approval] : [.code, .approval])
    }

    internal var effectiveUsbPortRange: ClosedRange<UInt16> {
        if let explicit = advanced.usbPortRange { return explicit }
        guard let appId else { return 19530...19539 }
        // FNV-1a over UTF-8, matching the Hub. The first port is reserved for ADB.
        let hash = appId.utf8.reduce(UInt32(2_166_136_261)) { ($0 ^ UInt32($1)) &* 16_777_619 }
        let base = UInt16(20_000 + (hash % 4_000) * 11)
        return (base + 1)...(base + 10)
    }

    internal var explicitLanUrl: String? {
        let trimmed = lan?.url?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? nil : trimmed
    }

    internal var wireConnectionPolicy: ConnectionPolicy? {
        guard let transports, !transports.isEmpty, Set(transports).count == transports.count else { return nil }
        let names = transports.map(\.rawValue)
        return try? ConnectionPolicy(allow: names, prefer: names.count > 1 ? names : [])
    }

    internal var validationError: String? {
        if let transports {
            if transports.isEmpty || Set(transports).count != transports.count {
                return "transports must list unique paths (usb or lan)"
            }
        }
        if requestTimeoutMs <= 0 {
            return "requestTimeoutMs must be positive"
        }
        if advanced.maxTransferBytesPerSec < 0 {
            return "advanced.maxTransferBytesPerSec must be non-negative"
        }
        if !allowLan {
            if pairing != nil { return "pairing requires lan in transports" }
            if explicitLanUrl != nil { return "lan.url requires lan in transports" }
        }
        if let methods = pairing?.methods {
            if Set(methods).count != methods.count {
                return "pairing.methods must not contain duplicates"
            }
            for method in methods {
                switch method {
                case .usb:
                    if !allowUsb { return "pairing.methods entry usb requires usb in transports" }
                case .code, .approval:
                    break
                }
            }
        }
        if let urlStr = explicitLanUrl, pairingRequired,
           let parsed = URL(string: urlStr), parsed.scheme?.lowercased() == "ws" {
            let host = (parsed.host ?? "").lowercased()
            let loopback = host == "127.0.0.1" || host == "localhost" || host == "::1" || host == "[::1]"
            if !loopback {
                return "Non-loopback plaintext ws:// requires pairing.mode = .optional"
            }
        }
        return nil
    }
}

// Compare bytes as the Hub does: Swift String equality would also equate
// canonically equivalent Unicode sequences that select different USB ports.
internal func appIdsMatch(_ local: String?, _ remote: String?) -> Bool {
    let left = local?.trimmingCharacters(in: appIdWhitespace) ?? ""
    let right = remote?.trimmingCharacters(in: appIdWhitespace) ?? ""
    return left.utf8.elementsEqual(right.utf8)
}
