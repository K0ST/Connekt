import Foundation
import SwiftUI
import UIKit
import ConnektClient

@MainActor
final class DemoStore: ObservableObject {
    // MARK: - Navigation & Theme (Synced across devices)
    @Published var darkTheme: Bool = true
    @Published var selectedTab: AppTab = .hub
    @Published var activeScene: MiniAppScene = .home
    @Published var benchTab: Int = 0 // 0 = Throughput, 1 = Live Events
    @Published var apiLangIndex: Int = 0 // 0 = Swift, 1 = Kotlin, 2 = TypeScript, 3 = Python, 4 = Rust
    @Published var selectedHubTarget: String = Target.pc
    @Published var toastMessage: String? = nil

    // MARK: - Connection & Peers
    @Published var myName: String = PeerNames.pickRandom()
    @Published var connectionState: ConnectionState = .disconnected
    @Published var peers: [PeerInfo] = []
    @Published var peerAliases: [String: String] = [:]

    // MARK: - Hub Feed, Pulses & Inspector Logs
    @Published var logs: [InspectorEntry] = []
    @Published var trafficPulses: [TrafficPulse] = []
    @Published var hubFeed: [HubFeedItem] = []
    @Published var hubSubChannel: String? = nil

    // MARK: - Apps: File Drop, Video Stream, Ember Arena, Neon Pong
    @Published var fileDropItems: [FileDropItem] = []
    @Published var fileDropProgress: FileDropProgress? = nil
    @Published var videoStreamState = VideoStreamState()
    @Published var arenaState = ArenaSnapshot()
    @Published var pongState = PongSnapshot()

    // MARK: - Bench: Throughput & Live Events
    @Published var benchRunning: Bool = false
    @Published var benchHistory: [BenchResult] = []
    @Published var continuousBench = ContinuousBenchStats()
    @Published var inboundBench = InboundBenchState()
    @Published var streamRunning: Bool = false
    @Published var streamRateHz: Int = 20
    @Published var streamTarget: String = Target.pc
    @Published var streamSentCount: Int64 = 0
    @Published var liveEventsOut: [LiveEventItem] = []
    @Published var liveEventsRx = LiveEventRxState()

    // MARK: - Internal State
    private var entrySeq: Int64 = 1
    private var arenaSeq: Int64 = 1
    private var pongSeq: Int64 = 1
    private var prevActiveTransport: TransportKind? = nil
    private var hubSub: Subscription? = nil
    private var toastTask: Task<Void, Never>? = nil
    private var continuousBenchTask: Task<Void, Never>? = nil
    private var inboundBenchWatchdog: Task<Void, Never>? = nil
    private var inboundBenchStartNs: UInt64 = 0
    private var inboundBenchLastNs: UInt64 = 0
    private var liveEventsTask: Task<Void, Never>? = nil
    private var liveEventsRxWatchdog: Task<Void, Never>? = nil
    private var rxWindowStartNs: UInt64 = DispatchTime.now().uptimeNanoseconds
    private var rxWindowCount: Int64 = 0
    private var videoBroadcastTask: Task<Void, Never>? = nil
    private var videoFrameQueue: ConflatedVideoFrameQueue? = nil
    private var incomingVideoStream: InboundStream?
    private let demoLabel = "ConnektIOS"

    static let apiLangWires = ["swift", "kotlin", "ts", "python", "rust"]
    static let apiLangLabels = ["Swift", "Kotlin", "TypeScript", "Python", "Rust"]

    init() {
        setupSDK()
    }

    var peerId: String { ConnektClient.peerId }

    var otherPeers: [PeerInfo] {
        peers.filter { $0.peerId != ConnektClient.peerId }
    }

    var cachedLanUrls: [String] {
        ConnektClient.transports.cachedLanUrls()
    }

    func displayName(for peerId: String, fallback: String = "") -> String {
        if peerId == Target.pc { return "PC Hub" }
        if peerId == Target.all { return "All" }
        if peerId == ConnektClient.peerId { return myName }
        if let alias = peerAliases[peerId], !alias.isEmpty { return alias }
        if let peer = peers.first(where: { $0.peerId == peerId }), !peer.appName.isEmpty {
            return peer.appName
        }
        return fallback.isEmpty ? peerId : fallback
    }

    // A disappearing peer must never redirect a transfer to the PC or a broadcast.
    func canSend(to target: String) -> Bool {
        if target == Target.pc || target == Target.all || peers.contains(where: { $0.peerId == target }) {
            return true
        }
        showToast("Selected device is offline. Choose another target.")
        return false
    }

