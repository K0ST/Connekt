import Foundation

/// Default chunk size (64 KiB) used for automatic stream slicing.
public let defaultStreamChunkSize: Int = 64 * 1024

/// Sender handle for a 0-RTT unidirectional outbound stream.
public final class OutboundStream: @unchecked Sendable {
    public let streamId: UInt32
    public let channel: String

    private let lock = NSLock()
    private var closed = false
    private var failure: ConnektError?
    private var writing = false
    private var nextWriterId: UInt64 = 0
    private typealias Writer = (id: UInt64, continuation: CheckedContinuation<Void, Error>)
    private var waitingWriters: [Writer] = []
    private var pendingClose: (code: ErrorCode?, reason: String?)?
    private let chunkSize: Int
    private let writeChunkFn: @Sendable (UInt32, Data) async throws -> Void
    private let tryWriteChunksFn: @Sendable (UInt32, [Data]) -> Bool
    private let closeFn: @Sendable (UInt32, ErrorCode?, String?) -> Void

    internal init(
        streamId: UInt32,
        channel: String,
        chunkSize: Int = defaultStreamChunkSize,
        writeChunkFn: @escaping @Sendable (UInt32, Data) async throws -> Void,
        tryWriteChunksFn: @escaping @Sendable (UInt32, [Data]) -> Bool,
        closeFn: @escaping @Sendable (UInt32, ErrorCode?, String?) -> Void
    ) {
        self.streamId = streamId
        self.channel = channel
        self.chunkSize = min(ProtocolConstants.maxPayloadLen, max(1024, chunkSize))
        self.writeChunkFn = writeChunkFn
        self.tryWriteChunksFn = tryWriteChunksFn
        self.closeFn = closeFn
    }

