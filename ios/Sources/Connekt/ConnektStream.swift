import Foundation

/// Default chunk size (64 KiB) used for automatic stream slicing.
public let defaultStreamChunkSize: Int = 64 * 1024

/// Sender handle for a 0-RTT unidirectional outbound stream.
public final class OutboundStream: @unchecked Sendable {
    public let streamId: UInt32
    public let channel: String

    private let lock = NSLock()
    private var closed = false
    private var remoteError: ConnektError?
    private let chunkSize: Int
    private let writeChunkFn: @Sendable (UInt32, Data) async throws -> Void
    private let tryWriteChunkFn: @Sendable (UInt32, Data) -> Bool
    private let closeFn: @Sendable (UInt32, ErrorCode?, String?) -> Void

    internal init(
        streamId: UInt32,
        channel: String,
        chunkSize: Int = defaultStreamChunkSize,
        writeChunkFn: @escaping @Sendable (UInt32, Data) async throws -> Void,
        tryWriteChunkFn: @escaping @Sendable (UInt32, Data) -> Bool,
        closeFn: @escaping @Sendable (UInt32, ErrorCode?, String?) -> Void
    ) {
        self.streamId = streamId
        self.channel = channel
        self.chunkSize = max(1024, chunkSize)
        self.writeChunkFn = writeChunkFn
        self.tryWriteChunkFn = tryWriteChunkFn
        self.closeFn = closeFn
    }

    public var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return closed
    }

    internal func onRemoteTerminated(code: ErrorCode, message: String) {
        lock.lock()
        if remoteError == nil {
            remoteError = ConnektError(code, message)
        }
        closed = true
        lock.unlock()
    }

    private func checkOpen() throws {
        lock.lock()
        let isClosedNow = closed
        let err = remoteError
        lock.unlock()
        if isClosedNow {
            throw err ?? ConnektError(.streamCancelled, "Stream is already closed")
        }
    }

    /// Reliably writes `data`, automatically slicing into 64 KiB chunks.
    public func write(_ data: Data) async throws {
        try checkOpen()
        if data.isEmpty { return }
        var offset = data.startIndex
        while offset < data.endIndex {
            try checkOpen()
            let end = data.index(offset, offsetBy: chunkSize, limitedBy: data.endIndex) ?? data.endIndex
            try await writeChunkFn(streamId, Data(data[offset..<end]))
            offset = end
        }
    }

    public func write(_ text: String) async throws {
        try await write(Data(text.utf8))
    }

    public func write(_ payload: Payload) async throws {
        try await write(payload.bytes)
    }

    /// Non-blocking write mirroring `ConnektChannel.post`.
    @discardableResult
    public func tryWrite(_ data: Data) -> Bool {
        if isClosed { return false }
        if data.isEmpty { return true }
        var offset = data.startIndex
        while offset < data.endIndex {
            if isClosed { return false }
            let end = data.index(offset, offsetBy: chunkSize, limitedBy: data.endIndex) ?? data.endIndex
            if !tryWriteChunkFn(streamId, Data(data[offset..<end])) {
                return false
            }
            offset = end
        }
        return true
    }

    @discardableResult
    public func tryWrite(_ text: String) -> Bool {
        tryWrite(Data(text.utf8))
    }

    @discardableResult
    public func tryWrite(_ payload: Payload) -> Bool {
        tryWrite(payload.bytes)
    }

    /// Streams from a local file URL in constant O(1) memory (`chunkSize` buffer).
    @discardableResult
    public func writeFrom(fileURL: URL, chunkSize: Int = defaultStreamChunkSize) async throws -> Int64 {
        let handle = try FileHandle(forReadingFrom: fileURL)
        defer { try? handle.close() }
        let readSize = max(1024, chunkSize)
        var total: Int64 = 0
        while true {
            try checkOpen()
            let chunk = try handle.read(upToCount: readSize) ?? Data()
            if chunk.isEmpty { break }
            try await writeChunkFn(streamId, chunk)
            total += Int64(chunk.count)
        }
        return total
    }

    /// Cleanly closes the stream, sending EOF (`STREAM_CLOSE`) to receivers.
    public func close() {
        lock.lock()
        let shouldClose = !closed
        closed = true
        lock.unlock()
        if shouldClose {
            closeFn(streamId, nil, nil)
        }
    }

    /// Aborts the stream with an error so receivers fail rather than observing EOF.
    public func abort(reason: String = "aborted") {
        lock.lock()
        let shouldClose = !closed
        closed = true
        lock.unlock()
        if shouldClose {
            closeFn(streamId, .handlerError, reason)
        }
    }
}

/// Receiver handle for an incoming unidirectional stream.
public final class InboundStream: @unchecked Sendable {
    public let streamId: UInt32
    public let src: String
    public let channel: String
    public let meta: [String: String]
    public let chunks: AsyncThrowingStream<Payload, Error>

    private let lock = NSLock()
    private var finished = false
    private let continuation: AsyncThrowingStream<Payload, Error>.Continuation
    private let terminateUpstreamFn: @Sendable (UInt32, ErrorCode, String) -> Void

    internal init(
        streamId: UInt32,
        src: String,
        channel: String,
        meta: [String: String],
        terminateUpstreamFn: @escaping @Sendable (UInt32, ErrorCode, String) -> Void
    ) {
        self.streamId = streamId
        self.src = src
        self.channel = channel
        self.meta = meta
        self.terminateUpstreamFn = terminateUpstreamFn

        var captured: AsyncThrowingStream<Payload, Error>.Continuation!
        self.chunks = AsyncThrowingStream<Payload, Error> { cont in
            captured = cont
        }
        self.continuation = captured
    }

    public var isFinished: Bool {
        lock.lock()
        defer { lock.unlock() }
        return finished
    }

    internal func pushChunk(_ data: Data) {
        if !isFinished {
            continuation.yield(Payload(data))
        }
    }

    internal func finish(error: ConnektError? = nil) {
        lock.lock()
        let shouldFinish = !finished
        finished = true
        lock.unlock()
        guard shouldFinish else { return }
        if let error {
            continuation.finish(throwing: error)
        } else {
            continuation.finish()
        }
    }

    /// Streams all incoming chunks directly to a local file URL in constant O(1) memory.
    @discardableResult
    public func readTo(fileURL: URL) async throws -> Int64 {
        FileManager.default.createFile(atPath: fileURL.path, contents: nil)
        let handle = try FileHandle(forWritingTo: fileURL)
        defer { try? handle.close() }
        var total: Int64 = 0
        for try await chunk in chunks {
            try handle.write(contentsOf: chunk.bytes)
            total += Int64(chunk.size)
        }
        return total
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
        lock.lock()
        let shouldTerminate = !finished
        finished = true
        lock.unlock()
        guard shouldTerminate else { return }
        continuation.finish()
        terminateUpstreamFn(streamId, code, reason)
    }
}
