import Foundation
import UIKit
import zlib

// MARK: - Friendly Random English Names (Parity with Android PeerNames)

enum PeerNames {
    static let pool: [String] = [
        "Aaron", "Abigail", "Adam", "Aiden", "Alex",
        "Alice", "Amber", "Amelia", "Andrew", "Anna",
        "Aria", "Arthur", "Atlas", "Audrey", "Austin",
        "Bella", "Ben", "Blake", "Caleb", "Camila",
        "Carter", "Chloe", "Clara", "Cole", "Connor",
        "Cora", "Daniel", "David", "Diana", "Dylan",
        "Elena", "Eli", "Elijah", "Ella", "Ellie",
        "Emily", "Emma", "Eric", "Ethan", "Eva",
        "Evan", "Evelyn", "Felix", "Finn", "Gabriel",
        "Grace", "Hannah", "Harper", "Hazel", "Henry",
        "Hunter", "Iris", "Isaac", "Isabel", "Ivy",
        "Jack", "Jacob", "Jade", "James", "Jasper",
        "Jason", "Jordan", "Julia", "Julian", "Kai",
        "Kate", "Kevin", "Landon", "Layla", "Leo",
        "Liam", "Lily", "Logan", "Lucas", "Lucy",
        "Luke", "Luna", "Lydia", "Mason", "Mateo",
        "Max", "Maya", "Mia", "Mila", "Miles",
        "Naomi", "Nathan", "Noah", "Nora", "Oliver",
        "Olivia", "Oscar", "Owen", "Parker", "Quinn",
        "Riley", "Ruby", "Ryan", "Sofia", "Zoe",
    ]

    static func pickRandom(excluding: Set<String> = []) -> String {
        let taken = Set(excluding.map { $0.lowercased() })
        let candidates = pool.filter { !taken.contains($0.lowercased()) }
        let source = candidates.isEmpty ? pool : candidates
        return source.randomElement() ?? "Nova"
    }
}

// MARK: - IEEE 802.3 CRC32 & Byte Formatting

enum CRC32 {
    static func compute(_ data: Data) -> UInt32 {
        data.withUnsafeBytes { (buffer: UnsafeRawBufferPointer) in
            UInt32(zlib.crc32_z(0, buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count))
        }
    }

    static func hex(_ data: Data) -> String {
        String(format: "%08x", compute(data))
    }
}

func formatBytes(_ bytes: Int64) -> String {
    if bytes < 1024 { return "\(bytes) B" }
    let kb = Double(bytes) / 1024.0
    if kb < 1024.0 { return String(format: "%.1f KB", kb) }
    let mb = kb / 1024.0
    if mb < 1024.0 { return String(format: "%.2f MB", mb) }
    return String(format: "%.2f GB", mb / 1024.0)
}

func nowTimestamp() -> String {
    let f = DateFormatter()
    f.locale = Locale(identifier: "en_US_POSIX")
    f.dateFormat = "HH:mm:ss.SSS"
    return f.string(from: Date())
}

// MARK: - App Navigation & Demo State Models

enum AppTab: Int, CaseIterable, Identifiable {
    case hub = 0
    case apps = 1
    case bench = 2
    case api = 3
    case logs = 4

    var id: Int { rawValue }

    var wireId: String {
        switch self {
        case .hub: return "hub"
        case .apps: return "apps"
        case .bench: return "bench"
        case .api: return "api"
        case .logs: return "logs"
        }
    }

    var label: String {
        switch self {
        case .hub: return "Hub"
        case .apps: return "Apps"
        case .bench: return "Bench"
        case .api: return "API"
        case .logs: return "Logs"
        }
    }

    var systemImage: String {
        switch self {
        case .hub: return "point.3.connected.trianglepath.dotted"
        case .apps: return "square.grid.2x2"
        case .bench: return "gauge.with.dots.needle.67percent"
        case .api: return "curlybraces"
        case .logs: return "text.alignleft"
        }
    }

    static func fromWire(_ wire: String) -> AppTab? {
        allCases.first { $0.wireId == wire }
    }
}

enum MiniAppScene: String, CaseIterable {
    case home = "home"
    case fileDrop = "file_drop"
    case videoStream = "video_stream"
    case emberArena = "ember_arena"
    case neonPong = "neon_pong"

    var label: String {
        switch self {
        case .home: return "Apps"
        case .fileDrop: return "File Drop"
        case .videoStream: return "Video Stream"
        case .emberArena: return "Ember Arena"
        case .neonPong: return "Neon Pong"
        }
    }
}

