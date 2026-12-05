import AVFoundation
import CoreImage
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers
import Connekt

struct AppsTabView: View {
    @EnvironmentObject private var store: DemoStore

    private func openScene(_ scene: MiniAppScene) {
        if scene == .home || store.activeScene == .videoStream || scene == .videoStream {
            store.clearVideoStream()
        }
        if store.activeScene == .emberArena && scene != .emberArena {
            store.resetArenaState()
        }
        store.activeScene = scene
        store.broadcastNavSync(tab: .apps, scene: scene)
    }

    var body: some View {
        switch store.activeScene {
        case .home:
            AppsGalleryView(onOpenScene: openScene)
        case .fileDrop:
            FileDropView(onBack: { openScene(.home) })
        case .videoStream:
            VideoStreamView(onBack: { openScene(.home) })
        case .emberArena:
            EmberArenaView(onBack: { openScene(.home) })
        case .neonPong:
            NeonPongView(onBack: { openScene(.home) })
        }
    }
}

// MARK: - Apps Gallery (4 Bordered Cards Matching Android AppsTab)

private struct AppsGalleryView: View {
    let onOpenScene: (MiniAppScene) -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Apps")
                        .font(ConnektFont.title)
                        .foregroundColor(c.text1)
                    Text("Synced automatically with PC Hub")
                        .font(ConnektFont.bodySm)
                        .foregroundColor(c.text2)
                }

                galleryCard(
                    title: "File Drop",
                    meta: "PC <-> Phone  |  Phone <-> Phone",
                    desc: "Send any file across devices over 0-RTT binary streams.",
                    icon: "paperplane.fill",
                    iconTint: c.accentText,
                    iconBg: c.accentSubtle,
                    border: c.accent.opacity(0.65),
                    badge: nil,
                    buttonTitle: "Open"
                ) {
                    onOpenScene(.fileDrop)
                }

                galleryCard(
                    title: "Video Stream",
                    meta: "PC -> Phone  |  Phone -> Phone",
                    desc: "Live frame mirror over ADBF binary streams with real-time FPS.",
                    icon: "play.fill",
                    iconTint: c.info,
                    iconBg: c.infoBg,
                    border: c.info.opacity(0.55),
                    badge: nil,
                    buttonTitle: "Open"
                ) {
                    onOpenScene(.videoStream)
                }

                galleryCard(
                    title: "Ember Arena",
                    meta: "60fps  |  Joystick & Cannon",
                    desc: "Real-time multi-device arena shooter.",
                    icon: "bolt.fill",
                    iconTint: c.success,
                    iconBg: c.successBg,
                    border: c.success.opacity(0.55),
                    badge: "LIVE",
                    buttonTitle: "Play Now"
                ) {
                    onOpenScene(.emberArena)
                }

                galleryCard(
                    title: "Neon Pong",
                    meta: "60fps  |  Multi-Wall Rally",
                    desc: "Multi-wall arcade rally across devices.",
                    icon: "waveform.path.ecg",
                    iconTint: c.purple,
                    iconBg: c.purpleBg,
                    border: c.purple.opacity(0.55),
                    badge: "LIVE",
                    buttonTitle: "Play Now"
                ) {
                    onOpenScene(.neonPong)
                }
            }
            .padding(16)
        }
        .background(c.bg)
    }

    private func galleryCard(
        title: String,
        meta: String,
        desc: String,
        icon: String,
        iconTint: Color,
        iconBg: Color,
        border: Color,
        badge: String?,
        buttonTitle: String,
        action: @escaping () -> Void
    ) -> some View {
        AppCard(borderColor: border) {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 12) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .fill(iconBg)
                            .frame(width: 40, height: 40)
                        Image(systemName: icon)
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundColor(iconTint)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title)
                            .font(ConnektFont.heading)
                            .foregroundColor(c.text1)
                        Text(meta)
                            .font(ConnektFont.monoXs)
                            .foregroundColor(c.text2)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 4)
                    if let badge {
                        Tag(text: badge, tone: .success)
                    }
                }
                Text(desc)
                    .font(ConnektFont.bodySm)
                    .foregroundColor(c.text2)
                PrimaryButton(title: buttonTitle, action: action)
            }
        }
    }
}