    func showToast(_ message: String) {
        toastTask?.cancel()
        withAnimation(.easeOut(duration: 0.18)) {
            toastMessage = message
        }
        toastTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 2_600_000_000)
            guard !Task.isCancelled else { return }
            withAnimation(.easeIn(duration: 0.2)) {
                self?.toastMessage = nil
            }
        }
    }

    // MARK: - SDK Initialization & Channel Handlers

    private func setupSDK() {
        registerHandlers()

        let chosenName = myName
        ConnektClient.start { cfg in
            cfg.appId = ProcessInfo.processInfo.environment["CONNEKT_APP_ID"]
            cfg.enableUsb = true
            cfg.enableLan = true
            cfg.lanAutoSwitch = .hotStandby
            cfg.enableLanDiscovery = true
            cfg.rememberLastLanUrl = true
            cfg.appName = chosenName
            #if targetEnvironment(simulator)
            // On iOS Simulator, 127.0.0.1 routes directly to the host Mac's connekt-hub.
            if cfg.appId == nil { cfg.lanServerUrl = "ws://127.0.0.1:9527/ws" }
            #endif
        }

        recordLog(.system, channel: "init", peer: ConnektClient.peerId, summary: "SDK started as \(myName) (\(ConnektClient.peerId))")

        // Observe live connection state & USB <-> Wi-Fi failover transitions
        Task { [weak self] in
            for await state in ConnektClient.stateStream {
                guard let self else { break }
                self.handleStateTransition(state)
            }
        }

        // Observe live online peers & deduplicate friendly names
        Task { [weak self] in
            for await list in ConnektClient.peersStream {
                guard let self else { break }
                self.peers = list
                self.deduplicateName(against: list)
            }
        }
    }

    private func handleStateTransition(_ state: ConnectionState) {
        self.connectionState = state
        if case .connected(let active, _) = state {
            let prev = prevActiveTransport
            if prev != active {
                if prev == .usbmux && active == .lan {
                    showToast("USB disconnected, switched to Wi-Fi")
                    recordLog(.system, channel: "transport", peer: "lan", summary: "USB disconnected -> switched to Wi-Fi")
                } else if prev == .lan && active == .usbmux {
                    showToast("USB connected, switched to USB")
                    recordLog(.system, channel: "transport", peer: "usbmux", summary: "USB connected -> switched to USB")
                } else if prev == nil && active == .lan {
                    showToast("Connected to PC Hub over Wi-Fi")
                    recordLog(.system, channel: "transport", peer: "lan", summary: "Connected to PC Hub over Wi-Fi")
                } else if prev == nil && active == .usbmux {
                    showToast("Connected to PC Hub over USB")
                    recordLog(.system, channel: "transport", peer: "usbmux", summary: "Connected to PC Hub over USB")
                }
                prevActiveTransport = active
            }
        }
    }

    private func deduplicateName(against list: [PeerInfo]) {
        let mine = myName
        let others = list.filter { $0.peerId != ConnektClient.peerId }
        let used = Set(others.map { (peerAliases[$0.peerId] ?? $0.appName).trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty })
        let conflict = others.contains { p in
            let otherName = (peerAliases[p.peerId] ?? p.appName).trimmingCharacters(in: .whitespaces)
            return otherName.caseInsensitiveCompare(mine) == .orderedSame && ConnektClient.peerId > p.peerId
        }
        if conflict {
            let fresh = PeerNames.pickRandom(excluding: used.union([mine]))
            myName = fresh
            peerAliases[ConnektClient.peerId] = fresh
            if let data = try? JSONSerialization.data(withJSONObject: ["peer_id": ConnektClient.peerId, "name": fresh]) {
                ConnektClient.channel("peer_alias").postTo(Target.all, data)
            }
        } else if peerAliases[ConnektClient.peerId] == mine {
            if let data = try? JSONSerialization.data(withJSONObject: ["peer_id": ConnektClient.peerId, "name": mine]) {
                ConnektClient.channel("peer_alias").postTo(Target.all, data)
            }
        }
    }

    func connectLan(_ url: String) {
        let cleaned = url.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return }
        ConnektClient.transports.connectLan(cleaned)
        recordLog(.system, channel: "transport", peer: "lan", summary: "connectLan(\(cleaned))")
        showToast("Connecting over Wi-Fi...")
    }

    func disconnectLan() {
        ConnektClient.transports.disconnectLan()
        recordLog(.system, channel: "transport", peer: "lan", summary: "disconnectLan()")
        showToast("LAN disconnected")
    }

    // MARK: - Cross-Device Sync & Handlers

    private func registerHandlers() {
        // 1. Peer alias updates
        ConnektClient.channel("peer_alias").onMessage { [weak self] msg in
            guard let obj = try? JSONSerialization.jsonObject(with: msg.bytes) as? [String: Any] else { return }
            let pid = (obj["peer_id"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? msg.src
            let name = ((obj["name"] as? String) ?? "").trimmingCharacters(in: .whitespaces)
            guard !pid.isEmpty, !name.isEmpty else { return }
            Task { @MainActor [weak self] in
                self?.peerAliases[pid] = name
            }
        }

        // 2. Cross-device silent theme sync
        ConnektClient.channel("theme_sync").onMessage { [weak self] msg in
            guard let obj = try? JSONSerialization.jsonObject(with: msg.bytes) as? [String: Any],
                  let theme = obj["theme"] as? String
            else { return }
            let isDark = theme.lowercased() != "light"
            Task { @MainActor [weak self] in
                guard let self, self.darkTheme != isDark else { return }
                self.darkTheme = isDark
            }
        }

        // 3. Cross-device silent navigation / scene sync
        ConnektClient.channel("scene_sync").onMessage { [weak self] msg in
            guard let obj = try? JSONSerialization.jsonObject(with: msg.bytes) as? [String: Any] else { return }
            let tabWire = obj["tab"] as? String
            let sceneWire = obj["scene"] as? String
            let benchWire = obj["bench_mode"] as? String
            let apiLangWire = obj["api_lang"] as? String
            Task { @MainActor [weak self] in
                guard let self else { return }
                if let tabWire, let nextTab = AppTab.fromWire(tabWire) {
                    if self.selectedTab == .apps && nextTab != .apps {
                        if self.activeScene == .videoStream { self.clearVideoStream() }
                        if self.activeScene == .emberArena { self.resetArenaState() }
                    }
                    self.selectedTab = nextTab
                } else if let sceneWire, sceneWire != "home" {
                    self.selectedTab = .apps
                }
                if let sceneWire, let nextScene = MiniAppScene(rawValue: sceneWire) {
                    if nextScene == .home || nextScene != self.activeScene {
                        self.clearVideoStream()
                        if self.activeScene == .emberArena && nextScene != .emberArena {
                            self.resetArenaState()
                        }
                    }
                    self.activeScene = nextScene
                }
                if let benchWire {
                    let nextIdx = (benchWire == "events") ? 1 : 0
                    if nextIdx != self.benchTab {
                        if nextIdx == 0 { self.stopLiveEvents() } else { self.stopContinuousBenchmark() }
                        self.benchTab = nextIdx
                    }
                }
                if let apiLangWire, let idx = Self.apiLangWires.firstIndex(of: apiLangWire) {
                    self.apiLangIndex = idx
                }
            }
        }

        // 4. Ember Arena 30Hz authoritative state stream
        ConnektClient.channel("game_state").onMessage { [weak self] msg in
            let nowMs = Int64(ProcessInfo.processInfo.systemUptime * 1000)
            Task { @MainActor [weak self] in
                guard let self else { return }
                let seq = self.arenaSeq
                self.arenaSeq += 1
                if let snap = ArenaSnapshot.parse(
                    json: msg.text,
                    seq: seq,
                    myPeerId: ConnektClient.peerId,
                    nowElapsedMs: nowMs,
                    prevRtt: self.arenaState.rttMs
                ) {
                    self.arenaState = snap
                }
            }
        }

        // 5. Neon Pong 50Hz authoritative state stream
        ConnektClient.channel("pong_state").onMessage { [weak self] msg in
            let nowMs = Int64(ProcessInfo.processInfo.systemUptime * 1000)
            Task { @MainActor [weak self] in
                guard let self else { return }
                let seq = self.pongSeq
                self.pongSeq += 1
                if let snap = PongSnapshot.parse(
                    json: msg.text,
                    seq: seq,
                    myPeerId: ConnektClient.peerId,
                    nowElapsedMs: nowMs,
                    prevRtt: self.pongState.rttMs
                ) {
                    self.pongState = snap
                }
            }
        }

        // 6. Live Events inbound receiver
        ConnektClient.channel("live_events").onMessage { [weak self] msg in
            Task { @MainActor [weak self] in
                self?.handleInboundLiveEvent(src: msg.src, text: msg.text)
            }
        }

        // 7. Global packet observer for Logs + Topology Pulses
        ConnektClient.onAnyMessage { [weak self] msg in
            let skip: Set<String> = ["game_state", "game_in", "pong_state", "pong_in", "live_events"]
            if skip.contains(msg.channel) { return }
            let len = msg.bytes.count
            let preview = len <= 4096 ? String(msg.text.prefix(240)) : "Binary payload (\(formatBytes(Int64(len))))"
            Task { @MainActor [weak self] in
                self?.recordLog(.inData, channel: msg.channel, peer: msg.src, summary: preview, sizeBytes: len)
            }
        }

        // 8. Standard RPC handlers (1:1 parity with Android DemoApp)
        ConnektClient.channel("echo").onRequest { [weak self] req in
            let reply = Payload.of("ConnektIOS-echo:\(req.text)")
            Task { @MainActor [weak self] in
                self?.recordLog(.inReq, channel: "echo", peer: req.src, summary: String(req.text.prefix(200)), sizeBytes: req.bytes.count)
                self?.scheduleReplyPulse(direction: .outData, peer: req.src, channel: "echo", sizeBytes: reply.size, delayMs: 380)
            }
            return reply
        }

        ConnektClient.channel("device_info").onRequest { [weak self] req in
            let state = ConnektClient.state
            let activeTransport: String
            let transports: [String]
            if case .connected(let active, let all) = state {
                activeTransport = active.wireName
                transports = all.map { $0.wireName }
            } else {
                activeTransport = "none"
                transports = []
            }
            let model = await MainActor.run { UIDevice.current.model }
            let osVer = await MainActor.run { UIDevice.current.systemVersion }
            let obj: [String: Any] = [
                "label": "ConnektIOS",
                "peer_id": ConnektClient.peerId,
                "package_name": Bundle.main.bundleIdentifier ?? "dev.mobra.connekt.demo",
                "platform": "ios",
                "model": model,
                "manufacturer": "Apple",
                "os_version": "iOS \(osVer)",
                "active_transport": activeTransport,
                "transports": transports,
            ]
            let data = (try? JSONSerialization.data(withJSONObject: obj)) ?? Data("{}".utf8)
            Task { @MainActor [weak self] in
                self?.recordLog(.inReq, channel: "device_info", peer: req.src, summary: "Requested device metadata")
                self?.scheduleReplyPulse(direction: .outData, peer: req.src, channel: "device_info", sizeBytes: data.count, delayMs: 380)
            }
            return Payload(data)
        }

        ConnektClient.channel("relay_test").onRequest { [weak self] req in
            guard let obj = try? JSONSerialization.jsonObject(with: req.bytes) as? [String: Any],
                  let target = obj["target"] as? String
            else {
                throw ConnektError(.invalidRequest, "Missing target in relay_test")
            }
            let text = (obj["text"] as? String) ?? "ping-from-ios"
            Task { @MainActor [weak self] in
                self?.recordLog(.inReq, channel: "relay_test", peer: req.src, summary: "Relaying echo to \(target): '\(text)'")
            }
            return try await ConnektClient.channel("echo").requestTo(target, text, timeoutMs: 4_000)
        }

        ConnektClient.channel("trigger_log").onRequest { [weak self] req in
            try await ConnektClient.channel("log").send("ConnektIOS:\(req.text)")
            Task { @MainActor [weak self] in
                self?.recordLog(.outData, channel: "log", peer: Target.pc, summary: "Triggered log: ConnektIOS:\(req.text)")
            }
            return Payload.of("ok")
        }

        ConnektClient.channel("bench_sink").onRequest { [weak self] req in
            let bytes = req.bytes
            let crc = CRC32.hex(bytes)
            Task { @MainActor [weak self] in
                self?.recordInboundBenchPacket(srcPeerId: req.src, byteLen: bytes.count, mode: "upload", crcOk: true)
                self?.recordLog(.inReq, channel: "bench_sink", peer: req.src, summary: "Verified \(formatBytes(Int64(bytes.count))) (crc32=\(crc))", sizeBytes: bytes.count)
            }
            let obj: [String: Any] = ["bytes": bytes.count, "crc32": crc]
            let data = (try? JSONSerialization.data(withJSONObject: obj)) ?? Data("{}".utf8)
            return Payload(data)
        }

        ConnektClient.channel("bench_echo").onRequest { [weak self] req in
            let bytes = req.bytes
            Task { @MainActor [weak self] in
                self?.recordInboundBenchPacket(srcPeerId: req.src, byteLen: bytes.count, mode: "roundtrip", crcOk: true)
                self?.recordLog(.inReq, channel: "bench_echo", peer: req.src, summary: "Echoed \(formatBytes(Int64(bytes.count)))", sizeBytes: bytes.count)
            }
            return Payload(bytes)
        }

        // 9. File Drop inbound binary stream (`file_drop`)
        ConnektClient.channel("file_drop").onStream { [weak self] stream in
            let rawName = (stream.meta["filename"] ?? "received.bin").trimmingCharacters(in: .whitespacesAndNewlines)
            let safeName = rawName.isEmpty ? "received.bin" : rawName.replacingOccurrences(of: "/", with: "_")
            let mime = stream.meta["mime"] ?? "application/octet-stream"
            let expectedSize = stream.meta["size"].flatMap { Int64($0) }
            let fromLabel = await MainActor.run { [weak self] in self?.displayName(for: stream.src) ?? stream.src }

            let dir = FileManager.default.temporaryDirectory.appendingPathComponent("connekt_file_drop", isDirectory: true)
            let dstUrl = dir.appendingPathComponent("\(UUID().uuidString)_\(safeName)")
            // A full byte count can arrive before the sender finishes or cancels.
            let incoming = dir.appendingPathComponent("incoming", isDirectory: true)
            let partialUrl = incoming.appendingPathComponent(dstUrl.lastPathComponent)

            let startNs = DispatchTime.now().uptimeNanoseconds
            var totalBytes: Int64 = 0
            var lastUiNs = startNs
            var created = false

            do {
                try FileManager.default.createDirectory(at: incoming, withIntermediateDirectories: true)
                try Data().write(to: partialUrl, options: .withoutOverwriting)
                created = true
                let handle = try FileHandle(forWritingTo: partialUrl)
                var closed = false
                defer { if !closed { try? handle.close() } }
                for try await chunk in stream.chunks {
                    try handle.write(contentsOf: chunk.bytes)
                    totalBytes += Int64(chunk.size)
                    let nowNs = DispatchTime.now().uptimeNanoseconds
                    if nowNs - lastUiNs > 80_000_000 {
                        lastUiNs = nowNs
                        let elapsedS = max(Double(nowNs - startNs) / 1_000_000_000.0, 0.001)
                        let mbps = (Double(totalBytes) / (1024.0 * 1024.0)) / elapsedS
                        let frac = expectedSize.flatMap { $0 > 0 ? min(1.0, Double(totalBytes) / Double($0)) : nil } ?? 0.5
                        await MainActor.run { [weak self] in
                            self?.fileDropProgress = FileDropProgress(
                                title: "Receiving \(safeName)...",
                                fraction: frac,
                                rateLabel: String(format: "%.1f MB/s", mbps)
                            )
                        }
                    }
                }
                try handle.close()
                closed = true
                if let expectedSize, expectedSize >= 0, totalBytes != expectedSize {
                    throw ConnektError(.invalidRequest, "Expected \(expectedSize) bytes, received \(totalBytes)")
                }
                try FileManager.default.moveItem(at: partialUrl, to: dstUrl)
                let elapsedS = max(Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000_000.0, 0.001)
                let mbps = (Double(totalBytes) / (1024.0 * 1024.0)) / elapsedS
                await MainActor.run { [weak self, totalBytes] in
                    guard let self else { return }
                    self.fileDropProgress = nil
                    let item = FileDropItem(
                        id: self.nextId(),
                        direction: "IN",
                        filename: safeName,
                        mime: mime,
                        bytes: totalBytes,
                        mbps: mbps,
                        peerLabel: fromLabel,
                        fileURL: dstUrl
                    )
                    self.fileDropItems.insert(item, at: 0)
                    if self.fileDropItems.count > 20 { self.fileDropItems.removeLast() }
                    self.recordLog(.inData, channel: "file_drop", peer: stream.src, summary: "Received \(safeName) (\(formatBytes(totalBytes)), \(String(format: "%.1f", mbps)) MB/s)", sizeBytes: Int(totalBytes))
                    self.showToast("Received \(safeName)")
                }
            } catch {
                stream.cancel(reason: "File transfer failed")
                if created { try? FileManager.default.removeItem(at: partialUrl) }
                await MainActor.run { [weak self] in
                    self?.fileDropProgress = nil
                    self?.recordLog(.error, channel: "file_drop", peer: stream.src, summary: "File drop failed: \(error.localizedDescription)")
                    self?.showToast("Could not receive \(safeName)")
                }
            }
        }

        // 10. Video Stream inbound live JPEG frames (`video_stream`)
        ConnektClient.channel("video_stream").onStream { [weak self] stream in
            let rawName = (stream.meta["filename"] ?? "live_video").trimmingCharacters(in: .whitespacesAndNewlines)
            let fromLabel = await MainActor.run { [weak self] in self?.displayName(for: stream.src) ?? stream.src }

            let sid: Int64 = await MainActor.run { [weak self] in
                guard let self else { return 0 }
                self.clearVideoStream()
                self.incomingVideoStream = stream
                let id = self.nextId()
                self.videoStreamState = VideoStreamState(
                    sessionId: id,
                    role: .receiving,
                    filename: rawName.isEmpty ? "live_video" : rawName,
                    peerLabel: fromLabel,
                    targetPeer: stream.src
                )
                self.recordLog(.inData, channel: "video_stream", peer: stream.src, summary: "Receiving live stream: \(rawName)")
                self.selectedTab = .apps
                self.activeScene = .videoStream
                return id
            }

            guard sid != 0 else {
                stream.cancel(reason: "Video receiver closed")
                return
            }
            let parser = LiveFrameParser()
            var windowStartNs = DispatchTime.now().uptimeNanoseconds
            var windowBytes: Int64 = 0
            var windowFrames = 0
            var seq: Int64 = 0

            do {
                for try await chunk in stream.chunks {
                    windowBytes += Int64(chunk.size)
                    var latestFrame: RawLiveFrame? = nil
                    parser.feed(chunk.bytes) { raw in
                        latestFrame = raw
                    }
                    if let raw = latestFrame, let img = UIImage(data: raw.jpegData) {
                        seq += 1
                        windowFrames += 1
                        let nowNs = DispatchTime.now().uptimeNanoseconds
                        let elapsedS = Double(nowNs - windowStartNs) / 1_000_000_000.0
                        var nextFps: Double? = nil
                        var nextMbps: Double? = nil
                        if elapsedS >= 0.5 {
                            nextFps = Double(windowFrames) / elapsedS
                            nextMbps = (Double(windowBytes) / (1024.0 * 1024.0)) / elapsedS
                            windowStartNs = nowNs
                            windowFrames = 0
                            windowBytes = 0
                        }
                        let fSeq = seq
                        let fpsVal = nextFps
                        let mbpsVal = nextMbps
                        let w = Int(img.size.width * img.scale)
                        let h = Int(img.size.height * img.scale)
                        await MainActor.run { [weak self] in
                            guard let self, self.videoStreamState.sessionId == sid else { return }
                            self.videoStreamState.frame = img
                            self.videoStreamState.frameSeq = fSeq
                            if let fpsVal { self.videoStreamState.fps = fpsVal }
                            if let mbpsVal { self.videoStreamState.mbps = mbpsVal }
                            self.videoStreamState.videoWidth = w
                            self.videoStreamState.videoHeight = h
                            self.videoStreamState.positionMs = raw.posMs
                            if raw.durMs > 0 { self.videoStreamState.durationMs = raw.durMs }
                        }
                    }
                }
            } catch {
                // Stream closed or cancelled.
            }
            await MainActor.run { [weak self] in
                guard let self, self.videoStreamState.sessionId == sid else { return }
                self.incomingVideoStream = nil
                self.videoStreamState = VideoStreamState()
                self.showToast("Video stream ended")
            }
        }
    }

    // MARK: - Nav & Theme Broadcasts

    func broadcastTheme(_ dark: Bool) {
        darkTheme = dark
        let body = "{\"theme\":\"\(dark ? "dark" : "light")\"}"
        ConnektClient.channel("theme_sync").postTo(Target.all, body)
        recordPulse(.outData, peer: Target.all, channel: "theme_sync", sizeBytes: body.utf8.count)
    }

    func broadcastNavSync(tab: AppTab? = nil, scene: MiniAppScene? = nil, benchMode: Int? = nil, apiLang: Int? = nil) {
        let t = tab ?? selectedTab
        let s = scene ?? activeScene
        let b = benchMode ?? benchTab
        let a = apiLang ?? apiLangIndex
        let obj: [String: Any] = [
            "tab": t.wireId,
            "scene": s.rawValue,
            "bench_mode": b == 1 ? "events" : "throughput",
            "api_lang": Self.apiLangWires[min(a, Self.apiLangWires.count - 1)],
        ]
        if let data = try? JSONSerialization.data(withJSONObject: obj) {
            ConnektClient.channel("scene_sync").postTo(Target.all, data)
        }
    }

    // MARK: - Hub Actions (Request, Send, Subscribe)

    func clearHubFeed() {
        hubFeed = []
    }

    func toggleHubSubscribe(_ channel: String?) {
        hubSub?.cancel()
        hubSub = nil
        let cleaned = channel?.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let ch = cleaned, !ch.isEmpty else {
            hubSubChannel = nil
            return
        }
        hubSubChannel = ch
        if ch == "*" {
            hubSub = ConnektClient.onAnyMessage { [weak self] msg in
                Task { @MainActor [weak self] in
                    self?.recordHubSubMessage(src: msg.src, channel: msg.channel, text: msg.text)
                }
            }
        } else {
            hubSub = ConnektClient.channel(ch).onMessage { [weak self] msg in
                Task { @MainActor [weak self] in
                    self?.recordHubSubMessage(src: msg.src, channel: msg.channel, text: msg.text)
                }
            }
        }
    }

    private func recordHubSubMessage(src: String, channel: String, text: String) {
        let skip: Set<String> = ["theme_sync", "scene_sync", "live_events", "game_state", "game_in", "pong_state", "pong_in"]
        if skip.contains(channel) { return }
        let item = HubFeedItem(
            id: nextId(),
            timestamp: nowTimestamp(),
            kind: "SUB",
            channel: channel,
            peer: displayName(for: src),
            text: String(text.prefix(200)),
            elapsedMs: nil,
            isError: false
        )
        hubFeed.insert(item, at: 0)
        if hubFeed.count > 30 { hubFeed.removeLast() }
    }

    func hubSend(target: String, channel: String, text: String) async -> Bool {
        let ch = channel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "chat" : channel.trimmingCharacters(in: .whitespacesAndNewlines)
        let label = displayName(for: target)
        do {
            try await ConnektClient.channel(ch).sendTo(target, text)
            recordLog(.outData, channel: ch, peer: target, summary: String(text.prefix(160)), sizeBytes: text.utf8.count)
            let item = HubFeedItem(
                id: nextId(),
                timestamp: nowTimestamp(),
                kind: "SEND",
                channel: ch,
                peer: label,
                text: String(text.prefix(200)),
                elapsedMs: nil,
                isError: false
            )
            hubFeed.insert(item, at: 0)
            if hubFeed.count > 30 { hubFeed.removeLast() }
            return true
        } catch {
            let item = HubFeedItem(
                id: nextId(),
                timestamp: nowTimestamp(),
                kind: "ERR",
                channel: ch,
                peer: label,
                text: error.localizedDescription,
                elapsedMs: nil,
                isError: true
            )
            hubFeed.insert(item, at: 0)
            if hubFeed.count > 30 { hubFeed.removeLast() }
            return false
        }
    }

    func hubRequest(target: String, channel: String, text: String) async -> HubFeedItem {
        let ch = channel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "echo" : channel.trimmingCharacters(in: .whitespacesAndNewlines)
        let label = displayName(for: target)
        let startNs = DispatchTime.now().uptimeNanoseconds
        // Emit outbound request pulse immediately so user sees iOS -> Hub (-> peer) on tap
        recordPulse(.outReq, peer: target, channel: ch, sizeBytes: max(1, text.utf8.count))
        do {
            let resp = try await ConnektClient.channel(ch).requestTo(target, text, timeoutMs: 6_000)
            let ms = Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0
            recordLog(.outReq, channel: ch, peer: target, summary: String(format: "Reply (%.1fms): %@", ms, String(resp.text.prefix(140))), sizeBytes: resp.size, emitPulse: false)
            // Stagger inbound reply pulse so round-trip visibly bounces back from target -> Hub -> iOS
            let staggerMs = max(60, Int(420.0 - ms))
            scheduleReplyPulse(direction: .inData, peer: target, channel: ch, sizeBytes: resp.size, delayMs: staggerMs)
            let item = HubFeedItem(
                id: nextId(),
                timestamp: nowTimestamp(),
                kind: "REQ",
                channel: ch,
                peer: label,
                text: String(resp.text.prefix(240)),
                elapsedMs: ms,
                isError: false
            )
            hubFeed.insert(item, at: 0)
            if hubFeed.count > 30 { hubFeed.removeLast() }
            return item
        } catch {
            let ms = Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0
            recordLog(.error, channel: ch, peer: target, summary: "RPC error: \(error.localizedDescription)")
            let item = HubFeedItem(
                id: nextId(),
                timestamp: nowTimestamp(),
                kind: "ERR",
                channel: ch,
                peer: label,
                text: error.localizedDescription,
                elapsedMs: ms,
                isError: true
            )
            hubFeed.insert(item, at: 0)
            if hubFeed.count > 30 { hubFeed.removeLast() }
            return item
        }
    }

    // MARK: - File Drop Outbound

    func sendFileDrop(_ source: FileDropSource, filename: String, mime: String, target: String) async {
        guard canSend(to: target) else { return }
        let label = displayName(for: target)
        let meta = ["filename": filename, "mime": mime, "source": demoLabel]
        let startNs = DispatchTime.now().uptimeNanoseconds
        fileDropProgress = FileDropProgress(title: "Sending \(filename)...", fraction: 0, rateLabel: "...")
        do {
            let bytes = try await source.send(to: target, meta: meta) { [weak self] offset, size in
                let elapsedS = max(Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000_000.0, 0.001)
                let mbps = (Double(offset) / (1024.0 * 1024.0)) / elapsedS
                self?.fileDropProgress = FileDropProgress(
                    title: "Sending \(filename)...",
                    fraction: Double(offset) / Double(max(1, size)),
                    rateLabel: String(format: "%.1f MB/s", mbps)
                )
            }
            let elapsedS = max(Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000_000.0, 0.001)
            let mbps = (Double(bytes) / (1024.0 * 1024.0)) / elapsedS
            fileDropProgress = nil
            let item = FileDropItem(
                id: nextId(),
                direction: "OUT",
                filename: filename,
                mime: mime,
                bytes: bytes,
                mbps: mbps,
                peerLabel: label,
                fileURL: nil
            )
            fileDropItems.insert(item, at: 0)
            if fileDropItems.count > 20 { fileDropItems.removeLast() }
            recordLog(.outData, channel: "file_drop", peer: target, summary: "Sent \(filename) (\(formatBytes(bytes)), \(String(format: "%.1f", mbps)) MB/s)", sizeBytes: Int(clamping: bytes))
            showToast("Sent \(filename) to \(label)")
        } catch {
            fileDropProgress = nil
            recordLog(.error, channel: "file_drop", peer: target, summary: "File drop send error: \(error.localizedDescription)")
            showToast("Send failed: \(error.localizedDescription)")
        }
    }

    func sendSamplePngDrop(target: String) async {
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 640, height: 360))
        let img = renderer.image { ctx in
            UIColor(red: 0.055, green: 0.055, blue: 0.063, alpha: 1).setFill()
            ctx.fill(CGRect(x: 0, y: 0, width: 640, height: 360))
            UIColor(red: 1.0, green: 0.353, blue: 0.122, alpha: 1).setFill()
            ctx.fill(CGRect(x: 36, y: 36, width: 10, height: 288))
            let titleAttrs: [NSAttributedString.Key: Any] = [
                .font: UIFont.boldSystemFont(ofSize: 36),
                .foregroundColor: UIColor.white,
            ]
            NSString(string: "Connekt iOS Drop").draw(at: CGPoint(x: 70, y: 80), withAttributes: titleAttrs)
            let subAttrs: [NSAttributedString.Key: Any] = [
                .font: UIFont.monospacedSystemFont(ofSize: 20, weight: .medium),
                .foregroundColor: UIColor(white: 0.72, alpha: 1),
            ]
            NSString(string: "Client: \(myName)  |  \(nowTimestamp())").draw(at: CGPoint(x: 70, y: 145), withAttributes: subAttrs)
            NSString(string: "0-RTT 64 KiB Binary Stream").draw(at: CGPoint(x: 70, y: 195), withAttributes: subAttrs)
        }
        guard let png = img.pngData() else { return }
        await sendFileDrop(.data(png), filename: "connekt-ios-\(Int(Date().timeIntervalSince1970) % 10000).png", mime: "image/png", target: target)
    }

    // MARK: - Video Stream Broadcast (Real Local Video Live Frame Mirror over ADBF)

    func clearVideoStream() {
        incomingVideoStream?.cancel(reason: "Video receiver closed")
        incomingVideoStream = nil
        videoFrameQueue?.finish()
        videoFrameQueue = nil
        videoBroadcastTask?.cancel()
        videoBroadcastTask = nil
        videoStreamState = VideoStreamState()
    }

    func startVideoBroadcast(fileURL: URL, filename: String, target: String, targetLabel: String) {
        guard canSend(to: target) else { return }
        clearVideoStream()
        let sid = nextId()
        let cleanName = filename.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "video.mp4" : filename
        let queue = ConflatedVideoFrameQueue()
        videoFrameQueue = queue

        videoStreamState = VideoStreamState(
            sessionId: sid,
            role: .broadcasting,
            filename: cleanName,
            peerLabel: targetLabel,
            targetPeer: target,
            localVideoURL: fileURL
        )
        recordLog(.outData, channel: "video_stream", peer: target, summary: "Streaming \(cleanName) -> \(targetLabel)")

        videoBroadcastTask = Task.detached(priority: .userInitiated) { [weak self] in
            let meta: [String: String] = [
                "mode": "live_frames",
                "format": "jpeg",
                "filename": cleanName,
                "source": "ConnektIOS",
            ]
            do {
                let out = try await ConnektClient.channel("video_stream").openStream(to: target, meta: meta)
                defer { out.close() }
                var windowStartNs = DispatchTime.now().uptimeNanoseconds
                var windowFrames = 0
                var windowBytes: Int64 = 0
                var seq: Int64 = 0

                while !Task.isCancelled {
                    guard let frame = await queue.takeNext() else { break }
                    let packet = LiveFrameCodec.encode(jpegData: frame.jpegData, posMs: frame.posMs, durMs: frame.durMs)
                    try await out.write(packet)
                    seq += 1
                    windowFrames += 1
                    windowBytes += Int64(packet.count)

                    let nowNs = DispatchTime.now().uptimeNanoseconds
                    let elapsedS = Double(nowNs - windowStartNs) / 1_000_000_000.0
                    var nextFps: Double? = nil
                    var nextMbps: Double? = nil
                    if elapsedS >= 0.5 {
                        nextFps = Double(windowFrames) / elapsedS
                        nextMbps = (Double(windowBytes) / (1024.0 * 1024.0)) / elapsedS
                        windowStartNs = nowNs
                        windowFrames = 0
                        windowBytes = 0
                    }
                    let fSeq = seq
                    let fpsV = nextFps
                    let mbpsV = nextMbps
                    let pos = frame.posMs
                    let dur = frame.durMs
                    let w = frame.width
                    let h = frame.height
                    await MainActor.run { [weak self] in
                        guard let self, self.videoStreamState.sessionId == sid else { return }
                        self.videoStreamState.frameSeq = fSeq
                        if let fpsV { self.videoStreamState.fps = fpsV }
                        if let mbpsV { self.videoStreamState.mbps = mbpsV }
                        self.videoStreamState.positionMs = pos
                        if dur > 0 { self.videoStreamState.durationMs = dur }
                        if w > 0 { self.videoStreamState.videoWidth = w }
                        if h > 0 { self.videoStreamState.videoHeight = h }
                    }
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.videoStreamState.sessionId == sid else { return }
                    self.showToast("Video stream stopped: \(error.localizedDescription)")
                    self.clearVideoStream()
                }
            }
        }
    }

    func pushBroadcastFrame(sessionId: Int64, jpegData: Data, posMs: Int, durMs: Int, width: Int, height: Int) {
        guard videoStreamState.sessionId == sessionId, videoStreamState.role == .broadcasting else { return }
        videoFrameQueue?.offer(
            PendingBroadcastFrame(
                jpegData: jpegData,
                posMs: posMs,
                durMs: durMs,
                width: width,
                height: height
            )
        )
    }

    // MARK: - Ember Arena & Neon Pong Controls

    private static let posixLocale = Locale(identifier: "en_US_POSIX")

    func sendArenaVel(vx: Double, vy: Double) {
        let ts = Int64(ProcessInfo.processInfo.systemUptime * 1000) % 1_000_000
        let body = String(format: "{\"k\":\"vel\",\"vx\":%.4f,\"vy\":%.4f,\"ts\":%lld}", locale: Self.posixLocale, vx, vy, ts)
        ConnektClient.channel("game_in").post(body)
    }

    func sendArenaCharge(_ value: Double) {
        let ts = Int64(ProcessInfo.processInfo.systemUptime * 1000) % 1_000_000
        let clamped = max(0, min(1, value))
        let body = String(format: "{\"k\":\"chg\",\"v\":%.2f,\"ts\":%lld}", locale: Self.posixLocale, clamped, ts)
        ConnektClient.channel("game_in").post(body)
    }

    func sendArenaFire(power: Double) {
        let ts = Int64(ProcessInfo.processInfo.systemUptime * 1000) % 1_000_000
        let clamped = max(0, min(1, power))
        let body = String(format: "{\"k\":\"fire\",\"p\":%.2f,\"ts\":%lld}", locale: Self.posixLocale, clamped, ts)
        ConnektClient.channel("game_in").post(body)
    }

    func sendArenaCtl(_ action: String) {
        ConnektClient.channel("game_in").post("{\"k\":\"ctl\",\"a\":\"\(action)\"}")
    }

    func resetArenaState() {
        sendArenaVel(vx: 0, vy: 0)
        sendArenaCharge(0)
        arenaState = ArenaSnapshot()
    }

    func sendPongPad(_ pos: Double) {
        let ts = Int64(ProcessInfo.processInfo.systemUptime * 1000) % 1_000_000
        let clamped = max(0.05, min(0.95, pos))
        let body = String(format: "{\"k\":\"pad\",\"p\":%.4f,\"ts\":%lld}", locale: Self.posixLocale, clamped, ts)
        ConnektClient.channel("pong_in").post(body)
    }

    func sendPongSmash() {
        let ts = Int64(ProcessInfo.processInfo.systemUptime * 1000) % 1_000_000
        ConnektClient.channel("pong_in").post("{\"k\":\"smash\",\"ts\":\(ts)}")
    }

    func sendPongCtl(_ action: String) {
        ConnektClient.channel("pong_in").post("{\"k\":\"ctl\",\"a\":\"\(action)\"}")
    }

    // MARK: - Benchmark & Live Events

    private func makeBenchPayload(sizeKb: Int) -> Data {
        // The benchmark's byte pattern repeats every 256 bytes.
        let pattern = Data((0..<256).map { UInt8(($0 * 31 + 17) & 0xFF) })
        var bytes = Data(capacity: sizeKb * 1024)
        for _ in 0..<(sizeKb * 4) { bytes.append(pattern) }
        return bytes
    }

    func runSingleBenchmark(target: String, sizeKb: Int, mode: BenchmarkMode) async {
        guard !benchRunning, canSend(to: target) else { return }
        benchRunning = true
        defer { benchRunning = false }

        let payload = makeBenchPayload(sizeKb: sizeKb)
        let expectedCrc = CRC32.hex(payload)
        let activeTransport: String
        if case .connected(let t, _) = connectionState { activeTransport = t.wireName } else { activeTransport = "offline" }

        let startNs = DispatchTime.now().uptimeNanoseconds
        do {
            let reply = try await ConnektClient.channel(mode.channel).requestTo(target, payload, timeoutMs: 12_000)
            let elapsedMs = max(Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0, 0.01)
            let verified = mode.verify(reply: reply.bytes, payload: payload, expectedCRC: expectedCrc)
            let effectiveBytes = mode == .roundTrip ? Double(payload.count) * 2.0 : Double(payload.count)
            let mbps = (effectiveBytes / (1024.0 * 1024.0)) / (elapsedMs / 1000.0)
            let res = BenchResult(
                id: nextId(),
                timestamp: nowTimestamp(),
                target: displayName(for: target),
                transport: activeTransport,
                mode: mode,
                sizeKb: sizeKb,
                elapsedMs: elapsedMs,
                mbPerSec: mbps,
                crc32: expectedCrc,
                verified: verified,
                error: nil
            )
            benchHistory.insert(res, at: 0)
            if benchHistory.count > 12 { benchHistory.removeLast() }
            recordLog(.outReq, channel: mode.channel, peer: target, summary: String(format: "%d KB %.1f MB/s (%.1f ms, %@)", sizeKb, mbps, elapsedMs, verified ? "CRC OK" : "MISMATCH"), sizeBytes: payload.count)
        } catch {
            let elapsedMs = Double(DispatchTime.now().uptimeNanoseconds - startNs) / 1_000_000.0
            let res = BenchResult(
                id: nextId(),
                timestamp: nowTimestamp(),
                target: displayName(for: target),
                transport: activeTransport,
                mode: mode,
                sizeKb: sizeKb,
                elapsedMs: elapsedMs,
                mbPerSec: 0,
                crc32: expectedCrc,
                verified: false,
                error: error.localizedDescription
            )
            benchHistory.insert(res, at: 0)
            if benchHistory.count > 12 { benchHistory.removeLast() }
            showToast("Benchmark failed: \(error.localizedDescription)")
        }
    }

    func startContinuousBenchmark(target: String, sizeKb: Int, mode: BenchmarkMode) {
        guard canSend(to: target) else { return }
        stopContinuousBenchmark()
        let activeTransport: String
        if case .connected(let t, _) = connectionState { activeTransport = t.wireName } else { activeTransport = "offline" }
        continuousBench = ContinuousBenchStats(
            running: true,
            target: target,
            sizeKb: sizeKb,
            mode: mode,
            transport: activeTransport
        )
        let payload = makeBenchPayload(sizeKb: sizeKb)
        let expectedCrc = CRC32.hex(payload)

        continuousBenchTask = Task { [weak self] in
            let sessionStartNs = DispatchTime.now().uptimeNanoseconds
            var totalBytes: Int64 = 0
            var iterations = 0
            var samples: [Double] = []

            while !Task.isCancelled {
                let t0 = DispatchTime.now().uptimeNanoseconds
                do {
                    let reply = try await ConnektClient.channel(mode.channel).requestTo(target, payload, timeoutMs: 12_000)
                    guard !Task.isCancelled else { return }
                    let rttMs = max(Double(DispatchTime.now().uptimeNanoseconds - t0) / 1_000_000.0, 0.1)
                    let verified = mode.verify(reply: reply.bytes, payload: payload, expectedCRC: expectedCrc)
                    let roundBytes = mode == .roundTrip ? Int64(payload.count) * 2 : Int64(payload.count)
                    totalBytes += roundBytes
                    iterations += 1
                    let instMbps = (Double(roundBytes) / (1024.0 * 1024.0)) / (rttMs / 1000.0)
                    let allSec = max(Double(DispatchTime.now().uptimeNanoseconds - sessionStartNs) / 1_000_000_000.0, 0.01)
                    let avgMbps = (Double(totalBytes) / (1024.0 * 1024.0)) / allSec
                    samples.append(instMbps)
                    if samples.count > 32 { samples.removeFirst() }

                    guard let self else { break }
                    self.continuousBench = ContinuousBenchStats(
                        running: true,
                        target: target,
                        sizeKb: sizeKb,
                        mode: mode,
                        currentMbps: instMbps,
                        avgMbps: avgMbps,
                        totalBytes: totalBytes,
                        lastRttMs: rttMs,
                        iterations: iterations,
                        verified: verified,
                        transport: activeTransport,
                        samples: samples,
                        error: nil
                    )
                } catch {
                    guard !Task.isCancelled else { return }
                    self?.continuousBench.running = false
                    self?.continuousBench.error = error.localizedDescription
                    break
                }
            }
        }
    }

    func stopContinuousBenchmark() {
        continuousBenchTask?.cancel()
        continuousBenchTask = nil
        if continuousBench.running {
            continuousBench.running = false
        }
    }

    private func recordInboundBenchPacket(srcPeerId: String, byteLen: Int, mode: String, crcOk: Bool) {
        let nowNs = DispatchTime.now().uptimeNanoseconds
        let from = displayName(for: srcPeerId)
        let fresh = !inboundBench.active || inboundBench.fromLabel != from || inboundBenchStartNs == 0
        if fresh {
            inboundBenchStartNs = nowNs
            inboundBenchLastNs = nowNs
        }
        let dtSec = max(Double(nowNs - inboundBenchLastNs) / 1_000_000_000.0, 0.005)
        inboundBenchLastNs = nowNs
        let roundBytes = Int64(mode == "roundtrip" ? byteLen * 2 : byteLen)
        let newTotal = fresh ? roundBytes : inboundBench.totalBytes + roundBytes
        let allSec = max(Double(nowNs - inboundBenchStartNs) / 1_000_000_000.0, 0.01)
        let avgMbps = (Double(newTotal) / (1024.0 * 1024.0)) / allSec
        let instMbps = fresh ? avgMbps : min(500.0, (Double(roundBytes) / (1024.0 * 1024.0)) / dtSec)
        var samples = fresh ? [] : inboundBench.samples
        samples.append(instMbps)
        if samples.count > 32 { samples.removeFirst() }

        inboundBench = InboundBenchState(
            active: true,
            fromLabel: from,
            mode: mode,
            currentMbps: instMbps,
            avgMbps: avgMbps,
            totalBytes: newTotal,
            packets: fresh ? 1 : inboundBench.packets + 1,
            crcOk: crcOk,
            samples: samples
        )
        inboundBenchWatchdog?.cancel()
        inboundBenchWatchdog = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 1_800_000_000)
            guard !Task.isCancelled else { return }
            self?.inboundBench = InboundBenchState()
            self?.inboundBenchStartNs = 0
        }
    }

    func startLiveEvents(rateHz: Int, target: String) {
        guard canSend(to: target) else { return }
        stopLiveEvents()
        streamRateHz = max(1, min(60, rateHz))
        streamTarget = target
        streamRunning = true
        streamSentCount = 0
        liveEventsOut = []

        liveEventsTask = Task { [weak self] in
            var seq: Int64 = 1
            while !Task.isCancelled {
                guard let self else { break }
                let body = "{\"seq\":\(seq),\"from\":\"\(self.myName)\",\"ts\":\(Int64(Date().timeIntervalSince1970 * 1000))}"
                let ok = ConnektClient.channel("live_events").postTo(self.streamTarget, body)
                if ok {
                    self.streamSentCount += 1
                    let item = LiveEventItem(
                        id: self.nextId(),
                        direction: "OUT",
                        seq: seq,
                        peerLabel: self.displayName(for: self.streamTarget),
                        channel: "live_events",
                        summary: "seq=\(seq) (\(self.streamRateHz) Hz)",
                        timestamp: nowTimestamp()
                    )
                    self.liveEventsOut.insert(item, at: 0)
                    if self.liveEventsOut.count > 20 { self.liveEventsOut.removeLast() }
                }
                seq += 1
                let delayNs = UInt64(1_000_000_000 / max(1, self.streamRateHz))
                try? await Task.sleep(nanoseconds: delayNs)
            }
        }
    }

    func stopLiveEvents() {
        liveEventsTask?.cancel()
        liveEventsTask = nil
        streamRunning = false
    }

    private func handleInboundLiveEvent(src: String, text: String) {
        let nowNs = DispatchTime.now().uptimeNanoseconds
        rxWindowCount += 1
        let elapsedS = Double(nowNs - rxWindowStartNs) / 1_000_000_000.0
        var nextRate = liveEventsRx.rateHz
        if elapsedS >= 0.5 {
            nextRate = Double(rxWindowCount) / elapsedS
            rxWindowStartNs = nowNs
            rxWindowCount = 0
        }
        let from = displayName(for: src)
        let nextTotal = liveEventsRx.total + 1
        let item = LiveEventItem(
            id: nextId(),
            direction: "IN",
            seq: nextTotal,
            peerLabel: from,
            channel: "live_events",
            summary: String(text.prefix(120)),
            timestamp: nowTimestamp()
        )
        var recent = liveEventsRx.recent
        recent.insert(item, at: 0)
        if recent.count > 20 { recent.removeLast() }

        liveEventsRx = LiveEventRxState(
            active: true,
            total: nextTotal,
            rateHz: nextRate,
            lastFrom: from,
            recent: recent
        )

        liveEventsRxWatchdog?.cancel()
        liveEventsRxWatchdog = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 2_000_000_000)
            guard !Task.isCancelled else { return }
            self?.liveEventsRx.active = false
        }
    }

    // MARK: - Logging & Pulses

    func recordLog(
        _ direction: LogDirection,
        channel: String,
        peer: String,
        summary: String,
        sizeBytes: Int = 0,
        peers: [String] = [],
        emitPulse: Bool = true
    ) {
        let id = nextId()
        let entry = InspectorEntry(
            id: id,
            timestamp: nowTimestamp(),
            direction: direction,
            channel: channel,
            peer: peer,
            summary: summary,
            sizeBytes: sizeBytes
        )
        logs.insert(entry, at: 0)
        if logs.count > 200 { logs.removeLast() }

        if emitPulse && direction != .system {
            recordPulse(direction, peer: peer, peers: peers, channel: channel, sizeBytes: sizeBytes, existingId: id)
        }
    }

    func recordPulse(
        _ direction: LogDirection,
        peer: String,
        peers: [String] = [],
        channel: String,
        sizeBytes: Int = 0,
        existingId: Int64? = nil
    ) {
        let pulse = TrafficPulse(
            id: existingId ?? nextId(),
            direction: direction,
            peer: peer,
            peers: peers,
            channel: channel,
            sizeBytes: sizeBytes,
            createdAt: Date().timeIntervalSince1970
        )
        trafficPulses.append(pulse)
        if trafficPulses.count > 28 { trafficPulses.removeFirst() }
    }

    private func scheduleReplyPulse(direction: LogDirection, peer: String, channel: String, sizeBytes: Int, delayMs: Int) {
        Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(max(10, delayMs)) * 1_000_000)
            self?.recordPulse(direction, peer: peer, channel: channel, sizeBytes: sizeBytes)
        }
    }

    func clearLogs() {
        logs = []
    }

    private func nextId() -> Int64 {
        let v = entrySeq
        entrySeq += 1
        return v
    }
}