enum LogDirection: String {
    case inData, outData, inReq, outReq, error, system
}

struct InspectorEntry: Identifiable {
    let id: Int64
    let timestamp: String
    let direction: LogDirection
    let channel: String
    let peer: String
    let summary: String
    let sizeBytes: Int
}

struct TrafficPulse: Identifiable {
    let id: Int64
    let direction: LogDirection
    let peer: String
    let peers: [String]
    let channel: String
    let sizeBytes: Int
    let createdAt: TimeInterval

    init(
        id: Int64,
        direction: LogDirection,
        peer: String,
        peers: [String] = [],
        channel: String,
        sizeBytes: Int,
        createdAt: TimeInterval
    ) {
        self.id = id
        self.direction = direction
        self.peer = peer
        self.peers = peers
        self.channel = channel
        self.sizeBytes = sizeBytes
        self.createdAt = createdAt
    }
}

struct HubFeedItem: Identifiable {
    let id: Int64
    let timestamp: String
    let kind: String
    let channel: String
    let peer: String
    let text: String
    let elapsedMs: Double?
    let isError: Bool
}

struct FileDropItem: Identifiable {
    let id: Int64
    let direction: String // "IN" or "OUT"
    let filename: String
    let mime: String
    let bytes: Int64
    let mbps: Double
    let peerLabel: String
    let fileURL: URL?
}

struct FileDropProgress {
    let title: String
    let fraction: Double
    let rateLabel: String
}

enum VideoStreamRole: String {
    case idle = "IDLE"
    case receiving = "RECEIVING"
    case broadcasting = "BROADCASTING"
}

struct VideoStreamState {
    var sessionId: Int64 = 0
    var role: VideoStreamRole = .idle
    var filename: String = ""
    var peerLabel: String = ""
    var targetPeer: String = ""
    var localVideoURL: URL? = nil
    var frame: UIImage? = nil
    var frameSeq: Int64 = 0
    var fps: Double = 0
    var mbps: Double = 0
    var videoWidth: Int = 0
    var videoHeight: Int = 0
    var positionMs: Int = 0
    var durationMs: Int = 0
}

func formatTimeMs(_ ms: Int) -> String {
    let totalSec = max(0, ms / 1000)
    let m = totalSec / 60
    let s = totalSec % 60
    return String(format: "%02d:%02d", m, s)
}

// MARK: - ADBF Live Video Frame Binary Codec (16-byte Big-Endian Header + JPEG)

struct RawLiveFrame {
    let jpegData: Data
    let posMs: Int
    let durMs: Int
}

enum LiveFrameCodec {
    static let magic: UInt32 = 0x41444246 // "ADBF"
    static let headerSize = 16
    static let maxFrameBytes = 4 * 1024 * 1024

    static func encode(jpegData: Data, posMs: Int, durMs: Int) -> Data {
        var out = Data(capacity: headerSize + jpegData.count)
        var m = magic.bigEndian
        var len = UInt32(jpegData.count).bigEndian
        var p = UInt32(max(0, posMs)).bigEndian
        var d = UInt32(max(0, durMs)).bigEndian
        out.append(Data(bytes: &m, count: 4))
        out.append(Data(bytes: &len, count: 4))
        out.append(Data(bytes: &p, count: 4))
        out.append(Data(bytes: &d, count: 4))
        out.append(jpegData)
        return out
    }
}

final class LiveFrameParser {
    // Store raw [UInt8] so indices are ALWAYS zero-based (Data.removeFirst shifts startIndex and traps subdata).
    private var buffer: [UInt8] = []
    private static let maxBufferBytes = 12 * 1024 * 1024

    func feed(_ chunk: Data, onFrame: (RawLiveFrame) -> Void) {
        guard !chunk.isEmpty else { return }
        buffer.append(contentsOf: chunk)

        var readPos = 0
        let count = buffer.count
        while count - readPos >= LiveFrameCodec.headerSize {
            let magic = readUInt32BE(at: readPos)
            if magic != LiveFrameCodec.magic {
                readPos += 1
                continue
            }
            let payloadLen = Int(readUInt32BE(at: readPos + 4))
            if payloadLen <= 0 || payloadLen > LiveFrameCodec.maxFrameBytes {
                readPos += 4
                continue
            }
            let totalLen = LiveFrameCodec.headerSize + payloadLen
            if count - readPos < totalLen {
                break
            }
            let posMs = Int(readUInt32BE(at: readPos + 8))
            let durMs = Int(readUInt32BE(at: readPos + 12))
            let start = readPos + LiveFrameCodec.headerSize
            let end = start + payloadLen
            let jpeg = Data(buffer[start..<end])
            readPos += totalLen
            onFrame(RawLiveFrame(jpegData: jpeg, posMs: posMs, durMs: durMs))
        }
        if readPos > 0 {
            if readPos >= buffer.count {
                buffer.removeAll(keepingCapacity: true)
            } else {
                buffer.removeFirst(readPos)
            }
        }
        if buffer.count > Self.maxBufferBytes {
            buffer.removeAll(keepingCapacity: false)
        }
    }