// MARK: - Scene Header Helper

struct SceneTopBar: View {
    let title: String
    var badge: String? = nil
    var badgeTone: Tone = .neutral
    let onBack: () -> Void
    @Environment(\.connekt) private var c

    var body: some View {
        HStack(spacing: 8) {
            Button(action: onBack) {
                Text("<- Apps")
                    .font(ConnektFont.label)
                    .foregroundColor(c.text2)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(c.surface2)
                    .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            }
            .buttonStyle(.plain)

            Text("/  \(title)")
                .font(ConnektFont.heading)
                .foregroundColor(c.text1)
                .lineLimit(1)

            Spacer()

            if let badge {
                Tag(text: badge, tone: badgeTone)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }
}

// MARK: - File Drop Mini-App

private struct FileDropView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c
    let onBack: () -> Void

    @State private var selectedTarget: String = Target.pc
    @State private var showFileImporter = false
    @State private var selectedPhoto: PhotosPickerItem? = nil

    private var effectiveTarget: String {
        if selectedTarget == Target.pc || selectedTarget == Target.all { return selectedTarget }
        if store.otherPeers.contains(where: { $0.peerId == selectedTarget }) { return selectedTarget }
        return Target.pc
    }

    var body: some View {
        VStack(spacing: 0) {
            SceneTopBar(title: "File Drop", badge: "0-RTT STREAM", badgeTone: .accent, onBack: onBack)
            ScrollView {
                VStack(spacing: 12) {
                    AppCard {
                        CardHeader(title: "Send to target", subtitle: "Streams raw 64 KiB chunks with zero JSON overhead")
                        Spacer().frame(height: 10)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                Chip(label: "PC Hub", systemImage: "desktopcomputer", selected: effectiveTarget == Target.pc) {
                                    selectedTarget = Target.pc
                                }
                                Chip(label: "All *", systemImage: "antenna.radiowaves.left.and.right", selected: effectiveTarget == Target.all) {
                                    selectedTarget = Target.all
                                }
                                ForEach(store.otherPeers, id: \.peerId) { p in
                                    Chip(
                                        label: store.displayName(for: p.peerId, fallback: p.appName),
                                        platformIcon: p.platform,
                                        selected: effectiveTarget == p.peerId
                                    ) {
                                        selectedTarget = p.peerId
                                    }
                                }
                            }
                        }

                        Spacer().frame(height: 14)
                        PrimaryButton(title: "Choose File & Send", systemImage: "doc.badge.plus", enabled: store.fileDropProgress == nil) {
                            showFileImporter = true
                        }
                        Spacer().frame(height: 8)
                        HStack(spacing: 8) {
                            PhotosPicker(selection: $selectedPhoto, matching: .any(of: [.images, .videos])) {
                                HStack(spacing: 6) {
                                    Image(systemName: "photo")
                                        .font(.system(size: 13, weight: .medium))
                                    Text("Photo / Video")
                                        .font(ConnektFont.label)
                                        .lineLimit(1)
                                }
                                .foregroundColor(c.text1)
                                .frame(maxWidth: .infinity)
                                .frame(height: 38)
                                .background(c.surface2)
                                .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                                .overlay(RoundedRectangle(cornerRadius: 9, style: .continuous).stroke(c.border, lineWidth: 1))
                            }
                            .buttonStyle(.plain)

                            SecondaryButton(title: "Sample PNG", systemImage: "sparkles", enabled: store.fileDropProgress == nil) {
                                Task { await store.sendSamplePngDrop(target: effectiveTarget) }
                            }
                        }

                        if let prog = store.fileDropProgress {
                            Spacer().frame(height: 12)
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    Text(prog.title)
                                        .font(ConnektFont.caption)
                                        .foregroundColor(c.text1)
                                        .lineLimit(1)
                                    Spacer()
                                    Text(prog.rateLabel)
                                        .font(ConnektFont.monoXs)
                                        .foregroundColor(c.accentText)
                                }
                                ProgressView(value: prog.fraction)
                                    .tint(c.accent)
                            }
                        }
                    }

                    AppCard {
                        CardHeader(title: "Transfers", subtitle: "Sent & received files in this session")
                        Spacer().frame(height: 10)
                        if store.fileDropItems.isEmpty {
                            Text("No transfers yet. Send a file or drop one from PC Web Debugger.")
                                .font(ConnektFont.bodySm)
                                .foregroundColor(c.text3)
                        } else {
                            VStack(spacing: 8) {
                                ForEach(store.fileDropItems) { item in
                                    HStack(spacing: 10) {
                                        Tag(text: item.direction, tone: item.direction == "IN" ? .info : .success)
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(item.filename)
                                                .font(ConnektFont.label)
                                                .foregroundColor(c.text1)
                                                .lineLimit(1)
                                            Text("\(formatBytes(item.bytes)) \u{00B7} \(String(format: "%.1f MB/s", item.mbps)) \u{00B7} \(item.peerLabel)")
                                                .font(ConnektFont.monoXs)
                                                .foregroundColor(c.text3)
                                                .lineLimit(1)
                                        }
                                        Spacer()
                                        if let url = item.fileURL {
                                            ShareLink(item: url) {
                                                Image(systemName: "square.and.arrow.up")
                                                    .font(.system(size: 14, weight: .medium))
                                                    .foregroundColor(c.accentText)
                                                    .frame(width: 30, height: 30)
                                            }
                                        }
                                    }
                                    .padding(10)
                                    .background(c.surface2)
                                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 24)
            }
        }
        .background(c.bg)
        .fileImporter(isPresented: $showFileImporter, allowedContentTypes: [.item]) { result in
            if case .success(let url) = result {
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                if let data = try? Data(contentsOf: url) {
                    let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
                    let name = url.lastPathComponent
                    Task { await store.sendFileDrop(data: data, filename: name, mime: mime, target: effectiveTarget) }
                }
            }
        }
        .onChange(of: selectedPhoto) { newItem in
            guard let newItem else { return }
            Task {
                if let data = try? await newItem.loadTransferable(type: Data.self) {
                    let isVideo = newItem.supportedContentTypes.contains(where: { $0.conforms(to: .movie) })
                    let ts = Int(Date().timeIntervalSince1970) % 10000
                    let name = isVideo ? "ios-clip-\(ts).mov" : "ios-photo-\(ts).jpg"
                    let mime = isVideo ? "video/quicktime" : "image/jpeg"
                    await store.sendFileDrop(data: data, filename: name, mime: mime, target: effectiveTarget)
                }
                selectedPhoto = nil
            }
        }
    }
}

