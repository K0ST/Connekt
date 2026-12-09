import CryptoKit
import Darwin
import Foundation

extension ConnektChannel {
    public func sendFile(_ source: URL, options: FileSendOptions = .init()) async throws -> FileReceipt {
        try await sendFileTo(Target.pc, source, options: options)
    }

    /// Only returns after a matching receipt from the selected peer.
    public func sendFileTo(_ peerId: String, _ source: URL, options: FileSendOptions = .init()) async throws -> FileReceipt {
        try await sendFileTo(peerId, source, id: options.id ?? UUID().uuidString, options: options)
    }

    private func sendFileTo(_ peerId: String, _ source: URL, id: String, options: FileSendOptions) async throws -> FileReceipt {
        let client = clientProvider()
        guard validFileMeta(options.meta) else { throw ConnektError(.invalidRequest, "File meta exceeds 8192 bytes") }
        if let limit = options.maxBytesPerSec, limit < 0 {
            throw ConnektError(.invalidRequest, "maxBytesPerSec must be non-negative")
        }
        guard !peerId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, peerId != Target.all,
              peerId != client.peerId, validFileID(id), options.timeoutMs > 0,
              !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, !name.hasPrefix(fileChannelPrefix),
              source.isFileURL, validFileName(options.name ?? source.lastPathComponent) else {
            throw ConnektError(.invalidRequest, "Invalid destination, file name, ID or timeout")
        }
        let transfer = FileSender(peer: peerId, id: id, source: source, options: options,
                                  channel: client.channel(fileChannelPrefix + name),
                                  generation: client.session.fileGeneration)
        return try await transfer.cancellation.run {
            transfer.report(.queued, 0, nil)
            try await client.fileSends.acquire(peerId)
            do {
                let receipt = try await transfer.send()
                await client.fileSends.release(peerId)
                return receipt
            } catch {
                await client.fileSends.release(peerId)
                throw error
            }
        }
    }

    public func sendFileTo(_ peerIds: [String], _ source: URL, options: FileSendOptions = .init()) async throws -> [FileResult] {
        guard validFileMeta(options.meta) else { throw ConnektError(.invalidRequest, "File meta exceeds 8192 bytes") }
        if let limit = options.maxBytesPerSec, limit < 0 {
            throw ConnektError(.invalidRequest, "maxBytesPerSec must be non-negative")
        }
        let id = options.id ?? UUID().uuidString
        guard validFileID(id), options.timeoutMs > 0 else {
            throw ConnektError(.invalidRequest, "Invalid file ID or timeout")
        }
        let ownID = clientProvider().peerId
        guard !peerIds.isEmpty, !peerIds.contains(where: {
            $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || $0 == Target.all || $0 == ownID
        }) else {
            throw ConnektError(.invalidRequest, "Supply a nonempty list of explicit peer IDs")
        }
        var seen = Set<String>()
        let peers = peerIds.filter { seen.insert($0).inserted }
        try Task.checkCancellation()
        return try await withThrowingTaskGroup(of: (Int, FileResult).self) { group in
            var results = [FileResult?](repeating: nil, count: peers.count)
            for (index, peer) in peers.enumerated() {
                guard index < 68 else {
                    results[index] = FileResult(peerId: peer, status: .failed, receipt: nil,
                                                error: ConnektError(.queueFull, "File queue is full"))
                    continue
                }
                group.addTask {
                    do {
                        let receipt = try await self.sendFileTo(peer, source, id: id, options: options)
                        return (index, FileResult(peerId: peer, status: .saved, receipt: receipt, error: nil))
                    } catch is CancellationError {
                        throw CancellationError()
                    } catch {
                        if Task.isCancelled { throw CancellationError() }
                        let failure = error as? ConnektError ?? ConnektError(.handlerError, "File transfer failed")
                        let status: FileStatus
                        switch failure.code {
                        case .streamRejected: status = .rejected
                        case .streamCancelled: status = .cancelled
                        case .confirmationUnknown: status = .unconfirmed
                        default: status = .failed
                        }
                        return (index, FileResult(peerId: peer, status: status, receipt: nil, error: failure))
                    }
                }
            }
            for try await (index, result) in group { results[index] = result }
            try Task.checkCancellation()
            return results.compactMap { $0 }
        }
    }

