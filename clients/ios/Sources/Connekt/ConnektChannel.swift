import Foundation

/// Send to the computer with `send`, `post`, or `request`. For a specific destination,
/// use `sendTo`, `postTo`, or `requestTo` with the destination first. Use `broadcast`
/// to send a message to everyone.
public final class ConnektChannel: @unchecked Sendable {
    public let name: String
    private let clientProvider: @Sendable () -> ConnektClient

    internal init(name: String, clientProvider: @escaping @Sendable () -> ConnektClient) {
        self.name = name
        self.clientProvider = clientProvider
    }

    // MARK: - Non-blocking posts

    /// Queue a message for the computer. Returns false if the message cannot be queued.
    @discardableResult public func post(_ data: Data) -> Bool { postTo(Target.pc, data) }
    @discardableResult public func post(_ text: String) -> Bool { postTo(Target.pc, text) }
    @discardableResult public func post(_ payload: Payload) -> Bool { postTo(Target.pc, payload) }

    /// Queue a message for a peer or a dynamic destination such as `Target.all`.
    @discardableResult
    public func postTo(_ peerId: String, _ data: Data) -> Bool {
        clientProvider().postInternal(channel: name, data: data, to: peerId)
    }

    @discardableResult
    public func postTo(_ peerId: String, _ text: String) -> Bool {
        postTo(peerId, Data(text.utf8))
    }

    @discardableResult
    public func postTo(_ peerId: String, _ payload: Payload) -> Bool {
        postTo(peerId, payload.bytes)
    }

    /// Queue one message for the Hub to distribute to the selected peers.
    @discardableResult
    public func postTo(_ peerIds: [String], _ data: Data) -> Bool {
        clientProvider().postManyInternal(channel: name, data: data, to: peerIds)
    }

    @discardableResult
    public func postTo(_ peerIds: [String], _ text: String) -> Bool {
        postTo(peerIds, Data(text.utf8))
    }

    @discardableResult
    public func postTo(_ peerIds: [String], _ payload: Payload) -> Bool {
        postTo(peerIds, payload.bytes)
    }

    // MARK: - Reliable async sends

    /// Send to the computer.
    public func send(_ data: Data) async throws { try await sendTo(Target.pc, data) }
    public func send(_ text: String) async throws { try await sendTo(Target.pc, text) }
    public func send(_ payload: Payload) async throws { try await sendTo(Target.pc, payload) }

    /// Send to one peer, `Target.pc`, or `Target.all`.
    public func sendTo(_ peerId: String, _ data: Data) async throws {
        try await clientProvider().sendInternal(channel: name, data: data, to: peerId)
    }

    public func sendTo(_ peerId: String, _ text: String) async throws {
        try await sendTo(peerId, Data(text.utf8))
    }

    public func sendTo(_ peerId: String, _ payload: Payload) async throws {
        try await sendTo(peerId, payload.bytes)
    }

    /// Send one message for the Hub to distribute to the selected peers.
    public func sendTo(_ peerIds: [String], _ data: Data) async throws {
        try await clientProvider().sendManyInternal(channel: name, data: data, to: peerIds)
    }

    public func sendTo(_ peerIds: [String], _ text: String) async throws {
        try await sendTo(peerIds, Data(text.utf8))
    }

    public func sendTo(_ peerIds: [String], _ payload: Payload) async throws {
        try await sendTo(peerIds, payload.bytes)
    }

    /// Send to all other online peers.
    public func broadcast(_ data: Data) async throws { try await sendTo(Target.all, data) }
    public func broadcast(_ text: String) async throws { try await sendTo(Target.all, text) }
    public func broadcast(_ payload: Payload) async throws { try await sendTo(Target.all, payload) }

    // MARK: - Requests

    /// Ask the computer. Omit the payload to send an empty request.
    public func request(_ data: Data = Data(), timeoutMs: Int? = nil) async throws -> Payload {
        try await requestTo(Target.pc, data, timeoutMs: timeoutMs)
    }

    public func request(_ text: String, timeoutMs: Int? = nil) async throws -> Payload {
        try await requestTo(Target.pc, text, timeoutMs: timeoutMs)
    }

    public func request(_ payload: Payload, timeoutMs: Int? = nil) async throws -> Payload {
        try await requestTo(Target.pc, payload, timeoutMs: timeoutMs)
    }

    /// Ask one peer. Omit the timeout to use `ConnektConfig.defaultRequestTimeoutMs`.
    public func requestTo(_ peerId: String, _ data: Data = Data(), timeoutMs: Int? = nil) async throws -> Payload {
        try await clientProvider().requestInternal(channel: name, data: data, to: peerId, timeoutMs: timeoutMs)
    }

    public func requestTo(_ peerId: String, _ text: String, timeoutMs: Int? = nil) async throws -> Payload {
        try await requestTo(peerId, Data(text.utf8), timeoutMs: timeoutMs)
    }

    public func requestTo(_ peerId: String, _ payload: Payload, timeoutMs: Int? = nil) async throws -> Payload {
        try await requestTo(peerId, payload.bytes, timeoutMs: timeoutMs)
    }

    // MARK: - 0-RTT Unidirectional streams

    public func openStream(
        to: String = Target.pc,
        meta: [String: String] = [:]
    ) async throws -> OutboundStream {
        try await clientProvider().openStreamInternal(channel: name, to: to, meta: meta)
    }

    public func openStream(
        to targets: [String],
        meta: [String: String] = [:]
    ) async throws -> OutboundStream {
        try await clientProvider().openStreamManyInternal(channel: name, to: targets, meta: meta)
    }

    // MARK: - Subscriptions (safe before or after ConnektClient.start())

    @discardableResult
    public func onMessage(_ listener: @escaping @Sendable (IncomingMessage) -> Void) -> Subscription {
        clientProvider().onMessageInternal(channel: name, listener: listener)
    }

    @discardableResult
    public func onRequest(
        _ handler: @escaping @Sendable (IncomingRequest) async throws -> Payload
    ) -> Subscription {
        clientProvider().onRequestInternal(channel: name, handler: handler)
    }

    @discardableResult
    public func onStream(
        _ handler: @escaping @Sendable (InboundStream) async -> Void
    ) -> Subscription {
        clientProvider().onStreamInternal(channel: name, handler: handler)
    }
}
