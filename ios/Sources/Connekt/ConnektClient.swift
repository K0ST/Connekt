import Foundation

/// Independent multi-instance Connekt client (mirrors Android `ConnektClient`).
///
/// Most applications should use the zero-boilerplate `Connekt` singleton facade.
/// Interface skeleton: NWListener (usbmuxd USB) + Bonjour + LAN WebSocket session loops
/// will be plugged into this client in Phase 3 without changing any public signature.
public final class ConnektClient: @unchecked Sendable {
    public let peerId: String

    private let lock = NSLock()
    private var config: ConnektConfig
    private var currentState: ConnectionState = .disconnected
    private var currentPeers: [PeerInfo] = []
    private var cachedUrls: [String] = []
    private var started = false
    private var nextListenerId: UInt64 = 1

    private var messageListeners: [String: [UInt64: @Sendable (IncomingMessage) -> Void]] = [:]
    private var anyMessageListeners: [UInt64: @Sendable (IncomingMessage) -> Void] = [:]
    private var requestHandlers: [String: (UInt64, @Sendable (IncomingRequest) async throws -> Payload)] = [:]
    private var streamHandlers: [String: (UInt64, @Sendable (InboundStream) async -> Void)] = [:]
    private var stateListeners: [UInt64: @Sendable (ConnectionState) -> Void] = [:]
    private var peersListeners: [UInt64: @Sendable ([PeerInfo]) -> Void] = [:]

    public private(set) lazy var transports: TransportController = TransportController(
        connectLanFn: { [weak self] url in
            guard let self, !url.isEmpty else { return }
            self.rememberLanUrl(url)
        },
        disconnectLanFn: {},
        cachedLanUrlsFn: { [weak self] in
            self?.getCachedLanUrls() ?? []
        },
        clearLanCacheFn: { [weak self] in
            self?.clearCachedLanUrls()
        }
    )

    public init(config: ConnektConfig = ConnektConfig()) {
        self.config = config
        self.peerId = "ios:\(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(12).lowercased())"
    }

    public var isConnected: Bool {
        if case .connected = state {
            return true
        }
        return false
    }

    public var state: ConnectionState {
        lock.lock()
        defer { lock.unlock() }
        return currentState
    }

    public var peers: [PeerInfo] {
        lock.lock()
        defer { lock.unlock() }
        return currentPeers
    }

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
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        stateListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.stateListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    @discardableResult
    public func onPeersChanged(_ listener: @escaping @Sendable ([PeerInfo]) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        peersListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.peersListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    /// Starts background transport loops. Safe to call multiple times.
    public func start() {
        lock.lock()
        let alreadyStarted = started
        started = true
        lock.unlock()
        if !alreadyStarted {
            emitState(.connecting)
        }
    }

    /// Stops all active connections and background reconnect loops.
    public func stop() {
        lock.lock()
        started = false
        currentPeers = []
        lock.unlock()
        emitState(.disconnected)
        emitPeers([])
    }

    /// Returns a channel-scoped handle exposing `post`, `send`, `request`, `openStream`, and `on*`.
    public func channel(_ name: String) -> ConnektChannel {
        ConnektChannel(name: name) { self }
    }

    @discardableResult
    public func onAnyMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        anyMessageListeners[id] = listener
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.anyMessageListeners.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    // MARK: - Internal API used by Connekt & ConnektChannel

    internal func updateConfig(_ newConfig: ConnektConfig) {
        lock.lock()
        config = newConfig
        lock.unlock()
    }

    internal func postInternal(channel: String, data: Data, to: String) -> Bool {
        _ = (channel, data, to)
        return false
    }

    internal func postManyInternal(channel: String, data: Data, to targets: [String]) -> Bool {
        _ = (channel, data, targets)
        return false
    }

    internal func sendInternal(channel: String, data: Data, to: String) async throws {
        _ = (channel, data, to)
        throw ConnektError(.peerOffline, "ConnektClient is not connected")
    }

    internal func sendManyInternal(channel: String, data: Data, to targets: [String]) async throws {
        _ = (channel, data, targets)
        throw ConnektError(.peerOffline, "ConnektClient is not connected")
    }

    internal func requestInternal(
        channel: String,
        data: Data,
        to: String,
        timeoutMs: Int?
    ) async throws -> Payload {
        _ = (channel, data, to, timeoutMs)
        throw ConnektError(.peerOffline, "ConnektClient is not connected")
    }

    internal func openStreamInternal(
        channel: String,
        to: String,
        meta: [String: String]
    ) async throws -> OutboundStream {
        _ = (channel, to, meta)
        throw ConnektError(.peerOffline, "ConnektClient is not connected")
    }

    internal func openStreamManyInternal(
        channel: String,
        to targets: [String],
        meta: [String: String]
    ) async throws -> OutboundStream {
        _ = (channel, targets, meta)
        throw ConnektError(.peerOffline, "ConnektClient is not connected")
    }

    internal func onMessageInternal(
        channel: String,
        listener: @escaping @Sendable (IncomingMessage) -> Void
    ) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        var map = messageListeners[channel] ?? [:]
        map[id] = listener
        messageListeners[channel] = map
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            self.messageListeners[channel]?.removeValue(forKey: id)
            self.lock.unlock()
        }
    }

    internal func onRequestInternal(
        channel: String,
        handler: @escaping @Sendable (IncomingRequest) async throws -> Payload
    ) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        requestHandlers[channel] = (id, handler)
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            if self.requestHandlers[channel]?.0 == id {
                self.requestHandlers.removeValue(forKey: channel)
            }
            self.lock.unlock()
        }
    }

    internal func onStreamInternal(
        channel: String,
        handler: @escaping @Sendable (InboundStream) async -> Void
    ) -> Subscription {
        lock.lock()
        let id = nextListenerId
        nextListenerId += 1
        streamHandlers[channel] = (id, handler)
        lock.unlock()
        return Subscription { [weak self] in
            guard let self else { return }
            self.lock.lock()
            if self.streamHandlers[channel]?.0 == id {
                self.streamHandlers.removeValue(forKey: channel)
            }
            self.lock.unlock()
        }
    }

    private func rememberLanUrl(_ url: String) {
        lock.lock()
        cachedUrls.removeAll { $0 == url }
        cachedUrls.insert(url, at: 0)
        lock.unlock()
    }

    private func getCachedLanUrls() -> [String] {
        lock.lock()
        defer { lock.unlock() }
        return cachedUrls
    }

    private func clearCachedLanUrls() {
        lock.lock()
        cachedUrls.removeAll()
        lock.unlock()
    }

    private func emitState(_ next: ConnectionState) {
        lock.lock()
        currentState = next
        let listeners = Array(stateListeners.values)
        lock.unlock()
        for listener in listeners {
            listener(next)
        }
    }

    private func emitPeers(_ next: [PeerInfo]) {
        lock.lock()
        currentPeers = next
        let listeners = Array(peersListeners.values)
        lock.unlock()
        for listener in listeners {
            listener(next)
        }
    }
}
