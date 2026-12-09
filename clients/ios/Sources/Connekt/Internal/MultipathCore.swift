import Foundation

internal func physicalGroup(_ kind: TransportKind) -> String {
    switch kind.wireName {
    case "adb", "aoa", "usbmux":
        return "usb"
    case "lan":
        return "lan"
    case "relay":
        return "relay"
    default:
        return "custom"
    }
}

internal func frameDomain(_ frame: Frame) -> UInt32 {
    switch frame.type {
    case .streamOpen, .streamChunk, .streamClose:
        return frame.streamId
    default:
        return 0
    }
}

internal func frameAccountedBytes(_ frame: Frame) -> UInt64 {
    UInt64(max(1, frame.payload.count + frame.header.count))
}

internal func encodePingProbe(originUptime: TimeInterval, now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Data {
    let micros = UInt64(max(0.0, (now - originUptime) * 1_000_000.0))
    var out = Data(capacity: 8)
    var be = micros.bigEndian
    withUnsafeBytes(of: &be) { out.append(contentsOf: $0) }
    return out
}

internal func decodePongRttMs(
    originUptime: TimeInterval,
    payload: Data,
    now: TimeInterval = ProcessInfo.processInfo.systemUptime
) -> Double? {
    guard payload.count == 8 else { return nil }
    let base = payload.startIndex
    var sentMicros: UInt64 = 0
    for i in 0..<8 {
        sentMicros = (sentMicros << 8) | UInt64(payload[base + i])
    }
    let nowMicros = UInt64(max(0.0, (now - originUptime) * 1_000_000.0))
    guard nowMicros >= sentMicros else { return nil }
    let diffMicros = nowMicros - sentMicros
    guard diffMicros <= 60_000_000 else { return nil }
    return max(0.1, Double(diffMicros) / 1000.0)
}

internal final class ReqDedupCache: @unchecked Sendable {
    private let lock = NSLock()
    private let cap: Int
    private var seen: Set<UInt32> = []
    private var order: [UInt32] = []
    private var head = 0

    init(capacity: Int = 1024) {
        self.cap = max(16, capacity)
    }

    func checkAndRecord(_ reqId: UInt32) -> Bool {
        lock.withLock {
            let inserted = seen.insert(reqId).inserted
            guard inserted else { return false }
            order.append(reqId)
            while order.count - head > cap {
                let evicted = order[head]
                head += 1
                seen.remove(evicted)
            }
            if head >= 512 && head >= order.count / 2 {
                order.removeFirst(head)
                head = 0
            }
            return true
        }
    }

    func reset() {
        lock.withLock {
            seen.removeAll()
            order.removeAll()
            head = 0
        }
    }
}

private struct RateMeter {
    private var windowBytes: UInt64 = 0
    private var windowStart: TimeInterval
    private var ewmaBps: Double = 0.0

    init(start: TimeInterval) {
        self.windowStart = start
    }

    mutating func record(_ bytes: UInt64, now: TimeInterval) {
        roll(now: now)
        windowBytes &+= bytes
        let elapsed = now - windowStart
        if elapsed >= 0.25 {
            let instantBps = Double(windowBytes) / elapsed
            ewmaBps = ewmaBps == 0.0 ? instantBps : (0.5 * ewmaBps + 0.5 * instantBps)
        }
    }

    private mutating func roll(now: TimeInterval) {
        let elapsed = now - windowStart
        if elapsed >= 1.0 {
            let sample = Double(windowBytes) / elapsed
            ewmaBps = ewmaBps == 0.0 ? sample : (0.65 * ewmaBps + 0.35 * sample)
            windowBytes = 0
            windowStart = now
        }
    }

    mutating func bytesPerSec(now: TimeInterval) -> UInt64 {
        roll(now: now)
        let elapsed = now - windowStart
        if ewmaBps > 0.0 {
            return UInt64(ewmaBps.rounded())
        } else if windowBytes > 0 && elapsed > 0.001 {
            return UInt64((Double(windowBytes) / elapsed).rounded())
        }
        return 0
    }
}

internal final class MultipathLinkWriter: @unchecked Sendable {
    static let streamCapacity = 64

    let link: FrameLink
    private let lock = NSLock()
    private var closed = false
    private var pumping = false
    private var ctrlQueue: [Frame] = []
    private var priorityBurst = 0
    private var lane0Queue: [(Frame, UInt64)] = []
    private var streamQueue: [(Frame, UInt64)] = []
    private var queuedBytesValue: UInt64 = 0
    private var inFlightStreamsValue: Int = 0
    private let onWriteFailed: @Sendable (FrameLink, Error) -> Void
    private let onStreamDrained: @Sendable () -> Void

    init(
        link: FrameLink,
        onWriteFailed: @escaping @Sendable (FrameLink, Error) -> Void,
        onStreamDrained: @escaping @Sendable () -> Void
    ) {
        self.link = link
        self.onWriteFailed = onWriteFailed
        self.onStreamDrained = onStreamDrained
    }

    var queuedBytes: UInt64 {
        lock.withLock { queuedBytesValue }
    }

    var hasStreamCapacity: Bool {
        lock.withLock { !closed && inFlightStreamsValue < Self.streamCapacity }
    }

    @discardableResult
    func enqueueCtrl(_ frame: Frame) -> Bool {
        var shouldStart = false
        lock.lock()
        guard !closed else {
            lock.unlock()
            return false
        }
        ctrlQueue.append(frame)
        if !pumping {
            pumping = true
            shouldStart = true
        }
        lock.unlock()
        if shouldStart { spawnPump() }
        return true
    }

    @discardableResult
    func enqueueLane0(_ frame: Frame) -> Bool {
        let bytes = frameAccountedBytes(frame)
        var shouldStart = false
        lock.lock()
        guard !closed else {
            lock.unlock()
            return false
        }
        queuedBytesValue &+= bytes
        lane0Queue.append((frame, bytes))
        if !pumping {
            pumping = true
            shouldStart = true
        }
        lock.unlock()
        if shouldStart { spawnPump() }
        return true
    }

    @discardableResult
    func enqueueStream(_ frame: Frame) -> Bool {
        let bytes = frameAccountedBytes(frame)
        var shouldStart = false
        lock.lock()
        guard !closed, inFlightStreamsValue < Self.streamCapacity else {
            lock.unlock()
            return false
        }
        inFlightStreamsValue += 1
        queuedBytesValue &+= bytes
        streamQueue.append((frame, bytes))
        if !pumping {
            pumping = true
            shouldStart = true
        }
        lock.unlock()
        if shouldStart { spawnPump() }
        return true
    }

    func close() {
        lock.lock()
        closed = true
        ctrlQueue.removeAll()
        lane0Queue.removeAll()
        streamQueue.removeAll()
        queuedBytesValue = 0
        inFlightStreamsValue = 0
        lock.unlock()
    }

    private func spawnPump() {
        Task.detached { [weak self] in
            await self?.runPump()
        }
    }

    private func runPump() async {
        while true {
            let next: (frame: Frame, bytes: UInt64, isStream: Bool)? = lock.withLock {
                guard !closed else {
                    pumping = false
                    return nil
                }
                if streamQueue.isEmpty || priorityBurst < OutboundScheduler.defaultHighPriorityBurstLimit {
                    if !ctrlQueue.isEmpty {
                        priorityBurst = min(priorityBurst + 1, OutboundScheduler.defaultHighPriorityBurstLimit)
                        return (ctrlQueue.removeFirst(), 0, false)
                    }
                    if !lane0Queue.isEmpty {
                        priorityBurst = min(priorityBurst + 1, OutboundScheduler.defaultHighPriorityBurstLimit)
                        let (f, b) = lane0Queue.removeFirst()
                        return (f, b, false)
                    }
                }
                if !streamQueue.isEmpty {
                    priorityBurst = 0
                    let (f, b) = streamQueue.removeFirst()
                    inFlightStreamsValue = max(0, inFlightStreamsValue - 1)
                    return (f, b, true)
                }
                pumping = false
                return nil
            }
            guard let item = next else { return }
            if item.isStream {
                onStreamDrained()
            }
            do {
                try await link.sendFrameAsync(item.frame)
                if item.bytes > 0 {
                    lock.withLock {
                        queuedBytesValue = queuedBytesValue >= item.bytes ? (queuedBytesValue - item.bytes) : 0
                    }
                }
            } catch {
                lock.withLock {
                    closed = true
                    queuedBytesValue = 0
                    inFlightStreamsValue = 0
                    pumping = false
                }
                onWriteFailed(link, error)
                return
            }
        }
    }
}

internal final class LinkProfiler: @unchecked Sendable {
    private static let rttAlpha = 0.25
    private static let hysteresisImprovementRatio = 0.65
    private static let hysteresisDurationSec: TimeInterval = 3.0

    private final class Profile {
        let link: FrameLink
        weak var writer: MultipathLinkWriter?
        let group: String
        var healthy: Bool = true
        var rttMs: Double?
        var jitterMs: Double?
        var txRate: RateMeter
        var rxRate: RateMeter

        init(link: FrameLink, writer: MultipathLinkWriter?, now: TimeInterval) {
            self.link = link
            self.writer = writer
            self.group = link.resourceGroup
            self.txRate = RateMeter(start: now)
            self.rxRate = RateMeter(start: now)
        }

        func recordRttMs(_ sampleMs: Double) {
            let clamped = min(max(sampleMs, 0.1), 30_000.0)
            if let prev = rttMs {
                let diff = abs(clamped - prev)
                rttMs = (1.0 - LinkProfiler.rttAlpha) * prev + LinkProfiler.rttAlpha * clamped
                let prevJitter = jitterMs ?? 0.0
                jitterMs = (1.0 - LinkProfiler.rttAlpha) * prevJitter + LinkProfiler.rttAlpha * diff
            } else {
                rttMs = clamped
                jitterMs = 0.0
            }
        }

        private func defaultRttMs() -> Double {
            switch group {
            case "usb": return 2.0
            case "lan": return 10.0
            default: return 30.0
            }
        }

        func estimatedLatencyMs(now: TimeInterval) -> Double {
            let baseRtt = rttMs ?? defaultRttMs()
            let queued = Double(writer?.queuedBytes ?? 0)
            let bps = Double(max(1_000_000, txRate.bytesPerSec(now: now)))
            return baseRtt + (queued * 1000.0) / bps
        }

        func streamScore(now: TimeInterval) -> Double {
            estimatedLatencyMs(now: now) + (jitterMs ?? 0.0) * 1.5
        }

        func toPathInfo(now: TimeInterval) -> PathInfo {
            PathInfo(
                transport: link.kind.wireName,
                group: group,
                healthy: healthy && link.isOpen,
                rttMs: rttMs.map { Int($0.rounded()) },
                jitterMs: jitterMs.map { Int($0.rounded()) },
                txBytesPerSec: txRate.bytesPerSec(now: now),
                rxBytesPerSec: rxRate.bytesPerSec(now: now),
                queuedBytes: writer?.queuedBytes ?? 0
            )
        }
    }

    private struct StreamAffinity {
        var linkId: UInt64
        var degradedSince: TimeInterval?
    }

    private let lock = NSLock()
    private var profiles: [UInt64: Profile] = [:]
    private var streamAffinity: [UInt32: StreamAffinity] = [:]
    private var streamGroupPin: [UInt32: String] = [:]

    func pinStreamGroup(_ streamId: UInt32, group: String) {
        guard !group.isEmpty else { return }
        lock.withLock {
            streamGroupPin[streamId] = group
        }
    }

    func addLink(_ link: FrameLink, writer: MultipathLinkWriter?, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        lock.withLock {
            profiles[link.linkId] = Profile(link: link, writer: writer, now: now)
        }
    }

    func removeLink(_ linkId: UInt64) {
        lock.withLock {
            _ = profiles.removeValue(forKey: linkId)
        }
    }

    var activeLinkCount: Int {
        lock.withLock { max(1, profiles.count) }
    }

    func setHealthy(_ linkId: UInt64, healthy: Bool) {
        lock.withLock {
            profiles[linkId]?.healthy = healthy
        }
    }

    func recordRttMs(_ linkId: UInt64, rttMs: Double) {
        lock.withLock {
            profiles[linkId]?.recordRttMs(rttMs)
        }
    }

    func recordTxAcked(_ linkId: UInt64, bytes: UInt64, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        lock.withLock {
            profiles[linkId]?.txRate.record(bytes, now: now)
        }
    }

    func recordRxDelivered(_ linkId: UInt64, bytes: UInt64, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        lock.withLock {
            profiles[linkId]?.rxRate.record(bytes, now: now)
        }
    }

    private func preferenceBonusMs(_ kind: TransportKind, prefer: [String]) -> Double {
        if prefer.first == physicalGroup(kind) { return -1.0 }
        return -Double(kind.priority) * 0.005
    }

    func selectLane0Link(
        prefer: [String] = [], forNewBusiness: Bool = false, now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> FrameLink? {
        lock.withLock {
            // New DATA/REQ/RESP obey the negotiated order. ACK and replay keep their latency-first routing.
            let orderedFamilies = forNewBusiness ? prefer : []
            var best = (Int.max, Double.infinity)
            var bestLink: FrameLink?
            for p in profiles.values where p.healthy && p.link.isOpen {
                let kind = p.link.kind
                let rank = kind.policyFamily.flatMap { orderedFamilies.firstIndex(of: $0) } ?? Int.max
                let score = p.estimatedLatencyMs(now: now) + preferenceBonusMs(kind, prefer: forNewBusiness ? [] : prefer)
                if (rank, score) < best {
                    best = (rank, score)
                    bestLink = p.link
                }
            }
            return bestLink ?? profiles.values.first(where: { $0.link.isOpen })?.link
        }
    }

    func selectStreamLink(
        streamId: UInt32,
        prefer: [String] = [],
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> (FrameLink, Bool)? {
        lock.withLock {
            guard !profiles.isEmpty else { return nil }
            let pinnedGroup = streamGroupPin[streamId]
            var scored: [(link: FrameLink, group: String, score: Double, healthy: Bool)] = []
            scored.reserveCapacity(profiles.count)
            for p in profiles.values where p.link.isOpen {
                let score = max(0.1, p.streamScore(now: now) + preferenceBonusMs(p.link.kind, prefer: prefer))
                scored.append((p.link, p.group, score, p.healthy))
            }
            let pinnedBest: (link: FrameLink, group: String, score: Double, healthy: Bool)? = if let pinnedGroup {
                scored.filter({ $0.healthy && $0.group == pinnedGroup }).min(by: { $0.score < $1.score })
            } else {
                nil
            }
            guard let best = pinnedBest
                ?? scored.filter({ $0.healthy }).min(by: { $0.score < $1.score })
                ?? scored.min(by: { $0.score < $1.score }) else {
                return nil
            }
            if var aff = streamAffinity[streamId] {
                if let cur = scored.first(where: { $0.link.linkId == aff.linkId }), cur.healthy {
                    if let pinnedGroup {
                        if cur.group != pinnedGroup && best.group == pinnedGroup {
                            aff.linkId = best.link.linkId
                            aff.degradedSince = nil
                            streamAffinity[streamId] = aff
                            return (best.link, true)
                        }
                        return (cur.link, false)
                    }
                    if best.link.linkId != aff.linkId && best.score < cur.score * Self.hysteresisImprovementRatio {
                        let since = aff.degradedSince ?? now
                        aff.degradedSince = since
                        if now - since >= Self.hysteresisDurationSec {
                            aff.linkId = best.link.linkId
                            aff.degradedSince = nil
                            streamAffinity[streamId] = aff
                            return (best.link, true)
                        }
                        streamAffinity[streamId] = aff
                    } else {
                        aff.degradedSince = nil
                        streamAffinity[streamId] = aff
                    }
                    return (cur.link, false)
                }
                aff.linkId = best.link.linkId
                aff.degradedSince = nil
                streamAffinity[streamId] = aff
                return (best.link, true)
            }
            streamAffinity[streamId] = StreamAffinity(linkId: best.link.linkId, degradedSince: nil)
            return (best.link, false)
        }
    }

    func removeStream(_ streamId: UInt32) {
        lock.withLock {
            _ = streamAffinity.removeValue(forKey: streamId)
            _ = streamGroupPin.removeValue(forKey: streamId)
        }
    }

    func groupQueuedBytes(_ group: String) -> UInt64 {
        lock.withLock {
            var minQ: UInt64? = nil
            for p in profiles.values where p.healthy && p.link.isOpen && p.group == group {
                let q = p.writer?.queuedBytes ?? 0
                minQ = minQ.map { min($0, q) } ?? q
            }
            return minQ ?? 0
        }
    }

    func groupLinkIds(_ group: String) -> [UInt64] {
        lock.withLock {
            profiles.values.filter { $0.healthy && $0.link.isOpen && $0.group == group }.map(\.link.linkId)
        }
    }

    func pathInfos(prefer: [String] = [], now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> [PathInfo] {
        lock.withLock {
            let items: [(healthy: Bool, bonus: Double, info: PathInfo)] = profiles.values.map { p in
                (p.healthy && p.link.isOpen, preferenceBonusMs(p.link.kind, prefer: prefer), p.toPathInfo(now: now))
            }
            return items.sorted { a, b in
                if a.healthy != b.healthy { return a.healthy && !b.healthy }
                if a.bonus != b.bonus { return a.bonus < b.bonus }
                return a.info.transport < b.info.transport
            }.map(\.info)
        }
    }

    func reset() {
        lock.withLock {
            profiles.removeAll()
            streamAffinity.removeAll()
            streamGroupPin.removeAll()
        }
    }
}

internal struct MultipathAckResult {
    let freed: Int
    let ackedBytesByLink: [(UInt64, UInt64)]
    let rttSamplesByLink: [(UInt64, Double)]
    let finishedStreamId: UInt32?
}

internal struct MultipathInboundResult {
    let ready: [Frame]
    let deliveredBytes: UInt64
    let hasImmediateAck: Bool
    let hasPendingPeriodicAck: Bool
}

internal final class MultipathReliableState: @unchecked Sendable {
    private struct SentMeta {
        let seq: UInt64
        var sentAt: TimeInterval
        var linkId: UInt64
        let bytes: UInt64
        var retransmitted: Bool = false
    }

    private final class DomainTx {
        let session: ReliableSession
        var sentMeta: [SentMeta] = []
        var sentMetaHead = 0
        var closedSeq: UInt64?
        var lastLinkId: UInt64?

        init(maxReplayBytes: Int) {
            self.session = ReliableSession(maxReplayBytes: maxReplayBytes)
        }

        func stampAndRecord(_ frame: Frame, linkId: UInt64, now: TimeInterval) -> Frame {
            let isClose = frame.type == .streamClose
            let bytes = frameAccountedBytes(frame)
            let sequenced = session.stampAndRecord(frame)
            if isClose { closedSeq = sequenced.seq }
            lastLinkId = linkId
            sentMeta.append(SentMeta(seq: sequenced.seq, sentAt: now, linkId: linkId, bytes: bytes))
            return sequenced
        }

        func onAck(_ ackSeq: UInt64, now: TimeInterval) -> (Int, [(UInt64, UInt64)], [(UInt64, Double)], [UInt64]) {
            let freed = session.onAck(ackSeq)
            var bytesOut: [(UInt64, UInt64)] = []
            var rttsOut: [(UInt64, Double)] = []
            var ackedLinks: [UInt64] = []
            while sentMetaHead < sentMeta.count && sentMeta[sentMetaHead].seq <= ackSeq {
                let meta = sentMeta[sentMetaHead]
                sentMetaHead += 1
                if !ackedLinks.contains(meta.linkId) {
                    ackedLinks.append(meta.linkId)
                }
                if !meta.retransmitted {
                    bytesOut.append((meta.linkId, meta.bytes))
                    let rttMs = max(0.1, (now - meta.sentAt) * 1000.0)
                    rttsOut.append((meta.linkId, rttMs))
                }
            }
            if sentMetaHead == sentMeta.count || (sentMetaHead >= 256 && sentMetaHead >= sentMeta.count / 2) {
                sentMeta.removeFirst(sentMetaHead)
                sentMetaHead = 0
            }
            return (freed, bytesOut, rttsOut, ackedLinks)
        }

        func prepareReplay(remoteLastRxSeq: UInt64) -> Int {
            let count = session.prepareReplay(remoteLastRxSeq: remoteLastRxSeq)
            let acked = session.ackedSeq
            while sentMetaHead < sentMeta.count && sentMeta[sentMetaHead].seq <= acked {
                sentMetaHead += 1
            }
            sentMeta.removeFirst(sentMetaHead)
            sentMetaHead = 0
            for i in sentMeta.indices {
                sentMeta[i].retransmitted = true
            }
            return count
        }

        func recordReplaySent(seq: UInt64, linkId: UInt64, now: TimeInterval) {
            lastLinkId = linkId
            for i in sentMetaHead..<sentMeta.count {
                if sentMeta[i].seq == seq {
                    sentMeta[i].linkId = linkId
                    sentMeta[i].sentAt = now
                    sentMeta[i].retransmitted = true
                    break
                }
            }
        }

        var isDoneAndAcked: Bool {
            guard let c = closedSeq else { return false }
            return session.ackedSeq >= c && session.unackedCount == 0
        }

        func hasUnacked(onLink linkId: UInt64) -> Bool {
            for i in sentMetaHead..<sentMeta.count where sentMeta[i].linkId == linkId {
                return true
            }
            return lastLinkId == linkId && session.unackedCount > 0
        }

        func probeOldestUnacked() -> Int {
            let queued = session.probeOldestUnacked()
            if queued > 0 {
                for i in sentMetaHead..<sentMeta.count {
                    sentMeta[i].retransmitted = true
                }
            }
            return queued
        }

        var oldestSentLinkId: UInt64? {
            sentMetaHead < sentMeta.count ? sentMeta[sentMetaHead].linkId : lastLinkId
        }
    }

    private static let maxRecentlyClosedStreams = 256
    private static let closedStreamTtlSec: TimeInterval = 60.0

    private let lock = NSLock()
    private var maxReplayBytes: Int
    private var maxReorderBytes: Int
    private var lane0Tx: DomainTx
    private var streamTx: [UInt32: DomainTx] = [:]
    private var lane0Rx: ReliableSession
    private var streamRx: [UInt32: ReliableSession] = [:]
    private var recentlyClosedStreams: [UInt32: (UInt64, TimeInterval)] = [:]
    private var linkLastAckUptime: [UInt64: TimeInterval] = [:]
    private var immediateAcks: [UInt32: (UInt64, UInt64?)] = [:]
    private var domainLastRxLink: [UInt32: UInt64] = [:]
    let reqDedup = ReqDedupCache()

    init(
        maxReplayBytes: Int = ReliableSession.defaultReplayMaxBytes,
        maxReorderBytes: Int = ReliableSession.maxReorderBufferBytes
    ) {
        let replayCap = max(64 * 1024, maxReplayBytes)
        let reorderCap = max(1024, maxReorderBytes)
        self.maxReplayBytes = replayCap
        self.maxReorderBytes = reorderCap
        self.lane0Tx = DomainTx(maxReplayBytes: replayCap)
        self.lane0Rx = ReliableSession(maxReplayBytes: replayCap, maxReorderBufferBytes: reorderCap)
    }

    func updateMaxReplayBytes(_ bytes: Int) {
        lock.withLock {
            let cap = max(64 * 1024, bytes)
            maxReplayBytes = cap
            lane0Tx.session.updateMaxReplayBytes(cap)
            for dom in streamTx.values { dom.session.updateMaxReplayBytes(cap) }
        }
    }

    func updateMaxReorderBytes(_ bytes: Int) {
        lock.withLock {
            let cap = max(1024, bytes)
            maxReorderBytes = cap
            lane0Rx.updateMaxReorderBufferBytes(cap)
            for rx in streamRx.values { rx.updateMaxReorderBufferBytes(cap) }
        }
    }

    var activeStreamRxCount: Int {
        lock.withLock { streamRx.count }
    }

    var totalUnackedBytes: Int {
        lock.withLock { totalUnackedBytesLocked }
    }

    private var totalUnackedBytesLocked: Int {
        var total = lane0Tx.session.unackedBytes
        for dom in streamTx.values { total += dom.session.unackedBytes }
        return total
    }

    var unackedCount: Int {
        lock.withLock {
            var total = lane0Tx.session.unackedCount
            for dom in streamTx.values { total += dom.session.unackedCount }
            return total
        }
    }

    func linkUnackedBytes(_ linkIds: [UInt64]) -> UInt64 {
        guard !linkIds.isEmpty else { return 0 }
        return lock.withLock {
            var total: UInt64 = 0
            for dom in streamTx.values {
                for i in dom.sentMetaHead..<dom.sentMeta.count {
                    let m = dom.sentMeta[i]
                    if linkIds.contains(m.linkId) {
                        total &+= m.bytes
                    }
                }
            }
            return total
        }
    }

    func canSend(_ frame: Frame, highPriority: Bool, activeLinks: Int = 1) -> Bool {
        guard frame.isReliableBusinessFrame else { return true }
        return lock.withLock {
            let domain = frameDomain(frame)
            if domain == 0 {
                return lane0Tx.session.canSend(frame, highPriority: highPriority)
            }
            let total = totalUnackedBytesLocked
            if total == 0 { return true }
            let cost = max(1, frame.payload.count + frame.header.count)
            let totalCap = maxReplayBytes * max(1, activeLinks)
            if total + cost > totalCap { return false }
            return streamTx[domain]?.session.canSend(frame, highPriority: false) ?? true
        }
    }

    func stampAndRecord(_ frame: Frame, linkId: UInt64, now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> Frame {
        lock.withLock {
            guard frame.isReliableBusinessFrame else { return frame }
            let domain = frameDomain(frame)
            if domain == 0 {
                return lane0Tx.stampAndRecord(frame, linkId: linkId, now: now)
            }
            let dom = streamTx[domain] ?? {
                let created = DomainTx(maxReplayBytes: maxReplayBytes)
                streamTx[domain] = created
                return created
            }()
            return dom.stampAndRecord(frame, linkId: linkId, now: now)
        }
    }

    func streamAcknowledgedSequence(_ streamId: UInt32) -> UInt64 {
        lock.withLock { streamTx[streamId]?.session.ackedSeq ?? 0 }
    }

    func onAck(domain: UInt32, ackSeq: UInt64, now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> MultipathAckResult {
        lock.withLock {
            if domain == 0 {
                let (freed, bytes, rtts, ackedLinks) = lane0Tx.onAck(ackSeq, now: now)
                if freed > 0 {
                    for lid in ackedLinks { linkLastAckUptime[lid] = now }
                }
                return MultipathAckResult(freed: freed, ackedBytesByLink: bytes, rttSamplesByLink: rtts, finishedStreamId: nil)
            }
            guard let dom = streamTx[domain] else {
                return MultipathAckResult(freed: 0, ackedBytesByLink: [], rttSamplesByLink: [], finishedStreamId: nil)
            }
            let (freed, bytes, rtts, ackedLinks) = dom.onAck(ackSeq, now: now)
            if freed > 0 {
                for lid in ackedLinks { linkLastAckUptime[lid] = now }
            }
            let finished: UInt32?
            if dom.isDoneAndAcked {
                streamTx.removeValue(forKey: domain)
                finished = domain
            } else {
                finished = nil
            }
            return MultipathAckResult(freed: freed, ackedBytesByLink: bytes, rttSamplesByLink: rtts, finishedStreamId: finished)
        }
    }

    private func recordClosedStreamLocked(domain: UInt32, finalSeq: UInt64, now: TimeInterval) {
        if recentlyClosedStreams.count >= Self.maxRecentlyClosedStreams {
            recentlyClosedStreams = recentlyClosedStreams.filter { now - $0.value.1 <= Self.closedStreamTtlSec }
            while recentlyClosedStreams.count >= Self.maxRecentlyClosedStreams,
                  let oldest = recentlyClosedStreams.min(by: { $0.value.1 < $1.value.1 }) {
                recentlyClosedStreams.removeValue(forKey: oldest.key)
            }
        }
        recentlyClosedStreams[domain] = (finalSeq, now)
    }

    func onInboundFrame(_ frame: Frame, linkId: UInt64? = nil) -> MultipathInboundResult {
        lock.withLock {
            let domain = frameDomain(frame)
            if domain == 0 {
                if let linkId {
                    domainLastRxLink[0] = linkId
                }
                let (ready, ackNow) = lane0Rx.onInboundFrame(frame)
                if ackNow { queueImmediateAckLocked(domain: 0, seq: lane0Rx.lastContiguousSeq, preferredLinkId: linkId) }
                let bytes = ready.reduce(UInt64(0)) { $0 &+ frameAccountedBytes($1) }
                return MultipathInboundResult(
                    ready: ready,
                    deliveredBytes: bytes,
                    hasImmediateAck: !immediateAcks.isEmpty,
                    hasPendingPeriodicAck: hasPendingPeriodicAckLocked
                )
            }
            let now = ProcessInfo.processInfo.systemUptime
            if let closed = recentlyClosedStreams[domain] {
                if now - closed.1 > Self.closedStreamTtlSec {
                    recentlyClosedStreams.removeValue(forKey: domain)
                } else if frame.hasSeq && frame.seq > 0 && frame.seq <= closed.0 {
                    queueImmediateAckLocked(domain: domain, seq: closed.0, preferredLinkId: linkId)
                    return MultipathInboundResult(
                        ready: [],
                        deliveredBytes: 0,
                        hasImmediateAck: !immediateAcks.isEmpty,
                        hasPendingPeriodicAck: hasPendingPeriodicAckLocked
                    )
                } else {
                    recentlyClosedStreams.removeValue(forKey: domain)
                }
            }
            if let linkId {
                domainLastRxLink[domain] = linkId
            }
            let rx = streamRx[domain] ?? {
                let created = ReliableSession(
                    maxReplayBytes: maxReplayBytes,
                    maxReorderBufferBytes: maxReorderBytes
                )
                streamRx[domain] = created
                return created
            }()
            let (ready, ackNow) = rx.onInboundFrame(frame)
            let seq = rx.lastContiguousSeq
            if ready.contains(where: { $0.type == .streamClose }) {
                streamRx.removeValue(forKey: domain)
                domainLastRxLink.removeValue(forKey: domain)
                recordClosedStreamLocked(domain: domain, finalSeq: seq, now: now)
                queueImmediateAckLocked(domain: domain, seq: seq, preferredLinkId: linkId)
            } else if ackNow {
                queueImmediateAckLocked(domain: domain, seq: seq, preferredLinkId: linkId)
            }
            let bytes = ready.reduce(UInt64(0)) { $0 &+ frameAccountedBytes($1) }
            return MultipathInboundResult(
                ready: ready,
                deliveredBytes: bytes,
                hasImmediateAck: !immediateAcks.isEmpty,
                hasPendingPeriodicAck: hasPendingPeriodicAckLocked
            )
        }
    }

    private func queueImmediateAckLocked(domain: UInt32, seq: UInt64, preferredLinkId: UInt64? = nil) {
        if let prev = immediateAcks[domain] {
            if seq >= prev.0 {
                immediateAcks[domain] = (seq, preferredLinkId ?? prev.1)
            }
        } else {
            immediateAcks[domain] = (seq, preferredLinkId)
        }
    }

    var hasImmediateAcks: Bool {
        lock.withLock { !immediateAcks.isEmpty }
    }

    func takeImmediateAcks() -> [(UInt32, UInt64, UInt64?)] {
        lock.withLock {
            guard !immediateAcks.isEmpty else { return [] }
            let sorted = immediateAcks.sorted { $0.key < $1.key }
            immediateAcks.removeAll()
            var out: [(UInt32, UInt64, UInt64?)] = []
            out.reserveCapacity(sorted.count)
            for (domain, pair) in sorted {
                let seq = pair.0
                if domain == 0 {
                    lane0Rx.markAckSent(seq)
                } else {
                    streamRx[domain]?.markAckSent(seq)
                }
                out.append((domain, seq, pair.1 ?? domainLastRxLink[domain]))
            }
            return out
        }
    }

    private var hasPendingPeriodicAckLocked: Bool {
        lane0Rx.hasPendingAck || streamRx.values.contains { $0.hasPendingAck }
    }

    var hasPendingPeriodicAck: Bool {
        lock.withLock { hasPendingPeriodicAckLocked }
    }

    func takePendingPeriodicAcks() -> [(UInt32, UInt64, UInt64?)] {
        lock.withLock {
            var out: [(UInt32, UInt64, UInt64?)] = []
            if let seq = lane0Rx.takePendingPeriodicAck() { out.append((0, seq, domainLastRxLink[0])) }
            for (sid, rx) in streamRx {
                if let seq = rx.takePendingPeriodicAck() { out.append((sid, seq, domainLastRxLink[sid])) }
            }
            return out
        }
    }

    var lane0RxSeq: UInt64 {
        lock.withLock { lane0Rx.lastContiguousSeq }
    }

    var streamRxSeqsWire: [String: UInt64] {
        lock.withLock {
            var out: [String: UInt64] = [:]
            for (sid, rx) in streamRx {
                let seq = rx.lastContiguousSeq
                if seq > 0 { out[String(sid)] = seq }
            }
            return out
        }
    }

    @discardableResult
    func prepareDomainReplayFromAcked(domain: UInt32) -> Int {
        lock.withLock {
            if domain == 0 {
                return lane0Tx.prepareReplay(remoteLastRxSeq: lane0Tx.session.ackedSeq)
            }
            guard let dom = streamTx[domain] else { return 0 }
            return dom.prepareReplay(remoteLastRxSeq: dom.session.ackedSeq)
        }
    }

    @discardableResult
    func prepareReplaysForEvictedLink(_ linkId: UInt64) -> Int {
        lock.withLock {
            linkLastAckUptime.removeValue(forKey: linkId)
            var total = 0
            if lane0Tx.hasUnacked(onLink: linkId) {
                total += lane0Tx.prepareReplay(remoteLastRxSeq: lane0Tx.session.ackedSeq)
            } else if lane0Tx.session.unackedCount > 0 {
                total += lane0Tx.probeOldestUnacked()
            }
            for dom in streamTx.values {
                if dom.hasUnacked(onLink: linkId) {
                    total += dom.prepareReplay(remoteLastRxSeq: dom.session.ackedSeq)
                } else if dom.session.unackedCount > 0 {
                    total += dom.probeOldestUnacked()
                }
            }
            return total
        }
    }

    @discardableResult
    func prepareAllReplays(lane0RemoteRx: UInt64, streamRemoteRx: [UInt32: UInt64]) -> Int {
        lock.withLock {
            var total = lane0Tx.prepareReplay(remoteLastRxSeq: lane0RemoteRx)
            for (sid, dom) in streamTx {
                let rx = streamRemoteRx[sid] ?? dom.session.ackedSeq
                total += dom.prepareReplay(remoteLastRxSeq: rx)
            }
            return total
        }
    }

    func queueAllImmediateAcks() {
        lock.withLock {
            let l0 = lane0Rx.lastContiguousSeq
            if l0 > 0 { queueImmediateAckLocked(domain: 0, seq: l0) }
            for (sid, rx) in streamRx {
                let seq = rx.lastContiguousSeq
                if seq > 0 { queueImmediateAckLocked(domain: sid, seq: seq) }
            }
        }
    }

    func popNextReplay(excluding blocked: Set<UInt32> = []) -> (UInt32, Frame)? {
        lock.withLock {
            if !blocked.contains(0), let f = lane0Tx.session.popReplay() { return (0, f) }
            let sids = streamTx.compactMap { !blocked.contains($0.key) && $0.value.session.hasPendingReplay ? $0.key : nil }.sorted()
            for sid in sids {
                if let f = streamTx[sid]?.session.popReplay() { return (sid, f) }
            }
            return nil
        }
    }

    func recordReplaySent(
        domain: UInt32,
        seq: UInt64,
        linkId: UInt64,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) {
        lock.withLock {
            if domain == 0 {
                lane0Tx.recordReplaySent(seq: seq, linkId: linkId, now: now)
            } else {
                streamTx[domain]?.recordReplaySent(seq: seq, linkId: linkId, now: now)
            }
        }
    }

    func acknowledgementProbe(for linkId: UInt64) -> Frame? {
        lock.withLock {
            if lane0Tx.oldestSentLinkId == linkId, let frame = lane0Tx.session.oldestUnacknowledgedFrame { return frame }
            for domain in streamTx.values where domain.oldestSentLinkId == linkId {
                if let frame = domain.session.oldestUnacknowledgedFrame { return frame }
            }
            return nil
        }
    }

    func stalledLinkIds(
        ackStallTimeoutMs: Double,
        activeLinkIds: Set<UInt64>,
        now: TimeInterval = ProcessInfo.processInfo.systemUptime
    ) -> [UInt64] {
        lock.withLock {
            var out: [UInt64] = []
            func check(_ dom: DomainTx) {
                if let dur = dom.session.stallDurationMs(), dur >= ackStallTimeoutMs,
                   let lid = dom.oldestSentLinkId, activeLinkIds.contains(lid), !out.contains(lid) {
                    if let lastLinkAck = linkLastAckUptime[lid],
                       (now - lastLinkAck) * 1000.0 < ackStallTimeoutMs {
                        return
                    }
                    out.append(lid)
                }
            }
            check(lane0Tx)
            for dom in streamTx.values { check(dom) }
            return out
        }
    }

    func reset() {
        lock.withLock {
            lane0Tx = DomainTx(maxReplayBytes: maxReplayBytes)
            streamTx.removeAll()
            lane0Rx = ReliableSession(maxReplayBytes: maxReplayBytes, maxReorderBufferBytes: maxReorderBytes)
            streamRx.removeAll()
            recentlyClosedStreams.removeAll()
            linkLastAckUptime.removeAll()
            immediateAcks.removeAll()
            domainLastRxLink.removeAll()
            reqDedup.reset()
        }
    }
}