// MARK: - Video Stream Mini-App (1:1 Parity with Android VideoStreamScreen)

private struct PickedVideoMovie: Transferable {
    let url: URL
    let filename: String

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(contentType: .movie) { movie in
            SentTransferredFile(movie.url)
        } importing: { received in
            let dir = FileManager.default.temporaryDirectory.appendingPathComponent("connekt_picked_videos", isDirectory: true)
            try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let origName = received.file.lastPathComponent
            let ext = received.file.pathExtension.isEmpty ? "mov" : received.file.pathExtension
            let safeName = origName.isEmpty ? "video-\(Int(Date().timeIntervalSince1970) % 10000).\(ext)" : origName
            let dst = dir.appendingPathComponent("\(UUID().uuidString)_\(safeName)")
            if FileManager.default.fileExists(atPath: dst.path) {
                try? FileManager.default.removeItem(at: dst)
            }
            try FileManager.default.copyItem(at: received.file, to: dst)
            return PickedVideoMovie(url: dst, filename: safeName)
        }
    }
}

private final class AVPlayerLayerHostView: UIView {
    override static var layerClass: AnyClass { AVPlayerLayer.self }
    var playerLayer: AVPlayerLayer { layer as! AVPlayerLayer }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        playerLayer.videoGravity = .resizeAspect
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }
}

private struct VideoPlayerSurfaceView: UIViewRepresentable {
    let player: AVPlayer?

    func makeUIView(context: Context) -> AVPlayerLayerHostView {
        let v = AVPlayerLayerHostView()
        v.playerLayer.player = player
        return v
    }

