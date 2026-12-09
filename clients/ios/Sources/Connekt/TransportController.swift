import Foundation

/// Isolated runtime controller for managing underlying transport links without cluttering
/// application messaging APIs.
public final class TransportController: @unchecked Sendable {
    private let connectLanFn: @Sendable (String) -> Void
    private let disconnectLanFn: @Sendable () -> Void
    private let cachedLanUrlsFn: @Sendable () -> [String]
    private let clearLanCacheFn: @Sendable () -> Void
    private let pairedHubIdsFn: @Sendable () -> [String]
    private let forgetHubFn: @Sendable (String) -> Bool

    internal init(
        connectLanFn: @escaping @Sendable (String) -> Void = { _ in },
        disconnectLanFn: @escaping @Sendable () -> Void = {},
        cachedLanUrlsFn: @escaping @Sendable () -> [String] = { [] },
        clearLanCacheFn: @escaping @Sendable () -> Void = {},
        pairedHubIdsFn: @escaping @Sendable () -> [String] = { [] },
        forgetHubFn: @escaping @Sendable (String) -> Bool = { _ in false }
    ) {
        self.connectLanFn = connectLanFn
        self.disconnectLanFn = disconnectLanFn
        self.cachedLanUrlsFn = cachedLanUrlsFn
        self.clearLanCacheFn = clearLanCacheFn
        self.pairedHubIdsFn = pairedHubIdsFn
        self.forgetHubFn = forgetHubFn
    }

    /// Connects (or switches) the LAN/Relay WebSocket transport using `serverUrl` and caches it.
    public func connectLan(_ serverUrl: String) {
        connectLanFn(serverUrl.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Disconnects the LAN path and stops its reconnect attempts.
    public func disconnectLan() {
        disconnectLanFn()
    }

    /// Returns ordered cached PC LAN WebSocket URLs learned from USB handshakes, QR scans, or Bonjour.
    public func cachedLanUrls() -> [String] {
        cachedLanUrlsFn()
    }

    /// Stable identities of Hubs paired with this client (via USB or wireless pairing).
    public func pairedHubIds() -> [String] { pairedHubIdsFn() }

    /// Deletes the saved pairing and disconnects its wireless links. USB remains available.
    @discardableResult
    public func forgetHub(_ hubId: String) -> Bool { forgetHubFn(hubId) }

    /// Clears all cached PC LAN WebSocket URLs.
    public func clearLanCache() {
        clearLanCacheFn()
    }
}