    public func broadcastFile(_ source: URL, options: FileSendOptions = .init()) async throws -> [FileResult] {
        let client = clientProvider()
        let peers = client.peers.filter { $0.peerId != client.peerId && !$0.transports.isEmpty }
        return try await sendFileTo([Target.pc] + peers.map(\.peerId), source, options: options)
    }
}

/// The action belongs to one attempt, never to an address that could be reused by a later send.
private final class FileCancellation: @unchecked Sendable {
    private let lock = NSLock()
    private var current: Task<FileReceipt, Error>?
    private var detached = false
    private var explicitCancel = false

    var wasCancelledExplicitly: Bool {
        lock.withLock { explicitCancel }
    }

    func run(_ operation: @escaping @Sendable () async throws -> FileReceipt) async throws -> FileReceipt {
        try Task.checkCancellation()
        // Install the task before a synchronous queued progress callback can cancel it.
        let task = lock.withLock {
            let task = Task { try await operation() }
            current = task
            return task
        }
        defer { lock.withLock { current = nil } }
        do {
            return try await withTaskCancellationHandler {
                try await task.value
            } onCancel: {
                task.cancel()
            }
        } catch is CancellationError {
            if !Task.isCancelled && wasCancelledExplicitly {
                throw ConnektError(.streamCancelled, "File transfer cancelled")
            }
            throw CancellationError()
        }
    }

    func detach() {
        lock.withLock {
            detached = true
            current = nil
        }
    }

    func cancel() {
        let task: Task<FileReceipt, Error>? = lock.withLock {
            guard !detached else { return nil }
            explicitCancel = true
            return current
        }
        task?.cancel()
    }
}

private struct FileSender: Sendable {
    let peer: String
    let id: String
    let source: URL
    let options: FileSendOptions
    let channel: ConnektChannel
    let generation: UInt64
    let attempt = UUID().uuidString
    let cancellation = FileCancellation()

    func report(
        _ stage: FileProgress.Stage,
        _ bytes: Int64,
        _ total: Int64?,
        tracker: FileRangeTracker? = nil
    ) {
        guard let cb = options.onProgress else { return }
        if let tracker {
            let now = ProcessInfo.processInfo.systemUptime
            cb(.init(
                peerId: peer,
                stage: stage,
                bytes: max(bytes, tracker.totalCompletedBytes()),
                totalBytes: total,
                resumedBytes: tracker.resumedBytes,
                byPath: tracker.byPathStats(now: now),
                segments: tracker.mergedSegments(),
                cancelTarget: { [cancellation] in cancellation.cancel() }
            ))
        } else {
            cb(.init(
                peerId: peer,
                stage: stage,
                bytes: bytes,
                totalBytes: total,
                cancelTarget: { [cancellation] in cancellation.cancel() }
            ))
        }
    }

    private func command(_ op: String) -> FileCommand {
        FileCommand(op: op, id: id, attempt: attempt)
    }

    private func request(_ payload: Payload, timeout: Int? = nil) async throws -> FileReply {
        guard channel.clientProvider().session.fileGeneration == generation else {
            throw ConnektError(.peerOffline, "File session changed")
        }
        let response = try await channel.requestTo(peer, payload, timeoutMs: timeout ?? options.timeoutMs)
        return try response.json(FileReply.self)
    }

