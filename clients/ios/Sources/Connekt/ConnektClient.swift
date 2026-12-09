import Foundation

/// Use `ConnektClient.start()` for the default connection. Listeners registered
/// before startup stay attached. Create an instance for an independent connection.
public final class ConnektClient: @unchecked Sendable {
    internal let session: SessionManager
    internal let fileSends = FileSlots()
    internal let fileReceives = FileSlots()

    public let transports: TransportController

    public convenience init(config: ConnektConfig = ConnektConfig()) {
        // Independent clients share the device, but each needs its own stable route
        // for pairing, including when the application launches again.
        self.init(session: SessionManager(config: config, peerLease: ClientPeerLease(appId: config.appId)))
    }

    /// Create an independent client with inline configuration, e.g. `ConnektClient { $0.appId = "my-app" }`.
    public convenience init(_ configure: (inout ConnektConfig) -> Void) {
        var config = ConnektConfig()
        configure(&config)
        self.init(config: config)
    }

    internal convenience init(defaultConfig config: ConnektConfig) {
        self.init(session: SessionManager(config: config))
    }

    #if DEBUG
    internal convenience init(config: ConnektConfig, ephemeralIdentity: Bool) {
        self.init(session: SessionManager(config: config, ephemeralIdentity: ephemeralIdentity))
    }
    #endif

    private init(session: SessionManager) {
        self.session = session
        self.transports = TransportController(
            connectLanFn: { [weak session] url in session?.connectLan(url) },
            disconnectLanFn: { [weak session] in session?.disconnectLan() },
            cachedLanUrlsFn: { [weak session] in session?.cachedLanUrls() ?? [] },
            clearLanCacheFn: { [weak session] in session?.clearLanCache() },
            pairedHubIdsFn: { [weak session] in session?.pairedHubIds() ?? [] },
            forgetHubFn: { [weak session] in session?.forgetHub($0) ?? false }
        )
    }

    public var peerId: String { session.peerId }
    public var isConnected: Bool { session.isConnected }
    public var state: ConnectionState { session.state }
    public var connection: ConnectionInfo { session.connection }
    public var peers: [PeerInfo] { session.peers }

    /// Async stream emitting the current connection state and all subsequent transitions.
    public var stateStream: AsyncStream<ConnectionState> { session.stateStream }

    /// Async stream emitting the current connection diagnostics snapshot and all subsequent updates.
    public var connectionStream: AsyncStream<ConnectionInfo> { session.connectionStream }

    /// Async stream emitting the current peer list snapshot and all subsequent updates.
    public var peersStream: AsyncStream<[PeerInfo]> { session.peersStream }

    /// Keeps only the most recent peer list while the observer is busy.
    public var latestPeersStream: AsyncStream<[PeerInfo]> { session.latestPeersStream }

    @discardableResult
    public func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        session.onStateChanged(listener: listener)
    }

    @discardableResult
    public func onConnectionChanged(_ listener: @escaping @Sendable (ConnectionInfo) -> Void) -> Subscription {
        session.onConnectionChanged(listener: listener)
    }

    @discardableResult
    public func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        session.onPeersChanged(listener: listener)
    }

    /// Starts background transport loops (USB loopback listener + optional LAN/Bonjour).
    public func start() {
        session.start()
    }

    /// Stops all active connections and background reconnect loops.
    public func stop() {
        session.stop()
    }

    /// Returns a channel for messages, requests, streams, and subscriptions.
    public func channel(_ name: String) -> ConnektChannel {
        ConnektChannel(name: name) { self }
    }

    @discardableResult
    public func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        session.onAnyMessage(listener: listener)
    }

    /// Discovers LAN Hubs matching this client's `appId` via Bonjour for wireless pairing.
    public func discoverHubs(timeoutMs: Int = 2_500) async throws -> [DiscoveredHubInfo] {
        try await WirelessPairingClient.discoverHubs(session: session, timeoutMs: timeoutMs)
    }

    /// Pairs wirelessly using either a `connekt://pair?...` QR payload or a 6-digit pairing code.
    public func pairWithCode(
        _ codeOrQr: String,
        target: DiscoveredHubInfo? = nil,
        timeoutMs: Int = 15_000
    ) async throws -> PairedHub {
        try await WirelessPairingClient.pairWithCode(
            session: session,
            codeOrQr: codeOrQr,
            target: target,
            timeoutMs: timeoutMs
        )
    }

    /// Requests approval-based wireless pairing with a discovered Hub and emits the 6-digit SAS code.
    public func requestPairing(
        hub: DiscoveredHubInfo,
        onVerificationCode: (@Sendable (String) -> Void)? = nil,
        timeoutMs: Int = 65_000
    ) async throws -> PairedHub {
        try await WirelessPairingClient.requestPairing(
            session: session,
            hub: hub,
            onVerificationCode: onVerificationCode,
            timeoutMs: timeoutMs
        )
    }

    // MARK: - Internal forwarding used by the shared client and ConnektChannel

    internal func updateConfig(_ newConfig: ConnektConfig) {
        session.updateConfig(newConfig)
    }

    internal func postInternal(channel: String, data: Data, to: String) -> Bool {
        session.post(channel: channel, data: data, to: to)
    }

    internal func postManyInternal(channel: String, data: Data, to targets: [String]) -> Bool {
        session.postMany(channel: channel, data: data, to: targets)
    }

    internal func sendInternal(channel: String, data: Data, to: String) async throws {
        try await session.send(channel: channel, data: data, to: to)
    }

    internal func sendManyInternal(channel: String, data: Data, to targets: [String]) async throws {
        try await session.sendMany(channel: channel, data: data, to: targets)
    }

    internal func requestInternal(
        channel: String,
        data: Data,
        to: String,
        timeoutMs: Int?
    ) async throws -> Payload {
        try await session.request(channel: channel, data: data, to: to, timeoutMs: timeoutMs)
    }

    internal func openStreamInternal(
        channel: String,
        to: String,
        meta: [String: String]
    ) async throws -> OutboundStream {
        try await session.openStream(channel: channel, to: to, meta: meta)
    }

    internal func openStreamManyInternal(
        channel: String,
        to targets: [String],
        meta: [String: String]
    ) async throws -> OutboundStream {
        try await session.openStreamMany(channel: channel, to: targets, meta: meta)
    }

    internal func onMessageInternal(
        channel: String,
        listener: @escaping @Sendable (IncomingMessage) -> Void
    ) -> Subscription {
        session.onMessage(channel: channel, listener: listener)
    }

    internal func onRequestInternal(
        channel: String,
        handler: @escaping @Sendable (IncomingRequest) async throws -> Payload
    ) -> Subscription {
        session.onRequest(channel: channel, handler: handler)
    }

    internal func onStreamInternal(
        channel: String,
        handler: @escaping @Sendable (InboundStream) async -> Void
    ) -> Subscription {
        session.onStream(channel: channel, handler: handler)
    }
}
