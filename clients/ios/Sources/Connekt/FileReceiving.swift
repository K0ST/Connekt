import CryptoKit
import Darwin
import Foundation

public struct IncomingFile: Sendable {
    public let id: String
    public let src: String
    public let name: String
    public let size: Int64?
    public let mime: String?
    public let meta: [String: String]
    fileprivate let transfer: FileTransfer

    /// Saves in the app's Application Support/Connekt/Inbox and returns the verified local URL.
    @discardableResult
    public func save(
        maxBytes: Int64? = nil,
        onProgress: (@Sendable (FileProgress) -> Void)? = nil
    ) async throws -> URL {
        guard let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
            throw await transfer.storageFailure(.destinationUnavailable)
        }
        return try await saveTo(
            base.appendingPathComponent("Connekt/Inbox", isDirectory: true),
            maxBytes: maxBytes,
            onProgress: onProgress
        )
    }

    /// Keeps the sender's name, appending a number if it is already in use.
    @discardableResult
    public func saveTo(
        _ directory: URL,
        maxBytes: Int64? = nil,
        onProgress: (@Sendable (FileProgress) -> Void)? = nil
    ) async throws -> URL {
        let name = try await transfer.save(directory, localName: nil, maxBytes: maxBytes, onProgress: onProgress)
        return directory.appendingPathComponent(name, isDirectory: false)
    }

    /// Uses exactly this file URL. An existing file is never replaced.
    @discardableResult
    public func saveAs(
        _ target: URL,
        maxBytes: Int64? = nil,
        onProgress: (@Sendable (FileProgress) -> Void)? = nil
    ) async throws -> URL {
        guard target.isFileURL, !target.hasDirectoryPath else {
            throw await transfer.storageFailure(target.isFileURL ? .destinationUnavailable : .storageUnsupported)
        }
        _ = try await transfer.save(
            target.deletingLastPathComponent(),
            localName: target.lastPathComponent,
            maxBytes: maxBytes,
            onProgress: onProgress
        )
        return target
    }

    public func reject(_ reason: String = "Rejected") async {
        await transfer.reject(reason)
    }
}

extension ConnektChannel {
    @discardableResult
    public func onFile(_ handler: @escaping @Sendable (IncomingFile) async throws -> Void) -> Subscription {
        let client = clientProvider()
        let inbox = FileInbox(channel: name, slots: client.fileReceives, session: client.session, handler: handler)
        let internalChannel = client.channel(fileChannelPrefix + name)
        let requests = internalChannel.onRequest { request in
            guard request.payload.size <= maxFileRequestBytes else {
                return try Payload.json(FileReply(status: "failed", reason: "File request too large"))
            }
            guard let command = try? request.payload.json(FileCommand.self) else {
                return try Payload.json(FileReply(status: "rejected", reason: "Invalid file offer"))
            }
            return try await Payload.json(inbox.respond(request.src, command))
        }
        let streams = internalChannel.onStream { stream in await inbox.receive(stream) }
        let lifecycle = client.session.registerFileInbox(inbox, channel: name)
        return Subscription {
            requests.cancel()
            streams.cancel()
            lifecycle.cancel()
        }
    }
}

private struct FileKey: Hashable {
    let session: UInt64
    let peer: String
    let id: String
    let attempt: String
}