    public var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return closed
    }

    #if DEBUG
    internal var pendingWriterCount: Int { lock.withLock { waitingWriters.count } }
    #endif

    internal func onRemoteTerminated(code: ErrorCode, message: String) {
        terminate(ConnektError(code, message), notifyReceiver: false)
    }

    private var closedErrorLocked: ConnektError {
        failure ?? ConnektError(.streamCancelled, "Stream is already closed")
    }

    // Reserve the entire write, including all of its chunks, without holding a
    // thread or a lock across a transport await. Other streams remain independent.
    private func beginWrite() async throws {
        let id: UInt64? = try lock.withLock {
            guard !closed else { throw closedErrorLocked }
            if !writing {
                writing = true
                return nil
            }
            nextWriterId &+= 1
            return nextWriterId
        }
        guard let id else { return }
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                lock.lock()
                if Task.isCancelled {
                    lock.unlock()
                    continuation.resume(throwing: CancellationError())
                } else if closed {
                    let error = closedErrorLocked
                    lock.unlock()
                    continuation.resume(throwing: error)
                } else if !writing {
                    writing = true
                    lock.unlock()
                    continuation.resume()
                } else {
                    waitingWriters.append((id, continuation))
                    lock.unlock()
                }
            }
        } onCancel: {
            let writer = self.lock.withLock { () -> Writer? in
                guard let index = self.waitingWriters.firstIndex(where: { $0.id == id }) else { return nil }
                return self.waitingWriters.remove(at: index)
            }
            writer?.continuation.resume(throwing: CancellationError())
        }
    }

    private func endWrite() {
        lock.lock()
        if !waitingWriters.isEmpty {
            let next = waitingWriters.removeFirst()
            lock.unlock()
            next.continuation.resume()
            return
        }
        writing = false
        let close = pendingClose
        pendingClose = nil
        lock.unlock()
        if let close { closeFn(streamId, close.code, close.reason) }
    }

    private func checkWriter() throws {
        try Task.checkCancellation()
        // A clean close drains accepted writes. Only errors interrupt them.
        if let error = lock.withLock({ failure }) { throw error }
    }

    /// Reliably writes `data`, automatically slicing into 64 KiB chunks.
    public func write(_ data: Data) async throws {
        _ = try await writeCounted(data)
    }

    internal func writeCounted(_ data: Data) async throws -> Int {
        try await beginWrite()
        defer { endWrite() }
        var offset = data.startIndex
        var frames = 0
        do {
            while offset < data.endIndex {
                try checkWriter()
                let end = data.index(offset, offsetBy: chunkSize, limitedBy: data.endIndex) ?? data.endIndex
                let chunk = (offset == data.startIndex && end == data.endIndex && data.startIndex == 0)
                    ? data
                    : Data(data[offset..<end])
                try await writeChunkFn(streamId, chunk)
                frames += 1
                offset = end
            }
            return frames
        } catch {
            if offset != data.startIndex || isClosed { abort(reason: "Stream write interrupted") }
            throw error
        }
    }

    public func write(_ text: String) async throws {
        try await write(Data(text.utf8))
    }

    public func write(_ payload: Payload) async throws {
        try await write(payload.bytes)
    }

    /// Non-blocking atomic all-or-nothing write mirroring `ConnektChannel.post`.
    ///
    /// Returns `false` while another write on this stream is in progress.
    /// Slices `data` into `chunkSize` (64 KiB) chunks and reserves outbound bulk-queue capacity for
    /// the entire batch atomically. If capacity is insufficient (including when a single payload
    /// exceeds the default bulk-queue capacity of 32 x 64 KiB = 2 MiB), zero partial chunks are
    /// enqueued and `false` is returned so callers can safely retry without duplicating data.
    /// Use `try await write(_:)` or `try await writeFrom(fileURL:)` for arbitrarily large payloads.
    @discardableResult
    public func tryWrite(_ data: Data) -> Bool {
        let acquired = lock.withLock {
            guard !closed, !writing else { return false }
            writing = true
            return true
        }
        guard acquired else { return false }
        defer { endWrite() }
        if data.isEmpty { return true }
        // An impossible batch should fail before copying any of the caller's data.
        let count = 1 + (data.count - 1) / chunkSize
        guard count <= OutboundScheduler.defaultBulkCapacity else { return false }
        var chunks: [Data] = []
        chunks.reserveCapacity(count)
        var offset = data.startIndex
        while offset < data.endIndex {
            let end = data.index(offset, offsetBy: chunkSize, limitedBy: data.endIndex) ?? data.endIndex
            let chunk = (offset == data.startIndex && end == data.endIndex && data.startIndex == 0)
                ? data
                : Data(data[offset..<end])
            chunks.append(chunk)
            offset = end
        }
        if lock.withLock({ failure != nil }) { return false }
        return tryWriteChunksFn(streamId, chunks)
    }

    /// Non-blocking atomic UTF-8 write; see `tryWrite(_: Data)` for 2 MiB bulk-queue ceiling semantics.
    @discardableResult
    public func tryWrite(_ text: String) -> Bool {
        tryWrite(Data(text.utf8))
    }

    /// Non-blocking atomic `Payload` write; see `tryWrite(_: Data)` for 2 MiB bulk-queue ceiling semantics.
    @discardableResult
    public func tryWrite(_ payload: Payload) -> Bool {
        tryWrite(payload.bytes)
    }

    /// Streams from a local file URL in constant O(1) memory (`chunkSize` buffer).
    @discardableResult
    public func writeFrom(fileURL: URL, chunkSize: Int = defaultStreamChunkSize) async throws -> Int64 {
        try await beginWrite()
        defer { endWrite() }
        do {
            try checkWriter()
            let handle = try FileHandle(forReadingFrom: fileURL)
            defer { try? handle.close() }
            let readSize = min(ProtocolConstants.maxPayloadLen, max(1024, chunkSize))
            var total: Int64 = 0
            while true {
                try checkWriter()
                // A fast async writer may never suspend. Drain FileHandle's
                // autoreleased read buffers after each chunk, even on that path.
                let chunk = try autoreleasepool { try handle.read(upToCount: readSize) } ?? Data()
                if chunk.isEmpty { break }
                try await writeChunkFn(streamId, chunk)
                total += Int64(chunk.count)
            }
            return total
        } catch {
            // An open stream must never leave its reader waiting or report a partial file as EOF.
            // Keep local paths and the original error on this side of the connection.
            abort(reason: error is CancellationError ? "File transfer cancelled" : "File transfer failed")
            throw error
        }
    }

    /// Rejects new writes and sends EOF once all accepted writes have completed.
    public func close() {
        lock.lock()
        guard !closed else {
            lock.unlock()
            return
        }
        closed = true
        let deferClose = writing
        if deferClose { pendingClose = (nil, nil) }
        lock.unlock()
        if !deferClose { closeFn(streamId, nil, nil) }
    }

    /// Aborts the stream with an error so receivers fail rather than observing EOF.
    public func abort(reason: String = "aborted") {
        terminate(ConnektError(.handlerError, reason), notifyReceiver: true)
    }

    /// A missing worker's ranges can move to another link. Keep this distinct from a local source failure.
    internal func cancelFileWorker() {
        terminate(ConnektError(.streamCancelled, "File worker interrupted"), notifyReceiver: true)
    }

    private func terminate(_ error: ConnektError, notifyReceiver: Bool) {
        lock.lock()
        guard !closed || (pendingClose != nil && failure == nil) else {
            lock.unlock()
            return
        }
        closed = true
        failure = error
        let waiting = waitingWriters
        waitingWriters.removeAll()
        let sendNow = notifyReceiver && !writing
        pendingClose = notifyReceiver && writing ? (error.code, error.message) : nil
        lock.unlock()
        for writer in waiting { writer.continuation.resume(throwing: error) }
        if sendNow { closeFn(streamId, error.code, error.message) }
    }
}

