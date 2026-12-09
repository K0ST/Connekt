import Foundation

/// A driver for an already-open reliable, bidirectional connection. Each write and receive
/// carries one complete Connekt frame. The driver preserves write order, calls completion
/// once per write and makes close() safe to call while a read or write is pending.
public protocol ConnektFrameConnection: AnyObject, Sendable {
    func start(onFrame: @escaping @Sendable (Data) -> Void, onClose: @escaping @Sendable () -> Void) throws
    func write(_ frame: Data, completion: @escaping @Sendable (Result<Void, Error>) -> Void)
    func close()
}

extension ConnektClient {
    /// Attaches an application-supplied connection to a started client. Use a distinct name and
    /// give drivers sharing the same physical bandwidth the same group. Call cancel() to detach.
    ///
    /// Requires a started, unpaired session configured with `config.pairing = PairingConfig(mode: .optional)`
    /// and `config.transports == nil` (no explicit USB/LAN transport policy).
    @discardableResult
    public func attachTransport(_ connection: any ConnektFrameConnection, name: String, physicalGroup: String = "custom") throws -> Subscription {
        try session.attachTransport(connection, name: name, group: physicalGroup)
    }

    /// Attaches an application-supplied connection to the default started client.
    ///
    /// Requires a started, unpaired session configured with `config.pairing = PairingConfig(mode: .optional)`
    /// and `config.transports == nil` (no explicit USB/LAN transport policy).
    @discardableResult
    public static func attachTransport(_ connection: any ConnektFrameConnection, name: String, physicalGroup: String = "custom") throws -> Subscription {
        try getOrCreateClient().attachTransport(connection, name: name, physicalGroup: physicalGroup)
    }
}

internal final class CustomFrameLink: FrameLink, @unchecked Sendable {
    typealias Completion = @Sendable (Result<Void, Error>) -> Void
    let linkId: UInt64
    let kind: TransportKind
    let resourceGroup: String
    private let connection: any ConnektFrameConnection
    private let onClosed: @Sendable (FrameLink) -> Void
    private let lock = NSLock()
    private var open = true
    private var nextID: UInt64 = 0
    private var writes: [UInt64: Completion] = [:]
    var isOpen: Bool { lock.withLock { open } }

    init(id: UInt64, name: String, group: String, connection: any ConnektFrameConnection,
         onClosed: @escaping @Sendable (FrameLink) -> Void) {
        self.linkId = id
        self.kind = TransportKind(name)
        self.resourceGroup = group
        self.connection = connection
        self.onClosed = onClosed
    }

    static func validIdentifier(_ name: String) -> Bool {
        let reserved = ["usb", "adb", "aoa", "usbmux", "lan", "relay", "single"]
        return !name.isEmpty && name.utf8.count <= 64 && !reserved.contains(name.lowercased())
            && name.utf8.allSatisfy { (65...90).contains($0) || (97...122).contains($0) ||
                (48...57).contains($0) || [45, 46, 95].contains($0) }
    }

    func start(receive: @escaping @Sendable (FrameLink, Frame) -> Void) throws {
        try connection.start(onFrame: { [weak self] bytes in
            guard let self, self.isOpen else { return }
            do { receive(self, try Frame.decode(bytes)) }
            catch { self.close() }
        }, onClose: { [weak self] in self?.close() })
    }

    func sendFrame(_ frame: Frame) throws {
        try submit(frame) { _ in }
    }

    func sendFrameAsync(_ frame: Frame) async throws {
        try await withCheckedThrowingContinuation { continuation in
            do { try submit(frame) { continuation.resume(with: $0) } }
            catch { continuation.resume(throwing: error) }
        }
    }

    private func submit(_ frame: Frame, completion: @escaping Completion) throws {
        let bytes = try frame.encode()
        let id: UInt64 = try lock.withLock {
            guard open else { throw ConnektError(.peerOffline, "Transport closed") }
            guard writes.count < 64 else { throw ConnektError(.queueFull, "Transport writer is busy") }
            nextID &+= 1
            writes[nextID] = completion
            return nextID
        }
        connection.write(bytes) { [weak self] result in
            guard let self else { return }
            let callback = self.lock.withLock { self.writes.removeValue(forKey: id) }
            callback?(result)
            if case .failure = result { self.close() }
        }
    }

    func close() {
        let pending: [Completion]? = lock.withLock {
            guard open else { return nil }
            open = false
            let callbacks = Array(writes.values)
            writes.removeAll()
            return callbacks
        }
        guard let pending else { return }
        for callback in pending { callback(.failure(ConnektError(.peerOffline, "Transport closed"))) }
        connection.close()
        onClosed(self)
    }
}