// MARK: - Conflated Single-Slot Video Frame Queue (Always Sends Freshest Frame)

struct PendingBroadcastFrame: Sendable {
    let jpegData: Data
    let posMs: Int
    let durMs: Int
    let width: Int
    let height: Int
}

final class ConflatedVideoFrameQueue: @unchecked Sendable {
    private let lock = NSLock()
    private var latest: PendingBroadcastFrame? = nil
    private var finished: Bool = false
    private var waiter: CheckedContinuation<PendingBroadcastFrame?, Never>? = nil

    func offer(_ frame: PendingBroadcastFrame) {
        lock.lock()
        guard !finished else {
            lock.unlock()
            return
        }
        if let cont = waiter {
            waiter = nil
            lock.unlock()
            cont.resume(returning: frame)
        } else {
            latest = frame
            lock.unlock()
        }
    }

    func takeNext() async -> PendingBroadcastFrame? {
        await withCheckedContinuation { cont in
            lock.lock()
            if let f = latest {
                latest = nil
                lock.unlock()
                cont.resume(returning: f)
                return
            }
            if finished {
                lock.unlock()
                cont.resume(returning: nil)
                return
            }
            waiter = cont
            lock.unlock()
        }
    }

    func finish() {
        lock.lock()
        finished = true
        latest = nil
        let cont = waiter
        waiter = nil
        lock.unlock()
        cont?.resume(returning: nil)
    }
}

