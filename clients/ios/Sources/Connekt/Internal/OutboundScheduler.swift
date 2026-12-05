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
        let frame: Frame
        let explicitLink: FrameLink?
        let completion: CheckedContinuation<Void, Error>?

        init(frame: Frame, explicitLink: FrameLink?, completion: CheckedContinuation<Void, Error>?) {
            self.frame = frame
            self.explicitLink = explicitLink
            self.completion = completion
        }
    }

    private let highCapacity: Int
    private let bulkCapacity: Int
    private let priorityPayloadThreshold: Int
    private let highPriorityBurstLimit: Int
    private let selectLink: @Sendable () -> FrameLink?

    private let lock = NSLock()
    private var running = false
    private var pumping = false
    private var highStreak = 0
    private var highQueue: [Entry] = []
    private var bulkQueue: [Entry] = []
    private var highSpaceWaiters: [CheckedContinuation<Void, Error>] = []
    private var bulkSpaceWaiters: [CheckedContinuation<Void, Error>] = []

    init(
        highCapacity: Int = defaultHighCapacity,
        bulkCapacity: Int = defaultBulkCapacity,
        priorityPayloadThreshold: Int = defaultPriorityPayloadThreshold,
        highPriorityBurstLimit: Int = defaultHighPriorityBurstLimit,
        selectLink: @escaping @Sendable () -> FrameLink?
    ) {
        self.highCapacity = max(1, highCapacity)
        self.bulkCapacity = max(1, bulkCapacity)
        self.priorityPayloadThreshold = priorityPayloadThreshold
        self.highPriorityBurstLimit = highPriorityBurstLimit
        self.selectLink = selectLink
    }

    func start() {
        lock.lock()
        running = true
        lock.unlock()
    }

    func stop(reason: String = "ConnektClient stopped") {
        let err = ConnektError(.peerOffline, reason)
        let pendingEntries: [Entry]
        let waiters: [CheckedContinuation<Void, Error>]

        lock.lock()
        running = false
        highStreak = 0
        pendingEntries = highQueue + bulkQueue
        highQueue.removeAll()
        bulkQueue.removeAll()
        waiters = highSpaceWaiters + bulkSpaceWaiters
        highSpaceWaiters.removeAll()
        bulkSpaceWaiters.removeAll()
        lock.unlock()

        for waiter in waiters {
            waiter.resume(throwing: err)
        }
        for entry in pendingEntries {
            entry.completion?.resume(throwing: err)
        }
    }

    func isHighPriority(_ frame: Frame) -> Bool {
        switch frame.type {
        case .hello, .helloAck, .ping, .pong, .peerList:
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
        if useHigh {
            guard highQueue.count < highCapacity else {
                lock.unlock()
                return false
            }
            highQueue.append(Entry(frame: frame, explicitLink: explicitLink, completion: nil))
        } else {
            guard bulkQueue.count < bulkCapacity else {
                lock.unlock()
                return false
            }
            bulkQueue.append(Entry(frame: frame, explicitLink: explicitLink, completion: nil))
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

    /// Reliable suspending enqueue with lane-specific backpressure and write error propagation.
    func enqueueReliable(
        _ frame: Frame,
        forceHigh: Bool = false,
        forceBulk: Bool = false,
        explicitLink: FrameLink? = nil
    ) async throws {
        let useHigh = forceHigh || (!forceBulk && isHighPriority(frame))

        // Wait until the chosen lane has free capacity.
        while true {
            let needsWait: Bool = try lock.withLock {
                guard running else {
                    throw ConnektError(.peerOffline, "ConnektClient is not started")
                }
                let count = useHigh ? highQueue.count : bulkQueue.count
                let cap = useHigh ? highCapacity : bulkCapacity
                return count >= cap
            }
            if !needsWait {
                break
            }
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
                lock.lock()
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
                    highSpaceWaiters.append(cont)
                } else {
                    bulkSpaceWaiters.append(cont)
                }
                lock.unlock()
            }
        }

        // Enqueue and await completion of the actual transport write.
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            var shouldStartPump = false
            lock.lock()
            if !running {
                lock.unlock()
                cont.resume(throwing: ConnektError(.peerOffline, "ConnektClient is not started"))
                return
            }
            let entry = Entry(frame: frame, explicitLink: explicitLink, completion: cont)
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
    }

    private func spawnPump() {
        Task { [weak self] in
            await self?.pumpLoop()
        }
    }

    private func pumpLoop() async {
        while true {
            let (entry, spaceWaiter) = popNextEntry()
            if let spaceWaiter {
                spaceWaiter.resume()
            }
            guard let entry else {
                return
            }

            let target = entry.explicitLink ?? selectLink()
            guard let target else {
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

    private func popNextEntry() -> (Entry?, CheckedContinuation<Void, Error>?) {
        lock.lock()
        defer { lock.unlock() }

        guard running else {
            pumping = false
            return (nil, nil)
        }

        // 1. Anti-starvation: after burstLimit consecutive high frames, yield 1 slot to waiting bulk.
        if highPriorityBurstLimit > 0 && highStreak >= highPriorityBurstLimit && !bulkQueue.isEmpty {
            let entry = bulkQueue.removeFirst()
            highStreak = 0
            let waiter = bulkSpaceWaiters.isEmpty ? nil : bulkSpaceWaiters.removeFirst()
            return (entry, waiter)
        }

        // 2. Express fast path: prefer high-priority lane whenever available.
        if !highQueue.isEmpty {
            let entry = highQueue.removeFirst()
            highStreak += 1
            let waiter = highSpaceWaiters.isEmpty ? nil : highSpaceWaiters.removeFirst()
            return (entry, waiter)
        }

        // 3. Bulk lane: drain immediately when high lane is empty.
        if !bulkQueue.isEmpty {
            let entry = bulkQueue.removeFirst()
            highStreak = 0
            let waiter = bulkSpaceWaiters.isEmpty ? nil : bulkSpaceWaiters.removeFirst()
            return (entry, waiter)
        }

        highStreak = 0
        pumping = false
        return (nil, nil)
    }
}