/// One inbox per application channel. Only the bounded receipt cache outlives a transfer.
actor FileInbox {
    typealias Handler = @Sendable (IncomingFile) async throws -> Void
    private let channel: String
    private let slots: FileSlots
    private let handler: Handler
    private weak var session: SessionManager?
    private var transfers: [FileKey: FileTransfer] = [:]
    private var recent: [FileKey: (time: TimeInterval, offer: FileCommand, reply: FileReply)] = [:]
    private var stopped = false

    init(channel: String = "default", slots: FileSlots, session: SessionManager? = nil, handler: @escaping Handler) {
        self.channel = channel
        self.session = session
        self.slots = slots
        self.handler = handler
    }

    func respond(_ peer: String, _ request: FileCommand) async -> FileReply {
        guard validFileID(request.id), validFileID(request.attempt) else {
            return FileReply(status: "failed", reason: "Invalid file identities")
        }
        let key = FileKey(session: session?.fileGeneration ?? 0, peer: peer, id: request.id, attempt: request.attempt)
        let now = ProcessInfo.processInfo.systemUptime
        recent = recent.filter { now - $0.value.time < 120 }
        if let cached = recent[key] {
            if request.op == "offer", request != cached.offer {
                return FileReply(status: "failed", reason: "Conflicting offer")
            }
            let last = cached.reply
            if last.status == "saved", request.op == "commit",
               last.size != request.size || last.sha256 != request.sha256 {
                return FileReply(status: "failed", reason: "Different commit for saved file")
            }
            return last
        }
        if let transfer = transfers[key] { return await transfer.respond(request) }
        guard request.op == "offer" else { return FileReply(status: "unknown") }
        guard !stopped, !peer.isEmpty,
              let name = request.name, validFileName(name), validFileMeta(request.meta),
              (0...9_007_199_254_740_991).contains(request.size ?? 0) else {
            return FileReply(status: "rejected", reason: "Invalid file offer")
        }
        let acquired = await slots.tryAcquire(peer)
        guard !stopped, !Task.isCancelled, (session?.fileGeneration ?? 0) == key.session else {
            if acquired { await slots.release(peer) }
            return FileReply(status: "rejected", reason: "Inbox closed")
        }
        // The previous transfer can finish while we await its slot. Check again
        // before invoking the handler, including retries with a fresh attempt.
        if let prior = recent[key] {
            if acquired { await slots.release(peer) }
            return prior.offer == request ? prior.reply : FileReply(status: "failed", reason: "Conflicting offer")
        }
        if recent.contains(where: { old, entry in
            old.session == key.session && old.peer == peer && old.id == key.id && entry.reply.status == "saved"
        }) {
            if acquired { await slots.release(peer) }
            return FileReply(status: "rejected", reason: "File ID already saved")
        }
        guard acquired else { return FileReply(status: "queued") }
        let transfer = FileTransfer(channel: channel, key: key, request: request, slots: slots, inbox: self, session: session)
        transfers[key] = transfer
        return await transfer.offer(handler)
    }

    func receive(_ stream: InboundStream) async {
        guard stream.meta["file"] == "1", let id = stream.meta["id"], let attempt = stream.meta["attempt"],
              let transfer = transfers[FileKey(session: session?.fileGeneration ?? 0,
                                               peer: stream.src, id: id, attempt: attempt)] else {
            stream.reject(reason: "Unknown file offer")
            return
        }
        await transfer.receive(stream)
    }

    fileprivate func complete(_ key: FileKey, offer: FileCommand, _ reply: FileReply) {
        transfers.removeValue(forKey: key)
        if recent.count >= 128, let oldest = recent.min(by: { $0.value.time < $1.value.time }) {
            recent.removeValue(forKey: oldest.key)
        }
        recent[key] = (ProcessInfo.processInfo.systemUptime, offer, reply)
    }

    func reset(_ sessionID: UInt64) async {
        for (key, transfer) in transfers where key.session == sessionID { await transfer.cancel() }
        recent = recent.filter { $0.key.session != sessionID }
    }

    func shutdown() async {
        stopped = true
        for transfer in transfers.values { await transfer.cancel() }
        recent.removeAll()
    }
}

