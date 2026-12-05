import Foundation

/// Isolated runtime controller for managing underlying transport links without cluttering
/// application messaging APIs.
public final class TransportController: @unchecked Sendable {
    private let connectLanFn: @Sendable (String) -> Void
    private let disconnectLanFn: @Sendable () -> Void
    private let cachedLanUrlsFn: @Sendable () -> [String]
    private let clearLanCacheFn: @Sendable () -> Void

    internal init(
        connectLanFn: @escaping @Sendable (String) -> Void = { _ in },
        disconnectLanFn: @escaping @Sendable () -> Void = {},
        cachedLanUrlsFn: @escaping @Sendable () -> [String] = { [] },
        clearLanCacheFn: @escaping @Sendable () -> Void = {}
    ) {
        self.connectLanFn = connectLanFn
        self.disconnectLanFn = disconnectLanFn
        self.cachedLanUrlsFn = cachedLanUrlsFn
        self.clearLanCacheFn = clearLanCacheFn
    }

    /// Connects (or switches) the LAN/Relay WebSocket transport using `serverUrl` and caches it.
    public func connectLan(_ serverUrl: String) {
        connectLanFn(serverUrl.trimmingCharacters(in: .whitespacesAndNewlines))
    }

    /// Disconnects and removes the LAN WebSocket transport.
    public func disconnectLan() {
        disconnectLanFn()
    }

    /// Returns ordered cached PC LAN WebSocket URLs learned from USB handshakes, QR scans, or Bonjour.
    public func cachedLanUrls() -> [String] {
        cachedLanUrlsFn()
    }

    /// Clears all cached PC LAN WebSocket URLs.
    public func clearLanCache() {
        clearLanCacheFn()
    }
}
