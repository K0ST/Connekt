import Foundation

internal enum ProtocolConstants {
    static let magic0: UInt8 = 0x43 // 'C'
    static let magic1: UInt8 = 0x4B // 'K'
    static let version: UInt8 = 1
    static let fixedHeaderLen: Int = 19
    static let maxPayloadLen: Int = 16 * 1024 * 1024
    static let flagIsError: UInt8 = 0x01
    static let sdkVersion: String = "0.2.0"
}

internal enum FrameType: UInt8, Sendable {
    case hello = 0x01
    case helloAck = 0x02
    case ping = 0x03
    case pong = 0x04
    case peerList = 0x05
    case data = 0x10
    case req = 0x11
    case resp = 0x12
    case streamOpen = 0x20
    case streamChunk = 0x21
    case streamClose = 0x22
}

internal struct Frame: Sendable {
    let version: UInt8
    let type: FrameType
    let flags: UInt8
    let reqId: UInt32
    let streamId: UInt32
    let header: Data
    let payload: Data

    init(
        type: FrameType,
        flags: UInt8 = 0,
        reqId: UInt32 = 0,
        streamId: UInt32 = 0,
        header: Data = Data(),
        payload: Data = Data()
    ) {
        self.version = ProtocolConstants.version
        self.type = type
        self.flags = flags
        self.reqId = reqId
        self.streamId = streamId
        self.header = header
        self.payload = payload
    }

    var isError: Bool {
        (flags & ProtocolConstants.flagIsError) != 0
    }

    static func withJsonHeader<T: Encodable>(
        type: FrameType,
        headerObj: T,
        payload: Data = Data(),
        reqId: UInt32 = 0,
        streamId: UInt32 = 0,
        flags: UInt8 = 0
    ) throws -> Frame {
        let headerData = try JSONEncoder().encode(headerObj)
        return Frame(
            type: type,
            flags: flags,
            reqId: reqId,
            streamId: streamId,
            header: headerData,
            payload: payload
        )
    }

    func parseHeader<T: Decodable>(_ type: T.Type = T.self) throws -> T {
        guard !header.isEmpty else {
            throw ConnektError(.invalidRequest, "Missing JSON header")
        }
        return try JSONDecoder().decode(type, from: header)
    }

    func encode() throws -> Data {
        guard header.count <= Int(UInt16.max) else {
            throw ConnektError(.invalidRequest, "Header length \(header.count) exceeds 65535")
        }
        guard payload.count <= ProtocolConstants.maxPayloadLen else {
            throw ConnektError(.invalidRequest, "Payload length \(payload.count) exceeds limit")
        }

        var out = Data(capacity: ProtocolConstants.fixedHeaderLen + header.count + payload.count)
        out.append(ProtocolConstants.magic0)
        out.append(ProtocolConstants.magic1)
        out.append(version)
        out.append(type.rawValue)
        out.append(flags)
        appendUInt32BE(&out, reqId)
        appendUInt32BE(&out, streamId)
        appendUInt16BE(&out, UInt16(header.count))
        appendUInt32BE(&out, UInt32(payload.count))
        if !header.isEmpty {
            out.append(header)
        }
        if !payload.isEmpty {
            out.append(payload)
        }
        return out
    }

    static func decode(_ raw: Data) throws -> Frame {
        guard raw.count >= ProtocolConstants.fixedHeaderLen else {
            throw ConnektError(.invalidRequest, "Frame too short: \(raw.count)")
        }
        let base = raw.startIndex
        guard raw[base] == ProtocolConstants.magic0 && raw[base + 1] == ProtocolConstants.magic1 else {
            throw ConnektError(.invalidRequest, "Invalid frame magic")
        }
        let ver = raw[base + 2]
        guard ver == ProtocolConstants.version else {
            throw ConnektError(.invalidRequest, "Unsupported protocol version: \(ver)")
        }
        guard let ftype = FrameType(rawValue: raw[base + 3]) else {
            throw ConnektError(.invalidRequest, "Unknown frame type: \(raw[base + 3])")
        }
        let flags = raw[base + 4]
        let reqId = readUInt32BE(raw, offset: 5)
        let streamId = readUInt32BE(raw, offset: 9)
        let headerLen = Int(readUInt16BE(raw, offset: 13))
        let payloadLen = Int(readUInt32BE(raw, offset: 15))

        guard payloadLen <= ProtocolConstants.maxPayloadLen else {
            throw ConnektError(.invalidRequest, "Payload exceeds max limit")
        }
        let expected = ProtocolConstants.fixedHeaderLen + headerLen + payloadLen
        guard raw.count == expected else {
            throw ConnektError(.invalidRequest, "Frame length mismatch: got \(raw.count), expected \(expected)")
        }

        let headerStart = base + ProtocolConstants.fixedHeaderLen
        let headerEnd = headerStart + headerLen
        let payloadEnd = headerEnd + payloadLen
        return Frame(
            type: ftype,
            flags: flags,
            reqId: reqId,
            streamId: streamId,
            header: headerLen > 0 ? Data(raw[headerStart..<headerEnd]) : Data(),
            payload: payloadLen > 0 ? Data(raw[headerEnd..<payloadEnd]) : Data()
        )
    }
}

/// Incremental TCP stream framer for `CK v1` frames arriving in arbitrary byte chunks.
internal final class FrameStreamDecoder: @unchecked Sendable {
    private let lock = NSLock()
    private var buffer = Data()