    func send() async throws -> FileReceipt {
        try Task.checkCancellation()
        let attributes = try source.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
        guard attributes.isRegularFile == true, let size = attributes.fileSize else {
            throw ConnektError(.invalidRequest, "Expected a regular file")
        }
        let length = Int64(size)
        var offer = command("offer")
        offer.name = options.name ?? source.lastPathComponent
        offer.mime = options.mime
        offer.meta = options.meta
        offer.size = length
        var canMultipath = false
        if length >= resumeMinFileBytes, let (fpSize, fp) = try? fastFingerprintURL(source), fpSize == length {
            offer.fingerprint = fp
            offer.multipath = true
            offer.verifyProgress = true
            offer.chunkSize = chooseBlockSize(length)
            canMultipath = true
        }
        let offerPayload = try offer.requestPayload()
        var stream: OutboundStream?
        do {
            // Match the native Hub's queue budget. Individual requests retain their idle timeout.
            let queueDeadline = ProcessInfo.processInfo.systemUptime + Double(options.timeoutMs) / 100
            let reply: FileReply
            while true {
                let remaining = (queueDeadline - ProcessInfo.processInfo.systemUptime) * 1000
                guard remaining > 0 else { throw ConnektError(.timeout, "File offer queue timed out") }
                let timeout = remaining >= Double(options.timeoutMs) ? options.timeoutMs : max(1, Int(remaining.rounded(.up)))
                let offered = try await request(offerPayload, timeout: timeout)
                if offered.status != "queued" {
                    reply = offered
                    break
                }
                let delay = min(0.1, max(0, queueDeadline - ProcessInfo.processInfo.systemUptime))
                try await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
            }
            guard reply.status == "accepted", let window = reply.window, window > 0 else {
                if reply.reason == "QUEUE_FULL" { throw ConnektError(.queueFull, "File queue is full") }
                throw reply.failure
            }
            guard channel.clientProvider().session.fileGeneration == generation else {
                throw ConnektError(.peerOffline, "File session changed")
            }
            let digest: String
            let tracker: FileRangeTracker?
            if canMultipath && reply.multipath == true {
                (digest, tracker) = try await sendMultipath(length: length, accepted: reply)
            } else {
                let handle = try FileHandle(forReadingFrom: source)
                defer { try? handle.close() }
                let streamMeta = ["file": "1", "id": id, "attempt": attempt]
                let writer = try await withFileTimeout(ms: options.timeoutMs, message: "File stream open timed out") {
                    try await channel.openStream(to: peer, meta: streamMeta)
                }
                stream = writer
                let singleTracker = FileRangeTracker(totalSize: length)
                digest = try await write(handle, into: writer, length: length, window: min(fileWindow, window), tracker: singleTracker)
                try Task.checkCancellation()
                writer.close()
                tracker = singleTracker
            }
            try Task.checkCancellation()
            cancellation.detach()
            report(.confirming, length, length, tracker: tracker)
            let receipt = try await confirm(length: length, digest: digest,
                                            verifyProgress: canMultipath && reply.multipath == true && reply.verifyProgress == true)
            report(.saved, length, length, tracker: tracker)
            return receipt
        } catch {
            stream?.abort(reason: "File transfer stopped")
            // Cancellation of the caller must not prevent the peer from releasing its partial file.
            let code = (error as? ConnektError)?.code
            if code != .confirmationUnknown && code != .peerOffline && channel.clientProvider().session.fileGeneration == generation {
                let operation = code == .timeout || code == .queueFull ? "interrupt" : "cancel"
                Task { _ = try? await request(command(operation).requestPayload(), timeout: 2_000) }
            }
            throw error
        }
    }