    private func readUInt32BE(at offset: Int) -> UInt32 {
        let b0 = UInt32(buffer[offset]) << 24
        let b1 = UInt32(buffer[offset + 1]) << 16
        let b2 = UInt32(buffer[offset + 2]) << 8
        let b3 = UInt32(buffer[offset + 3])
        return b0 | b1 | b2 | b3
    }
}

// MARK: - Ember Arena Wire Model (Parity with Android EmberArenaModel)

struct ArenaPlayer: Identifiable {
    var id: String { peerId }
    let peerId: String
    let name: String
    let x: Double
    let y: Double
    let vx: Double
    let vy: Double
    let angle: Double
    let charge: Double
    let hitFlash: Double
    let score: Int
    let combo: Int
    let colorIdx: Int
    let echoTs: Int64
}

struct ArenaBullet: Identifiable {
    let id: Int
    let ownerId: String
    let x: Double
    let y: Double
    let vx: Double
    let vy: Double
    let power: Double
    let colorIdx: Int
}

struct ArenaOrb: Identifiable {
    let id: Int
    let x: Double
    let y: Double
    let value: Int
}

struct ArenaEvent {
    let kind: String
    let x: Double
    let y: Double
    let colorIdx: Int
    let targetPeerId: String
    let value: Int
}

struct ArenaSnapshot {
    var seq: Int64 = 0
    var receivedAtMs: Int64 = 0
    var mode: String = "free"
    var timeLeft: Double = 45
    var countdown: Int = 0
    var winner: String = ""
    var players: [ArenaPlayer] = []
    var bullets: [ArenaBullet] = []
    var orbs: [ArenaOrb] = []
    var events: [ArenaEvent] = []
    var rttMs: Double = 0

    static func parse(
        json: String,
        seq: Int64,
        myPeerId: String,
        nowElapsedMs: Int64,
        prevRtt: Double
    ) -> ArenaSnapshot? {
        guard let data = json.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }

        var measuredRtt = prevRtt
        var players: [ArenaPlayer] = []
        if let pArr = obj["p"] as? [[Any]] {
            for (i, row) in pArr.enumerated() where row.count >= 12 {
                let pid = (row[0] as? String) ?? ""
                let echoTs = row.count > 12 ? int64Val(row[12]) : 0
                if pid == myPeerId && echoTs > 0 {
                    let modNow = nowElapsedMs % 1_000_000
                    var diff = modNow - echoTs
                    if diff < -500_000 { diff += 1_000_000 }
                    if diff >= 0 && diff <= 2_000 {
                        measuredRtt = prevRtt <= 0.1 ? Double(diff) : prevRtt * 0.7 + Double(diff) * 0.3
                    }
                }
                players.append(
                    ArenaPlayer(
                        peerId: pid,
                        name: (row[1] as? String) ?? pid,
                        x: doubleVal(row[2], 0.5),
                        y: doubleVal(row[3], 0.5),
                        vx: doubleVal(row[4], 0),
                        vy: doubleVal(row[5], 0),
                        angle: doubleVal(row[6], 0),
                        charge: doubleVal(row[7], 0),
                        hitFlash: doubleVal(row[8], 0),
                        score: intVal(row[9], 0),
                        combo: intVal(row[10], 0),
                        colorIdx: intVal(row[11], i),
                        echoTs: echoTs
                    )
                )
            }
        }

        var bullets: [ArenaBullet] = []
        if let bArr = obj["b"] as? [[Any]] {
            for (i, row) in bArr.enumerated() where row.count >= 8 {
                bullets.append(
                    ArenaBullet(
                        id: intVal(row[0], i),
                        ownerId: (row[1] as? String) ?? "",
                        x: doubleVal(row[2], 0.5),
                        y: doubleVal(row[3], 0.5),
                        vx: doubleVal(row[4], 0),
                        vy: doubleVal(row[5], 0),
                        power: doubleVal(row[6], 0),
                        colorIdx: intVal(row[7], 0)
                    )
                )
            }
        }

