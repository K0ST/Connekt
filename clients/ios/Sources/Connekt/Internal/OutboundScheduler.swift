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

    private final class Entry: @unchecked Sendable {
        let entryId: UInt64
        let frame: Frame
        let explicitLink: FrameLink?
        let completion: CheckedContinuation<Void, Error>?
        let shouldSend: (@Sendable () -> Bool)?

        init(
            entryId: UInt64,
            frame: Frame,
            explicitLink: FrameLink?,
            completion: CheckedContinuation<Void, Error>?,
            shouldSend: (@Sendable () -> Bool)? = nil
        ) {
            self.entryId = entryId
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
    private let reliableSession: ReliableSession?
    private let isReliableMode: (@Sendable () -> Bool)?
    private let isInGraceWindow: (@Sendable () -> Bool)?
    private let onLinkWriteFailed: (@Sendable (FrameLink, Error) -> Void)?

    private let lock = NSLock()
    private var running = false
    private var pumping = false
    private var highStreak = 0
    private var nextId: UInt64 = 1
    private var immediateAckNeeded = false
    private var lastPeriodicAckFlushUptime: TimeInterval = 0
    private var highQueue: [Entry] = []
    private var bulkQueue: [Entry] = []
    private var highSpaceWaiters: [(UInt64, CheckedContinuation<Void, Error>)] = []
    private var bulkSpaceWaiters: [(UInt64, CheckedContinuation<Void, Error>)] = []

    init(
        highCapacity: Int = defaultHighCapacity,
        bulkCapacity: Int = defaultBulkCapacity,
        priorityPayloadThreshold: Int = defaultPriorityPayloadThreshold,
        highPriorityBurstLimit: Int = defaultHighPriorityBurstLimit,
        selectLink: @escaping @Sendable () -> FrameLink?,
        reliableSession: ReliableSession? = nil,
        isReliableMode: (@Sendable () -> Bool)? = nil,
        isInGraceWindow: (@Sendable () -> Bool)? = nil,
        onLinkWriteFailed: (@Sendable (FrameLink, Error) -> Void)? = nil
    ) {
        self.highCapacity = max(1, highCapacity)
        self.bulkCapacity = max(1, bulkCapacity)
        self.priorityPayloadThreshold = priorityPayloadThreshold
        self.highPriorityBurstLimit = highPriorityBurstLimit
        self.selectLink = selectLink
        self.reliableSession = reliableSession
        self.isReliableMode = isReliableMode
        self.isInGraceWindow = isInGraceWindow
        self.onLinkWriteFailed = onLinkWriteFailed
    }

    func start() {
        lock.lock()
        running = true
        immediateAckNeeded = false
        lastPeriodicAckFlushUptime = 0
        lock.unlock()
    }

    /// Wakes the pump loop (e.g. after ACK opens replay window, periodic ACK tick, or link attach).
    func triggerPump() {
        var shouldStart = false
        lock.lock()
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

    /// Fails all currently queued entries (used when a session resume grace window expires).
    func failPendingEntries(reason: String) {
        let err = ConnektError(.peerOffline, reason)
        let pendingEntries: [Entry]
        let waiters: [(UInt64, CheckedContinuation<Void, Error>)]

        lock.lock()
        pendingEntries = highQueue + bulkQueue
        highQueue.removeAll()
        bulkQueue.removeAll()
        waiters = highSpaceWaiters + bulkSpaceWaiters
        highSpaceWaiters.removeAll()
        bulkSpaceWaiters.removeAll()
        lock.unlock()

        for (_, waiter) in waiters {
            waiter.resume(throwing: err)
        }
        for entry in pendingEntries {
            entry.completion?.resume(throwing: err)
        }
    }

    func stop(reason: String = "ConnektClient stopped") {
        let err = ConnektError(.peerOffline, reason)
        let pendingEntries: [Entry]
        let waiters: [(UInt64, CheckedContinuation<Void, Error>)]

        lock.lock()
        running = false
        highStreak = 0
        immediateAckNeeded = false
        pendingEntries = highQueue + bulkQueue
        highQueue.removeAll()
        bulkQueue.removeAll()
        waiters = highSpaceWaiters + bulkSpaceWaiters
        highSpaceWaiters.removeAll()
        bulkSpaceWaiters.removeAll()
        lock.unlock()

        for (_, waiter) in waiters {
            waiter.resume(throwing: err)
        }
        for entry in pendingEntries {
            entry.completion?.resume(throwing: err)
        }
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

    /// Non-blocking enqueue for best-effort calls (`post`, `tryWrite`, heartbeats, upstream cancel).
    @discardableResult
    func enqueueBestEffort(
        _ frame: Frame,
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil
    ) -> Bool {
        let useHigh = forceHigh || (!forceBulk && isHighPriority(frame))
        var shouldStartPump = false

        lock.lock()
        guard running else {
            lock.unlock()
            return false
        }
        let id = nextId
        nextId &+= 1
        if useHigh {
            guard highQueue.count < highCapacity else {
                lock.unlock()
                return false
            }
            highQueue.append(Entry(entryId: id, frame: frame, explicitLink: explicitLink, completion: nil))
        } else {
            guard bulkQueue.count < bulkCapacity else {
                lock.unlock()
                return false
            }
            bulkQueue.append(Entry(entryId: id, frame: frame, explicitLink: explicitLink, completion: nil))
        }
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

    /// Reliable suspending enqueue with lane-specific backpressure, cancellation support,
    /// optional pre-send validity guard, and write error propagation.
    func enqueueReliable(
        _ frame: Frame,
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil,
        shouldSend: (@Sendable () -> Bool)? = nil
    ) async throws {
        let useHigh = forceHigh || (!forceBulk && isHighPriority(frame))

        // Wait until the chosen lane has free capacity.
        while true {
            try Task.checkCancellation()
            if let check = shouldSend, !check() {
                throw CancellationError()
            }
            let (needsWait, waiterId): (Bool, UInt64) = try lock.withLock {
                guard running else {
                    throw ConnektError(.peerOffline, "ConnektClient is not started")
                }
                let count = useHigh ? highQueue.count : bulkQueue.count
                let cap = useHigh ? highCapacity : bulkCapacity
                let id = nextId
                nextId &+= 1
                return (count >= cap, id)
            }
            if !needsWait {
                break
            }
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                    lock.lock()
                    if Task.isCancelled || (shouldSend != nil && !shouldSend!()) {
                        lock.unlock()
                        cont.resume(throwing: CancellationError())
                        return
                    }
                    if !running {
                        lock.unlock()
                        cont.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not started"))
                        return
                    }
                    let count = useHigh ? highQueue.count : bulkQueue.count
                    let cap = useHigh ? highCapacity : bulkCapacity
                    if count < cap {
                        lock.unlock()
                        cont.resume()
                        return
                    }
                    if useHigh {
                        highSpaceWaiters.append((waiterId, cont))
                    } else {
                        bulkSpaceWaiters.append((waiterId, cont))
                    }
                    lock.unlock()
                }
            } onCancel: { [weak self] in
                guard let self else { return }
                let cancelled: CheckedContinuation<Void, Error>?
                self.lock.lock()
                if useHigh {
                    if let idx = self.highSpaceWaiters.firstIndex(where: { $0.0 == waiterId }) {
                        cancelled = self.highSpaceWaiters.remove(at: idx).1
                    } else {
                        cancelled = nil
                    }
                } else {
                    if let idx = self.bulkSpaceWaiters.firstIndex(where: { $0.0 == waiterId }) {
                        cancelled = self.bulkSpaceWaiters.remove(at: idx).1
                    } else {
                        cancelled = nil
                    }
                }
                self.lock.unlock()
                cancelled?.resume(throwing: CancellationError())
            }
        }

        try Task.checkCancellation()
        if let check = shouldSend, !check() {
            throw CancellationError()
        }

        let entryId: UInt64 = lock.withLock {
            let id = nextId
            nextId &+= 1
            return id
        }

        // Enqueue and await completion of the actual transport write (cancellable while queued).
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                var shouldStartPump = false
                lock.lock()
                if Task.isCancelled || (shouldSend != nil && !shouldSend!()) {
                    lock.unlock()
                    cont.resume(throwing: CancellationError())
                    return
                }
                if !running {
                    lock.unlock()
                    cont.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not started"))
                    return
                }
                let entry = Entry(
                    entryId: entryId,
                    frame: frame,
                    explicitLink: explicitLink,
                    completion: cont,
                    shouldSend: shouldSend
                )
                if useHigh {
                    highQueue.append(entry)
                } else {
                    bulkQueue.append(entry)
                }
                if !pumping {
                    pumping = true
                    shouldStartPump = true
                }
                lock.unlock()

                if shouldStartPump {
                    spawnPump()
                }
            }
        } onCancel: { [weak self] in
            guard let self else { return }
            let removed: Entry?
            let spaceWaiter: CheckedContinuation<Void, Error>?
            self.lock.lock()
            if useHigh {
                if let idx = self.highQueue.firstIndex(where: { $0.entryId == entryId }) {
                    removed = self.highQueue.remove(at: idx)
                    spaceWaiter = self.highSpaceWaiters.isEmpty ? nil : self.highSpaceWaiters.removeFirst().1
                } else {
                    removed = nil
                    spaceWaiter = nil
                }
            } else {
                if let idx = self.bulkQueue.firstIndex(where: { $0.entryId == entryId }) {
                    removed = self.bulkQueue.remove(at: idx)
                    spaceWaiter = self.bulkSpaceWaiters.isEmpty ? nil : self.bulkSpaceWaiters.removeFirst().1
                } else {
                    removed = nil
                    spaceWaiter = nil
                }
            }
            self.lock.unlock()
            spaceWaiter?.resume()
            removed?.completion?.resume(throwing: CancellationError())
        }
    }

    private func spawnPump() {
        Task { [weak self] in
            await self?.pumpLoop()
        }
    }

    private enum PumpWork {
        case stop
        case sendAck(UInt64)
        case sendReplay(Frame)
        case sendEntry(Entry, CheckedContinuation<Void, Error>?)
    }

    private func pumpLoop() async {
        while true {
            let reliableActive = (reliableSession != nil) && (isReliableMode?() ?? false)
            let hasActiveLink = selectLink() != nil
            let inGrace = reliableActive && !hasActiveLink && (isInGraceWindow?() ?? false)

            let work = nextPumpWork(
                reliableActive: reliableActive,
                hasActiveLink: hasActiveLink,
                inGrace: inGrace
            )

            switch work {
            case .stop:
                return

            case .sendAck(let ackSeq):
                guard let target = selectLink() else {
                    lock.withLock { immediateAckNeeded = true }
                    continue
                }
                do {
                    try await target.sendFrameAsync(Frame.ack(ackSeq))
                } catch {
                    lock.withLock { immediateAckNeeded = true }
                    onLinkWriteFailed?(target, error)
                }

            case .sendReplay(let replayFrame):
                guard let target = selectLink() else {
                    if let rs = reliableSession {
                        rs.prepareReplay(remoteLastRxSeq: rs.ackedSeq)
                    }
                    continue
                }
                do {
                    try await target.sendFrameAsync(replayFrame)
                } catch {
                    onLinkWriteFailed?(target, error)
                }

            case .sendEntry(let entry, let spaceWaiter):
                if let spaceWaiter {
                    spaceWaiter.resume()
                }
                if let check = entry.shouldSend, !check() {
                    entry.completion?.resume(throwing: CancellationError())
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
                    let stamped = rs.stampAndRecord(entry.frame)
                    guard let target = selectLink() else {
                        if isInGraceWindow?() ?? false {
                            rs.prepareReplay(remoteLastRxSeq: rs.ackedSeq)
                            entry.completion?.resume()
                        } else {
                            entry.completion?.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not connected"))
                        }
                        continue
                    }
                    do {
                        try await target.sendFrameAsync(stamped)
                        entry.completion?.resume()
                    } catch {
                        onLinkWriteFailed?(target, error)
                        if selectLink() != nil || (isInGraceWindow?() ?? false) {
                            // Safely retained in ReliableSession and queued for immediate replay.
                            entry.completion?.resume()
                        } else {
                            entry.completion?.resume(throwing: error)
                        }
                    }
                    continue
                }

                guard let target = selectLink() else {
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

    private func nextPumpWork(
        reliableActive: Bool,
        hasActiveLink: Bool,
        inGrace: Bool
    ) -> PumpWork {
        lock.lock()
        defer { lock.unlock() }

        guard running else {
            pumping = false
            return .stop
        }

        // While suspended inside a reliable reconnection grace window, keep queued entries parked.
        if inGrace {
            pumping = false
            return .stop
        }

        if reliableActive, hasActiveLink, let rs = reliableSession {
            let now = ProcessInfo.processInfo.systemUptime
            if immediateAckNeeded {
                immediateAckNeeded = false
                let seq = rs.lastContiguousSeq
                rs.markAckSent(seq)
                lastPeriodicAckFlushUptime = now
                return .sendAck(seq)
            }
            if rs.hasPendingAck {
                if lastPeriodicAckFlushUptime == 0 {
                    lastPeriodicAckFlushUptime = now
                } else if (now - lastPeriodicAckFlushUptime) * 1000.0 >= Double(ReliableSession.ackFlushIntervalMs) {
                    if let seq = rs.takePendingPeriodicAck() {
                        lastPeriodicAckFlushUptime = now
                        return .sendAck(seq)
                    }
                }
            }
            if let replayFrame = rs.popReplay() {
                return .sendReplay(replayFrame)
            }
        }

        let canBulk = !reliableActive || (reliableSession?.canSendNewBulk ?? true)
        let canHigh = !reliableActive || (reliableSession?.canSendNewHigh ?? true)

        // 1. Anti-starvation: after burstLimit consecutive high frames, yield 1 slot to waiting bulk.
        if canBulk && highPriorityBurstLimit > 0 && highStreak >= highPriorityBurstLimit && !bulkQueue.isEmpty {
            let entry = bulkQueue.removeFirst()
            highStreak = 0
            let waiter = bulkSpaceWaiters.isEmpty ? nil : bulkSpaceWaiters.removeFirst().1
            return .sendEntry(entry, waiter)
        }

        // 2. Express fast path: prefer high-priority lane whenever available.
        if canHigh && !highQueue.isEmpty {
            let entry = highQueue.removeFirst()
            highStreak += 1
            let waiter = highSpaceWaiters.isEmpty ? nil : highSpaceWaiters.removeFirst().1
            return .sendEntry(entry, waiter)
        }

        // 3. Bulk lane: drain immediately when high lane is empty.
        if canBulk && !bulkQueue.isEmpty {
            let entry = bulkQueue.removeFirst()
            highStreak = 0
            let waiter = bulkSpaceWaiters.isEmpty ? nil : bulkSpaceWaiters.removeFirst().1
            return .sendEntry(entry, waiter)
        }

        highStreak = 0
        pumping = false
        return .stop
    }
}
