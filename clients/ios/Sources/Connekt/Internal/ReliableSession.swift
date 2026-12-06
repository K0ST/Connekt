import Foundation

/// Thread-safe session state backing zero-loss, zero-duplicate, strictly-ordered USB <-> Wi-Fi
/// failover on iOS/macOS.
///
/// - Outbound: stamps monotonic session `seq` on every reliable business frame (`DATA`, `REQ`,
///   `RESP`, `STREAM_*`) and retains unacknowledged frames in a byte-bounded replay ring buffer
///   until cumulative `ACK(ack_seq)` arrives.
/// - Inbound: deduplicates replayed frames and reorders overlapping frames arriving across dual
///   transports before delivering them in exact ascending `seq` order.
internal final class ReliableSession: @unchecked Sendable {
    static let defaultReplayMaxBytes = 4 * 1024 * 1024
    static let defaultSessionResumeTimeoutMs = 10_000
    static let defaultAckStallTimeoutMs = 800
    static let ackEveryNFrames = 8
    static let ackFlushIntervalMs = 20
    static let maxReorderBufferFrames = 512
    private static let highPriorityHeadroom = 512 * 1024

    private struct BufferedFrame {
        let seq: UInt64
        let frame: Frame
        let bytes: Int
    }

    private let lock = NSLock()
    private let maxReplayBytes: Int

    // Outbound replay state
    private var nextSeq: UInt64 = 1
    private var ackedSeqValue: UInt64 = 0
    private var unacked: [BufferedFrame] = []
    private var unackedBytesValue: Int = 0
    private var pendingReplay: [Frame] = []
    private var lastAckProgressUptime: TimeInterval = ProcessInfo.processInfo.systemUptime

    // Inbound dedup + reorder state
    private var nextExpectedSeq: UInt64 = 1
    private var reorderBuffer: [UInt64: Frame] = [:]
    private var unackedRxSinceLastAck: Int = 0
    private var lastAckSent: UInt64 = 0

    init(maxReplayBytes: Int = defaultReplayMaxBytes) {
        self.maxReplayBytes = max(64 * 1024, maxReplayBytes)
    }

    func stampAndRecord(_ frame: Frame) -> Frame {
        lock.lock()
        defer { lock.unlock() }
        guard frame.isReliableBusinessFrame else { return frame }
        if unacked.isEmpty {
            lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        }
        let seq = nextSeq
        nextSeq &+= 1
        let sequenced = frame.withSeq(seq)
        let bytes = max(1, sequenced.payload.count + sequenced.header.count)
        unacked.append(BufferedFrame(seq: seq, frame: sequenced, bytes: bytes))
        unackedBytesValue += bytes
        return sequenced
    }

    @discardableResult
    func onAck(_ ackSeq: UInt64) -> Int {
        lock.lock()
        defer { lock.unlock() }
        return onAckLocked(ackSeq)
    }

    private func onAckLocked(_ ackSeq: UInt64) -> Int {
        if ackSeq > ackedSeqValue {
            ackedSeqValue = ackSeq
        }
        var freed = 0
        while let first = unacked.first, first.seq <= ackedSeqValue {
            unacked.removeFirst()
            unackedBytesValue = max(0, unackedBytesValue - first.bytes)
            freed += 1
        }
        while let first = pendingReplay.first, first.seq <= ackedSeqValue {
            pendingReplay.removeFirst()
        }
        if freed > 0 {
            lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        }
        return freed
    }

    @discardableResult
    func prepareReplay(remoteLastRxSeq: UInt64) -> Int {
        lock.lock()
        defer { lock.unlock() }
        _ = onAckLocked(remoteLastRxSeq)
        pendingReplay.removeAll(keepingCapacity: true)
        lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        for item in unacked {
            pendingReplay.append(item.frame)
        }
        return pendingReplay.count
    }