/// Receiver handle for an incoming unidirectional stream.
public final class InboundStream: @unchecked Sendable {
    internal static let defaultMaxBufferedChunks = 256
    internal static let defaultMaxBufferedBytes = 8 * 1024 * 1024

    private final class ReceiveQueue: @unchecked Sendable {
        private enum TerminalState {
            case eof
            case error(ConnektError)
        }

        private let lock = NSLock()
        private let maxBufferedChunks: Int
        private let maxBufferedBytes: Int
        private var buffer: [Payload?] = []
        private var headIndex = 0
        private var bufferedBytesValue = 0
        private var terminalState: TerminalState?
        private var waiterIdSeq: UInt64 = 1
        private var waiters: [(UInt64, CheckedContinuation<Payload?, Error>)] = []

        init(maxBufferedChunks: Int, maxBufferedBytes: Int) {
            self.maxBufferedChunks = max(1, maxBufferedChunks)
            self.maxBufferedBytes = max(1, maxBufferedBytes)
        }

        var isFinished: Bool {
            lock.withLock { terminalState != nil }
        }

        var bufferedChunkCount: Int {
            lock.withLock { buffer.count - headIndex }
        }

        var bufferedByteCount: Int {
            lock.withLock { bufferedBytesValue }
        }

        var waiterCount: Int {
            lock.withLock { waiters.count }
        }

        /// Enqueues an incoming chunk or hands it directly to an active awaiting consumer.
        /// Returns an overflow reason string if the bounded backlog limit was exceeded (in which
        /// case the queue fails explicitly with `.streamCancelled` and immediately reclaims memory).
        func push(_ data: Data, receivedGroup: String?) -> String? {
            lock.lock()
            guard terminalState == nil else {
                lock.unlock()
                return nil
            }
            if !waiters.isEmpty {
                let directWaiter = waiters.removeFirst().1
                lock.unlock()
                directWaiter.resume(returning: Payload(data, receivedGroup: receivedGroup))
                return nil
            }

            let pendingCount = buffer.count - headIndex
            let nextCount = pendingCount + 1
            let nextBytes = bufferedBytesValue + data.count
            if nextCount > maxBufferedChunks || nextBytes > maxBufferedBytes {
                let reason = "Inbound stream receive buffer limit exceeded (\(nextCount)/\(maxBufferedChunks) chunks, \(nextBytes)/\(maxBufferedBytes) bytes)"
                buffer.removeAll(keepingCapacity: false)
                headIndex = 0
                bufferedBytesValue = 0
                terminalState = .error(ConnektError(.streamCancelled, reason))
                lock.unlock()
                return reason
            }

            buffer.append(Payload(data, receivedGroup: receivedGroup))
            bufferedBytesValue = nextBytes
            lock.unlock()
            return nil
        }

