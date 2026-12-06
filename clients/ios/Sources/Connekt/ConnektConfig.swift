import Foundation

/// Policy controlling automatic USB-to-Wi-Fi failover when `ConnektConfig.enableLan` is true.
public enum LanAutoSwitch: Sendable, Equatable {
    /// Keep LAN WebSocket warm alongside USB for zero-drop failover.
    case hotStandby
    /// Connect LAN only after USB disconnects.
    case onUsbDisconnect
    /// Never auto-switch; connect LAN only via `Connekt.transports.connectLan(_:)`.
    case manualOnly
}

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

/// Configuration options for `ConnektClient`.
public struct ConnektConfig: Sendable {
    /// Enable local loopback NWListener (`127.0.0.1:19530..19539`) for PC `usbmuxd` USB tunneling.
    public var enableUsb: Bool = true
    /// Loopback port range scanned by PC `UsbmuxTransport` (supports multi-app coexistence).
    public var usbPortRange: ClosedRange<UInt16> = 19530...19539
    /// Enable LAN WebSocket transport (off by default to avoid unsolicited Local Network permission prompt).
    public var enableLan: Bool = false
    /// Policy controlling automatic USB-to-Wi-Fi failover when `enableLan` is true.
    public var lanAutoSwitch: LanAutoSwitch = .hotStandby
    /// Optional explicit LAN/Relay WebSocket URL (e.g. `"ws://192.168.1.10:9527/ws"`).
    public var lanServerUrl: String? = nil
    /// Enable Bonjour (`_connekt._tcp`) auto-discovery when `enableLan` is true and `lanServerUrl` is nil.
    public var enableLanDiscovery: Bool = true
    /// Persist last known PC LAN URLs in `UserDefaults` for fast cold-start reconnect.
    public var rememberLastLanUrl: Bool = true
    /// Optional custom display name reported in HELLO (defaults to bundle display name).
    public var appName: String? = nil
    /// Max reconnect backoff in milliseconds.
    public var maxReconnectDelayMs: Int = 5_000
    /// Handshake timeout in milliseconds.
    public var handshakeTimeoutMs: Int = 5_000
    /// Default request timeout in milliseconds.
    public var defaultRequestTimeoutMs: Int = 5_000
    /// Socket read timeout in milliseconds to detect half-open connections.
    public var readTimeoutMs: Int = 35_000
    /// Grace window (ms) keeping active streams/RPCs alive after last physical link closes while reconnecting.
    public var sessionResumeTimeoutMs: Int = 10_000
    /// Maximum unacknowledged bytes retained in the outbound failover replay ring buffer (default 4 MiB).
    public var replayMaxBytes: Int = 4 * 1024 * 1024
    /// Half-open link stall threshold (ms) without ACK progress when a standby backup link is connected.
    public var ackStallTimeoutMs: Int = 800
    /// Pluggable logger for SDK diagnostics.
    public var logger: ConnektLogger = DefaultConnektLogger()

    public init() {}
}