    func append(_ chunk: Data) throws -> [Frame] {
        guard !chunk.isEmpty else { return [] }
        return try lock.withLock {
            buffer.append(chunk)
            var frames: [Frame] = []

            while buffer.count >= ProtocolConstants.fixedHeaderLen {
                let base = buffer.startIndex
                guard buffer[base] == ProtocolConstants.magic0 && buffer[base + 1] == ProtocolConstants.magic1 else {
                    throw ConnektError(.invalidRequest, "Invalid magic in TCP frame stream")
                }
                let headerLen = Int(readUInt16BE(buffer, offset: 13))
                let payloadLen = Int(readUInt32BE(buffer, offset: 15))
                guard payloadLen <= ProtocolConstants.maxPayloadLen else {
                    throw ConnektError(.invalidRequest, "Oversize frame in TCP stream")
                }
                let totalLen = ProtocolConstants.fixedHeaderLen + headerLen + payloadLen
                if buffer.count < totalLen {
                    break
                }
                let frameSlice = Data(buffer[base..<(base + totalLen)])
                buffer.removeFirst(totalLen)
                frames.append(try Frame.decode(frameSlice))
            }
            return frames
        }
    }
}

// MARK: - Wire JSON Headers

internal struct HelloHeader: Codable, Sendable {
    let peerId: String
    let deviceId: String
    let packageName: String
    let appName: String
    let processName: String
    let pid: Int
    let platform: String
    let model: String
    let manufacturer: String
    let osVersion: String
    let transport: String
    let sdkVersion: String

    enum CodingKeys: String, CodingKey {
        case peerId = "peer_id"
        case deviceId = "device_id"
        case packageName = "package_name"
        case appName = "app_name"
        case processName = "process_name"
        case pid
        case platform
        case model
        case manufacturer
        case osVersion = "os_version"
        case transport
        case sdkVersion = "sdk_version"
    }
}

internal struct HelloAckHeader: Codable, Sendable {
    let hubId: String
    let hubVersion: String
    let acceptedPeerId: String
    let heartbeatIntervalMs: Int64
    let lanUrls: [String]?

    enum CodingKeys: String, CodingKey {
        case hubId = "hub_id"
        case hubVersion = "hub_version"
        case acceptedPeerId = "accepted_peer_id"
        case heartbeatIntervalMs = "heartbeat_interval_ms"
        case lanUrls = "lan_urls"
    }
}

internal struct WirePeerInfo: Codable, Sendable {
    let peerId: String
    let deviceId: String?
    let serial: String?
    let packageName: String?
    let appName: String?
    let processName: String?
    let pid: Int?
    let platform: String?
    let model: String?
    let manufacturer: String?
    let osVersion: String?
    let sdkVersion: String?
    let transports: [String]?
    let activeTransport: String?
    let connectedAtMs: Int64?

    enum CodingKeys: String, CodingKey {
        case peerId = "peer_id"
        case deviceId = "device_id"
        case serial
        case packageName = "package_name"
        case appName = "app_name"
        case processName = "process_name"
        case pid
        case platform
        case model
        case manufacturer
        case osVersion = "os_version"
        case sdkVersion = "sdk_version"
        case transports
        case activeTransport = "active_transport"
        case connectedAtMs = "connected_at_ms"
    }

    func toPublic() -> PeerInfo {
        PeerInfo(
            peerId: peerId,
            deviceId: deviceId ?? "",
            serial: serial,
            packageName: packageName ?? "",
            appName: appName ?? "",
            processName: processName ?? "",
            pid: pid ?? 0,
            platform: platform ?? "android",
            model: model ?? "",
            manufacturer: manufacturer ?? "",
            osVersion: osVersion ?? "",
            sdkVersion: sdkVersion ?? "",
            transports: (transports ?? []).map { TransportKind($0) },
            activeTransport: TransportKind(activeTransport ?? "lan"),
            connectedAtMs: connectedAtMs ?? 0
        )
    }
}

internal struct PeerListHeader: Codable, Sendable {
    let peers: [WirePeerInfo]
}

internal struct RouteHeader: Codable, Sendable {
    let src: String?
    let dst: String?
    let dsts: [String]?
    let ch: String?
    let meta: [String: String]?
    let errCode: String?
    let errMsg: String?

    init(
        src: String? = nil,
        dst: String? = nil,
        dsts: [String]? = nil,
        ch: String? = nil,
        meta: [String: String]? = nil,
        errCode: String? = nil,
        errMsg: String? = nil
    ) {
        self.src = src
        self.dst = dst
        self.dsts = dsts
        self.ch = ch
        self.meta = meta
        self.errCode = errCode
        self.errMsg = errMsg
    }

    enum CodingKeys: String, CodingKey {
        case src
        case dst
        case dsts
        case ch
        case meta
        case errCode = "err_code"
        case errMsg = "err_msg"
    }
}

// MARK: - Big-Endian Helpers

@inline(__always)
private func appendUInt16BE(_ data: inout Data, _ value: UInt16) {
    data.append(UInt8((value >> 8) & 0xFF))
    data.append(UInt8(value & 0xFF))
}

@inline(__always)
private func appendUInt32BE(_ data: inout Data, _ value: UInt32) {
    data.append(UInt8((value >> 24) & 0xFF))
    data.append(UInt8((value >> 16) & 0xFF))
    data.append(UInt8((value >> 8) & 0xFF))
    data.append(UInt8(value & 0xFF))
}

@inline(__always)
private func readUInt16BE(_ data: Data, offset: Int) -> UInt16 {
    let i = data.startIndex + offset
    return (UInt16(data[i]) << 8) | UInt16(data[i + 1])
}

@inline(__always)
private func readUInt32BE(_ data: Data, offset: Int) -> UInt32 {
    let i = data.startIndex + offset
    return (UInt32(data[i]) << 24)
        | (UInt32(data[i + 1]) << 16)
        | (UInt32(data[i + 2]) << 8)
        | UInt32(data[i + 3])
}