        func finish(error: ConnektError?) {
            let pendingWaiters: [(UInt64, CheckedContinuation<Payload?, Error>)]
            lock.lock()
            guard terminalState == nil else {
                lock.unlock()
                return
            }
            terminalState = error.map(TerminalState.error) ?? .eof
            pendingWaiters = waiters
            waiters.removeAll()
            lock.unlock()

            for (_, pendingWaiter) in pendingWaiters {
                if let error {
                    pendingWaiter.resume(throwing: error)
                } else {
                    pendingWaiter.resume(returning: nil)
                }
            }
        }

        /// Locally cancels or rejects this stream, discarding unread buffered chunks immediately
        /// and failing any suspended/future readers with `error` (so `readTo`/`chunks` never
        /// mistake partial data for a complete transfer). Returns `true` when remote has not yet
        /// closed the stream and should still be notified upstream.
        func terminateLocally(error: ConnektError) -> Bool {
            let pendingWaiters: [(UInt64, CheckedContinuation<Payload?, Error>)]
            let shouldNotifyUpstream: Bool
            lock.lock()
            switch terminalState {
            case nil:
                shouldNotifyUpstream = true
            case .eof:
                // If unread buffered chunks remain when the caller explicitly cancels/rejects,
                // discard them and fail the reader instead of returning partial/ignored EOF.
                guard headIndex < buffer.count else {
                    lock.unlock()
                    return false
                }
                shouldNotifyUpstream = false
            case .error:
                lock.unlock()
                return false
            }
            terminalState = .error(error)
            buffer.removeAll(keepingCapacity: false)
            headIndex = 0
            bufferedBytesValue = 0
            pendingWaiters = waiters
            waiters.removeAll()
            lock.unlock()

            for (_, pendingWaiter) in pendingWaiters {
                pendingWaiter.resume(throwing: error)
            }
            return shouldNotifyUpstream
        }