    private func sendMultipath(length: Int64, accepted: FileReply) async throws -> (String, FileRangeTracker) {
        let completedRanges: [(Int64, Int64)] = (accepted.completedRanges ?? []).compactMap { pair in
            guard pair.count >= 2 else { return nil }
            return (pair[0], pair[1])
        }
        let blockSize = min(4 * 1024 * 1024, max(16 * 1024, accepted.chunkSize ?? chooseBlockSize(length)))
        let tracker = FileRangeTracker(totalSize: length, initialResumed: completedRanges)
        report(.sending, tracker.totalCompletedBytes(), length, tracker: tracker)

        let missing = missingRanges(completedRanges, totalSize: length)
        if !missing.isEmpty {
            let session = channel.clientProvider().session
            let healthy = session.healthyPathGroups()
            let groups: [String]
            if healthy.isEmpty {
                groups = ["single"]
            } else if !session.isMultipathNegotiated || length < multipathMinFileBytes {
                groups = [healthy[0]]
            } else {
                groups = Array(healthy.prefix(3))
            }

            let fd = open(source.path, O_RDONLY | O_CLOEXEC)
            guard fd >= 0 else {
                throw ConnektError(fileStorageCode(NSError(domain: NSPOSIXErrorDomain, code: Int(errno))), "Cannot open file")
            }
            defer { close(fd) }

            let queue = MultipathFileJobQueue(missing: missing, blockSize: blockSize,
                receiverWindow: accepted.receiverWindow, resumedBytes: tracker.resumedBytes)
            let limiter = FileRateLimiter(
                maxBytesPerSec: effectiveFileRateLimit(option: options.maxBytesPerSec, sessionLimit: session.maxTransferBytesPerSec)
            )
            let emitGate = LastEmitGate()
            let activeGroups = ActiveGroupSet(groups)

            let allowDynamicJoin = length >= multipathMinFileBytes && session.isMultipathNegotiated
            let firstError: Error? = await withTaskGroup(of: MultipathGroupEvent.self) { tg in
                var runningWorkers = 0
                for group in groups {
                    runningWorkers += 1
                    tg.addTask {
                        let err = await runMultipathWorker(
                            group: group,
                            fd: fd,
                            length: length,
                            queue: queue,
                            tracker: tracker,
                            limiter: limiter,
                            emitGate: emitGate,
                            activeGroups: activeGroups
                        )
                        return .workerFinished(group: group, error: err)
                    }
                }
                if queue.receiverWindow != nil {
                    tg.addTask {
                        do {
                            while !queue.isFinished {
                                try await Task.sleep(nanoseconds: 10_000_000)
                                let now = ProcessInfo.processInfo.systemUptime
                                guard try queue.needsReceiverProgress(now: now, idle: Double(options.timeoutMs) / 1000) else { continue }
                                let reply = try await request(command("progress").requestPayload())
                                guard reply.status == "receiving", let bytes = reply.bytes, bytes >= 0 else { throw reply.failure }
                                queue.receiverWrote(bytes)
                            }
                            return .receiverFinished(nil)
                        } catch {
                            return .receiverFinished(Task.isCancelled ? nil : error)
                        }
                    }
                }
                if allowDynamicJoin {
                    tg.addTask {
                        try? await Task.sleep(nanoseconds: 250_000_000)
                        return .monitorTick
                    }
                }
                var firstErr: Error?
                var failedGroupCooldown: [String: TimeInterval] = [:]
                while let event = await tg.next() {
                    switch event {
                    case .workerFinished(let finishedGroup, let err):
                        runningWorkers -= 1
                        if let err {
                            if firstErr == nil {
                                firstErr = err
                            }
                            failedGroupCooldown[finishedGroup] = ProcessInfo.processInfo.systemUptime + 2.0
                        }
                        if runningWorkers == 0 {
                            tg.cancelAll()
                        }
                    case .receiverFinished(let error):
                        if let error {
                            firstErr = error
                            tg.cancelAll()
                        }
                    case .monitorTick:
                        guard !tg.isCancelled, !Task.isCancelled, !queue.isFinished, runningWorkers > 0 else {
                            continue
                        }
                        let now = ProcessInfo.processInfo.systemUptime
                        if session.isMultipathNegotiated {
                            for candidate in session.healthyPathGroups() {
                                if let until = failedGroupCooldown[candidate], now < until {
                                    continue
                                }
                                if activeGroups.tryAdd(candidate, maxGroups: 3) {
                                    runningWorkers += 1
                                    tg.addTask {
                                        let err = await runMultipathWorker(
                                            group: candidate,
                                            fd: fd,
                                            length: length,
                                            queue: queue,
                                            tracker: tracker,
                                            limiter: limiter,
                                            emitGate: emitGate,
                                            activeGroups: activeGroups
                                        )
                                        return .workerFinished(group: candidate, error: err)
                                    }
                                }
                            }
                        }
                        tg.addTask {
                            try? await Task.sleep(nanoseconds: 250_000_000)
                            return .monitorTick
                        }
                    }
                }
                return firstErr
            }
            try Task.checkCancellation()
            if !queue.isFinished {
                if let firstError { throw firstError }
                throw ConnektError(.handlerError, "Incomplete multipath transfer")
            }
        }

        var reader = try FileDigestReader(source)
        defer { reader.close() }
        let pollingInterval = min(1.0, max(0.01, Double(options.timeoutMs) / 3_000))
        var lastReported = ProcessInfo.processInfo.systemUptime
        while try reader.readNext() {
            let now = ProcessInfo.processInfo.systemUptime
            if accepted.verifyProgress == true && now - lastReported >= pollingInterval {
                var progress = command("progress")
                progress.verifiedBytes = reader.bytes
                let reply = try await request(progress.requestPayload())
                guard reply.status == "receiving" else { throw reply.failure }
                lastReported = now
            }
        }
        guard reader.bytes == length else {
            throw ConnektError(.handlerError, "Source file changed during transfer")
        }
        return (reader.digest, tracker)
    }

