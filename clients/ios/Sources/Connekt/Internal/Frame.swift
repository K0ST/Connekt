import Foundation

internal enum ProtocolConstants {
    static let magic0: UInt8 = 0x43 // 'C'
    static let magic1: UInt8 = 0x4B // 'K'
    static let version: UInt8 = 1
    static let fixedHeaderLen: Int = 19
    static let seqFieldLen: Int = 8
    static let maxPayloadLen: Int = 16 * 1024 * 1024
    static let flagIsError: UInt8 = 0x01
    static let flagHasSeq: UInt8 = 0x02
    static let capReliableFailover: String = "reliable_failover"
    static let capParallelLinks = "parallel_links_v1"
    static let capConnectionPolicy = "connection_policy_v1"
    static let capMultipathV1 = "multipath_v1"
    static let capPeerListPayload = "peer_list_payload_v1"
    static let sdkVersion: String = "0.4.0"
}

internal enum FrameType: UInt8, Sendable {
    case hello = 0x01
    case helloAck = 0x02
    case ping = 0x03
    case pong = 0x04
    case peerList = 0x05
    case ack = 0x06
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
    let seq: UInt64
    let header: Data
    let payload: Data
    // Local receive-side information travels through reordering and is never encoded on the wire.
    var ingress: (link: UInt64, group: String)?
    var messageReservation: MessageCallbackBudget.Reservation?

    init(
        type: FrameType,
        flags: UInt8 = 0,
        reqId: UInt32 = 0,
        streamId: UInt32 = 0,
        seq: UInt64 = 0,
        header: Data = Data(),
        payload: Data = Data()
    ) {
        self.version = ProtocolConstants.version
        self.type = type
        self.flags = seq > 0 ? (flags | ProtocolConstants.flagHasSeq) : flags
        self.reqId = reqId
        self.streamId = streamId
        self.seq = seq
        self.header = header
        self.payload = payload
    }

    var isError: Bool {
        (flags & ProtocolConstants.flagIsError) != 0
    }

    var hasSeq: Bool {
        (flags & ProtocolConstants.flagHasSeq) != 0 || seq > 0
    }

    var isReliableBusinessFrame: Bool {
        switch type {
        case .data, .req, .resp, .streamOpen, .streamChunk, .streamClose:
            return true
        default:
            return false
        }
    }

    func withSeq(_ nextSeq: UInt64) -> Frame {
        let nextFlags = nextSeq > 0
            ? (flags | ProtocolConstants.flagHasSeq)
            : (flags & ~ProtocolConstants.flagHasSeq)
        return Frame(
            type: type,
            flags: nextFlags,
            reqId: reqId,
            streamId: streamId,
            seq: nextSeq,
            header: header,
            payload: payload
        )
    }

    static func ack(_ ackSeq: UInt64, streamId: UInt32 = 0) -> Frame {
        var payload = Data(capacity: ProtocolConstants.seqFieldLen)
        appendUInt64BE(&payload, ackSeq)
        return Frame(type: .ack, streamId: streamId, payload: payload)
    }

    func ackSeq() -> UInt64? {
        guard type == .ack && payload.count == ProtocolConstants.seqFieldLen else {
            return nil
        }
        return readUInt64BE(payload, offset: 0)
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
        let frame = Frame(
            type: type,
            flags: flags,
            reqId: reqId,
            streamId: streamId,
            header: headerData,
            payload: payload
        )
        try frame.validateWireLimits()
        return frame
    }

    /// Error text supplied by an app can exceed the header limit. The stream/request
    /// ID and error code still let the Hub finish the operation without that text.
    static func errorReply(
        type: FrameType, header: RouteHeader, reqId: UInt32 = 0, streamId: UInt32 = 0
    ) -> Frame {
        let fallback = RouteHeader(errCode: header.errCode, errMsg: "Error details too long")
        let encoded = try? JSONEncoder().encode(header)
        let bytes: Data
        if let encoded, encoded.count <= Int(UInt16.max) {
            bytes = encoded
        } else {
            bytes = (try? JSONEncoder().encode(fallback)) ?? Data("{}".utf8)
        }
        return Frame(type: type, flags: ProtocolConstants.flagIsError, reqId: reqId, streamId: streamId, header: bytes)
    }

    func parseHeader<T: Decodable>(_ type: T.Type = T.self) throws -> T {
        guard !header.isEmpty else {
            throw ConnektError(.invalidRequest, "Missing JSON header")
        }
        return try JSONDecoder().decode(type, from: header)
    }