private actor FileTransfer {
    let channel: String
    let key: FileKey
    let request: FileCommand
    let slots: FileSlots
    weak var inbox: FileInbox?
    weak var session: SessionManager?
    private var decision: CheckedContinuation<FileReply, Never>?
    private var completion: CheckedContinuation<String, Error>?
    private var sink: FileSink?
    private var mpSink: MultipathResumeSink?
    private var mpTracker: FileRangeTracker?
    private var mpStreams: [InboundStream] = []
    private var mpWorkerCount = 0
    private var mpCommitting = false
    // Once the final rename starts, its result owns the receipt even if the caller cancels.
    private var publication: Task<FileReply, Never>?
    private var mpNextDrainWaiterId: UInt64 = 1
    private var mpAllDrainedWaiters: [(id: UInt64, cont: CheckedContinuation<Void, Never>)] = []
    private var mpLastCpFlush: TimeInterval = 0
    private var mpLastCpBytes: Int64 = 0
    private let mpReceiverWindow: Int64 = 2 * 1024 * 1024
    private var mpBlockSize: Int = 256 * 1024
    private var mpInitialRanges: [[Int64]] = []
    private var mpActive = false
    private var cancelledExplicitly = false
    private var stream: InboundStream?
    private var onProgress: (@Sendable (FileProgress) -> Void)?
    private var progressGate = LastEmitGate(intervalSec: 0.06)
    private var sha = SHA256()
    private var digest: String?
    private var bytes: Int64 = 0
    private var acknowledged: Int64 = 0
    private var senderVerifiedBytes: Int64 = 0
    private var maxBytes = Int64.max
    private var result: FileReply?
    private var lastActivity = ProcessInfo.processInfo.systemUptime
    private var expiry: Task<Void, Never>?
    private var action: Task<Void, Never>?

    init(channel: String, key: FileKey, request: FileCommand, slots: FileSlots, inbox: FileInbox, session: SessionManager?) {
        self.channel = channel
        self.key = key
        self.request = request
        self.slots = slots
        self.inbox = inbox
        self.session = session
    }

    func offer(_ handler: @escaping FileInbox.Handler) async -> FileReply {
        if let result { return result }
        let file = IncomingFile(id: key.id, src: key.peer, name: request.name!, size: request.size,
                                mime: request.mime, meta: request.meta, transfer: self)
        expiry = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 5_000_000_000)
                guard !Task.isCancelled, let self else { return }
                await self.expireIfIdle()
            }
        }
        return await withCheckedContinuation { continuation in
            decision = continuation
            action = Task {
                do {
                    try await handler(file)
                    await reject("File was not accepted")
                } catch {
                    await reject("Could not accept file")
                }
            }
        }
    }

    private func expireIfIdle() async {
        let lastDiskRead = mpSink?.lastHashRead ?? 0
        if ProcessInfo.processInfo.systemUptime - max(lastActivity, lastDiskRead) > 30 { await cancel(explicit: false) }
    }

    func reject(_ reason: String) async {
        if decision != nil { await finish(FileReply(status: "rejected", reason: reason)) }
    }

    func cancel(explicit: Bool = false) async {
        if explicit { cancelledExplicitly = true }
        await finish(FileReply(status: "cancelled"))
    }

    func storageFailure(_ code: ErrorCode) async -> ConnektError {
        if decision != nil { await finish(FileReply(status: "failed", reason: code.rawValue)) }
        return ConnektError(code, code.rawValue)
    }

    private func emitProgress(_ stage: FileProgress.Stage, tracker: FileRangeTracker?, currentBytes: Int64) {
        guard let cb = onProgress else { return }
        let now = ProcessInfo.processInfo.systemUptime
        let cancelFn: @Sendable () -> Void = { [weak self] in
            guard let self else { return }
            Task { await self.cancel(explicit: true) }
        }
        if let tracker {
            cb(.init(
                peerId: key.peer,
                stage: stage,
                bytes: max(currentBytes, tracker.totalCompletedBytes()),
                totalBytes: request.size,
                resumedBytes: tracker.resumedBytes,
                byPath: tracker.byPathStats(now: now),
                segments: tracker.mergedSegments(),
                cancelTarget: cancelFn
            ))
        } else {
            cb(.init(
                peerId: key.peer,
                stage: stage,
                bytes: currentBytes,
                totalBytes: request.size,
                cancelTarget: cancelFn
            ))
        }
    }

    func save(
        _ directory: URL,
        localName: String?,
        maxBytes: Int64?,
        onProgress: (@Sendable (FileProgress) -> Void)? = nil
    ) async throws -> String {
        guard directory.isFileURL else { throw await storageFailure(.storageUnsupported) }
        let name = localName ?? request.name!
        guard result == nil, decision != nil, validFileName(name), (maxBytes ?? Int64.max) >= (request.size ?? 0) else {
            await reject("Invalid name or file too large")
            throw ConnektError(.invalidRequest, "Cannot accept this file")
        }
        self.onProgress = onProgress
        self.maxBytes = min(maxBytes ?? Int64.max, request.size ?? Int64.max)

        if request.multipath == true,
           let fp = request.fingerprint, fp.hasPrefix("fp1:"), fp.count == 68,
           let totalSize = request.size, totalSize >= resumeMinFileBytes {
            let blockSize = min(4 * 1024 * 1024, max(16 * 1024, request.chunkSize ?? chooseBlockSize(totalSize)))
            let rSink: MultipathResumeSink
            do {
                rSink = try MultipathResumeSink(
                    directory: directory,
                    name: name,
                    renameCollisions: localName == nil,
                    src: key.peer,
                    channel: channel,
                    fingerprint: fp,
                    totalSize: totalSize
                )
            } catch let error as ConnektError where error.code == .queueFull {
                await finish(FileReply(status: "rejected", reason: ErrorCode.queueFull.rawValue))
                throw error
            } catch let error as ConnektError {
                throw await storageFailure(error.code)
            } catch {
                throw await storageFailure(fileStorageCode(error))
            }
            mpSink = rSink
            mpActive = true
            mpBlockSize = blockSize
            mpLastCpFlush = ProcessInfo.processInfo.systemUptime - 1.0
            let tracker = FileRangeTracker(totalSize: totalSize, initialResumed: rSink.initialRanges)
            mpTracker = tracker
            bytes = tracker.totalCompletedBytes()
            mpLastCpBytes = bytes
            mpInitialRanges = rSink.initialRanges.map { [$0.0, $0.1] }
            emitProgress(.sending, tracker: tracker, currentBytes: bytes)
            return try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { continuation in
                    completion = continuation
                    decision?.resume(returning: FileReply(
                        status: "accepted",
                        window: fileWindow,
                        receiverWindow: mpReceiverWindow,
                        multipath: true,
                        verifyProgress: request.verifyProgress == true ? true : nil,
                        chunkSize: blockSize,
                        completedRanges: mpInitialRanges
                    ))
                    decision = nil
                }
            } onCancel: { Task { await self.cancel(explicit: false) } }
        }

        do { sink = try FileSink(directory: directory, name: name, renameCollisions: localName == nil) }
        catch { throw await storageFailure(fileStorageCode(error)) }
        let singleTracker = request.size.map { FileRangeTracker(totalSize: $0) }
        mpTracker = singleTracker
        emitProgress(.sending, tracker: singleTracker, currentBytes: 0)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                completion = continuation
                decision?.resume(returning: FileReply(status: "accepted", window: fileWindow))
                decision = nil
            }
        } onCancel: { Task { await self.cancel(explicit: false) } }
    }

    func receive(_ incoming: InboundStream) async {
        if mpActive, incoming.meta["mp"] == "1" {
            await receiveMultipathStream(incoming)
            return
        }
        guard let sink, stream == nil, result == nil else {
            incoming.reject(reason: "Unaccepted or duplicate stream")
            return
        }
        stream = incoming
        let activeGroup = session?.healthyPathGroups().first ?? "single"
        do {
            for try await chunk in incoming.chunks {
                try Task.checkCancellation()
                guard result == nil, chunk.size <= defaultStreamChunkSize,
                      Int64(chunk.size) <= fileWindow - (bytes - acknowledged),
                      Int64(chunk.size) <= maxBytes - bytes else {
                    throw ConnektError(.invalidRequest, "File exceeded expected length")
                }
                do { try sink.handle.write(contentsOf: chunk.bytes) }
                catch {
                    await finish(FileReply(status: "failed", reason: fileStorageCode(error).rawValue))
                    return
                }
                sha.update(data: chunk.bytes)
                let prevBytes = bytes
                bytes += Int64(chunk.size)
                let now = ProcessInfo.processInfo.systemUptime
                mpTracker?.markDone(start: prevBytes, end: bytes, transport: chunk.receivedGroup ?? activeGroup, now: now)
                lastActivity = now
                if progressGate.shouldEmit(now: now, force: request.size != nil && bytes >= request.size!) {
                    emitProgress(.sending, tracker: mpTracker, currentBytes: bytes)
                }
            }
            try Task.checkCancellation()
            guard result == nil else { return }
            if let size = request.size, size != bytes { throw ConnektError(.invalidRequest, "Truncated file") }
            digest = fileDigest(sha)
        } catch {
            await finish(FileReply(status: "failed", reason: "File write failed or stream interrupted"))
        }
    }

    private func receiveMultipathStream(_ incoming: InboundStream) async {
        guard let mpSink, let tracker = mpTracker, let totalSize = request.size, result == nil else {
            incoming.reject(reason: "Unaccepted multipath stream")
            return
        }
        mpStreams.append(incoming)
        mpWorkerCount += 1
        defer {
            mpWorkerCount -= 1
            if mpWorkerCount == 0 {
                let waiters = mpAllDrainedWaiters
                mpAllDrainedWaiters.removeAll()
                for (_, w) in waiters { w.resume() }
            }
        }
        let requestedGroup = incoming.meta["_mp_group"].flatMap { $0.isEmpty ? nil : $0 } ?? "single"
        var activeGroup = requestedGroup
        var pieces: [(start: Int64, end: Int64, group: String)] = []
        var hdrBuf = Data()
        hdrBuf.reserveCapacity(blockHeaderLen)
        var blockStart: Int64 = 0
        var blockRemaining: Int = 0
        var writePos: Int64 = 0
        do {
            for try await chunk in incoming.chunks {
                try Task.checkCancellation()
                guard result == nil else { break }
                guard chunk.size <= defaultStreamChunkSize else {
                    await finish(FileReply(status: "failed", reason: "File exceeded expected length"), preserveCheckpoint: false)
                    return
                }
                let data = chunk.bytes
                let group = chunk.receivedGroup ?? requestedGroup
                var pos = data.startIndex
                while pos < data.endIndex {
                    if blockRemaining == 0 {
                        let needHdr = blockHeaderLen - hdrBuf.count
                        let avail = data.endIndex - pos
                        let take = min(needHdr, avail)
                        hdrBuf.append(data[pos..<(pos + take)])
                        pos += take
                        if hdrBuf.count < blockHeaderLen {
                            break
                        }
                        guard let (off, len) = decodeBlockHeader(hdrBuf, offset: 0) else {
                            await finish(FileReply(status: "failed", reason: "File exceeded expected length"), preserveCheckpoint: false)
                            return
                        }
                        hdrBuf.removeAll(keepingCapacity: true)
                        let (end, overflow) = off.addingReportingOverflow(Int64(len))
                        guard !overflow, len > 0, len <= 8 * 1024 * 1024, off >= 0, end <= totalSize, end <= maxBytes else {
                            await finish(FileReply(status: "failed", reason: "File exceeded expected length"), preserveCheckpoint: false)
                            return
                        }
                        blockStart = off
                        blockRemaining = len
                        writePos = off
                        activeGroup = group
                        pieces.removeAll(keepingCapacity: true)
                        tracker.markActive(start: off, end: end, transport: group)
                        if pos >= data.endIndex {
                            break
                        }
                    }

                    let avail = data.endIndex - pos
                    let take = min(blockRemaining, avail)
                    let slice = data[pos..<(pos + take)]
                    let targetOffset = writePos
                    pos += take
                    writePos += Int64(take)
                    blockRemaining -= take

                    do {
                        try await runBlockingIO {
                            try mpSink.pwriteAll(offset: targetOffset, data: slice)
                        }
                    } catch {
                        if result != nil { return }
                        await finish(FileReply(status: "failed", reason: fileStorageCode(error).rawValue), preserveCheckpoint: false)
                        return
                    }
                    guard result == nil else { return }

                    let now = ProcessInfo.processInfo.systemUptime
                    lastActivity = now
                    if pieces.last?.group == group {
                        pieces[pieces.count - 1].end = writePos
                    } else {
                        pieces.append((targetOffset, writePos, group))
                    }

                    if blockRemaining == 0 {
                        tracker.clearActive(start: blockStart, transport: activeGroup)
                        for piece in pieces {
                            tracker.markDone(start: piece.start, end: piece.end, transport: piece.group, now: now)
                        }
                        bytes = tracker.totalCompletedBytes()

                        if now - mpLastCpFlush >= 0.25 || bytes - mpLastCpBytes >= 4 * 1024 * 1024 {
                            mpLastCpFlush = now
                            mpLastCpBytes = bytes
                            let ranges = tracker.completedRanges()
                            await runBlockingIONoThrow {
                                mpSink.saveCheckpoint(ranges: ranges)
                            }
                            guard result == nil else { return }
                        }
                        if progressGate.shouldEmit(now: now, force: bytes >= totalSize) {
                            emitProgress(.sending, tracker: tracker, currentBytes: bytes)
                        }
                    }
                }
            }
        } catch {
            // Individual worker stream abort/disconnect does not abort the whole transfer;
            // surviving workers or a resumed transfer can complete the remaining blocks.
        }
        if blockRemaining > 0 { tracker.clearActive(start: blockStart, transport: activeGroup) }
        if !cancelledExplicitly && result == nil {
            let ranges = tracker.completedRanges()
            if !ranges.isEmpty {
                await runBlockingIONoThrow {
                    mpSink.saveCheckpoint(ranges: ranges)
                }
            }
        }
    }

    private func waitWorkersDrained(timeoutSec: TimeInterval = 5.0) async {
        guard mpWorkerCount > 0 else { return }
        let waiterId = mpNextDrainWaiterId
        mpNextDrainWaiterId &+= 1
        let timer = Task { [weak self] in
            let ns = UInt64(max(0.05, timeoutSec) * 1_000_000_000.0)
            try? await Task.sleep(nanoseconds: ns)
            guard !Task.isCancelled, let self else { return }
            await self.expireDrainWaiter(waiterId)
        }
        defer { timer.cancel() }
        await withTaskCancellationHandler {
            await withCheckedContinuation { cont in
                if mpWorkerCount == 0 || result != nil || Task.isCancelled {
                    cont.resume()
                } else {
                    mpAllDrainedWaiters.append((waiterId, cont))
                }
            }
        } onCancel: { [weak self] in
            Task { await self?.expireDrainWaiter(waiterId) }
        }
        if mpWorkerCount > 0 && result == nil {
            for s in mpStreams { s.cancel(reason: "Commit drain timeout") }
        }
    }

    private func expireDrainWaiter(_ id: UInt64) {
        if let idx = mpAllDrainedWaiters.firstIndex(where: { $0.id == id }) {
            let (_, cont) = mpAllDrainedWaiters.remove(at: idx)
            cont.resume()
        }
    }

    func respond(_ message: FileCommand) async -> FileReply {
        if message.op == "offer", message != request {
            return FileReply(status: "failed", reason: "Conflicting offer")
        }
        if let result {
            if result.status == "saved", message.op == "commit",
               message.size != result.size || message.sha256 != result.sha256 {
                return FileReply(status: "failed", reason: "Different commit for saved file")
            }
            return result
        }
        switch message.op {
        case "interrupt":
            await cancel(explicit: false)
            return result ?? FileReply(status: "cancelled")
        case "cancel":
            await cancel(explicit: true)
            return result ?? FileReply(status: "cancelled")
        case "offer":
            if mpActive {
                return FileReply(
                    status: "accepted",
                    window: fileWindow,
                    receiverWindow: mpReceiverWindow,
                    multipath: true,
                    verifyProgress: request.verifyProgress == true ? true : nil,
                    chunkSize: mpBlockSize,
                    completedRanges: mpInitialRanges
                )
            }
            return sink == nil ? FileReply(status: "queued") : FileReply(status: "accepted", window: fileWindow)
        case "progress":
            if mpActive, request.verifyProgress == true, let verified = message.verifiedBytes,
               verified > senderVerifiedBytes, let size = request.size, verified <= size {
                senderVerifiedBytes = verified
                lastActivity = ProcessInfo.processInfo.systemUptime
            }
            acknowledged = bytes
            return FileReply(status: "receiving", bytes: bytes)
        case "commit":
            if mpActive {
                guard let tracker = mpTracker, let totalSize = request.size else {
                    return FileReply(status: "receiving", bytes: bytes)
                }
                if mpCommitting {
                    return FileReply(status: "receiving", bytes: tracker.totalCompletedBytes(),
                                     verifiedBytes: request.verifyProgress == true ? mpSink?.verifiedBytes : nil)
                }
                guard mpSink != nil else {
                    return FileReply(status: "receiving", bytes: tracker.totalCompletedBytes())
                }
                if tracker.totalCompletedBytes() < totalSize {
                    return FileReply(status: "receiving", bytes: tracker.totalCompletedBytes())
                }
                mpCommitting = true
                defer { mpCommitting = false }
                if mpWorkerCount > 0 {
                    await waitWorkersDrained(timeoutSec: 5.0)
                }
                if let result { return result }
                guard !cancelledExplicitly, !Task.isCancelled else {
                    return FileReply(status: "cancelled")
                }
                guard let mpSink = self.mpSink else {
                    return FileReply(status: "cancelled")
                }
                emitProgress(.confirming, tracker: tracker, currentBytes: totalSize)
                let reply: FileReply
                do {
                    let (hashedLen, actualDigest) = try await runBlockingIO {
                        try mpSink.syncAndSha256()
                    }
                    if let result { return result }
                    guard !cancelledExplicitly, !Task.isCancelled else {
                        return FileReply(status: "cancelled")
                    }
                    if hashedLen != totalSize || message.size != totalSize || message.sha256 != actualDigest {
                        reply = FileReply(status: "failed", reason: "File length or hash mismatch")
                    } else {
                        let id = key.id
                        let publishing = Task {
                            do {
                                let name = try await runBlockingIO { try mpSink.publish() }
                                return FileReply(status: "saved", id: id, name: name, size: totalSize, sha256: actualDigest)
                            } catch {
                                return FileReply(status: "failed", reason: fileStorageCode(error).rawValue)
                            }
                        }
                        publication = publishing
                        reply = await publishing.value
                    }
                } catch {
                    if let result { return result }
                    reply = FileReply(status: "failed", reason: fileStorageCode(error).rawValue)
                }
                if let result { return result }
                await finish(reply, preserveCheckpoint: false)
                return reply
            }
            guard let digest, let sink else { return FileReply(status: "receiving", bytes: bytes) }
            emitProgress(.confirming, tracker: mpTracker, currentBytes: bytes)
            let reply: FileReply
            if message.sha256 != digest || message.size != bytes {
                reply = FileReply(status: "failed", reason: "File length or hash mismatch")
            } else {
                do {
                    let name = try sink.publish()
                    reply = FileReply(status: "saved", id: key.id, name: name, size: bytes, sha256: digest)
                } catch {
                    reply = FileReply(status: "failed", reason: fileStorageCode(error).rawValue)
                }
            }
            await finish(reply)
            return reply
        default:
            return FileReply(status: "unknown")
        }
    }

    private func finish(_ proposed: FileReply, preserveCheckpoint: Bool? = nil) async {
        let reply: FileReply
        if let publication {
            reply = await publication.value
        } else {
            reply = proposed
        }
        guard result == nil else { return }
        result = reply
        publication = nil
        expiry?.cancel()
        if reply.status != "saved" {
            let reason = fileStorageFailure(reply.reason)?.message ?? "File transfer stopped"
            stream?.cancel(reason: reason)
            for s in mpStreams { s.cancel(reason: reason) }
            let waiters = mpAllDrainedWaiters
            mpAllDrainedWaiters.removeAll()
            for (_, w) in waiters { w.resume() }
        }
        if let mpSink {
            let shouldPreserve = preserveCheckpoint ?? (reply.status != "saved" && !cancelledExplicitly)
            if shouldPreserve, let tracker = mpTracker {
                let ranges = tracker.completedRanges()
                if !ranges.isEmpty {
                    mpSink.preserveOnDeinit = true
                    await runBlockingIONoThrow {
                        mpSink.saveCheckpoint(ranges: ranges)
                    }
                }
            }
        }
        if reply.status == "cancelled" { action?.cancel() }
        action = nil
        stream = nil
        mpStreams.removeAll()
        sink = nil
        mpSink = nil
        await inbox?.complete(key, offer: request, reply)
        await slots.release(key.peer)
        decision?.resume(returning: reply)
        decision = nil
        if let name = reply.name, reply.status == "saved" {
            emitProgress(.saved, tracker: mpTracker, currentBytes: reply.size ?? bytes)
            completion?.resume(returning: name)
        } else {
            completion?.resume(throwing: reply.failure)
        }
        completion = nil
    }
}