    private func runMultipathWorker(
        group: String,
        fd: Int32,
        length: Int64,
        queue: MultipathFileJobQueue,
        tracker: FileRangeTracker,
        limiter: FileRateLimiter,
        emitGate: LastEmitGate,
        activeGroups: ActiveGroupSet
    ) async -> Error? {
        guard channel.clientProvider().session.fileGeneration == generation else {
            activeGroups.remove(group)
            return ConnektError(.peerOffline, "File session changed")
        }
        let meta = [
            "file": "1",
            "mp": "1",
            "id": id,
            "attempt": attempt,
            "_mp_group": group
        ]
        let stream: OutboundStream
        do {
            stream = try await withFileTimeout(ms: options.timeoutMs, message: "Multipath stream open timed out") {
                try await channel.openStream(to: peer, meta: meta)
            }
        } catch {
            activeGroups.remove(group)
            return error
        }
        defer { activeGroups.remove(group) }
        let session = channel.clientProvider().session
        let usesAcknowledgements = length >= multipathMinFileBytes && session.isMultipathNegotiated
        let idle = Double(options.timeoutMs) / 1_000
        var window = FileSendWindow()

        func finish(_ block: FileSendWindow.Block, now: TimeInterval) {
            queue.markDone(offset: block.offset, length: block.length, group: group, durationSec: now - block.started)
            tracker.markDone(start: block.offset, end: block.offset + Int64(block.length), transport: group, now: now)
            if emitGate.shouldEmit(now: now, force: queue.isFinished) {
                report(.sending, tracker.totalCompletedBytes(), length, tracker: tracker)
            }
        }

        func receiveAcks() throws {
            let now = ProcessInfo.processInfo.systemUptime
            let sequence = try session.fileStreamAcknowledgedSequence(stream.streamId, generation: generation)
            for block in window.acknowledge(sequence, now: now) {
                finish(block, now: now)
            }
            if window.pendingBytes > 0 && now - window.lastProgress >= idle {
                throw ConnektError(.timeout, "Multipath link stopped acknowledging data")
            }
        }

        func workerIsNeeded() throws -> Bool {
            try Task.checkCancellation()
            guard !queue.isFinished else { return false }
            guard !stream.isClosed, session.fileGeneration == generation else {
                throw ConnektError(.peerOffline, "File worker disconnected")
            }
            let healthy = session.healthyPathGroups()
            return healthy.contains(group) || !activeGroups.hasHealthySibling(of: group, healthy: healthy)
        }

        do {
            workerLoop: while true {
                window.isOnlyPath = activeGroups.count == 1
                if usesAcknowledgements { try receiveAcks() }
                guard try workerIsNeeded() else { break }
                let deadline = ProcessInfo.processInfo.systemUptime + idle
                while session.groupInflightBytes(group) >= 2 * 1024 * 1024 {
                    if usesAcknowledgements { try receiveAcks() }
                    guard try workerIsNeeded() else { break workerLoop }
                    if ProcessInfo.processInfo.systemUptime >= deadline {
                        throw ConnektError(.timeout, "Multipath link stalled")
                    }
                    try await Task.sleep(nanoseconds: 2_000_000)
                }
                let negotiated = Int(queue.blockSize)
                let limit = usesAcknowledgements ? window.blockLimit(negotiated: negotiated) : negotiated
                guard let limit else {
                    try await Task.sleep(nanoseconds: 2_000_000)
                    continue
                }
                let offset: Int64
                let len: Int
                switch queue.nextBlock(group: group, activeGroupCount: activeGroups.count, maxLength: limit) {
                case .done:
                    break workerLoop
                case .wait(let seconds):
                    let delay = window.pendingBytes == 0 ? seconds : min(seconds, 0.002)
                    try await Task.sleep(nanoseconds: UInt64(delay * 1_000_000_000))
                    continue
                case .block(let blockOffset, let blockLen, _):
                    offset = blockOffset
                    len = blockLen
                }
                let block = FileSendWindow.Block(offset: offset, length: len, started: ProcessInfo.processInfo.systemUptime)
                tracker.markActive(start: offset, end: offset + Int64(len), transport: group)
                let data = try posixPreadAll(fd: fd, offset: offset, length: len)
                var pos = 0
                while pos < len {
                    var piece = pos == 0 ? encodeBlockHeader(offset: offset, length: len) : Data()
                    let end = min(len, pos + defaultStreamChunkSize - piece.count)
                    if piece.isEmpty {
                        piece = data.subdata(in: pos..<end)
                    } else {
                        piece.append(data[pos..<end])
                    }
                    // A tail takeover can inherit a larger block than this link currently admits.
                    // Account per frame so even that duplicate stays inside this link's window.
                    if usesAcknowledgements {
                        window.isOnlyPath = activeGroups.count == 1
                        while !window.canWrite(piece.count) {
                            try receiveAcks()
                            guard try workerIsNeeded() else { break workerLoop }
                            if !window.canWrite(piece.count) { try await Task.sleep(nanoseconds: 2_000_000) }
                        }
                    }
                    try await limiter.acquire(piece.count)
                    let chunk = piece
                    let frames = try await withFileTimeout(ms: options.timeoutMs, message: "Multipath stream write timed out") {
                        try await stream.writeCounted(chunk)
                    }
                    if usesAcknowledgements {
                        window.wrote(frames: frames, bytes: chunk.count, completing: end == len ? block : nil,
                                     now: ProcessInfo.processInfo.systemUptime)
                    }
                    pos = end
                }
                if !usesAcknowledgements { finish(block, now: ProcessInfo.processInfo.systemUptime) }
            }
            if !queue.isFinished || window.pendingBytes > 0 {
                queue.returnInflight(group: group)
                tracker.clearAllActive(for: group)
                stream.cancelFileWorker()
            } else {
                stream.close()
            }
            return nil
        } catch {
            queue.returnInflight(group: group)
            tracker.clearAllActive(for: group)
            stream.cancelFileWorker()
            return error
        }
    }

