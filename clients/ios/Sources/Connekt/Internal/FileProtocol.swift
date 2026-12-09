import Foundation
import CryptoKit

let fileChannelPrefix = "__connekt.file.v1/"
let maxFileRequestBytes = 16 * 1024
let fileWindow: Int64 = 262_144

func fileDigest(_ sha: SHA256) -> String {
    sha.finalize().map { String(format: "%02x", $0) }.joined()
}

private let windowsDeviceNames = Set(["CON", "PRN", "AUX", "NUL"] +
    (1...9).flatMap { ["COM\($0)", "LPT\($0)"] })

func validFileName(_ name: String) -> Bool {
    guard name.utf8.count <= 255, name.unicodeScalars.contains(where: { !$0.properties.isWhitespace }),
          !name.hasSuffix("."), !name.hasSuffix(" "),
          !name.unicodeScalars.contains(where: {
              $0 == "/" || $0 == "\\" || $0 == ":" || $0.value < 32 || (127...159).contains($0.value)
          }) else { return false }
    let stem = name.unicodeScalars.prefix { $0 != "." }
    return !windowsDeviceNames.contains(String(stem).uppercased())
}

/// Inserts a counter before the extension while respecting the wire and filesystem byte limit.
func collisionFileName(_ name: String, index: Int) -> String {
    guard index > 0 else { return name }
    func prefix(_ text: Substring, fitting budget: Int) -> String {
        var remaining = budget
        return String(text.unicodeScalars.prefix { scalar in
            let size = scalar.utf8.count
            guard size <= remaining else { return false }
            remaining -= size
            return true
        })
    }
    let suffix = " (\(index))"
    let split = name.lastIndex(of: ".").flatMap { $0 == name.startIndex ? nil : $0 } ?? name.endIndex
    let ext = name[split...]
    let budget = 255 - suffix.utf8.count - ext.utf8.count
    if budget > 0 {
        let stem = prefix(name[..<split], fitting: budget)
        let candidate = (stem.isEmpty ? "(\(index))" : stem + suffix) + ext
        if validFileName(candidate) { return candidate }
    }
    let fallback = prefix(name[...], fitting: 255 - suffix.utf8.count) + suffix
    return validFileName(fallback) ? fallback : "(\(index))"
}

func validFileID(_ id: String) -> Bool {
    id.utf8.count <= 256 && id.unicodeScalars.contains { !$0.properties.isWhitespace }
}

func fileEncoder() -> JSONEncoder {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.withoutEscapingSlashes]
    return encoder
}

func validFileMeta(_ meta: [String: String]) -> Bool {
    guard let bytes = try? fileEncoder().encode(meta) else { return false }
    return bytes.count <= 8_192
}

func fileStorageFailure(_ reason: String?) -> ConnektError? {
    let code = ErrorCode.fromWire(reason)
    switch code {
    case .permissionDenied, .insufficientStorage, .destinationUnavailable, .storageUnsupported:
        return ConnektError(code, code.rawValue)
    default: return nil
    }
}

struct FileCommand: Codable, Sendable, Equatable {
    let op: String
    let id: String
    let attempt: String
    var name: String?
    var size: Int64?
    var mime: String?
    var meta: [String: String] = [:]
    var sha256: String?
    var fingerprint: String?
    var multipath: Bool?
    var verifyProgress: Bool?
    var verifiedBytes: Int64?
    var chunkSize: Int?

    func requestPayload() throws -> Payload {
        let payload = try Payload.json(self, encoder: fileEncoder())
        guard payload.size <= maxFileRequestBytes else {
            throw ConnektError(.invalidRequest, "File request exceeds 16 KiB")
        }
        return payload
    }

    func encode(to encoder: Encoder) throws {
        var value = encoder.container(keyedBy: CodingKeys.self)
        try value.encode(op, forKey: .op)
        try value.encode(id, forKey: .id)
        try value.encode(attempt, forKey: .attempt)
        if op == "offer" {
            try value.encode(name, forKey: .name)
            try value.encode(mime, forKey: .mime)
            try value.encode(meta, forKey: .meta)
            try value.encodeIfPresent(fingerprint, forKey: .fingerprint)
            try value.encodeIfPresent(multipath, forKey: .multipath)
            try value.encodeIfPresent(chunkSize, forKey: .chunkSize)
            try value.encodeIfPresent(verifyProgress, forKey: .verifyProgress)
        }
        if op == "progress" { try value.encodeIfPresent(verifiedBytes, forKey: .verifiedBytes) }
        if op == "offer" || op == "commit" { try value.encode(size, forKey: .size) }
        try value.encodeIfPresent(sha256, forKey: .sha256)
    }
}