/// Never put a local filesystem path or operating system error on the wire.
func fileStorageCode(_ error: Error) -> ErrorCode {
    let ns = error as NSError
    if ns.domain == NSPOSIXErrorDomain {
        let code = Int32(ns.code)
        if [EACCES, EPERM, EROFS].contains(code) { return .permissionDenied }
        if [ENOSPC, EDQUOT].contains(code) { return .insufficientStorage }
        if [ENOTSUP, EOPNOTSUPP, ENOSYS, EXDEV].contains(code) { return .storageUnsupported }
    }
    if ns.domain == NSCocoaErrorDomain {
        switch CocoaError.Code(rawValue: ns.code) {
        case .fileWriteNoPermission, .fileReadNoPermission, .fileWriteVolumeReadOnly: return .permissionDenied
        case .fileWriteOutOfSpace: return .insufficientStorage
        case .fileWriteUnsupportedScheme: return .storageUnsupported
        default: break
        }
    }
    if let cause = ns.userInfo[NSUnderlyingErrorKey] as? Error { return fileStorageCode(cause) }
    return .destinationUnavailable
}

/// Keep the directory descriptor open so changing a path or inserting a symlink cannot redirect commit.
private final class FileSink {
    private let fd: Int32
    private let temp = ".connekt-\(UUID().uuidString).part"
    private let name: String
    private let renameCollisions: Bool
    let handle: FileHandle

