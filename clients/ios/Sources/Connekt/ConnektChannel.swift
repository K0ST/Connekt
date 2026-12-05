import Foundation

/// Channel-scoped messaging handle mirroring Android `ConnektChannel`.
///
/// Outbound calls default to `Target.pc`. Pass another `peerId`, an array of `peerId`s,
/// or `Target.all` for peer-to-peer / multicast / broadcast routing.
public final class ConnektChannel: @unchecked Sendable {
    public let name: String
    private let clientProvider: @Sendable () -> ConnektClient

    internal init(name: String, clientProvider: @escaping @Sendable () -> ConnektClient) {
        self.name = name
        self.clientProvider = clientProvider
    }

    // MARK: - Non-blocking fire-and-forget post

    @discardableResult
    public func post(_ data: Data, to: String = Target.pc) -> Bool {
        clientProvider().postInternal(channel: name, data: data, to: to)
    }

    @discardableResult
    public func post(_ text: String, to: String = Target.pc) -> Bool {
        post(Data(text.utf8), to: to)
    }

    @discardableResult
    public func post(_ payload: Payload, to: String = Target.pc) -> Bool {
        post(payload.bytes, to: to)
    }

    @discardableResult
    public func post(_ data: Data, to targets: [String]) -> Bool {
        clientProvider().postManyInternal(channel: name, data: data, to: targets)
    }

    @discardableResult
    public func post(_ text: String, to targets: [String]) -> Bool {
        post(Data(text.utf8), to: targets)
    }

    @discardableResult
    public func post(_ payload: Payload, to targets: [String]) -> Bool {
        post(payload.bytes, to: targets)
    }

    // MARK: - Reliable async send

    public func send(_ data: Data, to: String = Target.pc) async throws {
        try await clientProvider().sendInternal(channel: name, data: data, to: to)
    }

    public func send(_ text: String, to: String = Target.pc) async throws {
        try await send(Data(text.utf8), to: to)
    }

    public func send(_ payload: Payload, to: String = Target.pc) async throws {
        try await send(payload.bytes, to: to)
    }

    public func send(_ data: Data, to targets: [String]) async throws {
        try await clientProvider().sendManyInternal(channel: name, data: data, to: targets)
    }

    public func send(_ text: String, to targets: [String]) async throws {
        try await send(Data(text.utf8), to: targets)
    }

    public func send(_ payload: Payload, to targets: [String]) async throws {
        try await send(payload.bytes, to: targets)
    }

    // MARK: - Bidirectional RPC request

    public func request(
        _ data: Data = Data(),
        to: String = Target.pc,
        timeoutMs: Int? = nil
    ) async throws -> Payload {
        try await clientProvider().requestInternal(channel: name, data: data, to: to, timeoutMs: timeoutMs)
    }

    public func request(
        _ text: String,
        to: String = Target.pc,
        timeoutMs: Int? = nil
    ) async throws -> Payload {
        try await request(Data(text.utf8), to: to, timeoutMs: timeoutMs)
    }

    public func request(
        _ payload: Payload,
        to: String = Target.pc,
        timeoutMs: Int? = nil
    ) async throws -> Payload {
        try await request(payload.bytes, to: to, timeoutMs: timeoutMs)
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

    // MARK: - Subscriptions (safe before or after Connekt.start())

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