    func validateWireLimits() throws {
        guard header.count <= Int(UInt16.max) else {
            throw ConnektError(.invalidRequest, "Header length \(header.count) exceeds 65535")
        }
        guard payload.count <= ProtocolConstants.maxPayloadLen else {
            throw ConnektError(.invalidRequest, "Payload length \(payload.count) exceeds limit")
        }
    }

    func encode() throws -> Data {
        try validateWireLimits()

        let includeSeq = hasSeq
        let wireFlags = includeSeq ? (flags | ProtocolConstants.flagHasSeq) : flags
        let seqExtra = includeSeq ? ProtocolConstants.seqFieldLen : 0
        var out = Data(capacity: ProtocolConstants.fixedHeaderLen + seqExtra + header.count + payload.count)
        out.append(ProtocolConstants.magic0)
        out.append(ProtocolConstants.magic1)
        out.append(version)
        out.append(type.rawValue)
        out.append(wireFlags)
        appendUInt32BE(&out, reqId)
        appendUInt32BE(&out, streamId)
        appendUInt16BE(&out, UInt16(header.count))
        appendUInt32BE(&out, UInt32(payload.count))
        if includeSeq {
            appendUInt64BE(&out, seq)
        }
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
        let includeSeq = (flags & ProtocolConstants.flagHasSeq) != 0
        let seqExtra = includeSeq ? ProtocolConstants.seqFieldLen : 0

        guard payloadLen <= ProtocolConstants.maxPayloadLen else {
            throw ConnektError(.invalidRequest, "Payload exceeds max limit")
        }
        let expected = ProtocolConstants.fixedHeaderLen + seqExtra + headerLen + payloadLen
        guard raw.count == expected else {
            throw ConnektError(.invalidRequest, "Frame length mismatch: got \(raw.count), expected \(expected)")
        }

        let seqVal = includeSeq ? readUInt64BE(raw, offset: ProtocolConstants.fixedHeaderLen) : 0
        let headerStart = base + ProtocolConstants.fixedHeaderLen + seqExtra
        let headerEnd = headerStart + headerLen
        let payloadEnd = headerEnd + payloadLen
        return Frame(
            type: ftype,
            flags: flags,
            reqId: reqId,
            streamId: streamId,
            seq: seqVal,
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
                let flags = buffer[base + 4]
                let seqExtra = (flags & ProtocolConstants.flagHasSeq) != 0 ? ProtocolConstants.seqFieldLen : 0
                let headerLen = Int(readUInt16BE(buffer, offset: 13))
                let payloadLen = Int(readUInt32BE(buffer, offset: 15))
                guard payloadLen <= ProtocolConstants.maxPayloadLen else {
                    throw ConnektError(.invalidRequest, "Oversize frame in TCP stream")
                }
                let totalLen = ProtocolConstants.fixedHeaderLen + seqExtra + headerLen + payloadLen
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
    let appId: String?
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
    let sessionId: String?
    let caps: [String]?
    let lastRxSeq: UInt64?
    let streamRxSeqs: [String: UInt64]?
    let pathId: String?
    let joinHubId: String?
    let pairingToken: String?
    let pairingPublicKey: String?
    let connection: ConnectionPolicy?

    init(
        appId: String? = nil,
        peerId: String,
        deviceId: String,
        packageName: String,
        appName: String,
        processName: String,
        pid: Int,
        platform: String,
        model: String,
        manufacturer: String,
        osVersion: String,
        transport: String,
        sdkVersion: String,
        sessionId: String? = nil,
        caps: [String]? = nil,
        lastRxSeq: UInt64? = nil,
        streamRxSeqs: [String: UInt64]? = nil,
        pathId: String? = nil,
        joinHubId: String? = nil,
        connection: ConnectionPolicy? = nil,
        pairingPublicKey: String? = nil,
        pairingToken: String? = nil
    ) {
        self.appId = appId
        self.peerId = peerId
        self.deviceId = deviceId
        self.packageName = packageName
        self.appName = appName
        self.processName = processName
        self.pid = pid
        self.platform = platform
        self.model = model
        self.manufacturer = manufacturer
        self.osVersion = osVersion
        self.transport = transport
        self.sdkVersion = sdkVersion
        self.sessionId = sessionId
        self.pairingPublicKey = pairingPublicKey
        self.pairingToken = pairingToken
        if pairingPublicKey != nil || pairingToken != nil {
            self.caps = (caps ?? []).filter { $0 != "usb_pairing_v1" } + ["usb_pairing_v1"]
        } else {
            self.caps = caps
        }
        self.lastRxSeq = lastRxSeq
        self.streamRxSeqs = streamRxSeqs?.isEmpty == false ? streamRxSeqs : nil
        self.pathId = pathId
        self.joinHubId = joinHubId
        self.connection = connection
    }

    enum CodingKeys: String, CodingKey {
        case appId = "app_id"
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
        case sessionId = "session_id"
        case caps
        case lastRxSeq = "last_rx_seq"
        case streamRxSeqs = "stream_rx_seqs"
        case pathId = "path_id"
        case joinHubId = "join_hub_id"
        case pairingToken = "pairing_token"
        case pairingPublicKey = "pairing_public_key"
        case connection
    }
}

internal struct HelloAckHeader: Codable, Sendable {
    let appId: String?
    let hubId: String
    let hubVersion: String
    let acceptedPeerId: String
    let heartbeatIntervalMs: Int64
    let lanUrls: [String]?
    let caps: [String]?
    let lastRxSeq: UInt64?
    let streamRxSeqs: [String: UInt64]?
    let resumed: Bool?
    let connection: ConnectionPolicy?
    let wiredUsb: Bool?
    var pairing: HubPairing? = nil
    let connectionError: String?

    init(
        appId: String? = nil,
        hubId: String,
        hubVersion: String,
        acceptedPeerId: String,
        heartbeatIntervalMs: Int64,
        lanUrls: [String]? = nil,
        caps: [String]? = nil,
        lastRxSeq: UInt64? = nil,
        streamRxSeqs: [String: UInt64]? = nil,
        resumed: Bool? = nil,
        connection: ConnectionPolicy? = nil,
        wiredUsb: Bool? = nil,
        connectionError: String? = nil
    ) {
        self.appId = appId
        self.hubId = hubId
        self.hubVersion = hubVersion
        self.acceptedPeerId = acceptedPeerId
        self.heartbeatIntervalMs = heartbeatIntervalMs
        self.lanUrls = lanUrls
        self.caps = caps
        self.lastRxSeq = lastRxSeq
        self.streamRxSeqs = streamRxSeqs
        self.resumed = resumed
        self.connection = connection
        self.wiredUsb = wiredUsb
        self.connectionError = connectionError
    }

    var supportsParallelLinks: Bool {
        supportsReliableFailover && caps?.contains(ProtocolConstants.capParallelLinks) == true
    }

    var supportsReliableFailover: Bool {
        caps?.contains(ProtocolConstants.capReliableFailover) == true
    }

    var supportsMultipath: Bool {
        supportsReliableFailover && caps?.contains(ProtocolConstants.capMultipathV1) == true
    }

    var parsedStreamRxSeqs: [UInt32: UInt64] {
        var out: [UInt32: UInt64] = [:]
        if let raw = streamRxSeqs {
            for (k, v) in raw where v > 0 {
                if let sid = UInt32(k) { out[sid] = v }
            }
        }
        return out
    }

    enum CodingKeys: String, CodingKey {
        case appId = "app_id"
        case hubId = "hub_id"
        case hubVersion = "hub_version"
        case acceptedPeerId = "accepted_peer_id"
        case heartbeatIntervalMs = "heartbeat_interval_ms"
        case lanUrls = "lan_urls"
        case caps
        case lastRxSeq = "last_rx_seq"
        case streamRxSeqs = "stream_rx_seqs"
        case resumed
        case connection
        case wiredUsb = "wired_usb"
        case pairing
        case connectionError = "connection_error"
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

    static func read(_ frame: Frame) -> PeerListHeader? {
        if !frame.payload.isEmpty,
           (try? frame.parseHeader([String: String].self))?["body"] == "peers_json_v1" {
            guard frame.payload.count <= ProtocolConstants.maxPayloadLen else { return nil }
            return try? JSONDecoder().decode(Self.self, from: frame.payload)
        }
        return try? frame.parseHeader(Self.self)
    }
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
private func appendUInt64BE(_ data: inout Data, _ value: UInt64) {
    data.append(UInt8((value >> 56) & 0xFF))
    data.append(UInt8((value >> 48) & 0xFF))
    data.append(UInt8((value >> 40) & 0xFF))
    data.append(UInt8((value >> 32) & 0xFF))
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

@inline(__always)
private func readUInt64BE(_ data: Data, offset: Int) -> UInt64 {
    let i = data.startIndex + offset
    return (UInt64(data[i]) << 56)
        | (UInt64(data[i + 1]) << 48)
        | (UInt64(data[i + 2]) << 40)
        | (UInt64(data[i + 3]) << 32)
        | (UInt64(data[i + 4]) << 24)
        | (UInt64(data[i + 5]) << 16)
        | (UInt64(data[i + 6]) << 8)
        | UInt64(data[i + 7])
}