// File I/O runs away from the main actor. Keep only one chunk in memory for
// files selected from Files or Photos, and update the UI at most every 80 ms.
enum FileDropSource: Sendable {
    case file(URL)
    case data(Data)

    func send(
        to target: String,
        meta: [String: String],
        progress: @MainActor @Sendable (Int64, Int64) -> Void
    ) async throws -> Int64 {
        let size: Int64
        let next: () throws -> Data?
        var handle: FileHandle?
        defer { try? handle?.close() }
        switch self {
        case .file(let url):
            let file = try FileHandle(forReadingFrom: url)
            handle = file
            guard let length = Int64(exactly: try file.seekToEnd()) else {
                throw ConnektError(.invalidRequest, "File is too large")
            }
            try file.seek(toOffset: 0)
            size = length
            next = { try autoreleasepool { try file.read(upToCount: defaultStreamChunkSize) } }
        case .data(let data):
            size = Int64(data.count)
            var offset = data.startIndex
            next = {
                guard offset < data.endIndex else { return nil }
                let start = offset
                offset += min(defaultStreamChunkSize, data.endIndex - offset)
                return Data(data[start..<offset])
            }
        }

        var metadata = meta
        metadata["size"] = String(size)
        let out = try await ConnektClient.channel("file_drop").openStream(to: target, meta: metadata)
        var sent: Int64 = 0
        var lastUpdate = DispatchTime.now().uptimeNanoseconds
        do {
            while let chunk = try next(), !chunk.isEmpty {
                try Task.checkCancellation()
                try await out.write(chunk)
                sent += Int64(chunk.count)
                let now = DispatchTime.now().uptimeNanoseconds
                if now - lastUpdate >= 80_000_000 {
                    await progress(sent, size)
                    lastUpdate = now
                }
            }
            try Task.checkCancellation()
            guard sent == size else { throw ConnektError(.invalidRequest, "File changed during transfer") }
            out.close()
            return sent
        } catch {
            out.abort(reason: "File transfer interrupted")
            throw error
        }
    }
}
