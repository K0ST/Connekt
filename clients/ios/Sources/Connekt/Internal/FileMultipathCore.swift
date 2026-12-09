import CryptoKit
import Darwin
import Foundation

internal let resumeMinFileBytes: Int64 = 256 * 1024
internal let multipathMinFileBytes: Int64 = 2 * 1024 * 1024
internal let blockHeaderLen = 12
internal let resumeMaxAgeMs: Int64 = 24 * 60 * 60 * 1000
private let fingerprintSampleLen = 64 * 1024
private let gainWarmupSec: TimeInterval = 3.0

internal func chooseBlockSize(_ fileSize: Int64) -> Int {
    if fileSize < 16 * 1024 * 1024 { return 256 * 1024 }
    if fileSize < 128 * 1024 * 1024 { return 512 * 1024 }
    return 1024 * 1024
}

internal func encodeBlockHeader(offset: Int64, length: Int) -> Data {
    var beOff = UInt64(bitPattern: offset).bigEndian
    var beLen = UInt32(length).bigEndian
    var out = Data(capacity: blockHeaderLen)
    withUnsafeBytes(of: &beOff) { out.append(contentsOf: $0) }
    withUnsafeBytes(of: &beLen) { out.append(contentsOf: $0) }
    return out
}

internal func decodeBlockHeader(_ data: Data, offset: Int = 0) -> (Int64, Int)? {
    guard data.count - offset >= blockHeaderLen else { return nil }
    var off: UInt64 = 0
    var len: UInt32 = 0
    for i in 0..<8 {
        off = (off << 8) | UInt64(data[data.startIndex + offset + i])
    }
    for i in 0..<4 {
        len = (len << 8) | UInt32(data[data.startIndex + offset + 8 + i])
    }
    return (Int64(bitPattern: off), Int(len))
}

internal func fastFingerprintBytes(
    totalSize: Int64,
    readSlice: (Int64, Int) throws -> Data
) throws -> String {
    var sha = SHA256()
    sha.update(data: Data("ckfp1:".utf8))
    var beSize = UInt64(bitPattern: totalSize).bigEndian
    withUnsafeBytes(of: &beSize) { sha.update(bufferPointer: $0) }

    let headLen = Int(min(Int64(fingerprintSampleLen), totalSize))
    if headLen > 0 {
        sha.update(data: try readSlice(0, headLen))
    }
    if totalSize > Int64(fingerprintSampleLen) {
        let midStart = max(0, totalSize / 2 - Int64(fingerprintSampleLen / 2))
        let midLen = Int(min(Int64(fingerprintSampleLen), totalSize - midStart))
        if midLen > 0 {
            sha.update(data: try readSlice(midStart, midLen))
        }
        let tailStart = max(0, totalSize - Int64(fingerprintSampleLen))
        let tailLen = Int(totalSize - tailStart)
        if tailLen > 0 {
            sha.update(data: try readSlice(tailStart, tailLen))
        }
    }
    return "fp1:" + fileDigest(sha)
}

internal func fastFingerprintURL(_ url: URL) throws -> (Int64, String) {
    let handle = try FileHandle(forReadingFrom: url)
    defer { try? handle.close() }
    let size = Int64(try handle.seekToEnd())
    let fp = try fastFingerprintBytes(totalSize: size) { offset, len in
        try handle.seek(toOffset: UInt64(offset))
        var acc = Data(capacity: len)
        while acc.count < len {
            guard let chunk = try handle.read(upToCount: len - acc.count), !chunk.isEmpty else {
                throw ConnektError(.handlerError, "Unexpected EOF while fingerprinting file")
            }
            acc.append(chunk)
        }
        return acc
    }
    return (size, fp)
}

internal struct FileDigestReader {
    private let handle: FileHandle
    private var sha = SHA256()
    private(set) var bytes: Int64 = 0

    init(_ url: URL) throws { handle = try FileHandle(forReadingFrom: url) }
    func close() { try? handle.close() }
    mutating func readNext() throws -> Bool {
        try Task.checkCancellation()
        let data = try autoreleasepool { try handle.read(upToCount: 256 * 1024) }
        guard let data, !data.isEmpty else { return false }
        sha.update(data: data)
        bytes += Int64(data.count)
        return true
    }
    var digest: String { fileDigest(sha) }
}

internal func sha256FileURL(_ url: URL) throws -> (Int64, String) {
    var reader = try FileDigestReader(url)
    defer { reader.close() }
    while try reader.readNext() {}
    return (reader.bytes, reader.digest)
}