extension FileCommand {
    private enum CodingKeys: String, CodingKey {
        case op, id, attempt, name, size, mime, meta, sha256, fingerprint, multipath
        case verifyProgress = "verify_progress_v1", verifiedBytes = "verified_bytes"
        case chunkSize = "chunk_size"
    }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        op = try fields.decode(String.self, forKey: .op)
        id = try fields.decode(String.self, forKey: .id)
        attempt = try fields.decode(String.self, forKey: .attempt)
        name = try fields.decodeIfPresent(String.self, forKey: .name)
        size = try fields.decodeIfPresent(Int64.self, forKey: .size)
        mime = try fields.decodeIfPresent(String.self, forKey: .mime)
        // Omission means an empty map. Explicit null and non-string values are invalid.
        meta = fields.contains(.meta) ? try fields.decode([String: String].self, forKey: .meta) : [:]
        sha256 = try fields.decodeIfPresent(String.self, forKey: .sha256)
        fingerprint = try fields.decodeIfPresent(String.self, forKey: .fingerprint)
        multipath = try fields.decodeIfPresent(Bool.self, forKey: .multipath)
        verifyProgress = try fields.decodeIfPresent(Bool.self, forKey: .verifyProgress)
        verifiedBytes = try fields.decodeIfPresent(Int64.self, forKey: .verifiedBytes)
        chunkSize = try fields.decodeIfPresent(Int.self, forKey: .chunkSize)
    }
}

struct FileReply: Codable, Sendable {
    let status: String
    var reason: String?
    var bytes: Int64?
    var window: Int64?
    var receiverWindow: Int64?
    var id: String?
    var name: String?
    var size: Int64?
    var sha256: String?
    var multipath: Bool?
    var verifyProgress: Bool?
    var verifiedBytes: Int64?
    var chunkSize: Int?
    var completedRanges: [[Int64]]?

    private enum CodingKeys: String, CodingKey {
        case status, reason, bytes, window, id, name, size, sha256, multipath
        case verifyProgress = "verify_progress_v1", verifiedBytes = "verified_bytes"
        case receiverWindow = "receiver_window"
        case chunkSize = "chunk_size"
        case completedRanges = "completed_ranges"
    }

    var failure: ConnektError {
        if status == "failed", let error = fileStorageFailure(reason) { return error }
        switch status {
        case "rejected": return ConnektError(.streamRejected, reason ?? "File rejected")
        case "cancelled": return ConnektError(.streamCancelled, "File cancelled")
        default: return ConnektError(.handlerError, reason ?? "Invalid file response")
        }
    }
}

/// Separate instances for each direction. A pending transfer holds no file or stream.
actor FileSlots {
    private struct Waiter {
        let id: UUID
        let peer: String
        let continuation: CheckedContinuation<Void, Error>
    }
    private var active = Set<String>()
    private var waiting: [Waiter] = []

    func tryAcquire(_ peer: String) -> Bool {
        active.count < 4 && active.insert(peer).inserted
    }

    func acquire(_ peer: String) async throws {
        try Task.checkCancellation()
        if tryAcquire(peer) { return }
        guard waiting.count < 64 else { throw ConnektError(.queueFull, "File queue is full") }
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                waiting.append(Waiter(id: id, peer: peer, continuation: continuation))
            }
        } onCancel: {
            Task { await self.cancel(id) }
        }
    }

    private func cancel(_ id: UUID) {
        if let index = waiting.firstIndex(where: { $0.id == id }) {
            waiting.remove(at: index).continuation.resume(throwing: CancellationError())
        }
    }

    func release(_ peer: String) {
        guard active.remove(peer) != nil else { return }
        if let index = waiting.firstIndex(where: { !active.contains($0.peer) }) {
            let next = waiting.remove(at: index)
            active.insert(next.peer)
            next.continuation.resume()
        }
    }
}