    private func write(
        _ handle: FileHandle,
        into stream: OutboundStream,
        length: Int64,
        window: Int64,
        tracker: FileRangeTracker
    ) async throws -> String {
        var sha = SHA256()
        var sent: Int64 = 0, written: Int64 = 0
        var lastProgress = ProcessInfo.processInfo.systemUptime
        let session = channel.clientProvider().session
        let activeGroup = session.healthyPathGroups().first ?? "single"
        let limiter = FileRateLimiter(
            maxBytesPerSec: effectiveFileRateLimit(option: options.maxBytesPerSec, sessionLimit: session.maxTransferBytesPerSec)
        )
        let emitGate = LastEmitGate()
        report(.sending, 0, length, tracker: tracker)
        _ = emitGate.shouldEmit(force: true)
        while sent < length {
            try Task.checkCancellation()
            let available = window - (sent - written)
            if available == 0 {
                let reply = try await request(command("progress").requestPayload())
                guard reply.status == "receiving", let count = reply.bytes, count >= written, count <= sent else {
                    throw reply.failure
                }
                if count == written {
                    guard ProcessInfo.processInfo.systemUptime - lastProgress < Double(options.timeoutMs) / 1_000 else {
                        throw ConnektError(.timeout, "File receiver stopped writing")
                    }
                    try await Task.sleep(nanoseconds: 10_000_000)
                } else {
                    lastProgress = ProcessInfo.processInfo.systemUptime
                    written = count
                }
                continue
            }
            let count = Int(min(Int64(defaultStreamChunkSize), available, length - sent))
            let data = try autoreleasepool { try handle.read(upToCount: count) } ?? Data()
            guard !data.isEmpty else { throw ConnektError(.handlerError, "Source file truncated") }
            try await limiter.acquire(data.count)
            do {
                try await withFileTimeout(ms: options.timeoutMs, message: "File stream write timed out") {
                    try await stream.write(data)
                }
            } catch let error as ConnektError {
                // A disk failure can close the stream before the next progress check.
                if let failure = fileStorageFailure(error.message) { throw failure }
                if error.code == .streamCancelled, !Task.isCancelled,
                   let reply = try? await request(command("progress").requestPayload(), timeout: min(2_000, options.timeoutMs)),
                   reply.status == "failed", let failure = fileStorageFailure(reply.reason) { throw failure }
                throw error
            }
            sha.update(data: data)
            let now = ProcessInfo.processInfo.systemUptime
            tracker.markDone(start: sent, end: sent + Int64(data.count), transport: activeGroup, now: now)
            sent += Int64(data.count)
            if emitGate.shouldEmit(now: now, force: sent == length) {
                report(.sending, sent, length, tracker: tracker)
            }
        }
        guard try handle.read(upToCount: 1)?.isEmpty != false else {
            throw ConnektError(.handlerError, "Source file grew during transfer")
        }
        return fileDigest(sha)
    }