        var orbs: [ArenaOrb] = []
        if let oArr = obj["o"] as? [[Any]] {
            for (i, row) in oArr.enumerated() where row.count >= 4 {
                orbs.append(
                    ArenaOrb(
                        id: intVal(row[0], i),
                        x: doubleVal(row[1], 0.5),
                        y: doubleVal(row[2], 0.5),
                        value: intVal(row[3], 1)
                    )
                )
            }
        }

        var events: [ArenaEvent] = []
        if let eArr = obj["e"] as? [[Any]] {
            for row in eArr where row.count >= 6 {
                events.append(
                    ArenaEvent(
                        kind: (row[0] as? String) ?? "",
                        x: doubleVal(row[1], 0.5),
                        y: doubleVal(row[2], 0.5),
                        colorIdx: intVal(row[3], 0),
                        targetPeerId: (row[4] as? String) ?? "",
                        value: intVal(row[5], 0)
                    )
                )
            }
        }

        return ArenaSnapshot(
            seq: seq,
            receivedAtMs: nowElapsedMs,
            mode: (obj["m"] as? String) ?? "free",
            timeLeft: doubleVal(obj["t"], 45),
            countdown: intVal(obj["cd"], 0),
            winner: (obj["w"] as? String) ?? "",
            players: players,
            bullets: bullets,
            orbs: orbs,
            events: events,
            rttMs: measuredRtt
        )
    }
}

// MARK: - Neon Pong Wire Model (Parity with Android NeonPongModel)

struct PongPaddle: Identifiable {
    var id: String { peerId }
    let peerId: String
    let name: String
    let edge: Int
    let pos: Double
    let halfLen: Double
    let score: Int
    let smashGlow: Double
    let smashCd: Double
    let colorIdx: Int
    let echoTs: Int64
}

struct PongBall {
    var x: Double = 0.5
    var y: Double = 0.5
    var vx: Double = 0
    var vy: Double = 0
    var hot: Double = 0
    var colorIdx: Int = 0
    var serveTimer: Double = 0.5
    var serveAngle: Double = 1.57
}

struct PongEvent {
    let kind: String
    let x: Double
    let y: Double
    let colorIdx: Int
    let targetPeerId: String
    let value: Int
}

struct PongSnapshot {
    var seq: Int64 = 0
    var receivedAtMs: Int64 = 0
    var mode: String = "free"
    var countdown: Int = 0
    var winner: String = ""
    var rally: Int = 0
    var bestRally: Int = 0
    var ball: PongBall = PongBall()
    var paddles: [PongPaddle] = []
    var events: [PongEvent] = []
    var rttMs: Double = 0

    static func parse(
        json: String,
        seq: Int64,
        myPeerId: String,
        nowElapsedMs: Int64,
        prevRtt: Double
    ) -> PongSnapshot? {
        guard let data = json.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }

        var measuredRtt = prevRtt
        var paddles: [PongPaddle] = []
        if let pArr = obj["p"] as? [[Any]] {
            for (i, row) in pArr.enumerated() where row.count >= 9 {
                let pid = (row[0] as? String) ?? ""
                let echoTs = row.count > 9 ? int64Val(row[9]) : 0
                if pid == myPeerId && echoTs > 0 {
                    let modNow = nowElapsedMs % 1_000_000
                    var diff = modNow - echoTs
                    if diff < -500_000 { diff += 1_000_000 }
                    if diff >= 0 && diff <= 2_000 {
                        measuredRtt = prevRtt <= 0.1 ? Double(diff) : prevRtt * 0.7 + Double(diff) * 0.3
                    }
                }
                paddles.append(
                    PongPaddle(
                        peerId: pid,
                        name: (row[1] as? String) ?? pid,
                        edge: intVal(row[2], i),
                        pos: doubleVal(row[3], 0.5),
                        halfLen: doubleVal(row[4], 0.115),
                        score: intVal(row[5], 0),
                        smashGlow: doubleVal(row[6], 0),
                        smashCd: doubleVal(row[7], 0),
                        colorIdx: intVal(row[8], i),
                        echoTs: echoTs
                    )
                )
            }
        }