    func updateUIView(_ uiView: AVPlayerLayerHostView, context: Context) {
        if uiView.playerLayer.player !== player {
            uiView.playerLayer.player = player
        }
    }
}

@MainActor
private final class LocalVideoBroadcaster: ObservableObject {
    @Published var player: AVPlayer? = nil
    @Published var isPaused: Bool = false
    @Published var localPosMs: Int = 0
    @Published var localDurMs: Int = 0
    @Published var localW: Int = 0
    @Published var localH: Int = 0

    private var videoOutput: AVPlayerItemVideoOutput? = nil
    private var captureTask: Task<Void, Never>? = nil
    private var endObserver: NSObjectProtocol? = nil
    private var preferredTransform: CGAffineTransform = .identity
    private var forceEmit: Bool = true
    private var isScrubbing: Bool = false
    private let ciContext = CIContext(options: [.useSoftwareRenderer: false])

    func start(url: URL, sessionId: Int64, store: DemoStore) {
        stop()

        let asset = AVURLAsset(url: url)
        let item = AVPlayerItem(asset: asset)
        let attrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: Int(kCVPixelFormatType_32BGRA),
        ]
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: attrs)
        item.add(output)

        let avPlayer = AVPlayer(playerItem: item)
        self.player = avPlayer
        self.videoOutput = output
        self.isPaused = false
        self.localPosMs = 0
        self.localDurMs = 0
        self.forceEmit = true

        endObserver = NotificationCenter.default.addObserver(
            forName: .AVPlayerItemDidPlayToEndTime,
            object: item,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.isPaused = true
                self?.forceEmit = true
            }
        }

        avPlayer.play()

        captureTask = Task { [weak self, weak store] in
            if let dur = try? await asset.load(.duration), dur.isNumeric {
                let durMs = max(0, Int(CMTimeGetSeconds(dur) * 1000.0))
                await MainActor.run { self?.localDurMs = durMs }
            }
            if let tracks = try? await asset.loadTracks(withMediaType: .video), let track = tracks.first {
                let natSize = (try? await track.load(.naturalSize)) ?? .zero
                let xf = (try? await track.load(.preferredTransform)) ?? .identity
                let transformed = natSize.applying(xf)
                await MainActor.run {
                    self?.preferredTransform = xf
                    self?.localW = max(0, Int(abs(transformed.width)))
                    self?.localH = max(0, Int(abs(transformed.height)))
                }
            }

            while !Task.isCancelled {
                guard let self, let store else { break }
                if store.videoStreamState.sessionId != sessionId || store.videoStreamState.role != .broadcasting {
                    break
                }
                if let p = self.player, let out = self.videoOutput {
                    let curTime = p.currentTime()
                    let curSec = curTime.isNumeric ? max(0, CMTimeGetSeconds(curTime)) : 0
                    let posMs = Int(curSec * 1000.0)
                    let durMs = self.localDurMs
                    if !self.isScrubbing {
                        self.localPosMs = posMs
                    }
                    let playingNow = p.rate > 0.01
                    let shouldEmit = playingNow || self.forceEmit
                    if shouldEmit {
                        let itemTime = out.itemTime(forHostTime: CACurrentMediaTime())
                        let sampleTime = out.hasNewPixelBuffer(forItemTime: itemTime) ? itemTime : curTime
                        if let pb = out.copyPixelBuffer(forItemTime: sampleTime, itemTimeForDisplay: nil) {
                            self.forceEmit = false
                            let xf = self.preferredTransform
                            let ctx = self.ciContext
                            let (jpeg, w, h) = await Task.detached(priority: .userInitiated) {
                                Self.encodePixelBuffer(pb, transform: xf, ciContext: ctx)
                            }.value
                            if let jpeg, !jpeg.isEmpty {
                                store.pushBroadcastFrame(
                                    sessionId: sessionId,
                                    jpegData: jpeg,
                                    posMs: posMs,
                                    durMs: durMs,
                                    width: w,
                                    height: h
                                )
                            }
                        }
                    }
                }
                try? await Task.sleep(nanoseconds: 45_000_000) // ~22fps matching Android
            }
        }
    }

    func togglePlayPause() {
        guard let p = player else { return }
        if isPaused {
            if localDurMs > 0 && localPosMs >= localDurMs - 150 {
                p.seek(to: .zero)
            }
            p.play()
            isPaused = false
        } else {
            p.pause()
            isPaused = true
        }
        forceEmit = true
    }

    func seek(toMs ms: Int, finished: Bool) {
        isScrubbing = !finished
        localPosMs = max(0, ms)
        let t = CMTime(value: Int64(max(0, ms)), timescale: 1000)
        player?.seek(to: t, toleranceBefore: .zero, toleranceAfter: .zero) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.forceEmit = true
            }
        }
    }

    func stop() {
        captureTask?.cancel()
        captureTask = nil
        if let obs = endObserver {
            NotificationCenter.default.removeObserver(obs)
            endObserver = nil
        }
        player?.pause()
        player = nil
        videoOutput = nil
        isPaused = false
    }

    nonisolated private static func encodePixelBuffer(
        _ pb: CVPixelBuffer,
        transform: CGAffineTransform,
        ciContext: CIContext
    ) -> (Data?, Int, Int) {
        autoreleasepool {
            var ci = CIImage(cvPixelBuffer: pb)
            // Apply track preferredTransform (handles portrait iPhone recordings cleanly)
            if !transform.isIdentity {
                // CoreImage Y-axis is bottom-up, whereas UIKit/AVFoundation preferredTransform is top-down.
                let flip = CGAffineTransform(scaleX: 1, y: -1).translatedBy(x: 0, y: -ci.extent.height)
                let adjusted = flip.concatenating(transform).concatenating(CGAffineTransform(scaleX: 1, y: -1))
                ci = ci.transformed(by: adjusted)
                ci = ci.transformed(by: CGAffineTransform(translationX: -ci.extent.origin.x, y: -ci.extent.origin.y))
            }
            let srcW = ci.extent.width
            let srcH = ci.extent.height
            guard srcW > 0, srcH > 0 else { return (nil, 0, 0) }

            let maxEdge: CGFloat = 640
            let scale = min(1.0, maxEdge / max(srcW, srcH))
            if scale < 0.999 {
                ci = ci.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
            }
            let outRect = CGRect(origin: .zero, size: CGSize(width: max(16, floor(ci.extent.width)), height: max(16, floor(ci.extent.height))))
            guard let cg = ciContext.createCGImage(ci, from: outRect) else {
                return (nil, Int(srcW), Int(srcH))
            }
            let ui = UIImage(cgImage: cg)
            let jpeg = ui.jpegData(compressionQuality: 0.72)
            return (jpeg, Int(srcW), Int(srcH))
        }
    }
}