    init(directory: URL, name: String, renameCollisions: Bool) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let dir = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard dir >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        if !renameCollisions {
            var info = stat()
            let exists = fstatat(dir, name, &info, AT_SYMLINK_NOFOLLOW) == 0
            if exists || errno != ENOENT {
                let code = exists ? EEXIST : errno
                close(dir)
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
            }
        }
        let file = openat(dir, temp, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard file >= 0 else {
            let code = errno
            close(dir)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        fd = dir
        self.name = name
        self.renameCollisions = renameCollisions
        handle = FileHandle(fileDescriptor: file, closeOnDealloc: true)
    }

    deinit {
        try? handle.close()
        unlinkat(fd, temp, 0)
        close(fd)
    }

    func publish() throws -> String {
        try handle.synchronize()
        try handle.close()
        for index in 0..<(renameCollisions ? 1000 : 1) {
            let candidate = collisionFileName(name, index: index)
            if renameatx_np(fd, temp, fd, candidate, UInt32(RENAME_EXCL)) == 0 { return candidate }
            guard errno == EEXIST else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        }
        throw CocoaError(.fileWriteFileExists)
    }
}

private func runBlockingIO<T: Sendable>(
    _ work: @escaping @Sendable () throws -> T
) async throws -> T {
    try await withCheckedThrowingContinuation { cont in
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                cont.resume(returning: try work())
            } catch {
                cont.resume(throwing: error)
            }
        }
    }
}