    func popReplay() -> Frame? {
        lock.lock()
        defer { lock.unlock() }
        guard !pendingReplay.isEmpty else { return nil }
        return pendingReplay.removeFirst()
    }

    var hasPendingReplay: Bool {
        lock.withLock { !pendingReplay.isEmpty }
    }

    var canSendNewBulk: Bool {
        lock.withLock { unacked.isEmpty || unackedBytesValue < maxReplayBytes }
    }

    var canSendNewHigh: Bool {
        lock.withLock { unacked.isEmpty || unackedBytesValue < maxReplayBytes + Self.highPriorityHeadroom }
    }

    func stallDurationMs() -> Double? {
        lock.lock()
        defer { lock.unlock() }
        guard !unacked.isEmpty else { return nil }
        let elapsed = ProcessInfo.processInfo.systemUptime - lastAckProgressUptime
        return max(0.0, elapsed * 1000.0)
    }

    var ackedSeq: UInt64 {
        lock.withLock { ackedSeqValue }
    }

    var unackedCount: Int {
        lock.withLock { unacked.count }
    }

    var unackedBytes: Int {
        lock.withLock { unackedBytesValue }
    }

    func onInboundFrame(_ frame: Frame) -> ([Frame], Bool) {
        lock.lock()
        defer { lock.unlock() }
        guard frame.hasSeq, frame.seq > 0 else {
            return ([frame], false)
        }
        let seq = frame.seq
        if seq < nextExpectedSeq {
            // Duplicate from failover replay; drop and remind sender of our progress.
            return ([], true)
        }
        if seq == nextExpectedSeq {
            var out: [Frame] = []
            out.reserveCapacity(1 + min(reorderBuffer.count, 8))
            out.append(frame)
            nextExpectedSeq &+= 1
            while let bufferedNext = reorderBuffer.removeValue(forKey: nextExpectedSeq) {
                out.append(bufferedNext)
                nextExpectedSeq &+= 1
            }
            unackedRxSinceLastAck += out.count
            let shouldAck = unackedRxSinceLastAck >= Self.ackEveryNFrames
            if shouldAck {
                unackedRxSinceLastAck = 0
                lastAckSent = nextExpectedSeq - 1
            }
            return (out, shouldAck)
        }

        // Future frame arrived early across dual links; buffer until gap closes.
        if reorderBuffer.count < Self.maxReorderBufferFrames && reorderBuffer[seq] == nil {
            reorderBuffer[seq] = frame
        }
        return ([], true)
    }

    var lastContiguousSeq: UInt64 {
        lock.withLock { nextExpectedSeq > 0 ? nextExpectedSeq - 1 : 0 }
    }

    var hasPendingAck: Bool {
        lock.withLock {
            let cur = nextExpectedSeq > 0 ? nextExpectedSeq - 1 : 0
            return cur > lastAckSent
        }
    }

    func takePendingPeriodicAck() -> UInt64? {
        lock.lock()
        defer { lock.unlock() }
        let cur = nextExpectedSeq > 0 ? nextExpectedSeq - 1 : 0
        if cur > lastAckSent {
            lastAckSent = cur
            unackedRxSinceLastAck = 0
            return cur
        }
        return nil
    }

    func markAckSent(_ seq: UInt64) {
        lock.lock()
        defer { lock.unlock() }
        if seq > lastAckSent {
            lastAckSent = seq
        }
        unackedRxSinceLastAck = 0
    }

    var bufferedOutOfOrderCount: Int {
        lock.withLock { reorderBuffer.count }
    }

    func reset() {
        lock.lock()
        defer { lock.unlock() }
        nextSeq = 1
        ackedSeqValue = 0
        unacked.removeAll()
        unackedBytesValue = 0
        pendingReplay.removeAll()
        lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        nextExpectedSeq = 1
        reorderBuffer.removeAll()
        unackedRxSinceLastAck = 0
        lastAckSent = 0
    }
}
