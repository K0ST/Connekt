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
    static let maxReorderBufferBytes = 16 * 1024 * 1024
    private static let highPriorityHeadroom = 512 * 1024

    private struct BufferedFrame {
        let seq: UInt64
        let frame: Frame
        let bytes: Int
    }

    private let lock = NSLock()
    private var maxReplayBytes: Int
    private var maxReorderBufferBytes: Int

    // Outbound replay state
    private var nextSeq: UInt64 = 1
    private var ackedSeqValue: UInt64 = 0
    // Replay reads directly from the unacked window. Release ACKed payloads immediately,
    // then compact the empty prefix in batches so each dequeue is amortized O(1).
    private var unacked: [BufferedFrame?] = []
    private var head = 0
    private var unackedBytesValue: Int = 0
    private var replayIndex = 0
    private var replayEnd = 0
    private var lastAckProgressUptime: TimeInterval = ProcessInfo.processInfo.systemUptime

    // Inbound dedup + reorder state
    private var nextExpectedSeq: UInt64 = 1
    private var reorderBuffer: [UInt64: Frame] = [:]
    private var reorderBufferBytesValue: Int = 0
    private var unackedRxSinceLastAck: Int = 0
    private var lastAckSent: UInt64 = 0

    init(
        maxReplayBytes: Int = defaultReplayMaxBytes,
        maxReorderBufferBytes: Int = ReliableSession.maxReorderBufferBytes
    ) {
        self.maxReplayBytes = max(64 * 1024, maxReplayBytes)
        self.maxReorderBufferBytes = max(1024, maxReorderBufferBytes)
    }

    func updateMaxReplayBytes(_ bytes: Int) {
        lock.withLock {
            maxReplayBytes = max(64 * 1024, bytes)
        }
    }

    func updateMaxReorderBufferBytes(_ bytes: Int) {
        lock.withLock {
            maxReorderBufferBytes = max(1024, bytes)
        }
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
        let maxSentSeq: UInt64 = nextSeq > 1 ? (nextSeq - 1) : 0
        guard ackSeq > 0 && ackSeq <= maxSentSeq else {
            return 0
        }
        if ackSeq > ackedSeqValue {
            ackedSeqValue = ackSeq
        }
        let oldHead = head
        while head < unacked.count, let first = unacked[head], first.seq <= ackedSeqValue {
            unackedBytesValue -= first.bytes
            unacked[head] = nil
            head += 1
        }
        let freed = head - oldHead
        if freed > 0 {
            replayIndex = max(replayIndex, head)
            if head == unacked.count || (head >= 1024 && head >= unacked.count / 2) {
                unacked.removeFirst(head)
                replayIndex -= head
                replayEnd = max(0, replayEnd - head)
                head = 0
            }
            lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        }
        return freed
    }

    @discardableResult
    func prepareReplay(remoteLastRxSeq: UInt64) -> Int {
        lock.lock()
        defer { lock.unlock() }
        _ = onAckLocked(remoteLastRxSeq)
        replayIndex = head
        replayEnd = unacked.count
        lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        return replayEnd - replayIndex
    }

    @discardableResult
    func probeOldestUnacked() -> Int {
        lock.lock()
        defer { lock.unlock() }
        guard replayIndex >= replayEnd, head < unacked.count else { return 0 }
        replayIndex = head
        replayEnd = head + 1
        lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        return 1
    }

    func popReplay() -> Frame? {
        lock.lock()
        defer { lock.unlock() }
        guard replayIndex < replayEnd else { return nil }
        defer { replayIndex += 1 }
        return unacked[replayIndex]?.frame
    }

    var hasPendingReplay: Bool {
        lock.withLock { replayIndex < replayEnd }
    }

    func canSend(_ frame: Frame, highPriority: Bool) -> Bool {
        guard frame.isReliableBusinessFrame else { return true }
        return lock.withLock {
            // One legal frame may be larger than the whole window. Only admit it
            // when earlier frames have all been acknowledged.
            if unacked.isEmpty { return true }
            let bytes = max(1, frame.payload.count + frame.header.count)
            let headroom = highPriority ? Self.highPriorityHeadroom : 0
            let available = maxReplayBytes - unackedBytesValue
            return bytes - headroom <= available
        }
    }

    var oldestUnacknowledgedFrame: Frame? {
        lock.withLock { head < unacked.count ? unacked[head]?.frame : nil }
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

    var highestSentSeq: UInt64 {
        lock.withLock { nextSeq > 1 ? (nextSeq - 1) : 0 }
    }

    var unackedCount: Int {
        lock.withLock { unacked.count - head }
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
                let bytes = max(1, bufferedNext.payload.count + bufferedNext.header.count)
                reorderBufferBytesValue = max(0, reorderBufferBytesValue - bytes)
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

        // Future frame arrived early across dual links; buffer until gap closes (count + byte bounded).
        let frameBytes = max(1, frame.payload.count + frame.header.count)
        if reorderBuffer.count < Self.maxReorderBufferFrames
            && reorderBuffer[seq] == nil
            && reorderBufferBytesValue + frameBytes <= maxReorderBufferBytes {
            reorderBuffer[seq] = frame
            reorderBufferBytesValue += frameBytes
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

    var bufferedOutOfOrderBytes: Int {
        lock.withLock { reorderBufferBytesValue }
    }

    func reset() {
        lock.lock()
        defer { lock.unlock() }
        nextSeq = 1
        ackedSeqValue = 0
        unacked.removeAll()
        unackedBytesValue = 0
        head = 0
        replayIndex = 0
        replayEnd = 0
        lastAckProgressUptime = ProcessInfo.processInfo.systemUptime
        nextExpectedSeq = 1
        reorderBuffer.removeAll()
        reorderBufferBytesValue = 0
        unackedRxSinceLastAck = 0
        lastAckSent = 0
    }
}
