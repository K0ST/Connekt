import Foundation

/// Starvation-free dual-lane outbound frame scheduler for iOS/macOS `SessionManager`.
///
/// Separates control/RPC/small `DATA` traffic (`high`) from streams and large payloads (`bulk`),
/// serializes writes one frame at a time so small messages can jump ahead of queued 64 KiB chunks
/// without overflowing OS socket queues, and guarantees forward progress for bulk transfers via an
/// 8:1 burst-capped priority policy.
internal final class OutboundScheduler: @unchecked Sendable {
    static let defaultHighCapacity = 256
    static let defaultBulkCapacity = 32
    static let defaultPriorityPayloadThreshold = 16 * 1024
    static let defaultHighPriorityBurstLimit = 8
    static let maxWaitingEntries = 256
    static let maxWaitingBytes = 16 * 1024 * 1024

    internal enum StampAndSelectResult {
        case send(Frame, FrameLink)
        case replayFirst(Frame, FrameLink)
        case parkedInGrace
        case offline(String)
    }

    internal enum MultipathDispatchResult {
        case dispatched
        case requeueBulk
        case requeueAndDrain
        case offline(String)
    }

    private final class Entry: @unchecked Sendable {
        let entryId: UInt64
        let sessionEpoch: UInt64
        let frame: Frame
        let explicitLink: FrameLink?
        let completion: CheckedContinuation<Void, Error>?
        let shouldSend: (@Sendable () -> Bool)?

        init(
            entryId: UInt64,
            sessionEpoch: UInt64,
            frame: Frame,
            explicitLink: FrameLink?,
            completion: CheckedContinuation<Void, Error>?,
            shouldSend: (@Sendable () -> Bool)? = nil
        ) {
            self.entryId = entryId
            self.sessionEpoch = sessionEpoch
            self.frame = frame
            self.explicitLink = explicitLink
            self.completion = completion
            self.shouldSend = shouldSend
        }
    }

    private let highCapacity: Int
    private let bulkCapacity: Int
    private let priorityPayloadThreshold: Int
    private let highPriorityBurstLimit: Int
    private let selectLink: @Sendable () -> FrameLink?
    private let selectLinkForEpoch: (@Sendable (UInt64) -> FrameLink?)?
    private let stampAndSelectLink: (@Sendable (Frame, UInt64) -> StampAndSelectResult)?
    private let reliableSession: ReliableSession?
    private let isReliableMode: (@Sendable () -> Bool)?
    private let isMultipathMode: (@Sendable () -> Bool)?
    private let canSendMultipath: (@Sendable (Frame, Bool) -> Bool)?
    private let drainMultipathControl: (@Sendable () -> Set<UInt32>)?
    private let dispatchMultipathEntry: (@Sendable (Frame, UInt64, FrameLink?) -> MultipathDispatchResult)?
    private let isInGraceWindow: (@Sendable () -> Bool)?
    private let onLinkWriteFailed: (@Sendable (FrameLink, Error) -> Void)?

    private let lock = NSLock()
    private var running = false
    private var pumping = false
    private var wakeGeneration: UInt64 = 0
    private var sessionEpochValue: UInt64 = 1
    private var highStreak = 0
    private var nextId: UInt64 = 1
    private var immediateAckNeeded = false
    private var lastPeriodicAckFlushUptime: TimeInterval = 0
    private var highQueue: [Entry] = []
    private var bulkQueue: [Entry] = []
    private var waitingBytes = 0
    private var highSpaceWaiters: [Entry] = []
    private var bulkSpaceWaiters: [Entry] = []
    private var peakHighQueueCountValue = 0
    private var peakBulkQueueCountValue = 0