private struct VideoStreamView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c
    let onBack: () -> Void

    @State private var selectedTarget: String = Target.pc
    @State private var pickedPhotoVideo: PhotosPickerItem? = nil
    @State private var showFileImporter: Bool = false
    @State private var loadingVideo: Bool = false
    @StateObject private var broadcaster = LocalVideoBroadcaster()

    private var effectiveTarget: String {
        if selectedTarget == Target.pc || selectedTarget == Target.all { return selectedTarget }
        if store.otherPeers.contains(where: { $0.peerId == selectedTarget }) { return selectedTarget }
        return Target.pc
    }

    private var targetLabel: String {
        if effectiveTarget == Target.pc { return "PC" }
        if effectiveTarget == Target.all { return "All (\(store.otherPeers.count + 1))" }
        return store.displayName(for: effectiveTarget)
    }

    private var viewportAspect: CGFloat {
        let s = store.videoStreamState
        let w = (s.role == .broadcasting && broadcaster.localW > 0) ? broadcaster.localW : s.videoWidth
        let h = (s.role == .broadcasting && broadcaster.localH > 0) ? broadcaster.localH : s.videoHeight
        if w > 0 && h > 0 {
            return min(2.4, max(0.55, CGFloat(w) / CGFloat(h)))
        }
        return 16.0 / 9.0
    }

    var body: some View {
        let s = store.videoStreamState
        return VStack(spacing: 0) {
            SceneTopBar(title: "Video Stream", onBack: {
                broadcaster.stop()
                onBack()
            })

            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    // Viewport (1:1 parity with Android VideoStreamScreen)
                    ZStack {
                        Color.black
                        switch s.role {
                        case .receiving:
                            if let img = s.frame {
                                Image(uiImage: img)
                                    .resizable()
                                    .aspectRatio(contentMode: .fit)
                                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                            } else {
                                Text("Connecting live stream...")
                                    .font(ConnektFont.bodySm)
                                    .foregroundColor(c.text3)
                            }
                        case .broadcasting:
                            VideoPlayerSurfaceView(player: broadcaster.player)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        case .idle:
                            VStack(spacing: 8) {
                                Image(systemName: "play")
                                    .font(.system(size: 24, weight: .regular))
                                    .foregroundColor(c.text3)
                                Text(loadingVideo ? "Loading selected video..." : "Play on PC or pick a local video to stream live.")
                                    .font(ConnektFont.bodySm)
                                    .foregroundColor(c.text3)
                                    .multilineTextAlignment(.center)
                            }
                            .padding(20)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .aspectRatio(viewportAspect, contentMode: .fit)
                    .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .stroke(c.border, lineWidth: 1)
                    )

                    // RECEIVING status card
                    if s.role == .receiving {
                        let frac = s.durationMs > 0 ? min(1.0, max(0.01, Double(s.positionMs) / Double(s.durationMs))) : 1.0
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(c.accent)
                                    .frame(width: 8, height: 8)
                                Text("LIVE")
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(c.accentText)
                                Text(s.filename)
                                    .font(ConnektFont.monoSm)
                                    .foregroundColor(c.text1)
                                    .lineLimit(1)
                                Spacer(minLength: 0)
                            }
                            Text(
                                String(
                                    format: "From %@ | %@ / %@ | %.0f fps | %.1f MB/s",
                                    s.peerLabel,
                                    formatTimeMs(s.positionMs),
                                    formatTimeMs(s.durationMs),
                                    s.fps,
                                    s.mbps
                                )
                            )
                            .font(ConnektFont.monoXs)
                            .foregroundColor(c.text2)
                            .lineLimit(1)

                            GeometryReader { geo in
                                ZStack(alignment: .leading) {
                                    Capsule().fill(c.border)
                                    Capsule()
                                        .fill(c.accent)
                                        .frame(width: geo.size.width * CGFloat(frac))
                                }
                            }
                            .frame(height: 4)
                        }
                        .padding(12)
                        .background(c.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(c.border, lineWidth: 1))
                    }

                    // BROADCASTING controls card (Play/Pause, Stop, filename, fps, Scrubbing Slider)
                    if s.role == .broadcasting {
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 8) {
                                Button {
                                    broadcaster.togglePlayPause()
                                } label: {
                                    Text(broadcaster.isPaused ? "Play" : "Pause")
                                        .font(ConnektFont.caption)
                                        .foregroundColor(c.accentText)
                                        .padding(.horizontal, 12)
                                        .padding(.vertical, 6)
                                        .background(c.accentSubtle)
                                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                }
                                .buttonStyle(.plain)

                                Button {
                                    broadcaster.stop()
                                    store.clearVideoStream()
                                } label: {
                                    Text("Stop")
                                        .font(ConnektFont.caption)
                                        .foregroundColor(c.text1)
                                        .padding(.horizontal, 12)
                                        .padding(.vertical, 6)
                                        .background(c.surface2)
                                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                }
                                .buttonStyle(.plain)

                                VStack(alignment: .leading, spacing: 2) {
                                    Text(s.filename)
                                        .font(ConnektFont.monoSm)
                                        .foregroundColor(c.text1)
                                        .lineLimit(1)
                                    Text(
                                        String(
                                            format: "LIVE -> %@ | %@ / %@ | %.0f fps",
                                            s.peerLabel,
                                            formatTimeMs(broadcaster.localPosMs),
                                            formatTimeMs(broadcaster.localDurMs),
                                            s.fps
                                        )
                                    )
                                    .font(ConnektFont.monoXs)
                                    .foregroundColor(c.text2)
                                    .lineLimit(1)
                                }
                                Spacer(minLength: 0)
                            }

                            if broadcaster.localDurMs > 0 {
                                Slider(
                                    value: Binding(
                                        get: { Double(min(broadcaster.localPosMs, broadcaster.localDurMs)) },
                                        set: { broadcaster.seek(toMs: Int($0), finished: false) }
                                    ),
                                    in: 0...Double(max(1, broadcaster.localDurMs)),
                                    onEditingChanged: { editing in
                                        if !editing {
                                            broadcaster.seek(toMs: broadcaster.localPosMs, finished: true)
                                        }
                                    }
                                )
                                .tint(c.accent)
                            }
                        }
                        .padding(12)
                        .background(c.surface)
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(c.border, lineWidth: 1))
                    }

                    // IDLE target selector + Stream a Video button (Photos + Files)
                    if s.role == .idle {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Stream live to")
                                .font(ConnektFont.caption)
                                .foregroundColor(c.text2)
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 8) {
                                    Chip(label: "PC", systemImage: "desktopcomputer", selected: effectiveTarget == Target.pc) {
                                        selectedTarget = Target.pc
                                    }
                                    ForEach(store.otherPeers, id: \.peerId) { p in
                                        Chip(
                                            label: store.displayName(for: p.peerId, fallback: p.appName),
                                            platformIcon: p.platform,
                                            selected: effectiveTarget == p.peerId
                                        ) {
                                            selectedTarget = p.peerId
                                        }
                                    }
                                    Chip(label: "All (\(store.otherPeers.count + 1))", systemImage: "antenna.radiowaves.left.and.right", selected: effectiveTarget == Target.all) {
                                        selectedTarget = Target.all
                                    }
                                }
                            }
                        }

                        PhotosPicker(selection: $pickedPhotoVideo, matching: .videos) {
                            HStack(spacing: 7) {
                                Image(systemName: "play.fill")
                                    .font(.system(size: 13, weight: .semibold))
                                Text(loadingVideo ? "Loading Video..." : "Stream a Video")
                                    .font(ConnektFont.heading)
                            }
                            .foregroundColor(c.onAccent)
                            .frame(maxWidth: .infinity)
                            .frame(height: 44)
                            .background(loadingVideo ? c.surface3 : c.accent)
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                        }
                        .buttonStyle(.plain)
                        .disabled(loadingVideo)

                        SecondaryButton(title: "Choose Video from Files", systemImage: "folder", enabled: !loadingVideo) {
                            showFileImporter = true
                        }
                    }
                }
                .padding(16)
            }
        }
        .background(c.bg)
        .onChange(of: store.videoStreamState.sessionId) { _ in
            let s = store.videoStreamState
            if s.role == .broadcasting, let url = s.localVideoURL {
                broadcaster.start(url: url, sessionId: s.sessionId, store: store)
            } else {
                broadcaster.stop()
            }
        }
        .onDisappear {
            broadcaster.stop()
        }
        .onChange(of: pickedPhotoVideo) { item in
            guard let item else { return }
            loadingVideo = true
            let target = effectiveTarget
            let label = targetLabel
            Task {
                defer {
                    loadingVideo = false
                    pickedPhotoVideo = nil
                }
                do {
                    if let movie = try await item.loadTransferable(type: PickedVideoMovie.self) {
                        store.startVideoBroadcast(fileURL: movie.url, filename: movie.filename, target: target, targetLabel: label)
                    } else {
                        store.showToast("Could not load selected video")
                    }
                } catch {
                    store.showToast("Video load failed: \(error.localizedDescription)")
                }
            }
        }
        .fileImporter(isPresented: $showFileImporter, allowedContentTypes: [.movie, .mpeg4Movie, .quickTimeMovie]) { result in
            if case .success(let url) = result {
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                let dir = FileManager.default.temporaryDirectory.appendingPathComponent("connekt_picked_videos", isDirectory: true)
                try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
                let dst = dir.appendingPathComponent("\(UUID().uuidString)_\(url.lastPathComponent)")
                do {
                    try FileManager.default.copyItem(at: url, to: dst)
                    store.startVideoBroadcast(fileURL: dst, filename: url.lastPathComponent, target: effectiveTarget, targetLabel: targetLabel)
                } catch {
                    store.showToast("Cannot open video: \(error.localizedDescription)")
                }
            }
        }
    }
}
