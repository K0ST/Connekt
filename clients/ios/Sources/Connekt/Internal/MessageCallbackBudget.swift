import Foundation

/// Reserve before ACK/reordering so a blocked application cannot grow an unbounded callback backlog.
internal final class MessageCallbackBudget: @unchecked Sendable {
    final class Reservation: @unchecked Sendable {
        private let budget: MessageCallbackBudget
        private let bytes: Int
        fileprivate init(_ budget: MessageCallbackBudget, bytes: Int) { self.budget = budget; self.bytes = bytes }
        deinit { budget.release(bytes) }
    }

    private let lock = NSLock()
    private var count = 0
    private var bytes = 0
    // Leave room for the maximum legal missing message to release held out-of-order frames.
    private static let byteLimit = 32 * 1024 * 1024
    func tryReserve(bytes size: Int, outOfOrder: Bool) -> Reservation? {
        let limit = outOfOrder ? Self.byteLimit - ProtocolConstants.maxPayloadLen - Int(UInt16.max) : Self.byteLimit
        let countLimit = outOfOrder ? 1023 : 1024
        return lock.withLock {
            guard count < countLimit, size <= limit - bytes else { return nil }
            count += 1
            bytes += size
            return Reservation(self, bytes: size)
        }
    }
    private func release(_ size: Int) {
        lock.withLock { count -= 1; bytes -= size }
    }
}