    init(
        highCapacity: Int = defaultHighCapacity,
        bulkCapacity: Int = defaultBulkCapacity,
        priorityPayloadThreshold: Int = defaultPriorityPayloadThreshold,
        highPriorityBurstLimit: Int = defaultHighPriorityBurstLimit,
        selectLink: @escaping @Sendable () -> FrameLink?,
        selectLinkForEpoch: (@Sendable (UInt64) -> FrameLink?)? = nil,
        stampAndSelectLink: (@Sendable (Frame, UInt64) -> StampAndSelectResult)? = nil,
        reliableSession: ReliableSession? = nil,
        isReliableMode: (@Sendable () -> Bool)? = nil,
        isMultipathMode: (@Sendable () -> Bool)? = nil,
        canSendMultipath: (@Sendable (Frame, Bool) -> Bool)? = nil,
        drainMultipathControl: (@Sendable () -> Set<UInt32>)? = nil,
        dispatchMultipathEntry: (@Sendable (Frame, UInt64, FrameLink?) -> MultipathDispatchResult)? = nil,
        isInGraceWindow: (@Sendable () -> Bool)? = nil,
        onLinkWriteFailed: (@Sendable (FrameLink, Error) -> Void)? = nil
    ) {
        self.highCapacity = max(1, highCapacity)
        self.bulkCapacity = max(1, bulkCapacity)
        self.priorityPayloadThreshold = priorityPayloadThreshold
        self.highPriorityBurstLimit = highPriorityBurstLimit
        self.selectLink = selectLink
        self.selectLinkForEpoch = selectLinkForEpoch
        self.stampAndSelectLink = stampAndSelectLink
        self.reliableSession = reliableSession
        self.isReliableMode = isReliableMode
        self.isMultipathMode = isMultipathMode
        self.canSendMultipath = canSendMultipath
        self.drainMultipathControl = drainMultipathControl
        self.dispatchMultipathEntry = dispatchMultipathEntry
        self.isInGraceWindow = isInGraceWindow
        self.onLinkWriteFailed = onLinkWriteFailed
    }

    var currentSessionEpoch: UInt64 {
        lock.withLock { sessionEpochValue }
    }

    var currentHighQueueCount: Int {
        lock.withLock { highQueue.count }
    }

    var currentBulkQueueCount: Int {
        lock.withLock { bulkQueue.count }
    }

    var currentHighWaiterCount: Int {
        lock.withLock { highSpaceWaiters.count }
    }

    var currentBulkWaiterCount: Int {
        lock.withLock { bulkSpaceWaiters.count }
    }

    var peakHighQueueCount: Int {
        lock.withLock { peakHighQueueCountValue }
    }

    var peakBulkQueueCount: Int {
        lock.withLock { peakBulkQueueCountValue }
    }

    func start() {
        lock.lock()
        running = true
        wakeGeneration &+= 1
        immediateAckNeeded = false
        lastPeriodicAckFlushUptime = 0
        peakHighQueueCountValue = 0
        peakBulkQueueCountValue = 0
        lock.unlock()
    }

    /// Wakes the pump loop (e.g. after ACK opens replay window, periodic ACK tick, or link attach).
    func triggerPump() {
        var shouldStart = false
        lock.lock()
        wakeGeneration &+= 1
        if running && !pumping {
            pumping = true
            shouldStart = true
        }
        lock.unlock()
        if shouldStart {
            spawnPump()
        }
    }

    /// Requests an immediate cumulative `ACK` frame on the active link.
    func requestImmediateAck() {
        var shouldStart = false
        lock.lock()
        wakeGeneration &+= 1
        immediateAckNeeded = true
        if running && !pumping {
            pumping = true
            shouldStart = true
        }
        lock.unlock()
        if shouldStart {
            spawnPump()
        }
    }

    /// Atomically advances `sessionEpoch`, clears `immediateAckNeeded`, and detaches all currently
    /// queued entries and waiting writers without resuming their continuations, returning a closure
    /// that fails them safely outside any caller lock.
    func detachPendingEntriesForFailure(reason: String, stopping: Bool = false) -> (@Sendable () -> Void) {
        let err = ConnektError(.peerOffline, reason)
        let pendingEntries: [Entry]

        lock.lock()
        if stopping { running = false }
        highStreak = 0
        sessionEpochValue &+= 1
        immediateAckNeeded = false
        pendingEntries = highQueue + bulkQueue + highSpaceWaiters + bulkSpaceWaiters
        highQueue.removeAll()
        bulkQueue.removeAll()
        waitingBytes = 0
        highSpaceWaiters.removeAll()
        bulkSpaceWaiters.removeAll()
        lock.unlock()

        return {
            for entry in pendingEntries {
                entry.completion?.resume(throwing: err)
            }
        }
    }