        func next() async throws -> Payload? {
            enum FastResult {
                case payload(Payload)
                case eof
                case failure(Error)
                case needWait(UInt64)
            }

            let fast: FastResult = lock.withLock {
                if let nextPayload = popLocked() {
                    return .payload(nextPayload)
                }
                if let state = terminalState {
                    switch state {
                    case .eof:
                        return .eof
                    case .error(let err):
                        return .failure(err)
                    }
                }
                let id = waiterIdSeq
                waiterIdSeq &+= 1
                return .needWait(id)
            }

            switch fast {
            case .payload(let p):
                return p
            case .eof:
                return nil
            case .failure(let err):
                throw err
            case .needWait(let myWaiterId):
                return try await withTaskCancellationHandler {
                    try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Payload?, Error>) in
                        lock.lock()
                        if Task.isCancelled {
                            lock.unlock()
                            cont.resume(throwing: CancellationError())
                            return
                        }
                        if let nextPayload = popLocked() {
                            lock.unlock()
                            cont.resume(returning: nextPayload)
                            return
                        }
                        if let state = terminalState {
                            lock.unlock()
                            switch state {
                            case .eof:
                                cont.resume(returning: nil)
                            case .error(let err):
                                cont.resume(throwing: err)
                            }
                            return
                        }
                        waiters.append((myWaiterId, cont))
                        lock.unlock()
                    }
                } onCancel: { [weak self] in
                    guard let self else { return }
                    let cancelled: CheckedContinuation<Payload?, Error>?
                    self.lock.lock()
                    if let idx = self.waiters.firstIndex(where: { $0.0 == myWaiterId }) {
                        cancelled = self.waiters.remove(at: idx).1
                    } else {
                        cancelled = nil
                    }
                    self.lock.unlock()
                    cancelled?.resume(throwing: CancellationError())
                }
            }
        }

        private func popLocked() -> Payload? {
            guard headIndex < buffer.count else { return nil }
            let item = buffer[headIndex]
            buffer[headIndex] = nil
            headIndex += 1
            if let item {
                bufferedBytesValue = max(0, bufferedBytesValue - item.size)
            }
            if headIndex >= buffer.count {
                buffer.removeAll(keepingCapacity: false)
                headIndex = 0
            } else if headIndex >= 64 && headIndex * 2 >= buffer.count {
                buffer.removeFirst(headIndex)
                headIndex = 0
            }
            return item
        }
    }

    public let streamId: UInt32
    public let src: String
    public let channel: String
    public let meta: [String: String]
    public let chunks: AsyncThrowingStream<Payload, Error>

    private let queue: ReceiveQueue
    private let terminateUpstreamFn: @Sendable (UInt32, ErrorCode, String) -> Void

    internal init(
        streamId: UInt32,
        src: String,
        channel: String,
        meta: [String: String],
        maxBufferedChunks: Int = InboundStream.defaultMaxBufferedChunks,
        maxBufferedBytes: Int = InboundStream.defaultMaxBufferedBytes,
        terminateUpstreamFn: @escaping @Sendable (UInt32, ErrorCode, String) -> Void
    ) {
        self.streamId = streamId
        self.src = src
        self.channel = channel
        self.meta = meta
        self.terminateUpstreamFn = terminateUpstreamFn

        let queue = ReceiveQueue(
            maxBufferedChunks: maxBufferedChunks,
            maxBufferedBytes: maxBufferedBytes
        )
        self.queue = queue
        self.chunks = AsyncThrowingStream<Payload, Error> {
            try await queue.next()
        }
    }

    public var isFinished: Bool {
        queue.isFinished
    }

    #if DEBUG
    internal var bufferedChunkCount: Int {
        queue.bufferedChunkCount
    }

    internal var bufferedByteCount: Int {
        queue.bufferedByteCount
    }

    internal var pendingWaiterCount: Int {
        queue.waiterCount
    }
    #endif

    internal func pushChunk(_ data: Data, receivedGroup: String? = nil) {
        if let overflowReason = queue.push(data, receivedGroup: receivedGroup) {
            terminateUpstreamFn(streamId, .streamCancelled, overflowReason)
        }
    }

    internal func finish(error: ConnektError? = nil) {
        queue.finish(error: error)
    }

    /// Streams into a temporary sibling file and replaces the destination only after clean EOF.
    @discardableResult
    public func readTo(fileURL: URL) async throws -> Int64 {
        do {
            try Task.checkCancellation()
            let fileManager = FileManager.default
            guard fileURL.isFileURL else { throw CocoaError(.fileWriteUnsupportedScheme) }
            var isDirectory: ObjCBool = false
            if fileManager.fileExists(atPath: fileURL.path, isDirectory: &isDirectory), isDirectory.boolValue {
                throw CocoaError(.fileWriteInvalidFileName)
            }
            let partial = fileURL.deletingLastPathComponent()
                .appendingPathComponent(".connekt-\(UUID().uuidString).part")
            try Data().write(to: partial, options: .withoutOverwriting)
            defer { try? fileManager.removeItem(at: partial) }
            let handle = try FileHandle(forWritingTo: partial)
            var total: Int64 = 0
            do {
                for try await chunk in chunks {
                    try Task.checkCancellation()
                    try handle.write(contentsOf: chunk.bytes)
                    total += Int64(chunk.size)
                }
                try handle.close()
            } catch {
                try? handle.close()
                throw error
            }
            // AsyncThrowingStream may end iteration normally when its task is cancelled.
            try Task.checkCancellation()
            if fileManager.fileExists(atPath: fileURL.path) {
                _ = try fileManager.replaceItemAt(fileURL, withItemAt: partial)
            } else {
                try fileManager.moveItem(at: partial, to: fileURL)
            }
            return total
        } catch {
            cancel(reason: error is CancellationError ? "File transfer cancelled" : "File transfer failed")
            throw error
        }
    }

    /// Rejects this stream (typically after inspecting `meta`), sending `STREAM_REJECTED` upstream.
    public func reject(reason: String = "rejected") {
        terminate(code: .streamRejected, reason: reason)
    }

    /// Cancels this stream mid-transfer and notifies the sender with `STREAM_CANCELLED`.
    public func cancel(reason: String = "cancelled") {
        terminate(code: .streamCancelled, reason: reason)
    }

    private func terminate(code: ErrorCode, reason: String) {
        let localMessage = code == .streamRejected
            ? "Stream rejected: \(reason)"
            : "Stream cancelled: \(reason)"
        let localError = ConnektError(.streamCancelled, localMessage)
        guard queue.terminateLocally(error: localError) else { return }
        terminateUpstreamFn(streamId, code, reason)
    }
}