        var ball = PongBall()
        if let bArr = obj["b"] as? [Any], bArr.count >= 8 {
            ball = PongBall(
                x: doubleVal(bArr[0], 0.5),
                y: doubleVal(bArr[1], 0.5),
                vx: doubleVal(bArr[2], 0),
                vy: doubleVal(bArr[3], 0),
                hot: doubleVal(bArr[4], 0),
                colorIdx: intVal(bArr[5], 0),
                serveTimer: doubleVal(bArr[6], 0),
                serveAngle: doubleVal(bArr[7], 1.57)
            )
        }

        var events: [PongEvent] = []
        if let eArr = obj["e"] as? [[Any]] {
            for row in eArr where row.count >= 6 {
                events.append(
                    PongEvent(
                        kind: (row[0] as? String) ?? "",
                        x: doubleVal(row[1], 0.5),
                        y: doubleVal(row[2], 0.5),
                        colorIdx: intVal(row[3], 0),
                        targetPeerId: (row[4] as? String) ?? "",
                        value: intVal(row[5], 0)
                    )
                )
            }
        }

        return PongSnapshot(
            seq: seq,
            receivedAtMs: nowElapsedMs,
            mode: (obj["m"] as? String) ?? "free",
            countdown: intVal(obj["cd"], 0),
            winner: (obj["w"] as? String) ?? "",
            rally: intVal(obj["r"], 0),
            bestRally: intVal(obj["br"], 0),
            ball: ball,
            paddles: paddles,
            events: events,
            rttMs: measuredRtt
        )
    }
}

// MARK: - Benchmark & Live Events Models

enum BenchmarkMode: Int, CaseIterable {
    case upload = 0
    case roundTrip = 1

    var label: String {
        switch self {
        case .upload: return "Upload"
        case .roundTrip: return "Round-trip"
        }
    }

    func verify(reply: Data, payload: Data, expectedCRC: String) -> Bool {
        if self == .roundTrip { return reply == payload }
        struct Receipt: Decodable {
            let bytes: Int
            let crc32: String
        }
        guard let receipt = try? JSONDecoder().decode(Receipt.self, from: reply) else { return false }
        return receipt.bytes == payload.count && receipt.crc32.lowercased() == expectedCRC.lowercased()
    }

    var channel: String {
        switch self {
        case .upload: return "bench_sink"
        case .roundTrip: return "bench_echo"
        }
    }
}

struct BenchResult: Identifiable {
    let id: Int64
    let timestamp: String
    let target: String
    let transport: String
    let mode: BenchmarkMode
    let sizeKb: Int
    let elapsedMs: Double
    let mbPerSec: Double
    let crc32: String
    let verified: Bool
    let error: String?
}

struct ContinuousBenchStats {
    var running: Bool = false
    var target: String = "pc"
    var sizeKb: Int = 1024
    var mode: BenchmarkMode = .upload
    var currentMbps: Double = 0
    var avgMbps: Double = 0
    var totalBytes: Int64 = 0
    var lastRttMs: Double = 0
    var iterations: Int = 0
    var verified: Bool = true
    var transport: String = ""
    var samples: [Double] = []
    var error: String? = nil
}

struct InboundBenchState {
    var active: Bool = false
    var fromLabel: String = ""
    var mode: String = "upload"
    var currentMbps: Double = 0
    var avgMbps: Double = 0
    var totalBytes: Int64 = 0
    var packets: Int = 0
    var crcOk: Bool = true
    var samples: [Double] = []
}

struct LiveEventItem: Identifiable {
    let id: Int64
    let direction: String
    let seq: Int64
    let peerLabel: String
    let channel: String
    let summary: String
    let timestamp: String
}

struct LiveEventRxState {
    var active: Bool = false
    var total: Int64 = 0
    var rateHz: Double = 0
    var lastFrom: String = ""
    var recent: [LiveEventItem] = []
}

// MARK: - JSON Numeric Helpers

private func doubleVal(_ any: Any?, _ fallback: Double) -> Double {
    if let d = any as? Double { return d }
    if let i = any as? Int { return Double(i) }
    if let n = any as? NSNumber { return n.doubleValue }
    return fallback
}

private func intVal(_ any: Any?, _ fallback: Int) -> Int {
    if let i = any as? Int { return i }
    if let d = any as? Double { return Int(d) }
    if let n = any as? NSNumber { return n.intValue }
    return fallback
}

private func int64Val(_ any: Any?) -> Int64 {
    if let i = any as? Int64 { return i }
    if let i = any as? Int { return Int64(i) }
    if let n = any as? NSNumber { return n.int64Value }
    return 0
}
