import Foundation

/// Standard protocol error codes defined in `docs/protocol.md`.
public enum ErrorCode: String, Sendable, Equatable, CaseIterable {
    case peerOffline = "PEER_OFFLINE"
    case timeout = "TIMEOUT"
    case noHandler = "NO_HANDLER"
    case handlerError = "HANDLER_ERROR"
    case invalidRequest = "INVALID_REQUEST"
    case internalError = "INTERNAL_ERROR"
    case streamRejected = "STREAM_REJECTED"
    case streamCancelled = "STREAM_CANCELLED"
    case confirmationUnknown = "CONFIRMATION_UNKNOWN"
    case queueFull = "QUEUE_FULL"
    case permissionDenied = "PERMISSION_DENIED"
    case insufficientStorage = "INSUFFICIENT_STORAGE"
    case destinationUnavailable = "DESTINATION_UNAVAILABLE"
    case storageUnsupported = "STORAGE_UNSUPPORTED"

    public static func fromWire(_ value: String?) -> ErrorCode {
        guard let value, let code = ErrorCode(rawValue: value) else {
            return .internalError
        }
        return code
    }
}

/// Error thrown by `ConnektClient` and `ConnektChannel` operations.
public struct ConnektError: Error, LocalizedError, Equatable, Sendable {
    public let code: ErrorCode
    public let message: String

    public init(_ code: ErrorCode, _ message: String) {
        self.code = code
        self.message = message
    }

    public var errorDescription: String? {
        "[\(code.rawValue)] \(message)"
    }
}