private func runBlockingIONoThrow(
    _ work: @escaping @Sendable () -> Void
) async {
    await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
        DispatchQueue.global(qos: .userInitiated).async {
            work()
            cont.resume()
        }
    }
}

private final class MultipathResumeSink: @unchecked Sendable {
    private let lock = NSLock()
    private let dirFd: Int32
    private let checkpointDirFd: Int32
    private let lease: ResumeCheckpointLease
    let partFd: Int32
    let partURL: URL
    let metaURL: URL
    let initialRanges: [(Int64, Int64)]
    private let name: String
    private let renameCollisions: Bool
    private let src: String
    private let channel: String
    private let fingerprint: String
    private let totalSize: Int64
    private var activeIO = 0
    private var hashReadTime: TimeInterval = 0
    private var hashReadBytes: Int64 = 0
    var verifiedBytes: Int64 { lock.withLock { hashReadBytes } }
    var lastHashRead: TimeInterval { lock.withLock { hashReadTime } }
    private var closeRequested = false
    private var closed = false
    private var published = false
    private var preserveOnDeinitValue = false

    var preserveOnDeinit: Bool {
        get { lock.withLock { preserveOnDeinitValue } }
        set { lock.withLock { preserveOnDeinitValue = newValue } }
    }

    init(
        directory: URL,
        name: String,
        renameCollisions: Bool,
        src: String,
        channel: String,
        fingerprint: String,
        totalSize: Int64
    ) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let dir = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard dir >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        if !renameCollisions {
            var info = stat()
            let exists = fstatat(dir, name, &info, AT_SYMLINK_NOFOLLOW) == 0
            if exists || errno != ENOENT {
                let code = exists ? EEXIST : errno
                close(dir)
                throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
            }
        }
        // Acquire the logical key before checking either location: loading an old record
        // may itself remove an expired pair. Keep this lease through publication and cleanup.
        let managed: URL
        do {
            managed = try ResumeCheckpointStore.managedDirectory(in: directory)
            let key = ResumeCheckpointStore.keyHash(src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize)
            self.lease = try ResumeCheckpointLease(directory: managed, key: key)
        } catch {
            close(dir)
            throw error
        }
        let legacy = ResumeCheckpointStore.load(
            directory: directory, lease: lease, src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize
        )
        let storage = legacy == nil ? managed : directory
        let storageFd = open(storage.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard storageFd >= 0 else {
            let code = errno
            close(dir)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        if legacy == nil { ResumeCheckpointStore.cleanupExpired(directory: storage, lockDirectory: managed) }
        let loaded = legacy ?? ResumeCheckpointStore.load(
            directory: storage, lease: lease, src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize
        )
        let (pURL, mURL): (URL, URL)
        let ranges: [(Int64, Int64)]
        let flags: Int32
        if let loaded {
            pURL = loaded.part
            mURL = loaded.meta
            ranges = loaded.ranges
            flags = O_RDWR | O_NOFOLLOW | O_CLOEXEC
        } else {
            (pURL, mURL) = ResumeCheckpointStore.checkpointURLs(
                directory: storage, src: src, channel: channel, name: name, fingerprint: fingerprint, totalSize: totalSize
            )
            ranges = []
            flags = O_RDWR | O_CREAT | O_TRUNC | O_NOFOLLOW | O_CLOEXEC
        }
        let pfd = openat(storageFd, pURL.lastPathComponent, flags, 0o600)
        guard pfd >= 0 else {
            let code = errno
            close(storageFd)
            close(dir)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        self.dirFd = dir
        self.checkpointDirFd = storageFd
        self.partFd = pfd
        self.partURL = pURL
        self.metaURL = mURL
        self.initialRanges = ranges
        self.name = name
        self.renameCollisions = renameCollisions
        self.src = src
        self.channel = channel
        self.fingerprint = fingerprint
        self.totalSize = totalSize
    }

    deinit {
        if !closed {
            close(partFd)
            closed = true
        }
        if !published && !preserveOnDeinitValue {
            unlinkat(checkpointDirFd, partURL.lastPathComponent, 0)
            unlinkat(checkpointDirFd, metaURL.lastPathComponent, 0)
        }
        close(checkpointDirFd)
        close(dirFd)
    }

    private func beginIO() -> Bool {
        lock.withLock {
            guard !closed && !closeRequested else { return false }
            activeIO += 1
            return true
        }
    }

    private func endIO() {
        let shouldClose: Bool = lock.withLock {
            activeIO -= 1
            if closeRequested && activeIO == 0 && !closed {
                closed = true
                return true
            }
            return false
        }
        if shouldClose {
            close(partFd)
        }
    }

    func pwriteAll(offset: Int64, data: Data) throws {
        guard beginIO() else {
            throw ConnektError(.streamCancelled, "Multipath sink closed")
        }
        defer { endIO() }
        try posixPwriteAll(fd: partFd, offset: offset, data: data)
    }

    func saveCheckpoint(ranges: [(Int64, Int64)]) {
        ResumeCheckpointStore.save(
            metaURL: metaURL,
            src: src,
            channel: channel,
            name: name,
            fingerprint: fingerprint,
            totalSize: totalSize,
            ranges: ranges
        )
    }

    func syncAndSha256() throws -> (Int64, String) {
        guard beginIO() else {
            throw ConnektError(.streamCancelled, "Multipath sink closed")
        }
        defer { endIO() }
        if fsync(partFd) != 0 {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        return try sha256Fd(partFd) { total in
            lock.withLock { hashReadTime = ProcessInfo.processInfo.systemUptime; hashReadBytes = total }
        }
    }

    func publish() throws -> String {
        let closeNow: Bool = lock.withLock {
            closeRequested = true
            if activeIO == 0 && !closed {
                closed = true
                return true
            }
            return false
        }
        if closeNow {
            close(partFd)
        }
        for index in 0..<(renameCollisions ? 1000 : 1) {
            let candidate = collisionFileName(name, index: index)
            if renameatx_np(checkpointDirFd, partURL.lastPathComponent, dirFd, candidate, UInt32(RENAME_EXCL)) == 0 {
                lock.withLock { published = true }
                unlinkat(checkpointDirFd, metaURL.lastPathComponent, 0)
                return candidate
            }
            guard errno == EEXIST else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        }
        throw CocoaError(.fileWriteFileExists)
    }
}