internal func sha256Fd(_ fd: Int32, onRead: (Int64) -> Void = { _ in }) throws -> (Int64, String) {
    let bufSize = 256 * 1024
    let buf = UnsafeMutableRawPointer.allocate(byteCount: bufSize, alignment: MemoryLayout<UInt8>.alignment)
    defer { buf.deallocate() }
    var sha = SHA256()
    var offset: Int64 = 0
    while true {
        let n = pread(fd, buf, bufSize, off_t(offset))
        if n < 0 {
            if errno == EINTR { continue }
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        if n == 0 { break }
        sha.update(bufferPointer: UnsafeRawBufferPointer(start: buf, count: n))
        offset += Int64(n)
        onRead(offset)
    }
    return (offset, fileDigest(sha))
}

internal func normalizeRanges(_ raw: [(Int64, Int64)], totalSize: Int64) -> [(Int64, Int64)] {
    let filtered = raw.compactMap { s, e -> (Int64, Int64)? in
        let cs = max(0, s)
        let ce = min(totalSize, e)
        return cs < ce ? (cs, ce) : nil
    }.sorted { $0.0 < $1.0 }
    var out: [(Int64, Int64)] = []
    out.reserveCapacity(filtered.count)
    for (s, e) in filtered {
        if let last = out.last, s <= last.1 {
            out[out.count - 1] = (last.0, max(last.1, e))
        } else {
            out.append((s, e))
        }
    }
    return out
}

internal func missingRanges(_ completed: [(Int64, Int64)], totalSize: Int64) -> [(Int64, Int64)] {
    let norm = normalizeRanges(completed, totalSize: totalSize)
    var out: [(Int64, Int64)] = []
    var cursor: Int64 = 0
    for (s, e) in norm {
        if s > cursor { out.append((cursor, s)) }
        cursor = max(cursor, e)
    }
    if cursor < totalSize { out.append((cursor, totalSize)) }
    return out
}

internal final class FileRangeTracker: @unchecked Sendable {
    private struct DoneInterval {
        let start: Int64
        let end: Int64
        let transport: String
        let resumed: Bool
    }

    private struct ActiveKey: Hashable {
        let start: Int64
        let transport: String
    }

    private struct PathMeter {
        var totalBytes: Int64 = 0
        var windowBytes: Int64 = 0
        var windowStart: TimeInterval
        var ewmaBps: Double = 0.0

        mutating func record(_ bytes: Int64, now: TimeInterval) {
            totalBytes += bytes
            roll(now: now)
            windowBytes += bytes
            let elapsed = now - windowStart
            if elapsed >= 0.2 {
                let inst = Double(windowBytes) / elapsed
                ewmaBps = ewmaBps == 0.0 ? inst : 0.5 * ewmaBps + 0.5 * inst
            }
        }

        mutating func roll(now: TimeInterval) {
            let elapsed = now - windowStart
            if elapsed >= 1.0 {
                let sample = Double(windowBytes) / elapsed
                ewmaBps = ewmaBps == 0.0 ? sample : 0.65 * ewmaBps + 0.35 * sample
                windowBytes = 0
                windowStart = now
            }
        }

        mutating func stats(now: TimeInterval) -> PathTransferStats {
            roll(now: now)
            let elapsed = now - windowStart
            let bps: Int64
            if ewmaBps > 0.0 {
                bps = Int64(ewmaBps.rounded())
            } else if windowBytes > 0 && elapsed > 0.001 {
                bps = Int64((Double(windowBytes) / elapsed).rounded())
            } else {
                bps = 0
            }
            return PathTransferStats(bytes: totalBytes, bytesPerSec: bps)
        }
    }

    private let lock = NSLock()
    let totalSize: Int64
    let resumedBytes: Int64
    private var done: [DoneInterval] = []
    private var completedBytes: Int64 = 0
    private var active: [ActiveKey: Int64] = [:]
    private var meters: [String: PathMeter] = [:]

    init(totalSize: Int64, initialResumed: [(Int64, Int64)] = []) {
        self.totalSize = totalSize
        let norm = normalizeRanges(initialResumed, totalSize: totalSize)
        var sum: Int64 = 0
        for (s, e) in norm {
            done.append(DoneInterval(start: s, end: e, transport: "resumed", resumed: true))
            sum += e - s
        }
        self.resumedBytes = sum
        completedBytes = sum
    }

    func markActive(start: Int64, end: Int64, transport: String) {
        let ce = min(end, totalSize)
        guard start < ce else { return }
        lock.withLock {
            active[ActiveKey(start: start, transport: transport)] = ce
        }
    }

    func clearActive(start: Int64, transport: String) {
        _ = lock.withLock { active.removeValue(forKey: ActiveKey(start: start, transport: transport)) }
    }

    func clearAllActive(for transport: String) {
        lock.withLock {
            active = active.filter { $0.key.transport != transport }
        }
    }

    @discardableResult
    func markDone(start: Int64, end: Int64, transport: String, now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Int64 {
        let ce = min(end, totalSize)
        guard start < ce else { return 0 }
        return lock.withLock {
            _ = active.removeValue(forKey: ActiveKey(start: start, transport: transport))
            var uncovered: [(Int64, Int64)] = []
            var cur = start
            // Most blocks finish in ascending order, even when adjacent paths differ.
            var low = 0
            var high = done.count
            while low < high {
                let mid = low + (high - low) / 2
                if done[mid].end <= start { low = mid + 1 } else { high = mid }
            }
            for iv in done[low...] {
                if iv.start >= ce { break }
                if iv.start > cur { uncovered.append((cur, iv.start)) }
                cur = max(cur, iv.end)
                if cur >= ce { break }
            }
            if cur < ce { uncovered.append((cur, ce)) }

            var added: Int64 = 0
            var needsSortAndCoalesce = false
            for (us, ue) in uncovered {
                added += ue - us
                if let last = done.last,
                   !last.resumed,
                   last.transport == transport,
                   last.end == us {
                    done[done.count - 1] = DoneInterval(
                        start: last.start,
                        end: ue,
                        transport: transport,
                        resumed: false
                    )
                } else {
                    if let last = done.last, us < last.start {
                        needsSortAndCoalesce = true
                    } else if let last = done.last,
                              !last.resumed,
                              last.transport == transport,
                              us <= last.end {
                        needsSortAndCoalesce = true
                    }
                    done.append(DoneInterval(start: us, end: ue, transport: transport, resumed: false))
                }
            }
            if added > 0 {
                completedBytes += added
                if needsSortAndCoalesce {
                    done.sort { $0.start < $1.start }
                    var coalesced: [DoneInterval] = []
                    coalesced.reserveCapacity(done.count)
                    for iv in done {
                        if let last = coalesced.last,
                           last.transport == iv.transport,
                           last.resumed == iv.resumed,
                           iv.start <= last.end {
                            coalesced[coalesced.count - 1] = DoneInterval(
                                start: last.start,
                                end: max(last.end, iv.end),
                                transport: last.transport,
                                resumed: last.resumed
                            )
                        } else {
                            coalesced.append(iv)
                        }
                    }
                    done = coalesced
                }
                var meter = meters[transport] ?? PathMeter(windowStart: now)
                meter.record(added, now: now)
                meters[transport] = meter
            }
            return added
        }
    }

    var doneIntervalCount: Int {
        lock.withLock { done.count }
    }

    func totalCompletedBytes() -> Int64 {
        lock.withLock { completedBytes }
    }

    func completedRanges() -> [(Int64, Int64)] {
        lock.withLock {
            normalizeRanges(done.map { ($0.start, $0.end) }, totalSize: totalSize)
        }
    }

    func byPathStats(now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> [String: PathTransferStats] {
        lock.withLock {
            var out: [String: PathTransferStats] = [:]
            for key in meters.keys.sorted() {
                if var m = meters[key] {
                    out[key] = m.stats(now: now)
                    meters[key] = m
                }
            }
            return out
        }
    }

    func mergedSegments() -> [FileSegment] {
        lock.withLock {
            var raw: [FileSegment] = []
            raw.reserveCapacity(done.count + active.count)
            for iv in done {
                raw.append(FileSegment(
                    start: iv.start,
                    end: iv.end,
                    transport: iv.transport,
                    state: iv.resumed ? .resumed : .done
                ))
            }
            for (k, end) in active {
                let covered = done.contains { $0.start <= k.start && $0.end >= end }
                if !covered {
                    raw.append(FileSegment(start: k.start, end: end, transport: k.transport, state: .active))
                }
            }
            let rank: (FileSegmentState) -> Int = {
                switch $0 {
                case .resumed: return 0
                case .done: return 1
                case .active: return 2
                }
            }
            raw.sort {
                if $0.start != $1.start { return $0.start < $1.start }
                return rank($0.state) < rank($1.state)
            }
            var merged: [FileSegment] = []
            merged.reserveCapacity(raw.count)
            for seg in raw {
                if let last = merged.last,
                   last.transport == seg.transport,
                   last.state == seg.state,
                   seg.start <= last.end {
                    merged[merged.count - 1] = FileSegment(
                        start: last.start,
                        end: max(last.end, seg.end),
                        transport: last.transport,
                        state: last.state
                    )
                } else {
                    merged.append(seg)
                }
            }
            return merged
        }
    }
}

internal enum NextBlockResult: Equatable, Sendable {
    case block(offset: Int64, length: Int, takeover: Bool)
    case wait(seconds: TimeInterval)
    case done
}

/// Counts bytes from local admission until the remote link acknowledges their stream sequence.
/// A file block completes only when the ACK covers its final frame.
internal struct FileSendWindow {
    struct Block {
        let offset: Int64
        let length: Int
        let started: TimeInterval
    }

    private struct Write {
        let lastSequence: UInt64
        let bytes: Int
        let completedBlock: Block?
    }

    private static let minimum = 128 * 1024
    private static let maximum = 2 * 1024 * 1024
    private var adaptiveLimit = minimum
    private var fastestDelivery = TimeInterval.infinity
    var isOnlyPath = false
    var limit: Int { isOnlyPath ? Self.maximum : adaptiveLimit }
    private(set) var pendingBytes = 0
    private(set) var lastProgress: TimeInterval = 0
    private var lastSequence: UInt64 = 1 // STREAM_OPEN is first in the domain.
    private var lastAck: UInt64 = 0
    private var writes: [Write] = []
    private var head = 0

    func blockLimit(negotiated: Int) -> Int? {
        let payload = min(negotiated, limit / 2 - blockHeaderLen)
        return canWrite(payload + blockHeaderLen) ? payload : nil
    }

    func canWrite(_ count: Int) -> Bool { count <= limit - pendingBytes }

    mutating func wrote(frames: Int, bytes: Int, completing block: Block?, now: TimeInterval) {
        if pendingBytes == 0 { lastProgress = now }
        lastSequence += UInt64(frames)
        pendingBytes += bytes
        writes.append(Write(lastSequence: lastSequence, bytes: bytes, completedBlock: block))
    }

    mutating func acknowledge(_ sequence: UInt64, now: TimeInterval) -> [Block] {
        guard sequence > lastAck else { return [] }
        lastAck = sequence
        lastProgress = now
        var completed: [Block] = []
        while head < writes.count && writes[head].lastSequence <= sequence {
            let write = writes[head]
            head += 1
            pendingBytes -= write.bytes
            if let block = write.completedBlock {
                let elapsed = now - block.started
                fastestDelivery = min(fastestDelivery, elapsed)
                if elapsed <= fastestDelivery + 0.030 {
                    adaptiveLimit = min(Self.maximum, adaptiveLimit + block.length)
                } else if elapsed >= fastestDelivery + 0.070 {
                    adaptiveLimit = max(Self.minimum, adaptiveLimit / 2)
                }
                completed.append(block)
            }
        }
        if head == writes.count || (head >= 64 && head >= writes.count / 2) {
            writes.removeFirst(head)
            head = 0
        }
        return completed
    }
}

internal final class MultipathFileJobQueue: @unchecked Sendable {
    private struct InflightBlock {
        let offset: Int64
        let length: Int
        var ownerGroup: String
        var assignedAt: TimeInterval
        var takeoverGroup: String?
    }

    private struct GroupStats {
        var completedBlocks: Int64 = 0
        var completedBytes: Int64 = 0
        var totalDurationSec: TimeInterval = 0

        var avgBlockMs: Double {
            completedBlocks == 0 ? 0.0 : (totalDurationSec / Double(completedBlocks)) * 1000.0
        }

        var avgBytesPerSec: Double {
            totalDurationSec <= 0 ? 0.0 : Double(completedBytes) / totalDurationSec
        }
    }

    private let lock = NSLock()
    private let startedAt: TimeInterval
    private let missing: [(Int64, Int64)]
    let blockSize: Int64
    private var rangeIndex = 0
    private var nextOffset: Int64
    private var pendingBytes: Int64 = 0
    let receiverWindow: Int64?
    private var assignedBytes: Int64
    private var writtenBytes: Int64
    private var waitingForDiskSince: TimeInterval?
    private var retries: [(Int64, Int)] = []
    private var inflight: [Int64: InflightBlock] = [:]
    private var groupStats: [String: GroupStats] = [:]
    private var pausedGroups: Set<String> = []

    init(missing: [(Int64, Int64)], blockSize: Int, receiverWindow: Int64? = nil, resumedBytes: Int64 = 0,
         startedAt: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        self.receiverWindow = receiverWindow.flatMap { $0 > 0 ? min($0, 8 * 1024 * 1024) : nil }
        self.assignedBytes = resumedBytes
        self.writtenBytes = resumedBytes
        self.startedAt = startedAt
        self.blockSize = Int64(max(16 * 1024, blockSize))
        self.missing = missing.filter { $0.0 < $0.1 }
        self.nextOffset = self.missing.first?.0 ?? 0
        for (start, end) in self.missing {
            pendingBytes += end - start
        }
    }

    var isFinished: Bool {
        lock.withLock { pendingBytes == 0 && inflight.isEmpty }
    }

    func needsReceiverProgress(now: TimeInterval, idle: TimeInterval) throws -> Bool {
        try lock.withLock {
            guard let receiverWindow, rangeIndex < missing.count else { return false }
            if let since = waitingForDiskSince, now - since >= idle {
                throw ConnektError(.timeout, "File receiver stopped writing data")
            }
            return assignedBytes - writtenBytes >= max(1, receiverWindow / 4)
        }
    }

    func receiverWrote(_ bytes: Int64) {
        lock.withLock {
            let confirmed = min(assignedBytes, bytes)
            if confirmed > writtenBytes {
                writtenBytes = confirmed
                waitingForDiskSince = nil
            }
        }
    }

    func isGroupPaused(_ group: String) -> Bool {
        lock.withLock { pausedGroups.contains(group) }
    }

    func nextBlock(
        group: String,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime,
        activeGroupCount: Int = 2,
        maxLength: Int = .max
    ) -> NextBlockResult {
        lock.withLock {
            if pendingBytes == 0 && inflight.isEmpty {
                pausedGroups.removeAll()
                return .done
            }

            if activeGroupCount <= 1 {
                pausedGroups.removeAll()
            } else {
                if now - startedAt >= gainWarmupSec && groupStats.count >= 2,
                   let myStats = groupStats[group], myStats.completedBlocks >= 2 {
                    let myBps = myStats.avgBytesPerSec
                    let fastest = groupStats
                        .filter { $0.key != group && $0.value.completedBlocks >= 2 }
                        .max { $0.value.avgBytesPerSec < $1.value.avgBytesPerSec }
                    if let fastest, myBps > 0.0 && fastest.value.avgBytesPerSec / myBps > 10.0 {
                        let otherActive = inflight.values.contains { $0.ownerGroup != group }
                        if otherActive || pendingBytes <= 2 * blockSize {
                            pausedGroups.remove(fastest.key)
                            pausedGroups.insert(group)
                            return .wait(seconds: 0.25)
                        }
                    }
                }
                pausedGroups.remove(group)
            }

            let available = receiverWindow.map { $0 - (assignedBytes - writtenBytes) } ?? Int64.max
            if pendingBytes > 0 && (!retries.isEmpty || available > 0) {
                let off: Int64
                let len: Int
                let limit = min(blockSize, Int64(max(1, maxLength)))
                if let (start, remaining) = retries.popLast() {
                    off = start
                    len = min(remaining, Int(limit))
                    if len < remaining {
                        retries.append((start + Int64(len), remaining - len))
                    }
                } else {
                    off = nextOffset
                    let end = missing[rangeIndex].1
                    let remaining = end - off
                    let diskBlock = receiverWindow.map { max(1, $0 / 4) } ?? limit
                    len = Int(min(limit, remaining, available, diskBlock))
                    assignedBytes += Int64(len)
                    nextOffset += Int64(len)
                    if nextOffset == end {
                        rangeIndex += 1
                        if rangeIndex < missing.count { nextOffset = missing[rangeIndex].0 }
                    }
                }
                pendingBytes -= Int64(len)
                inflight[off] = InflightBlock(offset: off, length: len, ownerGroup: group, assignedAt: now)
                return .block(offset: off, length: len, takeover: false)
            }

            let waitingForDisk = available <= 0 && rangeIndex < missing.count
            if waitingForDisk && waitingForDiskSince == nil { waitingForDiskSince = now }
            var totalBlocks: Int64 = 0
            var totalMs: Double = 0.0
            for s in groupStats.values where s.completedBlocks > 0 {
                totalBlocks += s.completedBlocks
                totalMs += s.avgBlockMs * Double(s.completedBlocks)
            }
            let avgMs = totalBlocks > 0 ? totalMs / Double(totalBlocks) : 150.0
            let thresholdSec = max(0.4, avgMs * 2.0 / 1000.0)
            let candidates = inflight.values.filter { $0.ownerGroup != group && $0.takeoverGroup == nil }
            if let victim = candidates
                .filter({ now - $0.assignedAt >= thresholdSec })
                .min(by: { $0.assignedAt < $1.assignedAt }) {
                var updated = victim
                updated.takeoverGroup = group
                inflight[victim.offset] = updated
                return .block(offset: victim.offset, length: victim.length, takeover: true)
            }
            if waitingForDisk { return .wait(seconds: 0.005) }
            if let soonest = candidates.min(by: { $0.assignedAt < $1.assignedAt }) {
                let remaining = thresholdSec - (now - soonest.assignedAt)
                return .wait(seconds: min(0.25, max(0.02, remaining)))
            }
            return .wait(seconds: 0.05)
        }
    }

    func markDone(offset: Int64, length: Int, group: String, durationSec: TimeInterval) {
        lock.withLock {
            guard let block = inflight[offset], block.length == length,
                  block.ownerGroup == group || block.takeoverGroup == group else { return }
            inflight.removeValue(forKey: offset)
            var s = groupStats[group] ?? GroupStats()
            s.completedBlocks += 1
            s.completedBytes += Int64(length)
            s.totalDurationSec += max(0.000_001, durationSec)
            groupStats[group] = s
        }
    }

    func returnInflight(group: String) {
        lock.withLock {
            pausedGroups.removeAll()
            var returned: [(Int64, Int)] = []
            for (offset, var block) in inflight {
                if block.ownerGroup == group {
                    if let other = block.takeoverGroup {
                        block.ownerGroup = other
                        block.takeoverGroup = nil
                        inflight[offset] = block
                    } else {
                        returned.append((offset, block.length))
                    }
                } else if block.takeoverGroup == group {
                    block.takeoverGroup = nil
                    inflight[offset] = block
                }
            }
            groupStats.removeValue(forKey: group)
            for (k, _) in returned {
                inflight.removeValue(forKey: k)
            }
            returned.sort { $0.0 < $1.0 }
            retries.append(contentsOf: returned.reversed())
            pendingBytes += returned.reduce(0) { $0 + Int64($1.1) }
        }
    }
}

internal actor FileRateLimiter {
    private let maxBytesPerSec: Int64
    private var tokens: Double
    private var lastRefill: TimeInterval

    init(maxBytesPerSec: Int64) {
        self.maxBytesPerSec = max(0, maxBytesPerSec)
        self.tokens = Double(max(0, maxBytesPerSec))
        self.lastRefill = ProcessInfo.processInfo.systemUptime
    }

    func acquire(_ bytes: Int) async throws {
        guard maxBytesPerSec > 0, bytes > 0 else { return }
        let burst = max(Double(maxBytesPerSec), Double(bytes))
        while true {
            let now = ProcessInfo.processInfo.systemUptime
            let elapsed = max(0.0, now - lastRefill)
            lastRefill = now
            tokens = min(burst, tokens + elapsed * Double(maxBytesPerSec))
            if tokens >= Double(bytes) {
                tokens -= Double(bytes)
                return
            }
            let deficit = Double(bytes) - tokens
            let waitNs = UInt64(min(0.25, max(0.005, deficit / Double(maxBytesPerSec))) * 1_000_000_000.0)
            try await Task.sleep(nanoseconds: waitNs)
        }
    }
}

internal struct ResumeCheckpointMeta: Codable {
    let version: Int?
    var name: String? = nil
    let src: String
    let channel: String
    let fingerprint: String
    let size: Int64
    let updated_at_ms: Int64
    let completed_ranges: [[Int64]]
}

internal enum ResumeCheckpointStore {
    private final class SaveSerializer: @unchecked Sendable {
        private let lock = NSLock()
        private var seq: UInt64 = 0

        func run(_ body: (UInt64) -> Void) {
            lock.withLock {
                seq &+= 1
                body(seq)
            }
        }
    }

    private static let saveSerializer = SaveSerializer()
    private static let directoryLock = NSLock()
    private static let owner = Data("Connekt Swift file checkpoints v1\n".utf8)

    static func managedDirectory(in directory: URL) throws -> URL {
        try directoryLock.withLock {
            let root = directory.appendingPathComponent(".connekt-ios-resume-v1", isDirectory: true)
            func isOwned() -> Bool {
                var info = stat()
                let marker = root.appendingPathComponent("owner")
                return lstat(root.path, &info) == 0 && (info.st_mode & S_IFMT) == S_IFDIR &&
                    regularFile(marker) && (try? Data(contentsOf: marker)) == owner
            }
            if isOwned() { return root }
            // Publish a complete directory. Other processes and a crash during initialization
            // can never leave an unmarked directory at the canonical path.
            let fm = FileManager.default
            let scratch = try fm.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: directory, create: true)
            defer { try? fm.removeItem(at: scratch) }
            let staged = scratch.appendingPathComponent("resume", isDirectory: true)
            guard mkdir(staged.path, 0o700) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
            try owner.write(to: staged.appendingPathComponent("owner"), options: .withoutOverwriting)
            if renameatx_np(AT_FDCWD, staged.path, AT_FDCWD, root.path, UInt32(RENAME_EXCL)) != 0 {
                let code = errno
                guard code == EEXIST, isOwned() else {
                    if code == EEXIST { throw ConnektError(.destinationUnavailable, "Checkpoint directory is unavailable") }
                    throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
                }
            }
            return root
        }
    }

    private static func regularFile(_ file: URL) -> Bool {
        var info = stat()
        return lstat(file.path, &info) == 0 && (info.st_mode & S_IFMT) == S_IFREG
    }

    private static func removePair(part: URL, meta: URL) {
        if regularFile(part) { unlink(part.path) }
        if regularFile(meta) { unlink(meta.path) }
    }

    static func keyHash(src: String, channel: String, name: String, fingerprint: String, totalSize: Int64) -> String {
        var sha = SHA256()
        sha.update(data: Data(src.utf8))
        sha.update(data: Data([0]))
        sha.update(data: Data(channel.utf8))
        sha.update(data: Data([0]))
        sha.update(data: Data(name.utf8))
        sha.update(data: Data([0]))
        sha.update(data: Data(fingerprint.utf8))
        sha.update(data: Data([0]))
        sha.update(data: Data(String(totalSize).utf8))
        return String(fileDigest(sha).prefix(24))
    }

    static func checkpointURLs(
        directory: URL,
        src: String,
        channel: String,
        name: String = "",
        fingerprint: String,
        totalSize: Int64
    ) -> (part: URL, meta: URL) {
        let stem = ".connekt-resume-\(keyHash(src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize))"
        return (
            directory.appendingPathComponent("\(stem).part", isDirectory: false),
            directory.appendingPathComponent("\(stem).ckresume.json", isDirectory: false)
        )
    }

    static func load(
        directory: URL,
        lease: ResumeCheckpointLease,
        src: String,
        channel: String,
        name: String = "",
        fingerprint: String,
        totalSize: Int64,
        maxAgeMs: Int64 = resumeMaxAgeMs
    ) -> (part: URL, meta: URL, ranges: [(Int64, Int64)])? {
        let (partURL, metaURL) = checkpointURLs(
            directory: directory, src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize
        )
        precondition(lease.key == keyHash(src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize))
        defer { withExtendedLifetime(lease) {} }
        guard regularFile(partURL), regularFile(metaURL),
              let data = try? Data(contentsOf: metaURL),
              let meta = try? JSONDecoder().decode(ResumeCheckpointMeta.self, from: data),
              (meta.version == nil || meta.version == 1),
              meta.src == src,
              meta.channel == channel,
              meta.fingerprint == fingerprint,
              meta.size == totalSize else {
            return nil
        }
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000.0)
        if meta.updated_at_ms < nowMs - maxAgeMs {
            removePair(part: partURL, meta: metaURL)
            return nil
        }
        guard let partLen = (try? FileManager.default.attributesOfItem(atPath: partURL.path)[.size] as? NSNumber)?.int64Value else {
            return nil
        }
        if partLen > totalSize {
            removePair(part: partURL, meta: metaURL)
            return nil
        }
        let raw = meta.completed_ranges.compactMap { pair -> (Int64, Int64)? in
            guard pair.count >= 2 else { return nil }
            return (pair[0], pair[1])
        }
        let norm = normalizeRanges(raw, totalSize: totalSize)
        guard !norm.isEmpty else { return nil }
        let maxEnd = norm.map(\.1).max() ?? 0
        guard partLen >= maxEnd else { return nil }
        return (partURL, metaURL, norm)
    }

    static func save(
        metaURL: URL,
        src: String,
        channel: String,
        name: String = "",
        fingerprint: String,
        totalSize: Int64,
        ranges: [(Int64, Int64)]
    ) {
        let meta = ResumeCheckpointMeta(
            version: 1,
            name: name,
            src: src,
            channel: channel,
            fingerprint: fingerprint,
            size: totalSize,
            updated_at_ms: Int64(Date().timeIntervalSince1970 * 1000.0),
            completed_ranges: ranges.map { [$0.0, $0.1] }
        )
        guard let encoded = try? JSONEncoder().encode(meta) else { return }
        saveSerializer.run { seq in
            let tmpPath = "\(metaURL.path).\(seq).tmp"
            let fd = open(tmpPath, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
            guard fd >= 0 else { return }
            let writeOk: Bool
            do {
                try encoded.withUnsafeBytes { rawBuf in
                    guard let base = rawBuf.baseAddress else { return }
                    var written = 0
                    while written < rawBuf.count {
                        let n = Darwin.write(fd, base.advanced(by: written), rawBuf.count - written)
                        if n < 0 {
                            if errno == EINTR { continue }
                            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
                        }
                        if n == 0 {
                            throw NSError(domain: NSPOSIXErrorDomain, code: Int(EIO))
                        }
                        written += n
                    }
                }
                writeOk = true
            } catch {
                writeOk = false
            }
            close(fd)
            if writeOk {
                if rename(tmpPath, metaURL.path) != 0 {
                    unlink(tmpPath)
                }
            } else {
                unlink(tmpPath)
            }
        }
    }

    static func cleanupExpired(directory: URL, lockDirectory: URL, maxAgeMs: Int64 = resumeMaxAgeMs) {
        guard let items = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil) else { return }
        let deadline = Int64(Date().timeIntervalSince1970 * 1000.0) - maxAgeMs
        let prefix = ".connekt-resume-"
        for url in items {
            let name = url.lastPathComponent
            let suffix = name.hasSuffix(".ckresume.json") ? ".ckresume.json" : ".part"
            guard name.hasPrefix(prefix), name.hasSuffix(suffix), regularFile(url) else { continue }
            let token = name.dropFirst(prefix.count).dropLast(suffix.count)
            guard token.utf8.count == 24, token.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { continue }
            // A scan is advisory. Recheck age, ownership and the record under the same lock as writers.
            guard let lease = try? ResumeCheckpointLease(directory: lockDirectory, key: String(token)) else { continue }
            defer { withExtendedLifetime(lease) {} }
            if suffix == ".part" {
                // A process can exit before its first checkpoint. Only the owned directory may reclaim that orphan.
                let meta = directory.appendingPathComponent(prefix + token + ".ckresume.json")
                if directory == lockDirectory, !FileManager.default.fileExists(atPath: meta.path),
                   let date = try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate,
                   date.timeIntervalSince1970 * 1000 < Double(deadline) { unlink(url.path) }
                continue
            }
            guard let data = try? Data(contentsOf: url),
                  let meta = try? JSONDecoder().decode(ResumeCheckpointMeta.self, from: data),
                  meta.version == nil || meta.version == 1, meta.size >= 0, meta.updated_at_ms < deadline,
                  keyHash(src: meta.src, channel: meta.channel, name: meta.name ?? "", fingerprint: meta.fingerprint, totalSize: meta.size) == token else { continue }
            removePair(part: directory.appendingPathComponent(prefix + token + ".part"), meta: url)
        }
    }
}

internal final class LastEmitGate: @unchecked Sendable {
    private let lock = NSLock()
    private var lastEmit: TimeInterval
    private let intervalSec: TimeInterval

    init(intervalSec: TimeInterval = 0.06) {
        self.intervalSec = intervalSec
        self.lastEmit = ProcessInfo.processInfo.systemUptime - 1.0
    }

    func shouldEmit(now: TimeInterval = ProcessInfo.processInfo.systemUptime, force: Bool = false) -> Bool {
        lock.withLock {
            if force || (now - lastEmit >= intervalSec) {
                lastEmit = now
                return true
            }
            return false
        }
    }
}

/// Thread-safe POSIX pwrite helper so parallel multipath workers write disjoint offsets concurrently.
internal func posixPwriteAll(fd: Int32, offset: Int64, data: Data) throws {
    try data.withUnsafeBytes { rawBuf in
        guard let base = rawBuf.baseAddress else { return }
        var written = 0
        while written < rawBuf.count {
            let n = pwrite(fd, base.advanced(by: written), rawBuf.count - written, off_t(offset + Int64(written)))
            if n < 0 {
                if errno == EINTR { continue }
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
            }
            if n == 0 {
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(EIO))
            }
            written += n
        }
    }
}

/// Thread-safe POSIX pread helper for parallel multipath readers.
internal func posixPreadAll(fd: Int32, offset: Int64, length: Int) throws -> Data {
    var out = Data(count: length)
    try out.withUnsafeMutableBytes { rawBuf in
        guard let base = rawBuf.baseAddress else { return }
        var total = 0
        while total < length {
            let n = pread(fd, base.advanced(by: total), length - total, off_t(offset + Int64(total)))
            if n < 0 {
                if errno == EINTR { continue }
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
            }
            if n == 0 {
                throw ConnektError(.handlerError, "Source file truncated during transfer")
            }
            total += n
        }
    }
    return out
}