    /// Fails all currently queued entries and waiting writers (used when a session resume grace window expires).
    func failPendingEntries(reason: String) {
        detachPendingEntriesForFailure(reason: reason)()
    }

    func stop(reason: String = "ConnektClient stopped") {
        detachPendingEntriesForFailure(reason: reason, stopping: true)()
    }

    func isHighPriority(_ frame: Frame) -> Bool {
        switch frame.type {
        case .hello, .helloAck, .ping, .pong, .peerList, .ack:
            return true
        case .streamOpen, .streamChunk, .streamClose:
            return false
        case .data, .req, .resp:
            return frame.payload.count <= priorityPayloadThreshold
        }
    }

    /// Non-blocking enqueue for best-effort calls (`post`, heartbeats, upstream cancel).
    @discardableResult
    func enqueueBestEffort(
        _ frame: Frame,
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil,
        expectedEpoch: UInt64? = nil
    ) -> Bool {
        enqueueBestEffortBatch(
            [frame],
            forceHigh: forceHigh,
            forceBulk: forceBulk,
            explicitLink: explicitLink,
            expectedEpoch: expectedEpoch
        )
    }

    /// Atomic all-or-nothing non-blocking enqueue for a multi-frame batch (used by `OutboundStream.tryWrite`).
    /// Either every frame in `frames` is enqueued contiguously in order, or zero frames are enqueued and
    /// `false` is returned.
    @discardableResult
    func enqueueBestEffortBatch(
        _ frames: [Frame],
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil,
        expectedEpoch: UInt64? = nil
    ) -> Bool {
        for frame in frames {
            guard (try? frame.validateWireLimits()) != nil else {
                return false
            }
        }
        let useHigh = forceHigh || (!forceBulk && (frames.first.map { isHighPriority($0) } ?? false))
        var shouldStartPump = false

        lock.lock()
        guard running, expectedEpoch == nil || expectedEpoch == sessionEpochValue else {
            lock.unlock()
            return false
        }
        if frames.isEmpty {
            lock.unlock()
            return true
        }
        if useHigh {
            guard highQueue.count + frames.count <= highCapacity else {
                lock.unlock()
                return false
            }
            let epoch = sessionEpochValue
            for frame in frames {
                let id = nextId
                nextId &+= 1
                highQueue.append(Entry(entryId: id, sessionEpoch: epoch, frame: frame, explicitLink: explicitLink, completion: nil))
            }
            if highQueue.count > peakHighQueueCountValue {
                peakHighQueueCountValue = highQueue.count
            }
        } else {
            guard bulkQueue.count + frames.count <= bulkCapacity else {
                lock.unlock()
                return false
            }
            let epoch = sessionEpochValue
            for frame in frames {
                let id = nextId
                nextId &+= 1
                bulkQueue.append(Entry(entryId: id, sessionEpoch: epoch, frame: frame, explicitLink: explicitLink, completion: nil))
            }
            if bulkQueue.count > peakBulkQueueCountValue {
                peakBulkQueueCountValue = bulkQueue.count
            }
        }
        wakeGeneration &+= 1
        if !pumping {
            pumping = true
            shouldStartPump = true
        }
        lock.unlock()

        if shouldStartPump {
            spawnPump()
        }
        return true
    }

