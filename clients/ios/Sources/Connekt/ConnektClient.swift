import Foundation

/// Independent multi-instance Connekt client (mirrors Android `ConnektClient`).
///
/// Most applications should use the zero-boilerplate `Connekt` singleton facade.
public final class ConnektClient: @unchecked Sendable {
    internal let session: SessionManager

    public private(set) lazy var transports: TransportController = TransportController(
        connectLanFn: { [weak self] url in
            self?.session.connectLan(url)
        },
        disconnectLanFn: { [weak self] in
            self?.session.disconnectLan()
        },
        cachedLanUrlsFn: { [weak self] in
            self?.session.cachedLanUrls() ?? []
        },
        clearLanCacheFn: { [weak self] in
            self?.session.clearLanCache()
        }
    )

    public init(config: ConnektConfig = ConnektConfig()) {
        // Independent clients share the device, but each needs its own stable route
        // for the lifetime of the client, including across stop/start and reconnects.
        self.session = SessionManager(config: config, peerId: EndpointIdentityStore.makePeerId())
    }

    /// The singleton keeps its persistent identity. Isolated tests can opt out of storage.
    internal init(config: ConnektConfig, ephemeralIdentity: Bool) {
        self.session = SessionManager(config: config, ephemeralIdentity: ephemeralIdentity)
    }

    public var peerId: String { session.peerId }
    public var isConnected: Bool { session.isConnected }
    public var state: ConnectionState { session.state }
    public var peers: [PeerInfo] { session.peers }

    /// Async stream emitting the current connection state and all subsequent transitions.
    public var stateStream: AsyncStream<ConnectionState> {
        AsyncStream { continuation in
            continuation.yield(self.state)
            let sub = self.onStateChanged { next in
                continuation.yield(next)
            }
            continuation.onTermination = { _ in
                sub.cancel()
            }
        }
    }

    /// Async stream emitting the current peer list snapshot and all subsequent updates.
    public var peersStream: AsyncStream<[PeerInfo]> {
        AsyncStream { continuation in
            continuation.yield(self.peers)
            let sub = self.onPeersChanged { next in
                continuation.yield(next)
            }
            continuation.onTermination = { _ in
                sub.cancel()
            }
        }
    }

    @discardableResult
    public func onStateChanged(_ listener: @escaping @Sendable (ConnectionState) -> Void) -> Subscription {
        session.onStateChanged(listener: listener)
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

    /// Returns a channel-scoped handle exposing `post`, `send`, `request`, `openStream`, and `on*`.
    public func channel(_ name: String) -> ConnektChannel {
        ConnektChannel(name: name) { self }
    }

    @discardableResult
    public func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        session.onAnyMessage(listener: listener)
    }

    // MARK: - Internal forwarding used by Connekt & ConnektChannel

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
