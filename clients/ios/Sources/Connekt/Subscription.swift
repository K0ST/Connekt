import Foundation

/// Cancellable handle returned when registering Connekt listeners or handlers.
public final class Subscription: @unchecked Sendable {
    private let lock = NSLock()
    private var onCancel: (@Sendable () -> Void)?

    public init(_ onCancel: @escaping @Sendable () -> Void = {}) {
        self.onCancel = onCancel
    }

    /// Unregisters the associated listener/handler. Safe to call multiple times.
    public func cancel() {
        let action: (@Sendable () -> Void)?
        lock.lock()
        action = onCancel
        onCancel = nil
        lock.unlock()
        action?()
    }
}