    private func confirm(length: Int64, digest: String, verifyProgress: Bool) async throws -> FileReceipt {
        var commit = command("commit")
        commit.size = length
        commit.sha256 = digest
        var lastProgress = ProcessInfo.processInfo.systemUptime
        var written: Int64 = 0
        var verified: Int64 = 0
        let uncertain = ConnektError(.confirmationUnknown, "Could not confirm file \(id)")
        while !Task.isCancelled {
            let elapsed = Int((ProcessInfo.processInfo.systemUptime - lastProgress) * 1_000)
            guard elapsed < options.timeoutMs else { throw uncertain }
            let reply: FileReply
            do {
                let poll = verifyProgress ? max(1, options.timeoutMs / 3) : options.timeoutMs
                reply = try await request(commit.requestPayload(), timeout: min(2_000, poll, options.timeoutMs - elapsed))
            } catch {
                guard let code = (error as? ConnektError)?.code else { throw uncertain }
                switch code {
                case .timeout:
                    continue
                case .internalError, .queueFull:
                    try? await Task.sleep(nanoseconds: 50_000_000)
                    continue
                default:
                    throw uncertain
                }
            }
            switch reply.status {
            case "saved":
                guard reply.id == id, reply.size == length, reply.sha256 == digest,
                      let name = reply.name, validFileName(name) else { throw uncertain }
                return FileReceipt(id: id, name: name, size: length, sha256: digest)
            case "receiving":
                guard let bytes = reply.bytes, bytes >= written, bytes <= length else { throw uncertain }
                if verifyProgress, let count = reply.verifiedBytes, count > verified && count <= length {
                    verified = count
                    lastProgress = ProcessInfo.processInfo.systemUptime
                }
                if bytes > written {
                    lastProgress = ProcessInfo.processInfo.systemUptime
                    written = bytes
                }
                try? await Task.sleep(nanoseconds: 20_000_000)
            case "failed", "rejected", "cancelled": throw reply.failure
            default: throw uncertain
            }
        }
        throw uncertain
    }
}

