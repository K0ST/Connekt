import Foundation

/// Zero-boilerplate global singleton facade mirroring Android `Connekt`.
///
/// Listeners registered via `Connekt.channel("...").onMessage { ... }` before calling
/// `Connekt.start()` are preserved automatically on the lazy singleton client.
public enum Connekt {
    private static let lock = NSLock()
    private static var defaultClient: ConnektClient?

    private static func getOrCreateClient() -> ConnektClient {
        lock.lock()
        defer { lock.unlock() }
        if let existing = defaultClient {
            return existing
        }
        let created = ConnektClient()
        defaultClient = created
        return created
    }

    /// Configures (optional) and starts the default singleton client. Safe to call multiple times.
    @discardableResult
    public static func start(config: ConnektConfig = ConnektConfig()) -> ConnektClient {
        let client = getOrCreateClient()
        client.updateConfig(config)
        client.start()
        return client
    }

    /// Closure DSL overload: `Connekt.start { $0.enableLan = true }`.
    @discardableResult
    public static func start(_ configure: (inout ConnektConfig) -> Void) -> ConnektClient {
        var config = ConnektConfig()
        configure(&config)
        return start(config: config)
    }

    /// Stops all active connections and background reconnect loops on the singleton client.
    public static func stop() {
        lock.lock()
        let client = defaultClient
        lock.unlock()
        client?.stop()
    }

    /// Stable routing ID of this app instance across all transports.
    public static var peerId: String {
        getOrCreateClient().peerId
    }

    /// Returns `true` if at least one transport link is currently connected to PC Hub.
    public static var isConnected: Bool {
        getOrCreateClient().isConnected
    }

    /// Real-time connection state snapshot.
    public static var state: ConnectionState {
        getOrCreateClient().state
    }

    /// Live snapshot of all online peers connected to PC Hub.
    public static var peers: [PeerInfo] {
        getOrCreateClient().peers
    }

    /// Isolated runtime controller for managing transport links (`connectLan`, `disconnectLan`, etc.).
    public static var transports: TransportController {
        getOrCreateClient().transports
    }

    /// Async stream emitting the current connection state and all subsequent transitions.
    public static var stateStream: AsyncStream<ConnectionState> {
        getOrCreateClient().stateStream
    }

    /// Async stream emitting the current peer list snapshot and all subsequent updates.
    public static var peersStream: AsyncStream<[PeerInfo]> {
        getOrCreateClient().peersStream
    }

    @discardableResult
    public static func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        getOrCreateClient().onStateChanged(listener)
    }

    @discardableResult
    public static func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        getOrCreateClient().onPeersChanged(listener)
    }

    /// Returns a modular, channel-scoped handle for sending and handling traffic on `name`.
    public static func channel(_ name: String) -> ConnektChannel {
        ConnektChannel(name: name) { getOrCreateClient() }
    }

    /// Subscribes to all incoming `DATA` messages across every channel.
    @discardableResult
    public static func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        getOrCreateClient().onAnyMessage(listener)
    }
}