    /// Reliable suspending enqueue with strict lock-atomic capacity enforcement, lane-specific
    /// backpressure, cancellation support, optional pre-send validity guard, and write error propagation.
    func enqueueReliable(
        _ frame: Frame,
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil,
        expectedEpoch: UInt64? = nil,
        shouldSend: (@Sendable () -> Bool)? = nil
    ) async throws {
        try frame.validateWireLimits()
        try Task.checkCancellation()
        if let check = shouldSend, !check() {
            throw CancellationError()
        }

        let useHigh = forceHigh || (!forceBulk && isHighPriority(frame))
        let entryId: UInt64 = lock.withLock {
            let id = nextId
            nextId &+= 1
            return id
        }

        // Atomically check lane capacity and either enqueue directly or park in the FIFO waiter queue
        // under a single lock acquisition (eliminating any TOCTOU window across concurrent writers).
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                let preCheckExpired = shouldSend.map { !$0() } ?? false
                var shouldStartPump = false
                lock.lock()
                if Task.isCancelled || preCheckExpired {
                    lock.unlock()
                    cont.resume(throwing: CancellationError())
                    return
                }
                if !running {
                    lock.unlock()
                    cont.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not started"))
                    return
                }
                if let expectedEpoch, expectedEpoch != sessionEpochValue {
                    lock.unlock()
                    cont.resume(throwing: ConnektError(.peerOffline, "Hub session changed"))
                    return
                }
                let willWait = useHigh ? highQueue.count >= highCapacity : bulkQueue.count >= bulkCapacity
                if willWait {
                    let size = frame.payload.count + frame.header.count
                    guard highSpaceWaiters.count + bulkSpaceWaiters.count < Self.maxWaitingEntries,
                          size <= Self.maxWaitingBytes - waitingBytes else {
                        lock.unlock()
                        cont.resume(throwing: ConnektError(.queueFull, "Send queue is full"))
                        return
                    }
                    waitingBytes += size
                }
                let entry = Entry(
                    entryId: entryId,
                    sessionEpoch: sessionEpochValue,
                    frame: frame,
                    explicitLink: explicitLink,
                    completion: cont,
                    shouldSend: shouldSend
                )
                if useHigh {
                    if highQueue.count < highCapacity {
                        highQueue.append(entry)
                        wakeGeneration &+= 1
                        if highQueue.count > peakHighQueueCountValue {
                            peakHighQueueCountValue = highQueue.count
                        }
                        if !pumping {
                            pumping = true
                            shouldStartPump = true
                        }
                    } else {
                        highSpaceWaiters.append(entry)
                    }
                } else {
                    if bulkQueue.count < bulkCapacity {
                        bulkQueue.append(entry)
                        wakeGeneration &+= 1
                        if bulkQueue.count > peakBulkQueueCountValue {
                            peakBulkQueueCountValue = bulkQueue.count
                        }
                        if !pumping {
                            pumping = true
                            shouldStartPump = true
                        }
                    } else {
                        bulkSpaceWaiters.append(entry)
                    }
                }
                lock.unlock()

                if shouldStartPump {
                    spawnPump()
                }
            }
        } onCancel: { [weak self] in
            guard let self else { return }
            let removed: Entry?
            var shouldStartPump = false
            self.lock.lock()
            if useHigh {
                if let idx = self.highSpaceWaiters.firstIndex(where: { $0.entryId == entryId }) {
                    let waiter = self.highSpaceWaiters.remove(at: idx)
                    self.waitingBytes -= waiter.frame.header.count + waiter.frame.payload.count
                    removed = waiter
                } else if let idx = self.highQueue.firstIndex(where: { $0.entryId == entryId }) {
                    removed = self.highQueue.remove(at: idx)
                    self.promoteNextWaiterLocked(useHigh: true)
                    self.wakeGeneration &+= 1
                    if self.running && !self.pumping && !self.highQueue.isEmpty {
                        self.pumping = true
                        shouldStartPump = true
                    }
                } else {
                    removed = nil
                }
            } else {
                if let idx = self.bulkSpaceWaiters.firstIndex(where: { $0.entryId == entryId }) {
                    let waiter = self.bulkSpaceWaiters.remove(at: idx)
                    self.waitingBytes -= waiter.frame.header.count + waiter.frame.payload.count
                    removed = waiter
                } else if let idx = self.bulkQueue.firstIndex(where: { $0.entryId == entryId }) {
                    removed = self.bulkQueue.remove(at: idx)
                    self.promoteNextWaiterLocked(useHigh: false)
                    self.wakeGeneration &+= 1
                    if self.running && !self.pumping && !self.bulkQueue.isEmpty {
                        self.pumping = true
                        shouldStartPump = true
                    }
                } else {
                    removed = nil
                }
            }
            self.lock.unlock()
            if shouldStartPump {
                self.spawnPump()
            }
            removed?.completion?.resume(throwing: CancellationError())
        }
    }

    private func promoteNextWaiterLocked(useHigh: Bool) {
        if useHigh {
            while highQueue.count < highCapacity && !highSpaceWaiters.isEmpty {
                let waiter = highSpaceWaiters.removeFirst()
                waitingBytes -= waiter.frame.header.count + waiter.frame.payload.count
                highQueue.append(waiter)
                if highQueue.count > peakHighQueueCountValue {
                    peakHighQueueCountValue = highQueue.count
                }
            }
        } else {
            while bulkQueue.count < bulkCapacity && !bulkSpaceWaiters.isEmpty {
                let waiter = bulkSpaceWaiters.removeFirst()
                waitingBytes -= waiter.frame.header.count + waiter.frame.payload.count
                bulkQueue.append(waiter)
                if bulkQueue.count > peakBulkQueueCountValue {
                    peakBulkQueueCountValue = bulkQueue.count
                }
            }
        }
    }

    private func spawnPump() {
        Task { [weak self] in
            await self?.pumpLoop()
        }
    }

    private enum PumpWork {
        case stop
        case retry
        case sendAck(UInt64, UInt64)
        case sendReplay(Frame, UInt64)
        case sendEntry(Entry)
    }

    private func resolveLink(forEpoch epoch: UInt64) -> FrameLink? {
        if let selectForEpoch = selectLinkForEpoch {
            return selectForEpoch(epoch)
        }
        guard currentSessionEpoch == epoch else { return nil }
        return selectLink()
    }

    private func pumpLoop() async {
        var blockedDomains = Set<UInt32>()
        var lastGeneration: UInt64?
        while true {
            let gen = lock.withLock { wakeGeneration }
            if lastGeneration != gen {
                blockedDomains.removeAll(keepingCapacity: true)
                lastGeneration = gen
            }
            let reliableActive = (reliableSession != nil) && (isReliableMode?() ?? false)
            let multipathActive = reliableActive && (isMultipathMode?() ?? false)
            let hasActiveLink = selectLink() != nil
            let inGrace = reliableActive && !hasActiveLink && (isInGraceWindow?() ?? false)
            let replayBlocked = (multipathActive && hasActiveLink) ? (drainMultipathControl?() ?? []) : []

            let work = nextPumpWork(
                expectedGeneration: gen,
                reliableActive: reliableActive,
                multipathActive: multipathActive,
                blockedDomains: blockedDomains.union(replayBlocked),
                hasActiveLink: hasActiveLink,
                inGrace: inGrace
            )

            switch work {
            case .stop:
                return

            case .retry:
                continue

            case .sendAck(let ackSeq, let ackEpoch):
                guard let target = resolveLink(forEpoch: ackEpoch) else {
                    lock.withLock {
                        if sessionEpochValue == ackEpoch {
                            immediateAckNeeded = true
                        }
                    }
                    continue
                }
                do {
                    try await target.sendFrameAsync(Frame.ack(ackSeq))
                } catch {
                    lock.withLock {
                        if sessionEpochValue == ackEpoch {
                            immediateAckNeeded = true
                        }
                    }
                    onLinkWriteFailed?(target, error)
                }

            case .sendReplay(let replayFrame, let replayEpoch):
                guard let target = resolveLink(forEpoch: replayEpoch) else {
                    if currentSessionEpoch == replayEpoch, let rs = reliableSession {
                        rs.prepareReplay(remoteLastRxSeq: rs.ackedSeq)
                    }
                    continue
                }
                do {
                    try await target.sendFrameAsync(replayFrame)
                } catch {
                    onLinkWriteFailed?(target, error)
                }

            case .sendEntry(let entry):
                if let check = entry.shouldSend, !check() {
                    entry.completion?.resume(throwing: CancellationError())
                    continue
                }
                if entry.sessionEpoch != currentSessionEpoch {
                    entry.completion?.resume(throwing: ConnektError(.peerOffline, "Hub session expired; reconnected with fresh session"))
                    continue
                }

                if multipathActive, let dispatch = dispatchMultipathEntry {
                    switch dispatch(entry.frame, entry.sessionEpoch, entry.explicitLink) {
                    case .dispatched:
                        entry.completion?.resume()
                    case .requeueBulk:
                        blockedDomains.insert(frameDomain(entry.frame))
                        lock.withLock { bulkQueue.insert(entry, at: 0) }
                    case .requeueAndDrain:
                        lock.withLock {
                            bulkQueue.insert(entry, at: 0)
                            wakeGeneration &+= 1
                        }
                    case .offline(let reason):
                        entry.completion?.resume(throwing: ConnektError(.peerOffline, reason))
                    }
                    continue
                }

                if let explicit = entry.explicitLink {
                    do {
                        try await explicit.sendFrameAsync(entry.frame)
                        entry.completion?.resume()
                    } catch {
                        entry.completion?.resume(throwing: error)
                    }
                    continue
                }

                if reliableActive, let rs = reliableSession, entry.frame.isReliableBusinessFrame {
                    await sendReliable(entry, session: rs)
                    continue
                }

                guard let target = resolveLink(forEpoch: entry.sessionEpoch) else {
                    entry.completion?.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not connected"))
                    continue
                }

                do {
                    try await target.sendFrameAsync(entry.frame)
                    entry.completion?.resume()
                } catch {
                    entry.completion?.resume(throwing: error)
                }
            }
        }
    }

    // A link can be replaced after dequeue. Keep the unnumbered entry local while
    // replay drains, then revalidate the session and select the link again.
    private func sendReliable(_ entry: Entry, session rs: ReliableSession) async {
        while true {
            let outcome: StampAndSelectResult
            if let atomicStampAndSelect = stampAndSelectLink {
                outcome = atomicStampAndSelect(entry.frame, entry.sessionEpoch)
            } else if entry.sessionEpoch != currentSessionEpoch {
                outcome = .offline("Hub session expired; reconnected with fresh session")
            } else if let target = selectLink() {
                if let replay = rs.popReplay() {
                    outcome = .replayFirst(replay, target)
                } else {
                    outcome = .send(rs.stampAndRecord(entry.frame), target)
                }
            } else if isInGraceWindow?() ?? false {
                _ = rs.stampAndRecord(entry.frame)
                rs.prepareReplay(remoteLastRxSeq: rs.ackedSeq)
                outcome = .parkedInGrace
            } else {
                outcome = .offline("ConnektClient is not connected")
            }

            switch outcome {
            case .replayFirst(let replay, let target):
                do {
                    try await target.sendFrameAsync(replay)
                } catch {
                    onLinkWriteFailed?(target, error)
                }
                if let check = entry.shouldSend, !check() {
                    entry.completion?.resume(throwing: CancellationError())
                    return
                }
                continue
            case .parkedInGrace:
                entry.completion?.resume()
            case .offline(let reason):
                entry.completion?.resume(throwing: ConnektError(.peerOffline, reason))
            case .send(let stamped, let target):
                do {
                    try await target.sendFrameAsync(stamped)
                    entry.completion?.resume()
                } catch {
                    onLinkWriteFailed?(target, error)
                    // Only treat write failure as safely retained for replay if we are STILL
                    // in the exact same session epoch (i.e. no Hub restart/reset wiped `rs`).
                    let stillAlive = (resolveLink(forEpoch: entry.sessionEpoch) != nil || (isInGraceWindow?() ?? false))
                        && currentSessionEpoch == entry.sessionEpoch
                    if stillAlive {
                        entry.completion?.resume()
                    } else {
                        entry.completion?.resume(throwing: error)
                    }
                }
            }
            return
        }
    }

    private func nextPumpWork(
        expectedGeneration: UInt64,
        reliableActive: Bool,
        multipathActive: Bool,
        blockedDomains: Set<UInt32>,
        hasActiveLink: Bool,
        inGrace: Bool
    ) -> PumpWork {
        lock.lock()
        defer { lock.unlock() }

        guard running else {
            pumping = false
            return .stop
        }

        // Link and grace are sampled outside this lock. A reconnect can leave a mixed
        // snapshot (no link, no grace) that would skip replay and dequeue fresh data.
        if wakeGeneration != expectedGeneration && (!hasActiveLink || !reliableActive) {
            return .retry
        }
        if inGrace {
            pumping = false
            return .stop
        }

        if reliableActive, !multipathActive, hasActiveLink, let rs = reliableSession {
            let epoch = sessionEpochValue
            let now = ProcessInfo.processInfo.systemUptime
            if immediateAckNeeded {
                immediateAckNeeded = false
                let seq = rs.lastContiguousSeq
                rs.markAckSent(seq)
                lastPeriodicAckFlushUptime = now
                return .sendAck(seq, epoch)
            }
            if rs.hasPendingAck {
                if lastPeriodicAckFlushUptime == 0 {
                    lastPeriodicAckFlushUptime = now
                } else if (now - lastPeriodicAckFlushUptime) * 1000.0 >= Double(ReliableSession.ackFlushIntervalMs) {
                    if let seq = rs.takePendingPeriodicAck() {
                        lastPeriodicAckFlushUptime = now
                        return .sendAck(seq, epoch)
                    }
                }
            }
            if let replayFrame = rs.popReplay() {
                return .sendReplay(replayFrame, epoch)
            }
        }

        func canSend(_ entry: Entry?, highPriority: Bool) -> Bool {
            guard let entry else { return false }
            guard reliableActive else { return true }
            if multipathActive {
                if !highPriority && blockedDomains.contains(frameDomain(entry.frame)) { return false }
                return canSendMultipath?(entry.frame, highPriority) ?? true
            }
            guard let reliableSession else { return true }
            return reliableSession.canSend(entry.frame, highPriority: highPriority)
        }
        // Only the oldest queued frame in each stream can be dispatched.
        var seen = Set<UInt32>()
        let bulkIndex: Int?
        if multipathActive {
            bulkIndex = bulkQueue.indices.first { i in
                seen.insert(frameDomain(bulkQueue[i].frame)).inserted && canSend(bulkQueue[i], highPriority: false)
            }
        } else {
            bulkIndex = canSend(bulkQueue.first, highPriority: false) ? 0 : nil
        }
        let canHigh = canSend(highQueue.first, highPriority: true)

        // 1. Anti-starvation: after burstLimit consecutive high frames, yield 1 slot to waiting bulk.
        if let bulkIndex, highPriorityBurstLimit > 0 && highStreak >= highPriorityBurstLimit {
            let entry = bulkQueue.remove(at: bulkIndex)
            highStreak = 0
            promoteNextWaiterLocked(useHigh: false)
            return .sendEntry(entry)
        }

        // 2. Express fast path: prefer high-priority lane whenever available.
        if canHigh {
            let entry = highQueue.removeFirst()
            highStreak += 1
            promoteNextWaiterLocked(useHigh: true)
            return .sendEntry(entry)
        }

        // 3. Bulk lane: drain immediately when high lane is empty.
        if let bulkIndex {
            let entry = bulkQueue.remove(at: bulkIndex)
            highStreak = 0
            promoteNextWaiterLocked(useHigh: false)
            return .sendEntry(entry)
        }

        // If a wake/enqueue/ACK occurred after we snapshotted external link/grace state, re-read before stopping.
        if wakeGeneration != expectedGeneration {
            return .retry
        }

        highStreak = 0
        pumping = false
        return .stop
    }
}
