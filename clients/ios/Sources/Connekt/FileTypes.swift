import Foundation

/// Bytes reached the receiver's verified destination. A stream EOF alone cannot produce a receipt.
public struct FileReceipt: Equatable, Sendable {
    public let id: String
    public let name: String
    public let size: Int64
    public let sha256: String

    public init(id: String, name: String, size: Int64, sha256: String) {
        self.id = id
        self.name = name
        self.size = size
        self.sha256 = sha256
    }
}

public enum FileStatus: String, Equatable, Sendable {
    case saved, rejected, cancelled, failed, unconfirmed
}

public struct FileResult: Equatable, Sendable {
    public let peerId: String
    public let status: FileStatus
    public let receipt: FileReceipt?
    public let error: ConnektError?

    public init(peerId: String, status: FileStatus, receipt: FileReceipt? = nil, error: ConnektError? = nil) {
        self.peerId = peerId
        self.status = status
        self.receipt = receipt
        self.error = error
    }
}

/// Cumulative bytes and live throughput transferred over a physical path group (e.g. "usb", "lan").
public struct PathTransferStats: Equatable, Sendable {
    public let bytes: Int64
    public let bytesPerSec: Int64

    public init(bytes: Int64, bytesPerSec: Int64 = 0) {
        self.bytes = bytes
        self.bytesPerSec = bytesPerSec
    }
}

/// State of a contiguous file byte range in `FileProgress.segments`.
public enum FileSegmentState: String, Equatable, Sendable {
    case resumed
    case done
    case active
}

/// A merged byte interval `[start, end)` tagged with its physical path group and state.
public struct FileSegment: Equatable, Sendable {
    public let start: Int64
    public let end: Int64
    public let transport: String
    public let state: FileSegmentState

    public init(start: Int64, end: Int64, transport: String, state: FileSegmentState) {
        self.start = start
        self.end = end
        self.transport = transport
        self.state = state
    }
}

public struct FileProgress: Sendable {
    public enum Stage: String, Equatable, Sendable {
        case queued
        /// Active byte transfer in either send or receive direction.
        case sending
        case confirming
        case saved
    }
    public let peerId: String
    public let stage: Stage
    public let bytes: Int64
    public let totalBytes: Int64?
    public let resumedBytes: Int64
    public let byPath: [String: PathTransferStats]
    public let segments: [FileSegment]
    internal let cancelTarget: @Sendable () -> Void

    internal init(
        peerId: String,
        stage: Stage,
        bytes: Int64,
        totalBytes: Int64?,
        resumedBytes: Int64 = 0,
        byPath: [String: PathTransferStats] = [:],
        segments: [FileSegment] = [],
        cancelTarget: @escaping @Sendable () -> Void
    ) {
        self.peerId = peerId
        self.stage = stage
        self.bytes = bytes
        self.totalBytes = totalBytes
        self.resumedBytes = resumedBytes
        self.byPath = byPath
        self.segments = segments
        self.cancelTarget = cancelTarget
    }

    /// Cancels this recipient only, including while queued. Safe to retain and call more than once.
    public func cancel() { cancelTarget() }
}

public struct FileSendOptions: Sendable {
    /// Nil creates one fresh ID per send, shared by all its recipients.
    public let id: String?
    public let name: String?
    public let mime: String?
    public let meta: [String: String]
    public let timeoutMs: Int
    /// Optional per-transfer outbound rate cap in bytes/sec (`0` = unlimited; `nil` inherits `ConnektConfig.advanced.maxTransferBytesPerSec`).
    public var maxBytesPerSec: Int64?
    public let onProgress: (@Sendable (FileProgress) -> Void)?

    public init(
        id: String? = nil, name: String? = nil, mime: String? = nil,
        meta: [String: String] = [:], timeoutMs: Int = 30_000,
        maxBytesPerSec: Int64? = nil,
        onProgress: (@Sendable (FileProgress) -> Void)? = nil
    ) {
        self.id = id
        self.name = name
        self.mime = mime
        self.meta = meta
        self.timeoutMs = timeoutMs
        self.maxBytesPerSec = maxBytesPerSec
        self.onProgress = onProgress
    }
}
