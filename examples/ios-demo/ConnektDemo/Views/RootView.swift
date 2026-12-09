import AVFoundation
import SwiftUI
import ConnektClient

struct RootView: View {
    @EnvironmentObject private var store: DemoStore
    @State private var showConnectSheet = false

    private var palette: ConnektPalette {
        store.darkTheme ? .dark : .light
    }

    var body: some View {
        ZStack(alignment: .bottom) {
            VStack(spacing: 0) {
                topBar
                contentArea
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                bottomBar
            }
            .background(palette.bg.ignoresSafeArea())

            if let toast = store.toastMessage {
                Text(toast)
                    .font(ConnektFont.caption)
                    .foregroundColor(palette.text1)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background(palette.surface2)
                    .clipShape(Capsule())
                    .overlay(Capsule().stroke(palette.borderStrong, lineWidth: 1))
                    .shadow(color: Color.black.opacity(0.28), radius: 10, y: 4)
                    .padding(.bottom, 76)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .environment(\.connekt, palette)
        .sheet(isPresented: $showConnectSheet) {
            ConnectSheetView()
                .environmentObject(store)
                .environment(\.connekt, palette)
        }
    }

    private var topBar: some View {
        HStack(spacing: 10) {
            ConnektLogo(markSize: 22)
            HStack(spacing: 5) {
                PlatformIcon(platform: "ios", size: 11, color: palette.text2)
                Text("IOS \u{00B7} \(store.myName.uppercased())")
                    .font(ConnektFont.tag)
                    .tracking(0.3)
                    .foregroundColor(palette.text2)
                    .lineLimit(1)
            }
            .padding(.horizontal, 7)
            .frame(height: 20)
            .background(palette.surface2)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
            Spacer()
            IconActionButton(systemImage: "qrcode.viewfinder") {
                showConnectSheet = true
            }
            IconActionButton(systemImage: store.darkTheme ? "sun.max" : "moon") {
                store.broadcastTheme(!store.darkTheme)
            }
        }
        .padding(.leading, 16)
        .padding(.trailing, 8)
        .frame(height: 52)
        .background(palette.bg)
    }

    @ViewBuilder
    private var contentArea: some View {
        switch store.selectedTab {
        case .hub:
            HubTabView()
        case .apps:
            AppsTabView()
        case .bench:
            BenchTabView()
        case .api:
            ApiTabView()
        case .logs:
            LogsTabView()
        }
    }

    private var bottomBar: some View {
        VStack(spacing: 0) {
            ConnektDivider()
            HStack(spacing: 0) {
                ForEach(AppTab.allCases) { tab in
                    let isSelected = store.selectedTab == tab
                    Button {
                        if store.selectedTab == .apps && tab != .apps && store.activeScene != .home {
                            if store.activeScene == .videoStream {
                                store.clearVideoStream()
                            } else if store.activeScene == .emberArena {
                                store.resetArenaState()
                            }
                            store.activeScene = .home
                        }
                        store.selectedTab = tab
                        store.broadcastNavSync(
                            tab: tab,
                            scene: tab == .apps ? store.activeScene : .home
                        )
                    } label: {
                        VStack(spacing: 4) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 15, style: .continuous)
                                    .fill(isSelected ? palette.accentSubtle : Color.clear)
                                    .frame(width: 56, height: 30)
                                Image(systemName: tab.systemImage)
                                    .font(.system(size: 17, weight: isSelected ? .semibold : .regular))
                                    .foregroundColor(isSelected ? palette.accentText : palette.text3)
                            }
                            Text(tab.label)
                                .font(ConnektFont.nav)
                                .fontWeight(isSelected ? .semibold : .medium)
                                .foregroundColor(isSelected ? palette.text1 : palette.text3)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 8)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .frame(height: 64)
            .background(palette.surface)
        }
        .background(palette.surface.ignoresSafeArea(edges: .bottom))
    }
}

// MARK: - Wi-Fi / QR Connect Sheet

struct ConnectSheetView: View {
    @EnvironmentObject private var store: DemoStore
    @Environment(\.connekt) private var c
    @Environment(\.dismiss) private var dismiss
    @State private var manualUrl: String = ""
    @State private var showScanner: Bool = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    AppCard {
                        CardHeader(
                            title: "Connect to PC Hub",
                            subtitle: "USB (usbmuxd) and Bonjour (_connekt._tcp) connect automatically. Use QR or URL below to attach a specific LAN Hub."
                        )
                        Spacer().frame(height: 14)

                        FieldLabel("Hub WebSocket URL")
                        Spacer().frame(height: 6)
                        ConnektTextField(text: $manualUrl, placeholder: "wss://computer:port/ws", mono: true)

                        Spacer().frame(height: 12)
                        PrimaryButton(title: "Connect over Wi-Fi", systemImage: "wifi", enabled: !manualUrl.trimmingCharacters(in: .whitespaces).isEmpty) {
                            store.connectLan(manualUrl)
                            dismiss()
                        }

                        #if !targetEnvironment(simulator)
                        Spacer().frame(height: 10)
                        SecondaryButton(title: showScanner ? "Hide QR Camera" : "Scan QR Code", systemImage: "qrcode.viewfinder") {
                            showScanner.toggle()
                        }
                        if showScanner {
                            Spacer().frame(height: 10)
                            QrScannerCameraView { scanned in
                                let resolved = extractWsUrl(from: scanned)
                                manualUrl = resolved
                                showScanner = false
                                store.connectLan(resolved)
                                dismiss()
                            }
                            .frame(height: 240)
                            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                        }
                        #endif
                    }

                    AppCard {
                        CardHeader(title: "Quick Presets", subtitle: "Tap to connect immediately")
                        Spacer().frame(height: 10)
                        VStack(spacing: 8) {
                            #if targetEnvironment(simulator)
                            SecondaryButton(title: "Simulator Host (ws://127.0.0.1:9527/ws)", systemImage: "desktopcomputer") {
                                store.connectLan("ws://127.0.0.1:9527/ws")
                                dismiss()
                            }
                            #endif
                            ForEach(store.cachedLanUrls, id: \.self) { url in
                                SecondaryButton(title: url, systemImage: "clock.arrow.circlepath") {
                                    store.connectLan(url)
                                    dismiss()
                                }
                            }
                            SecondaryButton(title: "Disconnect LAN", systemImage: "wifi.slash", danger: true) {
                                store.disconnectLan()
                                dismiss()
                            }
                        }
                    }
                }
                .padding(16)
            }
            .background(c.bg.ignoresSafeArea())
            .navigationTitle("Wi-Fi / QR Connect")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                        .foregroundColor(c.accentText)
                }
            }
            .onAppear {
                if manualUrl.isEmpty {
                    #if targetEnvironment(simulator)
                    manualUrl = store.cachedLanUrls.first ?? "ws://127.0.0.1:9527/ws"
                    #else
                    manualUrl = store.cachedLanUrls.first(where: { $0.hasPrefix("wss://") }) ?? ""
                    #endif
                }
            }
        }
    }

    private func extractWsUrl(from raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("ws://") || trimmed.hasPrefix("wss://") {
            return trimmed
        }
        if let comps = URLComponents(string: trimmed),
           let hub = comps.queryItems?.first(where: { $0.name == "hub" })?.value,
           !hub.isEmpty {
            return hub
        }
        if trimmed.hasPrefix("http://"), let u = URL(string: trimmed), let host = u.host {
            let port = u.port ?? 9527
            return "ws://\(host):\(port)/ws"
        }
        return trimmed
    }
}

#if !targetEnvironment(simulator)
struct QrScannerCameraView: UIViewControllerRepresentable {
    let onCode: (String) -> Void

    func makeUIViewController(context: Context) -> QrScannerController {
        let vc = QrScannerController()
        vc.onCode = onCode
        return vc
    }

    func updateUIViewController(_ uiViewController: QrScannerController, context: Context) {}
}

final class QrScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: ((String) -> Void)?
    private let session = AVCaptureSession()
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var didDeliver = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        guard let device = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: device),
              session.canAddInput(input)
        else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]

        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        layer.frame = view.bounds
        view.layer.addSublayer(layer)
        previewLayer = layer

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            self?.session.startRunning()
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if session.isRunning {
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.session.stopRunning()
            }
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !didDeliver,
              let obj = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              let val = obj.stringValue, !val.isEmpty
        else { return }
        didDeliver = true
        session.stopRunning()
        onCode?(val)
    }
}
#endif
