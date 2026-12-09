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
        throw noOpOfflineError
    }

    /// Attaches an application-supplied connection to the default started client.
    ///
    /// Requires a started, unpaired session configured with `config.pairing = PairingConfig(mode: .optional)`
    /// and `config.transports == nil` (no explicit USB/LAN transport policy).
    @discardableResult
    public static func attachTransport(_ connection: any ConnektFrameConnection, name: String, physicalGroup: String = "custom") throws -> Subscription {
        throw noOpOfflineError
    }
}
