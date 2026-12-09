import Foundation

extension ConnektClient {
    private static let lock = NSLock()
    private static var defaultClient: ConnektClient?
    // nil until first start, then "" denotes the default group.
    private static var startedAppId: String?

    internal static func getOrCreateClient(starting: Bool = false) -> ConnektClient {
        lock.lock()
        defer { lock.unlock() }
        if starting && startedAppId == nil { startedAppId = "" }
        if let existing = defaultClient {
            return existing
        }
        let created = ConnektClient(defaultConfig: ConnektConfig())
        defaultClient = created
        return created
    }

    /// Configures (optional) and starts the default singleton client. Safe to call multiple times.
    @discardableResult
    public static func start() -> ConnektClient {
        let client = getOrCreateClient(starting: true)
        client.start()
        if lock.withLock({ defaultClient !== client }) { client.stop() }
        return client
    }

    @discardableResult
    public static func start(config: ConnektConfig) -> ConnektClient {
        lock.lock()
        // Keep pre-start subscriptions and same-app restarts. A different app must
        // never inherit handlers, observers or channel handles from the old client.
        let switching = (startedAppId.map { !appIdsMatch($0, config.appId) } ?? false)
            || defaultClient?.session.requiresPolicyRestart(config) == true
        let retired = switching ? defaultClient : nil
        let client: ConnektClient
        if let current = defaultClient, !switching {
            client = current
            client.updateConfig(config)
        } else {
            client = ConnektClient(defaultConfig: config)
            defaultClient = client
        }
        startedAppId = config.appId ?? ""
        lock.unlock()

        // Both lifecycle methods can call application listeners synchronously.
        retired?.stop()
        client.start()
        if lock.withLock({ defaultClient !== client }) { client.stop() }
        return client
    }

    /// Configure and start the default client with `ConnektClient.start { $0.appId = "my-app" }`.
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

    public static var connection: ConnectionInfo { getOrCreateClient().connection }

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

    /// Async stream emitting the current connection diagnostics snapshot and all subsequent updates.
    public static var connectionStream: AsyncStream<ConnectionInfo> {
        getOrCreateClient().connectionStream
    }

    /// Async stream emitting the current peer list snapshot and all subsequent updates.
    /// Keeps only the most recent peer list while the observer is busy.
    public static var latestPeersStream: AsyncStream<[PeerInfo]> { getOrCreateClient().latestPeersStream }

    public static var peersStream: AsyncStream<[PeerInfo]> {
        getOrCreateClient().peersStream
    }

    @discardableResult
    public static func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        getOrCreateClient().onStateChanged(listener)
    }

    @discardableResult
    public static func onConnectionChanged(_ listener: @escaping @Sendable (ConnectionInfo) -> Void) -> Subscription {
        getOrCreateClient().onConnectionChanged(listener)
    }

    @discardableResult
    public static func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        getOrCreateClient().onPeersChanged(listener)
    }

    /// Returns a modular, channel-scoped handle for sending and handling traffic on `name`.
    public static func channel(_ name: String) -> ConnektChannel {
        getOrCreateClient().channel(name)
    }

    /// Subscribes to all incoming `DATA` messages across every channel.
    @discardableResult
    public static func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        getOrCreateClient().onAnyMessage(listener)
    }

    /// Discovers LAN Hubs matching the default client's `appId` for wireless pairing.
    public static func discoverHubs(timeoutMs: Int = 2_500) async throws -> [DiscoveredHubInfo] {
        try await getOrCreateClient().discoverHubs(timeoutMs: timeoutMs)
    }

    /// Pairs wirelessly using either a `connekt://pair?...` QR payload or a 6-digit pairing code.
    public static func pairWithCode(
        _ codeOrQr: String,
        target: DiscoveredHubInfo? = nil,
        timeoutMs: Int = 15_000
    ) async throws -> PairedHub {
        try await getOrCreateClient().pairWithCode(codeOrQr, target: target, timeoutMs: timeoutMs)
    }

    /// Requests approval-based wireless pairing with a discovered Hub.
    public static func requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: (@Sendable (String) -> Void)? = nil,
        timeoutMs: Int = 65_000
    ) async throws -> PairedHub {
        try await getOrCreateClient().requestPairing(
            hub: hub,
            onVerificationCode: onVerificationCode,
            timeoutMs: timeoutMs
        )
    }
}