internal func effectiveFileRateLimit(option: Int64?, sessionLimit: Int64) -> Int64 {
    if let option {
        return max(0, option)
    }
    return max(0, sessionLimit)
}

private enum MultipathGroupEvent: Sendable {
    case workerFinished(group: String, error: Error?)
    case receiverFinished(Error?)
    case monitorTick
}

private final class ActiveGroupSet: @unchecked Sendable {
    private let lock = NSLock()
    private var groups: Set<String>

    init(_ initial: [String]) {
        self.groups = Set(initial)
    }

    var count: Int {
        lock.withLock { groups.count }
    }

    func tryAdd(_ group: String, maxGroups: Int) -> Bool {
        lock.withLock {
            guard groups.count < maxGroups, !groups.contains(group) else {
                return false
            }
            groups.insert(group)
            return true
        }
    }

    func remove(_ group: String) {
        lock.withLock { _ = groups.remove(group) }
    }

    func hasHealthySibling(of group: String, healthy: [String]) -> Bool {
        lock.withLock { groups.contains { $0 != group && healthy.contains($0) } }
    }
}

private final class TimeoutOnce<T: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<T, Error>?
    private var workTask: Task<Void, Never>?
    private var timerTask: Task<Void, Never>?
    private var completed = false

    init(_ continuation: CheckedContinuation<T, Error>) {
        self.continuation = continuation
    }

    func attach(work: Task<Void, Never>, timer: Task<Void, Never>) {
        var cancel = false
        lock.lock()
        if completed {
            cancel = true
        } else {
            workTask = work
            timerTask = timer
        }
        lock.unlock()
        if cancel {
            work.cancel()
            timer.cancel()
        }
    }

    func finish(_ result: Result<T, Error>) {
        let cont: CheckedContinuation<T, Error>?
        let work: Task<Void, Never>?
        let timer: Task<Void, Never>?
        lock.lock()
        guard !completed else {
            lock.unlock()
            return
        }
        completed = true
        cont = continuation
        continuation = nil
        work = workTask
        workTask = nil
        timer = timerTask
        timerTask = nil
        lock.unlock()
        work?.cancel()
        timer?.cancel()
        cont?.resume(with: result)
    }
}

private final class TimeoutBoxHolder<T: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var box: TimeoutOnce<T>?
    private var cancelled = false

    func install(_ box: TimeoutOnce<T>) -> Bool {
        lock.withLock {
            if cancelled { return true }
            self.box = box
            return false
        }
    }

    func cancel() {
        let target: TimeoutOnce<T>? = lock.withLock {
            cancelled = true
            let b = box
            box = nil
            return b
        }
        target?.finish(.failure(CancellationError()))
    }
}

internal func withFileTimeout<T: Sendable>(
    ms: Int,
    message: String = "File operation timed out",
    operation: @escaping @Sendable () async throws -> T
) async throws -> T {
    try Task.checkCancellation()
    let clampedMs = max(1, ms)
    let holder = TimeoutBoxHolder<T>()
    return try await withTaskCancellationHandler {
        try await withCheckedThrowingContinuation { cont in
            let once = TimeoutOnce(cont)
            if holder.install(once) || Task.isCancelled {
                once.finish(.failure(CancellationError()))
                return
            }
            let work = Task {
                do {
                    let value = try await operation()
                    once.finish(.success(value))
                } catch {
                    once.finish(.failure(error))
                }
            }
            let timer = Task {
                let ns = min(UInt64(clampedMs), UInt64.max / 1_000_000) * 1_000_000
                try? await Task.sleep(nanoseconds: ns)
                guard !Task.isCancelled else { return }
                once.finish(.failure(ConnektError(.timeout, message)))
            }
            once.attach(work: work, timer: timer)
        }
    } onCancel: {
        holder.cancel()
    }
}
