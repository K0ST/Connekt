import Foundation

/// Immutable data carrier wrapping opaque bytes with UTF-8 and JSON helpers.
public struct Payload: Equatable, Sendable {
    public let bytes: Data
    internal let receivedGroup: String?

    public init(_ bytes: Data) { self.init(bytes, receivedGroup: nil) }

    internal init(_ bytes: Data, receivedGroup: String?) {
        self.bytes = bytes
        self.receivedGroup = receivedGroup
    }

    public static func == (lhs: Self, rhs: Self) -> Bool { lhs.bytes == rhs.bytes }

    /// Decodes `bytes` as UTF-8 text.
    public var text: String {
        String(decoding: bytes, as: UTF8.self)
    }

    /// Payload size in bytes.
    public var size: Int {
        bytes.count
    }

    public var isEmpty: Bool {
        bytes.isEmpty
    }

    /// Parses the UTF-8 payload as a `Decodable` JSON value.
    public func json<T: Decodable>(_ type: T.Type = T.self, decoder: JSONDecoder = JSONDecoder()) throws -> T {
        try decoder.decode(type, from: bytes)
    }

    public static let empty = Payload(Data())

    public static func of(_ text: String) -> Payload {
        Payload(Data(text.utf8))
    }

    public static func of(_ data: Data) -> Payload {
        Payload(data)
    }

    public static func json<T: Encodable>(_ value: T, encoder: JSONEncoder = JSONEncoder()) throws -> Payload {
        Payload(try encoder.encode(value))
    }
}
